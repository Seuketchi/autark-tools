//! Graphics card: which apps start on the NVIDIA card, in `graphics.toml` (see `autark_common::graphics`).

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use autark_common::graphics::{self, Change, Choices};
use gtk::prelude::*;

use crate::ui;

const ASKS: &str = "Asks for the card by itself. Its switch still turns it off.";
const LATER: &str = "Open now. The change applies the next time it starts.";
const TERMINAL: &str = "What you start in it uses the card too.";
/// How faint a switch that does nothing is, in either look.
const LOCKED: f64 = 0.45;

/// What is said under an app's name: `on` its switch, `asks` when its entry runs `prime-run`, and `running` what it
/// was started with, if it is open.
fn app_note(
    on: bool,
    locked: bool,
    asks: bool,
    terminal: bool,
    running: Option<bool>,
) -> Option<&'static str> {
    if locked {
        None
    } else if running.is_some_and(|card| card != on) {
        Some(LATER)
    } else if asks {
        Some(ASKS)
    } else {
        (terminal && on).then_some(TERMINAL)
    }
}

/// What is said under the main switch.
fn main_note(on: bool, ready: bool) -> Option<&'static str> {
    ready.then_some(if on {
        "Apps start on the graphics card. It sleeps when none of them needs it."
    } else {
        "Every new app uses the built-in graphics. Apps already open keep the card until they are quit. Your choices are kept."
    })
}

/// An app's row, held weakly: the switches' own callbacks bring every row up to date.
struct Line {
    switch: gtk::glib::WeakRef<gtk::Switch>,
    note: gtk::glib::WeakRef<gtk::Label>,
    id: String,
    asks: bool,
    terminal: bool,
    running: Option<bool>,
}

fn show(label: &gtk::Label, text: Option<&str>) {
    label.set_label(text.unwrap_or_default());
    label.set_visible(text.is_some());
}

/// A row with `icon`, the words and the switch.
fn row(icon: Option<&gtk::Image>, label: &str, note: &gtk::Label, switch: &gtk::Switch) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    ui::mark_row(&row);
    if let Some(icon) = icon {
        row.append(icon);
    }
    let words = ui::row_label(label, None);
    words.append(note);
    row.append(&words);
    switch.set_valign(gtk::Align::Center);
    ui::name(switch, label);
    row.append(switch);
    row
}

fn not_ready() -> gtk::Box {
    let group = ui::group();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    ui::mark_row(&row);
    let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
    icon.set_valign(gtk::Align::Center);
    row.append(&icon);
    row.append(&ui::row_label(
        "The graphics card isn't ready",
        Some(
            "It didn't start with the laptop, so apps use the built-in graphics for now. Your choices are kept.",
        ),
    ));
    group.append(&row);
    group
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Graphics card", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_visible(false);
    let report = {
        let status = status.clone();
        move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        }
    };

    let ready = graphics::ready();
    if !ready {
        column.append(&not_ready());
    }
    let choices = Choices::load();
    let lines: Rc<RefCell<Vec<Line>>> = Rc::default();
    let main_said = ui::note("");
    let refresh = {
        let lines = lines.clone();
        let main_said = main_said.downgrade();
        Rc::new(move || {
            let choices = Choices::load();
            let locked = choices.locked(ready);
            if let Some(said) = main_said.upgrade() {
                show(&said, main_note(choices.main_on(), ready));
            }
            for line in lines.borrow().iter() {
                let (Some(switch), Some(said)) = (line.switch.upgrade(), line.note.upgrade()) else {
                    continue;
                };
                switch.set_sensitive(!locked);
                switch.set_opacity(if locked { LOCKED } else { 1.0 });
                let on = choices.app_on(&line.id);
                let note = app_note(on, locked, line.asks, line.terminal, line.running);
                show(&said, note);
                ui::describe(&switch, note.unwrap_or_default());
            }
        })
    };

    let main = ui::group();
    let switch = ui::switch(choices.main_on(), {
        let (report, refresh) = (report.clone(), refresh.clone());
        move |on| {
            let saved = ui::kept(graphics::save(Change::Main(on)), &report);
            refresh();
            saved
        }
    });
    switch.set_sensitive(ready);
    switch.set_opacity(if ready { 1.0 } else { LOCKED });
    main.append(&row(None, "Use the graphics card", &main_said, &switch));
    column.append(&main);

    let list = ui::group();
    let open = graphics::open_apps(Path::new("/proc"));
    for app in graphics::apps() {
        let icon = match &app.icon {
            Some(icon) => gtk::Image::from_gicon(icon),
            None => gtk::Image::from_icon_name("application-x-executable"),
        };
        icon.set_pixel_size(24);
        let said = ui::note("");
        let switch = ui::switch(choices.app_on(&app.id), {
            let (report, refresh, id) = (report.clone(), refresh.clone(), app.id.clone());
            move |on| {
                let saved = ui::kept(graphics::save(Change::App(&id, on)), &report);
                refresh();
                saved
            }
        });
        list.append(&row(Some(&icon), &app.name, &said, &switch));
        lines.borrow_mut().push(Line {
            switch: switch.downgrade(),
            note: said.downgrade(),
            asks: graphics::asks_for_card(&app.exec),
            terminal: app.terminal,
            running: graphics::started_on_card(&open, &app.id, &app.exec),
            id: app.id,
        });
    }
    column.append(&ui::section("Apps", None, &list));
    refresh();
    ui::status_at_top(&column, &status);
    page.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_the_one_thing_worth_saying() {
        // (the app's switch, locked, it asks for the card, it is a terminal, what it was started with while open)
        assert_eq!(app_note(true, false, false, false, None), None);
        assert_eq!(app_note(true, false, false, false, Some(true)), None);
        assert_eq!(app_note(false, false, false, false, Some(true)), Some(LATER));
        assert_eq!(app_note(true, false, true, false, Some(false)), Some(LATER));
        assert_eq!(app_note(true, false, true, false, Some(true)), Some(ASKS));
        assert_eq!(app_note(false, false, true, false, None), Some(ASKS));
        assert_eq!(app_note(true, false, false, true, None), Some(TERMINAL));
        assert_eq!(app_note(false, false, false, true, None), None);
        // Locked, none of them would be true.
        assert_eq!(app_note(true, true, true, true, Some(false)), None);
    }

    #[test]
    fn the_main_switch_says_what_it_does_and_nothing_while_the_card_is_not_ready() {
        assert!(main_note(true, true).is_some_and(|note| note.starts_with("Apps start on")));
        assert!(main_note(false, true).is_some_and(|note| note.starts_with("Every new app")));
        assert_eq!(main_note(true, false), None);
        assert_eq!(main_note(false, false), None);
    }
}
