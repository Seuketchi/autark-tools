//! The tidy report (FILES-18): the loose things at the top of home, each with a suggested place in the PARA-lite
//! layout (`Documents/{Projects,Areas,Resources,Archive}`, the XDG folders as they are, code where it is). It only
//! suggests: each move is the user's, one at a time, asked first, through `edit::perform` (so Undo works) and
//! behind `code::guard`.
//!
//! It goes by names and kinds only, and never opens a file. Names that look like secrets are left out entirely.
//! Repos, the folders that hold them, the standard folders, links and anything hidden are never suggested.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};

use crate::entry::{self, Category, Entry};
use crate::menus::{Ctx, Section};
use crate::nav::{self, Location};
use crate::ops::Op;
use crate::window::Window;
use crate::{code, dialog, edit, icons, listing, page, speak, tidy};

pub const ACTIONS: &[&str] = &["tidy-report"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// How many things the top of home aims to show.
const GOAL: usize = 12;
/// How many suggestions the report lists; the rest are counted.
const MOST: usize = 200;
/// How many folders inside one loose folder are looked through for a repo; one too big to look through stays.
const LOOKED: usize = 5_000;

/// Folders at the top of home that are the layout itself, or that apps and tools find by name: never suggested.
const KEPT: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Music",
    "Pictures",
    "Public",
    "Templates",
    "Videos",
    "Notes",
    "Apps",
    "Applications",
    "code",
    "work",
    "projects",
    "actions-runner",
    "sdk",
    "snap",
    "bin",
    "go",
];

/// What apps and installers end in.
const APPS: &[&str] = &[
    ".appimage",
    ".deb",
    ".rpm",
    ".run",
    ".flatpakref",
    ".flatpak",
];

/// Whether `name` may be a secret: such a thing is left out of the report entirely.
pub fn secret(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "luks",
        ".env",
        "private",
        "id_rsa",
        "id_ed25519",
    ]
    .iter()
    .any(|part| name.contains(part))
        || [
            ".ovpn", ".key", ".pem", ".p12", ".pfx", ".kdbx", ".gpg", ".asc", ".age", ".enc",
        ]
        .iter()
        .any(|end| name.ends_with(end))
}

/// One thing to move, and where.
#[derive(Clone, Debug)]
pub struct Suggestion {
    pub entry: Entry,
    /// The folder it would go into.
    pub to: PathBuf,
    /// Why there, in a few words.
    pub why: String,
}

/// The report: how many things home shows, and what could move.
#[derive(Debug, Default)]
pub struct Report {
    pub shown: usize,
    /// At most `MOST`.
    pub suggestions: Vec<Suggestion>,
    /// How many more there were.
    pub more: usize,
}

/// The two leading words of a name (`my-room` of `my-room-3d.html`), which loose things of one project share.
fn project_of(name: &str) -> Option<String> {
    let stem = name.split('.').next().unwrap_or(name).to_lowercase();
    let words: Vec<&str> = stem
        .split(['-', '_', ' '])
        .filter(|word| !word.is_empty())
        .collect();
    match words.as_slice() {
        [first, second, ..] if first.len() > 1 && second.len() > 1 => {
            Some(format!("{first}-{second}"))
        }
        _ => None,
    }
}

/// What `home`'s top holds that could move, and where to. Repos and worktrees, and folders that hold one or are
/// too big to look through (`looked` folders each, `code::holds_repo`), stay. Reads names and stats only, and
/// nothing about a secret-looking name but the name. Blocks: run it on a worker.
pub fn report(home: &Path, looked: usize) -> Report {
    report_keeping(home, looked, &user_folders())
}

/// [`report`] with the XDG folders given.
fn report_keeping(home: &Path, looked: usize, folders: &[PathBuf]) -> Report {
    let Ok(items) = std::fs::read_dir(home) else {
        return Report::default();
    };
    let rule = tidy::Rule::of(home);
    let mut shown = 0;
    let mut loose: Vec<Entry> = Vec::new();
    for item in items.flatten() {
        let name = item.file_name();
        let text = name.to_string_lossy();
        // A secret is counted by its name alone (a folder named like a build folder isn't one), then left be.
        if secret(&text) {
            shown += usize::from(!rule.hides_name(&name, false));
            continue;
        }
        let is_dir = item.file_type().is_ok_and(|kind| kind.is_dir());
        if rule.hides_name(&name, is_dir) {
            continue;
        }
        shown += 1;
        let path = item.path();
        if KEPT.contains(&text.as_ref()) || holds_user_folder(&path, folders) {
            continue;
        }
        if is_dir && code::holds_repo(&path, looked) != Some(false) {
            continue;
        }
        // Read by its name and its stat: never opened, so a FIFO or a slow file doesn't stop it.
        let Some(entry) = Entry::read(&path) else {
            continue;
        };
        if entry.link || entry.special || entry.broken {
            continue;
        }
        loose.push(entry);
    }
    let mut projects: HashMap<String, usize> = HashMap::new();
    for entry in &loose {
        if let Some(project) = project_of(&entry.name) {
            *projects.entry(project).or_default() += 1;
        }
    }
    let docs = home.join("Documents");
    let mut suggestions: Vec<Suggestion> = loose
        .into_iter()
        .map(|entry| {
            let (to, why) = place(home, &docs, &entry, &projects);
            Suggestion { entry, to, why }
        })
        .collect();
    // Files first: a folder's move is the riskier one (something may use its path).
    suggestions.sort_by(|a, b| {
        a.entry
            .is_dir
            .cmp(&b.entry.is_dir)
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| entry::natural(&a.entry.name, &b.entry.name))
    });
    let more = suggestions.len().saturating_sub(MOST);
    suggestions.truncate(MOST);
    Report {
        shown,
        suggestions,
        more,
    }
}

