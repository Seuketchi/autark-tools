//! The tidy report (FILES-18): the loose things at the top of home, each with a suggested place in the PARA-lite
//! layout (`Documents/{Projects,Areas,Resources,Archive}`, the XDG folders as they are, code where it is). It only
//! suggests: each move is the user's, one at a time, asked first, through `edit::perform` (so Undo works) and
//! behind `code::guard`.
//!
//! It goes by names and kinds only, and never opens a file. Names that look like secrets are left out entirely.
//! Repos, the folders that hold them, the standard folders, links and anything hidden are never suggested.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::speak;

use crate::code;
use crate::edit;
use crate::entry::{self, Category, Entry};
use crate::listing;
use crate::menus::{Ctx, Section};
use crate::nav::Location;
use crate::ops::Op;
use crate::tidy;
use crate::window::Window;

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
        if KEPT.contains(&text.as_ref()) {
            continue;
        }
        let path = item.path();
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
    win.add_action("tidy-report", open);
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

/// Opens the report, read on a worker.
fn open(win: &Window) {
    let home = glib::home_dir();
    let me = win.me.clone();
    glib::spawn_future_local(async move {
        let at = home.clone();
        let Ok(found) = gio::spawn_blocking(move || report(&at, LOOKED)).await else {
            return;
        };
        if let Some(this) = me.upgrade() {
            show(&this, &home, found);
        }
    });
}

/// The report's window: a row per suggestion, each moved on its own when asked.
fn show(win: &Window, home: &Path, report: Report) {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 12);
    outer.add_css_class("tidy-report");
    outer.set_margin_top(18);
    outer.set_margin_bottom(18);
    outer.set_margin_start(18);
    outer.set_margin_end(18);
    let heading = gtk::Label::builder().xalign(0.0).wrap(true).build();
    heading.add_css_class("title-3");
    let detail = gtk::Label::builder().xalign(0.0).wrap(true).build();
    detail.add_css_class("dim-label");
    let left = Rc::new(std::cell::Cell::new(report.suggestions.len() + report.more));
    let shown = report.shown;
    let count = {
        let (heading, detail, left) = (heading.clone(), detail.clone(), left.clone());
        move || {
            heading.set_label(&format!("Home shows {}", things(shown)));
            detail.set_label(&match left.get() {
                0 => format!("Nothing else here looks loose. The aim is {GOAL} or fewer."),
                n => format!(
                    "Moving the {} below would leave {}; the aim is {GOAL} or fewer. Nothing moves until you say so.",
                    things(n),
                    shown.saturating_sub(n)
                ),
            });
        }
    };
    count();
    outer.append(&heading);
    outer.append(&detail);
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("rich-list");
    let count: Rc<dyn Fn()> = Rc::new(count);
    for suggestion in report.suggestions {
        list.append(&row(win, home, suggestion, &left, &count));
    }
    if report.more > 0 {
        let more = gtk::Label::builder()
            .label(format!(
                "and {} more; move some of these first",
                report.more
            ))
            .xalign(0.0)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        more.add_css_class("dim-label");
        list.append(&more);
    }
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(320)
        .vexpand(true)
        .child(&list)
        .build();
    outer.append(&scrolled);
    let note = gtk::Label::builder()
        .label(
            "Things named like secrets (tokens, keys, .env, .ovpn, .private) are left out. \
             Code repos, and the folders that hold them, stay where they are.",
        )
        .xalign(0.0)
        .wrap(true)
        .build();
    note.add_css_class("dim-label");
    outer.append(&note);
    let window = gtk::Window::builder()
        .title("Tidy Home")
        .transient_for(&win.window)
        .default_width(620)
        .default_height(560)
        .child(&outer)
        .build();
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

/// "1 thing", "12 things".
fn things(n: usize) -> String {
    if n == 1 {
        "1 thing".to_owned()
    } else {
        format!("{n} things")
    }
}

