//! Find and replace in the open note.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;

use super::Notes;

/// The find bar's widgets, and the match it is on.
pub(super) struct State {
    pub(super) bar: gtk::Revealer,
    entry: gtk::SearchEntry,
    count: gtk::Label,
    replace_row: gtk::Box,
    replace_entry: gtk::Entry,
    index: Cell<usize>,
    previous: gtk::Button,
    next: gtk::Button,
    close: gtk::Button,
    replace_one: gtk::Button,
    replace_all: gtk::Button,
}

impl State {
    pub(super) fn new() -> Self {
        let find_entry = gtk::SearchEntry::builder()
            .placeholder_text("Find")
            .hexpand(true)
            .build();
        let find_count = gtk::Label::new(None);
        find_count.add_css_class("count");
        let previous = gtk::Button::from_icon_name("go-up-symbolic");
        previous.set_tooltip_text(Some("Previous (Shift+Enter)"));
        let next = gtk::Button::from_icon_name("go-down-symbolic");
        next.set_tooltip_text(Some("Next (Enter)"));
        let close_find = gtk::Button::from_icon_name("window-close-symbolic");
        close_find.set_tooltip_text(Some("Close (Esc)"));
        for (button, name) in [
            (&previous, "Previous match"),
            (&next, "Next match"),
            (&close_find, "Close find"),
        ] {
            button.add_css_class("square");
            button.update_property(&[gtk::accessible::Property::Label(name)]);
        }
        let find_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for widget in [
            find_entry.upcast_ref::<gtk::Widget>(),
            find_count.upcast_ref(),
            previous.upcast_ref(),
            next.upcast_ref(),
            close_find.upcast_ref(),
        ] {
            find_row.append(widget);
        }
        let replace_entry = gtk::Entry::builder()
            .placeholder_text("Replace with")
            .hexpand(true)
            .build();
        replace_entry.update_property(&[gtk::accessible::Property::Label("Replace with")]);
        let replace_one = gtk::Button::with_label("Replace");
        let replace_all = gtk::Button::with_label("All");
        replace_one.add_css_class("filled");
        replace_all.add_css_class("filled");
        let replace_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        replace_row.append(&replace_entry);
        replace_row.append(&replace_one);
        replace_row.append(&replace_all);
        let find_bar = gtk::Box::new(gtk::Orientation::Vertical, 6);
        find_bar.add_css_class("find");
        find_bar.append(&find_row);
        find_bar.append(&replace_row);
        let bar = gtk::Revealer::builder()
            .child(&find_bar)
            .reveal_child(false)
            .transition_duration(autark_common::motion::millis(
                autark_common::motion::STANDARD,
            ))
            .build();
        Self {
            bar,
            entry: find_entry,
            count: find_count,
            replace_row,
            replace_entry,
            index: Cell::new(0),
            previous,
            next,
            close: close_find,
            replace_one,
            replace_all,
        }
    }
}

pub(super) fn connect(notes: &Rc<Notes>) {
    let find = &notes.find;
    notes.connect_find(
        &find.previous,
        &find.next,
        &find.close,
        &find.replace_one,
        &find.replace_all,
    );
}

impl Notes {
    fn connect_find(
        self: &Rc<Self>,
        previous: &gtk::Button,
        next: &gtk::Button,
        close: &gtk::Button,
        replace_one: &gtk::Button,
        replace_all: &gtk::Button,
    ) {
        let weak = Rc::downgrade(self);
        self.find.entry.connect_search_changed(move |entry| {
            if let Some(notes) = weak.upgrade() {
                notes.editor.find(&entry.text());
                notes.found(notes.editor.match_from_cursor());
            }
        });
        let step = |notes: &Rc<Self>, forward: bool| {
            let count = notes.editor.match_count();
            if count > 0 {
                let index = notes.find.index.get();
                notes.found(if forward {
                    (index + 1) % count
                } else {
                    (index + count - 1) % count
                });
            }
        };
        let weak = Rc::downgrade(self);
        self.find.entry.connect_activate(move |_| {
            if let Some(notes) = weak.upgrade() {
                step(&notes, true);
            }
        });
        let weak = Rc::downgrade(self);
        self.find.entry.connect_next_match(move |_| {
            if let Some(notes) = weak.upgrade() {
                step(&notes, true);
            }
        });
        let weak = Rc::downgrade(self);
        self.find.entry.connect_previous_match(move |_| {
            if let Some(notes) = weak.upgrade() {
                step(&notes, false);
            }
        });
        let weak = Rc::downgrade(self);
        next.connect_clicked(move |_| {
            if let Some(notes) = weak.upgrade() {
                step(&notes, true);
            }
        });
        let weak = Rc::downgrade(self);
        previous.connect_clicked(move |_| {
            if let Some(notes) = weak.upgrade() {
                step(&notes, false);
            }
        });
        let weak = Rc::downgrade(self);
        self.find.entry.connect_stop_search(move |_| {
            if let Some(notes) = weak.upgrade() {
                notes.hide_find();
            }
        });
        let weak = Rc::downgrade(self);
        close.connect_clicked(move |_| {
            if let Some(notes) = weak.upgrade() {
                notes.hide_find();
            }
        });
        let weak = Rc::downgrade(self);
        replace_one.connect_clicked(move |_| {
            let Some(notes) = weak.upgrade() else { return };
            notes
                .editor
                .replace_match(notes.find.index.get(), &notes.find.replace_entry.text());
            // The cursor is left after what was written: on from there, or a word that holds what was looked for is
            // found again in its own place.
            notes.found(notes.editor.match_from_cursor());
        });
        let weak = Rc::downgrade(self);
        replace_all.connect_clicked(move |_| {
            let Some(notes) = weak.upgrade() else { return };
            let replaced = notes.editor.replace_all(&notes.find.replace_entry.text());
            notes.find.count.set_label(&format!("Replaced {replaced}"));
        });
    }

