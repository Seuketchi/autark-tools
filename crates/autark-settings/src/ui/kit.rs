//! The parts the pages share beyond a section, a row and the controls: a row with a sign before it, a way into a
//! sub-page and back, a notice, a slider with its figure, tiles, and a row that is found or locked. A key as it is
//! printed is a label with the class `keycap` (`lit` while shown); a found row has the class `found`.

// The shared kit comes before the pages that use it.
#![allow(dead_code)]

use autark_common::theme::{self, Palette};
use gtk::prelude::*;

use super::{describe, name, name_for_row, row_label, slider, wrapping};
use crate::icon;

/// The signs the kit draws itself, on 24 units.
const BACK: &str = "M14.5 6.5L9 12L14.5 17.5";
const NEXT: &str = "M9.5 6.5L15 12L9.5 17.5";
const WARNING: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";

/// A sign by itself, in one of the palette's colours. A screen reader passes it by.
fn sign(glyph: &'static str, size: i32, colour: fn(&Palette) -> &str) -> gtk::DrawingArea {
    let area = drawing(size);
    area.set_draw_func(move |_, cr, width, _| {
        theme::set_source(cr, colour(&theme::look().palette), 1.0);
        icon::stroke(cr, glyph, f64::from(width));
    });
    area
}

fn drawing(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        // Never stretched by what holds it: a sign is drawn as wide as it is given.
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area
}

/// The rounded square a pane or an app stands in, 32 px in a row or 20 in a small one: `colour` (one of the `sys_*`)
/// with a white sign, a path on 24 units.
pub fn tile(size: i32, colour: fn(&Palette) -> &str, glyph: &'static str) -> gtk::DrawingArea {
    let area = drawing(size);
    area.set_draw_func(move |_, cr, width, _| {
        let size = f64::from(width);
        let radius = size / 4.0;
        let quarter = std::f64::consts::FRAC_PI_2;
        cr.new_path();
        cr.arc(size - radius, radius, radius, -quarter, 0.0);
        cr.arc(size - radius, size - radius, radius, 0.0, quarter);
        cr.arc(radius, size - radius, radius, quarter, 2.0 * quarter);
        cr.arc(radius, radius, radius, 2.0 * quarter, 3.0 * quarter);
        cr.close_path();
        let look = theme::look();
        theme::set_source(cr, colour(&look.palette), 1.0);
        let _ = cr.fill();
        let inner = (size * 0.625).round();
        cr.translate((size - inner) / 2.0, (size - inner) / 2.0);
        theme::set_source(cr, &look.palette.knob, 1.0);
        icon::stroke(cr, glyph, inner);
    });
    area
}

/// A row with a sign before it (a tile, or an app's icon), its words, and what stands at the end. It is 44 px, and
/// taller with a note.
pub fn item(
    lead: &impl IsA<gtk::Widget>,
    label: &str,
    note: Option<&str>,
    tail: Option<&gtk::Widget>,
) -> gtk::Box {
    let item = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    super::mark_row(&item);
    item.add_css_class("item");
    lead.set_valign(gtk::Align::Center);
    item.append(lead);
    item.append(&row_label(label, note));
    if let Some(tail) = tail {
        tail.set_valign(gtk::Align::Center);
        item.append(tail);
        name_for_row(tail, label);
    }
    item
}

/// A row that opens a sub-page, the whole of it the button, for a [`super::group`]; `said` stands before the arrow.
pub fn door(
    lead: &impl IsA<gtk::Widget>,
    label: &str,
    said: Option<&str>,
    open: impl Fn(&gtk::Button) + 'static,
) -> gtk::Button {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    lead.set_valign(gtk::Align::Center);
    line.append(lead);
    line.append(&row_label(label, None));
    let button = gtk::Button::new();
    if let Some(said) = said {
        let words = gtk::Label::new(Some(said));
        words.add_css_class("value");
        words.set_ellipsize(gtk::pango::EllipsizeMode::End);
        line.append(&words);
        describe(&button, said);
    }
    line.append(&sign(NEXT, 16, |palette| &palette.text2));
    button.set_child(Some(&line));
    super::mark_row(&button);
    button.add_css_class("door");
    name(&button, label);
    button.connect_clicked(open);
    button
}

/// The way back from a sub-page to `parent`.
pub fn back(parent: &str, go: impl Fn(&gtk::Button) + 'static) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&sign(BACK, 16, |palette| &palette.text))
        .valign(gtk::Align::Center)
        .css_classes(["back"])
        .build();
    name(&button, &format!("Back to {parent}"));
    button.connect_clicked(go);
    button
}

