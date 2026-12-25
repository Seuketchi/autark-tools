//! The manager end to end, with a fake openvpn (examples/fake_openvpn.rs) in place of the real one: connect, asked for
//! a code, answer, connected, disconnect. D-Bus and polkit aren't here; the manager is all that's below them.

use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autark_vpn_helper::manager::{Config, Event, Manager, State};
use autark_vpn_helper::trust;
use autark_vpn_helper::wg_net::Host;

fn fake_openvpn() -> PathBuf {
    // target/debug/deps/e2e-… → target/debug/examples/fake_openvpn, which `cargo test` builds.
    let exe = std::env::current_exe().unwrap();
    // Cargo keeps test programs under target/<profile>/deps, or deeper under
    // build/<crate>/<hash>/ when a separate build directory is in use; the
    // examples are always in target/<profile>/examples.
    let fake = exe
        .ancestors()
        .map(|dir| dir.join("examples/fake_openvpn"))
        .find(|path| path.exists())
        .unwrap_or_else(|| {
            exe.parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("examples/fake_openvpn")
        });
    assert!(
        fake.exists(),
        "{} isn't built: run the whole `cargo test -p autark-vpn-helper`, which builds the examples",
        fake.display()
    );
    fake
}

struct Setup {
    _root: tempfile::TempDir,
    home: PathBuf,
    run: PathBuf,
    uid: u32,
    manager: Arc<Manager>,
    events: Receiver<Event>,
}

/// The fake is the test's own, so it can't be root's: trusted here, and here only.
fn any_openvpn(path: &Path) -> Result<PathBuf, String> {
    Ok(path.to_owned())
}

fn setup(profile: &str, dns_updown: &Path) -> Setup {
    setup_with(profile, dns_updown, any_openvpn)
}

fn setup_with(
    profile: &str,
    dns_updown: &Path,
    trust_openvpn: fn(&Path) -> Result<PathBuf, String>,
) -> Setup {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let folder = home.join(".config/openvpn/work");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("work.ovpn"), profile).unwrap();
    std::fs::write(folder.join("ca.crt"), "THE CA\n").unwrap();
    let auth = folder.join("auth");
    std::fs::write(&auth, "me\npw\n").unwrap();
    std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
    let run = root.path().join("run");
    std::fs::create_dir(&run).unwrap();
    let uid = std::fs::metadata(&home).unwrap().uid();
    let (send, events) = channel();
    let send = Mutex::new(send);
    let manager = Manager::new(
        Config {
            openvpn: fake_openvpn(),
            run_dir: run.clone(),
            dns_updown: dns_updown.to_owned(),
            trust_openvpn,
            // No WireGuard profile here (tests/wireguard.rs has those): nothing of the system's is named.
            wireguard: Host {
                networkctl: root.path().join("no-networkctl"),
                trust: any_openvpn,
                units: root.path().join("units"),
                group: None,
                sys_net: root.path().join("net"),
                proc_net: root.path().join("proc"),
                resolve: |endpoint| Err(format!("{endpoint} isn't looked up here")),
                probe: Arc::new(|_, _| {}),
                trial: Duration::ZERO,
                appear: Duration::ZERO,
            },
        },
        move |event| {
            let _ = send.lock().unwrap().send(event);
        },
    );
    Setup {
        _root: root,
        home,
        run,
        uid,
        manager,
        events,
    }
}

/// Waits for an event `matches` takes, past any other.
fn wait_for(events: &Receiver<Event>, what: &str, matches: impl Fn(&Event) -> bool) -> Event {
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no {what} came"));
        if matches(&event) {
            return event;
        }
    }
}

fn state_is(state: State) -> impl Fn(&Event) -> bool {
    move |event| matches!(event, Event::State { state: s, .. } if *s == state)
}

const PROFILE: &str = "client\nremote vpn.example.com 1194\nca ca.crt\nauth-user-pass\nstatic-challenge \"Enter code\" 1\n";

