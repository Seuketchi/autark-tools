//! Notes: Apple Notes on the surface, Obsidian underneath. Every note is a Markdown file in a
//! folder you choose (the vault), linked with `[[note name]]`.
//!
//! `autark-notes [folder]` opens that folder; otherwise `vault` from notes.toml, the last vault
//! opened, or `~/Notes`. `autark-notes <file>` opens one plain-text file on its own, with no vault.

mod config;
mod editor;
mod file;
mod graph;
mod markdown;
#[cfg(test)]
#[path = "../../autark-common/testing/pane_check.rs"]
mod pane_check;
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

fn main() -> glib::ExitCode {
    // Every `autark-notes …` comes here, to the copy already running if there is one, so the file it names is the
    // one you get, whatever was opened first.
    let app = gtk::Application::builder()
        .application_id("org.autark.Notes")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_startup(|_| load_css());
    let notes: RefCell<Option<Rc<window::Notes>>> = RefCell::default();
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
            Target::Vault(folder) => {
                if let Some(notes) = &*notes.borrow() {
                    if let Some(folder) = folder.filter(|folder| *folder != notes.root()) {
                        notes.set_vault(&folder);
                    }
                    notes.window.present();
                    return glib::ExitCode::SUCCESS;
                }
                let root = vault_root(folder);
                if let Err(err) = std::fs::create_dir_all(&root) {
                    eprintln!("notes: {}: {err}", root.display());
                }
                config::remember_vault(&root);
                let window = window::Notes::new(app, &root);
                window.window.present();
                notes.replace(Some(window));
            }
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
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

fn vault_root(arg: Option<PathBuf>) -> PathBuf {
    let config: config::Notes = autark_common::config::load("notes");
    let root = arg
        .or_else(|| config.vault.as_deref().map(config::expand))
        .or_else(config::last_vault)
        .unwrap_or_else(|| config::home().join("Notes"));
    std::path::absolute(&root).unwrap_or(root)
}

fn load_css() {
    autark_common::app::install(include_str!("notes.css"));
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
        let css = include_str!("notes.css");
        let at = css.find("/* Frost:").expect("a Frost section");
        let (linen, frost) = css.split_at(at);
        for selector in selectors(linen) {
            assert!(selector.contains(":not(.frost)"), "{selector}");
        }
        let frost = selectors(frost);
        assert!(frost.len() > 20);
        for selector in frost {
            assert!(
                selector.starts_with("window.notes.") && selector.contains(".frost"),
                "{selector}"
            );
        }
    }
}
