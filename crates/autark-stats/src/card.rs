//! The NVIDIA graphics card: whether it is awake, who has it open, and what the card says of them. A card that is
//! powered down is never asked anything, not even to be let go: asking wakes it. Whether it is awake comes from
//! sysfs, and who has it open from the processes' open files, neither of which touches the card.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use autark_common::stats::{Card, CardUse};

/// How long a card that answers that nothing runs on it is still asked.
const ASK_FOR: Duration = Duration::from_secs(5);
/// And how long it is then left alone, since asking it may be what keeps it awake.
const REST: Duration = Duration::from_secs(20);
/// How often a process that did not have the card open is looked at again.
const RECHECK: Duration = Duration::from_secs(10);

/// What the card answers.
#[derive(Clone, Debug, Default)]
pub struct Asked {
    /// How busy it is, 0 to 100.
    pub busy: Option<f64>,
    /// Card memory used and in all, in bytes.
    pub memory: Option<(u64, u64)>,
    pub watts: Option<f64>,
    /// Whether it said how busy each process keeps it.
    pub sampled: bool,
    /// Every process it has a context for, by pid.
    pub processes: HashMap<u32, CardUse>,
}

/// The way to ask the card, which tests stand in for.
pub trait Driver: Send {
    /// Asks the card at this PCI address. `None` when it can't be asked.
    fn ask(&mut self, address: &str) -> Option<Asked>;
    /// Lets go of the card. Only ever called while it is awake.
    fn close(&mut self);
}

/// A reading of the card.
#[derive(Debug, Default)]
pub struct Reading {
    pub card: Card,
    /// The processes that have it open, of those asked about.
    pub users: HashMap<u32, CardUse>,
    /// What all processes keep it busy with together, to share out its power.
    pub busy_in_all: f64,
}

/// When a process was last looked at, and what was found.
struct Looked {
    start: u64,
    first: Instant,
    at: Instant,
    open: bool,
}

pub struct Watch {
    driver: Box<dyn Driver>,
    own: u32,
    /// The card's PCI address, once found.
    address: Option<String>,
    looked: HashMap<u32, Looked>,
    awake: bool,
    /// How long it had been awake, in all, at the last reading.
    awake_for: Option<u64>,
    /// Who had it open at the last reading.
    openers: HashSet<u32>,
    /// What it last answered, which stands while it is left alone.
    last: Option<Asked>,
    /// Since when it has answered that nothing runs on it.
    quiet_since: Option<Instant>,
    resting_until: Option<Instant>,
    /// What happens while the processes are looked at, for a test of the card changing meanwhile.
    #[cfg(test)]
    after_look: Option<Box<dyn FnMut() + Send>>,
}

impl Watch {
    /// `own` is this process, which has the card open only to ask it.
    pub fn new(driver: Box<dyn Driver>, own: u32) -> Self {
        Self {
            driver,
            own,
            address: None,
            looked: HashMap::new(),
            awake: false,
            awake_for: None,
            openers: HashSet::new(),
            last: None,
            quiet_since: None,
            resting_until: None,
            #[cfg(test)]
            after_look: None,
        }
    }

