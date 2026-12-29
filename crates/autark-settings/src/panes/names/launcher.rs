//! What search and the shell are told about the Launcher page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Launcher", &[]),
        ("Clean URL", &[]),
        ("Copied links", &[]),
        ("Tracking parameters", &[]),
        ("Tracking", &[]),
        ("Your tracking parameters", &[]),
        ("Snippets", &[]),
        ("Screenshots", &[]),
        ("Save screenshots in", &[]),
        ("Copied links with tracking", &[]),
    ],
    also: &["Text snippets", "Screenshot folder"],
    ..Names::NONE
};
