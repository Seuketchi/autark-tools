//! `autark-launch`: starts an app in its own systemd scope (`app-autark-<id>-<random>.scope`), the way the launcher, the
//! dock and notifications do. Wayfire's autostart runs its programs through it, so that they leave the session's scope.
//!
//! ```text
//! autark-launch <desktop-id | path.desktop> [uri...]
//! autark-launch [--app <desktop-id>] [limits] -- <program> [argument...]
//! ```
//!
//! The limits go on the program's scope, before it runs: `--memory-max <bytes>`, `--memory-high <bytes>`, `--memory-swap-max <bytes>` (with `K`, `M`,
//! `G` or `T`), `--tasks-max <n>`, `--cpu-weight <1-10000>` (see [`launch::Limits`]). A program in a sandbox is started
//! this way: `autark-launch --app <name> --memory-max 4G --memory-swap-max 0 --tasks-max 256 -- autark-sandbox run <name>`.
//!
//! It returns once the app is running (or has been refused), not when it ends. Exit status: 0 started, 1 not started.

use std::ffi::OsString;
use std::process::ExitCode;

use autark_common::graphics;
use autark_common::launch::{self, Limits, Options, Request};
use gio::prelude::{AppInfoExt, Cast};

const USAGE: &str = "usage: autark-launch <desktop-id | path.desktop> [uri...]\n       autark-launch [--app <desktop-id>] [--memory-max <bytes>] [--memory-high <bytes>] [--memory-swap-max <bytes>] [--tasks-max <n>] [--cpu-weight <n>] -- <program> [argument...]";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match futures_lite::future::block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("autark-launch: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Vec<OsString>) -> Result<(), String> {
    let first = args.first().ok_or(USAGE)?;
    if first == "--help" || first == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    if first.to_string_lossy().starts_with("--") {
        return program(args).await;
    }
    let target = first.to_string_lossy().into_owned();
    let uris: Vec<String> = args[1..]
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
    let app: gio::AppInfo =
        if target.ends_with(".desktop") && std::path::Path::new(&target).is_file() {
            gio_unix::DesktopAppInfo::from_filename(&target)
                .ok_or("not a desktop entry that can run here")?
                .upcast()
        } else {
            let id = if target.ends_with(".desktop") {
                target
            } else {
                format!("{target}.desktop")
            };
            gio::AppInfo::all()
                .into_iter()
                .find(|app| app.id().is_some_and(|found| found == id))
                .ok_or_else(|| format!("no app {id}"))?
        };
    // An entry that cannot run in a scope (a terminal app, one started over D-Bus) is started by GIO instead.
    launch::launch_app(&app, &uris, None)
        .await
        .map(drop)
        .map_err(|err| err.to_string())
}

/// `[--app ID] [LIMITS] -- PROGRAM ARGS...`
async fn program(args: Vec<OsString>) -> Result<(), String> {
    let mut app = None;
    let mut limits = Limits::default();
    let mut args = args.into_iter();
    loop {
        let flag = args.next().ok_or(USAGE)?;
        if flag == "--" {
            break;
        }
        let flag = flag.to_string_lossy().into_owned();
        let value = args.next().ok_or(USAGE)?.to_string_lossy().into_owned();
        match flag.as_str() {
            "--app" => app = Some(value),
            "--memory-max" | "--memory-high" | "--memory-swap-max" | "--tasks-max"
            | "--cpu-weight" => limits.set(&flag, &value)?,
            _ => return Err(USAGE.into()),
        }
    }
    let argv: Vec<OsString> = args.collect();
    if argv.is_empty() {
        return Err(USAGE.into());
    }
    let request = program_request(app, argv);
    let options = Options {
        limits,
        ..Options::default()
    };
    launch::launch_with(&request, &options)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The request `--app ID -- PROGRAM ARGS...` makes. A shortcut names its app, whose graphics switch then counts as it
/// does from the dock. A name no entry goes by, as the session's own programs have, leaves the environment as it is.
fn program_request(app: Option<String>, argv: Vec<OsString>) -> Request {
    let mut request = Request::program(argv);
    if let Some(app) = app {
        graphics::prepare_named(&mut request, &app);
        request.app = app;
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test runs itself again with a config and data folder of its own, where the app `off` is switched off.
    #[test]
    fn a_shortcut_starts_its_app_as_the_apps_switch_says() {
        const CHILD: &str = "AUTARK_TEST_SHORTCUT";
        if std::env::var_os(CHILD).is_none() {
            let dir = std::env::temp_dir().join(format!("autark-shortcut-{}", std::process::id()));
            for (file, text) in [
                ("autark/graphics.toml", "[apps]\n\"off.desktop\" = false\n"),
                (
                    "applications/off.desktop",
                    "[Desktop Entry]\nType=Application\nName=Off\nExec=true\n",
                ),
            ] {
                let path = dir.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::a_shortcut_starts_its_app_as_the_apps_switch_says",
                ])
                .env(CHILD, "1")
                .env("XDG_CONFIG_HOME", &dir)
                .env("XDG_DATA_HOME", &dir)
                .env("__NV_PRIME_RENDER_OFFLOAD", "1")
                .status()
                .unwrap();
            assert!(status.success());
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        let request = program_request(Some("off".into()), vec!["true".into()]);
        let env = request.env.expect("an environment of its own");
        assert!(
            !env.iter()
                .any(|(name, _)| name == "__NV_PRIME_RENDER_OFFLOAD")
        );
        assert_eq!(request.app, "off");
        assert_eq!(
            program_request(Some("nothing".into()), vec!["true".into()]).env,
            None
        );
    }
}
