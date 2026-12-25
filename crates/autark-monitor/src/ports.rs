//! The Ports tab: what listens on this machine. TCP sockets in the listen state and UDP sockets that are bound, read from
//! `/proc/net/{tcp,tcp6,udp,udp6}`, each matched to the process that holds it through the `socket:[inode]` links in
//! `/proc/<pid>/fd` (only the user's own processes can be read, so a port of another user's has no app). Stop sends the
//! process SIGTERM, which it can answer; nothing here kills. It is off for a service, as the desktop's own parts are.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

use autark_common::stats::{is_desktop_part, is_desktop_program, is_launched_app};

use crate::force_quit::{Failure, Signal, System, cgroup_of};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    pub fn label(self) -> &'static str {
        match self {
            Proto::Tcp => "TCP",
            Proto::Udp => "UDP",
        }
    }
}

/// One socket as `/proc/net` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Socket {
    pub proto: Proto,
    pub address: String,
    pub port: u16,
    pub inode: u64,
}

/// One row of the tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub proto: Proto,
    pub address: String,
    pub port: u16,
    pub pid: Option<u32>,
}

/// Where `/proc` is. `AUTARK_PROC_ROOT` points it at a made-up tree (a leading `~/` is the home folder), which is how the look
/// harness shows ports that are the same on every run and never one of the real machine's.
pub fn proc_root() -> PathBuf {
    root_from(
        std::env::var_os("AUTARK_PROC_ROOT").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

pub(crate) fn root_from(
    named: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> PathBuf {
    let Some(named) = named.filter(|named| !named.is_empty()) else {
        return PathBuf::from("/proc");
    };
    match (Path::new(named).strip_prefix("~"), home) {
        (Ok(rest), Some(home)) => Path::new(home).join(rest),
        _ => PathBuf::from(named),
    }
}

/// The text of an address from `/proc/net`: IPv4 is one little-endian word, IPv6 four of them. A wildcard reads `*`.
fn address(hex: &str) -> Option<String> {
    let word = |text: &str| u32::from_str_radix(text, 16).ok().map(u32::swap_bytes);
    match hex.len() {
        8 => {
            let ip = Ipv4Addr::from(word(hex)?);
            Some(if ip.is_unspecified() {
                "*".to_owned()
            } else {
                ip.to_string()
            })
        }
        32 => {
            let mut octets = [0u8; 16];
            for (index, chunk) in octets.chunks_mut(4).enumerate() {
                chunk.copy_from_slice(&word(&hex[index * 8..index * 8 + 8])?.to_be_bytes());
            }
            let ip = Ipv6Addr::from(octets);
            Some(if ip.is_unspecified() {
                "*".to_owned()
            } else if let Some(v4) = ip.to_ipv4_mapped() {
                v4.to_string()
            } else {
                ip.to_string()
            })
        }
        _ => None,
    }
}

/// The sockets one `/proc/net` file lists that someone is waiting on: TCP in the listen state (0A), UDP bound and not
/// connected (07) with a port. A line that doesn't read is left out.
pub fn parse_net(proto: Proto, text: &str) -> Vec<Socket> {
    let waiting = match proto {
        Proto::Tcp => "0A",
        Proto::Udp => "07",
    };
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.get(3) != Some(&waiting) {
                return None;
            }
            let (host, port) = fields.get(1)?.rsplit_once(':')?;
            let port = u16::from_str_radix(port, 16)
                .ok()
                .filter(|port| *port != 0)?;
            Some(Socket {
                proto,
                address: address(host)?,
                port,
                inode: fields.get(9)?.parse().ok().filter(|inode| *inode != 0)?,
            })
        })
        .collect()
}

/// Which process holds each socket, from the `socket:[inode]` links in every readable `<root>/<pid>/fd`.
pub fn owners(root: &Path) -> HashMap<u64, u32> {
    let mut owners = HashMap::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return owners;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let mut held = HashSet::new();
        inodes(&entry.path(), &mut held);
        for inode in held {
            owners.entry(inode).or_insert(pid);
        }
    }
    owners
}

/// The sockets a process holds, by inode, from the `socket:[inode]` links in `<process>/fd`.
fn inodes(process: &Path, held: &mut HashSet<u64>) {
    let Ok(fds) = std::fs::read_dir(process.join("fd")) else {
        return;
    };
    for fd in fds.flatten() {
        if let Ok(target) = std::fs::read_link(fd.path())
            && let Some(inode) = target
                .to_str()
                .and_then(|t| t.strip_prefix("socket:["))
                .and_then(|t| t.strip_suffix(']'))
                .and_then(|t| t.parse::<u64>().ok())
        {
            held.insert(inode);
        }
    }
}

