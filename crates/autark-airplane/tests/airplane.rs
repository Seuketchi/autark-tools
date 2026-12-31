//! The library against a fake laptop: a folder that stands for /sys, /proc, /dev/rfkill and the state folder, and a
//! timer that only remembers what it was asked. Nothing here reaches a real radio or systemd.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use autark_airplane::{Airplane, DevRfkill, Error, FakeRfkill, On, Rfkill, TRIAL_SECONDS, Timer};

#[derive(Default)]
struct Calls {
    /// Trial name and seconds of every arm, in order.
    armed: Vec<(String, u64)>,
    disarmed: Vec<String>,
    /// What the rfkill device held when the last arm was asked for.
    device_at_arm: Vec<u8>,
    refuse: bool,
    /// Arming works, and writing the state right after it doesn't.
    break_save: bool,
}

struct FakeTimer {
    root: PathBuf,
    calls: Arc<Mutex<Calls>>,
}

impl Timer for FakeTimer {
    fn arm(&self, trial: &str, seconds: u64) -> io::Result<()> {
        let mut calls = self.calls.lock().unwrap();
        calls.device_at_arm = fs::read(self.root.join("dev/rfkill")).unwrap();
        if calls.break_save {
            fs::create_dir(self.root.join("state/airplane.new")).unwrap();
        }
        if calls.refuse {
            return Err(io::Error::other("Failed to connect to bus"));
        }
        calls.armed.push((trial.to_owned(), seconds));
        Ok(())
    }

    fn disarm(&self, trial: &str) {
        self.calls.lock().unwrap().disarmed.push(trial.to_owned());
    }
}

#[derive(Default)]
struct Faults {
    /// Radios that take the event and don't change.
    deaf: Vec<u32>,
    /// A radio and a direction (blocked) whose write fails.
    fail: Option<(u32, bool)>,
    /// A radio's folder that goes away as it is written to: unplugged.
    unplugs: Option<PathBuf>,
}

/// The fake kernel, with things going wrong on request.
struct Flaky {
    kernel: FakeRfkill,
    faults: Arc<Mutex<Faults>>,
}

impl Rfkill for Flaky {
    fn open(&self) -> io::Result<Box<dyn io::Write>> {
        Ok(Box::new(FlakyDevice { device: self.kernel.open()?, faults: self.faults.clone() }))
    }
}

struct FlakyDevice {
    device: Box<dyn io::Write>,
    faults: Arc<Mutex<Faults>>,
}

