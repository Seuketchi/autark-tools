//! Saving without losing anything. A change another program made since we last read the file (sync, git) is kept
//! as a copy before ours is written, and text that can't be written at all (a full disk, a folder moved away) is kept
//! as a recovery copy.

use std::cell::{Cell, RefCell};
use std::fs::Permissions;
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use autark_common::files::write_atomically_as;

/// The last copy made of another program's version and not yet told of: the file it is of, and where it is. A save that
/// fails after making it leaves it for the next try, which makes no second copy of the same bytes.
pub type Made = RefCell<Option<(PathBuf, PathBuf)>>;

/// Writes `text` to `path`. `last_read` is what the file held when we last read or wrote it: if it
/// now holds something else, and not `text` either, another program changed it, and that version is written to
/// `theirs` first. Returns where their version went, if it had to be kept. Nothing of ours is written if their
/// version couldn't be kept. A copy an earlier try made of the same version, noted in `made`, is that place.
///
/// `mode` is the permissions the file was last seen with, brought up to date here. Their copy gets them, and so does a
/// file that has been deleted and is made again.
pub fn save(
    path: &Path,
    text: &str,
    last_read: &str,
    mode: &Cell<u32>,
    made: &Made,
    theirs: impl FnOnce() -> PathBuf,
) -> io::Result<Option<PathBuf>> {
    mode.set(mode_of(path, mode.get()));
    let kept = match std::fs::read(path) {
        Ok(on_disk) if on_disk != last_read.as_bytes() && on_disk != text.as_bytes() => {
            let already = made
                .borrow()
                .as_ref()
                .filter(|(of, at)| {
                    of == path && std::fs::read(at).is_ok_and(|copy| copy == on_disk)
                })
                .map(|(_, at)| at.clone());
            Some(match already {
                Some(at) => at,
                None => {
                    let at = theirs();
                    write_atomically_as(&at, &on_disk, Some(mode.get() & 0o777))?;
                    made.replace(Some((path.to_owned(), at.clone())));
                    at
                }
            })
        }
        Ok(_) => None,
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        // What can't be read can't be kept, so it isn't written over.
        Err(err) => return Err(err),
    };
    write_atomically_as(path, text.as_bytes(), Some(mode.get()))?;
    made.replace(None);
    Ok(kept)
}

/// The permissions `path` has, or `known` when it can't be asked: it was deleted, or its folder moved.
pub fn mode_of(path: &Path, known: u32) -> u32 {
    std::fs::metadata(path).map_or(known, |file| file.permissions().mode() & 0o7777)
}

/// Makes the folder recovery copies go in, this person's alone: it holds names and text of private files.
pub fn folder(dir: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Keeps `text`, which couldn't be saved as `name`, in `dir`: in `previous` if a copy of it is there already (each
/// failed autosave updates the one copy), otherwise in a new file named with the time. `mode` is the permissions of the
/// file it is a copy of.
pub fn keep(
    dir: &Path,
    name: &str,
    text: &str,
    previous: Option<&Path>,
    mode: u32,
) -> io::Result<PathBuf> {
    folder(dir)?;
    let at = match previous.filter(|previous| previous.starts_with(dir)) {
        Some(previous) => previous.to_owned(),
        None => copy_path(dir, name),
    };
    let mode = mode & 0o777;
    // A copy made before the file was made private is made private first.
    if at.exists() {
        std::fs::set_permissions(&at, Permissions::from_mode(mode))?;
    }
    write_atomically_as(&at, text.as_bytes(), Some(mode))?;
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
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-notes-save-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn known() -> Cell<u32> {
        Cell::new(0o600)
    }

    fn mode(path: &Path) -> u32 {
        path.metadata().unwrap().permissions().mode() & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn copies_are_as_private_as_the_file_they_are_of() {
        let dir = temp("private");
        let recovery = dir.join("recovery");
        for want in [0o600, 0o400, 0o700] {
            let note = dir.join(format!("{want:o}.md"));
            std::fs::write(&note, "from git").unwrap();
            set_mode(&note, want);
            let seen = Cell::new(0o644);
            let theirs = dir.join(format!("{want:o} theirs.md"));
            save(&note, "typed", "old", &seen, &Made::default(), || {
                theirs.clone()
            })
            .unwrap();
            assert_eq!((mode(&note), mode(&theirs), seen.get()), (want, want, want));
            let copy = keep(&recovery, "Plan.md", "typed", None, want).unwrap();
            assert_eq!(mode(&copy), want);
            // A later failure writes the same copy again, read-only or not.
            keep(&recovery, "Plan.md", "more", Some(&copy), want).unwrap();
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), "more");
            assert_eq!(mode(&copy), want);
        }
        // Names and text of private files are in the folder: it is this person's alone.
        assert_eq!(mode(&recovery), 0o700);
        // The file was made private since its copy was made: so is the copy.
        let copy = keep(&recovery, "b.md", "one", None, 0o644).unwrap();
        keep(&recovery, "b.md", "two", Some(&copy), 0o600).unwrap();
        assert_eq!(mode(&copy), 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_deleted_file_is_made_again_as_private_as_it_was() {
        let dir = temp("again");
        let note = dir.join("Plan.md");
        save(
            &note,
            "typed",
            "as read",
            &known(),
            &Made::default(),
            || unreachable!(),
        )
        .unwrap();
        assert_eq!(mode(&note), 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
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
            &known(),
            &Made::default(),
            || theirs.clone(),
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
        let kept = save(
            &note,
            "typed",
            "as we read it",
            &known(),
            &Made::default(),
            || unreachable!(),
        )
        .unwrap();
        assert_eq!(kept, None);
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "typed");
        // Gone outside: written again, nothing to keep.
        std::fs::remove_file(&note).unwrap();
        assert_eq!(
            save(
                &note,
                "again",
                "typed",
                &known(),
                &Made::default(),
                || unreachable!()
            )
            .unwrap(),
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
        assert!(
            save(&note, "typed", "old", &known(), &Made::default(), || {
                nowhere
            })
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "from sync");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        let dir = temp("unread");
        let note = dir.join("Plan.md");
        std::fs::write(&note, "from sync").unwrap();
        let shut = |mode| std::fs::set_permissions(&note, std::fs::Permissions::from_mode(mode));
        shut(0o000).unwrap();
        // The folder takes new files, so a rename over the note would go through.
        assert!(
            save(
                &note,
                "typed",
                "old",
                &known(),
                &Made::default(),
                || unreachable!()
            )
            .is_err()
        );
        shut(0o600).unwrap();
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "from sync");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn text_that_cannot_be_saved_is_kept_in_one_recovery_copy() {
        let dir = temp("recovery");
        // The folder was moved away by another program.
        let note = dir.join("moved/Plan.md");
        assert!(
            save(
                &note,
                "typed",
                "",
                &known(),
                &Made::default(),
                || unreachable!()
            )
            .is_err()
        );
        let recovery = dir.join("recovery");
        let copy = keep(&recovery, "Plan.md", "typed", None, 0o600).unwrap();
        assert!(copy.starts_with(&recovery));
        assert!(copy.to_string_lossy().ends_with(" Plan.md"), "{copy:?}");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "typed");
        let again = keep(&recovery, "Plan.md", "typed more", Some(&copy), 0o600).unwrap();
        assert_eq!(again, copy);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "typed more");
        assert_eq!(std::fs::read_dir(&recovery).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
