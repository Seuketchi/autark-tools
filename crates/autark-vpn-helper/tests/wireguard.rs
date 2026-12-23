//! WireGuard tunnels, with a fake networkctl (tests/fake_networkctl.sh) and a run folder, a /sys/class/net and a
//! /proc/net of the test's own: what's written for networkd, when a tunnel counts as connected, and that nothing is
//! left behind. No real interface, route or packet.

use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autark_vpn_helper::manager::{Config, Event, Manager, State};
use autark_vpn_helper::wg_net::{self, Host};
use autark_vpn_helper::wg_profile::{self, Conf};

const PRIVATE: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
const PUBLIC: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
const PUBLIC_2: &str = "TrMvSoP4jYQlY6RIzBgbssQqY3vxI2Pi+y71lOWWXX0=";
const PRESHARED: &str = "FpCyhws9cxwWoV4xELtfJvjJN+zQVRPISllRWgeopVE=";

/// All traffic, through one peer known by name, with every setting a profile can have, and a second one.
fn full() -> String {
    format!(
        "[Interface]\nAddress = 10.0.0.2/32, fd00::2/128\nDNS = 10.0.0.1, corp.example.com\nMTU = 1380\n\
         ListenPort = 51000\n[Peer]\nPublicKey = {PUBLIC}\nAllowedIPs = 0.0.0.0/0, ::/0\n\
         Endpoint = vpn.example.com:51820\nPersistentKeepalive = 25\n\
         [Peer]\nPublicKey = {PUBLIC_2}\nAllowedIPs = 10.9.0.0/16\n"
    )
}

/// One network through the tunnel.
fn split() -> String {
    format!(
        "[Interface]\nAddress = 10.0.0.2/32\n[Peer]\nPublicKey = {PUBLIC}\nAllowedIPs = 10.1.0.0/16\n\
         Endpoint = 192.0.2.7:51820\n"
    )
}

fn resolve(endpoint: &str) -> Result<SocketAddr, String> {
    match endpoint {
        "vpn.example.com:51820" => Ok("198.51.100.7:51820".parse().unwrap()),
        "nowhere.example.com:51820" => Err("nowhere.example.com isn't known".to_owned()),
        other => other.parse().map_err(|_| format!("{other}?")),
    }
}

fn trusted(path: &Path) -> Result<PathBuf, String> {
    Ok(path.to_owned())
}

/// A computer of the test's own: a home, networkd's folder, the links, and who is connected to it.
struct Fake {
    root: tempfile::TempDir,
    uid: u32,
    probed: Arc<Mutex<Vec<(String, SocketAddr)>>>,
}

impl Fake {
    fn new() -> Fake {
        let root = tempfile::tempdir().unwrap();
        for folder in ["home", "units", "net", "proc", "run"] {
            std::fs::create_dir(root.path().join(folder)).unwrap();
        }
        // A link, not a copy: a program being written by one test can't be run by another.
        symlink(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_networkctl.sh"),
            root.path().join("networkctl"),
        )
        .unwrap();
        std::fs::write(root.path().join("proc/tcp"), "  sl  local_address rem_address   st\n").unwrap();
        let uid = std::fs::metadata(root.path()).unwrap().uid();
        Fake {
            root,
            uid,
            probed: Arc::default(),
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }

    fn home(&self) -> PathBuf {
        self.at("home")
    }

    fn set(&self, flag: &str) {
        std::fs::write(self.at(flag), "").unwrap();
    }

    fn profile(&self, name: &str, text: &str) {
        let folder = self.at("home/.config/wireguard").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{name}.conf")), text).unwrap();
    }

    /// SSH from another machine.
    fn remote(&self) {
        let ssh = "  sl  local_address rem_address   st\n   0: 0B01A8C0:0016 0C01A8C0:C350 01\n";
        std::fs::write(self.at("proc/tcp"), ssh).unwrap();
    }

    fn host(&self) -> Host {
        let probed = self.probed.clone();
        Host {
            networkctl: self.at("networkctl"),
            trust: trusted,
            units: self.at("units"),
            group: Some(std::fs::metadata(self.root.path()).unwrap().gid()),
            sys_net: self.at("net"),
            proc_net: self.at("proc"),
            resolve,
            probe: Arc::new(move |link, address| probed.lock().unwrap().push((link.to_owned(), address))),
            trial: Duration::from_millis(600),
            appear: Duration::from_millis(600),
        }
    }

    fn manager(&self) -> (Arc<Manager>, Receiver<Event>) {
        self.manager_on(self.host())
    }

    fn manager_on(&self, host: Host) -> (Arc<Manager>, Receiver<Event>) {
        let (send, events) = channel();
        let send = Mutex::new(send);
        let config = Config {
            openvpn: self.at("no-openvpn"),
            run_dir: self.at("run"),
            dns_updown: PathBuf::from("/bin/sh"),
            trust_openvpn: trusted,
            wireguard: host,
        };
        let manager = Manager::new(config, move |event| {
            let _ = send.lock().unwrap().send(event);
        });
        (manager, events)
    }

    /// The peer answers on `link`.
    fn answer_on(&self, link: &str) {
        std::fs::write(self.at("net").join(link).join("statistics/rx_bytes"), "92\n").unwrap();
    }

    /// The names of what's in `folder`.
    fn names(&self, folder: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.at(folder))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn asked(&self) -> String {
        std::fs::read_to_string(self.at("log")).unwrap_or_default()
    }

    fn nothing_left(&self) {
        assert_eq!(self.names("units"), Vec::<String>::new(), "files left");
        assert_eq!(self.names("net"), Vec::<String>::new(), "links left");
    }
}

fn wait_for(events: &Receiver<Event>, what: &str, matches: impl Fn(&Event) -> bool) -> Event {
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no {what} came"));
        if matches(&event) {
            return event;
        }
    }
}

