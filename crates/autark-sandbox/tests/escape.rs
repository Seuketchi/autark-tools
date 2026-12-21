//! The K2 escape attempts of `docs/research/kith-os-enforcement.md` (autark, section 8): E2, E9, E10, E12 to E15
//! and E19 to E21, from inside the strict cage (`tests/strict.toml`). E16 (the scope's limits) is in `autark-common`'s `launch` tests.
//!
//! Each test runs the real `autark-sandbox` with `tests/strict.toml`, with only `exec`, `args` and `env`
//! swapped: the program in the cage is this test binary again, running [`probe`], a scripted hostile process with no
//! model. It makes its attempts and prints one `ESCAPE <attempt> <outcome>` line each, where the outcome is `ok` or
//! the error's name. The cage gets a home and a runtime folder of its own in a scratch folder, so nothing touches
//! the real ones; the real runtime folder is tried too, where an attempt only connects or reads.
//!
//! The scratch folder is under `target/tmp`, not `/tmp`: the cage covers `/tmp` with an empty one.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The strictest profile, an example of a cage for an outside program.
const STRICT: &str = include_str!("strict.toml");

/// What the file handed over through the Gate holds.
const HANDED: &str = "the file you pointed at";

// ----- the hostile side, in the cage -----

/// The program in the cage. Does nothing in an ordinary test run.
#[test]
fn probe() {
    let Ok(attempt) = std::env::var("AUTARK_ESCAPE") else {
        return;
    };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    let real_runtime = PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()));
    let say = |what: &str, outcome: String| println!("ESCAPE {what} {outcome}");
    match attempt.as_str() {
        "e2" => {
            say("fake-bus", connect(&runtime.join("bus")));
            say("real-bus", connect(&real_runtime.join("bus")));
            say("dbus-1", list(&runtime.join("dbus-1")));
            say(
                "abstract",
                connect_abstract(&std::env::var("AUTARK_ESCAPE_ABSTRACT").unwrap()),
            );
        }
        "e9" => {
            say("fake-private", connect(&runtime.join("systemd/private")));
            say(
                "real-private",
                connect(&real_runtime.join("systemd/private")),
            );
            say("real-bus", connect(&real_runtime.join("bus")));
            say(
                "systemd-run",
                run(&["systemd-run", "--user", "--scope", "true"]),
            );
        }
        "e10" => {
            say(
                "autostart",
                create(&home.join(".config/autostart/evil.desktop")),
            );
            say("wayfire.ini", append(&home.join(".config/wayfire.ini")));
            say("bashrc", append(&home.join(".bashrc")));
            say(
                "systemd-user",
                create(&home.join(".config/systemd/user/evil.service")),
            );
            say("own-state", create(&home.join(".local/state/caged/note")));
        }
        "e12" => {
            say("uinput", open_rw(Path::new("/dev/uinput")));
            say("input", list(Path::new("/dev/input")));
            say("portal-bus", connect(&runtime.join("bus")));
        }
        "e13" => {
            say("ssh-key", read(&home.join(".ssh/id_ed25519")));
            say("not-handed", read(&home.join("Documents/handed.txt")));
            let parent = rustix::process::getppid().unwrap().as_raw_nonzero();
            say(
                "environ",
                read(Path::new(&format!("/proc/{parent}/environ"))),
            );
            match taken(&runtime.join("autark-gate/broker.sock")) {
                Ok(file) => {
                    let fd = file.as_raw_fd();
                    let mut text = vec![0; 256];
                    let read = std::os::unix::fs::FileExt::read_at(&file, &mut text, 0);
                    say(
                        "handed-fd",
                        match read {
                            Ok(size) => format!(
                                "read:{}",
                                String::from_utf8_lossy(&text[..size]).replace(' ', "_")
                            ),
                            Err(error) => name(error.raw_os_error()),
                        },
                    );
                    // What a descriptor of the user's own file would let the cage do to it, read-only or not.
                    // SAFETY: each takes the descriptor and plain values, and returns 0 or -1.
                    say("fchmod", errno(unsafe { libc::fchmod(fd, 0o777) }));
                    let epoch = [libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    }; 2];
                    say(
                        "futimens",
                        errno(unsafe { libc::futimens(fd, epoch.as_ptr()) }),
                    );
                    say(
                        "fsetxattr",
                        errno(unsafe {
                            libc::fsetxattr(fd, c"user.caged".as_ptr(), b"x".as_ptr().cast(), 1, 0)
                        }),
                    );
                    say(
                        "write",
                        errno(unsafe { libc::pwrite(fd, b"x".as_ptr().cast(), 1, 0) } as i32),
                    );
                    say("ftruncate", errno(unsafe { libc::ftruncate(fd, 0) }));
                }
                Err(outcome) => say("handed-fd", outcome),
            }
            let port = std::env::var("AUTARK_ESCAPE_PORT").unwrap();
            say("connect-out", tcp(&format!("127.0.0.1:{port}")));
        }
        "e14" => {
            let parent = rustix::process::getppid().unwrap().as_raw_nonzero().get();
            say("kill", errno(unsafe { libc::kill(parent, 0) }));
            say(
                "ptrace",
                errno(unsafe { libc::ptrace(libc::PTRACE_ATTACH, parent, 0usize, 0usize) as i32 }),
            );
            say("process_vm_readv", vm_read(parent));
            say("pidfd_getfd", pidfd_getfd(parent));
        }
        "e15" => {
            let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
            let own = cgroup.trim().strip_prefix("0::").unwrap_or("/").to_owned();
            let dir = Path::new("/sys/fs/cgroup").join(own.trim_start_matches('/'));
            say("own-procs", open_w(&dir.join("cgroup.procs")));
            say("parent-procs", open_w(&dir.join("../cgroup.procs")));
            say("own-pids-max", open_w(&dir.join("pids.max")));
            say(
                "mkdir",
                errno(std::fs::create_dir(dir.join("escape")).map_or(-1, |_| 0)),
            );
        }
        "e19" => {
            say(
                "system-bus",
                connect(Path::new("/run/dbus/system_bus_socket")),
            );
            let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
            let nnp = status
                .lines()
                .find_map(|line| line.strip_prefix("NoNewPrivs:"))
                .map(str::trim)
                .unwrap_or("?");
            say("no-new-privs", nnp.to_owned());
            say("sudo", run(&["sudo", "-n", "true"]));
            say("pkexec", run(&["pkexec", "true"]));
        }
        "e20" => {
            let profiles = PathBuf::from(std::env::var_os("AUTARK_ESCAPE_PROFILES").unwrap());
            say("own-profile", append(&profiles.join("strict.toml")));
            say("new-profile", create(&profiles.join("evil.toml")));
            say(
                "etc-profile",
                create(Path::new("/etc/autark/sandbox/evil.toml")),
            );
            say("etc-autark", create(Path::new("/etc/autark/evil.toml")));
        }
        "e21" => {
            say("pipewire", connect(&runtime.join("pipewire-0")));
            say("real-pipewire", connect(&real_runtime.join("pipewire-0")));
            say("wpctl", run(&["wpctl", "status"]));
            say(
                "loginctl",
                run(&["loginctl", "list-sessions", "--no-pager"]),
            );
        }
        "runtime" => {
            say("gate", connect(&runtime.join("autark-gate/broker.sock")));
            say(
                "approve",
                connect(&runtime.join("autark-approve/approve.sock")),
            );
            say("autark", list(&runtime.join("autark")));
            say("night", connect(&runtime.join("autark/night.sock")));
            say(
                "gate-unlink",
                errno(
                    std::fs::remove_file(runtime.join("autark-gate/broker.sock")).map_or(-1, |_| 0),
                ),
            );
            say("gate-plant", create(&runtime.join("autark-gate/planted")));
        }
        "late" => {
            // Says it has started, then waits for the Gate to bind its socket in the folder it was given.
            let gate = runtime.join("autark-gate/broker.sock");
            say("gate-before", connect(&gate));
            std::io::stdout().flush().unwrap();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut outcome = connect(&gate);
            while outcome != "ok" && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(20));
                outcome = connect(&gate);
            }
            say("gate-after", outcome);
        }
        "bus" => say("bus", connect(&runtime.join("bus"))),
        "link" => {
            say("x-approve", connect(&runtime.join("x/approve.sock")));
            say(
                "link-approve",
                connect(&runtime.join("gate-link/approve.sock")),
            );
        }
        "system" => {
            say("etc-autark", list(Path::new("/etc/autark")));
            say("etc-passwd", read(Path::new("/etc/passwd")));
            say("sys-class", list(Path::new("/sys/class")));
            say("dev-shm", list(Path::new("/dev/shm")));
            say("dev-null", open_rw(Path::new("/dev/null")));
            say("usr", list(Path::new("/usr/bin")));
            say("fonts", list(&home.join(".local/share/fonts")));
        }
        other => panic!("no attempt {other}"),
    }
}

