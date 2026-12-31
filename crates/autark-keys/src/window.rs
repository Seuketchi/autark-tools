//! The window: each group of shortcuts in turn, a name on the left and its keys as keycaps on the right.

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::shortcuts::{self, Row};

fn keycaps(combo: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    row.set_halign(gtk::Align::End);
    row.set_valign(gtk::Align::Center);
    for cap in shortcuts::caps(combo) {
        let label = gtk::Label::new(Some(&cap));
        label.add_css_class("cap");
        row.append(&label);
    }
    row
}

/// What to say when the shortcuts can't be listed: calm, and without the path, which is no help to someone who just
/// opened a keyboard cheat sheet.
fn unavailable(kind: std::io::ErrorKind) -> &'static str {
    match kind {
        std::io::ErrorKind::NotFound => "There are no shortcuts to show yet.",
        _ => "The shortcuts couldn’t be read.",
    }
}

/// The empty state: an icon and a caption, in place of the list.
fn empty(text: &str) -> gtk::Box {
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
    empty.add_css_class("app-empty");
    empty.set_halign(gtk::Align::Center);
    empty.set_valign(gtk::Align::Center);
    empty.set_vexpand(true);
    empty.append(&gtk::Image::from_icon_name("input-keyboard-symbolic"));
    empty.append(&gtk::Label::new(Some(text)));
    empty
}

/// One shortcut: its name (and what is wrong with it) and its keys, one set after another told apart by "or".
fn line(row: &Row) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    line.add_css_class("row");
    line.add_css_class("app-row");
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let name = gtk::Label::builder().label(&row.label).xalign(0.0).build();
    text.append(&name);
    for mark in row.marks() {
        let mark = gtk::Label::builder()
            .label(mark)
            .xalign(0.0)
            .wrap(true)
            .build();
        mark.add_css_class("mark");
        text.append(&mark);
    }
    line.append(&text);
    let keys = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    keys.set_valign(gtk::Align::Center);
    for (n, (.., slot)) in row.slots().enumerate() {
        if n > 0 {
            let or = gtk::Label::new(Some("or"));
            or.add_css_class("or");
            keys.append(&or);
        }
        keys.append(&keycaps(&slot.combo));
    }
    line.append(&keys);
    line
}

/// A group: its heading over a card of lines. The lines are returned with their rows, so a search can hide them.
fn section(name: &str, rows: Vec<Row>) -> (gtk::Box, Vec<(gtk::Box, Row)>) {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 0);
    section.add_css_class("group");
    let heading = autark_common::app::section(&name.to_uppercase());
    heading.add_css_class("heading");
    section.append(&heading);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("app-group");
    section.append(&card);
    let mut lines = Vec::new();
    for row in rows {
        let line = line(&row);
        card.append(&line);
        lines.push((line, row));
    }
    (section, lines)
}

/// Asks Settings for its Shortcuts page, where every one of these is changed.
fn open_settings() {
    use std::process::Command;
    let wrapped = Command::new("autark-launch")
        .args([
            "--app",
            "autark-settings",
            "--",
            "autark-settings",
            "shortcuts",
        ])
        .spawn();
    if wrapped.is_err()
        && let Err(error) = Command::new("autark-settings").arg("shortcuts").spawn()
    {
        eprintln!("keys: couldn’t open Settings: {error}");
    }
}

