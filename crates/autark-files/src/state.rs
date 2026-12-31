//! What the app remembers between runs, in `$XDG_STATE_HOME/autark/files.toml`: favourites,
//! the view, the sort and whether hidden files show.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use gtk::glib;
use serde::{Deserialize, Serialize};

use crate::entry::{self, Sort};

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct State {
    /// Folders in the sidebar, `~/` for the home folder.
    pub favourites: Vec<String>,
    pub list_view: bool,
    /// Whether folders open in the gallery; it then wins over `list_view`.
    pub gallery_view: bool,
    pub show_hidden: bool,
    pub sort_by: Sort,
    pub sort_descending: bool,
    /// The size of grid icons in pixels.
    pub icon_size: u32,
    /// Whether the info pane was closed. `show_info` before it was ever read: every file saved it off, so it is
    /// left behind rather than hide the pane for everyone.
    pub hide_info: bool,
    /// Where a new window opens: a folder, `~` for the home folder.
    pub start: String,
    /// Sidebar sections folded shut, by name.
    pub sidebar_collapsed: Vec<String>,
    /// Whether the saved favourites have been through the XDG migration. A file written
    /// before it existed has no such field, so it reads as not yet, whatever the default.
    #[serde(default)]
    pub xdg_migrated: bool,
    /// Never written: a window that picks starts from this state and leaves the file as it is.
    #[serde(skip)]
    pub read_only: bool,
}

/// What a parse fills in for a key the file lacks. It knows no home folder, so reading a file
/// never looks at the real one; the XDG favourites come in through `fresh` and `migrate`.
impl Default for State {
    fn default() -> Self {
        Self {
            favourites: vec!["~".to_owned()],
            list_view: false,
            gallery_view: false,
            show_hidden: false,
            sort_by: Sort::Name,
            sort_descending: false,
            icon_size: 64,
            hide_info: false,
            start: "~".to_owned(),
            sidebar_collapsed: Vec::new(),
            xdg_migrated: false,
            read_only: false,
        }
    }
}

/// `$XDG_CONFIG_HOME`, else `~/.config`.
fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(".config"))
}

/// The sidebar's starting folders: Home, then the user's folders that exist. `user-dirs.dirs`
/// in the config folder names them; with no such file the usual ones under home do.
pub fn xdg_favourites(home: &Path, config_home: &Path) -> Vec<String> {
    let mut favourites = vec!["~".to_owned()];
    let found = match std::fs::read(config_home.join("user-dirs.dirs")) {
        Ok(text) => user_dirs(&text, home),
        Err(_) => ["Documents", "Downloads", "Pictures", "Videos"]
            .iter()
            .map(|name| home.join(name))
            .collect(),
    };
    for path in found {
        // A favourite is saved as text, so a folder whose name isn't UTF-8 can't be one.
        if path.to_str().is_none() {
            continue;
        }
        let shown = entry::tilde_in(&path, home);
        if path.is_dir() && path != home && !favourites.contains(&shown) {
            favourites.push(shown);
        }
    }
    favourites
}

/// The folders `user-dirs.dirs` names for the desktop, documents, downloads, pictures and
/// videos, in that order. Lines look like `XDG_PICTURES_DIR="$HOME/Pictures"`. Read as bytes:
/// one folder name that isn't UTF-8 mustn't make the whole file unreadable.
fn user_dirs(text: &[u8], home: &Path) -> Vec<PathBuf> {
    let keys: [&[u8]; 5] = [
        b"XDG_DESKTOP_DIR",
        b"XDG_DOCUMENTS_DIR",
        b"XDG_DOWNLOAD_DIR",
        b"XDG_PICTURES_DIR",
        b"XDG_VIDEOS_DIR",
    ];
    let value = |key: &[u8]| {
        text.split(|byte| *byte == b'\n').rev().find_map(|line| {
            let line = line.trim_ascii();
            let at = line.iter().position(|byte| *byte == b'=')?;
            if line[..at].trim_ascii() != key {
                return None;
            }
            let value = line[at + 1..].trim_ascii();
            let value = value.strip_prefix(b"\"").unwrap_or(value);
            let value = value.strip_suffix(b"\"").unwrap_or(value);
            let path = match value.strip_prefix(b"$HOME") {
                Some(rest) => {
                    let start = rest.iter().position(|byte| *byte != b'/');
                    home.join(OsStr::from_bytes(start.map_or(&[][..], |at| &rest[at..])))
                }
                None => PathBuf::from(OsStr::from_bytes(value)),
            };
            path.is_absolute().then_some(path)
        })
    };
    keys.iter().filter_map(|key| value(key)).collect()
}

impl State {
    /// The state of a first run.
    fn fresh(home: &Path, config_home: &Path) -> Self {
        Self {
            favourites: xdg_favourites(home, config_home),
            xdg_migrated: true,
            ..Self::default()
        }
    }

