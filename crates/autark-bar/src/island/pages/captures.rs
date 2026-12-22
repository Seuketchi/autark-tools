//! The Recent captures page: a rail of the twelve newest screenshots and recordings that `autark-shot` made, and a row
//! that starts a new capture. A card has a thumbnail, the kind, the name, how long ago, and buttons to open it, copy the
//! picture and move it to the trash. "Clear all" (it asks first, inside the page) trashes only the cards shown.
//!
//! Where it looks: the screenshot folder (`folder` in `shot.toml`, else `~/Pictures/Screenshots`) and
//! `~/Videos/Screen Recordings`, the two places `autark-shot` writes to. The folders are read when the page opens, and
//! after that a `gio::FileMonitor` on each (inotify, no timer) says when a file arrives or goes. Both exist only while the
//! page is the one shown. A folder that is not there when the page opens is not watched, since GIO would poll for it.
//!
//! The capture row runs `autark-shot` once the card has hidden, so the card is not in the picture (keys 1 to 5).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk::glib;
use gtk::prelude::*;
use gtk::{gdk, gio};
use serde::Deserialize;

use super::clipboard::{ago, load_thumb};
use super::tiles::{self, Events};
use super::{ModulePage, PageEvent};

/// How many cards the rail keeps.
const KEEP: usize = 12;
/// The side of a thumbnail as it is kept, in px: twice what is shown.
const THUMB_PX: i32 = 208;

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    Some(Page::new())
}

// ---------------------------------------------------------------------------------------------------------------------
// A recording that is going on: what the strip says of it, and its Stop. `autark-shot` keeps `record.pid` in the runtime
// folder, written once as the recording starts, and finishes when `record.stop` appears beside it (see `recording.rs`,
// which says whether one is going on).

fn runtime() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("autark")
}

/// How long the recording whose pid file is in `folder` has been going, at `now`.
fn elapsed_in(folder: &Path, now: SystemTime) -> Option<Duration> {
    let started = std::fs::metadata(folder.join("record.pid"))
        .and_then(|file| file.modified())
        .ok()?;
    Some(now.duration_since(started).unwrap_or_default())
}

/// `Recording · 1:23`, or `Recording` when its start cannot be read.
fn recording_line(elapsed: Option<Duration>) -> String {
    match elapsed {
        Some(time) => format!(
            "Recording · {}",
            crate::mpris::clock(i64::try_from(time.as_micros()).unwrap_or(i64::MAX))
        ),
        None => "Recording".to_owned(),
    }
}

/// What the strip says of the recording going on.
pub fn recording_words() -> String {
    recording_line(elapsed_in(&runtime(), SystemTime::now()))
}

fn stop_in(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    std::fs::write(folder.join("record.stop"), b"")
}

/// Asks the recording to finish.
pub fn stop_recording() {
    if let Err(err) = stop_in(&runtime()) {
        eprintln!("island: stopping the recording: {err}");
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The model: which files are captures, and which are the newest. No widgets.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Screenshot,
    Recording,
}

/// A capture on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub kind: Kind,
    /// Seconds since the epoch of the last change.
    pub at: u64,
}

/// What a file is by its extension: a picture is a screenshot and a video is a recording. Anything else is not a capture.
pub fn kind_of(path: &Path) -> Option<Kind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "webp" => Some(Kind::Screenshot),
        "webm" | "mp4" | "mkv" => Some(Kind::Recording),
        _ => None,
    }
}

/// The captures in `dir`: its files with a capture's extension, and when each changed. A folder that cannot be read has
/// none.
pub fn read_folder(dir: &Path) -> Vec<Found> {
    let Ok(files) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter_map(|file| {
            let path = file.path();
            let kind = kind_of(&path)?;
            let meta = std::fs::metadata(&path)
                .ok()
                .filter(|meta| meta.is_file())?;
            let at = meta
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            Some(Found { path, kind, at })
        })
        .collect()
}

