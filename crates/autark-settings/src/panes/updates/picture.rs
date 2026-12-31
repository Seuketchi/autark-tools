//! Software Updates' picture: a ring that says how the updates stand, and the same in words. While a check or an
//! install runs, a short piece runs round the ring: neither says how far it is.

use std::cell::Cell;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;

use autark_common::{motion, theme};
use gtk::cairo;
use gtk::prelude::*;

use super::super::system::{ALERT, TICK};
use crate::icon;
use crate::ui::live;

/// How high the picture is.
const HEIGHT: i32 = 180;
/// The ring's centre in its area, and its radius to the middle of its line.
const CENTRE: (f64, f64) = (129.0, 89.0);
const RADIUS: f64 = 60.0;
/// The share of the ring the running piece covers, and how long it takes to go round.
const PIECE: f64 = 0.28;
const ROUND: f64 = 1.2;
/// How long the tick takes to be drawn.
const DRAWN: f64 = 0.24;

const PACKAGE: &str = "M21 8L12 3 3 8v8l9 5 9-5zM3 8l9 5 9-5M12 13v8M7.5 5.5l9 5";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No check has been run, or what it read has changed since.
    Unchecked,
    Checking,
    /// A check found nothing.
    Fine,
    Waiting(usize),
    Installing(usize),
    Failed(usize),
    Done(usize),
}

impl State {
    fn words(self) -> (String, String) {
        let (title, subtitle) = match self {
            State::Unchecked => ("Not checked yet", "Check shows what would change."),
            State::Checking => ("Checking…", ""),
            State::Fine => ("No updates", "Every package matches its recipe."),
            State::Waiting(1) => ("1 update", "Nothing is installed until you press Install."),
            State::Waiting(count) => {
                return (
                    format!("{count} updates"),
                    "Nothing is installed until you press Install.".to_owned(),
                );
            }
            State::Installing(_) => (
                "Installing…",
                "This can take a long time, and the window may look still.",
            ),
            State::Failed(_) => (
                "The updates weren't installed",
                "Press Install to try again.",
            ),
            State::Done(1) => ("Done.", "1 package is new."),
            State::Done(count) => {
                return ("Done.".to_owned(), format!("{count} packages are new."));
            }
        };
        (title.to_owned(), subtitle.to_owned())
    }

    fn runs(self) -> bool {
        matches!(self, State::Checking | State::Installing(_))
    }
}

pub struct Picture {
    pub frame: gtk::Overlay,
    state: Rc<Cell<State>>,
    ring: gtk::DrawingArea,
    number: gtk::Label,
    title: gtk::Label,
    subtitle: gtk::Label,
    drive: motion::Drive,
    /// Seconds since the ring last began to move.
    since: Rc<Cell<f64>>,
}

impl Picture {
    pub fn new() -> Rc<Picture> {
        let state = Rc::new(Cell::new(State::Unchecked));
        let since = Rc::new(Cell::new(f64::MAX));
        let ring = gtk::DrawingArea::builder()
            .content_width(222)
            .content_height(HEIGHT - 2)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        ring.set_draw_func({
            let (state, since) = (state.clone(), since.clone());
            move |_, cr, _, _| draw(cr, state.get(), since.get())
        });
        theme::redraw_on_change(&ring);
        let number = gtk::Label::new(None);
        number.add_css_class("updates-number");
        number.set_halign(gtk::Align::Start);
        number.set_valign(gtk::Align::Start);
        number.set_size_request(80, 40);
        number.set_margin_start(CENTRE.0 as i32 - 40);
        number.set_margin_top(CENTRE.1 as i32 - 20);
        let middle = gtk::Overlay::new();
        middle.set_child(Some(&ring));
        middle.add_overlay(&number);

        let words = gtk::Box::new(gtk::Orientation::Vertical, 8);
        words.add_css_class("updates-words");
        words.set_valign(gtk::Align::Center);
        words.set_halign(gtk::Align::Start);
        words.set_hexpand(true);
        words.set_margin_end(16);
        let say = |name: &str, class: &str| {
            let label = gtk::Label::new(None);
            label.set_widget_name(name);
            label.add_css_class(class);
            label.set_xalign(0.0);
            label.set_wrap(true);
            words.append(&label);
            label
        };
        let title = say("updates:title", "updates-title");
        let subtitle = say("updates:subtitle", "updates-subtitle");

        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        line.append(&middle);
        line.append(&words);
        let frame = live::picture(HEIGHT);
        frame.add_overlay(&line);

        let picture = Rc::new(Picture {
            frame,
            state,
            ring,
            number,
            title,
            subtitle,
            drive: motion::Drive::default(),
            since,
        });
        let weak = Rc::downgrade(&picture);
        picture.ring.connect_map(move |_| {
            if let Some(picture) = weak.upgrade()
                && picture.state.get().runs()
            {
                picture.turn();
            }
        });
        let drive = picture.drive.clone();
        picture.ring.connect_unmap(move |_| drive.stop());
        picture
    }

