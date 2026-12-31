//! The Inbox: Downloads shown as a place to empty, with a count of what is older than a week
//! (FILES-16). The folder is never renamed or deleted: only what it is called here changes (the
//! sidebar, the path bar and the title say "Inbox"). The sidebar row carries the count. Over the
//! files stands a picture of them by age, the week drawn across it, with the "Older than a week"
//! pill; it only shows them, and moves or deletes nothing. The list is newest first until a column
//! is chosen, and filing leads its context menu (see `filing`).

use std::cell::{Cell, RefCell};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use autark_common::{kit, theme};
use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib};

use crate::entry::{self, Entry, Sort};
use crate::menus::Ctx;
use crate::window::Window;
use crate::{icons, listing, page, search, sidebar, speak, tidy, views};

pub const ACTIONS: &[&str] = &["inbox-stale"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// An item older than this has sat in the Inbox too long.
const STALE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// The folder is counted again at most this often: a download writes to it many times a second.
const RECOUNT_EVERY: Duration = Duration::from_secs(30);

/// The Inbox's sign, on its tile.
pub const SIGN: &str =
    "M3.5 13L8 13L9.5 16L14.5 16L16 13L20.5 13M3.5 13L6 5L18 5L20.5 13L20.5 19L3.5 19Z";
const TICK_SIGN: &str = "M5 12.5L10 17.5L19 7";

/// The picture by age, as drawn: how high and wide it is (a narrower one brings everything closer),
/// the line the files stand on, where the week is drawn across it, and the line's ends and marks.
const HEIGHT: i32 = 246;
const WIDTH: f64 = 932.0;
const FLOOR: f64 = 190.0;
const WEEK_AT: f64 = 396.0;
const FROM: f64 = 24.0;
const TO: f64 = 908.0;
const MARKS: [f64; 4] = [FROM, 210.0, 652.0, TO];
/// The room `icons::icon` keeps under a picture for its shadow.
const SHADOW: f64 = 3.0;

/// One side of the week: where its files' middles may go, how far apart at least, and their size.
struct Side {
    from: f64,
    to: f64,
    apart: f64,
    size: (i32, i32),
}

/// Those that have waited more than a week, smaller and close together; and the newer ones.
const OLDER: Side = Side {
    from: 58.0,
    to: 358.0,
    apart: 50.0,
    size: (60, 62),
};
const NEWER: Side = Side {
    from: 446.0,
    to: 866.0,
    apart: 96.0,
    size: (84, 100),
};

/// The folder that is the Inbox: Downloads, when there is one.
pub fn folder() -> Option<PathBuf> {
    sidebar::Folders::here().downloads
}

/// Whether something that last changed at `mtime` and had its status changed at `ctime` (a
/// moved-in file keeps its old mtime but gets a new ctime) has sat for more than a week at `now`.
#[cfg(test)]
fn is_stale_at(mtime: SystemTime, ctime: SystemTime, now: SystemTime) -> bool {
    has_waited(age(mtime.max(ctime), now))
}

/// How long something that came at `since` has been here; one from the future has only just come.
fn age(since: SystemTime, now: SystemTime) -> Duration {
    now.duration_since(since).unwrap_or_default()
}

/// Whether that is more than a week.
fn has_waited(age: Duration) -> bool {
    age > STALE_AFTER
}

/// How long the item at `path` has been here: since the later of its modified and changed times.
/// `None` for one that can't be looked at.
fn age_of(path: &Path, now: SystemTime) -> Option<Duration> {
    let metadata = path.symlink_metadata().ok()?;
    let ctime = SystemTime::UNIX_EPOCH
        + Duration::from_secs(u64::try_from(metadata.ctime()).unwrap_or_default());
    Some(age(metadata.modified().ok()?.max(ctime), now))
}

/// [`has_waited`] for the item at `path`; one that can't be looked at hasn't.
fn is_stale(path: &Path, now: SystemTime) -> bool {
    age_of(path, now).is_some_and(has_waited)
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

/// Where a file stands in the picture: which of those given, its middle in a picture `WIDTH` wide,
/// and whether it has waited more than a week.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Stand {
    at: usize,
    x: f64,
    old: bool,
}

/// Stands files of these ages along the line, the oldest at the left: each as near its own age as
/// the others let it, and no more on a side than there is room for, picked evenly from the oldest
/// to the newest. One with no age isn't drawn.
fn stand(ages: &[Option<Duration>]) -> Vec<Stand> {
    let mut stands = Vec::new();
    for old in [true, false] {
        let side = if old { &OLDER } else { &NEWER };
        let mut here: Vec<(usize, Duration)> = ages
            .iter()
            .enumerate()
            .filter_map(|(at, age)| Some((at, (*age)?)))
            .filter(|&(_, age)| has_waited(age) == old)
            .collect();
        here.sort_by_key(|&(_, age)| std::cmp::Reverse(age));
        let room = ((side.to - side.from) / side.apart) as usize + 1;
        if here.len() > room {
            here = (0..room)
                .map(|n| here[n * (here.len() - 1) / (room - 1)])
                .collect();
        }
        let week = STALE_AFTER.as_secs_f64();
        let oldest = here.first().map_or(week, |&(_, age)| age.as_secs_f64());
        // Where each would stand by its age alone, then pushed right and back left until none is
        // closer to the next than it may be.
        let mut xs: Vec<f64> = here
            .iter()
            .map(|&(_, age)| {
                let along = if old {
                    (oldest - age.as_secs_f64()) / (oldest - week)
                } else {
                    (week - age.as_secs_f64()) / week
                };
                side.from + along * (side.to - side.from)
            })
            .collect();
        let mut least = side.from;
        for x in &mut xs {
            *x = x.max(least);
            least = *x + side.apart;
        }
        let mut most = side.to;
        for x in xs.iter_mut().rev() {
            *x = x.min(most);
            most = *x - side.apart;
        }
        stands.extend(
            here.iter()
                .zip(xs)
                .map(|(&(at, _), x)| Stand { at, x, old }),
        );
    }
    stands
}

/// What a widget on the picture hangs from: where it goes in a picture `WIDTH` wide, how much of
/// its own width lies left of that, and whether that is its foot or its top.
#[derive(Clone, Copy)]
struct Spot {
    x: f64,
    left: f64,
    y: f64,
    foot: bool,
}

/// One file in the picture, and what it was drawn from.
struct Drawn {
    path: PathBuf,
    modified: Option<SystemTime>,
    old: bool,
    widget: gtk::Widget,
}

/// What the picture's layout and drawing read.
#[derive(Default)]
struct Scene {
    spots: RefCell<Vec<(gtk::Widget, Spot)>>,
    /// Only the old ones are listed: their side of the week is tinted and the rest fades.
    only: Cell<bool>,
}

/// The picture by age, over the files.
struct Stage {
    root: gtk::Overlay,
    line: gtk::DrawingArea,
    headline: gtk::Label,
    pill: gtk::ToggleButton,
    pill_words: gtk::Label,
    /// "26 days ago", "A week ago", "Today".
    whens: [gtk::Label; 3],
    drawn: RefCell<Vec<Drawn>>,
    scene: Rc<Scene>,
}

impl Stage {
    fn new(win: &Window) -> Rc<Self> {
        let root = kit::picture(HEIGHT);
        // Twenty in from the sheet, as drawn. Not from a stylesheet: a CSS margin comes out of the height asked for.
        root.set_margin_start(20);
        root.set_margin_end(20);
        root.set_margin_top(20);
        root.set_margin_bottom(16);
        root.add_css_class("inbox-stage");
        speak::name(&root, "Files by age");
        let scene = Rc::new(Scene::default());
        let line = gtk::DrawingArea::new();
        line.set_can_target(false);
        let drawn = Rc::downgrade(&scene);
        line.set_draw_func(move |_, cr, width, height| {
            if let Some(scene) = drawn.upgrade() {
                draw(cr, f64::from(width), f64::from(height), scene.only.get());
            }
        });
        root.add_overlay(&line);
        let headline = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(24)
            .margin_top(18)
            .build();
        headline.add_css_class("inbox-count");
        root.add_overlay(&headline);
        let (pill, pill_words) = pill();
        pill.add_css_class("inbox-pill");
        pill.set_halign(gtk::Align::End);
        pill.set_valign(gtk::Align::Start);
        pill.set_margin_end(24);
        pill.set_margin_top(16);
        root.add_overlay(&pill);
        let whens = ["", "A week ago", "Today"].map(|words| {
            let label = gtk::Label::new(Some(words));
            label.add_css_class("inbox-when");
            label.set_can_target(false);
            root.add_overlay(&label);
            label
        });
        let spot = |x, left| Spot {
            x,
            left,
            y: FLOOR + 14.0,
            foot: false,
        };
        let placed = Rc::downgrade(&scene);
        root.connect_get_child_position(move |root, child| {
            let scene = placed.upgrade()?;
            let spots = scene.spots.borrow();
            let (_, spot) = spots.iter().find(|(widget, _)| widget == child)?;
            let (_, size) = child.preferred_size();
            let x = spot.x * f64::from(root.width()) / WIDTH - f64::from(size.width()) * spot.left;
            let y = spot.y
                - if spot.foot {
                    f64::from(size.height())
                } else {
                    0.0
                };
            Some(gdk::Rectangle::new(
                x.round() as i32,
                y.round() as i32,
                size.width(),
                size.height(),
            ))
        });
        scene.spots.borrow_mut().extend([
            (whens[0].clone().upcast(), spot(FROM, 0.0)),
            (whens[1].clone().upcast(), spot(WEEK_AT, 0.5)),
            (whens[2].clone().upcast(), spot(TO, 1.0)),
        ]);
        // Thumbnails asked for before it was on screen are waiting to be looked at again.
        let me = win.me.clone();
        root.connect_map(move |_| {
            let me = me.clone();
            glib::idle_add_local_once(move || {
                if let Some(win) = me.upgrade() {
                    win.app.thumbnails.nudge();
                }
            });
        });
        Rc::new(Self {
            root,
            line,
            headline,
            pill,
            pill_words,
            whens,
            drawn: RefCell::default(),
            scene,
        })
    }

    /// Draws `entries`, all that the folder lists, of these ages.
    fn fill(&self, win: &Window, entries: &[Entry], ages: &[Option<Duration>], only: bool) {
        self.headline.set_label(&match entries.len() {
            1 => "1 item".to_owned(),
            n => format!("{} items", entry::count(n)),
        });
        // The hidden ones are left out, as they are of the count.
        let shown: Vec<Option<Duration>> = entries
            .iter()
            .zip(ages)
            .map(|(entry, age)| age.filter(|_| !entry.hidden))
            .collect();
        let oldest = shown.iter().flatten().max().copied();
        match oldest.filter(|&age| has_waited(age)) {
            Some(age) => self.whens[0].set_label(&format!("{} days ago", age.as_secs() / 86_400)),
            None => self.whens[0].set_label(""),
        }
        let stands = stand(&shown);
        let mut drawn = self.drawn.borrow_mut();
        let same = drawn.len() == stands.len()
            && drawn.iter().zip(&stands).all(|(drawn, stand)| {
                let entry = &entries[stand.at];
                drawn.path == entry.path
                    && drawn.modified == entry.modified
                    && drawn.old == stand.old
            });
        let mut spots = self.scene.spots.borrow_mut();
        // The words stay; the files' places are given anew.
        spots.truncate(self.whens.len());
        if !same {
            for gone in drawn.drain(..) {
                self.root.remove_overlay(&gone.widget);
            }
            for stand in &stands {
                let entry = &entries[stand.at];
                let (width, height) = if stand.old { OLDER.size } else { NEWER.size };
                let widget = icons::icon(entry, width, height, &win.app.thumbnails);
                widget.set_can_target(false);
                self.root.add_overlay(&widget);
                drawn.push(Drawn {
                    path: entry.path.clone(),
                    modified: entry.modified,
                    old: stand.old,
                    widget,
                });
            }
        }
        for (drawn, stand) in drawn.iter().zip(&stands) {
            drawn
                .widget
                .set_opacity(if only && !stand.old { 0.4 } else { 1.0 });
            spots.push((
                drawn.widget.clone(),
                Spot {
                    x: stand.x,
                    left: 0.5,
                    y: FLOOR + SHADOW,
                    foot: true,
                },
            ));
        }
        self.scene.only.set(only);
        self.line.queue_draw();
        self.root.queue_allocate();
    }
}

/// The line of days: its marks, the week drawn across it, and the tint on what has waited.
fn draw(cr: &cairo::Context, width: f64, height: f64, only: bool) {
    let palette = theme::look().palette.clone();
    let scale = width / WIDTH;
    if only {
        cr.rectangle(0.0, 0.0, WEEK_AT * scale, height);
        theme::set_source(cr, &palette.accent_soft, 0.6);
        let _ = cr.fill();
    }
    cr.set_line_width(1.5);
    theme::set_source(cr, &palette.text2, 0.6);
    cr.move_to(FROM * scale, FLOOR);
    cr.line_to(TO * scale, FLOOR);
    for mark in MARKS {
        cr.move_to(mark * scale, FLOOR - 3.0);
        cr.line_to(mark * scale, FLOOR + 3.0);
    }
    let _ = cr.stroke();
    cr.set_dash(&[5.0, 5.0], 0.0);
    theme::set_source(cr, &palette.warning, 1.0);
    cr.move_to(WEEK_AT * scale, 60.0);
    cr.line_to(WEEK_AT * scale, FLOOR + 8.0);
    let _ = cr.stroke();
}

/// An "Older than a week" pill, ticked while it is on, and the label that says how many.
fn pill() -> (gtk::ToggleButton, gtk::Label) {
    let tick = kit::sign(TICK_SIGN, 12, |palette| &palette.on_accent);
    tick.set_visible(false);
    let words = gtk::Label::new(Some(&toggle_label(0)));
    let face = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    face.append(&tick);
    face.append(&words);
    let pill = gtk::ToggleButton::builder().child(&face).build();
    pill.set_action_name(Some("win.inbox-stale"));
    pill.connect_active_notify(move |pill| tick.set_visible(pill.is_active()));
    speak::name(&pill, &toggle_label(0));
    (pill, words)
}

struct Part {
    /// "Older than a week" is on.
    only_stale: Cell<bool>,
    /// The window lists the Inbox.
    here: Cell<bool>,
    /// The pill, for the gallery: its view has no room for the picture that carries it otherwise.
    row: gtk::Box,
    toggle: gtk::ToggleButton,
    words: gtk::Label,
    stage: RefCell<Option<Rc<Stage>>>,
    /// The picture was put over the files.
    up: Cell<bool>,
    /// The list is sorted newest first for the Inbox.
    sorting: Cell<bool>,
}

impl Default for Part {
    fn default() -> Self {
        let (toggle, words) = pill();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_margin_start(12);
        row.set_margin_end(12);
        row.set_margin_bottom(6);
        row.append(&toggle);
        row.set_visible(false);
        Self {
            only_stale: Cell::new(false),
            here: Cell::new(false),
            row,
            toggle,
            words,
            stage: RefCell::default(),
            up: Cell::new(false),
            sorting: Cell::new(false),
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
    let me = win.me.clone();
    win.views.connect_visible_child_name_notify(move |_| {
        if let Some(this) = me.upgrade() {
            fit_row(&this);
        }
    });
    page::on_shown(win, sort);
}

/// Shows the pill over the views only in the gallery, where the picture isn't.
fn fit_row(win: &Window) {
    let part = win.part::<Part>();
    let gallery = win.views.visible_child_name().as_deref() == Some("gallery");
    part.row.set_visible(part.here.get() && gallery);
    search::fit_slot(win);
}

/// Whether the column saved for folders is other than their own order, by name.
fn chosen(win: &Window) -> bool {
    let state = win.app.state.borrow();
    state.sort_by != Sort::Name || state.sort_descending
}

/// Once the Inbox is listed, newest first, unless a column was chosen. The list is left as it is
/// read (by name), so choosing Name again shows it that way.
fn sort(win: &Window) {
    let part = win.part::<Part>();
    if !part.here.get() || chosen(win) {
        return;
    }
    if let Some(sorted) = win.selection.model().and_downcast::<gtk::SortListModel>() {
        sorted.set_sorter(Some(&newest_first()));
        // The views hold on to the row they were at, which the order has moved: on arriving, start at the top.
        if !part.sorting.replace(true) && sorted.n_items() > 0 {
            win.list
                .scroll_to(0, None, gtk::ListScrollFlags::FOCUS, None);
            win.grid.scroll_to(0, gtk::ListScrollFlags::FOCUS, None);
        }
    }
}

/// Puts the list's order back as a folder has it, when another place is listed.
fn unsort(win: &Window) {
    if !win.part::<Part>().sorting.replace(false) {
        return;
    }
    if let Some(sorted) = win.selection.model().and_downcast::<gtk::SortListModel>() {
        let header = chosen(win).then(|| win.list.sorter()).flatten();
        sorted.set_sorter(header.as_ref());
    }
}

/// By the Modified column, the latest first.
fn newest_first() -> gtk::CustomSorter {
    gtk::CustomSorter::new(|a, b| {
        let modified = |object: &glib::Object| {
            object
                .downcast_ref::<glib::BoxedAnyObject>()
                .and_then(|boxed| boxed.borrow::<Entry>().modified)
        };
        modified(b).cmp(&modified(a)).into()
    })
}

/// Called with what the window is about to list: in the Inbox it draws the picture, counts, keeps
/// the sidebar's badge in step, and leaves only the stale items when asked to.
pub fn on_fill(win: &Window, mut entries: Vec<Entry>) -> Vec<Entry> {
    let part = win.part::<Part>();
    let here = folder().is_some_and(|inbox| win.folder().as_deref() == Some(inbox.as_path()))
        && win.search.text().is_empty();
    part.here.set(here);
    fit_row(win);
    if !here {
        unsort(win);
        take_down(win);
        return entries;
    }
    let ages = picture(win, &entries);
    // What the listing found is the count; the sidebars follow it, in every window.
    remember_listed(counted(&entries, &ages));
    if part.only_stale.get() {
        let mut ages = ages.into_iter();
        entries.retain(|_| ages.next().flatten().is_some_and(has_waited));
    }
    entries
}

/// How many of these have waited more than a week, the hidden ones not counting.
fn counted(entries: &[Entry], ages: &[Option<Duration>]) -> usize {
    entries
        .iter()
        .zip(ages)
        .filter(|(entry, age)| !entry.hidden && age.is_some_and(has_waited))
        .count()
}

/// Draws the Inbox's picture over the files, of all that `entries` has, and says how many wait on
/// the pills. Gives each one's age.
fn picture(win: &Window, entries: &[Entry]) -> Vec<Option<Duration>> {
    let now = SystemTime::now();
    let ages: Vec<Option<Duration>> = entries
        .iter()
        .map(|entry| age_of(&entry.path, now))
        .collect();
    say(win, counted(entries, &ages));
    // An empty folder says so itself; a window that picks has no use for the picture.
    if entries.is_empty() || win.mode.picks() {
        take_down(win);
        return ages;
    }
    let part = win.part::<Part>();
    let made = part.stage.borrow().clone();
    let stage = made.unwrap_or_else(|| {
        let stage = Stage::new(win);
        say_on(&stage.pill, &stage.pill_words, counted(entries, &ages));
        part.stage.replace(Some(stage.clone()));
        stage
    });
    stage.fill(win, entries, &ages, part.only_stale.get());
    page::header(win, Some(stage.root.clone().upcast()));
    part.up.set(true);
    ages
}

/// Takes the picture away, if it was put up.
fn take_down(win: &Window) {
    if win.part::<Part>().up.replace(false) {
        page::header(win, None);
    }
}

/// Says the count on the window's pills.
fn say(win: &Window, count: usize) {
    let part = win.part::<Part>();
    say_on(&part.toggle, &part.words, count);
    if let Some(stage) = &*part.stage.borrow() {
        say_on(&stage.pill, &stage.pill_words, count);
    }
}

fn say_on(pill: &gtk::ToggleButton, words: &gtk::Label, count: usize) {
    let label = toggle_label(count);
    words.set_label(&label);
    speak::name(pill, &label);
}

fn toggle_label(count: usize) -> String {
    match count {
        0 => "Older than a week".to_owned(),
        n => format!("Older than a week ({n})"),
    }
}

/// The count changed: the sidebar and the pills show the new one.
fn recounted(win: &Window) {
    sidebar::refresh(win);
    if let Some(count) = STALE.with(Cell::get) {
        say(win, count);
    }
}

/// Whether `win` shows the Inbox's old items only: the listing then reads it whole on a change.
pub fn only_stale(win: &Window) -> bool {
    let part = win.part::<Part>();
    part.here.get() && part.only_stale.get()
}

/// Rows changed one by one in `win`: if it is the Inbox, the picture is drawn again, and the count
/// is looked at again (not at once).
pub fn after_change(win: &Window) {
    if folder().is_some_and(|inbox| win.folder().as_deref() == Some(inbox.as_path())) {
        if win.part::<Part>().here.get() {
            let entries: Vec<Entry> = (0..win.store.n_items())
                .filter_map(|n| win.store.item(n).as_ref().and_then(views::entry_of))
                .collect();
            picture(win, &entries);
        }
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

    fn days(days: u64) -> Duration {
        Duration::from_secs(days * 24 * 60 * 60)
    }

    #[test]
    fn six_and_seven_days_stand_after_the_week_and_eight_before_it() {
        assert!(!has_waited(days(6)));
        assert!(!has_waited(days(7)), "a week is not yet more than a week");
        assert!(has_waited(days(7) + Duration::from_secs(1)));
        assert!(has_waited(days(8)));
        let stands = stand(&[Some(days(6)), Some(days(7)), Some(days(8)), None]);
        let of = |at| *stands.iter().find(|stand| stand.at == at).unwrap();
        assert_eq!(stands.len(), 3, "one with no age isn't drawn");
        assert_eq!((of(0).old, of(1).old, of(2).old), (false, false, true));
        assert!(of(2).x < WEEK_AT && WEEK_AT < of(1).x && of(1).x < of(0).x);
    }

    #[test]
    fn many_files_stand_apart_within_their_side_the_oldest_and_newest_among_them() {
        let ages: Vec<Option<Duration>> = (0..40)
            .map(|n| Some(days(8 + n)))
            .chain((0..40).map(|n| Some(Duration::from_secs(n * 3600))))
            .collect();
        let stands = stand(&ages);
        for (old, side) in [(true, &OLDER), (false, &NEWER)] {
            let here: Vec<&Stand> = stands.iter().filter(|stand| stand.old == old).collect();
            assert!(
                here.len() > 1 && here.len() as f64 <= (side.to - side.from) / side.apart + 1.0
            );
            assert!(here.iter().all(|s| s.x >= side.from && s.x <= side.to));
            assert!(
                here.windows(2)
                    .all(|pair| pair[1].x - pair[0].x >= side.apart - 1e-9
                        && ages[pair[0].at] >= ages[pair[1].at])
            );
        }
        let drawn = |at| stands.iter().any(|stand| stand.at == at);
        assert!(drawn(39) && drawn(0), "the oldest and newest old ones");
        assert!(drawn(79) && drawn(40), "the oldest and newest new ones");
    }

    fn until(done: impl Fn() -> bool) -> bool {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(5);
        while !done() && Instant::now() < end {
            context.iteration(false);
        }
        done()
    }

    /// How many controllers on `widget` and in it could drag a file off or drop one in.
    fn takers(widget: &gtk::Widget) -> usize {
        let controllers = widget.observe_controllers();
        let mut found = (0..controllers.n_items())
            .filter_map(|n| controllers.item(n))
            .filter(|it| it.is::<gtk::DragSource>() || it.is::<gtk::DropTarget>())
            .count();
        let mut child = widget.first_child();
        while let Some(it) = child {
            found += takers(&it);
            child = it.next_sibling();
        }
        found
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_picture_moves_and_deletes_nothing_and_the_list_is_newest_first() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        let inbox = folder().expect("a Downloads folder in that HOME");
        assert!(inbox.starts_with("/tmp"), "{}", inbox.display());
        let _ = std::fs::remove_dir_all(&inbox);
        std::fs::create_dir_all(&inbox).unwrap();
        let now = SystemTime::now();
        // By name a, b, c; by date b, c, a.
        for (name, days_old) in [("a.txt", 3), ("b.txt", 1), ("c.txt", 2)] {
            std::fs::write(inbox.join(name), name).unwrap();
            std::fs::File::options()
                .write(true)
                .open(inbox.join(name))
                .unwrap()
                .set_modified(now - days(days_old))
                .unwrap();
        }
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.InboxTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let mut state = crate::state::State::load();
        (state.sort_by, state.sort_descending) = (Sort::Name, false);
        let shared = crate::App::new(state);
        let at = crate::nav::Location::Folder(inbox.clone());
        let win = Window::new(&app, &shared, at);
        win.window.present();
        let rows = || {
            (0..win.selection.n_items())
                .filter_map(|n| win.selection.item(n).as_ref().and_then(views::entry_of))
                .map(|entry| entry.name)
                .collect::<Vec<_>>()
        };
        assert!(
            until(|| rows() == ["b.txt", "c.txt", "a.txt"]),
            "{:?}",
            rows()
        );
        let stage = win
            .part::<Part>()
            .stage
            .borrow()
            .clone()
            .expect("a picture");
        assert!(until(|| stage.root.is_mapped()));
        assert_eq!(stage.headline.label(), "3 items");
        assert_eq!(stage.drawn.borrow().len(), 3);
        assert!(
            stage
                .drawn
                .borrow()
                .iter()
                .all(|drawn| !drawn.widget.can_target())
        );
        assert_eq!(takers(stage.root.upcast_ref()), 0);

        // The pill filters the list and nothing else: all three are new, and all three stay.
        stage.pill.emit_clicked();
        assert!(until(|| rows().is_empty()));
        assert!(stage.pill.is_active());
        assert_eq!(stage.headline.label(), "3 items");
        stage.pill.emit_clicked();
        assert!(until(|| rows().len() == 3));
        for name in ["a.txt", "b.txt", "c.txt"] {
            assert_eq!(std::fs::read_to_string(inbox.join(name)).unwrap(), name);
        }

        // Somewhere else has its own order and no picture; an empty Inbox has none either.
        let there = home.join("inbox-test");
        std::fs::create_dir_all(&there).unwrap();
        for name in ["y.txt", "x.txt"] {
            std::fs::write(there.join(name), "").unwrap();
        }
        crate::nav::go(&win, crate::nav::Location::Folder(there), true);
        assert!(until(|| rows() == ["x.txt", "y.txt"]), "{:?}", rows());
        assert!(stage.root.parent().is_none());
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::remove_file(inbox.join(name)).unwrap();
        }
        crate::nav::go(&win, crate::nav::Location::Folder(inbox), true);
        assert!(until(|| win.empty.root.is_visible() && rows().is_empty()));
        assert!(stage.root.parent().is_none());
        win.window.destroy();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_long_inbox_opens_at_its_top_the_picture_whole() {
        assert!(
            glib::home_dir().starts_with("/tmp"),
            "run in a throwaway HOME"
        );
        let inbox = folder().expect("a Downloads folder in that HOME");
        assert!(inbox.starts_with("/tmp"), "{}", inbox.display());
        let _ = std::fs::remove_dir_all(&inbox);
        std::fs::create_dir_all(&inbox).unwrap();
        // The first by name is the oldest: listed by name, then sorted newest first, it goes to the far end.
        for n in 0..40 {
            let path = inbox.join(format!("{n:02}.txt"));
            std::fs::write(&path, "x").unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(4000 - 60 * n))
                .unwrap();
        }
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.InboxTopTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let mut state = crate::state::State::load();
        state.list_view = true;
        let shared = crate::App::new(state);
        let win = Window::new(&app, &shared, crate::nav::Location::Folder(inbox));
        win.window.set_default_size(1200, 712);
        win.window.present();
        assert!(until(|| win.selection.n_items() == 40));
        for _ in 0..20 {
            crate::dialog::testing::spin();
        }
        let scroller = win
            .list
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
            .expect("the list scrolls");
        assert_eq!(scroller.vadjustment().value(), 0.0);
        // The picture is as high as drawn (less its border), the margin round it not taken out of that.
        let stage = win
            .part::<Part>()
            .stage
            .borrow()
            .clone()
            .expect("a picture");
        assert_eq!(stage.root.height(), HEIGHT - 2);
        win.window.destroy();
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
