//! Pages of the card that have widgets of their own, and what a page is.
//!
//! Every page implements [`ModulePage`], so the card and the grid treat them alike: a page says what its widget is, starts
//! and stops watching its source, takes keys, closes its own layer on Escape, has a say in the closed Island, and tells
//! the Island when something changed. A page lives in its own file here and never edits the Island's own files; the two
//! that exist already (`music`, `agents`) are adapted below without being touched.

use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk;
use gtk::prelude::*;

use crate::mpris::{Command, Hub};

pub mod agents;
pub mod assistant;
pub mod camera;
pub mod captures;
pub mod clipboard;
pub mod controls;
pub mod downloads;
pub mod files;
pub mod grid;
pub mod manor;
pub mod mixer;
pub mod music;
pub mod notifications;
pub mod scratchpad;
pub mod system;
pub mod tiles;
pub mod timer;
pub mod tools;

/// What a page says in the closed Island: a small icon and a few words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveSign {
    pub icon: &'static str,
    pub text: String,
}

/// What a page tells the Island.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageEvent {
    /// The page's size, its live sign or its glance changed: the card is sized again and the strip is looked at again.
    Changed,
    /// A line for the strip, as a notice.
    #[allow(dead_code)] // sent by the pages that are built later
    Notice(String),
    /// Show this page (a finished download, say).
    #[allow(dead_code)] // sent by the pages that are built later
    Open,
    /// Close the Island.
    Close,
    /// Show another page (a tile that opens the mixer, a card that opens Now Playing). A page that is not there is told
    /// to the person in the strip.
    Show(&'static str),
    /// Turn the keep-awake hold on (for an hour) or off, as the satellite beside the card does. The Island tells every
    /// page how the hold stands with [`ModulePage::keep_awake_changed`].
    KeepAwake,
    /// A menu of the page's is open (`true`) or closed again (`false`). A menu is a pop-up surface of its own, so the pointer is
    /// off the Island while it is on the menu: the Island does not count that as leaving, and does not close the card.
    Hold(bool),
    /// A file dialog of the page's is open (`true`) or closed again (`false`). It is a window of its own, under the card:
    /// while it is open the card is folded away (see `state::Input::Dialog`) and the dialog has the keyboard.
    Dialog(bool),
}

thread_local! {
    static DIALOG_UP: Cell<bool> = const { Cell::new(false) };
}

/// The one file dialog the pages may have up between them: the card can be asked back while it is, and a page asked for
/// another then lets it be. Held until the dialog has closed.
pub struct DialogTurn(());

impl DialogTurn {
    /// `None` while a dialog is up.
    pub fn take() -> Option<Self> {
        (!DIALOG_UP.replace(true)).then(|| DialogTurn(()))
    }
}

impl Drop for DialogTurn {
    fn drop(&mut self) {
        DIALOG_UP.set(false);
    }
}

/// A page of the card. Every method but the first three has a default that says "nothing here".
pub trait ModulePage {
    /// The page's widget, made once.
    fn widget(&self) -> gtk::Widget;

    /// The page is the one shown, or no longer. Inactive means no timer runs and nothing is watched beyond whether the
    /// page's service is on the bus.
    fn set_active(&self, active: bool);

    /// Tells the page how to reach the Island. Called once, when the page is built.
    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>);

    /// Whether the page has anything to show (its service is there).
    fn available(&self) -> bool {
        true
    }

    /// A widget for the top row, beside the back button.
    fn title_extra(&self) -> Option<gtk::Widget> {
        None
    }

    /// A key pressed while the page is shown; whether the page used it.
    fn key(&self, _key: gdk::Key, _mods: gdk::ModifierType) -> bool {
        false
    }

    /// Whether the page is showing its open face: a smaller card of its own, with no top row and with the pages' icons
    /// under it (see `super::motion::FACE_WIDTH`).
    fn face(&self) -> bool {
        false
    }

    /// Whether the pages' icons are under its open face.
    fn face_has_icons(&self) -> bool {
        true
    }

    /// Escape: close the page's own layer (a search, a month grid, an options view) and say so; false if there is none,
    /// and the Island closes instead.
    fn escape(&self) -> bool {
        false
    }

    /// What the page says in the closed Island, if anything.
    fn live(&self) -> Option<LiveSign> {
        None
    }

    /// The keep-awake hold began or ended (and once at the start, with how it stands then).
    fn keep_awake_changed(&self, _on: bool) {}

    /// Whether something can be dropped on the page (and on the closed Island, which then opens it).
    fn accepts_drop(&self) -> bool {
        false
    }

    /// What was dropped; whether it was taken.
    fn drop_value(&self, _value: &gtk::glib::Value) -> bool {
        false
    }

    /// The page's own config file (or one it reads) changed: read it again and apply what differs, without a restart.
    /// Called for every page whenever one of the files in [`super::config::WATCHED`] is written.
    fn reload(&self) {}
}

/// A button of an open face: round, with no fill of its own. `name` is what it says on hover and to a screen reader.
pub(crate) fn face_button(child: &impl IsA<gtk::Widget>, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(child)
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("island-face-button");
    name_button(&button, name);
    button
}

