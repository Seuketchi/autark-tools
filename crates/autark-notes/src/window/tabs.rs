//! One tab for each open note; the strip shows from two up.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{glib, pango};

use super::Notes;

/// The tab strip.
pub(super) struct State {
    pub(super) strip: gtk::Box,
    /// Holds the strip: more tabs than there is room for scroll, and don't widen the window.
    pub(super) scroller: gtk::ScrolledWindow,
}

impl State {
    pub(super) fn new() -> Self {
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        strip.add_css_class("tab-strip");
        let scroller = gtk::ScrolledWindow::builder()
            .child(&strip)
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        let state = Self { strip, scroller };
        state.show(false);
        state
    }

    pub(super) fn show(&self, shown: bool) {
        self.strip.set_visible(shown);
        self.scroller.set_visible(shown);
    }
}

/// Brings `tab` into the strip's view, once it has its place.
fn scroll_to(scroller: &gtk::ScrolledWindow, tab: &gtk::Box) {
    let (viewport, tab) = (scroller.child(), tab.downgrade());
    glib::idle_add_local_once(move || {
        if let Some(tab) = tab.upgrade()
            && let Some(viewport) = viewport.and_downcast::<gtk::Viewport>()
            && tab.is_mapped()
        {
            viewport.scroll_to(&tab, None);
        }
    });
}

impl Notes {
    pub(super) fn refresh_tabs(self: &Rc<Self>) {
        while let Some(child) = self.strip.strip.first_child() {
            self.strip.strip.remove(&child);
        }
        let tabs = self.tabs.borrow();
        self.strip.show(tabs.len() > 1 && self.frame.beside_note());
        let vault = self.vault.borrow();
        for (index, path) in tabs.iter().enumerate() {
            let title = vault
                .get(path)
                .map(|note| note.title.clone())
                .unwrap_or_default();
            let label = gtk::Label::builder()
                .label(&title)
                .ellipsize(pango::EllipsizeMode::End)
                .max_width_chars(18)
                .build();
            let select = gtk::Button::builder().child(&label).build();
            let close = gtk::Button::from_icon_name("window-close-symbolic");
            close.add_css_class("close");
            close.set_tooltip_text(Some("Close tab (Ctrl+W)"));
            close.update_property(&[gtk::accessible::Property::Label(&format!("Close {title}"))]);
            close.set_valign(gtk::Align::Center);
            let tab = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            tab.add_css_class("tab");
            tab.set_valign(gtk::Align::Center);
            if index == self.tab.get() {
                tab.add_css_class("current");
                scroll_to(&self.strip.scroller, &tab);
            }
            tab.append(&select);
            tab.append(&close);
            let (weak, path) = (Rc::downgrade(self), path.clone());
            select.connect_clicked(move |_| {
                if let Some(notes) = weak.upgrade() {
                    notes.open(&path);
                }
            });
            let weak = Rc::downgrade(self);
            close.connect_clicked(move |_| {
                if let Some(notes) = weak.upgrade() {
                    notes.close_tab(index);
                }
            });
            self.strip.strip.append(&tab);
        }
        let new = gtk::Button::from_icon_name("list-add-symbolic");
        new.add_css_class("new-tab");
        new.set_valign(gtk::Align::Center);
        new.set_tooltip_text(Some("Open in a new tab (Ctrl+T)"));
        new.update_property(&[gtk::accessible::Property::Label("Open in a new tab")]);
        let weak = Rc::downgrade(self);
        new.connect_clicked(move |_| {
            if let Some(notes) = weak.upgrade() {
                notes.quick_open(true);
            }
        });
        self.strip.strip.append(&new);
    }

    pub(super) fn close_tab(self: &Rc<Self>, index: usize) {
        if self.tabs.borrow().len() < 2 || index >= self.tabs.borrow().len() {
            return;
        }
        if !self.save() {
            return;
        }
        self.tabs.borrow_mut().remove(index);
        let current = self.tab.get();
        let next = if index < current {
            current - 1
        } else {
            current.min(self.tabs.borrow().len() - 1)
        };
        self.tab.set(next);
        let path = self.tabs.borrow()[next].clone();
        self.open(&path);
    }

    pub(super) fn cycle_tab(self: &Rc<Self>, step: isize) {
        let count = self.tabs.borrow().len();
        if count < 2 {
            return;
        }
        let next = (self.tab.get() as isize + step).rem_euclid(count as isize) as usize;
        let path = self.tabs.borrow()[next].clone();
        self.open(&path);
    }

    /// Forgets tabs for notes that are gone.
    pub(super) fn prune_tabs(self: &Rc<Self>) {
        let current = self.tabs.borrow().get(self.tab.get()).cloned();
        self.tabs
            .borrow_mut()
            .retain(|path| self.vault.borrow().get(path).is_some());
        let tabs = self.tabs.borrow();
        let index = current
            .and_then(|current| tabs.iter().position(|tab| *tab == current))
            .unwrap_or(0);
        self.tab.set(index.min(tabs.len().saturating_sub(1)));
        drop(tabs);
        self.refresh_tabs();
    }
}

