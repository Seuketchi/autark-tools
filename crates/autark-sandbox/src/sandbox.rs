//! Entering the sandbox, in this process, just before exec'ing the app:
//!
//! 1. An unprivileged user and mount namespace (and a network one for `network = "none"`), with empty
//!    folders over `/run/user/<uid>` and `/tmp` and only the Wayland and PipeWire sockets put back. This hides
//!    the session bus, where systemd could start anything outside the sandbox.
//! 2. Landlock: files (read/execute and write lists), TCP ports, signals and abstract sockets scoped to the
//!    sandbox, and on kernels with Landlock ABI 9 (Linux 7.1) Unix-socket connects too.
//! 3. No new privileges, so a setuid binary can't lift any of it.
//!
//! A profile's `sockets` (Kith's `$XDG_RUNTIME_DIR/autark-gate`) come back into the empty runtime folder as
//! read-only mounts, looked up beneath the runtime folder through no link, and only when each is a folder or a
//! socket. Landlock lets the app connect to the sockets in them; the runtime folder's own rule (it is the app's
//! private one) also lets it list and read them, and the read-only mount is what stops it from removing, renaming
//! or adding anything there. A folder survives its server restarting and binding a new socket. They come back only
//! with the namespaces. A `system = "minimal"` profile reads [`MINIMAL`] instead of [`SYSTEM`], and runs only with
//! the namespaces and with Landlock ABI 9.
//!
//! Wayland comes first, before the namespaces hide the compositor's socket: [`wayland`] registers a listening
//! socket with the compositor through security-context-v1 and gives the app that socket as its
//! `WAYLAND_DISPLAY`. The compositor hides screencopy and the other privileged globals from clients that come in
//! through it. The app never gets the real socket; with no security-context global, it doesn't start.

use std::ffi::{OsStr, OsString};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, NetPort, PathBeneath, PathFd,
    Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus, Scope,
};
use rustix::fs::{Mode, OFlags};
use rustix::mount::{MountFlags, MountPropagationFlags};
use rustix::thread::UnshareFlags;

use wayland_client::globals::{BindError, GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::security_context::v1::client::wp_security_context_manager_v1::WpSecurityContextManagerV1;
use wayland_protocols::wp::security_context::v1::client::wp_security_context_v1::WpSecurityContextV1;

use crate::profile::{Net, Profile, System, expand};

/// The name the compositor sees for this sandbox engine.
const ENGINE: &str = "org.autark.sandbox";

/// Read and execute, for every app: the system itself, never anyone's files.
const SYSTEM: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/etc",
    "/opt/share",
    "/proc",
    "/sys",
    "/dev",
    "/run/systemd/resolve",
];
/// Read and execute, for a `system = "minimal"` profile: programs, libraries, name lookups, certificates and the
/// time zone, and `/proc` (Landlock keeps the app out of other processes' private files there). No `/sys` but the
/// CPU count, no `/dev` but [`MINIMAL_DEVICES`], none of the rest of `/etc` (the shell's own settings among it).
pub const MINIMAL: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/proc",
    "/sys/devices/system/cpu",
    "/run/systemd/resolve",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/localtime",
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/host.conf",
    "/etc/nsswitch.conf",
    "/etc/gai.conf",
    "/etc/services",
    "/etc/protocols",
    "/etc/passwd",
    "/etc/group",
    "/etc/os-release",
    "/etc/ssl",
    "/etc/ca-certificates",
    "/etc/pki",
];
/// Read and write, for a `system = "minimal"` profile: no terminal, no shared memory with other apps.
pub const MINIMAL_DEVICES: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
];
/// Read and write, for every app.
const DEVICES: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
    "/dev/tty",
    "/dev/shm",
];
/// The look of the desktop, read-only from home: fonts, cursors and toolkit settings.
const LOOK: &[&str] = &[
    "~/.local/share/fonts",
    "~/.fonts",
    "~/.icons",
    "~/.config/fontconfig",
    "~/.config/gtk-3.0",
    "~/.config/gtk-4.0",
    "~/.cache/fontconfig",
];
/// Environment kept from the caller; everything else is dropped.
const KEEP_ENV: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LANGUAGE",
    "TZ",
    "XDG_RUNTIME_DIR",
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "XCURSOR_THEME",
    "XCURSOR_SIZE",
    "TERM",
];

/// Everything the sandbox lets through, resolved for this user.
#[derive(Debug)]
pub struct Plan {
    pub exec: PathBuf,
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    /// Sockets put back into the empty runtime folder: (real path, name in the folder).
    pub sockets: Vec<(PathBuf, PathBuf)>,
    /// The profile's `sockets`: folders or sockets of the runtime folder, by their names in it, put back read-only.
    pub shared: Vec<PathBuf>,
    /// `system = "minimal"`.
    pub minimal: bool,
    pub net: Net,
    pub runtime: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    /// The profile wants Wayland: [`wayland`] gives it a security-context socket, never the real one.
    pub wayland: bool,
    /// Set by [`wayland`].
    context: Option<Granted>,
}

impl Plan {
    pub fn new(profile: &Profile) -> Result<Self, String> {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME isn't set")?);
        let runtime =
            PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR isn't set")?);
        Self::with(profile, &home, runtime)
    }

