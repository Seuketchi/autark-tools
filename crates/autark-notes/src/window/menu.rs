//! Menus.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::Notes;

/// Pin and Move to Trash, on a right click: at the pointer, `at` in `anchor`, or under `anchor` with none.
pub(super) fn for_note(
    notes: &Rc<Notes>,
    anchor: &impl IsA<gtk::Widget>,
    path: &str,
    at: Option<(f64, f64)>,
) {
    let pinned = notes.state.borrow().is_pinned(path);
    let popover = gtk::Popover::new();
    popover.add_css_class("menu");
    popover.set_has_arrow(false);
    let items = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let pin = gtk::Button::with_label(if pinned { "Unpin" } else { "Pin" });
    let trash = gtk::Button::with_label("Move to Trash");
    items.append(&pin);
    items.append(&trash);
    popover.set_child(Some(&items));
    popover.set_parent(anchor);
    if let Some((x, y)) = at {
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.set_halign(gtk::Align::Start);
    }
    let (weak, path_for_pin, menu) = (Rc::downgrade(notes), path.to_owned(), popover.clone());
    pin.connect_clicked(move |_| {
        menu.popdown();
        if let Some(notes) = weak.upgrade() {
            notes.toggle_pin(&path_for_pin);
        }
    });
    let (weak, path, menu) = (Rc::downgrade(notes), path.to_owned(), popover.clone());
    trash.connect_clicked(move |_| {
        menu.popdown();
        if let Some(notes) = weak.upgrade() {
            notes.trash(&path);
        }
    });
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

/// What "…" lists over a note, in its groups, with the keys that do the same.
pub(super) fn model(notes: &Rc<Notes>) -> gio::Menu {
    let pinned = notes
        .current
        .borrow()
        .as_deref()
        .is_some_and(|path| notes.state.borrow().is_pinned(path));
    let app = notes.window.application();
    let menu = gio::Menu::new();
    for group in [
        &[
            (if pinned { "Unpin" } else { "Pin" }, "win.pin"),
            ("Save", "win.save"),
        ][..],
        &[("Find", "win.find"), ("Replace", "win.replace")],
        &[
            ("Open a note…", "win.quick-open"),
            ("Open in a new tab…", "win.new-tab"),
            ("Close tab", "win.close-tab"),
        ],
        &[("Move to Trash", "win.trash")],
    ] {
        let section = gio::Menu::new();
        for &(label, action) in group {
            let item = gio::MenuItem::new(Some(label), Some(action));
            let keys = app
                .as_ref()
                .and_then(|app| app.accels_for_action(action).into_iter().next());
            if let Some(keys) = keys {
                item.set_attribute_value("accel", Some(&keys.as_str().to_variant()));
            }
            section.append_item(&item);
        }
        menu.append_section(None, &section);
    }
    menu
}

/// What an action does to the open note.
type OnNote = fn(&Rc<Notes>, &str);

/// Gives "…" its menu, made anew each time it opens so that Pin says what it will do.
pub(super) fn connect_more(notes: &Rc<Notes>) {
    // The two the menu has and no key does; both act on the open note.
    let actions: [(&str, OnNote); 2] = [
        ("pin", |notes, path| notes.toggle_pin(path)),
        ("trash", |notes, path| notes.trash(path)),
    ];
    for (name, run) in actions {
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(notes);
        action.connect_activate(move |_, _| {
            let Some(notes) = weak.upgrade() else { return };
            let open = notes.current.borrow().clone();
            if let Some(path) = open {
                run(&notes, &path);
            }
        });
        notes.window.add_action(&action);
    }
    let weak = Rc::downgrade(notes);
    notes.frame.more.set_create_popup_func(move |button| {
        let Some(notes) = weak.upgrade() else { return };
        let popover = gtk::PopoverMenu::from_model(Some(&model(&notes)));
        popover.add_css_class("note-menu");
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::End);
        popover.set_offset(-5, 4);
        button.set_popover(Some(&popover));
    });
}

#[cfg(test)]
mod widgets {
    use gtk::gio;

    use super::super::testing::*;
    use super::*;

