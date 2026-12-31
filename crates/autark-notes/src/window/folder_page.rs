//! The page of a folder or a tag: its name on the map with its notes lit, then those notes as paper. And what stands
//! where there is no note to show, in an empty folder or an empty vault.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use autark_common::kit;
use gtk::prelude::*;
use gtk::{glib, pango};

use super::frame::Page;
use super::home::{self, FIRST_ROWS, MORE_ROWS, Shelf};
use super::{Notes, display};
use crate::graph::{Graph, Kind};
use crate::paper::Size;

#[derive(Default)]
pub(super) struct State {
    parts: OnceCell<Parts>,
    /// The page drawn last: another one starts at its top.
    of: RefCell<Option<Page>>,
    /// The notes in the order their cards stand, and how many of them have one.
    order: RefCell<Vec<String>>,
    built: Cell<usize>,
    /// A look at whether more cards are wanted is waiting.
    asked: Cell<bool>,
}

struct Parts {
    /// The page, and what stands there when it has no note.
    scroller: gtk::ScrolledWindow,
    empty: gtk::Widget,
    graph: Rc<Graph>,
    /// The words on the map.
    name: gtk::Label,
    count: gtk::Label,
    shelf: Shelf,
}

pub(super) fn build(notes: &Rc<Notes>) -> gtk::Widget {
    let graph = Graph::new(Kind::Banner);
    let line = |class: &str| {
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(1)
            .build();
        label.add_css_class(class);
        label
    };
    let name = line("folder-name");
    let count = line("folder-count");
    // Where Home's words are on its picture.
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .width_request(220)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .margin_start(23)
        .margin_top(23)
        .build();
    words.append(&name);
    words.append(&count);
    graph.widget.add_overlay(&words);
    let shelf = Shelf::new("");
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(20)
        .margin_start(20)
        .margin_end(20)
        .margin_top(20)
        .margin_bottom(20)
        .build();
    column.append(&graph.widget);
    column.append(&shelf.whole);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&column)
        .build();
    let empty = empty(notes, false);
    empty.set_vexpand(true);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("folder-page");
    page.append(&scroller);
    page.append(&empty);

    let weak = Rc::downgrade(notes);
    graph.connect_open(move |path| {
        if let Some(notes) = weak.upgrade() {
            let new_tab = home::control_held(&notes.window);
            notes.show(&path, new_tab);
        }
    });
    let view = scroller.vadjustment();
    let weak = Rc::downgrade(notes);
    view.connect_value_changed(move |_| look_for_more(&weak));
    let weak = Rc::downgrade(notes);
    view.connect_changed(move |_| look_for_more(&weak));
    // The find bar is the note's: asked for from here, the note comes up with it.
    let weak = Rc::downgrade(notes);
    notes.find.bar.connect_reveal_child_notify(move |bar| {
        if bar.reveals_child()
            && let Some(notes) = weak.upgrade()
            && notes.stack.visible_child_name().as_deref() == Some("folder")
        {
            notes.go(Page::Note);
        }
    });

    let parts = Parts {
        scroller,
        empty,
        graph,
        name,
        count,
        shelf,
    };
    // Built once, with the window.
    let _ = notes.folder_page.parts.set(parts);
    page.upcast()
}

/// The folder or tag the list is filtered by, as a page.
fn picked(notes: &Notes) -> Option<Page> {
    let folder = notes.folder.borrow().clone().map(Page::Folder);
    folder.or_else(|| notes.tag.borrow().clone().map(Page::Tag))
}

