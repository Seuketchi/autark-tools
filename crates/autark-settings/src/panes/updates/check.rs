//! What a check found, and the last one kept, so the page and System's door can say how many updates wait without
//! asking for your password again.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One package the check would change.
#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub name: String,
    /// The version now and the one it would get, as shown.
    pub versions: String,
}

/// What `autark-pkg -n upgrade` said.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub changes: Vec<Change>,
    /// Its other lines (held packages, older recipes it skips): shown, but not updates.
    pub notes: Vec<String>,
}

pub fn found(text: &str) -> Found {
    let mut said = Found::default();
    for line in text.lines().map(str::trim) {
        match line.strip_prefix("to upgrade: ") {
            Some(list) => said.changes.extend(list.split(", ").filter_map(change)),
            None if line.is_empty() || line == "nothing to upgrade" => {}
            None => said.notes.push(line.to_owned()),
        }
    }
    said
}

/// "zlib 1.3.1-1 → 1.3.2-1" as a change. The release number is left out unless it is all that differs.
fn change(said: &str) -> Option<Change> {
    let (name, versions) = said.split_once(' ')?;
    let (from, to) = versions.split_once(" → ")?;
    let upstream = |version: &'_ str| {
        version
            .rsplit_once('-')
            .map_or(version, |(upstream, _)| upstream)
            .to_owned()
    };
    let versions = if upstream(from) == upstream(to) {
        format!("{from} → {to}")
    } else {
        format!("{} → {}", upstream(from), upstream(to))
    };
    Some(Change {
        name: name.to_owned(),
        versions,
    })
}

/// Where the last check is kept, under `home`.
pub fn file(home: &Path) -> PathBuf {
    home.join(".local/state/autark/updates-check")
}

/// Keeps what a check said. A failure only costs the count until the next check, so it is logged and no more.
pub fn keep(file: &Path, text: &str) {
    let written = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| autark_common::files::write_atomically(file, text.as_bytes()));
    if let Err(error) = written {
        eprintln!("settings: keeping the update check: {error}");
    }
}

/// The kept check, unless one of `inputs` (the recipes, the list of what is installed) changed after it: it would no
/// longer be true.
pub fn kept(file: &Path, inputs: &[PathBuf]) -> Option<Found> {
    let checked = std::fs::metadata(file).ok()?.modified().ok()?;
    if inputs.iter().any(|input| changed_after(input, checked)) {
        return None;
    }
    std::fs::read_to_string(file).ok().map(|text| found(&text))
}

/// Whether `path`, or anything directly in it, was changed after `then`.
fn changed_after(path: &Path, then: SystemTime) -> bool {
    let newer = |metadata: std::io::Result<std::fs::Metadata>| {
        metadata
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|when| when > then)
    };
    newer(std::fs::metadata(path))
        || std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| newer(entry.metadata()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn change(name: &str, versions: &str) -> Change {
        Change {
            name: name.to_owned(),
            versions: versions.to_owned(),
        }
    }

    #[test]
    fn nothing_to_upgrade_is_no_change() {
        assert_eq!(found("nothing to upgrade\n"), Found::default());
    }

    #[test]
    fn skipped_and_held_packages_are_notes_not_changes() {
        let said = found(
            "skipped, the recipe is older than what's installed: openssl 3.5.0-1 → 3.4.1-1; `autark-pkg upgrade openssl` goes back to it\nnothing to upgrade\n",
        );
        assert!(said.changes.is_empty());
        assert_eq!(said.notes.len(), 1);
        assert!(said.notes[0].contains("openssl 3.5.0-1 → 3.4.1-1"));
    }

    #[test]
    fn each_planned_upgrade_is_a_change_with_its_versions() {
        let said = found("to upgrade: linux 7.2.11-1 → 7.2.13-1, zlib 1.3.1-1 → 1.3.1-2\n");
        // The release number is left out unless it is all that differs.
        assert_eq!(
            said.changes,
            [
                change("linux", "7.2.11 → 7.2.13"),
                change("zlib", "1.3.1-1 → 1.3.1-2")
            ]
        );
        assert!(said.notes.is_empty());
    }

    #[test]
    fn a_kept_check_holds_until_what_it_read_changes() {
        let home = std::env::temp_dir().join(format!("autark-updates-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let recipes = home.join("recipes");
        std::fs::create_dir_all(&recipes).unwrap();
        let recipe = recipes.join("zlib.sh");
        std::fs::write(&recipe, "x").unwrap();
        let inputs = [recipes.clone()];
        assert_eq!(kept(&file(&home), &inputs), None, "never checked");

        keep(&file(&home), "to upgrade: zlib 1.3.1-1 → 1.3.2-1\n");
        let said = kept(&file(&home), &inputs).expect("the kept check");
        assert_eq!(said.changes, [change("zlib", "1.3.1 → 1.3.2")]);

        let later = SystemTime::now() + Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&recipe)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(kept(&file(&home), &inputs), None, "a recipe changed since");
        let _ = std::fs::remove_dir_all(&home);
    }
}