    /// Label, action and keys of each item, with a dash between the groups.
    fn listed(menu: &gio::MenuModel) -> Vec<String> {
        let text = |menu: &gio::MenuModel, at: i32, name: &str| {
            menu.item_attribute_value(at, name, None)
                .and_then(|value| value.str().map(str::to_owned))
        };
        let mut lines = Vec::new();
        for group in 0..menu.n_items() {
            let items = menu.item_link(group, "section").expect("a group");
            if group > 0 {
                lines.push("-".to_owned());
            }
            for at in 0..items.n_items() {
                lines.push(format!(
                    "{}|{}|{}",
                    text(&items, at, "label").unwrap(),
                    text(&items, at, "action").unwrap(),
                    text(&items, at, "accel").unwrap_or_default()
                ));
            }
        }
        lines
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_menu_over_a_note_lists_what_it_does_with_its_keys() {
        let app = app();
        let root = vault("menu-lists", &[("One.md", "one")]);
        let notes = notes(&app, &root);
        notes.open("One.md");
        assert_eq!(
            listed(model(&notes).upcast_ref()),
            [
                "Pin|win.pin|",
                "Save|win.save|<Control>s",
                "-",
                "Find|win.find|<Control>f",
                "Replace|win.replace|<Control>h",
                "-",
                "Open a note…|win.quick-open|<Control>o",
                "Open in a new tab…|win.new-tab|<Control>t",
                "Close tab|win.close-tab|<Control>w",
                "-",
                "Move to Trash|win.trash|",
            ]
        );
        notes.toggle_pin("One.md");
        assert_eq!(listed(model(&notes).upcast_ref())[0], "Unpin|win.pin|");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The items of the menu now open under "…".
    fn items(widget: &gtk::Widget) -> Vec<(String, gtk::Widget)> {
        let mut found = Vec::new();
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if widget.type_().name() == "GtkModelButton" {
                found.push((widget.property::<String>("text"), widget.clone()));
            }
            found.extend(items(&widget));
            child = widget.next_sibling();
        }
        found
    }

    /// Opens "…" and clicks `label` in it.
    fn choose(notes: &Rc<Notes>, label: &str) {
        notes.frame.more.popup();
        settle();
        let popover = notes.frame.more.popover().expect("the menu");
        let (_, item) = items(popover.upcast_ref())
            .into_iter()
            .find(|(text, _)| text == label)
            .unwrap_or_else(|| panic!("no {label} in the menu"));
        item.emit_by_name::<()>("clicked", &[]);
        settle();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn each_item_of_the_menu_over_a_note_does_its_thing() {
        // The Trash it goes to is under HOME: only ever the sandbox's made-up one.
        let home = std::env::var("HOME").unwrap();
        assert!(home.starts_with("/tmp/"), "run it in tests/look/notes.sh");
        let app = app();
        let root = std::path::PathBuf::from(home).join("menu-vault");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("One.md"), "one").unwrap();
        std::fs::write(root.join("Two.md"), "two").unwrap();
        let notes = notes(&app, &root);
        notes.window.present();
        notes.open("One.md");
        notes.show("Two.md", true);
        settle();

        choose(&notes, "Pin");
        assert!(notes.state.borrow().is_pinned("Two.md"));
        choose(&notes, "Unpin");
        assert!(!notes.state.borrow().is_pinned("Two.md"));

        typed(&notes, " saved");
        choose(&notes, "Save");
        assert_eq!(
            std::fs::read_to_string(root.join("Two.md")).unwrap(),
            "two saved"
        );

        choose(&notes, "Find");
        assert!(notes.find.bar.reveals_child());
        // The find bar's second row is Replace's.
        let replacing = || {
            let bar = notes.find.bar.child().unwrap();
            bar.last_child().unwrap().is_visible()
        };
        assert!(!replacing());
        choose(&notes, "Replace");
        assert!(replacing());

        choose(&notes, "Open a note…");
        assert!(notes.switcher.is_shown());
        assert!(!notes.switch_to_new_tab.get());
        notes.switcher.hide();
        choose(&notes, "Open in a new tab…");
        assert!(notes.switcher.is_shown());
        assert!(notes.switch_to_new_tab.get());
        notes.switcher.hide();

        assert_eq!(notes.tabs.borrow().len(), 2);
        choose(&notes, "Close tab");
        assert_eq!(*notes.tabs.borrow(), ["One.md"]);

        choose(&notes, "Move to Trash");
        assert!(!root.join("One.md").exists());
        assert_eq!(current(&notes).as_deref(), Some("Two.md"));
        // The last note gone, nothing is left to act on.
        choose(&notes, "Move to Trash");
        assert_eq!(current(&notes), None);
        assert!(!notes.frame.more.is_visible());
        assert!(!notes.frame.path.is_visible());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
