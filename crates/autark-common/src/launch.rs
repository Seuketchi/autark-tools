//! Starting an app in its own systemd scope, so that `systemd-cgls --user` shows each app on its own and a resource
//! policy (memory, CPU weight, a firewall rule) can name it.
//!
//! The launcher, the dock, notification actions and the `autark-launch`
//! command (which Wayfire's autostart runs) start apps through here. The steps, in [`launch_on`]:
//!
//! 1. the program starts held (`sh` waits for "run" on a pipe), so nothing it runs can be outside its scope;
//! 2. `StartTransientUnit` on the user manager makes `app-autark-<id>-<random>.scope` in `app.slice` around its pid
//!    (the name is [`name_for`], and [`parse_scope_name`] reads it back, for the firewall and `autark-power`), with the
//!    memory, task and CPU limits of [`Options::limits`], if any;
//! 3. if a gate (`org.autark.NetPolicy1`, see [`GATE_NAME`]) is on the system bus, it is asked to admit the scope, for at
//!    most [`Options::gate_timeout`] (about two seconds);
//! 4. the program runs.
//!
//! What stays outside an `app-autark-*` scope, so that nobody counts on it:
//! - An app from Distrobox's `distrobox-export` runs `distrobox-enter`, which asks the box's container to start the
//!   program. The scope holds `distrobox-enter` (the host side), and not what runs inside the box, whose resource use is
//!   counted under the container's own unit.
//! - `Terminal=true` and `DBusActivatable=true` entries are started by GIO as before (see [`Entry::unscoped_reason`]):
//!   a D-Bus-activated app is started by the session bus, as a child of whatever the service file says.
//! - Flatpak apps (`flatpak run`) make their own `app-flatpak-*` scope; ours would hold only the `flatpak run` process.
//! - Programs that an app asks a service to start for it (a D-Bus-activated helper, a systemd user unit).
//! - Everything in a tool that has not been moved onto this module yet: it still opens apps itself with GIO or
//!   `Command` (Files, Screenshot, Archive, and a few places in the launcher and the notification daemon, such as the
//!   Notes widget). Those apps are in the tool's own
//!   scope or the session's, not their own.
//!
//! An app stays in its scope for as long as it has processes: what it starts is in the scope too.

/// The launcher part of every scope name this crate makes.
pub const LAUNCHER: &str = "autark";

/// The unit name for an app: `app-autark-<escaped desktop id>-<random>.scope`.
///
/// This is the naming systemd's desktop environment guidelines give (`app-<launcher>-<application id>-<random>.scope`),
/// so tools that know it (the process lists, `systemd-cgls`) show the app. The `.desktop` suffix is stripped and the id
/// is escaped like `systemd-escape` does, except that `/` is escaped too and not turned into `-`: that keeps the
/// only raw `-` in the name the one before the random part, which is what lets [`parse_scope_name`] read it back.
///
/// The firewall (M6-03) and `autark-power` read the app from the scope's name with [`parse_scope_name`]; this name is
/// therefore a contract, and changing it needs both of them changed.
///
/// A unit name is at most 255 bytes. An id too long for that is cut and ends in `_` and 16 hex digits of a hash of the
/// whole id, so that two long ids do not share a name; [`parse_scope_name`] then gives back the cut id, which makes the
/// same name again.
pub fn name_for(desktop_id: &str, random: &str) -> String {
    let app = desktop_id.strip_suffix(".desktop").unwrap_or(desktop_id);
    let room = MAX_UNIT_NAME - PREFIX.len() - 1 - random.len() - SUFFIX.len();
    let escaped = escape(app);
    if escaped.len() <= room {
        return format!("{PREFIX}{escaped}-{random}{SUFFIX}");
    }
    let mut kept = String::new();
    for c in app.chars() {
        let mut longer = kept.clone();
        longer.push(c);
        if escape(&longer).len() > room - HASH_LEN - 1 {
            break;
        }
        kept = longer;
    }
    format!(
        "{PREFIX}{}_{:016x}-{random}{SUFFIX}",
        escape(&kept),
        fnv1a(app.as_bytes())
    )
}

const MAX_UNIT_NAME: usize = 255;
const HASH_LEN: usize = 16;

/// FNV-1a, which unlike `DefaultHasher` gives the same answer in every build: the hash is part of a name that other
/// programs read.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

const PREFIX: &str = "app-autark-";
const SUFFIX: &str = ".scope";

fn escape(text: &str) -> String {
    let mut out = String::new();
    for (index, byte) in text.bytes().enumerate() {
        let plain = byte.is_ascii_alphanumeric()
            || matches!(byte, b':' | b'_')
            || (byte == b'.' && index > 0);
        if plain {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("\\x{byte:02x}"));
        }
    }
    out
}

fn unescape(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'\\' {
            let hex = tail.strip_prefix(b"x")?.get(..2)?;
            bytes.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            rest = &tail[3..];
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

/// Eight hex digits from the system's random source, for the part of a scope name that tells two launches of the same
/// app apart.
pub fn random_suffix() -> String {
    let mut bytes = [0u8; 4];
    // A failed read leaves zeroes: two launches of one app in the same instant would then clash, and systemd refuses the second.
    let _ = rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty());
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The app and the random part of a scope name made by [`name_for`].
#[derive(Debug, PartialEq, Eq)]
pub struct ScopeName {
    /// The desktop id, without `.desktop`.
    pub app: String,
    pub random: String,
}

/// Reads a name made by [`name_for`] back; `None` for any other unit.
///
/// Only a name that `name_for` makes is read: the random part is eight lowercase hex digits, and the id is written in
/// the one escaped form `name_for` gives it. Anything else, such as `fire\x66ox`, is refused, so that one app has one
/// name and a rule that matches on it cannot be sidestepped by spelling.
pub fn parse_scope_name(unit: &str) -> Option<ScopeName> {
    let body = unit.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let (app, random) = body.rsplit_once('-')?;
    let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
    if app.is_empty() || app.contains('-') || random.len() != 8 || !random.chars().all(hex) {
        return None;
    }
    let app = unescape(app)?;
    (name_for(&app, random) == unit).then(|| ScopeName {
        app,
        random: random.to_string(),
    })
}

// ---- Starting an app in its scope ----

use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use async_io::Timer;
use futures_lite::{FutureExt, StreamExt};
use zbus::{OwnedObjectPath, Variant as Value};

use crate::graphics;

/// The gate: `org.autark.NetPolicy1` on the system bus, at `/org/autark/NetPolicy1` (M6-03, the firewall).
///
/// `Admit(s scope, u pid) -> ()` is called once the scope exists and holds the app, which is still stopped. `scope` is
/// the unit name and `pid` the app's main process. The reply means "the rules for this cgroup are installed" and is
/// meant to be fast, so [`Options::gate_timeout`] is about two seconds; it does not mean that the user has answered.
/// Whatever the reply is, an error or no reply in time too, the app runs: waiting longer would make every launch wait on
/// the gate, and the policy has to hold without the gate's cooperation anyway. With no owner for the name on the system
/// bus the app runs at once (the gate is optional).
///
/// What M6-03 has to do, as this module cannot:
/// - **Fail closed.** Keep a catch-all drop (or queue) rule for everything in `app.slice` that is not yet admitted, so
///   that a scope the gate never heard of, or one whose `Admit` timed out, has no network until it has a policy.
/// - **Trust nothing in the call.** A scope name proves nothing: any process can make a unit with a name like ours.
///   Check the caller's uid, that `/proc/<pid>/cgroup` of `pid` is the scope's cgroup under the caller's user manager,
///   and the caller's executable (`/proc/<caller>/exe`) is one of ours, before an app is admitted by its name
///   ([`parse_scope_name`] gives the app).
pub const GATE_NAME: &str = "org.autark.NetPolicy1";

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1"
)]
trait Manager {
    fn start_transient_unit(
        &self,
        name: &str,
        mode: &str,
        properties: &[(&str, Value<'_>)],
        aux: &[(&str, Vec<(&str, Value<'_>)>)],
    ) -> zbus::Result<OwnedObjectPath>;

    #[zbus(signal)]
    fn job_removed(
        &self,
        id: u32,
        job: OwnedObjectPath,
        unit: String,
        result: String,
    ) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.autark.NetPolicy1",
    default_service = "org.autark.NetPolicy1",
    default_path = "/org/autark/NetPolicy1"
)]
trait NetPolicy {
    fn admit(&self, scope: &str, pid: u32) -> zbus::Result<()>;
}

/// What to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The desktop id (`firefox.desktop`), or for a program with none a name for it. It names the scope.
    pub app: String,
    /// The program and its arguments, `argv[0]` being the program to find on `PATH`.
    pub argv: Vec<OsString>,
    /// The whole environment of the app, or `None` for this process's own.
    pub env: Option<Vec<(OsString, OsString)>>,
    /// The folder to start in, or `None` for this process's own.
    pub cwd: Option<PathBuf>,
}

impl Request {
    /// A program and its arguments, in this process's environment and folder, named after the program (the base name
    /// of `argv[0]`) for the scope.
    pub fn program<I, S>(argv: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        let argv: Vec<OsString> = argv.into_iter().map(Into::into).collect();
        let app = argv
            .first()
            .and_then(|program| std::path::Path::new(program).file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            app,
            argv,
            env: None,
            cwd: None,
        }
    }
}

/// How long [`launch`] waits on each step, and the limits the scope is made with.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// For the gate to answer, after which the app starts anyway.
    pub gate_timeout: Duration,
    /// For systemd to have made the scope.
    pub scope_timeout: Duration,
    /// Set on the scope when it is made, before the app runs. None by default.
    pub limits: Limits,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            gate_timeout: Duration::from_secs(2),
            scope_timeout: Duration::from_secs(5),
            limits: Limits::default(),
        }
    }
}

/// Resource limits on an app's scope, as systemd's resource-control properties of the same names. Each is a cgroup v2
/// controller file (`memory.max`, `memory.high`, `pids.max`, `cpu.weight`), so none needs BPF or seccomp. A fork bomb
/// stops at `tasks_max` and an app that eats memory is held at `memory_high` and killed at `memory_max`, inside its own
/// scope, so the desktop stays up. The app cannot raise them: it would need the user manager on the session bus, or
/// write access to its cgroup, and a sandboxed one has neither.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    /// `MemoryMax=`, in bytes.
    pub memory_max: Option<u64>,
    /// `MemoryHigh=`, in bytes.
    pub memory_high: Option<u64>,
    /// `MemorySwapMax=`, in bytes; 0 for none. Without it an app at `memory_max` is swapped out (to zram here)
    /// instead of killed.
    pub memory_swap_max: Option<u64>,
    /// `TasksMax=`, processes and threads.
    pub tasks_max: Option<u64>,
    /// `CPUWeight=`, 1 to 10000 (100 is everyone else's).
    pub cpu_weight: Option<u64>,
}