    /// The card as it is at `at`, for these processes (pid and start time). `None` when there is no card.
    pub fn read(
        &mut self,
        proc: &Path,
        sys: &Path,
        at: Instant,
        processes: &[(u32, u64)],
    ) -> Option<Reading> {
        let address = self.find(sys)?;
        let awake = is_awake(sys, &address);
        // Opening or closing it wakes it: asleep, with no time awake since the last reading, nothing has changed.
        let awake_for = awake_for(sys, &address);
        let ran = awake_for.is_none() || awake_for != self.awake_for;
        let woke = (awake && !self.awake) || (!awake && ran);
        self.awake = awake;
        self.awake_for = awake_for;
        if awake || ran {
            self.look(proc, at, processes, woke);
        } else {
            self.looked
                .retain(|&pid, looked| processes.contains(&(pid, looked.start)));
        }
        #[cfg(test)]
        if let Some(happens) = &mut self.after_look {
            happens();
        }
        let openers: HashSet<u32> = self
            .looked
            .iter()
            .filter(|(_, looked)| looked.open)
            .map(|(&pid, _)| pid)
            .collect();
        // Someone new may be about to use it: what it last said no longer stands.
        if openers.iter().any(|pid| !self.openers.contains(pid)) {
            self.quiet_since = None;
            self.resting_until = None;
        }
        self.openers = openers;

        // Looking took a while, and a card that has gone to sleep meanwhile must not be called.
        let awake = awake && is_awake(sys, &address);
        self.awake = awake;
        if !awake {
            // Its rest stands: asked as soon as it wakes, it might never sleep for long.
            self.last = None;
            self.quiet_since = None;
            return Some(self.reading(Card::default(), Some(IDLE)));
        }
        if self.openers.is_empty() {
            self.driver.close();
            self.forget();
            let card = Card {
                awake,
                busy: Some(0.0),
                ..Card::default()
            };
            return Some(self.reading(card, None));
        }
        if self.resting_until.is_none_or(|until| at >= until) {
            self.ask(&address, at);
        }
        let Some(asked) = &self.last else {
            let card = Card {
                awake,
                ..Card::default()
            };
            return Some(self.reading(card, Some(CardUse::default())));
        };
        let card = Card {
            awake,
            busy: asked.busy,
            memory_used: asked.memory.map(|(used, _)| used),
            memory_total: asked.memory.map(|(_, total)| total),
            watts: asked.watts,
        };
        // One it lists nothing of is idle only when it says how busy each keeps it.
        let unlisted = if asked.sampled {
            IDLE
        } else {
            CardUse::default()
        };
        let mut reading = self.reading(card, Some(unlisted));
        // The card's own list is the surer one: a process may have opened it since it was looked at.
        for &(pid, _) in processes {
            if let Some(&used) = asked.processes.get(&pid).filter(|_| pid != self.own) {
                reading.users.insert(pid, used);
            }
        }
        reading.busy_in_all = asked
            .processes
            .iter()
            .filter(|&(&pid, _)| pid != self.own)
            .filter_map(|(_, used)| used.busy)
            .sum();
        Some(reading)
    }

    /// For when nobody is looking any more.
    pub fn let_go(&mut self, sys: &Path) {
        if self
            .address
            .as_ref()
            .is_some_and(|address| is_awake(sys, address))
        {
            self.driver.close();
            self.forget();
        }
    }

    fn forget(&mut self) {
        self.last = None;
        self.quiet_since = None;
        self.resting_until = None;
    }

    /// The reading that says `used` of everyone who has the card open.
    fn reading(&self, card: Card, used: Option<CardUse>) -> Reading {
        Reading {
            card,
            users: used.map_or_else(HashMap::new, |used| {
                self.openers.iter().map(|&pid| (pid, used)).collect()
            }),
            busy_in_all: 0.0,
        }
    }

    /// Looks at who has the card open: those that did, every time; the others while they are new, when the card
    /// wakes, and now and then after that, since reading every open file of every process costs something.
    fn look(&mut self, proc: &Path, at: Instant, processes: &[(u32, u64)], woke: bool) {
        let mut looked = HashMap::with_capacity(processes.len());
        for &(pid, start) in processes {
            if pid == self.own {
                continue;
            }
            let before = self.looked.remove(&pid).filter(|before| before.start == start);
            let due = before.as_ref().is_none_or(|before| {
                before.open
                    || woke
                    || at.saturating_duration_since(before.first) < RECHECK
                    || at.saturating_duration_since(before.at) >= RECHECK
            });
            let now = match before {
                Some(before) if !due => before,
                before => Looked {
                    start,
                    first: before.map_or(at, |before| before.first),
                    at,
                    open: has_open(proc, pid),
                },
            };
            looked.insert(pid, now);
        }
        self.looked = looked;
    }

    fn ask(&mut self, address: &str, at: Instant) {
        self.resting_until = None;
        self.last = self.driver.ask(address);
        let Some(asked) = &self.last else {
            // A driver that does not answer is not tried again every second.
            self.resting_until = Some(at + REST);
            return;
        };
        let nothing = |busy: Option<f64>| busy.unwrap_or(0.0) == 0.0;
        if !(nothing(asked.busy) && asked.processes.values().all(|used| nothing(used.busy))) {
            self.quiet_since = None;
        } else if at.saturating_duration_since(*self.quiet_since.get_or_insert(at)) >= ASK_FOR {
            self.quiet_since = None;
            self.resting_until = Some(at + REST);
            self.driver.close();
        }
    }

