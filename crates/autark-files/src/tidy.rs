//! What a folder hides by default, so a view shows what a person would open: dotfiles, the names
//! listed in the folder's `.hidden` (one per line, as Nautilus and Dolphin read it), `*~` backups,
//! build and cache folders, and at `/` everything but home, media and mnt. Show Hidden shows them
//! all, dimmed. Hide and Unhide add names to `.hidden` and take them out.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::rc::Rc;

use autark_common::files;
use gtk::gio;

use crate::entry::{self, Entry};
use crate::listing;
use crate::menus::{self, Ctx, Section};
use crate::nav::Location;
use crate::window::Window;

pub const ACTIONS: &[&str] = &["show-hidden", "hide-items", "unhide-items"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[(
    "show-hidden",
    &["<Control>h", "<Control><Shift>period", "<Control>greater"],
)];
pub const KEYS: &[(&str, &str)] = &[];

/// The file listing what a folder hides.
const HIDDEN_FILE: &str = ".hidden";
/// Folders a build or a tool fills, hidden wherever they are.
const BUILD_FOLDERS: &[&str] = &["target", "node_modules", "__pycache__", ".venv"];
/// What `/` shows; the rest of it is the system's.
const SHOWN_AT_ROOT: &[&str] = &["home", "media", "mnt"];

/// What one folder hides.
pub struct Rule {
    listed: HashSet<OsString>,
    root: bool,
}

impl Rule {
    /// The rule for `dir`, reading its `.hidden`.
    pub fn of(dir: &Path) -> Self {
        Self {
            listed: read_listed(dir).into_iter().collect(),
            root: dir == Path::new("/"),
        }
    }

    pub fn hides(&self, entry: &Entry) -> bool {
        let Some(name) = entry.path.file_name() else {
            return false;
        };
        entry.hidden || self.hides_name(name, entry.is_dir)
    }

    /// [`hides`](Self::hides) for a name alone, for a walk that hasn't read the item (search).
    pub fn hides_name(&self, name: &OsStr, is_dir: bool) -> bool {
        name.as_bytes().starts_with(b".")
            || name.as_bytes().ends_with(b"~")
            || self.listed.contains(name)
            || (is_dir && BUILD_FOLDERS.iter().any(|build| name == *build))
            || (self.root && !SHOWN_AT_ROOT.iter().any(|shown| name == *shown))
    }
}

/// `dir`'s entries: all of them with `show_hidden`, the hidden ones marked so the views dim them;
/// without it only the others, and how many were left out.
pub fn list(dir: &Path, show_hidden: bool) -> std::io::Result<(Vec<Entry>, usize)> {
    let rule = Rule::of(dir);
    let (mut entries, left_out) = entry::scan(dir, |entry| show_hidden || !rule.hides(entry))?;
    for entry in &mut entries {
        entry.hidden = rule.hides(entry);
    }
    Ok((entries, left_out))
}

/// The names in `dir/.hidden`, in order, without blank lines.
fn read_listed(dir: &Path) -> Vec<OsString> {
    std::fs::read(dir.join(HIDDEN_FILE))
        .map(|bytes| {
            bytes
                .split(|&byte| byte == b'\n')
                // A file written on Windows ends its lines with \r\n.
                .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
                .filter(|line| !line.is_empty())
                .map(|line| OsString::from_vec(line.to_vec()))
                .collect()
        })
        .unwrap_or_default()
}

/// Writes `names` as `dir/.hidden`, or removes it when there are none. A `.hidden` that is a
/// link is written where it points, so the link stays, and the file keeps its mode.
fn write_listed(dir: &Path, names: &[OsString]) -> std::io::Result<()> {
    let at = dir.join(HIDDEN_FILE);
    let linked = at
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink());
    let path = if linked {
        std::fs::canonicalize(&at)?
    } else {
        at
    };
    if names.is_empty() && !linked {
        return match std::fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    }
    let mode = std::fs::metadata(&path)
        .ok()
        .map(|metadata| metadata.permissions());
    let mut text = Vec::new();
    for name in names {
        text.extend_from_slice(name.as_bytes());
        text.push(b'\n');
    }
    files::write_atomically(&path, &text)?;
    if let Some(mode) = mode {
        std::fs::set_permissions(&path, mode)?;
    }
    Ok(())
}

/// What the status bar says for a name `.hidden` can't hold: it has one name a line.
pub const LINE_BREAK: &str = "Can't hide a name with a line break";

fn has_line_break(name: &OsStr) -> bool {
    name.as_bytes().contains(&b'\n')
}

