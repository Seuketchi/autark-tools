//! The shell's motion: one curve, three durations and three springs, so that every surface moves alike ("quick and
//! springy, with no long fades", `docs/design/macos-look.md` §2.8). Stylesheets get the same values as `--dur-fast`,
//! `--dur` and `--ease` from [`crate::theme::lengths`].
//!
//! The springs here are plain numbers with no GTK, so they are tested without a compositor. A [`SpringValue`] is
//! stepped with the frame clock's time; it keeps its velocity when it is sent somewhere else mid-move, and it is the
//! same curve at 60 and 144 Hz. With the `style` feature, [`enabled`] says whether to animate at all and [`drive`]
//! steps something on a widget's frame clock only while it moves: at rest nothing ticks.

use std::time::Duration;

/// Fades, a panel's exit, a dropdown's appearance.
pub const FAST: Duration = Duration::from_millis(150);
/// Page slides, revealers, crossfades, a banner's entrance.
pub const STANDARD: Duration = Duration::from_millis(200);
/// The workspace switch and the overview; the compositor's only.
pub const SLOW: Duration = Duration::from_millis(250);

/// The one curve for every timed move, in and out, as CSS writes it.
pub const EASE_CSS: &str = "cubic-bezier(0.25, 0.1, 0.25, 1)";
const EASE_POINTS: (f64, f64, f64, f64) = (0.25, 0.1, 0.25, 1.0);

/// A duration in whole milliseconds, for GTK's `transition_duration`.
pub fn millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

/// The share of a timed move done at `t` (0 to 1, clamped): [`EASE_CSS`] evaluated.
pub fn ease(t: f64) -> f64 {
    let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
    let (x1, y1, x2, y2) = EASE_POINTS;
    // The curve's parameter whose x is `t`: x(s) only grows, so bisection always finds it; Newton first, for speed.
    let bezier = |a: f64, b: f64, s: f64| {
        let r = 1.0 - s;
        3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
    };
    let slope = |a: f64, b: f64, s: f64| {
        let r = 1.0 - s;
        3.0 * r * r * a + 6.0 * r * s * (b - a) + 3.0 * s * s * (1.0 - b)
    };
    let mut s = t;
    for _ in 0..8 {
        let error = bezier(x1, x2, s) - t;
        if error.abs() < 1e-7 {
            return bezier(y1, y2, s);
        }
        let d = slope(x1, x2, s);
        if d.abs() < 1e-6 {
            break;
        }
        s = (s - error / d).clamp(0.0, 1.0);
    }
    let (mut low, mut high) = (0.0, 1.0);
    s = t;
    for _ in 0..40 {
        if bezier(x1, x2, s) < t {
            low = s;
        } else {
            high = s;
        }
        s = (low + high) / 2.0;
    }
    bezier(y1, y2, s)
}

/// A spring: how long it takes to get there (`response`, the period of the undamped spring, in seconds) and how
/// much it rings (`damping`: 1 is critical, no overshoot; below 1 overshoots).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub response: f64,
    pub damping: f64,
}

/// Growing, opening: about 2 % overshoot, looks done at about 280 ms.
pub const SPRING_OPEN: Spring = Spring {
    response: 0.32,
    damping: 0.78,
};
/// Shrinking, settling back: critically damped, no overshoot.
pub const SPRING_SETTLE: Spring = Spring {
    response: 0.28,
    damping: 1.0,
};
/// Following a pointer: quick and critically damped.
pub const SPRING_FOLLOW: Spring = Spring {
    response: 0.16,
    damping: 1.0,
};

/// The longest step a spring takes, so a stalled frame slows the move down rather than jumping it.
pub const MAX_STEP: f64 = 1.0 / 30.0;

impl Spring {
    fn omega(self) -> f64 {
        std::f64::consts::TAU / self.response.max(1e-3)
    }

