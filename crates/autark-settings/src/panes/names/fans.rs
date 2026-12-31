//! What search and the shell are told about the Fans & Automations page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Cooler Boost when hot", &["Automatic cooling"]),
        ("Keep the CPU cooler", &["Temperature limit", "Thermal"]),
        ("Keyboard light off when locked or idle", &[]),
        ("Slow background work", &[]),
        ("Memory warning", &["Out of memory"]),
    ],
    also: &[
        "Fan",
        "Fans",
        "Automation",
        "Automations",
        "Temperature",
        "Cooling",
    ],
    kept: Some("ten minutes of temperature are kept while the window is open"),
    ..Names::NONE
};
