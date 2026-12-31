//! What search and the shell are told about the Accessibility page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Text size", &["Bigger text", "Font size"]),
        ("Pointer size", &[]),
        ("Zoom the screen", &[]),
        ("Zoom", &[]),
        ("Magnifier", &[]),
        ("Zoom key", &[]),
        ("Zoom speed", &[]),
        ("Move windows", &[]),
        ("Fill the left half", &[]),
        ("Fill the right half", &[]),
        ("Move with the mouse", &[]),
        ("Resize with the mouse", &[]),
        ("Fill the top half", &[]),
        ("Fill the bottom half", &[]),
        ("Fill the screen", &[]),
        ("Back to the size it was", &[]),
    ],
    also: &["Snap windows", "Window keys", "Keyboard window snapping"],
    ..Names::NONE
};
