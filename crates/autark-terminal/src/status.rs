//! The status bar under a window's terminals, off unless `terminal.toml` asks for it: the current pane's folder, the git
//! branch checked out there, and how the last command ended and how long it took. It is brought up to date by what the
//! terminal says (a prompt, a new folder) and by another pane coming to the front, never by a timer. The branch is read
//! from the repository's HEAD on a worker thread; git itself isn't run.

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib, pango};
use vte::Terminal;

use crate::{config, integration, pane, tab};

/// What a repository has checked out.
#[derive(Debug, PartialEq)]
pub enum Head {
    Branch(String),
    /// A commit by itself, by the start of its name.
    Detached(String),
}

/// What is checked out in the repository that `folder` is in, or None outside one.
pub fn head(folder: &Path) -> Option<Head> {
    let (holder, dot) = folder.ancestors().find_map(|holder| {
        let dot = holder.join(".git");
        dot.exists().then_some((holder, dot))
    })?;
    // A worktree and a submodule have a file there that says where their HEAD is.
    let repository = if dot.is_dir() {
        dot
    } else {
        holder.join(start_of(&dot)?.strip_prefix("gitdir:")?.trim())
    };
    parse(&start_of(&repository.join("HEAD"))?)
}

/// The start of a small file. Anything but a plain file is left alone: opening a pipe would wait for ever.
fn start_of(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// Whether `character` would start a line in a label, or is one that can't be seen.
fn breaks(character: char) -> bool {
    character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
}

/// `text` to be shown on the one line: what would break it stands as the replacement character.
pub(crate) fn one_line(text: &str) -> String {
    text.replace(breaks, "\u{fffd}")
}

fn parse(head: &str) -> Option<Head> {
    // Git writes one line, and allows no control character in a ref's name.
    let head = head.lines().next()?.trim();
    if head.chars().any(char::is_control) {
        return None;
    }
    if let Some(name) = head.strip_prefix("ref: ") {
        let name = name.strip_prefix("refs/heads/").unwrap_or(name);
        // ".invalid" stands there where the refs are kept as reftables, which say the branch elsewhere.
        return (!name.is_empty() && !name.starts_with('.')).then(|| Head::Branch(name.to_owned()));
    }
    let commit = head.len() >= 40 && head.bytes().all(|byte| byte.is_ascii_hexdigit());
    commit.then(|| Head::Detached(head[..7].to_owned()))
}

/// `folder` with the home folder written `~`, on one line whatever its name holds.
fn shorten(folder: &Path, home: &Path) -> String {
    one_line(&match folder.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => folder.display().to_string(),
    })
}

/// How a command ended and how long it took.
fn ended(status: u8, took: Duration) -> String {
    // The times are of when the shell was heard, which is not to the millisecond.
    let took = if took < Duration::from_secs(1) {
        "<1 s".to_owned()
    } else if took < Duration::from_secs(10) {
        format!("{:.1} s", took.as_secs_f64())
    } else {
        pane::spell(took)
    };
    format!("exit {status} · {took}")
}

pub struct Status {
    pub bar: gtk::Box,
    folder: gtk::Label,
    branch: gtk::Label,
    last: gtk::Label,
    /// The pane shown, with what listens to it.
    followed: RefCell<Option<(glib::WeakRef<Terminal>, glib::SignalHandlerId)>>,
    /// Counts the reads of HEAD, so that one overtaken by another is dropped.
    reads: Cell<u64>,
}

impl Status {
    pub fn new() -> Rc<Self> {
        let label = |ellipsize| {
            gtk::Label::builder()
                .ellipsize(ellipsize)
                .single_line_mode(true)
                .visible(false)
                .build()
        };
        let folder = label(pango::EllipsizeMode::Middle);
        let branch = label(pango::EllipsizeMode::End);
        let last = label(pango::EllipsizeMode::None);
        last.set_hexpand(true);
        last.set_halign(gtk::Align::End);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        bar.add_css_class("status-bar");
        bar.set_visible(config::current().status_bar);
        bar.append(&folder);
        bar.append(&branch);
        bar.append(&last);
        let this = Rc::new(Self {
            bar,
            folder,
            branch,
            last,
            followed: RefCell::default(),
            reads: Cell::new(0),
        });
        config::on_change({
            let this = Rc::downgrade(&this);
            move |config| match this.upgrade() {
                Some(this) => {
                    this.bar.set_visible(config.status_bar);
                    this.refresh();
                    true
                }
                None => false,
            }
        });
        this
    }

