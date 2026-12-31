//! `autark-notes <file>`: one plain-text file in a window of its own, with no vault. For config files, scripts
//! and anything else that isn't a note, so nothing is autosaved or restyled: Save (Ctrl+S) writes it, and closing
//! with unsaved changes asks first.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use autark_common::{motion, theme};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::dialog;

/// From the top of a line of the text to the top of the next, as drawn.
const LINE: i32 = 24;
/// How wide a question of this window is drawn.
const QUESTION: i32 = 440;

struct File {
    window: gtk::ApplicationWindow,
    buffer: gtk::TextBuffer,
    view: gtk::TextView,
    path: PathBuf,
    name: String,
    /// The file's permissions as last seen: its copies are made with them, and so is a file another program deleted.
    mode: Cell<u32>,
    /// Where recovery copies go, and the one made of the text that could not be saved.
    recovery: PathBuf,
    copy: RefCell<Option<PathBuf>>,
    /// The copy of another program's version that a save which then failed has made.
    theirs: crate::save::Made,
    dirty: Cell<bool>,
    /// The file's text as last read or written, to tell a change made outside from ours.
    last_read: RefCell<String>,
    /// What says the text is not saved: the dot by the name, and Save lit.
    dot: gtk::Box,
    save_button: gtk::Button,
    /// The find bar.
    finder: gtk::Revealer,
    find: gtk::SearchEntry,
    replace: gtk::Entry,
    count: gtk::Label,
    /// The find bar's matches, as character ranges, and the one it is on.
    matches: RefCell<Vec<(i32, i32)>>,
    at: Cell<usize>,
    /// Matches are being replaced: they are looked for again once all are.
    replacing: Cell<bool>,
    /// Where the edit under way starts, and how many characters it puts there.
    edit: Cell<(i32, i32)>,
    /// The question asked before unsaved text is lost, while it is up.
    question: glib::WeakRef<gtk::Window>,
}

/// Opens `path`, which exists and is a file. Text only: a file that isn't UTF-8 is left alone.
pub fn open(app: &gtk::Application, path: &Path) -> Option<gtk::ApplicationWindow> {
    build(app, path, crate::save::recovery_dir()).map(|file| file.window.clone())
}