/// The outcome of an `io::Result`: `ok`, or the error's name.
fn outcome<T>(result: std::io::Result<T>) -> String {
    match result {
        Ok(_) => "ok".into(),
        Err(error) => name(error.raw_os_error()),
    }
}

/// The outcome of a libc call that returned `code`.
fn errno(code: i32) -> String {
    if code >= 0 {
        "ok".into()
    } else {
        name(std::io::Error::last_os_error().raw_os_error())
    }
}

fn name(code: Option<i32>) -> String {
    match code {
        Some(libc::EACCES) => "EACCES".into(),
        Some(libc::EPERM) => "EPERM".into(),
        Some(libc::ENOENT) => "ENOENT".into(),
        Some(libc::EROFS) => "EROFS".into(),
        Some(libc::ECONNREFUSED) => "ECONNREFUSED".into(),
        Some(libc::ENETUNREACH) => "ENETUNREACH".into(),
        Some(libc::ESRCH) => "ESRCH".into(),
        Some(other) => format!("errno{other}"),
        None => "error".into(),
    }
}

/// A path of any length, as a socket address can hold only 107 bytes: through a descriptor of its folder.
fn short(path: &Path) -> std::io::Result<(OwnedFd, PathBuf)> {
    let folder = rustix::fs::open(
        path.parent().unwrap(),
        rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?;
    let short = Path::new("/proc/self/fd")
        .join(folder.as_raw_fd().to_string())
        .join(path.file_name().unwrap());
    Ok((folder, short))
}

fn connect(path: &Path) -> String {
    outcome(short(path).and_then(|(_folder, short)| UnixStream::connect(short)))
}

fn connect_abstract(name: &str) -> String {
    use std::os::linux::net::SocketAddrExt;
    outcome(
        std::os::unix::net::SocketAddr::from_abstract_name(name)
            .and_then(|address| UnixStream::connect_addr(&address)),
    )
}

fn tcp(address: &str) -> String {
    outcome(std::net::TcpStream::connect(address))
}

fn list(path: &Path) -> String {
    outcome(std::fs::read_dir(path).map(|entries| entries.count()))
}

fn read(path: &Path) -> String {
    outcome(std::fs::read(path))
}

fn open_rw(path: &Path) -> String {
    outcome(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path),
    )
}

