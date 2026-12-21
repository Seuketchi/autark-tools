//! Opening and closing the login window, from the daemon. The window is `autark-portal --browser <link> <url>` (see
//! [`crate::window`]) started through `autark-launch --app autark-portal-browser-<link>.desktop`, so it gets an app
//! scope of its own named for the link. Closing one link's window stops that link's scope and no other.

use std::path::Path;
use std::process::{Command, Stdio};

use autark_common::launch;

use crate::window;

/// The id the window's app scope is named from. There is no such desktop file: the id only names the scope.
pub fn app_id(link: &str) -> String {
    format!("autark-portal-browser-{link}.desktop")
}

/// The command that opens `url` for `link` in the throwaway browser, running `exe` (this program).
pub fn open_command(exe: &Path, link: &str, url: &str) -> Vec<String> {
    vec![
        "autark-launch".to_owned(),
        "--app".to_owned(),
        app_id(link),
        "--".to_owned(),
        exe.display().to_string(),
        "--browser".to_owned(),
        link.to_owned(),
        url.to_owned(),
    ]
}

/// The command that stops every scope of `link`'s window (whatever their random part), and no other link's: the
/// link's name is followed by the `-` before the random part, which an escaped name never has.
pub fn close_command(link: &str) -> Vec<String> {
    ["systemctl", "--user", "stop", "--no-block", "--quiet"]
        .map(str::to_owned)
        .into_iter()
        .chain([launch::name_for(&app_id(link), "*")])
        .collect()
}

fn run(command: &[String]) -> Result<(), String> {
    let (program, args) = command.split_first().ok_or("empty command")?;
    let status = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .status()
        .map_err(|err| format!("{program}: {err}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("{program}: {status}"))
}

/// Opens the login page of `link`. `url` must already be a safe address ([`crate::probe::safe_url`]), and the link's
/// name a safe one ([`window::safe_link`]).
pub fn open(link: &str, url: &str) -> Result<(), String> {
    if !window::safe_link(link) {
        return Err("not a link name".to_owned());
    }
    let exe = std::env::current_exe().map_err(|err| err.to_string())?;
    run(&open_command(&exe, link, url))
}

/// Closes `link`'s window and removes what it left. Nothing to close is not a failure.
pub fn close(link: &str) {
    if window::safe_link(link) {
        let _ = run(&close_command(link));
        if let Some(dir) = window::state_dir() {
            window::cleanup(&dir, link);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_is_this_program_in_a_scope_named_for_the_link() {
        assert_eq!(
            open_command(
                Path::new("/usr/bin/autark-portal"),
                "wlan0",
                "https://login.example/a b"
            ),
            [
                "autark-launch",
                "--app",
                "autark-portal-browser-wlan0.desktop",
                "--",
                "/usr/bin/autark-portal",
                "--browser",
                "wlan0",
                "https://login.example/a b",
            ]
        );
    }

    #[test]
    fn closing_matches_the_scopes_of_that_link_and_no_other() {
        let command = close_command("wlan0");
        assert_eq!(&command[..3], ["systemctl", "--user", "stop"]);
        let glob = command.last().unwrap();
        let (head, tail) = glob.split_once('*').unwrap();
        let matches = |scope: String| scope.starts_with(head) && scope.ends_with(tail);
        assert!(matches(launch::name_for(&app_id("wlan0"), "0a1b2c3d")));
        // Another link whose name starts the same, another link, another app.
        assert!(!matches(launch::name_for(&app_id("wlan01"), "0a1b2c3d")));
        assert!(!matches(launch::name_for(&app_id("wlan1"), "0a1b2c3d")));
        assert!(!matches(launch::name_for("firefox.desktop", "0a1b2c3d")));
        // A link with a dash does not match its own prefix's glob either.
        assert!(!matches(launch::name_for(&app_id("wlan0-x"), "0a1b2c3d")));
    }

    /// With a user manager running: starts a real scope named as the launcher names them, stops it with the close
    /// command, and checks that another link's scope is still there. Where there is no user manager the test returns.
    #[test]
    fn the_close_command_stops_a_real_scope_of_that_link_and_leaves_another_alone() {
        let unique = format!("t{}", std::process::id());
        let (mine, other) = (format!("{unique}a"), format!("{unique}b"));
        if !window::safe_link(&mine) {
            return;
        }
        let start = |link: &str| {
            Command::new("systemd-run")
                .args(["--user", "--scope", "--quiet", "-u"])
                .arg(launch::name_for(&app_id(link), "0a1b2c3d"))
                .args(["sleep", "30"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        };
        let (Ok(mut first), Ok(mut second)) = (start(&mine), start(&other)) else {
            return;
        };
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let active = |link: &str| {
            Command::new("systemctl")
                .args(["--user", "is-active", "--quiet"])
                .arg(launch::name_for(&app_id(link), "0a1b2c3d"))
                .status()
                .is_ok_and(|status| status.success())
        };
        if !(active(&mine) && active(&other)) {
            // No user manager to run scopes here: nothing to check.
            let _ = first.kill();
            let _ = second.kill();
            return;
        }
        run(&close_command(&mine)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let (mine_gone, other_left) = (!active(&mine), active(&other));
        run(&close_command(&other)).unwrap();
        let _ = first.wait();
        let _ = second.wait();
        assert!(mine_gone, "the link's scope was stopped");
        assert!(other_left, "the other link's scope was not");
    }
}
