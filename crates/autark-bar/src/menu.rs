//! Bar items that open a panel when clicked, styled like the notification centre's cards.
//!
//! A panel appears over `FAST`: it fades in, drawn in the popover's `snapshot`, so the popup's size never changes and
//! nothing but the frame clock drives it. It is the popover itself that is faded, not its child: the black card with
//! its shadow is the popover's own `contents` node. There is no growth from 98 % as the motion spec has it: a scale
//! that changes on every frame makes GSK rasterise the text and the shadow again at each new scale, which took the
//! client from about 1 ms to about 5 ms a frame and the open from 18 or more frames to 11 or 12 at 144 Hz. With
//! reduced motion the panel is there in one frame and nothing ticks. Closing is instant: GTK takes a popover down
//! from several places (the button, Escape, a click outside, the grab ending), all through `hide`, and holding back
//! that one while the popover is already marked hidden but still mapped fights its grab handling.

use autark_common::motion::{self, Drive};
use gtk::prelude::*;

/// How far a panel has appeared: 0 is gone and 1 is whole. It moves at the same speed in time whichever way it goes
/// (so the whole trip takes [`motion::FAST`]), and what is drawn is that on [`motion::ease`]'s curve.
#[derive(Clone, Copy, Debug)]
pub struct Fade {
    level: f64,
    target: f64,
    last: Option<i64>,
}

impl Fade {
    fn new(level: f64) -> Fade {
        Fade {
            level,
            target: level,
            last: None,
        }
    }

    /// Heads for `target` from where it is.
    fn go(&mut self, target: f64) {
        self.target = target;
    }

    /// Jumps to `level` and stays: reduced motion, or a first placement.
    fn set(&mut self, level: f64) {
        *self = Fade::new(level);
    }

    /// Moves on to the frame at `frame_time` (microseconds). The first step of a move only notes the time, and one
    /// is never longer than [`motion::MAX_STEP`].
    fn step(&mut self, frame_time: i64) {
        if !self.running() {
            return;
        }
        let dt = match self.last.replace(frame_time) {
            Some(last) => ((frame_time - last) as f64 / 1e6).clamp(0.0, motion::MAX_STEP),
            None => 0.0,
        };
        let reach = dt / motion::FAST.as_secs_f64();
        self.level = if self.target > self.level {
            (self.level + reach).min(self.target)
        } else {
            (self.level - reach).max(self.target)
        };
        if !self.running() {
            self.last = None;
        }
    }

    fn running(&self) -> bool {
        self.level != self.target
    }

    fn opacity(&self) -> f64 {
        motion::ease(self.level)
    }
}

mod imp {
    use std::cell::Cell;

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{Drive, Fade, motion};

    pub struct Popup {
        pub fade: Cell<Fade>,
        pub drive: Drive,
    }