    pub fn state(&self) -> State {
        self.state.get()
    }

    pub fn show(&self, state: State) {
        self.state.set(state);
        let (title, subtitle) = state.words();
        self.title.set_label(&title);
        self.subtitle.set_label(&subtitle);
        self.subtitle.set_visible(!subtitle.is_empty());
        match state {
            State::Waiting(count) | State::Installing(count) => {
                self.number.set_label(&count.to_string());
                self.number.set_visible(true);
            }
            _ => self.number.set_visible(false),
        }
        self.drive.stop();
        self.since.set(f64::MAX);
        if state.runs() || matches!(state, State::Done(_)) {
            self.turn();
        }
        self.ring.queue_draw();
    }

    /// Moves the ring on each frame, while it is shown and motion is on: a running piece until the state changes, a
    /// tick until it is drawn.
    fn turn(&self) {
        self.drive.stop();
        if !motion::enabled() || !self.ring.is_mapped() {
            return;
        }
        let (state, since, ring) = (
            self.state.clone(),
            self.since.clone(),
            self.ring.downgrade(),
        );
        let began = Cell::new(None);
        since.set(0.0);
        self.drive.start(&self.ring, move |now| {
            let first = began.get().unwrap_or(now);
            began.set(Some(first));
            since.set((now - first) as f64 / 1e6);
            if let Some(ring) = ring.upgrade() {
                ring.queue_draw();
            }
            motion::enabled() && (state.get().runs() || since.get() < DRAWN)
        });
    }
}

fn draw(cr: &cairo::Context, state: State, since: f64) {
    let look = theme::look();
    let (x, y) = CENTRE;
    let (colour, lit) = match state {
        State::Failed(_) => (&look.palette.heat, &look.palette.heat),
        _ => (&look.palette.accent, &look.palette.glow),
    };
    // The light behind the ring.
    let light = gtk::gdk::RGBA::parse(theme::now(lit)).unwrap_or(gtk::gdk::RGBA::TRANSPARENT);
    let glow = cairo::RadialGradient::new(x, y, RADIUS - 8.0, x, y, RADIUS + 44.0);
    let (red, green, blue) = (
        light.red().into(),
        light.green().into(),
        light.blue().into(),
    );
    glow.add_color_stop_rgba(0.0, red, green, blue, 0.28);
    glow.add_color_stop_rgba(1.0, red, green, blue, 0.0);
    let _ = cr.set_source(&glow);
    cr.arc(x, y, RADIUS + 44.0, 0.0, TAU);
    let _ = cr.fill();
    live::disc(cr, x, y, RADIUS, &look.palette.surface);
    cr.set_line_width(8.0);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.new_path();
    cr.arc(x, y, RADIUS, 0.0, TAU);
    live::source(cr, &look.palette.track);
    let _ = cr.stroke();
    // From where to where the ring is coloured, in turns from the top.
    let coloured = match state {
        State::Fine | State::Done(_) => Some((0.0, 1.0)),
        State::Checking | State::Installing(_) => {
            let from = if since == f64::MAX {
                0.1
            } else {
                (since / ROUND).fract()
            };
            Some((from, from + PIECE))
        }
        State::Failed(_) => Some((0.0, PIECE)),
        State::Unchecked | State::Waiting(_) => None,
    };
    if let Some((from, to)) = coloured {
        cr.new_path();
        cr.arc(x, y, RADIUS, from * TAU - FRAC_PI_2, to * TAU - FRAC_PI_2);
        live::source(cr, colour);
        let _ = cr.stroke();
    }
    let sign = match state {
        State::Fine | State::Done(_) => TICK,
        State::Failed(_) => ALERT,
        State::Unchecked | State::Checking => PACKAGE,
        State::Waiting(_) | State::Installing(_) => return,
    };
    let size = 36.0;
    let _ = cr.save();
    cr.translate(x - size / 2.0, y - size / 2.0);
    live::source(cr, colour);
    if sign == TICK && since < DRAWN {
        // The tick is 22.7 of the sign's 24 units long.
        let length = 22.7 * size / 24.0;
        cr.set_dash(&[length * motion::ease(since / DRAWN), length], 0.0);
    }
    icon::stroke(cr, sign, size);
    let _ = cr.restore();
}