    /// Shows `terminal`, and goes on showing what it comes to.
    pub fn follow(self: &Rc<Self>, terminal: &Terminal) {
        let shown = self
            .followed
            .borrow()
            .as_ref()
            .is_some_and(|(old, _)| old.upgrade().as_ref() == Some(terminal));
        if !shown {
            if let Some((old, handler)) = self.followed.take()
                && let Some(old) = old.upgrade()
            {
                old.disconnect(handler);
            }
            let this = Rc::downgrade(self);
            // Prompts and folders are termprops. The integration's own listener was there first, so by now a command's
            // end is noted.
            let handler = terminal.connect_local("termprops-changed", false, move |_| {
                if let Some(this) = this.upgrade() {
                    this.refresh();
                }
                Some(false.into())
            });
            self.followed.replace(Some((terminal.downgrade(), handler)));
        }
        self.refresh();
    }

    /// Reads what there is to show; nothing while the bar is off.
    fn refresh(self: &Rc<Self>) {
        let followed = self
            .followed
            .borrow()
            .as_ref()
            .and_then(|(t, _)| t.upgrade());
        let Some(terminal) = followed.filter(|_| config::current().status_bar) else {
            return;
        };

        let last = integration::last(&terminal);
        self.last.set_visible(last.is_some());
        if let Some((status, took)) = last {
            self.last.set_label(&ended(status, took));
            if status == 0 {
                self.last.remove_css_class("failed");
            } else {
                self.last.add_css_class("failed");
            }
        }

        let read = self.reads.get() + 1;
        self.reads.set(read);
        let folder = tab::folder(&terminal);
        let shown = folder.as_deref().map(|f| shorten(f, &glib::home_dir()));
        let shown = shown.unwrap_or_default();
        // Another folder's branch isn't left beside this one while its own is read.
        if self.folder.label() != shown {
            self.branch.set_visible(false);
        }
        self.folder.set_label(&shown);
        self.folder.set_visible(!shown.is_empty());
        let Some(folder) = folder else {
            return;
        };
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let head = gio::spawn_blocking(move || head(&folder)).await;
            if let Some(this) = this.upgrade()
                && this.reads.get() == read
            {
                this.show(head.ok().flatten());
            }
        });
    }

    fn show(&self, head: Option<Head>) {
        self.branch.set_visible(head.is_some());
        match head {
            Some(Head::Branch(name)) => self.branch.set_label(&one_line(&name)),
            Some(Head::Detached(commit)) => self.branch.set_label(&format!("detached at {commit}")),
            None => {}
        }
    }
}

#[cfg(test)]
impl Status {
    /// What the bar reads, left to right.
    pub fn reads_out(&self) -> Vec<String> {
        [&self.folder, &self.branch, &self.last]
            .into_iter()
            .filter(|label| label.is_visible())
            .map(|label| label.label().to_string())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A folder of the test's own, emptied.
    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!(
            "autark-terminal-status-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).expect("a scratch folder");
        folder
    }

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("made");
        std::fs::write(path, text).expect("written");
    }

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    fn branch(name: &str) -> Option<Head> {
        Some(Head::Branch(name.to_owned()))
    }

    #[test]
    fn the_branch_is_read_from_the_repository_a_folder_is_in() {
        let root = scratch("branch");
        put(&root.join(".git/HEAD"), "ref: refs/heads/feature/status\n");
        std::fs::create_dir_all(root.join("src/deep")).expect("made");
        assert_eq!(head(&root), branch("feature/status"));
        assert_eq!(head(&root.join("src/deep")), branch("feature/status"));
        std::fs::remove_dir_all(root).expect("tidied");
    }

