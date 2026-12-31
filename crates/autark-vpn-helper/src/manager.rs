//! The tunnels. An OpenVPN one is one openvpn, started from a sanitised copy of the caller's profile in a folder only
//! root can read, and driven through its management socket. A WireGuard one has no process: systemd-networkd builds it
//! (`wg_net`) once its owner has answered with its keys, and a thread follows its interface. What a tunnel asks for
//! goes out as an `Event` for the bus to send the person who connected; their answer comes back through `answer`. No
//! D-Bus here, so a test can drive it all.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::files::{self, Dir};
use crate::mgmt::{self, DynamicChallenge, Login, Message, Pending, Request};
use crate::wg_keys::Keys;
use crate::wg_profile::{self, Conf, Key, Preshared};
use crate::{name, profile, trust, wg_net};

/// What a call for a tunnel that isn't there, or has nothing to answer, is refused with; the client goes by these.
pub(crate) const NOT_CONNECTED: &str = "isn't connected";
pub(crate) const NOT_ASKING: &str = "isn't asking for anything";

/// Where things are; `Config::system()` in the helper, somewhere else in a test.
#[derive(Clone)]
pub struct Config {
    pub openvpn: PathBuf,
    /// A root-owned folder; each tunnel gets one in it for its config, keys and management socket.
    pub run_dir: PathBuf,
    pub dns_updown: PathBuf,
    /// How `openvpn` is checked before root runs it: `trust::root_owned` in the helper. Only a test, which can't have a
    /// root-owned fake, passes something else; nothing a caller sends can change it.
    pub trust_openvpn: fn(&Path) -> Result<PathBuf, String>,
    /// Where WireGuard tunnels are built.
    pub wireguard: wg_net::Host,
}

impl Config {
    pub fn system() -> Config {
        Config {
            openvpn: PathBuf::from("/usr/sbin/openvpn"),
            run_dir: PathBuf::from("/run/autark-vpn"),
            dns_updown: PathBuf::from("/usr/libexec/openvpn/dns-updown"),
            trust_openvpn: trust::root_owned,
            wireguard: wg_net::Host::system(),
        }
    }
}

/// Where a tunnel is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Disconnected,
    Connecting,
    NeedsInput,
    Connected,
    Reconnecting,
    Disconnecting,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Disconnected => "disconnected",
            State::Connecting => "connecting",
            State::NeedsInput => "needs-input",
            State::Connected => "connected",
            State::Reconnecting => "reconnecting",
            State::Disconnecting => "disconnecting",
        }
    }
}

/// What the bus is to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// To `listener` alone (the bus name that connected): openvpn wants something only the person can give.
    NeedsInput {
        listener: String,
        name: String,
        request: Request,
    },
    /// To `owner`'s connections alone: a tunnel moved. `detail` is openvpn's word for why, or the helper's; never a
    /// secret.
    State {
        owner: u32,
        name: String,
        state: State,
        detail: String,
    },
}

type Sink = Arc<dyn Fn(Event) + Send + Sync>;

struct Inner {
    state: State,
    listener: String,
    pid: Option<u32>,
    control: Option<UnixStream>,
    pending: Option<Pending>,
    /// The server's CRV1 challenge, waiting for openvpn to ask for the login again.
    challenge: Option<DynamicChallenge>,
    saved: Option<Login>,
    /// Why it stopped, if openvpn said.
    last_error: String,
    /// Its owner stopped it: what openvpn says as it goes is no failure. Stopped while it waits for a login, it says
    /// "could not read Auth username/password/ok/string from management interface", which is only the stop.
    stopping: bool,
    /// Set for a WireGuard tunnel, which has no openvpn.
    wireguard: Option<Wireguard>,
}

struct Wireguard {
    conf: Conf,
    table: u32,
    /// The keys have come, so the tunnel is being built or is up.
    built: bool,
    /// When it's taken down again unless its owner keeps it.
    trial: Option<Instant>,
}

struct Tunnel {
    uid: u32,
    inner: Mutex<Inner>,
}

pub struct Manager {
    config: Config,
    sink: Sink,
    tunnels: Mutex<HashMap<String, Arc<Tunnel>>>,
    /// Held while networkd is given or relieved of a tunnel: its reload is of everything.
    networkd: Mutex<()>,
}

/// `~/.config/openvpn`, where autark-vpn.sh keeps the profiles too.
pub fn profiles_dir(home: &Path) -> PathBuf {
    home.join(".config/openvpn")
}