/// Draws the page of the folder or tag picked: the notes the list would show, in its order.
pub(super) fn show(notes: &Rc<Notes>) -> bool {
    let (Some(parts), Some(page)) = (notes.folder_page.parts.get(), picked(notes)) else {
        return false;
    };
    // Left open behind, it could not be asked for again.
    if notes.find.bar.reveals_child() {
        notes.find.bar.set_reveal_child(false);
        notes.editor.find("");
    }
    parts.name.set_label(&match &page {
        Page::Tag(tag) => format!("#{tag}"),
        Page::Folder(folder) => folder.rsplit('/').next().unwrap_or(folder).to_owned(),
        _ => String::new(),
    });
    parts.shelf.clear();
    let paths = notes.shown();
    let s = if paths.len() == 1 { "" } else { "s" };
    parts.count.set_label(&format!("{} note{s}", paths.len()));
    parts.scroller.set_visible(!paths.is_empty());
    parts.empty.set_visible(paths.is_empty());
    if !paths.is_empty() {
        let lit: HashSet<String> = paths.iter().cloned().collect();
        parts.graph.light(Some(lit));
        parts.graph.show(&notes.vault.borrow(), None);
    }
    notes.folder_page.order.replace(paths);
    // The same page redrawn keeps its place.
    let drawn = notes.folder_page.built.replace(0);
    let drawn = if notes.folder_page.of.replace(Some(page.clone())) == Some(page) {
        drawn
    } else {
        parts.scroller.vadjustment().set_value(0.0);
        0
    };
    build_cards(
        notes,
        drawn.max(FIRST_ROWS * home::per_row(&parts.scroller)),
    );
    true
}

/// Makes the cards that come next in the order, until there are `upto`.
fn build_cards(notes: &Rc<Notes>, upto: usize) {
    let Some(parts) = notes.folder_page.parts.get() else {
        return;
    };
    let order = notes.folder_page.order.borrow();
    let upto = upto.min(order.len());
    for path in &order[notes.folder_page.built.get().min(upto)..upto] {
        let pinned = notes.state.borrow().is_pinned(path);
        let Some(card) = home::card(notes, path, Size::Card, pinned) else {
            continue;
        };
        parts.shelf.cards.append(&card);
        // The card takes the keyboard, not the place it stands in.
        if let Some(place) = card.parent() {
            place.set_focusable(false);
        }
    }
    notes.folder_page.built.set(upto);
}

/// Whether there are cards still to make and less than a screen of them below what is seen.
fn short(notes: &Notes) -> bool {
    let Some(parts) = notes.folder_page.parts.get() else {
        return false;
    };
    let view = parts.scroller.vadjustment();
    notes.folder_page.built.get() < notes.folder_page.order.borrow().len()
        && view.upper() - view.value() < 2.0 * view.page_size()
}

/// Makes more cards if the page has been scrolled near the end of those there are.
fn look_for_more(weak: &Weak<Notes>) {
    let Some(notes) = weak.upgrade() else { return };
    if !short(&notes) || notes.folder_page.asked.replace(true) {
        return;
    }
    let weak = weak.clone();
    // Not while the page is being laid out.
    glib::idle_add_local_once(move || {
        let Some(notes) = weak.upgrade() else { return };
        notes.folder_page.asked.set(false);
        if let Some(parts) = notes.folder_page.parts.get()
            && short(&notes)
        {
            let more = MORE_ROWS * home::per_row(&parts.scroller);
            build_cards(&notes, notes.folder_page.built.get() + more);
        }
    });
}

/// A line of the empty page, centred.
fn words(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .max_width_chars(1)
        .width_request(500)
        .build();
    label.add_css_class(class);
    label
}