/// Whether `path` is one of `folders` or has one inside, as written or once links are followed.
fn holds_user_folder(path: &Path, folders: &[PathBuf]) -> bool {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    folders.iter().any(|folder| {
        folder.starts_with(path)
            || folder
                .canonicalize()
                .is_ok_and(|folder| folder.starts_with(&resolved))
    })
}

/// The folders the desktop finds by their role (XDG), whatever their names.
fn user_folders() -> Vec<PathBuf> {
    use glib::UserDirectory as Kind;
    [
        Kind::Desktop,
        Kind::Documents,
        Kind::Downloads,
        Kind::Music,
        Kind::Pictures,
        Kind::PublicShare,
        Kind::Templates,
        Kind::Videos,
    ]
    .into_iter()
    .filter_map(glib::user_special_dir)
    .collect()
}

/// Where `entry` goes, and why.
fn place(
    home: &Path,
    docs: &Path,
    entry: &Entry,
    projects: &HashMap<String, usize>,
) -> (PathBuf, String) {
    let lower = entry.name.to_lowercase();
    if !entry.is_dir && APPS.iter().any(|end| lower.ends_with(end)) {
        return (home.join("Apps"), "An app or an installer".to_owned());
    }
    let category = entry.category();
    if category == Category::Archive {
        return (
            docs.join("Archive/bundles"),
            "A bundle or an archive".to_owned(),
        );
    }
    if !entry.is_dir
        && (lower.ends_with(".log") || lower.contains("debug") || category == Category::Code)
    {
        return (
            docs.join("Archive/logs"),
            "A log or a one-off script".to_owned(),
        );
    }
    if let Some(project) = project_of(&entry.name)
        && let Some(&count) = projects.get(&project)
        && count > 1
    {
        return (
            docs.join("Projects").join(&project),
            format!("Goes with {} other “{project}” items", count - 1),
        );
    }
    match category {
        Category::Folder => (
            docs.join("Archive"),
            "A folder: check nothing uses its path first".to_owned(),
        ),
        Category::Image => (home.join("Pictures"), "A picture".to_owned()),
        Category::Video => (home.join("Videos"), "A video".to_owned()),
        Category::Document | Category::Audio => (
            docs.join("Resources"),
            "For reference, until it belongs to a project".to_owned(),
        ),
        _ => (docs.join("Archive"), "Something loose".to_owned()),
    }
}

pub fn install(win: &Rc<Window>) {
    win.add_action("tidy-report", |win| nav::go(win, Location::Tidy, true));
    page::on_shown(win, show);
    // Nothing is listed here: where the status bar would count rows, it counts what home shows.
    let me = win.me.clone();
    win.status.connect_label_notify(move |status| {
        if status.label() != "0 items" {
            return;
        }
        if let Some(win) = me.upgrade()
            && *win.location.borrow() == Location::Tidy
        {
            let counted = win.part::<Part>().counted.borrow().clone();
            if !counted.is_empty() {
                status.set_label(&counted);
            }
        }
    });
}

/// Tidy Home… on the background of home.
pub fn menu(_win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    let home = Location::Folder(glib::home_dir());
    (ctx.section == Section::Place
        && ctx.location == home
        && ctx.selected.is_empty()
        && !ctx.searching)
        .then(|| crate::menus::section(&[("Tidy Home…", "win.tidy-report")]))
}

/// What a row was made from: it moves only while this is still so.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    folder: bool,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let found = path.symlink_metadata().ok()?;
    Some(Stamp {
        device: found.dev(),
        inode: found.ino(),
        size: found.size(),
        modified: (found.mtime(), found.mtime_nsec()),
        folder: found.is_dir(),
    })
}

/// Whether what is at `path` is still what was listed, and still something to suggest (no repo since, no link).
/// Blocks: run it on a worker.
fn unchanged(home: &Path, path: &Path, listed: Stamp) -> bool {
    stamp(path) == Some(listed)
        && report(home, LOOKED)
            .suggestions
            .iter()
            .any(|suggestion| suggestion.entry.path == path)
}

/// A suggestion on the page.
#[derive(Clone, Debug)]
struct Row {
    suggestion: Suggestion,
    stamp: Stamp,
    /// Asked for and on its way.
    moving: bool,
    /// Gone where it was asked to go: it stays, greyed, until the window leaves the page.
    moved: bool,
}

impl Row {
    fn new(suggestion: Suggestion, stamp: Stamp) -> Self {
        Self {
            suggestion,
            stamp,
            moving: false,
            moved: false,
        }
    }
}

/// The rows after a new report: what was listed keeps its place and where it was said to go, though with one of
/// a project moved the other alone would be sent elsewhere.
fn merge(old: &[Row], fresh: Vec<(Suggestion, Stamp)>, there: impl Fn(&Path) -> bool) -> Vec<Row> {
    let mut fresh: Vec<Option<(Suggestion, Stamp)>> = fresh.into_iter().map(Some).collect();
    let mut rows = Vec::new();
    for row in old {
        let path = &row.suggestion.entry.path;
        let found = fresh
            .iter_mut()
            .find(|new| new.as_ref().is_some_and(|(new, _)| new.entry.path == *path))
            .and_then(Option::take);
        match found {
            Some((_, stamp)) if stamp == row.stamp => {
                rows.push(Row::new(row.suggestion.clone(), stamp));
            }
            Some((suggestion, stamp)) => rows.push(Row::new(suggestion, stamp)),
            None if (row.moving || row.moved) && !there(path) => rows.push(Row {
                moving: false,
                moved: true,
                ..row.clone()
            }),
            None => {}
        }
    }
    rows.extend(
        fresh
            .into_iter()
            .flatten()
            .map(|(suggestion, stamp)| Row::new(suggestion, stamp)),
    );
    rows
}

