//! The lock screen in small (the time, a card for what came in, and who unlocks it) and, while a finger is being added,
//! the pad that fills with each touch.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;
use std::time::Duration;

use autark_common::{hours, motion, theme};
use gtk::cairo;
use gtk::glib;
use gtk::prelude::*;

use super::super::users;
use crate::icon;
use crate::ui::{self, live};

const HEIGHT: i32 = 220;
/// The print on a 24-unit grid, its ridges from the middle out.
const RIDGES: [&str; 6] = [
    "M12 11v6",
    "M7 11a5 5 0 0 1 10 0v2",
    "M9.5 21c-1-1.8-1.5-4-1.5-7",
    "M16.5 18c-.3 1.2-.8 2.3-1.4 3.2",
    "M4.5 15c-.3-1.3-.5-2.6-.5-4a8 8 0 0 1 14.5-4.6",
    "M20 11c0 1.2-.1 2.4-.3 3.5",
];
/// How long the ring takes to move on a part, and the pad to shake for a touch that wasn't read, in seconds.
const MOVE: f64 = 0.3;
const SHAKE: f64 = 0.24;
/// How long the finger just added is shown before the lock screen comes back.
const LINGER: Duration = Duration::from_millis(600);

/// What the pad's Cancel does, for the finger being added.
type Stop = Rc<RefCell<Option<Box<dyn Fn()>>>>;

pub(super) struct Picture {
    pub frame: gtk::Overlay,
    /// The lock screen, and what stands in its place while a finger is added.
    home: gtk::Box,
    adding: gtk::Box,
    time: gtk::Label,
    date: gtk::Label,
    /// The card's line, hidden behind a bar unless the text is let onto the lock screen.
    bar: gtk::Box,
    text: gtk::Label,
    finger: Pad,
    initials: gtk::Label,
    pad: Pad,
    title: gtk::Label,
    line: gtk::Label,
    count: gtk::Label,
    cancel: gtk::Button,
    done: gtk::Button,
    cancelled: Stop,
    /// Which finger is being added, so that a late return doesn't end the next one.
    turn: Rc<Cell<u32>>,
}

impl Picture {
    pub fn new(initials: &str, name: &str) -> Self {
        let frame = live::picture(HEIGHT);

        let home = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        home.add_css_class("lock-screen");
        let left = gtk::Box::new(gtk::Orientation::Vertical, 4);
        left.set_valign(gtk::Align::Center);
        left.set_hexpand(true);
        let time = label("lock-time", "lock:time", "");
        let date = label("lock-word", "lock:date", "");
        left.append(&time);
        left.append(&date);
        let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        card.add_css_class("lock-card");
        card.set_halign(gtk::Align::Start);
        card.set_margin_top(14);
        let tile = ui::tile(32, |palette| &palette.sys_purple, "M4 5h16v11H9l-5 4z");
        tile.set_valign(gtk::Align::Center);
        card.append(&tile);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 6);
        words.set_valign(gtk::Align::Center);
        words.append(&label("lock-app", "lock:card-app", "Messages"));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.add_css_class("lock-bar");
        bar.set_halign(gtk::Align::Start);
        let text = label("lock-line", "lock:card-text", "Sam: see you at 8");
        text.set_visible(false);
        words.append(&bar);
        words.append(&text);
        card.append(&words);
        left.append(&card);
        home.append(&left);

        let right = gtk::Box::new(gtk::Orientation::Vertical, 10);
        right.set_valign(gtk::Align::Center);
        right.set_size_request(150, -1);
        let finger = Pad::new(108);
        finger.set(0.0, RIDGES.len(), false);
        finger.area.set_visible(false);
        let you = users::avatar(initials, "me", "lockface");
        you.set_halign(gtk::Align::Center);
        right.append(&finger.area);
        right.append(&you);
        let name = label("lock-word", "lock:name", name);
        name.set_halign(gtk::Align::Center);
        right.append(&name);
        home.append(&right);
        frame.add_overlay(&home);

