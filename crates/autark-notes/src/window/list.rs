//! The note list: pinned notes first, then the newest.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, pango};

use super::{Notes, menu};
use crate::paper;
use crate::vault::Note;

/// The list's widgets.
pub(super) struct State {
    pub(super) rows: gtk::Box,
    pub(super) scroller: gtk::ScrolledWindow,
    pinned: gtk::Label,
    others: gtk::Label,
    empty: gtk::Label,
    /// What is in it, so a save that changes nothing shown leaves it be and one that changes a note remakes that row
    /// only: with hundreds of notes, remaking them all would be felt in the typing.
    shown: RefCell<Shown>,
}

#[derive(Default)]
struct Shown {
    rows: Vec<(Row, gtk::Button)>,
    current: Option<String>,
    empty: &'static str,
}

/// One row of the note list, as it was built.
#[derive(Clone, PartialEq)]
struct Row {
    path: String,
    title: String,
    date: String,
    preview: String,
    pinned: bool,
}

impl State {
    pub(super) fn new() -> Self {
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 2);
        rows.add_css_class("note-list");
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&rows)
            .build();
        let empty = gtk::Label::new(None);
        empty.add_css_class("empty");
        Self {
            rows,
            scroller,
            pinned: heading("Pinned"),
            others: heading("Notes"),
            empty,
            shown: RefCell::default(),
        }
    }
}

fn heading(words: &str) -> gtk::Label {
    let heading = gtk::Label::builder().label(words).xalign(0.0).build();
    heading.add_css_class("heading");
    heading
}

/// A label on one line, cut where the list ends: a long one never widens the list.
fn one_line(words: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(words)
        .xalign(0.0)
        .hexpand(true)
        .max_width_chars(1)
        .ellipsize(pango::EllipsizeMode::End)
        .build()
}