    impl Default for Popup {
        fn default() -> Self {
            Popup {
                fade: Cell::new(Fade::new(1.0)),
                drive: Drive::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Popup {
        const NAME: &'static str = "AutarkBarPopup";
        type Type = super::Popup;
        type ParentType = gtk::Popover;
    }

    impl ObjectImpl for Popup {}

    impl WidgetImpl for Popup {
        fn map(&self) {
            self.parent_map();
            let mut fade = self.fade.get();
            fade.set(0.0);
            if motion::enabled() {
                fade.go(1.0);
                self.fade.set(fade);
                let weak = self.obj().downgrade();
                self.drive.start(&*self.obj(), move |time| {
                    let Some(popup) = weak.upgrade() else {
                        return false;
                    };
                    let mut fade = popup.imp().fade.get();
                    fade.step(time);
                    popup.imp().fade.set(fade);
                    popup.queue_draw();
                    fade.running()
                });
            } else {
                fade.set(1.0);
                self.fade.set(fade);
                self.drive.stop();
            }
        }

        fn unmap(&self) {
            self.drive.stop();
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let opacity = self.fade.get().opacity();
            if opacity >= 1.0 {
                self.parent_snapshot(snapshot);
                return;
            }
            snapshot.push_opacity(opacity);
            self.parent_snapshot(snapshot);
            snapshot.pop();
        }
    }

    impl PopoverImpl for Popup {}
}

gtk::glib::wrapper! {
    /// A popover that fades in instead of appearing in one frame.
    pub struct Popup(ObjectSubclass<imp::Popup>)
        @extends gtk::Popover, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native, gtk::ShortcutManager;
}

impl Default for Popup {
    fn default() -> Self {
        gtk::glib::Object::new()
    }
}

/// A flat bar button showing `child` that opens `content` in a panel below it.
pub fn button(
    child: &impl IsA<gtk::Widget>,
    content: &impl IsA<gtk::Widget>,
    classes: &[&str],
) -> gtk::MenuButton {
    let popover = Popup::default();
    popover.set_has_arrow(false);
    popover.set_child(Some(content));
    popover.add_css_class("panel");
    // Under Frost the panel hangs a little lower, and its CSS is the `frost` rules of bar.css.
    crate::frost::follow_with(&popover, {
        let popover = popover.downgrade();
        move |look| {
            if let Some(popover) = popover.upgrade() {
                let (frost, _) = crate::frost::flags(look.theme.design, look.theme.dots());
                popover.set_offset(0, crate::frost::panel_offset(frost));
            }
        }
    });
    let button = gtk::MenuButton::builder()
        .child(child)
        .popover(&popover)
        .build();
    button.add_css_class("item");
    for class in classes {
        button.add_css_class(class);
    }
    button
}

/// A panel heading such as "Sound".
pub fn heading(text: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class("heading");
    label
}

/// A smaller grey label above a group, such as "Output".
pub fn caption(text: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class("caption");
    label
}

/// A full-width row in a panel list, with a check mark when it's the current choice.
pub fn row(text: &str, current: bool) -> gtk::Button {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(30)
        .build();
    let check = gtk::Label::new(Some("✓"));
    check.add_css_class("check");
    check.set_opacity(if current { 1.0 } else { 0.0 });
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.append(&label);
    content.append(&check);
    let row = gtk::Button::builder().child(&content).build();
    row.add_css_class("row");
    // The check mark is there on every row, only drawn clear, so the row's own words would say it on each.
    if current {
        crate::speak::name(&row, &format!("{text}, in use"));
    } else {
        crate::speak::name(&row, text);
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use autark_common::motion;

    /// Frame times at 144 Hz from 1 s, in microseconds.
    fn frames() -> impl Iterator<Item = i64> {
        (0..).map(|n| 1_000_000 + (f64::from(n) * 1e6 / 144.0).round() as i64)
    }

    #[test]
    fn menu_a_panel_starts_clear_and_is_whole_after_the_fast_time() {
        let mut fade = Fade::new(0.0);
        assert_eq!(fade.opacity(), 0.0);
        fade.go(1.0);
        let mut times = frames();
        let first = times.next().unwrap();
        fade.step(first);
        assert_eq!(
            fade.opacity(),
            0.0,
            "the first frame of a move takes no time"
        );
        let mut last = 0.0;
        let mut count = 0;
        for time in times {
            fade.step(time);
            count += 1;
            assert!(fade.opacity() >= last, "only grows");
            last = fade.opacity();
            if !fade.running() {
                let took = (time - first) as f64 / 1e6;
                assert!((took - 0.150).abs() < 0.008, "took {took} s");
                break;
            }
            assert!(count < 40);
        }
        assert_eq!(fade.opacity(), 1.0);
        assert!(count >= 20, "{count} frames at 144 Hz");
    }

    #[test]
    fn menu_the_same_time_at_60_hz_and_a_stalled_frame_slows_it_down_rather_than_jumping() {
        let mut fade = Fade::new(0.0);
        fade.go(1.0);
        fade.step(1_000_000);
        fade.step(1_016_667);
        let after_one = fade.opacity();
        // A 300 ms stall counts as one step of at most MAX_STEP.
        fade.step(1_316_667);
        assert!(fade.opacity() < 1.0 && fade.opacity() > after_one);
        assert!(fade.running());
    }

    #[test]
    fn menu_turning_round_halfway_keeps_the_place() {
        let mut fade = Fade::new(1.0);
        fade.go(0.0);
        let mut times = frames();
        for time in times.by_ref().take(10) {
            fade.step(time);
        }
        let mid = fade.opacity();
        assert!(mid < 1.0 && mid > 0.0);
        fade.go(1.0);
        assert_eq!(fade.opacity(), mid, "it goes on from where it is");
        for time in times.take(40) {
            fade.step(time);
        }
        assert_eq!(fade.opacity(), 1.0);
        assert!(!fade.running());
    }

    #[test]
    fn menu_reduced_motion_is_a_jump_and_nothing_runs() {
        let mut fade = Fade::new(0.0);
        fade.set(1.0);
        assert_eq!(fade.opacity(), 1.0);
        assert!(!fade.running());
        fade.go(0.0);
        fade.set(0.0);
        assert!(!fade.running());
        assert_eq!(motion::millis(motion::FAST), 150);
    }
}
