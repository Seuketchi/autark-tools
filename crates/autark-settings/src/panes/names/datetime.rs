//! What search and the shell are told about the Date & Time page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Time zone", &[]),
        ("Set time automatically", &[]),
        ("12-hour clock", &[]),
    ],
    also: &["Clock", "Timezone", "Date"],
    ..Names::NONE
};
