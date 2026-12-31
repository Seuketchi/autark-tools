//! Home, and what the window lands on when a folder is opened: the map with a note lit, then the notes as paper, the
//! pinned ones wide. The cards are made as they are scrolled to.

use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Reverse;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use super::frame::Page;
use super::{Notes, display, folder_page, menu};
use crate::colours;
use crate::graph::{Graph, Kind};
use crate::paper::{self, Size};

/// Rows of cards made at once: enough for the first screen, then more as they are scrolled to.
pub(super) const FIRST_ROWS: usize = 4;
pub(super) const MORE_ROWS: usize = 2;

#[derive(Default)]
pub(super) struct State {
    parts: OnceCell<Parts>,
    /// The notes in the order their cards stand: the pinned ones, then the rest, the newest first.
    order: RefCell<Vec<String>>,
    /// How many of them are pinned, and how many have a card.
    pinned: Cell<usize>,
    built: Cell<usize>,
    /// A look at whether more cards are wanted is waiting.
    asked: Cell<bool>,
}

struct Parts {
    /// The page, and what stands there when the vault has no note.
    scroller: gtk::ScrolledWindow,
    empty: gtk::Widget,
    graph: Rc<Graph>,
    /// The banner's words: the lit note's title, its folder and time, and how much is on the map.
    title: gtk::Label,
    place: gtk::Label,
    count: gtk::Label,
    /// The note the banner is on.
    lit: RefCell<Option<String>>,
    pinned: Shelf,
    others: Shelf,
}

/// A heading and its cards.
pub(super) struct Shelf {
    pub(super) whole: gtk::Box,
    pub(super) cards: gtk::FlowBox,
}

impl Shelf {
    /// With no words for a heading it has none to show.
    pub(super) fn new(heading: &str) -> Self {
        let heading = gtk::Label::builder()
            .visible(!heading.is_empty())
            .label(heading)
            .xalign(0.0)
            .accessible_role(gtk::AccessibleRole::Heading)
            .build();
        heading.add_css_class("shelf-heading");
        let cards = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(12)
            .row_spacing(12)
            .max_children_per_line(100)
            // Cards keep their drawn size and spacing: what is left of a row stays at its end, and what is left
            // under the rows stays under them.
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .build();
        let whole = gtk::Box::new(gtk::Orientation::Vertical, 10);
        whole.append(&heading);
        whole.append(&cards);
        Self { whole, cards }
    }

    /// Takes the cards away, and any menu still open on one.
    pub(super) fn clear(&self) {
        while let Some(child) = self.cards.first_child() {
            let card = child
                .downcast_ref::<gtk::FlowBoxChild>()
                .and_then(|child| child.child());
            let mut part = card.and_then(|card| card.first_child());
            while let Some(widget) = part {
                part = widget.next_sibling();
                if widget.is::<gtk::Popover>() {
                    widget.unparent();
                }
            }
            self.cards.remove(&child);
        }
    }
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
    let title = line("lit-title");
    let place = line("lit-place");
    let open = gtk::Button::with_label("Open note");
    open.add_css_class("primary");
    open.add_css_class("open-lit");
    open.set_halign(gtk::Align::Start);
    open.set_margin_top(10);
    // As drawn, 24 px in from the picture's edge, of which its border is one.
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .width_request(220)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .margin_start(23)
        .margin_top(23)
        .build();
    words.append(&title);
    words.append(&place);
    words.append(&open);
    let count = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .valign(gtk::Align::End)
        .margin_start(23)
        .margin_bottom(23)
        .build();
    count.add_css_class("map-count");
    graph.widget.add_overlay(&words);
    graph.widget.add_overlay(&count);