/// Something wrong, in a card of its own, with what to do about it.
pub fn notice(title: &str, body: Option<&str>, action: Option<&gtk::Button>) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    card.add_css_class("notice");
    card.append(&sign(WARNING, 20, |palette| &palette.warning));
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_hexpand(true);
    words.set_valign(gtk::Align::Center);
    for (class, text) in [("notice-title", Some(title)), ("note", body)] {
        let Some(text) = text else {
            continue;
        };
        let line = gtk::Label::new(Some(text));
        line.add_css_class(class);
        line.set_xalign(0.0);
        wrapping(&line);
        words.append(&line);
    }
    card.append(&words);
    if let Some(action) = action {
        action.set_valign(gtk::Align::Center);
        card.append(action);
    }
    card
}

/// A slider with its value written after it, as `say` words it. [`super::row`] names the slider after its row.
pub fn figure(
    min: f64,
    max: f64,
    step: f64,
    value: f64,
    say: impl Fn(f64) -> String + 'static,
    changed: impl Fn(f64) + 'static,
) -> gtk::Box {
    let said = gtk::Label::new(Some(&say(value)));
    said.add_css_class("value");
    said.set_xalign(1.0);
    // As wide as the longer of its two ends, so the slider stays put as it moves.
    let widest = say(min).chars().count().max(say(max).chars().count());
    said.set_width_chars(i32::try_from(widest).unwrap_or(0));
    let line = slider(min, max, step, value, "", "", {
        let said = said.clone();
        move |value| {
            said.set_label(&say(value));
            changed(value);
        }
    });
    line.append(&said);
    line
}

