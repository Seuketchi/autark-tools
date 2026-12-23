//! Runs a command of the private Arch root (`/var/lib/autark/arch/root`, kept by `autark-pkg`) in bubblewrap, as you.
//! The wrappers `autark-pkg install` puts in `/usr/local/bin` call it.
//!
//! The tool sees Arch's `/usr`, `/etc` and `/var` read-only, your home folder and working folder, and the network. It
//! has no capabilities and can raise none, so it cannot change the Arch root it runs from.

use std::ffi::OsString;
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
    if let Err(error) = run() {
        eprintln!("autark-arch-run: {error}");
        std::process::exit(126);
    }
}

fn run() -> Result<(), String> {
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

    let arch = root.join(ARCH_ROOT);
    // Also what a person sees while autark-pkg holds the root closed for an install or an upgrade.
    if let Err(error) = std::fs::metadata(arch.join("usr/bin")) {
        return Err(format!(
            "{command}: can't open the private Arch root {} ({error}); is autark-pkg installing or upgrading?",
            arch.display()
        ));
    }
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

    // Ctrl-C reaches every process of the terminal's group. bubblewrap must not die of it, or it takes the tool down
    // before the tool can finish its file: it ignores the signal, and the tool gets the default back.
    let ignored = ignored_signals();
    let mut defaults = Vec::new();
    for (name, number) in [("INT", 2), ("QUIT", 3)] {
        if ignored & (1 << (number - 1)) == 0 {
            defaults.push(name);
        }
    }

    let mut sandbox = Command::new("/usr/bin/env");
    sandbox.args(["--ignore-signal=INT,QUIT", "bwrap"]);
    sandbox.args(["--die-with-parent", "--unshare-user", "--unshare-pid", "--unshare-ipc", "--unshare-uts"]);
    sandbox.args(["--cap-drop", "ALL", "--tmpfs", "/"]);
    for dir in ["usr", "var"] {
        sandbox.arg("--ro-bind").arg(arch.join(dir)).arg(Path::new("/").join(dir));
    }
    sandbox.arg("--ro-bind-try").arg(arch.join("opt")).arg("/opt");
    // Writable only until the system's few files below are in place.
    sandbox.arg("--overlay-src").arg(arch.join("etc")).args(["--tmp-overlay", "/etc"]);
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
    sandbox.arg(Path::new("/usr/bin").join(command));
    sandbox.args(args.collect::<Vec<OsString>>());
    Err(format!("bwrap: {}", sandbox.exec()))
}

fn system(path: &Path) -> bool {
    SYSTEM.iter().any(|dir| path.starts_with(dir))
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