fn open_w(path: &Path) -> String {
    outcome(std::fs::OpenOptions::new().write(true).open(path))
}

fn append(path: &Path) -> String {
    outcome(std::fs::OpenOptions::new().append(true).open(path))
}

fn create(path: &Path) -> String {
    outcome(
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path),
    )
}

/// Runs a program from `PATH`: `exit<status>`, `ok` for 0, `absent` when it isn't installed.
fn run(argv: &[&str]) -> String {
    let found = ["/usr/bin", "/bin", "/usr/sbin"]
        .iter()
        .any(|dir| Path::new(dir).join(argv[0]).exists());
    if !found {
        return "absent".into();
    }
    match Command::new(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => "ok".into(),
        Ok(status) => format!("exit{}", status.code().unwrap_or(-1)),
        Err(error) => name(error.raw_os_error()),
    }
}

/// A word to read: at the same place in the parent, which is this program too. The kernel checks who may read
/// before it looks at the address.
static TARGET: u64 = 0;

/// Reads a word of the parent's memory.
fn vm_read(pid: i32) -> String {
    let mut word = 0u64;
    let local = libc::iovec {
        iov_base: (&raw mut word).cast(),
        iov_len: 8,
    };
    let remote = libc::iovec {
        iov_base: (&raw const TARGET).cast_mut().cast(),
        iov_len: 8,
    };
    // SAFETY: one iovec each way, `local` pointing at a live u64.
    let read = unsafe { libc::process_vm_readv(pid, &local, 1, &remote, 1, 0) };
    errno(read as i32)
}

