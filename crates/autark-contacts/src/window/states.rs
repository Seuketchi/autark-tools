//! What Contacts says when there is nobody to show, and the way past a locked keyring.

use std::cell::Cell;
use std::f64::consts::TAU;
use std::rc::Rc;

use autark_common::{kit, theme};
use gtk::glib;
use gtk::prelude::*;

use super::{Contacts, PEOPLE, empty_state, theirtime};
use crate::{backend, editor};

const PERSON: &str = "M8.4 8A3.6 3.6 0 1 1 15.6 8A3.6 3.6 0 1 1 8.4 8ZM5 20A7 7 0 0 1 19 20";
const LOCK: &str = "M6 11L18 11L18 21L6 21ZM8.5 11L8.5 8A3.5 3.5 0 0 1 15.5 8L15.5 11";
const BOOK: &str = "M6.5 3L17.5 3A1.5 1.5 0 0 1 19 4.5L19 19.5A1.5 1.5 0 0 1 17.5 21L6.5 21A1.5 1.5 0 0 1 5 19.5L5 4.5A1.5 1.5 0 0 1 6.5 3ZM9.8 10A2.2 2.2 0 1 1 14.2 10A2.2 2.2 0 1 1 9.8 10ZM8.5 16.5A3.5 3.5 0 0 1 15.5 16.5";
const WARN: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14M12 16.8L12.01 16.8";

/// What these pages remember from one drawing to the next.
#[derive(Default)]
pub(super) struct State;

/// Which page the sheet shows when there is nobody.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Page {
    Loading,
    Locked,
    Failed,
    NoBooks,
    NoContacts,
}

/// The page for what is known: whether there is anybody or any address book, and how the fetch went.
fn page(people: bool, books: bool, syncing: bool, failed: bool, locked: bool) -> Option<Page> {
    if people {
        None
    } else if books {
        Some(Page::NoContacts)
    } else if syncing {
        Some(Page::Loading)
    } else if locked {
        Some(Page::Locked)
    } else if failed {
        Some(Page::Failed)
    } else {
        Some(Page::NoBooks)
    }
}

/// Shows `widget` only over the list alone, where there is no sheet to say what it says.
fn only_narrow(me: &Contacts, widget: &impl IsA<gtk::Widget>) -> glib::Binding {
    (me.window.bind_property("css-classes", widget, "visible"))
        .transform_to(|_, classes: glib::StrV| {
            Some(classes.iter().any(|class| class.as_str() == "narrow"))
        })
        .sync_create()
        .build()
}

/// The sky of a page, with rings about (the middle, `y`): each a radius and how strongly it is drawn.
fn sky(y: f64, halo: Option<f64>, rings: &'static [(f64, f64)]) -> gtk::DrawingArea {
    let sky = gtk::DrawingArea::builder()
        .content_height(280)
        .hexpand(true)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    sky.set_draw_func(move |_, cr, width, height| {
        let look = theme::look();
        theirtime::sky(cr, width.into(), height.into(), look.dark);
        let x = f64::from(width) / 2.0;
        cr.new_path();
        if let Some(radius) = halo {
            theme::set_source(cr, &look.palette.sys_blue, 0.12);
            cr.arc(x, y, radius, 0.0, TAU);
            let _ = cr.fill();
        }
        cr.set_line_width(1.5);
        for &(radius, strength) in rings {
            theme::set_source(cr, &look.palette.sys_blue, strength);
            cr.arc(x, y, radius, 0.0, TAU);
            let _ = cr.stroke();
        }
    });
    theme::redraw_on_change(&sky);
    sky
}

/// The round sign in the middle of a page.
fn sign(glyph: &'static str, bad: bool) -> gtk::Box {
    let colour: fn(&theme::Palette) -> &str = if bad {
        |palette| &palette.danger
    } else {
        |palette| &palette.on_accent
    };
    let disc = gtk::Box::new(gtk::Orientation::Vertical, 0);
    disc.add_css_class("state-disc");
    if bad {
        disc.add_css_class("bad");
    }
    disc.set_halign(gtk::Align::Center);
    disc.set_size_request(64, 64);
    let glyph = kit::sign(glyph, 34, colour);
    glyph.set_halign(gtk::Align::Center);
    glyph.set_valign(gtk::Align::Center);
    glyph.set_vexpand(true);
    disc.append(&glyph);
    disc
}

