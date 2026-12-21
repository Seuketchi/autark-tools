//! `org.autark.NightLight1` on the session bus, for Settings and the bar.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Local};

use crate::schedule::{Config, Kind};

pub const PATH: &str = "/org/autark/NightLight1";

pub struct Shared {
    pub config: Config,
    /// Turned on or off by hand, until the schedule next changes (or for good, with no schedule).
    pub manual: Option<(bool, Option<DateTime<Local>>)>,
    pub active: bool,
    pub temperature: u32,
}

impl Shared {
    /// On or off by hand, until the next sunset or sunrise (or the custom times') undoes it.
    pub fn set_by_hand(&mut self, on: bool) {
        let now = Local::now();
        let scheduled = self.config.depth(now) > 0.0;
        if on == scheduled {
            self.manual = None;
        } else {
            let until = self
                .config
                .nights(now)
                .iter()
                .flat_map(|(start, end)| [*start, *end])
                .filter(|time| *time > now)
                .min();
            self.manual = Some((on, until));
        }
    }
}

impl Shared {
    /// Whether the setting by hand has run out at `now`. On by hand before a night lasts past the night's start
    /// until the fade-in has caught up, so the screen doesn't jump back to daylight and warm up all over again.
    pub fn manual_over(&self, now: DateTime<Local>) -> bool {
        let Some((on, Some(until))) = self.manual else {
            return false;
        };
        if now < until {
            return false;
        }
        let night_starts = self
            .config
            .nights(until)
            .iter()
            .any(|(start, _)| *start == until);
        let fading_in = now < until + self.config.fade() && self.config.depth(now) < 1.0;
        !(on && night_starts && fading_in)
    }
}

pub struct NightLight {
    pub shared: Arc<Mutex<Shared>>,
    pub wake: async_channel::Sender<()>,
}

#[zbus::interface(name = "org.autark.NightLight1")]
impl NightLight {
    /// On or off now; the schedule takes over again at its next change.
    async fn set_active(&self, on: bool) {
        self.shared.lock().unwrap().set_by_hand(on);
        let _ = self.wake.try_send(());
    }

    async fn toggle(&self) {
        let mut shared = self.shared.lock().unwrap();
        let on = !shared.active;
        shared.set_by_hand(on);
        let _ = self.wake.try_send(());
    }

    /// Reads `nightlight.toml` again, after Settings changes it.
    async fn reload(&self) {
        let mut shared = self.shared.lock().unwrap();
        shared.config = Config::load();
        shared.manual = None;
        let _ = self.wake.try_send(());
    }

    #[zbus(property)]
    async fn active(&self) -> bool {
        self.shared.lock().unwrap().active
    }

    /// Kelvin now: 6500 in daylight, the configured temperature at night, in between while fading.
    #[zbus(property)]
    async fn temperature(&self) -> u32 {
        self.shared.lock().unwrap().temperature
    }

    /// "sun", "custom" (also "sun" without coordinates) or "off".
    #[zbus(property)]
    async fn schedule(&self) -> String {
        match self.shared.lock().unwrap().config.kind() {
            Kind::Sun => "sun",
            Kind::Custom => "custom",
            Kind::Off => "off",
        }
        .into()
    }

    /// Tonight's night, or the next one: when it starts and ends, in Unix seconds; (0, 0) with no schedule.
    #[zbus(property)]
    async fn night(&self) -> (i64, i64) {
        let now = Local::now();
        let shared = self.shared.lock().unwrap();
        shared
            .config
            .nights(now)
            .into_iter()
            .find(|(_, end)| *end > now)
            .map_or((0, 0), |(start, end)| (start.timestamp(), end.timestamp()))
    }

    /// When it next turns on or off by itself, in Unix seconds; 0 when it won't (no schedule).
    #[zbus(property)]
    async fn until(&self) -> i64 {
        let now = Local::now();
        let shared = self.shared.lock().unwrap();
        // A setting by hand that outlasts its time while the fade-in catches up says the schedule's next time.
        let next = match shared.manual {
            Some((_, until)) if until.is_none_or(|until| until > now) => until,
            _ => shared
                .config
                .nights(now)
                .iter()
                .flat_map(|(start, end)| [*start, *end])
                .filter(|time| *time > now)
                .min(),
        };
        next.map_or(0, |time| time.timestamp())
    }

    /// Whether it was turned on or off by hand and the schedule hasn't taken over yet.
    #[zbus(property)]
    async fn manual(&self) -> bool {
        self.shared.lock().unwrap().manual.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(text: &str) -> DateTime<Local> {
        Local
            .from_local_datetime(
                &chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap(),
            )
            .earliest()
            .unwrap()
    }

    fn shared(manual: Option<(bool, Option<DateTime<Local>>)>) -> Shared {
        Shared {
            config: Config {
                schedule: Kind::Custom,
                ..Config::default()
            },
            manual,
            active: true,
            temperature: crate::schedule::DAY,
        }
    }

    #[test]
    fn on_by_hand_before_the_night_lasts_until_the_fade_in_catches_up() {
        let start = at("2026-10-17 22:00");
        let shared = shared(Some((true, Some(start))));
        assert!(!shared.manual_over(at("2026-10-17 21:00")));
        assert!(!shared.manual_over(start));
        assert!(!shared.manual_over(at("2026-10-17 22:15")));
        assert!(shared.manual_over(at("2026-10-17 22:30")));
    }

    #[test]
    fn off_by_hand_ends_when_the_schedule_changes() {
        let start = at("2026-10-17 22:00");
        let shared = shared(Some((false, Some(start))));
        assert!(!shared.manual_over(at("2026-10-17 21:59")));
        assert!(shared.manual_over(start));
        // On by hand in the morning ends at sunrise, with no fade to wait for.
        let end = at("2026-10-18 07:00");
        let morning = super::tests::shared(Some((true, Some(end))));
        assert!(morning.manual_over(end));
    }
}
