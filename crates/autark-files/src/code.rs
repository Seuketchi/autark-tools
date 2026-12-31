//! Code repos. `repos()` finds them for the sidebar's Code section: folders holding `.git` (a folder, or a file
//! for a linked worktree) in `~/code`, `~/work` and the top of home, each with the branch its `HEAD` names. It
//! reads files only, never runs git, and keeps what it found until those folders or a `HEAD` change.
//!
//! `guard` runs before a move, rename or trash of a repo, a linked worktree or a folder holding one, and warns
//! first: a linked worktree and its repo record each other's absolute path, so moving either breaks the other.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use autark_common::{kit, theme};
use gtk::prelude::*;
use gtk::{gio, glib, pango};

use crate::menus::Ctx;
use crate::window::Window;
use crate::{dialog, entry, sidebar};

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// A git repo or a linked worktree, for the sidebar's Code section.
#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub path: PathBuf,
    /// The branch checked out, from `HEAD`; `None` when detached or unknown.
    pub branch: Option<String>,
    /// A linked worktree (`.git` is a file naming the main repo).
    pub worktree: bool,
}

thread_local! {
    /// What `repos()` found, and the monitors that say when to look again.
    static FOUND: RefCell<Option<(Vec<Repo>, Vec<gio::FileMonitor>)>> = const { RefCell::new(None) };
    /// What to do when the repos change: build the sidebars again.
    static CHANGED: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
    /// Set while a look is waiting to run, so a burst of changes looks once.
    static PENDING: Cell<bool> = const { Cell::new(false) };
}

pub fn install(win: &Rc<Window>) {
    let app = win.app.clone();
    CHANGED.with(|changed| {
        changed
            .borrow_mut()
            .get_or_insert_with(|| Rc::new(move || app.each_window(sidebar::refresh)));
    });
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// The repos in `~/code`, `~/work` and the top of home, by path.
pub fn repos() -> Vec<Repo> {
    if let Some(repos) = FOUND.with(|found| found.borrow().as_ref().map(|(repos, _)| repos.clone()))
    {
        return repos;
    }
    let home = glib::home_dir();
    let repos = find(&home);
    let monitors = watch(&home, &repos);
    FOUND.with(|found| found.replace(Some((repos.clone(), monitors))));
    repos
}

/// Watches the folders repos are found in and each repo's `HEAD`. Nothing runs until one of them changes.
fn watch(home: &Path, repos: &[Repo]) -> Vec<gio::FileMonitor> {
    let mut monitors = Vec::new();
    for root in roots(home) {
        let Ok(monitor) = gio::File::for_path(&root)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        else {
            continue;
        };
        monitor.connect_changed(|_, file, _, event| {
            // A folder coming or going matters; a file at the top of home being written doesn't.
            let named = file
                .basename()
                .is_some_and(|name| !name.to_string_lossy().starts_with('.'));
            let moved = matches!(
                event,
                gio::FileMonitorEvent::Created
                    | gio::FileMonitorEvent::Deleted
                    | gio::FileMonitorEvent::MovedIn
                    | gio::FileMonitorEvent::MovedOut
                    | gio::FileMonitorEvent::Renamed
            );
            if named && moved {
                look_again();
            }
        });
        monitors.push(monitor);
    }
    for repo in repos {
        let Some((git_dir, _)) = git_of(&repo.path) else {
            continue;
        };
        if let Ok(monitor) = gio::File::for_path(git_dir.join("HEAD"))
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        {
            monitor.connect_changed(|_, _, _, _| look_again());
            monitors.push(monitor);
        }
    }
    monitors
}

/// Finds the repos again once the event is over, and builds the sidebars again if they changed.
fn look_again() {
    if PENDING.with(|pending| pending.replace(true)) {
        return;
    }
    glib::idle_add_local_once(|| {
        PENDING.with(|pending| pending.set(false));
        let home = glib::home_dir();
        let repos = find(&home);
        let same = FOUND.with(|found| {
            found
                .borrow()
                .as_ref()
                .is_some_and(|(old, _)| *old == repos)
        });
        if same {
            return;
        }
        let monitors = watch(&home, &repos);
        FOUND.with(|found| found.replace(Some((repos, monitors))));
        if let Some(changed) = CHANGED.with(|changed| changed.borrow().clone()) {
            changed();
        }
    });
}

/// Where repos are looked for: `~/code`, `~/work` and home itself.
fn roots(home: &Path) -> [PathBuf; 3] {
    [home.join("code"), home.join("work"), home.to_path_buf()]
}

/// The repos one level inside each of `home`'s roots, by path. Dot-folders and links are passed over.
fn find(home: &Path) -> Vec<Repo> {
    let mut repos: Vec<Repo> = Vec::new();
    for root in roots(home) {
        let Ok(items) = std::fs::read_dir(&root) else {
            continue;
        };
        for item in items.flatten() {
            let path = item.path();
            let hidden = item.file_name().to_string_lossy().starts_with('.');
            if hidden || !item.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            if let Some(repo) = repo_at(&path)
                && !repos.iter().any(|known| known.path == path)
            {
                repos.push(repo);
            }
        }
    }
    repos.sort_by(|a, b| a.path.cmp(&b.path));
    repos
}

/// The repo at `dir`, if `dir` holds `.git`.
fn repo_at(dir: &Path) -> Option<Repo> {
    let (git_dir, worktree) = git_of(dir)?;
    let branch = read_small(&git_dir.join("HEAD")).and_then(|head| branch_of(&head));
    Some(Repo {
        path: dir.to_path_buf(),
        branch,
        worktree,
    })
}

/// `dir`'s git folder, and whether `dir` is a linked worktree. `.git` is a folder, or a file saying
/// `gitdir: <path>`: a linked worktree's points into its repo's `.git/worktrees/`, and a submodule's elsewhere.
fn git_of(dir: &Path) -> Option<(PathBuf, bool)> {
    let dot = dir.join(".git");
    if std::fs::symlink_metadata(&dot).ok()?.is_dir() {
        return Some((dot, false));
    }
    let text = read_small(&dot)?;
    let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    let git_dir = dir.join(target);
    let worktree = git_dir
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "worktrees");
    Some((git_dir, worktree))
}

