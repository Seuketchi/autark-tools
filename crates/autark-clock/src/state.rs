//! What the clock remembers: the alarms, the timer that's running, a Pomodoro run and the stopwatch, in
//! `$XDG_STATE_HOME/autark/clock.toml`. The timers that actually ring are systemd's; this is what the window and the
//! Island's Timer page show, and what they need to take them back. Every field is optional, so a file from an older
//! clock still reads.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Alarm {
    /// Made from the time it was set, so it's the name of its systemd units.
    pub id: u64,
    pub hour: u8,
    pub minute: u8,
    /// Which days it rings, as `Mon` to `Sun`; none means once, at the next `hour:minute`.
    pub days: Vec<String>,
    /// For a one-time alarm, the date it rings (`2026-10-20`).
    pub date: Option<String>,
    pub label: String,
    pub enabled: bool,
}

impl Alarm {
    /// Whether ringing now, on `today` (`2026-10-20`) at `now_minutes` past midnight, is late: the laptop was off or
    /// asleep at the alarm's time and it rings as it comes back. A couple of minutes' slack is on time.
    pub fn missed(&self, today: &str, now_minutes: u32) -> bool {
        if self.date.as_deref().is_some_and(|date| date != today) {
            return true;
        }
        let set = u32::from(self.hour) * 60 + u32::from(self.minute);
        (now_minutes + 24 * 60 - set) % (24 * 60) > 2
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timer {
    /// The systemd unit counting it down. Empty while the timer is paused: nothing counts then.
    pub unit: String,
    /// When it rings, in seconds since the epoch, and how long it was set for.
    pub end: u64,
    pub total: u64,
    /// What it is called (the notification's title, and the Pomodoro's phase); empty is "Timer".
    pub label: String,
    /// While it is paused, the seconds that were left.
    pub paused_left: Option<u64>,
}

impl Timer {
    /// Seconds left at `now`: what was left when paused, or the time to `end`.
    pub fn left(&self, now: u64) -> u64 {
        self.paused_left
            .unwrap_or_else(|| self.end.saturating_sub(now))
    }

    pub fn paused(&self) -> bool {
        self.paused_left.is_some()
    }
}

/// A phase of a Pomodoro run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    Focus,
    Short,
    Long,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Focus => "Focus",
            Phase::Short => "Short break",
            Phase::Long => "Long break",
        }
    }
}

/// A Pomodoro run: the lengths (in minutes), and where it is. Its phase's countdown is the state's `timer`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pomodoro {
    pub focus: u32,
    pub short: u32,
    pub long: u32,
    /// A long break comes after every this many focus sessions.
    pub every: u32,
    /// How many focus sessions the run has.
    pub total: u32,
    /// The focus session it is in or has just had, from 1.
    pub session: u32,
    pub phase: Phase,
}

impl Default for Pomodoro {
    fn default() -> Self {
        Pomodoro {
            focus: 25,
            short: 5,
            long: 15,
            every: 4,
            total: 4,
            session: 1,
            phase: Phase::Focus,
        }
    }
}

impl Pomodoro {
    /// The values given, each kept to something usable (at least one minute, a break at least one session apart).
    pub fn with(focus: u32, short: u32, long: u32, every: u32, total: u32) -> Pomodoro {
        Pomodoro {
            focus: focus.clamp(1, 180),
            short: short.clamp(1, 180),
            long: long.clamp(1, 180),
            every: every.max(1),
            total: total.max(1),
            session: 1,
            phase: Phase::Focus,
        }
    }

    /// How long the phase lasts, in seconds.
    pub fn seconds(&self) -> u64 {
        let minutes = match self.phase {
            Phase::Focus => self.focus,
            Phase::Short => self.short,
            Phase::Long => self.long,
        };
        u64::from(minutes) * 60
    }

