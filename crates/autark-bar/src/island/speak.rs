//! What a screen reader says for the Island's controls: names for the ones with no words on them (a round button with an
//! icon, a slider, a meter, a card that takes a click) or whose words say too little alone ("B", "0%", "1 h").
//! The pattern is `autark-files`' `speak`.

use gtk::glib;
use gtk::prelude::*;

/// Gives `widget` the name a screen reader speaks. A menu button's own button is what takes the focus, so it is given
/// the name too.
pub fn name<W: IsA<gtk::Accessible> + IsA<glib::Object>>(widget: &W, label: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(label)]);
    #[cfg(test)]
    tree::named(widget.upcast_ref::<glib::Object>(), label);
    let object = widget.upcast_ref::<glib::Object>();
    if let Some(menu) = object.downcast_ref::<gtk::MenuButton>()
        && let Some(inner) = menu.first_child()
    {
        name(&inner, label);
    }
}

/// Says more than the name does, spoken after it.
pub fn describe(widget: &impl IsA<gtk::Accessible>, text: &str) {
    widget.update_property(&[gtk::accessible::Property::Description(text)]);
}

/// Makes a box a named group: a card that takes a click, which a plain box cannot be named as. Call it when the box
/// is made, before it is on screen: the role can not change after.
pub fn group(widget: &gtk::Box, label: &str) {
    widget.set_accessible_role(gtk::AccessibleRole::Group);
    name(widget, label);
}

/// What a name says about a thing with a long text of its own (a copy, a notification): the start of it.
pub fn short(text: &str) -> String {
    const MAX: usize = 60;
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &flat[..at]),
        None => flat,
    }
}

/// A test that walks a widget tree and lists the controls a screen reader would have no name for.
#[cfg(test)]
pub mod tree {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::prelude::*;

    thread_local! {
        /// The widgets given a name with `name` and the name, since the test reads it back without a screen reader.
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

    /// Words that say something: "B", "1." and "0%" are on screen but tell nothing when spoken alone.
    fn words(text: &str) -> bool {
        text.chars().filter(|c| c.is_alphabetic()).count() >= 2
    }

    /// Whether anything inside `widget` shows words, which a button takes as its name. A menu hanging from it is not
    /// inside it.
    fn has_words(widget: &gtk::Widget) -> bool {
        let mut child = widget.first_child();
        while let Some(it) = child {
            if let Some(label) = it.downcast_ref::<gtk::Label>()
                && words(&label.text())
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
        if name_of(widget).is_some_and(|label| !label.trim().is_empty()) {
            return true;
        }
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            return button.label().is_some_and(|label| words(&label)) || has_words(widget);
        }
        false
    }

    /// Whether a click on this box (or a grid's cell) does something, so that it is a control though no button.
    fn takes_a_click(widget: &gtk::Widget) -> bool {
        if let Some(cell) = widget.downcast_ref::<gtk::FlowBoxChild>() {
            return cell
                .parent()
                .and_downcast::<gtk::FlowBox>()
                .is_some_and(|flow| flow.activates_on_single_click());
        }
        if widget.type_() != gtk::Box::static_type() {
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
            || (widget.is::<gtk::Entry>()
                && widget.parent().is_none_or(|p| !p.is::<gtk::SpinButton>()))
            || widget.is::<gtk::TextView>()
            || widget.is::<gtk::Scale>()
            || widget.is::<gtk::ProgressBar>()
            || widget.is::<gtk::Switch>()
            || widget.is::<gtk::DropDown>()
            || (widget.is::<gtk::DrawingArea>() && widget.is_focusable())
            || takes_a_click(widget)
    }

    /// Every control under `root` with no name, as "Type .css .classes", in tree order, and how many controls there
    /// were. Hidden ones count: they will be shown.
    pub fn unnamed(root: &gtk::Widget) -> (Vec<String>, usize) {
        let mut found = Vec::new();
        let mut controls = 0;
        let mut walk = vec![root.clone()];
        while let Some(widget) = walk.pop() {
            if is_control(&widget) {
                controls += 1;
                if !spoken(&widget) {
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
            }
            let mut child = widget.last_child();
            while let Some(it) = child {
                child = it.prev_sibling();
                walk.push(it);
            }
        }
        (found, controls)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gtk::glib;

    use super::super::pages;

    fn settle() {
        let context = glib::MainContext::default();
        for _ in 0..30 {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_long_text_is_cut_for_a_name_at_a_character() {
        assert_eq!(super::short("  two\n lines  "), "two lines");
        let long = "é".repeat(80);
        assert_eq!(super::short(&long), format!("{}…", "é".repeat(60)));
    }

    /// Builds the Island's card, pages and banner with made-up contents and checks that every control has a name. It
    /// makes widgets, so it only runs on a private Broadway display and refuses anything else, the desktop you are
    /// sitting at included; and it wants a session bus, a `HOME` and a runtime folder of its own, so that nothing of
    /// yours is read or touched:
    /// `gtk4-broadwayd :7 &` then
    /// `GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 dbus-run-session -- cargo test -p autark-bar speak -- --ignored`
    /// with `HOME`, `XDG_RUNTIME_DIR` (the same for both) and the other `XDG_*_HOME` in a folder under the temporary
    /// one.
    #[test]
    #[ignore = "needs GDK_BACKEND=broadway"]
    fn every_control_of_the_island_has_a_name() {
        assert_eq!(
            std::env::var("GDK_BACKEND").as_deref(),
            Ok("broadway"),
            "this test makes windows: run it on a private Broadway display (see its doc comment)"
        );
        let home = std::env::var_os("HOME").unwrap_or_default();
        assert!(
            std::path::Path::new(&home).starts_with(std::env::temp_dir()),
            "the pages read and write under HOME: give this test one of its own, under the temporary folder"
        );
        gtk::init().expect("a Broadway display (gtk4-broadwayd, BROADWAY_DISPLAY)");
        let dir = std::env::temp_dir().join(format!("autark-island-speak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let samples: Vec<(&str, gtk::Widget)> = vec![
            ("card", super::super::sample_card()),
            ("strip and banner", super::super::sample_strip()),
            ("agents", pages::agents::sample()),
            ("assistant", pages::assistant::sample()),
            ("camera", pages::camera::sample()),
            ("captures", pages::captures::sample(&dir)),
            ("clipboard", pages::clipboard::sample()),
            ("controls", pages::controls::sample()),
            ("downloads", pages::downloads::sample(&dir)),
            ("files", pages::files::sample(&dir)),
            ("manor", pages::manor::sample()),
            ("mixer", pages::mixer::sample()),
            ("music", pages::music::sample()),
            ("notifications", pages::notifications::sample()),
            ("scratchpad", pages::scratchpad::sample(&dir)),
            ("system", pages::system::sample()),
            ("tiles", pages::tiles::sample()),
            ("timer", pages::timer::sample()),
            ("tools", pages::tools::sample()),
        ];
        settle();

        let mut missing = Vec::new();
        let mut controls = 0;
        for (what, root) in &samples {
            let (unnamed, found) = super::tree::unnamed(root);
            assert!(found > 0, "{what}: the sample has no control at all");
            controls += found;
            missing.extend(unnamed.into_iter().map(|it| format!("{what}: {it}")));
        }
        assert!(missing.is_empty(), "controls with no name: {missing:#?}");
        eprintln!("{controls} controls of the Island, all named");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