#[derive(Default)]
struct Part {
    page: RefCell<Option<Rc<Page>>>,
    rows: RefCell<Vec<Row>>,
    /// How many things home shows, and how many suggestions aren't listed; `None` until a report is in.
    counts: Cell<Option<(usize, usize)>>,
    /// The status bar's count.
    counted: RefCell<String>,
    /// The report asked for last: an older one that comes in late is dropped.
    asked: Cell<u64>,
}

impl Part {
    fn page(&self) -> Rc<Page> {
        self.page
            .borrow_mut()
            .get_or_insert_with(|| Rc::new(Page::new()))
            .clone()
    }

    fn change(&self, path: &Path, change: impl Fn(&mut Row)) {
        self.rows
            .borrow_mut()
            .iter_mut()
            .filter(|row| row.suggestion.entry.path == path)
            .for_each(change);
    }
}

/// After each listing: the page, read again, on Tidy Home; anywhere else what it had is forgotten.
fn show(win: &Window) {
    let part = win.part::<Part>();
    if *win.location.borrow() != Location::Tidy {
        part.rows.borrow_mut().clear();
        part.counts.set(None);
        part.counted.borrow_mut().clear();
        part.asked.set(part.asked.get() + 1);
        return;
    }
    if !win.search.text().trim().is_empty() {
        return;
    }
    let page = part.page();
    render(win);
    page::body(win, Some(page.scroller.clone().upcast()));
    read(win);
}

/// Reads home on a worker and draws what it says.
fn read(win: &Window) {
    let part = win.part::<Part>();
    let asked = part.asked.get() + 1;
    part.asked.set(asked);
    let me = win.me.clone();
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(|| {
            let found = report(&glib::home_dir(), LOOKED);
            let listed: Vec<(Suggestion, Stamp)> = found
                .suggestions
                .into_iter()
                .filter_map(|suggestion| {
                    let stamp = stamp(&suggestion.entry.path)?;
                    Some((suggestion, stamp))
                })
                .collect();
            (found.shown, found.more, listed)
        })
        .await;
        let (Ok((shown, more, listed)), Some(win)) = (found, me.upgrade()) else {
            return;
        };
        let part = win.part::<Part>();
        if part.asked.get() != asked || *win.location.borrow() != Location::Tidy {
            return;
        }
        let rows = merge(&part.rows.borrow(), listed, |path| {
            path.symlink_metadata().is_ok()
        });
        part.rows.replace(rows);
        part.counts.set(Some((shown, more)));
        render(&win);
    });
}

/// The picture, the words and the rows, from what is known.
fn render(win: &Window) {
    let part = win.part::<Part>();
    let page = part.page();
    let rows = part.rows.borrow().clone();
    let counts = part.counts.get();
    let (shown, more) = counts.unwrap_or_default();
    let listed = rows.iter().filter(|row| !row.moved).count();
    let loose = listed + more;
    let (title, body) = match counts {
        None => (String::new(), String::new()),
        Some(_) => (
            format!("Home shows {}", things(shown)),
            match loose {
                0 => format!("Nothing else here looks loose. The aim is {GOAL} or fewer."),
                n => format!(
                    "Moving the {} below would leave {}; the aim is {GOAL} or fewer. Nothing moves until you say so.",
                    things(n),
                    shown.saturating_sub(n)
                ),
            },
        ),
    };
    page.title.set_label(&title);
    page.body.set_label(&body);

    // What stays, as folders, then what could go, each as it looks.
    let kept = shown.saturating_sub(loose).min(DRAWN);
    let mut items: Vec<gtk::Widget> = (0..kept).map(|_| icons::folder(36, &[]).upcast()).collect();
    items.extend(
        rows.iter()
            .filter(|row| !row.moved)
            .take(DRAWN)
            .map(|row| art(win, &row.suggestion.entry, 40, 42)),
    );
    page.strip.set(items);
    page.strip.set_visible(counts.is_some());

    while let Some(child) = page.list.first_child() {
        page.list.remove(&child);
    }
    let words = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
    // With nothing left to move, what was moved has no row to stay beside.
    if listed > 0 {
        for (n, row) in rows.iter().enumerate() {
            if n > 0 {
                page.list
                    .append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            page.list.append(&line(win, row, &words));
        }
    }
    page.list.set_visible(listed > 0);
    page.more.set_visible(more > 0);
    page.more
        .set_label(&format!("and {more} more; move some of these first"));
    page.note.set_visible(counts.is_some());

    if counts.is_some() {
        let free = autark_common::kit::disk_space(&glib::home_dir())
            .map(|(free, _)| format!(", {} available", entry::size(free)))
            .unwrap_or_default();
        let counted = format!("{} items{free}", entry::count(shown));
        let before = part.counted.replace(counted.clone());
        // A message that is up stays up.
        let said = win.status.label();
        if said == "0 items" || said == before {
            win.status.set_label(&counted);
        }
    }
}

/// A file's drawing, never its picture: a thumbnail would open the file.
fn drawn(entry: &Entry) -> Entry {
    Entry {
        special: true,
        ..entry.clone()
    }
}

fn art(win: &Window, entry: &Entry, width: i32, height: i32) -> gtk::Widget {
    if entry.is_dir {
        icons::folder(width, &[]).upcast()
    } else {
        icons::icon(&drawn(entry), width, height, &win.app.thumbnails)
    }
}

fn text(class: &str) -> gtk::Label {
    let label = gtk::Label::builder().xalign(0.0).wrap(true).build();
    label.add_css_class(class);
    label
}

fn cut(label: &str, class: &str, at: gtk::pango::EllipsizeMode) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(label)
        .xalign(0.0)
        .ellipsize(at)
        .max_width_chars(38)
        .build();
    label.add_css_class(class);
    label
}

