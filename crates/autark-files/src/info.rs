//! The info pane: the selected item's icon or preview, what it is, when it changed, where it
//! is, and Open (or Put Back in the Trash). Text files show their first lines.

use std::cell::Cell;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::entry::{self, Entry};
use crate::icons;
use crate::listing;
use crate::menus::Ctx;
use crate::thumbnails::Thumbnails;
use crate::window::Window;

pub const ACTIONS: &[&str] = &["get-info", "toggle-info"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[
    ("get-info", &["<Control>i"]),
    ("toggle-info", &["<Control><Alt>i"]),
];
pub const KEYS: &[(&str, &str)] = &[];

/// The pane is built with the window (`Info::new`) and follows the selection (`Info::show`).
/// Here are Get Info and the toggle that shows and hides the pane.
pub fn install(win: &Rc<Window>) {
    win.add_action("get-info", get_info);
    // Shown or hidden as it was last left.
    let shown = !win.app.state.borrow().hide_info;
    place(win, shown);
    let toggle = gio::SimpleAction::new_stateful("toggle-info", None, &shown.to_variant());
    let me = win.me.clone();
    toggle.connect_change_state(move |action, state| {
        let shown = state.and_then(|state| state.get::<bool>()).unwrap_or(true);
        action.set_state(&shown.to_variant());
        if let Some(this) = me.upgrade() {
            place(&this, shown);
            let mut saved = this.app.state.borrow_mut();
            saved.hide_info = !shown;
            saved.save();
            drop(saved);
            // A hidden pane isn't kept up to date, so it catches up as it shows.
            if shown {
                this.info.show(&this.selected());
            }
        }
    });
    win.window.add_action(&toggle);
}

/// Shows or hides the pane, which sits in a scrolled window of its own.
fn place(win: &Window, shown: bool) {
    if let Some(holder) = win.info.root.ancestor(gtk::ScrolledWindow::static_type()) {
        // A window too narrow for it keeps it away whatever was chosen; the choice stays.
        holder.set_visible(shown && win.room.get().info);
    }
}

/// The window's width changed what there is room for: puts the pane as the user left it, if it fits.
pub fn fit(win: &Window) {
    if win.mode.picks() {
        return;
    }
    let shown = !win.app.state.borrow().hide_info;
    place(win, shown);
    if shown && win.room.get().info {
        win.info.show(&win.selected());
    }
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// `O_NONBLOCK` on Linux: opening a FIFO for reading then doesn't wait for a writer.
const O_NONBLOCK: i32 = 0o4000;

/// Up to `max` bytes from the start of the regular file at `path`, for a preview. Meant to run off
/// the main thread, but it can't block either way: it checks that the path is a regular file
/// before opening it, opens it non-blocking, and checks again on what it has opened (the name may
/// have been swapped for a FIFO in between).
pub fn read_start(path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    let not_regular = || std::io::Error::other("not a regular file");
    if !std::fs::metadata(path)?.is_file() {
        return Err(not_regular());
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(not_regular());
    }
    let mut bytes = Vec::new();
    file.take(max as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// What is inside a folder, found without opening any file.
#[derive(Debug, PartialEq)]
pub struct Summary {
    /// The items in it, without the hidden ones.
    pub items: usize,
    /// What the files in it and under it add up to.
    pub bytes: u64,
    /// Everything was counted, rather than stopping at the budget.
    pub complete: bool,
}

/// How many entries a folder's summary looks at before it gives up and says "more than".
const SUMMARY_BUDGET: usize = 20_000;

/// Counts the items of `dir` and adds up its size, looking at no more than `budget` entries and
/// never following a link, opening a file or going into another disk mounted inside it.
pub fn summarize(dir: &Path, budget: usize) -> Option<Summary> {
    let mut summary = Summary {
        items: 0,
        bytes: 0,
        complete: true,
    };
    let mut left = budget;
    let disk = dir.metadata().ok()?.dev();
    let mut folders = vec![(dir.to_path_buf(), true)];
    while let Some((folder, top)) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(_) if top => return None,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if left == 0 {
                summary.complete = false;
                return Some(summary);
            }
            left -= 1;
            if top && !entry.file_name().to_string_lossy().starts_with('.') {
                summary.items += 1;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                // A mount inside the folder (a network share, another disk) isn't part of it.
                if entry
                    .metadata()
                    .is_ok_and(|metadata| metadata.dev() == disk)
                {
                    folders.push((entry.path(), false));
                }
            } else if kind.is_file()
                && let Ok(metadata) = entry.metadata()
            {
                summary.bytes += metadata.len();
            }
        }
    }
    Some(summary)
}

/// "Folder, 12 items, 3.4 MB".
fn folder_label(summary: &Summary) -> String {
    let items = match summary.items {
        1 => "1 item".to_owned(),
        n => format!("{} items", entry::count(n)),
    };
    let more = if summary.complete { "" } else { "more than " };
    format!("Folder, {items}, {more}{}", entry::size(summary.bytes))
}

/// How much of a text file the preview reads.
const PREVIEW_BYTES: usize = 2048;
const PREVIEW_LINES: usize = 14;

pub struct Info {
    pub root: gtk::Box,
    art: gtk::Box,
    pub name: gtk::Label,
    kind: gtk::Label,
    details: gtk::Grid,
    preview: gtk::Label,
    pub open: gtk::Button,
    empty: gtk::Label,
    thumbnails: Thumbnails,
    /// Counts up with each selection shown, so a preview or a count that arrives late for an
    /// earlier one is left alone.
    generation: Rc<Cell<u64>>,
}

impl Info {
    pub fn new(thumbnails: Thumbnails) -> Self {
        let art = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        art.set_halign(gtk::Align::Center);
        let name = gtk::Label::builder()
            .justify(gtk::Justification::Center)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(22)
            .build();
        name.add_css_class("info-name");
        let kind = gtk::Label::builder()
            .justify(gtk::Justification::Center)
            .wrap(true)
            .max_width_chars(28)
            .build();
        kind.add_css_class("info-kind");
        let details = gtk::Grid::builder()
            .row_spacing(8)
            .column_spacing(12)
            .build();
        details.add_css_class("details");
        let preview = gtk::Label::builder()
            .xalign(0.0)
            .yalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(30)
            .build();
        preview.add_css_class("preview");
        let open = gtk::Button::with_label("Open");
        open.add_css_class("open");
        open.add_css_class("primary");
        let empty = gtk::Label::new(Some("Select an item to preview it"));
        empty.add_css_class("empty");
        empty.set_margin_top(120);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 14);
        root.add_css_class("info");
        root.set_size_request(248, -1);
        root.set_hexpand(false);
        for widget in [
            art.upcast_ref::<gtk::Widget>(),
            name.upcast_ref(),
            kind.upcast_ref(),
            details.upcast_ref(),
            open.upcast_ref(),
            preview.upcast_ref(),
            empty.upcast_ref(),
        ] {
            root.append(widget);
        }
        Self {
            root,
            art,
            name,
            kind,
            details,
            preview,
            open,
            empty,
            thumbnails,
            generation: Rc::new(Cell::new(0)),
        }
    }

    /// Whether the pane is on screen: when it isn't, there is no point in filling it.
    pub fn shown(&self) -> bool {
        self.root.is_visible()
    }

    pub fn show(&self, selected: &[Entry]) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let one = match selected {
            [one] => Some(one),
            _ => None,
        };
        for widget in [
            self.art.upcast_ref::<gtk::Widget>(),
            self.name.upcast_ref(),
            self.kind.upcast_ref(),
        ] {
            widget.set_visible(!selected.is_empty());
        }
        self.empty.set_visible(selected.is_empty());
        self.details.set_visible(one.is_some());
        self.open.set_visible(one.is_some());
        self.preview.set_visible(false);
        while let Some(child) = self.art.first_child() {
            self.art.remove(&child);
        }
        while let Some(child) = self.details.first_child() {
            self.details.remove(&child);
        }
        if selected.len() > 1 {
            self.art
                .append(&icons::icon(&selected[0], 92, 92, &self.thumbnails));
            self.name.set_label(&format!("{} items", selected.len()));
            let bytes: u64 = selected
                .iter()
                .filter(|entry| !entry.is_dir)
                .map(|entry| entry.size)
                .sum();
            self.kind
                .set_label(&format!("{} in files", entry::size(bytes)));
            return;
        }
        let Some(entry) = one else { return };
        let (width, height) = if entry.is_dir {
            (112, 92)
        } else if entry.is_image() {
            (200, 160)
        } else {
            (92, 92)
        };
        self.art
            .append(&icons::icon(entry, width, height, &self.thumbnails));
        self.name.set_label(&entry.name);
        self.kind.set_label(&if entry.is_dir {
            // The count and size come off the main thread, and the label says so meanwhile.
            self.count_later(entry, generation);
            "Folder".to_owned()
        } else {
            format!("{}, {}", entry.kind(), entry::size(entry.size))
        });

        let mut rows = vec![("Modified", entry::date(entry.modified))];
        match &entry.trashed {
            Some(trashed) => {
                rows.push((
                    "From",
                    entry::tilde(trashed.original.parent().unwrap_or(&trashed.original)),
                ));
                rows.push(("Deleted", trashed.deleted.replace('T', " ")));
            }
            None => rows.push((
                "Where",
                entry::tilde(entry.path.parent().unwrap_or(&entry.path)),
            )),
        }
        for (row, (label, value)) in rows.into_iter().enumerate() {
            let label = gtk::Label::builder().label(label).xalign(0.0).build();
            label.add_css_class("label");
            let value = gtk::Label::builder()
                .label(value)
                .xalign(1.0)
                .hexpand(true)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .max_width_chars(18)
                .justify(gtk::Justification::Right)
                .build();
            self.details.attach(&label, 0, row as i32, 1, 1);
            self.details.attach(&value, 1, row as i32, 1, 1);
        }
        self.open.set_label(if entry.trashed.is_some() {
            "Put Back"
        } else {
            "Open"
        });
        if entry.is_text() && !entry.special && !entry.broken {
            self.preview_later(entry, generation);
        }
    }

    /// Fills in what a folder holds once it has been counted, if it is still the one shown.
    fn count_later(&self, entry: &Entry, generation: u64) {
        let (path, kind, current) = (
            entry.path.clone(),
            self.kind.clone(),
            self.generation.clone(),
        );
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(move || summarize(&path, SUMMARY_BUDGET)).await;
            if let Ok(Some(summary)) = found
                && current.get() == generation
            {
                kind.set_label(&folder_label(&summary));
            }
        });
    }

    /// Shows the start of a text file once it has been read, if it is still the one shown.
    fn preview_later(&self, entry: &Entry, generation: u64) {
        let (path, preview, current) = (
            entry.path.clone(),
            self.preview.clone(),
            self.generation.clone(),
        );
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || {
                read_start(&path, PREVIEW_BYTES)
                    .ok()
                    .and_then(|bytes| first_lines(&bytes))
            })
            .await;
            if let Ok(Some(text)) = read
                && current.get() == generation
            {
                preview.set_label(&text);
                preview.set_visible(true);
            }
        });
    }
}