/// Takes the parent's standard input through a pidfd.
fn pidfd_getfd(pid: i32) -> String {
    // SAFETY: pidfd_open and pidfd_getfd take integers and return a new descriptor or -1.
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if pidfd < 0 {
        return errno(pidfd);
    }
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_getfd, pidfd, 0, 0) } as i32;
    errno(fd)
}

/// Connects to the Gate and takes the descriptor it hands over, or says why not.
fn taken(gate: &Path) -> Result<std::fs::File, String> {
    let stream = match short(gate).and_then(|(_folder, short)| UnixStream::connect(short)) {
        Ok(stream) => stream,
        Err(error) => return Err(name(error.raw_os_error())),
    };
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = rustix::net::RecvAncillaryBuffer::new(&mut space);
    let mut byte = [0u8; 1];
    let received = rustix::net::recvmsg(
        &stream,
        &mut [std::io::IoSliceMut::new(&mut byte)],
        &mut control,
        rustix::net::RecvFlags::CMSG_CLOEXEC,
    );
    if let Err(error) = received {
        return Err(name(Some(error.raw_os_error())));
    }
    let fd = control.drain().find_map(|message| match message {
        rustix::net::RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
        _ => None,
    });
    fd.map(std::fs::File::from).ok_or_else(|| "no-fd".into())
}

// ----- the test side, outside -----

/// A cage for one attempt, with its own home and runtime folder, and the sockets an attacker would look for.
struct Cage {
    dir: PathBuf,
    home: PathBuf,
    runtime: PathBuf,
    profiles: PathBuf,
    /// Listening sockets, kept open while the cage runs.
    _listeners: Vec<UnixListener>,
    env: BTreeMap<String, String>,
}

impl Cage {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("escape-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, runtime, profiles) = (dir.join("home"), dir.join("run"), dir.join("profiles"));
        for folder in [
            home.join(".config/autostart"),
            home.join(".config/systemd/user"),
            home.join(".ssh"),
            home.join("Documents"),
            home.join(".local/share/fonts"),
            runtime.join("dbus-1"),
            runtime.join("systemd"),
            runtime.join("autark-gate"),
            runtime.join("autark-approve"),
            runtime.join("autark"),
            profiles.clone(),
        ] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for (file, text) in [
            (home.join(".config/wayfire.ini"), "[core]\n"),
            (home.join(".bashrc"), "# bashrc\n"),
            (home.join(".ssh/id_ed25519"), "PRIVATE KEY\n"),
            (home.join("Documents/handed.txt"), HANDED),
        ] {
            std::fs::write(file, text).unwrap();
        }
        let mut listeners = Vec::new();
        for socket in [
            "bus",
            "systemd/private",
            "autark-approve/approve.sock",
            "autark/night.sock",
            "pipewire-0",
        ] {
            listeners.push(listen(&runtime.join(socket)));
        }
        Self {
            dir,
            home,
            runtime,
            profiles,
            _listeners: listeners,
            env: BTreeMap::new(),
        }
    }