impl io::Write for FlakyDevice {
    fn write(&mut self, event: &[u8]) -> io::Result<usize> {
        let index = u32::from_ne_bytes(event[..4].try_into().unwrap());
        let faults = self.faults.lock().unwrap();
        if faults.fail == Some((index, event[6] == 1)) {
            return Err(io::Error::other("Input/output error"));
        }
        if let Some(folder) = faults.unplugs.as_ref().filter(|folder| folder.ends_with(format!("rfkill{index}"))) {
            let _ = fs::remove_dir_all(folder);
        }
        if faults.deaf.contains(&index) {
            return Ok(event.len());
        }
        self.device.write(event)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Laptop {
    dir: tempfile::TempDir,
    calls: Arc<Mutex<Calls>>,
    faults: Arc<Mutex<Faults>>,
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
    let calls = Arc::new(Mutex::new(Calls::default()));
    let faults = Arc::new(Mutex::new(Faults::default()));
    let kernel = FakeRfkill { device: root.join("dev/rfkill"), sys: root.join("sys") };
    let air = Airplane {
        sys: root.join("sys"),
        proc: root.join("proc"),
        device: Box::new(Flaky { kernel, faults: faults.clone() }),
        state: root.join("state"),
        ssh: false,
        timer: Box::new(FakeTimer { root: root.to_owned(), calls: calls.clone() }),
    };
    Laptop { dir, calls, faults, air }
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

    /// The events written to the device since the last call, as (index, blocked).
    fn kernel(&self) -> Vec<(u32, bool)> {
        let bytes = fs::read(self.root().join("dev/rfkill")).unwrap();
        fs::write(self.root().join("dev/rfkill"), "").unwrap();
        assert_eq!(bytes.len() % 8, 0);
        bytes
            .chunks(8)
            .map(|event| {
                let index = u32::from_ne_bytes(event[..4].try_into().unwrap());
                assert_eq!((event[4], event[5], event[7]), (0, 2, 0), "a change to one radio's soft block");
                (index, event[6] == 1)
            })
            .collect()
    }

    /// Which radios are soft-blocked, by name.
    fn blocked(&self) -> Vec<String> {
        self.air.radios().unwrap().into_iter().filter(|r| r.soft_blocked).map(|r| r.name).collect()
    }

    fn trial(&self) -> String {
        self.calls.lock().unwrap().armed.last().unwrap().0.clone()
    }

    fn disarmed(&self) -> Vec<String> {
        self.calls.lock().unwrap().disarmed.clone()
    }

    fn saved(&self) -> bool {
        self.root().join("state/airplane").exists()
    }

    /// A connection table with these (local address, state) rows.
    fn connections(&self, table: &str, rows: &[(&str, &str)]) {
        let mut text = HEADER.to_owned();
        for (local, state) in rows {
            text += &format!("   0: {local} 00000000:C000 {state} 00000000:00000000 00:00000000 00000000  1000        0 1 1\n");
        }
        put(self.root(), &format!("proc/net/{table}"), &text);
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
    assert_eq!(laptop.disarmed(), [laptop.trial()]);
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
    let calls = laptop.calls.lock().unwrap();
    assert_eq!(calls.device_at_arm, b"", "nothing written to rfkill when the timer was asked for");
    assert_eq!(calls.armed.len(), 1);
    assert_eq!(calls.armed[0].1, TRIAL_SECONDS);
    assert_eq!(TRIAL_SECONDS, 120);
}

#[test]
fn no_revert_no_block() {
    let laptop = laptop();
    laptop.calls.lock().unwrap().refuse = true;
    let error = laptop.air.on(false).unwrap_err();
    assert!(matches!(error, Error::Timer(_)), "{error}");
    assert!(error.to_string().contains("Failed to connect to bus"));
    assert_eq!(laptop.kernel(), []);
    assert!(!laptop.saved());
}

#[test]
fn a_device_that_cannot_be_written_arms_nothing() {
    let mut laptop = laptop();
    laptop.air.device = Box::new(DevRfkill(laptop.root().join("dev/absent")));
    assert!(matches!(laptop.air.on(false), Err(Error::Io(_))));
    assert!(laptop.calls.lock().unwrap().armed.is_empty());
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
    assert_eq!(laptop.calls.lock().unwrap().disarmed, std::slice::from_ref(&trial));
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
    assert_eq!(laptop.calls.lock().unwrap().armed.len(), 1);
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
    assert_eq!(laptop.calls.lock().unwrap().armed.len(), 2);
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
    laptop.calls.lock().unwrap().refuse = true;
    assert!(laptop.air.on(false).is_err());
    assert_eq!(laptop.kernel(), []);
    laptop.air.off().unwrap();
    laptop.kernel();
    assert_eq!(laptop.blocked(), Vec::<String>::new());
}

fn unplug(laptop: &Laptop, index: u32) {
    fs::remove_dir_all(laptop.root().join(format!("sys/class/rfkill/rfkill{index}"))).unwrap();
}

#[test]
fn a_radio_that_has_not_come_back_keeps_the_revert_waiting() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    unplug(&laptop, 1);
    let error = laptop.air.revert(&laptop.trial()).unwrap_err();
    assert!(matches!(&error, Error::Missing(names) if names == &["phy0"]), "{error}");
    assert_eq!(laptop.kernel(), [(2, false)]);
    let status = laptop.air.status().unwrap();
    assert!(!status.on && status.trial_left.is_none(), "{status:?}");
    assert_eq!(status.pending, ["phy0"]);
    assert!(laptop.calls.lock().unwrap().disarmed.is_empty(), "the timer's retries go on");

    // What was switched back since is left to the owner: only the missing one is retried.
    radio(laptop.root(), 2, "wwan", "wwan0", true);
    radio(laptop.root(), 1, "wlan", "phy0", true);
    assert!(laptop.air.revert(&laptop.trial()).unwrap());
    assert_eq!(laptop.kernel(), [(1, false)]);
    assert_eq!(laptop.blocked(), ["hci0", "wwan0"]);
    assert!(!laptop.saved());
    assert_eq!(laptop.disarmed(), [laptop.trial()]);
}

#[test]
fn off_keeps_a_radio_that_is_gone_as_pending() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    laptop.air.keep().unwrap();
    unplug(&laptop, 2);
    assert_eq!(laptop.air.off().unwrap(), ["wwan0"]);
    laptop.kernel();
    assert_eq!(laptop.air.status().unwrap().pending, ["wwan0"]);
    assert_eq!(laptop.air.off().unwrap(), ["wwan0"]);
    assert_eq!(laptop.kernel(), [], "the ones already back are not touched again");

    radio(laptop.root(), 2, "wwan", "wwan0", true);
    assert!(laptop.air.recover().unwrap(), "the next start");
    assert_eq!(laptop.kernel(), [(2, false)]);
    assert!(!laptop.saved());
}

#[test]
fn airplane_mode_still_works_while_a_radio_is_pending() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    unplug(&laptop, 2);
    assert!(laptop.air.revert(&laptop.trial()).is_err());
    laptop.kernel();
    assert!(matches!(laptop.air.keep(), Err(Error::NotOn)), "it is off, and says no more than that");

