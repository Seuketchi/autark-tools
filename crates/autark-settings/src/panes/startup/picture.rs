//! The line on Startup apps: you, then a stop for each app. One that is switched on stands above its filled stop.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::{motion, theme};
use gtk::prelude::*;

use super::super::users;
use super::App;
use crate::ui::{self, live};

/// How many stops there is room for; with more apps the last one counts the rest.
const STOPS: usize = 4;
/// Your column: the round sign's middle is 75 from the picture's left, and the line leaves it for the stops.
const YOU: i32 = 146;
/// The line's height in the picture.
const LINE_AT: i32 = 93;
/// An app that is on stands this far below the top; one that is off sinks `SINK` further.
const CARD_TOP: i32 = 28;
const SINK: f64 = 6.0;
/// The seconds an app takes to pop up, the wait after the one before, and the seconds one takes to sink.
const RISE: f64 = 0.22;
const STAGGER: f64 = 0.14;
const FALL: f64 = 0.16;

pub struct Picture {
    pub frame: gtk::Overlay,
    line: gtk::Box,
    stops: Rc<RefCell<Vec<Stop>>>,
}

#[derive(Clone)]
struct Stop {
    app: String,
    on: bool,
    /// 0 for an app that waits below its empty stop, 1 for one that stands above its filled one.
    up: Rc<Cell<f64>>,
    card: gtk::Box,
    dot: gtk::DrawingArea,
    word: gtk::Label,
    drive: motion::Drive,
}

impl Picture {
    pub fn new(initials: &str) -> Self {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        line.set_homogeneous(true);
        line.set_hexpand(true);
        line.set_margin_end(42);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.append(&you(initials));
        row.append(&line);
        let frame = live::picture(live::LINE);
        frame.add_overlay(&row);
        let stops = Rc::new(RefCell::new(Vec::<Stop>::new()));
        // Each app that is on pops up in turn when the page is shown.
        live::animate(&frame, {
            let stops = stops.clone();
            move |at| {
                let mut before = 0.0;
                let mut more = false;
                for stop in stops.borrow().iter().filter(|stop| stop.on) {
                    let t = (at - before * STAGGER) / RISE;
                    stop.place(spring(t));
                    more |= t < 1.0;
                    before += 1.0;
                }
                more
            }
        });
        Picture { frame, line, stops }
    }

    /// Draws the line with these apps on it, each where it stands.
    pub fn show(&self, apps: &[App]) {
        ui::clear(&self.line);
        let count = apps.len();
        let shown = if count > STOPS { STOPS - 1 } else { count };
        let columns = shown + usize::from(count > shown);
        let mut stops = Vec::new();
        for (at, app) in apps.iter().take(shown).enumerate() {
            let image = super::icon(app.info.as_ref(), 32);
            let stop = Stop::new(&app.id, &app.name, &image, app.on, at + 1 == columns);
            self.line.append(&stop.column());
            stops.push(stop);
        }
        if count > shown {
            let more = gtk::Label::new(Some(&format!("+{}", count - shown)));
            let stop = Stop::new("", "more", &more, false, true);
            self.line.append(&stop.column());
        }
        for at in columns..STOPS {
            // With nothing on it, the line still sets out from you.
            if at == 0 {
                self.line.append(&stub());
            } else {
                self.line
                    .append(&gtk::Box::new(gtk::Orientation::Vertical, 0));
            }
        }
        self.stops.replace(stops);
    }

    /// Switches `app`'s stop: it pops up, or sinks and fades.
    pub fn turn(&self, app: &str, on: bool) {
        let mut stops = self.stops.borrow_mut();
        let Some(stop) = stops.iter_mut().find(|stop| stop.app == app) else {
            return;
        };
        stop.on = on;
        stop.say();
        let (from, to) = (stop.up.get(), f64::from(u8::from(on)));
        if !motion::enabled() || !stop.card.is_mapped() {
            stop.drive.stop();
            stop.place(to);
            return;
        }
        let moving = stop.clone();
        let mut began = None;
        stop.drive.start(&stop.card, move |now| {
            let t = (now - *began.get_or_insert(now)) as f64 / 1e6;
            let t = t / if moving.on { RISE } else { FALL };
            let gone = if moving.on {
                spring(t)
            } else {
                motion::ease(t)
            };
            moving.place(from + (to - from) * gone);
            t < 1.0 && motion::enabled()
        });
    }

    /// Pops up an app that was just added.
    pub fn pop(&self, app: &str) {
        if let Some(stop) = self.stops.borrow().iter().find(|stop| stop.app == app) {
            stop.place(0.0);
        }
        self.turn(app, true);
    }
}