/// The art (or the clock) at the left of an open face, which opens the whole page.
pub(crate) fn face_open(child: &impl IsA<gtk::Widget>, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(child)
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("island-face-open");
    name_button(&button, name);
    button
}

/// Gives the keys to the first control of what has just come up, as what had them has gone. They are left alone when one
/// of its own controls has them already.
pub(crate) fn hand_keys_to(widget: &impl IsA<gtk::Widget>) {
    let widget = widget.upcast_ref::<gtk::Widget>();
    let held = widget
        .root()
        .and_then(|root| root.focus())
        .is_some_and(|focus| focus.is_ancestor(widget));
    if !held {
        widget.child_focus(gtk::DirectionType::TabForward);
    }
}

/// Says what a button does, on hover and to a screen reader.
pub(crate) fn name_button(button: &gtk::Button, name: &str) {
    button.set_tooltip_text(Some(name));
    super::speak::name(button, name);
}

/// The row of an open face: what opens the whole page, the words, and the two buttons.
pub(crate) fn face_row(
    open: &gtk::Button,
    words: &gtk::Label,
    buttons: [&gtk::Button; 2],
) -> gtk::Box {
    let ends = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    for button in buttons {
        ends.append(button);
    }
    words.set_hexpand(true);
    words.set_xalign(0.0);
    words.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(open);
    row.append(words);
    row.append(&ends);
    row
}

/// The pages that are built, by id: a stub that returns `None` is not in the list, and its module has no tile.
pub fn built() -> Vec<(&'static str, Rc<dyn ModulePage>)> {
    [
        ("controls", controls::page()),
        ("tools", tools::page()),
        ("mixer", mixer::page()),
        ("clipboard", clipboard::page()),
        ("captures", captures::page()),
        ("files", files::page()),
        ("system", system::page()),
        ("notifications", notifications::page()),
        ("timer", timer::page()),
        ("camera", camera::page()),
        ("downloads", downloads::page()),
        ("scratchpad", scratchpad::page()),
        ("manor", manor::page()),
    ]
    .into_iter()
    .filter_map(|(id, page)| Some((id, page?)))
    .collect()
}

/// The Now Playing page as a [`ModulePage`]. Space plays and pauses, through the same hub the page uses.
pub struct Music {
    page: Rc<music::Page>,
    hub: Rc<Hub>,
}

impl Music {
    pub fn new(hub: Rc<Hub>) -> Music {
        Music {
            page: music::Page::new(hub.clone()),
            hub,
        }
    }

    /// The page itself, for what only it takes (the summary of the players).
    pub fn page(&self) -> &Rc<music::Page> {
        &self.page
    }
}

/// Space with no other key held.
fn is_play_pause(key: gdk::Key, mods: gdk::ModifierType) -> bool {
    key == gdk::Key::space
        && !mods.intersects(
            gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK,
        )
}

impl ModulePage for Music {
    fn widget(&self) -> gtk::Widget {
        self.page.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        self.page.set_active(active);
    }

    /// The page is the same size whatever it plays; it says only that a menu of its own is open (`Hold`).
    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        self.page.set_events(f);
    }

    fn face(&self) -> bool {
        self.page.face()
    }

    fn escape(&self) -> bool {
        self.page.escape()
    }

    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        if !is_play_pause(key, mods) {
            return false;
        }
        self.hub.command(Command::PlayPause);
        true
    }
}

/// The AI Agents page as a [`ModulePage`]: its height changing is the event.
pub struct Agents {
    page: Rc<agents::Page>,
}

impl Agents {
    pub fn new(height: i32) -> Agents {
        Agents {
            page: agents::Page::new(height),
        }
    }
}

impl ModulePage for Agents {
    fn widget(&self) -> gtk::Widget {
        self.page.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        self.page.set_active(active);
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        self.page.set_on_resize(move || f(PageEvent::Changed));
    }

    fn reload(&self) {
        let config: super::config::Island = autark_common::config::load("island");
        self.page.set_height(config.agents_height());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_dialog_is_up_at_a_time() {
        let first = DialogTurn::take().expect("none is up");
        assert!(DialogTurn::take().is_none());
        assert!(DialogTurn::take().is_none(), "a refusal gives no turn up");
        drop(first);
        assert!(DialogTurn::take().is_some());
    }

    #[test]
    fn space_alone_is_play_pause() {
        let none = gdk::ModifierType::empty();
        assert!(is_play_pause(gdk::Key::space, none));
        assert!(is_play_pause(
            gdk::Key::space,
            gdk::ModifierType::SHIFT_MASK
        ));
        assert!(!is_play_pause(
            gdk::Key::space,
            gdk::ModifierType::CONTROL_MASK
        ));
        assert!(!is_play_pause(gdk::Key::space, gdk::ModifierType::ALT_MASK));
        assert!(!is_play_pause(gdk::Key::Return, none));
        assert!(!is_play_pause(gdk::Key::a, none));
    }
}
