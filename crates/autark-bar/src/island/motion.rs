//! How the notch moves between its sizes, with no widgets and no clock of its own: the frame time comes in with each
//! step, so the curve is tested without a compositor.
//!
//! The notch is a shape drawn inside a layer-shell window that is as big as the biggest size of a move, from the first
//! frame of it to the last (see `stage.rs`). A layer surface is resized by the compositor at a round trip each time, so
//! the window is resized once when a move begins and once when it ends, and the frames in between only redraw. That is why
//! a CSS transition on the pill's size is not used: it would ask the window for a new size on every frame.
//!
//! Width and height each ride a spring from [`autark_common::motion`]: [`SPRING_OPEN`] when that side grows (it overshoots
//! a little) and [`SPRING_SETTLE`] when it shrinks. A move sent somewhere else halfway keeps its velocity, so the notch
//! turns round instead of stopping dead. The window's room is the spring's own peak, overshoot included.
//!
//! The frame clock runs only while [`Motion::running`]; at rest nothing asks for a frame.

use std::time::Duration;

use autark_common::motion::{self as shared, SPRING_OPEN, SPRING_SETTLE, SpringSize, SpringValue};

use super::state::Mode;

/// The capsule's width resting with nothing to say.
pub const REST_WIDTH: f64 = 72.0;
/// The notch's width as a strip for a notice or a glance.
pub const STRIP_WIDTH: f64 = 280.0;
/// The notch's width as the open card: every page opens at this width (as wide as five columns of the module grid), and at
/// about 300 px tall (a page is laid out wide, or scrolls, to keep to that), like the reference's wide card.
pub const CARD_WIDTH: f64 = 540.0;
/// The open face of music or of a running timer.
pub const FACE_WIDTH: f64 = 352.0;
/// The closed capsule with something live on it. Its middle [`REST_WIDTH`] stays empty, so that nothing jumps between the
/// two.
pub const COMPACT_WIDTH: f64 = 240.0;
/// How far in from the compact capsule's ends the signs are: the padding in `island.css` (`.island-stage.rest`).
pub const COMPACT_PAD: (i32, i32) = (4, 6);

/// The most the left end counts for: the art of a song and its title, which is cut rather than widen the capsule.
const LEAD_MAX: i32 = 80;

/// How wide the compact capsule is for signs this wide at its two ends: [`COMPACT_WIDTH`], or wider by as much at both
/// ends when the right one needs more than its share.
pub fn compact_width(lead: i32, trail: i32) -> f64 {
    let end = (lead.min(LEAD_MAX) + COMPACT_PAD.0).max(trail + COMPACT_PAD.1);
    COMPACT_WIDTH.max(f64::from(2 * end) + REST_WIDTH)
}

/// How long content waits into a move before it fades in: about a third of the way (a spring looks done at about 300 ms).
pub const CONTENT_DELAY: Duration = Duration::from_millis(100);