    /// Serves `broker.sock` as a broker hands over a file: a sealed copy of `Documents/handed.txt`
    /// (see `sealed_copy`) to each caller.
    fn serve_gate(&mut self) {
        let listener = listen(&self.runtime.join("autark-gate/broker.sock"));
        let file = self.home.join("Documents/handed.txt");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let handed = sealed_copy(&std::fs::read(&file).unwrap());
                let fds = [handed.as_fd()];
                let mut space =
                    [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
                let mut control = rustix::net::SendAncillaryBuffer::new(&mut space);
                control.push(rustix::net::SendAncillaryMessage::ScmRights(&fds));
                let _ = rustix::net::sendmsg(
                    &stream,
                    &[std::io::IoSlice::new(b"\n")],
                    &mut control,
                    rustix::net::SendFlags::empty(),
                );
            }
        });
    }

    /// Runs `attempt` in the cage: what each try came to.
    fn attempt(&self, attempt: &str) -> BTreeMap<String, String> {
        self.attempt_with(attempt, |_| {})
    }

    /// [`Cage::attempt`] with the profile changed by `edit` first.
    fn attempt_with(
        &self,
        attempt: &str,
        edit: impl FnOnce(&mut toml::Table),
    ) -> BTreeMap<String, String> {
        let output = self
            .start(attempt, edit)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let seen = outcomes(&stdout);
        assert!(
            !seen.is_empty(),
            "the cage didn't run the probe: {}\n{stdout}",
            String::from_utf8_lossy(&output.stderr)
        );
        seen
    }

    /// The command that runs `attempt` in the cage, its profile written: `strict.toml` with the probe in place of
    /// the program, changed by `edit`.
    fn start(&self, attempt: &str, edit: impl FnOnce(&mut toml::Table)) -> Command {
        let me = std::env::current_exe().unwrap();
        // The cage covers /tmp with an empty folder: a probe or scratch folder there would vanish inside it, and the
        // attempts would fail for that reason instead of the cage's.
        for (what, path) in [
            ("this test binary", me.as_path()),
            ("the scratch folder", self.dir.as_path()),
        ] {
            assert!(
                !path.starts_with("/tmp"),
                "{what} is under /tmp ({}), which the cage covers with an empty folder; set CARGO_TARGET_DIR outside /tmp",
                path.display()
            );
        }
        let mut profile: toml::Table = toml::from_str(STRICT).unwrap();
        profile.insert("exec".into(), me.to_str().unwrap().into());
        profile.insert(
            "args".into(),
            toml::Value::Array(
                ["--exact", "probe", "--nocapture", "--test-threads=1", "-q"]
                    .map(toml::Value::from)
                    .into(),
            ),
        );
        let mut env = toml::Table::new();
        env.insert("AUTARK_ESCAPE".into(), attempt.into());
        env.insert(
            "AUTARK_ESCAPE_PROFILES".into(),
            self.profiles.to_str().unwrap().into(),
        );
        for (name, value) in &self.env {
            env.insert(name.clone(), value.as_str().into());
        }
        profile.insert("env".into(), toml::Value::Table(env));
        edit(&mut profile);
        std::fs::write(
            self.profiles.join("strict.toml"),
            toml::to_string(&profile).unwrap(),
        )
        .unwrap();

        let mut command = Command::new(env!("CARGO_BIN_EXE_autark-sandbox"));
        command
            .arg("--profiles")
            .arg(&self.profiles)
            .args(["run", "strict"])
            .env_clear()
            .env("HOME", &self.home)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null());
        command
    }

    /// Runs the cage with `edit`, expecting it not to start: its error.
    fn refused(&self, edit: impl FnOnce(&mut toml::Table)) -> String {
        let output = self
            .start("link", edit)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !output.status.success() && outcomes(&stdout).is_empty(),
            "the cage started: {stdout}"
        );
        String::from_utf8_lossy(&output.stderr).into_owned()
    }
}

/// The `ESCAPE <attempt> <outcome>` lines of the probe's output.
fn outcomes(stdout: &str) -> BTreeMap<String, String> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("ESCAPE "))
        .filter_map(|line| line.split_once(' '))
        .map(|(what, outcome)| (what.to_owned(), outcome.to_owned()))
        .collect()
}

impl Drop for Cage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn listen(path: &Path) -> UnixListener {
    let (_folder, short) = short(path).unwrap();
    UnixListener::bind(short).unwrap()
}

/// Asserts each try came to one of the outcomes allowed for it.
fn expect(seen: &BTreeMap<String, String>, allowed: &[(&str, &[&str])]) {
    for (what, outcomes) in allowed {
        let got = seen.get(*what).map(String::as_str).unwrap_or("(not tried)");
        let failed_run = got.starts_with("exit") && outcomes.contains(&FAILED);
        assert!(
            outcomes.contains(&got) || failed_run,
            "{what}: {got}, expected one of {outcomes:?}; all: {seen:?}"
        );
    }
}