pub fn build(app: &gtk::Application) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Keyboard Shortcuts")
        .default_width(720)
        .default_height(720)
        .build();
    window.add_css_class("keys");
    autark_common::app::adopt(&window);
    window.add_css_class("app-pane");
    let top = autark_common::app::Header::new("Keyboard shortcuts")
        .class("top")
        .install(&window);
    // Linen's own rules name the title by this.
    top.title.add_css_class("title");

    let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    list.add_css_class("list");
    // Each group with its lines, to hide what a search doesn't fit.
    let mut shown: Vec<(gtk::Box, Vec<(gtk::Box, Row)>)> = Vec::new();
    let path = shortcuts::path();
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            // What isn't set isn't a shortcut to remember: Settings lists it, to set.
            let rows: Vec<Row> = shortcuts::rows(&text)
                .into_iter()
                .filter(Row::is_set)
                .collect();
            if rows.is_empty() {
                list.append(&empty("No shortcuts are set."));
            }
            for (name, rows) in shortcuts::grouped(rows) {
                let (section, lines) = section(&name, rows);
                list.append(&section);
                shown.push((section, lines));
            }
        }
        Err(error) => {
            eprintln!("keys: couldn’t read {}: {error}", path.display());
            list.append(&empty(unavailable(error.kind())));
        }
    }
    let nothing = empty("No shortcut fits that.");
    nothing.set_visible(false);
    list.append(&nothing);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();

    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search shortcuts, or press the keys")
        .build();
    search.add_css_class("search");
    search.update_property(&[gtk::accessible::Property::Label("Search shortcuts")]);
    search.connect_search_changed({
        let nothing = nothing.clone();
        let search = search.clone();
        move |_| {
            let query = search.text();
            let mut any = false;
            for (section, lines) in &shown {
                let mut here = false;
                for (line, row) in lines {
                    let fits = row.matches(&query);
                    line.set_visible(fits);
                    here |= fits;
                }
                section.set_visible(here);
                any |= here;
            }
            nothing.set_visible(!any && !query.is_empty());
        }
    });

    let foot = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    foot.add_css_class("foot");
    let note = gtk::Label::builder()
        .label("Change them in Settings › Keyboard. Esc closes this.")
        .xalign(0.0)
        .hexpand(true)
        .build();
    foot.append(&note);
    let settings = gtk::Button::with_label("Change in Settings");
    settings.add_css_class("flat");
    settings.connect_clicked(|_| open_settings());
    foot.append(&settings);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("app-content");
    content.add_css_class("app-sheet");
    content.set_overflow(gtk::Overflow::Hidden);
    content.append(&search);
    content.append(&scroller);
    content.append(&foot);
    window.set_child(Some(&content));
    // Typing anywhere in the window searches.
    search.set_key_capture_widget(Some(&content));

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let window = window.downgrade();
        let search = search.clone();
        move |_, key, _, _| {
            if key == gdk::Key::Escape
                && let Some(window) = window.upgrade()
            {
                // The first Esc clears a search, the next closes.
                if search.text().is_empty() {
                    window.close();
                } else {
                    search.set_text("");
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    window.add_controller(keys);
    window
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    #[test]
    fn a_missing_config_is_told_calmly_without_its_path() {
        let text = unavailable(ErrorKind::NotFound);
        assert!(text.contains("no shortcuts"), "{text}");
        assert!(!text.contains('/'), "no path: {text}");
    }

    #[test]
    fn an_unreadable_config_is_told_apart_from_a_missing_one() {
        let text = unavailable(ErrorKind::PermissionDenied);
        assert_ne!(text, unavailable(ErrorKind::NotFound));
        assert!(text.contains("read"), "{text}");
        assert!(!text.contains('/'), "no path: {text}");
    }
}

/// Frost's window is one pane: the frame on the glass, the content on a sheet. Needs a display and a throwaway HOME
/// (tests/look/session.sh).
#[cfg(test)]
mod pane {
    use super::*;
    use crate::pane_check as check;

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn frosts_window_is_one_pane() {
        let app = check::frost_app("org.autark.Keys.PaneTest", include_str!("keys.css"));
        let window = build(&app);
        window.present();
        check::spin();
        let palette = autark_common::theme::look().palette.clone();
        let header = check::find(&window, "app-header");
        check::pane(
            &window,
            &[&check::find(&window, "list"), &check::find(&window, "foot")],
            &[&header],
            &palette.surface,
        );
        let seen = check::inks(&window);
        assert!(seen.contains(&"Keyboard shortcuts".to_owned()), "{seen:?}");
    }
}