    /// [`Plan::new`] for this home and runtime folder.
    fn with(profile: &Profile, home: &Path, runtime: PathBuf) -> Result<Self, String> {
        let minimal = profile.system == System::Minimal;
        let (system, devices, look) = if minimal {
            (MINIMAL, MINIMAL_DEVICES, &[][..])
        } else {
            (SYSTEM, DEVICES, LOOK)
        };
        let mut read: Vec<PathBuf> = system.iter().map(PathBuf::from).collect();
        read.push(
            profile
                .exec
                .parent()
                .unwrap_or(Path::new("/"))
                .to_path_buf(),
        );
        for path in look
            .iter()
            .copied()
            .chain(profile.read.iter().map(String::as_str))
        {
            read.push(expand(path, home)?);
        }
        let mut write: Vec<PathBuf> = devices.iter().map(PathBuf::from).collect();
        write.extend([PathBuf::from("/tmp"), runtime.clone()]);
        if profile.gpu {
            write.push("/dev/dri".into());
        }
        for path in &profile.write {
            let path = expand(path, home)?;
            if path == home {
                return Err("write = [\"~\"] would hand over all of home; name the folders".into());
            }
            write.push(path);
        }

        let mut sockets = Vec::new();
        let mut env: Vec<(OsString, OsString)> = KEEP_ENV
            .iter()
            .filter_map(|name| std::env::var_os(name).map(|value| (OsString::from(name), value)))
            .collect();
        env.extend(
            std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("LC_")),
        );
        env.push(("PATH".into(), "/usr/bin:/bin".into()));
        if profile.audio {
            sockets.push((runtime.join("pipewire-0"), "pipewire-0".into()));
            sockets.push((runtime.join("pulse/native"), "pulse/native".into()));
        }
        if profile.dbus {
            sockets.push((runtime.join("bus"), "bus".into()));
            env.push((
                "DBUS_SESSION_BUS_ADDRESS".into(),
                format!("unix:path={}", runtime.join("bus").display()).into(),
            ));
        }
        sockets.retain(|(real, _)| real.exists());
        for (name, value) in &profile.env {
            env.push((name.into(), value.into()));
        }
        Ok(Self {
            exec: profile.exec.clone(),
            read,
            write,
            sockets,
            shared: profile.socket_names()?,
            minimal,
            net: profile.net()?,
            runtime,
            env,
            wayland: profile.wayland,
            context: None,
        })
    }
}

/// What the compositor is told about a sandbox besides the engine name.
#[derive(Debug, PartialEq)]
pub struct Context {
    /// Opaque to the compositor; the profile name.
    pub app_id: String,
    /// Opaque; unique per launch.
    pub instance_id: String,
}

impl Context {
    pub fn new(app: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        Self {
            app_id: app.to_owned(),
            instance_id: format!("{}-{nanos:x}", std::process::id()),
        }
    }
}

/// A security-context socket the compositor listens on.
#[derive(Debug)]
struct Granted {
    /// Where the listening socket is, in the real runtime folder.
    socket: PathBuf,
    /// Its name in the runtime folder, and so the app's `WAYLAND_DISPLAY`.
    name: PathBuf,
    /// The real runtime folder, held so the socket can be unlinked after the namespaces cover it.
    folder: OwnedFd,
    /// The socket's name is gone from the real runtime folder.
    unlinked: std::cell::Cell<bool>,
    /// The write end of the pipe whose read end the compositor watches: it stops listening when this closes.
    /// Not close-on-exec, so it stays open in the app, and in what the app starts, for as long as they run.
    close: OwnedFd,
}

impl Granted {
    /// Removes the socket's name from the real runtime folder, wherever the mounts have got to. The sandbox
    /// keeps it bound under the same name when [`namespaces`] ran.
    fn unlink(&self) -> std::io::Result<()> {
        self.unlinked.set(true);
        Ok(rustix::fs::unlinkat(
            &self.folder,
            &self.name,
            rustix::fs::AtFlags::empty(),
        )?)
    }
}

impl Drop for Granted {
    /// A launch that stops before the exec leaves nothing in the runtime folder.
    fn drop(&mut self) {
        if !self.unlinked.get() {
            let _ = self.unlink();
        }
    }
}

/// Every way the compositor can fail to take a security context. Each one denies the app Wayland.
#[derive(Debug)]
pub enum WaylandError {
    NoDisplay,
    Connect(PathBuf, std::io::Error),
    /// The compositor has no security-context-v1, or an unusable version of it.
    Unsupported(BindError),
    Setup(String),
}

impl std::fmt::Display for WaylandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDisplay => write!(
                f,
                "the profile wants Wayland, but WAYLAND_DISPLAY isn't set; the app gets no Wayland access"
            ),
            Self::Connect(path, error) => write!(
                f,
                "can't reach the compositor at {}: {error}; the app gets no Wayland access",
                path.display()
            ),
            Self::Unsupported(error) => write!(
                f,
                "the compositor doesn't offer wp_security_context_manager_v1 ({error}); the app gets no Wayland access, and is not given the compositor's own socket. Load the security-context-v1 plugin in wayfire.ini"
            ),
            Self::Setup(error) => write!(
                f,
                "can't set up a Wayland security context: {error}; the app gets no Wayland access"
            ),
        }
    }
}

/// Gives the app its Wayland socket, before [`namespaces`]. Does nothing for a profile without Wayland.
/// `Err` leaves the app with none: there is no fall back to the compositor's own socket.
pub fn wayland(plan: &mut Plan, app: &str) -> Result<(), String> {
    wayland_for(plan, app, std::env::var_os("WAYLAND_DISPLAY"))
}

/// [`wayland`] for a given `WAYLAND_DISPLAY`.
fn wayland_for(plan: &mut Plan, app: &str, display: Option<OsString>) -> Result<(), String> {
    if !plan.wayland {
        return Ok(());
    }
    let granted = display
        .ok_or(WaylandError::NoDisplay)
        .and_then(|display| connect(&plan.runtime, &display, &Context::new(app)))
        .map_err(|error| error.to_string())?;
    plan.env
        .push(("WAYLAND_DISPLAY".into(), granted.name.clone().into()));
    plan.sockets
        .push((granted.socket.clone(), granted.name.clone()));
    plan.context = Some(granted);
    Ok(())
}

