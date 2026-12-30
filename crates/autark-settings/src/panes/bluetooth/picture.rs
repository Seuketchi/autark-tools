//! The top of the Bluetooth page: the connected devices as cards, the radar of a search, a pairing, or off.

use std::cell::Cell;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;

use autark_common::theme;
use gtk::prelude::*;

use crate::ui::live;
use crate::{icon, ui};

/// How wide the design's picture is, which what lies on it is placed by.
const WIDE: i32 = 620;
/// How high the picture opens while searching or pairing.
const OPEN: i32 = 320;
/// How many devices the radar holds; more are listed below it.
pub(super) const HELD: usize = 4;
/// The radar's middle, down from the picture's top.
const MIDDLE: f64 = 164.0;
const LAPTOP: &str = "M4 5h16v11H4zM2 19h20";
const SIGN: &str = "M7 7l10 10l-5 4V3l5 4L7 17";

/// A device found by the search.
pub(super) struct Found {
    pub glyph: &'static str,
    pub name: String,
    pub ring: u8,
}

/// The two ends of a pairing.
pub(super) struct Ends<'a> {
    pub ours: &'a str,
    pub theirs: &'a str,
    pub glyph: &'static str,
}

/// Where the `slot`th device lies, from the picture's top left: as far out as its ring, left and right in turns.
fn place(slot: usize, ring: u8) -> (f64, f64) {
    let radius: f64 = match ring {
        0 => 112.0,
        1 => 150.0,
        _ => 196.0,
    };
    let (side, y) = [(1.0, 128.0), (-1.0, 166.0), (1.0, 214.0), (-1.0, 88.0)][slot % HELD];
    let x = (radius * radius - (y - MIDDLE) * (y - MIDDLE)).sqrt();
    (f64::from(WIDE) / 2.0 + side * x, y)
}

/// A frame of this page's, with the switch at its top right.
fn frame(height: i32, power: Option<&gtk::Switch>) -> gtk::Overlay {
    let frame = live::picture(height);
    if let Some(power) = power {
        power.set_halign(gtk::Align::End);
        power.set_valign(gtk::Align::Start);
        power.set_margin_top(20);
        power.set_margin_end(23);
        frame.add_overlay(power);
    }
    frame
}

/// Lays `widget` across the middle of the picture, `top` down.
fn at(frame: &gtk::Overlay, widget: &impl IsA<gtk::Widget>, top: i32) {
    widget.set_halign(gtk::Align::Center);
    widget.set_valign(gtk::Align::Start);
    widget.set_margin_top(top);
    frame.add_overlay(widget);
}

fn words(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label.set_wrap(true);
    label.set_justify(gtk::Justification::Center);
    label.set_max_width_chars(70);
    label
}

fn line(buttons: &[gtk::Button]) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    for button in buttons {
        line.append(button);
    }
    line
}

pub(super) fn off(turn_on: &gtk::Button) -> gtk::Overlay {
    let frame = frame(live::SCENE, None);
    frame.add_css_class("off");
    quiet(
        &frame,
        false,
        "Bluetooth is off",
        "Turn it on to use your headphones, mouse or keyboard.",
        turn_on,
    );
    frame
}

pub(super) fn nothing(power: &gtk::Switch, again: &gtk::Button) -> gtk::Overlay {
    let frame = frame(live::SCENE, Some(power));
    quiet(
        &frame,
        true,
        "Nothing else nearby",
        "Put a device in pairing mode to see it here.",
        again,
    );
    frame
}

