//! What search and the shell are told about the Island page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Island", &[]),
        ("Pages", &["Camera", "Clipboard", "Downloads"]),
        ("Show the Island", &[]),
        ("AI Agents page height", &[]),
        ("Camera for the mirror", &[]),
        ("Compact cards", &[]),
        ("Downloads folder", &[]),
    ],
    also: &["Island tiles", "Compact clipboard"],
    ..Names::NONE
};
