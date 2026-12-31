//! What is said above the pages when something went wrong, and the question asked before unsaved text is lost.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use autark_common::kit;
use gtk::prelude::*;
use gtk::{glib, pango};

use super::Notes;
use crate::dialog;

/// The sign on a card, on 24 units.
const WARN: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";

/// How bad the news is: the card's sign and title are red or amber.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tone {
    Danger,
    Warning,
}

/// One card: a sign, what happened and what it means, and what can be done.
struct Card {
    row: gtk::Box,
    red: gtk::DrawingArea,
    amber: gtk::DrawingArea,
    title: gtk::Label,
    body: gtk::Label,
    action: gtk::Button,
    close: gtk::Button,
}

impl Card {
    fn new(action: &str) -> Self {
        let row = gtk::Box::builder()
            .spacing(12)
            .margin_top(12)
            .margin_start(16)
            .margin_end(16)
            .accessible_role(gtk::AccessibleRole::Alert)
            .build();
        row.add_css_class("alert-card");
        let red = kit::sign(WARN, 20, |palette| &palette.danger);
        let amber = kit::sign(WARN, 20, |palette| &palette.warning);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_hexpand(true);
        words.set_valign(gtk::Align::Center);
        let line = |class: &str| {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                // A path is broken anywhere rather than widen the window.
                .wrap_mode(pango::WrapMode::WordChar)
                .max_width_chars(1)
                .build();
            label.add_css_class(class);
            words.append(&label);
            label
        };
        let (title, body) = (line("alert-title"), line("alert-body"));
        let action = gtk::Button::with_label(action);
        action.add_css_class("card-action");
        action.set_valign(gtk::Align::Center);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("card-close");
        close.set_tooltip_text(Some("Dismiss"));
        close.update_property(&[gtk::accessible::Property::Label("Dismiss")]);
        close.set_valign(gtk::Align::Center);
        row.append(&red);
        row.append(&amber);
        row.append(&words);
        row.append(&action);
        row.append(&close);
        Self {
            row,
            red,
            amber,
            title,
            body,
            action,
            close,
        }
    }

    fn say(&self, tone: Tone, title: &str, body: &str) {
        let (on, off) = match tone {
            Tone::Danger => ("danger", "warning"),
            Tone::Warning => ("warning", "danger"),
        };
        self.row.remove_css_class(off);
        self.row.add_css_class(on);
        self.red.set_visible(tone == Tone::Danger);
        self.amber.set_visible(tone == Tone::Warning);
        self.title.set_label(title);
        self.body.set_label(body);
    }
}

/// The cards above the pages.
pub(super) struct State {
    pub(super) alert: gtk::Revealer,
    /// A save that failed: it stays until one works, whatever else is said.
    failed: Card,
    /// Anything else, the latest.
    notice: Card,
    /// The note "Open the other" opens.
    other: RefCell<Option<String>>,
    generation: Cell<u64>,
    question: glib::WeakRef<gtk::Window>,
}

impl State {
    pub(super) fn new() -> Self {
        let failed = Card::new("Try again");
        failed.action.add_css_class("suggested-action");
        let notice = Card::new("Open the other");
        let cards = gtk::Box::new(gtk::Orientation::Vertical, 0);
        cards.append(&failed.row);
        cards.append(&notice.row);
        let alert = gtk::Revealer::builder()
            .child(&cards)
            .reveal_child(false)
            .transition_duration(autark_common::motion::millis(
                autark_common::motion::STANDARD,
            ))
            .build();
        Self {
            alert,
            failed,
            notice,
            other: RefCell::default(),
            generation: Cell::new(0),
            question: glib::WeakRef::new(),
        }
    }

    fn on_screen(&self, card: &Card) -> bool {
        self.alert.reveals_child() && card.row.get_visible()
    }

    /// Shows `card`, keeping `beside` if it is on screen.
    fn put(&self, card: &Card, beside: &Card) {
        if !self.on_screen(beside) {
            beside.row.set_visible(false);
        }
        card.row.set_visible(true);
        self.alert.set_reveal_child(true);
    }

    /// Takes `card` away. The last one goes with the room it stood in.
    fn take(&self, card: &Card, beside: &Card) {
        if self.on_screen(beside) {
            card.row.set_visible(false);
        } else {
            self.alert.set_reveal_child(false);
        }
    }
}

#[cfg(test)]
impl State {
    /// What the cards on screen say.
    pub(super) fn said(&self) -> String {
        [&self.failed, &self.notice]
            .into_iter()
            .filter(|card| self.on_screen(card))
            .map(|card| format!("{}\n{}\n", card.title.label(), card.body.label()))
            .collect()
    }
}

