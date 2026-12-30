//! What search and the shell are told about the Hardware page.

use super::super::Names;

pub const NAMES: Names = Names {
    also: &["Drivers", "Driver", "Devices", "Rescan"],
    ..Names::NONE
};
