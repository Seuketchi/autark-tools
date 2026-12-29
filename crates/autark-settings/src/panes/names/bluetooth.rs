//! What search and the shell are told about the Bluetooth page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("Bluetooth", &[]), ("Nearby", &[])],
    also: &["Pair a device", "Pair headphones"],
    kept: Some(
        "bluez::watch never ends, and the pairing agent it registered answers for this copy only",
    ),
    ..Names::NONE
};
