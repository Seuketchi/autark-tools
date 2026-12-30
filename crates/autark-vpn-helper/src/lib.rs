//! The root helper that connects a user's own OpenVPN profiles for the GUI, and the client the GUI talks to it with.
//! `wg_profile` reads a WireGuard `.conf` and `wg_keys` keeps its keys in the user's keyring.
//! `profile` decides what of a `.ovpn` root may run, `files` reads the user's files without being led elsewhere,
//! `mgmt` speaks openvpn's management protocol, and `manager` runs the tunnels; `main.rs` puts them on the system bus
//! as `org.autark.Vpn1`, and `client` is the proxy for it.

pub mod client;
pub mod files;
pub mod manager;
pub mod mgmt;
pub mod name;
pub mod profile;
pub mod trust;
pub mod wg_keys;
pub mod wg_net;
pub mod wg_profile;
