//! A WireGuard tunnel as systemd-networkd builds it. The helper writes a `.netdev`, a `.network` and the key files to
//! `/run/systemd/network`, has networkd reload, and takes them all away again, every one named after the link
//! (`05-autark-wg-vpn-<name>.*`), so a tunnel can be removed by its name alone, also by a helper that never saw it
//! made. The `.up` file is made first and removed last: while it's there, something of the tunnel may be.
//!
//! Traffic is steered by two rules that rank after Tailscale's (5210–5270): the main table first, for every route but
//! its default ones, so the LAN stays local; then the tunnel's table, for every packet WireGuard didn't send itself.

use std::collections::BTreeSet;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use socket2::{Domain, Socket, Type};

use crate::trust;
use crate::wg_keys::Keys;
use crate::wg_profile::{Cidr, Conf, Preshared};

/// Marks WireGuard's own packets, so they aren't sent back into a tunnel; also the first tunnel's routing table.
pub const MARK: u32 = 51820;

const MAIN_PRIORITY: u32 = 5280;
const TUNNEL_PRIORITY: u32 = 5290;
const PREFIX: &str = "05-autark-wg-";
const HEADER: &str = "# Written by autark-vpn-helper, and removed with the tunnel.\n";

/// Sends something to an address by the link of that name.
pub type Probe = Arc<dyn Fn(&str, SocketAddr) + Send + Sync>;

/// Where things are and what is asked of the system: `Host::system()` in the helper, somewhere else in a test.
#[derive(Clone)]
pub struct Host {
    pub networkctl: PathBuf,
    /// How `networkctl` is checked before root runs it, as openvpn is.
    pub trust: fn(&Path) -> Result<PathBuf, String>,
    /// `/run/systemd/network`.
    pub units: PathBuf,
    /// The group networkd runs as, which is let read the key files.
    pub group: Option<u32>,
    /// `/sys/class/net`.
    pub sys_net: PathBuf,
    /// `/proc/net`, to see whether someone is connected remotely.
    pub proc_net: PathBuf,
    /// An endpoint's `host:port` to an address, before the tunnel takes the traffic the lookup would need.
    pub resolve: fn(&str) -> Result<SocketAddr, String>,
    /// Sends a packet to `address` by the link, so WireGuard has something to start a handshake for.
    pub probe: Probe,
    /// How long a tunnel that could cut a remote session stays up unless it's kept.
    pub trial: Duration,
    /// How long networkd has to make the interface.
    pub appear: Duration,
}

impl Host {
    pub fn system() -> Host {
        let groups = std::fs::read_to_string("/etc/group").unwrap_or_default();
        Host {
            networkctl: PathBuf::from("/usr/bin/networkctl"),
            trust: trust::root_owned,
            units: PathBuf::from("/run/systemd/network"),
            group: group_in(&groups, "systemd-network"),
            sys_net: PathBuf::from("/sys/class/net"),
            proc_net: PathBuf::from("/proc/net"),
            resolve: look_up,
            probe: Arc::new(send_towards),
            trial: Duration::from_secs(120),
            appear: Duration::from_secs(10),
        }
    }
}

fn group_in(groups: &str, name: &str) -> Option<u32> {
    groups.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next() == Some(name)).then(|| fields.nth(1)?.parse().ok())?
    })
}

fn look_up(endpoint: &str) -> Result<SocketAddr, String> {
    let unknown = || format!("the address of {endpoint} can't be found");
    let mut addresses: Vec<SocketAddr> = endpoint.to_socket_addrs().map_err(|_| unknown())?.collect();
    // IPv4 first: a network that has an IPv6 address needn't have a way out by it.
    addresses.sort_by_key(SocketAddr::is_ipv6);
    addresses.first().copied().ok_or_else(unknown)
}

fn send_towards(link: &str, address: SocketAddr) {
    // By the link or not at all: by the routing table it could leave another way, a work VPN's say, and greet nobody.
    // Whether it gets there is of no account.
    let _ = Socket::new(Domain::for_address(address), Type::DGRAM, None).and_then(|socket| {
        socket.bind_device(Some(link.as_bytes()))?;
        socket.send_to(&[], &address.into())
    });
}

