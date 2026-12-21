//! `island.toml`: every field is optional.

use serde::Deserialize;

/// The config files the Island follows, so that Settings' Island pane takes effect without a restart: `island.toml` here,
/// and the files the pages read (the calendar's week start is in `calendar.toml`, the Calendar app's own).
pub const WATCHED: [&str; 6] = [
    "island",
    "island-calendar",
    "calendar",
    "island-camera",
    "island-clipboard",
    "island-downloads",
];

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Island {
    /// Turn the island off.
    pub enabled: bool,
    /// How tall the AI Agents page may be before it scrolls, in px: with the rest of the card the open Island is about 300 px.
    pub agents_height: u32,
}

impl Default for Island {
    fn default() -> Self {
        Self {
            enabled: true,
            agents_height: 300,
        }
    }
}

impl Island {
    /// The page's height, kept between a sliver and most of a screen.
    pub fn agents_height(&self) -> i32 {
        self.agents_height.clamp(160, 700) as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_on_unless_the_file_says_otherwise_and_unknown_keys_are_refused() {
        assert!(toml_enabled("").unwrap());
        assert!(!toml_enabled("enabled = false").unwrap());
        assert!(toml_enabled("colour = 3").is_err());
    }

    #[test]
    fn the_agents_page_is_300_px_tall_by_default_and_the_setting_is_kept_in_range() {
        let page = |h: u32| Island {
            agents_height: h,
            ..Island::default()
        };
        assert_eq!(Island::default().agents_height(), 300);
        assert_eq!(page(1).agents_height(), 160);
        assert_eq!(page(5000).agents_height(), 700);
        assert_eq!(page(420).agents_height(), 420);
    }

    #[test]
    fn the_file_settings_writes_is_read_back_and_every_watched_file_is_named_once() {
        let dir = std::env::temp_dir().join(format!("autark-island-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("island.toml");
        let load = || -> Island { autark_common::config::load_from(std::slice::from_ref(&file)) };

        let none = load();
        assert!(none.enabled);
        assert_eq!(none.agents_height(), 300);

        // What Settings' Island pane writes (a comment of the listener's kept, the keys in the order they were added).
        std::fs::write(&file, "# mine\nenabled = false\nagents_height = 420\n").unwrap();
        let read = load();
        assert!(!read.enabled);
        assert_eq!(read.agents_height(), 420);

        // A file that does not parse is skipped, as at the start: the defaults, never a panic.
        std::fs::write(&file, "enabled = = false\n").unwrap();
        assert!(load().enabled);

        let mut names = WATCHED.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), WATCHED.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn toml_enabled(text: &str) -> Result<bool, String> {
        // The config loader in autark-common reads TOML; serde_json stands in for the shape here because the
        // crate has no toml dependency, and the derive is what is being checked.
        let json = if text.is_empty() {
            "{}".to_owned()
        } else {
            let (key, value) = text.split_once(" = ").unwrap();
            format!("{{\"{key}\": {value}}}")
        };
        serde_json::from_str::<Island>(&json)
            .map(|c| c.enabled)
            .map_err(|e| e.to_string())
    }
}