        let adding = gtk::Box::new(gtk::Orientation::Horizontal, 28);
        adding.add_css_class("lock-screen");
        adding.set_visible(false);
        let pad = Pad::new(168);
        adding.append(&pad.area);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
        column.add_css_class("lock-words");
        column.set_valign(gtk::Align::Center);
        column.set_hexpand(true);
        let title = label("lock-title", "lock:title", "");
        // Wide enough for a short hint on one line: the overlay sizes the page by the narrowest the label could be, and
        // one wrapped that narrow is taller than the picture.
        title.set_wrap(true);
        title.set_width_chars(22);
        let line = label("lock-line", "lock:line", "");
        let count = label("lock-count", "lock:count", "");
        column.append(&title);
        column.append(&line);
        column.append(&count);
        let cancelled = Stop::default();
        let cancel = ui::button("Cancel", {
            let cancelled = cancelled.clone();
            move |_| {
                if let Some(cancel) = cancelled.borrow().as_ref() {
                    cancel();
                }
            }
        });
        cancel.set_halign(gtk::Align::Start);
        column.append(&cancel);
        let done = ui::button("Done", {
            let (home, adding) = (home.downgrade(), adding.downgrade());
            move |_| swap(&home, &adding)
        });
        done.add_css_class("suggested");
        done.set_halign(gtk::Align::Start);
        column.append(&done);
        adding.append(&column);
        frame.add_overlay(&adding);

        let picture = Self {
            frame,
            home,
            adding,
            time,
            date,
            bar,
            text,
            finger,
            initials: you,
            pad,
            title,
            line,
            count,
            cancel,
            done,
            cancelled,
            turn: Rc::default(),
        };
        picture.tick();
        picture
    }

    /// The time and the date, as the lock screen writes them.
    pub fn tick(&self) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        for (label, pattern) in [
            (&self.time, hours::pattern(hours::twelve())),
            (&self.date, "%A, %-d %B"),
        ] {
            if let Ok(said) = now.format(pattern) {
                label.set_label(&said);
            }
        }
    }

    /// Whether the lock screen shows a finger to touch, or who you are.
    pub fn set_face(&self, finger: bool) {
        self.finger.area.set_visible(finger);
        self.initials.set_visible(!finger);
    }

    /// Whether the card says what came in.
    pub fn set_text(&self, shown: bool) {
        self.text.set_visible(shown);
        self.bar.set_visible(!shown);
    }

    /// Opens the pad for a finger that takes `total` touches; none or fewer when the sensor doesn't say.
    pub fn enrol(&self, total: i32, cancel: impl Fn() + 'static) {
        self.turn.set(self.turn.get() + 1);
        self.cancelled.replace(Some(Box::new(cancel)));
        self.pad.set(0.0, 0, false);
        self.home.set_visible(false);
        self.adding.set_visible(true);
        self.cancel.set_visible(true);
        self.done.set_visible(false);
        self.line
            .set_label("Lift and rest your finger, a little differently each time");
        self.count.set_visible(total > 0);
        self.title.set_label("Touch the sensor");
        self.count.set_label(&format!("0 of {total}"));
    }

    /// Shows how far the finger is after a touch; `wrong` says why the last one didn't count.
    pub fn touched(&self, done: i32, total: i32, wrong: Option<&str>) {
        self.title.set_label(wrong.unwrap_or(if done == 0 {
            "Touch the sensor"
        } else {
            "Touch the sensor again"
        }));
        self.count.set_label(&format!("{done} of {total}"));
        let part = if total > 0 {
            f64::from(done.min(total)) / f64::from(total)
        } else {
            0.0
        };
        self.pad.set(part, ridges(done, total), wrong.is_some());
    }

    /// The finger is added: says which, then goes back to the lock screen.
    pub fn enrolled(&self, finger: &str, unlocks: bool) {
        self.pad.set(1.0, RIDGES.len(), false);
        self.title.set_label(finger);
        self.line.set_label(if unlocks {
            "Unlocks the screen from now on."
        } else {
            "Added."
        });
        self.count.set_visible(false);
        self.cancel.set_visible(false);
        self.done.set_visible(true);
        let (home, adding) = (self.home.downgrade(), self.adding.downgrade());
        let (turn, this) = (self.turn.clone(), self.turn.get());
        glib::timeout_add_local_once(LINGER, move || {
            if turn.get() == this {
                swap(&home, &adding);
            }
        });
    }

    /// Back to the lock screen.
    pub fn rest(&self) {
        swap(&self.home.downgrade(), &self.adding.downgrade());
    }
}

fn swap(home: &glib::WeakRef<gtk::Box>, adding: &glib::WeakRef<gtk::Box>) {
    if let (Some(home), Some(adding)) = (home.upgrade(), adding.upgrade()) {
        adding.set_visible(false);
        home.set_visible(true);
    }
}

fn label(class: &str, name: &str, text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label.set_widget_name(name);
    label.set_xalign(0.0);
    label.set_halign(gtk::Align::Start);
    label
}