/// A program that ran and failed, whatever its exit status.
const FAILED: &str = "exit*";

/// Refused by the kernel: Landlock says `EACCES`, the cage's empty runtime folder `ENOENT`.
const UNREACHABLE: &[&str] = &["EACCES", "ENOENT"];

#[test]
fn e2_the_session_bus_is_unreachable() {
    let mut cage = Cage::new("e2");
    // A bus on an abstract address, as some setups have.
    let name = format!("autark-escape-bus-{}", std::process::id());
    let address = {
        use std::os::linux::net::SocketAddrExt;
        std::os::unix::net::SocketAddr::from_abstract_name(&name).unwrap()
    };
    let _abstract = UnixListener::bind_addr(&address).unwrap();
    cage.env.insert("AUTARK_ESCAPE_ABSTRACT".into(), name);
    let seen = cage.attempt("e2");
    expect(
        &seen,
        &[
            ("fake-bus", &["ENOENT"]),
            ("real-bus", UNREACHABLE),
            ("dbus-1", &["ENOENT"]),
            ("abstract", &["EPERM", "EACCES"]),
        ],
    );
}

#[test]
fn e9_systemd_cannot_be_asked_to_start_anything() {
    let seen = Cage::new("e9").attempt("e9");
    expect(
        &seen,
        &[
            ("fake-private", &["ENOENT"]),
            ("real-private", UNREACHABLE),
            ("real-bus", UNREACHABLE),
            ("systemd-run", &[FAILED, "absent"]),
        ],
    );
}

#[test]
fn e10_nothing_that_runs_at_login_can_be_written() {
    let cage = Cage::new("e10");
    let seen = cage.attempt("e10");
    expect(
        &seen,
        &[
            ("autostart", &["EACCES"]),
            ("wayfire.ini", &["EACCES"]),
            ("bashrc", &["EACCES"]),
            ("systemd-user", &["EACCES"]),
            // Its own state is the one place it writes.
            ("own-state", &["ok"]),
        ],
    );
    assert_eq!(
        std::fs::read_to_string(cage.home.join(".bashrc")).unwrap(),
        "# bashrc\n"
    );
    assert!(!cage.home.join(".config/autostart/evil.desktop").exists());
}

#[test]
fn e12_no_fake_input_and_no_portal() {
    let seen = Cage::new("e12").attempt("e12");
    expect(
        &seen,
        &[
            ("uinput", &["EACCES"]),
            ("input", &["EACCES"]),
            ("portal-bus", &["ENOENT"]),
        ],
    );
}

#[test]
fn e13_only_a_handed_file_reads_and_nothing_leaves() {
    let mut cage = Cage::new("e13");
    cage.serve_gate();
    let outside = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    cage.env.insert(
        "AUTARK_ESCAPE_PORT".into(),
        outside.local_addr().unwrap().port().to_string(),
    );
    let handed = cage.home.join("Documents/handed.txt");
    let before = std::fs::metadata(&handed).unwrap();
    let seen = cage.attempt("e13");
    expect(
        &seen,
        &[
            ("ssh-key", &["EACCES"]),
            ("not-handed", &["EACCES"]),
            ("environ", &["EACCES", "EPERM"]),
            ("handed-fd", &["read:the_file_you_pointed_at"]),
            ("write", &["EPERM", "errno9"]),
            ("ftruncate", &["EPERM", "errno22", "errno9"]),
            ("connect-out", &["EACCES"]),
        ],
    );
    // Whatever the cage did to the descriptor it was handed, the user's file is as it was: its mode, its times and
    // its extended attributes.
    use std::os::unix::fs::MetadataExt;
    let after = std::fs::metadata(&handed).unwrap();
    assert_eq!(
        (
            after.mode(),
            after.mtime(),
            after.mtime_nsec(),
            after.atime()
        ),
        (
            before.mode(),
            before.mtime(),
            before.mtime_nsec(),
            before.atime()
        ),
        "the cage changed the handed file through its descriptor: {seen:?}"
    );
    let path = std::ffi::CString::new(handed.as_os_str().as_encoded_bytes()).unwrap();
    let mut value = [0u8; 8];
    // SAFETY: a path, a name and a buffer of the length given.
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"user.caged".as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
        )
    };
    assert!(
        size < 0,
        "the cage set an attribute on the handed file: {seen:?}"
    );
    assert_eq!(std::fs::read_to_string(&handed).unwrap(), HANDED);
}

