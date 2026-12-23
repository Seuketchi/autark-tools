//! The library against a fake laptop: a folder that stands for /sys, /proc, /dev/rfkill and the state folder, and a
//! timer that only remembers what it was asked. Nothing here reaches a real radio or systemd.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use autark_airplane::{Airplane, Error, On, TRIAL_SECONDS, Timer};

#[derive(Default)]
struct Calls {
    /// Trial name and seconds of every arm, in order.
    armed: Vec<(String, u64)>,
    disarmed: Vec<String>,
    /// What the rfkill device held, and whether the state file was there, when the last arm was asked for.
    device_at_arm: Vec<u8>,
    state_at_arm: bool,
    refuse: bool,
}

struct FakeTimer {
    root: PathBuf,
    calls: Rc<RefCell<Calls>>,
}

impl Timer for FakeTimer {
    fn arm(&self, trial: &str, seconds: u64) -> io::Result<()> {
        let mut calls = self.calls.borrow_mut();
        calls.device_at_arm = fs::read(self.root.join("dev/rfkill")).unwrap();
        calls.state_at_arm = self.root.join("state/airplane").exists();
        if calls.refuse {
            return Err(io::Error::other("Failed to connect to bus"));
        }
        calls.armed.push((trial.to_owned(), seconds));
        Ok(())
    }

    fn disarm(&self, trial: &str) {
        self.calls.borrow_mut().disarmed.push(trial.to_owned());
    }
}

struct Laptop {
    dir: tempfile::TempDir,
    calls: Rc<RefCell<Calls>>,
    air: Airplane,
}

fn put(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

const HEADER: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

/// A laptop with Wi-Fi on, Bluetooth off and a mobile modem on, nobody connected to it.
fn laptop() -> Laptop {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    radio(root, 0, "bluetooth", "hci0", true);
    radio(root, 1, "wlan", "phy0", false);
    radio(root, 2, "wwan", "wwan0", false);
    put(root, "proc/net/tcp", HEADER);
    put(root, "proc/net/tcp6", HEADER);
    put(root, "proc/uptime", "1000.50 4000.00\n");
    put(root, "proc/sys/kernel/random/boot_id", "boot-one\n");
    put(root, "dev/rfkill", "");
    let calls = Rc::new(RefCell::new(Calls::default()));
    let air = Airplane {
        sys: root.join("sys"),
        proc: root.join("proc"),
        device: root.join("dev/rfkill"),
        state: root.join("state"),
        ssh: false,
        timer: Box::new(FakeTimer { root: root.to_owned(), calls: calls.clone() }),
    };
    Laptop { dir, calls, air }
}

fn radio(root: &Path, index: u32, kind: &str, name: &str, blocked: bool) {
    let at = format!("sys/class/rfkill/rfkill{index}");
    put(root, &format!("{at}/type"), &format!("{kind}\n"));
    put(root, &format!("{at}/name"), &format!("{name}\n"));
    put(root, &format!("{at}/soft"), if blocked { "1\n" } else { "0\n" });
    put(root, &format!("{at}/hard"), "0\n");
}

impl Laptop {
    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// What the kernel would do with the events written to the device since the last call. Returns them as
    /// (index, blocked).
    fn kernel(&self) -> Vec<(u32, bool)> {
        let bytes = fs::read(self.root().join("dev/rfkill")).unwrap();
        fs::write(self.root().join("dev/rfkill"), "").unwrap();
        assert_eq!(bytes.len() % 8, 0);
        bytes
            .chunks(8)
            .map(|event| {
                let index = u32::from_ne_bytes(event[..4].try_into().unwrap());
                assert_eq!((event[4], event[5], event[7]), (0, 2, 0), "a change to one radio's soft block");
                let soft = self.root().join(format!("sys/class/rfkill/rfkill{index}/soft"));
                fs::write(soft, if event[6] == 1 { "1\n" } else { "0\n" }).unwrap();
                (index, event[6] == 1)
            })
            .collect()
    }

    /// Which radios are soft-blocked, by name.
    fn blocked(&self) -> Vec<String> {
        self.air.radios().unwrap().into_iter().filter(|r| r.soft_blocked).map(|r| r.name).collect()
    }

    fn trial(&self) -> String {
        self.calls.borrow().armed.last().unwrap().0.clone()
    }

    fn saved(&self) -> bool {
        self.root().join("state/airplane").exists()
    }

    fn connection(&self, table: &str, local: &str, state: &str) {
        let line = format!("{HEADER}   0: {local} 00000000:C000 {state} 00000000:00000000 00:00000000 00000000  1000        0 1 1\n");
        put(self.root(), &format!("proc/net/{table}"), &line);
    }
}

#[test]
fn every_radio_goes_off_and_one_that_was_off_stays_off() {
    let laptop = laptop();
    assert_eq!(laptop.air.on(false).unwrap(), On::Armed);
    laptop.kernel();
    assert_eq!(laptop.blocked(), ["hci0", "phy0", "wwan0"]);
    assert!(laptop.air.off().unwrap().is_empty());
    assert_eq!(laptop.kernel(), [(1, false), (2, false)], "only what was on is switched back");
    assert_eq!(laptop.blocked(), ["hci0"]);
    assert!(!laptop.saved());
    assert_eq!(laptop.calls.borrow().disarmed, [laptop.trial()]);
}

#[test]
fn off_without_airplane_mode_touches_nothing() {
    let laptop = laptop();
    assert!(matches!(laptop.air.off(), Err(Error::NotOn)));
    assert_eq!(laptop.kernel(), []);
}

#[test]
fn the_revert_is_armed_before_anything_is_blocked() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    let calls = laptop.calls.borrow();
    assert_eq!(calls.device_at_arm, b"", "nothing written to rfkill when the timer was asked for");
    assert!(calls.state_at_arm, "what to restore is on disk before the timer can run");
    assert_eq!(calls.armed.len(), 1);
    assert_eq!(calls.armed[0].1, TRIAL_SECONDS);
    assert_eq!(TRIAL_SECONDS, 120);
}

