//! What search and the shell are told about the Desktop & Dock page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Size", &[]),
        ("Magnify icons", &[]),
        ("Position on screen", &[]),
        ("Hide and show the dock automatically", &[]),
        ("Widgets on the desktop", &[]),
        ("Show dots under running apps", &[]),
        ("Magnify icons on hover", &[]),
        ("Show widgets on the desktop", &[]),
        ("Widgets", &[]),
    ],
    also: &["Dock size", "Dock position"],
    ..Names::NONE
};

/// The wallpaper picker is shown here, and no longer on Appearance.
#[allow(dead_code)]
pub const SHOWS_WALLPAPER: bool = false;
