//! The Downloads page: what is being downloaded into the folder, and the newest files in it.
//!
//! A `gio::FileMonitor` (inotify, so events and no timer) watches the folder, and it is the one watch that stays on while
//! the Island is closed, for the sign in the closed Island ("name · 12.4 MB") and the notice when a download finishes.
//! A download in progress is a partial file: `name.ext.part` (Firefox, which also leaves an empty `name.ext` until it is
//! done), `name.crdownload` (Chrome) or `name.download` (Safari's way). It is finished when it is renamed to its final
//! name, or deleted with the final file there, and it failed when it is deleted with none. A partial not touched for
//! 120 s stops counting as active. A growing file makes many events; the page looks at one in half a second, from the
//! events themselves, so nothing waits on a timer for that. The only timer is a one-shot for the moment the first active
//! partial would turn stale, and it exists only while one is active.
//!
//! The list of files (the 200 newest, folders and dot files left out) is read when the page opens and again after a file
//! is created, removed or renamed while it is open. The folder is `~/Downloads` (the XDG download folder), or the one
//! `island-downloads.toml` (`folder = "/path"`) names, which the button in the top row changes.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use serde::Deserialize;

use super::clipboard::ago;
use super::system::bytes;
use super::{DialogTurn, LiveSign, ModulePage, PageEvent};

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    Some(Page::new(configured_folder()))
}

/// The folder `island-downloads.toml` names, else the XDG download folder.
fn configured_folder() -> PathBuf {
    let config: Config = autark_common::config::load("island-downloads");
    let special = glib::user_special_dir(glib::UserDirectory::Downloads);
    resolve_folder(
        &config.folder,
        special,
        std::env::var("HOME").ok().as_deref(),
    )
}

/// `island-downloads.toml`: every field is optional.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// The folder to watch: an absolute path, or one under `~/`. Empty is the XDG download folder.
    folder: String,
}

// ---------------------------------------------------------------------------------------------------------------------
// The model: partial files and what becomes of them, the list of files. No widgets, and the clock is passed in.

/// After this long untouched a partial stops counting as active.
pub const STALE: Duration = Duration::from_secs(120);
/// A growing file is looked at once in this long.
pub const SHOW_EVERY: Duration = Duration::from_millis(500);
/// The most partial files followed.
pub const MAX_PARTIALS: usize = 32;
/// The most files listed.
pub const MAX_FILES: usize = 200;

/// The name a partial file will have when it is done, if `file_name` is a partial: its `.part`, `.crdownload` or
/// `.download` taken off (case does not matter). `None` for any other name, and for a name that is only the suffix.
pub fn partial_base(file_name: &str) -> Option<String> {
    let lower = file_name.to_ascii_lowercase();
    for suffix in [".part", ".crdownload", ".download"] {
        if lower.ends_with(suffix) && file_name.len() > suffix.len() {
            return Some(file_name[..file_name.len() - suffix.len()].to_owned());
        }
    }
    None
}

fn is_partial(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| partial_base(n).is_some())
}

/// A download in progress.
#[derive(Clone, Debug)]
pub struct Partial {
    pub path: PathBuf,
    /// The name it will have.
    pub name: String,
    pub bytes: u64,
    /// When it was last seen changing.
    touched: Instant,
    /// When the display last took its size.
    shown: Instant,
}

impl Partial {
    pub fn active(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.touched) < STALE
    }
}

/// How a partial file ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    Finished { name: String, path: PathBuf },
    Failed { name: String },
}

impl Ended {
    /// What the strip says when it ends: the file is there, or the download was cut off.
    pub fn notice(&self) -> String {
        match self {
            Ended::Finished { name, .. } => format!("Downloaded {name}"),
            Ended::Failed { name } => format!("Download interrupted: {name}"),
        }
    }
}

/// The partial files being followed.
#[derive(Default)]
pub struct Tracker {
    partials: Vec<Partial>,
}

fn base_of(path: &Path) -> String {
    let file = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    partial_base(file).unwrap_or_else(|| file.to_owned())
}

impl Tracker {
    /// A partial file was created or written to, now holding `bytes`. Whether the display should take the new size: it
    /// does for a new partial and then once in [`SHOW_EVERY`]. The file counts as touched either way.
    pub fn seen(&mut self, path: &Path, bytes: u64, now: Instant) -> bool {
        if let Some(p) = self.partials.iter_mut().find(|p| p.path == path) {
            p.touched = now;
            p.bytes = bytes;
            if now.saturating_duration_since(p.shown) >= SHOW_EVERY {
                p.shown = now;
                return true;
            }
            return false;
        }
        if self.partials.len() >= MAX_PARTIALS {
            return false;
        }
        self.partials.push(Partial {
            path: path.to_owned(),
            name: base_of(path),
            bytes,
            touched: now,
            shown: now,
        });
        true
    }

