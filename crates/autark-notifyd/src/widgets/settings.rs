//! What Edit widgets changes, kept in `$XDG_STATE_HOME/autark/widgets.toml` since the config
//! files are yours to write, not ours. Settings' "Show widgets on the desktop" writes it too, so
//! it's watched.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Widgets switched off, by key (see `KINDS`).
    pub hidden: Vec<String>,
    /// Shows the clock, the pinned note and the Manor's cards on the desktop too. With a Manor card on, that
    /// has the wall read every minute for as long as the desktop is up, the centre open or not.
    pub desktop: bool,
    pub weather: bool,
}

/// Every widget that can be switched off, with its name in Edit widgets.
pub const KINDS: [(&str, &str); 4] = [
    ("clock", "Clock and calendar"),
    ("battery", "Battery"),
    ("resources", "Resources"),
    ("note", "Pinned note"),
];

impl Settings {
    pub fn shows(&self, kind: &str) -> bool {
        !self.hidden.iter().any(|hidden| hidden == kind)
    }

    pub fn load() -> Self {
        let Ok(text) = std::fs::read_to_string(file()) else {
            return Self::default();
        };
        toml::from_str(&text).unwrap_or_else(|err| {
            eprintln!("notifyd: {}: {err}", file().display());
            Self::default()
        })
    }

    pub fn save(&self) {
        let path = file();
        let result = toml::to_string(self)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                path.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::write(&path, text))
            });
        if let Err(err) = result {
            eprintln!("notifyd: saving {}: {err}", path.display());
        }
    }
}

pub fn file() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/state"));
    state.join("autark/widgets.toml")
}
