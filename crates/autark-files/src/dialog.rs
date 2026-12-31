//! The questions: a modal window over a Files window, drawn by hand, since GTK's alert has no red button. The window
//! behind dims while one is up. `confirm` asks yes or no; `sheet` is the empty question the others start from. Escape
//! and Cancel, always there, leave everything as it is.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::app as looks;
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::icons;
use crate::menus::Ctx;
use crate::thumbnails::Peek;
use crate::window::Window;

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// How wide a question is, its padding included, unless it says otherwise.
const WIDTH: i32 = 440;
const PADDING: i32 = 24;

pub fn install(_win: &Rc<Window>) {}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// A question being put together, and then on screen: a picture, the words, what else it needs, and its buttons.
pub struct Sheet {
    pub window: gtk::Window,
    content: gtk::Box,
    words: gtk::Box,
    buttons: gtk::Box,
    /// The first button, and the default until another is made it.
    pub cancel: gtk::Button,
}

/// A question over `win` headed `title`, with only Cancel on it: add to it, then `show` it.
pub fn sheet(win: &Window, title: &str) -> Sheet {
    let window = gtk::Window::builder()
        .title(title)
        .transient_for(&win.window)
        .modal(true)
        .destroy_with_parent(true)
        .resizable(false)
        .accessible_role(gtk::AccessibleRole::Dialog)
        .build();
    window.set_application(win.window.application().as_ref());
    looks::adopt(&window);
    window.add_css_class("files");
    window.add_css_class("files-dialog");
    window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
    for set in [
        gtk::Widget::set_margin_top,
        gtk::Widget::set_margin_bottom,
        gtk::Widget::set_margin_start,
        gtk::Widget::set_margin_end,
    ] {
        set(content.upcast_ref(), PADDING);
    }
    let words = gtk::Box::new(gtk::Orientation::Vertical, 6);
    words.append(&line(title, "ask-title"));
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    buttons.append(&cancel);
    content.append(&words);
    content.append(&buttons);
    window.set_child(Some(&content));
    window.set_default_widget(Some(&cancel));

    let closing = window.downgrade();
    cancel.connect_clicked(move |_| close(&closing));
    let escape = gtk::EventControllerKey::new();
    let closing = window.downgrade();
    escape.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            close(&closing);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(escape);
    dim_behind(win, &window);

    let sheet = Sheet {
        window,
        content,
        words,
        buttons,
        cancel,
    };
    sheet.width(WIDTH);
    sheet
}

impl Sheet {
    /// How wide the whole question is: its words wrap to it.
    pub fn width(&self, width: i32) {
        self.content.set_size_request(width - 2 * PADDING, -1);
    }

    /// A picture above the title.
    pub fn art(&self, picture: &impl IsA<gtk::Widget>) {
        self.content.prepend(picture);
    }

    /// A paragraph under the title, which a screen reader says with the question.
    pub fn text(&self, text: &str) {
        self.words.append(&line(text, "ask-detail"));
        crate::speak::describe(&self.window, text);
    }

    /// What else the question needs, between the words and the buttons, in the order added.
    pub fn add(&self, widget: &impl IsA<gtk::Widget>) {
        self.content
            .insert_child_after(widget, self.buttons.prev_sibling().as_ref());
    }

    /// Another button, after Cancel.
    pub fn button(&self, label: &str) -> gtk::Button {
        let button = gtk::Button::with_label(label);
        self.buttons.append(&button);
        button
    }

    /// Puts it on screen with the keyboard on `widget`.
    pub fn show(&self, widget: &impl IsA<gtk::Widget>) {
        self.window.present();
        widget.grab_focus();
    }
}

/// Asks before `then` runs, which only a press of `verb` does: Cancel has the keyboard and is what Enter and Escape
/// answer. `verb` is red when what it does can't be taken back. The question is on screen; more can still be added.
pub fn confirm(
    win: &Window,
    title: &str,
    detail: &str,
    verb: &str,
    destructive: bool,
    then: impl FnOnce(&Window) + 'static,
) -> Sheet {
    let question = sheet(win, title);
    question.text(detail);
    let go = question.button(verb);
    go.add_css_class(if destructive {
        "destructive-action"
    } else {
        "suggested-action"
    });
    let then = RefCell::new(Some(then));
    let (me, closing) = (win.me.clone(), question.window.downgrade());
    go.connect_clicked(move |_| {
        let Some(then) = then.take() else {
            return;
        };
        close(&closing);
        if let Some(win) = me.upgrade() {
            then(&win);
        }
    });
    question.show(&question.cancel);
    question
}

fn close(window: &glib::WeakRef<gtk::Window>) {
    if let Some(window) = window.upgrade() {
        window.close();
    }
}

/// A line of the question's words, wrapped to the question's width however long a path in it is.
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

/// How many questions a window has up.
#[derive(Default)]
struct Asking(Cell<u32>);

