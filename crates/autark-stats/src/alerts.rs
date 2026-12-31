//! Alerts about the processor: one that has been overloaded for minutes, and one that is hot.
//!
//! The other system alerts are elsewhere: memory pressure is `psi`, free space is `space`, and a low battery is
//! autark-power's. Nothing here polls while the machine is fine.
//!
//! The CPU alert waits on the kernel. A pressure trigger on `cpu.pressure` wakes the thread when tasks were kept
//! waiting for a processor for a set share of a ten second window, at most once a window, and the thread otherwise
//! sleeps in `poll` with no timeout. The decisions are in [`CpuMachine`]: a run of triggers that follow each other, which
//! is the processor being overloaded without a break, for the configured minutes. This is run-queue pressure, not
//! utilisation: a processor that is busy but never has more to run than it can run is not overloaded, and says nothing.
//!
//! The temperature has no event to wait on, so it is looked at on a slow timer ([`Config::temperature_check`], a minute
//! at the least): a few small files of sysfs, and none at all when the machine has no sensor we know.
//!
//! Each alert is once per episode (see [`CpuMachine`] and [`TempMachine`]). The thresholds are in `alerts.toml`, which is
//! followed while the service runs (see `reload`): a change restarts only the alert it touches.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;

/// `alerts.toml`, in `~/.config/autark` or `/etc/autark`. A key left out takes the default. Followed while the service runs.
///
/// ```toml
/// cpu = true                # tell about a processor overloaded for a while
/// cpu_pressure = 50         # percent of a ten second window that tasks waited for a processor
/// cpu_minutes = 2           # for this long without a break
/// temperature = true
/// temperature_celsius = 93  # the hottest processor sensor, in degrees
/// temperature_check = 60    # seconds between looks, 60 at the least
/// memory = true             # ask to force quit something when memory runs short
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub cpu: bool,
    pub cpu_pressure: u32,
    pub cpu_minutes: u32,
    pub temperature: bool,
    pub temperature_celsius: u32,
    pub temperature_check: u32,
    pub memory: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cpu: true,
            cpu_pressure: 50,
            cpu_minutes: 2,
            temperature: true,
            temperature_celsius: 93,
            temperature_check: 60,
            memory: true,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        Self::load_from(&autark_common::config::paths("alerts"))
    }

    /// The first of `paths` that reads and parses, else the defaults. A file that doesn't parse is reported and skipped, so
    /// a typo while editing leaves the alerts running.
    pub fn load_from(paths: &[std::path::PathBuf]) -> Self {
        for path in paths {
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            match toml::from_str::<Config>(&text) {
                Ok(config) => return config.clamped(),
                Err(err) => eprintln!("{}: {err}", path.display()),
            }
        }
        Self::default()
    }

    /// Whether the CPU alert (the thread and its trigger) has to start again for `new`.
    pub fn cpu_differs(&self, new: &Config) -> bool {
        (self.cpu, self.cpu_pressure, self.cpu_minutes)
            != (new.cpu, new.cpu_pressure, new.cpu_minutes)
    }

    /// Whether the temperature alert has to start again for `new`.
    pub fn temperature_differs(&self, new: &Config) -> bool {
        (
            self.temperature,
            self.temperature_celsius,
            self.temperature_check,
        ) != (
            new.temperature,
            new.temperature_celsius,
            new.temperature_check,
        )
    }

    /// Values a typo cannot make silly: a trigger of 1 % would fire all the time, and a check every second would
    /// wake the machine for nothing.
    pub fn clamped(mut self) -> Self {
        self.cpu_pressure = self.cpu_pressure.clamp(10, 100);
        self.cpu_minutes = self.cpu_minutes.clamp(1, 60);
        self.temperature_celsius = self.temperature_celsius.clamp(50, 120);
        self.temperature_check = self.temperature_check.clamp(60, 3600);
        self
    }

    pub fn check_every(&self) -> Duration {
        Duration::from_secs(self.temperature_check.into())
    }

    /// The trigger to set: tasks stalled for `cpu_pressure` percent of the longest window the kernel allows.
    pub fn cpu_trigger(&self) -> String {
        format!(
            "some {} {}",
            self.cpu_pressure * 100_000,
            WINDOW.as_micros()
        )
    }
}

