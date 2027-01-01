//! The pinned note: the first note pinned in Notes, or `note` in notifyd.toml. Shows its
//! checklist, or its first lines if it has none. What a task is, Notes says (`autark_common::markdown`).
//! Ticking a box on the desktop writes that one byte of the file, and Notes picks the change up like any
//! other edit made outside it.
//!
//! Every file here is read as a regular file only: a pipe would hang notifyd.

use std::cell::RefCell;
use std::os::unix::fs::{FileExt as _, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use autark_common::markdown::{body, task};
use gtk::prelude::*;
use gtk::{gio, glib};
use serde::Deserialize;

use super::clock::{drawing, ink};
use super::grid::Size;
use super::{Job, Sources, frame, in_turn};
use crate::shared::Shared;

#[derive(Clone, PartialEq, Debug)]
pub struct Note {
    pub path: PathBuf,
    pub title: String,
    pub items: Vec<Item>,
    /// The first lines, for a note without a checklist.
    pub lines: Vec<String>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub text: String,
    pub done: bool,
    /// Where it is in the file, counting from 0.
    pub line: usize,
}

/// Reads the note's text into a `Note`.
pub fn parse(path: PathBuf, title: &str, text: &str) -> Note {
    let mut items = Vec::new();
    let mut lines = Vec::new();
    for (number, line) in body(text) {
        if let Some((done, words)) = task(line) {
            items.push(Item {
                text: plain(words),
                done,
                line: number,
            });
            continue;
        }
        let shown = plain(
            line.trim()
                .trim_start_matches(['#', '>'])
                .trim_start_matches("- ")
                .trim(),
        );
        if !shown.is_empty() && shown != title && lines.len() < 4 {
            lines.push(shown);
        }
    }
    Note {
        path,
        title: title.to_owned(),
        items,
        lines,
    }
}

/// Markdown markers dropped and links shown as their names.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("[[") {
        out.push_str(&rest[..start]);
        rest = &rest[start + 2..];
        let Some(end) = rest.find("]]") else {
            break;
        };
        let inner = &rest[..end];
        out.push_str(inner.rsplit('|').next().unwrap_or(inner));
        rest = &rest[end + 2..];
    }
    out.push_str(rest);
    out.replace("**", "")
        .replace(['`', '*'], "")
        .trim()
        .to_owned()
}

/// The items a card of `size` has room for: the next ones to do on the smaller cards, and on the large one
/// all of them from the top.
fn shown(note: &Note, size: Size) -> Vec<&Item> {
    let (most, done_too) = match size {
        Size::Small => (2, false),
        Size::Medium => (3, false),
        Size::Large => (8, true),
    };
    note.items
        .iter()
        .filter(|item| done_too || !item.done)
        .take(most)
        .collect()
}

fn says(note: &Note) -> String {
    let done = note.items.iter().filter(|item| item.done).count();
    format!("{done} of {} done", note.items.len())
}

/// The first lines of a note that has no checklist.
fn lines(note: &Note, size: Size) -> &[String] {
    let most = match size {
        _ if !note.items.is_empty() => 0,
        Size::Small => 2,
        Size::Medium | Size::Large => 4,
    };
    &note.lines[..note.lines.len().min(most)]
}

/// Flips one box in the file, if the line still holds the same item. No other byte changes.
pub fn toggle(note: &Note, item: &Item) -> std::io::Result<()> {
    toggle_then(note, item, || ())
}

/// A click on a box: the tick, then a reread however it went.
fn clicked(note: &Note, item: &Item, reread: impl FnOnce()) {
    if let Err(err) = toggle(note, item) {
        eprintln!("notifyd: ticking {}: {err}", note.path.display());
    }
    reread();
}

