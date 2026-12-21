//! The tunnels: one openvpn each, started from a sanitised copy of the caller's profile in a folder only root can
//! read, and driven through its management socket. What openvpn asks for goes out as an `Event` for the bus to send
//! the person who connected; their answer comes back through `answer`. No D-Bus here, so a test can drive it all.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::files::{self, Dir};
use crate::mgmt::{self, DynamicChallenge, Login, Message, Pending, Request};
use crate::{name, profile, trust};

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
}

impl Config {
    pub fn system() -> Config {
        Config {
            openvpn: PathBuf::from("/usr/sbin/openvpn"),
            run_dir: PathBuf::from("/run/autark-vpn"),
            dns_updown: PathBuf::from("/usr/libexec/openvpn/dns-updown"),
            trust_openvpn: trust::root_owned,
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
}

struct Tunnel {
    uid: u32,
    inner: Mutex<Inner>,
}

pub struct Manager {
    config: Config,
    sink: Sink,
    tunnels: Mutex<HashMap<String, Arc<Tunnel>>>,
}

/// `~/.config/openvpn`, where autark-vpn.sh keeps the profiles too.
pub fn profiles_dir(home: &Path) -> PathBuf {
    home.join(".config/openvpn")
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

    /// The caller's profiles: name, state, and whether a login is saved for it.
    pub fn list(&self, uid: u32, home: &Path) -> Vec<(String, String, bool)> {
        let Ok(entries) = std::fs::read_dir(profiles_dir(home)) else {
            return Vec::new();
        };
        let tunnels = self.tunnels.lock().unwrap();
        let mut out: Vec<(String, String, bool)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let profile_name = entry.file_name().into_string().ok()?;
                name::check(&profile_name).ok()?;
                let dir = Dir::open(&entry.path(), uid).ok()?;
                if !dir.has(&format!("{profile_name}.ovpn")) {
                    return None;
                }
                let state = tunnels
                    .get(&profile_name)
                    .filter(|tunnel| tunnel.uid == uid)
                    .map_or(State::Disconnected, |tunnel| {
                        tunnel.inner.lock().unwrap().state
                    });
                let saved = dir.has("auth");
                Some((profile_name, state.as_str().to_owned(), saved))
            })
            .collect();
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
            .ok_or_else(|| format!("{profile_name} isn't connected"))
    }

    /// Starts `profile_name` from `uid`'s profiles in `home`. What openvpn asks for goes to `listener`; asked again
    /// while it waits for an answer, the question goes again, to the new listener.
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
                let request = match (&inner.state, &inner.pending) {
                    (State::NeedsInput, Some(pending)) => mgmt::ask(pending, inner.saved.as_ref()),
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
                }),
            });
            tunnels.insert(profile_name.to_owned(), tunnel.clone());
            tunnel
        };
        match self.start(&tunnel, uid, home, profile_name) {
            Ok(()) => {
                self.emit(vec![Event::State {
                    owner: uid,
                    name: profile_name.to_owned(),
                    state: State::Connecting,
                    detail: String::new(),
                }]);
                Ok(())
            }
            Err(error) => {
                self.tunnels.lock().unwrap().remove(profile_name);
                let _ = std::fs::remove_dir_all(self.config.run_dir.join(profile_name));
                Err(error)
            }
        }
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
    pub fn answer(&self, uid: u32, profile_name: &str, values: &[String]) -> Result<(), String> {
        let tunnel = self.mine(uid, profile_name)?;
        let mut inner = tunnel.inner.lock().unwrap();
        let pending = inner
            .pending
            .take()
            .ok_or_else(|| format!("{profile_name} isn't asking for anything"))?;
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

    /// Stops `profile_name`, if it's the caller's.
    pub fn disconnect(&self, uid: u32, profile_name: &str) -> Result<(), String> {
        let tunnel = self.mine(uid, profile_name)?;
        let mut inner = tunnel.inner.lock().unwrap();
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