/// What stands where there is no note to show: in an empty folder, or with `whole_vault` in an empty vault.
pub(super) fn empty(notes: &Rc<Notes>, whole_vault: bool) -> gtk::Widget {
    let picture = kit::picture(440);
    picture.set_valign(gtk::Align::Start);
    picture.set_hexpand(true);
    picture.set_margin_start(20);
    picture.set_margin_end(20);
    picture.set_margin_top(20);
    // A sheet of paper with nothing on it yet.
    let plus = gtk::Image::from_icon_name("list-add-symbolic");
    plus.set_pixel_size(24);
    plus.set_hexpand(true);
    let sheet = gtk::Box::builder()
        .width_request(132)
        .height_request(164)
        .halign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    sheet.add_css_class("blank-sheet");
    sheet.append(&plus);
    let title = words("No notes here yet", "no-notes");
    title.set_margin_top(28);
    let hint = words("Press + to write one.", "no-notes-hint");
    hint.set_margin_top(4);
    let new = gtk::Button::with_label("New note");
    new.add_css_class("primary");
    new.set_action_name(Some("win.new-note"));
    let ways = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    ways.set_halign(gtk::Align::Center);
    ways.set_margin_top(24);
    ways.append(&new);
    if whole_vault {
        picture.add_css_class("whole-vault");
        let other = gtk::Button::with_label("Open a folder of notes…");
        other.add_css_class("other-folder");
        other.set_action_name(Some("win.open-vault"));
        ways.append(&other);
        // It says which folder that is, which the sidebar is told of each time it changes.
        let says = move |folder: &str| {
            format!("Press + to write one. It is saved in {folder} as you type.")
        };
        hint.set_label(&says(&display(&notes.root())));
        let of = hint.clone();
        notes
            .sidebar
            .vault_label
            .connect_label_notify(move |name| of.set_label(&says(&name.label())));
    }
    let middle = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Start)
        .margin_top(56)
        .build();
    middle.append(&sheet);
    middle.append(&title);
    middle.append(&hint);
    middle.append(&ways);
    picture.add_overlay(&middle);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("empty-page");
    page.append(&picture);

    let weak = Rc::downgrade(notes);
    page.connect_map(move |_| {
        let weak = weak.clone();
        // Not while the page is being shown.
        glib::idle_add_local_once(move || {
            if let Some(notes) = weak.upgrade() {
                in_place_of_no_note(&notes);
            }
        });
    });
    page.upcast()
}

