//! The Assistant page: a small card for a connected voice assistant, with its rings, its last answer and the switch for its
//! listening. What it shows is what the assistant says over the bus (see `super::super::bus`); the page knows nothing else
//! of it. With none connected there is no page.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;

use super::{ModulePage, PageEvent};
use crate::island::{bus, light, live, speak};

pub const PAGE: &str = "assistant";

/// The rings at the left of the card.
const RINGS: i32 = 56;
/// The lines an answer may take before it is cut.
const ANSWER_LINES: i32 = 3;

/// What a turn of the switch does.
type Switched = Rc<RefCell<Option<Box<dyn Fn(bool)>>>>;

pub struct Page {
    widget: gtk::Box,
    rings: gtk::DrawingArea,
    name: gtk::Label,
    answer: gtk::Label,
    switch: gtk::Switch,
    state: Rc<Cell<Option<live::Assistant>>>,
    phase: Rc<Cell<u32>>,
    there: Cell<bool>,
    /// The switch is being set to what the assistant says, and not by the person.
    following: Rc<Cell<bool>>,
    switched: Switched,
}

impl Page {
    pub fn new() -> Rc<Page> {
        let state: Rc<Cell<Option<live::Assistant>>> = Rc::default();
        let phase: Rc<Cell<u32>> = Rc::default();
        let rings = gtk::DrawingArea::builder()
            .content_width(RINGS)
            .content_height(RINGS)
            .valign(gtk::Align::Center)
            .build();
        rings.set_draw_func({
            let (state, phase) = (state.clone(), phase.clone());
            move |_, cr, width, height| {
                light::rings(cr, f64::from(width.min(height)), state.get(), phase.get());
            }
        });
        let name = gtk::Label::builder().xalign(0.0).build();
        name.add_css_class("island-title");
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let answer = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(ANSWER_LINES)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        answer.add_css_class("island-assistant-answer");
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_hexpand(true);
        words.set_valign(gtk::Align::Center);
        words.append(&name);
        words.append(&answer);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        top.append(&rings);
        top.append(&words);

        let listening = gtk::Label::builder()
            .label("Listening")
            .xalign(0.0)
            .hexpand(true)
            .build();
        listening.add_css_class("island-text");
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        switch.add_css_class("island-assistant-switch");
        speak::name(&switch, "Listening");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&listening);
        row.append(&switch);

        let widget = gtk::Box::new(gtk::Orientation::Vertical, 12);
        widget.append(&top);
        widget.append(&row);

        let following: Rc<Cell<bool>> = Rc::default();
        let switched: Switched = Rc::default();
        switch.connect_active_notify({
            let (following, switched) = (following.clone(), switched.clone());
            move |switch| {
                if !following.get()
                    && let Some(switched) = &*switched.borrow()
                {
                    switched(switch.is_active());
                }
            }
        });
        Rc::new(Page {
            widget,
            rings,
            name,
            answer,
            switch,
            state,
            phase,
            there: Cell::new(false),
            following,
            switched,
        })
    }

    /// Called when the person turns the listening on or off.
    pub fn connect_switched(&self, f: impl Fn(bool) + 'static) {
        *self.switched.borrow_mut() = Some(Box::new(f));
    }

    /// Shows what the assistant says, or takes the page away with it.
    pub fn set(&self, assistant: Option<&bus::Assistant>) {
        self.there.set(assistant.is_some());
        let Some(assistant) = assistant else {
            self.state.set(None);
            return;
        };
        self.state.set(assistant.state);
        self.rings.queue_draw();
        if self.name.label() != assistant.name {
            self.name.set_label(&assistant.name);
        }
        if self.answer.label() != assistant.answer {
            self.answer.set_label(&assistant.answer);
        }
        self.answer.set_visible(!assistant.answer.is_empty());
        self.following.set(true);
        self.switch.set_active(assistant.state.is_some());
        self.following.set(false);
    }

    /// One beat of its light.
    pub fn step(&self) {
        self.phase.set(self.phase.get().wrapping_add(1));
        if self.rings.is_mapped() {
            self.rings.queue_draw();
        }
    }
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, _active: bool) {}

    fn on_event(&self, _f: Rc<dyn Fn(PageEvent)>) {}

    fn available(&self) -> bool {
        self.there.get()
    }

    fn face(&self) -> bool {
        true
    }

    fn face_has_icons(&self) -> bool {
        false
    }
}

/// The page with something in it, for the test that walks the names a screen reader says.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let page = Page::new();
    page.set(Some(&bus::Assistant {
        name: "Ada".to_owned(),
        state: Some(live::Assistant::Waiting),
        words: String::new(),
        answer: "It is six.".to_owned(),
    }));
    page.widget()
}
