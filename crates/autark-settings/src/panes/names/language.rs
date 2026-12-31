//! What search and the shell are told about the Language & Region page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Language", &[]),
        ("Region", &[]),
        ("Language and formats", &[]),
    ],
    ..Names::NONE
};
