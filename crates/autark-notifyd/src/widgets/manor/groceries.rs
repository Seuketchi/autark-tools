//! Groceries: how many to buy, and which: the first few, or on the large card a list.

use autark_manor::model::{Item, Summary};
use gtk::prelude::*;

use super::{Content, cut, label};
use crate::widgets::grid::Size;

/// The rows a large card has room for.
const ROWS: usize = 6;

/// How many of `all` to draw in `room` places, and how many are left for the last place to count.
fn fit(all: usize, room: usize) -> (usize, usize) {
    if all <= room {
        (all, 0)
    } else {
        (room - 1, all - room + 1)
    }
}

fn chip(words: &str) -> gtk::Label {
    let chip = label(words, "manor-chip");
    chip.set_tooltip_text(Some(words));
    chip.set_ellipsize(gtk::pango::EllipsizeMode::End);
    chip.set_max_width_chars(16);
    chip
}

/// The things as chips, `across` to a row, in no more than `down` rows.
fn chips(to_buy: &[&Item], across: usize, down: usize) -> Vec<gtk::Box> {
    let (shown, more) = fit(to_buy.len(), across * down);
    let mut chips: Vec<_> = to_buy[..shown]
        .iter()
        .map(|item| {
            if item.qty.is_empty() {
                chip(&item.title)
            } else {
                chip(&format!("{} {}", item.title, item.qty))
            }
        })
        .collect();
    if more > 0 {
        chips.push(chip(&format!("+{more}")));
    }
    chips
        .chunks(across)
        .map(|chips| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            for chip in chips {
                row.append(chip);
            }
            row
        })
        .collect()
}

/// The large card's list: one thing to a row, with how much of it.
fn list(to_buy: &[&Item]) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let (shown, more) = fit(to_buy.len(), ROWS);
    for (at, item) in to_buy[..shown].iter().enumerate() {
        if at > 0 {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            line.add_css_class("manor-line");
            list.append(&line);
        }
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_height_request(36);
        row.append(&cut(&item.title, "manor-row"));
        if !item.qty.is_empty() {
            let qty = label(&item.qty, "manor-row");
            qty.add_css_class("later");
            // A long one is cut, and leaves the name its room.
            qty.set_ellipsize(gtk::pango::EllipsizeMode::End);
            qty.set_max_width_chars(14);
            qty.set_tooltip_text(Some(&item.qty));
            row.append(&qty);
        }
        list.append(&row);
    }
    if more > 0 {
        list.append(&label(&format!("and {more} more"), "manor-detail"));
    }
    list
}

/// `aged`: the card also says how old this is, which on a small one takes a row of chips.
pub(super) fn groceries(summary: &Summary, size: Size, aged: bool) -> Content {
    let Some(items) = &summary.groceries else {
        return Content::missing();
    };
    let to_buy: Vec<_> = items.iter().filter(|item| !item.done).collect();
    if to_buy.is_empty() {
        return Content::empty("Nothing to buy");
    }
    let large = size == Size::Large;
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let number = label(
        &to_buy.len().to_string(),
        if large {
            "manor-number"
        } else {
            "manor-figure"
        },
    );
    if large {
        number.add_css_class("big");
    }
    let words = label("to buy", if large { "manor-headline" } else { "manor-row" });
    words.add_css_class("later");
    for part in [&number, &words] {
        part.set_valign(gtk::Align::Baseline);
        top.append(part);
    }
    let mut body = vec![top.upcast()];
    if large {
        body.push(list(&to_buy).upcast());
    } else {
        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        spacer.set_vexpand(true);
        body.push(spacer.upcast());
        let across = if size == Size::Small { 2 } else { 4 };
        let down = if size == Size::Small && aged { 1 } else { 2 };
        body.extend(
            chips(&to_buy, across, down)
                .into_iter()
                .map(|row| row.upcast()),
        );
    }
    Content::filled(body)
}

/// Two chips with nothing on them.
pub(super) fn blank() -> gtk::Box {
    let pills = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for wide in [56, 48] {
        let pill = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        pill.add_css_class("manor-blank");
        pill.set_size_request(wide, 24);
        pills.append(&pill);
    }
    pills
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_has_no_room_is_counted_in_the_last_place() {
        // A small card's two rows of two, and a medium one's two of four.
        assert_eq!(fit(6, 4), (3, 3));
        assert_eq!(fit(4, 4), (4, 0));
        assert_eq!(fit(6, 8), (6, 0));
        assert_eq!(fit(20, 8), (7, 13));
        assert_eq!(fit(6, 2), (1, 5));
    }
}