/// The window of the trigger, the longest the kernel allows, and so the most often it can fire.
pub const WINDOW: Duration = Duration::from_secs(10);
/// Triggers this far apart still belong to one run: the window and a little for the kernel's own timing.
pub const GAP: Duration = Duration::from_secs(15);
/// With no trigger for this long the overload is over, and the next one is a new episode with a new notice.
pub const QUIET: Duration = Duration::from_secs(60);

/// What the CPU machine says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuChange {
    /// Overloaded for `minutes` without a break: tell the user, once.
    Overloaded { minutes: u32 },
    /// It has been quiet long enough: the episode is over, and a notice about it can go.
    Over,
}

/// Follows the pressure triggers. A trigger means the last ten seconds were overloaded; triggers each within [`GAP`] of
/// the one before make a run; a run of the configured length is an alert. One alert for the episode, which goes on
/// through a short break in the triggers and ends after [`QUIET`] without one.
#[derive(Debug)]
pub struct CpuMachine {
    need: Duration,
    /// When the run began, counting the window before its first trigger.
    started: Option<Instant>,
    last: Option<Instant>,
    alerted: bool,
}

impl CpuMachine {
    pub fn new(minutes: u32) -> Self {
        Self {
            need: Duration::from_secs(u64::from(minutes) * 60),
            started: None,
            last: None,
            alerted: false,
        }
    }

    /// A trigger fired at `now`.
    pub fn fired(&mut self, now: Instant) -> Option<CpuChange> {
        let continues = self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) <= GAP);
        if !continues {
            // A first trigger, or one after a break: a new run. The episode is the same one if it has not gone quiet.
            self.started = Some(now.checked_sub(WINDOW).unwrap_or(now));
        }
        self.last = Some(now);
        let run = now.saturating_duration_since(self.started.unwrap_or(now));
        if run >= self.need && !self.alerted {
            self.alerted = true;
            return Some(CpuChange::Overloaded {
                minutes: (self.need.as_secs() / 60) as u32,
            });
        }
        None
    }

    /// Nothing fired while the thread waited, at `now`.
    pub fn quiet(&mut self, now: Instant) -> Option<CpuChange> {
        let last = self.last?;
        if now.saturating_duration_since(last) < QUIET {
            return None;
        }
        let was = self.alerted;
        *self = Self::new((self.need.as_secs() / 60) as u32);
        was.then_some(CpuChange::Over)
    }

    /// How long the thread may wait for a trigger: for ever while nothing is going on, and while an episode is on, until
    /// it would be over.
    pub fn wait_for(&self, now: Instant) -> Option<Duration> {
        let last = self.last?;
        Some((last + QUIET).saturating_duration_since(now))
    }
}

/// What a wait for a trigger came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Fired,
    TimedOut,
    /// The source is gone (its cgroup went away).
    Lost,
    /// The [`Stop`] was fired: the configuration changed, and this thread is to end.
    Stopped,
}

/// Wakes a thread that sleeps in `poll`: an eventfd that is readable once fired, so the thread needs no timeout to be
/// stopped.
pub struct Stop(std::os::fd::OwnedFd);

impl Stop {
    pub fn new() -> std::io::Result<std::sync::Arc<Self>> {
        use rustix::event::{EventfdFlags, eventfd};
        Ok(std::sync::Arc::new(Self(eventfd(
            0,
            EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK,
        )?)))
    }

    pub fn fire(&self) {
        let _ = rustix::io::write(&self.0, &1u64.to_ne_bytes());
    }

    pub fn is_set(&self) -> bool {
        self.wait(Some(Duration::ZERO))
    }

    /// Sleeps for `timeout` (for ever with `None`) or until fired; true if it was fired.
    pub fn wait(&self, timeout: Option<Duration>) -> bool {
        use rustix::event::{PollFd, PollFlags, poll};
        let mut fds = [PollFd::new(&self.0, PollFlags::IN)];
        let timeout = timeout.map(timespec);
        let _ = poll(&mut fds, timeout.as_ref());
        fds[0].revents().contains(PollFlags::IN)
    }
}

fn timespec(timeout: Duration) -> rustix::event::Timespec {
    rustix::event::Timespec {
        tv_sec: timeout.as_secs() as _,
        tv_nsec: timeout.subsec_nanos() as _,
    }
}

