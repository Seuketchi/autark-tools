//! The Mouse & Touchpad page's picture: the device, and a small window that shows what a setting does. Resting on a
//! row plays it once; at rest, and with motion reduced, the picture stands halfway.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::rc::Rc;
use std::time::Instant;

use autark_common::{motion, theme};
use gtk::cairo::Context;
use gtk::prelude::*;

use crate::ui::live;

/// What plays, or stands, in the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Action {
    /// The device's own resting picture: scrolling for a touchpad, the pointer for a mouse.
    #[default]
    Rest,
    Scroll,
    Tap,
    Swipe,
    Point,
    Buttons,
}

impl Action {
    /// Seconds one play takes.
    fn seconds(self) -> f64 {
        match self {
            Action::Swipe => 0.7,
            _ => 0.9,
        }
    }
}

/// What the picture is of.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct View {
    pub mouse: bool,
    /// The device is switched off, or not there.
    pub ignored: bool,
    pub absent: bool,
    pub natural: bool,
    pub left_handed: bool,
    /// How sensitive swipes are: more needs less of one.
    pub gesture: f64,
    pub action: Action,
}

/// How far a play is, eased in and out; halfway when nothing plays.
fn progress(elapsed: Option<f64>, seconds: f64) -> f64 {
    match elapsed {
        Some(elapsed) => {
            let t = (elapsed / seconds).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }
        None => 0.5,
    }
}

#[derive(Clone)]
pub struct Picture {
    pub frame: gtk::Overlay,
    area: gtk::DrawingArea,
    /// Said beside the outline of a mouse that isn't there.
    words: gtk::Box,
    view: Rc<RefCell<View>>,
    began: Rc<Cell<Option<Instant>>>,
    drive: motion::Drive,
}

impl Picture {
    pub fn new() -> Picture {
        let frame = live::picture(live::SCENE);
        let area = gtk::DrawingArea::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        theme::redraw_on_change(&area);
        frame.add_overlay(&area);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
        words.set_halign(gtk::Align::End);
        words.set_valign(gtk::Align::Center);
        words.set_margin_end(28);
        for (class, text) in [
            ("picture-heading", "No mouse connected"),
            ("note", "Plug one in, or pair one in Bluetooth."),
        ] {
            let label = gtk::Label::new(Some(text));
            label.add_css_class(class);
            label.set_xalign(0.0);
            label.set_wrap(true);
            words.append(&label);
        }
        frame.add_overlay(&words);
        let view = Rc::new(RefCell::new(View::default()));
        let began: Rc<Cell<Option<Instant>>> = Rc::default();
        area.set_draw_func({
            let (view, began) = (view.clone(), began.clone());
            move |_, cr, width, _| {
                let view = *view.borrow();
                let elapsed = began
                    .get()
                    .filter(|_| motion::enabled())
                    .map(|began| began.elapsed().as_secs_f64());
                let action = resolved(view);
                draw(
                    cr,
                    view,
                    action,
                    progress(elapsed, action.seconds()),
                    width.into(),
                );
            }
        });
        let drive = motion::Drive::default();
        area.connect_unmap({
            let (drive, began) = (drive.clone(), began.clone());
            move |_| {
                drive.stop();
                began.set(None);
            }
        });
        Picture {
            frame,
            area,
            words,
            view,
            began,
            drive,
        }
    }

    /// Shows `view`, standing.
    pub fn show(&self, view: View) {
        self.words.set_visible(view.mouse && view.absent);
        self.view.replace(view);
        self.began.set(None);
        self.drive.stop();
        self.area.queue_draw();
    }

    pub fn view(&self) -> View {
        *self.view.borrow()
    }

    /// Plays `action` once, then rests a moment before the picture stands again.
    pub fn play(&self, action: Action) {
        let mut view = self.view();
        view.action = action;
        self.show(view);
        if !motion::enabled() || !self.area.is_mapped() || view.ignored || view.absent {
            return;
        }
        self.began.set(Some(Instant::now()));
        let (area, began) = (self.area.downgrade(), self.began.clone());
        self.drive.start(&self.area, move |_| {
            let (Some(area), Some(since)) = (area.upgrade(), began.get()) else {
                return false;
            };
            let done = since.elapsed().as_secs_f64() > action.seconds() + 0.6;
            if done {
                began.set(None);
            }
            area.queue_draw();
            !done
        });
    }
}

/// The action a view shows: its own, or the device's resting one.
fn resolved(view: View) -> Action {
    match view.action {
        Action::Rest if view.mouse => Action::Point,
        Action::Rest => Action::Scroll,
        action => action,
    }
}

