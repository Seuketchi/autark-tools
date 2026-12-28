//! The helper as its callers see it, on a bus of the test's own with a fake polkitd and a made-up /sys. The system's bus,
//! polkit and hardware are never touched.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::OwnedVariant;

use crate::Helper;
use crate::holds::LEASE;
use crate::holds::tests::Fake;
use crate::policy::{COOLER_BOOST, FAN_MODE, POWER_LIMITS, TCC_OFFSET};

const NAME: &str = "org.autark.Hardware1";
const PATH: &str = "/org/autark/Hardware1";

const CONFIG: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:path=BUS</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

/// polkitd's answer, and what it was asked: the action, and whether it might prompt.
#[derive(Clone)]
struct FakeAuthority {
    allow: Arc<Mutex<bool>>,
    asked: Arc<Mutex<Vec<(String, u32)>>>,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl FakeAuthority {
    fn check_authorization(
        &self,
        _subject: (String, HashMap<String, OwnedVariant>),
        action_id: String,
        _details: HashMap<String, String>,
        flags: u32,
        _cancellation_id: String,
    ) -> (bool, bool, HashMap<String, String>) {
        self.asked.lock().unwrap().push((action_id, flags));
        (*self.allow.lock().unwrap(), false, HashMap::new())
    }
}

/// Passes on what comes from `from` to `to`, until `stalled`: from then on nothing arrives and nothing is closed.
fn relay(mut from: UnixStream, mut to: UnixStream, stalled: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut bytes = [0; 4096];
        while let Ok(count) = from.read(&mut bytes) {
            while stalled.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
            if count == 0 || to.write_all(&bytes[..count]).is_err() {
                break;
            }
        }
        let _ = to.shutdown(std::net::Shutdown::Both);
    });
}

/// Another way to the bus at `bus`, for one connection, that can be made to stall.
fn way_in(bus: &Path, stalled: &Arc<AtomicBool>) -> String {
    let path = bus.with_extension("relay");
    let listener = UnixListener::bind(&path).unwrap();
    let (bus, stalled) = (UnixStream::connect(bus).unwrap(), stalled.clone());
    std::thread::spawn(move || {
        let (caller, _) = listener.accept().unwrap();
        relay(
            caller.try_clone().unwrap(),
            bus.try_clone().unwrap(),
            stalled.clone(),
        );
        relay(bus, caller, stalled);
    });
    format!("unix:path={}", path.display())
}

/// A private bus with the helper and the fake polkitd on it.
struct Bus {
    daemon: Child,
    address: String,
    authority: FakeAuthority,
    helper: zbus::Connection,
    /// Once true, the helper hears nothing more from the bus, and its calls get no answer.
    stalled: Arc<AtomicBool>,
    _polkitd: zbus::Connection,
    fake: Fake,
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

impl Bus {
    fn new(name: &str) -> Bus {
        let fake = Fake::new(&format!("bus-{name}"));
        let config = fake.root.join("bus.conf");
        let socket = fake.root.join("bus");
        std::fs::write(
            &config,
            CONFIG.replace("BUS", &socket.display().to_string()),
        )
        .unwrap();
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
        let address = address.trim().to_owned();
        let authority = FakeAuthority {
            allow: Arc::new(Mutex::new(true)),
            asked: Arc::default(),
        };
        let polkitd = zbus::block_on(
            zbus::connection::Builder::address(address.as_str())
                .serve_at("/org/freedesktop/PolicyKit1/Authority", authority.clone())
                .name("org.freedesktop.PolicyKit1")
                .build(),
        )
        .unwrap();
        let stalled = Arc::new(AtomicBool::new(false));
        let helper = zbus::block_on(
            zbus::connection::Builder::address(way_in(&socket, &stalled).as_str())
                .serve_at(PATH, Helper::new(&fake.sys(), &fake.state()))
                .name(NAME)
                .build(),
        )
        .unwrap();
        Bus {
            daemon,
            address,
            authority,
            helper,
            stalled,
            _polkitd: polkitd,
            fake,
        }
    }

    fn connect(&self) -> zbus::Connection {
        zbus::block_on(zbus::connection::Builder::address(self.address.as_str()).build()).unwrap()
    }

