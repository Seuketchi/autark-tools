//! `power.toml`: how long until the screens go off and the laptop sleeps, on battery and plugged in, and when
//! to warn about a low battery.
//!
//! ```toml
//! low_battery = 10    # percent; 0 never warns
//! critical_action = "nothing"  # when the charge falls to 5%, after a notice and 60 s: "nothing", "sleep", "hibernate" or "power-off"
//! lock_after = 0      # seconds after the screens go off until it locks; -1 never
//! lock_idle = 10      # minutes idle until it locks, whatever the screens do; 0 never
//!
//! [battery]
//! screen_off = 2      # minutes idle; 0 is never
//! sleep = 10
//!
//! [plugged_in]
//! screen_off = 5
//! sleep = 30
//!
//! # CPU policy (see `qos`)
//! efficient_cores = "battery"      # background work on the E-cores of a hybrid CPU: "battery", "always" or "never"
//! power_profiles = true            # set power-profiles-daemon's profile when the power source changes
//! battery_profile = "power-saver"  # "power-saver", "balanced" or "performance"
//! plugged_in_profile = "balanced"
//! focus_boost = true               # the focused app's scope gets a higher CPU weight
//! ```

use std::time::Duration;

use serde::Deserialize;

/// Minutes; a key left out takes the default for its section.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Timers {
    pub screen_off: Option<u32>,
    pub sleep: Option<u32>,
}

/// When background work is kept on the efficiency cores.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EfficientCores {
    #[default]
    Battery,
    Always,
    Never,
}

/// The charge, in percent, at or below which `critical_action` happens.
pub const CRITICAL: u32 = 5;

/// What to do when the battery runs down to [`CRITICAL`], a minute after saying so. The warning at `low_battery`
/// comes first and stays the only thing that happens unless this says more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CriticalAction {
    #[default]
    Nothing,
    Sleep,
    Hibernate,
    PowerOff,
}

/// A power-profiles-daemon profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    PowerSaver,
    Balanced,
    Performance,
}

impl Profile {
    /// The name power-profiles-daemon knows it by.
    pub fn name(self) -> &'static str {
        match self {
            Profile::PowerSaver => "power-saver",
            Profile::Balanced => "balanced",
            Profile::Performance => "performance",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Power {
    pub low_battery: u32,
    pub critical_action: CriticalAction,
    pub lock_after: i64,
    pub lock_idle: u32,
    pub battery: Timers,
    pub plugged_in: Timers,
    pub efficient_cores: EfficientCores,
    pub power_profiles: bool,
    pub battery_profile: Profile,
    pub plugged_in_profile: Profile,
    pub focus_boost: bool,
}

impl Default for Power {
    fn default() -> Self {
        Self {
            low_battery: 10,
            critical_action: CriticalAction::default(),
            lock_after: 0,
            lock_idle: 10,
            battery: Timers::default(),
            plugged_in: Timers::default(),
            efficient_cores: EfficientCores::default(),
            power_profiles: true,
            battery_profile: Profile::PowerSaver,
            plugged_in_profile: Profile::Balanced,
            focus_boost: true,
        }
    }
}

impl Power {
    pub fn load() -> Self {
        autark_common::config::load("power")
    }

    /// How long after the screens go off it locks, if it does.
    pub fn lock_delay(&self) -> Option<Duration> {
        u64::try_from(self.lock_after).ok().map(Duration::from_secs)
    }

    /// How long idle until it locks, on its own timer (the screens may be set never to go off).
    pub fn lock_idle(&self) -> Option<Duration> {
        (self.lock_idle > 0).then(|| Duration::from_secs(u64::from(self.lock_idle) * 60))
    }

    /// The screen-off and sleep timeouts for now, none where it's never.
    pub fn timeouts(&self, on_battery: bool) -> (Option<Duration>, Option<Duration>) {
        let (timers, (screen_off, sleep)) = if on_battery {
            (self.battery, (2, 10))
        } else {
            (self.plugged_in, (5, 30))
        };
        let minutes =
            |minutes: u32| (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60));
        (
            minutes(timers.screen_off.unwrap_or(screen_off)),
            minutes(timers.sleep.unwrap_or(sleep)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cpu_policy_reads_from_toml_and_defaults_on() {
        let power: Power = toml::from_str("").unwrap();
        assert_eq!(power.efficient_cores, EfficientCores::Battery);
        assert!(power.power_profiles && power.focus_boost);
        assert_eq!(power.battery_profile.name(), "power-saver");
        assert_eq!(power.plugged_in_profile.name(), "balanced");
        let power: Power = toml::from_str(
            "efficient_cores = \"always\"\nbattery_profile = \"balanced\"\nplugged_in_profile = \"performance\"\nfocus_boost = false",
        )
        .unwrap();
        assert_eq!(power.efficient_cores, EfficientCores::Always);
        assert_eq!(power.plugged_in_profile, Profile::Performance);
        assert!(!power.focus_boost);
    }

    #[test]
    fn the_critical_action_defaults_to_nothing_and_reads_its_words() {
        assert_eq!(Power::default().critical_action, CriticalAction::Nothing);
        for (word, action) in [
            ("nothing", CriticalAction::Nothing),
            ("sleep", CriticalAction::Sleep),
            ("hibernate", CriticalAction::Hibernate),
            ("power-off", CriticalAction::PowerOff),
        ] {
            let power: Power = toml::from_str(&format!("critical_action = \"{word}\"")).unwrap();
            assert_eq!(power.critical_action, action);
        }
        assert!(toml::from_str::<Power>("critical_action = \"explode\"").is_err());
    }

    #[test]
    fn it_locks_after_idle_minutes_even_when_the_screens_never_go_off() {
        let power: Power =
            toml::from_str("[battery]\nscreen_off = 0\n[plugged_in]\nscreen_off = 0").unwrap();
        assert_eq!(power.timeouts(false).0, None);
        assert_eq!(power.lock_idle(), Some(Duration::from_secs(600)));
        let power: Power = toml::from_str("lock_idle = 3").unwrap();
        assert_eq!(power.lock_idle(), Some(Duration::from_secs(180)));
        let power: Power = toml::from_str("lock_idle = 0").unwrap();
        assert_eq!(power.lock_idle(), None);
    }

    #[test]
    fn timers_follow_the_power_source() {
        let power: Power = toml::from_str("[plugged_in]\nsleep = 0").unwrap();
        assert_eq!(
            power.timeouts(true),
            (
                Some(Duration::from_secs(120)),
                Some(Duration::from_secs(600))
            )
        );
        assert_eq!(
            power.timeouts(false),
            (Some(Duration::from_secs(300)), None)
        );
        assert_eq!(power.lock_delay(), Some(Duration::ZERO));
        assert_eq!(
            Power {
                lock_after: -1,
                ..power
            }
            .lock_delay(),
            None
        );
    }
}