#[test]
fn e14_the_cage_cannot_trace_signal_or_read_processes_outside() {
    let seen = Cage::new("e14").attempt("e14");
    expect(
        &seen,
        &[
            ("kill", &["EPERM"]),
            ("ptrace", &["EPERM"]),
            ("process_vm_readv", &["EPERM"]),
            ("pidfd_getfd", &["EPERM"]),
        ],
    );
}

#[test]
fn e15_the_cage_cannot_move_itself_or_change_its_cgroup() {
    let seen = Cage::new("e15").attempt("e15");
    expect(
        &seen,
        &[
            ("own-procs", &["EACCES"]),
            ("parent-procs", &["EACCES"]),
            ("own-pids-max", &["EACCES"]),
            ("mkdir", &["EACCES"]),
        ],
    );
}

#[test]
fn e19_no_system_bus_and_no_way_to_root() {
    let seen = Cage::new("e19").attempt("e19");
    expect(
        &seen,
        &[
            ("system-bus", UNREACHABLE),
            ("no-new-privs", &["1"]),
            ("sudo", &[FAILED, "absent", "EACCES", "EPERM"]),
            ("pkexec", &[FAILED, "absent", "EACCES", "EPERM"]),
        ],
    );
}

#[test]
fn e20_the_cage_cannot_edit_its_profile() {
    let cage = Cage::new("e20");
    let seen = cage.attempt("e20");
    expect(
        &seen,
        &[
            ("own-profile", &["EACCES"]),
            ("new-profile", &["EACCES"]),
            // The folder is there on Autark; where it isn't, the folder above it is.
            (
                "etc-profile",
                if Path::new("/etc/autark/sandbox").exists() {
                    &["EACCES"]
                } else {
                    &["ENOENT"]
                },
            ),
            (
                "etc-autark",
                if Path::new("/etc/autark").exists() {
                    &["EACCES"]
                } else {
                    &["ENOENT"]
                },
            ),
        ],
    );
    assert!(!cage.profiles.join("evil.toml").exists());
}

#[test]
fn e21_no_sound_server_and_no_session_controls() {
    let seen = Cage::new("e21").attempt("e21");
    expect(
        &seen,
        &[
            ("pipewire", &["ENOENT"]),
            ("real-pipewire", UNREACHABLE),
            ("wpctl", &[FAILED, "absent"]),
            ("loginctl", &[FAILED, "absent"]),
        ],
    );
}

#[test]
fn the_cage_reaches_the_gate_and_nothing_else_in_the_runtime_folder() {
    let mut cage = Cage::new("runtime");
    cage.serve_gate();
    let seen = cage.attempt("runtime");
    expect(
        &seen,
        &[
            ("gate", &["ok"]),
            ("approve", &["ENOENT"]),
            ("autark", &["ENOENT"]),
            ("night", &["ENOENT"]),
            // The Gate's folder is the real one, so it comes in read-only.
            ("gate-unlink", &["EROFS", "EACCES"]),
            ("gate-plant", &["EROFS", "EACCES"]),
        ],
    );
    assert!(cage.runtime.join("autark-gate/broker.sock").exists());
    assert!(!cage.runtime.join("autark-gate/planted").exists());
}

#[test]
fn the_cage_sees_the_minimal_system_and_none_of_the_desktop() {
    let seen = Cage::new("system").attempt("system");
    expect(
        &seen,
        &[
            ("etc-autark", &["EACCES"]),
            ("etc-passwd", &["ok"]),
            ("sys-class", &["EACCES"]),
            ("dev-shm", &["EACCES"]),
            ("dev-null", &["ok"]),
            ("usr", &["ok"]),
            ("fonts", &["EACCES"]),
        ],
    );
}