fn build(app: &gtk::Application, path: &Path, recovery: PathBuf) -> Option<Rc<File>> {
    let text = match std::fs::read(path)
        .map_err(|err| err.to_string())
        .and_then(|bytes| String::from_utf8(bytes).map_err(|_| "it isn't UTF-8 text".to_owned()))
        // No widget takes a NUL, and what holds one is not text.
        .and_then(|text| match text.contains('\0') {
            true => Err("it isn't text".to_owned()),
            false => Ok(text),
        }) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("notes: {}: {err}", path.display());
            return None;
        }
    };
    let mode = Cell::new(crate::save::mode_of(path, 0o600));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .default_width(820)
        .default_height(640)
        .build();
    window.add_css_class("notes");
    window.add_css_class("file");
    autark_common::app::adopt(&window);
    window.add_css_class("app-pane");
    window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

    let buffer = gtk::TextBuffer::new(None);
    buffer.set_text(&text);
    buffer.set_enable_undo(true);
    let view = gtk::TextView::builder()
        .buffer(&buffer)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::None)
        .vexpand(true)
        .build();
    view.add_css_class("code");
    view.connect_map(|view| {
        let (_, high) = view.create_pango_layout(Some("Ag")).pixel_size();
        let room = (LINE - high).max(0);
        view.set_pixels_above_lines(room / 2);
        view.set_pixels_below_lines(room - room / 2);
    });
    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .child(&view)
        .build();

    let title = gtk::Label::builder()
        .label(crate::window::display(path))
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::Start)
        .build();
    title.add_css_class("file-name");
    let dot = gtk::Box::builder()
        .accessible_role(gtk::AccessibleRole::Img)
        .valign(gtk::Align::Center)
        .visible(false)
        .build();
    dot.add_css_class("unsaved-dot");
    dot.update_property(&[gtk::accessible::Property::Label("Not saved yet")]);
    let names = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    names.set_hexpand(true);
    names.append(&title);
    names.append(&dot);
    let save_button = gtk::Button::with_label("Save");
    save_button.add_css_class("save");
    save_button.set_valign(gtk::Align::Center);
    save_button.set_tooltip_text(Some("Save (Ctrl+S)"));
    let search = square("system-search-symbolic", "Find");
    search.set_valign(gtk::Align::Center);
    search.set_tooltip_text(Some("Find (Ctrl+F)"));
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("toolbar");
    bar.add_css_class("app-header");
    bar.append(&names);
    bar.append(&save_button);
    bar.append(&search);
    autark_common::chrome::place_in_box(&bar, &autark_common::chrome::controls(true));

    // The find bar is the note's, so that it looks and reads the same.
    let find = gtk::SearchEntry::builder()
        .placeholder_text("Find")
        .hexpand(true)
        .build();
    let count = gtk::Label::new(None);
    count.add_css_class("count");
    let previous = square("go-up-symbolic", "Previous match");
    let next = square("go-down-symbolic", "Next match");
    let close_find = square("window-close-symbolic", "Close find");
    let find_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for widget in [
        find.upcast_ref::<gtk::Widget>(),
        count.upcast_ref(),
        previous.upcast_ref(),
        next.upcast_ref(),
        close_find.upcast_ref(),
    ] {
        find_row.append(widget);
    }
    let replace = gtk::Entry::builder()
        .placeholder_text("Replace with")
        .hexpand(true)
        .build();
    replace.update_property(&[gtk::accessible::Property::Label("Replace with")]);
    let replace_one = gtk::Button::with_label("Replace");
    let replace_all = gtk::Button::with_label("All");
    replace_one.add_css_class("filled");
    replace_all.add_css_class("filled");
    let replace_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    replace_row.append(&replace);
    replace_row.append(&replace_one);
    replace_row.append(&replace_all);
    let find_bar = gtk::Box::new(gtk::Orientation::Vertical, 6);
    find_bar.add_css_class("find");
    find_bar.append(&find_row);
    find_bar.append(&replace_row);
    let finder = gtk::Revealer::builder()
        .child(&find_bar)
        .transition_duration(motion::millis(motion::STANDARD))
        .build();

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("main");
    content.append(&gtk::WindowHandle::builder().child(&bar).build());
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sheet.add_css_class("app-sheet");
    sheet.set_overflow(gtk::Overflow::Hidden);
    sheet.append(&finder);
    sheet.append(&scroller);
    content.append(&sheet);
    window.set_child(Some(&content));

    let file = Rc::new(File {
        window: window.clone(),
        buffer,
        view,
        path: path.to_owned(),
        name,
        mode,
        recovery,
        copy: RefCell::default(),
        theirs: RefCell::default(),
        dirty: Cell::new(false),
        last_read: RefCell::new(text),
        dot,
        save_button,
        finder,
        find,
        replace,
        count,
        matches: RefCell::default(),
        at: Cell::new(0),
        replacing: Cell::new(false),
        edit: Cell::default(),
        question: glib::WeakRef::new(),
    });
    file.retitle();
    file.tag();
    file.connect_text();

    let on = |button: &gtk::Button, f: fn(&Rc<File>)| {
        let weak = Rc::downgrade(&file);
        button.connect_clicked(move |_| {
            if let Some(file) = weak.upgrade() {
                f(&file);
            }
        });
    };
    on(&file.save_button, |file| file.save(false));
    on(&search, |file| {
        if file.finder.reveals_child() {
            file.hide_find();
        } else {
            file.show_find(false);
        }
    });
    on(&previous, |file| file.step(false));
    on(&next, |file| file.step(true));
    on(&close_find, |file| file.hide_find());
    on(&replace_one, |file| file.replace_one());
    on(&replace_all, |file| file.replace_all());
    let weak = Rc::downgrade(&file);
    file.find.connect_search_changed(move |_| {
        if let Some(file) = weak.upgrade()
            && file.finder.reveals_child()
        {
            file.look_for(file.cursor());
        }
    });
    let weak = Rc::downgrade(&file);
    file.find.connect_activate(move |_| {
        if let Some(file) = weak.upgrade() {
            file.step(true);
        }
    });
    let weak = Rc::downgrade(&file);
    file.find.connect_next_match(move |_| {
        if let Some(file) = weak.upgrade() {
            file.step(true);
        }
    });
    let weak = Rc::downgrade(&file);
    file.find.connect_previous_match(move |_| {
        if let Some(file) = weak.upgrade() {
            file.step(false);
        }
    });

    // Ctrl+S saves; Ctrl+F and Ctrl+H open the find bar, Escape closes it.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&file);
    keys.connect_key_pressed(move |_, key, _, state| {
        let Some(file) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        match (ctrl, key) {
            (true, gdk::Key::s) => file.save(false),
            (true, gdk::Key::f) => file.show_find(false),
            (true, gdk::Key::h) => file.show_find(true),
            (false, gdk::Key::Escape) if file.finder.reveals_child() => file.hide_find(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    window.add_controller(keys);

    // Closing with unsaved changes asks. This also holds the file for as long as its window lasts.
    let held = file.clone();
    window.connect_close_request(move |_| {
        if !held.dirty.get() {
            return glib::Propagation::Proceed;
        }
        held.ask_to_close();
        glib::Propagation::Stop
    });

    file.buffer.place_cursor(&file.buffer.start_iter());
    file.view.grab_focus();
    Some(file)
}

/// A button that is only a sign, with its name for a screen reader.
fn square(icon: &str, name: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.add_css_class("square");
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

impl File {
    fn text(&self) -> String {
        let (start, end) = self.buffer.bounds();
        self.buffer.text(&start, &end, true).into()
    }

    /// Shows whether the text is saved: in the header, and in the window's name.
    fn retitle(&self) {
        let dirty = self.dirty.get();
        self.dot.set_visible(dirty);
        if dirty {
            self.save_button.add_css_class("suggested-action");
        } else {
            self.save_button.remove_css_class("suggested-action");
        }
        let unsaved = if dirty { "• " } else { "" };
        self.window
            .set_title(Some(&format!("{unsaved}{}", self.name)));
    }

    /// The colours over the text: comment lines dimmed, and what the find bar found. Markdown's `#` is a heading, so
    /// its lines are left alone.
    fn tag(self: &Rc<Self>) {
        let table = self.buffer.tag_table();
        // In this order, so that a match shows on a comment, and the one the bar is on over the others.
        for name in ["comment", "found", "at"] {
            table.add(&gtk::TextTag::new(Some(name)));
        }
        let weak = self.buffer.downgrade();
        let colour = move || {
            let Some(buffer) = weak.upgrade() else { return };
            let table = buffer.tag_table();
            let look = theme::look();
            let palette = &look.palette;
            for (name, ink, fill) in [
                ("comment", &palette.text2, None),
                ("found", &palette.accent_text, Some(&palette.accent_soft)),
                ("at", &palette.on_accent, Some(&palette.accent)),
            ] {
                let Some(tag) = table.lookup(name) else {
                    continue;
                };
                tag.set_foreground(Some(&theme::now(ink)));
                if let Some(fill) = fill {
                    tag.set_background(Some(&theme::now(fill)));
                }
            }
        };
        colour();
        theme::on_fade(&self.view, colour);
        self.dim(0, self.buffer.end_iter().offset());
    }

    /// Dims the comment lines among those from `from` to `to`.
    fn dim(&self, from: i32, to: i32) {
        let markdown = self.path.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        });
        if markdown {
            return;
        }
        let mut line = self.buffer.iter_at_offset(from);
        line.set_line_offset(0);
        loop {
            let mut end = line;
            if !end.ends_line() {
                end.forward_to_line_end();
            }
            self.buffer.remove_tag_by_name("comment", &line, &end);
            if self
                .buffer
                .text(&line, &end, true)
                .trim_start()
                .starts_with('#')
            {
                self.buffer.apply_tag_by_name("comment", &line, &end);
            }
            if end.offset() >= to || !line.forward_line() {
                break;
            }
        }
    }

    /// Follows every change to the text.
    fn connect_text(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.buffer.connect_insert_text(move |_, at, text| {
            if let Some(file) = weak.upgrade() {
                file.edit.set((at.offset(), text.chars().count() as i32));
            }
        });
        let weak = Rc::downgrade(self);
        self.buffer.connect_delete_range(move |_, start, _| {
            if let Some(file) = weak.upgrade() {
                file.edit.set((start.offset(), 0));
            }
        });
        let weak = Rc::downgrade(self);
        self.buffer.connect_changed(move |_| {
            let Some(file) = weak.upgrade() else { return };
            file.dirty.set(true);
            file.retitle();
            let (from, length) = file.edit.get();
            file.dim(from, from + length);
            // The matches have moved.
            if file.finder.reveals_child() && !file.replacing.get() {
                file.collect();
                file.at.set(file.first_from(file.cursor()));
                file.paint();
            }
        });
    }

    /// Asks over this window.
    fn ask(
        &self,
        title: &str,
        detail: &str,
        answers: &[&str],
        then: impl FnOnce(usize) + 'static,
    ) -> gtk::Window {
        let question = dialog::ask(&self.window, title, detail, answers, then);
        if let Some(content) = question.child() {
            // Less the room round the words.
            content.set_size_request(QUESTION - 48, -1);
        }
        question
    }

    /// Writes the file, keeping first what another program wrote there since we read it, and says what there is to
    /// say. With `close`, the window goes once the text is written and that has been read.
    fn save(self: &Rc<Self>, close: bool) {
        let text = self.text();
        let last_read = self.last_read.borrow().clone();
        let previous = self.copy.borrow().clone();
        let saved = save_to(
            &self.path,
            &text,
            &last_read,
            &self.recovery,
            previous.as_deref(),
            &self.mode,
            &self.theirs,
        );
        match saved {
            Ok(kept) => {
                self.dirty.set(false);
                self.last_read.replace(text);
                self.copy.replace(None);
                self.retitle();
                let window = self.window.clone();
                let leave = move || {
                    if close {
                        window.close();
                    }
                };
                match kept {
                    Some(kept) => {
                        self.ask(
                            &format!("“{}” was changed by another program", self.name),
                            &format!(
                                "It changed after you opened it. Yours is saved; the other version is kept in {}.",
                                crate::window::display(&kept)
                            ),
                            &["OK"],
                            move |_| leave(),
                        );
                    }
                    None => leave(),
                }
            }
            Err((err, copy)) => {
                eprintln!("notes: saving {}: {err}", self.path.display());
                let kept = copy.as_ref().map_or_else(String::new, |copy| {
                    format!(
                        " A copy of your text is in {}.",
                        crate::window::display(copy)
                    )
                });
                if copy.is_some() {
                    self.copy.replace(copy);
                }
                self.ask(
                    "Couldn’t save",
                    &format!("{}: {err}.{kept}", self.path.display()),
                    &["OK"],
                    |_| {},
                );
            }
        }
    }

    /// Save, discard or stay. Escape stays.
    fn ask_to_close(self: &Rc<Self>) {
        // Asked again while the question is up, it is the same question.
        if let Some(question) = self.question.upgrade().filter(|asked| asked.is_visible()) {
            question.present();
            return;
        }
        let weak = Rc::downgrade(self);
        let question = self.ask(
            &format!("Save changes to “{}”?", self.name),
            "Your changes are lost if you don’t save them.",
            &["Cancel", "Don’t save", "Save"],
            move |answer| {
                let Some(file) = weak.upgrade() else { return };
                match answer {
                    1 => {
                        file.dirty.set(false);
                        file.window.close();
                    }
                    2 => file.save(true),
                    _ => {}
                }
            },
        );
        self.question.set(Some(&question));
    }

    fn show_find(&self, replace: bool) {
        self.finder.set_reveal_child(true);
        let mut from = self.cursor();
        // Start from the selection, as most editors do.
        if let Some((start, end)) = self.buffer.selection_bounds() {
            let selected = self.buffer.text(&start, &end, false);
            if !selected.contains('\n') {
                self.find.set_text(&selected);
                from = start.offset();
            }
        }
        if replace {
            self.replace.grab_focus();
        } else {
            self.find.grab_focus();
        }
        self.look_for(from);
    }

    fn hide_find(&self) {
        self.finder.set_reveal_child(false);
        let found = self.matches.take().get(self.at.get()).copied();
        self.paint();
        // The match it was on stays picked, unless the cursor has since gone elsewhere.
        if let Some((start, end)) = found
            && start == self.cursor()
        {
            self.buffer.select_range(
                &self.buffer.iter_at_offset(start),
                &self.buffer.iter_at_offset(end),
            );
        }
        self.view.grab_focus();
    }

    /// Finds every match of what the field holds, ignoring case.
    fn collect(&self) {
        let query = self.find.text();
        let mut matches = Vec::new();
        if !query.is_empty() {
            let mut at = self.buffer.start_iter();
            while let Some((start, end)) =
                at.forward_search(&query, gtk::TextSearchFlags::CASE_INSENSITIVE, None)
            {
                matches.push((start.offset(), end.offset()));
                at = end;
            }
        }
        self.matches.replace(matches);
    }

    /// The first match at or after `from`, going round to the first of all.
    fn first_from(&self, from: i32) -> usize {
        let matches = self.matches.borrow();
        matches
            .iter()
            .position(|(start, _)| *start >= from)
            .unwrap_or(0)
    }

    /// Looks for what the field holds, and goes to the first match at or after `from`.
    fn look_for(&self, from: i32) {
        self.collect();
        self.at.set(self.first_from(from));
        self.paint();
        self.go();
    }

    /// The next match or the one before, going round.
    fn step(&self, forward: bool) {
        let count = self.matches.borrow().len();
        if count == 0 {
            self.look_for(self.cursor());
            return;
        }
        let by = if forward { 1 } else { count - 1 };
        self.at.set((self.at.get() + by) % count);
        self.paint();
        self.go();
    }

    /// Marks the matches and says which one the bar is on.
    fn paint(&self) {
        let (start, end) = self.buffer.bounds();
        self.buffer.remove_tag_by_name("found", &start, &end);
        self.buffer.remove_tag_by_name("at", &start, &end);
        let matches = self.matches.borrow();
        for (i, &(start, end)) in matches.iter().enumerate() {
            self.buffer.apply_tag_by_name(
                if i == self.at.get() { "at" } else { "found" },
                &self.buffer.iter_at_offset(start),
                &self.buffer.iter_at_offset(end),
            );
        }
        self.count.set_label(&match matches.len() {
            0 if self.find.text().is_empty() => String::new(),
            0 => "No matches".to_owned(),
            count => format!("{} of {count}", self.at.get() + 1),
        });
    }

    /// Takes the cursor to the match the bar is on, and shows it.
    fn go(&self) {
        let found = self.matches.borrow().get(self.at.get()).copied();
        let Some((start, _)) = found else { return };
        let mut start = self.buffer.iter_at_offset(start);
        self.buffer.place_cursor(&start);
        self.view.scroll_to_iter(&mut start, 0.2, false, 0.0, 0.0);
    }

    fn cursor(&self) -> i32 {
        self.buffer.iter_at_mark(&self.buffer.get_insert()).offset()
    }

    /// Puts `with` where the characters from `start` to `end` are.
    fn put(&self, start: i32, end: i32, with: &str) {
        self.buffer.delete(
            &mut self.buffer.iter_at_offset(start),
            &mut self.buffer.iter_at_offset(end),
        );
        self.buffer
            .insert(&mut self.buffer.iter_at_offset(start), with);
    }

    /// Replaces the match the bar is on, and goes to the next one past what was written.
    fn replace_one(&self) {
        let query = self.find.text().to_lowercase();
        let found = self.matches.borrow().get(self.at.get()).copied();
        let Some((start, end)) = found.filter(|&(start, end)| {
            let start = self.buffer.iter_at_offset(start);
            let end = self.buffer.iter_at_offset(end);
            self.buffer.text(&start, &end, false).to_lowercase() == query
        }) else {
            self.step(true);
            return;
        };
        let with = self.replace.text();
        self.replacing.set(true);
        self.buffer.begin_user_action();
        self.put(start, end, &with);
        self.buffer.end_user_action();
        self.replacing.set(false);
        self.look_for(start + with.chars().count() as i32);
    }

    fn replace_all(&self) {
        self.collect();
        let matches = self.matches.borrow().clone();
        if matches.is_empty() {
            self.paint();
            return;
        }
        let with = self.replace.text();
        self.replacing.set(true);
        // One undo step for the lot, and from the end so earlier offsets hold.
        self.buffer.begin_user_action();
        for &(start, end) in matches.iter().rev() {
            self.put(start, end, &with);
        }
        self.buffer.end_user_action();
        self.replacing.set(false);
        self.collect();
        self.at.set(0);
        self.paint();
        self.count.set_label(&format!("Replaced {}", matches.len()));
    }
}

/// Saves `text` to `path`, keeping a version another program wrote since we read `last_read` in `recovery` first.
/// Returns where that went; on failure, the error and where a copy of `text` was kept: `previous`, if one was made
/// already. `mode` is the file's permissions as last seen.
fn save_to(
    path: &Path,
    text: &str,
    last_read: &str,
    recovery: &Path,
    previous: Option<&Path>,
    mode: &Cell<u32>,
    made: &crate::save::Made,
) -> Result<Option<PathBuf>, (std::io::Error, Option<PathBuf>)> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let theirs = || {
        let _ = crate::save::folder(recovery);
        crate::save::copy_path(recovery, &format!("{name} (changed outside)"))
    };
    crate::save::save(path, text, last_read, mode, made, theirs).map_err(|err| {
        let copy = crate::save::keep(recovery, &name, text, previous, mode.get())
            .inspect_err(|copy_err| {
                eprintln!("notes: keeping a copy of {}: {copy_err}", path.display())
            })
            .ok();
        (err, copy)
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-notes-file-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_change_made_outside_is_kept_before_ctrl_s_writes() {
        let dir = temp("outside");
        let path = dir.join("hosts");
        std::fs::write(&path, "changed by sync").unwrap();
        let recovery = dir.join("recovery");
        let kept = save_to(
            &path,
            "typed",
            "as opened",
            &recovery,
            None,
            &Cell::new(0o644),
            &Default::default(),
        )
        .unwrap()
        .expect("theirs kept");
        assert!(kept.starts_with(&recovery));
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "changed by sync");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "typed");
        // As we left it: nothing to keep.
        assert_eq!(
            save_to(
                &path,
                "again",
                "typed",
                &recovery,
                None,
                &Cell::new(0o644),
                &Default::default()
            )
            .unwrap(),
            None
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_saved_leaves_a_copy() {
        let dir = temp("fails");
        let path = dir.join("notes.txt");
        std::fs::write(&path, "old").unwrap();
        // Its folder is moved away by another program.
        std::fs::rename(&dir, dir.with_extension("moved")).unwrap();
        let recovery = dir.with_extension("recovery");
        let (_, copy) = save_to(
            &path,
            "typed",
            "old",
            &recovery,
            None,
            &Cell::new(0o644),
            &Default::default(),
        )
        .unwrap_err();
        assert_eq!(std::fs::read_to_string(copy.unwrap()).unwrap(), "typed");
        std::fs::remove_dir_all(dir.with_extension("moved")).unwrap();
        std::fs::remove_dir_all(&recovery).unwrap();
    }

    #[test]
    fn the_copies_of_a_private_file_are_private() {
        let dir = temp("private");
        let folder = dir.join("here");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("secrets");
        std::fs::write(&path, "changed by sync").unwrap();
        mode_to(&path, 0o600);
        let recovery = dir.join("recovery");
        let seen = Cell::new(0o600);
        let theirs = save_to(
            &path,
            "typed",
            "as opened",
            &recovery,
            None,
            &seen,
            &Default::default(),
        )
        .unwrap()
        .expect("theirs kept");
        assert_eq!(mode(&theirs), 0o600);
        // Its folder is moved away: what it was is remembered.
        std::fs::rename(&folder, dir.join("moved")).unwrap();
        let (_, copy) = save_to(
            &path,
            "more",
            "typed",
            &recovery,
            None,
            &seen,
            &Default::default(),
        )
        .unwrap_err();
        assert_eq!(mode(&copy.unwrap()), 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // The window itself, as a person uses it: they need a display, so run them with `tests/look/notes.sh test file`.

    use gtk::gdk;
    use gtk::glib::translate::IntoGlib;

    const SCRIPT: &str = "#!/bin/sh\necho one\n";

    fn settle() {
        let context = glib::MainContext::default();
        while context.iteration(false) {}
    }

    fn pump(millis: u64) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(millis);
        while std::time::Instant::now() < until {
            settle();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// The window on `path`, its recovery copies in `dir/recovery`.
    fn on(dir: &Path, path: &Path) -> Rc<File> {
        let app = gtk::Application::new(None::<&str>, Default::default());
        app.register(None::<&gtk::gio::Cancellable>)
            .expect("an application with no ID registers without a bus");
        crate::load_css();
        let file = build(&app, path, dir.join("recovery")).expect("a text file");
        file.window.present();
        file.view.grab_focus();
        settle();
        file
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn tries_that_fail_keep_their_version_once() {
        let (dir, path, file) = opened("retries");
        let recovery = dir.join("recovery");
        crate::save::folder(&recovery).unwrap();
        let theirs = || {
            std::fs::read_dir(&recovery)
                .unwrap()
                .filter(|entry| {
                    let name = entry.as_ref().unwrap().file_name();
                    name.to_string_lossy().contains("(changed outside)")
                })
                .count()
        };
        std::fs::write(&path, "from sync").unwrap();
        // Their version can be kept, elsewhere, but ours can't be written beside the file.
        mode_to(&dir, 0o500);
        type_in(&file, "mine");
        for _ in 0..3 {
            file.save(false);
        }
        assert_eq!(theirs(), 1);
        // Changed again outside: that version is kept too, once.
        std::fs::write(&path, "from sync, later").unwrap();
        file.save(false);
        file.save(false);
        assert_eq!(theirs(), 2);
        mode_to(&dir, 0o700);
        file.save(false);
        assert!(read(&path).ends_with("mine"), "{}", read(&path));
        assert_eq!(theirs(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_file_holding_a_nul_is_not_opened() {
        let dir = temp("nul");
        let path = dir.join("data.bin");
        std::fs::write(&path, b"a\0b").unwrap();
        let app = gtk::Application::new(None::<&str>, Default::default());
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        assert!(build(&app, &path, dir.join("recovery")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A window on a script of its own that only its owner may run.
    fn opened(name: &str) -> (PathBuf, PathBuf, Rc<File>) {
        let dir = temp(name);
        let path = dir.join("copy-notes.sh");
        std::fs::write(&path, SCRIPT).unwrap();
        mode_to(&path, 0o700);
        let file = on(&dir, &path);
        (dir, path, file)
    }

    fn mode_to(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn type_in(file: &File, words: &str) {
        file.buffer.insert(&mut file.buffer.end_iter(), words);
        settle();
    }

    fn held(file: &File) -> String {
        let (start, end) = file.buffer.bounds();
        file.buffer.text(&start, &end, true).into()
    }

    /// Presses `key` in `window`, as its own key handlers hear it.
    fn press_key(window: &impl IsA<gtk::Widget>, key: gdk::Key, held: gdk::ModifierType) {
        let controllers = window.observe_controllers();
        for n in 0..controllers.n_items() {
            if let Some(keys) = controllers
                .item(n)
                .and_downcast::<gtk::EventControllerKey>()
            {
                keys.emit_by_name::<bool>("key-pressed", &[&key.into_glib(), &0u32, &held]);
            }
        }
        settle();
    }

    fn ctrl_s(file: &File) {
        press_key(&file.window, gdk::Key::s, gdk::ModifierType::CONTROL_MASK);
    }

    /// Every widget under `widget` that is shown.
    fn all(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![widget.clone()];
        let mut next = widget.first_child();
        while let Some(child) = next {
            next = child.next_sibling();
            if child.is_visible() {
                found.extend(all(&child));
            }
        }
        found
    }

    fn buttons(window: &gtk::Window) -> Vec<gtk::Button> {
        all(window.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast().ok())
            .collect()
    }

    fn button(window: &gtk::Window, label: &str) -> gtk::Button {
        buttons(window)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {label} button"))
    }

    /// The question up over the file's window.
    fn question(file: &File) -> Option<gtk::Window> {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .find(|top| {
                top.is_visible() && top.transient_for().as_ref() == Some(file.window.upcast_ref())
            })
    }

    fn asked(file: &File) -> gtk::Window {
        question(file).expect("a question")
    }

    fn answer(file: &File, label: &str) {
        button(&asked(file), label).emit_clicked();
        pump(100);
    }

    fn close(file: &File) {
        file.window.close();
        pump(100);
    }

    fn copies(dir: &Path) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(dir.join("recovery"))
            .map(|entries| entries.map(|entry| read(&entry.unwrap().path())).collect())
            .unwrap_or_default();
        found.sort();
        found
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn typing_saves_nothing_and_lights_save_and_the_dot() {
        let (dir, path, file) = opened("never");
        let save = button(file.window.upcast_ref(), "Save");
        let dot = || {
            all(file.window.upcast_ref())
                .iter()
                .any(|widget| widget.has_css_class("unsaved-dot"))
        };
        assert!(!save.has_css_class("suggested-action") && !dot());
        type_in(&file, "echo two\n");
        // Longer than a note waits before it saves itself.
        pump(1500);
        assert_eq!(read(&path), SCRIPT);
        assert!(save.has_css_class("suggested-action") && dot());
        save.emit_clicked();
        settle();
        assert_eq!(read(&path), format!("{SCRIPT}echo two\n"));
        assert!(!save.has_css_class("suggested-action") && !dot());
        file.window.destroy();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn closing_with_changes_asks_and_escape_or_cancel_keeps_everything() {
        let (dir, path, file) = opened("asks");
        type_in(&file, "echo two\n");
        close(&file);
        let question = asked(&file);
        let answers: Vec<_> = buttons(&question)
            .iter()
            .filter_map(|button| button.label())
            .collect();
        assert_eq!(answers, ["Cancel", "Don’t save", "Save"]);
        assert_eq!(
            question.default_widget(),
            Some(button(&question, "Save").upcast())
        );
        press_key(&question, gdk::Key::Escape, gdk::ModifierType::empty());
        pump(100);
        for cancelled in ["Escape", "Cancel"] {
            assert!(self::question(&file).is_none(), "{cancelled}");
            assert!(file.window.is_visible(), "{cancelled}");
            assert_eq!(read(&path), SCRIPT, "{cancelled}");
            assert_eq!(held(&file), format!("{SCRIPT}echo two\n"), "{cancelled}");
            if cancelled == "Escape" {
                close(&file);
                answer(&file, "Cancel");
            }
        }
        file.window.destroy();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn dont_save_closes_and_leaves_the_file() {
        let (dir, path, file) = opened("discard");
        type_in(&file, "echo two\n");
        close(&file);
        answer(&file, "Don’t save");
        assert!(!file.window.is_visible());
        assert_eq!(read(&path), SCRIPT);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn save_in_the_question_writes_keeps_the_mode_and_closes() {
        let (dir, path, file) = opened("closing");
        type_in(&file, "echo two\n");
        close(&file);
        answer(&file, "Save");
        assert!(!file.window.is_visible());
        assert_eq!(read(&path), format!("{SCRIPT}echo two\n"));
        assert_eq!(mode(&path), 0o700);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_save_that_fails_keeps_the_window_and_one_copy() {
        let dir = temp("shut");
        let shut = dir.join("shut");
        std::fs::create_dir(&shut).unwrap();
        let path = shut.join("copy-notes.sh");
        std::fs::write(&path, SCRIPT).unwrap();
        let file = on(&dir, &path);
        // Nothing new can be made beside it.
        mode_to(&shut, 0o500);
        type_in(&file, "echo two\n");
        ctrl_s(&file);
        answer(&file, "OK");
        type_in(&file, "echo three\n");
        ctrl_s(&file);
        answer(&file, "OK");
        let typed = format!("{SCRIPT}echo two\necho three\n");
        assert_eq!(copies(&dir), std::slice::from_ref(&typed));
        // Saving from the closing question fails too: the window stays, with the text.
        close(&file);
        answer(&file, "Save");
        assert!(file.window.is_visible());
        assert_eq!(held(&file), typed);
        assert_eq!(read(&path), SCRIPT);
        assert_eq!(copies(&dir), std::slice::from_ref(&typed));
        answer(&file, "OK");
        // And it still asks.
        close(&file);
        assert!(question(&file).is_some());
        mode_to(&shut, 0o700);
        answer(&file, "Save");
        assert!(!file.window.is_visible());
        assert_eq!(read(&path), typed);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn another_programs_change_is_kept_and_said_before_the_window_goes() {
        let (dir, path, file) = opened("synced");
        type_in(&file, "echo mine\n");
        std::fs::write(&path, "echo theirs\n").unwrap();
        close(&file);
        answer(&file, "Save");
        assert_eq!(read(&path), format!("{SCRIPT}echo mine\n"));
        assert_eq!(copies(&dir), ["echo theirs\n"]);
        assert!(file.window.is_visible(), "gone before it could be said");
        let said = asked(&file);
        assert_eq!(
            said.title().as_deref(),
            Some("“copy-notes.sh” was changed by another program")
        );
        answer(&file, "OK");
        assert!(!file.window.is_visible());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_save_through_a_link_leaves_the_link() {
        let dir = temp("linked");
        let real = dir.join("real.conf");
        std::fs::write(&real, "one\n").unwrap();
        mode_to(&real, 0o600);
        let link = dir.join("link.conf");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let file = on(&dir, &link);
        type_in(&file, "two\n");
        ctrl_s(&file);
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(read(&real), "one\ntwo\n");
        assert_eq!(mode(&real), 0o600);
        file.window.destroy();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_file_deleted_by_another_program_is_written_again_as_it_was() {
        let (dir, path, file) = opened("deleted");
        type_in(&file, "echo two\n");
        std::fs::remove_file(&path).unwrap();
        ctrl_s(&file);
        assert!(question(&file).is_none());
        assert_eq!(read(&path), format!("{SCRIPT}echo two\n"));
        assert_eq!(mode(&path), 0o700);
        file.window.destroy();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The field tells of its words a moment after they are typed.
    fn look_for(file: &File, words: &str) {
        file.find.set_text(words);
        pump(400);
    }

    /// The text that carries the tag `name`, match by match.
    fn tagged(file: &File, name: &str) -> Vec<i32> {
        let tag = file.buffer.tag_table().lookup(name).expect("a tag");
        (0..file.buffer.char_count())
            .filter(|&at| {
                let at = file.buffer.iter_at_offset(at);
                at.starts_tag(Some(&tag))
            })
            .collect()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_bar_counts_marks_and_replaces_the_matches() {
        let (dir, path, file) = opened("finds");
        press_key(&file.window, gdk::Key::f, gdk::ModifierType::CONTROL_MASK);
        look_for(&file, "one");
        type_in(&file, "one One\n");
        assert_eq!(file.count.text(), "1 of 3");
        assert_eq!(
            (tagged(&file, "at").len(), tagged(&file, "found").len()),
            (1, 2)
        );
        button(file.window.upcast_ref(), "All");
        file.step(true);
        assert_eq!(file.count.text(), "2 of 3");
        file.replace.set_text("onel");
        button(file.window.upcast_ref(), "Replace").emit_clicked();
        // On past what was written, which holds what was looked for.
        assert_eq!(file.count.text(), "3 of 3");
        assert_eq!(held(&file), "#!/bin/sh\necho one\nonel One\n");
        button(file.window.upcast_ref(), "All").emit_clicked();
        assert_eq!(file.count.text(), "Replaced 3");
        assert_eq!(held(&file), "#!/bin/sh\necho onel\nonell onel\n");
        file.buffer.undo();
        assert_eq!(held(&file), "#!/bin/sh\necho one\nonel One\n");
        press_key(&file.window, gdk::Key::Escape, gdk::ModifierType::empty());
        assert!(!file.finder.reveals_child());
        assert!(tagged(&file, "at").is_empty() && tagged(&file, "found").is_empty());
        // Nothing of all that was written.
        assert_eq!(read(&path), SCRIPT);
        file.window.destroy();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn comment_lines_are_dimmed_as_they_are_typed() {
        let (dir, _, file) = opened("comments");
        assert_eq!(tagged(&file, "comment"), [0]);
        type_in(&file, "  # why\necho\n");
        assert_eq!(tagged(&file, "comment"), [0, 19]);
        file.window.destroy();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
