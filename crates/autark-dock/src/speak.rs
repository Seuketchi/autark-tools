//! What a screen reader says for the dock's controls: names for the ones with no words on them, or whose words say
//! too little alone.

use gtk::glib;
use gtk::prelude::*;

/// Gives `widget` the name a screen reader speaks.
pub fn name<W: IsA<gtk::Accessible> + IsA<glib::Object>>(widget: &W, label: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(label)]);
    // GTK ties a button with a text label to that label, which would be said instead. Call this after any `set_label`.
    widget.reset_relation(gtk::AccessibleRelation::LabelledBy);
    #[cfg(test)]
    tree::named(widget.upcast_ref::<glib::Object>(), label);
}

/// A test that walks a widget tree and lists the controls a screen reader would have no name for. The pattern is
/// `autark-files`' `speak`.
#[cfg(test)]
pub mod tree {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::prelude::*;

    thread_local! {
        /// The widgets given a name with `name` and the name, since GTK has no call that reads one back.
        static NAMED: RefCell<Vec<(glib::WeakRef<glib::Object>, String)>> = const { RefCell::new(Vec::new()) };
    }

    pub fn named(widget: &glib::Object, label: &str) {
        NAMED.with(|named| {
            named
                .borrow_mut()
                .push((widget.downgrade(), label.to_owned()))
        });
    }

    /// The name last given to `widget`.
    pub fn name_of(widget: &impl IsA<glib::Object>) -> Option<String> {
        let object = widget.upcast_ref::<glib::Object>();
        NAMED.with(|named| {
            named
                .borrow()
                .iter()
                .rev()
                .find(|(weak, _)| weak.upgrade().as_ref() == Some(object))
                .map(|(_, label)| label.clone())
        })
    }

    /// The names given with `name` that a screen reader would not say: GTK ties a button with a text label to that
    /// label (`LABELLED_BY`), which wins over the name.
    pub fn overruled() -> Vec<String> {
        NAMED.with(|named| {
            named
                .borrow()
                .iter()
                .filter(|(weak, _)| {
                    weak.upgrade()
                        .and_downcast::<gtk::Widget>()
                        .is_some_and(|widget| {
                            gtk::test_accessible_has_relation(
                                &widget,
                                gtk::AccessibleRelation::LabelledBy,
                            )
                        })
                })
                .map(|(_, label)| label.clone())
                .collect()
        })
    }

    /// Whether anything inside `widget` shows words, which a button takes as its name. A lone "✓" or "0%" is not
    /// words, and a menu hanging from the widget is not inside it.
    fn has_words(widget: &gtk::Widget) -> bool {
        let mut child = widget.first_child();
        while let Some(it) = child {
            if let Some(label) = it.downcast_ref::<gtk::Label>()
                && label.text().chars().filter(|c| c.is_alphabetic()).count() >= 2
            {
                return true;
            }
            if !it.is::<gtk::Popover>() && has_words(&it) {
                return true;
            }
            child = it.next_sibling();
        }
        false
    }

    /// Whether a screen reader has a name for this control: one it was given, or the words a button shows.
    fn spoken(widget: &gtk::Widget) -> bool {
        name_of(widget).is_some_and(|label| !label.trim().is_empty())
            || (widget.is::<gtk::Button>() && has_words(widget))
    }

    /// Whether a click on this box or grid cell does something, so that it is a control though no button. A box of
    /// the class `backdrop` only closes what is over it.
    fn takes_a_click(widget: &gtk::Widget) -> bool {
        if widget.is::<gtk::FlowBoxChild>() {
            return true;
        }
        if widget.type_() != gtk::Box::static_type() || widget.has_css_class("backdrop") {
            return false;
        }
        let controllers = widget.observe_controllers();
        (0..controllers.n_items()).any(|at| {
            controllers
                .item(at)
                .is_some_and(|it| it.is::<gtk::GestureClick>())
        })
    }

    fn is_control(widget: &gtk::Widget) -> bool {
        widget.is::<gtk::Button>()
            || widget.is::<gtk::MenuButton>()
            || widget.is::<gtk::CheckButton>()
            || widget.is::<gtk::SearchEntry>()
            || widget.is::<gtk::Entry>()
            || widget.is::<gtk::PasswordEntry>()
            || widget.is::<gtk::Scale>()
            || widget.is::<gtk::ProgressBar>()
            || widget.is::<gtk::Switch>()
            || widget.is::<gtk::DropDown>()
            || takes_a_click(widget)
    }

