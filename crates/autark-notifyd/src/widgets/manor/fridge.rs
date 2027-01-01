//! The fridge: whether it runs, what it takes a day and what to use up.

use std::f64::consts::FRAC_PI_2;

use autark_manor::model::{Fridge, Summary};
use gtk::prelude::*;

use super::{Content, cut, label};
use crate::widgets::clock::{drawing, ink};
use crate::widgets::grid::Size;

/// What the wall says of the fridge now: whether it runs, and what it takes in a day.
fn said(fridge: &Fridge) -> (Option<&'static str>, Option<String>) {
    let running = fridge
        .running
        .map(|running| if running { "Running" } else { "Idle" });
    let daily = fridge.kwh_day.map(|kwh| format!("{kwh:.1} kWh a day"));
    (running, daily)
}

/// The fridge with its two doors shut, `wide` by `high`.
fn shut(wide: i32, high: i32) -> gtk::DrawingArea {
    let area = drawing(|area, cr, width, height| {
        cr.scale(width / 48.0, height / 96.0);
        cr.new_sub_path();
        for (x, y, turn) in [
            (40.0, 8.0, 3),
            (40.0, 84.0, 0),
            (8.0, 84.0, 1),
            (8.0, 8.0, 2),
        ] {
            let from = FRAC_PI_2 * f64::from(turn);
            cr.arc(x, y, 7.0, from, from + FRAC_PI_2);
        }
        cr.close_path();
        ink(area, cr, "card", 1.0);
        let _ = cr.fill_preserve();
        ink(area, cr, "text2", 1.0);
        cr.set_line_width(1.5);
        // The body, and the line between the two doors.
        cr.move_to(1.0, 32.0);
        cr.line_to(47.0, 32.0);
        let _ = cr.stroke();
        // The handles, then the feet.
        for (wide, from, to) in [
            (2.5, (9.0, 14.0), (9.0, 23.0)),
            (2.5, (9.0, 41.0), (9.0, 57.0)),
            (2.0, (10.0, 94.0), (16.0, 94.0)),
            (2.0, (32.0, 94.0), (38.0, 94.0)),
        ] {
            cr.set_line_width(wide);
            cr.move_to(from.0, from.1);
            cr.line_to(to.0, to.1);
            let _ = cr.stroke();
        }
    });
    area.set_content_width(wide);
    area.set_content_height(high);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area
}

/// A smaller one, for a card that rests or knows nothing.
pub(super) fn blank() -> gtk::DrawingArea {
    let fridge = shut(38, 76);
    fridge.set_halign(gtk::Align::Start);
    fridge
}

/// The fridge in its corner of the kitchen.
fn kitchen(height: i32) -> gtk::Box {
    let kitchen = gtk::Box::new(gtk::Orientation::Vertical, 0);
    kitchen.add_css_class("manor-cool");
    kitchen.set_size_request(136, height);
    kitchen.set_hexpand(false);
    // Or the fridge inside makes it take the large card's whole height.
    kitchen.set_vexpand(false);
    kitchen.set_valign(gtk::Align::Center);
    let fridge = shut(48, 96);
    fridge.set_vexpand(true);
    kitchen.append(&fridge);
    kitchen
}

/// `aged`: the card also says how old this is, and a small one has no room for that and the fridge.
pub(super) fn fridge(summary: &Summary, size: Size, aged: bool) -> Content {
    // The wall has no use-by dates yet, so with nothing of the fridge as it is there is nothing to say.
    let Some((fridge, (running, daily))) = summary
        .fridge
        .as_ref()
        .map(|fridge| (fridge, said(fridge)))
        .filter(|(_, said)| *said != (None, None))
    else {
        return Content::empty("No dates yet");
    };
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_valign(gtk::Align::Center);
    words.set_hexpand(true);
    if let Some(running) = running {
        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        dot.add_css_class("manor-dot");
        if fridge.running == Some(false) {
            dot.add_css_class("idle");
        }
        dot.set_valign(gtk::Align::Center);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&dot);
        row.append(&label(running, "manor-strong"));
        words.append(&row);
    }
    if let Some(daily) = daily {
        // A small card has little room beside the fridge.
        words.append(&cut(&daily, "manor-detail"));
    }
    let small = size == Size::Small;
    let dates = label(
        "No dates yet",
        if small { "manor-detail" } else { "manor-said" },
    );
    dates.set_margin_top(if small { 8 } else { 12 });
    words.append(&dates);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, if small { 8 } else { 16 });
    if small {
        row.set_vexpand(true);
        row.append(&words);
        if !aged {
            row.append(&shut(48, 96));
        }
    } else {
        row.append(&kitchen(if size == Size::Large { 128 } else { 112 }));
        row.append(&words);
    }
    Content::filled(vec![row.upcast()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fridge_says_only_what_the_wall_sent() {
        let fridge = |running, kwh_day| Fridge {
            running,
            kwh_day,
            ..Fridge::default()
        };
        assert_eq!(
            said(&fridge(Some(true), Some(1.14))),
            (Some("Running"), Some("1.1 kWh a day".to_owned()))
        );
        assert_eq!(said(&fridge(Some(false), None)), (Some("Idle"), None));
        assert_eq!(said(&fridge(None, None)), (None, None));
    }
}