/// The stored copy of `uid`'s WireGuard profile, which has no keys in it.
fn read_wireguard(home: &Path, uid: u32, profile_name: &str) -> Result<Conf, String> {
    let folder = wg_profile::profiles_dir(home).join(profile_name);
    let dir = Dir::open(&folder, uid).map_err(|e| e.into_message(&folder.display().to_string()))?;
    let file = format!("{profile_name}.conf");
    let text = dir
        .read(&file)
        .map_err(|e| e.into_message(&folder.join(&file).display().to_string()))?;
    let text = String::from_utf8(text).map_err(|_| format!("{file} isn't text"))?;
    let conf = wg_profile::parse_stored(&text).map_err(|refusal| format!("{file}, {refusal}"))?;
    // Keys are answered from the keyring: one written here would be passed over.
    let keyed = conf.private_key.is_some()
        || conf.peers.iter().any(|peer| matches!(peer.preshared_key, Preshared::Given(_)));
    if keyed {
        return Err(format!("{file} holds a key; import it, so the key goes to the keyring"));
    }
    Ok(conf)
}

/// Whether `profile_name` is a WireGuard profile. An OpenVPN one of the same name comes first.
fn is_wireguard(home: &Path, profile_name: &str) -> bool {
    let openvpn = profiles_dir(home).join(profile_name).join(format!("{profile_name}.ovpn"));
    let wireguard = wg_profile::profiles_dir(home)
        .join(profile_name)
        .join(format!("{profile_name}.conf"));
    std::fs::symlink_metadata(openvpn).is_err() && std::fs::symlink_metadata(wireguard).is_ok()
}

/// What a WireGuard tunnel asks for: the private key, and the preshared key of each peer that has one, in the
/// profile's order.
fn keys_request(profile_name: &str, conf: &Conf) -> Request {
    let shared = conf.peers.iter().filter(|peer| peer.preshared_key != Preshared::Absent);
    let fields = std::iter::once("private-key").chain(shared.map(|_| "preshared-key"));
    Request {
        kind: "private-key".to_owned(),
        prompt: format!("The keys of {profile_name}"),
        fields: fields.map(str::to_owned).collect(),
        echo: false,
    }
}

/// The answer to `keys_request`, each value a key and nothing else.
fn keys_from(conf: &Conf, values: &[String]) -> Result<Keys, String> {
    let wrong = || "that isn't the profile's keys".to_owned();
    let mut values = values.iter().map(|value| Key::parse(value).ok_or_else(wrong));
    let private = values.next().ok_or_else(wrong)??;
    let mut preshared = Vec::new();
    for peer in &conf.peers {
        preshared.push(match peer.preshared_key {
            Preshared::Absent => None,
            _ => Some(values.next().ok_or_else(wrong)??),
        });
    }
    match values.next() {
        None => Ok(Keys { private, preshared }),
        Some(_) => Err(wrong()),
    }
}

fn keep_request(conf: &Conf) -> Request {
    let what = if wg_net::is_full(conf) {
        "All traffic now goes through this VPN"
    } else {
        "Every name is now looked up through this VPN"
    };
    Request {
        kind: "keep".to_owned(),
        prompt: format!(
            "{what}, and someone is connected to this computer remotely. It disconnects in 2 minutes unless you keep it."
        ),
        fields: Vec::new(),
        echo: false,
    }
}

/// A profile ready to run: its config and the files it names, read before anything is started.
struct Prepared {
    config: String,
    files: Vec<(String, Vec<u8>)>,
    saved: Option<Login>,
}

fn prepare(home: &Path, uid: u32, profile_name: &str) -> Result<Prepared, String> {
    let folder = profiles_dir(home).join(profile_name);
    let dir = Dir::open(&folder, uid).map_err(|e| e.into_message(&folder.display().to_string()))?;
    let ovpn = format!("{profile_name}.ovpn");
    let text = dir
        .read(&ovpn)
        .map_err(|e| e.into_message(&folder.join(&ovpn).display().to_string()))?;
    let text = String::from_utf8(text).map_err(|_| format!("{ovpn} isn't text"))?;
    let sanitised = profile::sanitise(&text).map_err(|refusal| format!("{ovpn}, {refusal}"))?;
    let mut files = Vec::new();
    for (copy, original) in sanitised.files {
        let bytes = dir
            .name_in(&folder, &original)
            .and_then(|name| dir.read(&name))
            .map_err(|e| e.into_message(&folder.join(&original).display().to_string()))?;
        files.push((copy, bytes));
    }
    let saved = match dir.read_private("auth") {
        Ok(bytes) => {
            Some(Login::from_file(&bytes).ok_or_else(|| {
                format!("{}/auth isn't a username and a password", folder.display())
            })?)
        }
        Err(files::Error::Missing) => None,
        Err(error) => return Err(error.into_message(&folder.join("auth").display().to_string())),
    };
    Ok(Prepared {
        config: sanitised.config,
        files,
        saved,
    })
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(bytes)
}

