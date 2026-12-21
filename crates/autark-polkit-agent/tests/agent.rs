//! The agent as polkitd sees it, on a bus of the test's own: a fake polkitd (and a fake logind) in place of the real
//! ones, examples/fake_polkit_helper in place of polkit's helper, and a scripted person in place of the dialog.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autark_polkit_agent::agent::{self, Agent, PATH, POLKIT, Request};
use autark_polkit_agent::auth::Ui;
use autark_polkit_agent::helper::Helper;
use zbus::message::Header;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};
use zeroize::Zeroizing;

const IFACE: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";

const CONFIG: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

/// Kills its process when the test ends, however it ends.
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fake_helper() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    // Cargo keeps test programs under target/<profile>/deps, or deeper under
    // build/<crate>/<hash>/ when a separate build directory is in use; the
    // examples are always in target/<profile>/examples.
    let fake = exe
        .ancestors()
        .map(|dir| dir.join("examples/fake_polkit_helper"))
        .find(|path| path.exists())
        .unwrap_or_else(|| {
            exe.parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("examples/fake_polkit_helper")
        });
    assert!(
        fake.exists(),
        "{} isn't built: run the whole `cargo test -p autark-polkit-agent`, which builds the examples",
        fake.display()
    );
    fake
}

/// A bus of the test's own.
struct Bus {
    root: tempfile::TempDir,
    address: String,
    _daemon: Killed,
}

impl Bus {
    fn new() -> Bus {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("bus.conf");
        std::fs::write(&config, CONFIG).unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Bus {
            address: address.trim().to_owned(),
            root,
            _daemon: Killed(daemon),
        }
    }

    fn connect(&self) -> zbus::Connection {
        zbus::block_on(zbus::connection::Builder::address(self.address.as_str()).build()).unwrap()
    }

    fn helper(&self, mode: &str) -> Helper {
        Helper {
            path: fake_helper(),
            env: vec![
                (
                    OsString::from("FAKE_HELPER_LOG"),
                    self.root.path().join("log").into_os_string(),
                ),
                (OsString::from("FAKE_HELPER_MODE"), OsString::from(mode)),
            ],
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.root.path().join("log")).unwrap_or_default()
    }
}

/// What RegisterAuthenticationAgent was given, and by whom.
#[derive(Debug, Clone, PartialEq)]
struct Registration {
    sender: String,
    kind: String,
    session_id: String,
    locale: String,
    path: String,
}

/// polkitd's errors, by name.
#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum PolkitError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
}

/// polkitd's Authority, as far as an agent uses it.
#[derive(Default, Clone)]
struct FakeAuthority {
    registered: Arc<Mutex<Vec<Registration>>>,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl FakeAuthority {
    fn register_authentication_agent(
        &self,
        #[zbus(header)] header: Header<'_>,
        subject: (String, HashMap<String, OwnedVariant>),
        locale: String,
        object_path: String,
    ) -> Result<(), PolkitError> {
        let session_id = subject
            .1
            .get("session-id")
            .and_then(|value| String::try_from(value.clone()).ok())
            .unwrap_or_default();
        let sender = header.sender().unwrap().to_string();
        let mut registered = self.registered.lock().unwrap();
        // As polkitd: one agent per session (a restarted polkitd starts with none).
        if registered
            .iter()
            .any(|r| r.session_id == session_id && r.sender != sender)
        {
            return Err(PolkitError::Failed(
                "An authentication agent already exists for the given subject".to_owned(),
            ));
        }
        registered.push(Registration {
            sender,
            kind: subject.0,
            session_id,
            locale,
            path: object_path,
        });
        Ok(())
    }
}

/// A fake polkitd on the bus: owns polkit's name, records registrations, and calls the agent as polkitd does.
struct Polkitd {
    connection: zbus::Connection,
    authority: FakeAuthority,
}

impl Polkitd {
    fn start(bus: &Bus) -> Polkitd {
        let authority = FakeAuthority::default();
        let connection = zbus::block_on(
            zbus::connection::Builder::address(bus.address.as_str())
                .serve_at("/org/freedesktop/PolicyKit1/Authority", authority.clone())
                .name(POLKIT)
                .build(),
        )
        .unwrap();
        Polkitd {
            connection,
            authority,
        }
    }

