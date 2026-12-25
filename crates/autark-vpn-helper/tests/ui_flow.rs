//! What the GUIs see of the helper, through the client they use: `client::follow` and the proxy on a private bus, with
//! examples/fake_vpn there in the helper's place (the real manager, driving examples/fake_openvpn). States map as the
//! GUIs show them, a prompt comes to the one who connected and its answer connects, and a closed or refused password
//! prompt comes back as the failure the GUI acts on.

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use autark_vpn_helper::client::{self, Ask, Failure, Prompt, State, Update};

fn example(name: &str) -> PathBuf {
    // `cargo test` builds the examples into target/<profile>/examples. The test program sits in
    // target/<profile>/deps, or deeper under build/<crate>/<hash>/ when a separate build directory is in use.
    let exe = std::env::current_exe().unwrap();
    let path = exe
        .ancestors()
        .map(|dir| dir.join("examples").join(name))
        .find(|path| path.exists())
        .unwrap_or_else(|| {
            exe.parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("examples")
                .join(name)
        });
    assert!(
        path.exists(),
        "{} isn't built: run the whole `cargo test -p autark-vpn-helper`, which builds the examples",
        path.display()
    );
    path
}

/// Kills its process when the test ends, however it ends.
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The bus's socket goes in the folder put for `FOLDER`, the test's own.
const CONFIG: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:dir=FOLDER</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

const PROFILE: &str = "client\nremote vpn.example.com 1194\nca ca.crt\nauth-user-pass\nstatic-challenge \"Enter code\" 1\n";

struct Bus {
    root: tempfile::TempDir,
    address: String,
    _daemon: Killed,
}

impl Bus {
    /// A bus of the test's own, and a home with one profile, `work`, whose login is saved, so only its code is asked.
    fn new() -> Bus {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("bus.conf");
        let socket_in = root.path().display().to_string();
        std::fs::write(&config, CONFIG.replace("FOLDER", &socket_in)).unwrap();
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
        let folder = root.path().join("home/.config/openvpn/work");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("work.ovpn"), PROFILE).unwrap();
        std::fs::write(folder.join("ca.crt"), "THE CA\n").unwrap();
        let auth = folder.join("auth");
        std::fs::write(&auth, "me\npw\n").unwrap();
        std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
        Bus {
            address: address.trim().to_owned(),
            root,
            _daemon: Killed(daemon),
        }
    }

    fn home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    fn fake(&self, polkit: &str, args: &[&str]) -> Killed {
        Killed(
            Command::new(example("fake_vpn"))
                .arg("--private-bus")
                .args(args)
                .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
                .env("XDG_RUNTIME_DIR", self.root.path())
                .env("HOME", self.home())
                .env("FAKE_VPN_POLKIT", polkit)
                .spawn()
                .expect("fake_vpn"),
        )
    }

    fn connection(&self) -> zbus::Connection {
        async_io::block_on(async {
            zbus::connection::Builder::address(self.address.as_str())
                .build()
                .await
                .unwrap()
        })
    }
}

/// Waits until the helper's name is owned, or isn't: what a GUI hears of it can come twice when a fake starts as the
/// follower does, so the bus is asked.
fn owned(connection: &zbus::Connection, want: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let bus = async_io::block_on(zbus::fdo::DBusProxy::new(connection)).unwrap();
    while Instant::now() < deadline {
        let name = zbus::names::BusName::try_from(client::NAME).unwrap();
        if async_io::block_on(bus.name_has_owner(name)).unwrap_or(false) == want {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "the helper's name was never {}",
        if want { "owned" } else { "free" }
    );
}

/// What `follow` says on `connection`, as it says it.
fn follow(connection: &zbus::Connection) -> Receiver<Update> {
    let (send, updates) = channel();
    let connection = connection.clone();
    std::thread::spawn(move || {
        let _ = async_io::block_on(client::follow(&connection, |update| {
            let _ = send.send(update);
        }));
    });
    updates
}

fn wait_for(updates: &Receiver<Update>, what: &str, wanted: impl Fn(&Update) -> bool) -> Update {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match updates.recv_timeout(left) {
            Ok(update) if wanted(&update) => return update,
            Ok(update) => seen.push(update),
            Err(_) => break,
        }
    }
    panic!("no {what}; saw {seen:?}");
}