    /// The NVIDIA display device that has NVIDIA's driver.
    fn find(&mut self, sys: &Path) -> Option<String> {
        if !self
            .address
            .as_ref()
            .is_some_and(|address| is_card(sys, address))
        {
            self.address = std::fs::read_dir(sys.join("bus/pci/devices"))
                .ok()?
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .find(|address| is_card(sys, address));
        }
        self.address.clone()
    }
}

/// Open, and doing nothing with it.
const IDLE: CardUse = CardUse {
    busy: Some(0.0),
    memory: None,
};

// These read what the kernel already knows of the device; none of them wakes it.
fn device_dir(sys: &Path, address: &str) -> PathBuf {
    sys.join("bus/pci/devices").join(address)
}

fn says(path: PathBuf) -> String {
    std::fs::read_to_string(path).map_or_else(|_| String::new(), |text| text.trim().to_owned())
}

fn is_card(sys: &Path, address: &str) -> bool {
    let device = device_dir(sys, address);
    says(device.join("vendor")) == "0x10de"
        && says(device.join("class")).starts_with("0x03")
        && std::fs::read_link(device.join("driver"))
            .is_ok_and(|driver| driver.file_name().is_some_and(|name| name == "nvidia"))
}

/// Powered up. `unsupported` is a card whose power is not managed, which is then always on.
fn is_awake(sys: &Path, address: &str) -> bool {
    matches!(
        says(device_dir(sys, address).join("power/runtime_status")).as_str(),
        "active" | "unsupported"
    )
}

/// The milliseconds it has been awake since boot, where the kernel tells.
fn awake_for(sys: &Path, address: &str) -> Option<u64> {
    says(device_dir(sys, address).join("power/runtime_active_time"))
        .parse()
        .ok()
}

/// Whether the process has a card's device node open, `/dev/nvidia0` and the like.
fn has_open(proc: &Path, pid: u32) -> bool {
    let Ok(files) = std::fs::read_dir(proc.join(pid.to_string()).join("fd")) else {
        return false;
    };
    files.flatten().any(|file| {
        std::fs::read_link(file.path()).is_ok_and(|to| {
            to.to_str()
                .and_then(|to| to.strip_prefix("/dev/nvidia"))
                .is_some_and(|number| {
                    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                })
        })
    })
}

/// A made-up card for tests: its corner of `/sys`, processes that have it open, and a driver that counts its calls.
#[cfg(test)]
pub mod fake {
    use std::sync::{Arc, Mutex};

    use super::*;

    pub const ADDRESS: &str = "0000:01:00.0";

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A PCI device below `sys`, bound to `driver`.
    pub fn device(sys: &Path, address: &str, vendor: &str, class: &str, driver: &str) {
        let device = sys.join("bus/pci/devices").join(address);
        put(&device.join("vendor"), &format!("{vendor}\n"));
        put(&device.join("class"), &format!("{class}\n"));
        let link = device.join("driver");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(format!("../../drivers/{driver}"), link).unwrap();
    }

    /// The laptop's card, with this runtime power state.
    pub fn card(sys: &Path, status: &str) {
        device(sys, ADDRESS, "0x10de", "0x030000", "nvidia");
        put(
            &sys.join("bus/pci/devices")
                .join(ADDRESS)
                .join("power/runtime_status"),
            &format!("{status}\n"),
        );
    }

    /// How long the card has been awake since boot.
    pub fn active_for(sys: &Path, milliseconds: u64) {
        put(
            &sys.join("bus/pci/devices")
                .join(ADDRESS)
                .join("power/runtime_active_time"),
            &format!("{milliseconds}\n"),
        );
    }

    /// The process `pid` has `what` open.
    pub fn opens(proc: &Path, pid: u32, what: &str) {
        let fd = proc.join(format!("{pid}/fd"));
        std::fs::create_dir_all(&fd).unwrap();
        let number = std::fs::read_dir(&fd).unwrap().count();
        std::os::unix::fs::symlink(what, fd.join(number.to_string())).unwrap();
    }

    #[derive(Default)]
    pub struct Calls {
        pub asked: u32,
        pub closed: u32,
        /// What the card answers; `None` when it can't be asked.
        pub answer: Option<Asked>,
    }

    #[derive(Clone, Default)]
    pub struct FakeDriver(pub Arc<Mutex<Calls>>);

    impl FakeDriver {
        pub fn calls(&self) -> (u32, u32) {
            let calls = self.0.lock().unwrap();
            (calls.asked, calls.closed)
        }