#[test]
fn no_revert_no_block() {
    let laptop = laptop();
    laptop.calls.borrow_mut().refuse = true;
    let error = laptop.air.on(false).unwrap_err();
    assert!(matches!(error, Error::Timer(_)), "{error}");
    assert!(error.to_string().contains("Failed to connect to bus"));
    assert_eq!(laptop.kernel(), []);
    assert!(!laptop.saved());
}

#[test]
fn a_device_that_cannot_be_written_arms_nothing() {
    let mut laptop = laptop();
    laptop.air.device = laptop.root().join("dev/absent");
    assert!(matches!(laptop.air.on(false), Err(Error::Io(_))));
    assert!(laptop.calls.borrow().armed.is_empty());
    assert!(!laptop.saved());
}

#[test]
fn a_trial_nobody_keeps_reverts() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    assert!(laptop.air.revert(&laptop.trial()).unwrap());
    laptop.kernel();
    assert_eq!(laptop.blocked(), ["hci0"]);
    assert!(!laptop.saved());
}

#[test]
fn a_kept_trial_is_not_reverted() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    let trial = laptop.trial();
    laptop.air.keep().unwrap();
    assert_eq!(laptop.calls.borrow().disarmed, std::slice::from_ref(&trial));
    // A timer that systemd did not stop in time, and a much later start.
    assert!(!laptop.air.revert(&trial).unwrap());
    put(laptop.root(), "proc/uptime", "99999.0 1.0\n");
    put(laptop.root(), "proc/sys/kernel/random/boot_id", "boot-two\n");
    assert!(!laptop.air.recover().unwrap());
    assert_eq!(laptop.kernel(), []);
    let status = laptop.air.status().unwrap();
    assert!(status.on && status.trial_left.is_none());
}

