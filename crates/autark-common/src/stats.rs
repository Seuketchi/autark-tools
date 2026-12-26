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
    /// The NVIDIA graphics card, on a computer that has one with its driver loaded.
    #[serde(default)]
    pub card: Option<Card>,
}

/// The graphics card. Asking a card that is powered down would wake it, so while it sleeps only `awake` is known.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Card {
    pub awake: bool,
    /// How busy it is, 0 to 100.
    pub busy: Option<f64>,
    /// Card memory, in bytes.
    pub memory_used: Option<u64>,
    pub memory_total: Option<u64>,
    /// What it draws. It is part of `Snapshot::power`.
    pub watts: Option<f64>,
}

/// What an app or a process that has the graphics card open does with it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct CardUse {
    /// How busy it keeps the card, 0 to 100; 0 is open and idle. `None` when the card did not say.
    pub busy: Option<f64>,
    /// Its card memory, in bytes. `None` while the card sleeps.
    pub memory: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Cpu {
    /// The whole system, 0 to 100.
    pub total: f64,
    /// Each core, 0 to 100.
    pub cores: Vec<f64>,
    /// The hottest processor sensor in degrees, when there is one.
    #[serde(default)]
    pub temperature: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    /// Whether apps are waiting for memory, from the kernel's pressure figures.
    #[serde(default)]
    pub pressure: Pressure,
}

/// How short of memory the machine is.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Pressure {
    #[default]
    Normal,
    /// Apps are waiting for memory now and then.
    Tight,
    /// The machine is thrashing.
    Low,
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
    /// `rapl` (the CPU package's own counter, with the graphics card's draw added where the card says it) or
    /// `battery` (the whole laptop, on battery).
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
    /// How long the charge lasts at this draw, while discharging.
    #[serde(default)]
    pub seconds_left: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct App {
    /// The app's cgroup, relative to `/sys/fs/cgroup`, without a leading `/`; the first one, for an app in
    /// several. A program that shares the login session's cgroup is told apart by `#` and the pid that heads
    /// it, as in `user.slice/user-1000.slice/session-1.scope#2042`.
    pub id: String,
    /// Every cgroup the app runs in. Empty for a program in the login session, whose cgroup holds other
    /// programs too: nothing may be signalled through it.
    #[serde(default)]
    pub cgroups: Vec<String>,
    pub name: String,
    /// The desktop file id, when the app has one.
    pub desktop_id: Option<String>,
    pub cpu: f64,
    pub memory: u64,
    pub disk: Rate,
    /// Whether what the app reads and writes could not be read, so `disk` says nothing.
    #[serde(default)]
    pub disk_unknown: bool,
    /// The app's share of `power`: the card's part by its use of the card, the rest by CPU time.
    pub watts: Option<f64>,
    pub processes: Vec<Process>,
    /// `None` for an app that does not have the graphics card open.
    #[serde(default)]
    pub card: Option<CardUse>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    pub cpu: f64,
    pub memory: u64,
    /// When it started, in clock ticks since boot: with the pid, this tells a process from a later one.
    #[serde(default)]
    pub start: u64,
    /// `None` for a process that does not have the graphics card open.
    #[serde(default)]
    pub card: Option<CardUse>,
    /// Its share of `power`, worked out as its app's is.
    #[serde(default)]
    pub watts: Option<f64>,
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

/// What Autark's own parts are called on screen, by the name of their unit or program.
pub const PART_NAMES: [(&str, &str); 13] = [
    ("autark-bar", "Menu bar"),
    ("autark-dock", "Dock"),
    ("autark-launcher", "Launcher"),
    ("autark-notifyd", "Notifications"),
    ("autark-lock", "Lock screen"),
    ("autark-switcher", "Switcher"),
    ("autark-wallpaper", "Wallpaper"),
    ("autark-nightlight", "Night light"),
    ("autark-displays", "Displays"),
    ("autark-power", "Power"),
    ("autark-stats", "System readings"),
    ("oo7-daemon", "Keyring"),
    ("ssh-agent", "SSH keys"),
];

/// Whether `program` is `name`: a process's name is cut at 15 characters, so a longer one is matched by those.
fn is_named(program: &str, name: &str) -> bool {
    program == name || (program.len() == 15 && name.starts_with(program))
}

/// The name of one of Autark's own parts, by its unit's or program's name.
pub fn part_name(program: &str) -> Option<&'static str> {
    PART_NAMES
        .iter()
        .find(|(part, _)| is_named(program, part))
        .map(|&(_, name)| name)
}