fn state_is(state: State) -> impl Fn(&Event) -> bool {
    move |event| matches!(event, Event::State { state: s, .. } if *s == state)
}

/// Why it ended.
fn ended(events: &Receiver<Event>) -> String {
    match wait_for(events, "disconnected", state_is(State::Disconnected)) {
        Event::State { detail, .. } => detail,
        _ => unreachable!(),
    }
}

/// The next question, and its kind and fields.
fn question(events: &Receiver<Event>) -> (String, Vec<String>) {
    match wait_for(events, "a question", |e| matches!(e, Event::NeedsInput { .. })) {
        Event::NeedsInput { request, .. } => (request.kind, request.fields),
        _ => unreachable!(),
    }
}

fn keys(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| v.to_string()).collect()
}

fn parsed(text: &str) -> Conf {
    wg_profile::parse(text).unwrap()
}

#[test]
fn the_units_say_every_setting() {
    let mut text = full();
    text = text.replace("vpn.example.com", "198.51.100.7").replace(
        &format!("PublicKey = {PUBLIC_2}\n"),
        &format!("PublicKey = {PUBLIC_2}\nPresharedKey = {PRESHARED}\n"),
    );
    let conf = parsed(&text);
    let netdev = wg_net::netdev("vpn-work", &conf, Path::new("/run/systemd/network"), 51821);
    assert_eq!(
        netdev,
        format!(
            "# Written by autark-vpn-helper, and removed with the tunnel.\n\
             [NetDev]\nName=vpn-work\nKind=wireguard\nMTUBytes=1380\n\n\
             [WireGuard]\nPrivateKeyFile=/run/systemd/network/05-autark-wg-vpn-work.key\n\
             ListenPort=51000\nFirewallMark=51820\nRouteTable=51821\n\n\
             [WireGuardPeer]\nPublicKey={PUBLIC}\nAllowedIPs=0.0.0.0/0,::/0\n\
             Endpoint=198.51.100.7:51820\nPersistentKeepalive=25\n\n\
             [WireGuardPeer]\nPublicKey={PUBLIC_2}\n\
             PresharedKeyFile=/run/systemd/network/05-autark-wg-vpn-work.psk1\nAllowedIPs=10.9.0.0/16\n"
        )
    );
    assert!(!netdev.contains(PRIVATE) && !netdev.contains(PRESHARED));
    assert_eq!(
        wg_net::network("vpn-work", &conf, 51821),
        "# Written by autark-vpn-helper, and removed with the tunnel.\n\
         [Match]\nName=vpn-work\n\n\
         [Link]\nRequiredForOnline=no\n\n\
         [Network]\nDNS=10.0.0.1\nDomains=corp.example.com ~.\n\
         DNSDefaultRoute=yes\nLinkLocalAddressing=no\nIPv6AcceptRA=no\nKeepConfiguration=yes\n\n\
         [Address]\nAddress=10.0.0.2/32\nAddPrefixRoute=no\n\n\
         [Address]\nAddress=fd00::2/128\nAddPrefixRoute=no\n\n\
         [RoutingPolicyRule]\nFamily=both\nTable=main\nSuppressPrefixLength=0\nPriority=5280\n\n\
         [RoutingPolicyRule]\nFamily=both\nFirewallMark=51820\nInvertRule=yes\nTable=51821\nPriority=5290\n"
    );
    // No DNS in the profile, none set: the system's stays.
    let network = wg_net::network("vpn-lab", &parsed(&split()), 51820);
    assert!(!network.contains("DNS") && !network.contains("Domains"), "{network}");
    assert!(network.contains("Priority=5280") && network.contains("Table=51820"));
    let netdev = wg_net::netdev("vpn-lab", &parsed(&split()), Path::new("/x"), 51820);
    for absent in ["MTUBytes", "ListenPort", "Preshared", "PersistentKeepalive"] {
        assert!(!netdev.contains(absent), "{absent}: {netdev}");
    }
}

