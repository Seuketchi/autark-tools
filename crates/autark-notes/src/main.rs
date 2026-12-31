//! Notes: Apple Notes on the surface, Obsidian underneath. Every note is a Markdown file in a
//! folder you choose (the vault), linked with `[[note name]]`.
//!
//! `autark-notes [folder]` opens that folder; otherwise `vault` from notes.toml, the last vault
//! opened, or `~/Notes`. `autark-notes <file>` opens one plain-text file on its own, with no vault.

mod colours;
mod config;
mod dialog;
mod editor;
mod file;
mod graph;
mod markdown;
#[cfg(test)]
#[path = "../../autark-common/testing/pane_check.rs"]
mod pane_check;
mod paper;
mod save;
mod state;
mod switcher;
mod vault;
mod window;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

/// The app's style sheets: `(file, its text)`, and all of them as one sheet.
macro_rules! sheets {
    ($($path:literal),+) => {
        #[cfg(test)]
        const SHEETS: &[(&str, &str)] = &[$(($path, include_str!($path))),+];
        const CSS: &str = concat!($(include_str!($path)),+);
    };
}
// file.css comes first: where the one pane's rules weigh the same as its own, the pane's win.
sheets!(
    "css/file.css",
    "css/shell.css",
    "css/sidebar.css",
    "css/list.css",
    "css/editor.css",
    "css/linking.css",
    "css/foot.css",
    "css/tabs.css",
    "css/find.css",
    "css/cards.css",
    "css/paper.css",
    "css/map.css",
    "css/graph.css",
    "css/home.css",
    "css/folder.css",
    "css/search.css",
    "css/quick.css",
    "css/first.css"
);

