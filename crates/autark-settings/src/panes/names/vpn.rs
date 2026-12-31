//! What search and the shell are told about the VPN page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("VPN", &[]),
        (
            "Add profile",
            &["import", "Import a .ovpn or WireGuard .conf file"],
        ),
        ("Saved logins", &[]),
    ],
    also: &[
        "OpenVPN",
        "WireGuard",
        "wg",
        "Add a VPN profile",
        "Saved VPN login",
    ],
    kept: Some("client::follow never ends and the page is built from what it hears"),
    ..Names::NONE
};