fn one(name: &'static str, state: State) -> impl Fn(&Update) -> bool {
    move |update| matches!(update, Update::One { name: n, state: s, .. } if n == name && *s == state)
}

fn call<T>(future: impl Future<Output = zbus::Result<T>>) -> Result<T, Failure> {
    async_io::block_on(future).map_err(|error| Failure::of(&error))
}

#[test]
fn connect_asks_for_the_code_and_the_answer_connects() {
    let bus = Bus::new();
    let connection = bus.connection();
    let updates = follow(&connection);
    let vpn = async_io::block_on(client::proxy(&connection)).unwrap();

    // The helper comes onto the bus: what's up is listed, and nothing is.
    let fake = bus.fake("", &[]);
    assert_eq!(
        wait_for(&updates, "a list", |u| matches!(u, Update::All(_))),
        Update::All(Vec::new())
    );

    call(vpn.connect("work")).unwrap();
    let Update::Asks(prompt) = wait_for(&updates, "a prompt", |u| matches!(u, Update::Asks(_)))
    else {
        unreachable!()
    };
    assert_eq!(
        prompt,
        Prompt {
            name: "work".into(),
            kind: "challenge".into(),
            prompt: "Enter code".into(),
            fields: vec!["code".into()],
            echo: true,
        }
    );
    assert_eq!(prompt.title(), "Code for work");
    wait_for(&updates, "waiting", one("work", State::NeedsInput));
    assert_eq!(client::label(State::NeedsInput), "Waiting for you");

    // An answer the prompt wouldn't take never goes; the one it takes connects.
    assert!(prompt.check(&[String::new()]).is_err());
    let answer = vec!["123456".to_owned()];
    prompt.check(&answer).unwrap();
    call(vpn.answer("work", &["123456"])).unwrap();
    wait_for(&updates, "connected", one("work", State::Connected));

    // Following afresh, as the bar does when it starts, finds it up.
    let late = bus.connection();
    let late_updates = follow(&late);
    assert_eq!(
        wait_for(&late_updates, "a list", |u| matches!(u, Update::All(_))),
        Update::All(vec![("work".into(), State::Connected)])
    );

    call(vpn.disconnect("work")).unwrap();
    wait_for(&updates, "disconnected", one("work", State::Disconnected));
    wait_for(
        &late_updates,
        "disconnected, to the other GUI too",
        one("work", State::Disconnected),
    );

    // Asked about a profile it hasn't got, it says why, in words a GUI can show.
    let Err(Failure::Refused(why)) = call(vpn.connect("nothere")) else {
        panic!("connecting a missing profile wasn't refused");
    };
    assert!(Failure::Refused(why.clone()).message().is_some(), "{why}");

    // The helper leaves, and every tunnel with it.
    drop(fake);
    assert_eq!(
        wait_for(&updates, "an empty list", |u| matches!(u, Update::All(_))),
        Update::All(Vec::new())
    );
}

#[test]
fn a_wireguard_profile_is_listed_asks_for_its_keys_and_connects() {
    const KEY: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
    let bus = Bus::new();
    let folder = bus.home().join(".config/wireguard/lab");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("lab.conf"),
        format!(
            "[Interface]\nAddress = 10.0.0.2/32\n[Peer]\nPublicKey = {KEY}\nPresharedKey = (keyring)\n\
             AllowedIPs = 10.1.0.0/16\nEndpoint = vpn.example.com:51820\n"
        ),
    )
    .unwrap();
    let connection = bus.connection();
    let updates = follow(&connection);
    let vpn = async_io::block_on(client::proxy(&connection)).unwrap();
    let _fake = bus.fake("", &[]);
    wait_for(&updates, "a list", |u| matches!(u, Update::All(_)));
    let listed = call(vpn.list()).unwrap();
    assert!(listed.contains(&("lab".into(), "disconnected".into(), false)), "{listed:?}");

    call(vpn.connect("lab")).unwrap();
    let Update::Asks(prompt) = wait_for(&updates, "a prompt", |u| matches!(u, Update::Asks(_))) else {
        unreachable!()
    };
    assert_eq!(prompt.kind, "private-key");
    assert_eq!(prompt.fields, ["private-key", "preshared-key"]);
    call(vpn.answer("lab", &[KEY, KEY])).unwrap();
    wait_for(&updates, "connected", one("lab", State::Connected));
    call(vpn.disconnect("lab")).unwrap();
    wait_for(&updates, "disconnected", one("lab", State::Disconnected));
}