/// The `n` newest of `found`, newest first; when two changed in the same second, the later name comes first.
pub fn newest(mut found: Vec<Found>, n: usize) -> Vec<Found> {
    found.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.path.cmp(&a.path)));
    found.truncate(n);
    found
}

/// The newest [`KEEP`] captures across the folders. A folder given twice is read once.
pub fn scan(folders: &[PathBuf]) -> Vec<Found> {
    let mut seen: Vec<&PathBuf> = Vec::new();
    let mut found = Vec::new();
    for dir in folders {
        if seen.contains(&dir) {
            continue;
        }
        seen.push(dir);
        found.extend(read_folder(dir));
    }
    newest(found, KEEP)
}

/// `shot.toml`, of which only the folder is read here.
#[derive(Deserialize, Default)]
struct ShotConfig {
    folder: Option<String>,
}

/// Where screenshots go, as `autark-shot` works it out: the configured folder (`~/` is the home folder) or
/// `~/Pictures/Screenshots`.
pub fn screenshots_folder(home: &Path, configured: Option<&str>) -> PathBuf {
    match configured {
        Some(folder) => match folder.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(folder),
        },
        None => home.join("Pictures/Screenshots"),
    }
}

/// Where recordings go.
pub fn recordings_folder(home: &Path) -> PathBuf {
    home.join("Videos/Screen Recordings")
}

fn folders() -> Vec<PathBuf> {
    let home = glib::home_dir();
    let config: ShotConfig = autark_common::config::load("shot");
    vec![
        screenshots_folder(&home, config.folder.as_deref()),
        recordings_folder(&home),
    ]
}

/// The name a card shows: what `autark-shot` puts after its own prefix (`2026-10-17 at 19.50.12`), or the file's name
/// without its extension for any other.
pub fn card_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    for prefix in ["Screenshot ", "Screen Recording "] {
        if let Some(rest) = stem.strip_prefix(prefix)
            && !rest.is_empty()
        {
            return rest.to_owned();
        }
    }
    stem
}

/// How long ago, as the card says it ("just now", "5 min ago", "2 h ago", "3 d ago").
pub fn when(now: u64, at: u64) -> String {
    ago(now, at)
}

/// What the capture row starts, in order, on the keys 1 to 5: the label, the icon, and the `autark-shot` arguments.
const CHOOSER: [(&str, &str, &[&str]); 5] = [
    (
        "Screen",
        "lucide-camera-symbolic",
        &["autark-shot", "screen"],
    ),
    (
        "Area",
        "lucide-square-dashed-symbolic",
        &["autark-shot", "area"],
    ),
    (
        "Record",
        "lucide-circle-dot-symbolic",
        &["autark-shot", "record"],
    ),
    (
        "Text",
        "lucide-scan-text-symbolic",
        &["autark-shot", "text"],
    ),
    (
        "Colour",
        "lucide-pipette-symbolic",
        &["autark-shot", "pick"],
    ),
];

/// The capture a digit key starts: 1 to 5.
pub fn chooser_for(digit: u32) -> Option<usize> {
    let at = digit.checked_sub(1)? as usize;
    (at < CHOOSER.len()).then_some(at)
}

// ---------------------------------------------------------------------------------------------------------------------
// The page.

pub struct Page {
    widget: gtk::Box,
    top: gtk::Box,
    confirm: gtk::Box,
    ask: gtk::Label,
    rail: gtk::Box,
    scroller: gtk::ScrolledWindow,
    empty: gtk::Label,
    found: RefCell<Vec<Found>>,
    thumbs: RefCell<HashMap<PathBuf, gdk::Texture>>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    /// A read of the folders is under way, and whether something changed while it was.
    scanning: Cell<bool>,
    dirty: Cell<bool>,
    on_event: RefCell<Option<Events>>,
    active: Cell<bool>,
    me: std::rc::Weak<Page>,
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.add_css_class("island-quick");
    button.add_css_class("island-cap-button");
    button.set_tooltip_text(Some(tip));
    crate::island::speak::name(&button, tip);
    button.set_focusable(false);
    button
}

