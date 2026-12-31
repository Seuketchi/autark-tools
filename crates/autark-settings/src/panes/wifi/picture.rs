//! The top of the Wi-Fi page: the network it's on with its arcs, joining it, off, or the search around the laptop.

use std::cell::Cell;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;

use autark_common::theme;
use gtk::prelude::*;

use super::{ARCS, DOT};
use crate::ui::live;
use crate::{icon, ui};

/// What the picture says, and so what it draws.
pub(super) enum Face {
    Off,
    /// The network being joined.
    Joining(String),
    On {
        name: String,
        details: String,
    },
    /// Looking around, with a couple of the networks found: name and whether it's secured.
    Searching {
        title: &'static str,
        found: Vec<(String, bool)>,
    },
}

/// Where the found networks lie on the picture, from its top left.
const FOUND: [(i32, i32); 2] = [(150, 72), (400, 48)];
/// How far from upright an arc reaches, to each side.
const SPREAD: f64 = 0.93;

#[derive(Clone, Copy)]
enum Drawing {
    Off,
    Joining,
    On,
    Searching,
}

pub(super) fn header(face: Face, power: &gtk::Switch, buttons: &[gtk::Widget]) -> gtk::Overlay {
    let (drawing, height) = match face {
        Face::Off => (Drawing::Off, live::LINE),
        Face::Joining(_) => (Drawing::Joining, live::LINE),
        Face::On { .. } => (Drawing::On, live::LINE),
        Face::Searching { .. } => (Drawing::Searching, live::SCENE),
    };
    let frame = live::picture(height);
    if matches!(drawing, Drawing::Off) {
        frame.add_css_class("off");
    }
    frame.add_overlay(&canvas(drawing));
    match face {
        Face::Off => words(
            &frame,
            (144, 69),
            "Wi-Fi is off",
            Some("Turn it on to see the networks around you."),
        ),
        Face::Joining(name) => words(&frame, (144, 69), &name, Some("Connecting…")),
        Face::On { name, details } => words(&frame, (144, 69), &name, Some(&details)),
        Face::Searching { title, found } => {
            words(&frame, (24, 19), title, None);
            for (index, ((name, secured), (x, y))) in found.iter().zip(FOUND).enumerate() {
                let chip = chip(name, *secured);
                chip.set_margin_start(x);
                chip.set_margin_top(y);
                if index > 0 {
                    chip.add_css_class("faint");
                }
                frame.add_overlay(&chip);
            }
        }
    }
    power.set_halign(gtk::Align::End);
    power.set_valign(gtk::Align::Start);
    power.set_margin_top(20);
    power.set_margin_end(23);
    frame.add_overlay(power);
    if !buttons.is_empty() {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.set_halign(gtk::Align::End);
        line.set_valign(gtk::Align::End);
        line.set_margin_end(30);
        line.set_margin_bottom(19);
        for button in buttons {
            line.append(button);
        }
        frame.add_overlay(&line);
    }
    frame
}

/// The title on the picture, with a line under it.
fn words(frame: &gtk::Overlay, (x, y): (i32, i32), title: &str, line: Option<&str>) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    column.set_halign(gtk::Align::Start);
    column.set_valign(gtk::Align::Start);
    column.set_margin_start(x);
    column.set_margin_top(y);
    for (text, class) in [(Some(title), "picture-title"), (line, "picture-line")] {
        let Some(text) = text else { continue };
        let label = gtk::Label::new(Some(text));
        label.add_css_class(class);
        label.set_xalign(0.0);
        // Clear of the switch.
        label.set_max_width_chars(48);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        column.append(&label);
    }
    frame.add_overlay(&column);
}

/// A network found around: its sign and name.
fn chip(name: &str, secured: bool) -> gtk::Box {
    let chip = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    chip.add_css_class("wifi-found");
    chip.set_halign(gtk::Align::Start);
    chip.set_valign(gtk::Align::Start);
    let sign = gtk::Image::from_icon_name(if secured {
        "changes-prevent-symbolic"
    } else {
        "network-wireless-signal-excellent-symbolic"
    });
    chip.append(&sign);
    let label = gtk::Label::new(Some(name));
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(18);
    chip.append(&label);
    ui::name(&sign, if secured { "Secured" } else { "Open" });
    chip
}