    /// The phase after this one, or `None` when the run is over: a short break after a focus session, a long one after
    /// every `every`th, and no break after the last session.
    pub fn next(&self) -> Option<Pomodoro> {
        let (phase, session) = match self.phase {
            Phase::Focus if self.session >= self.total => return None,
            Phase::Focus if self.session.is_multiple_of(self.every) => (Phase::Long, self.session),
            Phase::Focus => (Phase::Short, self.session),
            Phase::Short | Phase::Long => (Phase::Focus, self.session + 1),
        };
        Some(Pomodoro {
            phase,
            session,
            ..self.clone()
        })
    }

    /// What the countdown of this phase is called: `Focus 2 of 4`, `Short break`.
    pub fn label(&self) -> String {
        match self.phase {
            Phase::Focus => format!("Focus {} of {}", self.session, self.total),
            other => other.name().to_owned(),
        }
    }
}

/// The stopwatch, stored as the instant it was started and what it had counted before that.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stopwatch {
    pub running: bool,
    /// When the run in progress began, in milliseconds since the epoch.
    pub started: u64,
    /// What was counted before it, in milliseconds.
    pub before: u64,
}

impl Stopwatch {
    pub fn elapsed(&self, now_ms: u64) -> u64 {
        if self.running {
            self.before + now_ms.saturating_sub(self.started)
        } else {
            self.before
        }
    }

    pub fn start(&mut self, now_ms: u64) {
        if !self.running {
            self.running = true;
            self.started = now_ms;
        }
    }

    pub fn stop(&mut self, now_ms: u64) {
        self.before = self.elapsed(now_ms);
        self.running = false;
        self.started = 0;
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub alarms: Vec<Alarm>,
    pub timer: Option<Timer>,
    pub pomodoro: Option<Pomodoro>,
    pub stopwatch: Option<Stopwatch>,
}

pub fn path() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        });
    state.join("autark/clock.toml")
}

impl State {
    pub fn load() -> Self {
        let Ok(text) = std::fs::read_to_string(path()) else {
            return Self::default();
        };
        toml::from_str(&text).unwrap_or_else(|error| {
            eprintln!("clock: {}: {error}", path().display());
            Self::default()
        })
    }

    pub fn save(&self) {
        let path = path();
        let result = toml::to_string(self)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                path.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| autark_common::files::write_atomically(&path, text.as_bytes()))
            });
        if let Err(error) = result {
            eprintln!("clock: saving {}: {error}", path.display());
        }
    }
}

/// Seconds since the epoch.
pub fn now() -> u64 {
    now_ms() / 1000
}