    #[test]
    fn a_worktree_and_a_submodule_say_where_their_head_is() {
        let root = scratch("worktree");
        put(&root.join("main/.git/HEAD"), "ref: refs/heads/main\n");
        let kept = root.join("main/.git/worktrees/other");
        put(&kept.join("HEAD"), "ref: refs/heads/other\n");
        put(
            &root.join("other/.git"),
            &format!("gitdir: {}\n", kept.display()),
        );
        assert_eq!(head(&root.join("other")), branch("other"));
        // A submodule's is written from where its folder is.
        put(
            &root.join("main/.git/modules/lib/HEAD"),
            "ref: refs/heads/pinned\n",
        );
        put(&root.join("main/lib/.git"), "gitdir: ../.git/modules/lib\n");
        assert_eq!(head(&root.join("main/lib")), branch("pinned"));
        std::fs::remove_dir_all(root).expect("tidied");
    }

    #[test]
    fn only_the_first_line_of_head_is_read_and_nothing_shown_breaks_it() {
        assert_eq!(
            parse(&"ref: refs/heads/main\n".repeat(1500)),
            branch("main")
        );
        assert_eq!(parse("ref: refs/heads/main\r\nmore"), branch("main"));
        assert_eq!(parse("\nref: refs/heads/main"), None);
        assert_eq!(parse("ref: refs/heads/a\rb"), None);
        assert_eq!(parse("ref: refs/heads/a\u{1b}[31m"), None);
        assert_eq!(
            shorten(Path::new("/a/b\n\nc\u{2028}d\te"), Path::new("/home/x")),
            "/a/b\u{fffd}\u{fffd}c\u{fffd}d\u{fffd}e"
        );
    }

    #[test]
    fn a_commit_checked_out_by_itself_is_named_by_its_start() {
        let root = scratch("detached");
        put(&root.join(".git/HEAD"), &format!("{COMMIT}\n"));
        assert_eq!(head(&root), Some(Head::Detached("0123456".to_owned())));
        std::fs::remove_dir_all(root).expect("tidied");
    }

    #[test]
    fn outside_a_repository_or_in_a_broken_one_there_is_none() {
        let root = scratch("none");
        assert_eq!(head(&root), None);
        for (dot, text) in [
            (".git/HEAD", ""),
            (".git/HEAD", "not a commit"),
            (".git/HEAD", "ref: refs/heads/.invalid"),
            (".git", "gitdir: nowhere"),
            (".git", "something else"),
        ] {
            let _ = std::fs::remove_dir_all(root.join("r"));
            put(&root.join("r").join(dot), text);
            assert_eq!(head(&root.join("r")), None, "{dot}: {text}");
        }
        // A HEAD that is a pipe is not waited on.
        let _ = std::fs::remove_dir_all(root.join("r"));
        std::fs::create_dir_all(root.join("r/.git")).expect("made");
        let pipe = std::process::Command::new("mkfifo")
            .arg(root.join("r/.git/HEAD"))
            .status()
            .expect("mkfifo");
        assert!(pipe.success());
        assert_eq!(head(&root.join("r")), None);
        std::fs::remove_dir_all(root).expect("tidied");
    }

    #[test]
    fn the_folder_and_the_last_command_read_short() {
        let home = Path::new("/home/x");
        assert_eq!(shorten(home, home), "~");
        assert_eq!(shorten(Path::new("/home/x/code/a"), home), "~/code/a");
        assert_eq!(shorten(Path::new("/home/xy"), home), "/home/xy");
        assert_eq!(ended(0, Duration::from_millis(12)), "exit 0 · <1 s");
        assert_eq!(ended(1, Duration::from_millis(2500)), "exit 1 · 2.5 s");
        assert_eq!(ended(130, Duration::from_secs(75)), "exit 130 · 1 min 15 s");
    }
}
