//! What search and the shell are told about the Battery & Power page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Battery", &[]),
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
        ("Power modes", &[]),
        (
            "Charge limit, fans, performance mode and keyboard light",
            &[],
        ),
        ("When the battery is almost empty", &[]),
    ],
    also: &[
        "Low battery warning",
        "E-cores",
        "Focus boost",
        "Power profile",
        "CPU",
        "Laptop lid",
        "Lid close",
        "Battery limit",
        "Charge limit",
        "Cooler boost",
    ],
    kept: Some("follows UPower from a task that holds the page for good"),
    ..Names::NONE
};
