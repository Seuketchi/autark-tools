//! Captive portals: the RFC 8910 URL plus a probe.
//!
//! This laptop sends DNS to unbound on 127.0.0.1:5335, which forwards over TLS (port 853), and a hotel or café network
//! that wants a sign-in blocks that until you have signed in. So the network's own DNS server, which networkd learned
//! from DHCP, is asked directly, and only for the one name of the probe. Nothing else uses it, and DoT is never switched
//! off.
//!
//! - [`link`] reads what networkd knows about a link (its `Describe` JSON): the address, the DHCP DNS servers, the
//!   gateway and the RFC 8910 captive-portal URL (DHCP option 114).
//! - [`dns`] and [`http`] are the probe's two halves, a one-name DNS lookup over UDP and a plain-HTTP GET, and
//!   [`probe`] says what the answer means.
//! - [`watch`] decides what to do and when, from what the links look like and what the probes said. It touches no
//!   network, so tests drive it with made-up links and verdicts.
//! - [`notice`] and [`browser`] are the two things that reach the user: a notification and the portal window;
//!   [`window`] is the program that window runs (`autark-portal --browser`), which maps the portal's host name to the
//!   address the link's DNS gave, because the browser's own lookups go through unbound and fail while DoT is blocked.
//! - [`net`] makes the sockets, bound to the link.

pub mod browser;
pub mod dns;
pub mod http;
pub mod link;
pub mod net;
pub mod notice;
pub mod probe;
pub mod watch;
pub mod window;
