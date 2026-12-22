//! "60 Hz on battery" (Settings › Display; `battery_60hz = true` in displays.toml): on battery the laptop's
//! panel runs at 60 Hz. What is remembered stays the rate it has plugged in, which is what comes back.

use std::time::{Duration, Instant};

use crate::layout::{self, Head, Mode, Saved, Setting};

/// How long UPower has to keep saying the power source changed before the panel follows.
const SETTLE: Duration = Duration::from_secs(3);

/// Whether the laptop is on battery, taken in only once it has held for `SETTLE`, so a loose plug doesn't flap
/// the panel.
pub struct Source {
    pub on_battery: bool,
    /// When the other source counts, if it is still the one reported.
    pub until: Option<Instant>,
}

impl Source {
    pub fn new(on_battery: bool) -> Self {
        Self {
            on_battery,
            until: None,
        }
    }

    /// Takes what UPower says now.
    pub fn report(&mut self, on_battery: bool, now: Instant) {
        if on_battery == self.on_battery {
            self.until = None;
        } else {
            self.until.get_or_insert(now + SETTLE);
        }
    }

    /// Changes over if the other source has held long enough; says whether it did.
    pub fn settle(&mut self, now: Instant) -> bool {
        if self.until.is_none_or(|until| now < until) {
            return false;
        }
        self.on_battery = !self.on_battery;
        self.until = None;
        true
    }
}

const SLOW: i32 = 60_000;
/// Panels say 59.94 to 60.05 Hz for "60".
const NEAR: i32 = 500;

fn is_slow(refresh: i32) -> bool {
    (refresh - SLOW).abs() <= NEAR
}

/// What the monitors should be: `layout::plan`, with the panel at 60 Hz when `slow`. `mains` are the heads as
/// `on_mains` gives them, so a layout that names no refresh rate doesn't keep the slow one.
pub fn plan(
    saved: &Saved,
    mains: &[Head],
    lid_closed: bool,
    slow: bool,
) -> Result<Vec<Setting>, String> {
    let mut plan = layout::plan(saved, mains, lid_closed)?;
    if !slow {
        return Ok(plan);
    }
    for setting in &mut plan {
        let Some(head) = mains
            .iter()
            .find(|head| head.name == setting.name && head.internal())
        else {
            continue;
        };
        let Some((mode, ..)) = &mut setting.on else {
            continue;
        };
        if mode.refresh < SLOW {
            continue;
        }
        let sixty = head
            .modes
            .iter()
            .filter(|offered| {
                (offered.width, offered.height) == (mode.width, mode.height)
                    && is_slow(offered.refresh)
            })
            .min_by_key(|offered| (offered.refresh - SLOW).abs());
        if let Some(sixty) = sixty {
            mode.refresh = sixty.refresh;
        }
    }
    Ok(plan)
}

