//! The home page: over the home folder's own files, the ones used last as they look, and what may need you (the
//! Inbox, the disk, loose things to tidy). The shelf is GTK's recent files (`recents::items`) and what finishes
//! arriving in the Inbox while it is on screen; nothing is watched once it is not.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime};

use autark_common::theme::Palette;
use autark_common::{kit, motion};
use gtk::prelude::*;
use gtk::{gio, glib, graphene, gsk, pango};

use crate::entry::{self, Entry};
use crate::icons::{self, Art};
use crate::menus::Ctx;
use crate::nav::{self, Location};
use crate::window::{NEXT, Window, mark};
use crate::{drives, inbox, listing, page, recents, speak, tidy, tidy_report};

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// How many files stand on the shelf.
const SHELF: usize = 6;
/// The shelf, as drawn: how high it is, the floor its files stand on, where the first one starts, what is between
/// two, and the least a name under one is given.
const SHELF_HEIGHT: i32 = 246;
const FLOOR: i32 = 186;
const FIRST: i32 = 24;
const BETWEEN: i32 = 24;
const NAME: i32 = 96;
/// The room `icons::icon` keeps under a picture for its shadow.
const SHADOW: i32 = 3;
/// How many folders inside one loose folder the Tidy count looks through.
const LOOKED: usize = 5_000;

/// An arrival, in milliseconds: the others make room, the new one lands a bounce too high, and settles. With
/// Reduce motion it only fades in.
const ROOM: f64 = 180.0;
const LAND: f64 = 420.0;
const DONE: f64 = 700.0;
const FADE: f64 = 150.0;
const BOUNCE: f64 = 10.0;

const INBOX: &str =
    "M3.5 13L8 13L9.5 16L14.5 16L16 13L20.5 13M3.5 13L6 5L18 5L20.5 13L20.5 19L3.5 19Z";
const DRIVE: &str = "M5.5 6L18.5 6A2 2 0 0 1 20.5 8L20.5 16A2 2 0 0 1 18.5 18L5.5 18A2 2 0 0 1 3.5 16L3.5 8A2 2 0 0 1 \
                     5.5 6ZM3.5 13L20.5 13M16.5 15.6L16.51 15.6";
const TIDY: &str = "M5 7L19 7M5 12L15 12M5 17L11 17";

#[derive(Default)]
struct Part {
    header: RefCell<Option<Rc<Header>>>,
}