/// The rows: sockets joined to their holders, by port, one row for a port a process holds on both IPv4 and IPv6.
pub fn entries(sockets: Vec<Socket>, owners: &HashMap<u64, u32>) -> Vec<Entry> {
    let mut entries: Vec<Entry> = sockets
        .into_iter()
        .map(|socket| Entry {
            proto: socket.proto,
            address: socket.address,
            port: socket.port,
            pid: owners.get(&socket.inode).copied(),
        })
        .collect();
    entries.sort_by(|a, b| {
        (a.port, a.proto, &a.address, a.pid).cmp(&(b.port, b.proto, &b.address, b.pid))
    });
    entries.dedup();
    entries
}

/// Everything listening, read now.
pub fn list(root: &Path) -> Vec<Entry> {
    entries(sockets(root), &owners(root))
}

/// The sockets all four `/proc/net` files list.
fn sockets(root: &Path) -> Vec<Socket> {
    let mut sockets = Vec::new();
    for (file, proto) in [
        ("tcp", Proto::Tcp),
        ("tcp6", Proto::Tcp),
        ("udp", Proto::Udp),
        ("udp6", Proto::Udp),
    ] {
        if let Ok(text) = std::fs::read_to_string(root.join("net").join(file)) {
            sockets.extend(parse_net(proto, &text));
        }
    }
    sockets
}

/// What [`stop`] says to a process it leaves alone.
const NOT_STOPPED: &str = "not a process to stop";
const OWN_PART: &str = "Part of Autark, so it can't be stopped here";
const SERVICE: &str = "A background service, so it can't be stopped here";
const UNKNOWN: &str = "Held by the system or another user";

/// Why the process is left alone, if it is, in words for its Stop. What can be stopped is a launched app, or what is in
/// another scope (a login session, a command run by hand, a container), which someone started. A service, the user's
/// service manager and a part of the desktop are left, and so is one with no holder or no cgroup to tell what it is.
pub fn kept(root: &Path, pid: Option<u32>) -> Option<&'static str> {
    let Some(pid) = pid else {
        return Some(UNKNOWN);
    };
    if pid <= 1 || pid == std::process::id() {
        return Some(NOT_STOPPED);
    }
    let Some(cgroup) = cgroup_of(root, pid) else {
        return Some(UNKNOWN);
    };
    if is_desktop_part(&cgroup) {
        return Some(OWN_PART);
    }
    let mut units = cgroup
        .split('/')
        .filter(|part| !part.is_empty() && !part.ends_with(".slice"));
    let mut unit = units.next().unwrap_or_default();
    // The user's manager is itself a service, and the user's units are below it.
    if unit.starts_with("user@") {
        unit = units.next().unwrap_or(unit);
    }
    // The login session's scope holds the desktop's own programs beside what was started by hand.
    if unit.starts_with("session-") && unit.ends_with(".scope") {
        let name = std::fs::read_to_string(root.join(pid.to_string()).join("comm"));
        if is_desktop_program(name.unwrap_or_default().trim_end()) {
            return Some(OWN_PART);
        }
    }
    // `init.scope` is that manager: it holds the sockets it starts services from, and ending it ends the session.
    if is_launched_app(&cgroup) || unit.ends_with(".scope") && unit != "init.scope" {
        return None;
    }
    Some(if unit.starts_with("autark-") {
        OWN_PART
    } else if unit.ends_with(".service") || unit == "init.scope" {
        SERVICE
    } else {
        UNKNOWN
    })
}

/// Asks the process to end (SIGTERM), never the init process, this app nor one that is [`kept`].
pub fn stop(pid: u32) -> Result<(), String> {
    stop_in(&proc_root(), pid)
}

fn stop_in(root: &Path, pid: u32) -> Result<(), String> {
    if kept(root, Some(pid)).is_some() {
        return Err(NOT_STOPPED.to_owned());
    }
    let status = std::process::Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .map_err(|err| err.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("kill exited with {status}"))
    }
}

/// Stops what holds `entry`, if it still does: the row's pid may be seconds old, so the port is read again first.
// The Ports page's Stop calls it.
#[allow(dead_code)]
pub(crate) fn stop_entry(entry: &Entry) -> Result<(), Failure> {
    stop_entry_in(&System::real(), entry)
}

fn stop_entry_in(system: &System, entry: &Entry) -> Result<(), Failure> {
    let Some(pid) = entry.pid else {
        return Err(Failure::Failed(UNKNOWN.to_owned()));
    };
    if !holds(&system.proc, pid, entry) {
        return Err(Failure::Gone);
    }
    if let Some(why) = kept(&system.proc, Some(pid)) {
        return Err(Failure::Failed(why.to_owned()));
    }
    system.signal(Signal::Term, pid).map_err(Failure::Failed)
}