/// A way to name `path` in a socket address however long it is (they hold 107 bytes): through a descriptor of
/// its folder, which must stay open while the address is used.
fn short(path: &Path) -> std::io::Result<(OwnedFd, PathBuf)> {
    let file = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let folder = rustix::fs::open(
        path.parent().unwrap_or(Path::new("/")),
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let short = Path::new("/proc/self/fd")
        .join(folder.as_raw_fd().to_string())
        .join(file);
    Ok((folder, short))
}

/// Binds a listening socket in `runtime` and registers it with the compositor at `display`.
fn connect(runtime: &Path, display: &OsStr, context: &Context) -> Result<Granted, WaylandError> {
    let setup = |what: &str| {
        let what = what.to_owned();
        move |error: &dyn std::fmt::Display| WaylandError::Setup(format!("{what}: {error}"))
    };
    // `WAYLAND_DISPLAY` is a name in the runtime folder, or a path.
    let path = runtime.join(display);
    let stream = short(&path)
        .and_then(|(_folder, short)| UnixStream::connect(short))
        .map_err(|error| WaylandError::Connect(path, error))?;

    // Both ends close on exec; only the write end is let through into the app, below.
    let (watched, close) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)
        .map_err(|error| setup("pipe")(&error))?;
    rustix::io::fcntl_setfd(&close, rustix::io::FdFlags::empty())
        .map_err(|error| setup("pipe")(&error))?;

    let name = PathBuf::from(format!("autark-sandbox-wayland-{}", context.instance_id));
    let socket = runtime.join(&name);
    let (folder, short) = short(&socket).map_err(|error| setup("listening socket")(&error))?;
    let listener = UnixListener::bind(short).map_err(|error| setup("listening socket")(&error))?;
    // From here on, any failure drops this and takes the socket's name away again.
    let granted = Granted {
        socket,
        name,
        folder,
        unlinked: std::cell::Cell::new(false),
        close,
    };
    register(stream, listener.as_fd(), watched.as_fd(), context)?;
    // The compositor holds its own copies of the listening socket and the pipe's read end.
    Ok(granted)
}

/// Waits for the compositor's answers, so a refusal is an error here and not a dead socket later.
fn register(
    stream: UnixStream,
    listen: std::os::fd::BorrowedFd<'_>,
    close: std::os::fd::BorrowedFd<'_>,
    context: &Context,
) -> Result<(), WaylandError> {
    let setup = |error: &dyn std::fmt::Display| WaylandError::Setup(error.to_string());
    let connection = Connection::from_socket(stream).map_err(|error| setup(&error))?;
    let (globals, mut queue): (GlobalList, _) =
        registry_queue_init::<Registration>(&connection).map_err(|error| setup(&error))?;
    let qh = queue.handle();
    let manager: WpSecurityContextManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .map_err(WaylandError::Unsupported)?;
    let created = manager.create_listener(listen, close, &qh, ());
    created.set_sandbox_engine(ENGINE.to_owned());
    created.set_app_id(context.app_id.clone());
    created.set_instance_id(context.instance_id.clone());
    created.commit();
    created.destroy();
    manager.destroy();
    queue
        .roundtrip(&mut Registration)
        .map_err(|error| setup(&error))?;
    Ok(())
}

/// The registry and the security-context objects send no events we act on.
struct Registration;

