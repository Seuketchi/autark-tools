//! What search and the shell are told about the Privacy & Security page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Disk encryption", &[]),
        ("Secure Boot", &[]),
        ("Firewall", &[]),
        ("Announce this laptop's name", &[]),
        ("Mute the microphone", &[]),
    ],
    also: &["Security", "Encryption"],
    ..Names::NONE
};
