//! What search and the shell are told about the Accounts page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("Your accounts", &[]), ("Add account", &[])],
    also: &[
        "Email",
        "Mail account",
        "Google account",
        "Outlook",
        "iCloud",
        "Fastmail",
        "Yahoo",
        "Manor",
        "Contacts",
    ],
    kept: Some(
        "a sign-in in the browser is a task on this copy until it is done, and another follows AccountsChanged for good",
    ),
    ..Names::NONE
};