/// A sign in its rings over two lines and a button.
fn quiet(frame: &gtk::Overlay, on: bool, title: &str, text: &str, button: &gtk::Button) {
    let area = gtk::DrawingArea::new();
    area.set_can_target(false);
    area.set_draw_func(move |_, cr, width, _| {
        let look = theme::look();
        let palette = &look.palette;
        let (x, y) = (f64::from(width) / 2.0, 62.0);
        let (colour, strength) = if on {
            (&palette.sys_blue, [0.7, 0.45, 0.22])
        } else {
            (&palette.text, [0.3, 0.2, 0.12])
        };
        cr.set_line_width(1.5);
        for (radius, alpha) in [36.0, 46.0, 56.0].into_iter().zip(strength) {
            cr.new_path();
            cr.arc(x, y, radius, 0.0, TAU);
            theme::set_source(cr, colour, alpha);
            cr.stroke().ok();
        }
        if on {
            disc(cr, x, y, 28.0, &palette.accent);
            sign(cr, (x, y), 28.0, LAPTOP, &palette.on_accent);
        } else {
            disc(cr, x, y, 28.0, &palette.surface);
            sign(cr, (x, y), 28.0, SIGN, &palette.text);
        }
    });
    theme::redraw_on_change(&area);
    frame.add_overlay(&area);
    at(frame, &words(title, "picture-title"), 122);
    at(frame, &words(text, "picture-line"), 151);
    at(frame, button, 176);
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

/// A glyph, `size` across, centred on `at`.
fn sign(cr: &gtk::cairo::Context, at: (f64, f64), size: f64, glyph: &str, colour: &str) {
    cr.save().ok();
    cr.translate(at.0 - size / 2.0, at.1 - size / 2.0);
    live::source(cr, colour);
    icon::stroke(cr, glyph, size);
    cr.restore().ok();
}

/// A canvas that moves while shown; `draw` is told the width and the seconds since it started.
fn moving(draw: impl Fn(&gtk::cairo::Context, f64, Option<f64>) + 'static) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_can_target(false);
    let seconds = Rc::new(Cell::new(None::<f64>));
    area.set_draw_func({
        let seconds = seconds.clone();
        move |_, cr, width, _| draw(cr, f64::from(width), seconds.get())
    });
    theme::redraw_on_change(&area);
    live::animate(&area, move |now| {
        seconds.set(Some(now));
        true
    });
    area
}

/// The radar with what it has found, each a button to pair it, in the order given.
pub(super) fn searching(power: &gtk::Switch, found: &[Found]) -> (gtk::Overlay, Vec<gtk::Button>) {
    let frame = frame(OPEN, Some(power));
    frame.add_overlay(&moving(radar));
    let title = words("Searching…", "picture-title");
    title.set_halign(gtk::Align::Start);
    title.set_valign(gtk::Align::Start);
    title.set_margin_start(24);
    title.set_margin_top(19);
    frame.add_overlay(&title);
    let field = gtk::Fixed::new();
    field.set_size_request(WIDE, OPEN);
    field.set_halign(gtk::Align::Center);
    field.set_valign(gtk::Align::Start);
    let buttons = found
        .iter()
        .take(HELD)
        .enumerate()
        .map(|(slot, found)| {
            let button = bubble(found);
            let (x, y) = place(slot, found.ring);
            field.put(&button, x - 70.0, y - 24.0);
            button
        })
        .collect();
    frame.add_overlay(&field);
    (frame, buttons)
}

fn radar(cr: &gtk::cairo::Context, width: f64, seconds: Option<f64>) {
    let look = theme::look();
    let palette = &look.palette;
    let x = width / 2.0;
    for (radius, alpha) in [(58.0, 0.16), (100.0, 0.12)] {
        theme::set_source(cr, &palette.sys_blue, alpha);
        cr.new_path();
        cr.arc(x, MIDDLE, radius, 0.0, TAU);
        cr.fill().ok();
    }
    cr.set_line_width(1.5);
    for (index, (radius, alpha)) in [(58.0, 0.7), (100.0, 0.5), (146.0, 0.4), (196.0, 0.3)]
        .into_iter()
        .enumerate()
    {
        // A ripple going out; still, they fade with distance.
        let alpha = seconds.map_or(alpha, |seconds| {
            alpha * (0.65 + 0.35 * (TAU * (seconds / 1.6 - index as f64 / 5.0)).sin())
        });
        theme::set_source(cr, &palette.sys_blue, alpha);
        cr.new_path();
        cr.arc(x, MIDDLE, radius, 0.0, TAU);
        cr.stroke().ok();
    }
    disc(cr, x, MIDDLE, 32.0, &palette.accent);
    sign(cr, (x, MIDDLE), 30.0, LAPTOP, &palette.on_accent);
}

/// A device on the radar: its sign on a disc, and its name.
fn bubble(found: &Found) -> gtk::Button {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let glyph = found.glyph;
    let area = gtk::DrawingArea::builder()
        .content_width(48)
        .content_height(48)
        .halign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |_, cr, _, _| {
        live::bubble(cr, 24.0, 24.0, 24.0);
        sign(cr, (24.0, 24.0), 22.0, glyph, &theme::look().palette.text);
    });
    theme::redraw_on_change(&area);
    column.append(&area);
    let name = gtk::Label::new(Some(&found.name));
    name.add_css_class("bt-pill");
    name.set_halign(gtk::Align::Center);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_max_width_chars(18);
    column.append(&name);
    let button = gtk::Button::new();
    button.add_css_class("bt-found");
    button.set_size_request(140, -1);
    button.set_child(Some(&column));
    ui::name(&button, &format!("Pair {}", found.name));
    button
}