pub trait CpuSource {
    /// Waits for a trigger, for `timeout` at the most, or for ever with `None`.
    fn wait(&mut self, timeout: Option<Duration>) -> Wait;
}

/// One round. Returns false when the source is lost.
pub fn cpu_step(
    source: &mut impl CpuSource,
    machine: &mut CpuMachine,
    now: impl Fn() -> Instant,
    mut report: impl FnMut(CpuChange),
) -> bool {
    let timeout = machine.wait_for(now());
    let change = match source.wait(timeout) {
        Wait::Fired => machine.fired(now()),
        Wait::TimedOut => machine.quiet(now()),
        Wait::Lost | Wait::Stopped => return false,
    };
    if let Some(change) = change {
        report(change);
    }
    true
}

/// The kernel's trigger on a `cpu.pressure` file, and the [`Stop`] that ends the wait on it.
pub struct Trigger(std::fs::File, std::sync::Arc<Stop>);

impl Trigger {
    /// Sets `trigger` on the apps' own cgroup first, which a user may, then on the whole machine, which only some may.
    pub fn open(trigger: &str, stop: std::sync::Arc<Stop>) -> Option<Self> {
        crate::psi::files_for(&crate::psi::own_cgroup(), "cpu")
            .iter()
            .find_map(|path| crate::psi::set_trigger(path, trigger).ok())
            .map(|file| Self(file, stop))
    }
}

impl CpuSource for Trigger {
    fn wait(&mut self, timeout: Option<Duration>) -> Wait {
        use rustix::event::{PollFd, PollFlags, poll};
        let mut fds = [
            PollFd::new(&self.0, PollFlags::PRI),
            PollFd::new(&self.1.0, PollFlags::IN),
        ];
        let timeout = timeout.map(timespec);
        if poll(&mut fds, timeout.as_ref()).is_err() {
            // Interrupted: look again.
            return Wait::TimedOut;
        }
        if fds[1].revents().contains(PollFlags::IN) {
            return Wait::Stopped;
        }
        let revents = fds[0].revents();
        if revents.intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL) {
            Wait::Lost
        } else if revents.contains(PollFlags::PRI) {
            Wait::Fired
        } else {
            Wait::TimedOut
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------

/// A reading of a processor sensor.
#[derive(Clone, Debug, PartialEq)]
pub struct Sensor {
    pub label: String,
    pub celsius: f64,
}

/// `hwmon` chips that are the processor's (or the SoC's).
const CPU_CHIPS: [&str; 5] = [
    "coretemp",
    "k10temp",
    "zenpower",
    "cpu_thermal",
    "soc_thermal",
];

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// Thousandths of a degree as written by sysfs; nothing for a reading that cannot be a processor's.
fn millidegrees(text: &str) -> Option<f64> {
    let celsius = text.parse::<f64>().ok()? / 1000.0;
    (1.0..=150.0).contains(&celsius).then_some(celsius)
}

/// Every processor temperature sensor under `sys` (`/sys`, or a copy of its files in a test): the temperatures of the
/// `hwmon` chips of [`CPU_CHIPS`], and, if there are none, the thermal zones named for the package, the processor or the
/// SoC. Sensors that cannot be read are left out.
pub fn read_sensors(sys: &Path) -> Vec<Sensor> {
    let mut found = Vec::new();
    let mut chips: Vec<_> = std::fs::read_dir(sys.join("class/hwmon"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    chips.sort();
    for chip in chips {
        let name = read_trimmed(&chip.join("name")).unwrap_or_default();
        if !CPU_CHIPS.contains(&name.as_str()) {
            continue;
        }
        let mut inputs: Vec<_> = std::fs::read_dir(&chip)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let file = entry.file_name().to_string_lossy().into_owned();
                let number = file
                    .strip_prefix("temp")?
                    .strip_suffix("_input")?
                    .to_owned();
                Some((number, entry.path()))
            })
            .collect();
        inputs.sort();
        for (number, path) in inputs {
            let Some(celsius) = read_trimmed(&path).as_deref().and_then(millidegrees) else {
                continue;
            };
            let label = read_trimmed(&chip.join(format!("temp{number}_label")))
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| "The processor".to_owned());
            found.push(Sensor { label, celsius });
        }
    }
    if !found.is_empty() {
        return found;
    }
    let mut zones: Vec<_> = std::fs::read_dir(sys.join("class/thermal"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("thermal_zone"))
        })
        .collect();
    zones.sort();
    for zone in zones {
        let kind = read_trimmed(&zone.join("type")).unwrap_or_default();
        let lower = kind.to_ascii_lowercase();
        if !(lower.contains("pkg") || lower.contains("cpu") || lower.contains("soc")) {
            continue;
        }
        if let Some(celsius) = read_trimmed(&zone.join("temp"))
            .as_deref()
            .and_then(millidegrees)
        {
            found.push(Sensor {
                label: "The processor".to_owned(),
                celsius,
            });
        }
    }
    found
}

