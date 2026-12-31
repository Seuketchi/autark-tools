//! What search and the shell are told about the Sound page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Volume", &[]),
        ("Output", &[]),
        ("Microphone", &[]),
        ("Sound effects", &[]),
        ("Output volume", &[]),
        ("Mute", &[]),
        ("Balance", &["Left", "Right"]),
        ("Test sound", &[]),
        ("Play sound effects", &[]),
        ("Input level", &[]),
        ("Mute microphone", &[]),
    ],
    also: &["Audio", "Speakers", "Headphones", "Output device"],
    kept: Some("runs a PipeWire thread and a task on it for good"),
    ..Names::NONE
};
