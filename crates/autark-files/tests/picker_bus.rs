//! The file chooser's backend as xdg-desktop-portal sees it: a bus of the test's own, on which the test is the frontend.
//! A scripted person answers in place of the windows; the program itself runs in the tests at the end.

use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use autark_files::picker::proto::{Answer, Options};
use autark_files::picker::service::{self, Call, NAME, PATH};
use autark_files::picker::ui::Request;
use zbus::connection::Builder;
use zbus::fdo::RequestNameFlags;
use zbus::{Connection, OwnedObjectPath, Variant, block_on};

const CHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.impl.portal.Request";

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

/// A bus of the test's own, and a folder that goes with it.
struct Bus {
    address: String,
    // Before the folder: what runs goes first.
    _daemon: Killed,
    root: tempfile::TempDir,
}

impl Bus {
    fn new() -> Self {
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
        Self {
            address: address.trim().to_owned(),
            _daemon: Killed(daemon),
            root,
        }
    }

    fn builder(&self) -> Builder<'_> {
        Builder::address(self.address.as_str())
    }

    fn connect(&self) -> Connection {
        block_on(self.builder().build()).unwrap()
    }

    /// The backend, with its requests coming to the test.
    fn serve(&self) -> (Connection, Receiver<Call>) {
        block_on(service::serve(self.builder())).unwrap()
    }
}

/// What `look` finds, within half a minute: on a machine three times overloaded the program has taken over eight seconds
/// to put away the dialogs it was closed on.
fn soon<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "waiting: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn next(calls: &Receiver<Call>) -> Call {
    soon("a call", || calls.try_recv().ok())
}