impl Stop {
    fn new(app: &str, name: &str, sign: &impl IsA<gtk::Widget>, on: bool, last: bool) -> Self {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("startup-card");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Start);
        // Room round it, not an expanding child: that would stretch the column and drop the line.
        for side in [gtk::Widget::set_margin_top, gtk::Widget::set_margin_bottom] {
            side(sign.upcast_ref(), 10);
        }
        sign.set_halign(gtk::Align::Center);
        card.append(sign);
        let up = Rc::new(Cell::new(f64::from(u8::from(on))));
        let dot = drawing(-1, 14);
        dot.set_hexpand(true);
        dot.set_draw_func({
            let up = up.clone();
            move |_, cr, width, height| {
                let look = theme::look();
                let (middle, y) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
                // The last stop's line runs a little past it and ends.
                let end = if last {
                    f64::from(width).min(middle + 50.0)
                } else {
                    f64::from(width)
                };
                stroke_line(cr, end, y);
                let filled = up.get() >= 0.5;
                let colour = if filled {
                    &look.palette.accent
                } else {
                    &look.palette.knob
                };
                live::disc(cr, middle, y, 5.0, colour);
                cr.arc(middle, y, 4.0, 0.0, std::f64::consts::TAU);
                live::source(cr, &look.palette.accent);
                cr.set_line_width(2.0);
                let _ = cr.stroke();
            }
        });
        let word = word(name);
        word.set_margin_top(6);
        let stop = Stop {
            app: app.to_owned(),
            on,
            up,
            card,
            dot,
            word,
            drive: motion::Drive::default(),
        };
        stop.say();
        stop.place(stop.up.get());
        stop
    }

    /// The app's card, the line with its stop, and its name.
    fn column(&self) -> gtk::Box {
        let room = gtk::Box::new(gtk::Orientation::Vertical, 0);
        room.set_size_request(-1, LINE_AT - 7);
        room.append(&self.card);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.set_widget_name(&format!("startup:column:{}", self.app));
        column.append(&room);
        column.append(&self.dot);
        column.append(&self.word);
        column
    }

    /// Says by its name and its classes whether it is on.
    fn say(&self) {
        let name = format!("startup:stop:{}", self.app);
        self.card.set_widget_name(&name);
        for widget in [
            self.card.upcast_ref::<gtk::Widget>(),
            self.word.upcast_ref(),
        ] {
            if self.on {
                widget.remove_css_class("off");
            } else {
                widget.add_css_class("off");
            }
        }
    }

    /// Stands it `up` of the way from waiting to standing.
    fn place(&self, up: f64) {
        self.up.set(up);
        self.card
            .set_margin_top(CARD_TOP + (SINK * (1.0 - up)).round().max(0.0) as i32);
        self.card.set_opacity((0.4 + 0.6 * up).clamp(0.0, 1.0));
        self.dot.queue_draw();
    }
}

/// Past the end a little and back, over 0 to 1.
fn spring(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    1.0 + 2.2 * t * t * t + 1.2 * t * t
}

/// You: your round sign on the line's start, and what you do.
fn you(initials: &str) -> gtk::Fixed {
    let you = gtk::Fixed::new();
    you.set_size_request(YOU, live::LINE - 2);
    // Its words fill their own box; the room that is left is the stops'.
    you.set_hexpand(false);
    let line = drawing(YOU - 107, 14);
    line.set_draw_func(|_, cr, width, height| {
        stroke_line(cr, width.into(), f64::from(height) / 2.0);
    });
    you.put(&line, 107.0, f64::from(LINE_AT - 7));
    you.put(
        &users::avatar(initials, "me", "start"),
        43.0,
        f64::from(LINE_AT - 32),
    );
    let said = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    said.set_size_request(130, -1);
    let label = word("You log in");
    label.set_hexpand(true);
    said.append(&label);
    you.put(&said, 10.0, 130.0);
    you
}

/// The line when no app is on it.
fn stub() -> gtk::DrawingArea {
    let area = drawing(-1, 14);
    area.set_hexpand(true);
    area.set_valign(gtk::Align::Start);
    area.set_margin_top(LINE_AT - 7);
    area.set_draw_func(|_, cr, width, height| {
        stroke_line(cr, f64::from(width).min(51.0), f64::from(height) / 2.0);
    });
    area
}

fn stroke_line(cr: &gtk::cairo::Context, end: f64, y: f64) {
    cr.move_to(0.0, y);
    cr.line_to(end, y);
    live::source(cr, &theme::look().palette.accent);
    cr.set_line_width(2.0);
    let _ = cr.stroke();
}

/// Small words on the picture, on a bubble so they read over any wallpaper.
fn word(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("startup-word");
    label.set_halign(gtk::Align::Center);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(12);
    label
}

/// A drawing that a screen reader passes by: the rows say the same.
fn drawing(width: i32, height: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(width.max(0))
        .content_height(height)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area
}
