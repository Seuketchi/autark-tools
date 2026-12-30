//! What search and the shell are told about the Battery & Power page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Battery", &[]),
        ("Charge limit", &["Battery limit"]),
        ("Power profile", &[]),
        ("Performance mode", &[]),
        ("Fan mode", &[]),
        ("Cooler boost", &[]),
        ("Battery health", &[]),
        ("Screen off", &[]),
        ("Sleep", &[]),
        ("Warn when the battery is low", &[]),
        ("Efficient cores", &[]),
        ("Background work", &[]),
        ("Favour the app in front", &[]),
        ("Power mode", &[]),
        ("Power saver", &[]),
        ("Balanced", &[]),
        ("Performance", &[]),
        ("Processor", &[]),
        ("Closing the lid", &[]),
        ("Lid", &[]),
        (
            "Show the percentage in the top bar",
            &["Battery percentage"],
        ),
        ("Turn the screen off after", &[]),
        ("Sleep after", &[]),
        ("Background work on efficient cores", &[]),
        ("Change power mode with the power source", &[]),
        ("Power mode on battery", &[]),
        ("Power mode when plugged in", &[]),
        ("When the battery is almost empty", &[]),
    ],
    also: &[
        "Low battery warning",
        "E-cores",
        "Focus boost",
        "CPU",
        "Laptop lid",
        "Lid close",
    ],
    kept: Some("follows UPower from a task that holds the page for good"),
    ..Names::NONE
};