/// Whether `pid` holds the socket of this row now.
fn holds(root: &Path, pid: u32, entry: &Entry) -> bool {
    let mut held = HashSet::new();
    inodes(&root.join(pid.to_string()), &mut held);
    sockets(root).into_iter().any(|socket| {
        socket.proto == entry.proto
            && socket.port == entry.port
            && socket.address == entry.address
            && held.contains(&socket.inode)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::force_quit::made_up::{Machine, scope};
    use crate::force_quit::processes_in;

    /// A listener on 127.0.0.1:8080 (inode 11111) held by `pid` of a launched app, and the row the list made of it.
    fn listener(machine: &Machine, pid: u32) -> Entry {
        machine.cgroup(&scope("kiln"), &[pid]);
        let proc = machine.root.join("proc");
        std::fs::create_dir_all(proc.join("net")).unwrap();
        std::fs::write(proc.join("net/tcp"), TCP).unwrap();
        hold(machine, pid, 11111);
        list(&proc)
            .into_iter()
            .find(|entry| entry.port == 8080)
            .expect("the row")
    }

    fn hold(machine: &Machine, pid: u32, inode: u64) {
        let fds = machine.root.join("proc").join(pid.to_string()).join("fd");
        std::fs::create_dir_all(&fds).unwrap();
        std::os::unix::fs::symlink(format!("socket:[{inode}]"), fds.join("3")).unwrap();
    }

    #[test]
    fn stop_asks_the_process_that_still_holds_the_port() {
        let machine = Machine::new("port-held");
        let entry = listener(&machine, 9_001_101);
        assert_eq!(stop_entry_in(&machine.system(), &entry), Ok(()));
        assert_eq!(*machine.sent.borrow(), [(Signal::Term, 9_001_101)]);
    }

    /// Invariants 1 and 6.
    #[test]
    fn a_port_that_has_changed_hands_or_closed_stops_nothing() {
        let machine = Machine::new("port-moved");
        let entry = listener(&machine, 9_001_201);
        let fd = machine.root.join("proc/9001201/fd/3");
        std::fs::remove_file(&fd).unwrap();
        assert_eq!(stop_entry_in(&machine.system(), &entry), Err(Failure::Gone));
        // Another process has it now.
        hold(&machine, 9_001_202, 11111);
        assert_eq!(stop_entry_in(&machine.system(), &entry), Err(Failure::Gone));
        // The same process, but on another port.
        std::os::unix::fs::symlink("socket:[22222]", &fd).unwrap();
        assert_eq!(stop_entry_in(&machine.system(), &entry), Err(Failure::Gone));
        assert_eq!(*machine.sent.borrow(), []);
    }

    #[test]
    fn a_holder_that_is_a_part_of_the_desktop_now_is_left() {
        let machine = Machine::new("port-part");
        let entry = listener(&machine, 9_001_301);
        machine.process(
            9_001_301,
            "user.slice/user-1000.slice/user@1000.service/app.slice/autark-bar.service",
            1,
        );
        assert_eq!(
            stop_entry_in(&machine.system(), &entry),
            Err(Failure::Failed(OWN_PART.to_owned()))
        );
        assert_eq!(*machine.sent.borrow(), []);
    }

    const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11111 1 0000000000000000 100 0 0 10 0
   1: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 22222 1 0000000000000000 100 0 0 10 0
   2: 0100007F:D2F0 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 33333 1 0000000000000000 20 4 30 10 -1
   3: nonsense
";

    const TCP6: &str = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000000000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 44444 1 0000000000000000 100 0 0 10 0
   1: 00000000000000000000000001000000:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 55555 1 0000000000000000 100 0 0 10 0
   2: 0000000000000000FFFF00000100007F:0CEA 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 66666 1 0000000000000000 100 0 0 10 0
";

    const UDP: &str = "   sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops
  10: 00000000:14E9 00000000:0000 07 00000000:00000000 00:00000000 00000000  1000        0 77777 2 0000000000000000 0
  11: 0100007F:0035 00000000:0000 07 00000000:00000000 00:00000000 00000000   101        0 0 2 0000000000000000 0
  12: 0100007F:C350 0100007F:0035 01 00000000:00000000 00:00000000 00000000  1000        0 88888 2 0000000000000000 0
";

    fn sock(proto: Proto, address: &str, port: u16, inode: u64) -> Socket {
        Socket {
            proto,
            address: address.to_owned(),
            port,
            inode,
        }
    }

    #[test]
    fn tcp_listeners_are_read_with_their_address_port_and_inode_and_other_states_are_not() {
        assert_eq!(
            parse_net(Proto::Tcp, TCP),
            [
                sock(Proto::Tcp, "127.0.0.1", 8080, 11111),
                sock(Proto::Tcp, "*", 22, 22222),
            ]
        );
    }

    #[test]
    fn ipv6_addresses_are_read_as_four_words_and_a_mapped_v4_reads_as_v4() {
        assert_eq!(
            parse_net(Proto::Tcp, TCP6),
            [
                sock(Proto::Tcp, "*", 8080, 44444),
                sock(Proto::Tcp, "::1", 80, 55555),
                sock(Proto::Tcp, "127.0.0.1", 3306, 66666),
            ]
        );
    }

    #[test]
    fn udp_is_the_bound_sockets_with_a_port_and_an_owner_not_the_connected_ones() {
        // The second line has inode 0: a socket the kernel holds, nobody's to stop.
        assert_eq!(
            parse_net(Proto::Udp, UDP),
            [sock(Proto::Udp, "*", 5353, 77777)]
        );
    }

    #[test]
    fn the_rows_are_by_port_with_the_holder_and_a_port_on_two_families_is_one_row() {
        let owners = HashMap::from([(11111, 500), (44444, 600), (22222, 700)]);
        let mut sockets = parse_net(Proto::Tcp, TCP);
        sockets.extend(parse_net(Proto::Tcp, TCP6));
        sockets.extend(parse_net(Proto::Udp, UDP));
        let rows = entries(sockets, &owners);
        assert_eq!(
            rows.iter()
                .map(|e| (e.port, e.proto.label(), e.address.as_str(), e.pid))
                .collect::<Vec<_>>(),
            [
                (22, "TCP", "*", Some(700)),
                (80, "TCP", "::1", None),
                (3306, "TCP", "127.0.0.1", None),
                (5353, "UDP", "*", None),
                (8080, "TCP", "*", Some(600)),
                (8080, "TCP", "127.0.0.1", Some(500)),
            ]
        );
        // The same listener seen on both families is one row.
        let twice = entries(
            vec![sock(Proto::Tcp, "*", 9, 1), sock(Proto::Tcp, "*", 9, 1)],
            &HashMap::from([(1, 5)]),
        );
        assert_eq!(twice.len(), 1);
    }

    #[test]
    fn a_made_up_proc_tree_gives_the_ports_and_who_holds_them() {
        let root = std::env::temp_dir().join(format!("autark-mon-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("net")).unwrap();
        std::fs::create_dir_all(root.join("4242/fd")).unwrap();
        std::fs::create_dir_all(root.join("self/fd")).unwrap();
        std::fs::write(root.join("net/tcp"), TCP).unwrap();
        std::os::unix::fs::symlink("socket:[11111]", root.join("4242/fd/7")).unwrap();
        std::os::unix::fs::symlink("/dev/null", root.join("4242/fd/0")).unwrap();
        let rows = list(&root);
        assert_eq!(
            rows.iter().map(|e| (e.port, e.pid)).collect::<Vec<_>>(),
            [(22, None), (8080, Some(4242))]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_proc_root_is_proc_unless_a_made_up_tree_is_named_and_a_tilde_is_the_home() {
        use std::ffi::OsStr;
        let some = |text: &'static str| Some(OsStr::new(text));
        assert_eq!(root_from(None, some("/h")), PathBuf::from("/proc"));
        assert_eq!(root_from(some(""), some("/h")), PathBuf::from("/proc"));
        assert_eq!(
            root_from(some("/tmp/fake"), some("/h")),
            PathBuf::from("/tmp/fake")
        );
        assert_eq!(
            root_from(some("~/fakeproc"), some("/home/x")),
            PathBuf::from("/home/x/fakeproc")
        );
    }

    #[test]
    fn a_missing_proc_tree_is_no_ports() {
        assert_eq!(list(Path::new("/nonexistent/proc")), []);
    }

    const USER: &str = "/user.slice/user-1000.slice/user@1000.service";

    #[test]
    fn a_desktop_service_is_not_stopped() {
        let cgroups = [
            format!("{USER}/app.slice/autark-bar.service"),
            format!("{USER}/app.slice/oo7-daemon.service"),
            format!("{USER}/app.slice/ssh-agent.service"),
            format!("{USER}/app.slice/docker.service"),
            format!("{USER}/app.slice/docker.service/rootlesskit"),
            format!("{USER}/session.slice/pipewire.service"),
            format!("{USER}/app.slice/app-polkit@autostart.service"),
            // The user's service manager holds the sockets it starts services from: ending it ends the session.
            format!("{USER}/init.scope"),
            "/system.slice/sshd.service".to_owned(),
            USER.to_owned(),
            // A part of the desktop in the scope the launch made for it.
            format!("{USER}/app.slice/app-autark-autark\\x2dwallpaper-0a1b2c3d.scope"),
            // Neither a scope nor a launched app: no cgroup of its own, a slice's, a mount's, or one that is gone.
            "/".to_owned(),
            "/system.slice".to_owned(),
            format!("{USER}/app.slice"),
            "/system.slice/boot.mount".to_owned(),
            "/user.slice/user-1000.slice/session-1.scope (deleted)".to_owned(),
            "/user.slice/user-1000.slice/session-1.scope/child (deleted)".to_owned(),
        ];
        let cgroups: Vec<&str> = cgroups.iter().map(String::as_str).collect();
        let (root, pids) = processes_in("kept", &cgroups);
        for (pid, cgroup) in pids.iter().zip(&cgroups) {
            assert_eq!(
                stop_in(&root, *pid),
                Err(NOT_STOPPED.to_owned()),
                "{cgroup}"
            );
        }
        // Nor one whose cgroup can't be read, as there is no telling what it is.
        assert_eq!(stop_in(&root, 9_100_000), Err(NOT_STOPPED.to_owned()));
        assert_eq!(kept(&root, Some(9_100_000)), Some(UNKNOWN));
        std::fs::write(root.join("9000000/cgroup"), "1:name=systemd:/x\n").unwrap();
        assert_eq!(kept(&root, Some(9_000_000)), Some(UNKNOWN));
        // The words on its Stop say which it is.
        assert_eq!(kept(&root, Some(9_000_001)), Some(SERVICE));
        std::fs::write(
            root.join("9000000/cgroup"),
            format!("0::{USER}/app.slice/autark-bar.service\n"),
        )
        .unwrap();
        assert_eq!(kept(&root, Some(9_000_000)), Some(OWN_PART));
        std::fs::write(
            root.join("9000000/cgroup"),
            format!("0::{USER}/app.slice/app-autark-autark\\x2dbar-0a1b2c3d.scope\n"),
        )
        .unwrap();
        assert_eq!(kept(&root, Some(9_000_000)), Some(OWN_PART));
        std::fs::write(root.join("9000000/cgroup"), "0::/\n").unwrap();
        assert_eq!(kept(&root, Some(9_000_000)), Some(UNKNOWN));
        // A row with no holder to be seen.
        assert_eq!(kept(&root, None), Some(UNKNOWN));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn what_was_started_by_hand_can_be_stopped() {
        let cgroups = [
            // A dev server from a terminal of the login session, or from one that was launched.
            "/user.slice/user-1000.slice/session-1.scope".to_owned(),
            format!("{USER}/app.slice/app-autark-autark\\x2dterminal-0a1b2c3d.scope"),
            format!("{USER}/app.slice/run-p706169-i13300475.scope"),
            format!("{USER}/app.slice/app-org.kde.konsole.slice/app-org.kde.konsole@5f0c.service"),
            format!("{USER}/user.slice/docker-02e6be954ab7.scope"),
        ];
        let cgroups: Vec<&str> = cgroups.iter().map(String::as_str).collect();
        let (root, pids) = processes_in("stopped", &cgroups);
        for (pid, cgroup) in pids.iter().zip(&cgroups) {
            assert_eq!(kept(&root, Some(*pid)), None, "{cgroup}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_part_of_the_desktop_in_the_login_session_is_not_stopped() {
        let session = "/user.slice/user-1000.slice/session-1.scope";
        let (root, pids) = processes_in("session-parts", &[session; 4]);
        // A process's name is cut at 15 characters.
        let named = ["wayfire", "ssh-agent", "autark-nightlig", "python3"];
        for (pid, comm) in pids.iter().zip(named) {
            std::fs::write(root.join(format!("{pid}/comm")), format!("{comm}\n")).unwrap();
        }
        for (pid, comm) in pids.iter().zip(named).take(3) {
            assert_eq!(kept(&root, Some(*pid)), Some(OWN_PART), "{comm}");
            assert!(stop_in(&root, *pid).is_err(), "{comm}");
        }
        assert_eq!(kept(&root, Some(pids[3])), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_and_this_app_are_not_stopped() {
        assert!(stop(0).is_err());
        assert!(stop(1).is_err());
        assert!(stop(std::process::id()).is_err());
    }
}