    /// A partial found already there when the page started, last written `age` ago.
    pub fn seed(&mut self, path: &Path, bytes: u64, age: Duration, now: Instant) {
        if self.seen(path, bytes, now)
            && let Some(p) = self.partials.iter_mut().find(|p| p.path == path)
        {
            p.touched = now.checked_sub(age).unwrap_or(now);
        }
    }

    /// A followed partial was renamed to `to`, which is not a partial: it is finished, under that name.
    pub fn renamed(&mut self, from: &Path, to: &Path) -> Option<Ended> {
        self.take(from)?;
        Some(Ended::Finished {
            name: to.file_name()?.to_string_lossy().into_owned(),
            path: to.to_owned(),
        })
    }

    /// A followed partial was renamed to another partial name: it is the same download.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        if let Some(p) = self.partials.iter_mut().find(|p| p.path == from) {
            p.path = to.to_owned();
            p.name = base_of(to);
        }
    }

    /// A followed partial is gone. With `final_exists` (the file it was becoming is there) it finished, else it failed.
    pub fn gone(&mut self, path: &Path, final_exists: bool) -> Option<Ended> {
        let p = self.take(path)?;
        Some(if final_exists {
            Ended::Finished {
                path: path.with_file_name(&p.name),
                name: p.name,
            }
        } else {
            Ended::Failed { name: p.name }
        })
    }

    fn take(&mut self, path: &Path) -> Option<Partial> {
        let at = self.partials.iter().position(|p| p.path == path)?;
        Some(self.partials.remove(at))
    }

    pub fn all(&self) -> &[Partial] {
        &self.partials
    }

    pub fn active(&self, now: Instant) -> Vec<&Partial> {
        self.partials.iter().filter(|p| p.active(now)).collect()
    }

    /// Whether `name` is the file a followed partial is becoming (the empty file Firefox leaves while it downloads).
    pub fn is_becoming(&self, name: &str) -> bool {
        self.partials.iter().any(|p| p.name == name)
    }

    /// How long until the first active partial turns stale, if one is active: the one-shot's wait.
    pub fn next_stale(&self, now: Instant) -> Option<Duration> {
        self.active(now)
            .iter()
            .map(|p| STALE.saturating_sub(now.saturating_duration_since(p.touched)))
            .min()
    }

    /// The closed Island's text: the one download's name and bytes so far, or how many and the bytes together.
    pub fn sign(&self, now: Instant) -> Option<String> {
        let active = self.active(now);
        match active.as_slice() {
            [] => None,
            [one] => Some(format!("{} · {}", one.name, bytes(one.bytes))),
            many => Some(format!(
                "{} downloads · {}",
                many.len(),
                bytes(many.iter().map(|p| p.bytes).sum())
            )),
        }
    }
}

/// A file of the folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    /// Unix seconds.
    pub modified: u64,
}

/// The files to list: no dot files, no partials, none that a followed partial is becoming, newest first, at most
/// [`MAX_FILES`].
pub fn newest(mut files: Vec<Entry>, becoming: impl Fn(&str) -> bool) -> Vec<Entry> {
    files.retain(|e| {
        !e.name.starts_with('.') && partial_base(&e.name).is_none() && !becoming(&e.name)
    });
    files.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.name.cmp(&b.name)));
    files.truncate(MAX_FILES);
    files
}

/// The folder to watch: the one the config names (absolute, or under `~/`), else the XDG download folder, else
/// `~/Downloads`.
pub fn resolve_folder(configured: &str, special: Option<PathBuf>, home: Option<&str>) -> PathBuf {
    let configured = configured.trim();
    if let Some(rest) = configured.strip_prefix("~/")
        && let Some(home) = home
    {
        return PathBuf::from(home).join(rest);
    }
    if configured.starts_with('/') {
        return PathBuf::from(configured);
    }
    special
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| PathBuf::from(home.unwrap_or("/tmp")).join("Downloads"))
}

/// A TOML basic string.
pub fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What is in the folder: its files, and the partials among them with their size and how long since they were written.
struct Scan {
    files: Vec<Entry>,
    partials: Vec<(PathBuf, u64, Duration)>,
}