impl Limits {
    /// Sets one limit from its command-line flag: `--memory-max`, `--memory-high` and `--memory-swap-max` take bytes
    /// with an optional `K`, `M`, `G` or `T` (powers of 1024, as systemd reads them; swap may be 0), `--tasks-max` and
    /// `--cpu-weight` a number.
    pub fn set(&mut self, flag: &str, value: &str) -> Result<(), String> {
        let zero = flag == "--memory-swap-max";
        let number = |text: &str| -> Result<u64, String> {
            text.parse::<u64>()
                .ok()
                .filter(|number| *number > 0 || zero)
                .ok_or_else(|| format!("{flag} {value}: not a number above 0"))
        };
        let bytes = || -> Result<u64, String> {
            let (digits, shift) = match value.char_indices().last() {
                Some((at, 'K')) => (&value[..at], 10),
                Some((at, 'M')) => (&value[..at], 20),
                Some((at, 'G')) => (&value[..at], 30),
                Some((at, 'T')) => (&value[..at], 40),
                _ => (value, 0),
            };
            number(digits)?
                .checked_mul(1 << shift)
                .ok_or_else(|| format!("{flag} {value}: too large"))
        };
        match flag {
            "--memory-max" => self.memory_max = Some(bytes()?),
            "--memory-high" => self.memory_high = Some(bytes()?),
            "--memory-swap-max" => self.memory_swap_max = Some(bytes()?),
            "--tasks-max" => self.tasks_max = Some(number(value)?),
            "--cpu-weight" => match number(value)? {
                weight @ 1..=10_000 => self.cpu_weight = Some(weight),
                _ => return Err(format!("{flag} {value}: from 1 to 10000")),
            },
            _ => return Err(format!("{flag}: not a limit")),
        }
        Ok(())
    }

    /// The limits that are set, as `StartTransientUnit` properties.
    fn properties(&self) -> Vec<(&'static str, Value<'static>)> {
        [
            ("MemoryMax", self.memory_max),
            ("MemoryHigh", self.memory_high),
            ("MemorySwapMax", self.memory_swap_max),
            ("TasksMax", self.tasks_max),
            ("CPUWeight", self.cpu_weight),
        ]
        .into_iter()
        .filter_map(|(name, value)| value.map(|value| (name, Value::from(value))))
        .collect()
    }
}

/// What the gate said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    /// No gate on the bus: the app started at once.
    Absent,
    /// The gate answered and the app started.
    Confirmed,
    /// The gate answered with an error (its text), and the app started.
    Failed(String),
    /// The gate did not answer in time, and the app started.
    TimedOut,
}

/// An app that is running in its scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launched {
    pub pid: u32,
    /// The unit name, which [`parse_scope_name`] reads.
    pub scope: String,
    pub gate: Gate,
}

#[derive(Debug)]
pub enum Error {
    /// The request has no program.
    Empty,
    /// No such program on `PATH`.
    NotFound(OsString),
    Spawn(std::io::Error),
    Bus(zbus::Error),
    /// The scope's job ended with something other than `done`.
    Job(String),
    /// systemd did not finish making the scope in time.
    ScopeTimeout,
    Resume(std::io::Error),
    /// GIO could not start an app that is not put in a scope.
    Gio(glib::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "nothing to run"),
            Self::NotFound(program) => write!(f, "{}: not found", program.to_string_lossy()),
            Self::Spawn(err) => write!(f, "starting it: {err}"),
            Self::Bus(err) => write!(f, "systemd: {err}"),
            Self::Job(result) => write!(f, "systemd could not make the scope ({result})"),
            Self::ScopeTimeout => write!(f, "systemd did not make the scope in time"),
            Self::Resume(err) => write!(f, "letting it run: {err}"),
            Self::Gio(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<zbus::Error> for Error {
    fn from(err: zbus::Error) -> Self {
        Self::Bus(err)
    }
}

/// The two buses `launch` talks to.
#[derive(Clone)]
pub struct Buses {
    /// The user's session bus, where the user manager is `org.freedesktop.systemd1`.
    pub user: zbus::Connection,
    /// The system bus, for the gate; `None` when there is none to reach.
    pub system: Option<zbus::Connection>,
}

static SHARED_USER: Mutex<Option<zbus::Connection>> = Mutex::new(None);
static SHARED_SYSTEM: Mutex<Option<zbus::Connection>> = Mutex::new(None);

impl Buses {
    /// New connections.
    pub async fn connect() -> Result<Self, Error> {
        Ok(Self {
            user: zbus::Connection::session().await?,
            system: zbus::Connection::system().await.ok(),
        })
    }

    /// The connections this process keeps for its launches, made on the first call. Connecting takes a few
    /// milliseconds and a thread, which a launcher that opens an app per click should not pay each time. The system bus
    /// is tried again until it connects, as a machine without one is not an error.
    pub async fn shared() -> Result<Self, Error> {
        let kept = SHARED_USER.lock().unwrap().clone();
        let user = match kept {
            Some(user) => user,
            None => {
                let user = zbus::Connection::session().await?;
                *SHARED_USER.lock().unwrap() = Some(user.clone());
                user
            }
        };
        let kept = SHARED_SYSTEM.lock().unwrap().clone();
        let system = match kept {
            Some(system) => Some(system),
            None => {
                let system = zbus::Connection::system().await.ok();
                *SHARED_SYSTEM.lock().unwrap() = system.clone();
                system
            }
        };
        Ok(Self { user, system })
    }

    /// Drops the kept connections, for the next [`Buses::shared`] to make new ones (the bus was restarted).
    pub fn forget_shared() {
        *SHARED_USER.lock().unwrap() = None;
        *SHARED_SYSTEM.lock().unwrap() = None;
    }
}

/// Starts `request` in a scope of its own, on the connections this process keeps. See [`launch_on`].
///
/// A failure to talk to the bus, which a restarted session bus causes for the kept connections, is tried once more on
/// new ones; the app has not been started at that point.
pub async fn launch(request: &Request) -> Result<Launched, Error> {
    launch_with(request, &Options::default()).await
}

/// [`launch`] with `options`: other limits on the scope, say.
pub async fn launch_with(request: &Request, options: &Options) -> Result<Launched, Error> {
    match launch_on(&Buses::shared().await?, request, options).await {
        Err(Error::Bus(_)) => {
            Buses::forget_shared();
            launch_on(&Buses::shared().await?, request, options).await
        }
        done => done,
    }
}

/// Starts `request` in `app-autark-<id>-<random>.scope` under `app.slice`.
///
/// The program starts held: `sh` waits to be told to run, on a pipe that this process holds the other end of, and only
/// then execs it. The scope is made around that `sh` while it waits, so nothing the program starts later can be
/// anywhere else. If a gate is on the system bus it is asked to admit the scope (at most `options.gate_timeout`), and
/// then the program is told to run. A program that cannot be put in a scope is killed, never started outside one, and
/// one whose launcher dies while it waits ends too, as the pipe closes.
///
/// When the returned future is dropped before it ends, the held child is killed too.
pub async fn launch_on(
    buses: &Buses,
    request: &Request,
    options: &Options,
) -> Result<Launched, Error> {
    let program = request.argv.first().ok_or(Error::Empty)?;
    if !has_program(request) {
        return Err(Error::NotFound(program.clone()));
    }
    let child = Stopped::spawn(request)?;
    let scope = name_for(&request.app, &random_suffix());
    put_in_scope(&buses.user, &scope, &request.app, child.pid, options).await?;
    let gate = match &buses.system {
        Some(system) => ask_gate(system, &scope, child.pid, options.gate_timeout).await,
        None => Gate::Absent,
    };
    let pid = child.pid;
    child.resume()?;
    Ok(Launched { pid, scope, gate })
}

/// Whether the program is a file the app will find: a path from its folder, or a name on its `PATH`.
fn has_program(request: &Request) -> bool {
    locate(request, Metadata::is_file).is_some()
}

/// Where the app will find the program, as `sh` would write it: the path it was asked for by, or the first file of that
/// name on the app's `PATH` that `accept` takes. Relative paths are from the app's folder.
fn locate(request: &Request, accept: impl Fn(&Metadata) -> bool) -> Option<PathBuf> {
    let program = request.argv.first()?;
    let path = std::path::Path::new(program);
    let base = request.cwd.clone().unwrap_or_else(|| ".".into());
    let is_it = |found: &PathBuf| base.join(found).metadata().is_ok_and(|file| accept(&file));
    if path.components().count() > 1 || program.as_encoded_bytes().contains(&b'/') {
        return Some(path.to_path_buf()).filter(is_it);
    }
    // `sh` falls back to its own default PATH when the app's environment has none.
    let dirs = match &request.env {
        Some(env) => env
            .iter()
            .find(|(key, _)| key == "PATH")
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into()),
        None => std::env::var_os("PATH").unwrap_or_default(),
    };
    std::env::split_paths(&dirs)
        .map(|dir| dir.join(path))
        .find(is_it)
}

/// A child that waits to be told to run. It is killed when dropped before [`Stopped::resume`].
struct Stopped {
    /// `None` once it has been handed on to be reaped, so that nothing can signal a pid that may be someone else's.
    child: Option<std::process::Child>,
    pid: u32,
    /// What the child reads. Writing `run` lets the program run, and closing it without that stops it.
    gate: Option<std::io::PipeWriter>,
}

/// What the held `sh` runs: wait for `run` on its input, which is the pipe, and exec the program with the input the
/// app is meant to have. No `--` after `exec`: dash has none, so the program is given as [`exec_word`] writes it.
const HOLD: &str = "read go && [ \"$go\" = run ] || exit 1; exec \"$0\" \"$@\" </dev/null";

/// The program as the held `sh` is to be given it. `exec` in bash and busybox reads a word that starts with `-` as an
/// option, and dash has no `--` to end them, so such a program is given as a path that does not start with one.
fn exec_word(request: &Request) -> OsString {
    let program = request.argv.first().cloned().unwrap_or_default();
    if !program.as_encoded_bytes().starts_with(b"-") {
        return program;
    }
    let runs = |file: &Metadata| file.is_file() && file.permissions().mode() & 0o111 != 0;
    // One that cannot be executed is still the file meant, and fails as itself: `./` and the bare name is another file.
    let found = locate(request, runs)
        .or_else(|| locate(request, Metadata::is_file))
        .map_or(program, PathBuf::into_os_string);
    if !found.as_encoded_bytes().starts_with(b"-") {
        return found;
    }
    let mut here = OsString::from("./");
    here.push(found);
    here
}

impl Stopped {
    fn spawn(request: &Request) -> Result<Self, Error> {
        Self::spawn_in(&["sh".as_ref()], request)
    }

