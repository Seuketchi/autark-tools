//! What search and the shell are told about the Display page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Drag displays to arrange them", &[]),
        ("Resolution", &[]),
        ("Refresh rate", &[]),
        ("Scale", &[]),
        ("Brightness", &["Dim the screen", "Screen brightness"]),
        ("Rotation", &[]),
        ("Night light", &["Night mode"]),
        ("Fade", &[]),
        ("Schedule", &[]),
        ("Location", &[]),
        ("Warmth", &[]),
        ("Fade in and out over", &[]),
        ("Turn on now", &[]),
    ],
    also: &[
        "Monitor",
        "Screen",
        "Arrange displays",
        "Night light fade",
        "Fade length",
    ],
    // The page draws the Graphics card row itself, with what it is set to.
    own_doors: true,
    kept: Some(
        "follows the displays daemon's Changed signal from a task that holds the page for good",
    ),
    ..Names::NONE
};
