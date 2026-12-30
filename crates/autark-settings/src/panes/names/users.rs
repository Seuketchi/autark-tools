//! What search and the shell are told about the people, whose rows are on Accounts.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[(
        "People on this laptop",
        &["People", "Add a person", "Add an account"],
    )],
    also: &[
        "Account type",
        "Administrator",
        "Full name",
        "Login name",
        "Shell",
        "Home folder",
    ],
    merged: true,
    ..Names::NONE
};
