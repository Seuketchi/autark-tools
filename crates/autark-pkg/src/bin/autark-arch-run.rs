//! Runs a command of the private Arch root (`/var/lib/autark/arch/root`, kept by `autark-pkg`) in bubblewrap, as you.
//! The wrappers `autark-pkg install` puts in `/usr/bin` call it.
//!
//! The tool sees Arch's `/usr`, `/etc` and `/var` read-only, your home folder and working folder, and the network. It
//! has no capabilities and can raise none, so it cannot change the Arch root it runs from.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const ARCH_ROOT: &str = "var/lib/autark/arch/root";

/// Binding one of these over the private root would hand the tool the system's files in place of Arch's, and no folder
/// inside the read-only ones can be made to bind onto.
const SYSTEM: &[&str] = &[
    "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/opt", "/proc", "/sbin", "/sys", "/usr", "/var",
];

fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("autark-arch-run: {error}");
            std::process::exit(126);
        }
    }
}

/// The tool's exit code.
fn run() -> Result<i32, String> {
    let mut args = std::env::args_os().skip(1);
    let mut root = PathBuf::from("/");
    let mut command = args.next();
    if command.as_deref() == Some("--root".as_ref()) {
        root = args.next().ok_or("--root needs a folder")?.into();
        command = args.next();
    }
    let command = command
        .and_then(|command| command.into_string().ok())
        .filter(|command| !command.is_empty() && !command.contains('/'))
        .ok_or("usage: autark-arch-run [--root <dir>] <command> [args…]")?;
    if std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0) {
        return Err(format!("{command}: not as root: run Arch's tools as yourself"));
    }

    let arch = root.join(ARCH_ROOT);
    if let Err(error) = std::fs::metadata(arch.join("usr/bin")) {
        return Err(format!(
            "{command}: can't open the private Arch root {} ({error})",
            arch.display()
        ));
    }
    // Until this process ends, with the tool.
    let held = hold(&arch).map_err(|error| format!("{command}: {}: {error}", arch.display()))?;
    // Handles out of the tree that is held. They do not pin it: bubblewrap looks up the path each one has, then checks
    // that what it mounted there is what the handle is of. A change that moves the tree as the tool starts can make the
    // start fail, never hand the tool another root.
    let within = |name: &str| match File::open(format!("/proc/self/fd/{}/{name}", held.as_raw_fd())) {
        Ok(folder) => Ok(Some(folder)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && name == "opt" => Ok(None),
        Err(error) => Err(format!("{command}: {}: {error}", arch.join(name).display())),
    };
    let [usr, var, etc, opt] = [within("usr")?, within("var")?, within("etc")?, within("opt")?];
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or("HOME is not set")?;
    let home = home.canonicalize().map_err(|error| format!("{}: {error}", home.display()))?;
    let cwd = std::env::current_dir().map_err(|error| format!("the working folder: {error}"))?;
    if system(&cwd) {
        return Err(format!(
            "{command}: {} is a system folder, which Arch's tools can't see; run it from your home or another folder",
            cwd.display()
        ));
    }

    // Ctrl-C, a closing terminal and `kill` reach every process of a group. bubblewrap must not die of them, or the
    // tool is left without it before the tool can finish its file: it ignores them, and the tool gets back what this
    // process was started with.
    let ignored = ignored_signals();
    let mut defaults = Vec::new();
    for (name, number) in [("HUP", 1), ("INT", 2), ("QUIT", 3), ("TERM", 15)] {
        if ignored & (1 << (number - 1)) == 0 {
            defaults.push(name);
        }
    }

    let mut sandbox = Command::new("/usr/bin/env");
    sandbox.args(["--ignore-signal=HUP,INT,QUIT,TERM", "bwrap"]);
    // The tool goes when this process does, however it goes.
    sandbox.args(["--die-with-parent", "--unshare-user", "--unshare-pid", "--unshare-ipc", "--unshare-uts"]);
    sandbox.args(["--cap-drop", "ALL", "--tmpfs", "/"]);
    let status = status_file().map_err(|error| format!("{command}: {error}"))?;
    sandbox.args(["--json-status-fd", &status.as_raw_fd().to_string()]);
    let mut handles = vec![status.as_raw_fd()];
    for (folder, at) in [(&usr, "/usr"), (&var, "/var"), (&opt, "/opt")] {
        if let Some(folder) = folder {
            handles.push(folder.as_raw_fd());
            sandbox.args(["--ro-bind-fd", &folder.as_raw_fd().to_string(), at]);
        }
    }
    // Writable only until the system's few files below are in place. bubblewrap takes an overlay's source by path only,
    // neither checking what it mounted there nor closing the handle. The bind after it, which the tmpfs on /run then
    // covers, does both for /etc and must stay.
    if let Some(etc) = &etc {
        let etc = etc.as_raw_fd();
        handles.push(etc);
        sandbox.args(["--overlay-src", &format!("/proc/self/fd/{etc}"), "--tmp-overlay", "/etc"]);
        sandbox.args(["--ro-bind-fd", &etc.to_string(), "/run/.arch-etc"]);
    }
    for (link, target) in [("/bin", "usr/bin"), ("/sbin", "usr/bin"), ("/lib", "usr/lib"), ("/lib64", "usr/lib")] {
        sandbox.args(["--symlink", target, link]);
    }
    sandbox.args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", "/run"]);
    // Names, and the time zone.
    for file in ["/etc/resolv.conf", "/etc/hosts", "/etc/localtime"] {
        sandbox.args(["--ro-bind-try", file, file]);
    }
    let home_bound = home != Path::new("/") && !system(&home);
    if home_bound {
        sandbox.arg("--bind").arg(&home).arg(&home);
    }
    if cwd != Path::new("/") && !(home_bound && cwd.starts_with(&home)) {
        sandbox.arg("--bind").arg(&cwd).arg(&cwd);
    }
    sandbox.args(["--remount-ro", "/etc", "--remount-ro", "/"]);
    sandbox.arg("--chdir").arg(&cwd);
    // The system's locales and libraries are not Arch's.
    sandbox.args(["--setenv", "PATH", "/usr/bin", "--setenv", "LANG", "C.UTF-8"]);
    sandbox.arg("--setenv").arg("HOME").arg(&home);
    for (name, _) in std::env::vars_os() {
        let name_text = name.to_string_lossy();
        if name_text.starts_with("LD_") || name_text.starts_with("LC_") || name_text == "LANGUAGE" {
            sandbox.arg("--unsetenv").arg(&name);
        }
    }
    sandbox.arg("/usr/bin/env");
    if !defaults.is_empty() {
        sandbox.arg(format!("--default-signal={}", defaults.join(",")));
    }
    sandbox.arg(Path::new("/usr/bin").join(&command));
    sandbox.args(args.collect::<Vec<OsString>>());
    // SAFETY: fcntl is async-signal-safe, as is required between fork and exec.
    unsafe {
        sandbox.pre_exec(move || {
            // bubblewrap is to have these.
            for &handle in &handles {
                if libc::fcntl(handle, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let code = supervise(sandbox, ignored)?;
    if code != 0 && !ran(status) && !names(&arch, &held).unwrap_or(false) {
        eprintln!("autark-arch-run: {command}: the private Arch root changed while it was starting; run it again");
    }
    Ok(code)
}

/// A file in memory, which bubblewrap writes what becomes of the sandbox into.
fn status_file() -> std::io::Result<File> {
    // SAFETY: a NUL-terminated name.
    let file = unsafe { libc::memfd_create(c"bwrap-status".as_ptr(), libc::MFD_CLOEXEC) };
    if file < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the handle just made, which nothing else owns.
    Ok(unsafe { File::from_raw_fd(file) })
}

/// Whether the tool was ever started: bubblewrap writes an exit code only then, and not for a sandbox it failed to make.
fn ran(mut status: File) -> bool {
    let mut said = String::new();
    status.rewind().and_then(|()| status.read_to_string(&mut said)).is_ok() && said.contains("\"exit-code\"")
}

/// Locks the root the tool runs from: `autark-pkg`, changing the private root, keeps an old one that is locked. A
/// change may swap the root or be removing the old one just now, so it is the one named once the lock is had.
fn hold(arch: &Path) -> std::io::Result<File> {
    loop {
        let held = File::open(arch)?;
        held.lock_shared()?;
        if names(arch, &held)? {
            return Ok(held);
        }
    }
}

/// Whether `arch` still names the folder `held` is a handle of.
fn names(arch: &Path, held: &File) -> std::io::Result<bool> {
    let (locked, named) = (held.metadata()?, std::fs::metadata(arch)?);
    Ok((locked.dev(), locked.ino()) == (named.dev(), named.ino()))
}

/// Runs bubblewrap and waits for it, passing on to the tool a TERM or HUP sent to this process alone (`kill`, a service
/// manager). Nothing ties the tool to this process's parent, so under `nohup` it outlives the terminal.
fn supervise(mut sandbox: Command, ignored: u64) -> Result<i32, String> {
    use std::os::unix::process::ExitStatusExt;
    let forwarded: Vec<libc::c_int> = [libc::SIGHUP, libc::SIGTERM]
        .into_iter()
        .filter(|signal| ignored & (1 << (signal - 1)) == 0)
        .collect();
    // SAFETY: the sets are made by sigemptyset before use, and pthread_sigmask is safe to call after fork.
    let awaited = unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGQUIT, libc::SIG_IGN);
        let mut awaited: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut awaited);
        for &signal in &forwarded {
            libc::sigaddset(&mut awaited, signal);
        }
        // Held for the thread below to take; bubblewrap starts with the mask as it was.
        let mut before: libc::sigset_t = std::mem::zeroed();
        libc::pthread_sigmask(libc::SIG_BLOCK, &awaited, &mut before);
        sandbox.pre_exec(move || {
            libc::pthread_sigmask(libc::SIG_SETMASK, &before, std::ptr::null_mut());
            Ok(())
        });
        awaited
    };
    let mut child = sandbox.spawn().map_err(|error| format!("bwrap: {error}"))?;
    let bubblewrap = child.id();
    if !forwarded.is_empty() {
        std::thread::spawn(move || {
            let mut signal = 0;
            // SAFETY: a set made above, and a place for the signal's number.
            while unsafe { libc::sigwait(&awaited, &mut signal) } == 0 {
                for process in descendants(bubblewrap) {
                    // SAFETY: a plain system call; a process that has gone is an error to ignore.
                    unsafe { libc::kill(process, signal) };
                }
            }
        });
    }
    let status = child.wait().map_err(|error| format!("bwrap: {error}"))?;
    Ok(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}

/// The processes under `ancestor`: the sandbox and the tool.
fn descendants(ancestor: u32) -> Vec<libc::pid_t> {
    let parents: Vec<(libc::pid_t, libc::pid_t)> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let process = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            // "pid (name) state parent …", and the name may hold spaces and brackets.
            let parent = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?;
            Some((process, parent))
        })
        .collect();
    let mut found = vec![ancestor as libc::pid_t];
    let mut next = 0;
    while let Some(&above) = found.get(next) {
        found.extend(parents.iter().filter(|(_, parent)| *parent == above).map(|(process, _)| *process));
        next += 1;
    }
    found.split_off(1)
}

fn system(path: &Path) -> bool {
    // /run has the session's sockets (D-Bus, Wayland); only the disks mounted under /run/media are the person's files.
    SYSTEM.iter().any(|dir| path.starts_with(dir)) || (path.starts_with("/run") && !path.starts_with("/run/media"))
}

/// The signals this process was started with ignoring, as the kernel's mask.
fn ignored_signals() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            let mask = status.lines().find_map(|line| line.strip_prefix("SigIgn:"))?;
            u64::from_str_radix(mask.trim(), 16).ok()
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The session's sockets are under /run, and so are the person's USB disks.
    #[test]
    fn under_run_only_the_mounted_disks_can_be_a_working_folder() {
        assert!(system(Path::new("/run")));
        assert!(system(Path::new("/run/user/1000")));
        assert!(!system(Path::new("/run/media/me/usb")));
        assert!(!system(Path::new("/home/me")));
    }
}