fn scan(folder: &Path) -> Scan {
    let mut out = Scan {
        files: Vec::new(),
        partials: Vec::new(),
    };
    let Ok(read) = std::fs::read_dir(folder) else {
        return out;
    };
    let now = std::time::SystemTime::now();
    for item in read.flatten() {
        let Ok(meta) = item.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let name = item.file_name().to_string_lossy().into_owned();
        let written = meta.modified().unwrap_or(now);
        if partial_base(&name).is_some() {
            out.partials.push((
                item.path(),
                meta.len(),
                now.duration_since(written).unwrap_or_default(),
            ));
        } else {
            out.files.push(Entry {
                name,
                size: meta.len(),
                modified: written
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs()),
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------------
// The widgets.

type Tell = Rc<dyn Fn(PageEvent)>;

/// How tall the list is, so that the page keeps to the card.
const LIST_HEIGHT: i32 = 200;

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for class in classes {
        l.add_css_class(class);
    }
    l
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

struct Page {
    widget: gtk::Box,
    /// The top row: the button that names the folder and changes it.
    top: gtk::Box,
    folder_button: gtk::Button,
    status: gtk::Label,
    progress: gtk::Box,
    files: gtk::FlowBox,
    folder: RefCell<PathBuf>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    tracker: RefCell<Tracker>,
    /// What the folder held when it was last read.
    entries: RefCell<Vec<Entry>>,
    /// Downloads that ended without their file, until the page is closed.
    failed: RefCell<Vec<String>>,
    /// The one-shot for the first active partial turning stale.
    stale: RefCell<Option<glib::SourceId>>,
    /// A read of the folder is waiting for the main loop to be idle.
    reload_queued: Cell<bool>,
    active: Cell<bool>,
    on_event: RefCell<Option<Tell>>,
    me: std::rc::Weak<Page>,
}

impl Page {
    fn new(folder: PathBuf) -> Rc<Page> {
        autark_common::theme::install(include_str!("downloads.css"));
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.add_css_class("island-downloads");

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let folder_button = gtk::Button::new();
        folder_button.add_css_class("island-quick");
        folder_button.set_focusable(false);
        folder_button.set_tooltip_text(Some("Change the folder"));
        top.append(&folder_button);

        let status = label("", &["island-caption"]);
        status.set_visible(false);
        let progress = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let files = gtk::FlowBox::new();
        files.set_selection_mode(gtk::SelectionMode::None);
        files.set_min_children_per_line(2);
        files.set_max_children_per_line(2);
        files.set_homogeneous(true);
        files.set_row_spacing(4);
        files.set_column_spacing(6);
        files.set_activate_on_single_click(false);
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 6);
        inside.append(&status);
        inside.append(&progress);
        inside.append(&files);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_min_content_height(LIST_HEIGHT);
        scroller.set_max_content_height(LIST_HEIGHT);
        scroller.set_child(Some(&inside));
        widget.append(&scroller);

        let page = Rc::new_cyclic(|me| Page {
            me: me.clone(),
            widget,
            top,
            folder_button,
            status,
            progress,
            files,
            folder: RefCell::new(folder),
            monitor: RefCell::default(),
            tracker: RefCell::default(),
            entries: RefCell::default(),
            failed: RefCell::default(),
            stale: RefCell::default(),
            reload_queued: Cell::new(false),
            active: Cell::new(false),
            on_event: RefCell::default(),
        });
        page.folder_button.connect_clicked({
            let weak = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.choose_folder();
                }
            }
        });
        page.watch();
        page
    }

    fn tell(&self, event: PageEvent) {
        let f = self.on_event.borrow().clone();
        if let Some(f) = f {
            f(event);
        }
    }

    // ---- the folder and its monitor -----------------------------------------------------------------------------

    /// Starts watching the folder (if it is there) and reads it once, for the partials that are already in it.
    fn watch(&self) {
        let folder = self.folder.borrow().clone();
        let name = folder.file_name().map_or_else(
            || folder.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        self.folder_button.set_label(&name);
        crate::island::speak::name(
            &self.folder_button,
            &format!("Change the folder, now {name}"),
        );
        self.folder_button
            .set_tooltip_text(Some(&format!("{} (click to change)", folder.display())));
        if let Some(old) = self.monitor.borrow_mut().take() {
            old.cancel();
        }
        *self.tracker.borrow_mut() = Tracker::default();
        if !folder.is_dir() {
            return;
        }
        let monitor = gio::File::for_path(&folder)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE);
        match monitor {
            Ok(monitor) => {
                let weak = self.me.clone();
                monitor.connect_changed(move |_, file, other, event| {
                    let (Some(page), Some(file)) = (weak.upgrade(), file.path()) else {
                        return;
                    };
                    page.heard(file, other.and_then(|o| o.path()), event);
                });
                *self.monitor.borrow_mut() = Some(monitor);
            }
            Err(err) => eprintln!(
                "island: downloads page: watching {}: {err}",
                folder.display()
            ),
        }
        self.read_folder(true);
    }

    /// Reads the folder off the main thread. `seed`: the partials in it are taken up as downloads in progress.
    fn read_folder(&self, seed: bool) {
        let folder = self.folder.borrow().clone();
        let weak = self.me.clone();
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(move || {
                let found = scan(&folder);
                (folder, found)
            })
            .await;
            let (Ok((read, found)), Some(page)) = (found, weak.upgrade()) else {
                return;
            };
            // The folder may have been changed while it was read.
            if *page.folder.borrow() != read {
                return;
            }
            if seed {
                let now = Instant::now();
                for (path, size, age) in &found.partials {
                    page.tracker.borrow_mut().seed(path, *size, *age, now);
                }
                page.arm_stale();
                if !found.partials.is_empty() {
                    page.tell(PageEvent::Changed);
                }
            }
            let kept = newest(found.files, |name| page.tracker.borrow().is_becoming(name));
            *page.entries.borrow_mut() = kept;
            page.render();
        });
    }

    /// A change in the folder.
    fn heard(&self, file: PathBuf, other: Option<PathBuf>, event: gio::FileMonitorEvent) {
        use gio::FileMonitorEvent as E;
        let now = Instant::now();
        match event {
            E::Created | E::MovedIn | E::Changed | E::ChangesDoneHint => {
                if is_partial(&file) {
                    let size = std::fs::metadata(&file).map_or(0, |m| m.len());
                    let show = self.tracker.borrow_mut().seen(&file, size, now);
                    if show {
                        self.progressed();
                    }
                } else if event != E::Changed {
                    self.changed_list();
                }
            }
            E::Deleted | E::MovedOut => {
                if is_partial(&file) {
                    let exists = std::fs::metadata(file.with_file_name(base_of(&file)))
                        .is_ok_and(|m| m.len() > 0);
                    let ended = self.tracker.borrow_mut().gone(&file, exists);
                    self.ended(ended);
                } else {
                    self.changed_list();
                }
            }
            E::Renamed => {
                let Some(to) = other else { return };
                match (is_partial(&file), is_partial(&to)) {
                    (true, false) => {
                        let ended = self.tracker.borrow_mut().renamed(&file, &to);
                        self.ended(ended);
                    }
                    (true, true) => {
                        self.tracker.borrow_mut().moved(&file, &to);
                        self.progressed();
                    }
                    (false, true) => {
                        let size = std::fs::metadata(&to).map_or(0, |m| m.len());
                        self.tracker.borrow_mut().seen(&to, size, now);
                        self.progressed();
                    }
                    (false, false) => self.changed_list(),
                }
            }
            _ => {}
        }
    }

    /// A partial changed: the sign, the cards and the timer follow.
    fn progressed(&self) {
        self.arm_stale();
        if self.active.get() {
            self.render_progress();
        }
        self.tell(PageEvent::Changed);
    }

    fn ended(&self, ended: Option<Ended>) {
        let Some(ended) = ended else { return };
        // Both are told in the strip, whether or not the page is open; a failure also stays in the page's list, which only
        // goes when the page closes (see `set_active`).
        self.tell(PageEvent::Notice(ended.notice()));
        if let Ended::Failed { name } = ended {
            let mut failed = self.failed.borrow_mut();
            failed.insert(0, name);
            failed.truncate(3);
        }
        self.arm_stale();
        self.changed_list();
        self.tell(PageEvent::Changed);
    }

    /// A file came or went. The list is read again when the main loop is idle, and only if the page is open (it is read
    /// when it opens otherwise).
    fn changed_list(&self) {
        if !self.active.get() || self.reload_queued.replace(true) {
            return;
        }
        let weak = self.me.clone();
        glib::idle_add_local_once(move || {
            let Some(page) = weak.upgrade() else { return };
            page.reload_queued.set(false);
            page.read_folder(false);
        });
    }

    /// The one-shot for the moment the first active partial turns stale: one at a time, and none with nothing active.
    fn arm_stale(&self) {
        if let Some(old) = self.stale.borrow_mut().take() {
            old.remove();
        }
        let Some(wait) = self.tracker.borrow().next_stale(Instant::now()) else {
            return;
        };
        let weak = self.me.clone();
        let id = glib::timeout_add_seconds_local_once(wait.as_secs() as u32 + 1, move || {
            let Some(page) = weak.upgrade() else { return };
            // It has fired, so it is not there to remove.
            page.stale.borrow_mut().take();
            page.progressed();
        });
        *self.stale.borrow_mut() = Some(id);
    }

    // ---- showing it ---------------------------------------------------------------------------------------------

    fn render(&self) {
        self.render_progress();
        while let Some(child) = self.files.first_child() {
            self.files.remove(&child);
        }
        let now = unix_now();
        let folder = self.folder.borrow().clone();
        let entries = self.entries.borrow().clone();
        for entry in &entries {
            self.files.append(&self.card(entry, &folder, now));
        }
        let nothing = entries.is_empty() && self.tracker.borrow().all().is_empty();
        let missing = !folder.is_dir();
        let text = if missing {
            "The folder is not there"
        } else if nothing {
            "No downloads yet"
        } else {
            ""
        };
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
        self.tell(PageEvent::Changed);
    }

    /// The downloads in progress, and the ones that failed.
    fn render_progress(&self) {
        while let Some(child) = self.progress.first_child() {
            self.progress.remove(&child);
        }
        let now = Instant::now();
        for p in self.tracker.borrow().all() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("island-dl-card");
            row.add_css_class("busy");
            if p.active(now) {
                let spinner = gtk::Spinner::new();
                spinner.set_spinning(true);
                row.append(&spinner);
            } else {
                row.append(&gtk::Image::from_icon_name("lucide-pause-symbolic"));
            }
            let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
            text.set_hexpand(true);
            let name = label(&p.name, &["island-dl-name"]);
            name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            let how = if p.active(now) {
                bytes(p.bytes)
            } else {
                format!("Stalled · {}", bytes(p.bytes))
            };
            text.append(&name);
            text.append(&label(&how, &["island-caption", "island-small"]));
            row.append(&text);
            self.progress.append(&row);
        }
        for name in self.failed.borrow().iter() {
            let row = label(
                &format!("Interrupted: {name}"),
                &["island-caption", "island-dl-failed"],
            );
            row.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            self.progress.append(&row);
        }
    }

    /// A file's card: its icon, name, size and age; a click opens it, the folder button shows it in Files.
    fn card(&self, entry: &Entry, folder: &Path, now: u64) -> gtk::Box {
        let path = folder.join(&entry.name);
        let card = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        card.add_css_class("island-dl-card");
        let (kind, _) = gio::content_type_guess(Some(&entry.name), None);
        let icon = gtk::Image::from_gicon(&gio::content_type_get_icon(&kind));
        icon.set_pixel_size(24);
        card.append(&icon);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_hexpand(true);
        let name = label(&entry.name, &["island-dl-name"]);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let caption = label(
            &format!("{} · {}", bytes(entry.size), ago(now, entry.modified)),
            &["island-caption", "island-small"],
        );
        text.append(&name);
        text.append(&caption);
        card.append(&text);
        let reveal = gtk::Button::from_icon_name("lucide-folder-open-symbolic");
        reveal.add_css_class("island-quick");
        reveal.add_css_class("island-dl-reveal");
        reveal.set_focusable(false);
        reveal.set_tooltip_text(Some("Show in Files"));
        crate::island::speak::name(&reveal, &format!("Show {} in Files", entry.name));
        reveal.set_valign(gtk::Align::Center);
        reveal.connect_clicked({
            let weak = self.me.clone();
            let folder = folder.to_owned();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.reveal(&folder);
                }
            }
        });
        let shelve = gtk::Button::from_icon_name("lucide-pin-symbolic");
        shelve.add_css_class("island-quick");
        shelve.add_css_class("island-dl-reveal");
        shelve.set_focusable(false);
        shelve.set_tooltip_text(Some("Add to the shelf"));
        crate::island::speak::name(&shelve, &format!("Add {} to the shelf", entry.name));
        shelve.set_valign(gtk::Align::Center);
        shelve.connect_clicked({
            let weak = self.me.clone();
            let file = folder.join(&entry.name);
            move |_| {
                if let Some(page) = weak.upgrade() {
                    super::files::add_paths(std::slice::from_ref(&file));
                    page.tell(PageEvent::Show("files"));
                }
            }
        });
        card.append(&shelve);
        card.append(&reveal);
        let click = gtk::GestureClick::new();
        click.connect_released({
            let weak = self.me.clone();
            move |_, _, _, _| {
                if let Some(page) = weak.upgrade() {
                    page.open(&path);
                }
            }
        });
        card.add_controller(click);
        crate::island::speak::group(&card, &entry.name);
        crate::island::speak::describe(&card, "Click to open");
        card.set_tooltip_text(Some(&entry.name));
        card
    }

    fn open(&self, path: &Path) {
        let uri = gio::File::for_path(path).uri();
        let context = self.widget.display().app_launch_context();
        autark_common::launch::open_uri_later("island", &uri, &context);
        self.tell(PageEvent::Close);
    }

    fn reveal(&self, folder: &Path) {
        if let Some(folder) = folder.to_str() {
            autark_common::launch::run_later("island", &["autark-files", folder]);
        }
        self.tell(PageEvent::Close);
    }

    /// Asks for another folder to watch, and keeps the answer in `island-downloads.toml`.
    fn choose_folder(&self) {
        let Some(turn) = DialogTurn::take() else {
            return;
        };
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Watch this folder");
        dialog.set_initial_folder(Some(&gio::File::for_path(&*self.folder.borrow())));
        let weak = self.me.clone();
        self.tell(PageEvent::Dialog(true));
        glib::spawn_future_local(async move {
            // No parent: a layer surface as one ends the bar (see `choose_files` in files.rs).
            let chosen = dialog.select_folder_future(gtk::Window::NONE).await;
            drop(turn);
            let Some(page) = weak.upgrade() else { return };
            page.tell(PageEvent::Dialog(false));
            let Ok(chosen) = chosen else { return };
            let Some(path) = chosen.path() else { return };
            if let Err(err) = save_folder(&path) {
                eprintln!("island: downloads page: saving the folder: {err}");
            }
            *page.folder.borrow_mut() = path;
            page.entries.borrow_mut().clear();
            page.watch();
        });
    }
}