    let pinned = Shelf::new("Pinned");
    let others = Shelf::new("Notes");
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(20)
        .margin_start(20)
        .margin_end(20)
        .margin_top(20)
        .margin_bottom(20)
        .build();
    column.append(&graph.widget);
    column.append(&pinned.whole);
    column.append(&others.whole);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&column)
        .build();
    let empty = folder_page::empty(notes, true);
    empty.set_vexpand(true);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("home-page");
    page.append(&scroller);
    page.append(&empty);

    let weak = Rc::downgrade(notes);
    graph.connect_open(move |path| {
        if let Some(notes) = weak.upgrade() {
            press(&notes, &path, control_held(&notes.window));
        }
    });
    let weak = Rc::downgrade(notes);
    graph.connect_hover(move |pointed| {
        if let Some(notes) = weak.upgrade() {
            light(
                &notes,
                pointed.as_ref().map(|(path, _)| path.as_str()),
                false,
            );
        }
    });
    let weak = Rc::downgrade(notes);
    open.connect_clicked(move |open| {
        let Some(notes) = weak.upgrade() else { return };
        let lit = notes
            .home
            .parts
            .get()
            .and_then(|parts| parts.lit.borrow().clone());
        if let Some(path) = lit {
            press(&notes, &path, control_held(open));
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
            && notes.stack.visible_child_name().as_deref() == Some("home")
        {
            notes.go(Page::Note);
        }
    });

    let parts = Parts {
        scroller,
        empty,
        graph,
        title,
        place,
        count,
        lit: RefCell::default(),
        pinned,
        others,
    };
    // Built once, with the window.
    let _ = notes.home.parts.set(parts);
    page.upcast()
}

/// Draws Home as the notes are now, as far down as it had been drawn.
pub(super) fn show(notes: &Rc<Notes>) -> bool {
    let Some(parts) = notes.home.parts.get() else {
        return false;
    };
    // Left open behind, it could not be asked for again.
    if notes.find.bar.reveals_child() {
        notes.find.bar.set_reveal_child(false);
        notes.editor.find("");
    }
    parts.pinned.clear();
    parts.others.clear();
    {
        let vault = notes.vault.borrow();
        let state = notes.state.borrow();
        let mut all: Vec<_> = vault.notes.iter().collect();
        all.sort_by_key(|note| (!state.is_pinned(&note.path), Reverse(note.modified)));
        let pinned = all
            .iter()
            .filter(|note| state.is_pinned(&note.path))
            .count();
        notes.home.pinned.set(pinned);
        parts.pinned.whole.set_visible(pinned > 0);
        parts.others.whole.set_visible(all.len() > pinned);
        parts.scroller.set_visible(!all.is_empty());
        parts.empty.set_visible(all.is_empty());
        let order = all.into_iter().map(|note| note.path.clone()).collect();
        notes.home.order.replace(order);
    }
    let drawn = notes.home.built.replace(0);
    build_cards(notes, drawn.max(FIRST_ROWS * per_row(&parts.scroller)));
    light(notes, None, true);
    let (count, links) = parts.graph.counts();
    let s = |n: usize| if n == 1 { "" } else { "s" };
    parts.count.set_label(&format!(
        "{count} note{}, {links} link{}",
        s(count),
        s(links)
    ));
    true
}

/// A folder just opened: Home, with the note last written in behind it, one press away.
pub(super) fn land(notes: &Rc<Notes>) {
    notes.home.built.set(0);
    if let Some(parts) = notes.home.parts.get() {
        parts.scroller.vadjustment().set_value(0.0);
    }
    // A card about a folder that had gone says nothing of this one, if it is there.
    if notes.vault.borrow().root.is_dir() && notes.save_error.take().is_some() {
        notes.hide_failed();
    }
    put_behind(notes);
    notes.refresh_tabs();
    notes.go(Page::Home);
}

/// Puts the remembered note, or the first one, in the editor and its tab without leaving Home. Unlike opening it, this
/// writes nothing.
fn put_behind(notes: &Rc<Notes>) {
    let remembered = notes
        .state
        .borrow()
        .open
        .clone()
        .filter(|path| notes.vault.borrow().get(path).is_some());
    let Some(path) = remembered.or_else(|| notes.shown().first().cloned()) else {
        return;
    };
    let (title, text) = {
        let vault = notes.vault.borrow();
        let Some(note) = vault.get(&path) else { return };
        (note.title.clone(), note.text.clone())
    };
    {
        let mut tabs = notes.tabs.borrow_mut();
        let index = match tabs.iter().position(|tab| *tab == path) {
            Some(index) => index,
            None => {
                match tabs.first_mut() {
                    Some(first) => first.clone_from(&path),
                    None => tabs.push(path.clone()),
                }
                0
            }
        };
        notes.tab.set(index);
        let mut state = notes.state.borrow_mut();
        state.open = Some(path.clone());
        state.tabs.clone_from(&tabs);
    }
    notes.current.replace(Some(path.clone()));
    notes.last_read.replace(text.clone());
    let full = notes.vault.borrow().full_path(&path);
    notes.mode.set(crate::save::mode_of(&full, 0o600));
    notes.editor.load(&title, &text);
    let root = display(&notes.vault.borrow().root);
    notes.frame.path.set_label(&format!("{root}/{path}"));
    notes.refresh_backlinks();
}