/// Adds `names` to `dir/.hidden`, keeping what it lists already. A name with a line break is
/// refused, and nothing is written.
pub fn hide(dir: &Path, names: &[&OsStr]) -> std::io::Result<()> {
    if names.iter().any(|name| has_line_break(name)) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            LINE_BREAK,
        ));
    }
    let mut listed = read_listed(dir);
    let before = listed.len();
    for name in names {
        if !listed.iter().any(|listed| listed == name) {
            listed.push(name.to_os_string());
        }
    }
    if listed.len() == before {
        return Ok(());
    }
    write_listed(dir, &listed)
}

/// Takes `names` out of `dir/.hidden`.
pub fn unhide(dir: &Path, names: &[&OsStr]) -> std::io::Result<()> {
    let mut listed = read_listed(dir);
    let before = listed.len();
    listed.retain(|listed| !names.contains(&listed.as_os_str()));
    if listed.len() == before {
        return Ok(());
    }
    write_listed(dir, &listed)
}

pub fn install(win: &Rc<Window>) {
    win.add_action("show-hidden", |this| {
        let hidden = !this.app.state.borrow().show_hidden;
        this.app.state.borrow_mut().show_hidden = hidden;
        this.app.state.borrow().save();
        this.app.each_window(listing::reload);
    });
    win.add_action("hide-items", |this| change(this, true));
    win.add_action("unhide-items", |this| change(this, false));
}

/// Hides the selection, or unhides it, through `.hidden` in the folder shown.
fn change(win: &Window, hiding: bool) {
    let Some(folder) = win.folder() else { return };
    let selected = win.selected();
    let names: Vec<&OsStr> = selected
        .iter()
        .filter(|entry| entry.path.parent() == Some(folder.as_path()))
        .filter_map(|entry| entry.path.file_name())
        .collect();
    if names.is_empty() {
        return;
    }
    if hiding && names.iter().any(|name| has_line_break(name)) {
        listing::say(win, LINE_BREAK, None);
        return;
    }
    let done = if hiding {
        hide(&folder, &names)
    } else {
        unhide(&folder, &names)
    };
    match done {
        Ok(()) => win.app.each_window(listing::reload),
        Err(err) => listing::say(
            win,
            &format!(
                "Couldn't {} items in “{}”: {err}",
                if hiding { "hide" } else { "unhide" },
                entry::tilde(&folder)
            ),
            None,
        ),
    }
}