/// Where to send, for each peer that can be greeted, so that WireGuard does.
pub fn probes(conf: &Conf) -> Vec<SocketAddr> {
    conf.peers
        .iter()
        .filter(|peer| peer.endpoint.is_some())
        // One of each family: this computer may have no way to send in one of them.
        .flat_map(|peer| {
            let first = |ipv6| peer.allowed_ips.iter().find(|cidr| cidr.ip.is_ipv6() == ipv6);
            [first(false), first(true)].into_iter().flatten()
        })
        .map(|&Cidr { ip, prefix }| {
            let address = match ip {
                // All of it: an address kept for documentation, which no network of one's own has.
                IpAddr::V4(_) if prefix == 0 => Ipv4Addr::new(192, 0, 2, 1).into(),
                IpAddr::V6(_) if prefix == 0 => Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into(),
                IpAddr::V4(ip) if prefix < 32 => {
                    let network = u32::from(ip) & (u32::MAX << (32 - prefix));
                    Ipv4Addr::from(network + 1).into()
                }
                IpAddr::V6(ip) if prefix < 128 => {
                    let network = u128::from(ip) & (u128::MAX << (128 - prefix));
                    Ipv6Addr::from(network + 1).into()
                }
                ip => ip,
            };
            SocketAddr::new(address, 9)
        })
        .collect()
}

fn unit(units: &Path, link: &str, end: &str) -> PathBuf {
    units.join(format!("{PREFIX}{link}.{end}"))
}

fn joined<T: ToString>(items: &[T], between: &str) -> String {
    items.iter().map(T::to_string).collect::<Vec<_>>().join(between)
}

/// The `.netdev` of `link`, whose key files are in `units`, routing through `table`. The endpoints are written as
/// `conf` has them.
pub fn netdev(link: &str, conf: &Conf, units: &Path, table: u32) -> String {
    let file = |end: &str| unit(units, link, end).display().to_string();
    let mut out = format!("{HEADER}[NetDev]\nName={link}\nKind=wireguard\n");
    if let Some(mtu) = conf.mtu {
        out += &format!("MTUBytes={mtu}\n");
    }
    out += &format!("\n[WireGuard]\nPrivateKeyFile={}\n", file("key"));
    if let Some(port) = conf.listen_port {
        out += &format!("ListenPort={port}\n");
    }
    out += &format!("FirewallMark={MARK}\nRouteTable={table}\n");
    for (number, peer) in conf.peers.iter().enumerate() {
        out += &format!("\n[WireGuardPeer]\nPublicKey={}\n", peer.public_key.as_str());
        if peer.preshared_key != Preshared::Absent {
            out += &format!("PresharedKeyFile={}\n", file(&format!("psk{number}")));
        }
        out += &format!("AllowedIPs={}\n", joined(&peer.allowed_ips, ","));
        if let Some(endpoint) = &peer.endpoint {
            out += &format!("Endpoint={endpoint}\n");
        }
        if let Some(seconds) = peer.keepalive {
            out += &format!("PersistentKeepalive={seconds}\n");
        }
    }
    out
}

/// The `.network` of `link`.
pub fn network(link: &str, conf: &Conf, table: u32) -> String {
    let mut out = format!("{HEADER}[Match]\nName={link}\n\n[Link]\nRequiredForOnline=no\n\n[Network]\n");
    for server in &conf.dns {
        out += &format!("DNS={server}\n");
    }
    // As wg-quick has it, a profile's DNS answers for every name while it's up.
    let mut domains = conf.search.clone();
    if !conf.dns.is_empty() {
        domains.push("~.".to_owned());
    }
    if !domains.is_empty() {
        out += &format!("Domains={}\n", domains.join(" "));
    }
    if !conf.dns.is_empty() {
        out += "DNSDefaultRoute=yes\n";
    }
    // KeepConfiguration: without it networkd, as it sets this link up, drops every rule it didn't make itself,
    // Tailscale's among them.
    out += "LinkLocalAddressing=no\nIPv6AcceptRA=no\nKeepConfiguration=yes\n";
    // No route for an address's network: it would be in the main table, ahead of the LAN and of the way out. What
    // goes into the tunnel is what AllowedIPs says, by the tunnel's table.
    for address in &conf.addresses {
        out += &format!("\n[Address]\nAddress={address}\nAddPrefixRoute=no\n");
    }
    out += &format!(
        "\n[RoutingPolicyRule]\nFamily=both\nTable=main\nSuppressPrefixLength=0\nPriority={MAIN_PRIORITY}\n\
         \n[RoutingPolicyRule]\nFamily=both\nFirewallMark={MARK}\nInvertRule=yes\nTable={table}\n\
         Priority={TUNNEL_PRIORITY}\n"
    );
    out
}