pub fn install(win: &Rc<Window>) {
    page::on_shown(win, show);
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// After each listing: the header goes over the home folder's own, and nowhere else. Not over a search, and not in
/// a window that picks a file.
fn show(win: &Window) {
    let at_home = win
        .folder()
        .is_some_and(|folder| folder == glib::home_dir());
    if win.mode.picks() || !at_home || !win.search.text().trim().is_empty() {
        return;
    }
    let part = win.part::<Part>();
    let made = part.header.borrow().clone();
    let header = made.unwrap_or_else(|| {
        let header = Header::new(win);
        part.header.replace(Some(header.clone()));
        header
    });
    // Coming on screen reads everything; one that is there already is told to read again.
    let there = header.root.is_mapped();
    page::header(win, Some(header.root.clone().upcast()));
    if there {
        header.fill();
        header.ask();
    }
}

/// What one file on the shelf was built from: where it is, when it was used and when it changed.
type Built = (PathBuf, i64, Option<SystemTime>);

/// A file on the shelf: its widget and where it rests.
struct Stood {
    path: PathBuf,
    item: gtk::Button,
    x: f64,
    top: f64,
    /// The picture's size: it grows from the middle of its foot.
    width: f64,
    height: f64,
}

/// A card under the shelf that says one thing.
struct Door {
    button: gtk::Button,
    note: gtk::Label,
}

struct Header {
    win: Weak<Window>,
    root: gtk::Box,
    frame: gtk::Overlay,
    shelf: gtk::Fixed,
    pill: gtk::Box,
    pill_name: gtk::Label,
    inbox: Door,
    free: gtk::Label,
    meter: gtk::ProgressBar,
    tidy: Door,
    stood: RefCell<Vec<Stood>>,
    /// What the shelf was built from, so that it is built again only for a change; `None` before the first time.
    built: RefCell<Option<Vec<Built>>>,
    /// Counts the reads for the shelf, so an old one never replaces a newer one.
    read: Cell<u64>,
    /// The name of what has just arrived, to be said when it is on the shelf.
    news: RefCell<Option<String>>,
    /// What arrived in the Inbox while the shelf was on screen, and when.
    arrived: RefCell<Vec<(PathBuf, i64)>>,
    /// Counts the reads of what may need you, so an old answer never replaces a newer one.
    asked: Cell<u64>,
    watch: RefCell<Option<Watch>>,
    drive: motion::Drive,
}

impl Header {
    fn new(win: &Window) -> Rc<Self> {
        let frame = kit::picture(SHELF_HEIGHT);
        frame.add_css_class("shelf");
        let shelf = gtk::Fixed::new();
        frame.add_overlay(&shelf);

        let title = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        title.append(&gtk::Label::new(Some("Recents")));
        title.append(&mark(NEXT, 16));
        let title = gtk::Button::builder()
            .child(&title)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(FIRST)
            .margin_top(18)
            .build();
        title.add_css_class("shelf-title");
        speak::name(&title, "Recents");
        let me = win.me.clone();
        title.connect_clicked(move |_| {
            if let Some(win) = me.upgrade() {
                nav::go(&win, Location::Recents, true);
            }
        });
        frame.add_overlay(&title);

        let pill = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        pill.add_css_class("shelf-pill");
        pill.set_halign(gtk::Align::Center);
        pill.set_valign(gtk::Align::Start);
        pill.set_margin_top(18);
        pill.set_visible(false);
        pill.append(&kit::tile(16, |p| &p.sys_orange, INBOX));
        let pill_name = line("", "shelf-pill-name");
        pill_name.set_max_width_chars(24);
        pill.append(&pill_name);
        frame.add_overlay(&pill);

        let inbox = door(|p| &p.sys_orange, INBOX, "Inbox");
        let me = win.me.clone();
        inbox.button.connect_clicked(move |_| {
            if let (Some(win), Some(folder)) = (me.upgrade(), inbox::folder()) {
                nav::go(&win, Location::Folder(folder), true);
            }
        });
        let tidy = door(|p| &p.sys_teal, TIDY, "Tidy Home…");
        tidy.button.set_action_name(Some("win.tidy-report"));
        // Their places are kept until there is something to say in them.
        inbox.button.set_child_visible(false);
        tidy.button.set_child_visible(false);

        let disk = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        disk.add_css_class("door");
        disk.append(&kit::tile(32, |p| &p.sys_gray, DRIVE));
        let words = gtk::Box::new(gtk::Orientation::Vertical, 8);
        words.set_hexpand(true);
        words.set_valign(gtk::Align::Center);
        let first = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let name = line(&drives::system_name(), "door-name");
        name.set_hexpand(true);
        first.append(&name);
        let free = line("", "door-note");
        first.append(&free);
        words.append(&first);
        let meter = gtk::ProgressBar::new();
        meter.add_css_class("meter");
        speak::name(&meter, "Disk used");
        words.append(&meter);
        disk.append(&words);

        let doors = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        doors.set_homogeneous(true);
        doors.append(&inbox.button);
        doors.append(&disk);
        doors.append(&tidy.button);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 16);
        root.add_css_class("home-header");
        root.set_margin_start(20);
        root.set_margin_end(20);
        root.set_margin_top(20);
        root.append(&frame);
        root.append(&doors);

        let this = Rc::new(Self {
            win: win.me.clone(),
            root,
            frame,
            shelf,
            pill,
            pill_name,
            inbox,
            free,
            meter,
            tidy,
            stood: RefCell::default(),
            built: RefCell::default(),
            read: Cell::new(0),
            news: RefCell::default(),
            arrived: RefCell::default(),
            asked: Cell::new(0),
            watch: RefCell::default(),
            drive: motion::Drive::default(),
        });
        // The picture under the files says how wide the shelf is.
        if let Some(wall) = this.frame.child().and_downcast::<gtk::DrawingArea>() {
            let me = Rc::downgrade(&this);
            wall.connect_resize(move |_, _, _| {
                let me = me.clone();
                // Not while the window is being laid out.
                glib::idle_add_local_once(move || {
                    if let Some(this) = me.upgrade() {
                        this.fit();
                    }
                });
            });
        }
        let me = Rc::downgrade(&this);
        this.root.connect_map(move |_| {
            if let Some(this) = me.upgrade() {
                this.watch.replace(Some(Watch::new(&this)));
                this.fill();
                this.ask();
                // Thumbnails asked for before it was on screen are waiting to be looked at again.
                let win = this.win.clone();
                glib::idle_add_local_once(move || {
                    if let Some(win) = win.upgrade() {
                        win.app.thumbnails.nudge();
                    }
                });
            }
        });
        let me = Rc::downgrade(&this);
        this.root.connect_unmap(move |_| {
            if let Some(this) = me.upgrade() {
                this.watch.take();
                this.rest();
            }
        });
        this
    }

    /// Reads the newest files, off the main thread, and puts them on the shelf.
    fn fill(self: &Rc<Self>) {
        let read = self.read.get() + 1;
        self.read.set(read);
        // GTK's list is in memory; the files themselves are on the disk.
        let used = recents::used();
        let arrived = self.arrived.borrow().clone();
        let me = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(found) = gio::spawn_blocking(move || files(used, arrived)).await else {
                return;
            };
            // Gone off screen meanwhile: it is read again when it comes back.
            if let Some(this) = me.upgrade()
                && this.read.get() == read
                && this.root.is_mapped()
            {
                this.stand(&found);
            }
        });
    }

    /// Stands `files` on the shelf. A new first one arrives moving.
    fn stand(self: &Rc<Self>, files: &[(Entry, i64)]) {
        let Some(win) = self.win.upgrade() else {
            return;
        };
        let name = self.news.take();
        let built: Vec<_> = files
            .iter()
            .map(|(entry, at)| (entry.path.clone(), *at, entry.modified))
            .collect();
        if self.built.borrow().as_ref() == Some(&built) {
            return;
        }
        let was_first = self
            .built
            .replace(Some(built))
            .and_then(|built| built.into_iter().next())
            .map(|(path, ..)| path);
        self.rest();
        let from: HashMap<PathBuf, f64> = self
            .stood
            .take()
            .into_iter()
            .map(|stood| {
                self.shelf.remove(&stood.item);
                (stood.path, stood.x)
            })
            .collect();

        let boxes: Vec<(i32, i32)> = files
            .iter()
            .map(|(entry, _)| box_of(icons::art_of(entry)))
            .collect();
        let places = places(boxes.iter().map(|(width, _)| *width));
        let stood: Vec<Stood> = files
            .iter()
            .zip(boxes)
            .zip(places)
            .map(|(((entry, at), (width, height)), x)| {
                let item = item(&win, entry, *at, width, height);
                let stood = Stood {
                    path: entry.path.clone(),
                    item,
                    x: f64::from(x),
                    top: f64::from(FLOOR - height),
                    width: f64::from(width),
                    height: f64::from(height),
                };
                self.shelf.put(&stood.item, 0.0, 0.0);
                place(&self.shelf, &stood, Pose::REST);
                stood
            })
            .collect();
        self.frame.set_visible(!stood.is_empty());
        let first = stood.first().map(|stood| stood.path.clone());
        self.stood.replace(stood);
        self.fit();
        let news = was_first.is_some() || name.is_some();
        if news && first != was_first && self.shelf.is_mapped() {
            self.arrive(&from, name.as_deref());
        }
    }

    /// Keeps off the shelf the files it is too narrow for, so that none is cut in half and the keyboard reaches none
    /// that cannot be seen.
    fn fit(&self) {
        let width = self.frame.width();
        for stood in self.stood.borrow().iter() {
            let ends = stood.x + stood.width.max(f64::from(NAME));
            stood
                .item
                .set_child_visible(width == 0 || ends <= f64::from(width));
        }
    }

    /// Something finished arriving in the Inbox.
    fn take_in(self: &Rc<Self>, path: PathBuf) {
        // An empty file is a place a download keeps while it is still coming.
        let Some(entry) = Entry::read(&path).filter(|entry| !entry.is_dir && entry.size > 0) else {
            return;
        };
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64);
        {
            let mut arrived = self.arrived.borrow_mut();
            arrived.retain(|(other, _)| *other != path);
            arrived.push((path, now));
            let older = arrived.len().saturating_sub(SHELF);
            arrived.drain(..older);
        }
        self.news.replace(Some(entry.display_name()));
        self.fill();
        self.ask();
    }

    /// Plays the arrival of the first file, the others coming from where they stood (`from`).
    fn arrive(self: &Rc<Self>, from: &HashMap<PathBuf, f64>, from_inbox: Option<&str>) {
        let moves = motion::enabled();
        if let Some(name) = from_inbox.filter(|_| moves) {
            self.pill_name.set_label(name);
            self.pill.set_visible(true);
        }
        let me = Rc::downgrade(self);
        let from = from.clone();
        let began = Cell::new(None);
        let step = move |ms: f64| {
            let Some(this) = me.upgrade() else {
                return false;
            };
            if ms >= if moves { DONE } else { FADE } {
                this.rest_items();
                return false;
            }
            for (index, stood) in this.stood.borrow().iter().enumerate() {
                let was = from.get(&stood.path);
                let fresh = index == 0 && was.is_none();
                let from = was.map_or(0.0, |was| was - stood.x);
                place(&this.shelf, stood, pose(moves, ms, fresh, from));
            }
            true
        };
        step(0.0);
        self.drive.start(&self.shelf, move |now| {
            let first = began.get().unwrap_or(now);
            began.set(Some(first));
            step((now - first) as f64 / 1e3)
        });
    }

    /// Everything in its place, nothing moving.
    fn rest(&self) {
        self.drive.stop();
        self.rest_items();
    }

    fn rest_items(&self) {
        self.pill.set_visible(false);
        for stood in self.stood.borrow().iter() {
            place(&self.shelf, stood, Pose::REST);
        }
    }

    /// Reads what may need you, off the main thread.
    fn ask(self: &Rc<Self>) {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        let (home, folder) = (glib::home_dir(), inbox::folder());
        let me = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(needs) = gio::spawn_blocking(move || needs(&home, folder.as_deref())).await
            else {
                return;
            };
            if let Some(this) = me.upgrade()
                && this.asked.get() == asked
            {
                this.tell(&needs);
            }
        });
    }

    fn tell(&self, needs: &Needs) {
        if let Some(items) = needs.inbox {
            let words = inbox_words(items, inbox::badge().as_deref());
            say(&self.inbox, "Inbox", &words);
        }
        self.inbox.button.set_child_visible(needs.inbox.is_some());
        if let Some((free, total)) = needs.space {
            self.free
                .set_label(&format!("{} available", entry::size(free)));
            let used = total.saturating_sub(free) as f64 / total.max(1) as f64;
            self.meter.set_fraction(used);
        }
        if let Some(shown) = needs.loose {
            say(&self.tidy, "Tidy Home…", &things(shown));
        }
        self.tidy.button.set_child_visible(needs.loose.is_some());
    }
}