impl Dispatch<WlRegistry, GlobalListContents> for Registration {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpSecurityContextManagerV1, ()> for Registration {
    fn event(
        _: &mut Self,
        _: &WpSecurityContextManagerV1,
        _: <WpSecurityContextManagerV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpSecurityContextV1, ()> for Registration {
    fn event(
        _: &mut Self,
        _: &WpSecurityContextV1,
        _: <WpSecurityContextV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// Makes each of the profile's `sockets` that is a folder and isn't there yet, mode 0700, so the cage has it from
/// the start and sees the socket its server binds there later. A missing `….sock` is left to its server.
/// Folders on the way are made the same way, and no link on the way is followed.
pub fn make_shared(plan: &Plan) -> Result<(), String> {
    let runtime = rustix::fs::open(
        &plan.runtime,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| format!("{}: {error}", plan.runtime.display()))?;
    for name in &plan.shared {
        if name
            .extension()
            .is_some_and(|extension| extension == "sock")
        {
            continue;
        }
        let failed = |error: &dyn std::fmt::Display| {
            format!("{}: {error}", plan.runtime.join(name).display())
        };
        let mut folder = rustix::io::dup(&runtime).map_err(|error| failed(&error))?;
        for part in name.components() {
            let open = |at: &OwnedFd| {
                rustix::fs::openat2(
                    at,
                    part.as_os_str(),
                    OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                    beneath(),
                )
            };
            folder = match open(&folder) {
                Ok(next) => next,
                Err(rustix::io::Errno::NOENT) => {
                    rustix::fs::mkdirat(&folder, part.as_os_str(), Mode::RWXU)
                        .map_err(|error| failed(&error))?;
                    open(&folder).map_err(|error| failed(&error))?
                }
                // A link, or something that isn't a folder: left for `namespaces` to refuse with its reason.
                Err(_) => break,
            };
        }
    }
    Ok(())
}

/// Step 1. `Err` when the kernel or a security module won't allow unprivileged namespaces.
///
/// What goes back into the empty runtime folder is cloned by its path once the namespaces exist and before the empty
/// folder covers it (`open_tree`), then moved into place: a bind from a descriptor opened before `unshare` names a
/// mount of the namespace left behind, which the kernel refuses (`EINVAL`).
pub fn namespaces(plan: &Plan) -> Result<(), String> {
    let (uid, gid) = (
        rustix::process::getuid().as_raw(),
        rustix::process::getgid().as_raw(),
    );
    let mut flags = UnshareFlags::NEWUSER | UnshareFlags::NEWNS;
    if plan.net == Net::None {
        flags |= UnshareFlags::NEWNET;
    }
    // SAFETY: called while the process has one thread, and FILES isn't unshared.
    unsafe { rustix::thread::unshare_unsafe(flags) }.map_err(|error| format!("can't make a user namespace ({error}); on Ubuntu, AppArmor's restrict_unprivileged_userns blocks it"))?;
    let map = |file: &str, contents: String| {
        std::fs::write(format!("/proc/self/{file}"), contents)
            .map_err(|error| format!("can't set up the user namespace ({file}: {error}); on Ubuntu, AppArmor's restrict_unprivileged_userns blocks it"))
    };
    map("setgroups", "deny".into())?;
    map("uid_map", format!("{uid} {uid} 1"))?;
    map("gid_map", format!("{gid} {gid} 1"))?;
    rustix::mount::mount_change(
        "/",
        MountPropagationFlags::REC | MountPropagationFlags::PRIVATE,
    )
    .map_err(|error| format!("making mounts private: {error}"))?;

    // Everything put back is a name in the runtime folder, looked up beneath it.
    let runtime = rustix::fs::open(
        &plan.runtime,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| format!("{}: {error}", plan.runtime.display()))?;
    // (the mount, its name in the runtime folder, read-only, a folder)
    let mut kept: Vec<(OwnedFd, &Path, bool, bool)> = Vec::new();
    for (real, name) in &plan.sockets {
        let (tree, folder) = clone_mount(&runtime, name)
            .map_err(|error| format!("{}: {error}", real.display()))?
            .ok_or_else(|| format!("{}: not there", real.display()))?;
        kept.push((tree, name, false, folder));
    }
    // The profile's `sockets`; one that isn't there (its server hasn't started) stays out.
    for name in &plan.shared {
        if let Some((tree, folder)) = clone_mount(&runtime, name)
            .map_err(|error| format!("{}: {error}", plan.runtime.join(name).display()))?
        {
            kept.push((tree, name, true, folder));
        }
    }

    let tmpfs = |target: &Path| {
        rustix::mount::mount(
            "tmpfs",
            target,
            "tmpfs",
            MountFlags::NOSUID | MountFlags::NODEV,
            c"mode=700",
        )
        .map_err(|error| format!("{}: {error}", target.display()))
    };
    tmpfs(&plan.runtime)?;
    tmpfs(Path::new("/tmp"))?;
    for (tree, name, read_only, folder) in &kept {
        let target = plan.runtime.join(name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        if *folder {
            std::fs::create_dir(&target)
        } else {
            std::fs::write(&target, "")
        }
        .map_err(|error| format!("{}: {error}", target.display()))?;
        if *read_only {
            // The app can connect to what is there, but can't take a socket's name or put its own in.
            set_read_only(tree)
                .map_err(|error| format!("{} read-only: {error}", target.display()))?;
        }
        rustix::mount::move_mount(
            tree,
            c"",
            rustix::fs::CWD,
            &target,
            rustix::mount::MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH,
        )
        .map_err(|error| format!("{}: {error}", target.display()))?;
    }
    // The security-context socket stays bound in the sandbox; its name in the real folder isn't needed.
    if let Some(granted) = &plan.context
        && let Err(error) = granted.unlink()
    {
        eprintln!(
            "autark-sandbox: warning: can't remove {}: {error}",
            granted.socket.display()
        );
    }
    Ok(())
}

/// The ways [`openat2`](rustix::fs::openat2) resolves a name in the runtime folder: beneath it, and through no link
/// at all, so `x -> autark-approve` can't make `x/approve.sock` the approval socket.
fn beneath() -> rustix::fs::ResolveFlags {
    use rustix::fs::ResolveFlags;
    ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS
}

/// What a link on the way to a name in the runtime folder is reported as.
const THROUGH_A_LINK: &str =
    "goes through a link, which is never followed for what a sandbox is given";

/// A detached copy of the mount at `name` in the runtime folder, and whether it is a folder; `None` when it isn't
/// there. Only a folder or a socket is taken, and only when no part of the name is a link.
fn clone_mount(runtime: &OwnedFd, name: &Path) -> Result<Option<(OwnedFd, bool)>, String> {
    use rustix::fs::FileType;
    use rustix::mount::OpenTreeFlags;
    let opened = rustix::fs::openat2(
        runtime,
        name,
        OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
        beneath(),
    );
    let fd = match opened {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(rustix::io::Errno::LOOP) => return Err(THROUGH_A_LINK.into()),
        Err(error) => return Err(error.to_string()),
    };
    let kind = rustix::fs::fstat(&fd)
        .map(|stat| FileType::from_raw_mode(stat.st_mode))
        .map_err(|error| error.to_string())?;
    let folder = match kind {
        FileType::Directory => true,
        FileType::Socket => false,
        FileType::Symlink => return Err(THROUGH_A_LINK.into()),
        _ => {
            return Err(
                "is neither a folder nor a socket; only a folder or a socket is given".into(),
            );
        }
    };
    let tree = rustix::mount::open_tree(
        &fd,
        c"",
        OpenTreeFlags::AT_EMPTY_PATH
            | OpenTreeFlags::OPEN_TREE_CLONE
            | OpenTreeFlags::OPEN_TREE_CLOEXEC,
    )
    .map_err(|error| error.to_string())?;
    Ok(Some((tree, folder)))
}

/// Makes a detached mount read-only, without setuid, devices or programs (`mount_setattr`).
fn set_read_only(tree: &OwnedFd) -> std::io::Result<()> {
    #[repr(C)]
    struct MountAttr {
        attr_set: u64,
        attr_clr: u64,
        propagation: u64,
        userns_fd: u64,
    }
    const MOUNT_ATTR_RDONLY: u64 = 0x1;
    const MOUNT_ATTR_NOSUID: u64 = 0x2;
    const MOUNT_ATTR_NODEV: u64 = 0x4;
    const MOUNT_ATTR_NOEXEC: u64 = 0x8;
    let attr = MountAttr {
        attr_set: MOUNT_ATTR_RDONLY | MOUNT_ATTR_NOSUID | MOUNT_ATTR_NODEV | MOUNT_ATTR_NOEXEC,
        attr_clr: 0,
        propagation: 0,
        userns_fd: 0,
    };
    // SAFETY: mount_setattr(fd, "", AT_EMPTY_PATH, &attr, sizeof attr) reads `attr` and changes only that mount.
    let done = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            tree.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            &raw const attr,
            std::mem::size_of::<MountAttr>(),
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Just before the exec: every descriptor the caller left open, except stdio, closes on exec, so a compositor
/// or bus connection leaked to this process doesn't reach the app. The security context's pipe is the one
/// that stays.
pub fn seal_fds(plan: &Plan) -> Result<(), String> {
    const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
    // SAFETY: close_range(3, ~0, CLOSE_RANGE_CLOEXEC) only sets a flag on descriptors this process has.
    let sealed = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            3 as libc::c_uint,
            libc::c_uint::MAX,
            CLOSE_RANGE_CLOEXEC,
        )
    };
    if sealed != 0 {
        return Err(format!(
            "can't close inherited descriptors: {}",
            std::io::Error::last_os_error()
        ));
    }
    if let Some(granted) = &plan.context {
        rustix::io::fcntl_setfd(&granted.close, rustix::io::FdFlags::empty())
            .map_err(|error| format!("keeping the security context open: {error}"))?;
    }
    Ok(())
}

/// What Landlock enforced.
pub struct Enforced {
    /// Unix-socket connects (Landlock ABI 9).
    pub sockets: bool,
}

/// Steps 2 and 3. Refuses when Landlock isn't on, or when the profile limits TCP ports and the kernel can't.
pub fn landlock(plan: &Plan) -> Result<Enforced, String> {
    let abi = ABI::V9;
    let error = |error: landlock::RulesetError| format!("Landlock: {error}");
    let mut ruleset = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))
        .map_err(error)?;
    // "none" is the network namespace's job; refusing TCP too covers running without one.
    if plan.net == Net::None {
        ruleset = ruleset
            .handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)
            .map_err(error)?;
    }
    if let Net::Ports { .. } = plan.net {
        ruleset = ruleset
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)
            .map_err(|_| {
                "the profile limits TCP ports, which needs Landlock ABI 4 (Linux 6.7)".to_owned()
            })?
            .set_compatibility(CompatLevel::BestEffort);
    }
    ruleset = ruleset.scope(Scope::from_all(abi)).map_err(error)?;
    let mut created = ruleset.create().map_err(error)?;