const PUBLIC: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";

/// A WireGuard profile `lab` letting `allowed` through, a preshared key and all.
fn wireguard(bus: &Bus, allowed: &str) {
    let folder = bus.home().join(".config/wireguard/lab");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("lab.conf"),
        format!(
            "[Interface]\nAddress = 10.0.0.2/32\n[Peer]\nPublicKey = {PUBLIC}\nPresharedKey = (keyring)\n\
             AllowedIPs = {allowed}\nEndpoint = vpn.example.com:51820\n"
        ),
    )
    .unwrap();
}

/// The next question.
fn question(updates: &Receiver<Update>) -> Prompt {
    let Update::Asks(prompt) = wait_for(updates, "a question", |u| matches!(u, Update::Asks(_))) else {
        unreachable!()
    };
    prompt
}

/// A GUI on a bus with the fake helper and keyring on it, having asked it to connect `lab`.
struct Gui {
    bus: Bus,
    connection: zbus::Connection,
    updates: Receiver<Update>,
    vpn: client::VpnProxy<'static>,
    _fake: Killed,
}

impl Gui {
    fn connecting(allowed: &str, fake: &[&str]) -> (Gui, Prompt) {
        let bus = Bus::new();
        wireguard(&bus, allowed);
        let connection = bus.connection();
        let updates = follow(&connection);
        let vpn = async_io::block_on(client::proxy(&connection)).unwrap();
        let _fake = bus.fake("", fake);
        wait_for(&updates, "a list", |u| matches!(u, Update::All(_)));
        call(vpn.connect("lab")).unwrap();
        let prompt = question(&updates);
        (Gui { bus, connection, updates, vpn, _fake }, prompt)
    }

    /// The keyring is on the same private bus as the helper.
    fn answer_from_keyring(&self, prompt: &Prompt) -> Result<Option<Prompt>, String> {
        async_io::block_on(client::answer_from_keyring(&self.vpn, &self.connection, &self.bus.home(), prompt))
    }

    fn answer_unlocked(&self, prompt: &Prompt, unlocked: Result<(), String>) -> Result<Option<Prompt>, String> {
        let home = self.bus.home();
        async_io::block_on(client::answer_unlocked(&self.vpn, &self.connection, &home, prompt, unlocked))
    }

    fn state(&self) -> String {
        let listed = call(self.vpn.list()).unwrap();
        listed.into_iter().find(|(name, ..)| name == "lab").unwrap().1
    }
}

#[test]
fn a_wireguard_tunnels_keys_come_from_the_keyring_with_nothing_asked() {
    let (gui, prompt) = Gui::connecting("10.1.0.0/16", &[]);
    assert_eq!(prompt.ask(), Ask::Keys);
    assert_eq!(gui.answer_from_keyring(&prompt), Ok(None));
    wait_for(&gui.updates, "connected", one("lab", State::Connected));
}

#[test]
fn a_locked_keyring_is_asked_to_unlock_before_the_keys_are_given() {
    let (gui, prompt) = Gui::connecting("10.1.0.0/16", &["locked"]);
    let locked = gui.answer_from_keyring(&prompt).unwrap().expect("something to ask");
    assert_eq!(locked.ask(), Ask::Unlock);
    assert_eq!((locked.title().as_str(), locked.buttons()), ("Unlock your keyring", ("Unlock", "Cancel")));
    assert!(locked.prompt.contains("lab") && locked.fields.is_empty(), "{locked:?}");
    assert_eq!(gui.state(), "needs-input");
    // Unlocked, as `secrets::unlock` has the service do.
    async_io::block_on(gui.connection.call_method(
        Some("org.freedesktop.secrets"),
        "/org/freedesktop/secrets",
        Some("org.freedesktop.Secret.Service"),
        "Unlock",
        &(Vec::<zbus::ObjectPath>::new(),),
    ))
    .unwrap();
    assert_eq!(gui.answer_from_keyring(&locked), Ok(None));
    wait_for(&gui.updates, "connected", one("lab", State::Connected));
}