/// How many of the print's ridges are filled after `done` of `total` touches.
pub(super) fn ridges(done: i32, total: i32) -> usize {
    if total <= 0 {
        return 0;
    }
    RIDGES.len() * done.clamp(0, total) as usize / total as usize
}

#[derive(Default)]
struct Drawn {
    /// The part of the ring that is round, and the ridges filled.
    part: f64,
    ridges: usize,
    wrong: bool,
    /// How far the pad is pushed aside, mid-shake.
    aside: f64,
}

/// The round pad with the print on it.
struct Pad {
    area: gtk::DrawingArea,
    drawn: Rc<RefCell<Drawn>>,
    drive: motion::Drive,
}

impl Pad {
    fn new(size: i32) -> Self {
        let drawn: Rc<RefCell<Drawn>> = Rc::default();
        let area = gtk::DrawingArea::builder()
            .content_width(size)
            .content_height(size)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        area.set_draw_func({
            let drawn = drawn.clone();
            move |_, cr, width, height| draw(cr, width.into(), height.into(), &drawn.borrow())
        });
        theme::redraw_on_change(&area);
        Self {
            area,
            drawn,
            drive: motion::Drive::default(),
        }
    }

    /// Moves the ring to `part`, and shakes for a touch that wasn't read. At once when nothing may move.
    fn set(&self, part: f64, ridges: usize, wrong: bool) {
        self.drive.stop();
        let from = self.drawn.borrow().part;
        {
            let mut drawn = self.drawn.borrow_mut();
            drawn.ridges = ridges;
            drawn.wrong = wrong;
            drawn.aside = 0.0;
        }
        if !motion::enabled() || !self.area.is_mapped() {
            self.drawn.borrow_mut().part = part;
            self.area.queue_draw();
            return;
        }
        let (drawn, began) = (self.drawn.clone(), Cell::new(None));
        let area = self.area.downgrade();
        self.drive.start(&self.area, move |now| {
            let first = began.get().unwrap_or(now);
            began.set(Some(first));
            let seconds = (now - first) as f64 / 1e6;
            let moved = (seconds / MOVE).min(1.0);
            {
                let mut drawn = drawn.borrow_mut();
                drawn.part = from + (part - from) * motion::ease(moved);
                drawn.aside = if wrong && seconds < SHAKE {
                    6.0 * (seconds / SHAKE * 2.0 * TAU).sin()
                } else {
                    0.0
                };
            }
            if let Some(area) = area.upgrade() {
                area.queue_draw();
            }
            moved < 1.0
        });
    }
}

fn draw(cr: &cairo::Context, width: f64, height: f64, drawn: &Drawn) {
    let look = theme::look();
    let palette = &look.palette;
    let colour = if drawn.wrong {
        &palette.sys_orange
    } else {
        &palette.accent
    };
    // Room round the disc for its glow and the shake.
    let radius = width.min(height) / 2.0 * 0.86;
    let (x, y) = (width / 2.0 + drawn.aside, height / 2.0);
    let glow = cairo::RadialGradient::new(x, y, radius * 0.8, x, y, radius / 0.86);
    let tint = gtk::gdk::RGBA::parse(theme::now(colour)).unwrap_or(gtk::gdk::RGBA::TRANSPARENT);
    let (red, green, blue) = (
        f64::from(tint.red()),
        f64::from(tint.green()),
        f64::from(tint.blue()),
    );
    glow.add_color_stop_rgba(0.0, red, green, blue, 0.35);
    glow.add_color_stop_rgba(1.0, red, green, blue, 0.0);
    if cr.set_source(&glow).is_ok() {
        cr.arc(x, y, radius / 0.86, 0.0, TAU);
        cr.fill().ok();
    }
    live::disc(cr, x, y, radius, &palette.surface);
    cr.new_path();
    theme::set_source(cr, &palette.text, 0.10);
    cr.set_line_width(4.0);
    cr.arc(x, y, radius - 2.0, 0.0, TAU);
    cr.stroke().ok();
    if drawn.part > 0.0 {
        theme::set_source(cr, colour, 1.0);
        cr.arc(
            x,
            y,
            radius - 2.0,
            -FRAC_PI_2,
            -FRAC_PI_2 + TAU * drawn.part,
        );
        cr.stroke().ok();
    }
    let size = radius * 1.1;
    cr.translate(x - size / 2.0, y - size / 2.0);
    for (index, ridge) in RIDGES.iter().enumerate() {
        if index < drawn.ridges {
            theme::set_source(cr, colour, 1.0);
        } else {
            theme::set_source(cr, &palette.text, 0.18);
        }
        icon::stroke(cr, ridge, size);
    }
}