    let read = AccessFs::from_read(abi);
    let write = AccessFs::from_all(abi) & !AccessFs::ResolveUnix;
    for (paths, access) in [(&plan.read, read), (&plan.write, write)] {
        for path in paths {
            // A missing path has nothing to allow; the app gets an error if it looks.
            let Ok(fd) = PathFd::new(path) else { continue };
            created = created
                .add_rule(PathBeneath::new(fd, access))
                .map_err(error)?;
        }
    }
    for (_, name) in &plan.sockets {
        let Ok(fd) = PathFd::new(plan.runtime.join(name)) else {
            continue;
        };
        created = created
            .add_rule(PathBeneath::new(
                fd,
                AccessFs::ResolveUnix | AccessFs::ReadFile | AccessFs::WriteFile,
            ))
            .map_err(error)?;
    }
    for name in &plan.shared {
        let Ok(fd) = PathFd::new(plan.runtime.join(name)) else {
            continue;
        };
        created = created
            .add_rule(PathBeneath::new(fd, AccessFs::ResolveUnix))
            .map_err(error)?;
    }
    if let Net::Ports { connect, bind } = &plan.net {
        for port in connect {
            created = created
                .add_rule(NetPort::new(*port, AccessNet::ConnectTcp))
                .map_err(error)?;
        }
        for port in bind {
            created = created
                .add_rule(NetPort::new(*port, AccessNet::BindTcp))
                .map_err(error)?;
        }
    }
    let status = created.no_new_privs(true).restrict_self().map_err(error)?;
    if status.ruleset == RulesetStatus::NotEnforced {
        return Err(
            "Landlock isn't enabled in this kernel, so the app would run unconfined".into(),
        );
    }
    let abi = match status.landlock {
        landlock::LandlockStatus::Available {
            effective_abi,
            kernel_abi,
        } => Some(kernel_abi.unwrap_or(effective_abi as i32)),
        _ => None,
    };
    Ok(Enforced {
        sockets: abi.is_some_and(|abi| abi >= 9),
    })
}

#[cfg(test)]
mod tests {
    use std::os::fd::OwnedFd;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use wayland_backend::protocol::Argument;
    use wayland_backend::server::{
        Backend, ClientData, ClientId, GlobalHandler, GlobalId, Handle, ObjectData, ObjectId,
    };
    use wayland_protocols::wp::security_context::v1::client::__interfaces::WP_SECURITY_CONTEXT_MANAGER_V1_INTERFACE;

