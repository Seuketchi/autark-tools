//! The satellites of the card, and Keep awake.
//!
//! Keep awake runs `autark-keep-awake <seconds>`, which holds a logind inhibitor for that long and exits (see
//! `autark-power`). Its tile is offered only when that program is on `PATH`: without it there is nothing to run.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const KEEP_AWAKE: &str = "autark-keep-awake";

/// What a satellite does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Opens the module grid.
    Grid,
    /// Opens the card on this page.
    Page(&'static str),
    /// Closes the Island and starts the Settings on the Island's pane.
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quick {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub action: Action,
}

/// What the settings satellite (the gear) runs: Settings, on the pane for the Island.
pub const SETTINGS: &[&str] = &["autark-settings", "island"];

/// An executable called `name` in one of the folders of `path` (a `PATH` string).
pub fn find_in_path(name: &str, path: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    if name.contains('/') {
        return None;
    }
    path.split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// Asks the process `pid` to end (SIGTERM), so that `autark-keep-awake` releases its inhibitor itself. The caller is the
/// process's parent and reaps it. Returns whether the signal was sent.
pub fn terminate(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The satellites, in the order the stage gives them places (see `stage::slots`): the first four alternate left and right, so
/// the left pair is the grid over the timer and the right pair the settings over the volume, and the fifth, the music, floats
/// below the card. Keep awake and the notifications have no satellite: Keep awake is a tile on the Controls and Tools pages
/// (which opens a menu of lengths) and the notifications a page of the grid.
pub fn buttons() -> Vec<Quick> {
    vec![
        Quick {
            id: "grid",
            label: "All modules",
            icon: "lucide-layout-grid-symbolic",
            action: Action::Grid,
        },
        Quick {
            id: "settings",
            label: "Settings",
            icon: "lucide-settings-symbolic",
            action: Action::Settings,
        },
        Quick {
            id: "timer",
            label: "Timer",
            icon: "lucide-alarm-clock-symbolic",
            action: Action::Page("timer"),
        },
        Quick {
            id: "volume",
            label: "Volume mixer",
            icon: "lucide-volume-2-symbolic",
            action: Action::Page("mixer"),
        },
        Quick {
            id: "music",
            label: "Now Playing",
            icon: "lucide-music-symbolic",
            action: Action::Page("music"),
        },
    ]
}

/// How long a hold can be asked for, in seconds: 30 minutes, 1, 2 and 4 hours.
pub const CHOICES: [u64; 4] = [1800, 3600, 7200, 14_400];

/// The hold in force, if any. The state is the island's own record of what it started: the hold itself is the program's.
#[derive(Debug, Default)]
pub struct KeepAwake {
    hold: Option<(u64, Instant)>,
}

impl KeepAwake {
    /// Starts a hold of `seconds` (one of [`CHOICES`], else 1 hour). Returns the command to run; any hold before it is
    /// to be stopped by the caller.
    pub fn start(&mut self, seconds: u64, now: Instant) -> Vec<String> {
        let seconds = if CHOICES.contains(&seconds) {
            seconds
        } else {
            3600
        };
        self.hold = Some((seconds, now));
        vec![KEEP_AWAKE.to_owned(), seconds.to_string()]
    }

    pub fn stop(&mut self) {
        self.hold = None;
    }

    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.hold.map(|(seconds, started)| {
            Duration::from_secs(seconds).saturating_sub(now.saturating_duration_since(started))
        })
    }

    /// `54 min left`, `1 h 5 min left`, or `None` when there is no hold.
    pub fn text(&self, now: Instant) -> Option<String> {
        let minutes = self.remaining(now)?.as_secs().div_ceil(60);
        Some(match minutes {
            0..=59 => format!("{minutes} min left"),
            _ => format!("{} h {} min left", minutes / 60, minutes % 60),
        })
    }

    pub fn active(&self) -> bool {
        self.hold.is_some()
    }

    /// The length of the hold in force, in seconds.
    pub fn seconds(&self) -> Option<u64> {
        self.hold.map(|(seconds, _)| seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-island-quick-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn program(dir: &Path, name: &str, mode: u32) {
        std::fs::write(dir.join(name), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn the_five_satellites_sit_as_two_stacked_pairs_and_one_below() {
        let all = buttons();
        let places = crate::island::stage::slots(all.iter().map(|b| b.id).collect());
        // The left pair: the grid over the timer. The right: the settings over the volume. The music below.
        assert_eq!(places.left, ["grid", "timer"]);
        assert_eq!(places.right, ["settings", "volume"]);
        assert_eq!(places.below, Some("music"));
        let actions: Vec<Action> = all.iter().map(|b| b.action).collect();
        assert_eq!(
            actions,
            [
                Action::Grid,
                Action::Settings,
                Action::Page("timer"),
                Action::Page("mixer"),
                Action::Page("music")
            ]
        );
        // Every page a satellite opens is in the module table (the music's is the Now Playing card).
        for action in actions {
            if let Action::Page(id) = action {
                assert!(
                    id == "music" || crate::island::registry::module(id).is_some(),
                    "{id}"
                );
            }
        }
    }

    #[test]
    fn the_gear_opens_settings_on_the_island_pane() {
        assert_eq!(SETTINGS, ["autark-settings", "island"]);
        // Settings refuses a pane it does not have, so the name is one of its own.
        let panes = include_str!("../../../autark-settings/src/panes/mod.rs");
        assert!(panes.contains(&format!("id: \"{}\"", SETTINGS[1])));
    }

    #[test]
    fn program_names_are_found_on_path_only_when_executable() {
        let (with, without, broken) = (temp("with"), temp("without"), temp("broken"));
        program(&with, KEEP_AWAKE, 0o755);
        program(&broken, KEEP_AWAKE, 0o644);
        let found = |path: &str| find_in_path(KEEP_AWAKE, path).is_some();
        assert!(found(&format!("{}:{}", without.display(), with.display())));
        assert!(!found(&without.display().to_string()));
        assert!(!found(&broken.display().to_string()), "not executable");
        assert!(!found(""));
    }

    #[test]
    fn a_hold_runs_the_program_with_the_seconds_and_counts_down() {
        let (mut hold, t) = (KeepAwake::default(), Instant::now());
        assert_eq!(hold.start(7200, t), ["autark-keep-awake", "7200"]);
        assert_eq!(hold.text(t).as_deref(), Some("2 h 0 min left"));
        assert_eq!(
            hold.text(t + Duration::from_secs(60 * 61)).as_deref(),
            Some("59 min left")
        );
        assert_eq!(
            hold.remaining(t + Duration::from_secs(7199)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            hold.remaining(t + Duration::from_secs(7200)),
            Some(Duration::ZERO)
        );
        assert_eq!(
            hold.remaining(t + Duration::from_secs(9000)),
            Some(Duration::ZERO)
        );
        hold.stop();
        assert_eq!((hold.active(), hold.text(t)), (false, None));
    }

    #[test]
    fn a_length_that_is_not_offered_is_an_hour() {
        assert_eq!(
            KeepAwake::default().start(5, Instant::now()),
            ["autark-keep-awake", "3600"]
        );
        assert_eq!(
            KeepAwake::default().start(u64::MAX, Instant::now())[1],
            "3600"
        );
    }

    #[test]
    fn terminate_ends_a_process_with_sigterm_and_the_parent_can_reap_it() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        assert!(terminate(child.id()));
        let status = child.wait().unwrap();
        assert_eq!(status.signal(), Some(15), "SIGTERM, not SIGKILL");
    }

    #[test]
    fn the_length_of_the_hold_in_force_is_known() {
        let mut hold = KeepAwake::default();
        assert_eq!(hold.seconds(), None);
        hold.start(1800, Instant::now());
        assert_eq!(hold.seconds(), Some(1800));
        hold.stop();
        assert_eq!(hold.seconds(), None);
    }
}