    pub(super) fn show_find(self: &Rc<Self>, replace: bool) {
        if self.current.borrow().is_none() {
            return;
        }
        self.frame.note_view.set_active(true);
        self.find.replace_row.set_visible(replace);
        self.find.bar.set_reveal_child(true);
        // Start from the selection, as most editors do.
        if let Some((start, end)) = self.editor.buffer.selection_bounds() {
            let selected = self.editor.buffer.text(&start, &end, false);
            if !selected.contains('\n') {
                self.find.entry.set_text(&selected);
            }
        }
        self.find.entry.grab_focus();
        self.editor.find(&self.find.entry.text());
        self.found(self.editor.match_from_cursor());
    }

    fn hide_find(self: &Rc<Self>) {
        self.find.bar.set_reveal_child(false);
        self.editor.find("");
        self.editor.view.grab_focus();
    }

    /// Selects match `index` and shows where it is in the count.
    pub(super) fn found(&self, index: usize) {
        let count = self.editor.match_count();
        self.find.index.set(index);
        if count == 0 {
            self.find
                .count
                .set_label(if self.find.entry.text().is_empty() {
                    ""
                } else {
                    "No matches"
                });
            return;
        }
        self.editor.select_match(index);
        self.find
            .count
            .set_label(&format!("{} of {count}", index + 1));
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gtk::glib;

    use super::super::testing::{app, notes, settle, vault};
    use super::*;

    const BEDS: &str = "one bed\ntwo bed\nthree bed\nfour bed";

    /// The find bar over a note of four matches, the cursor before them all.
    fn window(name: &str) -> Rc<Notes> {
        let notes = notes(&app(), &vault(name, &[("Plot.md", BEDS)]));
        notes.window.present();
        notes.open("Plot.md");
        settle();
        notes
            .editor
            .buffer
            .place_cursor(&notes.editor.buffer.start_iter());
        notes.show_find(true);
        notes
    }

    /// The field tells of its words a moment after they are typed.
    fn type_in_find(notes: &Notes, words: &str) {
        notes.find.entry.set_text(words);
        let until = Instant::now() + Duration::from_millis(400);
        while Instant::now() < until {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
        settle();
    }

    fn text(notes: &Notes) -> String {
        let (start, end) = notes.editor.buffer.bounds();
        notes.editor.buffer.text(&start, &end, true).into()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_count_says_which_match_and_when_there_is_none() {
        let notes = window("find-count");
        type_in_find(&notes, "bed");
        assert_eq!(notes.find.count.text(), "1 of 4");
        notes.find.next.emit_clicked();
        assert_eq!(notes.find.count.text(), "2 of 4");
        notes.find.previous.emit_clicked();
        notes.find.previous.emit_clicked();
        assert_eq!(notes.find.count.text(), "4 of 4");
        type_in_find(&notes, "pond");
        assert_eq!(notes.find.count.text(), "No matches");
        type_in_find(&notes, "");
        assert_eq!(notes.find.count.text(), "");
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn replace_goes_on_past_what_it_wrote() {
        let notes = window("find-replace-one");
        type_in_find(&notes, "bed");
        notes.find.replace_entry.set_text("beds");
        notes.find.replace_one.emit_clicked();
        settle();
        notes.find.replace_one.emit_clicked();
        settle();
        assert_eq!(text(&notes), "one beds\ntwo beds\nthree bed\nfour bed");
        assert_eq!(notes.find.count.text(), "3 of 4");
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn replace_all_says_how_many_and_one_undo_puts_them_back() {
        let notes = window("find-replace");
        type_in_find(&notes, "bed");
        notes.find.replace_entry.set_text("plot");
        notes.find.replace_all.emit_clicked();
        settle();
        assert_eq!(notes.find.count.text(), "Replaced 4");
        assert_eq!(text(&notes), BEDS.replace("bed", "plot"));
        notes.editor.buffer.undo();
        assert_eq!(text(&notes), BEDS);
        notes.window.destroy();
    }
}