/// The hottest of the sensors.
pub fn hottest(sensors: &[Sensor]) -> Option<&Sensor> {
    sensors
        .iter()
        .max_by(|a, b| a.celsius.total_cmp(&b.celsius))
}

/// How far below the limit it must fall for the alert to end, so a reading that hovers does not make notice after notice.
pub const COOL_BY: f64 = 7.0;

#[derive(Clone, Debug, PartialEq)]
pub enum TempChange {
    /// At or over the limit: tell the user, once.
    Hot { label: String, celsius: f64 },
    /// Cooled below the limit by [`COOL_BY`]: a notice about it can go.
    Cooled,
}

#[derive(Debug)]
pub struct TempMachine {
    limit: f64,
    hot: bool,
}

impl TempMachine {
    pub fn new(celsius: u32) -> Self {
        Self {
            limit: f64::from(celsius),
            hot: false,
        }
    }

    /// A look at the sensors. `None` (nothing could be read) changes nothing.
    pub fn update(&mut self, hottest: Option<&Sensor>) -> Option<TempChange> {
        let sensor = hottest?;
        if !self.hot && sensor.celsius >= self.limit {
            self.hot = true;
            return Some(TempChange::Hot {
                label: sensor.label.clone(),
                celsius: sensor.celsius,
            });
        }
        if self.hot && sensor.celsius < self.limit - COOL_BY {
            self.hot = false;
            return Some(TempChange::Cooled);
        }
        None
    }
}

// ---------------------------------------------------------------------------------------------------------------------

/// The words of a notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub summary: String,
    pub body: String,
    pub icon: &'static str,
    /// 1 is normal and 2 is critical.
    pub urgency: u8,
}

pub fn cpu_text(minutes: u32) -> Text {
    let for_how_long = if minutes == 1 {
        "a minute".to_owned()
    } else {
        format!("{minutes} minutes")
    };
    Text {
        summary: "The processor is overloaded".to_owned(),
        body: format!(
            "Apps have been waiting for it for {for_how_long}. Open Activity to see which one is using it."
        ),
        icon: "utilities-system-monitor",
        urgency: 1,
    }
}

