//! What search and the shell are told about the Network page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Airplane mode", &[]),
        ("Mobile data", &[]),
        ("GPS", &[]),
        ("NFC", &[]),
        ("Ultra-wideband", &[]),
        ("Wired", &[]),
        ("App access", &[]),
    ],
    also: &[
        "Internet",
        "Aeroplane mode",
        "Flight mode",
        "Ethernet cable",
    ],
    // The page draws its own doors, with what each part is set to.
    own_doors: true,
    ..Names::NONE
};