#[test]
fn an_earlier_trials_timer_does_not_end_a_later_one() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    let first = laptop.trial();
    laptop.air.off().unwrap();
    laptop.kernel();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    assert_ne!(first, laptop.trial());
    assert!(!laptop.air.revert(&first).unwrap());
    assert_eq!(laptop.kernel(), []);
}

#[test]
fn a_pending_trial_reverts_at_the_next_start_after_a_reboot_or_its_time() {
    for (file, content) in [("proc/sys/kernel/random/boot_id", "boot-two\n"), ("proc/uptime", "1121.0 1.0\n")] {
        let laptop = laptop();
        laptop.air.on(false).unwrap();
        laptop.kernel();
        put(laptop.root(), "proc/uptime", "1060.0 1.0\n");
        assert!(!laptop.air.recover().unwrap(), "its timer is still to fire");
        assert_eq!(laptop.air.status().unwrap().trial_left, Some(60));
        put(laptop.root(), file, content);
        assert!(laptop.air.recover().unwrap(), "{file}");
        laptop.kernel();
        assert_eq!(laptop.blocked(), ["hci0"]);
        assert!(!laptop.saved());
    }
}

#[test]
fn keeping_too_late_reverts_instead() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    put(laptop.root(), "proc/sys/kernel/random/boot_id", "boot-two\n");
    assert!(matches!(laptop.air.keep(), Err(Error::NotOn)));
    laptop.kernel();
    assert_eq!(laptop.blocked(), ["hci0"]);
}

#[test]
fn turning_it_on_twice_keeps_what_was_saved_the_first_time() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    assert_eq!(laptop.air.on(false).unwrap(), On::Already);
    assert_eq!(laptop.kernel(), []);
    assert_eq!(laptop.calls.borrow().armed.len(), 1);
    laptop.air.off().unwrap();
    laptop.kernel();
    assert_eq!(laptop.blocked(), ["hci0"]);
}

#[test]
fn turning_it_on_again_after_a_radio_came_back_restores_both_sets() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    laptop.air.keep().unwrap();
    radio(laptop.root(), 0, "bluetooth", "hci0", false);
    assert_eq!(laptop.air.on(false).unwrap(), On::Armed);
    assert_eq!(laptop.calls.borrow().armed.len(), 2);
    laptop.kernel();
    laptop.air.off().unwrap();
    laptop.kernel();
    assert!(laptop.blocked().is_empty());
}

#[test]
fn a_second_on_that_cannot_arm_leaves_the_first_as_it_was() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    laptop.air.keep().unwrap();
    radio(laptop.root(), 0, "bluetooth", "hci0", false);
    laptop.calls.borrow_mut().refuse = true;
    assert!(laptop.air.on(false).is_err());
    assert_eq!(laptop.kernel(), []);
    laptop.air.off().unwrap();
    laptop.kernel();
    assert_eq!(laptop.blocked(), Vec::<String>::new());
}

#[test]
fn a_radio_that_has_not_come_back_keeps_the_revert_waiting() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    let gone = laptop.root().join("sys/class/rfkill/rfkill1");
    fs::remove_dir_all(&gone).unwrap();
    let error = laptop.air.revert(&laptop.trial()).unwrap_err();
    assert!(matches!(&error, Error::Missing(names) if names == &["phy0"]), "{error}");
    assert_eq!(laptop.kernel(), [(2, false)]);
    assert!(laptop.saved(), "the next start tries again");
    radio(laptop.root(), 1, "wlan", "phy0", true);
    assert!(laptop.air.revert(&laptop.trial()).unwrap());
    laptop.kernel();
    assert_eq!(laptop.blocked(), ["hci0"]);
}

#[test]
fn off_reports_a_radio_that_is_gone_and_is_done() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    fs::remove_dir_all(laptop.root().join("sys/class/rfkill/rfkill2")).unwrap();
    assert_eq!(laptop.air.off().unwrap(), ["wwan0"]);
    assert!(!laptop.saved());
}