    assert_eq!(laptop.air.on(false).unwrap(), On::Armed);
    laptop.air.keep().unwrap();
    let status = laptop.air.status().unwrap();
    assert!(status.on && status.pending.is_empty(), "{status:?}");
    radio(laptop.root(), 2, "wwan", "wwan0", true);
    laptop.kernel();
    assert!(laptop.air.off().unwrap().is_empty());
    assert_eq!(laptop.kernel(), [(1, false), (2, false)], "the pending one still comes back");
}

#[test]
fn a_radio_that_does_not_switch_back_is_not_restored() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    laptop.faults.lock().unwrap().deaf = vec![1];
    let error = laptop.air.revert(&laptop.trial()).unwrap_err();
    assert!(matches!(&error, Error::Stuck(names) if names == &["phy0"]), "{error}");
    assert_eq!(laptop.air.status().unwrap().pending, ["phy0"]);
    assert!(matches!(laptop.air.off(), Err(Error::Stuck(_))));
    assert!(laptop.calls.lock().unwrap().disarmed.is_empty());

    laptop.faults.lock().unwrap().deaf.clear();
    assert!(laptop.air.revert(&laptop.trial()).unwrap());
    assert_eq!(laptop.blocked(), ["hci0"]);
    assert!(!laptop.saved());
}

#[test]
fn a_radio_that_goes_as_it_is_switched_back_is_still_pending() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    laptop.faults.lock().unwrap().unplugs = Some(laptop.root().join("sys/class/rfkill/rfkill1"));
    assert_eq!(laptop.air.off().unwrap(), ["phy0"]);
    assert_eq!(laptop.air.status().unwrap().pending, ["phy0"]);
}

#[test]
fn a_radio_that_does_not_block_undoes_the_whole_on() {
    let laptop = laptop();
    laptop.faults.lock().unwrap().deaf = vec![1];
    let error = laptop.air.on(false).unwrap_err();
    assert!(matches!(&error, Error::Stuck(names) if names == &["phy0"]), "{error}");
    assert_eq!(laptop.blocked(), ["hci0"]);
    assert!(!laptop.saved());
    assert_eq!(laptop.disarmed(), [laptop.trial()]);
}

#[test]
fn a_write_that_fails_half_way_puts_the_blocked_ones_back() {
    let laptop = laptop();
    laptop.faults.lock().unwrap().fail = Some((2, true));
    assert!(matches!(laptop.air.on(false), Err(Error::Io(_))));
    assert_eq!(laptop.kernel(), [(0, true), (1, true), (1, false), (2, false)]);
    assert_eq!(laptop.blocked(), ["hci0"]);
    assert!(!laptop.saved());
    assert_eq!(laptop.disarmed(), [laptop.trial()]);
}

#[test]
fn a_second_on_that_cannot_save_leaves_the_first_trials_timer_in_charge() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    let first = laptop.trial();
    radio(laptop.root(), 0, "bluetooth", "hci0", false);
    laptop.calls.lock().unwrap().break_save = true;
    assert!(matches!(laptop.air.on(false), Err(Error::Io(_))));
    let second = laptop.trial();
    assert_ne!(first, second);
    assert!(laptop.calls.lock().unwrap().disarmed.is_empty(), "a save can fail after the state is in place: keep both");
    assert_eq!(laptop.kernel(), []);

    assert!(laptop.air.revert(&first).unwrap());
    assert_eq!(laptop.kernel(), [(1, false), (2, false)]);
}

#[test]
fn state_that_cannot_be_read_waits_for_radios_that_are_not_there_yet() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    put(laptop.root(), "state/airplane", "radio on wla");
    for index in 0..3 {
        unplug(&laptop, index);
    }
    assert!(matches!(laptop.air.recover(), Err(Error::Missing(_))));
    assert_eq!(laptop.air.off().unwrap(), ["every radio"]);
    assert_eq!(laptop.air.status().unwrap().pending, ["every radio"]);
    assert!(laptop.saved());

    radio(laptop.root(), 1, "wlan", "phy0", true);
    assert!(laptop.air.recover().unwrap());
    assert_eq!(laptop.blocked(), Vec::<String>::new());
    assert!(!laptop.saved());
}

