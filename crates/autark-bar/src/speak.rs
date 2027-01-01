//! What a screen reader says for the bar's controls: names for the ones with no words on them, or whose words say
//! too little alone.

use gtk::glib;
use gtk::prelude::*;

/// Gives `widget` the name a screen reader speaks. A menu button's own button is what takes the focus, so it is given
/// the name too.
pub fn name<W: IsA<gtk::Accessible> + IsA<glib::Object>>(widget: &W, label: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(label)]);
    // GTK ties a button with a text label to that label, which would be said instead. Call this after any `set_label`.
    widget.reset_relation(gtk::AccessibleRelation::LabelledBy);
    #[cfg(test)]
    tree::named(widget.upcast_ref::<glib::Object>(), label);
    if let Some(menu) = widget
        .upcast_ref::<glib::Object>()
        .downcast_ref::<gtk::MenuButton>()
        && let Some(inner) = menu.first_child()
    {
        name(&inner, label);
    }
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
    use crate::shared::Shared;

    fn settle() {
        let context = glib::MainContext::default();
        for _ in 0..30 {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The list row under `root` that shows `text`.
    fn button_showing(root: &gtk::Widget, text: &str) -> gtk::Button {
        fn shows(widget: &gtk::Widget, text: &str) -> bool {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
                || std::iter::successors(widget.first_child(), |it| it.next_sibling())
                    .any(|child| shows(&child, text))
        }
        tree::controls(root)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.has_css_class("row") && shows(button.upcast_ref(), text))
            .unwrap_or_else(|| panic!("no row shows {text}"))
    }

    /// Makes widgets, so it only runs on a private Broadway display and refuses anything else, the desktop you are
    /// sitting at included; and it wants a session bus, a `HOME` and a runtime folder of its own:
    /// `gtk4-broadwayd :7 &` then
    /// `GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 dbus-run-session -- cargo test -p autark-bar every_control_of_the_bar_has_a_name -- --ignored`
    /// with `WAYLAND_DISPLAY` unset, and `HOME`, `XDG_RUNTIME_DIR` (the same for both) and the `XDG_*_HOME` in a folder
    /// under the temporary one.
    #[test]
    #[ignore = "needs GDK_BACKEND=broadway"]
    fn every_control_of_the_bar_has_a_name() {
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

        let shown = Shared::new(true);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.append(&crate::control::view(
            &crate::wifi::sample(),
            &Shared::new(crate::volume::sample()),
        ));
        root.append(&crate::notifications::view(&shown));
        root.append(&crate::recording::view(&shown));
        root.append(&crate::mpris::view(&crate::mpris::hub()));
        root.append(&crate::control::sample_vpn_prompt());
        // The two icons of the bar that say something by being there.
        let (plane, lock) = (crate::control::airplane_glyph(), crate::control::vpn_lock());
        root.append(&plane);
        root.append(&lock);
        let window = gtk::Window::builder().child(&root).build();
        window.present();
        settle();
        let root: &gtk::Widget = window.upcast_ref();

        // The password field under a network is built by a click on it.
        button_showing(root, "Cafe").emit_clicked();
        settle();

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
        assert_eq!(
            tree::name_of(&plane).as_deref(),
            Some("Airplane mode is on")
        );
        assert_eq!(tree::name_of(&lock).as_deref(), Some("VPN is connected"));
        // Rows whose strength, lock and check mark are only drawn say them in words.
        let name_of = |text: &str| tree::name_of(&button_showing(root, text));
        assert_eq!(
            name_of("Home").as_deref(),
            Some("Home, connected, secured, strong signal")
        );
        assert_eq!(
            name_of("Cafe").as_deref(),
            Some("Cafe, secured, weak signal")
        );
        assert_eq!(name_of("Speaker").as_deref(), Some("Speaker, in use"));
        assert_eq!(name_of("HDMI").as_deref(), Some("HDMI"));
        let names: Vec<String> = tree::controls(root)
            .iter()
            .filter_map(tree::name_of)
            .collect();
        for expected in [
            "Control Center",
            "Mute",
            "Volume",
            "Brightness",
            "Choose the output",
            "Next track",
            "Password for Cafe",
            "Stop recording",
            "Notifications",
        ] {
            assert!(
                names.iter().any(|name| name == expected),
                "{expected}: {names:#?}"
            );
        }
        eprintln!(
            "{} controls of the bar, all named",
            tree::controls(root).len()
        );
        window.destroy();
    }
}