pub fn temperature_text(label: &str, celsius: f64) -> Text {
    Text {
        summary: "The processor is running hot".to_owned(),
        body: format!(
            "{label} is at {celsius:.0} °C. Close what is busy, and make sure the vents are clear."
        ),
        icon: "dialog-warning",
        urgency: 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sensor(celsius: f64) -> Sensor {
        Sensor {
            label: "Package id 0".to_owned(),
            celsius,
        }
    }

    #[test]
    fn the_config_has_defaults_a_file_can_change_and_a_typo_cannot_make_silly() {
        let config: Config = toml::from_str("").unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(config.cpu_trigger(), "some 5000000 10000000");
        let config: Config =
            toml::from_str("cpu = false\ncpu_pressure = 80\ntemperature_celsius = 95").unwrap();
        assert!(!config.cpu && config.temperature);
        assert_eq!(config.clamped().cpu_trigger(), "some 8000000 10000000");
        assert!(toml::from_str::<Config>("cpu_presure = 80").is_err());
        let wild = Config {
            cpu_pressure: 1,
            cpu_minutes: 0,
            temperature_celsius: 5,
            temperature_check: 1,
            ..Config::default()
        }
        .clamped();
        assert_eq!(
            (
                wild.cpu_pressure,
                wild.cpu_minutes,
                wild.temperature_celsius,
                wild.temperature_check
            ),
            (10, 1, 50, 60)
        );
        assert_eq!(wild.check_every(), Duration::from_secs(60));
    }

    /// Triggers every ten seconds from `start`, `count` of them; returns what the machine said at each.
    fn run(machine: &mut CpuMachine, start: Instant, count: u32) -> Vec<Option<CpuChange>> {
        (0..count)
            .map(|i| machine.fired(start + Duration::from_secs(10 * u64::from(i))))
            .collect()
    }

    #[test]
    fn the_memory_warning_has_a_switch_and_the_hot_notice_waits_past_the_automations_ceiling() {
        let config = Config::default();
        assert!(config.memory);
        // The automations hold the processor at 90 degrees: a notice there would come on every long load.
        assert_eq!(config.temperature_celsius, 93);
        let off: Config = toml::from_str("memory = false").unwrap();
        assert!(!off.memory && off.cpu && off.temperature);
        assert!(!config.cpu_differs(&off) && !config.temperature_differs(&off));
    }

    #[test]
    fn a_changed_setting_restarts_only_the_alert_it_touches() {
        let old = Config::default();
        let hotter = Config {
            temperature_celsius: 95,
            ..Config::default()
        };
        assert!(old.temperature_differs(&hotter) && !old.cpu_differs(&hotter));
        let longer = Config {
            cpu_minutes: 5,
            ..Config::default()
        };
        assert!(old.cpu_differs(&longer) && !old.temperature_differs(&longer));
        assert!(!old.cpu_differs(&old) && !old.temperature_differs(&old));
    }

    #[test]
    fn the_file_is_read_clamped_and_a_typo_leaves_the_next_file_or_the_defaults() {
        let dir = fixture(&[
            ("user.toml", "cpu_pressure = 1\ntemperature = false\n"),
            ("typo.toml", "cpu_presure = 80\n"),
            ("system.toml", "cpu_minutes = 7\n"),
        ]);
        let path = |name: &str| dir.join(name);
        let config = Config::load_from(&[path("user.toml"), path("system.toml")]);
        assert_eq!((config.cpu_pressure, config.temperature), (10, false));
        assert_eq!(config.cpu_minutes, 2);
        let config = Config::load_from(&[path("typo.toml"), path("system.toml")]);
        assert_eq!(config.cpu_minutes, 7);
        assert_eq!(Config::load_from(&[path("none.toml")]), Config::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn firing_the_stop_ends_a_wait_with_no_timeout_and_a_sleep() {
        let stop = Stop::new().unwrap();
        assert!(!stop.is_set());
        assert!(!stop.wait(Some(Duration::from_millis(10))));
        let mut trigger = Trigger(std::fs::File::open("/dev/null").unwrap(), stop.clone());
        assert_eq!(
            trigger.wait(Some(Duration::from_millis(10))),
            Wait::TimedOut
        );
        let firing = stop.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            firing.fire();
        });
        // No timeout at all: only the stop can end it.
        assert_eq!(trigger.wait(None), Wait::Stopped);
        assert!(stop.is_set() && stop.wait(None));
        thread.join().unwrap();
    }

    #[test]
    fn the_processor_alert_sends_the_reader_to_the_window_its_button_opens() {
        assert_eq!(
            cpu_text(2).body,
            "Apps have been waiting for it for 2 minutes. Open Activity to see which one is using it."
        );
    }

    #[test]
    fn two_minutes_of_triggers_without_a_break_is_one_alert() {
        let start = Instant::now() + Duration::from_secs(1000);
        let mut machine = CpuMachine::new(2);
        let said = run(&mut machine, start, 30);
        // The window before the first trigger counts: ten seconds, then a trigger every ten, reaches 120 s at the 12th.
        let at: Vec<usize> = said
            .iter()
            .enumerate()
            .filter_map(|(i, change)| change.map(|_| i))
            .collect();
        assert_eq!(at, [11]);
        assert_eq!(said[11], Some(CpuChange::Overloaded { minutes: 2 }));
    }

    #[test]
    fn a_shorter_overload_says_nothing_and_goes_quiet() {
        let start = Instant::now() + Duration::from_secs(1000);
        let mut machine = CpuMachine::new(2);
        assert!(run(&mut machine, start, 8).iter().all(Option::is_none));
        // The thread waits at most until the episode would be over, and then it is, with no notice to take down.
        let last = start + Duration::from_secs(70);
        assert_eq!(machine.wait_for(last), Some(QUIET));
        assert_eq!(machine.quiet(last + Duration::from_secs(59)), None);
        assert_eq!(machine.quiet(last + QUIET), None);
        assert_eq!(machine.wait_for(last + QUIET), None);
        // A new run starts from nothing: eight more triggers still do not make two minutes.
        assert!(
            run(&mut machine, last + Duration::from_secs(600), 8)
                .iter()
                .all(Option::is_none)
        );
    }

    #[test]
    fn a_break_restarts_the_run_but_not_the_episode_and_a_quiet_minute_ends_it() {
        let start = Instant::now() + Duration::from_secs(1000);
        let mut machine = CpuMachine::new(2);
        run(&mut machine, start, 12);
        // 40 s with nothing: shorter than QUIET, so the same episode; the run starts again and does not alert again.
        let again = start + Duration::from_secs(110 + 40);
        let said = run(&mut machine, again, 30);
        assert!(said.iter().all(Option::is_none));
        // A full quiet minute ends it (and says so, as there was an alert), and then a new overload alerts again.
        let last = again + Duration::from_secs(290);
        assert_eq!(machine.quiet(last + QUIET), Some(CpuChange::Over));
        assert_eq!(machine.quiet(last + QUIET * 2), None);
        let later = last + Duration::from_secs(3600);
        assert_eq!(
            run(&mut machine, later, 12)[11],
            Some(CpuChange::Overloaded { minutes: 2 })
        );
    }

    /// Hands out waits from a list, and the time as it was told.
    struct Script {
        waits: std::vec::IntoIter<Wait>,
        asked: Vec<Option<Duration>>,
    }

    impl CpuSource for Script {
        fn wait(&mut self, timeout: Option<Duration>) -> Wait {
            self.asked.push(timeout);
            self.waits.next().unwrap_or(Wait::Lost)
        }
    }

    #[test]
    fn the_thread_waits_for_ever_until_a_trigger_and_stops_when_the_source_is_lost() {
        let clock = std::cell::Cell::new(Instant::now() + Duration::from_secs(1000));
        let mut machine = CpuMachine::new(1);
        let mut source = Script {
            waits: [vec![Wait::Fired; 6], vec![Wait::TimedOut]]
                .concat()
                .into_iter(),
            asked: Vec::new(),
        };
        let mut said = Vec::new();
        let mut round = |source: &mut Script, machine: &mut CpuMachine, advance: u64| {
            clock.set(clock.get() + Duration::from_secs(advance));
            cpu_step(source, machine, || clock.get(), |change| said.push(change))
        };
        // Six triggers ten seconds apart: with the window before the first, that is the minute.
        assert!(round(&mut source, &mut machine, 0));
        for _ in 0..5 {
            assert!(round(&mut source, &mut machine, 10));
        }
        // A quiet minute ends it; then the source is lost.
        assert!(round(&mut source, &mut machine, 60));
        assert!(!round(&mut source, &mut machine, 1));
        assert_eq!(
            said,
            [CpuChange::Overloaded { minutes: 1 }, CpuChange::Over]
        );
        // Nothing going on: no timeout at all; then at most what is left of the quiet minute.
        assert_eq!(source.asked[0], None);
        assert!(source.asked[1].is_some_and(|wait| wait <= QUIET));
    }

    fn fixture(files: &[(&str, &str)]) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "autark-stats-sys-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    #[test]
    fn processor_sensors_are_read_from_their_chips_and_nothing_else() {
        let sys = fixture(&[
            ("class/hwmon/hwmon2/name", "nvme\n"),
            ("class/hwmon/hwmon2/temp1_input", "71000\n"),
            ("class/hwmon/hwmon7/name", "coretemp\n"),
            ("class/hwmon/hwmon7/temp1_label", "Package id 0\n"),
            ("class/hwmon/hwmon7/temp1_input", "62000\n"),
            ("class/hwmon/hwmon7/temp2_label", "Core 0\n"),
            ("class/hwmon/hwmon7/temp2_input", "55500\n"),
            ("class/hwmon/hwmon7/temp3_input", "not a number\n"),
            ("class/hwmon/hwmon7/temp4_input", "0\n"),
            ("class/hwmon/hwmon7/temp1_max", "100000\n"),
            ("class/thermal/thermal_zone0/type", "x86_pkg_temp\n"),
            ("class/thermal/thermal_zone0/temp", "99000\n"),
        ]);
        let sensors = read_sensors(&sys);
        assert_eq!(
            sensors,
            [
                Sensor {
                    label: "Package id 0".into(),
                    celsius: 62.0
                },
                Sensor {
                    label: "Core 0".into(),
                    celsius: 55.5
                },
            ]
        );
        assert_eq!(hottest(&sensors).map(|s| s.celsius), Some(62.0));
        let _ = std::fs::remove_dir_all(&sys);
    }

    #[test]
    fn without_a_known_chip_the_thermal_zones_named_for_the_processor_are_used() {
        let sys = fixture(&[
            ("class/hwmon/hwmon1/name", "acpitz\n"),
            ("class/hwmon/hwmon1/temp1_input", "56000\n"),
            ("class/thermal/thermal_zone0/type", "acpitz\n"),
            ("class/thermal/thermal_zone0/temp", "56000\n"),
            ("class/thermal/thermal_zone1/type", "iwlwifi_1\n"),
            ("class/thermal/thermal_zone1/temp", "47000\n"),
            ("class/thermal/thermal_zone2/type", "x86_pkg_temp\n"),
            ("class/thermal/thermal_zone2/temp", "53000\n"),
            ("class/thermal/thermal_zone3/type", "TCPU\n"),
            ("class/thermal/thermal_zone3/temp", "54000\n"),
        ]);
        let celsius: Vec<f64> = read_sensors(&sys).iter().map(|s| s.celsius).collect();
        assert_eq!(celsius, [53.0, 54.0]);
        let _ = std::fs::remove_dir_all(&sys);
        // Nothing known at all: no sensors, so no timer.
        let empty = fixture(&[("class/hwmon/hwmon0/name", "BAT1\n")]);
        assert!(read_sensors(&empty).is_empty());
        assert!(hottest(&[]).is_none());
        let _ = std::fs::remove_dir_all(&empty);
        assert!(read_sensors(Path::new("/nonexistent/sys")).is_empty());
    }

    #[test]
    fn a_hot_processor_is_told_once_until_it_has_cooled_properly() {
        let mut machine = TempMachine::new(90);
        assert_eq!(machine.update(Some(&sensor(70.0))), None);
        assert_eq!(machine.update(None), None);
        assert_eq!(
            machine.update(Some(&sensor(90.0))),
            Some(TempChange::Hot {
                label: "Package id 0".into(),
                celsius: 90.0
            })
        );
        // Hotter, or hovering around the limit: nothing more.
        assert_eq!(machine.update(Some(&sensor(97.0))), None);
        assert_eq!(machine.update(Some(&sensor(89.0))), None);
        assert_eq!(machine.update(Some(&sensor(84.0))), None);
        assert_eq!(machine.update(Some(&sensor(91.0))), None);
        // Below the limit by COOL_BY: over, and the next time is a new episode.
        assert_eq!(
            machine.update(Some(&sensor(82.9))),
            Some(TempChange::Cooled)
        );
        assert_eq!(machine.update(Some(&sensor(60.0))), None);
        assert!(matches!(
            machine.update(Some(&sensor(95.0))),
            Some(TempChange::Hot { .. })
        ));
    }

    #[test]
    fn the_notices_say_what_and_for_how_long() {
        let text = cpu_text(2);
        assert_eq!(text.summary, "The processor is overloaded");
        assert!(text.body.contains("2 minutes"));
        assert!(cpu_text(1).body.contains("a minute"));
        let text = temperature_text("Package id 0", 93.4);
        assert!(text.body.starts_with("Package id 0 is at 93 °C."));
        assert!(text.urgency > cpu_text(2).urgency);
    }

    #[test]
    fn the_pressure_files_for_the_processor_are_the_apps_cgroup_then_the_machine() {
        let own = "/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope";
        let files = crate::psi::files_for(own, "cpu");
        assert_eq!(
            files,
            [
                std::path::PathBuf::from(
                    "/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/cpu.pressure"
                ),
                std::path::PathBuf::from("/proc/pressure/cpu"),
            ]
        );
    }
}