/// Milliseconds since the epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alarm_that_rings_late_was_missed() {
        let daily = Alarm {
            hour: 7,
            minute: 5,
            ..Alarm::default()
        };
        assert!(!daily.missed("2026-10-20", 7 * 60 + 5));
        assert!(
            !daily.missed("2026-10-20", 7 * 60 + 6),
            "a minute late is on time"
        );
        assert!(
            daily.missed("2026-10-20", 8 * 60),
            "rang as the laptop woke"
        );
        let near_midnight = Alarm {
            hour: 23,
            minute: 59,
            ..Alarm::default()
        };
        assert!(!near_midnight.missed("2026-10-21", 0));
        let once = Alarm {
            date: Some("2026-10-19".into()),
            ..daily.clone()
        };
        assert!(once.missed("2026-10-20", 7 * 60 + 5), "a day late");
    }

    #[test]
    fn state_round_trips_and_an_empty_file_is_a_clean_start() {
        let state = State {
            alarms: vec![Alarm {
                id: 7,
                hour: 6,
                minute: 45,
                days: vec!["Mon".into(), "Fri".into()],
                date: None,
                label: "Gym".into(),
                enabled: true,
            }],
            timer: Some(Timer {
                unit: "autark-timer-1".into(),
                end: 1_800_000_000,
                total: 300,
                label: "Tea".into(),
                paused_left: None,
            }),
            pomodoro: Some(Pomodoro {
                phase: Phase::Short,
                session: 2,
                ..Pomodoro::default()
            }),
            stopwatch: Some(Stopwatch {
                running: true,
                started: 1_800_000_000_123,
                before: 4_000,
            }),
        };
        assert_eq!(
            toml::from_str::<State>(&toml::to_string(&state).unwrap()).unwrap(),
            state
        );
        assert_eq!(toml::from_str::<State>("").unwrap(), State::default());
    }

    #[test]
    fn a_file_from_the_older_clock_still_reads() {
        // Before the Island's Timer page: a timer with only its three fields, and no Pomodoro or stopwatch.
        let old = "[[alarms]]\nid = 1\nhour = 7\nminute = 0\nlabel = \"\"\nenabled = true\ndays = []\n\n[timer]\nunit = \"autark-timer-9\"\nend = 100\ntotal = 60\n";
        let state: State = toml::from_str(old).unwrap();
        assert_eq!(state.alarms.len(), 1);
        let timer = state.timer.unwrap();
        assert_eq!(
            (timer.unit.as_str(), timer.end, timer.total),
            ("autark-timer-9", 100, 60)
        );
        assert_eq!((timer.label.as_str(), timer.paused_left), ("", None));
        assert!(state.pomodoro.is_none() && state.stopwatch.is_none());
    }

    #[test]
    fn a_timer_reads_its_time_left_and_a_paused_one_keeps_it() {
        let mut timer = Timer {
            end: 1000,
            total: 600,
            ..Timer::default()
        };
        assert_eq!(timer.left(400), 600);
        assert_eq!(timer.left(1500), 0);
        timer.paused_left = Some(90);
        assert!(timer.paused());
        assert_eq!(timer.left(400), 90);
    }

    fn phases(run: &Pomodoro) -> Vec<(Phase, u32)> {
        let mut out = vec![(run.phase, run.session)];
        let mut at = run.clone();
        while let Some(next) = at.next() {
            out.push((next.phase, next.session));
            at = next;
        }
        out
    }

    #[test]
    fn a_pomodoro_has_a_long_break_after_every_nth_session_and_none_after_the_last() {
        use Phase::{Focus, Long, Short};
        let run = Pomodoro::with(25, 5, 15, 2, 5);
        assert_eq!(
            phases(&run),
            vec![
                (Focus, 1),
                (Short, 1),
                (Focus, 2),
                (Long, 2),
                (Focus, 3),
                (Short, 3),
                (Focus, 4),
                (Long, 4),
                (Focus, 5)
            ]
        );
        // The usual four: three short breaks and the run ends after the fourth session.
        assert_eq!(
            phases(&Pomodoro::default()),
            vec![
                (Focus, 1),
                (Short, 1),
                (Focus, 2),
                (Short, 2),
                (Focus, 3),
                (Short, 3),
                (Focus, 4)
            ]
        );
        assert_eq!(phases(&Pomodoro::with(25, 5, 15, 4, 1)), vec![(Focus, 1)]);
    }

    #[test]
    fn pomodoro_values_are_kept_usable_and_each_phase_knows_its_length_and_name() {
        let run = Pomodoro::with(0, 500, 15, 0, 0);
        assert_eq!((run.focus, run.short, run.every, run.total), (1, 180, 1, 1));
        let mut run = Pomodoro::default();
        assert_eq!(
            (run.seconds(), run.label()),
            (1500, "Focus 1 of 4".to_owned())
        );
        run.phase = Phase::Short;
        assert_eq!(
            (run.seconds(), run.label()),
            (300, "Short break".to_owned())
        );
        run.phase = Phase::Long;
        assert_eq!((run.seconds(), run.label()), (900, "Long break".to_owned()));
    }

    #[test]
    fn the_stopwatch_counts_from_its_start_instant_across_stops() {
        let mut watch = Stopwatch::default();
        assert_eq!(watch.elapsed(5_000), 0);
        watch.start(10_000);
        assert_eq!(watch.elapsed(12_500), 2_500);
        watch.start(11_000); // starting a running one does nothing
        assert_eq!(watch.elapsed(12_500), 2_500);
        watch.stop(13_000);
        assert_eq!((watch.running, watch.elapsed(99_000)), (false, 3_000));
        watch.start(20_000);
        assert_eq!(watch.elapsed(21_000), 4_000);
    }
}