pub(super) fn connect(notes: &Rc<Notes>) {
    let cards = &notes.cards;
    let on = |button: &gtk::Button, press: fn(&Rc<Notes>)| {
        let weak = Rc::downgrade(notes);
        button.connect_clicked(move |_| {
            if let Some(notes) = weak.upgrade() {
                press(&notes);
            }
        });
    };
    on(&cards.failed.action, |notes| notes.try_again());
    on(&cards.failed.close, |notes| notes.hide_failed());
    on(&cards.notice.close, |notes| notes.hide_notice());
    on(&cards.notice.action, |notes| {
        let other = notes.cards.other.take();
        notes.hide_notice();
        if let Some(path) = other {
            notes.open(&path);
        }
    });
}

impl Notes {
    /// The card of a save that failed, until [`Notes::hide_failed`] or it is closed.
    pub(super) fn show_failed(&self, title: &str, body: &str) {
        self.cards.failed.say(Tone::Danger, title, body);
        self.cards.put(&self.cards.failed, &self.cards.notice);
    }

    pub(super) fn hide_failed(&self) {
        self.cards.take(&self.cards.failed, &self.cards.notice);
    }

    /// A card about something else: until closed when `lasting`, otherwise for a few seconds. `other` is a note the
    /// card offers to open.
    pub(super) fn show_notice(
        self: &Rc<Self>,
        tone: Tone,
        title: &str,
        body: &str,
        other: Option<String>,
        lasting: bool,
    ) {
        let cards = &self.cards;
        cards.notice.say(tone, title, body);
        cards.notice.action.set_visible(other.is_some());
        cards.other.replace(other);
        cards.put(&cards.notice, &cards.failed);
        let generation = cards.generation.get() + 1;
        cards.generation.set(generation);
        if lasting {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(8), move || {
            if let Some(notes) = weak.upgrade()
                && notes.cards.generation.get() == generation
                && notes.cards.on_screen(&notes.cards.notice)
            {
                notes.hide_notice();
            }
        });
    }

    fn hide_notice(&self) {
        self.cards.take(&self.cards.notice, &self.cards.failed);
    }

    /// Closing when the note couldn't be saved: stay, or close and leave the text to its recovery copy.
    pub(super) fn ask_to_close(self: &Rc<Self>, window: &gtk::ApplicationWindow) {
        // Asked again while the question is up, it is the same question.
        if let Some(question) = self.cards.question.upgrade().filter(|q| q.is_visible()) {
            question.present();
            return;
        }
        let title = self.current_title().unwrap_or_default();
        let detail = self
            .save_error
            .borrow()
            .clone()
            .unwrap_or_else(|| "Your changes are lost if you close now.".to_owned());
        let (weak, closing) = (Rc::downgrade(self), window.clone());
        let question = dialog::ask(
            window,
            &format!("Couldn’t save “{title}”"),
            &detail,
            &["Close anyway", "Stay"],
            move |answer| {
                if answer == 0
                    && let Some(notes) = weak.upgrade()
                {
                    notes.dirty.set(false);
                    closing.close();
                }
            },
        );
        self.cards.question.set(Some(&question));
    }
}

#[cfg(test)]
pub(super) mod widgets {
    use gtk::glib::translate::IntoGlib;

    use super::super::testing::*;
    use super::*;

