//! What search and the shell are told about the Graphics card page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("Use the graphics card", &[])],
    also: &["GPU", "NVIDIA"],
    ..Names::NONE
};
