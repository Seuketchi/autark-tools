//! Search: names under the folder shown or under home, as the scope chip says, of the kinds the kind chips say.
//! The chips sit in the window's search slot while there is text in the box. What is found comes from the
//! sources (`Source`), asked in turn: `plocate` (M7-04) and Recoll (M7-07) will come first, and the name walk
//! last, unless a source before it covers the whole scope. Hidden things stay hidden as the folders show them
//! (`tidy`), unless Show Hidden is on. The sources run on a worker thread and say what they find as they go; the
//! window shows it every tenth of a second, under a picture (`search_page`) once half a second has passed. A new
//! search, an emptied box or leaving the folder (which empties it) cancels the one before. Nothing runs at rest.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::entry::{Category, Entry};
use crate::menus::Ctx;
use crate::window::Window;
use crate::{listing, nav, search_page, speak, tidy, views};

pub const ACTIONS: &[&str] = &["find"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[("find", &["<Control>f"])];
pub const KEYS: &[(&str, &str)] = &[];

/// Stops a walk through a huge tree.
const MAX_VISITED: usize = 100_000;
/// How many name matches a search shows at most.
const MAX_RESULTS: usize = 300;
/// How often a search under way shows what it has found.
const BEAT: Duration = Duration::from_millis(100);
/// A search that takes longer than this gets its picture.
const SLOW: Duration = Duration::from_millis(500);
/// How many finds in one folder are held before they are told.
const TOLD: usize = 32;
/// The sign on a chosen kind.
const TICK_SIGN: &str = "M5 12.5L10 17.5L19 7";

/// Where a search looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Scope {
    /// The folder shown and below it.
    #[default]
    Folder,
    /// All of home.
    Home,
}

/// The kind chips, in order.
const KINDS: [(Category, &str); 6] = [
    (Category::Folder, "Folders"),
    (Category::Document, "Documents"),
    (Category::Image, "Images"),
    (Category::Audio, "Audio"),
    (Category::Video, "Video"),
    (Category::Archive, "Archives"),
];

/// What to look for.
#[derive(Clone, Debug)]
pub struct Query {
    /// Where to look, and below it.
    pub root: PathBuf,
    /// The words, lower case: every one must be in a name.
    pub words: Vec<String>,
    /// Show Hidden: hidden things are found too.
    pub hidden: bool,
    /// Only these kinds; all when empty.
    pub kinds: Vec<Category>,
    /// Stay on the root's disk, as `find -xdev` does: a home search doesn't go into mounted drives.
    pub one_disk: bool,
}

impl Query {
    pub fn new(root: &Path, text: &str, hidden: bool, kinds: &[Category]) -> Self {
        Self {
            root: root.to_path_buf(),
            words: text.split_whitespace().map(str::to_lowercase).collect(),
            hidden,
            kinds: kinds.to_vec(),
            one_disk: false,
        }
    }

    fn wants(&self, entry: &Entry) -> bool {
        self.kinds.is_empty() || self.kinds.contains(&entry.category())
    }
}

/// One thing found. Its entry's path says the folder it is in, which the Where column shows.
#[derive(Clone, Debug)]
pub struct Hit {
    pub entry: Entry,
    /// How well the name matches: higher is better.
    pub score: u32,
}

impl Hit {
    pub fn new(entry: Entry, score: u32) -> Self {
        Self { entry, score }
    }
}

/// Somewhere hits come from.
pub trait Source: Send + Sync {
    /// What `query` finds, best first. Blocks: it runs on a worker thread, and stops soon after `cancelled` is set.
    fn find(&self, query: &Query, cancelled: &AtomicBool) -> Found;

    /// `find`, saying which folder it reads and what it finds while it does. A source that can't say as it goes says
    /// it all at the end.
    fn find_telling(
        &self,
        query: &Query,
        cancelled: &AtomicBool,
        tell: &mut dyn FnMut(Step<'_>),
    ) -> Found {
        let found = self.find(query, cancelled);
        tell(Step::Found(found.hits.clone()));
        found
    }

    /// Whether this source finds everything under `root` the walk would, so the sources after it needn't be asked.
    fn covers(&self, root: &Path) -> bool;
}

/// What a search under way says of itself.
pub enum Step<'a> {
    /// The folder it is reading now.
    Reading(&'a Path),
    /// What it has found since the last time, in the order found.
    Found(Vec<Hit>),
}

/// What a source or a search found, and whether it stopped before it had looked everywhere.
#[derive(Default)]
pub struct Found {
    pub hits: Vec<Hit>,
    pub cut: bool,
}

/// Walking the folders, breadth first, so nearer matches come first.
pub struct Walk;

impl Source for Walk {
    fn find(&self, query: &Query, cancelled: &AtomicBool) -> Found {
        walk(query, cancelled, &mut |_| {})
    }