/// One suggestion: what and why, where to, and Show and Move…, or a tick once it is moved.
fn line(win: &Window, row: &Row, words: &gtk::SizeGroup) -> gtk::Box {
    let Suggestion { entry, to, why } = &row.suggestion;
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.add_css_class("tidy-row");
    speak::group(&line, &entry.name);
    let look = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    look.set_size_request(44, 40);
    // The picture takes all of it, to stand in its middle; the row's spare width is not for this.
    look.set_hexpand(false);
    let picture = art(win, entry, 44, 38);
    picture.set_hexpand(true);
    picture.set_halign(gtk::Align::Center);
    look.append(&picture);
    line.append(&look);

    let about = gtk::Box::new(gtk::Orientation::Vertical, 0);
    about.set_valign(gtk::Align::Center);
    about.append(&cut(
        &entry.name,
        "tidy-name",
        gtk::pango::EllipsizeMode::Middle,
    ));
    about.append(&cut(why, "tidy-why", gtk::pango::EllipsizeMode::End));
    words.add_widget(&about);
    line.append(&about);

    let way = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    way.set_hexpand(true);
    way.append(&autark_common::kit::sign(MOVE_SIGN, 16, |palette| {
        &palette.text2
    }));
    way.append(&icons::folder(24, &[]));
    way.append(&cut(
        &entry::tilde(to),
        "tidy-to",
        gtk::pango::EllipsizeMode::Middle,
    ));
    line.append(&way);

    if row.moved {
        let tick = autark_common::kit::sign(TICK_SIGN, 16, |palette| &palette.text);
        line.append(&tick);
        line.set_opacity(0.45);
        speak::describe(&line, "Moved");
        return line;
    }
    let show = gtk::Button::with_label("Show");
    speak::name(&show, &format!("Show {}", entry.name));
    show.set_valign(gtk::Align::Center);
    let (me, path) = (win.me.clone(), entry.path.clone());
    show.connect_clicked(move |_| {
        if let Some(win) = me.upgrade() {
            nav::go(&win, Location::Folder(glib::home_dir()), true);
            let path = path.clone();
            listing::when_listed(&win, move |win| {
                listing::select_paths(win, std::slice::from_ref(&path));
            });
        }
    });
    line.append(&show);
    let go = gtk::Button::with_label("Move…");
    speak::name(&go, &format!("Move {}…", entry.name));
    go.set_valign(gtk::Align::Center);
    go.set_sensitive(!row.moving);
    let (me, row) = (win.me.clone(), row.clone());
    go.connect_clicked(move |_| {
        if let Some(win) = me.upgrade() {
            ask(&win, row.clone());
        }
    });
    line.append(&go);
    line
}

/// "1 thing", "12 things".
fn things(n: usize) -> String {
    if n == 1 {
        "1 thing".to_owned()
    } else {
        format!("{n} things")
    }
}

/// Asks before a move. A name that is taken where it goes is said so: the move then keeps both, never replaces.
fn ask(win: &Window, row: Row) {
    let Suggestion { entry, to, .. } = &row.suggestion;
    let shown = entry::tilde(to);
    let mut detail = "Undo in the status bar puts it back.".to_owned();
    if let Some(name) = entry.path.file_name()
        && to.join(name).symlink_metadata().is_ok()
    {
        let other = autark_common::files::free_name_os(to, name);
        let other = other.file_name().unwrap_or_default().to_string_lossy();
        detail = format!(
            "{shown} already has a “{}”, so this one is kept beside it as “{other}”. {detail}",
            entry.name
        );
    }
    let title = format!("Move “{}” to {shown}?", entry.name);
    dialog::confirm(win, &title, &detail, "Move", false, move |win| go(win, row));
}

/// Moves it: past the repo guard, only if it is still what was listed, into a folder made for it, as a step Undo
/// takes back.
fn go(win: &Window, row: Row) {
    let path = row.suggestion.entry.path.clone();
    code::guard(win, std::slice::from_ref(&path.clone()), move |win| {
        win.part::<Part>().change(&path, |row| row.moving = true);
        render(win);
        let me = win.me.clone();
        glib::spawn_future_local(async move {
            let (at, listed) = (path.clone(), row.stamp);
            let still =
                gio::spawn_blocking(move || unchanged(&glib::home_dir(), &at, listed)).await;
            let Some(win) = me.upgrade() else { return };
            let Suggestion { entry, to, .. } = row.suggestion;
            let refused = if still.ok() != Some(true) {
                Some(format!(
                    "“{}” has changed since it was listed, so it wasn’t moved",
                    entry.name
                ))
            } else {
                std::fs::create_dir_all(&to)
                    .err()
                    .map(|err| format!("Couldn't make “{}”: {err}", entry::tilde(&to)))
            };
            match refused {
                Some(why) => {
                    win.part::<Part>().change(&path, |row| row.moving = false);
                    listing::say(&win, &why, None);
                    read(&win);
                }
                // Never a question of replacing: a taken name is numbered.
                None => edit::perform_numbered(&win, Op::Move(vec![path], to)),
            }
        });
    });
}

/// The most items of each sort the picture draws, and where its line stands: after this many.
const DRAWN: usize = 40;
const MOVE_SIGN: &str = "M4 12L18 12M12.5 6.5L18 12L12.5 17.5";
const TICK_SIGN: &str = "M5 12.5L10 17.5L19 7";
const NOTE: &str = "Things named like secrets (tokens, keys, .env, .ovpn, .private) are left out. \
                    Code repos, and the folders that hold them, stay where they are.";

/// How far apart the picture's items stand: as drawn, or closer so that all of them and the line fit.
fn step(width: i32, items: usize) -> f64 {
    let places = items.max(GOAL + 1);
    (f64::from(width - 40) / (places - 1) as f64).clamp(1.0, 47.0)
}

struct Page {
    scroller: gtk::ScrolledWindow,
    title: gtk::Label,
    body: gtk::Label,
    strip: Strip,
    list: gtk::Box,
    more: gtk::Label,
    note: gtk::Label,
}