/// Puts the banner and the map on the note pointed at, or with nothing pointed at on the note behind the page, the
/// newest if there is none.
fn light(notes: &Rc<Notes>, pointed: Option<&str>, redraw: bool) {
    let Some(parts) = notes.home.parts.get() else {
        return;
    };
    let vault = notes.vault.borrow();
    let current = notes.current.borrow();
    let note = pointed
        .or(current.as_deref())
        .and_then(|path| vault.get(path))
        .or_else(|| vault.notes.iter().max_by_key(|note| note.modified));
    let path = note.map(|note| note.path.clone());
    if let Some(note) = note {
        parts.title.set_label(&note.title);
        parts.place.set_label(&format!(
            "{} · {}",
            colours::name(&note.folder),
            paper::when(note.modified)
        ));
    }
    // Pointing only moves the light: the map is not gone through again, link by link, for each card passed over.
    if redraw {
        parts.graph.show(&vault, path.as_deref());
    } else {
        parts.graph.set_current(path.as_deref());
    }
    parts.lit.replace(path);
}

/// What pressing a card, a dot or "Open note" does: opens the note, with Ctrl in a tab of its own.
fn press(notes: &Rc<Notes>, path: &str, new_tab: bool) {
    notes.show(path, new_tab);
}

pub(super) fn control_held(widget: &impl IsA<gtk::Widget>) -> bool {
    widget
        .display()
        .default_seat()
        .and_then(|seat| seat.keyboard())
        .is_some_and(|keys| {
            keys.modifier_state()
                .contains(gdk::ModifierType::CONTROL_MASK)
        })
}

/// How many cards go in a row of a page as wide as `scroller`.
pub(super) fn per_row(scroller: &gtk::ScrolledWindow) -> usize {
    // A card and the space after it; five until the page has a width.
    (scroller.width() as usize / 196).max(5)
}

/// Makes the cards that come next in the order, until there are `upto`.
fn build_cards(notes: &Rc<Notes>, upto: usize) {
    let Some(parts) = notes.home.parts.get() else {
        return;
    };
    let order = notes.home.order.borrow();
    let pinned = notes.home.pinned.get();
    let upto = upto.min(order.len());
    for at in notes.home.built.get()..upto {
        let (shelf, size) = if at < pinned {
            (&parts.pinned, Size::Wide)
        } else {
            (&parts.others, Size::Card)
        };
        let Some(card) = card(notes, &order[at], size, at < pinned) else {
            continue;
        };
        point_at(notes, &card, &order[at]);
        shelf.cards.append(&card);
        // The card takes the keyboard, not the place it stands in.
        if let Some(place) = card.parent() {
            place.set_focusable(false);
        }
    }
    notes.home.built.set(upto);
}

