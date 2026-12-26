//! Memory pressure from the kernel's PSI (`memory.pressure`), and when it is worth telling the user.
//!
//! Autark never closes an app on its own. This only decides when to warn and when to ask; the user picks
//! what to force quit, and systemd-oomd stays the last resort. The decisions are in [`Machine`], which sees
//! only [`Reading`]s and instants, and [`run`] drives it from a [`Source`], so none of it needs a kernel.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// One line of a pressure file: the share of the last ten seconds some (or all) tasks were stalled, in
/// percent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stall {
    pub avg10: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// At least one task was waiting for memory.
    pub some: Stall,
    /// Every task was waiting for memory: the machine is thrashing.
    pub full: Stall,
}

/// Reads `/proc/pressure/memory` or a cgroup's `memory.pressure`:
/// `some avg10=0.00 avg60=0.00 avg300=0.00 total=0`, then the same for `full`.
pub fn parse(text: &str) -> Option<Reading> {
    let mut reading = Reading::default();
    let (mut some, mut full) = (false, false);
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let kind = words.next()?;
        let avg10 = words
            .find_map(|word| word.strip_prefix("avg10="))?
            .parse()
            .ok()?;
        match kind {
            "some" => (reading.some, some) = (Stall { avg10 }, true),
            "full" => (reading.full, full) = (Stall { avg10 }, true),
            _ => {}
        }
    }
    (some && full).then_some(reading)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    #[default]
    Normal,
    /// Apps are waiting for memory now and then.
    Warning,
    /// The machine is thrashing; the user is asked.
    High,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Normal => "normal",
            Level::Warning => "warning",
            Level::High => "high",
        }
    }
}

/// `some` avg10 that makes a warning, and the lower one that ends it.
pub const WARN_AT: f64 = 20.0;
pub const WARN_OFF: f64 = 10.0;
/// `full` avg10 that makes a high level, and the lower one that ends it.
pub const HIGH_AT: f64 = 10.0;
pub const HIGH_OFF: f64 = 5.0;
/// The least time between two notices.
pub const COOLDOWN: Duration = Duration::from_secs(10 * 60);

/// What changed with a reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub level: Level,
    pub reading: Reading,
    /// Ask the user (a notice offering Force Quit): the level is high and the last notice is old enough. A level
    /// that became high inside the cooldown asks later, once the cooldown has passed, if it is still high.
    pub ask: bool,
}

#[derive(Debug, Default)]
pub struct Machine {
    level: Level,
    asked: Option<Instant>,
    /// The level became high and the user has not been asked yet: the last notice may have been too recent, in which
    /// case the ask waits for the cooldown to end, if the level is still high.
    pending: bool,
    /// Rounds left in which to look again though the level is normal, after a trigger fired.
    rechecks: u8,
}

impl Machine {
    pub fn level(&self) -> Level {
        self.level
    }

    /// The level a reading calls for, leaving the current one only past the lower threshold.
    fn classify(&self, reading: Reading) -> Level {
        let high = if self.level == Level::High {
            HIGH_OFF
        } else {
            HIGH_AT
        };
        let warn = if self.level >= Level::Warning {
            WARN_OFF
        } else {
            WARN_AT
        };
        if reading.full.avg10 >= high {
            Level::High
        } else if reading.some.avg10 >= warn || reading.full.avg10 >= warn {
            Level::Warning
        } else {
            Level::Normal
        }
    }

    /// Takes a reading made at `now`; returns a change if the level changed, or if a notice held back by the
    /// cooldown is now due.
    pub fn update(&mut self, now: Instant, reading: Reading) -> Option<Change> {
        let level = self.classify(reading);
        let cooled = self
            .asked
            .is_none_or(|at| now.saturating_duration_since(at) >= COOLDOWN);
        let was = std::mem::replace(&mut self.level, level);
        if level != Level::High {
            self.pending = false;
        } else if was != Level::High {
            self.pending = true;
        }
        let ask = self.pending && cooled;
        if ask {
            self.pending = false;
            self.asked = Some(now);
        }
        (level != was || ask).then_some(Change {
            level,
            reading,
            ask,
        })
    }
}

/// Where readings come from, and what wakes us for them.
pub trait Source {
    /// Waits until a pressure trigger fires or `timeout` passes; `None` waits for a trigger alone. True if a trigger
    /// fired.
    fn wait(&mut self, timeout: Option<Duration>) -> bool;
    fn read(&mut self) -> Option<Reading>;
}

/// While the level is not normal, how often to look again for it to end: a trigger fires only on the way up.
pub const RECHECK: Duration = Duration::from_secs(2);
/// After a trigger fires, how many times to look again at [`RECHECK`] though the level is still normal: the ten
/// second average lags the stall that fired the trigger.
pub const RECHECKS: u8 = 2;
/// Without kernel triggers, how often to look.
pub const POLL: Duration = Duration::from_secs(5);