#[test]
fn a_dismissed_unlock_drops_the_tunnel_and_says_nothing() {
    let (gui, prompt) = Gui::connecting("10.1.0.0/16", &["locked", "refuses"]);
    let locked = gui.answer_from_keyring(&prompt).unwrap().expect("something to ask");
    let unlocked = async_io::block_on(autark_accounts::secrets::unlock(&gui.connection));
    assert!(unlocked.is_err(), "{unlocked:?}");
    assert_eq!(gui.answer_unlocked(&locked, unlocked), Ok(None));
    wait_for(&gui.updates, "disconnected", one("lab", State::Disconnected));
}

#[test]
fn a_failed_unlock_drops_the_tunnel_and_says_why() {
    let (gui, prompt) = Gui::connecting("10.1.0.0/16", &["locked"]);
    let locked = gui.answer_from_keyring(&prompt).unwrap().expect("something to ask");
    let why = "the keyring: there is no default keyring; create one first".to_owned();
    assert_eq!(
        gui.answer_unlocked(&locked, Err(why)),
        Err("The VPN wasn't connected: the keyring: there is no default keyring; create one first.".to_owned())
    );
    wait_for(&gui.updates, "disconnected", one("lab", State::Disconnected));
}

#[test]
fn a_tunnel_whose_key_isnt_in_the_keyring_is_dropped_and_said_why() {
    let (gui, prompt) = Gui::connecting("10.1.0.0/16", &["keyless"]);
    let why = gui.answer_from_keyring(&prompt).unwrap_err();
    assert!(why.contains("private key") && why.ends_with('.'), "{why}");
    wait_for(&gui.updates, "disconnected", one("lab", State::Disconnected));
}

#[test]
fn keys_the_helper_turns_down_drop_the_tunnel() {
    let (gui, prompt) = Gui::connecting("10.1.0.0/16", &[]);
    // As read now, the profile gives one key fewer than the helper asked for.
    let file = gui.bus.home().join(".config/wireguard/lab/lab.conf");
    let text = std::fs::read_to_string(&file).unwrap().replace("PresharedKey = (keyring)\n", "");
    std::fs::write(&file, text).unwrap();
    let why = gui.answer_from_keyring(&prompt).unwrap_err();
    assert!(why.ends_with('.'), "{why}");
    wait_for(&gui.updates, "disconnected", one("lab", State::Disconnected));
}

#[test]
fn a_tunnel_stopped_while_its_keys_are_read_is_left_quietly() {
    for fake in [&[][..], &["keyless"]] {
        let (gui, prompt) = Gui::connecting("10.1.0.0/16", fake);
        call(gui.vpn.disconnect("lab")).unwrap();
        assert_eq!(gui.answer_from_keyring(&prompt), Ok(None), "{fake:?}");
    }
}

#[test]
fn a_question_already_answered_leaves_its_tunnel_alone() {
    let (gui, prompt) = Gui::connecting("10.1.0.0/16", &[]);
    assert_eq!(gui.answer_from_keyring(&prompt), Ok(None));
    assert_eq!(gui.answer_from_keyring(&prompt), Ok(None));
    wait_for(&gui.updates, "connected", one("lab", State::Connected));
    assert_eq!(gui.state(), "connected");
}

