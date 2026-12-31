//! What search and the shell are told about the Wi-Fi Details page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[("DNS from this link", &[])],
    also: &["Wi-Fi driver", "Wi-Fi adapter"],
    ..Names::NONE
};