/// What is watched while the shelf is on screen: the Inbox for what arrives, and what apps say was used.
struct Watch {
    downloads: Option<gio::FileMonitor>,
    recents: gtk::RecentManager,
    used: Option<glib::SignalHandlerId>,
}

impl Watch {
    fn new(header: &Rc<Header>) -> Self {
        let downloads = inbox::folder().and_then(|folder| {
            gio::File::for_path(folder)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
                .ok()
        });
        if let Some(monitor) = &downloads {
            let me = Rc::downgrade(header);
            let made = RefCell::new(HashSet::new());
            monitor.connect_changed(move |_, file, other, event| {
                let Some(path) = file.path() else { return };
                let other = other.and_then(FileExt::path);
                let arrived = arrival(&mut made.borrow_mut(), event, path, other);
                if let (Some(path), Some(this)) = (arrived, me.upgrade()) {
                    this.take_in(path);
                }
            });
        }
        let recents = gtk::RecentManager::default();
        let me = Rc::downgrade(header);
        let used = recents.connect_changed(move |_| {
            if let Some(this) = me.upgrade() {
                this.fill();
            }
        });
        Self {
            downloads,
            recents,
            used: Some(used),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(monitor) = &self.downloads {
            monitor.cancel();
        }
        if let Some(used) = self.used.take() {
            self.recents.disconnect(used);
        }
    }
}

/// Which file a change in the Inbox brought, if it brought a whole one: one moved or renamed in, or one made there
/// once it has been written. `made` keeps the ones still being written.
fn arrival(
    made: &mut HashSet<PathBuf>,
    event: gio::FileMonitorEvent,
    file: PathBuf,
    other: Option<PathBuf>,
) -> Option<PathBuf> {
    use gio::FileMonitorEvent as Event;
    let arrived = match event {
        Event::Created => {
            made.insert(file);
            None
        }
        Event::ChangesDoneHint => made.remove(&file).then_some(file),
        Event::MovedIn => Some(file),
        Event::Renamed => {
            made.remove(&file);
            other
        }
        Event::Deleted | Event::MovedOut => {
            made.remove(&file);
            None
        }
        _ => None,
    }?;
    let name = arrived.file_name()?.to_string_lossy();
    let unfinished = name.starts_with('.')
        || [".part", ".crdownload", ".download", ".partial", ".tmp"]
            .iter()
            .any(|end| name.ends_with(end));
    (!unfinished).then_some(arrived)
}

/// What the shelf shows: what apps say was used, and what arrived in the Inbox. Reads the disk: not for the main
/// thread.
fn files(used: Vec<(PathBuf, i64)>, arrived: Vec<(PathBuf, i64)>) -> Vec<(Entry, i64)> {
    let arrived = arrived
        .into_iter()
        .filter_map(|(path, at)| Some((Entry::read(&path)?, at)));
    // No more of GTK's list is read than the shelf can hold.
    let used = recents::newest(used, SHELF);
    newest(used.into_iter().chain(arrived).collect())
}

/// The newest of `files`, each once, as many as the shelf holds.
fn newest(mut files: Vec<(Entry, i64)>) -> Vec<(Entry, i64)> {
    files.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
    let mut seen = HashSet::new();
    files.retain(|(entry, _)| seen.insert(entry.path.clone()));
    files.truncate(SHELF);
    files
}

/// The box a file of this kind is drawn in on the shelf: a picture wide, a page upright.
fn box_of(art: Art) -> (i32, i32) {
    match art {
        Art::Picture => (190, 126),
        Art::Video => (184, 102),
        Art::Slides => (184, 104),
        Art::Report => (95, 126),
        Art::Table => (86, 114),
        Art::Code => (79, 104),
        Art::Audio => (100, 72),
        Art::Notes | Art::Zip | Art::Blank => (89, 118),
    }
}

/// Where each box of these widths starts, from the shelf's left.
fn places(widths: impl Iterator<Item = i32>) -> Vec<i32> {
    widths
        .scan(FIRST, |next, width| {
            let at = *next;
            *next += width + BETWEEN;
            Some(at)
        })
        .collect()
}

/// How a file on the shelf is drawn at one moment: off its place by `dx`, lifted, smaller, fainter.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Pose {
    dx: f64,
    lift: f64,
    scale: f64,
    opacity: f64,
}