/// Whether `conf` carries (about) all traffic: half of IPv4 or more, or a block of IPv6 as large as the public one.
pub fn is_full(conf: &Conf) -> bool {
    let mut ipv4 = 0u64;
    for cidr in conf.peers.iter().flat_map(|peer| &peer.allowed_ips) {
        match cidr.ip {
            IpAddr::V4(_) => ipv4 = ipv4.saturating_add(1 << (32 - cidr.prefix)),
            IpAddr::V6(_) if cidr.prefix <= 3 => return true,
            IpAddr::V6(_) => {}
        }
    }
    ipv4 >= 1 << 31
}

/// An address as `/proc/net/tcp` and `tcp6` write it: 32-bit words in this computer's byte order.
fn proc_address(hex: &str) -> Option<IpAddr> {
    let mut bytes = Vec::new();
    for word in hex.as_bytes().chunks(8) {
        let word = std::str::from_utf8(word).ok()?;
        bytes.extend(u32::from_str_radix(word, 16).ok()?.to_ne_bytes());
    }
    let address: IpAddr = match bytes.len() {
        4 => <[u8; 4]>::try_from(bytes).ok()?.into(),
        16 => <[u8; 16]>::try_from(bytes).ok()?.into(),
        _ => return None,
    };
    Some(address.to_canonical())
}

/// Whether `address` is one Tailscale gives: 100.64.0.0/10 or fd7a:115c:a1e0::/48.
fn is_tailnet(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.octets()[0] == 100 && address.octets()[1] & 0xc0 == 0x40,
        IpAddr::V6(address) => address.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// Whether someone may be connected to this computer from elsewhere: an open connection to its SSH port from another
/// machine, or to a port that listens on its tailnet address, or no telling. As `autark-airplane` has it.
pub fn remote(proc_net: &Path) -> bool {
    // A listener in either table can own a connection in the other (`::` takes IPv4 too), so both are read first.
    let mut listening = Vec::new();
    let mut established = Vec::new();
    for file in ["tcp", "tcp6"] {
        let table = match std::fs::read_to_string(proc_net.join(file)) {
            Ok(table) => table,
            // No IPv6, no table of it.
            Err(error) if file == "tcp6" && error.kind() == std::io::ErrorKind::NotFound => continue,
            // Not knowing is not the same as nobody there.
            Err(_) => return true,
        };
        for line in table.lines().skip(1) {
            let mut fields = line.split_whitespace().skip(1);
            let (Some(local), Some(_), Some(state)) = (fields.next(), fields.next(), fields.next()) else {
                continue;
            };
            let Some((address, port)) = local.split_once(':') else {
                continue;
            };
            let (Some(address), Ok(port)) = (proc_address(address), u16::from_str_radix(port, 16)) else {
                continue;
            };
            match state {
                "01" => established.push((address, port)),
                "0A" => listening.push(port),
                _ => {}
            }
        }
    }
    established.into_iter().any(|(address, port)| {
        // Port 22 by whatever address: something here may bring a session in through loopback.
        port == 22 || is_tailnet(address) && listening.contains(&port)
    })
}

fn networkctl(host: &Host, arguments: &[&str]) -> Result<(), String> {
    let program = (host.trust)(&host.networkctl)
        .map_err(|why| format!("networkctl can't be trusted ({why})"))?;
    let said = Command::new(program)
        .args(arguments)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("networkctl: {error}"))?;
    if said.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&said.stderr);
    Err(format!("networkctl {}: {}", arguments.join(" "), why.trim()))
}

/// Writes `bytes` to `path` for `group` (or root's own) to read as `mode` says, whatever the umask.
fn write(path: &Path, bytes: &[u8], mode: u32, group: Option<u32>) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    let _ = std::fs::remove_file(path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    if group.is_some() {
        std::os::unix::fs::fchown(&file, None, group).map_err(failed)?;
    }
    file.set_permissions(std::fs::Permissions::from_mode(mode))
        .map_err(failed)
}

/// `conf` with its endpoints as addresses. It can take long, and has to be done while the network is as it was.
pub fn resolved(host: &Host, conf: &Conf) -> Result<Conf, String> {
    let mut conf = conf.clone();
    for peer in &mut conf.peers {
        if let Some(endpoint) = &peer.endpoint {
            peer.endpoint = Some((host.resolve)(endpoint)?.to_string());
        }
    }
    Ok(conf)
}