fn heading(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .accessible_role(gtk::AccessibleRole::Heading)
        .css_classes(["everyone-title"])
        .build()
}

fn picture(sky: &gtk::DrawingArea) -> gtk::Overlay {
    let picture = gtk::Overlay::new();
    picture.set_child(Some(sky));
    picture.add_css_class("everyone-picture");
    picture.set_overflow(gtk::Overflow::Hidden);
    picture.set_valign(gtk::Align::Start);
    picture
}

/// The wait for the first fetch.
fn loading() -> gtk::Overlay {
    let picture = picture(&sky(140.0, None, &[(60.0, 0.5), (100.0, 0.25)]));
    let title = heading("Syncing…");
    title.set_halign(gtk::Align::Start);
    title.set_valign(gtk::Align::Start);
    title.set_margin_start(24);
    title.set_margin_top(20);
    picture.add_overlay(&title);
    let people = sign(PEOPLE, false);
    people.set_valign(gtk::Align::Center);
    picture.add_overlay(&people);
    picture
}

/// A page that says one thing and offers one way on.
fn words(
    glyph: &'static str,
    bad: bool,
    title: &str,
    line: &str,
    button: &gtk::Button,
) -> gtk::Overlay {
    let picture = picture(&sky(82.0, Some(42.0), &[(50.0, 0.5), (66.0, 0.25)]));
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    // Filled: centred, it would be measured wider than it is laid out, and a long reason would be cut.
    column.set_valign(gtk::Align::Start);
    column.set_margin_top(50);
    column.set_margin_bottom(24);
    column.set_margin_start(24);
    column.set_margin_end(24);
    column.append(&sign(glyph, bad));
    let title = heading(title);
    title.set_margin_top(28);
    column.append(&title);
    let line = gtk::Label::builder()
        .label(line)
        .wrap(true)
        .max_width_chars(60)
        .justify(gtk::Justification::Center)
        .margin_top(2)
        .build();
    column.append(&line);
    button.add_css_class("primary");
    button.set_halign(gtk::Align::Center);
    button.set_margin_top(18);
    column.append(button);
    picture.add_overlay(&column);
    // A long reason makes the page taller rather than being cut.
    picture.set_measure_overlay(&column, true);
    picture
}

/// Draws a page about the address books into the sheet. Whether it did.
pub(super) fn draw(me: &Rc<Contacts>) -> bool {
    let books = me.backend.snapshot();
    let people = books.iter().any(|book| !book.contacts.is_empty());
    let failed = me.failed.get();
    let locked = failed && me.unlock.get_visible();
    let Some(page) = page(people, !books.is_empty(), me.syncing.get(), failed, locked) else {
        return false;
    };
    // The people gather when they come to a page that was waiting for them.
    me.everyone.coming.set(page == Page::Loading);

    let button = |label: &str, press: fn(&Rc<Contacts>, &gtk::Button)| {
        let button = gtk::Button::with_label(label);
        let weak = Rc::downgrade(me);
        button.connect_clicked(move |button| {
            if let Some(me) = weak.upgrade() {
                press(&me, button);
            }
        });
        button
    };
    let picture = match page {
        Page::Loading => loading(),
        Page::Locked => words(
            LOCK,
            false,
            "The keyring is locked.",
            "Your sign-ins are kept in it.",
            &button("Unlock", |me, button| unlock(me.clone(), button)),
        ),
        Page::Failed => words(
            WARN,
            true,
            "Contacts couldn’t be loaded.",
            &me.problem_text.text(),
            &button("Try again", |me, _| {
                me.sync();
                me.draw();
            }),
        ),
        // Accounts are added in Settings; `follow_accounts` brings the new one here.
        Page::NoBooks => words(
            BOOK,
            false,
            "No address books yet.",
            "Add an account to see your contacts here.",
            &button("Add account", |_, _| {
                autark_common::launch::run_later("contacts", &["autark-settings", "accounts"]);
            }),
        ),
        Page::NoContacts => words(
            PERSON,
            false,
            "No contacts yet.",
            "The first one you add stands here.",
            &button("New contact", |me, _| editor::edit(me, None)),
        ),
    };
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sheet.add_css_class("everyone");
    sheet.append(&picture);
    me.detail.append(&sheet);
    if matches!(page, Page::Locked | Page::Failed) {
        // The sheet says it; the line under the list says it again only when the list is alone.
        let binding = Cell::new(Some(only_narrow(me, &me.problem)));
        sheet.connect_unrealize(move |_| {
            if let Some(binding) = binding.take() {
                binding.unbind();
            }
        });
    }
    true
}