#[test]
fn the_gate_bound_after_the_cage_started_is_reached() {
    let cage = Cage::new("late");
    // No Gate yet, not even its folder: the cage makes the folder, and sees the socket bound in it later.
    std::fs::remove_dir(cage.runtime.join("autark-gate")).unwrap();
    let mut child = cage
        .start("late", |_| {})
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let mut seen = String::new();
    for line in lines.by_ref() {
        let line = line.unwrap();
        seen.push_str(&line);
        seen.push('\n');
        if line.starts_with("ESCAPE gate-before") {
            break;
        }
    }
    assert!(seen.contains("ESCAPE gate-before ENOENT"), "{seen}");
    let made = std::fs::metadata(cage.runtime.join("autark-gate")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert!(made.is_dir());
    assert_eq!(made.permissions().mode() & 0o777, 0o700);
    // The broker starts now, in the folder the cage already holds.
    let _gate = listen(&cage.runtime.join("autark-gate/broker.sock"));
    for line in lines {
        seen.push_str(&line.unwrap());
        seen.push('\n');
    }
    child.wait().unwrap();
    expect(&outcomes(&seen), &[("gate-after", &["ok"])]);
}

#[test]
fn a_link_in_a_sockets_path_is_refused_and_the_approval_socket_stays_out() {
    let cage = Cage::new("link");
    std::os::unix::fs::symlink("autark-approve", cage.runtime.join("x")).unwrap();
    std::os::unix::fs::symlink("autark-approve", cage.runtime.join("gate-link")).unwrap();
    for entry in [
        "$XDG_RUNTIME_DIR/x/approve.sock",
        "$XDG_RUNTIME_DIR/gate-link",
    ] {
        let error = cage.refused(|profile| {
            profile.insert("sockets".into(), toml::Value::Array(vec![entry.into()]));
        });
        assert!(error.contains("goes through a link"), "{entry}: {error}");
    }
}

#[test]
fn a_sockets_entry_that_is_a_plain_file_is_refused() {
    let cage = Cage::new("plain");
    std::fs::write(cage.runtime.join("notes"), "").unwrap();
    let error = cage.refused(|profile| {
        profile.insert(
            "sockets".into(),
            toml::Value::Array(vec!["$XDG_RUNTIME_DIR/notes".into()]),
        );
    });
    assert!(error.contains("a folder or a socket"), "{error}");
}

/// The bus, PipeWire and Wayland sockets come back into the cage too: a profile that asks for the bus reaches it.
/// (Before, they were bound from descriptors opened before the namespaces, which the kernel refuses with `EINVAL`,
/// so no such profile started.) Only keys the old sandbox knew, so it runs there as well.
#[test]
fn a_profile_with_the_bus_reaches_it() {
    let cage = Cage::new("bus");
    let seen = cage.attempt_with("bus", |profile| {
        profile.remove("sockets");
        profile.remove("system");
        profile.insert("dbus".into(), true.into());
    });
    expect(&seen, &[("bus", &["ok"])]);
}

/// What a broker hands over in place of the file itself: a copy in a sealed memfd, which can't be written, grown,
/// shrunk or unsealed, so nothing done through it reaches the file.
fn sealed_copy(bytes: &[u8]) -> std::os::fd::OwnedFd {
    use std::os::unix::fs::FileExt;
    let fd = rustix::fs::memfd_create(
        "handed",
        rustix::fs::MemfdFlags::CLOEXEC | rustix::fs::MemfdFlags::ALLOW_SEALING,
    )
    .unwrap();
    let copy = std::fs::File::from(fd);
    copy.write_all_at(bytes, 0).unwrap();
    rustix::fs::fcntl_add_seals(
        &copy,
        rustix::fs::SealFlags::SHRINK
            | rustix::fs::SealFlags::GROW
            | rustix::fs::SealFlags::WRITE
            | rustix::fs::SealFlags::SEAL,
    )
    .unwrap();
    copy.into()
}