/// The width of the notch in `mode`.
pub fn width_of(mode: Mode) -> f64 {
    match mode {
        Mode::Rest => REST_WIDTH,
        Mode::Strip => STRIP_WIDTH,
        Mode::Expanded => CARD_WIDTH,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub fn new(width: f64, height: f64) -> Size {
        Size { width, height }
    }

    /// The smallest size that holds both.
    pub fn union(self, other: Size) -> Size {
        Size::new(self.width.max(other.width), self.height.max(other.height))
    }
}

/// Sends one side of the notch to `to` on the spring that suits the direction, keeping its velocity.
fn aim(side: &mut SpringValue, to: f64) {
    if side.target() == to {
        return;
    }
    let spring = if to > side.value() {
        SPRING_OPEN
    } else {
        SPRING_SETTLE
    };
    side.go_with(spring, to);
}

/// The size the notch has, and where it is going.
#[derive(Clone, Debug)]
pub struct Motion {
    size: SpringSize,
    /// How far out the satellites are, 0 to 1 (it overshoots a little on the way out; see [`Motion::openness`]). It
    /// rides the same springs, so a card turned round halfway has its satellites turn round with it.
    open: SpringValue,
    /// The biggest size since the move began, overshoot included: what the window holds until it ends, also if the move
    /// turns round.
    peak: Size,
}

impl Default for Motion {
    fn default() -> Self {
        Motion::new(Size::new(REST_WIDTH, 0.0))
    }
}

impl Motion {
    pub fn new(size: Size) -> Motion {
        Motion {
            size: SpringSize::new(SPRING_SETTLE, (size.width, size.height)),
            open: SpringValue::new(SPRING_SETTLE, 0.0).with_precision(0.002),
            peak: size,
        }
    }

    /// The size now: where the last step left it.
    pub fn size(&self) -> Size {
        let (width, height) = self.size.value();
        Size::new(width, height)
    }

    /// The size it is going to (or has).
    pub fn target(&self) -> Size {
        let (width, height) = self.size.target();
        Size::new(width, height)
    }

    /// How fast the size changes now, in pixels a second.
    pub fn velocity(&self) -> Size {
        let (width, height) = self.size.velocity();
        Size::new(width, height)
    }

    /// Whether a move is in progress, which is when frames are wanted.
    pub fn running(&self) -> bool {
        self.size.running() || self.open.running()
    }

    /// The size the window has to hold: the biggest the move passes through, overshoot included. It is the target
    /// again once the move ends.
    pub fn reserve(&self) -> Size {
        if self.running() {
            self.peak
        } else {
            self.size()
        }
    }

    /// Starts a move to `to` from wherever the notch is, also in the middle of another, with the satellites going `out`
    /// or in. The size and the speed it has now carry over. With `animate` off (animations turned off) the notch is at
    /// `to` at once.
    pub fn go(&mut self, to: Size, out: bool, animate: bool) {
        let open = if out { 1.0 } else { 0.0 };
        // Sent again to where it is going, a move carries on, unless it is now wanted there at once.
        if to == self.target() && open == self.open.target() && (animate || !self.running()) {
            return;
        }
        if !animate {
            self.size.set((to.width, to.height));
            self.open.set(open);
            self.peak = to;
            return;
        }
        let was_running = self.running();
        aim(&mut self.size.width, to.width);
        aim(&mut self.size.height, to.height);
        if self.open.target() != open {
            let spring = if out { SPRING_OPEN } else { SPRING_SETTLE };
            self.open.go_with(spring, open);
        }
        if self.running() {
            let (width, height) = self.size.peak();
            let start = if was_running { self.peak } else { self.size() };
            self.peak = start.union(Size::new(width.ceil(), height.ceil()));
        } else {
            self.peak = self.size();
        }
    }

    /// Moves to frame time `now_us` (microseconds). Returns whether the move is still going.
    pub fn step(&mut self, now_us: i64) -> bool {
        self.size.step(now_us);
        self.open.step(now_us);
        let running = self.running();
        if !running {
            self.peak = self.size();
        }
        running
    }

    /// How far out the satellites are, 0 (behind the card) to 1 (out): what they slide and fade by. It follows the
    /// move and not the card's height, so a page change under an open card leaves them where they are.
    pub fn openness(&self) -> f64 {
        self.open.value().clamp(0.0, 1.0)
    }
}

/// A fade of one number on the shared curve, from wherever it is: the Island going out of sight for a full-screen window,
/// and back; content fading in or out with the notch's move. By default it takes [`shared::FAST`] and starts at once;
/// [`Fade::go_timed`] gives it a start delay (content comes in a third of the way into a move) and another span.
#[derive(Clone, Copy, Debug)]
pub struct Fade {
    value: f64,
    from: f64,
    to: f64,
    /// The frame time of the first frame of the fade, in microseconds (not known until that frame).
    start: Option<i64>,
    delay_us: i64,
    span_us: i64,
}

impl Default for Fade {
    fn default() -> Fade {
        Fade::new(1.0)
    }
}

impl Fade {
    pub fn new(value: f64) -> Fade {
        Fade {
            value,
            from: value,
            to: value,
            start: None,
            delay_us: 0,
            span_us: shared::FAST.as_micros() as i64,
        }
    }

    pub fn value(&self) -> f64 {
        self.value
    }

    pub fn target(&self) -> f64 {
        self.to
    }

    pub fn running(&self) -> bool {
        self.value != self.to
    }

    /// Fades to `to` over [`shared::FAST`] from the value it has; with `animate` off it is there at once.
    pub fn go(&mut self, to: f64, animate: bool) {
        self.go_timed(to, animate, Duration::ZERO, shared::FAST);
    }

    /// Fades to `to` from the value it has, starting `delay` after its first frame and taking `span`. Sent to where it is
    /// going already, it carries on as it was.
    pub fn go_timed(&mut self, to: f64, animate: bool, delay: Duration, span: Duration) {
        if !animate || span.is_zero() {
            *self = Fade::new(to);
            return;
        }
        if to != self.to {
            self.from = self.value;
            self.to = to;
            self.start = None;
            self.delay_us = delay.as_micros() as i64;
            self.span_us = span.as_micros() as i64;
        }
    }

    /// Moves to frame time `now_us`. Returns whether the fade is still going.
    pub fn step(&mut self, now_us: i64) -> bool {
        if !self.running() {
            return false;
        }
        let start = *self.start.get_or_insert(now_us);
        let t = (now_us - start - self.delay_us) as f64 / self.span_us as f64;
        if t >= 1.0 {
            *self = Fade::new(self.to);
            return false;
        }
        self.value = self.from + (self.to - self.from) * shared::ease(t.max(0.0));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1000;
    /// A frame at 144 Hz, in microseconds.
    const FRAME: i64 = 6_944;

    fn rest() -> Size {
        Size::new(REST_WIDTH, 24.0)
    }

    fn card() -> Size {
        Size::new(CARD_WIDTH, 260.0)
    }

    /// Steps `motion` from frame time `from` for `ms`, at 144 Hz; returns the last frame time and the biggest height.
    fn run(motion: &mut Motion, from: i64, ms: i64) -> (i64, f64) {
        let mut now = from;
        let mut tallest = motion.size().height;
        while now < from + ms * MS {
            motion.step(now);
            tallest = tallest.max(motion.size().height);
            now += FRAME;
        }
        (now, tallest)
    }

    #[test]
    fn the_capsule_at_rest_is_72_px_wide_compact_240_and_an_open_face_352() {
        assert_eq!(width_of(Mode::Rest), 72.0);
        assert_eq!(COMPACT_WIDTH, 240.0);
        assert_eq!(FACE_WIDTH, 352.0);
        assert!(width_of(Mode::Strip) > COMPACT_WIDTH);
        assert!(width_of(Mode::Expanded) > FACE_WIDTH);
    }

    #[test]
    fn the_compact_capsule_keeps_its_middle_72_px_empty() {
        assert_eq!(compact_width(0, 0), 240.0);
        assert_eq!(compact_width(78, 46), 240.0);
        // A right end with more than its share pushes both out, so that the middle stays where it is and empty. A sign is
        // 4 px in at the left end and 6 px in at the right one.
        assert_eq!(compact_width(40, 120), 2.0 * 126.0 + 72.0);
        // The left end is the song, whose title is cut instead: it does not widen the capsule.
        assert_eq!(compact_width(85, 46), 240.0);
        assert_eq!(compact_width(100, 0), 240.0);
    }

    #[test]
    fn every_open_card_is_540_wide() {
        assert_eq!(width_of(Mode::Expanded), 540.0);
        assert_eq!(CARD_WIDTH, 540.0);
    }

    #[test]
    fn a_motion_at_rest_asks_for_no_frames_and_reserves_what_it_is() {
        let motion = Motion::new(rest());
        assert!(!motion.running());
        assert_eq!(motion.reserve(), rest());
        assert_eq!(motion.openness(), 0.0);
    }

    #[test]
    fn growing_is_done_by_about_four_hundred_ms_and_overshoots_a_little() {
        let mut motion = Motion::new(rest());
        motion.go(card(), true, true);
        assert!(motion.running());
        let (now, tallest) = run(&mut motion, 1_000 * MS, 280);
        assert!(
            tallest > card().height && tallest < card().height * 1.04,
            "overshoots by a hair: {tallest}"
        );
        // Looks done at about 280 ms: within 3 % of the way.
        assert!(
            (motion.size().height - card().height).abs() < 0.03 * (card().height - rest().height)
        );
        let (_, _) = run(&mut motion, now, 200);
        assert!(!motion.running(), "settled by 480 ms");
        assert_eq!(motion.size(), card());
        assert_eq!(motion.openness(), 1.0);
    }

    #[test]
    fn shrinking_never_goes_under_where_it_is_going() {
        let mut motion = Motion::new(card());
        motion.go(rest(), false, true);
        let mut now = 0;
        while motion.step(now) {
            assert!(motion.size().height >= rest().height - 1e-9);
            assert!(motion.size().width >= rest().width - 1e-9);
            now += FRAME;
            assert!(now < 2_000 * MS, "settles");
        }
        assert_eq!(motion.size(), rest());
    }

    #[test]
    fn a_move_reserves_the_biggest_size_it_passes_through_overshoot_included_from_its_first_frame_to_its_last()
     {
        for (from, to) in [(rest(), card()), (card(), rest())] {
            let mut motion = Motion::new(from);
            motion.go(to, to == card(), true);
            // The window is asked for the big size before any frame, and holds it to the end.
            let reserve = motion.reserve();
            assert!(reserve.width >= card().width && reserve.height >= card().height);
            let mut now = 1_000 * MS;
            while motion.step(now) {
                let size = motion.size();
                assert!(
                    size.width <= motion.reserve().width && size.height <= motion.reserve().height,
                    "the notch {size:?} fits the room {:?}",
                    motion.reserve()
                );
                assert_eq!(
                    motion.reserve(),
                    reserve,
                    "the room does not change mid-move"
                );
                now += FRAME;
            }
            assert_eq!(motion.reserve(), to, "only the end gives the room back");
            assert!(!motion.running());
        }
    }

    #[test]
    fn the_reserve_holds_the_overshoot_at_any_frame_rate() {
        for step in [FRAME, 16_667, 33_000, 200_000] {
            let mut motion = Motion::new(rest());
            motion.go(card(), true, true);
            let room = motion.reserve();
            let mut now = 0;
            while motion.step(now) {
                assert!(motion.size().height <= room.height, "step {step}");
                now += step;
            }
        }
    }

    #[test]
    fn the_first_frame_is_the_start_whenever_it_comes() {
        let mut motion = Motion::new(rest());
        motion.go(card(), true, true);
        // A late first frame (the window was being resized) does not eat the move.
        assert!(motion.step(5_000 * MS));
        assert_eq!(motion.size(), rest());
        assert!(motion.step(5_000 * MS + 100 * MS));
        let part = motion.size();
        assert!(part.width > rest().width && part.height > rest().height);
    }

    #[test]
    fn the_size_only_grows_on_the_way_out_until_it_overshoots() {
        let mut motion = Motion::new(rest());
        motion.go(card(), true, true);
        let mut last = 0.0;
        let mut now = 0;
        let mut turned = false;
        while motion.step(now) {
            let height = motion.size().height;
            if height < last {
                turned = true;
            }
            if !turned {
                assert!(height >= last);
            }
            last = height;
            now += FRAME;
        }
        assert!(turned, "it rings back from the overshoot");
        assert_eq!(motion.size(), card());
    }

    #[test]
    fn a_move_turned_round_keeps_its_velocity() {
        let mut motion = Motion::new(rest());
        motion.go(card(), true, true);
        let (now, _) = run(&mut motion, 1_000 * MS, 90);
        let (size, velocity) = (motion.size(), motion.velocity());
        assert!(
            velocity.height > 100.0,
            "still on its way out: {velocity:?}"
        );
        motion.go(rest(), false, true);
        assert_eq!(motion.size(), size, "no jump");
        assert_eq!(motion.velocity(), velocity, "no stop");
        // It carries on up for a moment before it turns, then goes back to rest.
        motion.step(now);
        motion.step(now + FRAME);
        assert!(
            motion.size().height > size.height,
            "still going up for a frame or two"
        );
        assert!(motion.reserve().height >= size.height);
        run(&mut motion, now + 2 * FRAME, 600);
        assert!(!motion.running());
        assert_eq!(motion.size(), rest());
    }

    #[test]
    fn the_satellites_turn_round_with_the_card_and_do_not_jump() {
        let mut motion = Motion::new(rest());
        motion.go(card(), true, true);
        let (now, _) = run(&mut motion, 1_000 * MS, 100);
        let out = motion.openness();
        assert!(out > 0.1 && out < 1.0);
        motion.go(rest(), false, true);
        assert_eq!(motion.openness(), out, "they do not start over from out");
        run(&mut motion, now, 600);
        assert_eq!(motion.openness(), 0.0);
    }

    #[test]
    fn a_page_change_under_an_open_card_leaves_the_satellites_out() {
        let mut motion = Motion::new(card());
        motion.go(card(), true, false);
        assert_eq!(motion.openness(), 1.0);
        motion.go(Size::new(CARD_WIDTH, 300.0), true, true);
        let mut now = 0;
        while motion.step(now) {
            assert_eq!(motion.openness(), 1.0);
            now += FRAME;
        }
    }

    #[test]
    fn a_move_to_where_it_is_going_changes_nothing() {
        let mut motion = Motion::new(rest());
        motion.go(card(), true, true);
        let (now, _) = run(&mut motion, 1_000 * MS, 50);
        let (before, velocity) = (motion.size(), motion.velocity());
        motion.go(card(), true, true);
        assert_eq!(motion.size(), before);
        assert_eq!(motion.velocity(), velocity);
        assert!(motion.running());
        motion.step(now);
    }

    #[test]
    fn a_stalled_frame_does_not_jump_the_notch() {
        let mut motion = Motion::new(rest());
        motion.go(card(), true, true);
        motion.step(0);
        motion.step(200 * MS);
        // One long stall moves it a thirtieth of a second's worth, not 200 ms of it.
        assert!(motion.size().height < card().height * 0.6);
    }

    #[test]
    fn with_animations_off_the_notch_is_there_at_once_and_no_frame_is_wanted() {
        let mut motion = Motion::new(rest());
        motion.go(card(), true, false);
        assert!(!motion.running());
        assert_eq!(motion.size(), card());
        assert_eq!(motion.reserve(), card());
        assert_eq!(motion.openness(), 1.0);
        motion.go(rest(), false, false);
        assert!(!motion.running());
        assert_eq!(motion.size(), rest());
        assert_eq!(motion.reserve(), rest());
        assert_eq!(motion.openness(), 0.0);
    }

    #[test]
    fn with_animations_off_in_the_middle_of_a_move_the_notch_is_at_its_target_at_once() {
        let mut motion = Motion::new(rest());
        motion.go(card(), true, true);
        run(&mut motion, 0, 60);
        motion.go(rest(), false, false);
        assert!(!motion.running());
        assert_eq!(motion.size(), rest());
        assert_eq!(motion.velocity(), Size::new(0.0, 0.0));
    }

    #[test]
    fn the_cover_fades_over_a_hundred_and_fifty_ms_and_turns_round_where_it_is() {
        let mut fade = Fade::new(1.0);
        assert!(!fade.running());
        fade.go(0.01, true);
        assert!(fade.running());
        assert!(fade.step(0), "the first frame is the start");
        assert_eq!(fade.value(), 1.0);
        assert!(fade.step(75 * MS));
        let half = fade.value();
        assert!(half < 0.9 && half > 0.1);
        fade.go(1.0, true);
        assert_eq!(fade.value(), half, "no jump");
        assert!(fade.step(80 * MS));
        assert!(fade.step(150 * MS));
        assert!(!fade.step(240 * MS));
        assert_eq!(fade.value(), 1.0);
        fade.go(0.01, true);
        assert!(fade.step(300 * MS));
        assert!(!fade.step(300 * MS + shared::FAST.as_micros() as i64));
        assert_eq!(fade.value(), 0.01);
    }

    #[test]
    fn a_fade_can_wait_for_a_third_of_a_move_and_take_its_own_span() {
        let mut fade = Fade::new(0.0);
        fade.go_timed(
            1.0,
            true,
            Duration::from_millis(100),
            Duration::from_millis(150),
        );
        assert!(fade.step(0));
        assert!(fade.step(90 * MS));
        assert_eq!(fade.value(), 0.0, "still waiting");
        assert!(fade.step(175 * MS));
        assert!(fade.value() > 0.0 && fade.value() < 1.0);
        assert!(!fade.step(260 * MS));
        assert_eq!(fade.value(), 1.0);
        // The same target again changes nothing; none at all with animations off.
        fade.go_timed(0.0, true, Duration::ZERO, Duration::from_millis(75));
        assert!(fade.step(300 * MS));
        fade.go_timed(
            0.0,
            true,
            Duration::from_millis(500),
            Duration::from_millis(500),
        );
        assert!(!fade.step(300 * MS + 75 * MS));
        fade.go_timed(1.0, false, Duration::from_millis(100), shared::FAST);
        assert_eq!((fade.value(), fade.running()), (1.0, false));
    }

    #[test]
    fn with_animations_off_the_cover_fades_at_once() {
        let mut fade = Fade::new(1.0);
        fade.go(0.01, false);
        assert_eq!(fade.value(), 0.01);
        assert!(!fade.running());
    }
}