fn main() -> glib::ExitCode {
    // Every `autark-notes …` comes here, to the copy already running if there is one, so the file it names is the
    // one you get, whatever was opened first.
    let app = gtk::Application::builder()
        .application_id("org.autark.Notes")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_startup(|_| load_css());
    let notes = Kept::default();
    let files: RefCell<Vec<(PathBuf, glib::WeakRef<gtk::ApplicationWindow>)>> = RefCell::default();
    app.connect_command_line(move |app, line| {
        let arg = line
            .arguments()
            .get(1)
            .map(|arg| resolve(line.cwd().as_deref(), Path::new(arg)));
        match target(arg) {
            Target::File(path) => {
                let mut files = files.borrow_mut();
                if let Some(window) = open_window(&mut files, |window| window.upgrade(), &path) {
                    window.present();
                } else if let Some(window) = file::open(app, &path) {
                    files.push((path, window.downgrade()));
                    window.present();
                }
            }
            Target::Vault(folder) => show_vault(app, &notes, folder),
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}

/// The Notes window while there is one.
type Kept = Rc<RefCell<Option<Rc<window::Notes>>>>;

/// Brings up the Notes window, on `folder` if one is named.
fn show_vault(app: &gtk::Application, kept: &Kept, folder: Option<PathBuf>) {
    let open = kept.borrow().clone();
    if let Some(notes) = open {
        if let Some(folder) = folder {
            notes.open_named(&folder);
        }
        notes.window.present();
        return;
    }
    let notes = window::open::open(app, folder);
    // A closed window is gone for good: the next time, Notes is opened afresh.
    let forget = kept.clone();
    // Not `destroy`, which waits for the last reference, and one of them is in `kept`.
    notes.window.connect_unrealize(move |_| {
        forget.take();
    });
    notes.window.present();
    kept.replace(Some(notes));
}

/// What a command line asks for.
#[derive(Debug, PartialEq)]
enum Target {
    /// A plain file, by its real path, so two names for one file find the same window.
    File(PathBuf),
    /// The vault: the folder given, or the usual one.
    Vault(Option<PathBuf>),
}

fn target(arg: Option<PathBuf>) -> Target {
    match arg {
        Some(path) if path.is_file() => Target::File(std::fs::canonicalize(&path).unwrap_or(path)),
        folder => Target::Vault(folder),
    }
}

/// `arg` as the command that sent it meant it: from its own folder, not ours.
fn resolve(cwd: Option<&Path>, arg: &Path) -> PathBuf {
    match cwd {
        Some(cwd) if arg.is_relative() => cwd.join(arg),
        _ => arg.to_owned(),
    }
}

/// The window already showing `path`, forgetting windows that have closed.
fn open_window<W, L>(
    open: &mut Vec<(PathBuf, W)>,
    live: impl Fn(&W) -> Option<L>,
    path: &Path,
) -> Option<L> {
    open.retain(|(_, window)| live(window).is_some());
    open.iter()
        .find(|(open, _)| open == path)
        .and_then(|(_, window)| live(window))
}

fn load_css() {
    autark_common::app::install(CSS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_opens_as_itself_and_no_argument_opens_the_vault() {
        let dir = std::env::temp_dir().join(format!("autark-notes-target-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        let real = |name: &str| std::fs::canonicalize(dir.join(name)).unwrap();
        // Each command line is read on its own: b.txt after a.txt is b.txt, and plain Notes is the vault.
        assert_eq!(target(Some(dir.join("a.txt"))), Target::File(real("a.txt")));
        assert_eq!(
            target(Some(resolve(Some(&dir), Path::new("b.txt")))),
            Target::File(real("b.txt"))
        );
        assert_eq!(target(None), Target::Vault(None));
        assert_eq!(target(Some(dir.clone())), Target::Vault(Some(dir.clone())));
        // Another name for the same file is the same file.
        assert_eq!(
            target(Some(dir.join(".").join("a.txt"))),
            Target::File(real("a.txt"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_relative_path_is_read_from_the_senders_folder() {
        assert_eq!(
            resolve(Some(Path::new("/home/me/src")), Path::new("a.txt")),
            Path::new("/home/me/src/a.txt")
        );
        assert_eq!(
            resolve(Some(Path::new("/x")), Path::new("/etc/hosts")),
            Path::new("/etc/hosts")
        );
        assert_eq!(resolve(None, Path::new("a.txt")), Path::new("a.txt"));
    }

    #[test]
    fn a_file_already_open_comes_up_in_its_own_window() {
        // Windows as numbers, `None` once closed.
        let mut open = vec![
            (PathBuf::from("/n/a.txt"), Some(1)),
            (PathBuf::from("/n/b.txt"), None),
        ];
        assert_eq!(
            open_window(&mut open, |w| *w, Path::new("/n/a.txt")),
            Some(1)
        );
        assert_eq!(open_window(&mut open, |w| *w, Path::new("/n/b.txt")), None);
        assert_eq!(open.len(), 1, "the closed window is forgotten");
        assert_eq!(open_window(&mut open, |w| *w, Path::new("/n/c.txt")), None);
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn notes_closed_while_a_file_window_is_up_opens_afresh() {
        let app = gtk::Application::new(None::<&str>, Default::default());
        app.register(None::<&gio::Cancellable>).unwrap();
        let root = std::env::temp_dir().join(format!("autark-notes-again-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let settle = || while glib::MainContext::default().iteration(false) {};
        let kept = Kept::default();
        show_vault(&app, &kept, Some(root.clone()));
        let first = kept.borrow().as_ref().expect("Notes").window.clone();
        settle();
        first.close();
        settle();
        assert!(kept.borrow().is_none(), "the closed Notes is still kept");
        show_vault(&app, &kept, None);
        settle();
        let second = kept.borrow().as_ref().expect("Notes").window.clone();
        assert_ne!(first, second, "the closed window was shown again");
        assert!(second.is_visible());
        // The application holds it, so closing a file's window does not quit from under it.
        assert!(app.windows().contains(second.upcast_ref()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// "Open note", "Use ~/Notes", "Try again", "New note" and "Create …": what a page asks for first.
    #[test]
    fn primary_buttons_are_filled_with_the_accent_in_linen() {
        let (_, css) = SHEETS
            .iter()
            .find(|(file, _)| *file == "css/shell.css")
            .expect("the window's sheet");
        let linen = css.split("/* Frost:").next().unwrap();
        let rule = linen
            .split_once("window.notes:not(.frost) button.primary {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .expect("a rule for them")
            .0;
        assert!(rule.contains("background-color: @accent;"), "{rule}");
        assert!(rule.contains("color: @on_accent;"), "{rule}");
    }

    /// The selectors of every rule in `css`, comments dropped.
    fn selectors(css: &str) -> Vec<String> {
        let mut plain = String::new();
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            plain.push_str(&rest[..start]);
            rest = rest[start..]
                .split_once("*/")
                .map_or("", |(_, after)| after);
        }
        plain.push_str(rest);
        plain
            .split('}')
            .filter_map(|rule| rule.split_once('{'))
            .flat_map(|(head, _)| head.split(',').map(|s| s.trim().to_owned()))
            .filter(|selector| !selector.is_empty())
            .collect()
    }

    #[test]
    fn linen_rules_stay_out_of_frost_and_frost_rules_out_of_linen() {
        let mut in_frost = 0;
        for (file, css) in SHEETS {
            let at = css
                .find("/* Frost:")
                .unwrap_or_else(|| panic!("{file}: a Frost section"));
            let (linen, frost) = css.split_at(at);
            for selector in selectors(linen) {
                assert!(selector.contains(":not(.frost)"), "{file}: {selector}");
            }
            let frost = selectors(frost);
            in_frost += frost.len();
            for selector in frost {
                assert!(
                    selector.starts_with("window.notes.") && selector.contains(".frost"),
                    "{file}: {selector}"
                );
            }
        }
        assert!(in_frost > 20);
    }
}