/// One round: wait, read, and hand a change to `report`. Returns false when the source gave nothing.
pub fn step(
    source: &mut impl Source,
    machine: &mut Machine,
    now: impl Fn() -> Instant,
    mut report: impl FnMut(Change),
) -> bool {
    let timeout = (machine.level() != Level::Normal || machine.rechecks > 0).then_some(RECHECK);
    machine.rechecks = if source.wait(timeout) {
        RECHECKS
    } else {
        machine.rechecks.saturating_sub(1)
    };
    let Some(reading) = source.read() else {
        return false;
    };
    if let Some(change) = machine.update(now(), reading) {
        report(change);
    }
    true
}

/// How long to wait before looking for a pressure source again after losing or not finding one.
pub const REOPEN: Duration = Duration::from_secs(30);

/// Watches for good: opens a source, steps until it stops giving readings (a cgroup that went away, say), says so,
/// pauses and opens one again, which falls back to the next file if the first is gone. `pause` returns false to stop,
/// which only a test does.
pub fn watch<S: Source>(
    mut open: impl FnMut() -> Option<S>,
    machine: &mut Machine,
    now: impl Fn() -> Instant,
    mut report: impl FnMut(Change),
    mut pause: impl FnMut(Duration) -> bool,
) {
    loop {
        match open() {
            Some(mut source) => {
                while step(&mut source, machine, &now, &mut report) {}
                eprintln!("stats: lost the memory pressure source; looking for one again");
            }
            None => eprintln!("stats: no memory pressure information; looking again later"),
        }
        if !pause(REOPEN) {
            return;
        }
    }
}

/// Where pressure is read: the apps' own cgroup first, which is what systemd-oomd watches and which a user
/// may set triggers on; then the whole machine.
pub fn pressure_files(own_cgroup: &str) -> Vec<PathBuf> {
    files_for(own_cgroup, "memory")
}

/// The same for any resource the kernel keeps pressure for (`memory`, `cpu`, `io`).
pub fn files_for(own_cgroup: &str, resource: &str) -> Vec<PathBuf> {
    let mut files = Vec::new();
    // `0::/user.slice/user-1000.slice/user@1000.service/session.slice/autark-stats.service`
    let mut path = String::new();
    for part in own_cgroup.trim_start_matches('/').split('/') {
        path.push('/');
        path.push_str(part);
        if part.starts_with("user@") && part.ends_with(".service") {
            files.push(
                Path::new("/sys/fs/cgroup")
                    .join(path.trim_start_matches('/'))
                    .join(format!("app.slice/{resource}.pressure")),
            );
            break;
        }
    }
    files.push(PathBuf::from(format!("/proc/pressure/{resource}")));
    files
}

/// This process's cgroup, from `/proc/self/cgroup`.
pub fn own_cgroup() -> String {
    std::fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("0::").map(str::to_owned))
        })
        .unwrap_or_default()
}

/// The kernel's pressure file and the triggers set on it. Without triggers (they need a cgroup the user owns, or
/// root) it looks every [`POLL`].
pub struct Kernel {
    path: PathBuf,
    triggers: Vec<File>,
}

impl Kernel {
    pub fn open() -> Option<Self> {
        let files = pressure_files(&own_cgroup());
        let mut readable = None;
        for path in files {
            if std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| parse(&text))
                .is_none()
            {
                continue;
            }
            let triggers: Vec<File> = [
                // Ten seconds is the longest window: these match [`WARN_AT`] and [`HIGH_AT`] percent of it.
                "some 2000000 10000000",
                "full 1000000 10000000",
            ]
            .iter()
            .filter_map(|trigger| set_trigger(&path, trigger).ok())
            .collect();
            if !triggers.is_empty() {
                return Some(Self { path, triggers });
            }
            readable.get_or_insert(path);
        }
        Some(Self {
            path: readable?,
            triggers: Vec::new(),
        })
    }

    /// The file read.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn has_triggers(&self) -> bool {
        !self.triggers.is_empty()
    }
}

pub fn set_trigger(path: &Path, trigger: &str) -> std::io::Result<File> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    // One write, with the NUL the kernel wants at the end.
    file.write_all(format!("{trigger}\0").as_bytes())?;
    Ok(file)
}