    /// Where `offset` (from the target) and `velocity` are after `dt` seconds, worked out exactly rather than
    /// integrated, so that the curve doesn't depend on how often it is stepped.
    pub fn advance(self, offset: f64, velocity: f64, dt: f64) -> (f64, f64) {
        let omega = self.omega();
        let zeta = self.damping.max(0.0);
        if (zeta - 1.0).abs() < 1e-6 {
            let decay = (-omega * dt).exp();
            let b = velocity + omega * offset;
            return (
                decay * (offset + b * dt),
                decay * (velocity - omega * b * dt),
            );
        }
        if zeta < 1.0 {
            let damped = omega * (1.0 - zeta * zeta).sqrt();
            let decay = (-zeta * omega * dt).exp();
            let (sin, cos) = (damped * dt).sin_cos();
            let b = (velocity + zeta * omega * offset) / damped;
            return (
                decay * (offset * cos + b * sin),
                decay
                    * (velocity * cos
                        - (zeta * omega * velocity + omega * omega * offset) / damped * sin),
            );
        }
        let root = (zeta * zeta - 1.0).sqrt();
        let (r1, r2) = (-omega * (zeta - root), -omega * (zeta + root));
        let c2 = (velocity - r1 * offset) / (r2 - r1);
        let c1 = offset - c2;
        let (e1, e2) = ((r1 * dt).exp(), (r2 * dt).exp());
        (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
    }
}

/// One number moved by a spring, such as a width. Send it somewhere with [`go`](Self::go) and [`step`](Self::step)
/// it with each frame's time until it is no longer [`running`](Self::running).
#[derive(Clone, Debug)]
pub struct SpringValue {
    spring: Spring,
    value: f64,
    velocity: f64,
    target: f64,
    precision: f64,
    /// The frame time of the last step, in microseconds; `None` at rest, so the first step of a move takes no time.
    last: Option<i64>,
}

impl SpringValue {
    /// At rest at `value`. It counts as there within half a unit (half a pixel, for a size); see
    /// [`with_precision`](Self::with_precision) for values that are not pixels.
    pub fn new(spring: Spring, value: f64) -> SpringValue {
        SpringValue {
            spring,
            value,
            velocity: 0.0,
            target: value,
            precision: 0.5,
            last: None,
        }
    }

    /// How close counts as there: within `precision` of the target, and moving less than `precision` in a
    /// sixtieth of a second. Use something like 0.001 for a value that runs from 0 to 1.
    pub fn with_precision(mut self, precision: f64) -> SpringValue {
        self.precision = precision.abs().max(f64::EPSILON);
        self
    }

    /// Heads for `target` from where it is now, keeping its velocity.
    pub fn go(&mut self, target: f64) {
        self.target = target;
        self.settle_if_there();
    }

    /// Heads for `target` with another spring (say, [`SPRING_SETTLE`] once it shrinks), keeping its velocity.
    pub fn go_with(&mut self, spring: Spring, target: f64) {
        self.spring = spring;
        self.go(target);
    }

    /// Jumps to `value` and stays: for reduced motion, or a first placement.
    pub fn set(&mut self, value: f64) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
        self.last = None;
    }

    /// Moves on to the frame at `frame_time` (microseconds, as `gdk::FrameClock::frame_time` gives it). The first
    /// step of a move only notes the time; a step is never longer than [`MAX_STEP`].
    pub fn step(&mut self, frame_time: i64) {
        if !self.running() {
            return;
        }
        let dt = match self.last.replace(frame_time) {
            Some(last) => ((frame_time - last) as f64 / 1e6).clamp(0.0, MAX_STEP),
            None => 0.0,
        };
        let (offset, velocity) = self
            .spring
            .advance(self.value - self.target, self.velocity, dt);
        self.value = self.target + offset;
        self.velocity = velocity;
        self.settle_if_there();
    }

    pub fn value(&self) -> f64 {
        self.value
    }

    /// Units per second.
    pub fn velocity(&self) -> f64 {
        self.velocity
    }

    pub fn target(&self) -> f64 {
        self.target
    }

    /// Whether it is still on its way; once it isn't, it sits exactly on its target.
    pub fn running(&self) -> bool {
        self.value != self.target || self.velocity != 0.0
    }

    /// The largest value it reaches from here before it settles (its overshoot, for a move up), so that a caller
    /// can make room for it before the move starts.
    pub fn peak(&self) -> f64 {
        let (mut offset, mut velocity) = (self.value - self.target, self.velocity);
        let mut peak = self.value.max(self.target);
        let dt = 1.0 / 1000.0;
        for _ in 0..10_000 {
            (offset, velocity) = self.spring.advance(offset, velocity, dt);
            peak = peak.max(self.target + offset);
            if self.there(offset, velocity) {
                break;
            }
        }
        peak
    }