/// `toggle`, with room for a test to change the file between the reading and the writing.
///
/// One handle does both, so if Notes puts a new file there meanwhile, the tick is what's lost. A note that
/// can't be written isn't ticked.
fn toggle_then(note: &Note, item: &Item, meanwhile: impl FnOnce()) -> std::io::Result<()> {
    let (file, text) = open_text(&note.path, true)?;
    // Read as the card reads it: a line that is in code or front matter by now is left alone.
    if !parse(note.path.clone(), &note.title, &text)
        .items
        .contains(item)
    {
        return Ok(());
    }
    let start: usize = text
        .split_inclusive('\n')
        .take(item.line)
        .map(str::len)
        .sum();
    let line = &text[start..];
    // The mark is the byte after the indent and `- [`.
    let mark = start + line.len() - line.trim_start().len() + 3;
    meanwhile();
    // A program that writes the note in place may have moved the box since: look again, right before writing.
    let mut there = [0; 5];
    match file.read_exact_at(&mut there, (mark - 3) as u64) {
        Err(err) if err.kind() != std::io::ErrorKind::UnexpectedEof => return Err(err),
        Ok(()) if there == text.as_bytes()[mark - 3..mark + 2] => {}
        // Other words there now, or none.
        _ => return Ok(()),
    }
    file.write_all_at(if item.done { b" " } else { b"x" }, mark as u64)?;
    file.sync_data()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct NotesConfig {
    vault: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct NotesState {
    pinned: Vec<String>,
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// The vault Notes opens: `vault` in notes.toml, the last one opened, then `~/Notes`.
fn vault() -> Option<PathBuf> {
    let configured = autark_common::config::load::<NotesConfig>("notes")
        .vault
        .map(|vault| match vault.strip_prefix("~/") {
            Some(rest) => home().join(rest),
            None => PathBuf::from(vault),
        });
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/state"));
    let last = text_of(&state.join("autark/notes-vault"))
        .ok()
        .map(|text| PathBuf::from(text.trim()));
    [configured, last, Some(home().join("Notes"))]
        .into_iter()
        .flatten()
        .find(|path| path.is_dir())
}

fn state_file(vault: &Path) -> PathBuf {
    vault.join(".autark-notes/state.toml")
}

/// The text of the regular file at `path`, or through the link there: UTF-8 with no NUL, which GTK cannot take.
fn text_of(path: &Path) -> std::io::Result<String> {
    Ok(open_text(path, false)?.1)
}

/// `text_of` with the file it came from, open for writing too if `write`.
fn open_text(path: &Path, write: bool) -> std::io::Result<(std::fs::File, String)> {
    // Linux's O_NONBLOCK: a pipe nobody writes to is opened at once, then turned away.
    const O_NONBLOCK: i32 = 0o4000;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(write)
        .custom_flags(O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("it isn't a file"));
    }
    let text = std::io::read_to_string(&file)?;
    if text.contains('\0') {
        return Err(std::io::Error::other("it isn't text"));
    }
    Ok((file, text))
}

/// The vault's pins, in Notes' order.
fn pinned(vault: &Path) -> Vec<String> {
    text_of(&state_file(vault))
        .ok()
        .and_then(|text| toml::from_str::<NotesState>(&text).ok())
        .unwrap_or_default()
        .pinned
}

/// Where the link at `path` ends up, if it is one. What it points at need not be there.
fn target(path: &Path) -> Option<PathBuf> {
    let mut end = path.to_owned();
    // As many links as Linux follows.
    for _ in 0..40 {
        let Ok(next) = std::fs::read_link(&end) else {
            break;
        };
        end = end.parent().unwrap_or(Path::new("/")).join(next);
    }
    (end != path).then_some(end)
}

/// The note to show from `vault`, the configured one or the first pin that can be read, and the files whose
/// changes can change that. One that is missing or unreadable is watched all the same.
fn follow(vault: &Path, configured: Option<&str>) -> (Option<Note>, Vec<PathBuf>) {
    let paths = match configured {
        Some(path) => vec![path.to_owned()],
        None => pinned(vault),
    };
    let mut watched = vec![state_file(vault)];
    for path in paths {
        let path = vault.join(path);
        watched.push(path.clone());
        watched.extend(target(&path));
        let Ok(text) = text_of(&path) else { continue };
        let title = path.file_stem().unwrap_or_default().to_string_lossy();
        let title = title.into_owned();
        return (Some(parse(path, &title, &text)), watched);
    }
    (None, watched)
}

/// What a read of the note brings: the note, and the files whose changes can change it.
type Read = (Option<Note>, Vec<PathBuf>);

/// Keeps `note` current: rereads it when the file or Notes' pins change. The reading is off the main loop, so a
/// disk that stops answering holds neither the daemon nor edit mode's keyboard.
pub struct Source {
    pub note: Shared<Option<Note>>,
    configured: Option<String>,
    monitors: RefCell<Vec<(PathBuf, gio::FileMonitor)>>,
    pending: RefCell<Option<glib::SourceId>>,
    reads: async_channel::Sender<Job<Read>>,
    me: Weak<Source>,
}

impl Source {
    pub fn new(configured: Option<String>) -> Rc<Self> {
        let (reads, asked) = async_channel::unbounded();
        let source = Rc::new_cyclic(|me| Self {
            note: Shared::new(None),
            configured,
            monitors: RefCell::default(),
            pending: RefCell::default(),
            reads,
            me: me.clone(),
        });
        let me = source.me.clone();
        glib::spawn_future_local(in_turn(asked, move |read| {
            if let Some(source) = me.upgrade() {
                source.took(read);
            }
        }));
        source.reload();
        source
    }

    /// Asks for the note to be read again. An answer that comes after another was asked for is dropped.
    pub fn reload(&self) {
        let configured = self.configured.clone();
        // The other end is gone only with the daemon.
        let _ = self.reads.try_send(Box::new(move || {
            vault()
                .map(|vault| follow(&vault, configured.as_deref()))
                .unwrap_or_default()
        }));
    }

    fn took(&self, (found, watched): Read) {
        if self.note.get() != found {
            self.note.set(found);
        }
        self.watch(&watched);
    }

    fn watch(&self, paths: &[PathBuf]) {
        let mut monitors = self.monitors.borrow_mut();
        if monitors.iter().map(|(path, _)| path).eq(paths) {
            return;
        }
        for (_, monitor) in monitors.drain(..) {
            monitor.cancel();
        }
        for path in paths {
            let Ok(monitor) = gio::File::for_path(path)
                .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            else {
                continue;
            };
            let me = self.me.clone();
            monitor.connect_changed(move |_, _, _, _| {
                if let Some(source) = me.upgrade() {
                    source.reload_soon();
                }
            });
            monitors.push((path.clone(), monitor));
        }
    }

    /// Saves come as a burst of events; one reread after they settle is enough.
    fn reload_soon(&self) {
        if let Some(pending) = self.pending.take() {
            pending.remove();
        }
        let me = self.me.clone();
        *self.pending.borrow_mut() = Some(glib::timeout_add_local_once(
            Duration::from_millis(200),
            move || {
                if let Some(source) = me.upgrade() {
                    source.pending.take();
                    source.reload();
                }
            },
        ));
    }
}

fn open_notes() {
    autark_common::launch::run_later("notifyd", &["autark-notes"]);
}

/// The note heads the card by its own name, which opens Notes; then how much is done, and the checklist with
/// boxes to tick, or the first lines.
pub fn card(sources: &Sources, size: Size) -> gtk::Box {
    built(&sources.note, size)
}

fn built(source: &Source, size: Size) -> gtk::Box {
    let small = size == Size::Small;
    let frame = frame::frame(size, "pencil", "sys_yellow", "Pinned note");
    frame.card.add_css_class("note");
    if let Some(header) = frame.card.first_child() {
        header.set_visible(false);
    }
    frame.body.set_spacing(8);

    let name = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    name.add_css_class("widget-title");
    let title = gtk::Button::builder().child(&name).hexpand(true).build();
    title.add_css_class("open");
    title.set_cursor_from_name(Some("pointer"));
    title.connect_clicked(|_| open_notes());
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.append(&notes_sign(
        20,
        "pencil",
        12,
        &["widget-tile", "sys_yellow"],
    ));
    header.append(&title);
    let said = gtk::Label::new(None);
    said.add_css_class("said");

    let done = Rc::new(RefCell::new(Vec::new()));
    let steps = steps(done.clone());
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let none = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let picture = notes_sign(52, "pencil", 24, &[]);
    picture.set_halign(gtk::Align::Center);
    picture.set_valign(gtk::Align::Center);
    picture.set_vexpand(true);
    none.set_vexpand(true);
    none.append(&picture);
    let pin = frame::quiet("Pin a note in Notes to see it here.");
    // A wrapped line is measured at its least width, which would make the card far taller than its place.
    pin.set_width_request(size.pixels().0 - 32);
    none.append(&pin);

    frame.body.append(&header);
    frame.body.append(&steps);
    if small {
        said.set_xalign(0.0);
        frame.body.append(&said);
    } else {
        header.append(&said);
    }
    frame.body.append(&rows);
    frame.body.append(&none);

    let me = source.me.clone();
    source.note.watch(&frame.card, move |_, note| {
        none.set_visible(note.is_none());
        rows.set_visible(note.is_some());
        name.set_label(note.as_ref().map_or("Pinned note", |note| &note.title));
        let listed = note.as_ref().is_some_and(|note| !note.items.is_empty());
        steps.set_visible(listed);
        said.set_visible(listed);
        while let Some(child) = rows.first_child() {
            rows.remove(&child);
        }
        let Some(note) = note else { return };
        done.replace(note.items.iter().map(|item| item.done).collect());
        steps.queue_draw();
        said.set_label(&says(note));
        rows.set_spacing(if listed { 0 } else { 4 });
        for item in shown(note, size) {
            rows.append(&check_row(note, item, size, me.clone()));
        }
        for line in lines(note, size) {
            let label = gtk::Label::builder()
                .label(line)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            label.add_css_class("line");
            rows.append(&label);
        }
    });
    frame.card
}

/// Notes' own icon, `size` across. Behind a window the stylesheet shows the quiet sign under it instead.
fn notes_sign(size: i32, sign: &str, sign_size: i32, classes: &[&str]) -> gtk::Overlay {
    let under = frame::sign(sign, sign_size);
    under.add_css_class("behind-sign");
    for class in classes {
        under.add_css_class(class);
    }
    let app = gtk::Image::builder()
        .icon_name("autark-notes")
        .pixel_size(size)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    app.add_css_class("notes-app");
    let both = gtk::Overlay::builder().child(&under).build();
    both.add_overlay(&app);
    both.set_size_request(size, size);
    both
}

/// One step an item, in the list's order, filled when it is done. The words beside it say how many.
fn steps(done: Rc<RefCell<Vec<bool>>>) -> gtk::DrawingArea {
    let steps = drawing(move |area, cr, width, height| {
        let done = done.borrow();
        let each = (width + 4.0) / done.len() as f64;
        // A long list's steps stand closer.
        let wide = each - (each / 3.0).min(4.0);
        cr.set_line_width(height);
        for (n, done) in done.iter().enumerate() {
            let left = n as f64 * each;
            let end = (height / 2.0).min(wide / 2.0);
            ink(area, cr, if *done { "accent" } else { "track" }, 1.0);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.move_to(left + end, height / 2.0);
            cr.line_to(left + wide - end, height / 2.0);
            let _ = cr.stroke();
        }
    });
    steps.set_content_height(6);
    steps
}

fn check_row(note: &Note, item: &Item, size: Size, source: Weak<Source>) -> gtk::Button {
    let tick = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tick.add_css_class("tick");
    tick.set_valign(gtk::Align::Center);
    // Or the check's own stretch would widen the box.
    tick.set_hexpand(false);
    if item.done {
        let check = frame::sign("check", 14);
        check.set_hexpand(true);
        tick.append(&check);
    }
    let text = gtk::Label::builder()
        .label(&item.text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .hexpand(true)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.append(&tick);
    content.append(&text);
    let button = gtk::Button::builder()
        .child(&content)
        .accessible_role(gtk::AccessibleRole::Checkbox)
        .height_request(match size {
            Size::Small => 30,
            Size::Medium => 28,
            Size::Large => 34,
        })
        .build();
    button.add_css_class("item");
    if item.done {
        button.add_css_class("done");
    }
    button.update_state(&[gtk::accessible::State::Checked(if item.done {
        gtk::AccessibleTristate::True
    } else {
        gtk::AccessibleTristate::False
    })]);
    let (note, item) = (note.clone(), item.clone());
    button.connect_clicked(move |_| {
        clicked(&note, &item, || {
            if let Some(source) = source.upgrade() {
                source.reload_soon();
            }
        });
    });
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "---\ntags: [plan]\n- [ ] not an item\n---\n# Dock\n\nThe plan.\n\n- [x] Spec the **assistant**\n- [ ] Write [[autark-dock|the daemon]]\n```\n- [ ] in code\n```\n  - [X] Pick a `name`\n";

    #[test]
    fn reads_the_checklist_and_skips_front_matter_and_code() {
        let note = parse(PathBuf::from("Dock.md"), "Dock", TEXT);
        let items: Vec<(&str, bool, usize)> = note
            .items
            .iter()
            .map(|item| (item.text.as_str(), item.done, item.line))
            .collect();
        assert_eq!(
            items,
            vec![
                ("Spec the assistant", true, 8),
                ("Write the daemon", false, 9),
                ("Pick a name", true, 13)
            ]
        );
        assert_eq!(note.lines, vec!["The plan."]);
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn no_note_asks_for_more_width_than_its_place() {
        autark_common::theme::install(include_str!("../notifyd.css"));
        autark_common::theme::install(crate::widgets::CSS);
        let long = "W".repeat(200);
        // A checklist, and a note with none.
        for text in [format!("- [ ] {long}\n- [x] {long}\n"), format!("{long}\n")] {
            for size in [Size::Small, Size::Medium, Size::Large] {
                let source = Rc::new_cyclic(|me| Source {
                    note: Shared::new(Some(parse(PathBuf::from("a.md"), &long, &text))),
                    configured: None,
                    monitors: RefCell::default(),
                    pending: RefCell::default(),
                    reads: async_channel::unbounded().0,
                    me: me.clone(),
                });
                let least = built(&source, size)
                    .measure(gtk::Orientation::Horizontal, -1)
                    .0;
                assert!(least <= size.pixels().0, "{size:?}: {least}");
            }
        }
    }

    /// GTK cannot take a NUL: the label it goes to panics.
    #[test]
    fn a_file_with_a_nul_in_it_is_not_a_note() {
        let path = std::env::temp_dir().join(format!("notifyd-note-nul-{}", std::process::id()));
        std::fs::write(&path, "- [ ] milk\n- [ ] \0eggs\n").unwrap();
        assert_eq!(text_of(&path).ok(), None);
        std::fs::write(&path, "- [ ] milk\n").unwrap();
        assert_eq!(text_of(&path).ok().as_deref(), Some("- [ ] milk\n"));
        std::fs::remove_file(&path).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("notifyd-note-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A pipe with nothing writing to it: reading one plainly never ends, and notifyd with it.
    #[test]
    fn a_pipe_is_never_waited_on() {
        let vault = scratch("pipe");
        std::fs::create_dir_all(vault.join(".autark-notes")).unwrap();
        for pipe in [state_file(&vault), vault.join("Dock.md")] {
            let made = std::process::Command::new("mkfifo").arg(&pipe).status();
            assert!(made.unwrap().success());
        }
        let (done, finished) = std::sync::mpsc::channel();
        let inside = vault.clone();
        std::thread::spawn(move || {
            let note = parse(inside.join("Dock.md"), "Dock", TEXT);
            done.send((
                follow(&inside, None).0,
                text_of(&inside.join("Dock.md")).is_err(),
                toggle(&note, &note.items[1]).is_err(),
            ))
        });
        let got = finished.recv_timeout(Duration::from_secs(5));
        assert_eq!(got, Ok((None, true, true)));
        std::fs::remove_dir_all(&vault).unwrap();
    }

    #[test]
    fn the_pins_are_read_in_notes_order() {
        let vault = scratch("pins");
        std::fs::create_dir_all(vault.join(".autark-notes")).unwrap();
        std::fs::write(state_file(&vault), "pinned = [\"a.md\", \"b.md\"]\n").unwrap();
        assert_eq!(pinned(&vault), ["a.md", "b.md"]);
        std::fs::write(state_file(&vault), "pinned = []\n").unwrap();
        assert!(pinned(&vault).is_empty());
        std::fs::remove_dir_all(&vault).unwrap();
    }

    /// Windows line ends, no newline at the end, and a box written in the item's own words: all stay.
    #[test]
    fn a_tick_changes_one_byte() {
        let path = scratch("bytes").join("Dock.md");
        let before = "# Dock\r\n- [X] type [x] to tick\r\n- [ ] milk [ ] eggs\r\n\r\nend";
        std::fs::write(&path, before).unwrap();
        let note = parse(path.clone(), "Dock", before);
        toggle(&note, &note.items[0]).unwrap();
        let after = before.replacen("- [X]", "- [ ]", 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
        toggle(&note, &note.items[1]).unwrap();
        let after = after.replacen("- [ ] milk", "- [x] milk", 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn each_size_shows_what_fits_of_a_checklist() {
        let text: String = (0..10)
            .map(|n| format!("- [{}] item {n}\n", if n < 2 { "x" } else { " " }))
            .collect();
        let note = parse(PathBuf::from("a.md"), "a", &text);
        let rows =
            |size| -> Vec<usize> { shown(&note, size).iter().map(|item| item.line).collect() };
        assert_eq!(rows(Size::Small), [2, 3]);
        assert_eq!(rows(Size::Medium), [2, 3, 4]);
        assert_eq!(rows(Size::Large), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(says(&note), "2 of 10 done");
    }

    #[test]
    fn a_note_without_boxes_shows_more_lines_the_larger_the_card() {
        let note = parse(PathBuf::from("a.md"), "a", "one\ntwo\nthree\nfour\nfive\n");
        assert_eq!(lines(&note, Size::Small), ["one", "two"]);
        assert_eq!(lines(&note, Size::Medium), ["one", "two", "three", "four"]);
        assert_eq!(lines(&note, Size::Large), ["one", "two", "three", "four"]);
        let ticked = parse(PathBuf::from("a.md"), "a", "why\n- [ ] one\n");
        assert!(lines(&ticked, Size::Large).is_empty());
    }

    #[test]
    fn toggles_only_the_same_item() {
        let dir = std::env::temp_dir().join(format!("notifyd-note-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Dock.md");
        std::fs::write(&path, TEXT).unwrap();
        let note = parse(path.clone(), "Dock", TEXT);
        toggle(&note, &note.items[1]).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("- [x] Write [[autark-dock|the daemon]]\n"));
        toggle(&note, &note.items[0]).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("- [ ] Spec the **assistant**\n")
        );
        // A stale item (the file changed since) is left alone.
        let stale = Item {
            text: "Something else".to_owned(),
            done: false,
            line: 9,
        };
        toggle(&note, &stale).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("- [x] Write")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn noted(name: &str, text: &str) -> (PathBuf, Note) {
        let path = scratch(name).join("Dock.md");
        std::fs::write(&path, text).unwrap();
        let note = parse(path.clone(), "Dock", text);
        (path, note)
    }

    fn remove(path: &Path) {
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// Notes saves by putting a new file in the old one's place: what it saved stays, and the tick is what's lost.
    #[test]
    fn a_save_made_while_ticking_is_kept() {
        let (path, note) = noted("meanwhile", "- [ ] milk\n");
        let saved = "- [ ] milk\n- [ ] the words just typed\n";
        toggle_then(&note, &note.items[0], || {
            let new = path.with_extension("new");
            std::fs::write(&new, saved).unwrap();
            std::fs::rename(&new, &path).unwrap();
        })
        .unwrap();
        assert_eq!(read(&path), saved);
        remove(&path);
    }

    /// A program that writes the note in place leaves no mark where one was: nothing is written over its words.
    #[test]
    fn a_note_rewritten_in_place_while_ticking_is_left_alone() {
        let (path, note) = noted("in-place", "- [ ] milk\n");
        // Shorter, and as long as it was.
        for saved in ["new\n", "before it.\n"] {
            std::fs::write(&path, "- [ ] milk\n").unwrap();
            toggle_then(&note, &note.items[0], || {
                std::fs::write(&path, saved).unwrap()
            })
            .unwrap();
            assert_eq!(read(&path), saved);
        }
        remove(&path);
    }

    #[test]
    fn a_read_only_note_is_not_ticked() {
        use std::os::unix::fs::PermissionsExt;
        let (path, note) = noted("locked", "- [ ] milk\n");
        for mode in [0o444, 0o400] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            assert!(toggle(&note, &note.items[0]).is_err(), "{mode:o}");
            assert_eq!(read(&path), "- [ ] milk\n");
        }
        remove(&path);
    }

    #[test]
    fn a_ticked_note_is_still_the_same_file() {
        let (path, note) = noted("linked", "- [ ] milk\n");
        let other = path.with_file_name("Also.md");
        std::fs::hard_link(&path, &other).unwrap();
        toggle(&note, &note.items[0]).unwrap();
        assert_eq!(read(&other), "- [x] milk\n");
        remove(&path);
    }

    #[test]
    fn a_line_that_is_now_in_code_or_front_matter_is_not_ticked() {
        let (path, note) = noted("fenced", "Shopping\n- [ ] milk\n");
        for now in ["```\n- [ ] milk\n```\n", "---\n- [ ] milk\n---\n"] {
            std::fs::write(&path, now).unwrap();
            toggle(&note, &note.items[0]).unwrap();
            assert_eq!(read(&path), now);
        }
        remove(&path);
    }

    /// A link's target can change without the link changing, so the card rereads after its own ticks.
    #[test]
    fn a_tick_is_followed_by_a_reread_however_it_went() {
        let (path, note) = noted("reread", "- [ ] milk\n");
        let mut reread = 0;
        clicked(&note, &note.items[0], || reread += 1);
        std::fs::remove_file(&path).unwrap();
        clicked(&note, &note.items[0], || reread += 1);
        assert_eq!(reread, 2);
        remove(&path);
    }

    #[test]
    fn a_note_that_cannot_be_read_is_still_watched() {
        let vault = scratch("gone");
        let path = vault.join("Dock.md");
        for text in [None, Some("\0")] {
            if let Some(text) = text {
                std::fs::write(&path, text).unwrap();
            }
            let (note, watched) = follow(&vault, Some("Dock.md"));
            assert_eq!(note, None);
            assert!(watched.contains(&path), "{text:?}");
        }
        std::fs::remove_dir_all(&vault).unwrap();
    }

    #[test]
    fn a_link_is_watched_with_what_it_points_at() {
        let vault = scratch("symlink");
        std::fs::create_dir_all(vault.join("real")).unwrap();
        let (link, target) = (vault.join("Dock.md"), vault.join("real/Dock.md"));
        std::os::unix::fs::symlink("real/Dock.md", &link).unwrap();
        // Before there is anything to point at, and after.
        for _ in 0..2 {
            let (_, watched) = follow(&vault, Some("Dock.md"));
            assert!(
                watched.contains(&link) && watched.contains(&target),
                "{watched:?}"
            );
            std::fs::write(&target, "- [ ] milk\n").unwrap();
        }
        std::fs::remove_dir_all(&vault).unwrap();
    }

    #[test]
    fn a_pin_that_cannot_be_read_gives_way_to_the_next() {
        let vault = scratch("next-pin");
        std::fs::create_dir_all(vault.join(".autark-notes")).unwrap();
        std::fs::write(
            state_file(&vault),
            "pinned = [\"gone.md\", \"b.md\", \"c.md\"]\n",
        )
        .unwrap();
        std::fs::write(vault.join("b.md"), "- [ ] milk\n").unwrap();
        let (note, watched) = follow(&vault, None);
        assert_eq!(note.map(|note| note.title).as_deref(), Some("b"));
        // So that it takes its place back.
        assert!(watched.contains(&vault.join("gone.md")));
        std::fs::remove_dir_all(&vault).unwrap();
    }

    /// Notes counts these so, and the card says what Notes says.
    #[test]
    fn a_task_is_what_notes_counts_as_one() {
        for (text, done, all) in [
            ("---\r\n- [ ] a: b\r\n---\r\n- [x] one\r\n", 1, 1),
            ("--- \n- [ ] a\n---\n- [ ] one\n", 0, 1),
            ("---\n- [ ] a\n--- \n- [ ] one\n", 0, 1),
            ("---\n- [ ] one\n", 0, 1),
            ("* [ ] star\n+ [x] plus\n- [ ] one\n", 0, 1),
            ("- [ ]\n- [x]done\n  - [X] under\n", 2, 3),
        ] {
            let note = parse(PathBuf::from("a.md"), "a", text);
            let ticked = note.items.iter().filter(|item| item.done).count();
            assert_eq!((ticked, note.items.len()), (done, all), "{text:?}");
        }
    }

    /// The mark is flipped wherever Notes finds it: with no words, or none set apart from it.
    #[test]
    fn a_box_without_a_space_after_it_is_ticked() {
        let (path, note) = noted("bare", "  - [ ]\n- [ ]milk\n");
        toggle(&note, &note.items[0]).unwrap();
        toggle(&note, &note.items[1]).unwrap();
        assert_eq!(read(&path), "  - [x]\n- [x]milk\n");
        remove(&path);
    }
}
