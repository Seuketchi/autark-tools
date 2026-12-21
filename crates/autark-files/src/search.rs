//! Search: names under the folder shown or under home, as the scope chip says, of the kinds the kind chips say.
//! The chips sit in the window's search slot while there is text in the box. What is found comes from the
//! sources (`Source`), asked in turn: `plocate` (M7-04) and Recoll (M7-07) will come first, and the name walk
//! last, unless a source before it covers the whole scope. Hidden things stay hidden as the folders show them
//! (`tidy`), unless Show Hidden is on. The sources run on a worker thread; a new search, an emptied box or
//! leaving the folder (which empties it) cancels the one before. Nothing runs at rest.
//! With `autark-ai` on, a looser set of candidates also goes to Jev, which ranks them by meaning
//! (`org.autark.AI1.RankFor`); with it off or missing, the code's own ranking stands.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::entry::{Category, Entry};
use crate::menus::Ctx;
use crate::window::Window;
use crate::{listing, nav, tidy, views};

pub const ACTIONS: &[&str] = &["find"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[("find", &["<Control>f"])];
pub const KEYS: &[(&str, &str)] = &[];

#[zbus::proxy(
    interface = "org.autark.AI1",
    default_service = "org.autark.AI1",
    default_path = "/org/autark/AI1"
)]
trait Ai {
    fn rank_for(&self, source: &str, query: &str, items: &[String]) -> zbus::Result<Vec<f64>>;
}

/// Stops a walk through a huge tree.
const MAX_VISITED: usize = 100_000;
/// How many name matches a search shows at most.
const MAX_RESULTS: usize = 300;
/// How many looser candidates (score 0) a search keeps for Jev; it ranks no more than this.
const MAX_LOOSE: usize = RANKED;
/// How many candidates Jev ranks at most, and the score it takes to stay in the results.
const RANKED: usize = 40;
const RELEVANT: f64 = 0.3;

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
    /// What was typed, as it was, for a source that takes the text whole.
    pub text: String,
    /// The words, lower case: every one must be in a name.
    pub words: Vec<String>,
    /// Show Hidden: hidden things are found too.
    pub hidden: bool,
    /// Only these kinds; all when empty.
    pub kinds: Vec<Category>,
    /// Also names holding any one word, as candidates for Jev (score 0).
    pub loose: bool,
    /// Stay on the root's disk, as `find -xdev` does: a home search doesn't go into mounted drives.
    pub one_disk: bool,
}