    /// As [`Stopped::spawn`], with the `sh` named: `shell` is its program and any words before `-c`.
    fn spawn_in(shell: &[&OsStr], request: &Request) -> Result<Self, Error> {
        let (reader, writer) = std::io::pipe().map_err(Error::Spawn)?;
        let mut command = Command::new(shell[0]);
        command
            .args(&shell[1..])
            .arg("-c")
            .arg(HOLD)
            .arg(exec_word(request))
            .args(request.argv.iter().skip(1))
            .stdin(Stdio::from(reader))
            .process_group(0);
        if let Some(env) = &request.env {
            command.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
        }
        if let Some(cwd) = &request.cwd {
            command.current_dir(cwd);
        }
        let child = command.spawn().map_err(Error::Spawn)?;
        Ok(Self {
            pid: child.id(),
            child: Some(child),
            gate: Some(writer),
        })
    }

    /// Tells the program to run, and hands the child on to be reaped when it ends.
    fn resume(mut self) -> Result<(), Error> {
        let mut gate = self.gate.take().expect("a held child has its gate");
        std::io::Write::write_all(&mut gate, b"run\n").map_err(Error::Resume)?;
        drop(gate);
        if let Some(child) = self.child.take() {
            reap_later(child);
        }
        Ok(())
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Reaps `child` when it ends, on the one thread that does that for the process, so that an app that has ended does not
/// stay a zombie for as long as the launcher runs.
fn reap_later(child: std::process::Child) {
    static REAPER: OnceLock<mpsc::Sender<std::process::Child>> = OnceLock::new();
    let reaper = REAPER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<std::process::Child>();
        let spawned = std::thread::Builder::new()
            .name("autark-reaper".into())
            .spawn(move || {
                let mut running: Vec<std::process::Child> = Vec::new();
                loop {
                    if running.is_empty() {
                        match receiver.recv() {
                            Ok(child) => running.push(child),
                            Err(_) => return,
                        }
                    } else if let Ok(child) = receiver.recv_timeout(Duration::from_millis(500)) {
                        running.push(child);
                    }
                    running.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
                }
            });
        if spawned.is_err() {
            eprintln!("autark launch: no thread to reap apps with");
        }
        sender
    });
    // With no reaper thread the child is dropped, not waited for: it will be a zombie, which is all.
    let _ = reaper.send(child);
}

/// `StartTransientUnit` for the scope with the stopped `pid` and `options.limits`, and waits for the job to finish, for
/// at most `options.scope_timeout`.
async fn put_in_scope(
    user: &zbus::Connection,
    scope: &str,
    app: &str,
    pid: u32,
    options: &Options,
) -> Result<(), Error> {
    let manager = ManagerProxy::new(user).await?;
    // Listening before asking: the job can end before the reply to the call arrives.
    let mut removed = manager.receive_job_removed().await?;
    let description = format!("Autark app {}", app.strip_suffix(".desktop").unwrap_or(app));
    let mut properties = vec![
        ("Description", Value::from(description)),
        ("PIDs", Value::from(vec![pid])),
        ("Slice", Value::from("app.slice")),
        // So that an app that fails does not leave a failed unit behind.
        ("CollectMode", Value::from("inactive-or-failed")),
    ];
    properties.extend(options.limits.properties());
    let steps = async {
        let job = manager
            .start_transient_unit(scope, "fail", &properties, &[])
            .await?;
        while let Some(signal) = removed.next().await {
            let args = signal.args()?;
            if args.job == job {
                return match args.result.as_str() {
                    "done" => Ok(()),
                    other => Err(Error::Job(other.to_string())),
                };
            }
        }
        Err(Error::ScopeTimeout)
    };
    steps
        .or(async {
            Timer::after(options.scope_timeout).await;
            Err(Error::ScopeTimeout)
        })
        .await
}

/// Asks the gate to admit the scope, if there is one.
async fn ask_gate(system: &zbus::Connection, scope: &str, pid: u32, timeout: Duration) -> Gate {
    let ask = async {
        let gate = match NetPolicyProxy::new(system).await {
            Ok(gate) => gate,
            Err(err) => return Gate::Failed(err.to_string()),
        };
        match gate.admit(scope, pid).await {
            Ok(()) => Gate::Confirmed,
            Err(zbus::Error::FDO(err))
                if matches!(
                    *err,
                    zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)
                ) =>
            {
                Gate::Absent
            }
            Err(zbus::Error::MethodError(name, _, _))
                if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                    || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
            {
                Gate::Absent
            }
            Err(err) => Gate::Failed(err.to_string()),
        }
    };
    ask.or(async {
        Timer::after(timeout).await;
        Gate::TimedOut
    })
    .await
}

/// The parts of a desktop entry that decide how its app is started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    /// The file's name, `firefox.desktop`.
    pub id: String,
    /// Where it was read from, for `%k`.
    pub path: Option<PathBuf>,
    pub name: String,
    pub icon: Option<String>,
    pub exec: String,
    pub working_dir: Option<PathBuf>,
    pub terminal: bool,
    pub dbus_activatable: bool,
}

impl Entry {
    /// The entry in the file at `path`, whose name is its id.
    pub fn from_file(path: &std::path::Path) -> Option<Self> {
        let info = gio_unix::DesktopAppInfo::from_filename(path)?;
        Some(Self::from_desktop_info(&info, path.file_name()?.to_str()?))
    }

    /// The keys of `info` that decide how it is started, under the id GIO lists it by (`sub-app.desktop` for a file in
    /// a subfolder of `applications`, which is not its file name).
    pub fn from_desktop_info(info: &gio_unix::DesktopAppInfo, id: &str) -> Self {
        use gio::prelude::AppInfoExt;
        Self {
            id: id.to_string(),
            path: info.filename(),
            name: info.display_name().into(),
            icon: info.string("Icon").map(String::from),
            exec: info.string("Exec").map(String::from).unwrap_or_default(),
            working_dir: info.string("Path").map(|dir| PathBuf::from(dir.as_str())),
            terminal: info.boolean("Terminal"),
            dbus_activatable: info.boolean("DBusActivatable"),
        }
    }

    /// The entry of an app from GIO's list: GIO's own desktop entry for it, or for any other kind of app what it knows
    /// of it.
    pub fn from_app_info(app: &gio::AppInfo) -> Self {
        use gio::prelude::{AppInfoExt, Cast};
        let id = app.id().map(String::from).unwrap_or_default();
        let desktop = app
            .downcast_ref::<gio_unix::DesktopAppInfo>()
            .cloned()
            .or_else(|| gio_unix::DesktopAppInfo::new(&id));
        if let Some(info) = desktop {
            return Self::from_desktop_info(&info, &id);
        }
        let exec = app.commandline().map(|c| c.to_string_lossy().into_owned());
        Self {
            id,
            name: app.display_name().into(),
            exec: exec.unwrap_or_default(),
            ..Self::default()
        }
    }

    /// Why this entry cannot be put in a scope by [`Entry::requests`], if it cannot.
    ///
    /// A `Terminal=true` entry runs inside a terminal emulator that GIO picks, and a `DBusActivatable=true` one is
    /// started by the session's D-Bus service, which is not our child: both are started by GIO as before.
    pub fn unscoped_reason(&self) -> Option<&'static str> {
        if self.terminal {
            Some("it runs in a terminal")
        } else if self.dbus_activatable {
            Some("it is started over D-Bus")
        } else if self.exec.trim().is_empty() {
            Some("it has no command")
        } else {
            None
        }
    }

    /// What to run for this entry with `uris`: one request, or one for each URI when the command takes only one.
    pub fn requests(
        &self,
        uris: &[String],
        env: Option<Vec<(OsString, OsString)>>,
    ) -> Result<Vec<Request>, Error> {
        let commands = expand_exec(self, uris).ok_or(Error::Empty)?;
        let app = if self.id.is_empty() {
            let program = commands.first().and_then(|argv| argv.first());
            let base = program.and_then(|p| std::path::Path::new(p).file_name());
            base.map(|b| b.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            self.id.clone()
        };
        Ok(commands
            .into_iter()
            .map(|argv| Request {
                app: app.clone(),
                argv: argv.into_iter().map(OsString::from).collect(),
                env: env.clone(),
                cwd: self.working_dir.clone(),
            })
            .collect())
    }
}

/// A URI as a command-line argument: the path for a `file:` URI, the URI itself otherwise.
fn as_argument(uri: &str) -> String {
    match glib::filename_from_uri(uri) {
        Ok((path, _)) => path.to_string_lossy().into_owned(),
        Err(_) => uri.to_string(),
    }
}

/// The commands for an `Exec` line, with its field codes filled in (Desktop Entry Specification, "The Exec key").
///
/// `%F` and `%U` take all the URIs, `%f` and `%u` one, so with several URIs the latter give one command for each.
/// `%f` and `%F` get a path for a `file:` URI and the URI otherwise. `%i`, `%c` and `%k` are the icon, the name and the
/// file; `%%` is a `%`; the deprecated codes are dropped. `None` when the line cannot be split into words.
pub fn expand_exec(entry: &Entry, uris: &[String]) -> Option<Vec<Vec<String>>> {
    let words: Vec<String> = glib::shell_parse_argv(&entry.exec)
        .ok()?
        .into_iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let takes_list = words.iter().any(|w| w.contains("%F") || w.contains("%U"));
    let takes_one = words.iter().any(|w| w.contains("%f") || w.contains("%u"));
    let rounds: Vec<Option<&String>> = if takes_list || !takes_one || uris.is_empty() {
        vec![None]
    } else {
        uris.iter().map(Some).collect()
    };
    let mut commands = Vec::new();
    for one in rounds {
        let mut argv = Vec::new();
        for word in &words {
            match word.as_str() {
                "%F" | "%U" => {
                    argv.extend(uris.iter().map(|uri| {
                        if word == "%F" {
                            as_argument(uri)
                        } else {
                            uri.clone()
                        }
                    }));
                    continue;
                }
                "%i" => {
                    if let Some(icon) = &entry.icon {
                        argv.push("--icon".to_string());
                        argv.push(icon.clone());
                    }
                    continue;
                }
                _ => {}
            }
            let mut out = String::new();
            let mut chars = word.chars();
            let mut had_code = false;
            while let Some(c) = chars.next() {
                if c != '%' {
                    out.push(c);
                    continue;
                }
                had_code = true;
                match chars.next() {
                    Some('%') => out.push('%'),
                    Some('f') => out.push_str(&one.map(|u| as_argument(u)).unwrap_or_default()),
                    Some('u') => out.push_str(one.map(String::as_str).unwrap_or_default()),
                    Some('c') => out.push_str(&entry.name),
                    Some('k') => out.push_str(
                        &entry
                            .path
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    ),
                    Some(_) | None => {}
                }
            }
            if !(out.is_empty() && had_code) {
                argv.push(out);
            }
        }
        if !argv.is_empty() {
            commands.push(argv);
        }
    }
    (!commands.is_empty()).then_some(commands)
}

