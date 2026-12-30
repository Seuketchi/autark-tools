//! What search and the shell are told about the Wi-Fi page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Wi-Fi", &[]),
        ("Known networks", &[]),
        ("Join a hidden network", &[]),
    ],
    also: &["Wireless", "Join Wi-Fi"],
    kept: Some(
        "iwd::watch never ends, and the passphrase agent it registered answers for this copy only",
    ),
    ..Names::NONE
};