    /// What the helper's own loop does every few seconds, as if it were `now`; says whether it would then exit.
    fn look(&self, now: Instant) -> bool {
        let connection = self.helper.clone();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            zbus::block_on(async {
                let iface = connection
                    .object_server()
                    .interface::<_, Helper>(PATH)
                    .await
                    .unwrap();
                let helper = iface.get().await;
                helper.end_holds(&connection, now).await;
                *helper.called.lock().unwrap() = Instant::now() - Duration::from_secs(3600);
                let _ = send.send(helper.idle());
            })
        });
        receive
            .recv_timeout(Duration::from_secs(20))
            .expect("the helper's loop is stuck")
    }

    /// Looks until the bus has noticed that a caller left.
    fn look_until(&self, path: &str, value: &str) {
        let end = Instant::now() + Duration::from_secs(10);
        while self.fake.get(path) != value {
            assert!(Instant::now() < end, "{path} never went to {value}");
            self.look(Instant::now());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Calls the helper; an error comes back as its D-Bus name.
fn call(from: &zbus::Connection, method: &str, args: &[&str]) -> Result<(), String> {
    let reply = zbus::block_on(async {
        match args {
            [path] => {
                from.call_method(Some(NAME), PATH, Some(NAME), method, path)
                    .await
            }
            [path, value] => {
                from.call_method(Some(NAME), PATH, Some(NAME), method, &(path, value))
                    .await
            }
            _ => unreachable!(),
        }
    });
    reply.map(|_| ()).map_err(|error| {
        let text = error.to_string();
        text.split(": ").next().unwrap_or_default().to_owned()
    })
}

const DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const UNAUTHORIZED: &str = "org.freedesktop.DBus.Error.AuthFailed";

#[test]
fn a_hold_lasts_until_its_caller_releases_it() {
    let bus = Bus::new("release");
    let engine = bus.connect();
    call(&engine, "Hold", &[COOLER_BOOST, "on"]).unwrap();
    assert_eq!(bus.fake.get(COOLER_BOOST), "on");
    // No calls for an hour, and it still doesn't exit while something is held.
    assert!(!bus.look(Instant::now()));
    assert_eq!(
        call(&bus.connect(), "Release", &[COOLER_BOOST]),
        Err(DENIED.to_owned())
    );
    call(&engine, "Release", &[COOLER_BOOST]).unwrap();
    assert_eq!(bus.fake.get(COOLER_BOOST), "off");
    assert_eq!(bus.fake.get(FAN_MODE), "silent");
    assert!(bus.look(Instant::now()));
}

#[test]
fn a_caller_that_leaves_the_bus_has_its_settings_put_back() {
    let bus = Bus::new("gone");
    let engine = bus.connect();
    call(&engine, "Hold", &[COOLER_BOOST, "on"]).unwrap();
    call(&engine, "Hold", &[POWER_LIMITS[0], "35000000"]).unwrap();
    zbus::block_on(engine.close()).unwrap();
    bus.look_until(COOLER_BOOST, "off");
    assert_eq!(bus.fake.get(FAN_MODE), "auto");
    assert_eq!(bus.fake.get(POWER_LIMITS[0]), "120000000");
    assert!(bus.look(Instant::now()));
}

#[test]
fn a_caller_started_again_can_hold_what_it_held_before() {
    let bus = Bus::new("again");
    let engine = bus.connect();
    call(&engine, "Hold", &[POWER_LIMITS[0], "25000000"]).unwrap();
    let next = bus.connect();
    assert_eq!(
        call(&next, "Hold", &[POWER_LIMITS[0], "45000000"]),
        Err(DENIED.to_owned())
    );
    zbus::block_on(engine.close()).unwrap();
    // The bus may take a moment to see it go; nothing looks at the holds but the call itself.
    let end = Instant::now() + Duration::from_secs(10);
    while let Err(error) = call(&next, "Hold", &[POWER_LIMITS[0], "45000000"]) {
        assert!(Instant::now() < end, "{error}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(bus.fake.get(POWER_LIMITS[0]), "45000000");
    call(&next, "Release", &[POWER_LIMITS[0]]).unwrap();
    assert_eq!(bus.fake.get(POWER_LIMITS[0]), "120000000");
}

#[test]
fn a_lease_ends_even_when_the_bus_does_not_answer() {
    let mut bus = Bus::new("lease");
    let engine = bus.connect();
    call(&engine, "Hold", &[TCC_OFFSET, "10"]).unwrap();
    let held = Instant::now();
    bus.look(held);
    assert_eq!(bus.fake.get(TCC_OFFSET), "10");
    bus.daemon.kill().unwrap();
    bus.daemon.wait().unwrap();
    bus.look(held + LEASE);
    assert_eq!(bus.fake.get(TCC_OFFSET), "3");
}

#[test]
fn a_bus_that_stalls_neither_stops_the_loop_nor_keeps_a_lease_alive() {
    let bus = Bus::new("stalled");
    let engine = bus.connect();
    call(&engine, "Hold", &[POWER_LIMITS[0], "35000000"]).unwrap();
    let held = Instant::now();
    bus.stalled.store(true, Ordering::Relaxed);
    // Nobody can say whether the caller is still there, so its lease decides.
    bus.look(held);
    assert_eq!(bus.fake.get(POWER_LIMITS[0]), "35000000");
    bus.look(held + LEASE);
    assert_eq!(bus.fake.get(POWER_LIMITS[0]), "120000000");
}

#[test]
fn a_setting_written_by_hand_ends_the_hold_and_stays() {
    let bus = Bus::new("by-hand");
    let engine = bus.connect();
    call(&engine, "Hold", &[TCC_OFFSET, "10"]).unwrap();
    call(&bus.connect(), "WriteSetting", &[TCC_OFFSET, "5"]).unwrap();
    assert_eq!(bus.fake.get(TCC_OFFSET), "5");
    call(&engine, "Release", &[TCC_OFFSET]).unwrap();
    assert!(bus.look(Instant::now() + LEASE));
    assert_eq!(bus.fake.get(TCC_OFFSET), "5");
}

#[test]
fn a_hold_is_forgotten_only_by_its_caller_and_only_once_the_setting_was_changed() {
    let bus = Bus::new("forget");
    let engine = bus.connect();
    let path = POWER_LIMITS[0];
    call(&engine, "Hold", &[path, "15000000"]).unwrap();
    let asked = bus.authority.asked.lock().unwrap().len();
    assert_eq!(call(&engine, "Forget", &[path]), Err(FAILED.to_owned()));
    bus.fake.put(path, "55000000\n");
    assert_eq!(
        call(&bus.connect(), "Forget", &[path]),
        Err(DENIED.to_owned())
    );
    call(&engine, "Forget", &[path]).unwrap();
    assert_eq!(bus.authority.asked.lock().unwrap().len(), asked);
    // Neither the lease, nor the caller leaving, nor a helper that starts again brings the old value back.
    assert!(bus.look(Instant::now() + LEASE));
    zbus::block_on(engine.close()).unwrap();
    assert!(bus.look(Instant::now()));
    drop(Helper::new(&bus.fake.sys(), &bus.fake.state()));
    assert_eq!(bus.fake.get(path), "55000000");
}

#[test]
fn polkit_decides_and_a_hold_never_prompts() {
    let bus = Bus::new("polkit");
    let caller = bus.connect();
    *bus.authority.allow.lock().unwrap() = false;
    for method in ["Hold", "WriteSetting"] {
        assert_eq!(
            call(&caller, method, &[COOLER_BOOST, "on"]),
            Err(UNAUTHORIZED.to_owned())
        );
    }
    assert_eq!(bus.fake.get(COOLER_BOOST), "off");
    let action = "org.autark.hardware.write-setting".to_owned();
    assert_eq!(
        *bus.authority.asked.lock().unwrap(),
        [(action.clone(), 0), (action, 1)]
    );
    // What the short list refuses never gets as far as polkit.
    *bus.authority.allow.lock().unwrap() = true;
    for (method, path, value) in [
        ("Hold", TCC_OFFSET, "21"),
        ("Hold", FAN_MODE, "auto"),
        ("WriteSetting", TCC_OFFSET, "4"),
        ("WriteSetting", POWER_LIMITS[0], "45000000"),
    ] {
        assert_eq!(
            call(&caller, method, &[path, value]),
            Err(INVALID.to_owned()),
            "{method} {path}"
        );
    }
    assert_eq!(bus.authority.asked.lock().unwrap().len(), 2);
}

#[test]
fn a_helper_that_starts_puts_back_what_the_last_one_held() {
    let bus = Bus::new("restart");
    let engine = bus.connect();
    call(&engine, "Hold", &[COOLER_BOOST, "on"]).unwrap();
    // As a second process would start after the first was killed: the file is all it has.
    let next = Helper::new(&bus.fake.sys(), &bus.fake.state());
    assert_eq!(bus.fake.get(COOLER_BOOST), "off");
    assert_eq!(bus.fake.get(FAN_MODE), "auto");
    assert!(next.holds.lock().unwrap().holders().is_empty());
}