    use super::*;

    /// `seal_fds` touches every descriptor in the process, so tests that read descriptor flags take turns.
    static DESCRIPTOR_FLAGS: Mutex<()> = Mutex::new(());

    /// What the compositor was asked, in order, and the descriptors it was sent.
    #[derive(Default)]
    struct Seen {
        calls: Vec<String>,
        listen: Option<OwnedFd>,
        close: Option<OwnedFd>,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Behaviour {
        /// No security-context global at all.
        NoGlobal,
        Accept,
        /// A protocol error on the first `create_listener`.
        Refuse,
    }

    struct Manager {
        seen: Arc<Mutex<Seen>>,
        refuse: bool,
    }
    struct Created(Arc<Mutex<Seen>>);

    impl GlobalHandler<()> for Manager {
        fn bind(
            self: Arc<Self>,
            _: &Handle,
            _: &mut (),
            _: ClientId,
            _: GlobalId,
            _: ObjectId,
        ) -> Arc<dyn ObjectData<()>> {
            self
        }
    }

    impl ObjectData<()> for Manager {
        fn request(
            self: Arc<Self>,
            handle: &Handle,
            _: &mut (),
            _: ClientId,
            message: wayland_backend::protocol::Message<ObjectId, OwnedFd>,
        ) -> Option<Arc<dyn ObjectData<()>>> {
            if message.opcode != 1 {
                return None; // destroy
            }
            if self.refuse {
                handle.post_error(message.sender_id, 1, c"invalid_listen_fd".into());
                return None;
            }
            let mut seen = self.seen.lock().unwrap();
            seen.calls.push("create_listener".into());
            for arg in message.args {
                if let Argument::Fd(fd) = arg {
                    if seen.listen.is_none() {
                        seen.listen = Some(fd);
                    } else {
                        seen.close = Some(fd);
                    }
                }
            }
            Some(Arc::new(Created(self.seen.clone())))
        }
        fn destroyed(self: Arc<Self>, _: &Handle, _: &mut (), _: ClientId, _: ObjectId) {}
    }

    impl ObjectData<()> for Created {
        fn request(
            self: Arc<Self>,
            _: &Handle,
            _: &mut (),
            _: ClientId,
            message: wayland_backend::protocol::Message<ObjectId, OwnedFd>,
        ) -> Option<Arc<dyn ObjectData<()>>> {
            let text = |arg: &Argument<ObjectId, OwnedFd>| match arg {
                Argument::Str(Some(text)) => text.to_string_lossy().into_owned(),
                _ => String::new(),
            };
            let call = match message.opcode {
                0 => "destroy".to_owned(),
                1 => format!("set_sandbox_engine={}", text(&message.args[0])),
                2 => format!("set_app_id={}", text(&message.args[0])),
                3 => format!("set_instance_id={}", text(&message.args[0])),
                4 => "commit".to_owned(),
                other => format!("opcode {other}"),
            };
            self.0.lock().unwrap().calls.push(call);
            None
        }
        fn destroyed(self: Arc<Self>, _: &Handle, _: &mut (), _: ClientId, _: ObjectId) {}
    }

    struct NoData;
    impl ClientData for NoData {}