    fn there(&self, offset: f64, velocity: f64) -> bool {
        offset.abs() <= self.precision && (velocity / 60.0).abs() <= self.precision
    }

    fn settle_if_there(&mut self) {
        if self.there(self.value - self.target, self.velocity) {
            self.set(self.target);
        }
    }
}

/// A size (or any two numbers) moved by one spring, each side on its own.
#[derive(Clone, Debug)]
pub struct SpringSize {
    pub width: SpringValue,
    pub height: SpringValue,
}

impl SpringSize {
    pub fn new(spring: Spring, (width, height): (f64, f64)) -> SpringSize {
        SpringSize {
            width: SpringValue::new(spring, width),
            height: SpringValue::new(spring, height),
        }
    }

    pub fn with_precision(self, precision: f64) -> SpringSize {
        SpringSize {
            width: self.width.with_precision(precision),
            height: self.height.with_precision(precision),
        }
    }

    pub fn go(&mut self, (width, height): (f64, f64)) {
        self.width.go(width);
        self.height.go(height);
    }

    pub fn go_with(&mut self, spring: Spring, (width, height): (f64, f64)) {
        self.width.go_with(spring, width);
        self.height.go_with(spring, height);
    }

    pub fn set(&mut self, (width, height): (f64, f64)) {
        self.width.set(width);
        self.height.set(height);
    }

    pub fn step(&mut self, frame_time: i64) {
        self.width.step(frame_time);
        self.height.step(frame_time);
    }

    pub fn value(&self) -> (f64, f64) {
        (self.width.value(), self.height.value())
    }

    pub fn velocity(&self) -> (f64, f64) {
        (self.width.velocity(), self.height.velocity())
    }

    pub fn target(&self) -> (f64, f64) {
        (self.width.target(), self.height.target())
    }

    pub fn running(&self) -> bool {
        self.width.running() || self.height.running()
    }

    /// The largest width and the largest height it reaches before it settles.
    pub fn peak(&self) -> (f64, f64) {
        (self.width.peak(), self.height.peak())
    }
}

#[cfg(feature = "style")]
pub use live::{Drive, drive, enabled};

#[cfg(feature = "style")]
mod live {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gtk::prelude::*;

    /// Whether to animate: not when `theme.toml` says `reduce_motion`, nor when GTK's animations are off. With
    /// motion off, a move jumps to its end in one frame and no tick callback starts. Needs GTK to be initialised.
    pub fn enabled() -> bool {
        !crate::theme::look().theme.reduce_motion
            && gtk::Settings::default().is_none_or(|settings| settings.is_gtk_enable_animations())
    }

    type Step = Box<dyn FnMut(i64) -> bool>;

    /// Something stepped on a widget's frame clock while it moves. One `Drive` keeps at most one tick callback on
    /// its widget, however often it is started; the callback goes away by itself once the step says it is done.
    #[derive(Clone, Default)]
    pub struct Drive {
        step: Rc<RefCell<Option<Step>>>,
        /// Counts starts and stops, so the callback can tell that its step was replaced or stopped while it ran.
        turn: Rc<Cell<u64>>,
        ticking: Rc<Cell<bool>>,
    }

    /// Notes that the callback is gone, however it went: done, or dropped with its widget.
    struct Ticking(Rc<Cell<bool>>);

    impl Drop for Ticking {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }

    impl Drive {
        /// Calls `step` with each frame's time (microseconds) from the next frame on, for as long as it returns
        /// `true`. Started again while it runs, the new `step` takes the old one's place on the same callback.
        pub fn start(
            &self,
            widget: &impl IsA<gtk::Widget>,
            step: impl FnMut(i64) -> bool + 'static,
        ) {
            *self.step.borrow_mut() = Some(Box::new(step));
            self.turn.set(self.turn.get().wrapping_add(1));
            if self.ticking.replace(true) {
                return;
            }
            let (slot, turn, ticking) = (
                self.step.clone(),
                self.turn.clone(),
                Ticking(self.ticking.clone()),
            );
            widget.add_tick_callback(move |_, clock| {
                let _alive = &ticking;
                // Taken out while it runs, so the step may start or stop this same drive.
                let Some(mut step) = slot.borrow_mut().take() else {
                    ticking.0.set(false);
                    return gtk::glib::ControlFlow::Break;
                };
                let before = turn.get();
                let more = step(clock.frame_time());
                let mut current = slot.borrow_mut();
                if turn.get() == before && more {
                    *current = Some(step);
                }
                if current.is_none() {
                    ticking.0.set(false);
                    return gtk::glib::ControlFlow::Break;
                }
                gtk::glib::ControlFlow::Continue
            });
        }