/// Writes `island-downloads.toml`, in the user's config folder.
fn save_folder(folder: &Path) -> std::io::Result<()> {
    let Some(path) = autark_common::config::paths("island-downloads")
        .into_iter()
        .next()
    else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(
        path,
        format!("folder = {}\n", toml_string(&folder.to_string_lossy())),
    )
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn reload(&self) {
        let folder = configured_folder();
        // The page writes the file itself when the listener picks a folder in its top row; that one is the folder already.
        if *self.folder.borrow() == folder {
            return;
        }
        *self.folder.borrow_mut() = folder;
        self.entries.borrow_mut().clear();
        self.watch();
    }

    fn set_active(&self, active: bool) {
        // The card asks on every render: only a change reads the folder and builds the cards (each build is a change,
        // which renders again).
        if self.active.replace(active) == active {
            return;
        }
        if active {
            if self.monitor.borrow().is_none() {
                // The folder was not there when the bar started: try again.
                self.watch();
            }
            self.read_folder(false);
            self.render();
            return;
        }
        // The cards go; the watch, the partials and the sign stay.
        self.failed.borrow_mut().clear();
        while let Some(child) = self.files.first_child() {
            self.files.remove(&child);
        }
        self.entries.borrow_mut().clear();
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.on_event.borrow_mut() = Some(f);
    }

    fn title_extra(&self) -> Option<gtk::Widget> {
        Some(self.top.clone().upcast())
    }

    fn live(&self) -> Option<LiveSign> {
        let text = self.tracker.borrow().sign(Instant::now())?;
        Some(LiveSign {
            icon: "lucide-folder-down-symbolic",
            text,
        })
    }
}