impl Notes {
    /// The notes the list shows: pinned first, then newest first.
    pub(super) fn shown(&self) -> Vec<String> {
        let vault = self.vault.borrow();
        let state = self.state.borrow();
        let folder = self.folder.borrow();
        let tag = self.tag.borrow();
        let query = self.frame.search.text();
        let mut notes: Vec<&Note> = vault
            .notes
            .iter()
            .filter(|note| folder.as_ref().is_none_or(|folder| &note.folder == folder))
            .filter(|note| {
                tag.as_ref()
                    .is_none_or(|tag| note.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
            })
            .filter(|note| note.matches(&query))
            .collect();
        notes.sort_by_key(|note| {
            (
                !state.is_pinned(&note.path),
                std::cmp::Reverse(note.modified),
            )
        });
        notes.into_iter().map(|note| note.path.clone()).collect()
    }

    pub(super) fn refresh_list(self: &Rc<Self>) {
        let paths = self.shown();
        let empty = if !paths.is_empty() {
            ""
        } else if self.frame.search.text().is_empty() {
            "No notes here yet"
        } else {
            "No notes match"
        };
        let rows: Vec<Row> = {
            let vault = self.vault.borrow();
            let state = self.state.borrow();
            paths
                .into_iter()
                .filter_map(|path| {
                    let note = vault.get(&path)?;
                    Some(Row {
                        pinned: state.is_pinned(&path),
                        title: note.title.clone(),
                        date: paper::when(note.modified),
                        preview: note.preview.clone(),
                        path,
                    })
                })
                .collect()
        };
        let current = self.current.borrow().clone();
        let list = &self.list;
        {
            let shown = list.shown.borrow();
            if shown.empty == empty
                && shown.current == current
                && shown.rows.iter().map(|(row, _)| row).eq(&rows)
            {
                return;
            }
        }
        let mut old: HashMap<String, (Row, gtk::Button)> = list
            .shown
            .take()
            .rows
            .into_iter()
            .map(|(row, button)| (row.path.clone(), (row, button)))
            .collect();
        let mut built = Vec::with_capacity(rows.len());
        let mut order: Vec<gtk::Widget> = Vec::new();
        let mut group = None;
        for row in rows {
            if group != Some(row.pinned) {
                group = Some(row.pinned);
                let heading = if row.pinned {
                    &list.pinned
                } else {
                    &list.others
                };
                order.push(heading.clone().upcast());
            }
            let button = match old.remove(&row.path) {
                Some((was, button)) if was == row => button,
                changed => {
                    if let Some((_, gone)) = changed {
                        list.rows.remove(&gone);
                    }
                    self.note_row(&row)
                }
            };
            if current.as_deref() == Some(row.path.as_str()) {
                button.add_css_class("current");
            } else {
                button.remove_css_class("current");
            }
            order.push(button.clone().upcast());
            built.push((row, button));
        }
        if built.is_empty() {
            list.empty.set_label(empty);
            order.push(list.empty.clone().upcast());
        }
        // Out with what is gone, then each into its place: a row already there is not touched.
        for (_, gone) in old.into_values() {
            list.rows.remove(&gone);
        }
        for label in [&list.pinned, &list.others, &list.empty] {
            if label.parent().is_some() && !order.iter().any(|widget| widget == label) {
                list.rows.remove(label);
            }
        }
        let mut last: Option<gtk::Widget> = None;
        for widget in order {
            if widget.parent().is_none() {
                list.rows.insert_child_after(&widget, last.as_ref());
            } else if widget.prev_sibling() != last {
                list.rows.reorder_child_after(&widget, last.as_ref());
            }
            last = Some(widget);
        }
        list.shown.replace(Shown {
            rows: built,
            current,
            empty,
        });
    }

    fn note_row(self: &Rc<Self>, row: &Row) -> gtk::Button {
        let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if row.pinned {
            title_row.append(&gtk::Image::from_icon_name("view-pin-symbolic"));
        }
        let title = one_line(&row.title);
        title.add_css_class("note-title");
        title_row.append(&title);
        let date = gtk::Label::new(Some(&row.date));
        date.add_css_class("date");
        let preview = one_line(&row.preview);
        preview.add_css_class("preview");
        let sub = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        sub.append(&date);
        sub.append(&preview);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
        content.set_valign(gtk::Align::Center);
        content.append(&title_row);
        content.append(&sub);
        let button = gtk::Button::builder().child(&content).build();
        button.add_css_class("note");
        let pinned = if row.pinned { "Pinned. " } else { "" };
        button.update_property(&[
            gtk::accessible::Property::Label(&row.title),
            gtk::accessible::Property::Description(&format!(
                "{pinned}{}. {}",
                row.date, row.preview
            )),
        ]);
        let weak = Rc::downgrade(self);
        let path = row.path.clone();
        button.connect_clicked(move |_| {
            if let Some(notes) = weak.upgrade() {
                notes.open(&path);
            }
        });
        let menu = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let weak = Rc::downgrade(self);
        // Weak, as the button holds the gesture that holds this.
        let anchor = button.downgrade();
        let path = row.path.clone();
        menu.connect_pressed(move |_, _, x, y| {
            if let (Some(notes), Some(anchor)) = (weak.upgrade(), anchor.upgrade()) {
                menu::for_note(&notes, &anchor, &path, Some((x, y)));
            }
        });
        button.add_controller(menu);
        button
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gtk::glib;

    use std::time::SystemTime;

    use super::super::testing::{app, notes, settle, typed, vault};
    use super::*;

    fn window(name: &str, held: &[(&str, &str)]) -> Rc<Notes> {
        let notes = notes(&app(), &vault(name, held));
        notes.window.present();
        pump();
        notes
    }

    fn pump() {
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
        settle();
    }

    /// What is in the list, from the top.
    fn children(notes: &Notes) -> Vec<gtk::Widget> {
        let mut found = Vec::new();
        let mut next = notes.list.rows.first_child();
        while let Some(widget) = next {
            next = widget.next_sibling();
            found.push(widget);
        }
        found
    }

    /// A heading's words, or a row's title.
    fn words(widget: &gtk::Widget) -> String {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            return label.text().into();
        }
        let content = widget.first_child().unwrap();
        let mut next = content.first_child().unwrap().first_child();
        while let Some(part) = next {
            if let Some(label) = part.downcast_ref::<gtk::Label>() {
                return label.text().into();
            }
            next = part.next_sibling();
        }
        panic!("a row with no title")
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn pinned_notes_come_first_and_then_the_newest() {
        let root = vault(
            "list-order",
            &[("Old.md", "o"), ("Middle.md", "m"), ("New.md", "n")],
        );
        let now = SystemTime::now();
        for (name, age) in [("Old.md", 300), ("Middle.md", 200), ("New.md", 100)] {
            let file = std::fs::File::options()
                .write(true)
                .open(root.join(name))
                .unwrap();
            file.set_modified(now - Duration::from_secs(age)).unwrap();
        }
        let notes = notes(&app(), &root);
        notes.window.present();
        pump();
        let seen = || children(&notes).iter().map(words).collect::<Vec<_>>();
        assert_eq!(seen(), ["Notes", "New", "Middle", "Old"]);
        notes.toggle_pin("Old.md");
        settle();
        assert_eq!(seen(), ["Pinned", "Old", "Notes", "New", "Middle"]);
        notes.toggle_pin("Old.md");
        settle();
        assert_eq!(seen(), ["Notes", "New", "Middle", "Old"]);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_save_that_changes_nothing_shown_leaves_the_list_alone() {
        let long = format!("Heading line\n\n{}", "body ".repeat(60));
        let notes = window("list-same", &[("Long.md", &long), ("Other.md", "x")]);
        notes.open("Long.md");
        // Saved once, it is the newest note, at the top.
        typed(&notes, " first");
        assert!(notes.save());
        settle();
        let before = children(&notes);
        typed(&notes, " more");
        assert!(notes.save());
        settle();
        assert_eq!(children(&notes), before);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn typing_in_one_of_640_notes_remakes_only_its_row() {
        let held: Vec<(String, String)> = (0..640)
            .map(|n| (format!("Note {n:03}.md"), "a line".to_owned()))
            .collect();
        let held: Vec<(&str, &str)> = held
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let notes = window("list-many", &held);
        notes.open("Note 320.md");
        settle();
        let before = children(&notes);
        typed(&notes, " more");
        assert!(notes.save());
        settle();
        let after = children(&notes);
        assert_eq!(after.len(), before.len());
        let kept = after
            .iter()
            .filter(|widget| before.contains(widget))
            .count();
        assert_eq!(kept, after.len() - 1);
        // The one made anew is the note just written, now the newest.
        assert_eq!(words(&after[1]), "Note 320");
        assert!(after[1].has_css_class("current"));
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_long_title_and_first_line_do_not_widen_the_list() {
        let width = |name: &str, title: &str, text: &str| {
            let path = format!("{title}.md");
            let notes = window(name, &[(&path, text)]);
            // The list is beside an open note.
            notes.open(&path);
            pump();
            let drawn = notes.list.scroller.compute_bounds(&notes.window).unwrap();
            let width = drawn.width().round() as i32;
            notes.window.destroy();
            width
        };
        assert_eq!(
            width(
                "list-long",
                &"a very long title ".repeat(10),
                &"and a very long first line ".repeat(20)
            ),
            width("list-short", "Short", "line")
        );
    }

    #[test]
    fn todays_notes_show_the_time_as_the_clock_setting_says() {
        let now = SystemTime::now();
        let twelve = crate::paper::when_as(now, true);
        assert!(
            twelve.ends_with(" AM") || twelve.ends_with(" PM"),
            "{twelve}"
        );
        assert_eq!(crate::paper::when_as(now, false).len(), 5);
    }
}
