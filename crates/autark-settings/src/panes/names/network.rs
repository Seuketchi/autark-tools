//! What search and the shell are told about the Network page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Airplane mode", &[]),
        ("Wired", &[]),
        ("IP address", &[]),
        ("DNS", &[]),
        ("Encrypted DNS", &[]),
        ("App access", &["App permissions", "Network access"]),
    ],
    also: &[
        "Internet",
        "Aeroplane mode",
        "Flight mode",
        "Ethernet cable",
        "Private address",
    ],
    ..Names::NONE
};