/// Show or Hide Hidden Files with nothing selected; Hide or Unhide with a selection.
pub fn menu(win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    let Location::Folder(folder) = &ctx.location else {
        return None;
    };
    match ctx.section {
        Section::View if ctx.selected.is_empty() => {
            let hidden = if win.app.state.borrow().show_hidden {
                "Hide Hidden Files"
            } else {
                "Show Hidden Files"
            };
            Some(menus::section(&[(hidden, "win.show-hidden")]))
        }
        Section::Place if !ctx.selected.is_empty() && !ctx.searching => {
            let listed = read_listed(folder);
            let is_listed = |entry: &Entry| {
                entry
                    .path
                    .file_name()
                    .is_some_and(|name| listed.iter().any(|listed| listed == name))
            };
            // Unhide what `.hidden` lists; a dotfile or a build folder stays hidden by its name.
            if ctx.selected.iter().all(is_listed) {
                Some(menus::section(&[("Unhide", "win.unhide-items")]))
            } else if ctx.selected.iter().any(|entry| !entry.hidden) {
                Some(menus::section(&[("Hide", "win.hide-items")]))
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("autark-tidy-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.name.as_str()).collect()
    }

    #[test]
    fn hides_dotfiles_listed_names_backups_and_build_folders() {
        let temp = Temp::new("rule");
        let dir = &temp.0;
        for folder in [
            "Documents",
            "target",
            "node_modules",
            "__pycache__",
            ".venv",
            "archive",
        ] {
            std::fs::create_dir(dir.join(folder)).unwrap();
        }
        for file in [".bashrc", "notes.txt", "notes.txt~", "target-list.txt"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        // A file called target is not a build folder.
        std::fs::write(dir.join("Documents/target"), "").unwrap();
        std::fs::write(dir.join(".hidden"), "archive\n\nnot-there\n").unwrap();

        let (shown, left_out) = list(dir, false).unwrap();
        assert_eq!(names(&shown), ["Documents", "notes.txt", "target-list.txt"]);
        assert_eq!(left_out, 8);
        assert!(shown.iter().all(|entry| !entry.hidden));

        let (all, left_out) = list(dir, true).unwrap();
        assert_eq!(left_out, 0);
        assert_eq!(all.len(), 11);
        let dimmed: Vec<&str> = all
            .iter()
            .filter(|entry| entry.hidden)
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(dimmed.len(), 8);
        assert!(dimmed.contains(&"archive") && dimmed.contains(&"notes.txt~"));

        let (inside, _) = list(&dir.join("Documents"), false).unwrap();
        assert_eq!(names(&inside), ["target"]);
    }

    #[test]
    fn the_root_shows_only_home_media_and_mnt() {
        let rule = Rule {
            listed: HashSet::new(),
            root: true,
        };
        let at = |name: &str| Entry {
            path: Path::new("/").join(name),
            name: name.to_owned(),
            is_dir: true,
            size: 0,
            modified: None,
            content_type: "inode/directory".to_owned(),
            link: false,
            broken: false,
            special: false,
            hidden: false,
            trashed: None,
        };
        for shown in ["home", "media", "mnt"] {
            assert!(!rule.hides(&at(shown)), "{shown}");
        }
        for system in [
            "bin",
            "boot",
            "dev",
            "etc",
            "proc",
            "sys",
            "usr",
            "var",
            "lost+found",
        ] {
            assert!(rule.hides(&at(system)), "{system}");
        }
    }

    #[test]
    fn hide_and_unhide_write_the_hidden_file() {
        let temp = Temp::new("write");
        let dir = &temp.0;
        let odd = OsStr::from_bytes(b"bad\xff name");
        hide(dir, &[OsStr::new("Notes"), odd]).unwrap();
        hide(dir, &[OsStr::new("Notes"), OsStr::new("Apps")]).unwrap();
        assert_eq!(
            std::fs::read(dir.join(".hidden")).unwrap(),
            b"Notes\nbad\xff name\nApps\n"
        );
        unhide(dir, &[OsStr::new("Notes"), odd]).unwrap();
        assert_eq!(std::fs::read(dir.join(".hidden")).unwrap(), b"Apps\n");
        unhide(dir, &[OsStr::new("Apps")]).unwrap();
        assert!(!dir.join(".hidden").exists());
    }

    #[test]
    fn hiding_where_one_cannot_write_fails_and_leaves_nothing() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        // Root writes anywhere, so there is nothing to check.
        if std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0) {
            return;
        }
        let temp = Temp::new("read-only");
        let dir = &temp.0;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let hidden = hide(dir, &[OsStr::new("x")]);
        let left: Vec<_> = std::fs::read_dir(dir).unwrap().collect();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(hidden.is_err());
        assert!(left.is_empty());
    }

    #[test]
    fn a_name_with_a_line_break_is_refused() {
        let temp = Temp::new("newline");
        let dir = &temp.0;
        // As the fixture's Odd folder has it.
        let name = OsStr::new("new\nline.txt");
        std::fs::write(dir.join(name), "").unwrap();
        let err = hide(dir, &[OsStr::new("fine"), name]).unwrap_err();
        assert_eq!(err.to_string(), LINE_BREAK);
        assert!(!dir.join(".hidden").exists());
        let (shown, left_out) = list(dir, false).unwrap();
        assert_eq!(names(&shown), ["new\nline.txt"]);
        assert_eq!(left_out, 0);
    }

    #[test]
    fn carriage_returns_are_not_part_of_a_name() {
        let temp = Temp::new("crlf");
        let dir = &temp.0;
        std::fs::create_dir(dir.join("Notes")).unwrap();
        std::fs::write(dir.join(".hidden"), "Notes\r\n").unwrap();
        let (shown, _) = list(dir, false).unwrap();
        assert!(shown.is_empty());
    }

    #[test]
    fn a_linked_hidden_file_keeps_its_link_and_its_mode() {
        use std::os::unix::fs::PermissionsExt;

        let temp = Temp::new("linked");
        let dir = &temp.0;
        std::fs::create_dir(dir.join("shared")).unwrap();
        let target = dir.join("shared/hidden-list");
        std::fs::write(&target, "Apps\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, dir.join(".hidden")).unwrap();

        hide(dir, &[OsStr::new("Notes")]).unwrap();
        assert!(
            dir.join(".hidden")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"Apps\nNotes\n");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        unhide(dir, &[OsStr::new("Apps"), OsStr::new("Notes")]).unwrap();
        assert!(dir.join(".hidden").symlink_metadata().is_ok());
        assert_eq!(std::fs::read(&target).unwrap(), b"");
    }
}