    /// A compositor on `dir/wayland-test`, for one client.
    struct Compositor {
        seen: Arc<Mutex<Seen>>,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Compositor {
        fn start(dir: &Path, behaviour: Behaviour) -> Self {
            let listener = UnixListener::bind(short(&dir.join("wayland-test")).unwrap().1).unwrap();
            let seen = Arc::new(Mutex::new(Seen::default()));
            let stop = Arc::new(AtomicBool::new(false));
            let thread = {
                let (seen, stop) = (seen.clone(), stop.clone());
                std::thread::spawn(move || {
                    let mut backend = Backend::<()>::new().unwrap();
                    if behaviour != Behaviour::NoGlobal {
                        backend.handle().create_global::<()>(
                            &WP_SECURITY_CONTEXT_MANAGER_V1_INTERFACE,
                            1,
                            Arc::new(Manager {
                                seen,
                                refuse: behaviour == Behaviour::Refuse,
                            }),
                        );
                    }
                    listener.set_nonblocking(true).unwrap();
                    while !stop.load(Ordering::Relaxed) {
                        if let Ok((stream, _)) = listener.accept() {
                            backend
                                .handle()
                                .insert_client(stream, Arc::new(NoData))
                                .unwrap();
                        }
                        let mut fd = libc::pollfd {
                            fd: backend.poll_fd().as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        // SAFETY: one valid pollfd.
                        unsafe { libc::poll(&mut fd, 1, 10) };
                        let _ = backend.dispatch_all_clients(&mut ());
                        let _ = backend.flush(None);
                    }
                })
            };
            Self {
                seen,
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for Compositor {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-sandbox-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn context() -> Context {
        Context {
            app_id: "zoom".into(),
            instance_id: "42-abc".into(),
        }
    }

    fn plan(runtime: &Path, wayland: bool) -> Plan {
        Plan {
            exec: "/bin/true".into(),
            read: vec![],
            write: vec![],
            sockets: vec![],
            shared: vec![],
            minimal: false,
            net: Net::All,
            runtime: runtime.to_owned(),
            env: vec![("HOME".into(), "/home/x".into())],
            wayland,
            context: None,
        }
    }

    #[test]
    fn registers_the_socket_with_the_compositor_as_an_autark_sandbox() {
        let dir = scratch("registers");
        let compositor = Compositor::start(&dir, Behaviour::Accept);
        let granted = connect(&dir, "wayland-test".as_ref(), &context()).unwrap();

        let seen = compositor.seen.lock().unwrap();
        assert_eq!(
            seen.calls,
            [
                "create_listener",
                "set_sandbox_engine=org.autark.sandbox",
                "set_app_id=zoom",
                "set_instance_id=42-abc",
                "commit",
                "destroy",
            ]
        );
        // The socket it was told to listen on is the one the app will be given, and it is listening.
        assert_eq!(granted.socket, dir.join(&granted.name));
        assert!(UnixStream::connect(short(&granted.socket).unwrap().1).is_ok());
        assert!(seen.listen.is_some() && seen.close.is_some());
    }

    #[test]
    fn the_compositor_stops_listening_when_the_sandbox_lets_go_of_the_pipe() {
        let _turn = DESCRIPTOR_FLAGS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("pipe");
        let compositor = Compositor::start(&dir, Behaviour::Accept);
        let granted = connect(&dir, "wayland-test".as_ref(), &context()).unwrap();
        let watched = compositor.seen.lock().unwrap().close.take().unwrap();
        let hung_up = || {
            let mut fd = libc::pollfd {
                fd: watched.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd.
            unsafe { libc::poll(&mut fd, 1, 0) };
            fd.revents & libc::POLLHUP != 0
        };
        assert!(!hung_up(), "the pipe is held open while the sandbox lives");
        // The write end is the one that survives exec, so the app keeps it.
        let flags = rustix::io::fcntl_getfd(&granted.close).unwrap();
        assert!(!flags.contains(rustix::io::FdFlags::CLOEXEC));
        drop(granted);
        assert!(hung_up());
    }

    #[test]
    fn a_compositor_without_security_context_gives_the_app_no_wayland() {
        let dir = scratch("missing");
        let _compositor = Compositor::start(&dir, Behaviour::NoGlobal);
        let mut plan = plan(&dir, true);
        let error = wayland_for(&mut plan, "zoom", Some("wayland-test".into())).unwrap_err();

        assert!(error.contains("wp_security_context_manager_v1"), "{error}");
        assert!(error.contains("no Wayland access"), "{error}");
        // Nothing to connect to: no WAYLAND_DISPLAY, no socket, and the real one isn't offered either.
        assert!(plan.context.is_none() && plan.sockets.is_empty());
        assert!(plan.env.iter().all(|(name, _)| name != "WAYLAND_DISPLAY"));
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "only the compositor's own socket is there");
    }

    #[test]
    fn a_compositor_that_refuses_the_context_gives_the_app_no_wayland() {
        let dir = scratch("refuse");
        let _compositor = Compositor::start(&dir, Behaviour::Refuse);
        let mut plan = plan(&dir, true);
        let error = wayland_for(&mut plan, "zoom", Some("wayland-test".into())).unwrap_err();

        assert!(error.contains("no Wayland access"), "{error}");
        assert!(plan.sockets.is_empty());
        assert!(plan.env.iter().all(|(name, _)| name != "WAYLAND_DISPLAY"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn a_compositor_that_cant_be_reached_gives_the_app_no_wayland() {
        let dir = scratch("unreachable");
        let mut plan = plan(&dir, true);
        let error = wayland_for(&mut plan, "zoom", Some("nothing-here".into())).unwrap_err();
        assert!(error.contains("can't reach the compositor"), "{error}");
        let error = wayland_for(&mut plan, "zoom", None).unwrap_err();
        assert!(error.contains("WAYLAND_DISPLAY isn't set"), "{error}");
        assert!(plan.sockets.is_empty() && plan.context.is_none());
    }

    #[test]
    fn the_app_is_given_the_security_context_socket_and_never_the_real_one() {
        let dir = scratch("granted");
        let compositor = Compositor::start(&dir, Behaviour::Accept);
        let mut plan = plan(&dir, true);
        wayland_for(&mut plan, "zoom", Some("wayland-test".into())).unwrap();

        let instance_id = compositor
            .seen
            .lock()
            .unwrap()
            .calls
            .iter()
            .find_map(|call| call.strip_prefix("set_instance_id=").map(str::to_owned))
            .unwrap();
        let name = PathBuf::from(format!("autark-sandbox-wayland-{instance_id}"));
        assert_eq!(plan.sockets, [(dir.join(&name), name.clone())]);
        let display: Vec<_> = plan
            .env
            .iter()
            .filter(|(key, _)| key == "WAYLAND_DISPLAY")
            .collect();
        assert_eq!(display.len(), 1);
        assert_eq!(display[0].1, name.as_os_str());
        assert!(
            plan.sockets
                .iter()
                .all(|(real, _)| real != &dir.join("wayland-test"))
        );
        assert!(
            compositor
                .seen
                .lock()
                .unwrap()
                .calls
                .contains(&"commit".to_owned())
        );
    }

    #[test]
    fn a_profile_without_wayland_asks_nothing_of_the_compositor() {
        let dir = scratch("none");
        let mut plan = plan(&dir, false);
        wayland_for(&mut plan, "calc", None).unwrap();
        assert!(plan.sockets.is_empty() && plan.context.is_none());
        assert!(plan.env.iter().all(|(name, _)| name != "WAYLAND_DISPLAY"));
    }

    #[test]
    fn the_socket_name_goes_when_the_launch_stops_before_the_exec() {
        let dir = scratch("drop");
        let _compositor = Compositor::start(&dir, Behaviour::Accept);
        let granted = connect(&dir, "wayland-test".as_ref(), &context()).unwrap();
        assert!(granted.socket.exists());
        let socket = granted.socket.clone();
        drop(granted);
        assert!(!socket.exists());
    }

    #[test]
    fn unlinking_after_the_namespaces_is_done_once_and_leaves_nothing_for_drop() {
        let dir = scratch("unlink");
        let _compositor = Compositor::start(&dir, Behaviour::Accept);
        let granted = connect(&dir, "wayland-test".as_ref(), &context()).unwrap();
        granted.unlink().unwrap();
        assert!(!granted.socket.exists());
        // Something else takes the name, say through the mounts having changed: drop leaves it alone.
        std::fs::write(&granted.socket, "").unwrap();
        let socket = granted.socket.clone();
        drop(granted);
        assert!(socket.exists());
    }

    #[test]
    fn the_sockets_name_carries_the_instance_id() {
        let dir = scratch("named");
        let _compositor = Compositor::start(&dir, Behaviour::Accept);
        let granted = connect(&dir, "wayland-test".as_ref(), &context()).unwrap();
        assert_eq!(granted.name, Path::new("autark-sandbox-wayland-42-abc"));
    }

    #[test]
    fn only_stdio_and_the_pipe_survive_into_the_app() {
        let _turn = DESCRIPTOR_FLAGS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("seal");
        let _compositor = Compositor::start(&dir, Behaviour::Accept);
        let mut plan = plan(&dir, true);
        wayland_for(&mut plan, "zoom", Some("wayland-test".into())).unwrap();
        // A descriptor the caller leaked, not close-on-exec.
        let leaked = rustix::fs::open("/dev/null", OFlags::RDONLY, Mode::empty()).unwrap();
        assert!(
            !rustix::io::fcntl_getfd(&leaked)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
        seal_fds(&plan).unwrap();
        assert!(
            rustix::io::fcntl_getfd(&leaked)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
        let close = &plan.context.as_ref().unwrap().close;
        assert!(
            !rustix::io::fcntl_getfd(close)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
    }

    fn profile(text: &str) -> Profile {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn a_minimal_profile_reads_none_of_the_desktop() {
        let kith = profile(include_str!("../profiles/kith.toml"));
        let plan = Plan::with(&kith, Path::new("/home/me"), "/run/user/1000".into()).unwrap();
        assert!(plan.minimal);
        for gone in ["/etc", "/sys", "/dev", "/opt/share", "/etc/autark"] {
            assert!(
                !plan.read.contains(&PathBuf::from(gone)),
                "{gone} is readable"
            );
        }
        assert!(plan.read.iter().all(|path| !path.starts_with("/home/me")));
        assert!(plan.read.contains(&PathBuf::from("/usr")));
        assert!(plan.read.contains(&PathBuf::from("/etc/ld.so.cache")));
        for gone in ["/dev/tty", "/dev/shm", "/dev/dri"] {
            assert!(
                !plan.write.contains(&PathBuf::from(gone)),
                "{gone} is writable"
            );
        }
        assert!(
            plan.write
                .contains(&PathBuf::from("/home/me/.local/state/kith"))
        );
        assert_eq!(plan.shared, [PathBuf::from("autark-gate")]);
        assert!(plan.sockets.is_empty() && !plan.wayland);
        assert_eq!(
            plan.net,
            Net::Ports {
                connect: vec![11434],
                bind: vec![]
            }
        );
    }

    #[test]
    fn a_desktop_profile_keeps_the_desktop_list() {
        let app = profile("exec = \"/opt/a/a\"");
        let plan = Plan::with(&app, Path::new("/home/me"), "/run/user/1000".into()).unwrap();
        assert!(!plan.minimal && plan.shared.is_empty());
        assert!(plan.read.contains(&PathBuf::from("/etc")));
        assert!(
            plan.read
                .contains(&PathBuf::from("/home/me/.local/share/fonts"))
        );
        assert!(plan.write.contains(&PathBuf::from("/dev/shm")));
    }

    #[test]
    fn a_missing_gate_folder_is_made_private_and_a_missing_socket_is_left() {
        let dir = scratch("shared");
        let mut plan = plan(&dir, false);
        plan.shared = vec!["autark-gate".into(), "other/x.sock".into()];
        make_shared(&plan).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let made = std::fs::metadata(dir.join("autark-gate")).unwrap();
        assert!(made.is_dir());
        assert_eq!(made.permissions().mode() & 0o777, 0o700);
        assert!(!dir.join("other").exists());
    }

    #[test]
    fn a_folder_is_never_made_through_a_link() {
        let dir = scratch("shared-link");
        std::fs::create_dir(dir.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink("elsewhere", dir.join("x")).unwrap();
        let mut plan = plan(&dir, false);
        plan.shared = vec!["x/new".into(), "y/z".into()];
        make_shared(&plan).unwrap();
        assert!(!dir.join("elsewhere/new").exists());
        use std::os::unix::fs::PermissionsExt;
        for made in ["y", "y/z"] {
            let made = std::fs::symlink_metadata(dir.join(made)).unwrap();
            assert!(made.is_dir());
            assert_eq!(made.permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn each_launch_has_its_own_instance_id() {
        let (first, second) = (Context::new("zoom"), Context::new("zoom"));
        assert_eq!(first.app_id, "zoom");
        assert!(
            first
                .instance_id
                .starts_with(&std::process::id().to_string())
        );
        assert_ne!(first.instance_id, second.instance_id);
    }
}