impl Manager {
    pub fn new(config: Config, sink: impl Fn(Event) + Send + Sync + 'static) -> Arc<Manager> {
        Arc::new(Manager {
            config,
            sink: Arc::new(sink),
            tunnels: Mutex::new(HashMap::new()),
            networkd: Mutex::new(()),
        })
    }

    fn emit(&self, events: Vec<Event>) {
        for event in events {
            (self.sink)(event);
        }
    }

    /// Whether no tunnel is up or on its way.
    pub fn idle(&self) -> bool {
        self.tunnels.lock().unwrap().is_empty()
    }

    /// The caller's profiles: name, state, and whether a login is saved for it (a WireGuard one has none).
    pub fn list(&self, uid: u32, home: &Path) -> Vec<(String, String, bool)> {
        let tunnels = self.tunnels.lock().unwrap();
        let state = |profile_name: &str| {
            tunnels
                .get(profile_name)
                .filter(|tunnel| tunnel.uid == uid)
                .map_or(State::Disconnected, |tunnel| tunnel.inner.lock().unwrap().state)
                .as_str()
                .to_owned()
        };
        // The folders in `base` that are `uid`'s and hold a profile with `ending`.
        let found = |base: PathBuf, ending: &'static str| {
            let entries = std::fs::read_dir(base).into_iter().flatten().filter_map(Result::ok);
            entries.filter_map(move |entry| {
                let profile_name = entry.file_name().into_string().ok()?;
                name::check(&profile_name).ok()?;
                let dir = Dir::open(&entry.path(), uid).ok()?;
                dir.has(&format!("{profile_name}.{ending}"))
                    .then_some((profile_name, dir))
            })
        };
        let mut out: Vec<(String, String, bool)> = found(profiles_dir(home), "ovpn")
            .map(|(profile_name, dir)| {
                let now = state(&profile_name);
                (profile_name, now, dir.has("auth"))
            })
            .collect();
        for (profile_name, _) in found(wg_profile::profiles_dir(home), "conf") {
            if !out.iter().any(|(listed, ..)| *listed == profile_name) {
                let now = state(&profile_name);
                out.push((profile_name, now, false));
            }
        }
        out.sort();
        out
    }

    fn mine(&self, uid: u32, profile_name: &str) -> Result<Arc<Tunnel>, String> {
        self.tunnels
            .lock()
            .unwrap()
            .get(profile_name)
            .filter(|tunnel| tunnel.uid == uid)
            .cloned()
            .ok_or_else(|| format!("{profile_name} {NOT_CONNECTED}"))
    }

    /// Starts `profile_name` from `uid`'s profiles in `home`. What the tunnel asks for goes to `listener`; asked
    /// again while it waits for an answer, the question goes again, to the new listener.
    pub fn connect(
        self: &Arc<Self>,
        uid: u32,
        home: &Path,
        profile_name: &str,
        listener: &str,
    ) -> Result<(), String> {
        name::check(profile_name)?;
        let tunnel = {
            let mut tunnels = self.tunnels.lock().unwrap();
            if let Some(tunnel) = tunnels.get(profile_name) {
                if tunnel.uid != uid {
                    return Err(format!(
                        "someone else has a tunnel called {} up",
                        name::tunnel(profile_name)
                    ));
                }
                let mut inner = tunnel.inner.lock().unwrap();
                let request = match (&inner.wireguard, inner.state, &inner.pending) {
                    (Some(wireguard), ..) if inner.stopping || wireguard.built => {
                        (!inner.stopping && wireguard.trial.is_some()).then(|| keep_request(&wireguard.conf))
                    }
                    (Some(wireguard), ..) => Some(keys_request(profile_name, &wireguard.conf)),
                    (None, State::NeedsInput, Some(pending)) => mgmt::ask(pending, inner.saved.as_ref()),
                    _ => None,
                };
                let Some(request) = request else {
                    return Err(format!(
                        "{profile_name} is already {}",
                        inner.state.as_str()
                    ));
                };
                inner.listener = listener.to_owned();
                let event = Event::NeedsInput {
                    listener: listener.to_owned(),
                    name: profile_name.to_owned(),
                    request,
                };
                drop(inner);
                drop(tunnels);
                self.emit(vec![event]);
                return Ok(());
            }
            let tunnel = Arc::new(Tunnel {
                uid,
                inner: Mutex::new(Inner {
                    state: State::Connecting,
                    listener: listener.to_owned(),
                    pid: None,
                    control: None,
                    pending: None,
                    challenge: None,
                    saved: None,
                    last_error: String::new(),
                    stopping: false,
                    wireguard: None,
                }),
            });
            tunnels.insert(profile_name.to_owned(), tunnel.clone());
            tunnel
        };
        let started = if is_wireguard(home, profile_name) {
            self.ask_for_keys(&tunnel, home, profile_name)
        } else {
            self.start(&tunnel, uid, home, profile_name).map(|()| {
                self.emit(vec![Event::State {
                    owner: uid,
                    name: profile_name.to_owned(),
                    state: State::Connecting,
                    detail: String::new(),
                }])
            })
        };
        match started {
            Ok(()) => Ok(()),
            Err(error) => {
                self.tunnels.lock().unwrap().remove(profile_name);
                let _ = std::fs::remove_dir_all(self.config.run_dir.join(profile_name));
                Err(error)
            }
        }
    }

    /// The first half of a WireGuard connect: the profile is read, and its owner asked for its keys. Nothing is built
    /// until they come.
    fn ask_for_keys(&self, tunnel: &Tunnel, home: &Path, profile_name: &str) -> Result<(), String> {
        let conf = read_wireguard(home, tunnel.uid, profile_name)?;
        let request = keys_request(profile_name, &conf);
        let listener = {
            let tunnels = self.tunnels.lock().unwrap();
            // Each tunnel routes by a table of its own.
            let table = (wg_net::MARK..)
                .find(|&table| {
                    !tunnels.values().any(|other| {
                        let inner = other.inner.lock().unwrap();
                        inner.wireguard.as_ref().is_some_and(|wireguard| wireguard.table == table)
                    })
                })
                .ok_or("there are too many tunnels")?;
            let mut inner = tunnel.inner.lock().unwrap();
            inner.wireguard = Some(Wireguard {
                conf,
                table,
                built: false,
                trial: None,
            });
            inner.state = State::NeedsInput;
            inner.listener.clone()
        };
        self.emit(vec![
            Event::NeedsInput {
                listener,
                name: profile_name.to_owned(),
                request,
            },
            Event::State {
                owner: tunnel.uid,
                name: profile_name.to_owned(),
                state: State::NeedsInput,
                detail: String::new(),
            },
        ]);
        Ok(())
    }

    /// The rest of a WireGuard connect, with the keys: the tunnel is built and followed. Or, once it's up on trial,
    /// an empty answer keeps it.
    fn answer_wireguard(
        self: &Arc<Self>,
        tunnel: Arc<Tunnel>,
        profile_name: &str,
        values: &[String],
    ) -> Result<(), String> {
        let state = |state: State, detail: String| Event::State {
            owner: tunnel.uid,
            name: profile_name.to_owned(),
            state,
            detail,
        };
        let nothing_asked = || format!("{profile_name} {NOT_ASKING}");
        let (conf, table, keys) = {
            let mut inner = tunnel.inner.lock().unwrap();
            let now = inner.state;
            let stopping = inner.stopping;
            let wireguard = inner.wireguard.as_mut().filter(|_| !stopping).ok_or_else(nothing_asked)?;
            if wireguard.built {
                if !values.is_empty() || wireguard.trial.take().is_none() {
                    return Err(nothing_asked());
                }
                drop(inner);
                self.emit(vec![state(now, String::new())]);
                return Ok(());
            }
            let keys = keys_from(&wireguard.conf, values)?;
            wireguard.built = true;
            let built = (wireguard.conf.clone(), wireguard.table, keys);
            inner.state = State::Connecting;
            built
        };
        self.emit(vec![state(State::Connecting, String::new())]);
        let host = &self.config.wireguard;
        let link = name::tunnel(profile_name);
        // The lookups first: they may take long, and others shouldn't wait for them.
        let built = wg_net::resolved(host, &conf).and_then(|conf| {
            let _one = self.networkd.lock().unwrap();
            // Disconnected while the lookups ran: nothing is built.
            if tunnel.inner.lock().unwrap().stopping {
                return Ok(false);
            }
            wg_net::up(host, &link, table, &conf, &keys).map(|()| true)
        });
        if !matches!(built, Ok(true)) {
            self.tunnels.lock().unwrap().remove(profile_name);
            let stopping = tunnel.inner.lock().unwrap().stopping;
            let detail = match &built {
                Err(why) if !stopping => why.clone(),
                _ => String::new(),
            };
            self.emit(vec![state(State::Disconnected, detail)]);
            // Stopped by its owner: whatever else went wrong is nothing to tell them.
            return if stopping { Ok(()) } else { built.map(drop) };
        }
        // A peer that never answers would leave all traffic, or every lookup, with nowhere to go.
        if (wg_net::is_full(&conf) || !conf.dns.is_empty()) && wg_net::remote(&host.proc_net) {
            let listener = {
                let mut inner = tunnel.inner.lock().unwrap();
                if let Some(wireguard) = inner.wireguard.as_mut() {
                    wireguard.trial = Some(Instant::now() + host.trial);
                }
                inner.listener.clone()
            };
            self.emit(vec![Event::NeedsInput {
                listener,
                name: profile_name.to_owned(),
                request: keep_request(&conf),
            }]);
        }
        let manager = self.clone();
        let profile_name = profile_name.to_owned();
        std::thread::spawn(move || manager.follow(&tunnel, &profile_name, wg_net::probes(&conf)));
        Ok(())
    }

    /// Watches a built WireGuard tunnel until it's stopped or lost, then removes it. It's connected once its
    /// interface has heard from a peer.
    fn follow(&self, tunnel: &Tunnel, profile_name: &str, probes: Vec<SocketAddr>) {
        let host = &self.config.wireguard;
        let link = name::tunnel(profile_name);
        let state = |state: State| Event::State {
            owner: tunnel.uid,
            name: profile_name.to_owned(),
            state,
            detail: String::new(),
        };
        let started = Instant::now();
        let mut seen = false;
        let mut probed: Option<Instant> = None;
        let detail = loop {
            let connected = {
                let mut inner = tunnel.inner.lock().unwrap();
                if inner.stopping {
                    break String::new();
                }
                let trial = inner.wireguard.as_ref().and_then(|wireguard| wireguard.trial);
                if trial.is_some_and(|until| Instant::now() >= until) {
                    inner.stopping = true;
                    inner.state = State::Disconnecting;
                    drop(inner);
                    self.emit(vec![state(State::Disconnecting)]);
                    break "someone was connected remotely, and it wasn't kept".to_owned();
                }
                inner.state == State::Connected
            };
            match wg_net::heard(host, &link) {
                None if seen => break "the tunnel's interface is gone".to_owned(),
                None if started.elapsed() > host.appear => {
                    break "networkd didn't make the tunnel's interface; its log says why".to_owned();
                }
                None => {}
                Some(bytes) => {
                    seen = true;
                    if bytes > 0 && !connected {
                        let mut inner = tunnel.inner.lock().unwrap();
                        if !inner.stopping {
                            inner.state = State::Connected;
                            drop(inner);
                            self.emit(vec![state(State::Connected)]);
                        }
                    } else if !connected && probed.is_none_or(|at| at.elapsed() > Duration::from_secs(2)) {
                        probes.iter().for_each(|&address| (host.probe)(&link, address));
                        probed = Some(Instant::now());
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(if connected { 500 } else { 50 }));
        };
        let removed = {
            let _one = self.networkd.lock().unwrap();
            // This thread built it, so it goes even if the files saying so are gone.
            let removed = wg_net::remove(host, &link);
            self.tunnels.lock().unwrap().remove(profile_name);
            removed
        };
        let detail = match removed {
            Ok(()) => detail,
            Err(error) => {
                eprintln!("vpn helper: {link} isn't all removed: {error}");
                format!("it couldn't be removed: {error}")
            }
        };
        self.emit(vec![Event::State {
            owner: tunnel.uid,
            name: profile_name.to_owned(),
            state: State::Disconnected,
            detail,
        }]);
    }

    fn start(
        self: &Arc<Self>,
        tunnel: &Arc<Tunnel>,
        uid: u32,
        home: &Path,
        profile_name: &str,
    ) -> Result<(), String> {
        let dns_updown = trust::root_owned(&self.config.dns_updown).map_err(|why| {
            format!("dns-updown can't be trusted ({why}), so nothing is connected")
        })?;
        let openvpn = (self.config.trust_openvpn)(&self.config.openvpn)
            .map_err(|why| format!("openvpn can't be trusted ({why}), so nothing is connected"))?;
        let prepared = prepare(home, uid, profile_name)?;

        let run = self.config.run_dir.join(profile_name);
        let socket = run.join("management");
        // A unix socket's path holds 107 bytes and a NUL; a longer one would be cut short.
        if socket.as_os_str().len() > 107 {
            return Err(format!("{} is too long for a socket", socket.display()));
        }
        match std::fs::remove_dir_all(&run) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", run.display())),
        }
        let failed = |error: std::io::Error| format!("{}: {error}", run.display());
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&run)
            .map_err(failed)?;
        let config = run.join("profile.conf");
        write_private(&config, prepared.config.as_bytes()).map_err(failed)?;
        for (copy, bytes) in &prepared.files {
            write_private(&run.join(copy), bytes).map_err(failed)?;
        }

        // Later options win over the profile's: the tunnel's name, the one script openvpn may run, and the socket.
        // `--redirect-private` adds a route to the server through the gateway it was reached by before the tunnel, and
        // changes nothing else (its flags are added to any redirect-gateway the profile or the server gives): without
        // it a pushed route that covers the server, as `route 198.51.100.0 255.255.255.0` does a server at
        // 198.51.100.7, takes the tunnel's own packets into the tunnel, and it carries nothing. NetworkManager adds
        // that route too. `--verb 3` has openvpn log what the server pushes (with any auth-token taken out) and each
        // route it adds, and why one failed.
        //
        // The pull filters come before the profile's, as the first that matches decides: the server can't set the
        // verbosity or muting, so the journal says what verb 3 says.
        let child = Command::new(&openvpn)
            .args([
                "--pull-filter",
                "ignore",
                "verb",
                "--pull-filter",
                "ignore",
                "mute",
            ])
            .arg("--config")
            .arg(&config)
            .args(["--redirect-private", "--verb", "3"])
            .arg("--cd")
            .arg(&run)
            .args(["--dev", &name::tunnel(profile_name), "--dev-type", "tun"])
            .args(["--script-security", "2", "--dns-updown"])
            .arg(&dns_updown)
            .arg("--management")
            .arg(&socket)
            .args(["unix", "--management-query-passwords", "--management-hold"])
            .args(["--auth-retry", "interact"])
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .stdin(Stdio::null())
            .spawn()
            .map_err(|error| format!("{}: {error}", openvpn.display()))?;
        {
            let mut inner = tunnel.inner.lock().unwrap();
            inner.pid = Some(child.id());
            inner.saved = prepared.saved;
        }
        let manager = self.clone();
        let tunnel = tunnel.clone();
        let profile_name = profile_name.to_owned();
        std::thread::spawn(move || manager.run(&tunnel, &profile_name, child, &run, &socket));
        Ok(())
    }

    /// Follows one openvpn until it ends, then cleans up after it.
    fn run(
        &self,
        tunnel: &Tunnel,
        profile_name: &str,
        mut child: Child,
        run: &Path,
        socket: &Path,
    ) {
        let started = Instant::now();
        let stream = loop {
            {
                // Reaped under the lock, and the pid forgotten with it: once reaped the pid can be another process's,
                // and `disconnect` signals it only while it holds this lock and the pid is still here.
                let mut inner = tunnel.inner.lock().unwrap();
                if let Ok(Some(_)) = child.try_wait() {
                    inner.pid = None;
                    break None;
                }
            }
            if let Ok(stream) = UnixStream::connect(socket) {
                break Some(stream);
            }
            if started.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        if let Some(mut control) = stream
            && let Ok(reader) = control.try_clone()
            && control.write_all(b"state on\nhold release\n").is_ok()
        {
            tunnel.inner.lock().unwrap().control = Some(control);
            let mut reader = BufReader::new(reader);
            let mut bytes = Vec::new();
            loop {
                bytes.clear();
                match reader.read_until(b'\n', &mut bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                // The server's words come through here and needn't be UTF-8: read loosely, so they can't end the
                // reading and leave a tunnel nothing can stop.
                let text = String::from_utf8_lossy(&bytes);
                let line = text.strip_suffix('\n').unwrap_or(&text);
                let line = line.strip_suffix('\r').unwrap_or(line);
                self.handle(tunnel, profile_name, line);
            }
        }
        let stopping = {
            // Forgotten before it's reaped, for the same reason: `disconnect` can't reach a recycled pid.
            let mut inner = tunnel.inner.lock().unwrap();
            inner.pid = None;
            inner.control = None;
            inner.stopping
        };
        if !stopping && Self::end(&mut child) {
            let mut inner = tunnel.inner.lock().unwrap();
            if inner.last_error.is_empty() {
                inner.last_error = "openvpn stopped answering, so it was stopped".to_owned();
            }
        }
        let status = child.wait();
        let _ = std::fs::remove_dir_all(run);
        let detail = {
            let mut tunnels = self.tunnels.lock().unwrap();
            tunnels.remove(profile_name);
            let inner = tunnel.inner.lock().unwrap();
            if inner.stopping {
                String::new()
            } else if !inner.last_error.is_empty() {
                inner.last_error.clone()
            } else {
                match status {
                    Ok(status) if status.success() => String::new(),
                    Ok(status) => format!("openvpn stopped: {status}"),
                    Err(error) => format!("openvpn: {error}"),
                }
            }
        };
        self.emit(vec![Event::State {
            owner: tunnel.uid,
            name: profile_name.to_owned(),
            state: State::Disconnected,
            detail,
        }]);
    }

    /// Stops an openvpn that's still running once its socket has gone quiet: no one could stop it any more. It's given
    /// a moment to end on its own (it closes the socket as it leaves), then asked to, then made to. Whether it had to
    /// be stopped. The child isn't reaped yet, so its pid is still this openvpn's.
    fn end(child: &mut Child) -> bool {
        let ended = |child: &mut Child, within: Duration| {
            let started = Instant::now();
            loop {
                if !matches!(child.try_wait(), Ok(None)) {
                    return true;
                }
                if started.elapsed() > within {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        if ended(child, Duration::from_secs(2)) {
            return false;
        }
        if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        if !ended(child, Duration::from_secs(10)) {
            let _ = child.kill();
        }
        true
    }

    fn send(inner: &mut Inner, lines: &[String]) -> Result<(), String> {
        let control = inner
            .control
            .as_mut()
            .ok_or("openvpn isn't listening yet")?;
        let mut text = String::new();
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        control
            .write_all(text.as_bytes())
            .map_err(|error| format!("openvpn: {error}"))
    }

    fn handle(&self, tunnel: &Tunnel, profile_name: &str, line: &str) {
        let mut events = Vec::new();
        let state = |inner: &mut Inner, events: &mut Vec<Event>, state: State, detail: String| {
            inner.state = state;
            events.push(Event::State {
                owner: tunnel.uid,
                name: profile_name.to_owned(),
                state,
                detail,
            });
        };
        {
            let mut inner = tunnel.inner.lock().unwrap();
            match mgmt::parse(line) {
                Message::Need(need) => {
                    let pending = match inner.challenge.take() {
                        Some(challenge) if need.kind == "Auth" => Pending::Challenge(challenge),
                        _ => Pending::Need(need),
                    };
                    match mgmt::ask(&pending, inner.saved.as_ref()) {
                        None => {
                            let saved = inner.saved.clone();
                            if let Ok(lines) = mgmt::answer(&pending, saved.as_ref(), &[]) {
                                let _ = Self::send(&mut inner, &lines);
                            }
                        }
                        Some(request) => {
                            inner.pending = Some(pending);
                            events.push(Event::NeedsInput {
                                listener: inner.listener.clone(),
                                name: profile_name.to_owned(),
                                request,
                            });
                            state(&mut inner, &mut events, State::NeedsInput, String::new());
                        }
                    }
                }
                Message::Failed { challenge, .. } => {
                    let detail = if challenge.is_some() {
                        "the server asks for a code".to_owned()
                    } else {
                        // A saved login that's turned down isn't tried again: the person is asked instead.
                        inner.saved = None;
                        "the login was turned down".to_owned()
                    };
                    inner.challenge = challenge;
                    state(&mut inner, &mut events, State::Connecting, detail);
                }
                Message::State {
                    state: word,
                    detail,
                } => {
                    let next = match word.as_str() {
                        "CONNECTED" => State::Connected,
                        "RECONNECTING" => State::Reconnecting,
                        "EXITING" => State::Disconnecting,
                        _ => State::Connecting,
                    };
                    if next != inner.state || next == State::Connected {
                        inner.last_error.clear();
                        state(&mut inner, &mut events, next, detail);
                    }
                }
                Message::Hold => {
                    let _ = Self::send(&mut inner, &["hold release".to_owned()]);
                }
                Message::Fatal(message) if !inner.stopping => inner.last_error = message,
                Message::Fatal(_) => {}
                Message::Other => {}
            }
        }
        self.emit(events);
    }

    /// Answers what `profile_name` asked its owner for; `values` in the order of the request's fields.
    pub fn answer(self: &Arc<Self>, uid: u32, profile_name: &str, values: &[String]) -> Result<(), String> {
        let tunnel = self.mine(uid, profile_name)?;
        if tunnel.inner.lock().unwrap().wireguard.is_some() {
            return self.answer_wireguard(tunnel, profile_name, values);
        }
        let mut inner = tunnel.inner.lock().unwrap();
        let pending = inner
            .pending
            .take()
            .ok_or_else(|| format!("{profile_name} {NOT_ASKING}"))?;
        let lines = match mgmt::answer(&pending, inner.saved.as_ref(), values) {
            Ok(lines) => lines,
            Err(error) => {
                inner.pending = Some(pending);
                return Err(error);
            }
        };
        if let Err(error) = Self::send(&mut inner, &lines) {
            inner.pending = Some(pending);
            return Err(error);
        }
        inner.state = State::Connecting;
        drop(inner);
        self.emit(vec![Event::State {
            owner: uid,
            name: profile_name.to_owned(),
            state: State::Connecting,
            detail: String::new(),
        }]);
        Ok(())
    }

    /// Removes what's left of WireGuard tunnels this helper doesn't have: a helper that died left them.
    pub fn sweep(&self) {
        let host = &self.config.wireguard;
        let _one = self.networkd.lock().unwrap();
        for link in wg_net::leftovers(host) {
            let live = self.tunnels.lock().unwrap().iter().any(|(profile_name, tunnel)| {
                let inner = tunnel.inner.lock().unwrap();
                name::tunnel(profile_name) == link
                    && inner.wireguard.as_ref().is_some_and(|wireguard| wireguard.built)
            });
            if !live && let Err(error) = wg_net::down(host, &link) {
                eprintln!("vpn helper: {link} isn't all removed: {error}");
            }
        }
    }

    /// Stops `profile_name`, if it's the caller's.
    pub fn disconnect(&self, uid: u32, profile_name: &str) -> Result<(), String> {
        let tunnel = self.mine(uid, profile_name)?;
        let mut inner = tunnel.inner.lock().unwrap();
        if let Some(built) = inner.wireguard.as_ref().map(|wireguard| wireguard.built) {
            if inner.stopping {
                return Ok(());
            }
            inner.stopping = true;
            // A built one is removed by the thread that follows it.
            let now = if built { State::Disconnecting } else { State::Disconnected };
            inner.state = now;
            drop(inner);
            if !built {
                self.tunnels.lock().unwrap().remove(profile_name);
            }
            self.emit(vec![Event::State {
                owner: uid,
                name: profile_name.to_owned(),
                state: now,
                detail: String::new(),
            }]);
            return Ok(());
        }
        if Self::send(&mut inner, &["signal SIGTERM".to_owned()]).is_err() {
            let pid = inner
                .pid
                .and_then(|pid| rustix::process::Pid::from_raw(pid as i32))
                .ok_or_else(|| format!("{profile_name} is already stopping"))?;
            rustix::process::kill_process(pid, rustix::process::Signal::TERM)
                .map_err(|error| format!("openvpn: {error}"))?;
        }
        inner.state = State::Disconnecting;
        inner.pending = None;
        inner.stopping = true;
        drop(inner);
        self.emit(vec![Event::State {
            owner: uid,
            name: profile_name.to_owned(),
            state: State::Disconnecting,
            detail: String::new(),
        }]);
        Ok(())
    }
}
