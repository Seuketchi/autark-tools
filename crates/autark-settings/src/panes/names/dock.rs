//! What search and the shell are told about the Desktop & Dock page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Size", &[]),
        ("Magnify icons", &[]),
        ("Position on screen", &[]),
        ("Hide and show the dock automatically", &[]),
        ("Show dots under running apps", &[]),
        ("Magnify icons on hover", &[]),
        ("Show widgets on the desktop", &[]),
        ("Widgets", &[]),
        ("Show the weather", &["Weather", "Forecast", "Open-Meteo"]),
        ("Latitude", &[]),
        ("Longitude", &[]),
        ("Place name", &[]),
        ("Weather location", &[]),
        ("Wallpaper", &["Background"]),
    ],
    own_doors: true,
    also: &["Dock size", "Dock position"],
    ..Names::NONE
};

/// The wallpaper picker is shown here, and no longer on Appearance.
pub const SHOWS_WALLPAPER: bool = true;
