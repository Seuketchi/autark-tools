//! Whether someone is on this laptop from afar, from `SSH_CONNECTION` and the kernel's table of TCP connections.

use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

pub fn reasons(ssh: bool, proc: &Path) -> Vec<String> {
    let mut reasons = Vec::new();
    if ssh {
        reasons.push("this is an SSH session (SSH_CONNECTION is set)".to_owned());
    }
    for table in ["net/tcp", "net/tcp6"] {
        let text = match fs::read_to_string(proc.join(table)) {
            Ok(text) => text,
            // No IPv6, no table of it.
            Err(error) if table == "net/tcp6" && error.kind() == io::ErrorKind::NotFound => continue,
            // Not knowing is not the same as nobody there.
            Err(error) => {
                reasons.push(format!("couldn't check for connections from afar ({table}: {error})"));
                continue;
            }
        };
        for line in text.lines().skip(1) {
            let mut fields = line.split_whitespace().skip(1);
            let (Some(local), Some(peer), Some("01")) = (fields.next(), fields.next(), fields.next()) else {
                continue; // not established
            };
            let (Some((local, port)), Some((peer, _))) = (address(local), address(peer)) else {
                continue;
            };
            let reason = if port == 22 {
                format!("an SSH connection from {peer} is open (port 22)")
            } else if tailnet(local) {
                format!("a connection to this laptop's Tailscale address {local} is open")
            } else {
                continue;
            };
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
    }
    reasons
}

/// `0100007F:0016` as an address and port: the kernel prints each 32-bit word of the address as a number in the
/// machine's byte order. An IPv4 address in the IPv6 table comes out as IPv4.
fn address(text: &str) -> Option<(IpAddr, u16)> {
    let (address, port) = text.split_once(':')?;
    let word = |at: usize| {
        let hex = address.get(at * 8..at * 8 + 8)?;
        Some(u32::from_str_radix(hex, 16).ok()?.to_ne_bytes())
    };
    let ip = match address.len() {
        8 => IpAddr::V4(Ipv4Addr::from(word(0)?)),
        32 => {
            let mut bytes = [0; 16];
            for (at, chunk) in bytes.chunks_mut(4).enumerate() {
                chunk.copy_from_slice(&word(at)?);
            }
            IpAddr::V6(Ipv6Addr::from(bytes))
        }
        _ => return None,
    };
    Some((ip.to_canonical(), u16::from_str_radix(port, 16).ok()?))
}

/// Tailscale's addresses: 100.64.0.0/10 and fd7a:115c:a1e0::/48.
fn tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64,
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}