impl Page {
    fn new() -> Self {
        let (title, body) = (text("tidy-title"), text("tidy-body"));
        let strip: Strip = glib::Object::new();
        // As far under the words as drawn, not at the picture's floor: an overlay is given the height its wrapped
        // words would take at their narrowest, which is taller than the picture.
        strip.set_margin_top(28);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        content.set_margin_top(18);
        content.set_margin_start(24);
        content.set_margin_end(24);
        content.append(&title);
        content.append(&body);
        content.append(&strip);
        let picture = autark_common::kit::picture(206);
        picture.add_overlay(&content);
        picture.set_measure_overlay(&content, true);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("tidy-list");
        list.set_overflow(gtk::Overflow::Hidden);
        let (more, note) = (text("tidy-why"), text("tidy-why"));
        note.set_label(NOTE);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 16);
        column.add_css_class("tidy-page");
        column.set_margin_top(20);
        column.set_margin_bottom(20);
        column.set_margin_start(20);
        column.set_margin_end(20);
        column.append(&picture);
        column.append(&list);
        column.append(&more);
        column.append(&note);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&column)
            .build();
        Self {
            scroller,
            title,
            body,
            strip,
            list,
            more,
            note,
        }
    }
}

mod imp {
    use std::cell::{OnceCell, RefCell};

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{glib, graphene, gsk};