/// The first lines of what a text file starts with, or `None` if it isn't readable text.
fn first_lines(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    if text.contains('\0') {
        return None;
    }
    let lines: Vec<&str> = text.lines().take(PREVIEW_LINES).collect();
    let joined = lines.join("\n");
    (!joined.trim().is_empty()).then_some(joined)
}

/// What Get Info shows about one item.
#[derive(Debug)]
struct Details {
    size: u64,
    /// For a folder: what is in it.
    summary: Option<Summary>,
    permissions: String,
    owner: String,
    group: String,
    /// Where a link points.
    link: Option<std::path::PathBuf>,
}

/// "rwxr-xr-x (755)" for a mode.
fn permissions(mode: u32) -> String {
    let mut text = String::new();
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 0o7;
        text.push(if bits & 4 != 0 { 'r' } else { '-' });
        text.push(if bits & 2 != 0 { 'w' } else { '-' });
        text.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    format!("{text} ({:o})", mode & 0o777)
}

/// Looks at `path` without opening it, so it can't block on a FIFO.
fn details(path: &Path) -> std::io::Result<Details> {
    let own = path.symlink_metadata()?;
    let link = own
        .file_type()
        .is_symlink()
        .then(|| std::fs::read_link(path).ok())
        .flatten();
    // What a link points at, or the link itself when that is gone.
    let shown = path.metadata().unwrap_or_else(|_| own.clone());
    let summary = shown
        .is_dir()
        .then(|| summarize(path, SUMMARY_BUDGET))
        .flatten();
    let named = gio::File::for_path(path)
        .query_info(
            "owner::user,owner::group",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .ok();
    let name = |attribute: &str, number: u32| {
        named
            .as_ref()
            .and_then(|info| info.attribute_string(attribute))
            .map_or_else(|| number.to_string(), |name| name.to_string())
    };
    Ok(Details {
        size: shown.len(),
        summary,
        permissions: permissions(own.permissions().mode()),
        owner: name("owner::user", own.uid()),
        group: name("owner::group", own.gid()),
        link,
    })
}

/// Get Info: one item's details in a window of their own, the current folder's when nothing is
/// selected.
fn get_info(win: &Window) {
    let selected = win.selected();
    let entry = match selected.as_slice() {
        [one] => one.clone(),
        [] => match win.folder().and_then(|folder| Entry::read(&folder)) {
            Some(folder) => folder,
            None => return,
        },
        _ => {
            listing::say(win, "Get Info shows one item at a time", None);
            return;
        }
    };
    let path = entry.path.clone();
    let me = win.me.clone();
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(move || details(&path)).await;
        let Some(this) = me.upgrade() else { return };
        match found {
            Ok(Ok(found)) => show_details(&this, &entry, &found),
            Ok(Err(err)) => listing::say(
                &this,
                &format!("Can't get info on “{}”: {err}", entry.name),
                None,
            ),
            Err(_) => {}
        }
    });
}