/// Whether a program is a part of the desktop, or of the session under it, rather than an app: it is never listed as
/// one, whatever desktop file it has.
pub fn is_desktop_program(program: &str) -> bool {
    DESKTOP_PARTS
        .iter()
        .chain(PART_NAMES.iter().map(|(part, _)| part))
        .chain(&["autark-osd", "autark-showdesktop", "login", "wayfire"])
        .any(|part| is_named(program, part))
}

#[cfg(test)]
mod tests {
    use super::*;
    // The names Autark's launch gives its scopes, from the code that makes them.
    use crate::launch::name_for;

    #[test]
    fn autarks_parts_have_their_names() {
        for (program, name) in [
            ("autark-bar", "Menu bar"),
            ("autark-dock", "Dock"),
            ("autark-launcher", "Launcher"),
            ("autark-notifyd", "Notifications"),
            ("autark-lock", "Lock screen"),
            ("autark-switcher", "Switcher"),
            ("autark-wallpaper", "Wallpaper"),
            ("autark-nightlight", "Night light"),
            ("autark-displays", "Displays"),
            ("autark-power", "Power"),
            ("autark-stats", "System readings"),
            ("oo7-daemon", "Keyring"),
            ("ssh-agent", "SSH keys"),
            // A process's name is cut at 15 characters.
            ("autark-nightlig", "Night light"),
            ("autark-wallpape", "Wallpaper"),
        ] {
            assert_eq!(part_name(program), Some(name), "{program}");
        }
        for app in ["autark-files", "autark-ba", "autark-barista", "firefox"] {
            assert_eq!(part_name(app), None, "{app}");
        }
    }

    #[test]
    fn the_desktops_programs_are_told_from_apps() {
        for part in [
            "autark-bar",
            "autark-nightlig",
            "autark-switcher",
            "autark-osd",
            "autark-showdesk",
            "autark-polkit-a",
            "oo7-daemon",
            "wayfire",
        ] {
            assert!(is_desktop_program(part), "{part}");
        }
        for app in ["autark-files", "autark-terminal", "firefox"] {
            assert!(!is_desktop_program(app), "{app}");
        }
    }

    #[test]
    fn a_reading_from_an_older_service_still_parses() {
        let json = r#"{"time":1,"cpu":{"total":1.0,"cores":[1.0]},
            "memory":{"total":2,"used":1,"available":1,"swap_total":0,"swap_used":0},
            "disk":{"read":0,"write":0},"network":{"read":0,"write":0},"power":null,
            "battery":{"percent":50.0,"status":"Full","health":null,"cycles":null,"watts":null},
            "apps":[{"id":"a","name":"A","desktop_id":null,"cpu":0.0,"memory":0,
                "disk":{"read":0,"write":0},"watts":null,
                "processes":[{"pid":1,"name":"a","cpu":0.0,"memory":0}]}]}"#;
        let snapshot: Snapshot = serde_json::from_str(json).unwrap();
        assert_eq!(snapshot.cpu.temperature, None);
        assert_eq!(snapshot.memory.pressure, Pressure::Normal);
        assert_eq!(snapshot.battery.unwrap().seconds_left, None);
        assert_eq!(snapshot.apps[0].cgroups, Vec::<String>::new());
        assert!(!snapshot.apps[0].disk_unknown);
        assert_eq!(snapshot.apps[0].processes[0].start, 0);
        assert_eq!(snapshot.apps[0].processes[0].watts, None);
        assert_eq!(snapshot.card, None);
        assert_eq!(snapshot.apps[0].card, None);
        assert_eq!(snapshot.apps[0].processes[0].card, None);
    }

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