impl Pose {
    const REST: Self = Self {
        dx: 0.0,
        lift: 0.0,
        scale: 1.0,
        opacity: 1.0,
    };
}

/// A file `ms` into an arrival: the `fresh` one that was not there, or one that stood `from` off its new place.
/// Without `moves` (Reduce motion) the fresh one fades in and the rest are in their places.
fn pose(moves: bool, ms: f64, fresh: bool, from: f64) -> Pose {
    let part = |since: f64, long: f64| motion::ease((since / long).clamp(0.0, 1.0));
    if !moves {
        let opacity = if fresh { (ms / FADE).min(1.0) } else { 1.0 };
        return Pose {
            opacity,
            ..Pose::REST
        };
    }
    if !fresh {
        return Pose {
            dx: from * (1.0 - part(ms, ROOM)),
            ..Pose::REST
        };
    }
    if ms < ROOM {
        Pose {
            scale: 0.5,
            opacity: 0.6 * part(ms, ROOM),
            ..Pose::REST
        }
    } else if ms < LAND {
        let done = part(ms - ROOM, LAND - ROOM);
        Pose {
            dx: 0.0,
            lift: BOUNCE * done,
            scale: 0.5 + 0.5 * done,
            opacity: 0.6 + 0.4 * done,
        }
    } else {
        Pose {
            lift: BOUNCE * (1.0 - part(ms - LAND, DONE - LAND)),
            ..Pose::REST
        }
    }
}

