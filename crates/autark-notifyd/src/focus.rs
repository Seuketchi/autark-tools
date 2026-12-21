//! Focus (do not disturb) is kept across logins and restarts in `~/.local/state/autark/focus`: the file holds `on` or
//! `off`. No file, or anything else in it, is off.

use std::path::{Path, PathBuf};

/// Where Focus is kept: `$XDG_STATE_HOME/autark/focus`, else `~/.local/state/autark/focus`.
pub fn path() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
        })?;
    Some(state.join("autark/focus"))
}

/// Whether Focus was on when last set.
pub fn load(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|text| text.trim() == "on")
}

/// Keeps Focus as `on`; a failure to write is said and otherwise ignored.
pub fn save(path: &Path, on: bool) {
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, if on { "on\n" } else { "off\n" }));
    if let Err(err) = written {
        eprintln!("notifyd: keeping Focus in {}: {err}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_comes_back_as_it_was_set_and_is_off_with_no_file() {
        let dir = std::env::temp_dir().join(format!("notifyd-focus-{}", std::process::id()));
        let path = dir.join("autark/focus");
        assert!(!load(&path));
        save(&path, true);
        assert!(load(&path));
        save(&path, false);
        assert!(!load(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
