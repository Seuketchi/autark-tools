//! A WireGuard `.conf` as wg-quick writes it, read strictly: only the settings below, each with a value of its own
//! shape, so nothing in a profile can run a command or add a line of its own to what is made from it. The copy kept
//! in `~/.config/wireguard/<name>/<name>.conf` is written from what was read, without the private and preshared keys,
//! which live in the keyring ([`crate::wg_keys`]).

use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

/// Longer than any profile a provider hands out; more is some other file.
pub const MAX_BYTES: u64 = 64 * 1024;

/// A WireGuard key in its base64 form. It prints as `Key(..)`, so a key never reaches a log by way of `{:?}`.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(Zeroizing<String>);

impl Key {
    /// `text` as a key: 32 bytes of base64, as `wg genkey` prints it.
    pub fn parse(text: &str) -> Option<Key> {
        let bytes = text.as_bytes();
        let letter = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/');
        // 32 bytes are 43 letters and one `=`; the last letter holds only four bits, so only every fourth can be it.
        let canonical = bytes.len() == 44
            && bytes[..43].iter().all(letter)
            && b"AEIMQUYcgkosw048".contains(&bytes[42])
            && bytes[43] == b'=';
        canonical.then(|| Key(Zeroizing::new(text.to_owned())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

/// An address with the length of its network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    pub ip: IpAddr,
    pub prefix: u8,
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.ip, self.prefix)
    }
}

/// What a profile says. The `[Interface]` section's settings, then each `[Peer]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conf {
    /// Absent in the stored copy.
    pub private_key: Option<Key>,
    pub addresses: Vec<Cidr>,
    pub dns: Vec<IpAddr>,
    /// The names `DNS` lists that aren't addresses, which wg-quick takes as search domains.
    pub search: Vec<String>,
    pub mtu: Option<u16>,
    pub listen_port: Option<u16>,
    pub peers: Vec<Peer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub public_key: Key,
    pub preshared_key: Preshared,
    pub allowed_ips: Vec<Cidr>,
    /// `host:port`, an IPv6 host in brackets.
    pub endpoint: Option<String>,
    /// Seconds; absent when off.
    pub keepalive: Option<u16>,
}

/// A peer's preshared key, as far as a profile tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preshared {
    /// The peer has none.
    Absent,
    Given(Key),
    /// The stored copy of a peer that has one: it's in the keyring.
    InKeyring,
}

/// What the stored copy says in a preshared key's place. Not a key, so an import of such a file is refused.
const IN_KEYRING: &str = "(keyring)";

/// `~/.config/wireguard`, a folder for each profile.
pub fn profiles_dir(home: &Path) -> PathBuf {
    home.join(".config/wireguard")
}

/// Reads a profile as it's imported, or says which line can't be used and why. No message repeats a value, which
/// could be a key.
pub fn parse(text: &str) -> Result<Conf, String> {
    read(text, false)
}

/// Reads the stored copy, which marks the peers whose preshared key is in the keyring.
pub fn parse_stored(text: &str) -> Result<Conf, String> {
    read(text, true)
}

