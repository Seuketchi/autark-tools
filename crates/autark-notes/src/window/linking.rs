//! Links in the note: following them, offering notes as a `[[` is typed, and showing the note a pointed-at link goes
//! to.
//!
//! The list and the card hang from the scroller around the text, not from the text: a click in a popover reaches the
//! widgets around it, and the text would take a click on a row for one on the words under it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use super::Notes;
use crate::colours;
use crate::markdown;
use crate::paper;
use crate::switcher;
use crate::vault::Vault;

/// How many notes are offered at once.
const OFFERED: usize = 5;
/// A pointer's rest on a link before its note is shown.
const REST: Duration = Duration::from_millis(400);

/// A row of the list at the cursor.
#[derive(Debug, PartialEq)]
enum Offer {
    /// A note there is, and the words between the brackets that link to it.
    Note {
        link: String,
        title: String,
        folder: String,
    },
    /// A note not made yet, by the name typed.
    Create(String),
}

impl Offer {
    fn link(&self) -> &str {
        match self {
            Self::Note { link, .. } => link,
            Self::Create(name) => name,
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    /// The list at the cursor, what its rows offer, and which one Enter would take.
    list: RefCell<Option<gtk::Popover>>,
    offers: RefCell<Vec<Offer>>,
    picked: Cell<usize>,
    /// Where the `[[` the list is open for begins, and the one whose list Escape closed.
    at: Cell<usize>,
    dismissed: Cell<Option<usize>>,
    /// The text is changing.
    typing: Cell<bool>,
    /// The card of the pointed-at link, and the wait for it.
    resting: RefCell<Option<glib::SourceId>>,
    card: RefCell<Option<gtk::Popover>>,
}

pub(super) fn connect(notes: &Rc<Notes>) {
    let weak = Rc::downgrade(notes);
    notes.editor.connect_link(move |target, new_tab| {
        if let Some(notes) = weak.upgrade() {
            notes.follow(&target, new_tab);
        }
    });
    let scroller = &notes.editor.widget;
    let view = &notes.editor.view;

    // It takes no focus, so the typing goes on under it.
    let list = gtk::Popover::builder()
        .has_arrow(false)
        .autohide(false)
        .can_focus(false)
        .position(gtk::PositionType::Bottom)
        .halign(gtk::Align::Start)
        .build();
    list.add_css_class("link-offers");
    list.set_parent(scroller);
    list.set_offset(-8, 6);
    notes.linking.list.replace(Some(list.clone()));
    scroller.connect_destroy(move |_| list.unparent());

    let weak = Rc::downgrade(notes);
    notes.editor.connect_bracket(move |open| {
        if let Some(notes) = weak.upgrade() {
            notes.offer(open.map(|(typed, _)| typed));
        }
    });
    let weak = Rc::downgrade(notes);
    notes.editor.connect_point(move |link| {
        if let Some(notes) = weak.upgrade() {
            notes.point(link);
        }
    });

    // Set while the text changes, which is when the editor reports what was typed.
    let buffer = &notes.editor.buffer;
    let weak = Rc::downgrade(notes);
    buffer.connect_insert_text(move |_, _, _| {
        if let Some(notes) = weak.upgrade() {
            notes.linking.typing.set(true);
        }
    });
    let weak = Rc::downgrade(notes);
    buffer.connect_delete_range(move |_, _, _| {
        if let Some(notes) = weak.upgrade() {
            notes.linking.typing.set(true);
        }
    });
    let weak = Rc::downgrade(notes);
    buffer.connect_changed(move |_| {
        if let Some(notes) = weak.upgrade() {
            notes.linking.typing.set(false);
        }
    });

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(notes);
    keys.connect_key_pressed(move |_, key, _, held| {
        weak.upgrade().map_or(glib::Propagation::Proceed, |notes| {
            notes.offer_key(key, held)
        })
    });
    view.add_controller(keys);

    let weak = Rc::downgrade(notes);
    scroller.vadjustment().connect_value_changed(move |_| {
        let Some(notes) = weak.upgrade() else { return };
        notes.unpeek();
        // The list follows the cursor once the text is where the scroll put it.
        let weak = weak.clone();
        glib::idle_add_local_once(move || {
            let Some(notes) = weak.upgrade() else { return };
            let list = notes.linking.list.borrow().clone();
            if let Some(list) = list.filter(|list| list.is_visible()) {
                notes.place_offers(&list);
                list.present();
            }
        });
    });
    let weak = Rc::downgrade(notes);
    view.connect_unmap(move |_| {
        if let Some(notes) = weak.upgrade() {
            notes.close_offers();
            notes.unpeek();
        }
    });
}

/// What is offered for the name typed so far: the notes it ranks first, but for the `open` one, then to create it
/// unless it names a note already.
fn offers(vault: &Vault, open: Option<&str>, typed: &str) -> Vec<Offer> {
    let typed = typed.trim();
    let mut offers: Vec<Offer> = switcher::rank(&vault.notes, typed)
        .into_iter()
        // A link's own marks cannot be part of a name in it.
        .filter(|note| {
            Some(note.path.as_str()) != open && !note.path.contains(['[', ']', '|', '#'])
        })
        .take(OFFERED)
        .map(|note| {
            // By its title, unless a link by that name goes to another note.
            let by_title = vault
                .resolve(&note.title)
                .is_some_and(|found| found.path == note.path);
            Offer::Note {
                link: if by_title {
                    note.title.clone()
                } else {
                    note.path.trim_end_matches(".md").to_owned()
                },
                title: note.title.clone(),
                folder: note.folder.clone(),
            }
        })
        .collect();
    // A name that starts with a dot makes no note.
    if !typed.is_empty() && !typed.starts_with('.') && vault.resolve(typed).is_none() {
        offers.push(Offer::Create(typed.to_owned()));
    }
    offers
}

/// A row: the note's folder dot, title and folder, or a plus and the name to create.
fn row(vault: &Vault, offer: &Offer) -> gtk::Button {
    let face = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let words = |words: &str| {
        gtk::Label::builder()
            .label(words)
            .xalign(0.0)
            .hexpand(true)
            .max_width_chars(1)
            .ellipsize(pango::EllipsizeMode::End)
            .build()
    };
    let says = match offer {
        Offer::Note { title, folder, .. } => {
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.add_css_class("folder-dot");
            dot.add_css_class(colours::of(&vault.folders, folder).class());
            dot.set_valign(gtk::Align::Center);
            face.append(&dot);
            face.append(&words(title));
            let name = gtk::Label::new(Some(folder));
            name.add_css_class("folder-name");
            face.append(&name);
            if folder.is_empty() {
                title.clone()
            } else {
                format!("{title}, {folder}")
            }
        }
        Offer::Create(name) => {
            let plus = gtk::Image::from_icon_name("list-add-symbolic");
            plus.set_pixel_size(16);
            // As wide as a dot and its space.
            plus.set_margin_start(-3);
            plus.set_margin_end(-3);
            let says = format!("Create “{name}”");
            face.append(&plus);
            face.append(&words(&says));
            says
        }
    };
    let row = gtk::Button::builder()
        .child(&face)
        .focus_on_click(false)
        .build();
    row.update_property(&[gtk::accessible::Property::Label(&says)]);
    row
}

impl Notes {
    /// A `[[` is being typed into, with this much of a name, or the cursor has left one.
    fn offer(self: &Rc<Self>, typed: Option<String>) {
        let linking = &self.linking;
        let Some(typed) = typed else {
            linking.dismissed.set(None);
            self.close_offers();
            return;
        };
        let Some(list) = linking.list.borrow().clone() else {
            return;
        };
        let cursor = self.editor.buffer.cursor_position() as usize;
        let Some((at, _)) = markdown::open_link(&self.editor.text(), cursor) else {
            return;
        };
        // A list opens as a name is typed, not as the cursor passes through a link: Up and Down must still move it.
        let open_here = list.is_visible() && linking.at.get() == at;
        if !open_here && !linking.typing.get() {
            self.close_offers();
            return;
        }
        if linking.dismissed.get() == Some(at) {
            return;
        }
        linking.dismissed.set(None);

        let vault = self.vault.borrow();
        let offers = offers(&vault, self.current.borrow().as_deref(), &typed);
        if offers.is_empty() {
            self.close_offers();
            return;
        }
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        // The list is 250 wide with its padding and line.
        rows.set_size_request(238, -1);
        for (i, offer) in offers.iter().enumerate() {
            if i > 0 && matches!(offer, Offer::Create(_)) {
                rows.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            let row = row(&vault, offer);
            let weak = Rc::downgrade(self);
            row.connect_clicked(move |_| {
                if let Some(notes) = weak.upgrade() {
                    notes.take_offer(i);
                }
            });
            rows.append(&row);
        }
        drop(vault);
        linking.at.set(at);
        linking.offers.replace(offers);
        list.set_child(Some(&rows));
        self.pick_offer(0);
        self.place_offers(&list);
        list.popup();
    }

    /// Offers the notes for the brackets just put in by hand, before a letter is typed.
    pub(super) fn offer_at_cursor(self: &Rc<Self>) {
        self.linking.typing.set(true);
        self.offer(Some(String::new()));
        self.linking.typing.set(false);
    }

    /// Puts the list under the cursor.
    fn place_offers(&self, list: &gtk::Popover) {
        let view = &self.editor.view;
        let buffer = &self.editor.buffer;
        let at = view.iter_location(&buffer.iter_at_offset(buffer.cursor_position()));
        let (x, y) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, at.x(), at.y());
        if let Some(at) = self.in_scroller(gdk::Rectangle::new(x, y, 1, at.height())) {
            list.set_pointing_to(Some(&at));
        }
    }

    /// A rectangle of the text view's, as the scroller around it has it.
    fn in_scroller(&self, at: gdk::Rectangle) -> Option<gdk::Rectangle> {
        let corner = gtk::graphene::Point::new(at.x() as f32, at.y() as f32);
        let corner = self
            .editor
            .view
            .compute_point(&self.editor.widget, &corner)?;
        Some(gdk::Rectangle::new(
            corner.x() as i32,
            corner.y() as i32,
            at.width(),
            at.height(),
        ))
    }

    fn close_offers(&self) {
        if let Some(list) = &*self.linking.list.borrow() {
            list.popdown();
        }
    }

    /// The row Enter would take.
    fn pick_offer(&self, index: usize) {
        self.linking.picked.set(index);
        let Some(list) = self.linking.list.borrow().clone() else {
            return;
        };
        let mut child = list.child().and_then(|rows| rows.first_child());
        let mut i = 0;
        while let Some(widget) = child {
            child = widget.next_sibling();
            if !widget.is::<gtk::Button>() {
                continue;
            }
            if i == index {
                widget.add_css_class("selected");
            } else {
                widget.remove_css_class("selected");
            }
            i += 1;
        }
    }

    /// Writes the row's link where the name is being typed. A note to create is made when the link is clicked, as any
    /// link's is.
    fn take_offer(&self, index: usize) {
        let link = self
            .linking
            .offers
            .borrow()
            .get(index)
            .map(|offer| offer.link().to_owned());
        let Some(link) = link else { return };
        self.close_offers();
        self.editor.complete(&link);
    }

    /// The arrows, Enter, Tab and Escape, while the list is open; Escape leaves what was typed.
    fn offer_key(&self, key: gdk::Key, held: gdk::ModifierType) -> glib::Propagation {
        let open = self
            .linking
            .list
            .borrow()
            .as_ref()
            .is_some_and(|list| list.is_visible());
        let others = gdk::ModifierType::SHIFT_MASK
            | gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK;
        if !open || held.intersects(others) {
            return glib::Propagation::Proceed;
        }
        let count = self.linking.offers.borrow().len();
        let picked = self.linking.picked.get();
        match key {
            gdk::Key::Down => self.pick_offer((picked + 1) % count),
            gdk::Key::Up => self.pick_offer((picked + count - 1) % count),
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter | gdk::Key::Tab => {
                self.take_offer(picked)
            }
            gdk::Key::Escape => {
                self.linking.dismissed.set(Some(self.linking.at.get()));
                self.close_offers();
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    /// The pointer has come to a link to a note, at this place in the text view, or is off it.
    fn point(self: &Rc<Self>, link: Option<(String, gdk::Rectangle)>) {
        self.unpeek();
        self.light_link(link.as_ref().map(|(name, _)| name.as_str()));
        let Some((name, at)) = link else { return };
        // A note not made yet has nothing to show.
        let Some(path) = self
            .vault
            .borrow()
            .resolve(&name)
            .map(|note| note.path.clone())
        else {
            return;
        };
        let weak = Rc::downgrade(self);
        let wait = glib::timeout_add_local_once(REST, move || {
            let Some(notes) = weak.upgrade() else { return };
            notes.linking.resting.take();
            let Some(at) = notes.in_scroller(at) else {
                return;
            };
            let card = paper::peek(&notes.vault.borrow(), &path, &notes.editor.widget, &at);
            notes.linking.card.replace(Some(card));
        });
        self.linking.resting.replace(Some(wait));
    }

    /// Puts away the card, and the one a resting pointer was about to get.
    fn unpeek(&self) {
        if let Some(wait) = self.linking.resting.take() {
            wait.remove();
        }
        if let Some(card) = self.linking.card.take() {
            card.popdown();
            card.unparent();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Instant;

    use super::super::testing::{app, notes, settle, vault};
    use super::*;

    fn titles(offers: &[Offer]) -> Vec<String> {
        offers
            .iter()
            .map(|offer| match offer {
                Offer::Note { title, .. } => title.clone(),
                Offer::Create(name) => format!("+{name}"),
            })
            .collect()
    }

    #[test]
    fn offers_leave_out_the_open_note_and_names_a_link_cannot_hold() {
        let root = vault(
            "offers",
            &[("Soil.md", ""), ("Soil #2.md", ""), ("Sowing.md", "")],
        );
        let vault = Vault::scan(&root);
        assert_eq!(
            titles(&offers(&vault, Some("Sowing.md"), "so")),
            ["Soil", "+so"]
        );
        // Nothing to create for a note there is, whatever its case.
        assert_eq!(titles(&offers(&vault, Some("Sowing.md"), "soil")), ["Soil"]);
        assert!(offers(&vault, Some("Sowing.md"), "sowing").is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_title_two_notes_share_is_linked_by_its_path() {
        let root = vault("offers-twice", &[("Log.md", ""), ("Garden/Log.md", "")]);
        let vault = Vault::scan(&root);
        let mut links: Vec<String> = offers(&vault, None, "log")
            .iter()
            .map(|offer| offer.link().to_owned())
            .collect();
        links.sort();
        assert_eq!(links, ["Garden/Log", "Log"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn no_more_than_five_notes_are_offered_before_create() {
        let notes: Vec<(String, &str)> = (0..8).map(|n| (format!("Bed {n}.md"), "")).collect();
        let notes: Vec<(&str, &str)> = notes
            .iter()
            .map(|(path, text)| (path.as_str(), *text))
            .collect();
        let root = vault("offers-many", &notes);
        let offers = offers(&Vault::scan(&root), None, "bed");
        assert_eq!(offers.len(), 6);
        assert_eq!(offers.last(), Some(&Offer::Create("bed".to_owned())));
        let _ = std::fs::remove_dir_all(root);
    }

    fn pump(for_: Duration) {
        let until = Instant::now() + for_;
        while Instant::now() < until {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
        settle();
    }

    const MOMENT: Duration = Duration::from_millis(200);

    /// A window on a vault of `A.md`, holding `text`, and two other notes, with the cursor at the end of `A.md`.
    fn writing(name: &str, text: &str) -> (PathBuf, Rc<Notes>) {
        let root = vault(
            name,
            &[("A.md", text), ("Soil test.md", ""), ("Seed swap.md", "")],
        );
        let notes = notes(&app(), &root);
        notes.window.present();
        notes.open("A.md");
        pump(MOMENT);
        notes.editor.view.grab_focus();
        let buffer = &notes.editor.buffer;
        buffer.place_cursor(&buffer.end_iter());
        pump(MOMENT);
        (root, notes)
    }

    fn type_in(notes: &Notes, words: &str) {
        for letter in words.chars() {
            notes.editor.buffer.insert_at_cursor(&letter.to_string());
            settle();
        }
    }

    /// What the open list offers; nothing when it is closed.
    fn offered(notes: &Notes) -> Vec<String> {
        let list = notes.linking.list.borrow().clone().expect("the list");
        if list.is_visible() {
            titles(&notes.linking.offers.borrow())
        } else {
            Vec::new()
        }
    }

    fn press(notes: &Notes, key: gdk::Key) -> glib::Propagation {
        let did = notes.offer_key(key, gdk::ModifierType::empty());
        settle();
        did
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn enter_with_no_list_is_the_texts_own() {
        let (_, notes) = writing("link-enter", "Text ");
        assert_eq!(press(&notes, gdk::Key::Return), glib::Propagation::Proceed);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn picking_replaces_what_was_typed_and_closes_the_link() {
        let (_, notes) = writing("link-pick", "Text ");
        type_in(&notes, "[[so");
        assert_eq!(offered(&notes), ["Soil test", "+so"]);
        assert_eq!(press(&notes, gdk::Key::Return), glib::Propagation::Stop);
        assert_eq!(notes.editor.text(), "Text [[Soil test]]");
        assert_eq!(notes.editor.buffer.cursor_position(), 18);
        assert!(offered(&notes).is_empty());
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_arrows_move_and_tab_picks() {
        let (_, notes) = writing("link-arrows", "");
        type_in(&notes, "[[s");
        let rows = offered(&notes);
        assert_eq!(rows.len(), 3, "{rows:?}");
        // Up from the first is the last, and Down from there the first again.
        press(&notes, gdk::Key::Up);
        assert_eq!(notes.linking.picked.get(), 2);
        press(&notes, gdk::Key::Down);
        press(&notes, gdk::Key::Down);
        press(&notes, gdk::Key::Tab);
        assert_eq!(notes.editor.text(), format!("[[{}]]", rows[1]));
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn create_writes_the_link_and_makes_no_note() {
        let (root, notes) = writing("link-create", "");
        type_in(&notes, "[[Kale");
        assert_eq!(offered(&notes), ["+Kale"]);
        press(&notes, gdk::Key::Return);
        assert_eq!(notes.editor.text(), "[[Kale]]");
        // Past the autosave.
        pump(Duration::from_millis(900));
        assert!(!root.join("Kale.md").exists());
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn escape_leaves_what_was_typed_and_the_list_stays_closed() {
        let (_, notes) = writing("link-escape", "");
        type_in(&notes, "[[s");
        assert_eq!(press(&notes, gdk::Key::Escape), glib::Propagation::Stop);
        type_in(&notes, "o");
        assert_eq!(notes.editor.text(), "[[so");
        assert!(offered(&notes).is_empty());
        // The next link is offered again.
        type_in(&notes, "]] [[s");
        assert!(!offered(&notes).is_empty());
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_cursor_passing_through_a_link_opens_no_list() {
        let (_, notes) = writing("link-passing", "See [[Soil test]] here");
        let buffer = &notes.editor.buffer;
        buffer.place_cursor(&buffer.iter_at_offset(9));
        pump(MOMENT);
        assert!(offered(&notes).is_empty());
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_brackets_button_offers_the_notes_before_a_letter_is_typed() {
        let (_, notes) = writing("link-button", "Text ");
        notes.frame.link.emit_clicked();
        pump(MOMENT);
        assert_eq!(notes.editor.text(), "Text [[]]");
        assert!(offered(&notes).len() >= 2, "{:?}", offered(&notes));
        type_in(&notes, "so");
        assert_eq!(offered(&notes), ["Soil test", "+so"]);
        notes.window.destroy();
    }

    /// The names at the foot that are lit.
    fn lit(widget: &gtk::Widget) -> usize {
        let mut found =
            usize::from(widget.has_css_class("foot-pill") && widget.has_css_class("lit"));
        let mut next = widget.first_child();
        while let Some(child) = next {
            found += lit(&child);
            next = child.next_sibling();
        }
        found
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_link_rested_on_shows_its_note_and_lights_its_name_at_the_foot() {
        let (_, notes) = writing("link-rest", "See [[Soil test]] and [[Gone]].");
        let at = gdk::Rectangle::new(40, 10, 60, 20);
        let foot = notes.foot.footer.clone().upcast::<gtk::Widget>();
        let shown = || {
            let card = notes.linking.card.borrow();
            card.as_ref().is_some_and(|card| card.is_visible())
        };
        notes.point(Some(("Soil test".to_owned(), at)));
        assert_eq!(lit(&foot), 1);
        assert!(!shown(), "not before the pointer rests");
        pump(REST + MOMENT);
        assert!(shown());
        notes.point(None);
        assert_eq!(lit(&foot), 0);
        assert!(!shown());
        // A note not made yet has its name lit, and nothing to show.
        notes.point(Some(("Gone".to_owned(), at)));
        pump(REST + MOMENT);
        assert_eq!(lit(&foot), 1);
        assert!(!shown());
        notes.window.destroy();
    }
}