/// The paper card of the note at `path`, with what pressing and right-clicking it do.
pub(super) fn card(notes: &Rc<Notes>, path: &str, size: Size, pinned: bool) -> Option<gtk::Button> {
    let card = {
        let vault = notes.vault.borrow();
        paper::card(&vault, vault.get(path)?, size, pinned)
    };
    let (weak, to) = (Rc::downgrade(notes), path.to_owned());
    card.connect_clicked(move |card| {
        if let Some(notes) = weak.upgrade() {
            press(&notes, &to, control_held(card));
        }
    });
    let menu_at = {
        let (weak, path) = (Rc::downgrade(notes), path.to_owned());
        move |card: Option<gtk::Widget>| {
            if let (Some(notes), Some(card)) = (weak.upgrade(), card) {
                menu::for_note(&notes, &card, &path, None);
            }
        }
    };
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let at = menu_at.clone();
    click.connect_pressed(move |click, _, _, _| at(click.widget()));
    card.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |keys, key, _, held| {
        let asked = key == gdk::Key::Menu
            || (key == gdk::Key::F10 && held.contains(gdk::ModifierType::SHIFT_MASK));
        if !asked {
            return glib::Propagation::Proceed;
        }
        menu_at(keys.widget());
        glib::Propagation::Stop
    });
    card.add_controller(keys);

    Some(card)
}

/// Pointing at a card, or giving it the keyboard, puts the banner on its note.
fn point_at(notes: &Rc<Notes>, card: &gtk::Button, path: &str) {
    let point = {
        let (weak, path) = (Rc::downgrade(notes), path.to_owned());
        move |on: bool| {
            if let Some(notes) = weak.upgrade() {
                light(&notes, on.then_some(path.as_str()), false);
            }
        }
    };
    let pointer = gtk::EventControllerMotion::new();
    let (enter, leave) = (point.clone(), point.clone());
    pointer.connect_enter(move |_, _, _| enter(true));
    pointer.connect_leave(move |_| leave(false));
    card.add_controller(pointer);
    let focus = gtk::EventControllerFocus::new();
    let (enter, leave) = (point.clone(), point);
    focus.connect_enter(move |_| enter(true));
    focus.connect_leave(move |_| leave(false));
    card.add_controller(focus);
}

/// Whether there are cards still to make and less than a screen of them below what is seen.
fn short(notes: &Notes) -> bool {
    let Some(parts) = notes.home.parts.get() else {
        return false;
    };
    let view = parts.scroller.vadjustment();
    notes.home.built.get() < notes.home.order.borrow().len()
        && view.upper() - view.value() < 2.0 * view.page_size()
}