impl Page {
    fn new() -> Rc<Page> {
        autark_common::theme::install(include_str!("captures.css"));
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.add_css_class("island-captures");

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let clear = icon_button("lucide-eraser-symbolic", "Move these captures to the trash");
        top.append(&clear);

        // What to capture, on the keys 1 to 5.
        let chooser = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        chooser.set_homogeneous(true);
        let mut choices = Vec::new();
        for (at, (label, icon, _)) in CHOOSER.iter().enumerate() {
            let button = gtk::Button::new();
            button.add_css_class("island-quick");
            button.add_css_class("island-cap-choice");
            button.set_focusable(false);
            button.set_tooltip_text(Some(&format!("{label} · {}", at + 1)));
            let inside = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let image = gtk::Image::from_icon_name(icon);
            image.set_pixel_size(18);
            let name = gtk::Label::new(Some(label));
            name.add_css_class("island-small");
            inside.append(&image);
            inside.append(&name);
            button.set_child(Some(&inside));
            chooser.append(&button);
            choices.push(button);
        }
        widget.append(&chooser);

        let confirm = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        confirm.add_css_class("island-card");
        let ask = gtk::Label::new(None);
        ask.set_hexpand(true);
        ask.set_xalign(0.0);
        ask.add_css_class("island-small");
        let yes = gtk::Button::with_label("Trash");
        let no = gtk::Button::with_label("Cancel");
        for button in [&yes, &no] {
            button.add_css_class("island-choice");
            button.set_focusable(false);
        }
        confirm.append(&ask);
        confirm.append(&no);
        confirm.append(&yes);
        confirm.set_visible(false);
        widget.append(&confirm);

        let rail = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let empty = gtk::Label::new(Some("No captures yet"));
        empty.add_css_class("island-caption");
        empty.set_margin_top(18);
        empty.set_margin_bottom(18);
        empty.set_visible(false);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&rail);
        content.append(&empty);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
        scroller.set_propagate_natural_height(true);
        scroller.set_child(Some(&content));
        scroller.add_css_class("island-scroll");
        // The wheel, which turns up and down, moves the rail sideways.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.connect_scroll({
            let scroller = scroller.clone();
            move |_, _, dy| {
                let adjustment = scroller.hadjustment();
                adjustment.set_value(adjustment.value() + dy * 80.0);
                glib::Propagation::Stop
            }
        });
        scroller.add_controller(wheel);
        widget.append(&scroller);

        let page = Rc::new_cyclic(|me| Page {
            me: me.clone(),
            widget,
            top,
            confirm,
            ask,
            rail,
            scroller,
            empty,
            found: RefCell::default(),
            thumbs: RefCell::default(),
            monitors: RefCell::default(),
            scanning: Cell::new(false),
            dirty: Cell::new(false),
            on_event: RefCell::default(),
            active: Cell::new(false),
        });

        for (at, button) in choices.iter().enumerate() {
            button.connect_clicked({
                let page = Rc::downgrade(&page);
                move |_| {
                    if let Some(page) = page.upgrade() {
                        page.capture(at);
                    }
                }
            });
        }
        clear.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                let Some(page) = page.upgrade() else { return };
                let count = page.found.borrow().len();
                if count == 0 {
                    return;
                }
                page.ask.set_text(&if count == 1 {
                    "Move this capture to the trash?".to_owned()
                } else {
                    format!("Move these {count} captures to the trash?")
                });
                page.confirm.set_visible(true);
                page.tell(PageEvent::Changed);
            }
        });
        no.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.confirm.set_visible(false);
                    page.tell(PageEvent::Changed);
                }
            }
        });
        yes.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                let Some(page) = page.upgrade() else { return };
                page.confirm.set_visible(false);
                let all: Vec<PathBuf> =
                    page.found.borrow().iter().map(|f| f.path.clone()).collect();
                for path in all {
                    trash(&path);
                }
                page.refresh();
            }
        });
        page
    }

    fn tell(&self, event: PageEvent) {
        let f = self.on_event.borrow().clone();
        if let Some(f) = f {
            f(event);
        }
    }

    /// Starts capture `at` of the row once the card is gone.
    fn capture(&self, at: usize) {
        if let Some((_, _, argv)) = CHOOSER.get(at) {
            tiles::run_after_hide(&self.on_event.borrow(), argv);
        }
    }

    /// Reads the folders again, off the main thread. A change that arrives during a read makes one more read after it.
    fn refresh(&self) {
        if !self.active.get() {
            return;
        }
        if self.scanning.replace(true) {
            self.dirty.set(true);
            return;
        }
        let weak = self.me.clone();
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(|| scan(&folders()))
                .await
                .unwrap_or_default();
            let Some(page) = weak.upgrade() else { return };
            page.scanning.set(false);
            if !page.active.get() {
                return;
            }
            page.show(found);
            if page.dirty.replace(false) {
                page.refresh();
            }
        });
    }

    /// Watches the folders that exist, for a file that arrives or goes.
    fn watch(&self) {
        let mut monitors = Vec::new();
        for dir in folders() {
            if !dir.is_dir() {
                continue;
            }
            let file = gio::File::for_path(&dir);
            let Ok(monitor) =
                file.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            else {
                continue;
            };
            monitor.connect_changed({
                let weak = self.me.clone();
                move |_, _, _, event| {
                    use gio::FileMonitorEvent as E;
                    // Not `Changed`: a recording grows all the time it runs, and the finished file says so once.
                    if matches!(
                        event,
                        E::Created
                            | E::Deleted
                            | E::MovedIn
                            | E::MovedOut
                            | E::Renamed
                            | E::ChangesDoneHint
                    ) && let Some(page) = weak.upgrade()
                    {
                        page.refresh();
                    }
                }
            });
            monitors.push(monitor);
        }
        *self.monitors.borrow_mut() = monitors;
    }

    /// Makes the cards for `found`.
    fn show(self: &Rc<Self>, found: Vec<Found>) {
        while let Some(child) = self.rail.first_child() {
            self.rail.remove(&child);
        }
        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        for capture in &found {
            self.rail.append(&self.card(capture, now));
        }
        self.empty.set_visible(found.is_empty());
        if found.is_empty() {
            self.confirm.set_visible(false);
        }
        // A picture of a file that is gone is let go.
        self.thumbs
            .borrow_mut()
            .retain(|path, _| found.iter().any(|f| &f.path == path));
        *self.found.borrow_mut() = found;
        self.tell(PageEvent::Changed);
    }

    /// One card.
    fn card(self: &Rc<Self>, capture: &Found, now: u64) -> gtk::Box {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        card.add_css_class("island-cap");
        card.set_valign(gtk::Align::Start);

        let thumb = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        thumb.add_css_class("island-cap-thumb");
        thumb.set_halign(gtk::Align::Center);
        thumb.set_size_request(104, 44);
        thumb.set_overflow(gtk::Overflow::Hidden);
        match capture.kind {
            Kind::Screenshot => {
                let picture = gtk::Picture::new();
                picture.set_content_fit(gtk::ContentFit::Cover);
                picture.set_hexpand(true);
                if let Some(texture) = self.thumbs.borrow().get(&capture.path) {
                    picture.set_paintable(Some(texture));
                } else {
                    let (page, path) = (Rc::downgrade(self), capture.path.clone());
                    let picture = picture.clone();
                    glib::spawn_future_local(async move {
                        let read = path.clone();
                        let loaded = gio::spawn_blocking(move || {
                            load_thumb(&read.to_string_lossy(), THUMB_PX)
                        })
                        .await;
                        let Ok(Some(thumb)) = loaded else { return };
                        let texture: gdk::Texture = thumb.texture().upcast();
                        picture.set_paintable(Some(&texture));
                        if let Some(page) = page.upgrade() {
                            page.thumbs.borrow_mut().insert(path, texture);
                        }
                    });
                }
                thumb.append(&picture);
            }
            Kind::Recording => {
                let film = gtk::Image::from_icon_name("lucide-video-symbolic");
                film.set_pixel_size(28);
                film.set_hexpand(true);
                film.add_css_class("island-cap-film");
                thumb.append(&film);
            }
        }
        let click = gtk::GestureClick::new();
        click.connect_released({
            let (page, path) = (Rc::downgrade(self), capture.path.clone());
            move |_, _, _, _| {
                if let Some(page) = page.upgrade() {
                    page.open(&path);
                }
            }
        });
        thumb.add_controller(click);
        let file = capture.path.file_name().map_or_else(
            || capture.path.to_string_lossy().into_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        crate::island::speak::group(&thumb, &format!("Preview of {file}"));
        crate::island::speak::describe(&thumb, "Click to open");
        card.append(&thumb);

        let kind = gtk::Label::new(Some(match capture.kind {
            Kind::Screenshot => "Screenshot",
            Kind::Recording => "Recording",
        }));
        kind.set_xalign(0.0);
        kind.add_css_class("island-cap-kind");
        card.append(&kind);
        let name = gtk::Label::new(Some(&card_name(&capture.path)));
        name.set_xalign(0.0);
        // "2026-11-03 at" over "12.30.01": two lines, and an odd name is cut at the end of its second.
        name.set_wrap(true);
        name.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        name.set_lines(2);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.set_max_width_chars(13);
        name.set_width_chars(13);
        name.add_css_class("island-small");
        name.set_tooltip_text(Some(&capture.path.to_string_lossy()));
        card.append(&name);
        let time = gtk::Label::new(Some(&when(now, capture.at)));
        time.set_xalign(0.0);
        time.add_css_class("island-caption");
        time.add_css_class("island-small");
        card.append(&time);

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let open = icon_button("lucide-folder-open-symbolic", "Open");
        crate::island::speak::name(&open, &format!("Open {file}"));
        buttons.append(&open);
        open.connect_clicked({
            let (page, path) = (Rc::downgrade(self), capture.path.clone());
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.open(&path);
                }
            }
        });
        if capture.kind == Kind::Screenshot {
            let copy = icon_button("lucide-copy-symbolic", "Copy the picture");
            crate::island::speak::name(&copy, &format!("Copy the picture {file}"));
            copy.connect_clicked({
                let (page, path) = (Rc::downgrade(self), capture.path.clone());
                move |_| {
                    if let Some(page) = page.upgrade() {
                        page.copy(&path);
                    }
                }
            });
            buttons.append(&copy);
        }
        let delete = icon_button("lucide-trash-2-symbolic", "Move to the trash");
        crate::island::speak::name(&delete, &format!("Move {file} to the trash"));
        delete.connect_clicked({
            let (page, path) = (Rc::downgrade(self), capture.path.clone());
            move |_| {
                trash(&path);
                if let Some(page) = page.upgrade() {
                    page.refresh();
                }
            }
        });
        buttons.append(&delete);
        card.append(&buttons);
        card
    }

    /// Opens a capture in the app the system has for it, and closes the card.
    fn open(&self, path: &Path) {
        let uri = gio::File::for_path(path).uri();
        glib::spawn_future_local(async move {
            if let Err(err) =
                gio::AppInfo::launch_default_for_uri_future(&uri, None::<&gio::AppLaunchContext>)
                    .await
            {
                eprintln!("island: captures page: opening {uri}: {err}");
            }
        });
        self.tell(PageEvent::Close);
    }

    /// Puts a screenshot's picture on the clipboard, says so, and closes the card.
    fn copy(&self, path: &Path) {
        match gdk::Texture::from_filename(path) {
            Ok(texture) => {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_texture(&texture);
                    self.tell(PageEvent::Notice("Picture copied".to_owned()));
                    self.tell(PageEvent::Close);
                }
            }
            Err(err) => eprintln!("island: captures page: reading {}: {err}", path.display()),
        }
    }
}

