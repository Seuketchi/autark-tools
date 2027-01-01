//! Tonight's meal: the dish and its day, by a plate. There is no large one: the wall sends no more than those.

use autark_manor::model::Summary;
use gtk::prelude::*;

use super::{Content, cut, icon};
use crate::widgets::grid::Size;

/// A plate `across` wide on its table: set if `full`, else only its outline.
pub(super) fn plate(width: i32, height: i32, across: i32, full: bool) -> gtk::Box {
    let table = gtk::Box::new(gtk::Orientation::Vertical, 0);
    table.add_css_class("manor-table");
    if !full {
        table.add_css_class("empty");
    }
    table.set_size_request(width, height);
    table.set_hexpand(false);
    let large = across > 70;
    let sign = icon("utensils", if large { 32 } else { 24 });
    sign.add_css_class("manor-plate");
    if large {
        sign.add_css_class("large");
    }
    sign.set_vexpand(true);
    sign.set_halign(gtk::Align::Center);
    sign.set_valign(gtk::Align::Center);
    table.append(&sign);
    table
}

/// `aged`: the card also says how old this is, and a small one has no room for that and the plate.
pub(super) fn meal(summary: &Summary, size: Size, aged: bool) -> Content {
    let Some(meal) = &summary.meal else {
        return Content::missing();
    };
    let Some(dinner) = &meal.dinner else {
        return Content::empty("No meal planned");
    };
    let small = size == Size::Small;
    let text = gtk::Box::new(gtk::Orientation::Vertical, if small { 0 } else { 2 });
    let name = if small {
        cut(dinner, "manor-strong")
    } else {
        let name = cut(dinner, "manor-headline");
        name.set_wrap(true);
        // A word longer than the line breaks too, or the card takes its width.
        name.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        name.set_lines(2);
        name
    };
    text.append(&name);
    if !meal.day.is_empty() {
        text.append(&cut(
            &meal.day,
            if small { "manor-detail" } else { "manor-said" },
        ));
    }
    let body = if small {
        let mut body = Vec::new();
        if !aged {
            body.push(plate(size.pixels().0 - 30, 66, 58, true).upcast());
        }
        body.push(text.upcast());
        body
    } else {
        text.set_valign(gtk::Align::Center);
        text.set_hexpand(true);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let plate = plate(136, 112, 92, true);
        plate.set_valign(gtk::Align::Center);
        row.append(&plate);
        row.append(&text);
        vec![row.upcast()]
    };
    Content::filled(body)
}