fn place(shelf: &gtk::Fixed, stood: &Stood, pose: Pose) {
    // Smaller, it keeps the middle of the picture's foot where it was.
    let x = stood.x + pose.dx + stood.width / 2.0 * (1.0 - pose.scale);
    let y = stood.top - pose.lift + stood.height * (1.0 - pose.scale);
    let transform = gsk::Transform::new()
        .translate(&graphene::Point::new(x as f32, y as f32))
        .scale(pose.scale as f32, pose.scale as f32);
    shelf.set_child_transform(&stood.item, Some(&transform));
    stood.item.set_opacity(pose.opacity);
}

/// One file standing on the shelf: as it looks, its name, when it was used.
fn item(win: &Window, entry: &Entry, at: i64, width: i32, height: i32) -> gtk::Button {
    let art = icons::icon(entry, width, height + SHADOW, &win.app.thumbnails);
    art.set_halign(gtk::Align::Start);
    art.set_margin_bottom(10 - SHADOW);
    art.add_css_class("shelf-art");
    let name = line(&entry.display_name(), "shelf-name");
    name.set_ellipsize(pango::EllipsizeMode::Middle);
    // The name takes the width of its file, not the other way round.
    name.set_max_width_chars(1);
    name.set_hexpand(true);
    let when = u64::try_from(at)
        .ok()
        .filter(|at| *at > 0)
        .map(|at| entry::date(Some(SystemTime::UNIX_EPOCH + Duration::from_secs(at))))
        .unwrap_or_default();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&art);
    column.append(&name);
    column.append(&line(&when, "shelf-when"));
    let item = gtk::Button::builder().child(&column).build();
    item.add_css_class("shelf-item");
    item.set_size_request(width.max(NAME), -1);
    speak::name(&item, &format!("{}, {when}", entry.display_name()));
    let (me, entry) = (win.me.clone(), entry.clone());
    item.connect_clicked(move |_| {
        if let Some(win) = me.upgrade() {
            open(&win, &entry);
        }
    });
    item
}

/// Opens a file from the shelf with its app.
fn open(win: &Window, entry: &Entry) {
    let context = WidgetExt::display(&win.window).app_launch_context();
    let uri = gio::File::for_path(&entry.path).uri();
    if autark_common::launch::handler_for_uri(&uri).is_some() {
        autark_common::launch::open_uri_later("files", &uri, &context);
    } else {
        listing::say(win, &format!("No app opens “{}”", entry.name), None);
    }
}

/// One line of words, cut short when there is no room.
fn line(words: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(words));
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_ellipsize(pango::EllipsizeMode::End);
    label
}