#[test]
fn connect_ask_answer_connected_disconnect() {
    let s = setup(PROFILE, Path::new("/bin/sh"));
    s.manager.connect(s.uid, &s.home, "work", ":1.42").unwrap();

    let Event::NeedsInput {
        listener,
        name,
        request,
    } = wait_for(&s.events, "NeedsInput", |e| {
        matches!(e, Event::NeedsInput { .. })
    })
    else {
        unreachable!()
    };
    assert_eq!((listener.as_str(), name.as_str()), (":1.42", "work"));
    // The saved login answers the username and password; only the code is asked.
    assert_eq!(request.fields, ["code"]);
    assert_eq!(request.prompt, "Enter code");
    assert!(request.echo);
    wait_for(&s.events, "needs-input", state_is(State::NeedsInput));
    assert_eq!(
        s.manager.list(s.uid, &s.home),
        [("work".to_owned(), "needs-input".to_owned(), true)]
    );

    // Asked again, it asks again, to whoever asks now.
    s.manager.connect(s.uid, &s.home, "work", ":1.43").unwrap();
    assert!(matches!(
        wait_for(&s.events, "NeedsInput again", |e| matches!(e, Event::NeedsInput { .. })),
        Event::NeedsInput { listener, .. } if listener == ":1.43"
    ));

    // Nobody else answers for it, stops it, or starts their own vpn-work.
    assert!(s.manager.answer(s.uid + 1, "work", &["1".into()]).is_err());
    assert!(s.manager.disconnect(s.uid + 1, "work").is_err());
    assert!(
        s.manager
            .connect(s.uid + 1, &s.home, "work", ":1.9")
            .unwrap_err()
            .contains("someone else")
    );
    assert!(s.manager.answer(s.uid, "work", &[]).is_err());

    s.manager.answer(s.uid, "work", &["123".into()]).unwrap();
    wait_for(&s.events, "connected", state_is(State::Connected));
    assert_eq!(
        s.manager.list(s.uid, &s.home),
        [("work".to_owned(), "connected".to_owned(), true)]
    );
    assert!(
        s.manager
            .connect(s.uid, &s.home, "work", ":1.42")
            .unwrap_err()
            .contains("already connected")
    );

    s.manager.disconnect(s.uid, "work").unwrap();
    let gone = wait_for(&s.events, "disconnected", state_is(State::Disconnected));
    // Every state is its owner's, for the bus to send to that user alone.
    assert!(matches!(gone, Event::State { owner, .. } if owner == s.uid));
    // Gone once reaped: a late Disconnect finds no tunnel, so nothing is signalled.
    assert!(s.manager.disconnect(s.uid, "work").is_err());
    assert!(s.manager.idle());
    assert!(
        !s.run.join("work").exists(),
        "the tunnel's folder is cleaned up"
    );

    let log = std::fs::read_to_string(s.run.join("vpn-work.log")).unwrap();
    let sh = Path::new("/bin/sh").canonicalize().unwrap();
    for expected in [
        "--dev vpn-work --dev-type tun".to_owned(),
        format!("--script-security 2 --dns-updown {}", sh.display()),
        "unix --management-query-passwords --management-hold --auth-retry interact".to_owned(),
        // The server can't change how much is logged; these come first, so a profile's own can't come before them.
        "args: --pull-filter ignore verb --pull-filter ignore mute --config".to_owned(),
        // A pushed route that covers the server can't take the tunnel's own packets into it.
        "--redirect-private".to_owned(),
        // What the server pushes and the routes openvpn adds reach the journal.
        "--verb 3".to_owned(),
        "env: [\"PATH\"]".to_owned(),
        "config: ca file-0".to_owned(),
        "file-0: THE CA".to_owned(),
        "got: state on".to_owned(),
        "got: username \"Auth\" \"me\"".to_owned(),
        // SCRV1:base64("pw"):base64("123")
        "got: password \"Auth\" \"SCRV1:cHc=:MTIz\"".to_owned(),
        // …which openvpn reads back as the saved login and the code.
        "login: username=\"me\" password=\"pw\" response=\"123\"".to_owned(),
        "got: signal SIGTERM".to_owned(),
    ] {
        assert!(log.contains(&expected), "{expected} not in:\n{log}");
    }
    assert!(!log.contains("invalid:"), "{log}");
}

/// Waits for the tunnel to end, and gives why.
fn ended(events: &Receiver<Event>) -> String {
    match wait_for(events, "disconnected", state_is(State::Disconnected)) {
        Event::State { detail, .. } => detail,
        _ => unreachable!(),
    }
}