    /// The things at the top of home in a row, and the line at the aim.
    #[derive(Default)]
    pub struct Strip {
        pub items: RefCell<Vec<gtk::Widget>>,
        pub line: OnceCell<gtk::DrawingArea>,
        pub aim: OnceCell<gtk::Label>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Strip {
        const NAME: &'static str = "AutarkFilesTidyStrip";
        type Type = super::Strip;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Strip {
        fn constructed(&self) {
            self.parent_constructed();
            let line = gtk::DrawingArea::builder()
                .content_width(2)
                .content_height(78)
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build();
            autark_common::theme::redraw_on_change(&line);
            line.set_draw_func(|_, cr, _, height| {
                let look = autark_common::theme::look();
                autark_common::theme::set_source(cr, &look.palette.warning, 1.0);
                cr.set_line_width(1.5);
                cr.set_dash(&[5.0, 5.0], 0.0);
                cr.move_to(1.0, 0.0);
                cr.line_to(1.0, f64::from(height));
                let _ = cr.stroke();
            });
            line.set_parent(&*self.obj());
            let aim = gtk::Label::new(Some(&format!("{} or fewer", super::GOAL)));
            aim.add_css_class("tidy-aim");
            aim.set_parent(&*self.obj());
            let _ = self.line.set(line);
            let _ = self.aim.set(aim);
        }

        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Strip {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Horizontal => (200, 884, -1, -1),
                _ => (104, 104, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let items = self.items.borrow();
            let step = super::step(width, items.len());
            let put = |widget: &gtk::Widget, x: f64, y: i32| {
                let wide = widget.measure(gtk::Orientation::Horizontal, -1).1;
                let tall = widget.measure(gtk::Orientation::Vertical, wide).1;
                let at = gsk::Transform::new()
                    .translate(&graphene::Point::new(x.round() as f32, y as f32));
                widget.allocate(wide, tall, -1, Some(at));
                (wide, tall)
            };
            // On one floor, whatever their heights.
            for (n, item) in items.iter().enumerate() {
                let tall = item.measure(gtk::Orientation::Vertical, -1).1;
                put(item, n as f64 * step, 64 - tall);
            }
            let line = super::GOAL as f64 * step - 6.0;
            if let Some(widget) = self.line.get() {
                put(widget.upcast_ref(), line, 0);
            }
            if let Some(aim) = self.aim.get() {
                let wide = aim.measure(gtk::Orientation::Horizontal, -1).1;
                let x = (line + 1.0 - f64::from(wide) / 2.0).max(0.0);
                put(aim.upcast_ref(), x, 82);
            }
        }
    }
}

glib::wrapper! {
    pub struct Strip(ObjectSubclass<imp::Strip>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Strip {
    fn set(&self, items: Vec<gtk::Widget>) {
        for old in self.imp().items.take() {
            old.unparent();
        }
        for item in &items {
            item.set_parent(self);
        }
        self.imp().items.replace(items);
        self.queue_allocate();
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "autark-files-tidy-report-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn make(&self, names: &[&str]) {
            for name in names {
                match name.strip_suffix('/') {
                    Some(dir) => std::fs::create_dir_all(self.0.join(dir)).unwrap(),
                    None => std::fs::write(self.0.join(name), "").unwrap(),
                }
            }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(report: &Report) -> Vec<&str> {
        report
            .suggestions
            .iter()
            .map(|suggestion| suggestion.entry.name.as_str())
            .collect()
    }

    fn to(report: &Report, home: &Path, name: &str) -> String {
        let found = report
            .suggestions
            .iter()
            .find(|suggestion| suggestion.entry.name == name)
            .unwrap_or_else(|| panic!("{name} isn't suggested"));
        found.to.strip_prefix(home).unwrap().display().to_string()
    }

    /// S2: moving a folder an XDG folder is inside would move that one too, and the desktop would lose it.
    #[test]
    fn a_folder_with_a_user_folder_inside_is_never_offered() {
        let home = Temp::new("inside");
        home.make(&["Work/", "Work/docs/", "Stuff/", "Stuff/Music/", "Other/"]);
        std::os::unix::fs::symlink(home.0.join("Work/docs"), home.0.join("Documents")).unwrap();
        let folders = [home.0.join("Documents"), home.0.join("Stuff/Music")];
        let report = report_keeping(&home.0, LOOKED, &folders);
        assert_eq!(names(&report), ["Other"]);
    }

    #[test]
    fn secret_named_things_never_appear() {
        let home = Temp::new("secrets");
        home.make(&[
            "luks-tokens.txt",
            "work.ovpn",
            ".env",
            "mobile-production.env",
            "mobile-production.env.example",
            "autark-opensource-checklist.private.md",
            "server.key",
            "Oauth Token.md",
            "autark-private/",
            "notes.pdf",
        ]);
        let report = report(&home.0, LOOKED);
        assert_eq!(names(&report), ["notes.pdf"]);
        for name in [
            "luks-tokens.txt",
            "a.ovpn",
            ".env.local",
            "x.private.md",
            "id.key",
            "API_TOKEN",
        ] {
            assert!(secret(name), "{name}");
        }
        assert!(!secret("my-room-3d.html"));
    }

    #[test]
    fn repos_and_the_folders_holding_them_are_never_suggested() {
        let home = Temp::new("repos");
        home.make(&[
            "galley/.git/",
            "linked/",
            "projects/skills/.git/",
            "loose/",
            "stuff/deep/repo/.git/",
            "big/a/b/c/",
        ]);
        std::fs::write(home.0.join("linked/.git"), "gitdir: /elsewhere\n").unwrap();
        // A repo deep inside keeps its folder; so does a folder too big to look through (big, a, b and c are
        // four, more than three).
        let report = report(&home.0, 3);
        assert_eq!(names(&report), ["loose"]);
    }

    #[test]
    fn a_long_list_is_cut_and_the_rest_counted() {
        let home = Temp::new("many");
        let names: Vec<String> = (0..MOST + 5).map(|n| format!("note-{n}.pdf")).collect();
        home.make(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let report = report(&home.0, LOOKED);
        assert_eq!((report.suggestions.len(), report.more), (MOST, 5));
        assert_eq!(report.shown, MOST + 5);
    }

    #[test]
    fn no_file_is_opened() {
        let home = Temp::new("fifo");
        let fifo = home.0.join("notes.txt");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !made.is_ok_and(|status| status.success()) {
            return;
        }
        home.make(&["plan.pdf"]);
        // A secret's name is all that is read of it.
        let _ = std::process::Command::new("mkfifo")
            .arg(home.0.join("luks-tokens.txt"))
            .status();
        // Nobody writes to the FIFO: opening it would wait for ever.
        let at = home.0.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(report(&at, LOOKED));
        });
        let report = receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("the report opened the FIFO");
        assert_eq!(names(&report), ["plan.pdf"]);
    }

    #[test]
    fn loose_things_get_a_place_in_the_layout() {
        let home = Temp::new("places");
        home.make(&[
            "Documents/",
            "Downloads/",
            "Pictures/",
            "code/",
            ".config/",
            "target/",
            "my-room-3d.html",
            "my-room-what-to-buy.pdf",
            "water-layout.html",
            "claude-setup-bundle.tar.gz",
            "migrate-debug.txt",
            "cleanup-loose.sh",
            "boot-splash.png",
            "qa.mp4",
            "Tool-1.2.AppImage",
            "ubuntu-import/",
        ]);
        let report = report(&home.0, LOOKED);
        let to = |name: &str| to(&report, &home.0, name);
        assert_eq!(to("my-room-3d.html"), "Documents/Projects/my-room");
        assert_eq!(to("my-room-what-to-buy.pdf"), "Documents/Projects/my-room");
        assert_eq!(to("water-layout.html"), "Documents/Resources");
        assert_eq!(
            to("claude-setup-bundle.tar.gz"),
            "Documents/Archive/bundles"
        );
        assert_eq!(to("migrate-debug.txt"), "Documents/Archive/logs");
        assert_eq!(to("cleanup-loose.sh"), "Documents/Archive/logs");
        assert_eq!(to("boot-splash.png"), "Pictures");
        assert_eq!(to("qa.mp4"), "Videos");
        assert_eq!(to("Tool-1.2.AppImage"), "Apps");
        assert_eq!(to("ubuntu-import"), "Documents/Archive");
        // The standard folders and the hidden ones stay, and aren't counted as shown.
        assert_eq!(report.suggestions.len(), 10);
        assert_eq!(names(&report).last(), Some(&"ubuntu-import"));
        assert_eq!(report.shown, 14);
    }

    // The page and its moves, in a window on a throwaway home (tests/look/files.sh).

    use crate::dialog::testing::{all, asked, button, enter, escape, question, spin, window};
    use crate::window::Window;

    /// Turns the main loop until `done`, for what goes through a worker or two.
    fn until(what: &str, done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !done() {
            assert!(std::time::Instant::now() < end, "never: {what}");
            context.iteration(false);
        }
    }

    /// The page's row for `name`.
    fn line(win: &Window, name: &str) -> Option<gtk::Box> {
        all::<gtk::Box>(&win.window).into_iter().find(|row| {
            row.has_css_class("tidy-row")
                && row.is_mapped()
                && all::<gtk::Label>(row)
                    .iter()
                    .any(|label| label.label() == name)
        })
    }

    fn can_move(win: &Window, name: &str) -> bool {
        line(win, name).is_some_and(|row| {
            all::<gtk::Button>(&row)
                .iter()
                .any(|button| button.is_mapped() && button.label().as_deref() == Some("Move…"))
        })
    }

    /// Presses Move… on `name`'s row and gives the question that comes.
    fn press_move(win: &Window, name: &str) -> gtk::Window {
        until(&format!("a Move… for {name}"), || can_move(win, name));
        button(&line(win, name).unwrap(), "Move…").emit_clicked();
        until("the question", || asked().len() == 1);
        spin();
        question()
    }

    fn words_of(root: &gtk::Window) -> String {
        all::<gtk::Label>(root)
            .iter()
            .map(|label| label.label().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Makes each of `names` in home (a folder when it ends in "/", holding a file), and opens the page on it.
    fn tidy_page(names: &[&str]) -> (Rc<Window>, PathBuf) {
        let win = window();
        let home = glib::home_dir();
        for name in names {
            match name.strip_suffix('/') {
                Some(dir) => {
                    std::fs::create_dir_all(home.join(dir)).unwrap();
                    std::fs::write(home.join(dir).join("inside.txt"), dir).unwrap();
                }
                None => std::fs::write(home.join(name), name).unwrap(),
            }
        }
        gtk::prelude::WidgetExt::activate_action(&win.window, "win.tidy-report", None).unwrap();
        spin();
        (win, home)
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn every_move_is_asked_about_lands_where_it_said_and_can_be_undone() {
        let cases = [
            ("pkgx.deb", "Apps"),
            ("bundlex.zip", "Documents/Archive/bundles"),
            ("routerx.log", "Documents/Archive/logs"),
            ("leasex.pdf", "Documents/Resources"),
            ("coastx.jpg", "Pictures"),
            ("clipx.mp4", "Videos"),
            ("blobx.dat", "Documents/Archive"),
            ("my-shed-plan.pdf", "Documents/Projects/my-shed"),
            ("my-shed-list.pdf", "Documents/Projects/my-shed"),
            ("mapsx", "Documents/Archive"),
        ];
        let names: Vec<String> = cases
            .iter()
            .map(|(name, _)| match *name {
                "mapsx" => "mapsx/".to_owned(),
                name => name.to_owned(),
            })
            .collect();
        let (win, home) = tidy_page(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(*win.location.borrow(), Location::Tidy);
        until("the rows", || {
            cases.iter().all(|(name, _)| can_move(&win, name))
        });
        // Opening the page moves nothing.
        for (name, _) in cases {
            assert!(home.join(name).exists(), "{name}");
        }
        for (name, into) in cases {
            let to = home.join(into).join(name);
            let asked = press_move(&win, name);
            let said = words_of(&asked);
            assert!(
                said.contains(&format!("Move “{name}” to ~/{into}?")),
                "{said}"
            );
            assert!(
                home.join(name).exists() && !to.exists(),
                "{name} moved unasked"
            );
            button(&asked, "Move").emit_clicked();
            until(&format!("{name} in {into}"), || {
                to.exists() && !home.join(name).exists()
            });
            let file = if name == "mapsx" {
                to.join("inside.txt")
            } else {
                to
            };
            assert_eq!(std::fs::read_to_string(file).unwrap(), name);
            until("the row done with", || {
                line(&win, name).is_some() && !can_move(&win, name)
            });
        }
        for (name, into) in cases.iter().rev() {
            gtk::prelude::WidgetExt::activate_action(&win.window, "win.undo", None).unwrap();
            until(&format!("{name} back"), || {
                home.join(name).exists() && !home.join(into).join(name).exists()
            });
            until("its row live again", || can_move(&win, name));
        }
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn cancel_escape_and_enter_move_nothing() {
        let (win, home) = tidy_page(&["leasex.pdf"]);
        let answers: [fn(&gtk::Window); 3] = [
            |asked| button(asked, "Cancel").emit_clicked(),
            escape,
            enter,
        ];
        for answer in answers {
            answer(&press_move(&win, "leasex.pdf"));
            until("the question gone", || asked().is_empty());
            spin();
            assert!(home.join("leasex.pdf").exists());
            assert!(!home.join("Documents/Resources/leasex.pdf").exists());
        }
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_taken_name_is_never_replaced() {
        let shelf = glib::home_dir().join("Documents/Resources");
        assert!(shelf.starts_with("/tmp"));
        std::fs::create_dir_all(&shelf).unwrap();
        std::fs::write(shelf.join("leasex.pdf"), "the old one").unwrap();
        let (win, home) = tidy_page(&["leasex.pdf"]);
        let asked_to = press_move(&win, "leasex.pdf");
        let said = words_of(&asked_to);
        assert!(said.contains("leasex 2.pdf"), "{said}");
        button(&asked_to, "Move").emit_clicked();
        until("the move", || !home.join("leasex.pdf").exists());
        spin();
        // No second question offering to replace.
        assert!(asked().is_empty());
        let read = |name: &str| std::fs::read_to_string(shelf.join(name)).unwrap();
        assert_eq!(read("leasex.pdf"), "the old one");
        assert_eq!(read("leasex 2.pdf"), "leasex.pdf");
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_file_changed_since_it_was_listed_is_not_moved() {
        let (win, home) = tidy_page(&["leasex.pdf", "coastx.jpg"]);
        until("the rows", || {
            can_move(&win, "leasex.pdf") && can_move(&win, "coastx.jpg")
        });
        std::fs::write(home.join("leasex.pdf"), "written again since").unwrap();
        button(&press_move(&win, "leasex.pdf"), "Move").emit_clicked();
        until("the refusal", || win.status.label().contains("has changed"));
        assert!(home.join("leasex.pdf").exists());
        assert!(!home.join("Documents/Resources/leasex.pdf").exists());

        // Gone: nothing is made up in its place.
        let asked = press_move(&win, "coastx.jpg");
        std::fs::remove_file(home.join("coastx.jpg")).unwrap();
        win.status.set_label("");
        button(&asked, "Move").emit_clicked();
        until("the refusal", || win.status.label().contains("has changed"));
        assert!(!home.join("Pictures/coastx.jpg").exists());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_folder_that_became_a_repo_is_warned_about_and_not_moved() {
        let (win, home) = tidy_page(&["mapsx/"]);
        until("the row", || can_move(&win, "mapsx"));
        let asked_to = press_move(&win, "mapsx");
        std::fs::create_dir_all(home.join("mapsx/.git")).unwrap();
        button(&asked_to, "Move").emit_clicked();
        // The repo guard, before anything else.
        until("the guard", || {
            asked().len() == 1 && words_of(&question()).contains("repo")
        });
        button(&question(), "Continue").emit_clicked();
        until("the refusal", || win.status.label().contains("has changed"));
        assert!(home.join("mapsx/inside.txt").exists());
        assert!(!home.join("Documents/Archive/mapsx").exists());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_destination_that_cannot_be_made_moves_nothing() {
        let apps = glib::home_dir().join("Apps");
        assert!(apps.starts_with("/tmp"));
        let _ = std::fs::remove_dir_all(&apps);
        std::fs::write(&apps, "a file, not a folder").unwrap();
        let (win, home) = tidy_page(&["pkgx.deb"]);
        button(&press_move(&win, "pkgx.deb"), "Move").emit_clicked();
        until("the reason", || {
            win.status.label().starts_with("Couldn't make")
        });
        assert!(home.join("pkgx.deb").exists());
        assert_eq!(
            std::fs::read_to_string(apps).unwrap(),
            "a file, not a folder"
        );
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn secret_names_and_repos_are_never_on_the_page() {
        let repo = glib::home_dir().join("toolx");
        assert!(repo.starts_with("/tmp"));
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let secrets = ["my-token.txt", "id_rsa", "prod.env", "vpnx.ovpn"];
        let mut names = secrets.to_vec();
        names.push("seenx.pdf");
        let (win, _home) = tidy_page(&names);
        until("the row", || can_move(&win, "seenx.pdf"));
        for name in secrets.iter().chain(&["toolx"]) {
            assert!(line(&win, name).is_none(), "{name}");
        }
        let body = win.views.parent().unwrap();
        for label in all::<gtk::Label>(&body) {
            for name in secrets {
                assert!(!label.label().contains(name), "{}", label.label());
            }
        }
    }

    fn listed(path: &str, to: &str, size: u64) -> (Suggestion, Stamp) {
        let entry = Entry {
            path: PathBuf::from(path),
            name: path.rsplit('/').next().unwrap().to_owned(),
            is_dir: false,
            size,
            modified: None,
            content_type: "image/jpeg".to_owned(),
            link: false,
            broken: false,
            special: false,
            hidden: false,
            trashed: None,
        };
        let stamp = Stamp {
            device: 1,
            inode: 1,
            size,
            modified: (0, 0),
            folder: false,
        };
        let to = PathBuf::from(to);
        let why = String::new();
        (Suggestion { entry, to, why }, stamp)
    }

    #[test]
    fn rows_keep_where_they_were_said_to_go_until_they_are_another_thing() {
        let first = merge(
            &[],
            vec![listed("/h/a", "/p", 1), listed("/h/b", "/p", 2)],
            |_| true,
        );
        let mut moving = first.clone();
        moving[0].moving = true;
        // "a" has gone where it was asked to; with it gone, "b" alone would be sent elsewhere.
        let after = merge(&moving, vec![listed("/h/b", "/r", 2)], |_| false);
        assert!(after[0].moved);
        assert_eq!(after[1].suggestion.to, Path::new("/p"));
        // Undone: listed again, it is a live row with the place it had.
        let undone = merge(
            &after,
            vec![listed("/h/a", "/r", 1), listed("/h/b", "/r", 2)],
            |_| true,
        );
        assert!(undone.iter().all(|row| !row.moved));
        assert_eq!(undone[0].suggestion.to, Path::new("/p"));
        // Another thing under the name: what it says now.
        let changed = merge(&undone, vec![listed("/h/a", "/r", 9)], |_| true);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].suggestion.to, Path::new("/r"));
        // Gone without being asked for: no row, and no tick.
        assert!(merge(&first, Vec::new(), |_| false).is_empty());
    }

    #[test]
    fn a_row_is_drawn_without_opening_its_file() {
        let (suggestion, _) = listed("/h/coast.jpg", "/h/Pictures", 10);
        assert!(crate::thumbnails::Thumbnails::can_make(&suggestion.entry));
        assert!(!crate::thumbnails::Thumbnails::can_make(&drawn(
            &suggestion.entry
        )));
    }

    #[test]
    fn a_project_is_two_leading_words_shared() {
        assert_eq!(project_of("my-room-3d.html").as_deref(), Some("my-room"));
        assert_eq!(project_of("My Room plan.pdf").as_deref(), Some("my-room"));
        assert_eq!(project_of("water.html"), None);
        assert_eq!(project_of("a-plan.txt"), None);
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_page_has_no_view_switch_and_no_info_button() {
        let (win, home) = tidy_page(&["lonex.pdf"]);
        // And a row's picture keeps to its own column, the name next to it.
        let row = crate::dialog::testing::all::<gtk::Box>(&win.sheet)
            .into_iter()
            .find(|row| row.has_css_class("tidy-row"))
            .expect("a suggestion");
        let look = row.first_child().unwrap();
        assert_eq!(look.width(), 44);
        let switch = win.grid_button.parent().unwrap();
        assert!(!switch.is_visible() && !win.info_toggle.is_visible());
        crate::nav::go(&win, crate::nav::Location::Folder(home), true);
        spin();
        assert!(switch.is_visible() && win.info_toggle.is_visible());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_aim_is_written_under_its_line_inside_the_picture() {
        let (win, _) = tidy_page(&["lonex.pdf"]);
        let aim = crate::dialog::testing::all::<gtk::Label>(&win.sheet)
            .into_iter()
            .find(|label| label.has_css_class("tidy-aim"))
            .expect("the aim");
        let picture = std::iter::successors(aim.parent(), |w| w.parent())
            .find(|w| w.has_css_class("picture"))
            .expect("the picture");
        until("the picture is laid out", || aim.height() > 0);
        let bounds = aim.compute_bounds(&picture).unwrap();
        assert!(
            bounds.y() + bounds.height() <= picture.height() as f32,
            "{bounds:?} in {}",
            picture.height()
        );
    }
}
