//! What the window lists: reading the location into the store (which the views sort and select
//! from), watching it for changes, search results, the selection, and the status bar.
//!
//! A folder is read on a worker thread: its names first (cheap, and enough to sort and hide by), then the items
//! in batches of `BATCH`, so the first rows show at once and the rest are added after them in order. A change to
//! the folder is noted per name and applied to the rows it touches, read on a worker too, once the folder has been
//! still for `SETTLE` (or at most `MAX_WAIT` after the first change, so a folder that keeps changing still shows
//! it). Only many changes at once read the folder again whole. Nothing runs while nothing changes.
//!
//! The store keeps the location's own order: folders first by name, the Trash newest first, search best first.
//! A folder is shown in the order the list's header says (`views` keeps it); search and the Trash keep their own
//! unless a column is chosen there.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use autark_common::files;
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::entry::{self, Entry};
use crate::menus::Ctx;
use crate::nav::Location;
use crate::window::{Mode, Window};
use crate::{drives, inbox, page, recents, search, tidy, views};

/// What Undo in the status bar does.
pub type Undo = Rc<dyn Fn(&Window)>;
/// What runs once the rows are all in.
type Then = Box<dyn FnOnce(&Window)>;

/// How long a folder is read before shapes stand where its items will be.
const LOADING_AFTER: Duration = Duration::from_millis(200);
/// What the status bar says while a job runs that has no word of its own yet.
pub const WORKING: &str = "Working…";

/// How long a message stays in the status bar.
const MESSAGE: Duration = Duration::from_secs(6);
/// How many items a folder is read in at a time.
const BATCH: usize = 500;
/// How long a folder must be still before its changes show. A change to a row in sight costs a redraw, so a
/// folder written every few tenths of a second shows its changes once a `MAX_WAIT`, not at every write.
const SETTLE: Duration = Duration::from_millis(400);
/// The longest a change waits, however busy the folder.
const MAX_WAIT: Duration = Duration::from_secs(1);
/// More changed names than this at once, and the folder is read again whole.
const OVERFLOW: usize = 200;
/// How many times changes wait (`SETTLE` each) for a read or an earlier change to finish before the folder is
/// read again whole instead.
const MAX_DEFERRED: u32 = 25;