        /// Stops at the next frame, without another step.
        pub fn stop(&self) {
            self.step.borrow_mut().take();
            self.turn.set(self.turn.get().wrapping_add(1));
        }

        /// Whether a tick callback is on the widget.
        pub fn running(&self) -> bool {
            self.ticking.get()
        }
    }

    /// Steps `step` on `widget`'s frame clock until it returns `false`; see [`Drive::start`].
    pub fn drive(widget: &impl IsA<gtk::Widget>, step: impl FnMut(i64) -> bool + 'static) -> Drive {
        let drive = Drive::default();
        drive.start(widget, step);
        drive
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frame times at `hz`, in microseconds, from a start of 1 s.
    fn frames(hz: f64) -> impl Iterator<Item = i64> {
        (0..).map(move |n| 1_000_000 + (f64::from(n) * 1e6 / hz).round() as i64)
    }

    /// The curve from 0 to 1, as (seconds since the first frame, value), until it settles or 2 s.
    fn curve(spring: Spring, hz: f64) -> Vec<(f64, f64)> {
        let mut value = SpringValue::new(spring, 0.0).with_precision(1e-4);
        value.go(1.0);
        let mut points = Vec::new();
        for time in frames(hz) {
            value.step(time);
            let seconds = (time - 1_000_000) as f64 / 1e6;
            points.push((seconds, value.value()));
            if !value.running() || seconds > 2.0 {
                break;
            }
        }
        points
    }

    fn at(curve: &[(f64, f64)], t: f64) -> f64 {
        let next = curve.iter().position(|&(time, _)| time >= t);
        match next {
            None => curve.last().unwrap().1,
            Some(0) => curve[0].1,
            Some(i) => {
                let ((t0, v0), (t1, v1)) = (curve[i - 1], curve[i]);
                v0 + (v1 - v0) * (t - t0) / (t1 - t0)
            }
        }
    }

    #[test]
    fn motion_tokens_are_the_spec() {
        assert_eq!(millis(FAST), 150);
        assert_eq!(millis(STANDARD), 200);
        assert_eq!(millis(SLOW), 250);
        assert_eq!(EASE_CSS, "cubic-bezier(0.25, 0.1, 0.25, 1)");
    }

    #[test]
    fn motion_ease_runs_from_nothing_to_all_and_never_goes_back() {
        assert!(ease(0.0).abs() < 1e-6);
        assert!((ease(1.0) - 1.0).abs() < 1e-6);
        let mut last = 0.0;
        for i in 0..=1000 {
            let y = ease(f64::from(i) / 1000.0);
            assert!(y >= last - 1e-9, "goes back at {i}: {y} < {last}");
            assert!((0.0..=1.0 + 1e-9).contains(&y));
            last = y;
        }
        // It is CSS's `ease`: ahead of linear in the middle, and clamped outside 0..1.
        assert!(ease(0.5) > 0.75 && ease(0.5) < 0.85, "{}", ease(0.5));
        assert_eq!(ease(-1.0), ease(0.0));
        assert_eq!(ease(2.0), ease(1.0));
    }

    #[test]
    fn motion_spring_open_overshoots_a_little_and_is_there_by_450_ms_at_both_rates() {
        for hz in [144.0, 60.0] {
            let curve = curve(SPRING_OPEN, hz);
            let peak = curve.iter().map(|&(_, v)| v).fold(f64::MIN, f64::max);
            assert!(
                (1.01..=1.04).contains(&peak),
                "{hz} Hz: overshoots to {peak}"
            );
            for &(time, value) in curve.iter().filter(|&&(time, _)| time >= 0.45) {
                assert!(
                    (value - 1.0).abs() < 0.005,
                    "{hz} Hz: {value} at {time:.3} s"
                );
            }
        }
    }

    #[test]
    fn motion_spring_is_the_same_curve_at_60_and_144_hz() {
        let (fast, slow) = (curve(SPRING_OPEN, 144.0), curve(SPRING_OPEN, 60.0));
        // Both start moving at the first frame's time; the 144 Hz curve is read between its frames.
        for &(time, value) in &slow {
            let other = at(&fast, time);
            assert!(
                (value - other).abs() < 0.01,
                "at {time:.3} s: {value} at 60 Hz, {other} at 144 Hz"
            );
        }
    }

    #[test]
    fn motion_spring_settle_never_overshoots() {
        for hz in [144.0, 60.0, 30.0] {
            for &(time, value) in &curve(SPRING_SETTLE, hz) {
                assert!(value <= 1.0, "{hz} Hz: {value} at {time:.3} s");
            }
        }
        for &(_, value) in &curve(SPRING_FOLLOW, 144.0) {
            assert!(value <= 1.0);
        }
    }

    #[test]
    fn motion_a_move_turned_round_halfway_keeps_its_velocity() {
        let mut value = SpringValue::new(SPRING_OPEN, 0.0);
        value.go(500.0);
        let mut times = frames(144.0);
        let mut peak_velocity: f64 = 0.0;
        while value.value() < 250.0 {
            value.step(times.next().unwrap());
            peak_velocity = peak_velocity.max(value.velocity().abs());
        }
        let (before, at) = (value.velocity(), value.value());
        assert!(before > 0.0);
        value.go(0.0);
        assert_eq!(value.value(), at, "it goes on from where it is");
        assert!(
            (value.velocity() - before).abs() < 0.01 * peak_velocity,
            "{} then {}",
            before,
            value.velocity()
        );
        // And the next frame carries on smoothly: no jump from a velocity of zero.
        value.step(times.next().unwrap());
        assert!(value.value() > at, "still going up for a moment");
        // The same for a size, each side keeping its own velocity.
        let mut size = SpringSize::new(SPRING_OPEN, (0.0, 0.0));
        size.go((400.0, 200.0));
        let mut times = frames(144.0);
        for _ in 0..10 {
            size.step(times.next().unwrap());
        }
        let before = size.velocity();
        size.go_with(SPRING_SETTLE, (100.0, 50.0));
        assert_eq!(size.velocity(), before);
    }

    #[test]
    fn motion_a_stalled_frame_does_not_throw_the_spring() {
        // The spring's own overshoot, from its damping: exp(-pi * zeta / sqrt(1 - zeta^2)), about 2 %.
        let zeta = SPRING_OPEN.damping;
        let own = 1.0 + (-std::f64::consts::PI * zeta / (1.0 - zeta * zeta).sqrt()).exp();
        let mut value = SpringValue::new(SPRING_OPEN, 0.0).with_precision(1e-4);
        value.go(1.0);
        value.step(1_000_000);
        value.step(1_006_944);
        // A 200 ms stall, then frames again.
        let mut time = 1_206_944;
        let mut peak = f64::MIN;
        while value.running() && time < 4_000_000 {
            value.step(time);
            peak = peak.max(value.value());
            time += 6_944;
        }
        assert!(peak <= own + 1e-9, "{peak} > {own}");
        assert!(!value.running(), "and it settles");
        assert_eq!(value.value(), 1.0);
    }

    #[test]
    fn motion_peak_is_what_the_move_reaches() {
        let mut value = SpringValue::new(SPRING_OPEN, 0.0);
        value.go(540.0);
        let peak = value.peak();
        assert!(peak > 540.0 && peak < 540.0 * 1.04, "{peak}");
        let mut reached = f64::MIN;
        for time in frames(144.0).take(300) {
            value.step(time);
            reached = reached.max(value.value());
        }
        assert!(
            (reached - peak).abs() < 0.5,
            "reached {reached}, peak {peak}"
        );
        // Shrinking, the largest is where it starts; at rest, where it is.
        let mut value = SpringValue::new(SPRING_SETTLE, 540.0);
        value.go(40.0);
        assert_eq!(value.peak(), 540.0);
        assert_eq!(SpringValue::new(SPRING_OPEN, 7.0).peak(), 7.0);
        let mut size = SpringSize::new(SPRING_OPEN, (0.0, 300.0));
        size.go((100.0, 40.0));
        let (w, h) = size.peak();
        assert!(w > 100.0 && h == 300.0);
    }

    #[test]
    fn motion_at_rest_nothing_runs_and_a_jump_is_at_once() {
        let mut value = SpringValue::new(SPRING_OPEN, 3.0);
        assert!(!value.running());
        value.go(3.2);
        assert!(!value.running(), "closer than half a pixel is there");
        assert_eq!(value.value(), 3.2);
        value.go(100.0);
        assert!(value.running());
        value.set(100.0);
        assert!(!value.running());
        assert_eq!((value.value(), value.velocity()), (100.0, 0.0));
        // A step at rest changes nothing, and the next move's first step takes no time, however long it rested.
        value.step(5_000_000);
        value.go(0.0);
        value.step(60_000_000);
        assert_eq!(value.value(), 100.0);
        value.step(60_006_944);
        assert!(value.value() < 100.0);
    }

    #[test]
    fn motion_a_size_settles_on_its_target() {
        let mut size = SpringSize::new(SPRING_OPEN, (200.0, 37.0));
        size.go((540.0, 300.0));
        let mut steps = 0;
        for time in frames(144.0) {
            size.step(time);
            steps += 1;
            if !size.running() {
                break;
            }
        }
        assert_eq!(size.value(), (540.0, 300.0));
        assert!(steps < 144, "settled in under a second ({steps} frames)");
    }

    #[cfg(feature = "style")]
    #[test]
    #[ignore = "needs a Wayland display"]
    fn motion_reduce_motion_turns_every_animation_off() {
        use crate::theme::{self, Look, Theme};

        gtk::init().expect("a display");
        let look = |reduce_motion| {
            let theme = Theme {
                reduce_motion,
                ..Theme::default()
            };
            Look {
                palette: theme.palette(),
                dark: false,
                theme,
            }
        };
        let settings = gtk::Settings::default().expect("GTK's settings");
        theme::apply(look(true));
        assert!(!enabled());
        assert!(
            !settings.is_gtk_enable_animations(),
            "GTK's own animations too"
        );
        theme::apply(look(false));
        assert!(enabled());
        assert!(settings.is_gtk_enable_animations());
        // GTK's setting off by itself (a test, a session without animations) is off for us too.
        settings.set_gtk_enable_animations(false);
        assert!(!enabled());
    }

    #[cfg(feature = "style")]
    #[test]
    #[ignore = "needs a Wayland display"]
    fn motion_drive_ticks_only_while_something_moves() {
        use std::cell::Cell;
        use std::rc::Rc;

        use gtk::prelude::*;

        gtk::init().expect("a display");
        let window = gtk::Window::new();
        window.present();
        let context = gtk::glib::MainContext::default();
        let run = |done: &dyn Fn() -> bool| {
            for _ in 0..300 {
                while context.iteration(false) {}
                if done() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let (first, second) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let drive = Drive::default();
        let count = first.clone();
        drive.start(&window, move |_| {
            count.set(count.get() + 1);
            true
        });
        // Started again before a frame: the new step takes the old one's place on the one callback.
        let (count, times) = (second.clone(), Rc::new(Cell::new(Vec::new())));
        let seen = times.clone();
        drive.start(&window, move |time| {
            count.set(count.get() + 1);
            let mut all = seen.take();
            all.push(time);
            seen.set(all);
            count.get() < 5
        });
        assert!(drive.running());
        run(&|| !drive.running());
        assert_eq!((first.get(), second.get()), (0, 5));
        assert!(!drive.running(), "done, so the callback is gone");
        let times = times.take();
        assert!(times.windows(2).all(|pair| pair[1] > pair[0]), "{times:?}");
        // Nothing more happens at rest; stop() from inside a step ends it there too.
        run(&|| false);
        assert_eq!(second.get(), 5);
        let stopper = Rc::new(Cell::new(0));
        let (inner, count) = (drive.clone(), stopper.clone());
        drive.start(&window, move |_| {
            count.set(count.get() + 1);
            inner.stop();
            true
        });
        run(&|| !drive.running());
        assert_eq!(stopper.get(), 1);
        window.destroy();
    }
}