impl Source for Kernel {
    fn wait(&mut self, timeout: Option<Duration>) -> bool {
        use rustix::event::{PollFd, PollFlags, poll};
        if self.triggers.is_empty() {
            std::thread::sleep(timeout.map_or(POLL, |timeout| timeout.min(POLL)));
            return false;
        }
        let mut fds: Vec<PollFd> = self
            .triggers
            .iter()
            .map(|file| PollFd::new(file, PollFlags::PRI))
            .collect();
        let timeout = timeout.map(|timeout| rustix::event::Timespec {
            tv_sec: timeout.as_secs() as _,
            tv_nsec: timeout.subsec_nanos() as _,
        });
        let _ = poll(&mut fds, timeout.as_ref());
        let fired = fds.iter().any(|fd| fd.revents().contains(PollFlags::PRI));
        // A trigger whose cgroup is gone reports an error for good; stop polling it.
        let broken: Vec<bool> = fds
            .iter()
            .map(|fd| {
                fd.revents()
                    .intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL)
            })
            .collect();
        drop(fds);
        let mut broken = broken.into_iter();
        self.triggers.retain(|_| !broken.next().unwrap_or(false));
        if self.triggers.is_empty() {
            std::thread::sleep(POLL);
        }
        fired
    }

    fn read(&mut self) -> Option<Reading> {
        parse(&std::fs::read_to_string(&self.path).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(some: f64, full: f64) -> Reading {
        Reading {
            some: Stall { avg10: some },
            full: Stall { avg10: full },
        }
    }

    #[test]
    fn parses_a_pressure_file() {
        let text = "some avg10=1.50 avg60=0.40 avg300=0.10 total=123456\n\
                    full avg10=0.25 avg60=0.00 avg300=0.00 total=789\n";
        assert_eq!(parse(text), Some(reading(1.5, 0.25)));
    }

    #[test]
    fn rejects_anything_else() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("some avg10=1.0 avg60=0 total=1\n"), None);
        assert_eq!(parse("some avg10=x total=1\nfull avg10=0 total=1\n"), None);
    }

    #[test]
    fn a_quiet_machine_says_nothing() {
        let mut machine = Machine::default();
        assert_eq!(machine.update(Instant::now(), reading(3.0, 0.0)), None);
        assert_eq!(machine.level(), Level::Normal);
    }

    #[test]
    fn warns_without_asking() {
        let mut machine = Machine::default();
        let change = machine.update(Instant::now(), reading(25.0, 1.0)).unwrap();
        assert_eq!(change.level, Level::Warning);
        assert!(!change.ask);
    }

    #[test]
    fn asks_when_thrashing() {
        let mut machine = Machine::default();
        let change = machine.update(Instant::now(), reading(60.0, 12.0)).unwrap();
        assert_eq!(change.level, Level::High);
        assert!(change.ask);
    }

    #[test]
    fn asks_once_for_the_climb_from_warning_to_high() {
        let (mut machine, now) = (Machine::default(), Instant::now());
        assert!(!machine.update(now, reading(25.0, 1.0)).unwrap().ask);
        assert!(machine.update(now, reading(60.0, 12.0)).unwrap().ask);
        assert_eq!(machine.update(now, reading(70.0, 30.0)), None);
    }

    #[test]
    fn a_level_ends_only_below_the_lower_threshold() {
        let (mut machine, now) = (Machine::default(), Instant::now());
        machine.update(now, reading(60.0, 12.0));
        // Under HIGH_AT but over HIGH_OFF: still high.
        assert_eq!(machine.update(now, reading(40.0, 7.0)), None);
        let change = machine.update(now, reading(40.0, 4.0)).unwrap();
        assert_eq!(change.level, Level::Warning);
        // Under WARN_AT but over WARN_OFF: still a warning.
        assert_eq!(machine.update(now, reading(15.0, 0.0)), None);
        let change = machine.update(now, reading(5.0, 0.0)).unwrap();
        assert_eq!(change.level, Level::Normal);
    }

    #[test]
    fn does_not_ask_again_within_the_cooldown() {
        let (mut machine, start) = (Machine::default(), Instant::now());
        assert!(machine.update(start, reading(60.0, 12.0)).unwrap().ask);
        machine.update(start, reading(0.0, 0.0));
        let soon = start + COOLDOWN - Duration::from_secs(1);
        let change = machine.update(soon, reading(60.0, 12.0)).unwrap();
        assert_eq!(change.level, Level::High);
        assert!(!change.ask);
    }

    #[test]
    fn asks_again_after_the_cooldown() {
        let (mut machine, start) = (Machine::default(), Instant::now());
        machine.update(start, reading(60.0, 12.0));
        machine.update(start, reading(0.0, 0.0));
        let later = start + COOLDOWN;
        assert!(machine.update(later, reading(60.0, 12.0)).unwrap().ask);
    }

    /// Readings in order, and the timeouts each wait was given.
    struct Fake {
        readings: Vec<Option<Reading>>,
        waits: Vec<Option<Duration>>,
    }

    impl Source for Fake {
        fn wait(&mut self, timeout: Option<Duration>) -> bool {
            self.waits.push(timeout);
            false
        }
        fn read(&mut self) -> Option<Reading> {
            self.readings.remove(0)
        }
    }

    #[test]
    fn steps_wait_for_a_trigger_only_while_normal() {
        let mut source = Fake {
            readings: vec![Some(reading(0.0, 0.0)), Some(reading(60.0, 12.0)), None],
            waits: vec![],
        };
        let (mut machine, mut changes) = (Machine::default(), vec![]);
        let now = Instant::now();
        assert!(step(&mut source, &mut machine, || now, |c| changes.push(c)));
        assert!(step(&mut source, &mut machine, || now, |c| changes.push(c)));
        assert!(!step(
            &mut source,
            &mut machine,
            || now,
            |c| changes.push(c)
        ));
        assert_eq!(source.waits, [None, None, Some(RECHECK)]);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].level, Level::High);
        assert!(changes[0].ask);
    }

    #[test]
    fn watches_the_apps_cgroup_of_the_user_manager() {
        let own =
            "/user.slice/user-1000.slice/user@1000.service/session.slice/autark-stats.service";
        assert_eq!(
            pressure_files(own),
            [
                PathBuf::from(
                    "/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/memory.pressure"
                ),
                PathBuf::from("/proc/pressure/memory"),
            ]
        );
        assert_eq!(
            pressure_files("/system.slice/x.service"),
            [PathBuf::from("/proc/pressure/memory")]
        );
    }

    #[test]
    fn asks_late_when_thrashing_returns_inside_the_cooldown_and_goes_on() {
        let (mut machine, start) = (Machine::default(), Instant::now());
        assert!(machine.update(start, reading(60.0, 12.0)).unwrap().ask);
        machine.update(start, reading(0.0, 0.0));
        let back = start + Duration::from_secs(60);
        let change = machine.update(back, reading(60.0, 12.0)).unwrap();
        assert!(!change.ask);
        // Still high, nothing new to say until the cooldown ends.
        assert_eq!(
            machine.update(back + Duration::from_secs(60), reading(60.0, 12.0)),
            None
        );
        let due = machine
            .update(start + COOLDOWN, reading(60.0, 12.0))
            .unwrap();
        assert_eq!((due.level, due.ask), (Level::High, true));
        // And only once.
        assert_eq!(
            machine.update(start + COOLDOWN * 2, reading(60.0, 12.0)),
            None
        );
    }

    #[test]
    fn does_not_ask_late_if_the_thrashing_ended() {
        let (mut machine, start) = (Machine::default(), Instant::now());
        machine.update(start, reading(60.0, 12.0));
        machine.update(start, reading(0.0, 0.0));
        machine.update(start + Duration::from_secs(60), reading(60.0, 12.0));
        machine.update(start + Duration::from_secs(120), reading(0.0, 0.0));
        assert_eq!(machine.update(start + COOLDOWN, reading(0.0, 0.0)), None);
        assert_eq!(machine.update(start + COOLDOWN, reading(0.0, 0.0)), None);
    }

    /// Reports a trigger on the waits listed, and the readings in order.
    struct Triggered {
        fires: Vec<bool>,
        waits: Vec<Option<Duration>>,
    }

    impl Source for Triggered {
        fn wait(&mut self, timeout: Option<Duration>) -> bool {
            self.waits.push(timeout);
            self.fires.remove(0)
        }
        fn read(&mut self) -> Option<Reading> {
            Some(reading(0.0, 0.0))
        }
    }

    #[test]
    fn looks_again_a_couple_of_times_after_a_trigger() {
        let mut source = Triggered {
            fires: vec![true, false, false, false],
            waits: vec![],
        };
        let (mut machine, now) = (Machine::default(), Instant::now());
        for _ in 0..4 {
            step(&mut source, &mut machine, || now, |_| {});
        }
        assert_eq!(source.waits, [None, Some(RECHECK), Some(RECHECK), None]);
    }

    /// A source that gives one reading and then nothing.
    struct Once(bool);

    impl Source for Once {
        fn wait(&mut self, _: Option<Duration>) -> bool {
            false
        }
        fn read(&mut self) -> Option<Reading> {
            std::mem::replace(&mut self.0, false).then(|| reading(60.0, 12.0))
        }
    }

    #[test]
    fn watching_opens_a_source_again_when_it_is_lost() {
        let (mut opened, mut pauses) = (0, vec![]);
        let (mut machine, now, mut changes) = (Machine::default(), Instant::now(), vec![]);
        watch(
            || {
                opened += 1;
                // The second look finds nothing, the third finds a source.
                (opened != 2).then_some(Once(true))
            },
            &mut machine,
            || now,
            |change| changes.push(change),
            |wait| {
                pauses.push(wait);
                pauses.len() < 3
            },
        );
        assert_eq!(opened, 3);
        assert_eq!(pauses, [REOPEN; 3]);
        assert_eq!(changes.len(), 1);
    }
}