/// A control, or a row, that can't be used now: greyed, as the design draws a locked one.
pub fn lock(widget: &impl IsA<gtk::Widget>, locked: bool) {
    widget.set_sensitive(!locked);
    if locked {
        widget.add_css_class("locked");
    } else {
        widget.remove_css_class("locked");
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::super::tests::{settle, shown, tree};
    use super::*;

    fn words(widget: &impl IsA<gtk::Widget>) -> Vec<String> {
        let mut found = Vec::new();
        if let Some(label) = widget
            .upcast_ref::<gtk::Widget>()
            .downcast_ref::<gtk::Label>()
        {
            found.push(label.label().to_string());
        }
        let mut child = widget.upcast_ref::<gtk::Widget>().first_child();
        while let Some(it) = child {
            found.extend(words(&it));
            child = it.next_sibling();
        }
        found
    }

    fn sign() -> gtk::DrawingArea {
        tile(32, |palette| &palette.sys_blue, "M4 12L20 12")
    }

    #[test]
    #[ignore = "needs a display"]
    fn an_item_speaks_for_the_switch_at_its_end() {
        gtk::init().expect("a display");
        let switch = gtk::Switch::new();
        let item = item(&sign(), "Home", Some("Saved"), Some(switch.upcast_ref()));
        assert_eq!(words(&item), ["Home", "Saved"]);
        assert_eq!(tree::unnamed(item.upcast_ref()), Vec::<String>::new());
        let bare = super::item(&sign(), "Home", None, None);
        assert_eq!(words(&bare), ["Home"]);
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_door_says_where_it_leads_and_opens_it() {
        gtk::init().expect("a display");
        let opened = Rc::new(Cell::new(0));
        let door = door(&sign(), "Wired", Some("Connected"), {
            let opened = opened.clone();
            move |_| opened.set(opened.get() + 1)
        });
        assert_eq!(words(&door), ["Wired", "Connected"]);
        assert_eq!(tree::unnamed(door.upcast_ref()), Vec::<String>::new());
        door.emit_clicked();
        assert_eq!(opened.get(), 1);
        assert!(gtk::test_accessible_has_property(
            &door,
            gtk::AccessibleProperty::Description
        ));
        let bare = super::door(&sign(), "Wired", None, |_| {});
        assert_eq!(words(&bare), ["Wired"]);
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_way_back_is_named_after_where_it_goes() {
        gtk::init().expect("a display");
        let went = Rc::new(Cell::new(false));
        let back = back("Network", {
            let went = went.clone();
            move |_| went.set(true)
        });
        assert!(gtk::test_accessible_has_property(
            &back,
            gtk::AccessibleProperty::Label
        ));
        back.emit_clicked();
        assert!(went.get());
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_figure_follows_its_slider() {
        gtk::init().expect("a display");
        let changed = Rc::new(RefCell::new(Vec::new()));
        let line = figure(0.0, 100.0, 1.0, 40.0, |value| format!("{value:.0}%"), {
            let changed = changed.clone();
            move |value| changed.borrow_mut().push(value)
        });
        assert_eq!(words(&line), ["40%"]);
        let said = line.last_child().and_downcast::<gtk::Label>();
        // Room for "100%", so the slider doesn't move as the figure grows.
        assert_eq!(said.expect("the figure").width_chars(), 4);
        line.first_child()
            .and_downcast::<gtk::Scale>()
            .expect("the scale")
            .set_value(75.0);
        assert_eq!(words(&line), ["75%"]);
        assert_eq!(*changed.borrow(), [75.0]);
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_notice_says_what_is_wrong_and_offers_the_way_out() {
        gtk::init().expect("a display");
        let action = gtk::Button::with_label("Restart it");
        let notice = notice(
            "The service stopped",
            Some("Nothing is saved."),
            Some(&action),
        );
        assert_eq!(
            words(&notice)[..2],
            ["The service stopped", "Nothing is saved."]
        );
        assert!(action.is_ancestor(&notice));
        let bare = super::notice("The service stopped", None, None);
        assert_eq!(words(&bare), ["The service stopped"]);
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_locked_control_cannot_be_used_until_unlocked() {
        gtk::init().expect("a display");
        let switch = gtk::Switch::new();
        lock(&switch, true);
        assert!(!switch.is_sensitive());
        assert!(switch.has_css_class("locked"));
        lock(&switch, false);
        assert!(switch.is_sensitive());
        assert!(!switch.has_css_class("locked"));
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_tile_is_a_square_of_its_colour() {
        gtk::init().expect("a display");
        crate::load_css();
        let tile = sign();
        tile.set_halign(gtk::Align::Start);
        tile.set_valign(gtk::Align::Start);
        let window = gtk::Window::new();
        window.set_child(Some(&tile));
        window.present();
        settle(300);
        assert_eq!((tile.width(), tile.height()), (32, 32));
        let [r, g, b] = autark_common::theme::rgb(&theme::look().palette.sys_blue)
            .map(|channel| (channel * 255.0).round() as u8);
        // Clear of the sign across the middle and of the round corners.
        assert_eq!(shown(&tile, 16, 4), [r, g, b]);
        window.close();
    }

    /// A sign stretched by the button it is in would be drawn large and cut off.
    #[test]
    #[ignore = "needs a display"]
    fn the_sign_of_the_way_back_is_drawn_square() {
        gtk::init().expect("a display");
        crate::load_css();
        let back = back("Network", |_| {});
        back.set_halign(gtk::Align::Start);
        back.set_valign(gtk::Align::Start);
        let window = gtk::Window::new();
        window.add_css_class("settings");
        window.set_child(Some(&back));
        window.present();
        settle(300);
        let sign = back.child().expect("the sign");
        assert_eq!((sign.width(), sign.height()), (16, 16));
        window.close();
    }

    /// A tinted row at the foot of a card stays inside its rounded corners.
    #[test]
    #[ignore = "needs a display"]
    fn a_found_row_keeps_to_the_cards_corners() {
        gtk::init().expect("a display");
        crate::load_css();
        let card = super::super::group();
        let row = super::super::row("Found", None, &gtk::Switch::new());
        row.add_css_class("found");
        card.append(&row);
        let window = gtk::Window::new();
        window.add_css_class("settings");
        autark_common::app::adopt(&window);
        card.set_valign(gtk::Align::Start);
        window.set_child(Some(&card));
        window.present();
        settle(400);
        let (width, height) = (card.width() as usize, card.height() as usize);
        let middle = shown(&card, width / 2, height - 3);
        // Two pixels in from each corner is outside its 10 px curve.
        for x in [2, width - 3] {
            for y in [2, height - 3] {
                assert_ne!(
                    shown(&card, x, y),
                    middle,
                    "the corner at {x}, {y} is tinted"
                );
            }
        }
        window.close();
    }

    /// The card's 45 % greys a locked row once: GTK's disabled colour doesn't grey its words again.
    #[test]
    #[ignore = "needs a display"]
    fn the_words_of_a_locked_row_keep_their_colour() {
        gtk::init().expect("a display");
        crate::load_css();
        let row = super::super::row("Locked", None, &gtk::Switch::new());
        lock(&row, true);
        let window = gtk::Window::new();
        window.add_css_class("settings");
        autark_common::app::adopt(&window);
        window.set_child(Some(&row));
        window.present();
        settle(300);
        let words = row
            .first_child()
            .and_then(|text| text.first_child())
            .expect("the row's words");
        assert!(words.has_css_class("row-label"));
        let text = gtk::gdk::RGBA::parse(&theme::look().palette.text).expect("a colour");
        assert_eq!(words.color(), text);
        // Words that warn keep their own colour (the graphics page's).
        lock(&row, false);
        words.add_css_class("warning");
        settle(100);
        let warning = gtk::gdk::RGBA::parse(&theme::look().palette.warning).expect("a colour");
        assert_eq!(words.color(), warning);
        window.close();
    }
}
