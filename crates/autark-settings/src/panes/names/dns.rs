//! What search and the shell are told about the DNS servers page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("DNS servers", &["DNS"]), ("Encrypted DNS", &[])],
    also: &["Your own servers"],
    ..Names::NONE
};
