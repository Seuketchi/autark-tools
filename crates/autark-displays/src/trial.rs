//! A change from Settings is tried before it is kept: unless the person says to keep it within
//! `KEEP_FOR`, it goes back to the remembered layout by itself, so a mode the screen can't show undoes itself.

use std::time::{Duration, Instant};

use crate::layout::Head;

pub const KEEP_FOR: Duration = Duration::from_secs(15);

pub struct Trial {
    /// The monitors as the try set them, remembered if kept.
    pub tried: Vec<Head>,
    /// The set of monitors it was tried on; plugging or unplugging one ends it.
    pub key: Vec<String>,
    pub until: Instant,
}

impl Trial {
    pub fn new(tried: Vec<Head>, key: Vec<String>, now: Instant) -> Self {
        Self {
            tried,
            key,
            until: now + KEEP_FOR,
        }
    }

    /// Whether it goes back now: its time ran out, or the monitors are another set.
    pub fn over(&self, now: Instant, key: &[String]) -> bool {
        now >= self.until || self.key != key
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{self, Mode, Saved};

    fn panel(hertz: i32) -> Head {
        let mode = |hertz: i32, preferred| Mode {
            width: 2560,
            height: 1600,
            refresh: hertz * 1000,
            preferred,
        };
        Head {
            name: "eDP-1".into(),
            make: "BOE".into(),
            model: "NE160QDM-NY1".into(),
            modes: vec![mode(165, true), mode(60, false)],
            enabled: true,
            mode: Some(mode(hertz, false)),
            scale: 1.0,
            transform: "normal".into(),
            ..Head::default()
        }
    }

    #[test]
    fn a_try_runs_out_after_fifteen_seconds_or_when_the_monitors_change() {
        let now = Instant::now();
        let key = layout::key(&[panel(60)], false);
        let trial = Trial::new(vec![panel(60)], key.clone(), now);
        assert!(!trial.over(now + Duration::from_secs(14), &key));
        assert!(trial.over(now + Duration::from_secs(15), &key));
        assert!(trial.over(now, &["another".to_owned()]));
    }

    #[test]
    fn once_over_the_remembered_mode_comes_back() {
        // Remembered at 165 Hz; the try set 60 Hz and was never kept.
        let mut saved = Saved::default();
        saved.remember(&[panel(165)], false);
        let tried = [panel(60)];
        let plan = layout::plan(&saved, &tried, false).unwrap();
        assert!(layout::differs(&tried, &plan));
        let back = layout::applied(&tried, &plan);
        assert_eq!(
            back[0].mode.as_ref().map(|mode| mode.refresh),
            Some(165_000)
        );
    }
}