/// A card that leads somewhere: its sign, its name, what it says, and that it opens.
fn door(colour: fn(&Palette) -> &str, glyph: &'static str, name: &str) -> Door {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(&kit::tile(32, colour, glyph));
    let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
    words.set_hexpand(true);
    words.set_valign(gtk::Align::Center);
    words.append(&line(name, "door-name"));
    let note = line("", "door-note");
    words.append(&note);
    row.append(&words);
    row.append(&mark(NEXT, 16));
    let button = gtk::Button::builder().child(&row).build();
    button.add_css_class("door");
    speak::name(&button, name);
    Door { button, note }
}

fn say(door: &Door, name: &str, words: &str) {
    door.note.set_label(words);
    speak::name(&door.button, &format!("{name}, {words}"));
}

/// What may need you, as read off the main thread.
#[derive(Debug, Default)]
struct Needs {
    /// How many items the Inbox lists, where there is one.
    inbox: Option<usize>,
    /// The disk home is on: free and total bytes.
    space: Option<(u64, u64)>,
    /// How many things home shows, when some of them could move.
    loose: Option<usize>,
}

/// Blocks: run it on a worker.
fn needs(home: &Path, folder: Option<&Path>) -> Needs {
    let listed = |folder| {
        tidy::list(folder, false)
            .ok()
            .map(|(entries, _)| entries.iter().filter(|entry| !entry.hidden).count())
    };
    let report = tidy_report::report(home, LOOKED);
    Needs {
        inbox: folder.and_then(listed),
        space: kit::disk_space(home),
        loose: (!report.suggestions.is_empty()).then_some(report.shown),
    }
}

/// "23 items · 7 older than a week".
fn inbox_words(items: usize, older: Option<&str>) -> String {
    let items = match items {
        1 => "1 item".to_owned(),
        n => format!("{n} items"),
    };
    match older {
        Some(older) => format!("{items} · {older} older than a week"),
        None => items,
    }
}