/// The text of a small file git keeps (`HEAD`, a `.git` file, `gitdir`): only a regular file, so a FIFO or a
/// device is never opened, and only its first 4 KiB.
fn read_small(path: &Path) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    // Linux's O_NONBLOCK (as autark-common's copy has it): opening a FIFO doesn't wait for a writer, and what
    // was opened is checked, so a file swapped for a FIFO after a look can't hang this.
    const O_NONBLOCK: i32 = 0o4000;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(4096).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The branch a `HEAD` file names: "ref: refs/heads/main" is main; a bare commit (detached) is none.
fn branch_of(head: &str) -> Option<String> {
    let name = head
        .trim()
        .strip_prefix("ref:")?
        .trim()
        .strip_prefix("refs/heads/")?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// What moving a repo breaks.
#[derive(Debug, PartialEq)]
enum Risk {
    /// A linked worktree: its repo, `main`, records where it is.
    Worktree { main: PathBuf },
    /// A repo whose linked worktrees record where it is.
    Linked { worktrees: Vec<PathBuf> },
    /// A repo with nothing linked to it.
    Alone,
}

/// The most folders `guard` looks through, for all the paths together, before it stops.
const LOOKED: usize = 20_000;

/// The repos and worktrees among `paths` or inside them, with what moving each breaks, and whether it stopped
/// after `budget` folders without looking through them all. Links aren't followed, a link among `paths` isn't
/// looked at (moving it moves only the link), and a repo isn't looked inside.
fn at_risk(paths: &[PathBuf], budget: usize) -> (Vec<(PathBuf, Risk)>, bool) {
    let mut found = Vec::new();
    let mut folders: Vec<PathBuf> = paths
        .iter()
        .filter(|path| std::fs::symlink_metadata(path).is_ok_and(|kind| kind.is_dir()))
        .cloned()
        .collect();
    let mut looked = 0;
    let mut stopped = false;
    while let Some(folder) = folders.pop() {
        if looked == budget {
            stopped = true;
            break;
        }
        looked += 1;
        if let Some(risk) = risk_of(&folder) {
            found.push((folder, risk));
            continue;
        }
        let Ok(items) = std::fs::read_dir(&folder) else {
            continue;
        };
        for item in items.flatten() {
            if item.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(item.path());
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    (found, stopped)
}

/// Whether `path` is a repo or a worktree or holds one, looking through at most `budget` folders; `None` when it
/// ran out before it could tell, or met a folder it can't read. It goes by names alone (a `.git` in a folder, or a
/// bare repo's `HEAD`, `objects` and `refs`), so nothing is opened, and links aren't followed.
pub fn holds_repo(path: &Path, budget: usize) -> Option<bool> {
    let mut folders = vec![path.to_path_buf()];
    let mut looked = 0;
    while let Some(folder) = folders.pop() {
        if looked == budget {
            return None;
        }
        looked += 1;
        let bare = folder.join("HEAD").symlink_metadata().is_ok()
            && folder.join("objects").is_dir()
            && folder.join("refs").is_dir();
        if bare || folder.join(".git").symlink_metadata().is_ok() {
            return Some(true);
        }
        for item in std::fs::read_dir(&folder).ok()? {
            let item = item.ok()?;
            if item.file_type().ok()?.is_dir() {
                folders.push(item.path());
            }
        }
    }
    Some(false)
}

/// What moving the folder `dir` breaks, if it is a repo or a worktree.
fn risk_of(dir: &Path) -> Option<Risk> {
    let (git_dir, worktree) = git_of(dir)?;
    if worktree {
        // <main>/.git/worktrees/<name>
        let main = git_dir.ancestors().nth(3).map(Path::to_path_buf);
        return Some(match main {
            Some(main) => Risk::Worktree { main },
            None => Risk::Alone,
        });
    }
    let mut worktrees: Vec<PathBuf> = std::fs::read_dir(git_dir.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|admin| {
            // <admin>/gitdir names the worktree's `.git` file.
            let text = read_small(&admin.path().join("gitdir"))?;
            let dot_git = admin.path().join(text.trim());
            dot_git.parent().map(Path::to_path_buf)
        })
        .collect();
    worktrees.sort();
    Some(if worktrees.is_empty() {
        Risk::Alone
    } else {
        Risk::Linked { worktrees }
    })
}

/// The links among `found` as `(worktree, repo)`, each once whether it was found from the worktree's side or the repo's.
fn links(found: &[(PathBuf, Risk)]) -> Vec<(&Path, &Path)> {
    let mut all: Vec<(&Path, &Path)> = Vec::new();
    for (repo, risk) in found {
        match risk {
            Risk::Worktree { main } => all.push((repo, main)),
            Risk::Linked { worktrees } => all.extend(
                worktrees
                    .iter()
                    .map(|worktree| (worktree.as_path(), repo.as_path())),
            ),
            Risk::Alone => {}
        }
    }
    let mut once = Vec::new();
    for link in all {
        if !once.contains(&link) {
            once.push(link);
        }
    }
    once
}

/// The warning's heading and detail for moving `paths`, which are or hold the repos in `found`; `stopped` when
/// not every folder in them was looked through.
fn warning(paths: &[PathBuf], found: &[(PathBuf, Risk)], stopped: bool) -> (String, String) {
    let name = |path: &Path| {
        path.file_name().map_or_else(
            || entry::tilde(path),
            |name| name.to_string_lossy().into_owned(),
        )
    };
    let heading = match (paths, found) {
        ([one], [(repo, risk)]) if one == repo => match risk {
            Risk::Worktree { .. } => format!("“{}” is a linked worktree", name(repo)),
            Risk::Linked { worktrees } if worktrees.len() == 1 => {
                format!("“{}” has a linked worktree", name(repo))
            }
            Risk::Linked { .. } => format!("“{}” has linked worktrees", name(repo)),
            Risk::Alone => format!("“{}” is a git repo", name(repo)),
        },
        ([one], []) => format!("“{}” is too big to check for git repos", name(one)),
        (_, []) => "These are too big to check for git repos".to_owned(),
        ([one], [_]) => format!("“{}” holds a git repo", name(one)),
        ([one], _) => format!("“{}” holds {} git repos", name(one), found.len()),
        (_, [_]) => "One of these is a git repo".to_owned(),
        _ => format!("These hold {} git repos", found.len()),
    };
    let mut lines: Vec<String> = Vec::new();
    for (worktree, main) in links(found) {
        let line = format!(
            "“{}” is a linked worktree of “{}”.",
            entry::tilde(worktree),
            entry::tilde(main)
        );
        lines.push(line);
    }
    let linked = !lines.is_empty();
    lines.truncate(4);
    if stopped {
        lines.push(format!(
            "Only the first {} folders were looked through, so there may be git repos this doesn't name.",
            entry::count(LOOKED)
        ));
    }
    lines.push(if linked {
        "A worktree and its repo record each other's place, so moving, renaming or trashing either one breaks \
         the link and git loses track of the worktree."
            .to_owned()
    } else {
        "Moving, renaming or trashing it changes the path that editors, scripts and other tools know it by."
            .to_owned()
    });
    (heading, lines.join("\n"))
}

/// Runs `go_on` once moving, renaming or trashing `paths` is fine: at once when none is or holds a
/// repo, after the user has said so when one does, and never when they cancel.
/// The folders are looked through on a worker thread, so a big one doesn't stop the window.
pub fn guard(win: &Window, paths: &[PathBuf], go_on: impl FnOnce(&Window) + 'static) {
    let me = win.me.clone();
    let paths = paths.to_vec();
    glib::spawn_future_local(async move {
        let looking = paths.clone();
        let Ok((found, stopped)) = gio::spawn_blocking(move || at_risk(&looking, LOOKED)).await
        else {
            return;
        };
        let Some(this) = me.upgrade() else {
            return;
        };
        if found.is_empty() && !stopped {
            go_on(&this);
            return;
        }
        ask(&this, &paths, &found, stopped, go_on);
    });
}

/// The warning itself: Cancel, the default, leaves everything where it is.
fn ask(
    win: &Window,
    paths: &[PathBuf],
    found: &[(PathBuf, Risk)],
    stopped: bool,
    go_on: impl FnOnce(&Window) + 'static,
) {
    let (heading, detail) = warning(paths, found, stopped);
    let question = dialog::confirm(win, &heading, &detail, "Continue", false, go_on);
    if let [(worktree, main)] = links(found)[..] {
        question.width(460);
        question.add(&tied(main, worktree));
    }
}

/// A repo and its one linked worktree as two folders joined by a line.
fn tied(main: &Path, worktree: &Path) -> gtk::Box {
    let pair = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    pair.set_halign(gtk::Align::Center);
    pair.set_margin_top(8);
    pair.set_margin_bottom(8);
    let folder = |path: &Path, pages: usize| {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let name = gtk::Label::builder()
            .label(path.file_name().unwrap_or_default().to_string_lossy())
            .ellipsize(pango::EllipsizeMode::Middle)
            .max_width_chars(16)
            .build();
        name.add_css_class("ask-label");
        column.append(&dialog::folder_art(72, pages));
        column.append(&name);
        column
    };
    let tie = gtk::DrawingArea::builder()
        .content_width(96)
        .content_height(24)
        // Level with the middle of the folders, not of the folders and their names.
        .valign(gtk::Align::Start)
        .margin_top(27)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&tie);
    tie.set_draw_func(|_, cr, _, _| {
        kit::source(cr, &theme::look().palette.accent);
        cr.set_line_width(2.0);
        for (from, to) in [
            ((4.0, 12.0), (92.0, 12.0)),
            ((4.0, 8.0), (4.0, 16.0)),
            ((92.0, 8.0), (92.0, 16.0)),
        ] {
            cr.move_to(from.0, from.1);
            cr.line_to(to.0, to.1);
        }
        let _ = cr.stroke();
    });
    pair.append(&folder(main, 3));
    pair.append(&tie);
    pair.append(&folder(worktree, 2));
    pair
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("autark-files-code-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A repo at `dir` on `head`, as `git init` leaves one.
    fn repo(dir: &Path, head: &str) {
        std::fs::create_dir_all(dir.join(".git/refs/heads")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), format!("{head}\n")).unwrap();
    }

    /// A linked worktree of `main` at `dir`, as `git worktree add` leaves one.
    fn worktree(main: &Path, dir: &Path, branch: &str) {
        let name = dir.file_name().unwrap();
        let admin = main.join(".git/worktrees").join(name);
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(admin.join("HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", dir.join(".git").display()),
        )
        .unwrap();
        std::fs::write(dir.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    }

    /// An owner-like home: code/app with a worktree code/app-feature, code/site detached, work/api, a repo
    /// at the top of home, a nested repo in app, and folders that aren't repos.
    fn home(temp: &Temp) -> PathBuf {
        let home = temp.0.clone();
        repo(&home.join("code/app"), "ref: refs/heads/main");
        worktree(
            &home.join("code/app"),
            &home.join("code/app-feature"),
            "feature",
        );
        repo(
            &home.join("code/site"),
            "3f9a1c0de5b7a8e6f4d2c1b0a9e8d7c6b5a4f3e2",
        );
        repo(&home.join("work/api"), "ref: refs/heads/release/1.2");
        repo(&home.join("galley"), "ref: refs/heads/main");
        repo(&home.join("code/app/vendor/lib"), "ref: refs/heads/main");
        repo(&home.join(".oh-my-zsh"), "ref: refs/heads/master");
        std::fs::create_dir_all(home.join("code/notes")).unwrap();
        std::fs::create_dir_all(home.join("Documents/Projects")).unwrap();
        home
    }

    /// What `guard` finds under `paths`, having looked through them all.
    fn look(paths: &[PathBuf]) -> Vec<(PathBuf, Risk)> {
        let (found, stopped) = at_risk(paths, LOOKED);
        assert!(!stopped);
        found
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn moving_a_worktree_asks_and_goes_on_only_on_continue() {
        use crate::dialog::testing::*;

        let win = window();
        let code = glib::home_dir().join("code");
        repo(&code.join("asked-main"), "ref: refs/heads/main");
        worktree(&code.join("asked-main"), &code.join("asked-tree"), "tree");
        let tree = code.join("asked-tree");
        let went = Rc::new(Cell::new(0));
        let ask = || {
            let went = went.clone();
            guard(&win, std::slice::from_ref(&tree), move |_| {
                went.set(went.get() + 1)
            });
            spin();
            question()
        };

        let asked_now = ask();
        let said = words(&asked_now);
        assert_eq!(said[0], "“asked-tree” is a linked worktree");
        assert!(
            said[1].contains("“~/code/asked-tree” is a linked worktree of “~/code/asked-main”.")
        );
        // The two are drawn, the repo first.
        assert_eq!(said[2..4], ["asked-main", "asked-tree"]);
        enter(&asked_now);
        spin();
        assert!(asked().is_empty());
        assert_eq!(went.get(), 0, "Enter cancels");

        escape(&ask());
        spin();
        assert_eq!(went.get(), 0, "Escape cancels");

        button(&ask(), "Continue").emit_clicked();
        spin();
        assert_eq!(went.get(), 1);

        // Nothing to warn about: no question.
        let plain = code.join("asked-plain");
        std::fs::create_dir_all(&plain).unwrap();
        let went_on = went.clone();
        guard(&win, std::slice::from_ref(&plain), move |_| {
            went_on.set(went_on.get() + 1)
        });
        spin();
        assert!(asked().is_empty());
        assert_eq!(went.get(), 2);
    }

    #[test]
    fn a_submodule_is_a_repo_and_not_a_worktree() {
        let temp = Temp::new("submodule");
        let lib = temp.0.join("app/lib");
        repo(&temp.0.join("app"), "ref: refs/heads/main");
        let modules = temp.0.join("app/.git/modules/lib");
        std::fs::create_dir_all(&modules).unwrap();
        std::fs::write(modules.join("HEAD"), "ref: refs/heads/stable\n").unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join(".git"), "gitdir: ../.git/modules/lib\n").unwrap();
        let found = repo_at(&lib).unwrap();
        assert!(!found.worktree);
        assert_eq!(found.branch.as_deref(), Some("stable"));
        assert_eq!(risk_of(&lib), Some(Risk::Alone));
    }

    #[test]
    fn only_small_regular_files_are_read() {
        let temp = Temp::new("small");
        // HEAD a folder: no branch, and nothing goes wrong.
        std::fs::create_dir_all(temp.0.join("odd/.git/HEAD")).unwrap();
        assert_eq!(repo_at(&temp.0.join("odd")).unwrap().branch, None);
        assert_eq!(read_small(&temp.0.join("odd/.git/HEAD")), None);
        // A huge `.git` file: its first line still counts, and only 4 KiB are read.
        let big = temp.0.join("big");
        std::fs::create_dir_all(&big).unwrap();
        let text = format!(
            "gitdir: {}\n{}",
            temp.0.join("elsewhere").display(),
            "x".repeat(100_000)
        );
        std::fs::write(big.join(".git"), text).unwrap();
        assert_eq!(read_small(&big.join(".git")).unwrap().len(), 4096);
        assert_eq!(git_of(&big).unwrap(), (temp.0.join("elsewhere"), false));
    }

    #[test]
    fn a_fifo_is_never_waited_on() {
        let temp = Temp::new("fifo");
        let fifo = temp.0.join("HEAD");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !made.is_ok_and(|status| status.success()) {
            return; // no mkfifo here
        }
        // Opened without O_NONBLOCK this would wait for a writer for ever.
        assert_eq!(read_small(&fifo), None);
    }

    #[test]
    fn a_link_to_a_repo_is_moved_without_a_warning() {
        let temp = Temp::new("link");
        repo(&temp.0.join("app"), "ref: refs/heads/main");
        std::os::unix::fs::symlink(temp.0.join("app"), temp.0.join("app-link")).unwrap();
        assert_eq!(
            at_risk(&[temp.0.join("app-link")], LOOKED),
            (Vec::new(), false)
        );
    }

    #[test]
    fn one_budget_for_all_the_paths_and_a_warning_when_it_runs_out() {
        let temp = Temp::new("budget");
        let (a, b) = (temp.0.join("a"), temp.0.join("b"));
        for n in 0..3 {
            std::fs::create_dir_all(a.join(n.to_string())).unwrap();
            std::fs::create_dir_all(b.join(n.to_string())).unwrap();
        }
        // a and b and their three folders each are eight: six aren't enough for both, though each alone fits.
        assert_eq!(at_risk(std::slice::from_ref(&a), 6), (Vec::new(), false));
        let (found, stopped) = at_risk(&[a.clone(), b.clone()], 6);
        assert!(found.is_empty() && stopped);
        let (heading, detail) = warning(std::slice::from_ref(&a), &found, true);
        assert_eq!(heading, "“a” is too big to check for git repos");
        assert!(detail.contains("may be git repos"));
        assert_eq!(
            warning(&[a, b], &found, true).0,
            "These are too big to check for git repos"
        );
    }

    #[test]
    fn a_folder_holding_a_repo_is_told_by_names_within_a_budget() {
        let temp = Temp::new("holds");
        repo(&temp.0.join("old/deep/app"), "ref: refs/heads/main");
        std::fs::create_dir_all(temp.0.join("plain/a/b")).unwrap();
        std::fs::create_dir_all(temp.0.join("linked")).unwrap();
        std::fs::write(temp.0.join("linked/.git"), "gitdir: /elsewhere\n").unwrap();
        assert_eq!(holds_repo(&temp.0.join("old"), 100), Some(true));
        assert_eq!(holds_repo(&temp.0.join("linked"), 100), Some(true));
        assert_eq!(holds_repo(&temp.0.join("plain"), 100), Some(false));
        // plain, a and b are three folders: two aren't enough to tell.
        assert_eq!(holds_repo(&temp.0.join("plain"), 2), None);
    }

    #[test]
    fn a_bare_repo_is_a_repo_and_a_folder_that_cannot_be_read_is_not_said_to_hold_none() {
        use std::os::unix::fs::PermissionsExt;
        let temp = Temp::new("bare");
        for folder in [
            "mirrors/app.git/objects",
            "mirrors/app.git/refs",
            "notes/objects",
        ] {
            std::fs::create_dir_all(temp.0.join(folder)).unwrap();
        }
        std::fs::write(
            temp.0.join("mirrors/app.git/HEAD"),
            "ref: refs/heads/main\n",
        )
        .unwrap();
        std::fs::write(temp.0.join("notes/HEAD"), "not a repo").unwrap();
        assert_eq!(holds_repo(&temp.0.join("mirrors"), 100), Some(true));
        assert_eq!(holds_repo(&temp.0.join("notes"), 100), Some(false));

        let locked = temp.0.join("closed/locked");
        std::fs::create_dir_all(&locked).unwrap();
        let mode = |mode| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode));
        mode(0).unwrap();
        // Root reads it all the same, and then there is nothing to check.
        if std::fs::read_dir(&locked).is_err() {
            assert_eq!(holds_repo(&temp.0.join("closed"), 100), None);
        }
        mode(0o700).unwrap();
    }

    #[test]
    fn branches_come_from_head() {
        assert_eq!(branch_of("ref: refs/heads/main\n").as_deref(), Some("main"));
        assert_eq!(
            branch_of("ref: refs/heads/release/1.2").as_deref(),
            Some("release/1.2")
        );
        assert_eq!(
            branch_of("3f9a1c0de5b7a8e6f4d2c1b0a9e8d7c6b5a4f3e2\n"),
            None
        );
        assert_eq!(branch_of("ref: refs/remotes/origin/main"), None);
        assert_eq!(branch_of(""), None);
    }

    #[test]
    fn repos_are_found_in_code_work_and_the_top_of_home() {
        let temp = Temp::new("find");
        let home = home(&temp);
        let found = find(&home);
        let at = |path: &str| home.join(path);
        assert_eq!(
            found,
            [
                Repo {
                    path: at("code/app"),
                    branch: Some("main".into()),
                    worktree: false
                },
                Repo {
                    path: at("code/app-feature"),
                    branch: Some("feature".into()),
                    worktree: true
                },
                Repo {
                    path: at("code/site"),
                    branch: None,
                    worktree: false
                },
                Repo {
                    path: at("galley"),
                    branch: Some("main".into()),
                    worktree: false
                },
                Repo {
                    path: at("work/api"),
                    branch: Some("release/1.2".into()),
                    worktree: false
                },
            ]
        );
    }

    #[test]
    fn a_home_without_repos_has_none() {
        let temp = Temp::new("none");
        std::fs::create_dir_all(temp.0.join("code/notes")).unwrap();
        assert!(find(&temp.0).is_empty());
        assert!(look(&[temp.0.join("code")]).is_empty());
    }

    #[test]
    fn moving_a_worktree_or_its_repo_names_the_link() {
        let temp = Temp::new("worktree");
        let home = home(&temp);
        let (app, feature) = (home.join("code/app"), home.join("code/app-feature"));

        let found = look(std::slice::from_ref(&feature));
        assert_eq!(
            found,
            [(feature.clone(), Risk::Worktree { main: app.clone() })]
        );
        let (heading, detail) = warning(std::slice::from_ref(&feature), &found, false);
        assert_eq!(heading, "“app-feature” is a linked worktree");
        assert!(detail.contains(&format!(
            "“{}” is a linked worktree of “{}”.",
            feature.display(),
            app.display()
        )));

        let found = look(std::slice::from_ref(&app));
        assert_eq!(
            found,
            [(
                app.clone(),
                Risk::Linked {
                    worktrees: vec![feature.clone()]
                }
            )]
        );
        let (heading, detail) = warning(std::slice::from_ref(&app), &found, false);
        assert_eq!(heading, "“app” has a linked worktree");
        assert!(detail.contains("app-feature"));
    }

    #[test]
    fn a_folder_holding_repos_or_a_nested_one_is_guarded_too() {
        let temp = Temp::new("holding");
        let home = home(&temp);
        let code = home.join("code");
        let found = look(std::slice::from_ref(&code));
        let paths: Vec<PathBuf> = found.iter().map(|(path, _)| path.clone()).collect();
        // The nested repo is inside app, which is warned about already.
        assert_eq!(
            paths,
            [
                home.join("code/app"),
                home.join("code/app-feature"),
                home.join("code/site")
            ]
        );
        let (heading, detail) = warning(std::slice::from_ref(&code), &found, false);
        assert_eq!(heading, "“code” holds 3 git repos");
        assert_eq!(detail.matches("is a linked worktree of").count(), 1);

        let vendor = home.join("code/app/vendor");
        let found = look(std::slice::from_ref(&vendor));
        assert_eq!(found, [(home.join("code/app/vendor/lib"), Risk::Alone)]);
        assert_eq!(
            warning(std::slice::from_ref(&vendor), &found, false).0,
            "“vendor” holds a git repo"
        );

        let site = home.join("code/site");
        let found = look(std::slice::from_ref(&site));
        let (heading, detail) = warning(std::slice::from_ref(&site), &found, false);
        assert_eq!(heading, "“site” is a git repo");
        assert!(!detail.contains("worktree"));

        assert!(look(&[home.join("Documents"), home.join("code/notes")]).is_empty());
    }
}