fn rounded(cr: &Context, x: f64, y: f64, wide: f64, high: f64, radius: f64) {
    let radius = radius.min(wide / 2.0).min(high / 2.0);
    cr.new_path();
    cr.arc(x + wide - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(x + wide - radius, y + high - radius, radius, 0.0, FRAC_PI_2);
    cr.arc(x + radius, y + high - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

fn fill(cr: &Context, colour: &str, seen: f64, shape: (f64, f64, f64, f64, f64)) {
    let (x, y, wide, high, radius) = shape;
    rounded(cr, x, y, wide, high, radius);
    paint(cr, colour, seen);
    let _ = cr.fill();
}

/// Paints with a token's value, `#RRGGBB` or `rgba(...)`, seen through by `seen`.
fn paint(cr: &Context, colour: &str, seen: f64) {
    let colour = gtk::gdk::RGBA::parse(theme::now(colour)).unwrap_or(gtk::gdk::RGBA::TRANSPARENT);
    cr.set_source_rgba(
        colour.red().into(),
        colour.green().into(),
        colour.blue().into(),
        seen * f64::from(colour.alpha()),
    );
}

/// Where the device and the window stand, in a picture as wide as the design's 620.
const DEVICE: (f64, f64, f64, f64) = (28.0, 24.0, 256.0, 172.0);
const WINDOW: (f64, f64, f64, f64) = (336.0, 24.0, 256.0, 172.0);
const BAR: f64 = 23.0;

fn draw(cr: &Context, view: View, action: Action, t: f64, width: f64) {
    cr.save().ok();
    cr.translate(((width - 620.0) / 2.0).round(), 0.0);
    if view.mouse {
        mouse(cr, view);
    } else {
        touchpad(cr, view, action, t);
    }
    if !(view.mouse && view.absent) {
        window(cr, view, action, t);
    }
    cr.restore().ok();
}

/// A finger's mark: a ring on the accent.
fn finger(cr: &Context, x: f64, y: f64) {
    let accent = theme::look().palette.accent.clone();
    live::disc(cr, x, y, 15.0, &accent);
    paint(cr, "#FFFFFF", 0.22);
    cr.new_path();
    cr.arc(x, y, 9.0, 0.0, TAU);
    let _ = cr.fill();
}

fn touchpad(cr: &Context, view: View, action: Action, t: f64) {
    let look = theme::look();
    let palette = &look.palette;
    let (x, y, wide, high) = DEVICE;
    fill(cr, &palette.shadow, 0.10, (x, y + 2.0, wide, high, 14.0));
    if view.ignored || view.absent {
        fill(cr, &palette.bubble, 1.0, (x, y, wide, high, 14.0));
        return;
    }
    fill(cr, &palette.surface, 1.0, (x, y, wide, high, 14.0));
    rounded(cr, x + 0.5, y + 0.5, wide - 1.0, high - 1.0, 14.0);
    paint(cr, &palette.border, 1.0);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    let (cx, cy) = (x + wide / 2.0, y + high / 2.0);
    match action {
        Action::Scroll => {
            for (dx, dy) in [(-20.0, 6.0), (20.0, 0.0)] {
                let from = cy + 50.0 + dy;
                let at = from - 90.0 * t;
                fill(
                    cr,
                    &palette.accent,
                    0.25,
                    (cx + dx - 14.0, at - 14.0, 28.0, from - at + 28.0, 14.0),
                );
                finger(cr, cx + dx, at);
            }
        }
        Action::Swipe => {
            // A more sensitive swipe is a shorter one.
            let far = (80.0 / view.gesture.max(0.1)).clamp(30.0, 130.0);
            for (dx, dy) in [(10.0, 12.0), (37.0, 0.0), (64.0, -10.0)] {
                let from = cx + dx;
                let at = from - far * t;
                fill(
                    cr,
                    &palette.accent,
                    0.25,
                    (at - 13.0, cy + dy - 11.0, from - at + 26.0, 22.0, 11.0),
                );
                finger(cr, at, cy + dy);
            }
        }
        Action::Tap => {
            paint(cr, &palette.accent, 0.5 * (1.0 - (t - 0.5).abs()));
            cr.set_line_width(2.0);
            cr.new_path();
            cr.arc(cx, cy, 15.0 + 22.0 * t, 0.0, TAU);
            let _ = cr.stroke();
            finger(cr, cx, cy);
        }
        Action::Point | Action::Buttons | Action::Rest => {
            finger(cr, cx - 30.0 + 60.0 * t, cy + 20.0 - 30.0 * t)
        }
    }
}

/// The mouse's outline: round at both ends.
fn body(cr: &Context) {
    rounded(cr, 104.0, 18.0, 108.0, 184.0, 54.0);
}

fn mouse(cr: &Context, view: View) {
    let look = theme::look();
    let palette = &look.palette;
    if view.absent {
        body(cr);
        paint(cr, &palette.text2, 1.0);
        cr.set_line_width(1.5);
        cr.set_dash(&[7.0, 6.0], 0.0);
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
        return;
    }
    fill(cr, &palette.shadow, 0.10, (104.0, 21.0, 108.0, 184.0, 54.0));
    body(cr);
    paint(cr, &palette.surface, 1.0);
    let _ = cr.fill();
    // The button that clicks is lit.
    cr.save().ok();
    body(cr);
    cr.clip();
    let left = if view.left_handed { 158.0 } else { 104.0 };
    paint(cr, &palette.accent, 0.35);
    cr.rectangle(left, 18.0, 54.0, 76.0);
    let _ = cr.fill();
    cr.restore().ok();
    paint(cr, &palette.border, 1.0);
    cr.set_line_width(1.5);
    body(cr);
    let _ = cr.stroke();
    cr.move_to(104.0, 94.0);
    cr.line_to(212.0, 94.0);
    cr.move_to(158.0, 18.0);
    cr.line_to(158.0, 94.0);
    let _ = cr.stroke();
    fill(cr, &palette.text, 0.75, (151.0, 44.0, 14.0, 32.0, 7.0));
    if view.action == Action::Buttons {
        fill(cr, &palette.accent, 1.0, (154.0, 49.0, 8.0, 18.0, 4.0));
    }
}

/// The pointer's arrow, with its tip at `x`, `y`.
fn arrow(cr: &Context, x: f64, y: f64) {
    let palette = theme::look().palette.clone();
    cr.new_path();
    for (index, (dx, dy)) in [
        (0.0, 0.0),
        (0.0, 16.0),
        (4.0, 12.5),
        (6.5, 18.0),
        (9.5, 16.5),
        (7.0, 11.5),
        (12.0, 11.0),
    ]
    .into_iter()
    .enumerate()
    {
        if index == 0 {
            cr.move_to(x + dx, y + dy);
        } else {
            cr.line_to(x + dx, y + dy);
        }
    }
    cr.close_path();
    paint(cr, &palette.text, 1.0);
    let _ = cr.fill_preserve();
    paint(cr, &palette.surface, 1.0);
    cr.set_line_width(1.2);
    let _ = cr.stroke();
}

fn window(cr: &Context, view: View, action: Action, t: f64) {
    let look = theme::look();
    let palette = &look.palette;
    let (x, y, wide, high) = WINDOW;
    cr.save().ok();
    rounded(cr, x, y, wide, high, 12.0);
    cr.clip();
    paint(cr, &palette.surface, 1.0);
    let _ = cr.paint();
    let still = view.ignored;
    match action {
        Action::Swipe if !still => {
            // Two workspaces side by side, moving with the fingers.
            paint(cr, &palette.accent, 0.18);
            let _ = cr.paint();
            for (index, ground) in [&palette.surface, &palette.text].into_iter().enumerate() {
                let left = x + 24.0 + (index as f64 - t) * (wide + 8.0);
                fill(cr, ground, 1.0, (left, y + 28.0, 208.0, 116.0, 8.0));
                let ink = if index == 0 {
                    &palette.text
                } else {
                    &palette.surface
                };
                fill(
                    cr,
                    &palette.accent,
                    1.0,
                    (left + 14.0, y + 50.0, 52.0, 5.0, 2.5),
                );
                for (row, long) in [(0.0, 156.0), (1.0, 132.0)] {
                    fill(
                        cr,
                        ink,
                        0.45,
                        (left + 14.0, y + 66.0 + 12.0 * row, long, 4.0, 2.0),
                    );
                }
            }
        }
        Action::Tap if !still => {
            fill(
                cr,
                &palette.control,
                1.0,
                (x + 28.0, y + 52.0, 200.0, 76.0, 8.0),
            );
            fill(
                cr,
                &palette.text,
                0.75,
                (x + 44.0, y + 68.0, 92.0, 6.0, 3.0),
            );
            fill(
                cr,
                &palette.text,
                0.4,
                (x + 44.0, y + 84.0, 120.0, 4.0, 2.0),
            );
            if t >= 0.4 {
                rounded(cr, x + 141.5, y + 93.5, 75.0, 29.0, 9.0);
                paint(cr, &palette.accent, 0.5);
                cr.set_line_width(2.0);
                let _ = cr.stroke();
            }
            fill(
                cr,
                &palette.accent,
                1.0,
                (x + 146.0, y + 98.0, 66.0, 20.0, 6.0),
            );
            arrow(cr, x + 182.0, y + 108.0);
        }
        _ => {
            // A list that scrolls with the fingers, or against them.
            let moved = if action == Action::Scroll && !still {
                let by = 84.0 * t;
                if view.natural { by } else { 84.0 - by }
            } else {
                42.0
            };
            for item in 0..4 {
                list_item(cr, x, y + BAR + 8.0 + 74.0 * f64::from(item) - moved, item);
            }
            fill(
                cr,
                &palette.text,
                0.4,
                (x + wide - 9.0, y + BAR + 6.0 + moved * 0.5, 4.0, 60.0, 2.0),
            );
            if action == Action::Point && !still {
                // The way the pointer goes: further, the faster it is.
                let (from, to) = ((x + 36.0, y + 146.0), (x + 152.0, y + 96.0));
                cr.new_path();
                cr.move_to(from.0, from.1);
                cr.curve_to(
                    from.0 + 34.0,
                    from.1 - 14.0,
                    from.0 + 46.0,
                    to.1 - 28.0,
                    to.0,
                    to.1,
                );
                paint(cr, &palette.accent, 1.0);
                cr.set_line_width(2.0);
                cr.set_dash(&[3.0, 5.0], 0.0);
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
                let along = (t * 2.0).min(1.0);
                arrow(
                    cr,
                    from.0 + (to.0 - from.0) * along,
                    from.1 + (to.1 - from.1) * along,
                );
            } else {
                arrow(cr, x + 152.0, y + 98.0);
            }
        }
    }
    // Opaque under the tint, which in some looks is see-through: the list passes under the bar.
    fill(cr, &palette.surface, 1.0, (x, y, wide, BAR, 0.0));
    fill(cr, &palette.control, 1.0, (x, y, wide, BAR, 0.0));
    for (index, colour) in [&palette.dot_close, &palette.dot_minimize, &palette.dot_zoom]
        .into_iter()
        .enumerate()
    {
        live::disc(cr, x + 14.0 + 12.0 * index as f64, y + 11.5, 3.5, colour);
    }
    cr.restore().ok();
}

/// One entry of the window's list: a little picture and three lines.
fn list_item(cr: &Context, x: f64, y: f64, item: i32) {
    let palette = theme::look().palette.clone();
    let (ground, sun) = match item % 3 {
        0 => (&palette.sys_blue, &palette.surface),
        1 => (&palette.text, &palette.sys_orange),
        _ => (&palette.sys_orange, &palette.sys_green),
    };
    let seen = match item % 3 {
        0 => 0.3,
        1 => 1.0,
        _ => 0.14,
    };
    let thumbnail = (x + 16.0, y, 64.0, 56.0, 6.0);
    fill(cr, ground, seen, thumbnail);
    live::disc(cr, x + 58.0, y + 20.0, 7.0, sun);
    // The hills of a wallpaper, along the foot of it.
    cr.save().ok();
    rounded(cr, x + 16.0, y, 64.0, 56.0, 6.0);
    cr.clip();
    cr.new_path();
    for (dx, dy) in [
        (16.0, 56.0),
        (16.0, 43.0),
        (32.0, 33.0),
        (48.0, 43.0),
        (58.0, 38.0),
        (80.0, 50.0),
        (80.0, 56.0),
    ] {
        cr.line_to(x + dx, y + dy);
    }
    cr.close_path();
    paint(cr, &palette.sys_gray, 0.3);
    let _ = cr.fill();
    cr.restore().ok();
    fill(
        cr,
        &palette.text,
        0.75,
        (x + 94.0, y + 6.0, 104.0, 6.0, 3.0),
    );
    fill(
        cr,
        &palette.text,
        0.4,
        (x + 94.0, y + 22.0, 132.0, 4.0, 2.0),
    );
    fill(
        cr,
        &palette.text,
        0.4,
        (x + 94.0, y + 34.0, 116.0, 4.0, 2.0),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_at_rest_stands_halfway_and_a_play_runs_from_end_to_end() {
        assert_eq!(progress(None, 0.9), 0.5);
        assert_eq!(progress(Some(0.0), 0.9), 0.0);
        assert_eq!(progress(Some(0.45), 0.9), 0.5);
        assert_eq!(progress(Some(5.0), 0.9), 1.0);
    }

    #[test]
    fn each_device_rests_on_its_own_picture() {
        let pad = View::default();
        assert_eq!(resolved(pad), Action::Scroll);
        assert_eq!(resolved(View { mouse: true, ..pad }), Action::Point);
        let tap = View {
            action: Action::Tap,
            ..pad
        };
        assert_eq!(resolved(tap), Action::Tap);
    }
}
