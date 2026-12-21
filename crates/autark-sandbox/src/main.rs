//! Sandbox launcher: runs vendor binaries under a per-app Landlock profile.
//!
//! `autark-sandbox run <app> [args…]` reads `/etc/autark/sandbox/<app>.toml`, enters the sandbox and execs
//! the app in its place, so the launcher, the dock and the task manager see the app itself. Desktop files for
//! vendor apps run it as `Exec=autark-sandbox run <app> %U`.

mod profile;
mod sandbox;

use std::os::unix::process::CommandExt;
use std::path::PathBuf;

use profile::Profile;

const PROFILES: &str = "/etc/autark/sandbox";
const USAGE: &str = "usage: autark-sandbox [--profiles <dir>] <command>

  run <app> [args…]    run an app inside its profile's sandbox
  check <app>          show what the profile lets through, and what this kernel can enforce
  list                 the apps with profiles

  --profiles <dir>     profiles folder (default /etc/autark/sandbox)
  --no-namespace       development only: skip the namespaces (Ubuntu's AppArmor blocks them);
                       the session bus and other sockets stay reachable unless Landlock ABI 9 covers them";

fn main() {
    if let Err(error) = run() {
        eprintln!("autark-sandbox: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let (mut dir, mut namespace) = (PathBuf::from(PROFILES), true);
    let mut words = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--profiles" if words.is_empty() => {
                dir = args.next().ok_or("--profiles needs a folder")?.into()
            }
            "--no-namespace" if words.is_empty() => namespace = false,
            "-h" | "--help" if words.is_empty() => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => {
                words.push(arg);
                // Everything after the app name belongs to the app.
                if words.len() == 2 && words[0] == "run" {
                    words.extend(args.by_ref());
                }
            }
        }
    }
    match words
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["run", app, ..] => launch(app, &Profile::load(&dir, app)?, &words[2..], namespace),
        ["check", app] => check(&Profile::load(&dir, app)?),
        ["list"] => {
            let mut names: Vec<String> = std::fs::read_dir(&dir)
                .map_err(|error| format!("{}: {error}", dir.display()))?
                .flatten()
                .filter_map(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .strip_suffix(".toml")
                        .map(str::to_owned)
                })
                .collect();
            names.sort();
            for name in names {
                let description = Profile::load(&dir, &name)
                    .map(|profile| profile.description)
                    .unwrap_or_else(|error| format!("(broken: {error})"));
                println!("{name}  {description}");
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn launch(app: &str, profile: &Profile, extra: &[String], namespace: bool) -> Result<(), String> {
    let mut plan = sandbox::Plan::new(profile)?;
    // A minimal profile is an agent's cage: without the namespaces its runtime folder is the real one, writable, and
    // without ABI 9 nothing keeps it off the system bus and the other sockets outside it.
    if plan.minimal && !namespace {
        return Err("system = \"minimal\" doesn't run with --no-namespace".into());
    }
    // Without the namespaces there is no read-only mount to put them in, and Landlock alone would follow a link.
    if !plan.shared.is_empty() && !namespace {
        return Err("a profile with sockets doesn't run with --no-namespace".into());
    }
    if plan.minimal && landlock_abi() < 9 {
        return Err(format!(
            "system = \"minimal\" needs Landlock ABI 9 (Linux 7.1) to keep the app off Unix sockets; this kernel has ABI {}",
            landlock_abi()
        ));
    }
    // The compositor's own socket stays in the runtime folder without the namespaces; only Landlock ABI 9
    // can keep the app off it, and an app that can reach it can screencopy.
    if !namespace && plan.wayland && landlock_abi() < 9 {
        return Err(format!(
            "--no-namespace needs Landlock ABI 9 (Linux 7.1) for a profile with Wayland, or the app could reach the compositor's own socket; this kernel has ABI {}",
            landlock_abi()
        ));
    }
    // Before the namespaces hide the compositor: the app gets a security-context socket or no Wayland at all.
    sandbox::wayland(&mut plan, app)?;
    if namespace {
        sandbox::make_shared(&plan)?;
        sandbox::namespaces(&plan)?;
    }
    for path in &profile.write {
        if let Ok(path) = profile::expand(
            path,
            std::path::Path::new(&std::env::var_os("HOME").unwrap_or_default()),
        ) {
            // A writable folder the app expects is made for it, so its first run doesn't fail.
            let _ = std::fs::create_dir_all(path);
        }
    }
    let enforced = sandbox::landlock(&plan)?;
    if plan.minimal && !enforced.sockets {
        return Err(
            "Landlock didn't enforce Unix-socket connects, which system = \"minimal\" needs".into(),
        );
    }
    if !namespace && plan.wayland && !enforced.sockets {
        return Err("Landlock didn't enforce Unix-socket connects, so the app could reach the compositor's own socket".into());
    }
    if !namespace && !enforced.sockets {
        eprintln!(
            "autark-sandbox: warning: without namespaces and Landlock ABI 9, the app can reach the session bus"
        );
    }
    sandbox::seal_fds(&plan)?;
    let error = std::process::Command::new(&plan.exec)
        .args(&profile.args)
        .args(extra)
        .env_clear()
        .envs(plan.env.iter().map(|(name, value)| (name, value)))
        .exec();
    Err(format!("{}: {error}", plan.exec.display()))
}

fn check(profile: &Profile) -> Result<(), String> {
    let plan = sandbox::Plan::new(profile)?;
    let abi = landlock_abi();
    println!("{}  {}", plan.exec.display(), profile.description);
    println!(
        "  Landlock ABI {abi} (files{}{}{})",
        if abi >= 4 { ", TCP ports" } else { "" },
        if abi >= 6 {
            ", signals and abstract sockets"
        } else {
            ""
        },
        if abi >= 9 {
            ", Unix-socket connects"
        } else {
            ""
        }
    );
    let show = |paths: &[PathBuf]| {
        paths
            .iter()
            .filter(|path| path.exists())
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    };
    println!("  read:    {}", show(&plan.read));
    println!("  write:   {}", show(&plan.write));
    println!(
        "  sockets: {}",
        plan.sockets
            .iter()
            .map(|(_, name)| name.display().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    );
    println!(
        "  shared:  {} (read-only; connect only)",
        plan.shared
            .iter()
            .map(|name| plan.runtime.join(name).display().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    );
    println!(
        "  system:  {}",
        if plan.minimal { "minimal" } else { "desktop" }
    );
    println!(
        "  wayland: {}",
        if plan.wayland {
            "will request a security context from the compositor (the app doesn't start without one)"
        } else {
            "none"
        }
    );
    println!("  network: {:?}", plan.net);
    println!(
        "  dbus:    {}",
        if profile.dbus {
            "the whole session bus"
        } else {
            "none"
        }
    );
    Ok(())
}

/// The kernel's Landlock ABI version, 0 without Landlock.
fn landlock_abi() -> i64 {
    // SAFETY: landlock_create_ruleset(NULL, 0, LANDLOCK_CREATE_RULESET_VERSION) reads nothing and makes nothing.
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u8>(),
            0usize,
            1u32,
        )
    };
    version.max(0)
}