    /// Replaces a lone saved `["~"]`, once: it is what a version that found no folders left
    /// behind. Returns whether anything about the migration changed.
    fn migrate(&mut self, home: &Path, config_home: &Path) -> bool {
        if self.xdg_migrated {
            return false;
        }
        if self.favourites == ["~"] {
            self.favourites = xdg_favourites(home, config_home);
        }
        self.xdg_migrated = true;
        true
    }
}

/// The folder a new window opens in: `start` when it is a folder, else home.
pub fn start_folder(start: &str, home: &Path) -> PathBuf {
    let path = match start.strip_prefix('~') {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(start),
    };
    if path.is_absolute() && path.is_dir() {
        path
    } else {
        home.to_path_buf()
    }
}

pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) => glib::home_dir().join(rest.trim_start_matches('/')),
        None => PathBuf::from(path),
    }
}

/// `$XDG_STATE_HOME/autark`, where Files and its dialogs keep what they remember.
pub fn folder() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| glib::home_dir().join(".local/state"));
    state.join("autark")
}

fn file() -> PathBuf {
    folder().join("files.toml")
}

impl State {
    pub fn load() -> Self {
        Self::load_from(&file(), &glib::home_dir(), &config_home())
    }

    /// The same state, which `save` then leaves unwritten.
    pub fn load_read_only() -> Self {
        Self::read_only_from(&file(), &glib::home_dir(), &config_home())
    }

    /// Reads `path`, migrating it (and saving the result) if it is from before the XDG
    /// favourites. A missing or broken file gives a fresh state for `home`.
    pub fn load_from(path: &Path, home: &Path, config_home: &Path) -> Self {
        let (state, migrated) = Self::read(path, home, config_home);
        if migrated {
            state.save_to(path);
        }
        state
    }

    fn read_only_from(path: &Path, home: &Path, config_home: &Path) -> Self {
        Self {
            read_only: true,
            ..Self::read(path, home, config_home).0
        }
    }