    fn find_telling(
        &self,
        query: &Query,
        cancelled: &AtomicBool,
        tell: &mut dyn FnMut(Step<'_>),
    ) -> Found {
        walk(query, cancelled, tell)
    }

    fn covers(&self, _root: &Path) -> bool {
        true
    }
}

/// The sources a search asks, in turn. `plocate` (M7-04) and Recoll (M7-07) go before the walk.
fn sources() -> Vec<Arc<dyn Source>> {
    vec![Arc::new(Walk)]
}

/// Asks each source in turn, up to the first that covers the root, and merges what they find: each path once with
/// its best score, only what the query's kinds and the hidden rule let through, best first, at most `MAX_RESULTS`
/// name matches and `MAX_LOOSE` candidates.
#[cfg(test)]
pub fn gather(sources: &[Arc<dyn Source>], query: &Query, cancelled: &AtomicBool) -> Found {
    gather_telling(sources, query, cancelled, &mut |_| {})
}

/// `gather`, passing on what the sources say as they go: each thing once, only what the query lets through, and no
/// more of them than the search will keep.
fn gather_telling(
    sources: &[Arc<dyn Source>],
    query: &Query,
    cancelled: &AtomicBool,
    tell: &mut dyn FnMut(Step<'_>),
) -> Found {
    let mut kept = Kept::default();
    let mut cut = false;
    for source in sources {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let found = source.find_telling(query, cancelled, &mut |step| match step {
            Step::Found(hits) => {
                let new: Vec<Hit> = hits
                    .into_iter()
                    .filter_map(|hit| kept.take(query, hit))
                    .collect();
                if !new.is_empty() {
                    tell(Step::Found(new));
                }
            }
            reading => tell(reading),
        });
        cut |= found.cut;
        for hit in found.hits {
            kept.take(query, hit);
        }
        if source.covers(&query.root) {
            break;
        }
    }
    let mut hits = kept.hits;
    // Stable: equal scores keep the order they were found in, nearest first.
    hits.sort_by_key(|hit| std::cmp::Reverse(hit.score));
    cut |= hits.len() > MAX_RESULTS;
    hits.truncate(MAX_RESULTS);
    Found { hits, cut }
}

/// What the sources have found so far, each path once.
#[derive(Default)]
struct Kept {
    hits: Vec<Hit>,
    at: HashMap<PathBuf, usize>,
    rules: Rules,
}

impl Kept {
    /// Keeps `hit` if the query lets it through. Gives it back if it is new, and among the first `MAX_RESULTS`.
    fn take(&mut self, query: &Query, hit: Hit) -> Option<Hit> {
        if !hit.entry.path.starts_with(&query.root)
            || !query.wants(&hit.entry)
            || (!query.hidden && self.rules.hidden(&query.root, &hit.entry))
        {
            return None;
        }
        if let Some(&n) = self.at.get(&hit.entry.path) {
            self.hits[n].score = self.hits[n].score.max(hit.score);
            return None;
        }
        self.at.insert(hit.entry.path.clone(), self.hits.len());
        let new = (self.hits.len() < MAX_RESULTS).then(|| hit.clone());
        self.hits.push(hit);
        new
    }
}

/// Each folder's hidden rule, read once.
#[derive(Default)]
struct Rules(HashMap<PathBuf, tidy::Rule>);

impl Rules {
    /// Whether `entry` or a folder it is in, below `root`, is hidden.
    fn hidden(&mut self, root: &Path, entry: &Entry) -> bool {
        let Ok(below) = entry.path.strip_prefix(root) else {
            return false;
        };
        let mut folder = root.to_path_buf();
        let parts: Vec<_> = below.iter().collect();
        for (n, name) in parts.iter().enumerate() {
            let last = n + 1 == parts.len();
            let rule = self
                .0
                .entry(folder.clone())
                .or_insert_with(|| tidy::Rule::of(&folder));
            if rule.hides_name(name, !last || entry.is_dir) {
                return true;
            }
            folder.push(name);
        }
        false
    }
}

/// Walks `query.root` breadth first. Hidden folders aren't gone into and hidden names aren't matched, unless the
/// query shows hidden things; links to folders aren't followed, as they can loop. It stops at `MAX_RESULTS` name
/// matches, or after `MAX_VISITED` items. It says which folder it is in, and what it found there.
fn walk(query: &Query, cancelled: &AtomicBool, tell: &mut dyn FnMut(Step<'_>)) -> Found {
    if query.words.is_empty() {
        return Found::default();
    }
    let mut cut = false;
    let disk = std::fs::metadata(&query.root).map(|meta| meta.dev()).ok();
    let mut hits = Vec::new();
    let mut queue = VecDeque::from([query.root.clone()]);
    let (mut visited, mut named) = (0, 0);
    // How many of the finds have been told.
    let mut told = 0;
    'walk: while let Some(dir) = queue.pop_front() {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Ok(items) = std::fs::read_dir(&dir) else {
            continue;
        };
        let rule = (!query.hidden).then(|| tidy::Rule::of(&dir));
        tell(Step::Reading(&dir));
        for item in items.flatten() {
            if cancelled.load(Ordering::Relaxed) {
                break 'walk;
            }
            visited += 1;
            if visited > MAX_VISITED || named >= MAX_RESULTS {
                cut = true;
                break 'walk;
            }
            let os_name = item.file_name();
            let is_dir = item.file_type().is_ok_and(|kind| kind.is_dir());
            if rule
                .as_ref()
                .is_some_and(|rule| rule.hides_name(&os_name, is_dir))
            {
                continue;
            }
            let name = os_name.to_string_lossy();
            if let Some(score) = score(&name, &query.words)
                && let Some(entry) = Entry::read(&item.path())
                && query.wants(&entry)
            {
                named += 1;
                hits.push(Hit::new(entry, score));
            }
            if is_dir && !(query.one_disk && item.metadata().map(|meta| meta.dev()).ok() != disk) {
                queue.push_back(item.path());
            }
            if hits.len() - told >= TOLD {
                tell(Step::Found(hits[told..].to_vec()));
                told = hits.len();
            }
        }
        if hits.len() > told {
            tell(Step::Found(hits[told..].to_vec()));
            told = hits.len();
        }
    }
    // A walk that stops at a cap stops inside a folder, with finds it has not told yet.
    if hits.len() > told && !cancelled.load(Ordering::Relaxed) {
        tell(Step::Found(hits[told..].to_vec()));
    }
    hits.sort_by_key(|hit| std::cmp::Reverse(hit.score));
    Found { hits, cut }
}

/// Every word must be in the name; a whole-name match beats a prefix, which beats a word start,
/// which beats anywhere.
fn score(name: &str, words: &[String]) -> Option<u32> {
    let lower = name.to_lowercase();
    let stem = lower
        .rsplit_once('.')
        .map_or(lower.as_str(), |(stem, _)| stem);
    let mut total = 0;
    for word in words {
        let at = lower.find(word.as_str())?;
        total += if stem == word || lower == *word {
            100
        } else if at == 0 {
            60
        } else if !lower[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
        {
            40
        } else {
            20
        };
    }
    Some(total)
}

#[derive(Default)]
struct Part {
    /// The chips, in the search slot.
    chips: OnceCell<gtk::FlowBox>,
    scope: Cell<Scope>,
    kinds: RefCell<Vec<Category>>,
    /// Stops the search running now.
    cancel: RefCell<Option<Arc<AtomicBool>>>,
    /// Counts searches, so an old one's results are dropped.
    generation: Cell<u64>,
    /// The last search stopped before it had looked everywhere.
    cut: Cell<bool>,
    /// A search is under way: no rows yet doesn't mean none will come.
    running: Cell<bool>,
    /// Sources a test puts in the place of the real ones.
    #[cfg(test)]
    sources: RefCell<Option<Vec<Arc<dyn Source>>>>,
}

/// Whether a search is under way.
pub fn running(win: &Window) -> bool {
    win.part::<Part>().running.get()
}

/// Whether the search shown stopped early, so what it shows may not be all there is.
pub fn stopped_early(win: &Window) -> bool {
    win.part::<Part>().cut.get()
}

/// The search box: typing searches (`listing::reload` calls `start`), Esc clears it, and the chips under the
/// toolbar narrow it.
pub fn install(win: &Rc<Window>) {
    let chips = chips(win);
    chips.set_visible(false);
    win.search_slot.append(&chips);
    let _ = win.part::<Part>().chips.set(chips);
    let me = win.me.clone();
    win.search.connect_search_changed(move |search| {
        let Some(this) = me.upgrade() else {
            return;
        };
        if search.text().trim().is_empty() {
            stop(&this);
        }
        if !nav::navigating(&this) {
            listing::reload(&this);
        }
    });
    let me = win.me.clone();
    win.search.connect_stop_search(move |search| {
        search.set_text("");
        if let Some(this) = me.upgrade() {
            this.focus_view();
        }
    });
    win.add_action("find", |this| {
        this.search.grab_focus();
    });
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// The scope and kind chips. Changing one searches again.
fn chips(win: &Window) -> gtk::FlowBox {
    // In the window's search slot, shown only while searching. The kinds go on a line of their own when the two
    // don't fit side by side.
    let bar = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(2)
        .column_spacing(16)
        .row_spacing(10)
        .halign(gtk::Align::Start)
        .build();
    bar.add_css_class("search-chips");
    bar.set_margin_start(16);
    bar.set_margin_end(16);
    bar.set_margin_top(6);
    bar.set_margin_bottom(6);
    let label = gtk::Label::new(Some("Search in"));
    label.add_css_class("search-label");
    let scopes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    scopes.add_css_class("app-segmented");
    scopes.add_css_class("linked");
    speak::group(&scopes, "Search in");
    let mut first: Option<gtk::ToggleButton> = None;
    for (scope, label) in [(Scope::Folder, "This Folder"), (Scope::Home, "Home")] {
        let chip = gtk::ToggleButton::with_label(label);
        // Clicking a chip leaves the focus in the search box, so typing and Esc still go there.
        chip.set_focus_on_click(false);
        chip.set_active(scope == Scope::default());
        if let Some(first) = &first {
            chip.set_group(Some(first));
        } else {
            first = Some(chip.clone());
        }
        let me = win.me.clone();
        chip.connect_toggled(move |chip| {
            if chip.is_active()
                && let Some(this) = me.upgrade()
            {
                this.part::<Part>().scope.set(scope);
                again(&this);
            }
        });
        scopes.append(&chip);
    }
    let place = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    place.append(&label);
    place.append(&scopes);
    bar.append(&place);
    let kinds = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    speak::group(&kinds, "Only these kinds");
    for (kind, label) in KINDS {
        let tick = autark_common::kit::sign(TICK_SIGN, 12, |palette| &palette.on_accent);
        tick.set_visible(false);
        let face = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        face.append(&tick);
        face.append(&gtk::Label::new(Some(label)));
        let chip = gtk::ToggleButton::builder().child(&face).build();
        chip.add_css_class("kind-chip");
        speak::name(&chip, label);
        chip.set_focus_on_click(false);
        let me = win.me.clone();
        chip.connect_toggled(move |chip| {
            tick.set_visible(chip.is_active());
            let Some(this) = me.upgrade() else {
                return;
            };
            toggle(
                &mut this.part::<Part>().kinds.borrow_mut(),
                kind,
                chip.is_active(),
            );
            again(&this);
        });
        kinds.append(&chip);
    }
    bar.append(&kinds);
    // The keyboard goes to the chips themselves, not to what the box wraps them in.
    for n in 0..2 {
        if let Some(child) = bar.child_at_index(n) {
            child.set_focusable(false);
        }
    }
    bar
}

/// Adds `kind` to the chosen kinds, or takes it out.
fn toggle(kinds: &mut Vec<Category>, kind: Category, on: bool) {
    kinds.retain(|chosen| *chosen != kind);
    if on {
        kinds.push(kind);
    }
}

/// Searches again with the box's text, if there is any.
fn again(win: &Window) {
    if !win.search.text().trim().is_empty() {
        listing::reload(win);
    }
}

/// Where a search from `folder` looks.
fn root(scope: Scope, folder: &Path, home: &Path) -> PathBuf {
    match scope {
        Scope::Folder => folder.to_path_buf(),
        Scope::Home => home.to_path_buf(),
    }
}

/// What a search's worker has said that the window hasn't shown yet.
#[derive(Default)]
struct News {
    reading: Option<PathBuf>,
    hits: Vec<Hit>,
}

/// One search under way, as the window follows it.
struct Job {
    generation: u64,
    /// The listing it writes into.
    listing: Cell<u64>,
    cancelled: Arc<AtomicBool>,
    news: Arc<Mutex<News>>,
    /// Set once the list's rows are this search's.
    rows: RefCell<Option<listing::Stream>>,
    began: Instant,
    done: Cell<bool>,
}

impl Job {
    /// The window, while this search is still what it shows. Once it isn't, the walk is stopped.
    fn live(&self, win: &Weak<Window>) -> Option<Rc<Window>> {
        let win = win.upgrade();
        let live = win.clone().filter(|win| {
            win.part::<Part>().generation.get() == self.generation
                && listing::generation(win) == self.listing.get()
        });
        if live.is_none() {
            self.cancelled.store(true, Ordering::Relaxed);
            // Listed over without another search having begun: nothing is running any more.
            if let Some(win) = win
                && win.part::<Part>().generation.get() == self.generation
            {
                win.part::<Part>().running.set(false);
            }
        }
        live
    }

    /// Shows what the worker has said since the last time.
    fn beat(&self, win: &Window) {
        let News { reading, hits } =
            std::mem::take(&mut *self.news.lock().unwrap_or_else(PoisonError::into_inner));
        let slow = self.began.elapsed() >= SLOW;
        // Until there is something to show for this search, the rows there are stay.
        if self.rows.borrow().is_none() && (slow || !hits.is_empty()) {
            let rows = listing::begin_stream(win);
            self.listing.set(listing::generation(win));
            self.rows.replace(Some(rows));
            // What the search before said, that it found nothing, is not this one's.
            win.empty.root.set_visible(false);
        }
        search_page::news(win, reading.as_deref(), &hits);
        if !hits.is_empty()
            && let Some(rows) = &*self.rows.borrow()
        {
            listing::append(win, rows, hits.into_iter().map(|hit| hit.entry).collect());
        }
        if slow {
            search_page::show(win);
        }
    }
}

/// Searches for `text` from `folder`, in the scope and kinds the chips say, showing what is found as it comes.
pub fn start(win: &Window, folder: &Path, text: &str, hidden: bool) {
    let part = win.part::<Part>();
    let cancelled = Arc::new(AtomicBool::new(false));
    if let Some(previous) = part.cancel.replace(Some(cancelled.clone())) {
        previous.store(true, Ordering::Relaxed);
    }
    let generation = part.generation.get() + 1;
    part.generation.set(generation);
    part.cut.set(false);
    part.running.set(true);
    show_chips(win, true);
    views::show_where(&win.list, true);
    views::mark(win, text);
    let root = root(part.scope.get(), folder, &glib::home_dir());
    let mut query = Query::new(&root, text, hidden, &part.kinds.borrow());
    query.one_disk = part.scope.get() == Scope::Home;
    search_page::looking(win, &query.root);
    let job = Rc::new(Job {
        generation,
        listing: Cell::new(listing::generation(win)),
        cancelled: cancelled.clone(),
        news: Arc::default(),
        rows: RefCell::default(),
        began: Instant::now(),
        done: Cell::new(false),
    });
    let sources = sources();
    #[cfg(test)]
    let sources = part.sources.borrow().clone().unwrap_or(sources);
    let news = job.news.clone();
    let worker = gio::spawn_blocking(move || {
        gather_telling(&sources, &query, &cancelled, &mut |step| {
            let mut news = news.lock().unwrap_or_else(PoisonError::into_inner);
            match step {
                Step::Reading(folder) => news.reading = Some(folder.to_path_buf()),
                Step::Found(hits) => news.hits.extend(hits),
            }
        })
    });
    let (me, beating) = (win.me.clone(), job.clone());
    glib::timeout_add_local(BEAT, move || {
        if beating.done.get() {
            return glib::ControlFlow::Break;
        }
        match beating.live(&me) {
            Some(win) => {
                beating.beat(&win);
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        }
    });
    let me = win.me.clone();
    glib::spawn_future_local(async move {
        let found = worker.await;
        job.done.set(true);
        let (Ok(found), Some(win)) = (found, job.live(&me)) else {
            return;
        };
        let part = win.part::<Part>();
        part.running.set(false);
        part.cut.set(found.cut);
        // All of it, best first, in place of what came as it was found; what was picked stays picked.
        let picked: Vec<PathBuf> = win.selected().into_iter().map(|entry| entry.path).collect();
        // Only what was picked among this search's own rows: a selection left from before it goes with its rows.
        let picked = if job.rows.borrow().is_some() {
            picked
        } else {
            Vec::new()
        };
        let nothing = found.hits.is_empty();
        listing::fill(&win, found.hits.into_iter().map(|hit| hit.entry).collect());
        if nothing {
            win.empty.show(&win.location.borrow(), true, 0);
        }
        drop(job.rows.take());
        if !picked.is_empty() {
            listing::select_paths(&win, &picked);
        }
        search_page::finish(&win);
    });
}

/// The search box is empty: stops the search running, so its results don't land on the folder, and puts the
/// chips, the picture and the Where column away.
fn stop(win: &Window) {
    let part = win.part::<Part>();
    if let Some(running) = part.cancel.take() {
        running.store(true, Ordering::Relaxed);
    }
    part.generation.set(part.generation.get() + 1);
    part.running.set(false);
    search_page::dismiss(win);
    views::mark(win, "");
    show_chips(win, false);
    views::show_where(&win.list, false);
}

fn show_chips(win: &Window, show: bool) {
    if let Some(chips) = win.part::<Part>().chips.get() {
        chips.set_visible(show);
    }
    fit_slot(win);
}

/// Shows the search slot while anything in it (the chips, the Inbox's toggle) is shown. Each sets its own
/// visibility, then calls this.
pub fn fit_slot(win: &Window) {
    let mut child = win.search_slot.first_child();
    let mut any = false;
    while let Some(widget) = child {
        // Its own flag: `is_visible` would also ask the slot, which is hidden until this shows it.
        any |= widget.get_visible();
        child = widget.next_sibling();
    }
    win.search_slot.set_visible(any);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("autark-files-search-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn make(&self, files: &[&str]) {
            for file in files {
                let path = self.0.join(file);
                if let Some(name) = file.strip_suffix('/') {
                    std::fs::create_dir_all(self.0.join(name)).unwrap();
                } else {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, "").unwrap();
                }
            }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn paths(hits: &[Hit], root: &Path) -> Vec<String> {
        hits.iter()
            .map(|hit| {
                hit.entry
                    .path
                    .strip_prefix(root)
                    .unwrap()
                    .display()
                    .to_string()
            })
            .collect()
    }

    fn find(root: &Path, text: &str, hidden: bool, kinds: &[Category]) -> Vec<Hit> {
        let query = Query::new(root, text, hidden, kinds);
        gather(&sources(), &query, &AtomicBool::new(false)).hits
    }

    #[test]
    fn scores_rank_whole_names_first() {
        let words = |query: &str| {
            query
                .split_whitespace()
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
        };
        assert_eq!(score("README.md", &words("readme")), Some(100));
        assert!(
            score("readme-old.md", &words("readme")) > score("old-readme.md", &words("readme"))
        );
        assert!(score("old-readme.md", &words("readme")) > score("oldreadme.md", &words("readme")));
        assert_eq!(score("notes.md", &words("readme")), None);
        assert_eq!(
            score("tax 2026 receipts.pdf", &words("receipts 2026")),
            Some(80)
        );
    }

    #[test]
    fn walks_breadth_first_and_each_hit_knows_its_folder() {
        let temp = Temp::new("walk");
        temp.make(&["a/b/plan.md", "plan.md", "a/other.txt", "a/plans/"]);
        let hits = find(&temp.0, "plan", false, &[]);
        assert_eq!(paths(&hits, &temp.0), ["plan.md", "a/b/plan.md", "a/plans"]);
        assert_eq!(
            hits[1].entry.path.parent(),
            Some(temp.0.join("a/b").as_path())
        );
    }

    #[test]
    fn hidden_things_stay_hidden_as_the_folders_show_them() {
        let temp = Temp::new("hidden");
        temp.make(&[
            "plan.md",
            ".git/plan",
            "app/target/plan.txt",
            "app/node_modules/plan/index.js",
            "listed/plan.md",
            "plan.md~",
            "app/src/plan.rs",
        ]);
        std::fs::write(temp.0.join(".hidden"), "listed\n").unwrap();
        let shown = find(&temp.0, "plan", false, &[]);
        assert_eq!(paths(&shown, &temp.0), ["plan.md", "app/src/plan.rs"]);
        let all = find(&temp.0, "plan", true, &[]);
        assert_eq!(all.len(), 7);
    }

    #[test]
    fn kinds_narrow_what_is_found() {
        let temp = Temp::new("kinds");
        temp.make(&[
            "trip/",
            "trip.jpg",
            "trip.pdf",
            "trip.tar.gz",
            "trip.mp3",
            "trip.rs",
        ]);
        let only = |kinds: &[Category]| {
            let mut found = paths(&find(&temp.0, "trip", false, kinds), &temp.0);
            found.sort();
            found
        };
        assert_eq!(only(&[Category::Folder]), ["trip"]);
        assert_eq!(
            only(&[Category::Image, Category::Document]),
            ["trip.jpg", "trip.pdf"]
        );
        assert_eq!(only(&[Category::Archive]), ["trip.tar.gz"]);
        assert_eq!(only(&[]).len(), 6);
        let mut kinds = vec![Category::Image];
        toggle(&mut kinds, Category::Audio, true);
        toggle(&mut kinds, Category::Image, false);
        assert_eq!(kinds, [Category::Audio]);
    }

    #[test]
    fn the_scope_is_the_folder_or_home() {
        let (folder, home) = (
            Path::new("/home/me/Documents/Projects"),
            Path::new("/home/me"),
        );
        assert_eq!(root(Scope::Folder, folder, home), folder);
        assert_eq!(root(Scope::Home, folder, home), home);
    }

    /// A source that finds what it is given, as `plocate` would: anywhere, hidden or not, some twice. It covers
    /// every root when `covers` is set, as `plocate` does what its database holds.
    struct Fake(Vec<(PathBuf, u32)>, bool);

    impl Source for Fake {
        fn find(&self, _query: &Query, _cancelled: &AtomicBool) -> Found {
            Found {
                hits: self
                    .0
                    .iter()
                    .filter_map(|(path, score)| Some(Hit::new(Entry::read(path)?, *score)))
                    .collect(),
                cut: false,
            }
        }

        fn covers(&self, _root: &Path) -> bool {
            self.1
        }
    }

    #[test]
    fn sources_are_merged_and_kept_to_the_scope_kinds_and_hidden_rule() {
        let temp = Temp::new("sources");
        temp.make(&[
            "home/Documents/plan.md",
            "home/.cache/plan",
            "home/plan-photo.jpg",
            "elsewhere/plan.md",
        ]);
        let home = temp.0.join("home");
        let fake = Fake(
            vec![
                (home.join("plan-photo.jpg"), 40),
                (home.join("Documents/plan.md"), 50),
                (home.join(".cache/plan"), 100),
                (temp.0.join("elsewhere/plan.md"), 100),
            ],
            false,
        );
        let sources: Vec<Arc<dyn Source>> = vec![Arc::new(fake), Arc::new(Walk)];
        let query = Query::new(&home, "plan", false, &[]);
        let hits = gather(&sources, &query, &AtomicBool::new(false)).hits;
        // Each once, with the walk's better scores; nothing hidden or outside home.
        assert_eq!(paths(&hits, &home), ["Documents/plan.md", "plan-photo.jpg"]);
        assert_eq!(hits[0].score, 100);
        assert_eq!(
            hits[0].entry.path.parent(),
            Some(home.join("Documents").as_path())
        );
        let query = Query::new(&home, "plan", false, &[Category::Image]);
        assert_eq!(
            paths(
                &gather(&sources, &query, &AtomicBool::new(false)).hits,
                &home
            ),
            ["plan-photo.jpg"]
        );
    }

    #[test]
    fn a_cancelled_search_finds_nothing_more() {
        let temp = Temp::new("cancel");
        temp.make(&["plan.md"]);
        let query = Query::new(&temp.0, "plan", false, &[]);
        assert!(
            gather(&sources(), &query, &AtomicBool::new(true))
                .hits
                .is_empty()
        );
    }

    #[test]
    fn a_source_that_covers_the_root_saves_the_walk() {
        let temp = Temp::new("covers");
        temp.make(&["plan.md", "Documents/plan notes.md"]);
        let indexed = Fake(vec![(temp.0.join("Documents/plan notes.md"), 60)], true);
        let sources: Vec<Arc<dyn Source>> = vec![Arc::new(indexed), Arc::new(Walk)];
        let query = Query::new(&temp.0, "Plan", false, &[]);
        // The index has no plan.md yet, and the walk that would find it isn't asked.
        let hits = gather(&sources, &query, &AtomicBool::new(false)).hits;
        assert_eq!(paths(&hits, &temp.0), ["Documents/plan notes.md"]);
        let partial = Fake(vec![(temp.0.join("Documents/plan notes.md"), 60)], false);
        let sources: Vec<Arc<dyn Source>> = vec![Arc::new(partial), Arc::new(Walk)];
        let hits = gather(&sources, &query, &AtomicBool::new(false)).hits;
        assert_eq!(
            paths(&hits, &temp.0),
            ["plan.md", "Documents/plan notes.md"]
        );
    }

    #[test]
    fn a_search_shows_at_most_its_cap() {
        let temp = Temp::new("cap");
        let many: Vec<String> = (0..MAX_RESULTS + 50)
            .map(|n| format!("plan-{n}.txt"))
            .collect();
        temp.make(&many.iter().map(String::as_str).collect::<Vec<_>>());
        let query = Query::new(&temp.0, "plan", false, &[]);
        let found = gather(&sources(), &query, &AtomicBool::new(false));
        assert_eq!(found.hits.len(), MAX_RESULTS);
        // It says so, rather than look like all there is.
        assert!(found.cut);
        let temp = Temp::new("not-cut");
        temp.make(&["plan.md"]);
        let query = Query::new(&temp.0, "plan", false, &[]);
        assert!(!gather(&sources(), &query, &AtomicBool::new(false)).cut);
    }

    #[test]
    fn a_home_search_stays_on_its_disk() {
        // /sys/fs/cgroup is its own file system wherever cgroups are mounted; without that, nothing to see.
        let (root, mount) = (Path::new("/sys/fs"), Path::new("/sys/fs/cgroup"));
        let device = |path: &Path| std::fs::metadata(path).map(|meta| meta.dev()).ok();
        if device(root).is_none() || device(root) == device(mount) {
            return;
        }
        let mut query = Query::new(root, "cgroup.procs", true, &[]);
        assert!(
            !walk(&query, &AtomicBool::new(false), &mut |_| {})
                .hits
                .is_empty()
        );
        query.one_disk = true;
        assert!(
            walk(&query, &AtomicBool::new(false), &mut |_| {})
                .hits
                .is_empty()
        );
    }

    #[test]
    fn a_walk_says_what_it_reads_and_finds_as_it_goes() {
        let temp = Temp::new("steps");
        temp.make(&["plan.md", "a/plan b.md"]);
        let query = Query::new(&temp.0, "plan", false, &[]);
        let mut said = Vec::new();
        walk(&query, &AtomicBool::new(false), &mut |step| match step {
            Step::Reading(folder) => said.push(folder.display().to_string()),
            Step::Found(hits) => said.extend(paths(&hits, &temp.0)),
        });
        let root = temp.0.display().to_string();
        let under = temp.0.join("a").display().to_string();
        assert_eq!(said, [&root, "plan.md", &under, "a/plan b.md"]);
    }

    #[test]
    fn what_is_told_along_the_way_is_what_the_search_keeps() {
        let temp = Temp::new("told");
        let many: Vec<String> = (0..MAX_RESULTS + 50)
            .map(|n| format!("plan-{n}.txt"))
            .collect();
        temp.make(&many.iter().map(String::as_str).collect::<Vec<_>>());
        temp.make(&[".cache/plan"]);
        // A source that finds one the walk will find too, and one that is hidden.
        let fake = Fake(
            vec![
                (temp.0.join("plan-1.txt"), 40),
                (temp.0.join(".cache/plan"), 100),
            ],
            false,
        );
        let sources: Vec<Arc<dyn Source>> = vec![Arc::new(fake), Arc::new(Walk)];
        let query = Query::new(&temp.0, "plan", false, &[]);
        let mut told = Vec::new();
        let mut times = 0;
        let found = gather_telling(&sources, &query, &AtomicBool::new(false), &mut |step| {
            if let Step::Found(hits) = step {
                times += 1;
                told.extend(paths(&hits, &temp.0));
            }
        });
        assert!(times > 2, "in pieces, not all at once: {times}");
        assert_eq!(told.len(), MAX_RESULTS);
        assert_eq!(found.hits.len(), MAX_RESULTS);
        assert!(found.cut);
        told.sort();
        told.dedup();
        assert_eq!(told.len(), MAX_RESULTS, "each once");
        assert!(!told.iter().any(|path| path.starts_with(".cache")));
    }

    #[test]
    fn a_walk_stops_after_a_hundred_thousand_items_and_says_so() {
        assert_eq!((MAX_VISITED, MAX_RESULTS), (100_000, 300));
        let temp = Temp::new("visited");
        for n in 0..=MAX_VISITED {
            std::fs::File::create(temp.0.join(format!("{n}"))).unwrap();
        }
        let query = Query::new(&temp.0, "plan", false, &[]);
        let found = gather(&sources(), &query, &AtomicBool::new(false));
        assert!(found.hits.is_empty());
        assert!(found.cut);
    }

    /// A search that finds one file, waits until it is let go, then finds another.
    struct Gate {
        early: PathBuf,
        late: PathBuf,
        open: AtomicBool,
        /// Whether it had been cancelled when it was let go.
        cancelled: AtomicBool,
        over: AtomicBool,
    }

    impl Gate {
        fn new(folder: &Path) -> Arc<Self> {
            Arc::new(Self {
                early: folder.join("early.txt"),
                late: folder.join("late.txt"),
                open: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
                over: AtomicBool::new(false),
            })
        }
    }

    impl Source for Gate {
        fn find(&self, query: &Query, cancelled: &AtomicBool) -> Found {
            self.find_telling(query, cancelled, &mut |_| {})
        }

        fn find_telling(
            &self,
            _query: &Query,
            cancelled: &AtomicBool,
            tell: &mut dyn FnMut(Step<'_>),
        ) -> Found {
            let hit = |path: &Path| Hit::new(Entry::read(path).unwrap(), 1);
            tell(Step::Found(vec![hit(&self.early)]));
            let end = Instant::now() + Duration::from_secs(20);
            while !self.open.load(Ordering::Relaxed) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.cancelled
                .store(cancelled.load(Ordering::Relaxed), Ordering::Relaxed);
            tell(Step::Found(vec![hit(&self.late)]));
            self.over.store(true, Ordering::Relaxed);
            Found {
                hits: vec![hit(&self.early), hit(&self.late)],
                cut: false,
            }
        }

        fn covers(&self, _root: &Path) -> bool {
            true
        }
    }

    fn until(done: impl Fn() -> bool) -> bool {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(5);
        while !done() && Instant::now() < end {
            context.iteration(false);
        }
        done()
    }

    fn spin(for_: Duration) {
        let end = Instant::now() + for_;
        until(|| Instant::now() >= end);
    }

    fn rows(win: &Window) -> Vec<String> {
        (0..win.store.n_items())
            .filter_map(|n| win.store.item(n).as_ref().and_then(views::entry_of))
            .map(|entry| entry.name)
            .collect()
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn results_come_as_they_are_found_and_none_land_once_the_search_is_left() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        let folder = home.join("search-test");
        std::fs::create_dir_all(folder.join("other")).unwrap();
        for name in ["early.txt", "late.txt"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.SearchTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = crate::App::new(crate::state::State::load());
        let at = crate::nav::Location::Folder(folder.clone());
        let win = Window::new(&app, &shared, at);
        win.window.present();
        let settings = gtk::Settings::default().unwrap();
        settings.set_gtk_enable_animations(true);
        assert!(until(|| rows(&win).len() == 3));
        let search = |gate: Option<&Arc<Gate>>, text: &str| {
            let sources = gate.map(|gate| vec![gate.clone() as Arc<dyn Source>]);
            win.part::<Part>().sources.replace(sources);
            win.search.set_text(text);
        };

        // The first find is a row while the search goes on; the picture only comes once it has been half a second.
        let gate = Gate::new(&folder);
        let typed = Instant::now();
        search(Some(&gate), "a");
        assert!(until(|| rows(&win) == ["early.txt"]));
        assert!(running(&win));
        assert!(!win.empty.root.is_visible());
        assert_eq!(search_page::shown(&win), (false, false));
        assert!(until(|| search_page::shown(&win).0));
        assert!(typed.elapsed() >= SLOW);
        assert!(until(|| search_page::shown(&win).1));
        // Nothing moves while the window is away, or under Reduce motion.
        win.window.set_visible(false);
        assert!(until(|| !search_page::shown(&win).1));
        win.window.set_visible(true);
        assert!(until(|| search_page::shown(&win).1));
        settings.set_gtk_enable_animations(false);
        assert!(until(|| !search_page::shown(&win).1));
        settings.set_gtk_enable_animations(true);
        // At the end everything is there and the picture has gone.
        gate.open.store(true, Ordering::Relaxed);
        assert!(until(|| !running(&win)));
        assert_eq!(rows(&win), ["early.txt", "late.txt"]);
        assert!(!stopped_early(&win));
        assert!(until(|| !search_page::shown(&win).0));

        // A new query cancels the one before, and what that finds afterwards lands nowhere.
        let gate = Gate::new(&folder);
        search(Some(&gate), "b");
        assert!(until(|| rows(&win) == ["early.txt"]));
        search(None, "other");
        assert!(until(|| rows(&win) == ["other"]));
        gate.open.store(true, Ordering::Relaxed);
        assert!(until(|| gate.over.load(Ordering::Relaxed)));
        spin(BEAT * 3);
        assert!(gate.cancelled.load(Ordering::Relaxed));
        assert_eq!(rows(&win), ["other"]);

        // So does leaving the folder.
        let gate = Gate::new(&folder);
        search(Some(&gate), "c");
        assert!(until(|| rows(&win) == ["early.txt"]));
        assert!(until(|| search_page::shown(&win).0));
        let there = crate::nav::Location::Folder(folder.join("other"));
        crate::nav::go(&win, there, true);
        assert!(!running(&win));
        assert!(!search_page::shown(&win).0);
        gate.open.store(true, Ordering::Relaxed);
        assert!(until(|| gate.over.load(Ordering::Relaxed)));
        spin(BEAT * 3);
        assert!(gate.cancelled.load(Ordering::Relaxed));
        assert!(rows(&win).is_empty(), "{:?}", rows(&win));
        win.window.destroy();
    }
}