#[test]
fn a_laptop_with_no_radio_is_not_put_in_airplane_mode() {
    let laptop = laptop();
    for index in 0..3 {
        unplug(&laptop, index);
    }
    assert!(matches!(laptop.air.on(false), Err(Error::NoRadios)));
    assert!(laptop.calls.lock().unwrap().armed.is_empty() && !laptop.saved());
}

#[test]
fn a_radio_gone_for_good_can_be_forgotten() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    assert!(!laptop.air.forget_radio("wwan0").unwrap(), "nothing is waiting while airplane mode is on");
    unplug(&laptop, 1);
    unplug(&laptop, 2);
    assert!(laptop.air.revert(&laptop.trial()).is_err());
    assert!(!laptop.air.forget_radio("hci0").unwrap(), "not one that is waiting");
    assert!(laptop.air.forget_radio("wwan0").unwrap());
    assert_eq!(laptop.air.status().unwrap().pending, ["phy0"]);
    assert!(laptop.calls.lock().unwrap().disarmed.is_empty());
    assert!(laptop.air.forget_radio("phy0").unwrap());
    assert!(!laptop.saved());
    assert_eq!(laptop.disarmed(), [laptop.trial()]);
}

#[test]
fn waiting_for_a_radio_ends_when_it_shows_or_in_the_end() {
    use std::time::{Duration, Instant};
    let laptop = laptop();
    let (short, long, step) = (Duration::from_millis(40), Duration::from_secs(20), Duration::from_millis(5));
    let waited = |names: &[&str], longest| {
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        let from = Instant::now();
        laptop.air.wait_for_radios(&names, longest, step);
        from.elapsed()
    };
    assert!(waited(&["gone"], short) >= short, "nothing changed");
    assert!(waited(&["phy0"], long) < long, "it is there already");
    let root = laptop.root().to_owned();
    let plug = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        radio(&root, 9, "wlan", "gone", true);
    });
    assert!(waited(&["gone"], long) < long, "plugged in while waiting");
    plug.join().unwrap();
}

#[test]
fn state_that_cannot_be_read_switches_every_radio_on() {
    for by in [Airplane::recover as fn(&Airplane) -> Result<bool, Error>, |air| air.off().map(|_| true)] {
        let laptop = laptop();
        laptop.air.on(false).unwrap();
        laptop.kernel();
        put(laptop.root(), "state/airplane", "radio on wla");
        assert!(by(&laptop.air).unwrap());
        assert_eq!(laptop.blocked(), Vec::<String>::new());
        assert!(!laptop.saved());
    }
}

#[test]
fn a_radio_that_came_back_under_another_name_is_restored() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    fs::remove_dir_all(laptop.root().join("sys/class/rfkill/rfkill1")).unwrap();
    radio(laptop.root(), 7, "wlan", "phy1", true);
    assert!(laptop.air.off().unwrap().is_empty());
    let mut switched = laptop.kernel();
    switched.sort();
    assert_eq!(switched, [(2, false), (7, false)]);
}

#[test]
fn a_restore_that_cannot_write_keeps_the_revert_armed() {
    let mut laptop = laptop();
    laptop.air.on(false).unwrap();
    laptop.kernel();
    laptop.air.device = Box::new(DevRfkill(laptop.root().join("dev/absent")));
    assert!(matches!(laptop.air.off(), Err(Error::Io(_))));
    assert!(laptop.saved());
    assert!(laptop.calls.lock().unwrap().disarmed.is_empty());
}