    fn registrations(&self) -> Vec<Registration> {
        self.authority.registered.lock().unwrap().clone()
    }
}

/// `call` on a thread of its own, given up on after 30 s: a call nobody answers would otherwise wait for ever.
fn within<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(call());
    });
    receive
        .recv_timeout(Duration::from_secs(30))
        .expect("no answer in 30 s")
}

/// BeginAuthentication as polkitd calls it, from `from`, for the user running the test.
fn begin(from: &zbus::Connection, agent: &str, cookie: &str) -> Result<(), String> {
    let (from, agent, cookie) = (from.clone(), agent.to_owned(), cookie.to_owned());
    within(move || begin_now(&from, &agent, &cookie))
}

fn begin_now(from: &zbus::Connection, agent: &str, cookie: &str) -> Result<(), String> {
    let uid = unsafe { libc::getuid() };
    let identities = vec![("unix-user", HashMap::from([("uid", Variant::from(uid))]))];
    let details: HashMap<&str, &str> = HashMap::new();
    zbus::block_on(from.call_method(
        Some(agent),
        PATH,
        Some(IFACE),
        "BeginAuthentication",
        &(
            "org.autark.vpn.connect",
            "Authentication is required to connect a VPN",
            "",
            details,
            cookie,
            identities,
        ),
    ))
    .map(|_| ())
    .map_err(error_name)
}

fn cancel(from: &zbus::Connection, agent: &str, cookie: &str) -> Result<(), String> {
    let (from, agent, cookie) = (from.clone(), agent.to_owned(), cookie.to_owned());
    within(move || {
        zbus::block_on(from.call_method(
            Some(agent.as_str()),
            PATH,
            Some(IFACE),
            "CancelAuthentication",
            &(cookie.as_str(),),
        ))
        .map(|_| ())
        .map_err(error_name)
    })
}

fn error_name(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, _, _) => name.to_string(),
        other => other.to_string(),
    }
}

enum Step {
    Answer(&'static str),
    Cancel,
    WaitForCancel,
}

/// The front end: takes each request in turn and answers it by a script.
struct Front {
    seen: Arc<Mutex<Vec<(String, String, String)>>>,
    _thread: std::thread::JoinHandle<()>,
}

struct ScriptUi {
    steps: Arc<Mutex<VecDeque<Step>>>,
    cancel: autark_polkit_agent::helper::Cancel,
}

impl Ui for ScriptUi {
    fn ask(&mut self, _prompt: &str, _echo: bool) -> Option<Zeroizing<String>> {
        let step = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .expect("asked more than the script says");
        match step {
            Step::Answer(text) => Some(Zeroizing::new(text.to_owned())),
            Step::Cancel => None,
            Step::WaitForCancel => {
                let (send, receive) = std::sync::mpsc::channel::<()>();
                let send = Mutex::new(Some(send));
                self.cancel
                    .on_cancel(move || drop(send.lock().unwrap().take()));
                let _ = receive.recv();
                None
            }
        }
    }
    fn say(&mut self, _text: &str, _error: bool) {}
    fn retry(&mut self, _why: autark_polkit_agent::auth::Retry) {}
}

impl Front {
    fn start(requests: async_channel::Receiver<Request>, steps: Vec<Step>) -> Front {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let steps = Arc::new(Mutex::new(VecDeque::from(steps)));
        let record = seen.clone();
        let thread = std::thread::spawn(move || {
            while let Ok(request) = requests.recv_blocking() {
                record.lock().unwrap().push((
                    request.action_id.clone(),
                    request.message.clone(),
                    request.user.clone(),
                ));
                let mut ui = ScriptUi {
                    steps: steps.clone(),
                    cancel: request.cancel.clone(),
                };
                let outcome = request.authenticate(&mut ui);
                request.finish(outcome);
            }
        });
        Front {
            seen,
            _thread: thread,
        }
    }
}

/// An agent on the bus, registered for session `c7`, with a scripted front end.
struct Running {
    connection: zbus::Connection,
    front: Front,
}

impl Running {
    fn start(bus: &Bus, mode: &str, steps: Vec<Step>) -> Running {
        let connection = bus.connect();
        let (send, requests) = async_channel::unbounded();
        zbus::block_on(agent::serve(
            &connection,
            Agent::new(send, bus.helper(mode)),
        ))
        .unwrap();
        zbus::block_on(agent::register(&connection, "c7")).unwrap();
        Running {
            connection,
            front: Front::start(requests, steps),
        }
    }