impl Query {
    pub fn new(root: &Path, text: &str, hidden: bool, kinds: &[Category], loose: bool) -> Self {
        Self {
            root: root.to_path_buf(),
            text: text.to_owned(),
            words: text.split_whitespace().map(str::to_lowercase).collect(),
            hidden,
            kinds: kinds.to_vec(),
            loose,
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
    /// How well the name matches: higher is better. Candidates only Jev would keep score 0.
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
    fn find(&self, query: &Query, cancelled: &AtomicBool) -> Vec<Hit>;

    /// Whether this source finds everything under `root` the walk would, so the sources after it needn't be asked.
    fn covers(&self, root: &Path) -> bool;
}

/// Walking the folders, breadth first, so nearer matches come first.
pub struct Walk;

impl Source for Walk {
    fn find(&self, query: &Query, cancelled: &AtomicBool) -> Vec<Hit> {
        walk(query, cancelled)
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
pub fn gather(sources: &[Arc<dyn Source>], query: &Query, cancelled: &AtomicBool) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut at: HashMap<PathBuf, usize> = HashMap::new();
    let mut rules = Rules::default();
    for source in sources {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        for hit in source.find(query, cancelled) {
            if !hit.entry.path.starts_with(&query.root)
                || !query.wants(&hit.entry)
                || (!query.hidden && rules.hidden(&query.root, &hit.entry))
            {
                continue;
            }
            match at.get(&hit.entry.path) {
                Some(&n) => hits[n].score = hits[n].score.max(hit.score),
                None => {
                    at.insert(hit.entry.path.clone(), hits.len());
                    hits.push(hit);
                }
            }
        }
        if source.covers(&query.root) {
            break;
        }
    }
    // Stable: equal scores keep the order they were found in, nearest first.
    hits.sort_by_key(|hit| std::cmp::Reverse(hit.score));
    let (mut named, mut loose) = (0, 0);
    hits.retain(|hit| {
        let count = if hit.score > 0 {
            &mut named
        } else {
            &mut loose
        };
        *count += 1;
        *count
            <= if hit.score > 0 {
                MAX_RESULTS
            } else {
                MAX_LOOSE
            }
    });
    hits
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
/// matches, keeping up to `MAX_LOOSE` candidates on the way, or after `MAX_VISITED` items.
fn walk(query: &Query, cancelled: &AtomicBool) -> Vec<Hit> {
    if query.words.is_empty() {
        return Vec::new();
    }
    let disk = std::fs::metadata(&query.root).map(|meta| meta.dev()).ok();
    let mut hits = Vec::new();
    let mut queue = VecDeque::from([query.root.clone()]);
    let (mut visited, mut named, mut loose) = (0, 0, 0);
    'walk: while let Some(dir) = queue.pop_front() {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Ok(items) = std::fs::read_dir(&dir) else {
            continue;
        };
        let rule = (!query.hidden).then(|| tidy::Rule::of(&dir));
        for item in items.flatten() {
            visited += 1;
            if visited > MAX_VISITED || named >= MAX_RESULTS {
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
            let score = score(&name, &query.words).or_else(|| {
                let lower = name.to_lowercase();
                (query.loose && query.words.iter().any(|word| lower.contains(word.as_str())))
                    .then_some(0)
            });
            if let Some(score) = score
                && (score > 0 || loose < MAX_LOOSE)
                && let Some(entry) = Entry::read(&item.path())
                && query.wants(&entry)
            {
                if score > 0 {
                    named += 1;
                } else {
                    loose += 1;
                }
                hits.push(Hit::new(entry, score));
            }
            if is_dir && !(query.one_disk && item.metadata().map(|meta| meta.dev()).ok() != disk) {
                queue.push_back(item.path());
            }
        }
    }
    hits.sort_by_key(|hit| std::cmp::Reverse(hit.score));
    hits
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

/// Reorders `hits` by Jev's scores, dropping candidates it finds unrelated. `None` when
/// `autark-ai` is off or not running, so the caller keeps the code's order.
pub async fn rank(query: &str, root: &Path, hits: &[Hit]) -> Option<Vec<Hit>> {
    let candidates: Vec<&Hit> = hits.iter().take(RANKED).collect();
    let items: Vec<String> = candidates
        .iter()
        .map(|hit| {
            hit.entry
                .path
                .strip_prefix(root)
                .unwrap_or(&hit.entry.path)
                .display()
                .to_string()
        })
        .collect();
    let connection = zbus::Connection::session().await.ok()?;
    let scores = AiProxy::new(&connection)
        .await
        .ok()?
        .rank_for("files", query, &items)
        .await
        .ok()?;
    if scores.len() != candidates.len() {
        return None;
    }
    let mut ranked: Vec<(f64, Hit)> = candidates
        .into_iter()
        .cloned()
        .zip(scores)
        .map(|(hit, score)| (score, hit))
        .filter(|(score, hit)| *score >= RELEVANT || hit.score > 0)
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<Hit> = ranked.into_iter().map(|(_, hit)| hit).collect();
    // Name matches Jev never saw keep their place after the ranked ones.
    out.extend(
        hits.iter()
            .skip(RANKED)
            .filter(|hit| hit.score > 0)
            .cloned(),
    );
    Some(out)
}

/// Drops the candidates only Jev could have kept.
pub fn named(hits: Vec<Hit>) -> Vec<Hit> {
    hits.into_iter().filter(|hit| hit.score > 0).collect()
}

#[derive(Default)]
struct Part {
    /// The chips, in the search slot.
    chips: OnceCell<gtk::Box>,
    scope: Cell<Scope>,
    kinds: RefCell<Vec<Category>>,
    /// Stops the search running now.
    cancel: RefCell<Option<Arc<AtomicBool>>>,
    /// Counts searches, so an old one's results are dropped.
    generation: Cell<u64>,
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
fn chips(win: &Window) -> gtk::Box {
    // In the window's search slot, shown only while searching.
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    bar.add_css_class("search-chips");
    bar.set_margin_start(16);
    bar.set_margin_end(16);
    bar.set_margin_top(6);
    bar.set_margin_bottom(6);
    let scopes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    scopes.add_css_class("app-segmented");
    scopes.add_css_class("linked");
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
    bar.append(&scopes);
    let kinds = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    kinds.add_css_class("app-segmented");
    kinds.add_css_class("linked");
    for (kind, label) in KINDS {
        let chip = gtk::ToggleButton::with_label(label);
        chip.set_focus_on_click(false);
        let me = win.me.clone();
        chip.connect_toggled(move |chip| {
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

/// Searches for `text` from `folder`, in the scope and kinds the chips say, showing what is found as it comes.
pub fn start(win: &Window, folder: &Path, text: &str, hidden: bool) {
    let part = win.part::<Part>();
    let cancelled = Arc::new(AtomicBool::new(false));
    if let Some(previous) = part.cancel.replace(Some(cancelled.clone())) {
        previous.store(true, Ordering::Relaxed);
    }
    let generation = part.generation.get() + 1;
    part.generation.set(generation);
    show_chips(win, true);
    views::show_where(&win.list, true);
    let root = root(part.scope.get(), folder, &glib::home_dir());
    let mut query = Query::new(&root, text, hidden, &part.kinds.borrow(), true);
    query.one_disk = part.scope.get() == Scope::Home;
    let me = win.me.clone();
    glib::spawn_future_local(async move {
        let looking = query.clone();
        let Ok(hits) = gio::spawn_blocking(move || gather(&sources(), &looking, &cancelled)).await
        else {
            return;
        };
        let current = |me: &Weak<Window>| {
            me.upgrade()
                .filter(|this| this.part::<Part>().generation.get() == generation)
        };
        let show = |this: &Window, hits: Vec<Hit>| {
            listing::fill(this, hits.into_iter().map(|hit| hit.entry).collect());
        };
        // The code's matches first; Jev's order replaces them if it answers.
        let Some(this) = current(&me) else { return };
        show(&this, named(hits.clone()));
        drop(this);
        if let Some(ranked) = rank(&query.text, &query.root, &hits).await
            && let Some(this) = current(&me)
        {
            show(&this, ranked);
        }
    });
}

/// The search box is empty: stops the search running, so its results don't land on the folder, and puts the
/// chips and the Where column away.
fn stop(win: &Window) {
    let part = win.part::<Part>();
    if let Some(running) = part.cancel.take() {
        running.store(true, Ordering::Relaxed);
    }
    part.generation.set(part.generation.get() + 1);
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
        let query = Query::new(root, text, hidden, kinds, false);
        gather(&sources(), &query, &AtomicBool::new(false))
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
        let query = Query::new(&temp.0, "plan other", false, &[], true);
        let loose = gather(&sources(), &query, &AtomicBool::new(false));
        assert_eq!(loose.iter().filter(|hit| hit.score == 0).count(), 4);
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
        fn find(&self, _query: &Query, _cancelled: &AtomicBool) -> Vec<Hit> {
            self.0
                .iter()
                .filter_map(|(path, score)| Some(Hit::new(Entry::read(path)?, *score)))
                .collect()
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
        let query = Query::new(&home, "plan", false, &[], false);
        let hits = gather(&sources, &query, &AtomicBool::new(false));
        // Each once, with the walk's better scores; nothing hidden or outside home.
        assert_eq!(paths(&hits, &home), ["Documents/plan.md", "plan-photo.jpg"]);
        assert_eq!(hits[0].score, 100);
        assert_eq!(
            hits[0].entry.path.parent(),
            Some(home.join("Documents").as_path())
        );
        let query = Query::new(&home, "plan", false, &[Category::Image], false);
        assert_eq!(
            paths(&gather(&sources, &query, &AtomicBool::new(false)), &home),
            ["plan-photo.jpg"]
        );
    }

    #[test]
    fn a_cancelled_search_finds_nothing_more() {
        let temp = Temp::new("cancel");
        temp.make(&["plan.md"]);
        let query = Query::new(&temp.0, "plan", false, &[], false);
        assert!(gather(&sources(), &query, &AtomicBool::new(true)).is_empty());
    }

    #[test]
    fn a_source_that_covers_the_root_saves_the_walk() {
        let temp = Temp::new("covers");
        temp.make(&["plan.md", "Documents/plan notes.md"]);
        let indexed = Fake(vec![(temp.0.join("Documents/plan notes.md"), 60)], true);
        let sources: Vec<Arc<dyn Source>> = vec![Arc::new(indexed), Arc::new(Walk)];
        let query = Query::new(&temp.0, "Plan", false, &[], false);
        assert_eq!(query.text, "Plan");
        // The index has no plan.md yet, and the walk that would find it isn't asked.
        let hits = gather(&sources, &query, &AtomicBool::new(false));
        assert_eq!(paths(&hits, &temp.0), ["Documents/plan notes.md"]);
        let partial = Fake(vec![(temp.0.join("Documents/plan notes.md"), 60)], false);
        let sources: Vec<Arc<dyn Source>> = vec![Arc::new(partial), Arc::new(Walk)];
        let hits = gather(&sources, &query, &AtomicBool::new(false));
        assert_eq!(
            paths(&hits, &temp.0),
            ["plan.md", "Documents/plan notes.md"]
        );
    }

    #[test]
    fn loose_candidates_leave_room_for_name_matches() {
        let temp = Temp::new("cap");
        let many: Vec<String> = (0..MAX_RESULTS + 50)
            .map(|n| format!("plan-{n}.txt"))
            .collect();
        temp.make(&many.iter().map(String::as_str).collect::<Vec<_>>());
        temp.make(&["deeper/plan notes.md"]);
        let query = Query::new(&temp.0, "plan notes", false, &[], true);
        let hits = gather(&sources(), &query, &AtomicBool::new(false));
        assert_eq!(
            paths(&named(hits.clone()), &temp.0),
            ["deeper/plan notes.md"]
        );
        assert!(hits.iter().filter(|hit| hit.score == 0).count() <= MAX_LOOSE);
    }

    #[test]
    fn a_home_search_stays_on_its_disk() {
        // /sys/fs/cgroup is its own file system wherever cgroups are mounted; without that, nothing to see.
        let (root, mount) = (Path::new("/sys/fs"), Path::new("/sys/fs/cgroup"));
        let device = |path: &Path| std::fs::metadata(path).map(|meta| meta.dev()).ok();
        if device(root).is_none() || device(root) == device(mount) {
            return;
        }
        let mut query = Query::new(root, "cgroup.procs", true, &[], false);
        assert!(!walk(&query, &AtomicBool::new(false)).is_empty());
        query.one_disk = true;
        assert!(walk(&query, &AtomicBool::new(false)).is_empty());
    }
}
