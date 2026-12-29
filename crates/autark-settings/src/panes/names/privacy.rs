//! What search and the shell are told about what protects the laptop, whose rows are on Lock & Privacy.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Disk encryption", &[]),
        ("Secure Boot", &[]),
        ("Firewall", &["nftables"]),
        ("Announce this laptop's name", &["LLMNR", "mDNS"]),
        ("Mute the microphone", &[]),
    ],
    also: &["Security", "Encryption"],
    merged: true,
    ..Names::NONE
};