    fn name(&self) -> String {
        self.connection.unique_name().unwrap().to_string()
    }
}

fn wait_until(done: impl Fn() -> bool, what: &str) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waited too long for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn it_registers_for_the_session_at_polkits_path() {
    let bus = Bus::new();
    let polkitd = Polkitd::start(&bus);
    let agent = Running::start(&bus, "ask", vec![]);
    let registrations = polkitd.registrations();
    assert_eq!(registrations.len(), 1, "{registrations:?}");
    let registration = &registrations[0];
    assert_eq!(registration.sender, agent.name());
    assert_eq!(registration.kind, "unix-session");
    assert_eq!(registration.session_id, "c7");
    assert_eq!(registration.path, PATH);
    assert!(!registration.locale.is_empty());
}

#[test]
fn the_right_password_answers_polkitd_with_success() {
    let bus = Bus::new();
    let polkitd = Polkitd::start(&bus);
    let agent = Running::start(&bus, "ask", vec![Step::Answer("right")]);
    assert_eq!(
        begin(&polkitd.connection, &agent.name(), "cookie-a"),
        Ok(())
    );
    let seen = agent.front.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "org.autark.vpn.connect");
    assert_eq!(seen[0].1, "Authentication is required to connect a VPN");
    assert_eq!(
        seen[0].2,
        agent::user_name(unsafe { libc::getuid() }).unwrap()
    );
    let log = bus.log();
    assert!(log.contains("cookie cookie-a"), "{log}");
    assert!(
        log.lines()
            .filter(|line| line.starts_with("argv"))
            .all(|line| !line.contains("right")),
        "{log}"
    );
}

#[test]
fn a_wrong_password_then_cancel_answers_cancelled() {
    let bus = Bus::new();
    let polkitd = Polkitd::start(&bus);
    let agent = Running::start(&bus, "ask", vec![Step::Answer("wrong"), Step::Cancel]);
    assert_eq!(
        begin(&polkitd.connection, &agent.name(), "cookie-b"),
        Err("org.freedesktop.PolicyKit1.Error.Cancelled".to_owned())
    );
    assert_eq!(bus.log().matches("start").count(), 2);
}

#[test]
fn polkitd_cancelling_ends_the_authentication() {
    let bus = Bus::new();
    let polkitd = Polkitd::start(&bus);
    let agent = Running::start(&bus, "ask", vec![Step::WaitForCancel]);
    let name = agent.name();
    let (connection, target) = (polkitd.connection.clone(), name.clone());
    let begun = std::thread::spawn(move || begin(&connection, &target, "cookie-c"));
    wait_until(
        || !agent.front.seen.lock().unwrap().is_empty(),
        "the request",
    );
    wait_until(|| bus.log().contains("cookie cookie-c"), "the helper");
    assert_eq!(cancel(&polkitd.connection, &name, "cookie-c"), Ok(()));
    assert_eq!(
        begun.join().unwrap(),
        Err("org.freedesktop.PolicyKit1.Error.Cancelled".to_owned())
    );
}

