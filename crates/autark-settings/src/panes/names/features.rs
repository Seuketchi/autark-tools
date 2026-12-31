//! What search and the shell are told about the Optional tools page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("Optional tools", &[])],
    also: &[
        "Features",
        "Packages",
        "Optional features",
        "Install a tool",
        "Remove a tool",
    ],
    ..Names::NONE
};
