//! What search and the shell are told about the Appearance page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Look", &[]),
        ("Blur", &[]),
        ("Window buttons", &[]),
        ("Theme", &[]),
        ("Accent colour", &[]),
        ("Wallpaper", &[]),
        ("Text size", &["Bigger text", "Font size"]),
        ("Font", &[]),
        ("Reduce motion", &["Animations"]),
        ("Increase contrast", &[]),
    ],
    also: &[
        "Colours",
        "Background",
        "Dark theme",
        "Linen and Frost",
        "Dark mode",
    ],
    kept: Some(
        "watches theme.toml and the Night light file, and listens for theme changes, for good",
    ),
    ..Names::NONE
};