/// Builds `link`, `conf`'s endpoints being `resolved` ones. If anything fails, nothing is left.
pub fn up(host: &Host, link: &str, table: u32, conf: &Conf, keys: &Keys) -> Result<(), String> {
    if std::fs::symlink_metadata(host.sys_net.join(link)).is_ok() {
        return Err(format!("there's already an interface called {link}"));
    }
    let group = host.group.ok_or("there's no systemd-network group, so networkd couldn't read the keys")?;
    if !host.units.is_dir() {
        let failed = |error: std::io::Error| format!("{}: {error}", host.units.display());
        std::fs::DirBuilder::new().recursive(true).create(&host.units).map_err(failed)?;
        // networkd reads it as its own user.
        std::fs::set_permissions(&host.units, std::fs::Permissions::from_mode(0o755)).map_err(failed)?;
    }
    let file = |end: &str| unit(&host.units, link, end);
    let key = |end: &str, key: &str| write(&file(end), format!("{key}\n").as_bytes(), 0o640, Some(group));
    let built = (|| {
        write(&file("up"), b"", 0o644, None)?;
        key("key", keys.private.as_str())?;
        for (number, preshared) in keys.preshared.iter().enumerate() {
            if let Some(preshared) = preshared {
                key(&format!("psk{number}"), preshared.as_str())?;
            }
        }
        write(&file("netdev"), netdev(link, conf, &host.units, table).as_bytes(), 0o644, None)?;
        write(&file("network"), network(link, conf, table).as_bytes(), 0o644, None)?;
        networkctl(host, &["reload"])
    })();
    built.inspect_err(|_| {
        if let Err(error) = down(host, link) {
            eprintln!("vpn helper: {link} isn't all removed: {error}");
        }
    })
}

/// The files made for links, as (link, ending).
fn made(units: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(units) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let (link, end) = name.strip_prefix(PREFIX)?.split_once('.')?;
            Some((link.to_owned(), end.to_owned()))
        })
        .collect()
}

/// Removes `link` and everything made for it; fine if there's nothing. An interface no helper made is left alone.
pub fn down(host: &Host, link: &str) -> Result<(), String> {
    if !made(&host.units).iter().any(|(of, end)| of == link && end == "up") {
        return Ok(());
    }
    remove(host, link)
}

/// Removes `link`, which the caller knows a helper made, and its files. Every step is tried, whatever fails before it,
/// and the first failure is told afterwards; the `.up` file then stays, for another try.
pub fn remove(host: &Host, link: &str) -> Result<(), String> {
    let delete = |end: &str| {
        let path = unit(&host.units, link, end);
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("{}: {error}", path.display()))
            }
            _ => Ok(()),
        }
    };
    let files: Vec<Result<(), String>> = made(&host.units)
        .iter()
        .filter(|(of, end)| of == link && end != "up")
        .map(|(_, end)| delete(end))
        .collect();
    // Without its .network the link is nobody's to networkd, which takes its rules away; then the link goes, and its
    // routes with it.
    let reloaded = networkctl(host, &["reload"]);
    let gone = match std::fs::symlink_metadata(host.sys_net.join(link)) {
        Ok(_) => networkctl(host, &["delete", link]),
        Err(_) => Ok(()),
    };
    files.into_iter().chain([reloaded, gone]).collect::<Result<(), String>>()?;
    delete("up")
}

/// The links a helper made and didn't remove.
pub fn leftovers(host: &Host) -> Vec<String> {
    let links: BTreeSet<String> = made(&host.units).into_iter().map(|(link, _)| link).collect();
    links.into_iter().collect()
}

/// What the interface has heard from its peers, or `None` if there's no such interface. Only what a peer proved to
/// have sent is counted, its handshake included.
pub fn heard(host: &Host, link: &str) -> Option<u64> {
    let folder = host.sys_net.join(link);
    std::fs::symlink_metadata(&folder).ok()?;
    let count = std::fs::read_to_string(folder.join("statistics/rx_bytes")).unwrap_or_default();
    Some(count.trim().parse().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_packet_leaves_by_the_link_it_is_meant_for_alone() {
        let listener = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_read_timeout(Some(std::time::Duration::from_millis(500))).unwrap();
        let to = listener.local_addr().unwrap();
        // Were it sent by the routing table, this would arrive: a route elsewhere, as a work VPN has, would take it.
        super::send_towards("nosuchlink0", to);
        assert!(listener.recv(&mut [0]).is_err(), "sent by another way");
        super::send_towards("lo", to);
        assert_eq!(listener.recv(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn a_group_is_found_by_its_name() {
        let groups = "root:x:0:\nsystemd-network:x:76:\nbad:x:\n";
        assert_eq!(super::group_in(groups, "systemd-network"), Some(76));
        assert_eq!(super::group_in(groups, "bad"), None);
        assert_eq!(super::group_in(groups, "none"), None);
    }
}