/// `heads` as they would be plugged in, for while the panel may be at 60 Hz because of the battery: a panel at
/// 60 Hz gets the rate remembered for it at that size, or else the fastest it has.
pub fn on_mains(saved: &Saved, heads: &[Head], lid_closed: bool) -> Vec<Head> {
    let key = layout::key(heads, lid_closed);
    let mut mains = heads.to_vec();
    for head in mains.iter_mut().filter(|head| head.internal()) {
        let id = head.id();
        let Some(mode) = head.mode.as_mut().filter(|mode| is_slow(mode.refresh)) else {
            continue;
        };
        let size = (mode.width, mode.height);
        let remembered = saved
            .find(&key)
            .and_then(|layout| {
                layout
                    .outputs
                    .iter()
                    .find(|output| output.id == id && output.enabled)
            })
            .or_else(|| saved.last_known(&id))
            .and_then(|output| Mode::parse(output.mode.as_deref()?))
            .filter(|mode| (mode.width, mode.height) == size && mode.refresh > 0)
            .map(|mode| mode.refresh);
        let offered = head
            .modes
            .iter()
            .filter(|offered| (offered.width, offered.height) == size);
        // The offered mode's own figure, which is what the compositor is asked for.
        let refresh = match remembered {
            Some(wanted) => offered
                .map(|offered| offered.refresh)
                .min_by_key(|refresh| (refresh - wanted).abs()),
            None => offered.map(|offered| offered.refresh).max(),
        };
        if let Some(refresh) = refresh {
            mode.refresh = refresh;
        }
    }
    mains
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(width: i32, height: i32, refresh: i32) -> Mode {
        Mode {
            width,
            height,
            refresh,
            preferred: false,
        }
    }

    fn panel(refresh: i32) -> Head {
        Head {
            name: "eDP-1".into(),
            make: "BOE".into(),
            model: "NE160QDM-NY1".into(),
            modes: vec![
                mode(2560, 1600, 165_000),
                mode(2560, 1600, 120_000),
                mode(2560, 1600, 60_002),
                mode(1920, 1200, 165_000),
                mode(1920, 1200, 60_000),
            ],
            enabled: true,
            mode: Some(mode(2560, 1600, refresh)),
            scale: 1.5,
            transform: "normal".into(),
            ..Head::default()
        }
    }

    fn monitor() -> Head {
        Head {
            name: "DP-2".into(),
            model: "U2723QE".into(),
            serial: "1".into(),
            modes: vec![mode(3840, 2160, 144_000), mode(3840, 2160, 60_000)],
            enabled: true,
            mode: Some(mode(3840, 2160, 144_000)),
            x: 1707,
            scale: 1.0,
            transform: "normal".into(),
            ..Head::default()
        }
    }

    fn refresh(head: &Head) -> i32 {
        head.mode.as_ref().map_or(0, |mode| mode.refresh)
    }

    /// One pass of the daemon: plans for `heads`, applies the plan, and remembers a set not seen before.
    fn pass(saved: &mut Saved, heads: &[Head], on_battery: bool, held: bool) -> Vec<Head> {
        let slow = on_battery && saved.battery_60hz;
        let mains = if slow || held {
            on_mains(saved, heads, false)
        } else {
            heads.to_vec()
        };
        let plan = plan(saved, &mains, false, slow).unwrap();
        let after = layout::applied(heads, &plan);
        if saved.find(&layout::key(&after, false)).is_none() {
            let remembered = if slow || held {
                on_mains(saved, &after, false)
            } else {
                after.clone()
            };
            saved.remember(&remembered, false);
        }
        after
    }

    #[test]
    fn the_power_source_counts_once_it_has_held() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut source = Source::new(false);
        // Unplugged and back inside the window: nothing to apply.
        source.report(true, at(0));
        assert!(!source.settle(at(1)));
        source.report(false, at(2));
        assert_eq!(source.until, None);
        assert!(!source.settle(at(10)));
        assert!(!source.on_battery);
        // Unplugged for good; hearing it again doesn't start the wait over.
        source.report(true, at(10));
        source.report(true, at(12));
        assert!(!source.settle(at(12)));
        assert!(source.settle(at(13)));
        assert!(source.on_battery);
        assert_eq!(source.until, None);
    }

    #[test]
    fn unplugged_it_runs_at_60_hz_and_plugged_in_it_goes_back() {
        for rate in [165_000, 120_000] {
            let mut saved = Saved {
                battery_60hz: true,
                ..Saved::default()
            };
            saved.remember(&[panel(rate), monitor()], false);
            let before = saved.clone();
            let unplugged = pass(&mut saved, &[panel(rate), monitor()], true, false);
            assert_eq!(refresh(&unplugged[0]), 60_002);
            assert_eq!(refresh(&unplugged[1]), 144_000, "only the laptop's panel");
            let plugged = pass(&mut saved, &unplugged, false, true);
            assert_eq!(refresh(&plugged[0]), rate);
            assert_eq!(saved, before);
        }
    }

    #[test]
    fn with_the_option_off_the_battery_changes_nothing() {
        let mut saved = Saved::default();
        saved.remember(&[panel(165_000)], false);
        let unplugged = pass(&mut saved, &[panel(165_000)], true, false);
        assert_eq!(refresh(&unplugged[0]), 165_000);
    }

    #[test]
    fn a_set_first_seen_on_battery_is_remembered_at_the_full_rate() {
        let mut saved = Saved {
            battery_60hz: true,
            ..Saved::default()
        };
        let unplugged = pass(&mut saved, &[panel(165_000)], true, false);
        assert_eq!(refresh(&unplugged[0]), 60_002);
        let plugged = pass(&mut saved, &unplugged, false, true);
        assert_eq!(refresh(&plugged[0]), 165_000);
    }

    #[test]
    fn a_change_made_on_battery_keeps_the_rate_for_plugging_in() {
        let mut saved = Saved {
            battery_60hz: true,
            ..Saved::default()
        };
        saved.remember(&[panel(120_000)], false);
        // Rescaled while slowed.
        let mut changed = panel(60_002);
        changed.scale = 2.0;
        saved.remember(&on_mains(&saved, &[changed.clone()], false), false);
        let plugged = pass(&mut saved, &[changed], false, true);
        assert_eq!((refresh(&plugged[0]), plugged[0].scale), (120_000, 2.0));
        // A resolution never used before comes back at its fastest.
        let mut smaller = panel(60_000);
        smaller.mode = Some(mode(1920, 1200, 60_000));
        assert_eq!(refresh(&on_mains(&saved, &[smaller], false)[0]), 165_000);
    }

    #[test]
    fn a_layout_naming_no_refresh_rate_goes_back_too() {
        let mut saved: Saved = toml::from_str(
            "battery_60hz = true\n[[layout]]\nmonitors = [\"BOE NE160QDM-NY1 (eDP-1)\"]\n\
             [[layout.output]]\nid = \"BOE NE160QDM-NY1 (eDP-1)\"\nscale = 1.5\n",
        )
        .unwrap();
        let unplugged = pass(&mut saved, &[panel(165_000)], true, false);
        assert_eq!(refresh(&unplugged[0]), 60_002);
        let plugged = pass(&mut saved, &unplugged, false, true);
        assert_eq!(refresh(&plugged[0]), 165_000);
    }
}