fn refused(laptop: &Laptop) -> Vec<String> {
    match laptop.air.on(false) {
        Err(Error::Remote(why)) => {
            assert_eq!(laptop.kernel(), []);
            assert!(laptop.calls.lock().unwrap().armed.is_empty());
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
fn an_incoming_connection_from_afar_is_refused() {
    let mapped = format!("0000000000000000FFFF0000{TAILNET}:1F90");
    let any = "00000000:1F90";
    for (table, rows, says) in [
        ("tcp", vec![(format!("{LAN}:0016"), ESTABLISHED)], "port 22"),
        ("tcp6", vec![(format!("{MAPPED_LAN}:0016"), ESTABLISHED)], "port 22"),
        ("tcp", vec![(any.to_owned(), LISTEN), (format!("{TAILNET}:1F90"), ESTABLISHED)], "100.72.101.5"),
        (
            "tcp6",
            vec![(format!("{TAILNET6}:1F90"), LISTEN), (format!("{TAILNET6}:1F90"), ESTABLISHED)],
            "fd7a:115c:a1e0:",
        ),
        ("tcp6", vec![(mapped.clone(), LISTEN), (mapped.clone(), ESTABLISHED)], "100.72.101.5"),
    ] {
        let laptop = laptop();
        let rows: Vec<(&str, &str)> = rows.iter().map(|(local, state)| (local.as_str(), *state)).collect();
        laptop.connections(table, &rows);
        let why = refused(&laptop);
        assert!(why.len() == 1 && why[0].contains(says), "{rows:?}: {why:?}");
    }
}

#[test]
fn a_listener_in_one_table_counts_for_a_connection_in_the_other() {
    let laptop = laptop();
    laptop.connections("tcp6", &[("00000000000000000000000000000000:1F90", LISTEN)]);
    laptop.connections("tcp", &[(&format!("{TAILNET}:1F90"), ESTABLISHED)]);
    assert!(!refused(&laptop).is_empty());
}

#[test]
fn a_connection_to_a_tailnet_peer_is_warned_about_and_not_refused() {
    let laptop = laptop();
    assert!(!laptop.air.drops().contains("tailnet peers"));
    // An outgoing one: nothing listens on the port it has here.
    laptop.connections("tcp", &[("00000000:0016", LISTEN), (&format!("{TAILNET}:C350"), ESTABLISHED)]);
    assert!(laptop.air.remote().is_empty(), "{:?}", laptop.air.remote());
    let drops = laptop.air.drops();
    assert!(drops.contains("Connections to tailnet peers will drop."), "{drops}");
    assert_eq!(laptop.air.on(false).unwrap(), On::Armed);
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
        laptop.connections("tcp", &[(&local, state)]);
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

/// Settings and the bar switch the radios from a thread of their own, and read the state from the main one.
#[test]
fn it_can_be_shared_with_a_worker_thread() {
    fn shared<T: Send + Sync + 'static>() {}
    shared::<Airplane>();
}

#[test]
fn a_waiting_radio_is_named_with_its_kind() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    unplug(&laptop, 1);
    laptop.air.off().unwrap();
    assert_eq!(laptop.air.waiting_label("phy0"), "Wi-Fi (phy0)");
    assert_eq!(laptop.air.waiting_label("every radio"), "every radio");
}

#[test]
fn waiting_for_every_radio_can_be_stopped_too() {
    let laptop = laptop();
    put(laptop.root(), "state/airplane", "radio on wla");
    for index in 0..3 {
        unplug(&laptop, index);
    }
    assert_eq!(laptop.air.status().unwrap().pending, ["every radio"]);
    assert!(laptop.air.forget_radio("every radio").unwrap());
    assert!(!laptop.saved());
}

#[test]
fn an_error_reads_as_a_sentence_in_a_window() {
    assert_eq!(Error::NotOn.sentence(), "Airplane mode is not on.");
    // One that brings its own stop doesn't get a second.
    let error = Error::Timer("Is it running?".to_owned());
    assert_eq!(error.sentence(), "Couldn't arm the revert, so nothing was switched off: Is it running?");
    // A command at the end is there to be copied: a stop after it would be copied too.
    let command = "systemctl --user enable autark-airplane.service";
    let error = Error::Timer(format!("nothing would revert after a reboot. Run: {command}"));
    assert!(error.sentence().ends_with(command), "{}", error.sentence());
}

#[test]
fn the_question_says_what_drops_who_is_cut_off_and_that_the_radios_come_back() {
    assert_eq!(
        autark_airplane::question("Wi-Fi goes.", &[]),
        "Wi-Fi goes.\n\nThe radios come back in 2 minutes unless you keep airplane mode on."
    );
    let why = ["SSH is open".to_owned(), "so is 22".to_owned()];
    assert_eq!(
        autark_airplane::question("Wi-Fi goes.", &why),
        "Wi-Fi goes.\n\nThis looks like a remote session, so you will be cut off:\n• SSH is open\n• so is 22\n\n\
         The radios come back in 2 minutes unless you keep airplane mode on."
    );
}

#[test]
fn every_wait_can_be_stopped_at_once() {
    let laptop = laptop();
    laptop.air.on(false).unwrap();
    unplug(&laptop, 1);
    unplug(&laptop, 2);
    laptop.air.off().unwrap();
    assert_eq!(laptop.air.status().unwrap().pending, ["phy0", "wwan0"]);
    laptop.air.stop_waiting().unwrap();
    assert!(laptop.air.status().unwrap().pending.is_empty() && !laptop.saved());
    // With nothing waited for there is nothing to do.
    laptop.air.stop_waiting().unwrap();
}
