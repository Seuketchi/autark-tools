//! What search and the shell are told about the Terminal page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Colour theme", &[]),
        ("Colours", &[]),
        ("Opacity", &[]),
        ("Tab bar", &[]),
        ("Status bar", &[]),
        ("Cursor and history", &[]),
        ("Scrollback", &[]),
        ("Custom colours", &[]),
        ("Font", &[]),
        ("Text size", &[]),
        ("Line spacing", &[]),
        ("Shape", &[]),
        ("Blink", &[]),
        ("Text", &[]),
        ("Background", &[]),
        ("Cursor", &[]),
    ],
    also: &[
        "Terminal font",
        "iTerm2 colours",
        "Terminal colours",
        "Terminal cursor",
    ],
    ..Names::NONE
};
