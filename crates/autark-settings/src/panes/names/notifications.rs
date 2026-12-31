//! What search and the shell are told about the Notifications page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Focus", &[]),
        ("Banners", &[]),
        ("System alerts", &[]),
        ("Alerts", &[]),
        ("Overloaded processor", &[]),
        ("Overloaded", &[]),
        ("Hot processor", &[]),
        ("Temperature", &[]),
        ("Banners stay for", &[]),
        ("Banners at once", &[]),
        ("Overloaded when apps wait", &[]),
        ("For at least", &[]),
        ("Hot at", &[]),
        ("Check the temperature every", &[]),
    ],
    also: &["Do not disturb", "CPU pressure", "Overheating", "Thermal"],
    ..Names::NONE
};
