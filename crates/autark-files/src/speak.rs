//! What a screen reader says: names for the controls that have no words on them (an arrow, a pair of icons, a
//! search box), and a longer description where the name alone leaves the choice unclear.

use gtk::glib;
use gtk::prelude::*;

/// Gives `widget` the name a screen reader speaks. A button that shows words already has them as its name, so
/// this is for the ones that show a picture or nothing.
pub fn name<W: IsA<gtk::Accessible> + IsA<glib::Object>>(widget: &W, label: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(label)]);
    // GTK labels a button by its words and reads that before the name. A later `set_label` leaves this reset.
    widget.reset_relation(gtk::AccessibleRelation::LabelledBy);
    #[cfg(test)]
    tree::named(widget.upcast_ref::<glib::Object>());
}

/// Says more than the name does, spoken after it.
pub fn describe(widget: &impl IsA<gtk::Accessible>, text: &str) {
    widget.update_property(&[gtk::accessible::Property::Description(text)]);
}

/// Makes a box a named group, so "View" is said before its buttons.
pub fn group(widget: &gtk::Box, label: &str) {
    widget.set_accessible_role(gtk::AccessibleRole::Group);
    name(widget, label);
}

/// A test that walks a widget tree and lists the controls a screen reader would have no name for. It is written to
/// be copied: another app's test is `tree::unnamed(&window)` on its own window, with `named` fed by its own `name`.
#[cfg(test)]
pub mod tree {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::prelude::*;

    thread_local! {
        /// The widgets given a name with `name`, since GTK has no call that reads one back.
        static NAMED: RefCell<Vec<glib::WeakRef<glib::Object>>> = const { RefCell::new(Vec::new()) };
    }

    pub fn named(widget: &glib::Object) {
        NAMED.with(|named| named.borrow_mut().push(widget.downgrade()));
    }

    fn is_named(widget: &gtk::Widget) -> bool {
        NAMED.with(|named| {
            named.borrow().iter().any(|weak| {
                weak.upgrade()
                    .is_some_and(|it| it == *widget.upcast_ref::<glib::Object>())
            })
        })
    }

    /// Whether anything inside `widget` shows words, which a button takes as its name.
    fn has_words(widget: &gtk::Widget) -> bool {
        let mut child = widget.first_child();
        while let Some(it) = child {
            if let Some(label) = it.downcast_ref::<gtk::Label>()
                && !label.label().trim().is_empty()
            {
                return true;
            }
            if has_words(&it) {
                return true;
            }
            child = it.next_sibling();
        }
        false
    }