#[test]
fn only_polkitd_may_ask() {
    let bus = Bus::new();
    let _polkitd = Polkitd::start(&bus);
    let agent = Running::start(&bus, "ask", vec![Step::Answer("right")]);
    let stranger = bus.connect();
    assert_eq!(
        begin(&stranger, &agent.name(), "cookie-d"),
        Err("org.freedesktop.PolicyKit1.Error.NotAuthorized".to_owned())
    );
    assert_eq!(
        cancel(&stranger, &agent.name(), "cookie-d"),
        Err("org.freedesktop.PolicyKit1.Error.NotAuthorized".to_owned())
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(agent.front.seen.lock().unwrap().is_empty());
    assert_eq!(bus.log(), "");
}

#[test]
fn it_registers_again_when_polkitd_comes_back() {
    let bus = Bus::new();
    let first = Polkitd::start(&bus);
    let agent = Running::start(&bus, "ask", vec![]);
    let keeper = agent.connection.clone();
    std::thread::spawn(move || zbus::block_on(agent::keep_registered(keeper, "c7".to_owned())));
    assert_eq!(first.registrations().len(), 1);
    // Let the keeper subscribe before polkitd goes.
    std::thread::sleep(Duration::from_millis(300));
    drop(first);
    let second = Polkitd::start(&bus);
    wait_until(
        || !second.registrations().is_empty(),
        "a registration with the new polkitd",
    );
    let registration = &second.registrations()[0];
    assert_eq!(registration.session_id, "c7");
    assert_eq!(registration.sender, agent.name());
}

#[test]
fn a_session_with_an_agent_already_is_told_apart_from_other_failures() {
    let bus = Bus::new();
    let _polkitd = Polkitd::start(&bus);
    let _first = Running::start(&bus, "ask", vec![]);
    let second = bus.connect();
    let taken = zbus::block_on(agent::register(&second, "c7")).unwrap_err();
    assert!(agent::already_registered(&taken), "{taken}");
    // No polkitd at all is a failure worth restarting for.
    let empty = Bus::new();
    let alone = empty.connect();
    let missing = zbus::block_on(agent::register(&alone, "c7")).unwrap_err();
    assert!(!agent::already_registered(&missing), "{missing}");
}

/// logind, as far as finding a session goes.
struct FakeLogind {
    /// The process in a session, and that session's id.
    in_session: Option<(u32, &'static str)>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl FakeLogind {
    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, pid: u32) -> zbus::fdo::Result<OwnedObjectPath> {
        match self.in_session {
            Some((p, id)) if p == pid => Ok(session_path(id)),
            _ => Err(zbus::fdo::Error::Failed(format!(
                "PID {pid} does not belong to any known session"
            ))),
        }
    }

    fn get_user(&self, uid: u32) -> zbus::fdo::Result<OwnedObjectPath> {
        Ok(OwnedObjectPath::try_from(format!("/org/freedesktop/login1/user/_{uid}")).unwrap())
    }
}

fn session_path(id: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(format!("/org/freedesktop/login1/session/s{id}")).unwrap()
}

struct FakeSession(&'static str);

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl FakeSession {
    #[zbus(property)]
    fn id(&self) -> String {
        self.0.to_owned()
    }
}

struct FakeUser(&'static str);

#[zbus::interface(name = "org.freedesktop.login1.User")]
impl FakeUser {
    #[zbus(property)]
    fn display(&self) -> (String, OwnedObjectPath) {
        (self.0.to_owned(), session_path(self.0))
    }
}

fn logind(
    bus: &Bus,
    in_session: Option<(u32, &'static str)>,
    display: &'static str,
) -> zbus::Connection {
    let mut builder = zbus::connection::Builder::address(bus.address.as_str())
        .serve_at("/org/freedesktop/login1", FakeLogind { in_session })
        .serve_at("/org/freedesktop/login1/user/_1000", FakeUser(display))
        .serve_at(session_path(display), FakeSession(display));
    if let Some((_, id)) = in_session {
        builder = builder.serve_at(session_path(id), FakeSession(id));
    }
    zbus::block_on(builder.name("org.freedesktop.login1").build()).unwrap()
}

#[test]
fn a_process_in_a_session_registers_for_its_own() {
    let bus = Bus::new();
    let _logind = logind(&bus, Some((4242, "5")), "37");
    let client = bus.connect();
    assert_eq!(
        zbus::block_on(agent::session_id(&client, 4242, 1000)),
        Ok("5".to_owned())
    );
}

#[test]
fn a_user_service_registers_for_the_users_display_session() {
    let bus = Bus::new();
    let _logind = logind(&bus, None, "37");
    let client = bus.connect();
    assert_eq!(
        zbus::block_on(agent::session_id(&client, 4242, 1000)),
        Ok("37".to_owned())
    );
}

#[test]
fn no_logind_is_said() {
    let bus = Bus::new();
    let client = bus.connect();
    assert!(zbus::block_on(agent::session_id(&client, 4242, 1000)).is_err());
}

#[test]
fn identities_prefer_the_persons_own_user() {
    let user = |uid: u32| {
        (
            "unix-user".to_owned(),
            HashMap::from([("uid".to_owned(), OwnedVariant::from(uid))]),
        )
    };
    let group = (
        "unix-group".to_owned(),
        HashMap::from([("gid".to_owned(), OwnedVariant::from(10u32))]),
    );
    assert_eq!(agent::choose(&[user(0), user(1000)], 1000), Some(1000));
    assert_eq!(
        agent::choose(&[group.clone(), user(0), user(1001)], 1000),
        Some(0)
    );
    assert_eq!(agent::choose(&[group], 1000), None);
    assert_eq!(agent::choose(&[], 1000), None);
}
