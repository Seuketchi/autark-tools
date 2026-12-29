//! What search and the shell are told about the DNS servers page.

use super::super::Names;

pub const NAMES: Names = Names {
    hidden: true,
    ..Names::NONE
};
