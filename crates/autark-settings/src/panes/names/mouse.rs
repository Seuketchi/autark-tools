//! What search and the shell are told about the Mouse & Touchpad page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Pointer speed", &["Mouse speed"]),
        ("Natural scrolling", &["Scroll direction"]),
        ("Tap to click", &[]),
        ("Left-handed", &[]),
        ("Touchpad", &[]),
        ("Mouse", &[]),
        ("Acceleration", &[]),
        ("Scroll speed", &[]),
        ("Middle click from both buttons", &[]),
        ("Tap and drag", &[]),
        ("Scroll with", &[]),
        ("Click with", &[]),
        ("Ignore while typing", &[]),
        ("Ignore while a mouse is connected", &[]),
        ("Gesture sensitivity", &[]),
    ],
    also: &["Trackpad", "Pointer"],
    ..Names::NONE
};