/// Marks `win` with `asking` while `question` is on screen, for the sheet to dim it.
fn dim_behind(win: &Window, question: &gtk::Window) {
    let asking = win.part::<Asking>();
    let behind = win.window.downgrade();
    let (count, under) = (asking.clone(), behind.clone());
    question.connect_map(move |_| {
        count.0.set(count.0.get() + 1);
        if let Some(under) = under.upgrade() {
            under.add_css_class("asking");
        }
    });
    question.connect_unmap(move |_| {
        asking.0.set(asking.0.get().saturating_sub(1));
        if asking.0.get() == 0
            && let Some(under) = behind.upgrade()
        {
            under.remove_css_class("asking");
        }
    });
}

/// The design's folder `width` wide, with `pages` sheets of paper (three at most) standing in it, at the start of
/// its line.
pub fn folder_art(width: i32, pages: usize) -> gtk::DrawingArea {
    let art = icons::folder(width, &vec![Peek::Page; pages]);
    art.set_halign(gtk::Align::Start);
    art
}

#[cfg(test)]
pub(crate) mod testing {
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gtk::glib::translate::IntoGlib;
    use gtk::prelude::*;
    use gtk::{gdk, gio, glib};

    use crate::App;
    use crate::nav::Location;
    use crate::window::Window;

    /// A Files window on the home folder, which has to be a throwaway one. GTK starts here: once in a process.
    pub fn window() -> Rc<Window> {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.DialogTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(home));
        win.window.present();
        spin();
        win
    }

    pub fn spin() {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_millis(400);
        while Instant::now() < end {
            context.iteration(false);
        }
    }

    /// The questions on screen: every window on screen that isn't a Files window.
    pub fn asked() -> Vec<gtk::Window> {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .filter(|top| top.is_mapped() && !top.is::<gtk::ApplicationWindow>())
            .collect()
    }

    /// The one question on screen.
    pub fn question() -> gtk::Window {
        let mut all = asked();
        assert_eq!(all.len(), 1, "one question on screen");
        all.remove(0)
    }

    /// Every widget of type `W` in `root`, top to bottom.
    pub fn all<W: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<W> {
        let mut found = Vec::new();
        let mut child = root.as_ref().first_child();
        if let Ok(it) = root.as_ref().clone().downcast::<W>() {
            found.push(it);
        }
        while let Some(widget) = child {
            found.extend(all::<W>(&widget));
            child = widget.next_sibling();
        }
        found
    }

    pub fn button(root: &impl IsA<gtk::Widget>, label: &str) -> gtk::Button {
        all::<gtk::Button>(root)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {label} button"))
    }

    /// The words that can be seen.
    pub fn words(root: &impl IsA<gtk::Widget>) -> Vec<String> {
        all::<gtk::Label>(root)
            .into_iter()
            .filter(|label| label.is_mapped())
            .map(|label| label.label().to_string())
            .collect()
    }

    /// Enter, as the window takes it: whatever has the keyboard or is the default answers.
    pub fn enter(window: &gtk::Window) {
        window.emit_by_name::<()>("activate-default", &[]);
    }

    pub fn escape(window: &gtk::Window) {
        let controllers = window.observe_controllers();
        for n in 0..controllers.n_items() {
            if let Some(keys) = controllers
                .item(n)
                .and_downcast::<gtk::EventControllerKey>()
            {
                keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[
                        &gdk::Key::Escape.into_glib(),
                        &0u32,
                        &gdk::ModifierType::empty(),
                    ],
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gtk::prelude::*;

    use super::testing::*;

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn enter_and_escape_on_a_question_cancel_it() {
        let win = window();
        for destructive in [true, false] {
            let went = Rc::new(Cell::new(0));
            let ask = || {
                let went = went.clone();
                super::confirm(
                    &win,
                    "Empty the Trash?",
                    "This can't be undone.",
                    "Empty Trash",
                    destructive,
                    move |_| went.set(went.get() + 1),
                );
                spin();
                question()
            };
            let asked_now = ask();
            assert!(win.window.has_css_class("asking"), "the window behind dims");
            let cancel = button(&asked_now, "Cancel");
            assert_eq!(
                gtk::prelude::RootExt::focus(&asked_now),
                Some(cancel.clone().upcast())
            );
            assert_eq!(asked_now.default_widget(), Some(cancel.clone().upcast()));
            let verb = button(&asked_now, "Empty Trash");
            assert_eq!(verb.has_css_class("destructive-action"), destructive);
            assert_eq!(verb.has_css_class("suggested-action"), !destructive);

            enter(&asked_now);
            spin();
            assert!(asked().is_empty(), "Enter closes it");
            assert!(!win.window.has_css_class("asking"));
            assert_eq!(went.get(), 0, "Enter cancels");

            escape(&ask());
            spin();
            assert!(asked().is_empty(), "Escape closes it");
            assert_eq!(went.get(), 0, "Escape cancels");

            let verb = button(&ask(), "Empty Trash");
            verb.emit_clicked();
            // A second click before the window is gone answers nothing more.
            verb.emit_clicked();
            spin();
            assert!(asked().is_empty());
            assert_eq!(went.get(), 1);
        }
    }
}