        /// From now on the card answers, but says nothing of how busy each process keeps it.
        pub fn samples_fail(&self) {
            if let Some(answer) = &mut self.0.lock().unwrap().answer {
                answer.sampled = false;
            }
        }

        /// From now on the card answers this: its own use, and each process's use and memory.
        pub fn answers(&self, busy: f64, watts: f64, processes: &[(u32, f64, u64)]) {
            self.0.lock().unwrap().answer = Some(Asked {
                busy: Some(busy),
                memory: Some((2_600_000_000, 4_000_000_000)),
                watts: Some(watts),
                sampled: true,
                processes: processes
                    .iter()
                    .map(|&(pid, busy, memory)| {
                        let used = CardUse {
                            busy: Some(busy),
                            memory: Some(memory),
                        };
                        (pid, used)
                    })
                    .collect(),
            });
        }
    }

    impl Driver for FakeDriver {
        fn ask(&mut self, address: &str) -> Option<Asked> {
            assert_eq!(address, ADDRESS);
            let mut calls = self.0.lock().unwrap();
            calls.asked += 1;
            calls.answer.clone()
        }

        fn close(&mut self) {
            self.0.lock().unwrap().closed += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    const OWN: u32 = 99;
    const SECOND: Duration = Duration::from_secs(1);
    const PROCESSES: [(u32, u64); 4] = [(10, 1), (11, 2), (12, 3), (OWN, 4)];

    struct Laptop {
        root: PathBuf,
        driver: FakeDriver,
        watch: Watch,
        start: Instant,
    }

    impl Laptop {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("card-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let driver = FakeDriver::default();
            Self {
                watch: Watch::new(Box::new(driver.clone()), OWN),
                root,
                driver,
                start: Instant::now(),
            }
        }

        fn card(&self, status: &str) {
            card(&self.root.join("sys"), status);
        }

        fn opens(&self, pid: u32, what: &str) {
            opens(&self.root.join("proc"), pid, what);
        }

        fn closes(&self, pid: u32) {
            std::fs::remove_dir_all(self.root.join(format!("proc/{pid}/fd"))).unwrap();
        }

        fn read_at(&mut self, seconds: u32) -> Option<Reading> {
            self.watch.read(
                &self.root.join("proc"),
                &self.root.join("sys"),
                self.start + seconds * SECOND,
                &PROCESSES,
            )
        }

        fn read(&mut self, seconds: u32) -> Reading {
            self.read_at(seconds).expect("a card")
        }

        fn let_go(&mut self) {
            self.watch.let_go(&self.root.join("sys"));
        }
    }

    impl Drop for Laptop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn used(busy: f64, memory: Option<u64>) -> CardUse {
        CardUse {
            busy: Some(busy),
            memory,
        }
    }

    #[test]
    fn while_it_sleeps_untouched_nobody_is_looked_at_again() {
        let mut laptop = Laptop::new("untouched");
        laptop.card("suspended");
        let sys = laptop.root.join("sys");
        active_for(&sys, 1000);
        laptop.opens(10, "/dev/nvidia0");
        assert_eq!(laptop.read(0).users.keys().collect::<Vec<_>>(), [&10]);
        // Opening it wakes it, so while its time awake stands still nobody new can have: nobody is looked at.
        laptop.opens(12, "/dev/nvidia0");
        assert_eq!(laptop.read(15).users.keys().collect::<Vec<_>>(), [&10]);
        // It was awake between two readings.
        active_for(&sys, 1500);
        let mut users: Vec<u32> = laptop.read(16).users.into_keys().collect();
        users.sort();
        assert_eq!(users, [10, 12]);
        // One that ended is left out all the same.
        let reading = laptop
            .watch
            .read(&laptop.root.join("proc"), &sys, laptop.start + 17 * SECOND, &PROCESSES[1..])
            .unwrap();
        assert_eq!(reading.users.keys().collect::<Vec<_>>(), [&12]);
    }

    #[test]
    fn a_card_that_falls_asleep_while_it_is_looked_for_is_not_called() {
        // With someone to ask it for, and with nobody left, which would let go of it.
        for holder in [true, false] {
            let mut laptop = Laptop::new(if holder { "dozed" } else { "dozed-alone" });
            laptop.card("active");
            if holder {
                laptop.opens(10, "/dev/nvidia0");
            }
            let sys = laptop.root.join("sys");
            laptop.watch.after_look = Some(Box::new(move || card(&sys, "suspended")));
            let reading = laptop.read(0);
            assert!(!reading.card.awake, "{holder}");
            assert_eq!(laptop.driver.calls(), (0, 0), "{holder}");
        }
    }

    #[test]
    fn its_rest_outlasts_a_sleep() {
        let mut laptop = Laptop::new("redraws");
        laptop.card("active");
        laptop.opens(10, "/dev/nvidia0");
        laptop.driver.answers(0.0, 5.0, &[(10, 0.0, 100)]);
        laptop.read(0);
        laptop.read(5);
        assert_eq!(laptop.driver.calls(), (2, 1));
        // It sleeps, and the app draws again: asking must not be what keeps it up this time.
        laptop.card("suspended");
        laptop.read(8);
        laptop.card("active");
        assert!(laptop.read(10).card.awake);
        assert_eq!(laptop.driver.calls().0, 2);
        laptop.read(26);
        assert_eq!(laptop.driver.calls().0, 3);
    }

    #[test]
    fn a_holder_is_not_said_to_be_idle_when_the_card_gives_no_samples() {
        let mut laptop = Laptop::new("unsampled");
        laptop.card("active");
        laptop.opens(10, "/dev/nvidia0");
        laptop.driver.answers(50.0, 5.0, &[]);
        assert_eq!(laptop.read(0).users[&10], used(0.0, None));
        laptop.driver.samples_fail();
        assert_eq!(laptop.read(1).users[&10], CardUse::default());
    }

    #[test]
    fn only_an_nvidia_card_with_its_driver_is_the_card() {
        let mut laptop = Laptop::new("none");
        assert!(laptop.read_at(0).is_none());
        let sys = laptop.root.join("sys");
        device(&sys, "0000:00:02.0", "0x8086", "0x030000", "i915");
        // Its sound function, and the card itself while nouveau has it: neither can be asked.
        device(&sys, "0000:01:00.1", "0x10de", "0x040300", "nvidia");
        device(&sys, ADDRESS, "0x10de", "0x030000", "nouveau");
        assert!(laptop.read_at(1).is_none());
        assert_eq!(laptop.driver.calls(), (0, 0));
        laptop.card("suspended");
        assert!(laptop.read_at(2).is_some());
    }

    #[test]
    fn a_sleeping_card_is_never_called() {
        let mut laptop = Laptop::new("asleep");
        laptop.card("suspended");
        laptop.opens(10, "/dev/nvidia0");
        laptop.opens(11, "/dev/dri/card1");
        laptop.opens(11, "/dev/nvidiactl");
        let reading = laptop.read(0);
        assert_eq!(
            reading.card,
            Card {
                awake: false,
                ..Card::default()
            }
        );
        // Who has it open is still told: open, idle, and its memory not known.
        assert_eq!(reading.users, HashMap::from([(10, used(0.0, None))]));
        // Nor is it let go of while it sleeps, after it has been asked, or when nobody is looking.
        laptop.card("active");
        laptop.driver.answers(50.0, 12.0, &[(10, 40.0, 100)]);
        laptop.read(1);
        for status in ["suspending", "suspended", "resuming"] {
            laptop.card(status);
            assert!(!laptop.read(2).card.awake, "{status}");
            laptop.let_go();
        }
        laptop.closes(10);
        laptop.card("suspended");
        laptop.read(3);
        assert_eq!(laptop.driver.calls(), (1, 0));
    }

    #[test]
    fn an_awake_card_says_what_each_process_does_with_it() {
        let mut laptop = Laptop::new("awake");
        laptop.card("active");
        laptop.opens(10, "/dev/nvidia0");
        laptop.opens(11, "/dev/nvidia0");
        laptop.opens(12, "/dev/null");
        laptop.opens(OWN, "/dev/nvidia0");
        // 500 is somebody else's process; 99 is this one, which is no user of the card.
        laptop.driver.answers(
            72.0,
            12.5,
            &[(10, 64.0, 2_100), (OWN, 1.0, 5), (500, 6.0, 7)],
        );
        let reading = laptop.read(0);
        assert_eq!(
            reading.card,
            Card {
                awake: true,
                busy: Some(72.0),
                memory_used: Some(2_600_000_000),
                memory_total: Some(4_000_000_000),
                watts: Some(12.5),
            }
        );
        // 11 has it open with no context yet.
        assert_eq!(
            reading.users,
            HashMap::from([(10, used(64.0, Some(2_100))), (11, used(0.0, None))])
        );
        assert_eq!(reading.busy_in_all, 70.0);
    }

    #[test]
    fn a_card_nothing_has_open_is_let_go_and_not_asked() {
        let mut laptop = Laptop::new("unused");
        laptop.card("active");
        laptop.opens(10, "/dev/dri/card1");
        laptop.opens(OWN, "/dev/nvidia0");
        let reading = laptop.read(0);
        assert_eq!(
            reading.card,
            Card {
                awake: true,
                busy: Some(0.0),
                ..Card::default()
            }
        );
        assert!(reading.users.is_empty());
        assert_eq!(laptop.driver.calls(), (0, 1));
    }

    #[test]
    fn a_card_with_nothing_running_on_it_is_left_alone_for_a_while_so_that_it_can_sleep() {
        let mut laptop = Laptop::new("rest");
        laptop.card("active");
        laptop.opens(10, "/dev/nvidia0");
        laptop.driver.answers(0.0, 8.0, &[(10, 0.0, 80)]);
        for second in 0..=5 {
            laptop.read(second);
        }
        assert_eq!(laptop.driver.calls(), (6, 1));
        // Meanwhile what it last said stands.
        for second in 6..25 {
            let reading = laptop.read(second);
            assert_eq!(reading.card.watts, Some(8.0));
            assert_eq!(reading.users[&10], used(0.0, Some(80)));
        }
        assert_eq!(laptop.driver.calls(), (6, 1));
        laptop.read(25);
        assert_eq!(laptop.driver.calls(), (7, 1));
    }

    #[test]
    fn a_card_at_work_is_asked_every_time_and_a_newcomer_ends_its_rest() {
        let mut laptop = Laptop::new("work");
        laptop.card("active");
        laptop.opens(10, "/dev/nvidia0");
        laptop.driver.answers(5.0, 12.0, &[(10, 5.0, 80)]);
        for second in 0..20 {
            laptop.read(second);
        }
        assert_eq!(laptop.driver.calls(), (20, 0));
        laptop.driver.answers(0.0, 8.0, &[(10, 0.0, 80)]);
        for second in 20..30 {
            laptop.read(second);
        }
        let resting = laptop.driver.calls().0;
        assert!(resting < 30, "{resting}");
        // A process that did not have it opens it: it is found when next looked at, and the card is asked again.
        laptop.opens(11, "/dev/nvidia0");
        laptop.driver.answers(30.0, 14.0, &[(11, 30.0, 90)]);
        let mut found = None;
        for second in 30..41 {
            if laptop.read(second).users.contains_key(&11) {
                found = Some(second);
                break;
            }
        }
        assert!(found.is_some(), "not found within the recheck");
        assert_eq!(laptop.read(41).users[&11], used(30.0, Some(90)));
    }

    #[test]
    fn a_card_that_wakes_is_looked_at_again_at_once() {
        let mut laptop = Laptop::new("wakes");
        laptop.card("suspended");
        // Long enough for every process to be past its first looks.
        for second in 0..25 {
            assert!(laptop.read(second).users.is_empty());
        }
        laptop.opens(12, "/dev/nvidia0");
        laptop.card("active");
        laptop.driver.answers(10.0, 10.0, &[(12, 10.0, 1)]);
        assert_eq!(laptop.read(25).users[&12], used(10.0, Some(1)));
    }

    #[test]
    fn a_card_that_cannot_be_asked_says_nothing_and_is_not_tried_every_second() {
        let mut laptop = Laptop::new("mute");
        laptop.card("active");
        laptop.opens(10, "/dev/nvidia0");
        for second in 0..10 {
            let reading = laptop.read(second);
            assert_eq!(
                reading.card,
                Card {
                    awake: true,
                    ..Card::default()
                }
            );
            assert_eq!(reading.users[&10], CardUse::default());
        }
        assert_eq!(laptop.driver.calls().0, 1);
    }

    #[test]
    fn an_awake_card_is_let_go_of_when_nobody_is_looking() {
        let mut laptop = Laptop::new("let-go");
        laptop.card("active");
        laptop.opens(10, "/dev/nvidia0");
        laptop.driver.answers(5.0, 12.0, &[(10, 5.0, 80)]);
        laptop.read(0);
        laptop.let_go();
        assert_eq!(laptop.driver.calls(), (1, 1));
    }
}
