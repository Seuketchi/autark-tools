//! Saving without losing anything. A change another program made since we last read the file (sync, git) is kept
//! as a copy before ours is written, and text that can't be written at all (a full disk, a folder moved away) is kept
//! as a recovery copy.

use std::io;
use std::path::{Path, PathBuf};

/// Writes `text` to `path` with `write`. `last_read` is what the file held when we last read or wrote it: if it
/// now holds something else, and not `text` either, another program changed it, and that version is written to
/// `theirs` first. Returns where their version went, if it had to be kept. Nothing of ours is written if their
/// version couldn't be kept.
pub fn save(
    path: &Path,
    text: &str,
    last_read: &str,
    theirs: impl FnOnce() -> PathBuf,
    write: impl Fn(&Path, &[u8]) -> io::Result<()>,
) -> io::Result<Option<PathBuf>> {
    let kept = match std::fs::read(path) {
        Ok(on_disk) if on_disk != last_read.as_bytes() && on_disk != text.as_bytes() => {
            let at = theirs();
            write(&at, &on_disk)?;
            Some(at)
        }
        _ => None,
    };
    write(path, text.as_bytes())?;
    Ok(kept)
}

/// Keeps `text`, which couldn't be saved as `name`, in `dir`: in `previous` if a copy of it is there already (each
/// failed autosave updates the one copy), otherwise in a new file named with the time.
pub fn keep(dir: &Path, name: &str, text: &str, previous: Option<&Path>) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let at = match previous.filter(|previous| previous.starts_with(dir)) {
        Some(previous) => previous.to_owned(),
        None => copy_path(dir, name),
    };
    std::fs::write(&at, text)?;
    Ok(at)
}

/// A free name in `dir` for a copy of `name`, starting with the time.
pub fn copy_path(dir: &Path, name: &str) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H-%M-%S");
    autark_common::files::free_name(dir, &format!("{stamp} {name}"))
}

/// Where recovery copies go: `~/.local/state/autark/notes-recovery`.
pub fn recovery_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::home().join(".local/state"))
        .join("autark/notes-recovery")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-notes-save-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn plain(path: &Path, bytes: &[u8]) -> io::Result<()> {
        std::fs::write(path, bytes)
    }

    #[test]
    fn an_outside_change_is_kept_before_ours_is_written() {
        let dir = temp("outside");
        let note = dir.join("Plan.md");
        std::fs::write(&note, "from git").unwrap();
        let theirs = dir.join("Plan (changed outside).md");
        let kept = save(
            &note,
            "typed here",
            "as we read it",
            || theirs.clone(),
            plain,
        )
        .unwrap();
        assert_eq!(kept.as_deref(), Some(theirs.as_path()));
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "from git");
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "typed here");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_copy_when_the_file_is_as_we_left_it() {
        let dir = temp("same");
        let note = dir.join("Plan.md");
        std::fs::write(&note, "as we read it").unwrap();
        let kept = save(&note, "typed", "as we read it", || unreachable!(), plain).unwrap();
        assert_eq!(kept, None);
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "typed");
        // Gone outside: written again, nothing to keep.
        std::fs::remove_file(&note).unwrap();
        assert_eq!(
            save(&note, "again", "typed", || unreachable!(), plain).unwrap(),
            None
        );
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "again");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ours_is_not_written_if_theirs_cannot_be_kept() {
        let dir = temp("theirs-fails");
        let note = dir.join("Plan.md");
        std::fs::write(&note, "from sync").unwrap();
        let nowhere = dir.join("gone/Plan (changed outside).md");
        assert!(save(&note, "typed", "old", || nowhere, plain).is_err());
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "from sync");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn text_that_cannot_be_saved_is_kept_in_one_recovery_copy() {
        let dir = temp("recovery");
        // The folder was moved away by another program.
        let note = dir.join("moved/Plan.md");
        assert!(save(&note, "typed", "", || unreachable!(), plain).is_err());
        let recovery = dir.join("recovery");
        let copy = keep(&recovery, "Plan.md", "typed", None).unwrap();
        assert!(copy.starts_with(&recovery));
        assert!(copy.to_string_lossy().ends_with(" Plan.md"), "{copy:?}");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "typed");
        let again = keep(&recovery, "Plan.md", "typed more", Some(&copy)).unwrap();
        assert_eq!(again, copy);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "typed more");
        assert_eq!(std::fs::read_dir(&recovery).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