fn show_details(win: &Window, entry: &Entry, found: &Details) {
    let size = match &found.summary {
        Some(summary) => folder_label(summary)
            .trim_start_matches("Folder, ")
            .to_owned(),
        None => format!(
            "{} ({} bytes)",
            entry::size(found.size),
            entry::count(found.size as usize)
        ),
    };
    let mut rows = vec![
        ("Name", entry.name.clone()),
        ("Kind", entry.kind()),
        ("Size", size),
        ("Where", entry.path.to_string_lossy().into_owned()),
        ("Modified", entry::date(entry.modified)),
        ("Permissions", found.permissions.clone()),
        ("Owner", format!("{}, {}", found.owner, found.group)),
    ];
    if let Some(target) = &found.link {
        rows.push(("Link to", target.to_string_lossy().into_owned()));
    }
    let grid = gtk::Grid::builder()
        .row_spacing(8)
        .column_spacing(16)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(20)
        .margin_end(20)
        .build();
    for (row, (label, value)) in rows.into_iter().enumerate() {
        // The paths can be copied from; the rest isn't worth starting out with a selection.
        let copyable = matches!(label, "Where" | "Link to");
        let label = gtk::Label::builder()
            .label(label)
            .xalign(1.0)
            .yalign(0.0)
            .build();
        label.add_css_class("label");
        let value = gtk::Label::builder()
            .label(value)
            .xalign(0.0)
            .selectable(copyable)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(48)
            .build();
        grid.attach(&label, 0, row as i32, 1, 1);
        grid.attach(&value, 1, row as i32, 1, 1);
    }
    let window = gtk::Window::builder()
        .title(format!("{} Info", entry.name))
        .transient_for(&win.window)
        .child(&grid)
        .build();
    window.add_css_class("getinfo");
    let closing = gtk::EventControllerKey::new();
    let weak = window.downgrade();
    closing.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape
            && let Some(window) = weak.upgrade()
        {
            window.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(closing);
    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A temporary folder, removed when the test ends.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("autark-info-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn fifo(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            let status = std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success());
            path
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Runs `work` on a thread and fails if it hasn't finished in two seconds: a read that blocks
    /// would hang the test, not fail it.
    fn within_two_seconds<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
        receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("the read blocked")
    }

    #[test]
    fn a_fifo_is_never_waited_for() {
        let temp = Temp::new("fifo");
        let fifo = temp.fifo("aaa.txt");
        let (path, other) = (fifo.clone(), temp.0.join("link.txt"));
        std::os::unix::fs::symlink(&fifo, &other).unwrap();
        // The FIFO itself, and a link to it, with nobody writing.
        assert!(within_two_seconds(move || read_start(&path, 100)).is_err());
        assert!(within_two_seconds(move || read_start(&other, 100)).is_err());
    }

    #[test]
    fn only_regular_files_are_read_and_only_up_to_the_bound() {
        let temp = Temp::new("bound");
        std::fs::write(temp.0.join("big.txt"), "0123456789").unwrap();
        assert_eq!(
            read_start(&temp.0.join("big.txt"), 4).unwrap(),
            b"0123".to_vec()
        );
        assert_eq!(
            read_start(&temp.0.join("big.txt"), 100).unwrap(),
            b"0123456789".to_vec()
        );
        // A link to a regular file is read; a folder and a missing file are refused.
        std::os::unix::fs::symlink(temp.0.join("big.txt"), temp.0.join("link")).unwrap();
        assert_eq!(
            read_start(&temp.0.join("link"), 3).unwrap(),
            b"012".to_vec()
        );
        assert!(read_start(&temp.0, 10).is_err());
        assert!(read_start(&temp.0.join("missing"), 10).is_err());
    }

    #[test]
    fn a_text_preview_is_the_first_lines_and_not_binary() {
        let many: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        let shown = first_lines(many.as_bytes()).unwrap();
        assert_eq!(shown.lines().count(), PREVIEW_LINES);
        assert!(shown.starts_with("line 1\n"));
        assert_eq!(first_lines(b"a\0b"), None);
        assert_eq!(first_lines(b"  \n\n"), None);
    }

    #[test]
    fn a_folder_is_counted_without_opening_what_is_in_it() {
        let temp = Temp::new("count");
        std::fs::create_dir_all(temp.0.join("a/b")).unwrap();
        std::fs::write(temp.0.join("a/b/x"), "12345").unwrap();
        std::fs::write(temp.0.join("y"), "123").unwrap();
        std::fs::write(temp.0.join(".hidden"), "1234567").unwrap();
        temp.fifo("pipe");
        // A link out of the folder is not followed.
        std::os::unix::fs::symlink("/usr", temp.0.join("out")).unwrap();
        let found = summarize(&temp.0, 1000).unwrap();
        // a, y, pipe and out are shown; .hidden isn't counted but its bytes are.
        assert_eq!(
            found,
            Summary {
                items: 4,
                bytes: 15,
                complete: true
            }
        );
        // A folder bigger than the budget says so.
        let cut = summarize(&temp.0, 2).unwrap();
        assert!(!cut.complete);
        assert!(folder_label(&cut).contains("more than"));
        assert_eq!(summarize(&temp.0.join("missing"), 10), None);
    }

    #[test]
    fn permissions_read_like_ls() {
        assert_eq!(permissions(0o100644), "rw-r--r-- (644)");
        assert_eq!(permissions(0o755), "rwxr-xr-x (755)");
        assert_eq!(permissions(0o000), "--------- (0)");
    }

    #[test]
    fn details_name_the_owner_and_where_a_link_points() {
        let temp = Temp::new("details");
        std::fs::write(temp.0.join("f"), "12345").unwrap();
        std::os::unix::fs::symlink("f", temp.0.join("l")).unwrap();
        let file = details(&temp.0.join("f")).unwrap();
        assert_eq!(file.size, 5);
        assert!(file.link.is_none() && file.summary.is_none());
        assert!(!file.owner.is_empty() && !file.group.is_empty());
        let link = details(&temp.0.join("l")).unwrap();
        assert_eq!(link.link, Some(PathBuf::from("f")));
        assert_eq!(link.size, 5);
        let folder = details(&temp.0).unwrap();
        assert_eq!(folder.summary.map(|summary| summary.items), Some(2));
        // A FIFO is looked at, not opened.
        let fifo = temp.fifo("p");
        assert!(within_two_seconds(move || details(&fifo)).is_ok());
        assert!(details(&temp.0.join("missing")).is_err());
    }
}