/// The page with one file's card, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample(dir: &Path) -> gtk::Widget {
    let page = Page::new(dir.to_owned());
    let entry = Entry {
        name: "report.pdf".into(),
        size: 10,
        modified: 1,
    };
    page.files.append(&page.card(&entry, dir, 2));
    page.widget.clone().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    fn dir() -> PathBuf {
        PathBuf::from("/home/me/Downloads")
    }

    #[test]
    fn partial_names_give_the_name_the_file_will_have() {
        assert_eq!(
            partial_base("ubuntu.iso.part").as_deref(),
            Some("ubuntu.iso")
        );
        assert_eq!(
            partial_base("report.pdf.crdownload").as_deref(),
            Some("report.pdf")
        );
        assert_eq!(
            partial_base("Unconfirmed 12345.crdownload").as_deref(),
            Some("Unconfirmed 12345")
        );
        assert_eq!(
            partial_base("movie.mp4.download").as_deref(),
            Some("movie.mp4")
        );
        assert_eq!(partial_base("BIG.ZIP.PART").as_deref(), Some("BIG.ZIP"));
        assert_eq!(partial_base("notes.txt"), None);
        assert_eq!(partial_base(".part"), None);
        assert_eq!(partial_base("departed"), None);
        assert_eq!(partial_base("a.parts"), None);
    }

    #[test]
    fn a_partial_renamed_to_its_final_name_is_finished_under_that_name() {
        let base = Instant::now();
        let mut t = Tracker::default();
        let part = dir().join("ubuntu.iso.part");
        assert!(t.seen(&part, 0, base));
        assert!(t.is_becoming("ubuntu.iso"));
        let ended = t.renamed(&part, &dir().join("ubuntu.iso"));
        assert_eq!(
            ended,
            Some(Ended::Finished {
                name: "ubuntu.iso".into(),
                path: dir().join("ubuntu.iso")
            })
        );
        assert!(t.all().is_empty());
        // Chrome renames to a name that is not the partial's own.
        let chrome = dir().join("Unconfirmed 1.crdownload");
        t.seen(&chrome, 10, base);
        assert_eq!(
            t.renamed(&chrome, &dir().join("invoice.pdf")),
            Some(Ended::Finished {
                name: "invoice.pdf".into(),
                path: dir().join("invoice.pdf")
            })
        );
        // A file that was not followed is nothing.
        assert_eq!(t.renamed(&dir().join("x.part"), &dir().join("x")), None);
    }

    #[test]
    fn a_partial_that_goes_is_finished_if_its_file_is_there_and_failed_if_not() {
        let base = Instant::now();
        let mut t = Tracker::default();
        let part = dir().join("a.zip.part");
        t.seen(&part, 5, base);
        assert_eq!(
            t.gone(&part, true),
            Some(Ended::Finished {
                name: "a.zip".into(),
                path: dir().join("a.zip")
            })
        );
        t.seen(&part, 5, base);
        assert_eq!(
            t.gone(&part, false),
            Some(Ended::Failed {
                name: "a.zip".into()
            })
        );
        assert_eq!(t.gone(&part, false), None);
        assert!(t.all().is_empty());
    }

    #[test]
    fn a_download_that_is_cut_off_is_told_in_the_strip_as_one_that_finished_is() {
        let base = Instant::now();
        let mut t = Tracker::default();
        t.seen(&dir().join("ubuntu.iso.part"), 5_000_000, base);
        let failed = t
            .gone(&dir().join("ubuntu.iso.part"), false)
            .expect("it was followed");
        assert_eq!(failed.notice(), "Download interrupted: ubuntu.iso");
        t.seen(&dir().join("b.zip.part"), 1, base);
        let done = t
            .gone(&dir().join("b.zip.part"), true)
            .expect("it was followed");
        assert_eq!(done.notice(), "Downloaded b.zip");
    }

    #[test]
    fn a_partial_untouched_for_120_seconds_stops_being_active() {
        let base = Instant::now();
        let mut t = Tracker::default();
        let part = dir().join("a.zip.part");
        t.seen(&part, 1, base);
        assert_eq!(t.active(at(base, 119)).len(), 1);
        assert!(t.active(at(base, 120)).is_empty());
        assert_eq!(t.sign(at(base, 120)), None);
        // It is still followed, and writing to it makes it active again.
        assert_eq!(t.all().len(), 1);
        t.seen(&part, 2, at(base, 130));
        assert_eq!(t.active(at(base, 131)).len(), 1);
        assert_eq!(t.all()[0].bytes, 2);
    }

    #[test]
    fn the_one_shot_waits_for_the_first_active_partial_to_turn_stale() {
        let base = Instant::now();
        let mut t = Tracker::default();
        assert_eq!(t.next_stale(base), None);
        t.seen(&dir().join("a.part"), 1, base);
        t.seen(&dir().join("b.part"), 1, at(base, 50));
        assert_eq!(t.next_stale(at(base, 60)), Some(Duration::from_secs(60)));
        // Once a is stale, b is the one the timer waits for; once both are, there is no timer.
        assert_eq!(t.next_stale(at(base, 130)), Some(Duration::from_secs(40)));
        assert_eq!(t.next_stale(at(base, 171)), None);
    }

    #[test]
    fn a_growing_file_is_shown_once_in_half_a_second_but_always_counts_as_touched() {
        let base = Instant::now();
        let mut t = Tracker::default();
        let part = dir().join("a.part");
        assert!(t.seen(&part, 10, base));
        assert!(!t.seen(&part, 20, base + Duration::from_millis(100)));
        assert!(!t.seen(&part, 30, base + Duration::from_millis(499)));
        assert!(t.seen(&part, 40, base + Duration::from_millis(500)));
        assert!(!t.seen(&part, 50, base + Duration::from_millis(600)));
        assert_eq!(t.all()[0].bytes, 50);
        // The skipped events kept it alive.
        assert_eq!(t.active(at(base, 100)).len(), 1);
    }

    #[test]
    fn at_most_32_partials_are_followed() {
        let base = Instant::now();
        let mut t = Tracker::default();
        for i in 0..40 {
            t.seen(&dir().join(format!("f{i}.part")), 1, base);
        }
        assert_eq!(t.all().len(), MAX_PARTIALS);
    }

    #[test]
    fn a_partial_found_at_start_counts_from_when_it_was_last_written() {
        let base = Instant::now() + Duration::from_secs(1000);
        let mut t = Tracker::default();
        t.seed(&dir().join("old.part"), 9, Duration::from_secs(500), base);
        t.seed(&dir().join("new.part"), 9, Duration::from_secs(5), base);
        let active: Vec<_> = t.active(base).iter().map(|p| p.name.clone()).collect();
        assert_eq!(active, ["new"]);
        assert_eq!(t.all().len(), 2);
    }

    #[test]
    fn a_partial_that_moves_keeps_its_place_with_its_new_name() {
        let base = Instant::now();
        let mut t = Tracker::default();
        t.seen(&dir().join("a.crdownload"), 1, base);
        t.moved(&dir().join("a.crdownload"), &dir().join("b.crdownload"));
        assert_eq!(t.all()[0].name, "b");
        assert!(t.is_becoming("b"));
        assert!(!t.is_becoming("a"));
    }

    #[test]
    fn the_sign_says_the_download_or_how_many() {
        let base = Instant::now();
        let mut t = Tracker::default();
        assert_eq!(t.sign(base), None);
        t.seen(&dir().join("ubuntu.iso.part"), 12_400_000, base);
        assert_eq!(t.sign(base).as_deref(), Some("ubuntu.iso · 12.4 MB"));
        t.seen(&dir().join("b.zip.crdownload"), 600_000, base);
        assert_eq!(t.sign(base).as_deref(), Some("2 downloads · 13.0 MB"));
        // A stale one is not counted.
        t.seen(&dir().join("ubuntu.iso.part"), 12_500_000, at(base, 100));
        assert_eq!(
            t.sign(at(base, 130)).as_deref(),
            Some("ubuntu.iso · 12.5 MB")
        );
    }

    #[test]
    fn the_list_is_the_newest_files_without_partials_dot_files_or_a_placeholder() {
        let e = |name: &str, modified: u64| Entry {
            name: name.into(),
            size: 1,
            modified,
        };
        let files = vec![
            e("old.txt", 10),
            e("new.txt", 30),
            e(".hidden", 99),
            e("a.zip.part", 40),
            e("ubuntu.iso", 50),
            e("mid.txt", 20),
            e("tie-b.txt", 5),
            e("tie-a.txt", 5),
        ];
        let listed = newest(files, |name| name == "ubuntu.iso");
        let names: Vec<_> = listed.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            ["new.txt", "mid.txt", "old.txt", "tie-a.txt", "tie-b.txt"]
        );
        let many: Vec<_> = (0..300).map(|i| e(&format!("f{i}"), i)).collect();
        let listed = newest(many, |_| false);
        assert_eq!(listed.len(), MAX_FILES);
        assert_eq!(listed[0].name, "f299");
    }

    #[test]
    fn the_folder_is_the_configured_one_or_the_download_folder_or_home_downloads() {
        let home = Some("/home/me");
        let special = Some(PathBuf::from("/data/Downloads"));
        assert_eq!(
            resolve_folder("/mnt/dl", special.clone(), home),
            PathBuf::from("/mnt/dl")
        );
        assert_eq!(
            resolve_folder("~/Grabs", special.clone(), home),
            PathBuf::from("/home/me/Grabs")
        );
        assert_eq!(
            resolve_folder("", special.clone(), home),
            PathBuf::from("/data/Downloads")
        );
        assert_eq!(
            resolve_folder("relative", special, home),
            PathBuf::from("/data/Downloads")
        );
        assert_eq!(
            resolve_folder("", None, home),
            PathBuf::from("/home/me/Downloads")
        );
        assert_eq!(
            resolve_folder("", Some(PathBuf::from("rel")), home),
            PathBuf::from("/home/me/Downloads")
        );
    }

    #[test]
    fn a_folder_is_written_as_a_toml_basic_string() {
        assert_eq!(toml_string("/home/me/Downloads"), "\"/home/me/Downloads\"");
        assert_eq!(toml_string("/a \"b\"/c\\d"), "\"/a \\\"b\\\"/c\\\\d\"");
        assert_eq!(toml_string("/tab\there"), "\"/tab\\there\"");
        assert_eq!(toml_string("/é/ü"), "\"/é/ü\"");
        assert_eq!(toml_string("a\u{1}b"), "\"a\\u0001b\"");
    }

    #[test]
    fn a_scan_splits_files_from_partials_and_skips_folders() {
        let folder = std::env::temp_dir().join(format!("autark-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("a.txt"), "12345").unwrap();
        std::fs::write(folder.join("b.zip.part"), "123").unwrap();
        let found = scan(&folder);
        assert_eq!(found.files.len(), 1);
        assert_eq!(found.files[0].name, "a.txt");
        assert_eq!(found.files[0].size, 5);
        assert_eq!(found.partials.len(), 1);
        assert_eq!(found.partials[0].1, 3);
        assert!(scan(&folder.join("missing")).files.is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