/// "No note open" is not a page any more: with notes to show, their folder, their tag or Home stands there.
fn in_place_of_no_note(notes: &Rc<Notes>) {
    if notes.stack.visible_child_name().as_deref() == Some("empty")
        && !notes.vault.borrow().notes.is_empty()
    {
        notes.go(picked(notes).unwrap_or(Page::Home));
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use gtk::glib;

    use super::super::testing::*;
    use super::*;

    const NOTES: &[(&str, &str)] = &[
        ("Garden/Beds.md", "beds #soil"),
        ("Garden/Tap.md", "tap"),
        ("Garden/Beds/Deep.md", "deep"),
        ("Trips/Boat.md", "boat #soil"),
        ("Loose.md", "loose"),
    ];

    /// The window, on screen, on a vault of `NOTES` with an empty folder beside them.
    fn window(app: &gtk::Application, name: &str) -> (Rc<Notes>, PathBuf) {
        let root = vault(name, NOTES);
        std::fs::create_dir(root.join("Someday")).unwrap();
        let notes = notes(app, &root);
        notes.window.present();
        settle();
        (notes, root)
    }

    fn child(notes: &Notes) -> String {
        notes.stack.visible_child_name().unwrap().into()
    }

    /// Every widget of the type that the page on screen shows.
    fn on_page<T: IsA<gtk::Widget>>(notes: &Notes) -> Vec<T> {
        fn walk<T: IsA<gtk::Widget>>(widget: &gtk::Widget, found: &mut Vec<T>) {
            if !widget.is_visible() {
                return;
            }
            if let Some(one) = widget.downcast_ref::<T>() {
                found.push(one.clone());
            }
            let mut next = widget.first_child();
            while let Some(widget) = next {
                walk(&widget, found);
                next = widget.next_sibling();
            }
        }
        let mut found = Vec::new();
        walk(&notes.stack.visible_child().unwrap(), &mut found);
        found
    }

    fn says(notes: &Notes, text: &str) -> bool {
        on_page::<gtk::Label>(notes)
            .iter()
            .any(|label| label.label() == text)
    }

    fn button(notes: &Notes, label: &str) -> Option<gtk::Button> {
        on_page::<gtk::Button>(notes)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(label))
    }

    fn cards(notes: &Notes) -> Vec<gtk::Button> {
        let mut found = on_page::<gtk::Button>(notes);
        found.retain(|button| button.has_css_class("paper"));
        found
    }

    /// The titles on the cards, in the order they stand.
    fn titles(notes: &Notes) -> Vec<String> {
        cards(notes)
            .iter()
            .map(|card| {
                let mut part = card.first_child();
                while let Some(widget) = part.clone() {
                    if let Some(label) = widget.downcast_ref::<gtk::Label>()
                        && label.has_css_class("paper-title")
                    {
                        return label.label().into();
                    }
                    part = widget.first_child().or_else(|| {
                        let mut at = widget;
                        loop {
                            if let Some(next) = at.next_sibling() {
                                break Some(next);
                            }
                            at = at
                                .parent()
                                .filter(|up| up != card.upcast_ref::<gtk::Widget>())?;
                        }
                    });
                }
                String::new()
            })
            .collect()
    }

    fn sorted(mut titles: Vec<String>) -> Vec<String> {
        titles.sort();
        titles
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn rows_of_cards_stand_their_spacing_apart() {
        crate::load_css();
        let paths: Vec<String> = (0..8).map(|i| format!("Garden/Note {i}.md")).collect();
        let files: Vec<(&str, &str)> = paths.iter().map(|path| (path.as_str(), "text")).collect();
        let app = app();
        let root = vault("card-rows", &files);
        let notes = notes(&app, &root);
        notes.window.set_default_size(1240, 760);
        notes.window.present();
        notes.go(Page::Folder("Garden".into()));
        let rows = || {
            let mut rows: Vec<(f32, f32)> = cards(&notes)
                .iter()
                .filter_map(|card| card.compute_bounds(&notes.window))
                .map(|at| (at.y(), at.height()))
                .collect();
            rows.dedup_by_key(|row| row.0 as i32);
            rows
        };
        let began = Instant::now();
        while began.elapsed() < Duration::from_millis(500) {
            settle();
            std::thread::sleep(Duration::from_millis(5));
        }
        let rows = rows();
        assert!(rows.len() > 1, "{rows:?}");
        let gap = rows[1].0 - (rows[0].0 + rows[0].1);
        assert!((gap - 12.0).abs() <= 1.0, "{gap} between {rows:?}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_page_shows_that_folder_only_as_the_list_filter_does() {
        let app = app();
        let (notes, root) = window(&app, "folder-only");
        notes.go(Page::Folder("Garden".into()));
        assert_eq!(child(&notes), "folder");
        assert!(says(&notes, "Garden"));
        assert!(says(&notes, "2 notes"));
        let listed: Vec<String> = notes
            .shown()
            .iter()
            .map(|path| notes.vault.borrow().get(path).unwrap().title.clone())
            .collect();
        assert_eq!(titles(&notes), listed);
        assert_eq!(sorted(titles(&notes)), ["Beds", "Tap"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_tag_page_shows_the_notes_with_the_tag_and_a_pin_puts_one_first() {
        let app = app();
        let (notes, root) = window(&app, "folder-tag");
        notes.go(Page::Tag("soil".into()));
        assert_eq!(child(&notes), "folder");
        assert!(says(&notes, "#soil"));
        assert!(says(&notes, "2 notes"));
        assert_eq!(sorted(titles(&notes)), ["Beds", "Boat"]);
        let last = titles(&notes).pop().unwrap();
        let path = if last == "Beds" {
            "Garden/Beds.md"
        } else {
            "Trips/Boat.md"
        };
        notes.toggle_pin(path);
        settle();
        assert_eq!(child(&notes), "folder");
        assert_eq!(titles(&notes)[0], last);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_card_opens_its_note() {
        let app = app();
        let (notes, root) = window(&app, "folder-card");
        notes.go(Page::Folder("Trips".into()));
        cards(&notes)[0].emit_clicked();
        assert_eq!(child(&notes), "note");
        assert_eq!(current(&notes).as_deref(), Some("Trips/Boat.md"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn plus_in_a_folder_makes_the_note_there() {
        let app = app();
        let (notes, root) = window(&app, "folder-plus");
        notes.go(Page::Folder("Trips".into()));
        notes
            .window
            .upcast_ref::<gtk::Widget>()
            .activate_action("win.new-note", None)
            .unwrap();
        assert_eq!(current(&notes).as_deref(), Some("Trips/Untitled.md"));
        assert!(root.join("Trips/Untitled.md").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn an_empty_folder_shows_the_blank_sheet_and_new_note_writes_one_there() {
        let app = app();
        let (notes, root) = window(&app, "folder-empty");
        notes.go(Page::Folder("Someday".into()));
        assert_eq!(child(&notes), "folder");
        assert!(cards(&notes).is_empty());
        assert!(says(&notes, "No notes here yet"));
        assert!(says(&notes, "Press + to write one."));
        assert!(button(&notes, "Open a folder of notes…").is_none());
        button(&notes, "New note").unwrap().emit_clicked();
        assert_eq!(current(&notes).as_deref(), Some("Someday/Untitled.md"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn an_empty_vault_offers_a_new_note_and_another_folder_and_names_its_own() {
        let app = app();
        let first = vault("folder-none", &[]);
        let second = vault("folder-none-too", &[]);
        let notes = notes(&app, &first);
        notes.window.present();
        settle();
        for root in [&first, &second] {
            if root == &second {
                notes.set_vault(root);
                settle();
            }
            assert!(says(&notes, "No notes here yet"));
            assert!(says(
                &notes,
                &format!(
                    "Press + to write one. It is saved in {} as you type.",
                    display(root)
                )
            ));
            let open = button(&notes, "Open a folder of notes…").unwrap();
            assert_eq!(open.action_name().as_deref(), Some("win.open-vault"));
            assert!(button(&notes, "New note").is_some());
        }
        std::fs::remove_dir_all(&first).unwrap();
        std::fs::remove_dir_all(&second).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn with_no_note_open_the_notes_are_shown_in_its_place() {
        let app = app();
        let (notes, root) = window(&app, "folder-nothing-open");
        for (page, stands) in [
            (Page::Home, "home"),
            (Page::Folder("Trips".into()), "folder"),
        ] {
            notes.go(page.clone());
            notes.new_note();
            settle();
            // Left untouched, the new note goes, and no note is open.
            notes.go(page);
            assert_eq!(current(&notes), None);
            notes.go(Page::Note);
            settle();
            assert_eq!(child(&notes), stands);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_big_folder_makes_cards_as_it_is_scrolled() {
        let app = app();
        let written: Vec<(String, String)> = (0..300)
            .map(|n| (format!("Big/Note {n:03}.md"), "words".to_owned()))
            .collect();
        let written: Vec<(&str, &str)> = written
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let root = vault("folder-big", &written);
        let notes = notes(&app, &root);
        notes.window.present();
        settle();
        notes.go(Page::Folder("Big".into()));
        let run_for = |time: Duration, done: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !done() && start.elapsed() < time {
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        run_for(Duration::from_millis(500), &|| false);
        let made = cards(&notes).len();
        assert!((20..=60).contains(&made), "{made} cards");
        let view = on_page::<gtk::ScrolledWindow>(&notes)[0].vadjustment();
        view.set_value(view.upper());
        run_for(Duration::from_secs(2), &|| cards(&notes).len() > made);
        assert!(cards(&notes).len() > made, "no more after scrolling");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