pub const ACTIONS: &[&str] = &["reload"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[("reload", &["F5"])];
pub const KEYS: &[(&str, &str)] = &[];

#[derive(Default)]
struct Part {
    message: RefCell<Option<glib::SourceId>>,
    undo: RefCell<Option<Undo>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    /// Changes waiting to be shown.
    pending: RefCell<Pending>,
    /// The names the folder shown leaves out (`tidy`), and its rule.
    left_out: RefCell<HashSet<OsString>>,
    rule: RefCell<Option<Arc<tidy::Rule>>>,
    /// Counts reads, so an old one's rows are dropped.
    generation: Cell<u64>,
    /// The read whose rows are all in: changes wait while a folder is still coming in.
    listed: Cell<u64>,
    /// What is to run once the rows are all in (`when_listed`), and the location it was asked for in.
    then: RefCell<Vec<(Location, Then)>>,
    /// Changes are being read and applied: the next ones wait, so two never overlap.
    settling: Cell<bool>,
    /// What the window was last arranged for.
    arranged: Cell<Option<Arrangement>>,
    /// The selection changed and the info pane and the counts are to catch up, once, when the main loop is free.
    selection_due: Cell<bool>,
    /// The read that has rows to show.
    filled: Cell<u64>,
    /// The folder is slow to read: shapes stand in for its items.
    loading: Cell<bool>,
    /// The folder shown could not be opened: its name and why.
    failed: RefCell<Option<(String, String)>>,
    /// What was listed last, and whether as a search: a page's header and body are that one's.
    last: RefCell<Option<(Location, bool)>>,
}

pub fn install(win: &Rc<Window>) {
    if debugging() {
        win.window.connect_map(|_| {
            if let Some(ms) = since_start() {
                eprintln!("files: window up {ms}");
            }
        });
    }
    let me = win.me.clone();
    win.selection.connect_selection_changed(move |_, _, _| {
        if let Some(this) = me.upgrade() {
            selection_changed(&this);
        }
    });
    // Items vanish from the selection when the folder changes under it.
    let me = win.me.clone();
    win.selection.connect_items_changed(move |_, _, _, _| {
        if let Some(this) = me.upgrade() {
            selection_changed(&this);
        }
    });
    let me = win.me.clone();
    win.undo.connect_clicked(move |_| {
        if let Some(this) = me.upgrade() {
            let undo = this.part::<Part>().undo.take();
            if let Some(undo) = undo {
                undo(&this);
            }
        }
    });
    if let Some(sorter) = win.list.sorter() {
        let me = win.me.clone();
        sorter.connect_changed(move |_, _| {
            if let Some(this) = me.upgrade() {
                chosen(&this);
            }
        });
    }
    win.add_action("reload", reload_keeping_selection);
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// The selection the views share: `store`, sorted by the list's header once a column is chosen.
pub fn selection(store: &gio::ListStore, _list: &gtk::ColumnView) -> gtk::MultiSelection {
    let sorted = gtk::SortListModel::new(Some(store.clone()), None::<gtk::Sorter>);
    gtk::MultiSelection::new(Some(sorted))
}

/// The status bar: the counts or a message with Undo beside it, and the icon size at the end.
pub fn status_bar() -> (gtk::CenterBox, gtk::Label, gtk::Button) {
    let status = gtk::Label::new(None);
    status.add_css_class("status");
    // A long message is cut short rather than widening the window, which would take the preview away; pointing at one
    // that is cut says all of it.
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.set_has_tooltip(true);
    status.connect_query_tooltip(|status, _, _, _, tooltip| {
        let cut = status.layout().is_ellipsized();
        if cut {
            tooltip.set_text(Some(&status.label()));
        }
        cut
    });
    let undo = gtk::Button::with_label("Undo");
    undo.add_css_class("undo");
    // As high as drawn, not as high as the bar it stands in.
    undo.set_valign(gtk::Align::Center);
    undo.set_visible(false);
    let status_bar = gtk::CenterBox::new();
    status_bar.add_css_class("status-bar");
    let says = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    says.append(&status);
    says.append(&undo);
    status_bar.set_start_widget(Some(&says));
    status_bar.set_end_widget(Some(&views::size_slider()));
    (status_bar, status, undo)
}

/// The folder whose changes the window follows, if the location has one.
fn watched(location: &Location) -> Option<PathBuf> {
    match location {
        Location::Folder(path) => Some(path.clone()),
        Location::Trash => Some(files::home_trash().join("files")),
        Location::Recents => None,
        Location::Past { folder, .. } => Some(folder.clone()),
        Location::Tidy | Location::Volume(_) => None,
    }
}

pub fn watch(win: &Window) {
    let dir = watched(&win.location.borrow());
    let monitor = dir.and_then(|dir| {
        gio::File::for_path(&dir)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .ok()
    });
    if let Some(monitor) = &monitor {
        let me = win.me.clone();
        monitor.connect_changed(move |_, file, other, event| {
            if let Some(this) = me.upgrade() {
                changed(&this, file, other, event);
            }
        });
    }
    if let Some(old) = win.part::<Part>().monitor.replace(monitor) {
        old.cancel();
    }
    // What was noted about the last folder is about that folder.
    win.part::<Part>().pending.take().stop();
}

/// What is to happen to one name once the folder settles.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Change {
    /// Read it again (made, written, moved in).
    Read,
    /// It went (deleted, moved out).
    Gone,
}

/// The changes noted since the rows last changed: each name once, its last event deciding.
#[derive(Default)]
struct Pending {
    changes: HashMap<PathBuf, Change>,
    /// The folder is to be read again whole.
    whole: bool,
    /// When the first of these was noted, for `MAX_WAIT`.
    first: Option<Instant>,
    timer: Option<glib::SourceId>,
    /// How many times these have waited for a read or a settle to finish.
    deferred: u32,
}

impl Pending {
    /// Notes `event` on `file` (and `other`, a rename's new name) in `dir`.
    fn note(
        &mut self,
        dir: &Path,
        event: gio::FileMonitorEvent,
        file: PathBuf,
        other: Option<PathBuf>,
    ) {
        use gio::FileMonitorEvent as E;
        // A rule changing (.hidden) or the folder itself going changes every row.
        let whole =
            |path: &Path| path == dir || path.file_name().is_some_and(|name| name == ".hidden");
        if whole(&file) || other.as_deref().is_some_and(whole) {
            self.whole = true;
        }
        match event {
            E::Created | E::Changed | E::ChangesDoneHint | E::AttributeChanged | E::MovedIn => {
                self.changes.insert(file, Change::Read);
            }
            E::Deleted | E::MovedOut => {
                self.changes.insert(file, Change::Gone);
            }
            E::Renamed | E::Moved => {
                self.changes.insert(file, Change::Gone);
                if let Some(other) = other {
                    self.changes.insert(other, Change::Read);
                }
            }
            _ => self.whole = true,
        }
        if self.changes.len() > OVERFLOW {
            self.whole = true;
        }
    }

    fn stop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

/// How long to wait from `now` for the folder to settle, when its first unshown change was at `first`.
fn wait(first: Instant, now: Instant) -> Duration {
    SETTLE.min((first + MAX_WAIT).saturating_duration_since(now))
}

fn changed(
    win: &Window,
    file: &gio::File,
    other: Option<&gio::File>,
    event: gio::FileMonitorEvent,
) {
    let (Some(dir), Some(path)) = (watched(&win.location.borrow()), file.path()) else {
        return;
    };
    let part = win.part::<Part>();
    let mut pending = part.pending.borrow_mut();
    pending.note(&dir, event, path, other.and_then(|other| other.path()));
    let now = Instant::now();
    let first = *pending.first.get_or_insert(now);
    drop(pending);
    arm(win, wait(first, now));
}

/// Shows the changes noted after `delay`, or later if the folder is still being read.
fn arm(win: &Window, delay: Duration) {
    let part = win.part::<Part>();
    part.pending.borrow_mut().stop();
    let me = win.me.clone();
    let timer = glib::timeout_add_local_once(delay, move || {
        let Some(this) = me.upgrade() else {
            return;
        };
        let part = this.part::<Part>();
        part.pending.borrow_mut().timer = None;
        // Replacing the row being renamed would take its name box away mid-word: hold until it closes.
        if crate::edit::renaming(&this) {
            arm(&this, SETTLE);
            return;
        }
        // A row noted now may be in a batch still to come, or be applied by the settle under way.
        if part.listed.get() != part.generation.get() || part.settling.get() {
            let mut pending = part.pending.borrow_mut();
            pending.deferred += 1;
            if pending.deferred <= MAX_DEFERRED {
                drop(pending);
                arm(&this, SETTLE);
                return;
            }
            // Waited long enough: read it all again instead.
            pending.whole = true;
        }
        let pending = part.pending.take();
        settle(&this, pending);
    });
    part.pending.borrow_mut().timer = Some(timer);
}

/// Shows what changed while the folder was busy.
fn settle(win: &Window, pending: Pending) {
    // A search keeps its results until it's run again.
    if !win.search.text().trim().is_empty() {
        return;
    }
    let location = win.location.borrow().clone();
    let one_by_one = match &location {
        // The Inbox shows only its old items when asked to; then it is read whole.
        Location::Folder(_) => !inbox::only_stale(win),
        Location::Past { .. } => true,
        // The Trash's rows come from its info files; the Inbox counts and filters all it holds.
        Location::Trash | Location::Recents | Location::Tidy | Location::Volume(_) => false,
    };
    if pending.whole || !one_by_one {
        debug("refresh whole");
        reload_keeping_selection(win);
        return;
    }
    let generation = win.part::<Part>().generation.get();
    let rule = win.part::<Part>().rule.borrow().clone();
    let changes: Vec<(PathBuf, Change)> = pending.changes.into_iter().collect();
    let me = win.me.clone();
    win.part::<Part>().settling.set(true);
    let settling = Settling(me.clone());
    glib::spawn_future_local(async move {
        let _settling = settling;
        let Ok(read) = gio::spawn_blocking(move || {
            changes
                .into_iter()
                .map(|(path, change)| {
                    let entry = (change == Change::Read)
                        .then(|| Entry::read(&path))
                        .flatten()
                        .map(|entry| marked(entry, rule.as_deref()));
                    (path, entry)
                })
                .collect::<Vec<_>>()
        })
        .await
        else {
            return;
        };
        if let Some(this) = me.upgrade()
            && this.part::<Part>().generation.get() == generation
        {
            let applying = Instant::now();
            let count = read.len();
            apply(&this, read);
            inbox::after_change(&this);
            debug(&format!(
                "refresh {count} ({} ms)",
                applying.elapsed().as_millis()
            ));
        }
    });
}

/// Puts each changed name's new entry in its row, takes the gone ones out and adds the new ones in order,
/// keeping the selection.
fn apply(win: &Window, read: Vec<(PathBuf, Option<Entry>)>) {
    let show_hidden = win.app.state.borrow().show_hidden;
    let part = win.part::<Part>();
    let rule = part.rule.borrow().clone();
    let keep: Vec<PathBuf> = win
        .selected()
        .into_iter()
        .map(|entry| entry.path)
        .filter(|path| read.iter().any(|(changed, _)| changed == path))
        .collect();
    let at: HashMap<&Path, u32> = read
        .iter()
        .filter_map(|(path, _)| Some((path.as_path(), find(&win.store, path)?)))
        .collect();
    // Rows that are there, last first so the positions before them hold.
    let mut there: Vec<(u32, Option<Entry>)> = Vec::new();
    let mut new: Vec<Entry> = Vec::new();
    for (path, entry) in &read {
        let name = path.file_name().map(OsString::from).unwrap_or_default();
        let hidden = entry.as_ref().is_some_and(|entry| {
            !show_hidden && rule.as_ref().is_some_and(|rule| rule.hides(entry))
        });
        let mut left_out = part.left_out.borrow_mut();
        if hidden {
            left_out.insert(name);
        } else {
            left_out.remove(&name);
        }
        let entry = entry.clone().filter(|_| !hidden);
        match (at.get(path.as_path()), entry) {
            // A row that reads the same stays as it is: replacing it would redraw it and close a name box on it.
            (Some(&position), Some(entry))
                if with_entry(&win.store, position, |shown| same(shown, &entry)) == Some(true) => {}
            (Some(&position), entry) => there.push((position, entry)),
            (None, Some(entry)) => new.push(entry),
            (None, None) => {}
        }
    }
    there.sort_by_key(|(position, _)| std::cmp::Reverse(*position));
    for (position, entry) in there {
        match entry {
            Some(entry) => win.store.splice(position, 1, &[views::object(entry)]),
            None => win.store.remove(position),
        }
    }
    for entry in new {
        let position = place(&win.store, &entry);
        win.store.insert(position, &views::object(entry));
    }
    select(win, &keep, false, true);
    // A change to the folder is often the last message's own doing (a move to the Trash): it stays, with its Undo.
    let said = win.part::<Part>().message.borrow().is_some() && win.status.label() != WORKING;
    counts(win, said);
}

/// Whether two reads of a file would show the same.
fn same(a: &Entry, b: &Entry) -> bool {
    a.path == b.path
        && a.name == b.name
        && a.is_dir == b.is_dir
        && a.size == b.size
        && a.modified == b.modified
        && a.content_type == b.content_type
        && a.link == b.link
        && a.broken == b.broken
        && a.special == b.special
        && a.hidden == b.hidden
        && a.trashed.is_none()
        && b.trashed.is_none()
}

/// Where `entry` goes in a store in a folder's own order: folders first, then by name.
fn place(store: &gio::ListStore, entry: &Entry) -> u32 {
    first_from(store, entry.is_dir, &entry.name)
}

/// The first row in a store in a folder's own order that doesn't come before a row `is_dir` named `name`.
fn first_from(store: &gio::ListStore, is_dir: bool, name: &str) -> u32 {
    let (mut low, mut high) = (0, store.n_items());
    while low < high {
        let middle = low + (high - low) / 2;
        let before = with_entry(store, middle, |other| {
            order(other.is_dir, &other.name, is_dir, name).is_lt()
        })
        .unwrap_or(true);
        if before {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// The row showing `path`, in a store in a folder's own order: found by its name, not by reading every row.
fn find(store: &gio::ListStore, path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_string_lossy();
    [false, true].into_iter().find_map(|is_dir| {
        // Names `natural` holds equal (a1, a01) sit side by side.
        (first_from(store, is_dir, &name)..store.n_items())
            .map_while(|position| {
                with_entry(store, position, |other| {
                    order(other.is_dir, &other.name, is_dir, &name)
                        .is_eq()
                        .then(|| (other.path == path).then_some(position))
                })
                .flatten()
            })
            .flatten()
            .next()
    })
}

fn with_entry<T>(
    store: &gio::ListStore,
    position: u32,
    look: impl FnOnce(&Entry) -> T,
) -> Option<T> {
    let object = store.item(position)?;
    let boxed = object.downcast_ref::<glib::BoxedAnyObject>()?;
    Some(look(&boxed.borrow::<Entry>()))
}

/// A folder's own order: folders first, then by name.
fn order(a_dir: bool, a: &str, b_dir: bool, b: &str) -> std::cmp::Ordering {
    b_dir.cmp(&a_dir).then_with(|| entry::natural(a, b))
}

pub fn reload_keeping_selection(win: &Window) {
    let keep: Vec<PathBuf> = win.selected().into_iter().map(|entry| entry.path).collect();
    load(win, Some(keep));
}

pub fn reload(win: &Window) {
    load(win, None);
}

/// Lists the location. `keep`: this is the same place read again, so the rows are replaced at once when all are
/// read, and these stay selected; otherwise the first rows show as soon as they are read.
fn load(win: &Window, keep: Option<Vec<PathBuf>>) {
    let started = Instant::now();
    let query = win.search.text().trim().to_owned();
    let hidden = win.app.state.borrow().show_hidden;
    let location = win.location.borrow().clone();
    let part = win.part::<Part>();
    part.generation.set(part.generation.get() + 1);
    part.pending.take().stop();
    part.loading.set(false);
    part.failed.take();
    let here = (location.clone(), !query.is_empty());
    if part.last.replace(Some(here.clone())).as_ref() != Some(&here) {
        page::clear(win);
    }
    // What was to run once another place was listed won't: it was about that place's rows.
    part.then
        .borrow_mut()
        .retain(|(asked_in, _)| *asked_in == location);
    let named = move |entries: Vec<Entry>| -> Vec<Entry> {
        let lower = query.to_lowercase();
        entries
            .into_iter()
            .filter(|entry| entry.name.to_lowercase().contains(&lower))
            .collect()
    };
    // The past lists like the folder it was.
    let location = match location {
        Location::Past { folder, .. } => Location::Folder(folder),
        other => other,
    };
    part.left_out.borrow_mut().clear();
    let listed = Listed(win.me.clone(), part.generation.get());
    match location {
        Location::Trash => {
            let generation = part.generation.get();
            let me = win.me.clone();
            glib::spawn_future_local(async move {
                let Ok(entries) = gio::spawn_blocking(|| {
                    let mounts: Vec<PathBuf> = drives::mounted()
                        .into_iter()
                        .map(|drive| drive.path)
                        .collect();
                    files::trashed(&mounts)
                        .iter()
                        .filter_map(Entry::trashed)
                        .collect::<Vec<_>>()
                })
                .await
                else {
                    return;
                };
                let _listed = listed;
                if let Some(this) = current(&me, generation) {
                    fill(&this, named(entries));
                    select(&this, keep.as_deref().unwrap_or_default(), false, false);
                }
            });
        }
        Location::Recents => {
            let generation = part.generation.get();
            let me = win.me.clone();
            // GTK's list is taken here; its files are read on a worker.
            let files = recents::files(win);
            glib::spawn_future_local(async move {
                let entries = files.await;
                let _listed = listed;
                if let Some(this) = current(&me, generation) {
                    fill(&this, named(entries));
                    select(&this, keep.as_deref().unwrap_or_default(), false, false);
                }
            });
        }
        // Pages of their own: there is nothing to list.
        Location::Tidy | Location::Volume(_) => fill(win, Vec::new()),
        Location::Past { .. } => unreachable!("listed as its folder"),
        Location::Folder(folder) if !win.search.text().trim().is_empty() => {
            let text = win.search.text().trim().to_owned();
            search::start(win, &folder, &text, hidden)
        }
        Location::Folder(folder) => {
            // The Inbox's toggle counts and filters all it holds, so it's read whole.
            let whole = keep.is_some() || inbox::folder().as_deref() == Some(folder.as_path());
            read_folder(win, folder, hidden, keep, whole, started, listed);
        }
    }
}

/// Marks the settle under way done when dropped, however it ends.
struct Settling(std::rc::Weak<Window>);

impl Drop for Settling {
    fn drop(&mut self) {
        if let Some(win) = self.0.upgrade() {
            win.part::<Part>().settling.set(false);
        }
    }
}

/// Marks its read all in when dropped (however the read ends), unless another has started since.
struct Listed(std::rc::Weak<Window>, u64);

impl Drop for Listed {
    fn drop(&mut self) {
        let Some(win) = self.0.upgrade() else {
            return;
        };
        let part = win.part::<Part>();
        if part.generation.get() != self.1 {
            return;
        }
        part.listed.set(self.1);
        let then = part.then.take();
        let here = win.location.borrow().clone();
        for (asked_in, run) in then {
            if asked_in == here {
                run(&win);
            }
        }
        page::shown(&win);
    }
}

/// Counts what the window has listed: the same as before while it still shows that listing.
pub fn generation(win: &Window) -> u64 {
    win.part::<Part>().generation.get()
}

/// Rows that come in pieces: the list is theirs until this is dropped or the window lists something else.
pub struct Stream(Listed);

/// Empties the list for rows that come in pieces (`append`).
pub fn begin_stream(win: &Window) -> Stream {
    let part = win.part::<Part>();
    let generation = part.generation.get() + 1;
    part.generation.set(generation);
    part.pending.take().stop();
    part.failed.take();
    part.loading.set(false);
    arrange(win);
    fill(win, Vec::new());
    Stream(Listed(win.me.clone(), generation))
}

/// Adds `entries` after what `stream` has brought so far. `false`, and nothing added, once the window has moved on.
pub fn append(win: &Window, stream: &Stream, entries: Vec<Entry>) -> bool {
    if win.part::<Part>().generation.get() != stream.0.1 {
        return false;
    }
    add(win, entries);
    true
}

/// Puts `entries` at the end of the list.
fn add(win: &Window, entries: Vec<Entry>) {
    let objects: Vec<glib::BoxedAnyObject> = entries.into_iter().map(views::object).collect();
    win.store.splice(win.store.n_items(), 0, &objects);
    show_counts(win);
}

/// Runs `then` once what the window lists is all in: now, or when the read under way ends.
pub fn when_listed(win: &Window, then: impl FnOnce(&Window) + 'static) {
    let part = win.part::<Part>();
    if part.listed.get() == part.generation.get() {
        then(win);
    } else {
        let here = win.location.borrow().clone();
        part.then.borrow_mut().push((here, Box::new(then)));
    }
}

/// The window's own `generation` read, if the window is still there and hasn't moved on.
fn current(me: &std::rc::Weak<Window>, generation: u64) -> Option<Rc<Window>> {
    me.upgrade()
        .filter(|this| this.part::<Part>().generation.get() == generation)
}

/// A folder's names, in the order it lists them, and the names it leaves out.
struct Names {
    shown: Vec<PathBuf>,
    left_out: HashSet<OsString>,
    rule: Arc<tidy::Rule>,
}

/// Reads `dir`'s names (not the items: that is the slow part): folders first, by name, without the ones its rule
/// hides unless `show_hidden`. The name sorted by here must be the one `Entry::read` gives (`entry.name`, the file
/// name made UTF-8 with `to_string_lossy`): `find` and `place` look rows up by it in this order.
fn names(dir: &Path, show_hidden: bool) -> std::io::Result<Names> {
    let rule = tidy::Rule::of(dir);
    let mut shown: Vec<(bool, String, PathBuf)> = Vec::new();
    let mut left_out = HashSet::new();
    for item in std::fs::read_dir(dir)?.flatten() {
        let name = item.file_name();
        let path = item.path();
        let is_dir = item
            .file_type()
            .is_ok_and(|kind| kind.is_dir() || (kind.is_symlink() && path.is_dir()));
        if !show_hidden && rule.hides_name(&name, is_dir) {
            left_out.insert(name);
            continue;
        }
        shown.push((is_dir, name.to_string_lossy().into_owned(), path));
    }
    shown.sort_by(|a, b| order(a.0, &a.1, b.0, &b.1));
    Ok(Names {
        shown: shown.into_iter().map(|(_, _, path)| path).collect(),
        left_out,
        rule: Arc::new(rule),
    })
}

/// `paths` read, marked hidden as `rule` says (the views dim them); what can't be read is left out.
fn read(paths: &[PathBuf], rule: &tidy::Rule) -> Vec<Entry> {
    paths
        .iter()
        .filter_map(|path| Entry::read(path))
        .map(|entry| marked(entry, Some(rule)))
        .collect()
}

fn marked(mut entry: Entry, rule: Option<&tidy::Rule>) -> Entry {
    entry.hidden = rule.map_or(entry.hidden, |rule| rule.hides(&entry));
    entry
}

/// Reads `folder` on a worker: all at once (`whole`), or `BATCH` at a time, each shown as it comes.
fn read_folder(
    win: &Window,
    folder: PathBuf,
    show_hidden: bool,
    keep: Option<Vec<PathBuf>>,
    whole: bool,
    started: Instant,
    listed: Listed,
) {
    let generation = win.part::<Part>().generation.get();
    let me = win.me.clone();
    // The same place read again keeps its rows until the new ones are in.
    if keep.is_none() {
        let me = me.clone();
        glib::timeout_add_local_once(LOADING_AFTER, move || {
            if let Some(this) = current(&me, generation)
                && this.part::<Part>().filled.get() != generation
            {
                loading(&this);
            }
        });
    }
    glib::spawn_future_local(async move {
        let _listed = listed;
        let at = folder.clone();
        let Ok(found) = gio::spawn_blocking(move || {
            let begun = started.elapsed().as_millis();
            let reading = Instant::now();
            let found = names(&at, show_hidden);
            debug(&format!(
                "names began at {begun} ms, took {} ms",
                reading.elapsed().as_millis()
            ));
            found
        })
        .await
        else {
            return;
        };
        let Some(this) = current(&me, generation) else {
            return;
        };
        debug(&format!("names at {} ms", started.elapsed().as_millis()));
        let names = match found {
            Ok(names) => names,
            Err(err) => {
                let name = folder.file_name().map_or_else(
                    || entry::tilde(&folder),
                    |name| name.to_string_lossy().into_owned(),
                );
                // The system's own words, without its number for them.
                let why = err.to_string();
                let why = why
                    .split(" (os error")
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                this.part::<Part>().failed.replace(Some((name, why)));
                fill(&this, Vec::new());
                show_counts(&this);
                return;
            }
        };
        let part = this.part::<Part>();
        *part.left_out.borrow_mut() = names.left_out;
        *part.rule.borrow_mut() = Some(names.rule.clone());
        drop(part);
        drop(this);
        let total = names.shown.len();
        let size = if whole { total.max(1) } else { BATCH };
        let mut first = None;
        let mut batches = names.shown.chunks(size).map(<[PathBuf]>::to_vec);
        let mut batch = batches.next().unwrap_or_default();
        let mut count = 0;
        loop {
            let rule = names.rule.clone();
            let Ok(entries) = gio::spawn_blocking(move || read(&batch, &rule)).await else {
                return;
            };
            let Some(this) = current(&me, generation) else {
                return;
            };
            count += entries.len();
            if first.is_none() {
                first = Some((entries.len(), started.elapsed().as_millis()));
                fill(&this, entries);
                if let Some(keep) = &keep {
                    select(&this, keep, false, false);
                }
            } else {
                add(&this, entries);
            }
            match batches.next() {
                Some(next) => batch = next,
                None => break,
            }
        }
        if let Some((shown, at)) = first {
            debug(&format!(
                "listed {count} in {} ms (first {shown} at {at} ms)",
                started.elapsed().as_millis()
            ));
        }
    });
}

/// Says the folder is still coming, with shapes where its items will be.
fn loading(win: &Window) {
    let part = win.part::<Part>();
    part.loading.set(true);
    // The last folder's rows are not this one's.
    win.store.remove_all();
    win.empty.loading();
    if part.message.borrow().is_none() {
        show_counts(win);
    }
}

/// Shows `entries` in place of what the window lists.
pub fn fill(win: &Window, entries: Vec<Entry>) {
    let part = win.part::<Part>();
    part.filled.set(part.generation.get());
    if part.loading.replace(false) {
        win.empty.root.set_visible(false);
    }
    drop(part);
    let entries = inbox::on_fill(win, entries);
    arrange(win);
    let objects: Vec<glib::BoxedAnyObject> = entries.into_iter().map(views::object).collect();
    win.store.splice(0, win.store.n_items(), &objects);
    selection_changed(win);
}

/// What the window shows, for the order and the columns.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arrangement {
    /// A folder: by the list's header (`views` keeps the column chosen).
    Folder,
    /// The location's own order until a column is chosen there: search best first, Recents latest first,
    /// the Trash newest first (with its own columns).
    Own { trash: bool },
}

/// The arrangement for what the window shows now.
fn arrangement(win: &Window) -> Arrangement {
    let searching = !win.search.text().trim().is_empty();
    match &*win.location.borrow() {
        Location::Folder(_) | Location::Past { .. } if !searching => Arrangement::Folder,
        Location::Trash => Arrangement::Own { trash: true },
        _ => Arrangement::Own { trash: false },
    }
}

/// Sets the columns and the order for what the window shows, when that changes.
fn arrange(win: &Window) {
    let arrangement = arrangement(win);
    let part = win.part::<Part>();
    if part.arranged.get() == Some(arrangement) {
        return;
    }
    part.arranged.set(Some(arrangement));
    let trash = arrangement == Arrangement::Own { trash: true };
    for (id, shown) in [
        (views::DELETED, trash),
        (views::FROM, trash),
        (views::SIZE, !trash),
        (views::MODIFIED, !trash),
    ] {
        if let Some(column) = column(&win.list, id) {
            column.set_visible(shown);
        }
    }
    sort_with(win, arrangement == Arrangement::Folder && by_header(win));
}

/// Whether the header asks for an order other than a folder's own (folders first, by name, A to Z): the store is
/// already in that one, so a big folder isn't sorted again for nothing.
fn by_header(win: &Window) -> bool {
    let Some(sorter) = win.list.sorter().and_downcast::<gtk::ColumnViewSorter>() else {
        return false;
    };
    sorter.primary_sort_column().is_some_and(|column| {
        column.id().as_deref() != Some(views::NAME)
            || sorter.primary_sort_order() == gtk::SortType::Descending
    })
}

/// Sorts what the views show by the list's header, or leaves the store's order.
fn sort_with(win: &Window, header: bool) {
    if let Some(sorted) = win.selection.model().and_downcast::<gtk::SortListModel>() {
        sorted.set_sorter(if header { win.list.sorter() } else { None }.as_ref());
    }
}

/// The header's sort changed: a column was chosen (`views` saves it). In search or the Trash, choosing one
/// sorts by it until the window shows something else.
fn chosen(win: &Window) {
    match win.part::<Part>().arranged.get() {
        Some(Arrangement::Folder) => sort_with(win, by_header(win)),
        Some(Arrangement::Own { .. }) => sort_with(win, true),
        None => {}
    }
}

fn column(list: &gtk::ColumnView, id: &str) -> Option<gtk::ColumnViewColumn> {
    let columns = list.columns();
    (0..columns.n_items())
        .filter_map(|n| columns.item(n).and_downcast::<gtk::ColumnViewColumn>())
        .find(|column| column.id().as_deref() == Some(id))
}

/// Selects `paths`, scrolling the view shown to the first of them, once they are listed.
pub fn select_paths(win: &Window, paths: &[PathBuf]) {
    let paths = paths.to_vec();
    when_listed(win, move |win| select(win, &paths, true, false));
}

/// The positions, in order, of the rows whose paths are among `wanted`: each row looked up once in a set, so
/// thousands of rows and thousands of paths cost thousands of steps, not millions.
fn positions<'a>(rows: impl Iterator<Item = Option<&'a Path>>, wanted: &[PathBuf]) -> Vec<u32> {
    let wanted: HashSet<&Path> = wanted.iter().map(PathBuf::as_path).collect();
    rows.enumerate()
        .filter(|(_, path)| path.is_some_and(|path| wanted.contains(path)))
        .filter_map(|(position, _)| u32::try_from(position).ok())
        .collect()
}

/// Selects the rows showing `paths` in one change. `adding`: the rows selected now stay selected; otherwise only
/// these are.
fn select(win: &Window, paths: &[PathBuf], scroll: bool, adding: bool) {
    if paths.is_empty() {
        return;
    }
    let count = win.selection.n_items();
    let items: Vec<Option<glib::BoxedAnyObject>> = (0..count)
        .map(|position| win.selection.item(position).and_downcast())
        .collect();
    let borrowed: Vec<Option<std::cell::Ref<'_, Entry>>> = items
        .iter()
        .map(|item| item.as_ref().map(|boxed| boxed.borrow::<Entry>()))
        .collect();
    let found = positions(
        borrowed
            .iter()
            .map(|entry| entry.as_ref().map(|entry| entry.path.as_path())),
        paths,
    );
    drop(borrowed);
    let Some(&first) = found.first() else { return };
    let chosen = gtk::Bitset::new_empty();
    for &position in &found {
        chosen.add(position);
    }
    let mask = if adding {
        chosen.copy()
    } else {
        gtk::Bitset::new_range(0, count)
    };
    win.selection.set_selection(&chosen, &mask);
    if scroll {
        if win.views.visible_child_name().as_deref() == Some("list") {
            win.list
                .scroll_to(first, None, gtk::ListScrollFlags::FOCUS, None);
        } else {
            win.grid.scroll_to(first, gtk::ListScrollFlags::FOCUS, None);
        }
    }
}

/// The info pane and the counts follow the selection once the main loop is free, so a thousand changes in a row
/// (a paste selecting what it made, Select All) cost one update; a hidden pane isn't updated at all.
fn selection_changed(win: &Window) {
    let part = win.part::<Part>();
    if part.selection_due.replace(true) {
        return;
    }
    let me = win.me.clone();
    glib::idle_add_local_once(move || {
        let Some(this) = me.upgrade() else { return };
        this.part::<Part>().selection_due.set(false);
        if this.info.shown() {
            this.info.show(&this.selected());
        }
        if this.part::<Part>().message.borrow().is_none() {
            show_counts(&this);
        }
    });
}

/// What is listed, as far as the status bar speaks of it.
#[derive(Default)]
struct Counts {
    searching: bool,
    stopped_early: bool,
    trash: bool,
    /// The folder would not open: there is nothing to count.
    failed: bool,
    total: u32,
    selected: u64,
    hidden: usize,
    free: Option<u64>,
}

impl Counts {
    fn words(&self) -> String {
        let total = self.total;
        let free = self
            .free
            .map(|free| format!("{} available", entry::size(free)));
        if self.searching {
            let found = match total {
                1 => "1 result".to_owned(),
                n => format!("{n} results"),
            };
            if self.stopped_early {
                format!("{found}; the search stopped early, so there may be more")
            } else {
                found
            }
        } else if self.trash {
            match total {
                0 => "The Trash is empty".to_owned(),
                1 => "1 item in the Trash".to_owned(),
                n => format!("{} items in the Trash", entry::count(n as usize)),
            }
        } else if self.failed {
            free.unwrap_or_default()
        } else if self.selected > 0 {
            format!(
                "{} of {} selected",
                entry::count(self.selected as usize),
                entry::count(total as usize)
            )
        } else {
            let mut items = if total == 1 {
                "1 item".to_owned()
            } else {
                format!("{} items", entry::count(total as usize))
            };
            if self.hidden > 0 {
                items.push_str(&format!(", {} hidden", entry::count(self.hidden)));
            }
            match free {
                Some(free) => format!("{items}, {free}"),
                None => items,
            }
        }
    }
}

pub fn show_counts(win: &Window) {
    counts(win, false);
}

/// [`show_counts`]. With `keep`, the status bar goes on saying its message and offering its Undo: only what else
/// follows the counts is brought up to date.
fn counts(win: &Window, keep: bool) {
    let part = win.part::<Part>();
    if part.loading.get() {
        win.status.set_label("Loading…");
        win.undo.set_visible(false);
        return;
    }
    let total = win.selection.n_items();
    let failed = part.failed.borrow().clone();
    let mut counts = Counts {
        searching: !win.search.text().is_empty(),
        trash: win.in_trash(),
        failed: failed.is_some(),
        total,
        selected: win.selection.selection().size(),
        hidden: part.left_out.borrow().len(),
        ..Counts::default()
    };
    if counts.searching {
        counts.stopped_early = search::stopped_early(win);
    } else if !counts.trash && counts.selected == 0 {
        counts.free = win.folder().and_then(|folder| drives::free_space(&folder));
    }
    // The gallery says more of the one file picked (F-14).
    let said = crate::gallery::status(win).unwrap_or_else(|| counts.words());
    if !keep {
        win.status.set_label(&said);
        win.undo.set_visible(false);
        part.undo.take();
    }
    match &failed {
        Some((name, why)) if !counts.searching => win.empty.fail(name, why),
        // No rows yet, but the search hasn't ended.
        _ if counts.searching && total == 0 && search::running(win) => {
            win.empty.root.set_visible(false);
        }
        _ => win
            .empty
            .show(&win.location.borrow(), counts.searching, total),
    }
    if let Mode::Pick(pick) = &win.mode {
        // Only a folder's own hint and button are about putting things in it.
        if win.folder().is_some() && !counts.searching && failed.is_none() {
            win.empty.picking();
        }
        pick.counted(win, total);
    }
    // Nothing to empty, nothing to press.
    if win.in_trash()
        && let Some(action) = win
            .window
            .lookup_action("empty-trash")
            .and_downcast::<gio::SimpleAction>()
    {
        action.set_enabled(total > 0);
    }
}

/// A message in the status bar for a few seconds, with Undo when `undo` is given.
pub fn say(win: &Window, text: &str, undo: Option<Undo>) {
    say_for(win, text, undo, MESSAGE);
}

/// A message that stays while work goes on, until the next message replaces it (or, at the latest, a few minutes).
pub fn say_while(win: &Window, text: &str) {
    say_for(win, text, None, Duration::from_secs(300));
}

fn say_for(win: &Window, text: &str, undo: Option<Undo>, shown: Duration) {
    let part = win.part::<Part>();
    if let Some(previous) = part.message.take() {
        previous.remove();
    }
    win.status.set_label(text);
    win.undo.set_visible(undo.is_some());
    part.undo.replace(undo);
    let me = win.me.clone();
    *part.message.borrow_mut() = Some(glib::timeout_add_local_once(shown, move || {
        if let Some(this) = me.upgrade() {
            this.part::<Part>().message.take();
            show_counts(&this);
        }
    }));
}

/// `FILES_DEBUG=1`: lines on stderr that `tests/look/files-bench.sh` reads.
fn debugging() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FILES_DEBUG").is_some_and(|value| value == "1"))
}

fn debug(line: &str) {
    if debugging() {
        eprintln!("files: {line}");
    }
}

/// Milliseconds since this process started, from `/proc` (to a clock tick, 10 ms).
fn since_start() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // The name, in brackets, may hold spaces; the start time is the 20th field after it.
    let started: u64 = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()?;
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    let now: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    ((now * 1000.0) as u64).checked_sub(started * 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "autark-files-listing-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn make(&self, files: &[&str]) {
            for file in files {
                match file.strip_suffix('/') {
                    Some(dir) => std::fs::create_dir_all(self.0.join(dir)).unwrap(),
                    None => std::fs::write(self.0.join(file), "").unwrap(),
                }
            }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn named(paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn rows_to_select_are_found_by_path_in_one_pass() {
        let rows: Vec<PathBuf> = (0..20_000)
            .map(|n| PathBuf::from(format!("/folder/{n}")))
            .collect();
        let wanted: Vec<PathBuf> = rows.iter().skip(1).step_by(2).cloned().collect();
        let found = positions(
            rows.iter().map(|path| Some(path.as_path())).chain([None]),
            &wanted,
        );
        assert_eq!(found.len(), 10_000);
        assert_eq!((found[0], found[9_999]), (1, 19_999));
        assert!(positions(std::iter::empty(), &wanted).is_empty());
    }

    #[test]
    fn names_come_folders_first_in_name_order_without_the_hidden() {
        let temp = Temp::new("names");
        temp.make(&[
            "b10.txt", "b9.txt", "Alpha/", "zed/", ".dot", "target/", "old~", "a.txt",
        ]);
        std::fs::write(temp.0.join(".hidden"), "a.txt\n").unwrap();
        let found = names(&temp.0, false).unwrap();
        assert_eq!(named(&found.shown), ["Alpha", "zed", "b9.txt", "b10.txt"]);
        let mut left_out: Vec<_> = found.left_out.iter().cloned().collect();
        left_out.sort();
        assert_eq!(left_out, [".dot", ".hidden", "a.txt", "old~", "target"]);
        let all = names(&temp.0, true).unwrap();
        assert_eq!(all.shown.len(), 9);
        assert!(all.left_out.is_empty());
        // Shown, the hidden ones are marked, so the views dim them.
        let entries = read(&all.shown, &all.rule);
        let dimmed: Vec<_> = entries
            .iter()
            .filter(|entry| entry.hidden)
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(dimmed, ["target", ".dot", ".hidden", "a.txt", "old~"]);
    }

    #[test]
    fn a_link_to_a_folder_sorts_with_the_folders() {
        let temp = Temp::new("link");
        temp.make(&["real/", "a.txt"]);
        std::os::unix::fs::symlink(temp.0.join("real"), temp.0.join("zlink")).unwrap();
        let found = names(&temp.0, false).unwrap();
        assert_eq!(named(&found.shown), ["real", "zlink", "a.txt"]);
    }

    #[test]
    fn changes_are_noted_once_per_name_the_last_deciding() {
        use gio::FileMonitorEvent as E;
        let dir = Path::new("/d");
        let mut pending = Pending::default();
        pending.note(dir, E::Created, dir.join("a"), None);
        pending.note(dir, E::Changed, dir.join("a"), None);
        pending.note(dir, E::Deleted, dir.join("a"), None);
        pending.note(dir, E::Renamed, dir.join("b"), Some(dir.join("c")));
        pending.note(dir, E::MovedIn, dir.join("d"), None);
        let mut changes: Vec<_> = pending
            .changes
            .iter()
            .map(|(p, c)| (p.clone(), *c))
            .collect();
        changes.sort();
        assert_eq!(
            changes,
            [
                (dir.join("a"), Change::Gone),
                (dir.join("b"), Change::Gone),
                (dir.join("c"), Change::Read),
                (dir.join("d"), Change::Read),
            ]
        );
        assert!(!pending.whole);
    }

    #[test]
    fn a_rule_changing_or_too_much_at_once_reads_the_folder_whole() {
        use gio::FileMonitorEvent as E;
        let dir = Path::new("/d");
        let mut pending = Pending::default();
        pending.note(dir, E::ChangesDoneHint, dir.join(".hidden"), None);
        assert!(pending.whole);
        let mut pending = Pending::default();
        pending.note(dir, E::Deleted, dir.to_path_buf(), None);
        assert!(pending.whole);
        let mut pending = Pending::default();
        for n in 0..=OVERFLOW {
            pending.note(dir, E::Created, dir.join(n.to_string()), None);
        }
        assert!(pending.whole);
    }

    #[test]
    fn a_busy_folder_still_shows_its_changes_within_the_longest_wait() {
        let first = Instant::now();
        assert_eq!(wait(first, first), SETTLE);
        assert_eq!(wait(first, first + Duration::from_millis(500)), SETTLE);
        assert_eq!(
            wait(first, first + Duration::from_millis(900)),
            Duration::from_millis(100)
        );
        assert_eq!(wait(first, first + Duration::from_secs(2)), Duration::ZERO);
        // Written every 0.3 s, the folder never settles: its changes show at the longest wait.
        assert!(wait(first, first + Duration::from_millis(300)) > Duration::from_millis(300));
    }

    #[test]
    fn a_new_name_goes_where_the_folder_lists_it() {
        assert!(order(true, "zed", false, "a.txt").is_lt());
        assert!(order(false, "file-2", false, "file-10").is_lt());
        assert!(order(false, "b", false, "a").is_gt());
    }

    #[test]
    fn rows_are_found_and_placed_by_name() {
        let temp = Temp::new("find");
        temp.make(&["Alpha/", "a1.txt", "b.txt", "c.txt"]);
        let found = names(&temp.0, false).unwrap();
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        for entry in read(&found.shown, &found.rule) {
            store.append(&views::object(entry));
        }
        assert_eq!(find(&store, &temp.0.join("Alpha")), Some(0));
        assert_eq!(find(&store, &temp.0.join("b.txt")), Some(2));
        assert_eq!(find(&store, &temp.0.join("nope")), None);
        temp.make(&["a2.txt"]);
        let new = Entry::read(&temp.0.join("a2.txt")).unwrap();
        assert_eq!(place(&store, &new), 2);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_slow_folder_shows_shapes_until_its_first_rows() {
        use crate::App;

        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        std::fs::create_dir_all(home.join("slow-test")).unwrap();
        gtk::init().expect("a display");
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.LoadingTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(home.join("slow-test")));
        win.window.present();
        let spin = || {
            let end = Instant::now() + Duration::from_millis(400);
            while Instant::now() < end {
                glib::MainContext::default().iteration(false);
            }
        };
        // The first read is in before the slow one is made believe.
        let listed = || {
            let part = win.part::<Part>();
            part.listed.get() == part.generation.get()
        };
        while !listed() {
            spin();
        }
        spin();
        loading(&win);
        spin();
        assert_eq!(win.status.label(), "Loading…");
        assert!(win.empty.root.is_visible());
        assert_eq!(win.store.n_items(), 0);
        fill(&win, Entry::read(&home).into_iter().collect());
        spin();
        assert!(!win.empty.root.is_visible());
        assert_eq!(win.status.label().split(',').next(), Some("1 item"));
        win.window.close();
    }

    #[test]
    fn the_status_bar_says_what_it_always_did() {
        let search = |total, stopped_early| Counts {
            searching: true,
            stopped_early,
            total,
            ..Counts::default()
        };
        assert_eq!(search(0, false).words(), "0 results");
        assert_eq!(search(1, false).words(), "1 result");
        assert_eq!(
            search(3, true).words(),
            "3 results; the search stopped early, so there may be more"
        );
        let trash = |total| Counts {
            trash: true,
            total,
            selected: 1,
            ..Counts::default()
        };
        assert_eq!(trash(0).words(), "The Trash is empty");
        assert_eq!(trash(1).words(), "1 item in the Trash");
        assert_eq!(trash(2).words(), "2 items in the Trash");
        let folder = Counts {
            total: 13,
            hidden: 2,
            free: Some(71_000_000_000),
            ..Counts::default()
        };
        let free = entry::size(71_000_000_000);
        assert_eq!(
            folder.words(),
            format!("13 items, 2 hidden, {free} available")
        );
        let picked = Counts {
            selected: 1,
            total: 13,
            ..Counts::default()
        };
        assert_eq!(picked.words(), "1 of 13 selected");
        let shut = Counts {
            failed: true,
            free: Some(71_000_000_000),
            ..Counts::default()
        };
        assert_eq!(shut.words(), format!("{free} available"));
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_long_message_takes_no_room_from_the_window() {
        let win = crate::dialog::testing::window();
        let narrowest = || win.status.measure(gtk::Orientation::Horizontal, -1).0;
        // Whether pointing at the status says it, once it has been laid out.
        let told = || {
            crate::dialog::testing::spin();
            let tooltip = gtk::glib::Object::new::<gtk::Tooltip>();
            win.status
                .emit_by_name::<bool>("query-tooltip", &[&0i32, &0i32, &false, &tooltip])
        };
        say(&win, &"a very long thing to say ".repeat(30), None);
        assert!(narrowest() < 200, "{}", narrowest());
        // What is cut off can still be read.
        assert!(told());
        // What is all there to read says nothing more.
        say(&win, "3 items", None);
        assert!(!told());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn what_was_said_and_its_undo_outlive_the_folder_catching_up() {
        let win = crate::dialog::testing::window();
        let until = |listed: &dyn Fn(u32) -> bool| {
            for _ in 0..25 {
                if listed(win.selection.n_items()) {
                    return;
                }
                crate::dialog::testing::spin();
            }
            panic!("{} listed", win.selection.n_items());
        };
        std::fs::write(glib::home_dir().join("old"), "").unwrap();
        until(&|listed| listed > 0);
        crate::dialog::testing::spin();
        let before = win.selection.n_items();
        // As after a move to the Trash: said first, then the folder's watch tells the list.
        let moved = "Moved “a” to the Trash";
        say(&win, moved, Some(std::rc::Rc::new(|_: &Window| {})));
        std::fs::write(glib::home_dir().join("new"), "").unwrap();
        until(&|listed| listed == before + 1);
        assert_eq!(win.status.label(), moved);
        assert!(win.undo.is_visible());
        // What only fills the time until a job ends gives way to the counts, as the files it makes arrive.
        say(&win, WORKING, None);
        std::fs::write(glib::home_dir().join("newer"), "").unwrap();
        until(&|listed| listed == before + 2);
        assert_ne!(win.status.label(), WORKING);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn undo_keeps_its_own_height_inside_the_status_bar() {
        let win = crate::dialog::testing::window();
        say(&win, "Moved", Some(std::rc::Rc::new(|_: &Window| {})));
        for _ in 0..20 {
            if win.undo.height() > 0 {
                break;
            }
            crate::dialog::testing::spin();
        }
        let bar = std::iter::successors(win.undo.parent(), |w| w.parent())
            .find(|w| w.has_css_class("status-bar"))
            .expect("the status bar");
        assert!(
            win.undo.height() > 0 && win.undo.height() < bar.height() - 4,
            "{} in {}",
            win.undo.height(),
            bar.height()
        );
    }
}