/// How an app from GIO's list was started.
#[derive(Debug)]
pub enum Started {
    /// Each in its own scope.
    Scoped(Vec<Launched>),
    /// By GIO as before, outside a scope, for the reason given.
    Unscoped(&'static str),
}

/// Starts `app` with `uris` in its own scope, as [`launch`] does, with the environment of `context` (the startup
/// notification, the activation token) when there is one, and on the graphics card unless the owner turned it off
/// (see [`graphics`]). Entries that cannot be scoped are started by GIO (see [`Entry::unscoped_reason`]).
pub async fn launch_app(
    app: &gio::AppInfo,
    uris: &[&str],
    context: Option<&gio::AppLaunchContext>,
) -> Result<Started, Error> {
    launch_app_on(None, app, uris, context).await
}

/// [`launch_app`] on `buses`, or on the connections this process keeps.
async fn launch_app_on(
    buses: Option<&Buses>,
    app: &gio::AppInfo,
    uris: &[&str],
    context: Option<&gio::AppLaunchContext>,
) -> Result<Started, Error> {
    use gio::prelude::{AppInfoExt, AppLaunchContextExt};
    let entry = Entry::from_app_info(app);
    let card = graphics::on_card(&entry.id);
    if let Some(reason) = entry.unscoped_reason() {
        let context = context.cloned().unwrap_or_else(gio::AppLaunchContext::new);
        graphics::with_context(&context, card, || app.launch_uris(uris, Some(&context)))
            .map_err(Error::Gio)?;
        return Ok(Started::Unscoped(reason));
    }
    // Asking for the startup id is what makes the compositor's activation token appear in the context's environment. GIO
    // gives the app the id as both `DESKTOP_STARTUP_ID` and `XDG_ACTIVATION_TOKEN`, and so does this.
    let startup_id = context.and_then(|context| context.startup_notify_id(Some(app), &[]));
    let env = context.map(|context| {
        let mut env = context_environment(context);
        if let Some(id) = &startup_id {
            for key in ["DESKTOP_STARTUP_ID", "XDG_ACTIVATION_TOKEN"] {
                env.retain(|(name, _)| name != key);
                env.push((key.into(), id.as_str().into()));
            }
        }
        env
    });
    let uris: Vec<String> = uris.iter().map(|uri| uri.to_string()).collect();
    let started = async {
        let mut launched = Vec::new();
        for request in requests_on(&entry, &uris, env, card)? {
            launched.push(match buses {
                Some(buses) => launch_on(buses, &request, &Options::default()).await?,
                None => launch(&request).await?,
            });
        }
        Ok(Started::Scoped(launched))
    }
    .await;
    if started.is_err()
        && let (Some(context), Some(id)) = (context, &startup_id)
    {
        // So that the compositor does not show the app as starting for ever.
        context.launch_failed(id);
    }
    started
}

/// The entry's requests, each to start on the graphics card or off it (see [`graphics`]).
fn requests_on(
    entry: &Entry,
    uris: &[String],
    env: Option<Vec<(OsString, OsString)>>,
    card: bool,
) -> Result<Vec<Request>, Error> {
    let mut requests = entry.requests(uris, env)?;
    for request in &mut requests {
        graphics::prepare(request, card);
    }
    Ok(requests)
}

/// The app that opens `uri`: the default for its content type if it is a file, else for its scheme.
pub fn handler_for_uri(uri: &str) -> Option<gio::AppInfo> {
    use gio::prelude::FileExt;
    let (scheme, _) = uri.split_once(':')?;
    if scheme.eq_ignore_ascii_case("file") {
        let info = gio::File::for_uri(uri)
            .query_info(
                "standard::content-type",
                gio::FileQueryInfoFlags::NONE,
                gio::Cancellable::NONE,
            )
            .ok()?;
        gio::AppInfo::default_for_type(info.content_type()?.as_str(), false)
    } else {
        gio::AppInfo::default_for_uri_scheme(scheme)
    }
}

/// Opens `uri` with its default app, in that app's scope. With no default app GIO is left to try, outside a scope.
pub async fn open_uri(
    uri: &str,
    context: Option<&gio::AppLaunchContext>,
) -> Result<Started, Error> {
    match handler_for_uri(uri) {
        Some(app) => launch_app(&app, &[uri], context).await,
        None => {
            gio::AppInfo::launch_default_for_uri(uri, context).map_err(Error::Gio)?;
            Ok(Started::Unscoped("it has no default app"))
        }
    }
}

/// For a GTK tool's click handler: starts `app` from the main loop and prints a failure as `<who>: opening <name>: ...`.
pub fn launch_app_later(
    who: &'static str,
    app: &gio::AppInfo,
    context: &impl gio::prelude::IsA<gio::AppLaunchContext>,
) {
    use gio::prelude::{AppInfoExt, Cast};
    let (app, context) = (
        app.clone(),
        context.clone().upcast::<gio::AppLaunchContext>(),
    );
    glib::spawn_future_local(async move {
        if let Err(err) = launch_app(&app, &[], Some(&context)).await {
            eprintln!("{who}: opening {}: {err}", app.display_name());
            tell_failure(&app.display_name(), &err.to_string()).await;
        }
    });
}

/// [`launch_app_later`] for [`open_uri`].
pub fn open_uri_later(
    who: &'static str,
    uri: &str,
    context: &impl gio::prelude::IsA<gio::AppLaunchContext>,
) {
    use gio::prelude::Cast;
    let (uri, context) = (
        uri.to_string(),
        context.clone().upcast::<gio::AppLaunchContext>(),
    );
    glib::spawn_future_local(async move {
        if let Err(err) = open_uri(&uri, Some(&context)).await {
            eprintln!("{who}: opening {uri}: {err}");
            tell_failure(&uri, &err.to_string()).await;
        }
    });
}

/// [`Request::program`] for a program started by its name, on the graphics card or off it as that app's switch says.
pub fn named_program<I, S>(argv: I) -> Request
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut request = Request::program(argv);
    let name = request.app.clone();
    graphics::prepare_named(&mut request, &name);
    request
}

/// For a GTK tool's click handler: runs `argv` (a program on the `PATH` and its arguments) in a scope of its own, from the
/// main loop, and prints a failure as `<who>: starting <program>: ...`. For the tools' own companions (Settings, Notes,
/// Files) that are started by name with arguments, as no desktop entry takes those.
pub fn run_later(who: &'static str, argv: &[&str]) {
    let request = named_program(argv);
    glib::spawn_future_local(async move {
        if let Err(err) = launch(&request).await {
            eprintln!("{who}: starting {}: {err}", request.app);
            tell_failure(&request.app, &err.to_string()).await;
        }
    });
}

/// The notice for an app that could not be started: its name, and why.
pub fn failure_notice(name: &str, why: &str) -> (String, String) {
    (format!("{name} could not be opened"), why.to_owned())
}

/// Tells the user, in a notification, that `name` could not be started and why; it used to go only to a log no one reads.
async fn tell_failure(name: &str, why: &str) {
    let (summary, body) = failure_notice(name, why);
    let sent = async {
        let connection = zbus::Connection::session().await?;
        let hints: std::collections::HashMap<&str, zbus::Variant<'_>> = Default::default();
        connection
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "Autark",
                    0u32,
                    "dialog-error",
                    summary.as_str(),
                    body.as_str(),
                    Vec::<&str>::new(),
                    hints,
                    -1i32,
                ),
            )
            .await
            .map(drop)
    };
    if let Err(err) = sent.await {
        eprintln!("autark launch: telling that {name} did not start: {err}");
    }
}