    /// Every control under `root`, `root` included, in tree order. Hidden ones count: they will be shown.
    pub fn controls(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = Vec::new();
        let mut walk = vec![root.clone()];
        while let Some(widget) = walk.pop() {
            if is_control(&widget) {
                found.push(widget.clone());
            }
            // GTK names the window buttons itself (Minimize, Maximize, Close).
            if widget.is::<gtk::WindowControls>() {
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

    /// The controls under `root` with no name, as "Type .css .classes".
    pub fn unnamed(root: &gtk::Widget) -> Vec<String> {
        controls(root)
            .iter()
            .filter(|widget| !spoken(widget))
            .map(|widget| {
                let classes: String = widget
                    .css_classes()
                    .iter()
                    .map(|class| format!(".{class}"))
                    .collect();
                format!("{} {classes}", widget.type_().name())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gtk::glib;
    use gtk::prelude::*;

    use super::tree;

    fn settle() {
        let context = glib::MainContext::default();
        for _ in 0..30 {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Makes widgets, so it only runs on a private Broadway display and refuses anything else, the desktop you are
    /// sitting at included; and it wants a session bus, a `HOME` and a runtime folder of its own:
    /// `gtk4-broadwayd :7 &` then
    /// `GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 dbus-run-session -- cargo test -p autark-dock every_control_of_the_dock_has_a_name -- --ignored`
    /// with `WAYLAND_DISPLAY` unset, and `HOME`, `XDG_RUNTIME_DIR` (the same for both) and the `XDG_*_HOME` in a folder
    /// under the temporary one.
    #[test]
    #[ignore = "needs GDK_BACKEND=broadway"]
    fn every_control_of_the_dock_has_a_name() {
        assert_eq!(
            std::env::var("GDK_BACKEND").as_deref(),
            Ok("broadway"),
            "this test makes windows: run it on a private Broadway display (see its doc comment)"
        );
        assert!(
            std::env::var_os("WAYLAND_DISPLAY").is_none(),
            "this test must not reach the desktop you are sitting at: unset WAYLAND_DISPLAY"
        );
        for var in ["HOME", "XDG_RUNTIME_DIR"] {
            let dir = std::env::var_os(var).unwrap_or_default();
            assert!(
                std::path::Path::new(&dir).starts_with(std::env::temp_dir()),
                "give this test a {var} of its own, under the temporary folder"
            );
        }
        gtk::init().expect("a Broadway display (gtk4-broadwayd, BROADWAY_DISPLAY)");

        let app = gtk::Application::builder()
            .application_id("org.autark.DockTreeTest")
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        crate::start(&app);
        let dock = crate::DOCK.with_borrow(Clone::clone).expect("a dock");
        *dock.windows.borrow_mut() = vec![autark_common::toplevels::Window {
            id: 1,
            app_id: "org.example.Editor".into(),
            title: "notes.txt".into(),
            activated: true,
            minimized: false,
            fullscreen: false,
        }];
        dock.update();
        settle();
        // The running app's menu.
        let last = dock.items.borrow().len() - 1;
        let item = dock.items.borrow()[last].clone();
        dock.menu(last, &item);
        settle();

        let root: &gtk::Widget = dock.window.upcast_ref();
        let missing = tree::unnamed(root);
        assert!(missing.is_empty(), "controls with no name: {missing:#?}");
        // A button that shows words is tied to them by GTK: a name given to it must still be the one said.
        let worded = gtk::Button::with_label("Left");
        super::name(&worded, "Move left");
        let overruled = tree::overruled();
        assert!(
            overruled.is_empty(),
            "names GTK says something else for: {overruled:#?}"
        );
        assert_eq!(tree::name_of(&item).as_deref(), Some("org.example.Editor"));
        // The icon and at least the menu's window and Quit.
        let found = tree::controls(root).len();
        assert!(found >= 3, "{found} controls");
        eprintln!("{found} controls of the dock, all named");
    }
}
