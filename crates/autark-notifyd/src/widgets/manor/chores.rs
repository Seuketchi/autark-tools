//! Chores: how many are left, as a ring, and which: the next ones, or on the large card all of them.

use std::f64::consts::{FRAC_PI_2, TAU};

use autark_manor::model::{Chores, Item, Summary};
use gtk::prelude::*;

use super::{Content, cut, label, speak};
use crate::widgets::clock::{drawing, ink};
use crate::widgets::frame;
use crate::widgets::grid::Size;

/// The rows a large card has room for.
const ROWS: usize = 5;

/// The chores as the card shows them.
#[derive(Debug, PartialEq)]
struct Tally {
    done: u64,
    total: u64,
    /// The ones listed that are still to do.
    names: Vec<String>,
}

/// The wall's counts, or else the list's; none with neither.
fn tally(chores: &Chores) -> Option<Tally> {
    let listed = chores.list.as_deref();
    let total = chores
        .total
        .or_else(|| listed.map(|list| list.len() as u64))?;
    let done = chores
        .done
        .or_else(|| listed.map(|list| list.iter().filter(|chore| chore.done).count() as u64))?
        .min(total);
    let names = listed
        .unwrap_or_default()
        .iter()
        .filter(|chore| !chore.done && total > done)
        .map(|chore| chore.title.clone())
        .collect();
    Some(Tally { done, total, names })
}

/// The names a card with `lines` lines for them shows, and how many are left unsaid, which takes a line too.
fn named(tally: &Tally, lines: usize) -> (&[String], u64) {
    let left = tally.total - tally.done;
    let room = if left <= lines as u64 {
        left as usize
    } else {
        lines - 1
    };
    let names = &tally.names[..tally.names.len().min(room)];
    let more = if names.is_empty() {
        0
    } else {
        left - names.len() as u64
    };
    (names, more)
}

/// The rows of a list with room for `rows`, and how many are not among them: all of it in its own order if it fits,
/// else what is still to do first.
fn listed(list: &[Item], rows: usize) -> (Vec<&Item>, usize) {
    let mut shown: Vec<&Item> = list.iter().collect();
    if shown.len() <= rows {
        return (shown, 0);
    }
    shown.sort_by_key(|chore| chore.done);
    shown.truncate(rows - 1);
    let more = list.len() - shown.len();
    (shown, more)
}

/// A ring as full as what is done, `side` across.
fn ring(side: i32, thick: f64, share: f64) -> gtk::DrawingArea {
    let area = drawing(move |area, cr, width, height| {
        let (x, y) = (width / 2.0, height / 2.0);
        let radius = x.min(y) - thick / 2.0;
        cr.set_line_width(thick);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        ink(area, cr, "track", 1.0);
        cr.arc(x, y, radius, 0.0, TAU);
        let _ = cr.stroke();
        if share > 0.0 {
            ink(area, cr, "accent", 1.0);
            cr.arc(x, y, radius, -FRAC_PI_2, -FRAC_PI_2 + TAU * share);
            let _ = cr.stroke();
        }
    });
    area.set_content_width(side);
    area.set_content_height(side);
    area.set_halign(gtk::Align::Start);
    area
}

/// The ring with nothing done and no number.
pub(super) fn blank() -> gtk::DrawingArea {
    ring(64, 7.0, 0.0)
}

/// The ring with how many are left inside it.
fn counted(tally: &Tally, side: i32, thick: f64) -> gtk::Overlay {
    let share = tally.done as f64 / tally.total.max(1) as f64;
    let left = tally.total - tally.done;
    let number = gtk::Label::new(Some(&left.to_string()));
    number.add_css_class("manor-number");
    if side > 64 {
        number.add_css_class("big");
    }
    speak(&number, &format!("{left} left"));
    let counted = gtk::Overlay::builder()
        .child(&ring(side, thick, share))
        .valign(gtk::Align::Center)
        .build();
    counted.add_overlay(&number);
    counted
}

fn more_line(more: u64) -> gtk::Label {
    label(&format!("and {more} more"), "manor-detail")
}

/// A chore on the large card: ticked off, or an open circle.
fn row(chore: &Item) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.set_height_request(32);
    if chore.done {
        let check = frame::sign("check", 16);
        check.add_css_class("manor-check");
        row.append(&check);
    } else {
        let circle = drawing(|area, cr, width, height| {
            ink(area, cr, "text2", 1.0);
            cr.set_line_width(1.5);
            cr.arc(width / 2.0, height / 2.0, 5.0, 0.0, TAU);
            let _ = cr.stroke();
        });
        circle.set_content_width(16);
        circle.set_content_height(16);
        circle.set_valign(gtk::Align::Center);
        row.append(&circle);
    }
    let title = cut(&chore.title, "manor-row");
    if chore.done {
        title.add_css_class("later");
    }
    // The sign says it only to those who see it.
    let said = if chore.done { "done" } else { "to do" };
    speak(&title, &format!("{}, {said}", chore.title));
    row.append(&title);
    row
}