/// The laptop and the device, joined by dots, or parted by a cross.
fn duo(frame: &gtk::Overlay, ends: &Ends, failed: bool) {
    let glyph = ends.glyph;
    let draw = move |cr: &gtk::cairo::Context, width: f64, seconds: Option<f64>| {
        let look = theme::look();
        let palette = &look.palette;
        let (middle, y) = (width / 2.0, 78.0);
        let (ours, theirs) = (middle - 120.0, middle + 120.0);
        let halo = if failed {
            (&palette.danger, 0.12)
        } else {
            (&palette.sys_blue, 0.2)
        };
        for (x, (colour, alpha)) in [(ours, (&palette.sys_blue, 0.12)), (theirs, halo)] {
            theme::set_source(cr, colour, alpha);
            cr.new_path();
            cr.arc(x, y, 52.0, 0.0, TAU);
            cr.fill().ok();
        }
        // The dots run from the laptop to the device.
        let step = seconds.map_or(0, |seconds| (seconds / 0.3) as i32);
        for index in 0..9 {
            let x = middle - 72.0 + 18.0 * f64::from(index);
            if failed {
                if (3..6).contains(&index) {
                    continue;
                }
                theme::set_source(cr, &palette.text, 0.35);
            } else {
                let alpha = [0.3, 0.6, 1.0][(index - step).rem_euclid(3) as usize];
                theme::set_source(cr, &palette.sys_blue, alpha);
            }
            cr.new_path();
            cr.arc(x, y, 2.5, 0.0, TAU);
            cr.fill().ok();
        }
        disc(cr, ours, y, 32.0, &palette.accent);
        sign(cr, (ours, y), 30.0, LAPTOP, &palette.on_accent);
        disc(cr, theirs, y, 32.0, &palette.surface);
        sign(cr, (theirs, y), 28.0, glyph, &palette.text);
        if failed {
            theme::set_source(cr, &palette.danger, 1.0);
            cr.set_line_width(2.0);
            cr.new_path();
            cr.arc(theirs, y, 31.0, -FRAC_PI_2, TAU - FRAC_PI_2);
            cr.stroke().ok();
            disc(cr, middle, y, 14.0, &palette.danger);
            sign(cr, (middle, y), 18.0, "M7 7l10 10M17 7L7 17", "#FFFFFF");
        }
    };
    frame.add_overlay(&moving(draw));
    let names = gtk::Fixed::new();
    names.set_size_request(WIDE, -1);
    names.set_halign(gtk::Align::Center);
    names.set_valign(gtk::Align::Start);
    names.set_can_target(false);
    for (text, x) in [(ends.ours, -120.0), (ends.theirs, 120.0)] {
        let label = words(text, "bt-end");
        label.set_wrap(false);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_size_request(160, -1);
        names.put(&label, f64::from(WIDE) / 2.0 + x - 80.0, 117.0);
    }
    frame.add_overlay(&names);
}

/// A pairing under way: the code to compare or type, what to do, and the buttons.
pub(super) fn pairing(
    ends: &Ends,
    code: Option<&str>,
    note: &str,
    buttons: &[gtk::Button],
) -> gtk::Overlay {
    let frame = frame(OPEN, None);
    duo(&frame, ends, false);
    if let Some(code) = code {
        let digits = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for (index, digit) in code.chars().enumerate() {
            let label = gtk::Label::new(Some(&digit.to_string()));
            label.add_css_class("bt-digit");
            label.set_size_request(40, 48);
            // Read in threes.
            if code.len() == 6 && index == 3 {
                label.set_margin_start(14);
            }
            digits.append(&label);
        }
        at(&frame, &digits, 148);
    }
    at(&frame, &words(note, "picture-line"), 212);
    at(&frame, &line(buttons), 258);
    frame
}

