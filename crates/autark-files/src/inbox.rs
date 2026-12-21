//! The Inbox: Downloads shown as a place to empty, with a count of what is older than a week
//! (FILES-16). The folder is never renamed or deleted: only what it is called here changes (the
//! sidebar, the path bar and the title say "Inbox"). The sidebar row carries the count, the view
//! gets an "Older than a week" toggle, and filing leads its context menu (see `filing`).

use std::cell::{Cell, RefCell};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::entry::Entry;
use crate::menus::Ctx;
use crate::window::Window;
use crate::{listing, search, sidebar, tidy};

pub const ACTIONS: &[&str] = &["inbox-stale"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// An item older than this has sat in the Inbox too long.
const STALE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// The folder is counted again at most this often: a download writes to it many times a second.
const RECOUNT_EVERY: Duration = Duration::from_secs(30);

/// The folder that is the Inbox: Downloads, when there is one.
pub fn folder() -> Option<PathBuf> {
    sidebar::Folders::here().downloads
}

/// Whether something that last changed at `mtime` and had its status changed at `ctime` (a
/// moved-in file keeps its old mtime but gets a new ctime) has sat for more than a week at `now`.
fn is_stale_at(mtime: SystemTime, ctime: SystemTime, now: SystemTime) -> bool {
    now.duration_since(mtime.max(ctime))
        .is_ok_and(|age| age > STALE_AFTER)
}

/// [`is_stale_at`] for the item at `path`; one that can't be looked at isn't stale.
fn is_stale(path: &Path, now: SystemTime) -> bool {
    let Ok(metadata) = path.symlink_metadata() else {
        return false;
    };
    let seconds = |secs: i64| {
        SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(secs).unwrap_or_default())
    };
    metadata
        .modified()
        .is_ok_and(|mtime| is_stale_at(mtime, seconds(metadata.ctime()), now))
}

/// How many of `entries` are stale, the hidden ones not counting.
fn stale_in(entries: &[Entry], now: SystemTime) -> usize {
    entries
        .iter()
        .filter(|entry| !entry.hidden && is_stale(&entry.path, now))
        .count()
}

/// How many items in `dir` are older than a week: the one count the sidebar's badge and the
/// view's toggle both show, with the hidden ones left out.
fn count_in(dir: &Path, now: SystemTime) -> usize {
    tidy::list(dir, false).map_or(0, |(entries, _)| stale_in(&entries, now))
}

