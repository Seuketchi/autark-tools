//! Graphics card: which apps start on the NVIDIA card, in `graphics.toml` (see `autark_common::graphics`).

use std::cell::RefCell;
use std::collections::HashMap;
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

/// An app's switch and what is said under it: `open` is the apps that are running.
fn app_state(
    choices: &Choices,
    ready: bool,
    id: &str,
    exec: &str,
    terminal: bool,
    open: &HashMap<String, bool>,
) -> (bool, Option<&'static str>) {
    let on = choices.app_on(id);
    let running = graphics::started_on_card(open, id, exec);
    let note = app_note(
        on,
        choices.locked(ready),
        graphics::asks_for_card(exec),
        terminal,
        running,
    );
    (on, note)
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
    switch: ui::Slot<gtk::Switch>,
    note: gtk::glib::WeakRef<gtk::Label>,
    id: String,
    exec: String,
    terminal: bool,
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
    icon.add_css_class("warning");
    row.append(&icon);
    let words = ui::row_label(
        "The graphics card isn't ready",
        Some(
            "It didn't start with the laptop, so apps use the built-in graphics for now. Your choices are kept.",
        ),
    );
    if let Some(title) = words.first_child() {
        title.add_css_class("warning");
    }
    row.append(&words);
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
    let main_switch: ui::Slot<gtk::Switch> = ui::Slot::default();
    // Reads the file and the open apps again: the dock's menu writes the same switches.
    let refresh = {
        let lines = lines.clone();
        let main_said = main_said.downgrade();
        let main_switch = main_switch.clone();
        Rc::new(move || {
            let choices = Choices::load();
            let locked = choices.locked(ready);
            let open = graphics::open_apps(Path::new("/proc"));
            main_switch.put_back(|switch| switch.set_active(choices.main_on()));
            if let Some(said) = main_said.upgrade() {
                show(&said, main_note(choices.main_on(), ready));
            }
            for line in lines.borrow().iter() {
                let Some(said) = line.note.upgrade() else {
                    continue;
                };
                let (on, note) = app_state(
                    &choices,
                    ready,
                    &line.id,
                    &line.exec,
                    line.terminal,
                    &open,
                );
                show(&said, note);
                line.switch.put_back(|switch| {
                    switch.set_active(on);
                    switch.set_sensitive(!locked);
                    switch.set_opacity(if locked { LOCKED } else { 1.0 });
                    ui::describe(switch, note.unwrap_or_default());
                });
            }
        })
    };

    let main = ui::group();
    let switch = ui::switch(choices.main_on(), {
        let (report, refresh) = (report.clone(), refresh.clone());
        move |on| {
            let saved = ui::kept(graphics::save(Change::Main(on)), &report);
            // A switch that did not save goes back by itself.
            if saved {
                refresh();
            }
            saved
        }
    });
    switch.set_sensitive(ready);
    switch.set_opacity(if ready { 1.0 } else { LOCKED });
    main_switch.set(&switch);
    main.append(&row(None, "Use the graphics card", &main_said, &switch));
    column.append(&main);

    let list = ui::group();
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
                if saved {
                    refresh();
                }
                saved
            }
        });
        list.append(&row(Some(&icon), &app.name, &said, &switch));
        let slot = ui::Slot::default();
        slot.set(&switch);
        lines.borrow_mut().push(Line {
            switch: slot,
            note: said.downgrade(),
            exec: app.exec,
            terminal: app.terminal,
            id: app.id,
        });
    }
    column.append(&ui::section("Apps", None, &list));
    refresh();
    ui::status_at_top(&column, &status);
    // While the pane shows, it follows a switch thrown in the dock's menu and an app that has quit.
    let shown = page.downgrade();
    gtk::glib::timeout_add_seconds_local(2, move || {
        let Some(page) = shown.upgrade() else {
            return gtk::glib::ControlFlow::Break;
        };
        if page.is_mapped() {
            refresh();
        }
        gtk::glib::ControlFlow::Continue
    });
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

    /// A tick made in the dock, and an app that has quit, show the next time the rows are brought up to date.
    #[test]
    fn a_row_follows_the_file_and_the_open_apps() {
        let on = Choices::default();
        let off: Choices = toml::from_str("[apps]\n\"kiln.desktop\" = false\n").expect("choices");
        let kiln = |choices: &Choices, open: &[(&str, bool)]| {
            let open: HashMap<String, bool> = open
                .iter()
                .map(|(name, card)| (name.to_string(), *card))
                .collect();
            app_state(choices, true, "kiln.desktop", "kiln", false, &open)
        };
        assert_eq!(kiln(&on, &[("kiln", true)]), (true, None));
        assert_eq!(kiln(&off, &[("kiln", true)]), (false, Some(LATER)));
        assert_eq!(kiln(&off, &[]), (false, None));
    }

    #[test]
    fn the_main_switch_says_what_it_does_and_nothing_while_the_card_is_not_ready() {
        assert!(main_note(true, true).is_some_and(|note| note.starts_with("Apps start on")));
        assert!(main_note(false, true).is_some_and(|note| note.starts_with("Every new app")));
        assert_eq!(main_note(true, false), None);
        assert_eq!(main_note(false, false), None);
    }
}