#[test]
fn a_radio_that_came_back_under_another_name_is_restored() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    fs::remove_dir_all(laptop.root().join("sys/class/rfkill/rfkill1")).unwrap();
    radio(laptop.root(), 7, "wlan", "phy1", true);
    assert!(laptop.air.off().unwrap().is_empty());
    assert_eq!(laptop.kernel(), [(2, false), (7, false)]);
}

#[test]
fn a_restore_that_cannot_write_keeps_the_revert_armed() {
    let mut laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    laptop.air.device = laptop.root().join("dev/absent");
    assert!(matches!(laptop.air.off(), Err(Error::Io(_))));
    assert!(laptop.saved());
    assert!(laptop.calls.borrow().disarmed.is_empty());
}

fn refused(laptop: &Laptop) -> Vec<String> {
    match laptop.air.on(false) {
        Err(Error::Remote(why)) => {
            assert_eq!(laptop.kernel(), []);
            assert!(laptop.calls.borrow().armed.is_empty());
            assert!(!laptop.saved());
            assert_eq!(why, laptop.air.remote());
            why
        }
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn an_ssh_session_is_refused_until_it_is_confirmed() {
    let mut laptop = laptop();
    laptop.air.ssh = true;
    assert!(refused(&laptop)[0].contains("SSH_CONNECTION"));
    assert_eq!(laptop.air.on(true).unwrap(), On::Armed);
    laptop.kernel();
    assert_eq!(laptop.blocked(), ["hci0", "phy0", "wwan0"]);
}

// Addresses as the kernel prints them: each 32-bit word in the machine's own (little-endian) order.
const LAN: &str = "3201A8C0"; // 192.168.1.50
const TAILNET: &str = "05654864"; // 100.72.101.5
const TAILNET6: &str = "5C117AFD0000E0A10000000073872C93"; // fd7a:115c:a1e0::…
const MAPPED_LAN: &str = "0000000000000000FFFF00003201A8C0";
const ESTABLISHED: &str = "01";
const LISTEN: &str = "0A";

#[test]
fn an_open_connection_from_afar_is_refused() {
    for (table, local, says) in [
        ("tcp", format!("{LAN}:0016"), "port 22"),
        ("tcp6", format!("{MAPPED_LAN}:0016"), "port 22"),
        ("tcp", format!("{TAILNET}:1F90"), "100.72.101.5"),
        ("tcp6", format!("{TAILNET6}:1F90"), "fd7a:115c:a1e0:"),
        ("tcp6", format!("0000000000000000FFFF0000{TAILNET}:1F90"), "100.72.101.5"),
    ] {
        let laptop = laptop();
        laptop.connection(table, &local, ESTABLISHED);
        let why = refused(&laptop);
        assert!(why.len() == 1 && why[0].contains(says), "{local}: {why:?}");
    }
}

#[test]
fn listening_and_ordinary_connections_are_not_remote() {
    for (local, state) in [
        (format!("{LAN}:0016"), LISTEN),
        (format!("{TAILNET}:1F90"), LISTEN),
        (format!("{LAN}:C350"), ESTABLISHED),
        ("01806464:C350".to_owned(), "06"),
        // 100.128.0.1 is just past the tailnet's range.
        ("01008064:C350".to_owned(), ESTABLISHED),
    ] {
        let laptop = laptop();
        laptop.connection("tcp", &local, state);
        assert!(laptop.air.remote().is_empty(), "{local} {state}");
    }
}

#[test]
fn not_being_able_to_tell_counts_as_remote() {
    let laptop = laptop();
    fs::remove_file(laptop.root().join("proc/net/tcp")).unwrap();
    assert!(!refused(&laptop).is_empty());
}

#[test]
fn a_machine_without_ipv6_is_not_remote_for_it() {
    let laptop = laptop();
    fs::remove_file(laptop.root().join("proc/net/tcp6")).unwrap();
    assert!(laptop.air.remote().is_empty());
}