    /// Every widget of type `W` under `widget` that is shown.
    pub(crate) fn shown<W: IsA<gtk::Widget>>(widget: &gtk::Widget) -> Vec<W> {
        let mut found = Vec::new();
        if let Some(it) = widget.downcast_ref::<W>() {
            found.push(it.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if widget.get_visible() {
                found.extend(shown::<W>(&widget));
            }
            child = widget.next_sibling();
        }
        found
    }

    pub(crate) fn button(within: &impl IsA<gtk::Widget>, label: &str) -> gtk::Button {
        shown::<gtk::Button>(within.upcast_ref())
            .into_iter()
            .find(|button| button.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {label} button"))
    }

    /// The questions on screen.
    fn questions() -> Vec<gtk::Window> {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .filter(|top| top.is_visible() && top.has_css_class("notes-dialog"))
            .collect()
    }

    fn escape(window: &gtk::Window) {
        let controllers = window.observe_controllers();
        for n in 0..controllers.n_items() {
            if let Some(keys) = controllers
                .item(n)
                .and_downcast::<gtk::EventControllerKey>()
            {
                keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[
                        &gtk::gdk::Key::Escape.into_glib(),
                        &0u32,
                        &gtk::gdk::ModifierType::empty(),
                    ],
                );
            }
        }
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_failed_save_stays_while_other_things_are_said_and_closed() {
        let app = app();
        let root = vault("two-cards", &[("One.md", "one")]);
        let notes = notes(&app, &root);
        notes.window.present();
        settle();
        let close = |nth: usize| {
            let signs = shown::<gtk::Button>(notes.cards.alert.upcast_ref())
                .into_iter()
                .filter(|button| button.has_css_class("card-close"))
                .collect::<Vec<_>>();
            assert!(signs[nth].is_focusable(), "reached by keyboard");
            signs[nth].emit_clicked();
        };
        notes.show_failed("Not saved", "Full.");
        notes.show_notice(Tone::Warning, "A name", "Taken.", None, true);
        assert_eq!(notes.cards.said(), "Not saved\nFull.\nA name\nTaken.\n");
        assert!(notes.cards.failed.row.has_css_class("danger"));
        assert!(notes.cards.notice.row.has_css_class("warning"));
        assert!(!notes.cards.notice.action.get_visible(), "nothing to open");
        close(1);
        assert_eq!(notes.cards.said(), "Not saved\nFull.\n");
        notes.show_notice(Tone::Danger, "Trash", "No.", None, true);
        close(0);
        assert_eq!(notes.cards.said(), "Trash\nNo.\n");
        close(0);
        assert!(!notes.cards.alert.reveals_child());
        // What was closed doesn't come back with the next thing said.
        notes.show_notice(Tone::Danger, "Again", "No.", None, true);
        assert_eq!(notes.cards.said(), "Again\nNo.\n");
        assert_eq!(
            notes.cards.alert.transition_duration(),
            autark_common::motion::millis(autark_common::motion::STANDARD)
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_card_is_seen_from_every_page() {
        let app = app();
        let root = vault("card-pages", &[("One.md", "one")]);
        let notes = notes(&app, &root);
        notes.window.present();
        notes.open("One.md");
        notes.show_failed("Not saved", "Full.");
        notes.go(super::super::frame::Page::Graph);
        // The card slides in over a few frames.
        let start = std::time::Instant::now();
        while !notes.cards.failed.row.is_mapped() && start.elapsed() < Duration::from_secs(2) {
            glib::MainContext::default().iteration(false);
        }
        assert!(notes.cards.failed.row.is_mapped());
        assert!(!notes.cards.alert.is_ancestor(&notes.stack));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn closing_with_unsaved_text_asks_and_stay_is_what_enter_and_escape_say() {
        use std::os::unix::fs::PermissionsExt;

        let mode = |path: std::path::PathBuf, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let app = app();
        let root = vault("close", &[("a/One.md", "one")]);
        let notes = notes(&app, &root);
        notes.window.present();
        notes.open("a/One.md");
        typed(&notes, " two");
        mode(root.join("a"), 0o555);
        let ask = || {
            notes.window.close();
            settle();
            let mut asked = questions();
            assert_eq!(asked.len(), 1, "one question");
            asked.remove(0)
        };
        let question = ask();
        assert!(
            notes.window.has_css_class("asking"),
            "the window behind dims"
        );
        let stay = button(&question, "Stay");
        assert_eq!(question.default_widget(), Some(stay.clone().upcast()));
        assert_eq!(
            gtk::prelude::RootExt::focus(&question),
            Some(stay.clone().upcast())
        );
        // Asked again, it is the same question.
        assert_eq!(ask(), question);
        stay.emit_clicked();
        settle();
        assert!(questions().is_empty());
        assert!(!notes.window.has_css_class("asking"));
        assert!(notes.window.is_visible() && notes.dirty.get());
        escape(&ask());
        settle();
        assert!(questions().is_empty());
        assert!(notes.window.is_visible() && notes.dirty.get());
        button(&ask(), "Close anyway").emit_clicked();
        settle();
        assert!(!notes.window.is_visible());
        let copy = notes.recovery_copy.borrow().clone().expect("a copy");
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "one two");
        mode(root.join("a"), 0o755);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn open_the_other_opens_what_the_other_program_wrote() {
        let app = app();
        let root = vault("other", &[("Plan.md", "first")]);
        let notes = notes(&app, &root);
        notes.open("Plan.md");
        typed(&notes, " typed");
        std::fs::write(root.join("Plan.md"), "from git").unwrap();
        assert!(notes.save());
        button(&notes.cards.alert, "Open the other").emit_clicked();
        assert_eq!(
            current(&notes).as_deref(),
            Some("Plan (changed outside).md")
        );
        assert_eq!(notes.editor.text(), "from git");
        assert_eq!(notes.cards.said(), "");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
