//! The contract: `reclaim.d/*.toml`, read from `/usr/share/autark`, `/etc/autark` and `~/.config/autark` (later ones
//! replace earlier entries with the same `id`). Each entry names one place that may hold things worth deleting.
//!
//! ```toml
//! [[entry]]
//! id = "thumbnails"
//! class = "cache"                # shown in the picker
//! kind = "children"              # what to look at (see `Kind`)
//! path = "~/.cache/thumbnails"   # inside the home folder; `~` is the home folder
//! regen = "cheap"                # what it costs to get back: cheap, cpu or network
//! auto = true                    # may the timer delete it? Otherwise it is only offered, and needs a confirm
//! min_age_days = 30              # only what has not changed for this long
//! ```
//!
//! `auto = true` is only honoured where the program allows it (`plan::AUTO_ROOTS`): the Trash, trees marked
//! `CACHEDIR.TAG`, and folders inside `~/.cache`, `~/.local/state` and a few package caches. Anywhere else the entry is
//! offered as ASK, whoever wrote the file.
//!
//! A typo in a key is an error, so a misspelt `min_age_days` can never leave an age limit off. Whatever an entry says,
//! `never` still refuses the owner's own files, and the kinds that list images, models, Downloads and big files are
//! offered but never deleted without a confirm.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// What an entry looks at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Each thing directly inside `path` is one item, if it has not changed for `min_age_days`. With `max_bytes`, the
    /// things (logs) beyond that total, oldest first, and never the newest.
    #[default]
    Children,
    /// The Trash (`path` is ignored): what was trashed more than `min_age_days` (30) ago, by its `DeletionDate`.
    Trash,
    /// Folders marked with `CACHEDIR.TAG` anywhere in `path`, down to `max_depth`.
    Tagged,
    /// Big files in `path` (`min_bytes`, `min_age_days`), down to `max_depth`. Always asks.
    BigFiles,
    /// Images known to podman. Always asks; removed with `podman image rm`.
    Podman,
    /// Images known to Docker. Always asks; removed with `docker image rm`.
    Docker,
    /// Models known to Ollama. Always asks; removed with `ollama rm`.
    Ollama,
}

impl Kind {
    /// The kinds that are only ever offered, whatever `auto` says.
    pub fn always_asks(self) -> bool {
        matches!(
            self,
            Kind::BigFiles | Kind::Podman | Kind::Docker | Kind::Ollama
        )
    }

    fn needs_path(self) -> bool {
        matches!(self, Kind::Children | Kind::Tagged | Kind::BigFiles)
    }
}

/// What it costs to get a deleted thing back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Regen {
    #[default]
    Cheap,
    Cpu,
    Network,
}

