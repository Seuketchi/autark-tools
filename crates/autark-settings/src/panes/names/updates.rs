//! What search and the shell are told about the Software Updates page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("Security watch", &[]), ("Kernel", &[])],
    also: &["Upgrade"],
    ..Names::NONE
};