    /// What `path` says, and whether it was migrated on the way.
    fn read(path: &Path, home: &Path, config_home: &Path) -> (Self, bool) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return (Self::fresh(home, config_home), false);
        };
        let mut state: Self = match toml::from_str(&text) {
            Ok(state) => state,
            Err(err) => {
                eprintln!("files: {}: {err}", path.display());
                return (Self::fresh(home, config_home), false);
            }
        };
        let migrated = state.migrate(home, config_home);
        (state, migrated)
    }

    pub fn save(&self) {
        self.save_to(&file());
    }

    /// Written through a temporary file, so a crash mid-write leaves the old file, not an empty one.
    pub fn save_to(&self, path: &Path) {
        if self.read_only {
            return;
        }
        let result = toml::to_string(self)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                path.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| autark_common::files::write_atomically(path, text.as_bytes()))
            });
        if let Err(err) = result {
            eprintln!("files: saving {}: {err}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temp HOME with XDG_CONFIG_HOME inside it, removed when dropped.
    struct Home {
        root: PathBuf,
        home: PathBuf,
        config: PathBuf,
    }

    impl Home {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("autark-files-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let home = root.join("home");
            let config = home.join(".config");
            std::fs::create_dir_all(&config).unwrap();
            Self { root, home, config }
        }

        fn folders(&self, names: &[&str]) {
            for name in names {
                std::fs::create_dir_all(self.home.join(name)).unwrap();
            }
        }

        fn state_file(&self) -> PathBuf {
            self.root.join("state/autark/files.toml")
        }

        fn write_state(&self, text: &str) {
            let path = self.state_file();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn load(&self) -> State {
            State::load_from(&self.state_file(), &self.home, &self.config)
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn without_user_dirs_the_usual_folders_are_favourites() {
        let home = Home::new("fallback");
        home.folders(&["Documents", "Downloads", "Pictures", "code"]);
        let favourites = home.load().favourites;
        assert_eq!(
            favourites,
            ["~", "~/Documents", "~/Downloads", "~/Pictures"]
        );
    }

    #[test]
    fn user_dirs_names_the_folders_when_it_exists() {
        let home = Home::new("userdirs");
        home.folders(&["Dokumente", "Laden", "Documents"]);
        std::fs::write(
            home.config.join("user-dirs.dirs"),
            "# comment\nXDG_DOCUMENTS_DIR=\"$HOME/Dokumente\"\n\
             XDG_DOWNLOAD_DIR=\"$HOME/Laden\"\nXDG_VIDEOS_DIR=\"$HOME/\"\n\
             XDG_PICTURES_DIR=\"$HOME/Missing\"\n",
        )
        .unwrap();
        let favourites = home.load().favourites;
        assert_eq!(favourites, ["~", "~/Dokumente", "~/Laden"]);
    }

    #[test]
    fn a_saved_home_only_list_is_migrated_once() {
        let home = Home::new("migrate");
        home.folders(&["Documents", "Downloads"]);
        home.write_state("favourites = [\"~\"]\nlist_view = true\n");
        let state = home.load();
        assert_eq!(state.favourites, ["~", "~/Documents", "~/Downloads"]);
        assert!(state.list_view);
        assert!(state.xdg_migrated);

        // The migration was saved, so removing a favourite afterwards sticks.
        let mut state = home.load();
        state.favourites = vec!["~".to_owned()];
        state.save_to(&home.state_file());
        assert_eq!(home.load().favourites, ["~"]);
    }

    #[test]
    fn a_chosen_list_is_left_alone() {
        let home = Home::new("chosen");
        home.folders(&["Documents", "Downloads"]);
        home.write_state("favourites = [\"~\", \"~/Music\"]\n");
        let state = home.load();
        assert_eq!(state.favourites, ["~", "~/Music"]);
        assert!(state.xdg_migrated);
    }

    #[test]
    fn new_fields_have_defaults_and_round_trip() {
        let home = Home::new("fields");
        home.write_state("favourites = [\"~\", \"~/Music\"]\n");
        let mut state = home.load();
        assert_eq!(state.sort_by, Sort::Name);
        assert!(!state.sort_descending && !state.hide_info);
        assert_eq!(state.start, "~");
        assert!(state.sidebar_collapsed.is_empty());

        state.sort_by = Sort::Modified;
        state.sort_descending = true;
        state.icon_size = 96;
        state.hide_info = true;
        state.start = "~/Documents".to_owned();
        state.sidebar_collapsed = vec!["Code".to_owned()];
        state.save_to(&home.state_file());
        let back = home.load();
        assert_eq!(back.sort_by, Sort::Modified);
        assert!(back.sort_descending && back.hide_info);
        assert_eq!(back.icon_size, 96);
        assert_eq!(back.start, "~/Documents");
        assert_eq!(back.sidebar_collapsed, ["Code"]);
    }

    #[test]
    fn a_file_written_before_the_gallery_loads_and_the_choice_is_kept() {
        let home = Home::new("gallery");
        home.write_state("list_view = true\nshow_hidden = true\n");
        let mut state = home.load();
        assert!(state.list_view && state.show_hidden && !state.gallery_view);
        state.gallery_view = true;
        state.save_to(&home.state_file());
        assert!(home.load().gallery_view);
    }

    #[test]
    fn a_new_window_opens_in_the_saved_start_folder_if_it_is_there() {
        let home = Home::new("start");
        home.folders(&["Documents"]);
        let root = home.home.clone();
        assert_eq!(start_folder("~", &root), root);
        assert_eq!(start_folder("~/Documents", &root), root.join("Documents"));
        assert_eq!(
            start_folder(&root.join("Documents").to_string_lossy(), &root),
            root.join("Documents")
        );
        assert_eq!(start_folder("~/Gone", &root), root);
        assert_eq!(start_folder("relative", &root), root);
    }

    #[test]
    fn an_old_show_info_line_is_left_behind_and_the_pane_shows() {
        let home = Home::new("old-info");
        home.write_state("show_info = false\n");
        assert!(!home.load().hide_info);
    }

    #[test]
    fn a_read_only_state_reads_the_file_and_never_writes_it() {
        let home = Home::new("read-only");
        home.folders(&["Documents"]);
        // One from before the migration, which `load` would write back at once.
        let text = "favourites = [\"~\"]\nlist_view = true\n";
        home.write_state(text);
        let mut state = State::read_only_from(&home.state_file(), &home.home, &home.config);
        assert!(state.list_view);
        assert_eq!(state.favourites, ["~", "~/Documents"]);
        state.list_view = false;
        state.save_to(&home.state_file());
        assert_eq!(std::fs::read_to_string(home.state_file()).unwrap(), text);
    }

    #[test]
    fn a_default_knows_no_home_folder() {
        let state = State::default();
        assert_eq!(state.favourites, ["~"]);
        assert!(!state.xdg_migrated);
    }

    #[test]
    fn a_file_without_favourites_reads_the_given_home_not_the_real_one() {
        let home = Home::new("nokey");
        home.folders(&["Documents", "Downloads"]);
        home.write_state("list_view = true\n");
        assert_eq!(home.load().favourites, ["~", "~/Documents", "~/Downloads"]);
    }

    #[test]
    fn a_user_dirs_file_that_is_not_utf8_is_still_read() {
        let home = Home::new("bytes");
        home.folders(&["Dokumente"]);
        std::fs::write(
            home.config.join("user-dirs.dirs"),
            b"# caf\xe9\nXDG_DOCUMENTS_DIR=\"$HOME/Dokumente\"\nXDG_PICTURES_DIR=\"$HOME/bad\xff\"\n",
        )
        .unwrap();
        assert_eq!(home.load().favourites, ["~", "~/Dokumente"]);
    }

    #[test]
    fn saving_leaves_no_temporary_beside_the_file() {
        let home = Home::new("atomic");
        let state = State::default();
        state.save_to(&home.state_file());
        state.save_to(&home.state_file());
        let names: Vec<_> = std::fs::read_dir(home.state_file().parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["files.toml"]);
    }

    #[test]
    fn a_broken_file_gives_a_fresh_state() {
        let home = Home::new("broken");
        home.folders(&["Documents"]);
        home.write_state("favourites = nonsense");
        assert_eq!(home.load().favourites, ["~", "~/Documents"]);
    }
}