/// Moves a file to the trash; a failure is only printed.
fn trash(path: &Path) {
    if let Err(err) = gio::File::for_path(path).trash(gio::Cancellable::NONE) {
        eprintln!("island: captures page: trashing {}: {err}", path.display());
    }
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if !active {
            for monitor in self.monitors.borrow_mut().drain(..) {
                monitor.cancel();
            }
            self.dirty.set(false);
            self.thumbs.borrow_mut().clear();
            self.found.borrow_mut().clear();
            while let Some(child) = self.rail.first_child() {
                self.rail.remove(&child);
            }
            self.confirm.set_visible(false);
            self.empty.set_visible(false);
            self.scroller.hadjustment().set_value(0.0);
            return;
        }
        self.watch();
        self.refresh();
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.on_event.borrow_mut() = Some(f);
    }

    fn title_extra(&self) -> Option<gtk::Widget> {
        Some(self.top.clone().upcast())
    }

    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        if mods.intersects(
            gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK,
        ) {
            return false;
        }
        let Some(at) = key
            .to_unicode()
            .and_then(|c| c.to_digit(10))
            .and_then(chooser_for)
        else {
            return false;
        };
        self.capture(at);
        true
    }

    fn escape(&self) -> bool {
        if self.confirm.is_visible() {
            self.confirm.set_visible(false);
            return true;
        }
        false
    }
}