pub(super) fn failed(
    ends: &Ends,
    title: &str,
    reason: &str,
    buttons: &[gtk::Button],
) -> gtk::Overlay {
    let frame = frame(OPEN, None);
    duo(&frame, ends, true);
    at(&frame, &words(title, "picture-title"), 158);
    at(&frame, &words(reason, "picture-line"), 188);
    at(&frame, &line(buttons), 258);
    frame
}

/// The connected devices, two to a row, under the line that says what this laptop is called.
pub(super) fn connected(power: &gtk::Switch, text: &str, cards: &[gtk::Box]) -> gtk::Overlay {
    let rows = i32::try_from(cards.len().div_ceil(2)).unwrap_or(1);
    let frame = frame(live::SCENE.max(72 + rows * 148), Some(power));
    let label = words(text, "picture-line");
    label.set_halign(gtk::Align::Start);
    label.set_valign(gtk::Align::Start);
    label.set_margin_start(24);
    label.set_margin_top(23);
    label.set_max_width_chars(60);
    frame.add_overlay(&label);
    let grid = gtk::Grid::new();
    grid.set_column_spacing(16);
    grid.set_row_spacing(16);
    grid.set_halign(gtk::Align::Start);
    grid.set_valign(gtk::Align::Start);
    grid.set_margin_start(23);
    grid.set_margin_top(67);
    for (index, card) in (0..).zip(cards) {
        grid.attach(card, index % 2, index / 2, 1, 1);
    }
    frame.add_overlay(&grid);
    frame
}

/// A connected device: its battery around its sign, its name, and what can be done.
pub(super) fn card(
    glyph: &'static str,
    name: &str,
    status: &str,
    battery: Option<u8>,
    buttons: &[gtk::Widget],
) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 14);
    card.add_css_class("bt-card");
    card.set_size_request(278, 132);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    top.append(&ring(glyph, battery));
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
    texts.set_valign(gtk::Align::Center);
    let label = gtk::Label::new(Some(name));
    label.add_css_class("bt-card-name");
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(20);
    texts.append(&label);
    let note = ui::note(status);
    note.set_xalign(0.0);
    texts.append(&note);
    top.append(&texts);
    card.append(&top);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    for button in buttons {
        actions.append(button);
    }
    card.append(&actions);
    card
}

fn ring(glyph: &'static str, battery: Option<u8>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(56)
        .content_height(56)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |_, cr, _, _| {
        let look = theme::look();
        let palette = &look.palette;
        cr.set_line_width(4.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        theme::set_source(cr, &palette.text, 0.14);
        cr.new_path();
        cr.arc(28.0, 28.0, 25.0, 0.0, TAU);
        cr.stroke().ok();
        if let Some(battery) = battery {
            let turn = TAU * f64::from(battery.min(100)) / 100.0;
            theme::set_source(cr, &palette.accent, 1.0);
            cr.new_path();
            cr.arc(28.0, 28.0, 25.0, -FRAC_PI_2, turn - FRAC_PI_2);
            cr.stroke().ok();
        }
        sign(cr, (28.0, 28.0), 22.0, glyph, &palette.text);
    });
    theme::redraw_on_change(&area);
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_farther_ring_lies_farther_out_and_no_two_places_meet() {
        let out = |(x, y): (f64, f64)| (x - 310.0).hypot(y - MIDDLE);
        for slot in 0..HELD {
            assert!(out(place(slot, 0)) < out(place(slot, 1)));
            assert!(out(place(slot, 1)) < out(place(slot, 2)));
        }
        // A bubble and its name take 48 by 74 px.
        for rings in 0..81_u32 {
            let places: Vec<_> = (0..HELD)
                .map(|slot| place(slot, (rings / 3_u32.pow(slot as u32) % 3) as u8))
                .collect();
            for (index, a) in places.iter().enumerate() {
                for b in &places[index + 1..] {
                    assert!(
                        (a.0 - b.0).abs() >= 48.0 || (a.1 - b.1).abs() >= 74.0,
                        "{places:?}"
                    );
                }
            }
        }
    }
}