/// What stands in the list's place when it has nobody; `no_books`: there is no address book at all.
pub(super) fn list_empty(me: &Rc<Contacts>, no_books: bool) -> gtk::Box {
    let query = me.search.text();
    let empty = if no_books && me.failed.get() {
        let empty = empty_state("dialog-warning-symbolic", "Contacts couldn't be loaded.");
        let again = gtk::Button::with_label("Try again");
        again.set_halign(gtk::Align::Center);
        let weak = Rc::downgrade(me);
        again.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.sync();
            }
        });
        empty.append(&again);
        empty
    } else if no_books {
        let empty = empty_state(
            "x-office-address-book-symbolic",
            "No address books yet. Add an account to see your contacts here.",
        );
        let add = gtk::Button::with_label("Add account");
        add.add_css_class("primary");
        add.set_halign(gtk::Align::Center);
        // Accounts are added in Settings; `follow_accounts` brings the new one here.
        add.connect_clicked(|_| {
            autark_common::launch::run_later("contacts", &["autark-settings", "accounts"]);
        });
        empty.append(&add);
        empty
    } else if !query.is_empty() {
        return empty_state(
            "system-search-symbolic",
            &format!("No contacts match “{query}”."),
        );
    } else {
        let empty = empty_state("x-office-address-book-symbolic", "No contacts yet.");
        let add = gtk::Button::with_label("New contact");
        add.add_css_class("primary");
        add.set_halign(gtk::Align::Center);
        let weak = Rc::downgrade(me);
        add.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                editor::edit(&me, None);
            }
        });
        empty.append(&add);
        empty
    };
    // The sheet's page says these: the list does only when it is alone.
    only_narrow(me, &empty);
    empty
}

/// Asks the accounts service to unlock the keyring, then fetches.
pub(super) fn unlock(me: Rc<Contacts>, button: &gtk::Button) {
    button.set_sensitive(false);
    let button = button.clone();
    glib::spawn_future_local(async move {
        let result = blocking::unblock(backend::unlock).await;
        button.set_sensitive(true);
        match result {
            Ok(()) => me.sync(),
            Err(why) => me.show_error(&[why]),
        }
    });
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    #[ignore = "needs a private display"]
    fn a_long_reason_leaves_try_again_whole() {
        try_again_stands_whole(900);
    }

    #[test]
    #[ignore = "needs a private display"]
    fn a_long_reason_leaves_try_again_whole_when_narrow() {
        try_again_stands_whole(400);
    }

    fn try_again_stands_whole(width: i32) {
        gtk::init().expect("a private display");
        let again = gtk::Button::with_label("Try again");
        // Each line is a little wider than the label's natural width, so where it is measured wide and laid out
        // at its own width, it takes twice the lines measured.
        let why = ["Personal", "Work", "Elsewhere"]
            .map(|name| format!("{name} couldn’t be reached: the server answered 500 to the question it was asked about its address books just now"))
            .join("\n");
        let page = words(WARN, true, "Contacts couldn’t be loaded.", &why, &again);
        let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sheet.append(&page);
        // As the window holds the sheet.
        let scroll = gtk::ScrolledWindow::builder()
            .child(&sheet)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let window = gtk::Window::builder()
            .default_width(width)
            .default_height(700)
            .child(&scroll)
            .build();
        window.present();
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
        let at = again.compute_bounds(&page).expect("laid out");
        assert!(
            at.y() + at.height() <= page.height() as f32,
            "it ends at {} of {}",
            at.y() + at.height(),
            page.height()
        );
    }

    #[test]
    fn each_way_of_having_nobody_has_its_page() {
        // People, books, syncing, failed, locked.
        assert_eq!(page(true, true, true, true, true), None);
        assert_eq!(
            page(false, true, false, true, false),
            Some(Page::NoContacts)
        );
        assert_eq!(page(false, false, true, true, true), Some(Page::Loading));
        assert_eq!(page(false, false, false, true, true), Some(Page::Locked));
        assert_eq!(page(false, false, false, true, false), Some(Page::Failed));
        assert_eq!(page(false, false, false, false, false), Some(Page::NoBooks));
    }
}
