//! What search and the shell are told about the App access page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("Search apps", &["Block an app", "Firewall"])],
    also: &["App permissions", "Network access"],
    ..Names::NONE
};