impl Regen {
    /// How much a byte freed is worth less for costing this much to get back.
    pub fn cost(self) -> f64 {
        match self {
            Regen::Cheap => 1.0,
            Regen::Cpu => 4.0,
            Regen::Network => 10.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub regen: Regen,
    #[serde(default)]
    pub auto: bool,
    /// Switches an entry from an earlier file off.
    #[serde(default)]
    pub disabled: bool,
    pub min_age_days: Option<u64>,
    pub max_bytes: Option<u64>,
    pub min_bytes: Option<u64>,
    pub max_depth: Option<usize>,
}

impl Entry {
    fn check(&self) -> Result<(), String> {
        if self.id.is_empty() {
            return Err("an entry has no id".into());
        }
        if self.kind.needs_path() && self.path.is_empty() {
            return Err(format!("{}: no path", self.id));
        }
        if self.kind.needs_path()
            && !self.path.starts_with("~/")
            && self.path != "~"
            && !Path::new(&self.path).is_absolute()
        {
            return Err(format!("{}: the path must start with ~ or /", self.id));
        }
        Ok(())
    }

    /// The path with `~` replaced by `home`.
    pub fn expand(&self, home: &Path) -> PathBuf {
        match self.path.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None if self.path == "~" => home.to_owned(),
            None => PathBuf::from(&self.path),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    entry: Vec<Entry>,
}

/// Reads the entries of one file.
pub fn parse(text: &str) -> Result<Vec<Entry>, String> {
    let file: File = toml::from_str(text).map_err(|err| err.to_string())?;
    for entry in &file.entry {
        entry.check()?;
    }
    Ok(file.entry)
}

/// The contract from these folders in order, with what was wrong in files that could not be read (such a file is left
/// out whole) and in folders that could not be listed. An entry with the same `id` as an earlier one replaces it; `disabled` removes it.
pub fn load(folders: &[PathBuf]) -> (Vec<Entry>, Vec<String>) {
    let mut entries: Vec<Entry> = Vec::new();
    let mut problems = Vec::new();
    for folder in folders {
        let mut files: Vec<PathBuf> = Vec::new();
        // A folder that is not there is fine; one that cannot be read may hide the file that limited something.
        match std::fs::read_dir(folder) {
            Ok(listing) => {
                for entry in listing {
                    match entry {
                        Ok(entry) => {
                            let path = entry.path();
                            if path.extension().is_some_and(|ext| ext == "toml") {
                                files.push(path);
                            }
                        }
                        Err(err) => problems.push(format!("{}: {err}", folder.display())),
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => problems.push(format!("{}: {err}", folder.display())),
        }
        files.sort();
        for file in files {
            let parsed = std::fs::read_to_string(&file)
                .map_err(|err| err.to_string())
                .and_then(|text| parse(&text));
            match parsed {
                Ok(found) => {
                    for entry in found {
                        entries.retain(|earlier| earlier.id != entry.id);
                        entries.push(entry);
                    }
                }
                Err(err) => problems.push(format!("{}: {err}", file.display())),
            }
        }
    }
    entries.retain(|entry| !entry.disabled);
    (entries, problems)
}

/// An error when no folder holds a single rule. Without one "Free up space" can only ever say there is nothing to remove,
/// which reads as a clean disk when it is a missing install, so it is said as an error instead.
pub fn require_rules(entries: &[Entry], folders: &[PathBuf]) -> Result<(), String> {
    if !entries.is_empty() {
        return Ok(());
    }
    let places: Vec<String> = folders
        .iter()
        .map(|folder| folder.display().to_string())
        .collect();
    Err(format!(
        "no rules: none of {} holds a reclaim.d/*.toml entry (is 00-autark.toml installed?), so nothing can be freed",
        places.join(", ")
    ))
}

/// Where the contract is read from.
pub fn folders(home: &Path) -> Vec<PathBuf> {
    folders_under(Path::new("/"), home)
}

/// [`folders`] with the system's two folders looked for under `root`, so a test reads none of the machine's own rules.
pub(crate) fn folders_under(root: &Path, home: &Path) -> Vec<PathBuf> {
    vec![
        root.join("usr/share/autark/reclaim.d"),
        root.join("etc/autark/reclaim.d"),
        home.join(".config/autark/reclaim.d"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_entry_with_its_defaults() {
        let entries = parse("[[entry]]\nid = \"a\"\npath = \"~/.cache/a\"\n").unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.kind, Kind::Children);
        assert_eq!(entry.regen, Regen::Cheap);
        // Nothing is automatic unless it says so.
        assert!(!entry.auto && !entry.disabled);
        assert_eq!(
            entry.expand(Path::new("/home/ada")),
            Path::new("/home/ada/.cache/a")
        );
    }

    #[test]
    fn a_misspelt_key_is_an_error_not_a_missing_limit() {
        assert!(parse("[[entry]]\nid = \"a\"\npath = \"~/x\"\nmin_age_day = 30\n").is_err());
        assert!(parse("[[entri]]\nid = \"a\"\n").is_err());
        assert!(parse("[[entry]]\nid = \"a\"\npath = \"~/x\"\nkind = \"everything\"\n").is_err());
    }

    #[test]
    fn a_path_is_needed_and_must_be_in_a_known_form() {
        assert!(parse("[[entry]]\nid = \"a\"\n").is_err());
        assert!(parse("[[entry]]\nid = \"a\"\npath = \"cache\"\n").is_err());
        assert!(parse("[[entry]]\nid = \"t\"\nkind = \"trash\"\n").is_ok());
        assert!(parse("[[entry]]\nid = \"o\"\nkind = \"ollama\"\n").is_ok());
    }

    #[test]
    fn later_folders_replace_and_disable() {
        let root = crate::fsx::tests::Temp::new("contract");
        root.write("system/a.toml", 0);
        std::fs::write(
            root.0.join("system/a.toml"),
            "[[entry]]\nid = \"x\"\npath = \"~/one\"\nauto = true\n[[entry]]\nid = \"y\"\npath = \"~/y\"\n",
        )
        .unwrap();
        root.write("user/b.toml", 0);
        std::fs::write(
            root.0.join("user/b.toml"),
            "[[entry]]\nid = \"x\"\npath = \"~/two\"\n[[entry]]\nid = \"y\"\npath = \"~/y\"\ndisabled = true\n",
        )
        .unwrap();
        root.write("user/broken.toml", 0);
        std::fs::write(root.0.join("user/broken.toml"), "[[entry]\n").unwrap();
        let (entries, problems) = load(&[
            root.0.join("system"),
            root.0.join("user"),
            root.0.join("none"),
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "~/two");
        assert!(!entries[0].auto);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("broken.toml"));
    }

    #[test]
    fn a_folder_that_cannot_be_listed_is_a_problem_and_a_missing_one_is_not() {
        let root = crate::fsx::tests::Temp::new("unlistable");
        std::fs::write(root.0.join("a-file"), "").unwrap();
        // Not a folder at all.
        let (_, problems) = load(&[root.0.join("a-file"), root.0.join("missing")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("a-file"));
        // A folder that may not be read (root can read anything, so this is for everyone else).
        if rustix::process::geteuid().as_raw() != 0 {
            use std::os::unix::fs::PermissionsExt;
            let locked = root.0.join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            let (_, problems) = load(std::slice::from_ref(&locked));
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(problems.len(), 1, "{problems:?}");
        }
    }
}