/// Makes more cards if the page has been scrolled near the end of those there are.
fn look_for_more(weak: &Weak<Notes>) {
    let Some(notes) = weak.upgrade() else { return };
    if !short(&notes) || notes.home.asked.replace(true) {
        return;
    }
    let weak = weak.clone();
    // Not while the page is being laid out.
    glib::idle_add_local_once(move || {
        let Some(notes) = weak.upgrade() else { return };
        notes.home.asked.set(false);
        if let Some(parts) = notes.home.parts.get()
            && short(&notes)
        {
            build_cards(
                &notes,
                notes.home.built.get() + MORE_ROWS * per_row(&parts.scroller),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant, SystemTime};

    use super::super::testing::*;
    use super::*;
    use crate::vault::Vault;

    const NOTES: &[(&str, &str)] = &[
        ("Garden/One.md", "first, then [[Two]]"),
        ("Two.md", "- [ ] a task"),
        ("Three.md", "third"),
    ];

    /// A vault of `NOTES` that was last on Two, with Three in a tab before it.
    fn kept(name: &str) -> PathBuf {
        let root = vault(name, NOTES);
        let state = "open = \"Two.md\"\ntabs = [\"Three.md\", \"Two.md\"]\n";
        std::fs::create_dir(root.join(".autark-notes")).unwrap();
        std::fs::write(root.join(".autark-notes/state.toml"), state).unwrap();
        root
    }

    fn child(notes: &Notes) -> String {
        notes.stack.visible_child_name().unwrap().into()
    }

    fn parts(notes: &Notes) -> &Parts {
        notes.home.parts.get().expect("Home")
    }

    /// The cards there are, the pinned ones first.
    fn cards(notes: &Notes) -> Vec<gtk::Button> {
        let mut found = Vec::new();
        for shelf in [&parts(notes).pinned, &parts(notes).others] {
            let mut next = shelf.cards.first_child();
            while let Some(place) = next {
                found.push(place.first_child().and_downcast().expect("a card"));
                next = place.next_sibling();
            }
        }
        found
    }

    fn card_of(notes: &Notes, path: &str) -> gtk::Button {
        let order = notes.home.order.borrow();
        let at = order.iter().position(|one| one == path).expect("a note");
        cards(notes).swap_remove(at)
    }

    fn controllers<T: IsA<glib::Object>>(widget: &impl IsA<gtk::Widget>) -> Vec<T> {
        let all = widget.observe_controllers();
        (0..all.n_items())
            .filter_map(|at| all.item(at).and_downcast())
            .collect()
    }

    fn run_for(time: Duration, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() && start.elapsed() < time {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Every file and folder under `dir`, with what it holds and when it was written.
    fn everything(dir: &Path) -> Vec<(PathBuf, Vec<u8>, SystemTime)> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let written = entry.metadata().unwrap().modified().unwrap();
            if path.is_dir() {
                found.extend(everything(&path));
                found.push((path, Vec::new(), written));
            } else {
                let holds = std::fs::read(&path).unwrap();
                found.push((path, holds, written));
            }
        }
        found.sort();
        found
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_opens_on_home_with_the_tabs_it_had_and_the_last_note_behind() {
        let app = app();
        let root = kept("home-lands");
        let notes = notes(&app, &root);
        assert_eq!(child(&notes), "home");
        assert_eq!(notes.frame.note_view.label().as_deref(), Some("Notes"));
        assert_eq!(*notes.tabs.borrow(), ["Three.md", "Two.md"]);
        assert_eq!(notes.tab.get(), 1);
        assert_eq!(current(&notes).as_deref(), Some("Two.md"));
        assert_eq!(parts(&notes).title.label(), "Two");
        assert_eq!(parts(&notes).count.label(), "3 notes, 1 link");
        notes.go(Page::Note);
        assert_eq!(child(&notes), "note");
        assert_eq!(notes.editor.text(), "- [ ] a task");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn opening_home_writes_nothing_to_the_vault() {
        let app = app();
        // A name with spaces round it, which leaving its page must not take off.
        let spaced = vault(
            "home-reads",
            &[(" Spaced .md", "spaces"), ("Two.md", "two")],
        );
        std::fs::create_dir(spaced.join(".autark-notes")).unwrap();
        let state = "open = \" Spaced .md\"\n";
        std::fs::write(spaced.join(".autark-notes/state.toml"), state).unwrap();
        // And one Notes has never been in, which has no state of its own yet.
        for root in [spaced, vault("home-reads-new", NOTES)] {
            let before = everything(&root);
            let notes = notes(&app, &root);
            notes.window.present();
            settle();
            rescanned(&notes);
            settle();
            assert_eq!(everything(&root), before);
            notes.window.destroy();
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn of_640_notes_about_two_screens_of_cards_are_made_and_more_as_you_scroll() {
        let app = app();
        crate::load_css();
        let written: Vec<(String, String)> = (0..640)
            .map(|n| {
                let next = (n + 1) % 640;
                (format!("Note {n:03}.md"), format!("To [[Note {next:03}]]."))
            })
            .collect();
        let written: Vec<(&str, &str)> = written
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        // The first window of a process waits for the renderer's shaders, whatever it shows: 0.75 s in the look sandbox,
        // where their cache is always empty. A little folder pays for it, so that what is timed is these notes.
        let first = notes(&app, &vault("home-few", NOTES));
        first.window.present();
        settle();
        first.window.destroy();
        settle();
        let root = vault("home-many", &written);
        let start = Instant::now();
        drop(Vault::scan(&root));
        let read = start.elapsed();
        let start = Instant::now();
        let notes = notes(&app, &root);
        notes.window.present();
        settle();
        let shown = start.elapsed().saturating_sub(read);
        assert!(
            shown < Duration::from_millis(500),
            "{shown:?} after the read"
        );

        run_for(Duration::from_millis(500), || false);
        let made = cards(&notes).len();
        assert!((20..=60).contains(&made), "{made} cards");
        let view = parts(&notes).scroller.vadjustment();
        view.set_value(view.upper());
        run_for(Duration::from_secs(2), || cards(&notes).len() > made);
        assert!(cards(&notes).len() > made, "no more after scrolling");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_card_opens_its_note_and_with_ctrl_in_a_new_tab() {
        let app = app();
        let root = kept("home-press");
        let notes = notes(&app, &root);
        press(&notes, "Garden/One.md", true);
        assert_eq!(child(&notes), "note");
        assert_eq!(
            *notes.tabs.borrow(),
            ["Three.md", "Two.md", "Garden/One.md"]
        );
        notes.go(Page::Home);
        card_of(&notes, "Two.md").emit_clicked();
        assert_eq!(child(&notes), "note");
        assert_eq!(current(&notes).as_deref(), Some("Two.md"));
        assert_eq!(notes.tabs.borrow().len(), 3);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_right_click_on_a_card_gives_pin_and_trash_and_home_shows_the_pin() {
        let app = app();
        let root = kept("home-menu");
        let notes = notes(&app, &root);
        notes.window.present();
        settle();
        assert!(!parts(&notes).pinned.whole.is_visible());
        let card = card_of(&notes, "Three.md");
        let right = controllers::<gtk::GestureClick>(&card)
            .into_iter()
            .find(|click| click.button() == gdk::BUTTON_SECONDARY)
            .expect("a right click");
        right.emit_by_name::<()>("pressed", &[&1i32, &1.0f64, &1.0f64]);
        settle();
        let mut part = card.first_child();
        while let Some(widget) = part.clone().filter(|widget| !widget.is::<gtk::Popover>()) {
            part = widget.next_sibling();
        }
        let menu = part.and_downcast::<gtk::Popover>().expect("the menu");
        let items = menu.child().unwrap();
        let pin: gtk::Button = items.first_child().and_downcast().unwrap();
        let trash: gtk::Button = items.last_child().and_downcast().unwrap();
        assert_eq!(pin.label().as_deref(), Some("Pin"));
        assert_eq!(trash.label().as_deref(), Some("Move to Trash"));
        pin.emit_clicked();
        settle();
        assert!(notes.state.borrow().is_pinned("Three.md"));
        assert_eq!(child(&notes), "home");
        assert!(parts(&notes).pinned.whole.is_visible());
        assert_eq!(notes.home.order.borrow()[0], "Three.md");
        assert_eq!(cards(&notes).len(), 3);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn pointing_at_a_card_puts_the_banner_on_its_note() {
        let app = app();
        let root = kept("home-point");
        let notes = notes(&app, &root);
        let card = card_of(&notes, "Three.md");
        let pointers = controllers::<gtk::EventControllerMotion>(&card);
        for pointer in &pointers {
            pointer.emit_by_name::<()>("enter", &[&1.0f64, &1.0f64]);
        }
        assert_eq!(parts(&notes).title.label(), "Three");
        for pointer in &pointers {
            pointer.emit_by_name::<()>("leave", &[]);
        }
        assert_eq!(parts(&notes).title.label(), "Two");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn what_needs_the_note_or_its_list_brings_them_up_from_home() {
        let app = app();
        let root = kept("home-leaves");
        let notes = notes(&app, &root);
        notes.window.present();
        settle();
        notes.show_find(false);
        assert_eq!(child(&notes), "note");
        assert!(notes.find.bar.reveals_child());
        notes.go(Page::Home);
        assert!(!notes.find.bar.reveals_child());
        notes.go(Page::Folder("Garden".into()));
        assert_ne!(child(&notes), "home");
        notes.go(Page::Home);
        notes.go(Page::Search("third".into()));
        assert_ne!(child(&notes), "home");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_card_about_a_folder_that_had_gone_does_not_follow_to_the_next() {
        let app = app();
        let root = kept("home-card");
        let notes = notes(&app, &root);
        notes.save_error.replace(Some("Gone.".to_owned()));
        notes.show_failed("Not saved", "Gone.");
        land(&notes);
        assert!(notes.save_error.borrow().is_none());
        assert!(!notes.cards.alert.reveals_child());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn an_empty_vault_shows_the_empty_page() {
        let app = app();
        let root = vault("home-empty", &[]);
        let notes = notes(&app, &root);
        assert_eq!(child(&notes), "home");
        assert!(parts(&notes).empty.get_visible());
        assert!(!parts(&notes).scroller.get_visible());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
