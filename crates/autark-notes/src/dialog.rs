//! The questions Notes asks, as its own dialog: GTK's alert can't be drawn as the design's.

use std::cell::RefCell;
use std::rc::Rc;

use autark_common::app as looks;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

/// How wide a question is drawn, its padding included.
const WIDTH: i32 = 480;
const PADDING: i32 = 24;

/// Asks over `parent`, which dims meanwhile: `title`, what it means in `detail`, and `answers` as buttons from left to
/// right. The last is the default, with the keyboard on it. `then` runs with the place of the button pressed; Escape
/// closes the question and runs nothing.
pub fn ask(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    detail: &str,
    answers: &[&str],
    then: impl FnOnce(usize) + 'static,
) -> gtk::Window {
    let parent = parent.as_ref();
    let window = gtk::Window::builder()
        .title(title)
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .resizable(false)
        .accessible_role(gtk::AccessibleRole::Dialog)
        .build();
    window.set_application(parent.application().as_ref());
    looks::adopt(&window);
    window.add_css_class("notes");
    window.add_css_class("notes-dialog");
    window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
    window.update_property(&[gtk::accessible::Property::Description(detail)]);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 20);
    content.set_margin_top(PADDING);
    content.set_margin_bottom(PADDING);
    content.set_margin_start(PADDING);
    content.set_margin_end(PADDING);
    content.set_size_request(WIDTH - 2 * PADDING, -1);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 6);
    words.append(&line(title, "ask-title"));
    words.append(&line(detail, "ask-detail"));
    content.append(&words);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    content.append(&buttons);
    window.set_child(Some(&content));

    let then = Rc::new(RefCell::new(Some(then)));
    let mut last = None;
    for (place, answer) in answers.iter().enumerate() {
        let button = gtk::Button::with_label(answer);
        let (then, closing) = (then.clone(), window.downgrade());
        button.connect_clicked(move |_| {
            // Once: a second press before the question is gone answers nothing more.
            let Some(then) = then.take() else { return };
            close(&closing);
            then(place);
        });
        buttons.append(&button);
        last = Some(button);
    }

    let escape = gtk::EventControllerKey::new();
    let closing = window.downgrade();
    escape.connect_key_pressed(move |_, key, _, _| {
        if key != gdk::Key::Escape {
            return glib::Propagation::Proceed;
        }
        close(&closing);
        glib::Propagation::Stop
    });
    window.add_controller(escape);
    let under = parent.downgrade();
    window.connect_map(move |_| {
        if let Some(under) = under.upgrade() {
            under.add_css_class("asking");
        }
    });
    let under = parent.downgrade();
    window.connect_unmap(move |_| {
        if let Some(under) = under.upgrade() {
            under.remove_css_class("asking");
        }
    });

    if let Some(button) = &last {
        button.add_css_class("suggested-action");
        window.set_default_widget(Some(button));
    }
    window.present();
    if let Some(button) = last {
        button.grab_focus();
    }
    window
}

fn close(window: &glib::WeakRef<gtk::Window>) {
    if let Some(window) = window.upgrade() {
        window.close();
    }
}

/// A line of the question's words, wrapped to its width however long a path in it is.
fn line(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(1)
        .build();
    label.add_css_class(class);
    label
}
