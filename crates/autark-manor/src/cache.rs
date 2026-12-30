//! The last summary on disk, readable only by you, so there is something to show while the wall is away.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::Summary;

#[derive(Serialize, Deserialize)]
pub struct Cache {
    /// The manor it came from: another one's is never shown.
    pub address: String,
    pub as_of: i64,
    pub summary: Summary,
}

/// `$XDG_STATE_HOME/autark/manor.json`, or under `~/.local/state`.
pub fn path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|base| base.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        });
    base.join("autark/manor.json")
}

pub fn load(path: &Path) -> Option<Cache> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Replaces the file in one step. It is never there with any mode but 0600.
pub fn save(path: &Path, cache: &Cache) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let temporary = path.with_extension("json.new");
    let _ = std::fs::remove_file(&temporary);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(&serde_json::to_vec(cache)?)?;
    std::fs::rename(&temporary, path)
}

pub fn forget(path: &Path) {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("manor: {}: {err}", path.display());
    }
}
