//! What search and the shell are told about the System page.

use super::super::Names;

pub const NAMES: Names = Names {
    own_doors: true,
    ..Names::NONE
};
