//! What search and the shell are told about the VPN page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("VPN", &[]),
        ("OpenVPN", &[]),
        ("Add profile", &[]),
        ("Saved logins", &[]),
        ("Import a .ovpn or WireGuard .conf file", &[]),
    ],
    also: &["WireGuard", "wg", "Add a VPN profile", "Saved VPN login"],
    kept: Some("client::follow never ends and the page is built from what it hears"),
    ..Names::NONE
};
