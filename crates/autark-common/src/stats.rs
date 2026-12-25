//! What `autark-stats` publishes on `org.autark.Stats1`, as JSON. Rates are per second, sizes
//! in bytes, CPU in percent of one core (so a busy four-core machine reads up to 400 per app,
//! and 100 for the whole system).

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Snapshot {
    /// Unix time in milliseconds.
    pub time: u64,
    pub cpu: Cpu,
    pub memory: Memory,
    pub disk: Rate,
    pub network: Rate,
    /// What the machine draws right now, when it can be measured.
    pub power: Option<Power>,
    pub battery: Option<Battery>,
    /// Your apps, busiest first.
    pub apps: Vec<App>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Cpu {
    /// The whole system, 0 to 100.
    pub total: f64,
    /// Each core, 0 to 100.
    pub cores: Vec<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Rate {
    /// Disk reads, or network bytes received.
    pub read: u64,
    /// Disk writes, or network bytes sent.
    pub write: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Power {
    pub watts: f64,
    /// `rapl` (the CPU package's own counter) or `battery` (the whole laptop, on battery).
    pub source: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub percent: f64,
    /// `Charging`, `Discharging`, `Full` or `Not charging`, as the kernel says it.
    pub status: String,
    /// Today's full charge against the design capacity, in percent.
    pub health: Option<f64>,
    pub cycles: Option<u64>,
    /// Draw while discharging, or charge rate while charging.
    pub watts: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct App {
    /// The app's cgroup, relative to `/sys/fs/cgroup`.
    pub id: String,
    pub name: String,
    /// The desktop file id, when the app has one.
    pub desktop_id: Option<String>,
    pub cpu: f64,
    pub memory: u64,
    pub disk: Rate,
    /// The app's share of `power`, by CPU time.
    pub watts: Option<f64>,
    pub processes: Vec<Process>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    pub cpu: f64,
    pub memory: u64,
}

/// The parts of the desktop that may run in a scope named like an app's: what Wayfire's `[autostart]` puts through
/// `autark-launch`, those it starts bare, and the services, in case one is put through it too. By the id the launch was
/// given. `autark-hw` is both the hardware watch and the Hardware window, which the name cannot tell apart.
const DESKTOP_PARTS: [&str; 19] = [
    "autark-accounts",
    "autark-agentd",
    "autark-bar",
    "autark-displays",
    "autark-dock",
    "autark-files-picker",
    "autark-hw",
    "autark-launcher",
    "autark-lock",
    "autark-manor",
    "autark-nightlight",
    "autark-notifyd",
    "autark-polkit-agent",
    "autark-portal",
    "autark-power",
    "autark-session",
    "autark-stats",
    "autark-switcher",
    "autark-wallpaper",
];

/// Whether the cgroup `id` is in the scope Autark's launch made for a part of the desktop.
pub fn is_desktop_part(id: &str) -> bool {
    // `app-autark-<id>-<random>.scope` (see `launch::name_for`, which needs a feature this module's users do without);
    // of the characters in these ids, only `-` is written escaped.
    id.split('/').any(|unit| {
        unit.strip_prefix("app-autark-")
            .and_then(|rest| rest.strip_suffix(".scope"))
            .and_then(|rest| rest.rsplit_once('-'))
            .is_some_and(|(app, _)| DESKTOP_PARTS.contains(&app.replace("\\x2d", "-").as_str()))
    })
}

/// Whether `id`, a cgroup, is in a unit made for something that was launched as an app, the only kind that may be
/// offered for quitting: systemd's name for those is `app-…`, a scope or a service (Autark's launch, Flatpak, a browser
/// or a desktop making its own). The slice does not say it: a user service goes to `app.slice` too unless its unit says
/// otherwise, as the bar, the lock screen and the keyring do. A program that starts with the session
/// (`…@autostart.service`) was not launched either, and a part of the desktop is none however it was started.
pub fn is_launched_app(id: &str) -> bool {
    let Some((_, below)) = id.split_once("/app.slice/") else {
        return false;
    };
    // The unit is the first part that is not a slice; what is below it is the unit's own cgroups.
    let Some(unit) = below.split('/').find(|part| !part.ends_with(".slice")) else {
        return false;
    };
    unit.starts_with("app-")
        && !is_desktop_part(id)
        && (unit.ends_with(".scope")
            || unit.ends_with(".service")
                && !unit.ends_with("@autostart.service")
                && !unit.ends_with("-autostart.service"))
}

#[cfg(test)]
mod tests {
    use super::*;
    // The names Autark's launch gives its scopes, from the code that makes them.
    use crate::launch::name_for;

    fn scope(app: &str) -> String {
        format!(
            "/user.slice/user-1000.slice/user@1000.service/app.slice/{}",
            name_for(app, "0a1b2c3d")
        )
    }

    #[test]
    fn the_desktops_parts_are_not_apps_when_the_launch_scoped_them() {
        for part in [
            "autark-accounts",
            "autark-agentd",
            "autark-bar",
            "autark-displays",
            "autark-dock",
            "autark-files-picker",
            "autark-hw",
            "autark-launcher",
            "autark-lock",
            "autark-manor",
            "autark-nightlight",
            "autark-notifyd",
            "autark-polkit-agent",
            "autark-portal",
            "autark-power",
            "autark-session",
            "autark-stats",
            "autark-switcher",
            "autark-wallpaper",
        ] {
            assert!(!is_launched_app(&scope(part)), "{part}");
            // Nor a cgroup below its scope.
            assert!(!is_launched_app(&(scope(part) + "/child")), "{part}");
        }
    }

    #[test]
    fn autarks_apps_and_other_apps_are() {
        for app in [
            "autark-files",
            "autark-notes",
            "autark-terminal",
            "org.autark.Terminal",
            "autark-settings",
            "autark-monitor",
            "autark-bar-helper",
            "firefox",
        ] {
            assert!(is_launched_app(&scope(app)), "{app}");
        }
    }
}