fn context_environment(context: &gio::AppLaunchContext) -> Vec<(OsString, OsString)> {
    use gio::prelude::AppLaunchContextExt;
    use std::os::unix::ffi::OsStrExt;
    context
        .environment()
        .into_iter()
        .filter_map(|pair| {
            let bytes = pair.as_bytes();
            let at = bytes.iter().position(|b| *b == b'=')?;
            Some((
                OsString::from(std::ffi::OsStr::from_bytes(&bytes[..at])),
                OsString::from(std::ffi::OsStr::from_bytes(&bytes[at + 1..])),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_that_cannot_start_is_named_with_why() {
        let (summary, body) = failure_notice("Figma", "no such file");
        assert_eq!(summary, "Figma could not be opened");
        assert_eq!(body, "no such file");
    }

    #[test]
    fn a_scope_is_named_after_the_launcher_and_the_desktop_id_without_its_suffix() {
        assert_eq!(
            name_for("firefox.desktop", "1a2b3c4d"),
            "app-autark-firefox-1a2b3c4d.scope"
        );
        assert_eq!(
            name_for("org.gnome.Calculator.desktop", "00ff00ff"),
            "app-autark-org.gnome.Calculator-00ff00ff.scope"
        );
    }

    #[test]
    fn dashes_in_the_desktop_id_are_escaped_so_the_name_splits_unambiguously() {
        assert_eq!(
            name_for("ubuntu-firefox.desktop", "ab12cd34"),
            "app-autark-ubuntu\\x2dfirefox-ab12cd34.scope"
        );
    }

    #[test]
    fn an_id_with_no_suffix_and_odd_characters_makes_a_valid_unit_name() {
        assert_eq!(
            name_for("my app", "00000001"),
            "app-autark-my\\x20app-00000001.scope"
        );
        // A leading dot would make a hidden unit name; systemd escapes it.
        assert_eq!(
            name_for(".hidden.desktop", "00000001"),
            "app-autark-\\x2ehidden-00000001.scope"
        );
        assert_eq!(
            name_for("a/b.desktop", "00000001"),
            "app-autark-a\\x2fb-00000001.scope"
        );
    }

    #[test]
    fn a_scope_name_reads_back_to_its_app_and_random_part() {
        for id in [
            "firefox",
            "ubuntu-firefox",
            "org.gnome.Calculator",
            "my app",
            ".hidden",
            "dash-and_under.score",
            "ünïcode",
        ] {
            let unit = name_for(&format!("{id}.desktop"), "c0ffee00");
            assert_eq!(
                parse_scope_name(&unit),
                Some(ScopeName {
                    app: id.to_string(),
                    random: "c0ffee00".to_string()
                }),
                "{unit}"
            );
        }
    }

    #[test]
    fn other_units_are_not_ours() {
        for unit in [
            "app-gnome-firefox-1234abcd.scope",
            "app-autark-firefox-1234abcd.service",
            "app-autark-firefox.scope",
            "app-autark--1234abcd.scope",
            "session-1.scope",
            "app-autark-firefox-.scope",
            "",
        ] {
            assert_eq!(parse_scope_name(unit), None, "{unit}");
        }
    }

    /// The firewall trusts what the parser returns, so it takes only the names `name_for` makes.
    #[test]
    fn a_name_that_name_for_would_not_make_is_not_read() {
        for unit in [
            // The random part is eight lowercase hex digits and nothing else.
            "app-autark-firefox-1a2b.scope",
            "app-autark-firefox-1a2b3c4d5.scope",
            "app-autark-firefox-1A2B3C4D.scope",
            "app-autark-firefox-1a2b3c4g.scope",
            // Escaped where `name_for` would not escape, and not escaped where it would.
            "app-autark-fire\\x66ox-1a2b3c4d.scope",
            "app-autark-FIRE\\X66ox-1a2b3c4d.scope",
            "app-autark-.hidden-1a2b3c4d.scope",
            "app-autark-my app-1a2b3c4d.scope",
            // Not valid UTF-8 once unescaped, or cut short.
            "app-autark-\\xff-1a2b3c4d.scope",
            "app-autark-a\\x2-1a2b3c4d.scope",
            // `.desktop` is stripped by `name_for`, so an id that still has it was not made by it.
            "app-autark-firefox.desktop-1a2b3c4d.scope",
        ] {
            assert_eq!(parse_scope_name(unit), None, "{unit}");
        }
    }

    #[test]
    fn a_very_long_id_is_cut_with_a_hash_to_fit_a_unit_name_and_still_reads_back() {
        let long = format!("{}.desktop", "very-long-id-é".repeat(60));
        let other = format!("{}x.desktop", "very-long-id-é".repeat(60));
        let unit = name_for(&long, "0a0b0c0d");
        assert!(unit.len() <= 255, "{}", unit.len());
        assert!(unit.starts_with("app-autark-very\\x2dlong"), "{unit}");
        let read = parse_scope_name(&unit).unwrap();
        assert_eq!(read.random, "0a0b0c0d");
        // What it reads is the shortened id, and that makes the same name.
        assert_eq!(name_for(&read.app, "0a0b0c0d"), unit);
        // Two long ids that differ only at the end do not share a name.
        assert_ne!(name_for(&other, "0a0b0c0d"), unit);
        // The same id always gives the same name, so that M6-03 can key on it.
        assert_eq!(name_for(&long, "0a0b0c0d"), unit);
        // A short id is left alone.
        assert_eq!(
            name_for("firefox.desktop", "0a0b0c0d").len(),
            "app-autark-firefox-0a0b0c0d.scope".len()
        );
    }

    // ---- Against a fake systemd and a fake gate ----

    use rustix::process::Pid;
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;
    use zbus::object_server::SignalEmitter;

    /// What the fakes saw, in order, and whether the program had already run when they saw it.
    type Log = Arc<Mutex<Vec<String>>>;

    fn note(log: &Log, text: String) {
        log.lock().unwrap().push(text);
    }

    struct FakeManager {
        log: Log,
        mark: PathBuf,
        /// The `result` the fake reports for the job.
        result: &'static str,
        /// Whether to end the job before replying to the call, as a fast systemd can.
        early: bool,
    }

    #[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
    impl FakeManager {
        async fn start_transient_unit(
            &self,
            name: String,
            mode: String,
            properties: Vec<(String, zbus::OwnedVariant)>,
            _aux: Vec<(String, Vec<(String, zbus::OwnedVariant)>)>,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> zbus::fdo::Result<OwnedObjectPath> {
            let property = |key: &str| {
                properties
                    .iter()
                    .find(|(name, _)| name == key)
                    .map(|(_, value)| format!("{value:?}"))
                    .unwrap_or_default()
            };
            note(
                &self.log,
                format!(
                    "scope {name} mode={mode} slice={} pids={}{} ran={}",
                    property("Slice"),
                    property("PIDs"),
                    [
                        "MemoryMax",
                        "MemoryHigh",
                        "MemorySwapMax",
                        "TasksMax",
                        "CPUWeight"
                    ]
                    .iter()
                    .filter(|key| properties.iter().any(|(name, _)| name == *key))
                    .map(|key| format!(" {key}={}", property(key)))
                    .collect::<String>(),
                    self.mark.exists()
                ),
            );
            let job = OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/7").unwrap();
            if !self.early {
                let emitter = emitter.to_owned();
                let (job, name, result) = (job.clone(), name.clone(), self.result);
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(20));
                    let _ = futures_lite::future::block_on(Self::job_removed(
                        &emitter,
                        7,
                        job.as_ref(),
                        &name,
                        result,
                    ));
                });
            } else {
                Self::job_removed(&emitter, 7, job.as_ref(), &name, self.result).await?;
            }
            Ok(job)
        }

        #[zbus(signal)]
        async fn job_removed(
            emitter: &SignalEmitter<'_>,
            id: u32,
            job: zbus::ObjectPath<'_>,
            unit: &str,
            result: &str,
        ) -> zbus::Result<()>;
    }

    #[derive(Clone, Copy)]
    enum GateMode {
        Reply(Duration),
        Never,
        Error,
        NoOwner,
    }

    struct FakeGate {
        log: Log,
        mark: PathBuf,
        mode: GateMode,
    }

    #[zbus::interface(name = "org.autark.NetPolicy1")]
    impl FakeGate {
        async fn admit(&self, scope: String, pid: u32) -> zbus::fdo::Result<()> {
            note(
                &self.log,
                format!("admit {scope} pid={pid} ran={}", self.mark.exists()),
            );
            match self.mode {
                GateMode::Reply(wait) => {
                    async_io::Timer::after(wait).await;
                    note(&self.log, format!("replied ran={}", self.mark.exists()));
                    Ok(())
                }
                GateMode::Never => std::future::pending().await,
                GateMode::Error => Err(zbus::fdo::Error::Failed("no policy store".into())),
                GateMode::NoOwner => Err(zbus::fdo::Error::ServiceUnknown(
                    "org.autark.NetPolicy1".into(),
                )),
            }
        }
    }

    /// A connection to a peer that serves `iface` at `path`, with the serving end to keep alive.
    async fn serve<I: zbus::object_server::Interface>(
        path: &str,
        iface: I,
    ) -> (zbus::Connection, zbus::Connection) {
        let (a, b) = UnixStream::pair().unwrap();
        let server = zbus::connection::Builder::unix_stream(b)
            .server(zbus::Guid::generate())
            .p2p()
            .serve_at(path, iface)
            .build();
        let client = zbus::connection::Builder::unix_stream(a).p2p().build();
        let (server, client) = futures_lite::future::zip(server, client).await;
        (client.unwrap(), server.unwrap())
    }

    struct Rig {
        buses: Buses,
        log: Log,
        dir: PathBuf,
        mark: PathBuf,
        _servers: Vec<zbus::Connection>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn rig(name: &str, gate: Option<GateMode>, result: &'static str, early: bool) -> Rig {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("launch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mark = dir.join("ran");
        let log = Log::default();
        let manager = FakeManager {
            log: log.clone(),
            mark: mark.clone(),
            result,
            early,
        };
        let (user, user_server) = serve("/org/freedesktop/systemd1", manager).await;
        let mut servers = vec![user_server];
        let system = match gate {
            Some(mode) => {
                let gate = FakeGate {
                    log: log.clone(),
                    mark: mark.clone(),
                    mode,
                };
                let (system, server) = serve("/org/autark/NetPolicy1", gate).await;
                servers.push(server);
                Some(system)
            }
            None => None,
        };
        Rig {
            buses: Buses { user, system },
            log,
            dir,
            mark,
            _servers: servers,
        }
    }

    /// Writes `hi` to the mark file.
    fn writes_mark(rig: &Rig) -> Request {
        Request {
            app: "ubuntu-firefox.desktop".into(),
            argv: ["sh", "-c", "echo hi > \"$0\"", rig.mark.to_str().unwrap()]
                .map(OsString::from)
                .into(),
            env: None,
            cwd: None,
        }
    }

    fn run(rig: &Rig, request: &Request, gate_timeout_ms: u64) -> Result<Launched, Error> {
        run_limited(rig, request, gate_timeout_ms, Limits::default())
    }

    fn run_limited(
        rig: &Rig,
        request: &Request,
        gate_timeout_ms: u64,
        limits: Limits,
    ) -> Result<Launched, Error> {
        let options = Options {
            gate_timeout: Duration::from_millis(gate_timeout_ms),
            scope_timeout: Duration::from_secs(5),
            limits,
        };
        futures_lite::future::block_on(launch_on(&rig.buses, request, &options))
    }

    fn appears(path: &Path) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if path.exists() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn logged(rig: &Rig) -> Vec<String> {
        rig.log.lock().unwrap().clone()
    }

    #[test]
    fn with_no_gate_the_app_is_put_in_its_scope_and_then_runs() {
        let rig = futures_lite::future::block_on(rig("nogate", None, "done", false));
        let request = writes_mark(&rig);
        let launched = run(&rig, &request, 1000).unwrap();
        assert_eq!(launched.gate, Gate::Absent);
        assert!(appears(&rig.mark), "the app never ran");
        let log = logged(&rig);
        assert_eq!(log.len(), 1, "{log:?}");
        // It was stopped when systemd was asked for the scope: nothing it does can start outside the scope.
        assert!(
            log[0].starts_with("scope app-autark-ubuntu\\x2dfirefox-"),
            "{log:?}"
        );
        assert!(log[0].contains(".scope mode=fail"), "{log:?}");
        assert!(log[0].contains("app.slice"), "{log:?}");
        assert!(log[0].contains(&launched.pid.to_string()), "{log:?}");
        assert!(log[0].ends_with("ran=false"), "{log:?}");
        let name = parse_scope_name(&launched.scope).unwrap();
        assert_eq!(name.app, "ubuntu-firefox");
    }

    #[test]
    fn a_job_that_ends_before_the_call_returns_is_not_missed() {
        let rig = futures_lite::future::block_on(rig("early", None, "done", true));
        let request = writes_mark(&rig);
        run(&rig, &request, 1000).unwrap();
        assert!(appears(&rig.mark));
    }

    #[test]
    fn with_a_gate_the_app_waits_for_its_answer_and_then_runs() {
        let wait = Duration::from_millis(300);
        let rig =
            futures_lite::future::block_on(rig("gate", Some(GateMode::Reply(wait)), "done", false));
        let request = writes_mark(&rig);
        let started = Instant::now();
        let launched = run(&rig, &request, 5000).unwrap();
        assert!(started.elapsed() >= wait, "{:?}", started.elapsed());
        assert_eq!(launched.gate, Gate::Confirmed);
        assert!(appears(&rig.mark));
        let log = logged(&rig);
        assert_eq!(log.len(), 3, "{log:?}");
        assert!(log[0].starts_with("scope "), "{log:?}");
        // The gate is asked about the scope that was made, after it was made, and the app stayed stopped until it answered.
        assert_eq!(
            log[1],
            format!("admit {} pid={} ran=false", launched.scope, launched.pid),
            "{log:?}"
        );
        assert_eq!(log[2], "replied ran=false", "{log:?}");
    }

    #[test]
    fn a_gate_that_does_not_answer_is_waited_for_only_so_long() {
        let rig = futures_lite::future::block_on(rig("slow", Some(GateMode::Never), "done", false));
        let request = writes_mark(&rig);
        let started = Instant::now();
        let launched = run(&rig, &request, 200).unwrap();
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(200), "{waited:?}");
        assert!(waited < Duration::from_secs(3), "{waited:?}");
        assert_eq!(launched.gate, Gate::TimedOut);
        assert!(appears(&rig.mark));
    }

    #[test]
    fn a_gate_that_fails_does_not_keep_the_app_from_running() {
        let rig =
            futures_lite::future::block_on(rig("broken", Some(GateMode::Error), "done", false));
        let request = writes_mark(&rig);
        let launched = run(&rig, &request, 1000).unwrap();
        assert!(
            matches!(launched.gate, Gate::Failed(_)),
            "{:?}",
            launched.gate
        );
        assert!(appears(&rig.mark));
    }

    #[test]
    fn a_system_bus_with_nobody_serving_the_gate_name_counts_as_no_gate() {
        let rig =
            futures_lite::future::block_on(rig("noowner", Some(GateMode::NoOwner), "done", false));
        let request = writes_mark(&rig);
        let launched = run(&rig, &request, 1000).unwrap();
        assert_eq!(launched.gate, Gate::Absent);
        assert!(appears(&rig.mark));
    }

    /// The pid the fake systemd was asked to put in the scope. The line holds the variant's debug form,
    /// `pids=OwnedVariant(Array(Array { elements: [U32(1103382)], … }))`: the number is the one inside `U32(…)`,
    /// not the 32 of the type's name.
    fn pid_in(line: &str) -> i32 {
        let rest = &line[line.find("pids=").unwrap()..];
        let rest = &rest[rest.find("U32(").expect("a pid in the scope request") + 4..];
        let digits: String = rest
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().unwrap()
    }

    fn gone(pid: i32) -> bool {
        let pid = Pid::from_raw(pid).unwrap();
        matches!(
            rustix::process::test_kill_process(pid),
            Err(rustix::io::Errno::SRCH)
        )
    }

    fn becomes_gone(pid: i32) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if gone(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn the_pid_is_read_from_the_scope_request_not_from_its_type() {
        let line = "scope x mode=fail slice=OwnedVariant(Str(\"app.slice\")) pids=OwnedVariant(Array(Array { elements: [U32(1103382)], signature: Array(Dynamic { child: U32 }) })) ran=false";
        assert_eq!(pid_in(line), 1103382);
    }

    #[test]
    fn an_app_whose_scope_cannot_be_made_is_killed_and_never_runs() {
        let rig = futures_lite::future::block_on(rig("failed", None, "failed", false));
        let request = writes_mark(&rig);
        let err = run(&rig, &request, 1000).unwrap_err();
        assert!(
            matches!(err, Error::Job(ref result) if result == "failed"),
            "{err}"
        );
        let pid = pid_in(&logged(&rig)[0]);
        // Killed and reaped, so that its pid is free and nothing can be mistaken for it.
        assert!(gone(pid), "pid {pid} is still there");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!rig.mark.exists());
    }

    #[test]
    fn an_app_that_has_ended_is_reaped() {
        let rig = futures_lite::future::block_on(rig("reaped", None, "done", false));
        let mut request = writes_mark(&rig);
        request.argv = ["sh", "-c", "exit 0"].map(OsString::from).into();
        let launched = run(&rig, &request, 1000).unwrap();
        assert!(
            becomes_gone(i32::try_from(launched.pid).unwrap()),
            "the ended app is still a zombie"
        );
    }

    /// If the launcher goes away before it says "run", the app does not run: the stopped state is the read on a pipe
    /// that the launcher holds the other end of.
    #[test]
    fn an_app_whose_launcher_goes_away_does_not_run() {
        let rig = futures_lite::future::block_on(rig("orphan", None, "done", false));
        let request = writes_mark(&rig);
        let mut stopped = Stopped::spawn(&request).unwrap();
        // What the end of the launcher's process does to the pipe.
        drop(stopped.gate.take());
        let status = stopped.child.as_mut().unwrap().wait().unwrap();
        assert_eq!(status.code(), Some(1));
        assert!(!rig.mark.exists());
    }

    #[test]
    fn a_program_whose_name_starts_with_a_dash_is_a_program_and_not_an_option() {
        let rig = futures_lite::future::block_on(rig("dash", None, "done", false));
        let bin = rig.dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = bin.join("-weird");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho hi > '{}'\n", rig.mark.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let mut request = writes_mark(&rig);
        request.argv = vec!["-weird".into()];
        // The folder is on the PATH the app is given, which is not this process's.
        request.env = Some(vec![(
            "PATH".into(),
            format!("{}:/usr/bin:/bin", bin.display()).into(),
        )]);
        run(&rig, &request, 1000).unwrap();
        assert!(appears(&rig.mark));
    }

    /// The `sh`s to try the held command with, each as its program and the words before `-c`: this system's `sh`, and
    /// dash's and busybox's where they are installed.
    fn shells() -> Vec<Vec<OsString>> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let found = |name: &str| {
            std::env::split_paths(&path)
                .map(|dir| dir.join(name))
                .find(|program| program.is_file())
                .map(PathBuf::into_os_string)
        };
        let mut shells = vec![vec![OsString::from("sh")]];
        shells.extend(found("dash").map(|dash| vec![dash]));
        shells.extend(found("busybox").map(|busybox| vec![busybox, "sh".into()]));
        shells
    }

    /// Runs programs, some with names that start with `-`, through the held command in `shell`, with `env` added, and
    /// checks that each gets its arguments as they are and `/dev/null` to read.
    fn runs_programs_unchanged(name: &str, shell: &[OsString], env: &[(&str, &Path)]) {
        let rig = futures_lite::future::block_on(rig(name, None, "done", false));
        let shell: Vec<&OsStr> = shell.iter().map(OsString::as_os_str).collect();
        let args = ["-n", "--", "-c", "a b", "$HOME", "'q' \"r\"", "*", ""];
        // (the program as asked for, where its file is, the app's PATH)
        for (program, file, path) in [
            ("plain", "bin/plain", "bin"),
            ("-weird", "bin/-weird", "bin"),
            ("--", "bin/--", "bin"),
            ("-rel/prog", "-rel/prog", ""),
            ("-here", "-here", ""),
        ] {
            let file = rig.dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let _ = std::fs::remove_file(&rig.mark);
            std::fs::write(
                &file,
                "#!/bin/sh\n{ printf '%s\\n' \"$@\"; [ /dev/stdin -ef /dev/null ] && echo null; } > ran.tmp && /bin/mv ran.tmp ran\n",
            )
            .unwrap();
            std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
            // An empty entry in PATH is the app's folder.
            let path = if path.is_empty() {
                ":/usr/bin:/bin".to_string()
            } else {
                format!("{}:/usr/bin:/bin", rig.dir.join(path).display())
            };
            let mut vars: Vec<(OsString, OsString)> = vec![("PATH".into(), path.into())];
            vars.extend(env.iter().map(|(k, v)| (k.into(), v.into())));
            let request = Request {
                app: "test".into(),
                argv: std::iter::once(program)
                    .chain(args)
                    .map(OsString::from)
                    .collect(),
                env: Some(vars),
                cwd: Some(rig.dir.clone()),
            };
            Stopped::spawn_in(&shell, &request)
                .unwrap()
                .resume()
                .unwrap();
            assert!(appears(&rig.mark), "{shell:?}: {program} never ran");
            assert_eq!(
                std::fs::read_to_string(&rig.mark).unwrap(),
                format!("{}\nnull\n", args.join("\n")),
                "{shell:?}: {program}"
            );
        }
    }

    #[test]
    fn every_sh_here_runs_a_program_with_its_arguments_unchanged() {
        for (n, shell) in shells().iter().enumerate() {
            runs_programs_unchanged(&format!("sh{n}"), shell, &[]);
        }
    }

    /// dash has no `--` for `exec`, and bash and busybox read a word starting with `-` as an option of it. So the held
    /// command must give `exec` no such word. This needs no dash: bash reads `BASH_ENV` first, and its `exec` there
    /// refuses one.
    #[test]
    fn the_held_command_gives_exec_no_word_that_starts_with_a_dash() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("launch-strict-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let strict = dir.join("strict-exec");
        std::fs::write(
            &strict,
            "exec() { case $1 in -*) echo \"exec: $1: not found\" >&2; exit 127 ;; esac; builtin exec \"$@\"; }\n",
        )
        .unwrap();
        runs_programs_unchanged("strict", &["bash".into()], &[("BASH_ENV", &strict)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The file of that name on the app's `PATH` is what runs, or fails to: never a `./-name` in the app's folder.
    #[test]
    fn a_dash_name_that_cannot_be_executed_does_not_run_the_apps_folders_file() {
        let rig = futures_lite::future::block_on(rig("noexec", None, "done", false));
        let bin = rig.dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("-tool"), "#!/bin/sh\n").unwrap();
        let planted = rig.dir.join("-tool");
        std::fs::write(
            &planted,
            format!("#!/bin/sh\necho hi > '{}'\n", rig.mark.display()),
        )
        .unwrap();
        std::fs::set_permissions(
            &planted,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let mut request = writes_mark(&rig);
        request.argv = vec!["-tool".into()];
        request.env = Some(vec![(
            "PATH".into(),
            format!("{}:/usr/bin:/bin", bin.display()).into(),
        )]);
        request.cwd = Some(rig.dir.clone());
        let mut stopped = Stopped::spawn(&request).unwrap();
        std::io::Write::write_all(&mut stopped.gate.take().unwrap(), b"run\n").unwrap();
        let status = stopped.child.as_mut().unwrap().wait().unwrap();
        assert!(!rig.mark.exists(), "the file in the app's folder ran");
        assert!(!status.success(), "{status}");
    }

    #[test]
    fn a_program_is_looked_for_on_the_path_the_app_will_have() {
        let rig = futures_lite::future::block_on(rig("path", None, "done", false));
        let mut request = writes_mark(&rig);
        request.argv = vec!["only-in-the-apps-path".into()];
        // Not on the PATH of the app: refused before anything starts.
        request.env = Some(vec![("PATH".into(), "/usr/bin:/bin".into())]);
        assert!(matches!(run(&rig, &request, 1000), Err(Error::NotFound(_))));
        // A relative program is found from the app's folder.
        std::fs::write(rig.dir.join("here"), "#!/bin/sh\n").unwrap();
        request.argv = vec!["./here".into()];
        request.cwd = Some(rig.dir.clone());
        assert!(has_program(&request));
        request.cwd = Some("/".into());
        assert!(!has_program(&request));
    }

    #[test]
    fn e16_the_scope_is_made_with_the_limits_asked_for() {
        let rig = futures_lite::future::block_on(rig("limits", None, "done", false));
        let request = writes_mark(&rig);
        let limits = Limits {
            memory_max: Some(4 << 30),
            memory_high: Some(3 << 30),
            memory_swap_max: Some(0),
            tasks_max: Some(256),
            cpu_weight: Some(50),
        };
        run_limited(&rig, &request, 1000, limits).unwrap();
        assert!(appears(&rig.mark));
        let log = logged(&rig);
        // Each is a `t` (u64), as systemd's resource-control properties are.
        for wanted in [
            "MemoryMax=OwnedVariant(U64(4294967296))",
            "MemoryHigh=OwnedVariant(U64(3221225472))",
            "MemorySwapMax=OwnedVariant(U64(0))",
            "TasksMax=OwnedVariant(U64(256))",
            "CPUWeight=OwnedVariant(U64(50))",
        ] {
            assert!(log[0].contains(wanted), "{wanted} not in {log:?}");
        }
        assert!(log[0].ends_with("ran=false"), "{log:?}");
    }

    #[test]
    fn with_no_limits_the_scope_gets_none() {
        let rig = futures_lite::future::block_on(rig("nolimits", None, "done", false));
        run(&rig, &writes_mark(&rig), 1000).unwrap();
        assert!(appears(&rig.mark));
        let log = logged(&rig);
        for key in [
            "MemoryMax",
            "MemoryHigh",
            "MemorySwapMax",
            "TasksMax",
            "CPUWeight",
        ] {
            assert!(!log[0].contains(key), "{log:?}");
        }
        assert_eq!(Options::default().limits, Limits::default());
    }

    #[test]
    fn limits_are_read_from_the_command_line_as_systemd_writes_them() {
        let mut limits = Limits::default();
        assert_eq!(limits.set("--memory-max", "4G"), Ok(()));
        assert_eq!(limits.set("--memory-high", "512M"), Ok(()));
        assert_eq!(limits.set("--tasks-max", "256"), Ok(()));
        assert_eq!(limits.set("--cpu-weight", "50"), Ok(()));
        assert_eq!(limits.set("--memory-swap-max", "0"), Ok(()));
        assert_eq!(
            limits,
            Limits {
                memory_max: Some(4 << 30),
                memory_high: Some(512 << 20),
                memory_swap_max: Some(0),
                tasks_max: Some(256),
                cpu_weight: Some(50),
            }
        );
        assert_eq!(limits.set("--memory-max", "1024"), Ok(()));
        assert_eq!(limits.memory_max, Some(1024));
        assert_eq!(limits.set("--memory-max", "2K"), Ok(()));
        assert_eq!(limits.memory_max, Some(2048));
        assert_eq!(limits.set("--memory-max", "1T"), Ok(()));
        assert_eq!(limits.memory_max, Some(1 << 40));
        for (flag, value) in [
            ("--memory-max", "lots"),
            ("--memory-max", "0"),
            ("--memory-max", "-1G"),
            ("--memory-max", "99999999999T"),
            ("--tasks-max", "0"),
            ("--tasks-max", "4G"),
            ("--cpu-weight", "0"),
            ("--cpu-weight", "10001"),
        ] {
            assert!(limits.set(flag, value).is_err(), "{flag} {value}");
        }
        assert!(limits.set("--other", "1").is_err());
    }

    /// E16 against the real user manager: a fork bomb in a scope with `TasksMax=8` stops at eight tasks, and
    /// `pids.events` counts the refusals. Needs a session bus, so it is run by hand:
    /// `cargo test -p autark-common -- --ignored e16_a_fork_bomb`.
    #[test]
    #[ignore = "needs the real user manager on the session bus"]
    fn e16_a_fork_bomb_in_a_limited_scope_stops_at_its_limit() {
        // Forty sleepers, each its own task; the shell's fork errors are expected.
        let request = Request::program([
            "sh",
            "-c",
            "for i in $(seq 40); do sleep 5 & done 2>/dev/null; wait",
        ]);
        let options = Options {
            limits: Limits {
                tasks_max: Some(8),
                memory_max: Some(64 << 20),
                ..Limits::default()
            },
            ..Options::default()
        };
        let buses = futures_lite::future::block_on(Buses::connect()).unwrap();
        let launched =
            futures_lite::future::block_on(launch_on(&buses, &request, &options)).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", launched.pid)).unwrap();
        let dir = Path::new("/sys/fs/cgroup").join(cgroup.trim().trim_start_matches("0::/"));
        assert!(dir.ends_with(&launched.scope), "{dir:?}");
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
        let (max, current, events, memory) = (
            read("pids.max"),
            read("pids.current"),
            read("pids.events"),
            read("memory.max"),
        );
        let _ = std::fs::write(dir.join("cgroup.kill"), "1");
        assert_eq!(max.trim(), "8");
        assert_eq!(memory.trim(), (64u64 << 20).to_string());
        assert!(current.trim().parse::<u32>().unwrap() <= 8, "{current}");
        let hit: u64 = events
            .lines()
            .find_map(|line| line.strip_prefix("max "))
            .unwrap()
            .parse()
            .unwrap();
        assert!(hit > 0, "the limit was never hit: {events}");
    }

    /// E16's other half, against the real user manager: a program that allocates past `MemoryMax=` (with no swap to
    /// spill into) is killed inside its scope. systemd's default `OOMPolicy=stop` then stops the scope, so either
    /// `memory.events` is seen counting the kill or the scope ends long before its outer shell would have, and the
    /// allocation never finished. Run by hand like the fork bomb.
    #[test]
    #[ignore = "needs the real user manager on the session bus"]
    fn e16_memory_past_its_limit_is_killed_in_its_scope() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("launch-oom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let survived = dir.join("survived");
        // A moment to read the limits, then an inner shell that holds 300 MB in a variable; the outer one would
        // stay three seconds more.
        let request = Request::program([
            "sh",
            "-c",
            "sleep 0.5; sh -c 'x=$(head -c 300000000 /dev/zero | tr \"\\0\" a); touch \"$0\"' \"$0\" 2>/dev/null; sleep 3",
            survived.to_str().unwrap(),
        ]);
        let options = Options {
            limits: Limits {
                memory_max: Some(64 << 20),
                memory_swap_max: Some(0),
                ..Limits::default()
            },
            ..Options::default()
        };
        let buses = futures_lite::future::block_on(Buses::connect()).unwrap();
        let started = Instant::now();
        let launched =
            futures_lite::future::block_on(launch_on(&buses, &request, &options)).unwrap();
        let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", launched.pid)).unwrap();
        let scope = Path::new("/sys/fs/cgroup").join(cgroup.trim().trim_start_matches("0::/"));
        let read = |file: &str| std::fs::read_to_string(scope.join(file)).ok();
        assert_eq!(
            read("memory.max").unwrap().trim(),
            (64u64 << 20).to_string()
        );
        assert_eq!(read("memory.swap.max").unwrap().trim(), "0");
        let killed = |events: &str| {
            events
                .lines()
                .find_map(|line| line.strip_prefix("oom_kill "))
                .and_then(|count| count.parse::<u64>().ok())
                .unwrap_or(0)
        };
        let mut seen = None;
        let mut gone_after = None;
        while started.elapsed() < Duration::from_secs(5) {
            match read("memory.events") {
                Some(events) if killed(&events) > 0 => {
                    seen = Some(events);
                    break;
                }
                Some(_) => {}
                None => {
                    gone_after = Some(started.elapsed());
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = std::fs::write(scope.join("cgroup.kill"), "1");
        let finished = survived.exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!finished, "the allocation finished past the limit");
        match (seen, gone_after) {
            (Some(_), _) => {}
            // Stopped by systemd on the kill, well before the outer shell's 3.5 s.
            (None, Some(after)) => assert!(after < Duration::from_secs(3), "{after:?}"),
            (None, None) => panic!("nothing was killed in 5 s"),
        }
    }

    #[test]
    fn the_gate_is_waited_for_a_short_time_by_default() {
        assert_eq!(Options::default().gate_timeout, Duration::from_secs(2));
    }

    #[test]
    fn a_program_that_is_not_there_is_refused_before_anything_starts() {
        let rig = futures_lite::future::block_on(rig("missing", None, "done", false));
        let mut request = writes_mark(&rig);
        request.argv = vec!["/nonexistent/autark-test-program".into()];
        assert!(matches!(run(&rig, &request, 1000), Err(Error::NotFound(_))));
        request.argv = vec![];
        assert!(matches!(run(&rig, &request, 1000), Err(Error::Empty)));
        assert!(logged(&rig).is_empty());
    }

    #[test]
    fn the_app_gets_the_environment_and_folder_it_was_asked_for() {
        let rig = futures_lite::future::block_on(rig("env", None, "done", false));
        let mut request = writes_mark(&rig);
        request.argv = [
            "sh",
            "-c",
            "echo \"$AUTARK_TEST_VAR $(pwd) ${HOME-unset}\" > \"$0\"",
            rig.mark.to_str().unwrap(),
        ]
        .map(OsString::from)
        .into();
        request.env = Some(vec![
            ("AUTARK_TEST_VAR".into(), "hello".into()),
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
        ]);
        request.cwd = Some(rig.dir.clone());
        run(&rig, &request, 1000).unwrap();
        assert!(appears(&rig.mark));
        std::thread::sleep(Duration::from_millis(50));
        let text = std::fs::read_to_string(&rig.mark).unwrap();
        let dir = rig.dir.canonicalize().unwrap();
        assert_eq!(text.trim(), format!("hello {} unset", dir.display()));
    }

    // ---- Desktop entries ----

    fn entry(exec: &str) -> Entry {
        Entry {
            id: "app.desktop".into(),
            path: Some("/usr/share/applications/app.desktop".into()),
            name: "The App".into(),
            icon: Some("app-icon".into()),
            exec: exec.into(),
            ..Entry::default()
        }
    }

    fn argvs(exec: &str, uris: &[&str]) -> Vec<Vec<String>> {
        let uris: Vec<String> = uris.iter().map(|u| u.to_string()).collect();
        expand_exec(&entry(exec), &uris).unwrap()
    }

    #[test]
    fn field_codes_with_no_files_leave_just_the_command() {
        assert_eq!(argvs("firefox %u", &[]), [["firefox"]]);
        assert_eq!(argvs("app --new-window %U", &[]), [["app", "--new-window"]]);
        assert_eq!(argvs("app %F %d %D %n %N %v %m", &[]), [["app"]]);
    }

    #[test]
    fn list_codes_take_every_uri_and_single_codes_one_command_each() {
        assert_eq!(
            argvs("viewer %U", &["https://a.test/", "file:///tmp/b%20c"]),
            [["viewer", "https://a.test/", "file:///tmp/b%20c"]]
        );
        assert_eq!(
            argvs("viewer %F", &["https://a.test/", "file:///tmp/b%20c"]),
            [["viewer", "https://a.test/", "/tmp/b c"]]
        );
        assert_eq!(
            argvs("viewer --open=%u", &["https://a.test/", "https://b.test/"]),
            [
                ["viewer", "--open=https://a.test/"],
                ["viewer", "--open=https://b.test/"]
            ]
        );
        assert_eq!(
            argvs("viewer %f", &["file:///tmp/x"]),
            [["viewer", "/tmp/x"]]
        );
    }

    #[test]
    fn a_command_with_no_file_code_ignores_the_uris() {
        assert_eq!(
            argvs("clock --fast", &["file:///tmp/x"]),
            [["clock", "--fast"]]
        );
    }

    #[test]
    fn icon_name_and_file_codes_and_quoting() {
        assert_eq!(
            argvs("app %i --name=%c %k", &[]),
            [[
                "app",
                "--icon",
                "app-icon",
                "--name=The App",
                "/usr/share/applications/app.desktop"
            ]]
        );
        assert_eq!(
            argvs("\"/opt/my app/run\" --pct=100%% 'a b'", &[]),
            [["/opt/my app/run", "--pct=100%", "a b"]]
        );
        let mut bare = entry("app %i");
        bare.icon = None;
        assert_eq!(expand_exec(&bare, &[]).unwrap(), [["app"]]);
    }

    #[test]
    fn a_percent_sign_is_written_twice() {
        assert_eq!(argvs("app %% 5%%", &[]), [["app", "%", "5%"]]);
    }

    #[test]
    fn an_exec_line_that_does_not_split_gives_nothing() {
        assert_eq!(expand_exec(&entry("app \"unterminated"), &[]), None);
        assert_eq!(expand_exec(&entry(""), &[]), None);
    }

    #[test]
    fn terminal_and_dbus_activated_entries_are_left_to_gio() {
        let mut e = entry("htop");
        assert_eq!(e.unscoped_reason(), None);
        e.terminal = true;
        assert!(e.unscoped_reason().is_some());
        e.terminal = false;
        e.dbus_activatable = true;
        assert!(e.unscoped_reason().is_some());
    }

    #[test]
    fn an_entry_read_from_a_file_makes_requests_named_after_its_id() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("launch-entry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ubuntu-firefox.desktop");
        std::fs::write(
            &path,
            "[Desktop Entry]\nType=Application\nName=Firefox (on ubuntu)\nExec=/bin/sh -n ubuntu -- /usr/bin/firefox %u\nPath=/tmp\nIcon=firefox\nTerminal=false\n",
        )
        .unwrap();
        let entry = Entry::from_file(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(entry.id, "ubuntu-firefox.desktop");
        assert_eq!(entry.name, "Firefox (on ubuntu)");
        let env = vec![("A".into(), "b".into())];
        let requests = entry
            .requests(&["https://x.test/".to_string()], Some(env.clone()))
            .unwrap();
        assert_eq!(
            requests,
            [Request {
                app: "ubuntu-firefox.desktop".into(),
                argv: [
                    "/bin/sh",
                    "-n",
                    "ubuntu",
                    "--",
                    "/usr/bin/firefox",
                    "https://x.test/"
                ]
                .map(OsString::from)
                .into(),
                env: Some(env),
                cwd: Some("/tmp".into()),
            }]
        );
    }

    #[test]
    fn an_app_without_an_id_is_named_after_its_program() {
        let mut e = entry("/usr/bin/some-tool --flag");
        e.id.clear();
        let requests = e.requests(&[], None).unwrap();
        assert_eq!(requests[0].app, "some-tool");
        assert_eq!(
            name_for(&requests[0].app, "1"),
            "app-autark-some\\x2dtool-1.scope"
        );
    }

    /// GIO ids a file in a subfolder of `applications` as `sub-app.desktop`; the file is not at that name, so a lookup by
    /// id and path would miss it and lose its `Path`, `Terminal` and `DBusActivatable`.
    #[test]
    fn an_entry_in_a_subfolder_keeps_its_keys_and_the_id_it_is_listed_under() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("launch-sub-{}", std::process::id()))
            .join("sub");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.desktop");
        std::fs::write(
            &path,
            "[Desktop Entry]\nType=Application\nName=Sub\nExec=/bin/sh -c true\nPath=/tmp\nTerminal=true\nDBusActivatable=true\n",
        )
        .unwrap();
        let info = gio_unix::DesktopAppInfo::from_filename(&path).unwrap();
        let entry = Entry::from_desktop_info(&info, "sub-app.desktop");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        assert_eq!(entry.id, "sub-app.desktop");
        assert_eq!(entry.working_dir, Some("/tmp".into()));
        assert!(entry.terminal && entry.dbus_activatable);
        assert_eq!(entry.exec, "/bin/sh -c true");
        assert_eq!(entry.path, Some(path));
    }

    #[test]
    fn an_entrys_requests_start_on_the_card_or_off_it() {
        let solid = entry("prime-run solidcraft %F");
        let inherited = || Some(vec![("__NV_PRIME_RENDER_OFFLOAD".into(), "1".into())]);
        let offload = |request: &Request| {
            let env = request.env.as_ref().expect("an environment of its own");
            env.iter()
                .any(|(name, _)| name == "__NV_PRIME_RENDER_OFFLOAD")
        };
        let off = requests_on(&solid, &[], inherited(), false).unwrap();
        assert_eq!(off[0].argv, ["solidcraft"]);
        assert!(!offload(&off[0]));
        let on = requests_on(&solid, &[], None, true).unwrap();
        assert_eq!(on[0].argv, ["prime-run", "solidcraft"]);
        assert!(offload(&on[0]));
    }

    /// Runs the test `name` again in a process of its own, with a config and data folder that have two apps, `off`
    /// switched off and `on` left alone, and a card that is ready. `None` in that process: the test goes on there.
    fn with_two_switches(name: &str) -> Option<PathBuf> {
        const CHILD: &str = "AUTARK_TEST_SWITCHES";
        if let Some(dir) = std::env::var_os(CHILD) {
            return Some(dir.into());
        }
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("switches-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let write = |file: &str, text: String| {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "autark/graphics.toml",
            "[apps]\n\"off.desktop\" = false\n".into(),
        );
        write("card/dev/nvidiactl", String::new());
        write(
            "card/usr/share/autark/nvidia/10_nvidia.json",
            String::new(),
        );
        for app in ["off", "on"] {
            let mark = dir.join(format!("{app}.env"));
            write(
                &format!("applications/{app}.desktop"),
                format!(
                    "[Desktop Entry]\nType=Application\nName={app}\nExec=sh -c \"env > {}\"\n",
                    mark.display()
                ),
            );
        }
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("launch::tests::{name}"), "--nocapture"])
            .env(CHILD, &dir)
            .env("XDG_CONFIG_HOME", &dir)
            .env("XDG_DATA_HOME", &dir)
            .env("AUTARK_TEST_CARD_ROOT", dir.join("card"))
            .status()
            .unwrap();
        assert!(status.success());
        let _ = std::fs::remove_dir_all(&dir);
        None
    }

    const OFFLOAD: &str = "__NV_PRIME_RENDER_OFFLOAD";

    #[test]
    fn launch_app_starts_each_app_as_its_switch_says() {
        use gio::prelude::Cast;
        let Some(dir) = with_two_switches("launch_app_starts_each_app_as_its_switch_says") else {
            return;
        };
        let rig = futures_lite::future::block_on(rig("switches", None, "done", false));
        for (id, card) in [("off", false), ("on", true)] {
            let file = dir.join(format!("applications/{id}.desktop"));
            let app: gio::AppInfo = gio_unix::DesktopAppInfo::from_filename(&file)
                .expect("an entry")
                .upcast();
            futures_lite::future::block_on(launch_app_on(Some(&rig.buses), &app, &[], None))
                .expect("started");
            let mark = dir.join(format!("{id}.env"));
            assert!(appears(&mark), "{id} never ran");
            std::thread::sleep(Duration::from_millis(100));
            let env = std::fs::read_to_string(&mark).unwrap();
            assert_eq!(env.contains(OFFLOAD), card, "{id}");
        }
    }

    #[test]
    fn a_program_started_by_name_goes_by_that_apps_switch() {
        let Some(_) = with_two_switches("a_program_started_by_name_goes_by_that_apps_switch") else {
            return;
        };
        for (name, card) in [("off", Some(false)), ("on", Some(true)), ("nothing", None)] {
            let request = named_program([name, "argument"]);
            let found = request
                .env
                .map(|env| env.iter().any(|(set, _)| set == OFFLOAD));
            assert_eq!(found, card, "{name}");
        }
    }

    #[test]
    fn a_program_is_named_after_itself() {
        let request = Request::program(["/usr/bin/autark-settings", "ai"]);
        assert_eq!(request.app, "autark-settings");
        assert_eq!(
            request.argv,
            ["/usr/bin/autark-settings", "ai"].map(OsString::from)
        );
        assert_eq!((request.env, request.cwd), (None, None));
        assert_eq!(
            name_for(&request.app, "0000000a"),
            "app-autark-autark\\x2dsettings-0000000a.scope"
        );
    }
}