#[test]
fn a_login_typed_in_reaches_openvpn_as_typed() {
    let s = setup(PROFILE, Path::new("/bin/sh"));
    std::fs::remove_file(s.home.join(".config/openvpn/work/auth")).unwrap();
    s.manager.connect(s.uid, &s.home, "work", ":1.42").unwrap();
    let Event::NeedsInput { request, .. } = wait_for(&s.events, "NeedsInput", |e| {
        matches!(e, Event::NeedsInput { .. })
    }) else {
        unreachable!()
    };
    assert_eq!(request.fields, ["username", "password", "code"]);
    let typed = [r#"a "b" \c"#, r#"p\"w ' \"#, "12 34"];
    s.manager
        .answer(s.uid, "work", &typed.map(String::from))
        .unwrap();
    wait_for(&s.events, "connected", state_is(State::Connected));
    s.manager.disconnect(s.uid, "work").unwrap();
    ended(&s.events);
    let log = std::fs::read_to_string(s.run.join("vpn-work.log")).unwrap();
    let expected = format!(
        "login: username={:?} password={:?} response={:?}",
        typed[0], typed[1], typed[2]
    );
    assert!(log.contains(&expected), "{expected} not in:\n{log}");
    assert!(!log.contains("invalid:"), "{log}");
}

#[test]
fn cancelling_the_prompt_isnt_reported_as_an_error() {
    // Closing the prompt disconnects; openvpn, stopped while it waits for the login, says "could not read Auth
    // username/password/ok/string from management interface" and exits 1. The person asked for that: it's no failure.
    let s = setup(PROFILE, Path::new("/bin/sh"));
    s.manager.connect(s.uid, &s.home, "work", ":1.42").unwrap();
    wait_for(&s.events, "needs-input", state_is(State::NeedsInput));
    s.manager.disconnect(s.uid, "work").unwrap();
    assert_eq!(ended(&s.events), "");
    assert!(s.manager.idle());
}

#[test]
fn openvpns_own_failure_is_the_reason_it_stopped() {
    // fake_openvpn fails as openvpn does when it can't go on if the profile's server is `fatal.invalid`.
    let s = setup(
        "client\nremote fatal.invalid 1194\nauth-user-pass\n",
        Path::new("/bin/sh"),
    );
    s.manager.connect(s.uid, &s.home, "work", ":1.42").unwrap();
    assert_eq!(
        ended(&s.events),
        "Cannot open TUN/TAP dev /dev/net/tun: No such device"
    );
    assert!(s.manager.idle());
}

#[test]
fn text_from_the_server_that_isnt_utf8_doesnt_stop_the_reading() {
    // fake_openvpn sends a line that isn't UTF-8 first if the profile's server is `garbled.invalid`. Read strictly, it
    // ended the reading: no question reached the person, and the tunnel couldn't be stopped.
    let s = setup(
        "client\nremote garbled.invalid 1194\nca ca.crt\nauth-user-pass\nstatic-challenge \"Enter code\" 1\n",
        Path::new("/bin/sh"),
    );
    s.manager.connect(s.uid, &s.home, "work", ":1.42").unwrap();
    wait_for(&s.events, "NeedsInput", |e| {
        matches!(e, Event::NeedsInput { .. })
    });
    s.manager.answer(s.uid, "work", &["123".into()]).unwrap();
    wait_for(&s.events, "connected", state_is(State::Connected));
    s.manager.disconnect(s.uid, "work").unwrap();
    assert_eq!(ended(&s.events), "");
    assert!(s.manager.idle());
}

#[test]
fn an_openvpn_that_stops_talking_is_stopped() {
    // fake_openvpn closes its socket and runs on for a minute if the profile's server is `mute.invalid`. Nothing
    // could stop it then, so the helper does, at once, and says why.
    let s = setup(
        "client\nremote mute.invalid 1194\nauth-user-pass\n",
        Path::new("/bin/sh"),
    );
    s.manager.connect(s.uid, &s.home, "work", ":1.42").unwrap();
    assert_eq!(
        ended(&s.events),
        "openvpn stopped answering, so it was stopped"
    );
    assert!(s.manager.idle());
    assert!(!s.run.join("work").exists());
}

#[test]
fn files_named_by_absolute_path_in_the_profiles_folder_are_read() {
    let s = setup(PROFILE, Path::new("/bin/sh"));
    let folder = s.home.join(".config/openvpn/work");
    std::fs::write(
        folder.join("work.ovpn"),
        format!(
            "client\nremote vpn.example.com 1194\nca '{}'\nauth-user-pass\nstatic-challenge \"Enter code\" 1\n",
            folder.join("ca.crt").display()
        ),
    )
    .unwrap();
    s.manager.connect(s.uid, &s.home, "work", ":1.42").unwrap();
    wait_for(&s.events, "needs-input", state_is(State::NeedsInput));
    s.manager.disconnect(s.uid, "work").unwrap();
    ended(&s.events);
    let log = std::fs::read_to_string(s.run.join("vpn-work.log")).unwrap();
    assert!(log.contains("config: ca file-0"), "{log}");
    assert!(log.contains("file-0: THE CA"), "{log}");
}

#[test]
fn files_named_by_absolute_path_outside_the_folder_are_refused() {
    let s = setup(PROFILE, Path::new("/bin/sh"));
    let folder = s.home.join(".config/openvpn/work");
    let outside = s.home.join("ca.crt");
    std::fs::write(&outside, "NOT THE PROFILE'S").unwrap();
    std::fs::create_dir(folder.join("keys")).unwrap();
    std::fs::write(folder.join("keys/ca.crt"), "IN A FOLDER").unwrap();
    symlink(&outside, folder.join("link.crt")).unwrap();
    for path in [
        "/etc/passwd".to_owned(),
        outside.display().to_string(),
        folder.join("keys/ca.crt").display().to_string(),
        format!("{}/../work/ca.crt", folder.display()),
        folder.join("link.crt").display().to_string(),
    ] {
        std::fs::write(
            folder.join("work.ovpn"),
            format!("client\nremote vpn.example.com 1194\nca '{path}'\n"),
        )
        .unwrap();
        let error = s
            .manager
            .connect(s.uid, &s.home, "work", ":1.42")
            .unwrap_err();
        assert!(
            error.contains("isn't a file in the profile's folder") || error.contains("link"),
            "{path}: {error}"
        );
        assert!(s.manager.idle());
        assert!(!s.run.join("vpn-work.log").exists());
    }
}

#[test]
fn a_profile_that_runs_code_is_never_started() {
    let s = setup("client\nup evil.sh\n", Path::new("/bin/sh"));
    let error = s
        .manager
        .connect(s.uid, &s.home, "work", ":1.42")
        .unwrap_err();
    assert!(error.contains("“up” runs a program"), "{error}");
    assert!(s.manager.idle());
    assert!(!s.run.join("work").exists());
    assert!(!s.run.join("vpn-work.log").exists());
}

#[test]
fn an_untrusted_dns_updown_stops_the_connect() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("dns-updown");
    std::fs::write(&script, "#!/bin/sh\n").unwrap();
    let s = setup(PROFILE, &script);
    let error = s
        .manager
        .connect(s.uid, &s.home, "work", ":1.42")
        .unwrap_err();
    assert!(error.contains("dns-updown can't be trusted"), "{error}");
    assert!(s.manager.idle());
}

#[test]
fn an_openvpn_that_isnt_roots_is_never_run() {
    let s = setup_with(PROFILE, Path::new("/bin/sh"), trust::root_owned);
    let error = s
        .manager
        .connect(s.uid, &s.home, "work", ":1.42")
        .unwrap_err();
    assert!(error.contains("openvpn can't be trusted"), "{error}");
    assert!(s.manager.idle());
    assert!(!s.run.join("vpn-work.log").exists());
}

#[test]
fn a_linked_profile_folder_and_bad_names_are_refused() {
    let s = setup(PROFILE, Path::new("/bin/sh"));
    let profiles = s.home.join(".config/openvpn");
    symlink(profiles.join("work"), profiles.join("other")).unwrap();
    let error = s
        .manager
        .connect(s.uid, &s.home, "other", ":1.42")
        .unwrap_err();
    assert!(error.contains("link"), "{error}");
    assert!(
        s.manager
            .connect(s.uid, &s.home, "../work", ":1.42")
            .is_err()
    );
    // The listing leaves the link out too.
    assert_eq!(
        s.manager.list(s.uid, &s.home),
        [("work".to_owned(), "disconnected".to_owned(), true)]
    );
    assert!(s.manager.idle());
}
