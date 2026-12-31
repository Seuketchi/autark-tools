//! What search and the shell are told about the Wired page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("IP address", &[])],
    also: &["Ethernet", "Hardware address", "MAC address"],
    ..Names::NONE
};