#[cfg(test)]
mod tests {
    use super::super::frame::Page;
    use super::super::testing::{app, current, notes, settle, typed, vault};
    use super::*;

    fn window(name: &str) -> (std::path::PathBuf, Rc<Notes>) {
        let root = vault(name, &[("A.md", "a"), ("B.md", "b"), ("C.md", "c")]);
        let notes = notes(&app(), &root);
        notes.window.present();
        notes.open("A.md");
        settle();
        (root, notes)
    }

    fn press(notes: &Notes, action: &str) {
        ActionGroupExt::activate_action(&notes.window, action, None);
        settle();
    }

    /// What the strip holds: each tab's class, and the last button's.
    fn strip(notes: &Notes) -> Vec<String> {
        let mut found = Vec::new();
        let mut next = notes.strip.strip.first_child();
        while let Some(widget) = next {
            let classes = widget.css_classes();
            let kind = ["tab", "new-tab"]
                .into_iter()
                .find(|kind| classes.iter().any(|class| class == kind));
            found.push(kind.unwrap_or("?").to_owned());
            next = widget.next_sibling();
        }
        found
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_strip_shows_from_two_notes_up_and_ends_in_a_plus() {
        let (_, notes) = window("tabs-strip");
        assert!(!notes.strip.strip.is_visible());
        notes.show("B.md", true);
        settle();
        assert!(notes.strip.strip.is_visible());
        assert_eq!(strip(&notes), ["tab", "tab", "new-tab"]);
        let plus = notes.strip.strip.last_child().and_downcast::<gtk::Button>();
        plus.expect("the plus").emit_clicked();
        assert!(notes.switcher.is_shown());
        assert!(notes.switch_to_new_tab.get());
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_other_pages_have_no_strip_and_quick_open_keeps_the_tab_keys_from_it() {
        let (_, notes) = window("tabs-pages");
        notes.show("B.md", true);
        settle();
        notes.go(Page::Graph);
        assert!(!notes.strip.strip.is_visible());
        notes.go(Page::Note);
        assert!(notes.strip.strip.is_visible());
        // Behind the dim, nothing is closed or gone round.
        notes.quick_open(false);
        press(&notes, "close-tab");
        press(&notes, "next-tab");
        assert_eq!(strip(&notes), ["tab", "tab", "new-tab"]);
        assert_eq!(current(&notes).as_deref(), Some("B.md"));
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn many_tabs_scroll_and_leave_the_window_as_wide() {
        let held: Vec<(String, &str)> = (0..30).map(|i| (format!("Note {i:02}.md"), "x")).collect();
        let held: Vec<(&str, &str)> = held
            .iter()
            .map(|(name, text)| (name.as_str(), *text))
            .collect();
        let notes = notes(&app(), &vault("tabs-many", &held));
        notes.window.present();
        notes.open(held[0].0);
        settle();
        let narrow = notes.window.measure(gtk::Orientation::Horizontal, -1).0;
        for (path, _) in &held[1..] {
            notes.show(path, true);
        }
        settle();
        assert_eq!(
            notes.window.measure(gtk::Orientation::Horizontal, -1).0,
            narrow
        );
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_tab_keys_open_close_and_go_round_the_tabs() {
        let (_, notes) = window("tabs-keys");
        let app = notes.window.application().unwrap();
        for (action, keys) in [
            ("win.new-tab", vec!["<Control>t"]),
            ("win.close-tab", vec!["<Control>w"]),
            ("win.next-tab", vec!["<Control>Page_Down", "<Control>Tab"]),
            (
                "win.previous-tab",
                vec!["<Control>Page_Up", "<Shift><Control>Tab"],
            ),
        ] {
            assert_eq!(app.accels_for_action(action), keys, "{action}");
        }
        press(&notes, "new-tab");
        assert!(notes.switcher.is_shown() && notes.switch_to_new_tab.get());
        notes.switcher.hide();
        notes.show("B.md", true);
        notes.show("C.md", true);
        let at = || current(&notes).unwrap();
        press(&notes, "next-tab");
        assert_eq!(at(), "A.md", "round from the last");
        press(&notes, "previous-tab");
        assert_eq!(at(), "C.md", "and back");
        press(&notes, "previous-tab");
        assert_eq!(at(), "B.md");
        press(&notes, "close-tab");
        assert_eq!(*notes.tabs.borrow(), ["A.md", "C.md"]);
        assert_eq!(at(), "C.md", "the one that took its place");
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn closing_a_tab_writes_it_first() {
        let (root, notes) = window("tabs-close");
        notes.show("B.md", true);
        settle();
        typed(&notes, " written");
        press(&notes, "close-tab");
        let written = std::fs::read_to_string(root.join("B.md")).unwrap();
        assert_eq!(written, "b written");
        assert_eq!(*notes.tabs.borrow(), ["A.md"]);
        notes.window.destroy();
    }
}