/// The page with a screenshot and a recording (which need not exist), for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample(dir: &Path) -> gtk::Widget {
    let page = Page::new();
    page.show(vec![
        Found {
            path: dir.join("shot.png"),
            kind: Kind::Screenshot,
            at: 1,
        },
        Found {
            path: dir.join("film.mp4"),
            kind: Kind::Recording,
            at: 2,
        },
    ]);
    page.widget.clone().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    /// A folder of its own under the temporary one, removed afterwards.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "autark-captures-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// A file that changed `at` seconds after the epoch.
        fn file(&self, name: &str, at: u64) -> PathBuf {
            let path = self.0.join(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(at))
                .unwrap();
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(found: &[Found]) -> Vec<String> {
        found
            .iter()
            .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_recording_says_how_long_it_has_gone_from_its_pid_file_and_stop_leaves_the_stop_file() {
        let folder =
            std::env::temp_dir().join(format!("autark-captures-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(elapsed_in(&folder, SystemTime::now()), None);
        assert_eq!(recording_line(None), "Recording");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("record.pid"), "7").unwrap();
        let started = std::fs::metadata(folder.join("record.pid"))
            .and_then(|file| file.modified())
            .unwrap();
        let after = |secs| elapsed_in(&folder, started + Duration::from_secs(secs));
        assert_eq!(recording_line(after(0)), "Recording · 0:00");
        assert_eq!(recording_line(after(83)), "Recording · 1:23");
        assert_eq!(recording_line(after(3723)), "Recording · 1:02:03");
        // A clock set back counts as no time, not as an error.
        assert_eq!(
            elapsed_in(&folder, started - Duration::from_secs(5)),
            Some(Duration::ZERO)
        );
        stop_in(&folder).unwrap();
        assert!(folder.join("record.stop").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn pictures_and_videos_are_captures_and_other_files_are_not() {
        let kind = |name: &str| kind_of(Path::new(name));
        assert_eq!(kind("a.png"), Some(Kind::Screenshot));
        assert_eq!(kind("a.JPG"), Some(Kind::Screenshot));
        assert_eq!(kind("a.webm"), Some(Kind::Recording));
        assert_eq!(kind("a.mp4"), Some(Kind::Recording));
        assert_eq!(kind("a.txt"), None);
        assert_eq!(kind("png"), None);
        assert_eq!(kind(".png"), None);
    }

    #[test]
    fn the_twelve_newest_of_both_folders_come_newest_first() {
        let shots = Dir::new();
        let videos = Dir::new();
        // 10 screenshots at 100..=109 and 5 recordings at 200, 202, 204, 206, 208.
        for at in 100..110 {
            shots.file(&format!("Screenshot {at}.png"), at);
        }
        for at in [200, 202, 204, 206, 208] {
            videos.file(&format!("Screen Recording {at}.webm"), at);
        }
        shots.file("notes.txt", 999);
        std::fs::create_dir(shots.0.join("folder.png")).unwrap();
        let found = scan(&[shots.0.clone(), videos.0.clone()]);
        assert_eq!(found.len(), KEEP);
        assert_eq!(
            names(&found),
            [
                "Screen Recording 208.webm",
                "Screen Recording 206.webm",
                "Screen Recording 204.webm",
                "Screen Recording 202.webm",
                "Screen Recording 200.webm",
                "Screenshot 109.png",
                "Screenshot 108.png",
                "Screenshot 107.png",
                "Screenshot 106.png",
                "Screenshot 105.png",
                "Screenshot 104.png",
                "Screenshot 103.png",
            ]
        );
        assert_eq!(found[0].kind, Kind::Recording);
        assert_eq!(found[5].kind, Kind::Screenshot);
        assert_eq!(found[0].at, 208);
    }

    #[test]
    fn a_folder_that_is_missing_has_none_and_one_given_twice_is_read_once() {
        let dir = Dir::new();
        dir.file("a.png", 5);
        let missing = dir.0.join("nowhere");
        assert_eq!(
            scan(&[missing.clone(), dir.0.clone(), dir.0.clone()]).len(),
            1
        );
        assert!(scan(&[missing]).is_empty());
        assert!(scan(&[]).is_empty());
    }

    #[test]
    fn the_same_second_is_settled_by_the_name_so_the_rail_does_not_shuffle() {
        let dir = Dir::new();
        dir.file("a.png", 7);
        dir.file("b.png", 7);
        let found = scan(std::slice::from_ref(&dir.0));
        assert_eq!(names(&found), ["b.png", "a.png"]);
    }

    #[test]
    fn the_folders_are_the_ones_autark_shot_writes_to() {
        let home = Path::new("/home/a");
        assert_eq!(
            screenshots_folder(home, None),
            Path::new("/home/a/Pictures/Screenshots")
        );
        assert_eq!(
            screenshots_folder(home, Some("~/Shots")),
            Path::new("/home/a/Shots")
        );
        assert_eq!(
            screenshots_folder(home, Some("/mnt/shots")),
            Path::new("/mnt/shots")
        );
        assert_eq!(
            recordings_folder(home),
            Path::new("/home/a/Videos/Screen Recordings")
        );
    }

    #[test]
    fn a_card_says_the_date_of_the_capture_and_how_long_ago() {
        assert_eq!(
            card_name(Path::new("/x/Screenshot 2026-10-17 at 19.50.12.png")),
            "2026-10-17 at 19.50.12"
        );
        assert_eq!(
            card_name(Path::new("/x/Screen Recording 2026-10-17 at 19.50.12.webm")),
            "2026-10-17 at 19.50.12"
        );
        assert_eq!(card_name(Path::new("/x/my shot.png")), "my shot");
        assert_eq!(card_name(Path::new("/x/Screenshot .png")), "Screenshot ");
        assert_eq!(when(1_000, 1_000), "just now");
        assert_eq!(when(1_000 + 300, 1_000), "5 min ago");
        assert_eq!(when(1_000 + 7_200, 1_000), "2 h ago");
        assert_eq!(when(1_000 + 3 * 86_400, 1_000), "3 d ago");
    }

    #[test]
    fn the_digits_one_to_five_start_the_row_in_order() {
        let argv: Vec<&str> = (1..=5)
            .map(|digit| CHOOSER[chooser_for(digit).unwrap()].2[1])
            .collect();
        assert_eq!(argv, ["screen", "area", "record", "text", "pick"]);
        assert_eq!(chooser_for(0), None);
        assert_eq!(chooser_for(6), None);
    }
}
