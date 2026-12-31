//! What search and the shell are told about the Startup apps page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("Startup apps", &["Autostart", "Open at login"])],
    also: &["Add an app", "Open when you log in"],
    ..Names::NONE
};