/// `aged`: the card also says how old this is, which on a small one takes a line.
pub(super) fn chores(summary: &Summary, size: Size, aged: bool) -> Content {
    let Some(chores) = &summary.chores else {
        return Content::missing();
    };
    let Some(tally) = tally(chores) else {
        return Content::missing();
    };
    if tally.total == 0 {
        return Content::empty("No chores today");
    }
    let says = format!("{} of {} done", tally.done, tally.total);
    let across = |spacing| gtk::Box::new(gtk::Orientation::Horizontal, spacing);
    let down = |spacing| gtk::Box::new(gtk::Orientation::Vertical, spacing);
    if tally.done == tally.total {
        let words = down(0);
        words.set_valign(gtk::Align::Center);
        words.append(&label("All done", "manor-strong"));
        words.append(&label(
            &format!("{} of {}", tally.done, tally.total),
            "manor-detail",
        ));
        let row = across(12);
        row.set_valign(gtk::Align::Center);
        row.set_vexpand(true);
        row.append(&counted(&tally, 64, 7.0));
        row.append(&words);
        return Content::filled(vec![row.upcast()]);
    }
    let body: Vec<gtk::Widget> = match size {
        Size::Small => {
            let how_many = label(&says, "manor-strong");
            how_many.set_wrap(true);
            // Or it is measured at its least width, which makes the card taller than its place.
            how_many.set_width_request(64);
            how_many.set_max_width_chars(1);
            let top = across(10);
            top.append(&counted(&tally, 64, 7.0));
            top.append(&how_many);
            let left = down(0);
            if aged {
                if let Some(name) = tally.names.first() {
                    left.append(&cut(name, "manor-detail"));
                }
            } else {
                let (names, more) = named(&tally, 2);
                for name in names {
                    left.append(&cut(name, "manor-detail"));
                }
                if more > 0 {
                    left.append(&more_line(more));
                }
            }
            vec![top.upcast(), left.upcast()]
        }
        Size::Medium => {
            let words = down(4);
            words.set_valign(gtk::Align::Center);
            words.set_hexpand(true);
            words.append(&label(&says, "manor-strong"));
            let (names, more) = named(&tally, 3);
            for name in names {
                let name = cut(name, "manor-row");
                name.add_css_class("later");
                words.append(&name);
            }
            if more > 0 {
                words.append(&more_line(more));
            }
            let row = across(20);
            row.set_vexpand(true);
            row.append(&counted(&tally, 100, 10.0));
            row.append(&words);
            vec![row.upcast()]
        }
        Size::Large => {
            let top = across(20);
            top.set_height_request(124);
            top.append(&counted(&tally, 116, 12.0));
            top.append(&cut(&says, "manor-headline"));
            let all = down(0);
            let (shown, more) = listed(chores.list.as_deref().unwrap_or_default(), ROWS);
            for chore in shown {
                all.append(&row(chore));
            }
            if more > 0 {
                all.append(&more_line(more as u64));
            }
            vec![top.upcast(), all.upcast()]
        }
    };
    Content::filled(body)
}

#[cfg(test)]
mod tests {
    use autark_manor::model::Item;

    use super::*;

    #[test]
    fn chores_count_what_the_wall_counts_and_invent_nothing() {
        let chore = |title: &str, done| Item {
            title: title.to_owned(),
            done,
            ..Item::default()
        };
        let mut chores = Chores {
            list: Some(vec![
                chore("Done", true),
                chore("Dishes", false),
                chore("Laundry", false),
                chore("Plants", false),
            ]),
            done: Some(1),
            total: Some(5),
        };
        let shown = tally(&chores).unwrap();
        assert_eq!((shown.done, shown.total), (1, 5));
        assert_eq!(shown.names, ["Dishes", "Laundry", "Plants"]);
        let said = |lines| {
            let (names, more) = named(&shown, lines);
            (names.join(", "), more)
        };
        // A line that says how many more is one of the card's lines.
        assert_eq!(said(2), ("Dishes".to_owned(), 3));
        assert_eq!(said(3), ("Dishes, Laundry".to_owned(), 2));
        assert_eq!(said(4), ("Dishes, Laundry, Plants".to_owned(), 1));
        chores.done = Some(5);
        let shown = tally(&chores).unwrap();
        assert_eq!((shown.done, shown.names.len()), (5, 0));
        assert_eq!(named(&shown, 3), (&[][..], 0));
        // No counts: the list's own.
        (chores.done, chores.total) = (None, None);
        let shown = tally(&chores).unwrap();
        assert_eq!((shown.done, shown.total), (1, 4));
        assert_eq!(named(&shown, 2).1, 2);
        // No list: the counts, and no names.
        let shown = tally(&Chores {
            list: None,
            done: Some(2),
            total: Some(3),
        })
        .unwrap();
        assert_eq!(named(&shown, 3), (&[][..], 0));
        assert_eq!(tally(&Chores::default()), None);
    }

    #[test]
    fn a_long_list_keeps_what_is_still_to_do() {
        let chore = |title: &str, done| Item {
            title: title.to_owned(),
            done,
            ..Item::default()
        };
        let mut list = vec![chore("a", true), chore("b", false), chore("c", true)];
        let titles = |list: &[Item], rows| {
            let (shown, more) = listed(list, rows);
            let shown: String = shown.iter().map(|chore| chore.title.as_str()).collect();
            (shown, more)
        };
        // All of them fit: as the wall lists them.
        assert_eq!(titles(&list, 3), ("abc".to_owned(), 0));
        list.push(chore("d", false));
        assert_eq!(titles(&list, 3), ("bd".to_owned(), 2));
    }
}
