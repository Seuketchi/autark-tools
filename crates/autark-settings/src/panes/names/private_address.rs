//! What search and the shell are told about the Private address page.

use super::super::Names;

pub const NAMES: Names = Names {
    also: &["Private address", "Random address", "MAC address"],
    ..Names::NONE
};