fn read(text: &str, stored: bool) -> Result<Conf, String> {
    let mut conf = Conf::default();
    let mut interface = false;
    // Each [Peer] as far as it's read, with the line it starts on; its public key is checked once it's all read.
    let mut peers: Vec<(usize, Option<Key>, Peer)> = Vec::new();
    let mut in_peer = None;
    // The settings of the section being read that may be said once.
    let mut said: Vec<String> = Vec::new();
    for (at, line) in text.trim_start_matches('\u{feff}').split('\n').enumerate() {
        let at = at + 1;
        // As wg and wg-quick read it: `#` starts a comment wherever it is.
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let refused = |why: String| format!("line {at}: {why}");
        if line.starts_with('[') {
            said.clear();
            if line.eq_ignore_ascii_case("[Interface]") && !interface {
                interface = true;
                in_peer = Some(false);
            } else if line.eq_ignore_ascii_case("[Peer]") {
                let peer = Peer {
                    public_key: Key(Zeroizing::default()),
                    preshared_key: Preshared::Absent,
                    allowed_ips: Vec::new(),
                    endpoint: None,
                    keepalive: None,
                };
                peers.push((at, None, peer));
                in_peer = Some(true);
            } else {
                return Err(refused(
                    "there may be one [Interface] section, [Peer] sections and no other".to_owned(),
                ));
            }
            continue;
        }
        let (name, value) = line.split_once('=').unwrap_or((line, ""));
        let (name, value) = (name.trim(), value.trim());
        let setting = name.to_ascii_lowercase();
        match setting.as_str() {
            "preup" | "postup" | "predown" | "postdown" => {
                return Err(refused(format!("“{name}” runs a command, which isn't allowed")));
            }
            "saveconfig" => {
                return Err(refused(format!("“{name}” has the file rewritten, which isn't allowed")));
            }
            _ => {}
        }
        if value.chars().any(|c| c.is_control() && c != '\t') {
            return Err(refused("it has a character that can't be part of a setting".to_owned()));
        }
        if !matches!(setting.as_str(), "address" | "dns" | "allowedips") {
            if said.contains(&setting) && is_a_word(name) {
                return Err(refused(format!("“{name}” is said twice")));
            }
            said.push(setting.clone());
        }
        let key = || Key::parse(value).ok_or_else(|| refused(format!("{name} isn't a WireGuard key")));
        let number = |least: u16| {
            digits(value)
                .filter(|number| *number >= least)
                .ok_or_else(|| refused(format!("{name} isn't a number from {least} to 65535")))
        };
        let cidrs = || {
            let cidrs: Option<Vec<Cidr>> = items(value).map(cidr).collect();
            cidrs
                .filter(|cidrs| !cidrs.is_empty())
                .ok_or_else(|| refused(format!("{name} isn't a list of addresses")))
        };
        let peer = peers.last_mut();
        match (in_peer, setting.as_str(), peer) {
            (Some(false), "privatekey", _) => conf.private_key = Some(key()?),
            (Some(false), "address", _) => {
                let addresses = cidrs()?;
                if addresses.iter().any(|address| address.ip.is_ipv4() && address.prefix < 8) {
                    return Err(refused(format!("{name} has an IPv4 address wider than /8")));
                }
                conf.addresses.extend(addresses);
            }
            (Some(false), "mtu", _) => conf.mtu = Some(number(576)?),
            (Some(false), "listenport", _) => conf.listen_port = Some(number(1)?),
            (Some(false), "dns", _) => {
                for item in items(value) {
                    if let Ok(address) = item.parse() {
                        conf.dns.push(address);
                    } else if is_host_name(item) {
                        conf.search.push(item.to_owned());
                    } else {
                        return Err(refused(format!("{name} isn't a list of addresses and domains")));
                    }
                }
            }
            (Some(true), "publickey", Some((_, public, _))) => *public = Some(key()?),
            (Some(true), "presharedkey", Some((.., peer))) => {
                peer.preshared_key = if stored && value == IN_KEYRING {
                    Preshared::InKeyring
                } else {
                    Preshared::Given(key()?)
                };
            }
            (Some(true), "allowedips", Some((.., peer))) => peer.allowed_ips.extend(cidrs()?),
            (Some(true), "endpoint", Some((.., peer))) => {
                let endpoint = endpoint(value)
                    .ok_or_else(|| refused(format!("{name} isn't a host and a port")))?;
                peer.endpoint = Some(endpoint);
            }
            (Some(true), "persistentkeepalive", Some((.., peer))) => {
                peer.keepalive = if value.eq_ignore_ascii_case("off") {
                    None
                } else {
                    Some(number(0)?).filter(|seconds| *seconds > 0)
                };
            }
            (None, ..) => return Err(refused("it comes before [Interface]".to_owned())),
            _ if is_a_word(name) => {
                return Err(refused(format!("“{name}” isn't a setting that can be used here")));
            }
            _ => return Err(refused("it isn't a setting".to_owned())),
        }
    }
    if !interface {
        return Err("there's no [Interface] section".to_owned());
    }
    if conf.addresses.is_empty() {
        return Err("[Interface] has no Address".to_owned());
    }
    if peers.is_empty() {
        return Err("there's no [Peer] section".to_owned());
    }
    for (at, public, mut peer) in peers {
        peer.public_key = public.ok_or_else(|| format!("line {at}: this [Peer] has no PublicKey"))?;
        if peer.allowed_ips.is_empty() {
            return Err(format!("line {at}: this [Peer] has no AllowedIPs"));
        }
        if conf.peers.iter().any(|other| other.public_key == peer.public_key) {
            return Err(format!("line {at}: two peers have the same PublicKey"));
        }
        conf.peers.push(peer);
    }
    Ok(conf)
}

