//! What search and the shell are told about the Apps page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Web browser", &[]),
        ("Terminal", &[]),
        ("Email", &[]),
        ("Files", &[]),
        ("Text editor", &[]),
        ("Images", &[]),
        ("Video", &[]),
        ("Music", &[]),
        ("PDF", &[]),
        ("Archives", &[]),
    ],
    also: &[
        "Default apps",
        "Default programs",
        "Default browser",
        "Default terminal",
    ],
    own_doors: true,
    ..Names::NONE
};