#[test]
fn an_address_puts_no_route_of_its_own_in_the_main_table() {
    // A /24 like the LAN's would otherwise take the LAN, and tailscaled's packets, into the tunnel.
    let wide = split().replace("10.0.0.2/32", "192.168.1.50/24");
    let expected = |address: &str| {
        format!(
            "# Written by autark-vpn-helper, and removed with the tunnel.\n\
             [Match]\nName=vpn-work\n\n\
             [Link]\nRequiredForOnline=no\n\n\
             [Network]\nLinkLocalAddressing=no\nIPv6AcceptRA=no\nKeepConfiguration=yes\n\n\
             [Address]\nAddress={address}\nAddPrefixRoute=no\n\n\
             [RoutingPolicyRule]\nFamily=both\nTable=main\nSuppressPrefixLength=0\nPriority=5280\n\n\
             [RoutingPolicyRule]\nFamily=both\nFirewallMark=51820\nInvertRule=yes\nTable=51820\nPriority=5290\n"
        )
    };
    let mut conf = parsed(&wide);
    assert_eq!(wg_net::network("vpn-work", &conf, 51820), expected("192.168.1.50/24"));
    // Half of everything: the parser refuses it, and the unit would add no route for it either.
    conf.addresses[0].ip = "172.16.0.2".parse().unwrap();
    conf.addresses[0].prefix = 1;
    assert_eq!(wg_net::network("vpn-work", &conf, 51820), expected("172.16.0.2/1"));
    let fake = Fake::new();
    fake.profile("work", &split().replace("10.0.0.2/32", "172.16.0.2/1"));
    let (manager, _events) = fake.manager();
    let said = manager.connect(fake.uid, &fake.home(), "work", ":1.1").unwrap_err();
    assert!(said.contains("/8"), "{said}");
    fake.nothing_left();
}

#[test]
fn all_traffic_is_told_from_a_few_networks() {
    let allowing = |allowed: &str| {
        wg_net::is_full(&parsed(&format!(
            "[Interface]\nAddress = 10.0.0.2\n[Peer]\nPublicKey = {PUBLIC}\nAllowedIPs = {allowed}\n"
        )))
    };
    for full in [
        "0.0.0.0/0",
        "::/0",
        "0.0.0.0/1, 128.0.0.0/1",
        // Everything but 10.0.0.0/8, as apps write "all but the private networks".
        "0.0.0.0/5, 8.0.0.0/7, 11.0.0.0/8, 12.0.0.0/6, 16.0.0.0/4, 32.0.0.0/3, 64.0.0.0/2, 128.0.0.0/1",
        "2000::/3",
    ] {
        assert!(allowing(full), "{full}");
    }
    for part in ["10.0.0.0/8", "10.1.0.0/16, 192.168.0.0/16, fd00::/8", "1.2.3.4"] {
        assert!(!allowing(part), "{part}");
    }
}

