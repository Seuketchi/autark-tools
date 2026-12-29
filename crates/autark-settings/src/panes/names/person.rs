//! What search and the shell are told about the Person page. It is about one of several people, so search leads to
//! Accounts and not here; its rows are named all the same, for the check that every row is.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Full name", &[]),
        ("Administrator", &[]),
        ("Shell", &[]),
        ("Home folder", &[]),
    ],
    // Named here only. Yours is "Password", whose home is Lock; another's is "Password and account".
    also: &["Password", "Password and account"],
    hidden: true,
    ..Names::NONE
};
