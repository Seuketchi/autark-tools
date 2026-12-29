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
    ],
    also: &["Keyboard layouts", "Keyboard light", "Keyboard backlight"],
    own_doors: true,
    ..Names::NONE
};