/// Whether `name` is safe to repeat in a message: a short word, which no key is.
fn is_a_word(name: &str) -> bool {
    !name.is_empty() && name.len() <= 20 && name.bytes().all(|b| b.is_ascii_alphabetic())
}

/// The comma-separated items of a value.
fn items(value: &str) -> impl Iterator<Item = &str> {
    value.split(',').map(str::trim).filter(|item| !item.is_empty())
}

/// A number written in digits alone.
fn digits(text: &str) -> Option<u16> {
    text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse().ok())?
}

/// An address, with its prefix or, as wg-quick takes one without, the whole address.
fn cidr(item: &str) -> Option<Cidr> {
    let (ip, prefix) = match item.split_once('/') {
        Some((ip, prefix)) => (ip, Some(digits(prefix)?)),
        None => (item, None),
    };
    let ip: IpAddr = ip.parse().ok()?;
    let whole = if ip.is_ipv4() { 32 } else { 128 };
    let prefix = u8::try_from(prefix.unwrap_or(whole.into())).ok()?;
    (prefix <= whole).then_some(Cidr { ip, prefix })
}

fn is_host_name(name: &str) -> bool {
    name.len() <= 253
        // Digits and dots alone are a mistyped address.
        && name.bytes().any(|b| !b.is_ascii_digit() && b != b'.')
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

/// `value` as `host:port`: a name, an IPv4 address, or an IPv6 address in brackets.
fn endpoint(value: &str) -> Option<String> {
    let (host, port) = value.rsplit_once(':')?;
    let port = digits(port).filter(|port| *port > 0)?;
    let host_is_right = match host.strip_prefix('[').and_then(|host| host.strip_suffix(']')) {
        Some(address) => address.parse::<std::net::Ipv6Addr>().is_ok(),
        None => host.parse::<std::net::Ipv4Addr>().is_ok() || is_host_name(host),
    };
    host_is_right.then(|| format!("{host}:{port}"))
}

/// The stored copy: `conf` without its private and preshared keys (a mark says which peers have one), and without
/// the comments, which could hold one.
pub fn render(conf: &Conf) -> String {
    fn list(out: &mut String, name: &str, items: impl Iterator<Item = String>) {
        let items: Vec<String> = items.collect();
        if !items.is_empty() {
            out.push_str(&format!("{name} = {}\n", items.join(", ")));
        }
    }
    let mut out = String::from("[Interface]\n");
    list(&mut out, "Address", conf.addresses.iter().map(Cidr::to_string));
    let dns = conf.dns.iter().map(IpAddr::to_string);
    list(&mut out, "DNS", dns.chain(conf.search.iter().cloned()));
    list(&mut out, "MTU", conf.mtu.iter().map(u16::to_string));
    list(&mut out, "ListenPort", conf.listen_port.iter().map(u16::to_string));
    for peer in &conf.peers {
        out.push_str(&format!("\n[Peer]\nPublicKey = {}\n", peer.public_key.as_str()));
        if peer.preshared_key != Preshared::Absent {
            out.push_str(&format!("PresharedKey = {IN_KEYRING}\n"));
        }
        list(&mut out, "AllowedIPs", peer.allowed_ips.iter().map(Cidr::to_string));
        list(&mut out, "Endpoint", peer.endpoint.iter().cloned());
        list(&mut out, "PersistentKeepalive", peer.keepalive.iter().map(u16::to_string));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const PUBLIC: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
    const PUBLIC_2: &str = "TrMvSoP4jYQlY6RIzBgbssQqY3vxI2Pi+y71lOWWXX0=";
    const PRESHARED: &str = "FpCyhws9cxwWoV4xELtfJvjJN+zQVRPISllRWgeopVE=";

    fn full() -> String {
        format!(
            "# from the office\r\n[Interface]\r\nPrivateKey = {PRIVATE}\r\nAddress = 10.0.0.2/32, fd00::2\r\n\
             address=10.0.1.2/24\r\nDNS = 10.0.0.1, corp.example.com # the office's\r\nMTU = 1420\r\n\
             ListenPort = 51820\r\n\r\n[Peer]\r\nPublicKey = {PUBLIC}\r\nPresharedKey = {PRESHARED}\r\n\
             AllowedIPs = 0.0.0.0/0\r\nAllowedIPs = ::/0\r\nEndpoint = vpn.example.com:51820\r\n\
             PersistentKeepalive = 25\r\n[peer]\r\npublickey={PUBLIC_2}\r\nallowedips=192.168.5.1\r\n\
             endpoint=[2001:db8::1]:443\r\nPersistentKeepalive = off\r\n"
        )
    }

    fn cidr(ip: &str, prefix: u8) -> Cidr {
        Cidr {
            ip: ip.parse().unwrap(),
            prefix,
        }
    }

    #[test]
    fn reads_every_setting() {
        let conf = parse(&full()).unwrap();
        assert_eq!(
            conf,
            Conf {
                private_key: Key::parse(PRIVATE),
                addresses: vec![cidr("10.0.0.2", 32), cidr("fd00::2", 128), cidr("10.0.1.2", 24)],
                dns: vec!["10.0.0.1".parse().unwrap()],
                search: vec!["corp.example.com".into()],
                mtu: Some(1420),
                listen_port: Some(51820),
                peers: vec![
                    Peer {
                        public_key: Key::parse(PUBLIC).unwrap(),
                        preshared_key: Preshared::Given(Key::parse(PRESHARED).unwrap()),
                        allowed_ips: vec![cidr("0.0.0.0", 0), cidr("::", 0)],
                        endpoint: Some("vpn.example.com:51820".into()),
                        keepalive: Some(25),
                    },
                    Peer {
                        public_key: Key::parse(PUBLIC_2).unwrap(),
                        preshared_key: Preshared::Absent,
                        allowed_ips: vec![cidr("192.168.5.1", 32)],
                        endpoint: Some("[2001:db8::1]:443".into()),
                        keepalive: None,
                    },
                ],
            }
        );
    }

    #[test]
    fn the_stored_copy_says_all_but_the_keys() {
        let mut conf = parse(&full()).unwrap();
        let text = render(&conf);
        for secret in [PRIVATE, PRESHARED, "PrivateKey", "office's"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        // Which peer had a preshared key is recorded, for the reader of the stored copy alone.
        assert_eq!(text.matches("PresharedKey = (keyring)").count(), 1, "{text}");
        conf.private_key = None;
        conf.peers[0].preshared_key = Preshared::InKeyring;
        assert_eq!(parse_stored(&text), Ok(conf.clone()));
        assert_eq!(render(&conf), text);
        let why = parse(&text).unwrap_err();
        assert!(why.contains("isn't a WireGuard key"), "{why}");
        // The mark is the only thing the two readers differ in.
        assert!(parse_stored(&text.replace("(keyring)", "keyring")).is_err());
    }

    fn minimal(interface: &str, peer: &str) -> String {
        format!(
            "[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.0.0.2/32\n{interface}\n\
             [Peer]\nPublicKey = {PUBLIC}\nAllowedIPs = 10.0.0.0/24\n{peer}\n"
        )
    }

    #[test]
    fn refuses_what_would_run_a_command_or_rewrite_the_file() {
        for name in ["PreUp", "PostUp", "PreDown", "postdown", "SaveConfig"] {
            for text in [
                minimal(&format!("{name} = /tmp/x.sh"), ""),
                minimal("", &format!("{name} = /tmp/x.sh")),
            ] {
                let why = parse(&text).unwrap_err();
                assert!(why.contains(name), "{name}: {why}");
                assert!(why.contains("isn't allowed"), "{why}");
            }
        }
    }

    #[test]
    fn refuses_what_it_doesnt_know_or_cant_be_sure_of() {
        let interface = [
            "Table = off",
            "FwMark = 51820",
            "Jc = 4",
            "PublicKey = x",
            "MTU = 100",
            "MTU = 70000",
            "MTU = 1420\nMTU = 1420",
            "ListenPort = 0",
            "Address = 10.0.0.300/32",
            "Address = 10.0.0.1/33",
            "Address = ",
            "DNS = bad domain",
            "DNS = a.com\u{0}",
            "DNS = -x.com",
            "[Interface]",
            "[Gateway]",
            "nonsense",
        ];
        let peer = [
            "Endpoint = vpn.example.com",
            "Endpoint = vpn.example.com:0",
            "Endpoint = 2001:db8::1:443",
            "Endpoint = [vpn.example.com]:443",
            "Endpoint = a b:1",
            "Endpoint = a:1\nEndpoint = b:1",
            "PersistentKeepalive = 70000",
            "PresharedKey = short",
            "AllowedIPs = everywhere",
            "Address = 10.0.0.3",
        ];
        for text in interface
            .iter()
            .map(|line| minimal(line, ""))
            .chain(peer.iter().map(|line| minimal("", line)))
        {
            assert!(parse(&text).is_err(), "{text}");
        }
    }

    #[test]
    fn an_ipv4_address_is_no_wider_than_a_slash_8() {
        for wide in ["172.16.0.2/1", "10.0.0.2/7", "10.0.0.2/0", "10.9.9.9/32, 172.16.0.2/1"] {
            let why = parse(&minimal(&format!("Address = {wide}"), "")).unwrap_err();
            assert!(why.contains("/8") && !why.contains("172.16"), "{wide}: {why}");
            assert!(parse_stored(&format!("[Interface]\nAddress = {wide}\n")).is_err());
        }
        // IPv6 has no such limit, and AllowedIPs may be anything.
        assert!(parse(&minimal("Address = 10.0.0.3/8, fd00::2/7", "AllowedIPs = 0.0.0.0/0")).is_ok());
    }

    #[test]
    fn refuses_a_profile_with_parts_missing() {
        let peer = format!("[Peer]\nPublicKey = {PUBLIC}\nAllowedIPs = 10.0.0.0/24\n");
        let interface = "[Interface]\nAddress = 10.0.0.2/32\n";
        for text in [
            String::new(),
            peer.clone(),
            interface.to_owned(),
            format!("Address = 10.0.0.2/32\n{peer}"),
            format!("[Interface]\n{peer}"),
            format!("{interface}[Peer]\nAllowedIPs = 10.0.0.0/24\n"),
            format!("{interface}[Peer]\nPublicKey = {PUBLIC}\n"),
            format!("{interface}{peer}{peer}"),
        ] {
            assert!(parse(&text).is_err(), "{text}");
        }
        assert!(parse(&format!("{interface}{peer}")).is_ok());
    }

    #[test]
    fn a_refusal_never_repeats_a_key() {
        let body = PRIVATE.trim_end_matches('=');
        let letters = "A".repeat(43) + "=";
        for line in [
            format!("PrivateKe {PRIVATE}"),
            PRIVATE.to_owned(),
            letters.clone(),
            format!("PrivateKey {PRIVATE}"),
            format!("PrivateKey = {body}"),
            format!("MTU = {PRIVATE}"),
            format!("Endpoint = {PRIVATE}"),
            format!("Address = {PRIVATE}"),
            format!("DNS = {PRIVATE}"),
        ] {
            let why = parse(&format!("[Interface]\n{line}\n")).unwrap_err();
            assert!(why.contains("line 2"), "{why}");
            for secret in [body, &letters[..43]] {
                assert!(!why.contains(secret), "{line}: {why}");
            }
        }
        assert!(!format!("{:?}", parse(&full()).unwrap()).contains(body));
    }
}