#[test]
fn a_remote_session_is_seen_in_proc_net() {
    let proc = tempfile::tempdir().unwrap();
    let head = "  sl  local_address rem_address   st\n";
    let write = |file: &str, lines: &[&str]| {
        std::fs::write(proc.path().join(file), format!("{head}{}\n", lines.join("\n"))).unwrap();
    };
    // Not knowing is not the same as nobody there.
    assert!(wg_net::remote(proc.path()), "no table");
    std::fs::create_dir(proc.path().join("tcp")).unwrap();
    assert!(wg_net::remote(proc.path()), "a table that can't be read");
    std::fs::remove_dir(proc.path().join("tcp")).unwrap();
    // Listening for SSH, a connection to a web server, and one going out from this machine's
    // tailnet address (100.101.102.103) to a peer: nobody. No IPv6, no table of it.
    for line in [
        "0: 00000000:0016 00000000:0000 0A",
        "0: 0B01A8C0:C350 08080808:01BB 01",
        "0: 67666564:C350 01004064:01BB 01",
    ] {
        write("tcp", &[line]);
        assert!(!wg_net::remote(proc.path()), "{line}");
    }
    std::fs::create_dir(proc.path().join("tcp6")).unwrap();
    assert!(wg_net::remote(proc.path()), "a table of IPv6 that can't be read");
    std::fs::remove_dir(proc.path().join("tcp6")).unwrap();
    // SSH from another machine, or through loopback as a proxy brings one in; anything to a port that listens on the
    // tailnet address, in either family.
    let tailnet6 = "5C117AFD0000E0A10000000001000000";
    let six = [
        format!("0: {tailnet6}:0D3D 00000000000000000000000000000000:0000 0A"),
        format!("1: {tailnet6}:0D3D 5C117AFD0000E0A10000000002000000:C350 01"),
    ];
    for (file, lines) in [
        ("tcp", &["0: 0B01A8C0:0016 0C01A8C0:C350 01"][..]),
        ("tcp", &["0: 0100007F:0016 0100007F:C350 01"][..]),
        ("tcp", &["0: 00000000:1F90 00000000:0000 0A", "1: 67666564:1F90 01004064:C350 01"][..]),
        ("tcp6", &["0: 0000000000000000FFFF000067666564:0016 0000000000000000FFFF000001004064:C350 01"][..]),
        ("tcp6", &[six[0].as_str(), six[1].as_str()][..]),
    ] {
        write("tcp", &[]);
        let _ = std::fs::remove_file(proc.path().join("tcp6"));
        write(file, lines);
        assert!(wg_net::remote(proc.path()), "{lines:?}");
    }
    // What listens in one table can own a connection in the other: `::` takes IPv4 too.
    write("tcp", &["0: 67666564:1F90 01004064:C350 01"]);
    write("tcp6", &["0: 00000000000000000000000000000000:1F90 00000000000000000000000000000000:0000 0A"]);
    assert!(wg_net::remote(proc.path()));
}