/// The arcs and the disc. It moves while searching and joining.
fn canvas(drawing: Drawing) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_can_target(false);
    let seconds = Rc::new(Cell::new(None::<f64>));
    area.set_draw_func({
        let seconds = seconds.clone();
        move |_, cr, width, _| match drawing {
            Drawing::Searching => search(cr, f64::from(width) / 2.0, seconds.get()),
            _ => station(cr, drawing, seconds.get()),
        }
    });
    theme::redraw_on_change(&area);
    if matches!(drawing, Drawing::Searching | Drawing::Joining) {
        live::animate(&area, move |now| {
            seconds.set(Some(now));
            true
        });
    }
    area
}

/// The arcs above a disc, `radii` from (`x`, `y`), each as strong as its alpha.
fn arcs(cr: &gtk::cairo::Context, x: f64, y: f64, colour: &str, radii: &[(f64, f64)]) {
    cr.set_line_width(2.0);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    for &(radius, alpha) in radii {
        cr.new_path();
        cr.arc(x, y, radius, -FRAC_PI_2 - SPREAD, -FRAC_PI_2 + SPREAD);
        theme::set_source(cr, colour, alpha);
        cr.stroke().ok();
    }
}

/// The Wi-Fi fan, `size` across, centred on (`x`, `y`).
fn fan(cr: &gtk::cairo::Context, x: f64, y: f64, size: f64, colour: &str) {
    cr.save().ok();
    cr.translate(x - size / 2.0, y - size / 2.0);
    live::source(cr, colour);
    for arc in ARCS {
        icon::stroke(cr, arc, size);
    }
    icon::stroke(cr, DOT, size);
    cr.restore().ok();
}

/// A disc with a soft shadow under it.
fn disc(cr: &gtk::cairo::Context, x: f64, y: f64, radius: f64, colour: &str) {
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.05);
    for spread in [4.0, 2.0] {
        cr.new_path();
        cr.arc(x, y + 3.0, radius + spread, 0.0, TAU);
        cr.fill().ok();
    }
    live::disc(cr, x, y, radius, colour);
}

fn station(cr: &gtk::cairo::Context, drawing: Drawing, seconds: Option<f64>) {
    let look = theme::look();
    let palette = &look.palette;
    let (x, y) = (80.0, 98.0);
    let (colour, strength) = match drawing {
        Drawing::Off => (&palette.text, [0.22, 0.16, 0.10]),
        _ => (&palette.sys_blue, [0.9, 0.55, 0.3]),
    };
    arcs(
        cr,
        x,
        y,
        colour,
        &[
            (46.0, strength[0]),
            (60.0, strength[1]),
            (74.0, strength[2]),
        ],
    );
    if matches!(drawing, Drawing::On) {
        disc(cr, x, y, 32.0, &palette.accent);
        fan(cr, x, y, 34.0, &palette.on_accent);
        return;
    }
    // Opaque first: the bubble is see-through, and the arcs end behind it.
    live::disc(cr, x, y, 32.0, &palette.surface);
    disc(cr, x, y, 32.0, &palette.bubble);
    fan(cr, x, y, 34.0, &palette.text);
    if matches!(drawing, Drawing::Joining) {
        let turn = seconds.map_or(0.0, |seconds| seconds / 0.9 * TAU);
        cr.set_line_width(3.0);
        cr.new_path();
        cr.arc(x, y, 34.0, turn - FRAC_PI_2, turn + 0.2);
        theme::set_source(cr, &palette.accent, 1.0);
        cr.stroke().ok();
    }
}

fn search(cr: &gtk::cairo::Context, x: f64, seconds: Option<f64>) {
    let look = theme::look();
    let palette = &look.palette;
    let y = 180.0;
    theme::set_source(cr, &palette.sys_blue, 0.12);
    cr.new_path();
    cr.arc(x, y, 100.0, 0.0, TAU);
    cr.fill().ok();
    // A ripple going out; still, they fade with distance.
    let ripple = |index: f64, strength: f64| {
        seconds.map_or(strength, |seconds| {
            strength * (0.65 + 0.35 * (TAU * (seconds / 1.6 - index / 5.0)).sin())
        })
    };
    arcs(
        cr,
        x,
        y,
        &palette.sys_blue,
        &[
            (56.0, ripple(0.0, 0.7)),
            (94.0, ripple(1.0, 0.7)),
            (133.0, ripple(2.0, 0.55)),
            (166.0, ripple(3.0, 0.25)),
        ],
    );
    disc(cr, x, y, 28.0, &palette.accent);
    live::source(cr, &palette.on_accent);
    cr.set_line_width(2.0);
    cr.rectangle(x - 10.0, y - 9.0, 20.0, 14.0);
    cr.move_to(x - 14.0, y + 9.0);
    cr.line_to(x + 14.0, y + 9.0);
    cr.stroke().ok();
}
