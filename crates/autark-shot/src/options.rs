//! The options menu's choices, kept in `$XDG_STATE_HOME/autark/shot.toml` along with the last area.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SaveTo {
    #[default]
    Folder,
    Clipboard,
    Both,
}

impl SaveTo {
    pub fn folder(self) -> bool {
        self != SaveTo::Clipboard
    }

    pub fn clipboard(self) -> bool {
        self != SaveTo::Folder
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Options {
    pub save_to: SaveTo,
    /// Seconds to wait before capturing: 0, 5 or 10.
    pub timer: u32,
    pub pointer: bool,
    pub thumbnail: bool,
    /// The last area chosen, as output name and logical x, y, width, height; the options bar starts there.
    pub area: Option<(String, i32, i32, i32, i32)>,
    /// Whether recordings carry what's playing on the output: the options menu's "Sound" under RECORD.
    pub record_audio: bool,
    /// Set by the options bar's text button: read the QR code or text in the chosen area instead of saving a picture.
    /// For this run only, so it is never stored.
    #[serde(skip)]
    pub read_text: bool,
    /// Set by the options bar's Record button: record the chosen screen, window or area instead of taking a picture.
    /// For this run only, so it is never stored.
    #[serde(skip)]
    pub record: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            save_to: SaveTo::Folder,
            timer: 0,
            pointer: false,
            thumbnail: true,
            area: None,
            record_audio: true,
            read_text: false,
            record: false,
        }
    }
}

fn path() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        });
    state.join("autark/shot.toml")
}

impl Options {
    pub fn load() -> Self {
        std::fs::read_to_string(path())
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = path();
        if let (Some(parent), Ok(text)) = (path.parent(), toml::to_string(self)) {
            let _ = std::fs::create_dir_all(parent);
            let _ = autark_common::files::write_atomically(&path, text.as_bytes());
        }
    }
}

/// Where screenshots go: `~/Pictures/Screenshots`, or the folder in `~/.config/autark/shot.toml`.
pub fn folder() -> PathBuf {
    #[derive(Deserialize, Default)]
    struct Config {
        folder: Option<String>,
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config: Config = autark_common::config::load("shot");
    match config.folder {
        Some(folder) if folder.starts_with("~/") => home.join(&folder[2..]),
        Some(folder) => PathBuf::from(folder),
        None => home.join("Pictures/Screenshots"),
    }
}

/// `Screenshot 2026-10-17 at 19.50.12.png`; `files::free_name` numbers it when two land in the same second.
pub fn file_name(time: &gtk::glib::DateTime) -> String {
    format!(
        "Screenshot {}.png",
        time.format("%Y-%m-%d at %H.%M.%S")
            .map(|text| text.to_string())
            .unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_round_trip_and_default() {
        let options = Options {
            save_to: SaveTo::Both,
            timer: 5,
            pointer: true,
            thumbnail: false,
            area: Some(("eDP-1".into(), 10, 20, 300, 200)),
            record_audio: false,
            read_text: false,
            record: false,
        };
        assert_eq!(
            toml::from_str::<Options>(&toml::to_string(&options).unwrap()).unwrap(),
            options
        );
        assert_eq!(toml::from_str::<Options>("").unwrap(), Options::default());
        // The text button is for one run: it is not written, and not read back.
        let once = Options {
            read_text: true,
            ..Options::default()
        };
        let stored = toml::to_string(&once).unwrap();
        assert!(!stored.contains("read_text"));
        assert!(!toml::from_str::<Options>(&stored).unwrap().read_text);
        assert!(
            !toml::from_str::<Options>("read_text = true")
                .unwrap()
                .read_text
        );
        // So is the Record button.
        let recording = Options {
            record: true,
            ..Options::default()
        };
        let stored = toml::to_string(&recording).unwrap();
        assert!(
            !stored.contains("record =") && !toml::from_str::<Options>(&stored).unwrap().record
        );
        assert!(SaveTo::Both.folder() && SaveTo::Both.clipboard() && !SaveTo::Clipboard.folder());
    }
}