fn things(shown: usize) -> String {
    match shown {
        1 => "Home shows 1 thing".to_owned(),
        n => format!("Home shows {n} things"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::App;

    fn file(name: &str) -> Entry {
        let dir = std::env::temp_dir().join(format!("autark-home-{}-files", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), "x").unwrap();
        Entry::read(&dir.join(name)).unwrap()
    }

    #[test]
    fn the_shelf_has_the_newest_files_once_each() {
        let files = [
            ("a", 10),
            ("b", 80),
            ("c", 30),
            ("b", 5),
            ("d", 40),
            ("e", 50),
        ]
        .into_iter()
        .chain([("f", 60), ("g", 70)])
        .map(|(name, at)| (file(name), at))
        .collect();
        let shelf = newest(files);
        let names: Vec<&str> = shelf.iter().map(|(entry, _)| entry.name.as_str()).collect();
        assert_eq!(names, ["b", "g", "f", "e", "d", "c"]);
    }

    #[test]
    fn files_stand_where_they_are_drawn() {
        let widths = [
            Art::Picture,
            Art::Report,
            Art::Table,
            Art::Code,
            Art::Notes,
            Art::Video,
        ]
        .map(|art| box_of(art).0);
        // The design's six, from the shelf's left edge.
        assert_eq!(places(widths.into_iter()), [24, 238, 357, 467, 570, 683]);
    }

    #[test]
    fn a_download_arrives_once_it_is_whole() {
        use gio::FileMonitorEvent as Event;
        let mut made = HashSet::new();
        let mut at = |event, file: &str, other: Option<&str>| {
            arrival(&mut made, event, file.into(), other.map(PathBuf::from))
                .map(|path| path.to_string_lossy().into_owned())
        };
        // Written where it lands.
        assert_eq!(at(Event::Created, "/in/a.zip", None), None);
        assert_eq!(at(Event::Changed, "/in/a.zip", None), None);
        assert_eq!(
            at(Event::ChangesDoneHint, "/in/a.zip", None).as_deref(),
            Some("/in/a.zip")
        );
        // Written again later: not an arrival.
        assert_eq!(at(Event::ChangesDoneHint, "/in/a.zip", None), None);
        // As a browser does it: a part file, then its name.
        assert_eq!(at(Event::Created, "/in/b.iso.part", None), None);
        assert_eq!(at(Event::ChangesDoneHint, "/in/b.iso.part", None), None);
        assert_eq!(
            at(Event::Renamed, "/in/b.iso.part", Some("/in/b.iso")).as_deref(),
            Some("/in/b.iso")
        );
        assert_eq!(
            at(Event::MovedIn, "/in/c.pdf", None).as_deref(),
            Some("/in/c.pdf")
        );
        assert_eq!(at(Event::MovedIn, "/in/.c.pdf.swp", None), None);
        assert_eq!(at(Event::MovedIn, "/in/d.crdownload", None), None);
    }

    #[test]
    fn an_arrival_makes_room_lands_high_and_settles() {
        let new = |ms| pose(true, ms, true, 0.0);
        assert_eq!(new(0.0).opacity, 0.0);
        assert_eq!(
            (new(ROOM).scale, new(ROOM).opacity, new(ROOM).lift),
            (0.5, 0.6, 0.0)
        );
        assert_eq!((new(LAND).scale, new(LAND).lift), (1.0, BOUNCE));
        assert_eq!(new(DONE), Pose::REST);
        // The others start where they stood and are in their places once there is room.
        assert_eq!(pose(true, 0.0, false, -214.0).dx, -214.0);
        assert_eq!(pose(true, ROOM, false, -214.0), Pose::REST);
    }

    #[test]
    fn with_reduce_motion_the_new_file_only_fades_in() {
        for ms in [0.0, 60.0, FADE] {
            let new = pose(false, ms, true, 0.0);
            assert_eq!((new.dx, new.lift, new.scale), (0.0, 0.0, 1.0), "{ms}");
            assert_eq!(pose(false, ms, false, -214.0), Pose::REST, "{ms}");
        }
        assert_eq!(pose(false, 0.0, true, 0.0).opacity, 0.0);
        assert_eq!(pose(false, FADE, true, 0.0), Pose::REST);
    }

    #[test]
    fn the_cards_say_what_is_there() {
        assert_eq!(inbox_words(23, Some("7")), "23 items · 7 older than a week");
        assert_eq!(inbox_words(1, None), "1 item");
        assert_eq!(things(19), "Home shows 19 things");
        assert_eq!(things(1), "Home shows 1 thing");
    }

    #[test]
    fn counting_what_may_need_you_never_opens_a_file_to_tidy() {
        let home = std::env::temp_dir().join(format!("autark-home-{}-tidy", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        // Opening a FIFO that nothing writes to never returns.
        for name in ["notes-from-the-field.txt", "holiday-photo.jpg"] {
            let made = std::process::Command::new("mkfifo")
                .arg(home.join(name))
                .status()
                .unwrap();
            assert!(made.success());
        }
        std::fs::write(home.join("lease.pdf"), "x").unwrap();
        let (send, answer) = std::sync::mpsc::channel();
        let at = home.clone();
        std::thread::spawn(move || send.send(needs(&at, None)));
        let needs = answer
            .recv_timeout(Duration::from_secs(10))
            .expect("it opened a file");
        assert_eq!(needs.loose, Some(3));
        assert_eq!(needs.inbox, None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_window_that_picks_has_no_home_page() {
        assert!(
            crate::features::PICK
                .iter()
                .all(|feature| feature.name != "home")
        );
        assert!(
            crate::features::ALL
                .iter()
                .any(|feature| feature.name == "home")
        );
    }

    /// Spins until `done`, for five seconds at most.
    fn until(done: impl Fn() -> bool) -> bool {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(5);
        while !done() && Instant::now() < end {
            context.iteration(false);
        }
        done()
    }

    fn home_window() -> (Rc<Window>, PathBuf) {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        std::fs::create_dir_all(home.join("Downloads")).unwrap();
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.HomeTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(home.clone()));
        win.window.present();
        (win, home)
    }

    fn header(win: &Window) -> Option<Rc<Header>> {
        win.part::<Part>().header.borrow().clone()
    }

    fn on_screen(win: &Window) -> bool {
        header(win).is_some_and(|header| header.root.is_mapped())
    }

    fn watching(win: &Window) -> bool {
        header(win).is_some_and(|header| header.watch.borrow().is_some())
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_header_is_over_home_alone_and_watches_only_while_on_screen() {
        let (win, home) = home_window();
        assert!(until(|| on_screen(&win) && watching(&win)));
        nav::go(&win, Location::Folder(home.join("Documents")), true);
        assert!(until(|| !on_screen(&win) && !watching(&win)));
        nav::go(&win, Location::Folder(home.clone()), true);
        assert!(until(|| on_screen(&win) && watching(&win)));
        win.search.set_text("lease");
        assert!(until(|| !on_screen(&win) && !watching(&win)));
        win.search.set_text("");
        assert!(until(|| on_screen(&win) && watching(&win)));
        win.window.set_visible(false);
        assert!(until(|| !watching(&win)), "watched with the window hidden");
        win.window.present();
        assert!(until(|| watching(&win)));
        win.window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_finished_download_stands_first_and_hiding_the_window_ends_its_motion() {
        // The sandbox's own recent files are stamped at clock times of today: before those times they are in the
        // future, and would stand ahead of anything that arrives now.
        assert!(glib::user_data_dir().starts_with("/tmp"));
        gtk::init().expect("a display");
        gtk::RecentManager::default().purge_items().unwrap();
        let (win, home) = home_window();
        assert!(until(|| watching(&win)));
        let downloads = home.join("Downloads");
        let download = |name: &str| {
            let part = downloads.join(format!("{name}.part"));
            std::fs::write(&part, "all of it").unwrap();
            std::fs::rename(part, downloads.join(name)).unwrap();
        };
        let first = |win: &Window| {
            header(win).and_then(|header| {
                let stood = header.stood.borrow();
                Some(stood.first()?.path.clone())
            })
        };
        download("older.txt");
        assert!(until(|| first(&win) == Some(downloads.join("older.txt"))));
        // A second later, so that it is the newer of the two.
        std::thread::sleep(Duration::from_millis(1100));
        download("newer.txt");
        assert!(until(|| first(&win) == Some(downloads.join("newer.txt"))));
        win.window.set_visible(false);
        let header = header(&win).unwrap();
        assert!(!header.pill.get_visible());
        assert!(
            header
                .stood
                .borrow()
                .iter()
                .all(|stood| stood.item.opacity() == 1.0)
        );
        win.window.close();
    }

    /// B2: Delete on a shelf file trashed the folder picked in the grid under the header.
    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_views_keys_act_only_while_the_keyboard_is_on_the_files() {
        assert!(glib::user_data_dir().starts_with("/tmp"));
        gtk::init().expect("a display");
        gtk::RecentManager::default().purge_items().unwrap();
        let (win, home) = home_window();
        assert!(until(|| watching(&win)));
        let part = home.join("Downloads/shelf.txt.part");
        std::fs::write(&part, "all of it").unwrap();
        std::fs::rename(part, home.join("Downloads/shelf.txt")).unwrap();
        let header = header(&win).unwrap();
        assert!(until(|| !header.stood.borrow().is_empty()));
        let taxes = home.join("Taxes");
        std::fs::create_dir_all(&taxes).unwrap();
        assert!(until(|| {
            listing::select_paths(&win, std::slice::from_ref(&taxes));
            win.selected().len() == 1
        }));

        let shelf = header.stood.borrow()[0].item.clone();
        assert!(until(|| shelf.is_mapped() && shelf.grab_focus()));
        for key in [
            "Delete",
            "F2",
            "<Control>c",
            "<Control>x",
            "<Control>d",
            "<Shift>Delete",
        ] {
            assert!(!win.press_view_key(key), "{key} on a shelf file");
        }
        assert!(taxes.is_dir());

        // S1: Space presses the button that has the keyboard; on the files it is Quick Look.
        assert!(!win.press_view_key("space"), "Space on a shelf file");
        assert!(!crate::quicklook::is_open(&win));
        win.focus_view();
        assert!(
            win.press_view_key("space") && crate::quicklook::is_open(&win),
            "Space in the grid"
        );
        WidgetExt::activate_action(&win.window, "win.quick-look", None).unwrap();
        assert!(until(|| !crate::quicklook::is_open(&win)));
        win.focus_view();
        assert!(win.press_view_key("Delete"), "in the grid");
        assert!(until(|| !taxes.exists()));

        // A folder with nothing in it still takes a paste, gone to from one with files.
        let empty = home.join("Empty");
        std::fs::create_dir_all(&empty).unwrap();
        nav::go(&win, Location::Folder(empty), true);
        // Not before the rows of the folder before are gone: the keyboard is on them until then.
        let listed = Rc::new(Cell::new(false));
        let set = listed.clone();
        listing::when_listed(&win, move |_| set.set(true));
        assert!(until(|| listed.get()));
        let end = Instant::now() + Duration::from_millis(400);
        until(|| Instant::now() > end);
        assert!(win.press_view_key("<Control>v"), "in an empty folder");
        win.window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_narrow_shelf_stands_only_the_files_it_has_room_for() {
        let (win, home) = home_window();
        assert!(until(|| watching(&win)));
        let downloads = home.join("Downloads");
        for n in 0..SHELF {
            let part = downloads.join(format!("{n}.pdf.part"));
            std::fs::write(&part, "all of it").unwrap();
            std::fs::rename(part, downloads.join(format!("{n}.pdf"))).unwrap();
        }
        win.window.set_default_size(1200, 712);
        let header = header(&win).unwrap();
        let shown = || {
            header
                .stood
                .borrow()
                .iter()
                .filter(|stood| stood.item.is_child_visible())
                .count()
        };
        assert!(until(
            || header.stood.borrow().len() == SHELF && shown() == SHELF
        ));
        win.window.set_default_size(560, 712);
        assert!(
            until(|| shown() < SHELF),
            "all {SHELF} stand in a narrow window"
        );
        let edge = header.frame.width() as f64;
        assert!(
            header
                .stood
                .borrow()
                .iter()
                .all(|stood| !stood.item.is_child_visible() || stood.x + stood.width <= edge)
        );
        win.window.set_default_size(1200, 712);
        assert!(until(|| shown() == SHELF), "they don't come back");
        win.window.close();
    }
}