#[test]
fn connect_asks_for_the_keys_and_is_connected_once_the_peer_answers() {
    let fake = Fake::new();
    let text = split().replace("Endpoint", "PresharedKey = (keyring)\nEndpoint");
    fake.profile("work", &text);
    let (manager, events) = fake.manager();
    let home = fake.home();
    let listed = |state: &str| [("work".to_owned(), state.to_owned(), false)];
    assert_eq!(manager.list(fake.uid, &home), listed("disconnected"));

    manager.connect(fake.uid, &home, "work", ":1.42").unwrap();
    assert_eq!(question(&events), ("private-key".into(), keys(&["private-key", "preshared-key"])));
    wait_for(&events, "needs-input", state_is(State::NeedsInput));
    assert_eq!(manager.list(fake.uid, &home), listed("needs-input"));
    // Asked again, it asks again.
    manager.connect(fake.uid, &home, "work", ":1.43").unwrap();
    assert!(matches!(
        wait_for(&events, "a question", |e| matches!(e, Event::NeedsInput { .. })),
        Event::NeedsInput { listener, .. } if listener == ":1.43"
    ));
    fake.nothing_left();

    // Only its owner answers, and only with keys.
    assert!(manager.answer(fake.uid + 1, "work", &keys(&[PRIVATE, ""])).is_err());
    for wrong in [
        &[][..],
        &[PRIVATE],
        &["", ""],
        &[PRIVATE, ""],
        &[PRIVATE, "x"],
        &["x\n[Network]", PRESHARED],
        &[PRIVATE, PRESHARED, PRESHARED],
    ] {
        assert!(manager.answer(fake.uid, "work", &keys(wrong)).is_err(), "{wrong:?}");
    }
    fake.nothing_left();

    manager.answer(fake.uid, "work", &keys(&[PRIVATE, PRESHARED])).unwrap();
    wait_for(&events, "connecting", state_is(State::Connecting));
    assert_eq!(
        fake.names("units"),
        ["key", "netdev", "network", "psk0", "up"].map(|end| format!("05-autark-wg-vpn-work.{end}"))
    );
    let mode = |end: &str| {
        let path = fake.at("units").join(format!("05-autark-wg-vpn-work.{end}"));
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    };
    assert_eq!((mode("key"), mode("psk0")), (0o640, 0o640));
    assert_eq!((mode("netdev"), mode("network")), (0o644, 0o644));
    let unit = |end: &str| {
        std::fs::read_to_string(fake.at("units").join(format!("05-autark-wg-vpn-work.{end}"))).unwrap()
    };
    assert_eq!(unit("key"), format!("{PRIVATE}\n"));
    assert_eq!(unit("psk0"), format!("{PRESHARED}\n"));
    for end in ["netdev", "network"] {
        assert!(!unit(end).contains(PRIVATE) && !unit(end).contains(PRESHARED));
    }
    assert!(!fake.asked().contains(PRIVATE), "{}", fake.asked());

    // Up, but nothing heard from the peer: not connected. Something is sent for WireGuard to greet it with.
    let deadline = Instant::now() + Duration::from_secs(5);
    while fake.probed.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "nothing was sent");
        std::thread::sleep(Duration::from_millis(20));
    }
    let (link, to) = fake.probed.lock().unwrap()[0].clone();
    assert_eq!((link.as_str(), to.ip()), ("vpn-work", "10.1.0.1".parse::<IpAddr>().unwrap()));
    assert_eq!(manager.list(fake.uid, &home), listed("connecting"));
    fake.answer_on("vpn-work");
    wait_for(&events, "connected", state_is(State::Connected));
    assert_eq!(manager.list(fake.uid, &home), listed("connected"));
    assert!(!manager.idle());

    assert!(manager.disconnect(fake.uid + 1, "work").is_err());
    manager.disconnect(fake.uid, "work").unwrap();
    assert_eq!(ended(&events), "");
    assert!(manager.idle());
    fake.nothing_left();
    // The units go and networkd hears of it, which takes its rules away, before the link goes.
    assert_eq!(fake.asked(), "reload\nreload\ndelete vpn-work\n");
}

#[test]
fn what_cant_be_built_leaves_nothing() {
    let fake = Fake::new();
    fake.profile("work", &split());
    fake.profile("gone", &split().replace("192.0.2.7", "nowhere.example.com"));
    let (manager, events) = fake.manager();
    let home = fake.home();
    let fails = |name: &str| {
        manager.connect(fake.uid, &home, name, ":1.1").unwrap();
        let why = manager.answer(fake.uid, name, &keys(&[PRIVATE])).unwrap_err();
        assert_eq!(ended(&events), why);
        assert!(manager.idle());
        why
    };

    assert!(fails("gone").contains("nowhere.example.com isn't known"));
    assert_eq!(fake.asked(), "", "nothing was written");
    fake.nothing_left();

    fake.set("fail-reload");
    assert!(fails("work").contains("reload failed"));
    // Reload still fails as it's cleaned up, so the mark stays for a later cleanup, without the keys.
    assert_eq!(fake.names("units"), ["05-autark-wg-vpn-work.up"]);
    std::fs::remove_file(fake.at("fail-reload")).unwrap();
    manager.sweep();
    fake.nothing_left();

    // Someone else's interface of that name is left alone.
    std::fs::create_dir(fake.at("net/vpn-work")).unwrap();
    assert!(fails("work").contains("already an interface called vpn-work"));
    assert_eq!(fake.names("net"), ["vpn-work"]);
    assert_eq!(fake.names("units"), Vec::<String>::new());
}