    /// Whether a screen reader has a name for this control: one it was given, or the words it shows.
    fn spoken(widget: &gtk::Widget) -> bool {
        if is_named(widget) {
            return true;
        }
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            return button.label().is_some_and(|label| !label.trim().is_empty())
                || has_words(widget);
        }
        if let Some(check) = widget.downcast_ref::<gtk::CheckButton>() {
            return check.label().is_some_and(|label| !label.trim().is_empty())
                || has_words(widget);
        }
        false
    }

    fn is_control(widget: &gtk::Widget) -> bool {
        // Entries inside a SearchEntry are its own text part, and a spin button's is its own.
        widget.is::<gtk::Button>()
            || widget.is::<gtk::CheckButton>()
            || widget.is::<gtk::SearchEntry>()
            || (widget.is::<gtk::Entry>()
                && widget.parent().is_none_or(|p| !p.is::<gtk::SpinButton>()))
            || widget.is::<gtk::Scale>()
            || widget.is::<gtk::ProgressBar>()
            || widget.is::<gtk::Switch>()
            || widget.is::<gtk::DropDown>()
    }

    /// Every control under `root` with no name, as "Type .css .classes", in tree order. Hidden ones count: they
    /// will be shown.
    pub fn unnamed(root: &gtk::Widget) -> Vec<String> {
        let mut found = Vec::new();
        let mut walk = vec![root.clone()];
        while let Some(widget) = walk.pop() {
            if is_control(&widget) && !spoken(&widget) {
                found.push(format!(
                    "{} {}",
                    widget.type_().name(),
                    widget
                        .css_classes()
                        .iter()
                        .map(|class| format!(".{class}"))
                        .collect::<Vec<_>>()
                        .join("")
                ));
            }
            // GTK reads LABELLED_BY before the name, so a named widget must have none.
            if is_named(&widget)
                && gtk::test_accessible_has_relation(&widget, gtk::AccessibleRelation::LabelledBy)
            {
                found.push(format!(
                    "{} keeps LABELLED_BY over its name",
                    widget.type_().name()
                ));
            }
            // GTK names the window buttons itself (Minimize, Maximize, Close).
            if widget.is::<gtk::WindowControls>() {
                continue;
            }
            // A DropDown's parts are its own too: its search box is hidden unless search is turned on.
            if widget
                .downcast_ref::<gtk::DropDown>()
                .is_some_and(|it| !it.enables_search())
            {
                continue;
            }
            let mut child = widget.last_child();
            while let Some(it) = child {
                child = it.prev_sibling();
                walk.push(it);
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use gtk::glib;
    use gtk::prelude::*;

    use crate::App;
    use crate::nav::Location;
    use crate::state::State;
    use crate::window::{Room, Window};

    fn settle() {
        let context = glib::MainContext::default();
        for _ in 0..30 {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Opens real windows, so it only runs on a private Broadway display and refuses anything else, the desktop
    /// you are sitting at included:
    /// `gtk4-broadwayd :7 &` then
    /// `GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 cargo test -p autark-files speak -- --ignored`.
    /// Give it a `HOME` of its own as well, so nothing of yours is read. It is the only test that starts GTK: GTK
    /// stays on the thread that started it.
    #[test]
    #[ignore = "needs GDK_BACKEND=broadway"]
    fn every_control_in_the_window_and_its_questions_has_a_name() {
        assert_eq!(
            std::env::var("GDK_BACKEND").as_deref(),
            Ok("broadway"),
            "this test opens windows: run it on a private Broadway display (see its doc comment)"
        );
        gtk::init().expect("a Broadway display (gtk4-broadwayd, BROADWAY_DISPLAY)");
        // A button's words are its LABELLED_BY, which would be read instead of the name.
        let worded = gtk::Button::with_label("Show");
        super::name(&worded, "Show notes.txt");
        assert!(
            !gtk::test_accessible_has_relation(&worded, gtk::AccessibleRelation::LabelledBy),
            "a named button is still labelled by its own words"
        );
        let dir = std::env::temp_dir().join(format!("autark-speak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (into, from) = (dir.join("into"), dir.join("from"));
        std::fs::create_dir_all(&into).unwrap();
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(into.join("same.txt"), "old").unwrap();
        std::fs::write(from.join("same.txt"), "new").unwrap();

        let app = gtk::Application::builder()
            .application_id("org.autark.FilesTreeTest")
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let shared = Rc::new(App {
            state: RefCell::new(State::load_from(
                &dir.join("files.toml"),
                &dir,
                &dir.join("config"),
            )),
            clipboard: RefCell::default(),
            thumbnails: Default::default(),
            windows: RefCell::default(),
        });
        autark_common::app::install(crate::CSS);
        let win = Window::new(&app, &shared, Location::Folder(into.clone()));
        win.window.present();
        settle();

        let missing = super::tree::unnamed(win.window.upcast_ref());
        assert!(missing.is_empty(), "controls with no name: {missing:#?}");

        // What is built later: the path bar typed over by Go to Folder, and the progress strip once it speaks.
        crate::nav::go_to(&win);
        settle();
        let missing = super::tree::unnamed(win.window.upcast_ref());
        assert!(missing.is_empty(), "after Go to Folder: {missing:#?}");

        // The window fits half of a 1920 px screen: it can be made that narrow, and at that width the preview is
        // out of the way and the sidebar still there; narrower the sidebar goes too, and it comes back. (Broadway's
        // screen is 1024 wide, so the roomy case is the unit test of `room_for`.)
        let (min, _, _, _) = win.window.measure(gtk::Orientation::Horizontal, -1);
        eprintln!("the window's least width is {min}");
        assert!(min <= 960, "the window needs {min} px at least");
        for (width, room) in [
            (
                960,
                Room {
                    sidebar: true,
                    info: false,
                },
            ),
            (
                700,
                Room {
                    sidebar: false,
                    info: false,
                },
            ),
        ] {
            // A window is made at its width, as the compositor's first size is.
            let narrow = Window::new(&app, &shared, Location::Folder(into.clone()));
            narrow.window.set_default_size(width, 700);
            narrow.window.present();
            settle();
            assert_eq!(narrow.window.width(), width);
            assert_eq!(narrow.room.get(), room, "at {width} px");
            assert!(
                !narrow.info.shown(),
                "the preview is out of the way at {width} px"
            );
            assert!(!narrow.info_toggle.is_visible());
            assert_eq!(narrow.side_holder_visible(), room.sidebar);
            // With the sidebar gone the window buttons are still on the window.
            assert!(narrow.controls_in_window());
            narrow.window.destroy();
            shared
                .windows
                .borrow_mut()
                .retain(|it| !Rc::ptr_eq(it, &narrow));
        }

        // The question a copy asks, with its Merge left out and the "for all" box shown.
        crate::clash::show(&win, &into, &from.join("same.txt"), 2, false, |_, _| {});
        settle();
        let questions: Vec<gtk::Window> = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .filter(|top| top.title().as_deref() == Some("Already exists"))
            .collect();
        assert_eq!(questions.len(), 1, "the question is on screen");
        let missing = super::tree::unnamed(questions[0].upcast_ref());
        assert!(missing.is_empty(), "the question's controls: {missing:#?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