#[test]
fn keeping_a_tunnel_is_the_users_own_answer() {
    let (gui, prompt) = Gui::connecting("0.0.0.0/0", &["remote"]);
    assert_eq!(gui.answer_from_keyring(&prompt), Ok(None));
    let keep = question(&gui.updates);
    assert_eq!(keep.ask(), Ask::Keep);
    assert_eq!(keep.title(), "Keep lab connected?");
    assert_eq!(keep.buttons(), ("Keep connected", "Disconnect"));
    // It stays asked while the tunnel is up, and goes with it.
    for up in [State::Connecting, State::Connected, State::Reconnecting] {
        assert!(keep.still_asked(up), "{up:?}");
    }
    for gone in [State::Disconnecting, State::Disconnected] {
        assert!(!keep.still_asked(gone), "{gone:?}");
    }
    wait_for(&gui.updates, "connected", one("lab", State::Connected));
    // Nothing but the user's own click answers it: not the keyring's answer by mistake.
    assert!(gui.answer_from_keyring(&keep).is_err());
    assert_eq!(gui.state(), "connected");
    call(gui.vpn.answer("lab", &[])).unwrap();
}

#[test]
fn a_closed_password_prompt_is_not_a_refusal() {
    let bus = Bus::new();
    let connection = bus.connection();
    let updates = follow(&connection);
    let vpn = async_io::block_on(client::proxy(&connection)).unwrap();
    {
        let _fake = bus.fake("dismiss", &[]);
        owned(&connection, true);
        assert_eq!(call(vpn.connect("work")), Err(Failure::Dismissed));
        assert_eq!(
            Failure::Dismissed.message(),
            None,
            "closing the prompt is said nowhere"
        );
    }
    owned(&connection, false);
    let _fake = bus.fake("deny", &[]);
    owned(&connection, true);
    assert_eq!(call(vpn.connect("work")), Err(Failure::NotAuthorized));
    // Neither started a tunnel: whatever was heard, no tunnel moved and nothing was asked.
    std::thread::sleep(Duration::from_millis(300));
    let heard: Vec<Update> = updates.try_iter().collect();
    assert!(
        heard.iter().all(|u| *u == Update::All(Vec::new())),
        "{heard:?}"
    );
}

#[test]
fn no_helper_is_said_plainly() {
    let bus = Bus::new();
    let connection = bus.connection();
    let vpn = async_io::block_on(client::proxy(&connection)).unwrap();
    assert_eq!(call(vpn.connect("work")), Err(Failure::Unavailable));
}

#[test]
fn a_shot_can_start_with_a_wireguard_tunnel_up() {
    let bus = Bus::new();
    std::fs::remove_dir_all(bus.home().join(".config/openvpn")).unwrap();
    let folder = bus.home().join(".config/wireguard/lab");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("lab.conf"),
        "[Interface]\nAddress = 10.0.0.2\n[Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\n\
         AllowedIPs = 10.1.0.0/16\n",
    )
    .unwrap();
    let _fake = bus.fake("", &["connected"]);
    let connection = bus.connection();
    owned(&connection, true);
    let updates = follow(&connection);
    let up = |u: &Update| match u {
        Update::All(all) => all.contains(&("lab".into(), State::Connected)),
        other => one("lab", State::Connected)(other),
    };
    wait_for(&updates, "the tunnel up", up);
}

#[test]
fn a_shot_can_start_with_a_tunnel_up() {
    let bus = Bus::new();
    let _fake = bus.fake("", &["connected"]);
    let connection = bus.connection();
    let updates = follow(&connection);
    wait_for(&updates, "work connected", |update| match update {
        Update::All(tunnels) => tunnels.contains(&("work".into(), State::Connected)),
        Update::One { name, state, .. } => name == "work" && *state == State::Connected,
        Update::Asks(_) => false,
    });
}

#[test]
fn the_fake_refuses_the_live_bus() {
    let root = tempfile::tempdir().unwrap();
    let runtime = root.path().display().to_string();
    for (args, address) in [
        (&[][..], "unix:path=/tmp/private".to_owned()),
        (&["--private-bus"][..], format!("unix:path={runtime}/bus")),
    ] {
        let status = Command::new(example("fake_vpn"))
            .args(args)
            .env("DBUS_SESSION_BUS_ADDRESS", address)
            .env("XDG_RUNTIME_DIR", &runtime)
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(2), "{args:?}");
    }
}