fn options<const N: usize>(sent: [(&str, Variant<'static>); N]) -> Options {
    sent.into_iter()
        .map(|(key, value)| (key.to_owned(), value.try_into_owned().unwrap()))
        .collect()
}

fn handle(n: u32) -> OwnedObjectPath {
    OwnedObjectPath::try_from(format!("/org/freedesktop/portal/desktop/request/1_2/t{n}")).unwrap()
}

type Reply = zbus::Result<(u32, Options)>;

/// Calls `method` as the frontend does, on a thread: the answer comes when the person gives it.
fn ask(frontend: &Connection, method: &'static str, n: u32, options: Options) -> JoinHandle<Reply> {
    ask_over(frontend, "", "Open a file", method, n, options)
}

/// `ask`, over the window `parent` and with a title of its own.
fn ask_over(
    frontend: &Connection,
    parent: &str,
    title: &str,
    method: &'static str,
    n: u32,
    options: Options,
) -> JoinHandle<Reply> {
    let (frontend, parent, title) = (frontend.clone(), parent.to_owned(), title.to_owned());
    std::thread::spawn(move || {
        let body = (handle(n), "org.example.App", parent, title, options);
        let reply = block_on(frontend.call_method(Some(NAME), PATH, Some(CHOOSER), method, &body))?;
        reply.body().deserialize()
    })
}

fn close(connection: &Connection, n: u32) -> zbus::Result<()> {
    block_on(connection.call_method(Some(NAME), handle(n).as_str(), Some(REQUEST), "Close", &()))
        .map(|_| ())
}

/// The D-Bus name of the error a call ended in.
fn error<T: std::fmt::Debug>(result: zbus::Result<T>) -> String {
    match result {
        Err(zbus::Error::MethodError(name, ..)) => name.to_string(),
        Err(zbus::Error::FDO(error)) => zbus::DBusError::name(&*error).to_string(),
        other => panic!("not an error reply: {other:?}"),
    }
}

fn uris(results: &Options) -> Vec<String> {
    results["uris"].try_clone().unwrap().try_into().unwrap()
}

fn chosen(paths: &[&str]) -> Option<Answer> {
    Some(Answer {
        paths: paths.iter().map(PathBuf::from).collect(),
        ..Answer::default()
    })
}

#[test]
fn each_way_a_dialog_ends_has_its_response() {
    let bus = Bus::new();
    let (_service, calls) = bus.serve();
    let frontend = bus.connect();

    let open = ask(
        &frontend,
        "OpenFile",
        1,
        options([("multiple", Variant::from(true))]),
    );
    let call = next(&calls);
    assert_eq!(call.title, "Open a file");
    assert!(matches!(&call.request, Request::Open(ask) if ask.multiple));
    call.answer(chosen(&["/a b", "/c"]));
    let (response, results) = open.join().unwrap().unwrap();
    assert_eq!(response, 0);
    assert_eq!(uris(&results), ["file:///a%20b", "file:///c"]);

    let save = ask(
        &frontend,
        "SaveFile",
        2,
        options([("current_name", Variant::from("plan.md"))]),
    );
    let call = next(&calls);
    assert!(
        matches!(&call.request, Request::Save(ask) if ask.name.as_deref() == Some("plan.md".as_ref()))
    );
    call.answer(None);
    let (response, results) = save.join().unwrap().unwrap();
    assert_eq!((response, results.len()), (1, 0));

    let names = || Variant::from(vec![b"a\0".to_vec(), b"b\0".to_vec()]);
    let save = ask(&frontend, "SaveFiles", 3, options([("files", names())]));
    let call = next(&calls);
    assert!(matches!(&call.request, Request::SaveFiles(ask) if ask.files.len() == 2));
    call.refuse();
    // The first answer is the one that counts.
    call.answer(chosen(&["/late"]));
    let (response, results) = save.join().unwrap().unwrap();
    assert_eq!((response, results.len()), (2, 0));

    // Paths that can't be told are no success.
    let open = ask(&frontend, "OpenFile", 4, Options::new());
    next(&calls).answer(chosen(&["/a", "relative"]));
    let (response, results) = open.join().unwrap().unwrap();
    assert_eq!((response, results.len()), (2, 0));

    // A window that went away without a word.
    let open = ask(&frontend, "OpenFile", 5, Options::new());
    drop(next(&calls));
    assert_eq!(open.join().unwrap().unwrap().0, 2);
}

#[test]
fn closing_a_request_ends_its_dialog_and_only_the_caller_can() {
    let bus = Bus::new();
    let (_service, calls) = bus.serve();
    let frontend = bus.connect();
    let open = ask(&frontend, "OpenFile", 1, Options::new());
    let call = next(&calls);
    let window = std::thread::spawn({
        let over = call.over();
        move || block_on(over)
    });

    assert_eq!(
        error(close(&bus.connect(), 1)),
        "org.freedesktop.DBus.Error.AccessDenied"
    );
    std::thread::sleep(Duration::from_millis(50));
    assert!(!open.is_finished() && !window.is_finished());

    close(&frontend, 1).unwrap();
    let (response, results) = open.join().unwrap().unwrap();
    assert_eq!((response, results.len()), (2, 0));
    soon("the window to be told", || {
        window.is_finished().then_some(())
    });
    // The window closing now says no, to nobody.
    call.answer(None);
    // The handle is gone with the request, and can be used again.
    assert!(error(close(&frontend, 1)).starts_with("org.freedesktop.DBus.Error.Unknown"));
    let open = ask(&frontend, "OpenFile", 1, Options::new());
    next(&calls).answer(None);
    assert_eq!(open.join().unwrap().unwrap().0, 1);
}

#[test]
fn several_dialogs_wait_side_by_side() {
    let bus = Bus::new();
    let (_service, calls) = bus.serve();
    let (one, two) = (bus.connect(), bus.connect());
    let mut asked = Vec::new();
    let mut waiting = Vec::new();
    for (n, frontend) in [(1, &one), (2, &two), (3, &one)] {
        asked.push(ask(frontend, "OpenFile", n, Options::new()));
        waiting.push(next(&calls));
    }
    // A handle in use isn't given to a second request, and the first keeps it.
    assert_eq!(
        error(ask(&two, "OpenFile", 1, Options::new()).join().unwrap()),
        "org.freedesktop.DBus.Error.InvalidArgs"
    );
    assert!(asked.iter().all(|call| !call.is_finished()));
    // Answered in another order than asked, each gets its own.
    waiting[2].answer(chosen(&["/3"]));
    waiting[0].answer(chosen(&["/1"]));
    close(&two, 2).unwrap();
    let replies: Vec<(u32, Options)> = asked
        .into_iter()
        .map(|call| call.join().unwrap().unwrap())
        .collect();
    assert_eq!(uris(&replies[0].1), ["file:///1"]);
    assert_eq!(replies[1].0, 2);
    assert_eq!(uris(&replies[2].1), ["file:///3"]);
}

#[test]
fn arguments_that_make_no_sense_are_an_error_and_the_next_call_is_served() {
    let bus = Bus::new();
    let (_service, calls) = bus.serve();
    let frontend = bus.connect();
    for method in ["OpenFile", "SaveFile", "SaveFiles"] {
        let short =
            block_on(frontend.call_method(Some(NAME), PATH, Some(CHOOSER), method, &("only one",)));
        assert!(error(short).starts_with("org.freedesktop."), "{method}");
        let other = block_on(frontend.call_method(
            Some(NAME),
            PATH,
            Some(CHOOSER),
            method,
            &(handle(1), 7u32, "", "", vec![1u8]),
        ));
        assert!(error(other).starts_with("org.freedesktop."), "{method}");
    }
    // Names that lead elsewhere, and none: refused with nothing shown.
    for files in [vec![b"../a\0".to_vec()], vec![]] {
        let sent = options([("files", Variant::from(files))]);
        let reply = ask(&frontend, "SaveFiles", 1, sent).join().unwrap();
        assert_eq!(reply.unwrap().0, 2);
    }
    assert!(calls.is_empty());
    // Options of the wrong type, a struct cut short among them, are as if they weren't sent.
    let sent = options([
        ("multiple", Variant::from("yes")),
        ("filters", Variant::from(vec![("short".to_owned(),)])),
        ("current_folder", Variant::from("/tmp")),
    ]);
    let open = ask(&frontend, "OpenFile", 1, sent);
    let call = next(&calls);
    assert!(matches!(&call.request, Request::Open(ask)
        if !ask.multiple && ask.filters.list.is_empty() && ask.common.folder.is_none()));
    call.answer(None);
    assert_eq!(open.join().unwrap().unwrap().0, 1);
}

#[test]
fn nobody_can_take_the_name_while_it_is_served() {
    let bus = Bus::new();
    let (_service, calls) = bus.serve();
    let thief = bus.connect();
    let flags = RequestNameFlags::REPLACE_EXISTING | RequestNameFlags::DO_NOT_QUEUE;
    let taken = block_on(thief.request_name_with_flags(NAME, flags));
    assert!(matches!(taken, Err(zbus::Error::NameTaken)), "{taken:?}");
    // Nor does a second backend get in its way.
    let second = block_on(service::serve(bus.builder()));
    assert!(matches!(second, Err(zbus::Error::NameTaken)));
    let open = ask(&bus.connect(), "OpenFile", 1, Options::new());
    next(&calls).answer(None);
    assert_eq!(open.join().unwrap().unwrap().0, 1);
}

#[test]
fn the_methods_have_the_portals_signatures() {
    let bus = Bus::new();
    let (_service, _calls) = bus.serve();
    let frontend = bus.connect();
    let reply = block_on(frontend.call_method(
        Some(NAME),
        PATH,
        Some("org.freedesktop.DBus.Introspectable"),
        "Introspect",
        &(),
    ))
    .unwrap();
    let xml: String = reply.body().deserialize().unwrap();
    let chooser = xml.split_once(CHOOSER).unwrap().1;
    let chooser = chooser.split_once("</interface>").unwrap().0;
    for method in ["OpenFile", "SaveFile", "SaveFiles"] {
        let (_, found) = chooser
            .split_once(&format!("<method name=\"{method}\">"))
            .unwrap_or_else(|| panic!("no {method}"));
        let found = found.split_once("</method>").unwrap().0;
        let types = |direction: &str| -> String {
            found
                .lines()
                .filter(|line| line.contains(&format!("direction=\"{direction}\"")))
                .map(|line| {
                    line.split("type=\"")
                        .nth(1)
                        .unwrap()
                        .split('"')
                        .next()
                        .unwrap()
                })
                .collect()
        };
        assert_eq!(
            (types("in").as_str(), types("out").as_str()),
            ("osssa{sv}", "ua{sv}")
        );
    }
}

/// The program on `bus`, with a home of its own.
fn picker(bus: &Bus, idle: Duration) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_autark-files-picker"));
    command
        .args(["--idle", &idle.as_millis().to_string()])
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("HOME", bus.root.path())
        .env("XDG_STATE_HOME", bus.root.path().join("state"))
        .env("XDG_CONFIG_HOME", bus.root.path().join("config"));
    command
}

fn owned(connection: &Connection) -> bool {
    let bus = block_on(zbus::fdo::DBusProxy::new(connection)).unwrap();
    block_on(bus.name_has_owner(NAME.try_into().unwrap())).unwrap()
}

/// GTK's start waits for the compositor here, for ever. The frontend, which waits for the name, must not wait for GTK.
#[test]
fn the_name_is_taken_before_gtk_starts() {
    let bus = Bus::new();
    let frontend = bus.connect();
    let runtime = bus.root.path().join("run");
    std::fs::create_dir(&runtime).unwrap();
    // A compositor that never says a word.
    let _silent = UnixListener::bind(runtime.join("wayland-0")).unwrap();
    let mut running = Killed(
        picker(&bus, Duration::from_secs(60))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("WAYLAND_DISPLAY", "wayland-0")
            .env("GDK_BACKEND", "wayland")
            .env_remove("DISPLAY")
            .spawn()
            .unwrap(),
    );
    soon("the name", || owned(&frontend).then_some(()));
    // A call made now is taken and can be closed again, though no window can be shown.
    let open = ask(&frontend, "OpenFile", 1, Options::new());
    soon("the call", || close(&frontend, 1).ok());
    assert_eq!(open.join().unwrap().unwrap().0, 2);
    assert!(running.0.try_wait().unwrap().is_none());
}

/// Stands in for the frontend's own name, and notes whatever is asked of it.
fn frontend_name(bus: &Bus) -> (Connection, Arc<Mutex<Vec<String>>>) {
    use zbus::export::futures_core::Stream;
    let connection =
        block_on(bus.builder().name("org.freedesktop.portal.Desktop").build()).unwrap();
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut messages = Box::pin(zbus::MessageStream::from(&connection));
    let noted = asked.clone();
    std::thread::spawn(move || {
        while let Some(message) =
            block_on(std::future::poll_fn(|cx| messages.as_mut().poll_next(cx)))
        {
            let Ok(message) = message else { continue };
            if message.message_type() == zbus::message::Type::MethodCall {
                noted.lock().unwrap().push(format!("{message:?}"));
            }
        }
    });
    (connection, asked)
}

#[test]
#[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
fn the_program_shows_dialogs_side_by_side_and_ends_when_idle() {
    let bus = Bus::new();
    let frontend = bus.connect();
    let (_portal, asked) = frontend_name(&bus);
    let folder = bus.root.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let mut running = Killed(picker(&bus, Duration::from_millis(700)).spawn().unwrap());
    soon("the name", || owned(&frontend).then_some(()));

    let sent = |path: &Path| {
        let mut bytes = path.as_os_str().as_bytes().to_vec();
        bytes.push(0);
        options([("current_folder", Variant::from(bytes))])
    };
    let one = ask(&frontend, "OpenFile", 1, sent(&folder));
    let two = ask(&frontend, "OpenFile", 2, Options::new());
    // One of each kind there is.
    let name = ("current_name", Variant::from("plan.md"));
    let files = (
        "files",
        Variant::from(vec![b"a\0".to_vec(), b"b\0".to_vec()]),
    );
    // Longer than a Wayland message can carry: sent on as it is, either would end every dialog.
    let long = "w".repeat(10_000);
    // Nor may anything else an app says.
    let filter = (long.clone(), vec![(0u32, long.clone())]);
    let option = (long.clone(), long.clone());
    let wordy = options([
        ("accept_label", Variant::from("w".repeat(3000))),
        ("current_name", Variant::from(long.clone())),
        ("filters", Variant::from(vec![filter.clone()])),
        ("current_filter", Variant::from(filter)),
        (
            "choices",
            Variant::from(vec![(
                long.clone(),
                long.clone(),
                vec![option],
                long.clone(),
            )]),
        ),
    ]);
    let names = vec![[long.as_bytes(), b"\0"].concat(); 20];
    let others = [
        ask_over(&frontend, "", &long, "SaveFile", 7, wordy),
        ask(
            &frontend,
            "SaveFiles",
            8,
            options([("files", Variant::from(names))]),
        ),
        ask_over(
            &frontend,
            &format!("wayland:{long}"),
            &long,
            "OpenFile",
            6,
            Options::new(),
        ),
        ask(&frontend, "SaveFile", 3, options([name])),
        ask(&frontend, "SaveFiles", 4, options([files])),
        ask(
            &frontend,
            "OpenFile",
            5,
            options([("directory", Variant::from(true))]),
        ),
    ];
    // Longer than the wait: an open dialog keeps the program.
    std::thread::sleep(Duration::from_millis(2500));
    assert!(running.0.try_wait().unwrap().is_none());
    assert!(!one.is_finished() && !two.is_finished());
    assert!(others.iter().all(|call| !call.is_finished()));
    for (n, call) in [7, 8, 6, 3, 4, 5].into_iter().zip(others) {
        close(&frontend, n).unwrap();
        assert_eq!(call.join().unwrap().unwrap().0, 2);
    }
    assert!(!one.is_finished() && !two.is_finished());
    close(&frontend, 1).unwrap();
    assert_eq!(one.join().unwrap().unwrap().0, 2);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!two.is_finished(), "the other dialog stays");
    let last = Instant::now();
    close(&frontend, 2).unwrap();
    assert_eq!(two.join().unwrap().unwrap().0, 2);

    // The wait is counted from the end of the last dialog.
    std::thread::sleep(Duration::from_millis(600).saturating_sub(last.elapsed()));
    assert!(owned(&frontend));
    // systemd ends a service of its type that let go of its name. The program takes its leave all the same.
    soon("the name to go", || (!owned(&frontend)).then_some(()));
    let pid = running.0.id().to_string();
    assert!(Command::new("kill").arg(pid).status().unwrap().success());
    let status = soon("the program to end", || running.0.try_wait().unwrap());
    assert!(status.success(), "{status}");
    assert!(!owned(&frontend));
    assert_eq!(*asked.lock().unwrap(), [""; 0], "it asked the frontend");
}
