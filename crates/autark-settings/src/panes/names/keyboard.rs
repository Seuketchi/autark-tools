//! What search and the shell are told about the Keyboard page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Key repeat", &[]),
        ("Caps Lock", &[]),
        ("Layouts", &[]),
        ("Shortcuts", &[]),
        ("Key repeat rate", &[]),
        ("Delay until repeat", &[]),
        ("Caps Lock key", &[]),
        ("Keyboard backlight", &["Backlight"]),
        ("Effect", &["Light effect"]),
        ("Wave direction", &[]),
        ("Same colour for all zones", &[]),
        ("Speed", &[]),
        ("Not allowed yet", &[]),
    ],
    // The light's brightness and "Colours" are here: rows of those names are Display's and the Terminal's.
    also: &[
        "Keyboard layouts",
        "Keyboard light",
        "Keyboard brightness",
        "Colours",
    ],
    own_doors: true,
    ..Names::NONE
};