thread_local! {
    /// The count, as the last listing or look at the folder found it: the sidebar is built often
    /// and must not read the folder each time.
    static STALE: Cell<Option<usize>> = const { Cell::new(None) };
    /// Set while a new look is waiting to run, so a burst of changes looks once.
    static PENDING: Cell<bool> = const { Cell::new(false) };
    /// Counts up with each look and each listing; a look that finishes after a newer count was
    /// found is dropped, so the older number never replaces the newer.
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    /// What to do when the count changes: build every window's sidebar again.
    static CHANGED: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
    /// Watches the folder for changes, so the count stays right when nothing lists it.
    static MONITOR: RefCell<Option<gio::FileMonitor>> = const { RefCell::new(None) };
    /// When the folder was last counted.
    static COUNTED: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// How long from `now` until the folder may be counted again, when it was last counted at `last`.
fn recount_in(last: Option<Instant>, now: Instant) -> Duration {
    last.map_or(Duration::ZERO, |last| {
        (last + RECOUNT_EVERY).saturating_duration_since(now)
    })
}

/// A count found by listing the folder: newer than any look still on its way.
fn remember_listed(count: usize) {
    GENERATION.with(|generation| generation.set(generation.get() + 1));
    COUNTED.with(|counted| counted.set(Some(Instant::now())));
    remember(count);
}

/// Keeps the count and tells every window when it changed.
fn remember(count: usize) {
    if STALE.with(|stale| stale.replace(Some(count))) == Some(count) {
        return;
    }
    if let Some(changed) = CHANGED.with(|changed| changed.borrow().clone()) {
        changed();
    }
}

/// Counts again off the main thread, once the event is over and at most every `RECOUNT_EVERY`.
fn look_again() {
    if PENDING.with(|pending| pending.replace(true)) {
        return;
    }
    let delay = recount_in(COUNTED.with(Cell::get), Instant::now());
    glib::timeout_add_local_once(delay, || {
        PENDING.with(|pending| pending.set(false));
        COUNTED.with(|counted| counted.set(Some(Instant::now())));
        let Some(dir) = folder() else { return };
        let generation = GENERATION.with(|generation| {
            generation.set(generation.get() + 1);
            generation.get()
        });
        glib::spawn_future_local(async move {
            if let Ok(count) = gio::spawn_blocking(move || count_in(&dir, SystemTime::now())).await
                && GENERATION.with(Cell::get) == generation
            {
                remember(count);
            }
        });
    });
}

/// Watches the Inbox, once, for changes.
fn watch(dir: &Path) {
    if MONITOR.with(|monitor| monitor.borrow().is_some()) {
        return;
    }
    let monitor = gio::File::for_path(dir)
        .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        .ok();
    if let Some(monitor) = &monitor {
        monitor.connect_changed(|_, _, _, _| look_again());
    }
    MONITOR.with(|slot| *slot.borrow_mut() = monitor);
}

/// What the sidebar's Inbox row shows beside its name: how many items are older than a week, or
/// nothing when none are. It reads the cache, filling it the first time.
pub fn badge() -> Option<String> {
    let dir = folder()?;
    watch(&dir);
    let count = match STALE.with(Cell::get) {
        Some(count) => count,
        None => {
            let count = count_in(&dir, SystemTime::now());
            STALE.with(|stale| stale.set(Some(count)));
            count
        }
    };
    (count > 0).then(|| count.to_string())
}

struct Part {
    /// "Older than a week" is on.
    only_stale: Cell<bool>,
    row: gtk::Box,
    toggle: gtk::ToggleButton,
}

impl Default for Part {
    fn default() -> Self {
        let toggle = gtk::ToggleButton::with_label("Older than a week");
        toggle.set_action_name(Some("win.inbox-stale"));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_margin_start(12);
        row.set_margin_end(12);
        row.set_margin_bottom(6);
        row.append(&toggle);
        row.set_visible(false);
        Self {
            only_stale: Cell::new(false),
            row,
            toggle,
        }
    }
}

pub fn install(win: &Rc<Window>) {
    let part = win.part::<Part>();
    let app = win.app.clone();
    CHANGED.with(|changed| {
        changed
            .borrow_mut()
            .get_or_insert_with(|| Rc::new(move || app.each_window(recounted)));
    });
    win.search_slot.append(&part.row);
    let action = gio::SimpleAction::new_stateful("inbox-stale", None, &false.to_variant());
    let me = win.me.clone();
    action.connect_change_state(move |action, state| {
        let on = state.and_then(|state| state.get::<bool>()).unwrap_or(false);
        action.set_state(&on.to_variant());
        if let Some(this) = me.upgrade() {
            this.part::<Part>().only_stale.set(on);
            listing::reload_keeping_selection(&this);
        }
    });
    win.window.add_action(&action);
}

/// Called with what the window is about to list: in the Inbox it shows the toggle (with the count),
/// keeps the sidebar's badge in step, and leaves only the stale items when asked to.
pub fn on_fill(win: &Window, mut entries: Vec<Entry>) -> Vec<Entry> {
    let part = win.part::<Part>();
    let here = folder().is_some_and(|inbox| win.folder().as_deref() == Some(inbox.as_path()))
        && win.search.text().is_empty();
    part.row.set_visible(here);
    search::fit_slot(win);
    if !here {
        return entries;
    }
    let now = SystemTime::now();
    let count = stale_in(&entries, now);
    part.toggle.set_label(&toggle_label(count));
    // What the listing found is the count; the sidebars follow it, in every window.
    remember_listed(count);
    if part.only_stale.get() {
        entries.retain(|entry| is_stale(&entry.path, now));
    }
    entries
}

fn toggle_label(count: usize) -> String {
    match count {
        0 => "Older than a week".to_owned(),
        n => format!("Older than a week ({n})"),
    }
}

/// The count changed: the sidebar and the toggle show the new one.
fn recounted(win: &Window) {
    sidebar::refresh(win);
    if let Some(count) = STALE.with(Cell::get) {
        win.part::<Part>().toggle.set_label(&toggle_label(count));
    }
}

/// Whether `win` shows the Inbox's old items only: the listing then reads it whole on a change.
pub fn only_stale(win: &Window) -> bool {
    let part = win.part::<Part>();
    part.row.is_visible() && part.only_stale.get()
}

/// Rows changed one by one in `win`: if it is the Inbox, the count is looked at again (not at once).
pub fn after_change(win: &Window) {
    if folder().is_some_and(|inbox| win.folder().as_deref() == Some(inbox.as_path())) {
        look_again();
    }
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary folder, removed when the test ends.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("autark-inbox-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// A file last changed `days` days before `now`.
        fn file(&self, name: &str, now: SystemTime, days: u64) {
            let path = self.0.join(name);
            std::fs::write(&path, "x").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(now - Duration::from_secs(days * 24 * 60 * 60 + 60))
                .unwrap();
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const WEEK: u64 = 7 * 24 * 60 * 60;

    fn ago(now: SystemTime, days: u64) -> SystemTime {
        now - Duration::from_secs(days * 24 * 60 * 60)
    }

    #[test]
    fn stale_is_the_later_of_the_modified_and_changed_times() {
        let now = SystemTime::now();
        assert!(is_stale_at(ago(now, 8), ago(now, 8), now));
        assert!(!is_stale_at(ago(now, 6), ago(now, 6), now));
        // Moved in a day ago, whatever its old modified time says.
        assert!(!is_stale_at(ago(now, 30), ago(now, 1), now));
        assert!(!is_stale_at(ago(now, 1), ago(now, 30), now));
        // From the future.
        assert!(!is_stale_at(
            now + Duration::from_secs(3600),
            now + Duration::from_secs(3600),
            now
        ));
        assert_eq!(STALE_AFTER.as_secs(), WEEK);
    }

    #[test]
    fn the_count_leaves_out_what_was_just_changed_and_what_is_hidden() {
        let temp = Temp::new("stale");
        let now = SystemTime::now();
        temp.file("today.txt", now, 0);
        temp.file("a-month.pdf", now, 30);
        temp.file(".old-hidden", now, 90);
        // Their change time is now, so none of them is old yet, whatever their modified times.
        assert_eq!(count_in(&temp.0, now), 0);
        // Eight days on, they are, except the hidden one, which the listing and the badge both
        // leave out (even when the view shows hidden files).
        let later = now + Duration::from_secs(8 * 24 * 60 * 60);
        assert_eq!(count_in(&temp.0, later), 2);
        let (shown, _) = tidy::list(&temp.0, true).unwrap();
        assert_eq!(shown.len(), 3);
        assert_eq!(stale_in(&shown, later), 2);
        assert_eq!(count_in(&temp.0.join("missing"), later), 0);
    }

    #[test]
    fn the_folder_is_counted_at_most_every_thirty_seconds() {
        let now = Instant::now();
        assert_eq!(recount_in(None, now), Duration::ZERO);
        assert_eq!(recount_in(Some(now), now), RECOUNT_EVERY);
        assert_eq!(
            recount_in(Some(now), now + Duration::from_secs(10)),
            Duration::from_secs(20)
        );
        assert_eq!(
            recount_in(Some(now), now + Duration::from_secs(45)),
            Duration::ZERO
        );
        assert_eq!(RECOUNT_EVERY, Duration::from_secs(30));
    }

    #[test]
    fn the_count_tells_the_windows_only_when_it_changes() {
        let told = Rc::new(Cell::new(0));
        let counter = told.clone();
        CHANGED.with(|changed| {
            *changed.borrow_mut() = Some(Rc::new(move || counter.set(counter.get() + 1)));
        });
        remember(3);
        remember(3);
        assert_eq!(told.get(), 1);
        remember(4);
        assert_eq!(told.get(), 2);
    }
}