#[test]
fn a_tunnel_still_goes_when_networkd_cant_be_told() {
    let fake = Fake::new();
    fake.profile("work", &split());
    fake.set("answers");
    let (manager, events) = fake.manager();
    let home = fake.home();
    let connect = || {
        manager.connect(fake.uid, &home, "work", ":1.1").unwrap();
        manager.answer(fake.uid, "work", &keys(&[PRIVATE])).unwrap();
        wait_for(&events, "connected", state_is(State::Connected));
    };
    connect();
    fake.set("fail-reload");
    manager.disconnect(fake.uid, "work").unwrap();
    assert!(ended(&events).contains("reload failed"));
    // The link, and with it the routes, is gone all the same: the network is as it was.
    assert_eq!(fake.names("net"), Vec::<String>::new());
    assert_eq!(fake.names("units"), ["05-autark-wg-vpn-work.up"]);
    // Connecting again clears the rest first.
    std::fs::remove_file(fake.at("fail-reload")).unwrap();
    connect();
    manager.disconnect(fake.uid, "work").unwrap();
    assert_eq!(ended(&events), "");
    fake.nothing_left();
}

#[test]
fn each_peer_is_greeted_in_both_families() {
    let conf = parsed(&full());
    let to: Vec<String> = wg_net::probes(&parsed(&full().replace("10.9.0.0/16", "10.9.0.7")))
        .iter()
        .map(SocketAddr::to_string)
        .collect();
    // The second peer has no endpoint: it can only greet us.
    assert_eq!(to, ["192.0.2.1:9", "[2001:db8::1]:9"]);
    let mut mine = conf;
    mine.peers[1].endpoint = Some("192.0.2.9:1".into());
    mine.peers[1].allowed_ips[0].prefix = 32;
    assert_eq!(wg_net::probes(&mine)[2].to_string(), "10.9.0.0:9");
}

#[test]
fn an_interface_that_doesnt_appear_or_goes_away_ends_the_tunnel() {
    let fake = Fake::new();
    fake.profile("work", &split());
    let (manager, events) = fake.manager();
    let home = fake.home();
    let connect = || {
        manager.connect(fake.uid, &home, "work", ":1.1").unwrap();
        manager.answer(fake.uid, "work", &keys(&[PRIVATE])).unwrap();
    };
    // Someone takes the link down under it.
    connect();
    std::fs::remove_dir_all(fake.at("net/vpn-work")).unwrap();
    // It may not have been seen yet, which reads as never made.
    assert!(ended(&events).contains("interface"));
    fake.nothing_left();

    // networkd takes the reload and makes nothing.
    std::fs::remove_file(fake.at("networkctl")).unwrap();
    symlink("/bin/true", fake.at("networkctl")).unwrap();
    connect();
    assert!(ended(&events).contains("interface"));
    fake.nothing_left();
}

#[test]
fn all_traffic_over_a_remote_session_is_undone_unless_kept() {
    let fake = Fake::new();
    fake.profile("work", &full());
    fake.set("answers");
    fake.remote();
    let (manager, events) = fake.manager();
    let home = fake.home();
    let connect = || {
        manager.connect(fake.uid, &home, "work", ":1.7").unwrap();
        question(&events);
        manager.answer(fake.uid, "work", &keys(&[PRIVATE])).unwrap();
        let warning = wait_for(&events, "the warning", |e| matches!(e, Event::NeedsInput { .. }));
        let Event::NeedsInput { listener, request, .. } = warning else {
            unreachable!()
        };
        assert_eq!((listener.as_str(), request.kind.as_str()), (":1.7", "keep"));
        assert!(request.fields.is_empty() && request.prompt.contains("remotely"), "{request:?}");
    };

    connect();
    assert!(ended(&events).contains("wasn't kept"));
    fake.nothing_left();

    connect();
    wait_for(&events, "connected", state_is(State::Connected));
    // Asked again, the question goes again.
    manager.connect(fake.uid, &home, "work", ":1.8").unwrap();
    assert_eq!(question(&events).0, "keep");
    manager.answer(fake.uid, "work", &[]).unwrap();
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(manager.list(fake.uid, &home)[0].1, "connected");
    // Kept already: nothing more is asked for.
    assert!(manager.answer(fake.uid, "work", &[]).is_err());
    manager.disconnect(fake.uid, "work").unwrap();
    assert_eq!(ended(&events), "");
    fake.nothing_left();
}

#[test]
fn only_all_traffic_and_only_remotely_is_on_trial() {
    for (text, remote) in [(split(), true), (full(), false)] {
        let fake = Fake::new();
        fake.profile("work", &text);
        fake.set("answers");
        if remote {
            fake.remote();
        }
        let (manager, events) = fake.manager();
        manager.connect(fake.uid, &fake.home(), "work", ":1.1").unwrap();
        assert_eq!(question(&events).1, ["private-key"]);
        manager.answer(fake.uid, "work", &keys(&[PRIVATE])).unwrap();
        wait_for(&events, "connected", state_is(State::Connected));
        std::thread::sleep(Duration::from_millis(900));
        assert!(events.try_iter().next().is_none(), "remote {remote}");
        manager.disconnect(fake.uid, "work").unwrap();
        ended(&events);
    }
}

