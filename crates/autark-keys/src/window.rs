//! The window: each group of shortcuts in turn, a name on the left and its keys as keycaps on the right.

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::shortcuts::{self, Group};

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

fn group(group: &Group) -> gtk::Box {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 0);
    section.add_css_class("group");
    let heading = autark_common::app::section(&group.name.to_uppercase());
    heading.add_css_class("heading");
    section.append(&heading);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("app-group");
    section.append(&card);
    for (label, combos) in &group.rows {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        row.add_css_class("row");
        row.add_css_class("app-row");
        let name = gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .hexpand(true)
            .build();
        row.append(&name);
        // Several ways to do it are told apart by "or".
        let keys = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        keys.set_valign(gtk::Align::Center);
        for (n, combo) in combos.iter().enumerate() {
            if n > 0 {
                let or = gtk::Label::new(Some("or"));
                or.add_css_class("or");
                keys.append(&or);
            }
            keys.append(&keycaps(combo));
        }
        row.append(&keys);
        card.append(&row);
    }
    section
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
    let top = autark_common::app::Header::new("Keyboard shortcuts")
        .class("top")
        .install(&window);
    // Linen's own rules name the title by this.
    top.title.add_css_class("title");

    let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    list.add_css_class("list");
    let path = shortcuts::path();
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let groups = shortcuts::groups(&text);
            if groups.is_empty() {
                list.append(&empty("No shortcuts are set."));
            }
            for entry in &groups {
                list.append(&group(entry));
            }
        }
        Err(error) => {
            eprintln!("keys: couldn’t read {}: {error}", path.display());
            list.append(&empty(unavailable(error.kind())));
        }
    }
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();
    let foot = gtk::Label::builder()
        .label("Change them in Settings › Keyboard. Esc closes this.")
        .xalign(0.0)
        .build();
    foot.add_css_class("foot");

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("app-content");
    content.append(&scroller);
    content.append(&foot);
    window.set_child(Some(&content));

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let window = window.downgrade();
        move |_, key, _, _| {
            if key == gdk::Key::Escape
                && let Some(window) = window.upgrade()
            {
                window.close();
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
