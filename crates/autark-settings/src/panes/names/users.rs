//! What search and the shell are told about the Users page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Administrator", &[]),
        ("Full name", &[]),
        ("Shell", &[]),
        ("Home folder", &[]),
        ("Password and account", &[]),
    ],
    also: &["People", "Account type"],
    ..Names::NONE
};