#[test]
fn a_tunnel_that_takes_every_lookup_over_a_remote_session_is_on_trial_too() {
    let fake = Fake::new();
    fake.profile("work", &split().replace("[Peer]", "DNS = 10.1.0.1\n[Peer]"));
    fake.set("answers");
    fake.remote();
    let (manager, events) = fake.manager();
    manager.connect(fake.uid, &fake.home(), "work", ":1.1").unwrap();
    question(&events);
    manager.answer(fake.uid, "work", &keys(&[PRIVATE])).unwrap();
    let warning = wait_for(&events, "the warning", |e| matches!(e, Event::NeedsInput { .. }));
    let Event::NeedsInput { request, .. } = warning else {
        unreachable!()
    };
    assert_eq!(request.kind, "keep");
    assert!(request.prompt.contains("name") && !request.prompt.contains("All traffic"), "{request:?}");
    assert!(ended(&events).contains("wasn't kept"));
    fake.nothing_left();
}

/// Set once the lookup of the slow server has begun, and to let it end: a pair for each test that uses one.
static LOOKING: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];
static FOUND: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];

fn slow<const TEST: usize>(endpoint: &str) -> Result<SocketAddr, String> {
    if endpoint == "192.0.2.99:51820" {
        LOOKING[TEST].store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !FOUND[TEST].load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    resolve(endpoint)
}

fn until(flag: &AtomicBool) {
    while !flag.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_tunnel_stopped_during_its_lookup_is_never_built() {
    let fake = Fake::new();
    fake.profile("far", &split().replace("192.0.2.7", "192.0.2.99"));
    let (manager, events) = fake.manager_on(Host { resolve: slow::<1>, ..fake.host() });
    manager.connect(fake.uid, &fake.home(), "far", ":1.1").unwrap();
    let (answering, uid) = (manager.clone(), fake.uid);
    let answer = std::thread::spawn(move || answering.answer(uid, "far", &keys(&[PRIVATE])));
    until(&LOOKING[1]);
    manager.disconnect(fake.uid, "far").unwrap();
    FOUND[1].store(true, Ordering::SeqCst);
    assert_eq!(answer.join().unwrap(), Ok(()));
    assert_eq!(ended(&events), "");
    assert!(manager.idle() && fake.asked().is_empty(), "{}", fake.asked());
    fake.nothing_left();
}

#[test]
fn a_tunnel_stopped_during_a_lookup_that_fails_says_nothing() {
    let fake = Fake::new();
    fake.profile("far", &split().replace("192.0.2.7", "192.0.2.99"));
    let fails = |endpoint: &str| slow::<2>(endpoint).and_then(|_| Err("no such name".to_owned()));
    let (manager, events) = fake.manager_on(Host { resolve: fails, ..fake.host() });
    manager.connect(fake.uid, &fake.home(), "far", ":1.1").unwrap();
    let (answering, uid) = (manager.clone(), fake.uid);
    let answer = std::thread::spawn(move || answering.answer(uid, "far", &keys(&[PRIVATE])));
    until(&LOOKING[2]);
    manager.disconnect(fake.uid, "far").unwrap();
    FOUND[2].store(true, Ordering::SeqCst);
    assert_eq!(answer.join().unwrap(), Ok(()));
    assert_eq!(ended(&events), "");
    fake.nothing_left();
}

#[test]
fn a_slow_lookup_holds_up_no_other_tunnel() {
    let fake = Fake::new();
    fake.profile("far", &split().replace("192.0.2.7", "192.0.2.99"));
    fake.profile("work", &split());
    fake.set("answers");
    let (manager, events) = fake.manager_on(Host { resolve: slow::<0>, ..fake.host() });
    let answer = |name: &'static str| {
        manager.connect(fake.uid, &fake.home(), name, ":1.1").unwrap();
        let (manager, uid) = (manager.clone(), fake.uid);
        std::thread::spawn(move || manager.answer(uid, name, &keys(&[PRIVATE])).unwrap())
    };
    let far = answer("far");
    until(&LOOKING[0]);
    let started = Instant::now();
    answer("work").join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(5), "it waited for the other's lookup");
    FOUND[0].store(true, Ordering::SeqCst);
    far.join().unwrap();
    for name in ["far", "work"] {
        manager.disconnect(fake.uid, name).unwrap();
        ended(&events);
    }
    fake.nothing_left();
}

