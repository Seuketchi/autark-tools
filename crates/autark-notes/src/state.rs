//! Pins and the open note, kept in `.autark-notes/state.toml` inside the vault so the Markdown
//! stays clean.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct State {
    /// Note paths, relative to the vault.
    pub pinned: Vec<String>,
    pub open: Option<String>,
    /// Notes open in tabs, in order.
    pub tabs: Vec<String>,
    /// The "Linked from" foot of a note is folded to one line.
    pub linked_folded: bool,
}

fn file(root: &Path) -> PathBuf {
    root.join(".autark-notes/state.toml")
}

impl State {
    pub fn load(root: &Path) -> Self {
        // Only a file is read: a folder of notes from elsewhere may bring a pipe here, and the start would wait on it.
        let Ok(text) = crate::vault::read_text(&file(root)) else {
            return Self::default();
        };
        toml::from_str(&text).unwrap_or_else(|err| {
            eprintln!("notes: {}: {err}", file(root).display());
            Self::default()
        })
    }

    /// Never makes the folder of notes itself: one that has gone (a drive pulled out) stays gone.
    pub fn save(&self, root: &Path) {
        let path = file(root);
        // A folder of notes from elsewhere may bring a link with it: what that points at is not ours to write.
        let linked = |path: &Path| path.symlink_metadata().is_ok_and(|meta| meta.is_symlink());
        if linked(&path) || path.parent().is_some_and(linked) {
            eprintln!("notes: not saving {}: a link is there", path.display());
            return;
        }
        let result = toml::to_string(self)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                // Its own folder only, not the ones above it.
                match path.parent().map_or(Ok(()), std::fs::create_dir) {
                    Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => return Err(err),
                    _ => {}
                }
                autark_common::files::write_atomically(&path, text.as_bytes())
            });
        if let Err(err) = result {
            eprintln!("notes: saving {}: {err}", path.display());
        }
    }

    pub fn is_pinned(&self, path: &str) -> bool {
        self.pinned.iter().any(|pinned| pinned == path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own in the temporary folder, not there yet.
    fn folder(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("autark-notes-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn saving_a_pin_after_the_folder_has_gone_makes_nothing() {
        let root = folder("gone");
        let state = State {
            pinned: vec!["Plan.md".to_owned()],
            ..State::default()
        };
        state.save(&root);
        assert!(!root.exists(), "the folder of notes was made again");
    }

    #[test]
    fn state_is_never_written_through_a_link() {
        let root = folder("linked");
        let outside = folder("linked-outside");
        std::fs::create_dir_all(root.join(".autark-notes")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let theirs = outside.join("state.toml");
        std::fs::write(&theirs, "keep me").unwrap();
        std::os::unix::fs::symlink(&theirs, file(&root)).unwrap();
        let state = State {
            pinned: vec!["Plan.md".to_owned()],
            ..State::default()
        };
        state.save(&root);
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "keep me");
        // Nor through a linked folder.
        std::fs::remove_dir_all(root.join(".autark-notes")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join(".autark-notes")).unwrap();
        state.save(&root);
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "keep me");
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn a_state_that_is_no_file_does_not_hang_the_start() {
        let root = folder("fifo");
        std::fs::create_dir_all(root.join(".autark-notes")).unwrap();
        let pipe = root.join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        // Nothing writes to it: a read of it would wait for ever.
        std::os::unix::fs::symlink(&pipe, file(&root)).unwrap();
        let (done, waited) = std::sync::mpsc::channel();
        let read = root.clone();
        std::thread::spawn(move || done.send(State::load(&read).pinned));
        let pinned = waited.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(pinned, Ok(Vec::new()), "still reading");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_is_saved_is_read_back() {
        let root = folder("kept");
        std::fs::create_dir_all(&root).unwrap();
        let state = State {
            pinned: vec!["Plan.md".to_owned()],
            open: Some("Plan.md".to_owned()),
            tabs: vec!["Plan.md".to_owned(), "Later.md".to_owned()],
            linked_folded: true,
        };
        state.save(&root);
        state.save(&root);
        let read = State::load(&root);
        assert_eq!(
            (read.pinned, read.open, read.tabs, read.linked_folded),
            (state.pinned, state.open, state.tabs, true)
        );
        // Written whole or not at all: no temporary is left beside it.
        let beside: Vec<_> = std::fs::read_dir(root.join(".autark-notes"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(beside, ["state.toml"]);
        // A file from before the foot could fold.
        std::fs::write(file(&root), "pinned = [\"Plan.md\"]\n").unwrap();
        assert!(!State::load(&root).linked_folded);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
