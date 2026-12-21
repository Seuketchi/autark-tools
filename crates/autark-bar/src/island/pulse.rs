//! The "an agent is working" sign: the dot dims and brightens in whole steps, one per [`STEP`].
//!
//! It used to be a CSS animation. While one runs, GTK redraws on every frame, so a bar with an agent at work (most of the
//! day) committed the overlay 60 times a second with full damage: about 9% of a core for autark-bar, and with blur on
//! several times that in the compositor. A step costs one redraw of one small widget, so the pulse is a timer that exists
//! only while an agent works, flips a class, and sets no animation or transition for GTK to run.
//!
//! This file holds the beat and its numbers, so a test can pin the rate without a display; `mod.rs` owns the timer.

use std::time::Duration;

/// How long the dot stays dim or bright. Two steps are one breath (2 s), a rate the eye reads as slow and calm and the
/// display as almost nothing: one commit per step.
pub const STEP: Duration = Duration::from_millis(1000);

/// The class that dims the dot (see `island.css`).
pub const DIM: &str = "dim";

/// What a change in "is an agent working" asks of the timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Start,
    Stop,
}

/// What to do with the timer when the truth is `working` and the timer `running`: nothing when they agree, so a second
/// "working" never makes a second timer.
pub fn transition(running: bool, working: bool) -> Option<Change> {
    match (running, working) {
        (false, true) => Some(Change::Start),
        (true, false) => Some(Change::Stop),
        _ => None,
    }
}

/// The pulse as the island holds it: whether the timer runs and whether the dot is dim. It starts and ends bright.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pulse {
    running: bool,
    dim: bool,
}

impl Pulse {
    /// Takes in whether an agent is working. A change returns what the caller does to the timer, and either way the dot
    /// is bright from here until the first step.
    pub fn set(&mut self, working: bool) -> Option<Change> {
        let change = transition(self.running, working);
        if let Some(change) = change {
            self.running = change == Change::Start;
            self.dim = false;
        }
        change
    }

    /// One step of the timer: `true` when the dot is dim from now on. A step that arrives after a stop changes nothing.
    pub fn step(&mut self) -> bool {
        if self.running {
            self.dim = !self.dim;
        }
        self.dim
    }

    pub fn dim(self) -> bool {
        self.dim
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame at 60 Hz, what the CSS animation cost per frame.
    const FRAME: Duration = Duration::from_micros(16_667);

    #[test]
    fn the_pulse_does_not_run_at_frame_rate() {
        // At most 4 redraws a second, against the 60 of an animation.
        assert!(
            STEP >= Duration::from_millis(250),
            "a step of {STEP:?} is too quick"
        );
        assert!(
            STEP >= FRAME * 15,
            "a step of {STEP:?} is a tick every few frames"
        );
    }

    #[test]
    fn the_timer_starts_and_stops_only_when_the_truth_changes() {
        assert_eq!(transition(false, true), Some(Change::Start));
        assert_eq!(transition(true, false), Some(Change::Stop));
        assert_eq!(transition(true, true), None);
        assert_eq!(transition(false, false), None);
    }

    #[test]
    fn working_again_does_not_start_a_second_timer() {
        let mut pulse = Pulse::default();
        assert_eq!(pulse.set(true), Some(Change::Start));
        assert!(pulse.step());
        assert_eq!(pulse.set(true), None);
        assert!(pulse.dim(), "a repeated report does not restart the beat");
        assert_eq!(pulse.set(true), None);
    }

    #[test]
    fn working_then_idle_then_working_again() {
        let mut pulse = Pulse::default();
        assert_eq!(pulse.set(true), Some(Change::Start));
        assert_eq!(pulse.set(false), Some(Change::Stop));
        assert_eq!(pulse.set(false), None);
        assert_eq!(pulse.set(true), Some(Change::Start));
        assert!(pulse.step(), "the second run begins with a dim step again");
    }

    #[test]
    fn a_stop_leaves_the_dot_bright_whatever_the_beat() {
        let mut pulse = Pulse::default();
        pulse.set(true);
        assert!(pulse.step());
        assert!(pulse.dim());
        assert_eq!(pulse.set(false), Some(Change::Stop));
        assert!(!pulse.dim());
        // A step already on its way when the timer was removed does not dim it.
        assert!(!pulse.step());
    }

    #[test]
    fn the_dot_still_dims_and_brightens() {
        let mut pulse = Pulse::default();
        pulse.set(true);
        assert!(pulse.step());
        assert!(!pulse.step());
        assert!(pulse.step());
    }

    #[test]
    fn the_stylesheet_gives_the_dot_nothing_to_animate() {
        let css = include_str!("island.css");
        let rules = crate::frost::rules(css);
        for (selector, body) in &rules {
            assert!(
                !body.contains("animation"),
                "`{selector}` animates: GTK redraws every frame while it runs"
            );
            assert!(
                !selector.starts_with("@keyframes"),
                "`{selector}`: keyframes are only for an animation"
            );
            if selector.contains("island-dot") {
                assert!(
                    !body.contains("transition"),
                    "`{selector}` fades: a fade is a run of frames"
                );
            }
        }
        assert!(
            rules.iter().any(|(s, _)| s == ".island-dot.dim"),
            "the dim class must exist"
        );
    }

    #[test]
    fn the_dim_class_is_the_one_the_css_names() {
        assert!(include_str!("island.css").contains(&format!(".island-dot.{DIM}")));
    }
}