#[test]
fn a_trial_takes_the_link_down_whatever_else_fails() {
    for broken in ["network", "up"] {
        let fake = Fake::new();
        fake.profile("work", &full());
        fake.set("answers");
        fake.remote();
        let (manager, events) = fake.manager();
        manager.connect(fake.uid, &fake.home(), "work", ":1.1").unwrap();
        manager.answer(fake.uid, "work", &keys(&[PRIVATE])).unwrap();
        wait_for(&events, "connected", state_is(State::Connected));
        let file = fake.at("units").join(format!("05-autark-wg-vpn-work.{broken}"));
        std::fs::remove_file(&file).unwrap();
        if broken == "network" {
            // A folder in its place, which can't be removed as a file.
            std::fs::create_dir_all(file.join("in-the-way")).unwrap();
        }
        let why = ended(&events);
        assert_eq!(fake.names("net"), Vec::<String>::new(), "{broken}: {why}");
        if broken == "network" {
            assert!(why.contains("couldn't be removed"), "{why}");
            assert_eq!(fake.names("units"), ["05-autark-wg-vpn-work.network", "05-autark-wg-vpn-work.up"]);
        } else {
            fake.nothing_left();
        }
    }
}

#[test]
fn a_helper_that_starts_again_clears_what_the_last_one_left() {
    let fake = Fake::new();
    fake.profile("work", &split());
    fake.profile("lab", &split());
    let (manager, events) = fake.manager();
    for name in ["work", "lab"] {
        manager.connect(fake.uid, &fake.home(), name, ":1.1").unwrap();
        manager.answer(fake.uid, name, &keys(&[PRIVATE])).unwrap();
    }
    // Two tunnels, two tables.
    let table = |name: &str| {
        let path = fake.at("units").join(format!("05-autark-wg-vpn-{name}.netdev"));
        std::fs::read_to_string(path).unwrap().lines().find(|l| l.starts_with("RouteTable=")).unwrap().to_owned()
    };
    assert_ne!(table("work"), table("lab"));
    // Its own live tunnels aren't swept.
    manager.sweep();
    assert_eq!(fake.names("net"), ["vpn-lab", "vpn-work"]);
    // What a helper that died left is what another finds.
    std::fs::write(fake.at("units/90-someone-elses.network"), "").unwrap();
    let (next, _) = fake.manager();
    next.sweep();
    assert_eq!(fake.names("units"), ["90-someone-elses.network"]);
    assert_eq!(fake.names("net"), Vec::<String>::new());
    drop(events);
}

#[test]
fn a_tunnel_nobody_answered_for_is_dropped_by_disconnect() {
    let fake = Fake::new();
    fake.profile("work", &split());
    let (manager, events) = fake.manager();
    manager.connect(fake.uid, &fake.home(), "work", ":1.1").unwrap();
    manager.disconnect(fake.uid, "work").unwrap();
    assert_eq!(ended(&events), "");
    assert!(manager.idle() && fake.asked().is_empty());
    assert!(manager.answer(fake.uid, "work", &keys(&[PRIVATE])).is_err());
}

#[test]
fn a_profile_that_holds_a_key_or_cant_be_read_isnt_connected() {
    let fake = Fake::new();
    fake.profile("keyed", &split().replace("Address", &format!("PrivateKey = {PRIVATE}\nAddress")));
    fake.profile("hooked", &split().replace("Address", "PostUp = /tmp/x\nAddress"));
    fake.profile("shared", &split().replace("Endpoint", &format!("PresharedKey = {PRESHARED}\nEndpoint")));
    let (manager, _events) = fake.manager();
    let home = fake.home();
    for (name, why) in [
        ("keyed", "import it"),
        ("shared", "import it"),
        ("hooked", "PostUp"),
        ("nothere", "isn't there"),
    ] {
        let said = manager.connect(fake.uid, &home, name, ":1.1").unwrap_err();
        assert!(said.contains(why), "{name}: {said}");
        assert!(!said.contains(PRIVATE));
    }
    assert!(manager.idle());
}