/// One suggestion: what, where to and why, and Show and Move… buttons.
fn row(
    win: &Window,
    home: &Path,
    suggestion: Suggestion,
    left: &Rc<std::cell::Cell<usize>>,
    count: &Rc<dyn Fn()>,
) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_margin_top(6);
    row.set_margin_bottom(6);
    let icon = gtk::Image::from_gicon(&gio::content_type_get_symbolic_icon(
        &suggestion.entry.content_type,
    ));
    row.append(&icon);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_hexpand(true);
    let name = gtk::Label::builder()
        .label(&suggestion.entry.name)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .build();
    name.add_css_class("heading");
    let to = suggestion
        .to
        .strip_prefix(home)
        .map(|below| below.display().to_string())
        .unwrap_or_else(|_| entry::tilde(&suggestion.to));
    let where_to = gtk::Label::builder()
        .label(format!("→ {to} · {}", suggestion.why))
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    where_to.add_css_class("dim-label");
    words.append(&name);
    words.append(&where_to);
    row.append(&words);
    let show = gtk::Button::with_label("Show");
    speak::name(&show, &format!("Show {}", suggestion.entry.name));
    let me = win.me.clone();
    let path = suggestion.entry.path.clone();
    show.connect_clicked(move |_| {
        if let Some(this) = me.upgrade() {
            crate::nav::go(&this, Location::Folder(glib::home_dir()), true);
            listing::select_paths(&this, std::slice::from_ref(&path));
        }
    });
    row.append(&show);
    let move_it = gtk::Button::with_label("Move…");
    move_it.add_css_class("suggested-action");
    speak::name(&move_it, &format!("Move {}…", suggestion.entry.name));
    let (me, left, count) = (win.me.clone(), left.clone(), count.clone());
    let weak_row = row.downgrade();
    move_it.connect_clicked(move |button| {
        let Some(this) = me.upgrade() else {
            return;
        };
        let (left, count, weak_row, suggestion) = (
            left.clone(),
            count.clone(),
            weak_row.clone(),
            suggestion.clone(),
        );
        let parent = button.root().and_downcast::<gtk::Window>();
        let name = suggestion.entry.name.clone();
        ask(&this, parent.as_ref(), &name, &to, move |win| {
            // The row is done with only once the move is.
            go(win, suggestion, move || {
                if let Some(row) = weak_row.upgrade() {
                    row.set_sensitive(false);
                    row.set_opacity(0.5);
                }
                left.set(left.get().saturating_sub(1));
                count();
            });
        });
    });
    row.append(&move_it);
    row
}

/// Asks before a move; `then` once the user says Move.
fn ask(
    win: &Window,
    parent: Option<&gtk::Window>,
    name: &str,
    to: &str,
    then: impl FnOnce(&Window) + 'static,
) {
    let dialog = gtk::AlertDialog::builder()
        .message(format!("Move “{name}” to {to}?"))
        .detail("Undo in the status bar puts it back.")
        .buttons(["Cancel", "Move"])
        .cancel_button(0)
        .default_button(1)
        .modal(true)
        .build();
    let me = win.me.clone();
    let parent = parent
        .cloned()
        .unwrap_or_else(|| win.window.clone().upcast());
    dialog.choose(Some(&parent), gio::Cancellable::NONE, move |answer| {
        if answer == Ok(1)
            && let Some(this) = me.upgrade()
        {
            then(&this);
        }
    });
}

/// Moves it, past the repo guard, making the folder it goes into first; `moved` once it has.
fn go(win: &Window, suggestion: Suggestion, moved: impl FnOnce() + 'static) {
    let path = suggestion.entry.path;
    let moving = [path.clone()];
    code::guard(win, &moving, move |win| {
        if let Err(err) = std::fs::create_dir_all(&suggestion.to) {
            listing::say(
                win,
                &format!("Couldn't make “{}”: {err}", entry::tilde(&suggestion.to)),
                None,
            );
            return;
        }
        edit::perform_then(win, Op::Move(vec![path], suggestion.to), move |_, went| {
            if went {
                moved();
            }
        });
    });
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn a_project_is_two_leading_words_shared() {
        assert_eq!(project_of("my-room-3d.html").as_deref(), Some("my-room"));
        assert_eq!(project_of("My Room plan.pdf").as_deref(), Some("my-room"));
        assert_eq!(project_of("water.html"), None);
        assert_eq!(project_of("a-plan.txt"), None);
    }
}
