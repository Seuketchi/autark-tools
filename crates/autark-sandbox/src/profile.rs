//! Per-app profiles: `/etc/autark/sandbox/<app>.toml`. An app without one doesn't run.
//!
//! ```toml
//! description = "Zoom"
//! exec = "/opt/zoom/zoom"          # its folder is readable automatically
//! args = []
//! read = ["~/Pictures"]            # read and execute
//! write = ["~/Downloads", "~/.zoom"]
//! network = "all"                  # "none" (the default), or { connect = [443], bind = [] }
//! wayland = true                   # the default
//! gpu = true                       # /dev/dri; the default
//! audio = true                     # PipeWire (and its PulseAudio socket)
//! dbus = false                     # the whole session bus: systemd on it can start anything outside
//! system = "desktop"               # the default; "minimal" for a headless agent (see `sandbox::MINIMAL`)
//! sockets = []                     # folders or sockets of the runtime folder put back, read-only, to connect to:
//!                                  # a broker's socket folder, such as "$XDG_RUNTIME_DIR/broker"
//! [env]
//! QT_QPA_PLATFORM = "wayland"
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub description: String,
    pub exec: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub write: Vec<String>,
    #[serde(default)]
    pub network: Network,
    #[serde(default = "yes")]
    pub wayland: bool,
    #[serde(default = "yes")]
    pub gpu: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub dbus: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub system: System,
    /// `$XDG_RUNTIME_DIR/<name>`, each; see [`Profile::socket_names`].
    #[serde(default)]
    pub sockets: Vec<String>,
}

/// Which of the system the app may read.
#[derive(Debug, Default, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum System {
    /// All of `/etc`, `/proc`, `/sys` and `/dev`, and the desktop's look from home: what a desktop app expects.
    #[default]
    Desktop,
    /// Programs and libraries, a few files of `/etc`, `/proc` and the few devices anything needs; nothing from
    /// home. For a headless agent; it runs only with the namespaces and with Landlock ABI 9, which keeps it off
    /// every Unix socket it isn't given.
    Minimal,
}

/// The runtime folder's prefix in `sockets`.
const RUNTIME: &str = "$XDG_RUNTIME_DIR/";

/// What `sockets` never hands over, by their first name in the runtime folder: the buses, systemd, the shell's own
/// sockets (`autark/`, and `autark-approve/`, where the shell's UI approves), the compositor,
/// sound, and the keyrings. A profile that names one doesn't load.
const NEVER: &[&str] = &[
    "bus",
    "dbus-1",
    "systemd",
    "autark",
    "autark-approve",
    "pipewire-0",
    "pipewire-0-manager",
    "pulse",
    "at-spi",
    "gnupg",
    "keyring",
    "gcr",
    "doc",
    "gvfs",
    "docker.sock",
    "podman",
    "varlink",
    "credentials",
];

fn yes() -> bool {
    true
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Network {
    #[default]
    #[serde(skip)]
    Unset,
    Word(String),
    Ports {
        #[serde(default)]
        connect: Vec<u16>,
        #[serde(default)]
        bind: Vec<u16>,
    },
}

/// What the network setting comes to.
#[derive(Debug, PartialEq)]
pub enum Net {
    All,
    /// A network namespace of its own: no interfaces but a downed loopback.
    None,
    /// TCP to and on these ports only (Landlock); UDP isn't covered.
    Ports {
        connect: Vec<u16>,
        bind: Vec<u16>,
    },
}

impl Profile {
    pub fn load(dir: &Path, app: &str) -> Result<Self, String> {
        if app.is_empty() || app.contains('/') || app.starts_with('.') {
            return Err(format!("{app:?} isn't an app name"));
        }
        let path = dir.join(format!("{app}.toml"));
        let text = std::fs::read_to_string(&path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => format!(
                "{app} has no profile ({}), so it doesn't run",
                path.display()
            ),
            _ => format!("{}: {error}", path.display()),
        })?;
        let profile: Profile =
            toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        if !profile.exec.is_absolute() {
            return Err(format!("{}: exec must be an absolute path", path.display()));
        }
        profile
            .net()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        profile
            .socket_names()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(profile)
    }

    pub fn net(&self) -> Result<Net, String> {
        match &self.network {
            Network::Unset => Ok(Net::None),
            Network::Word(word) if word == "all" => Ok(Net::All),
            Network::Word(word) if word == "none" => Ok(Net::None),
            Network::Word(word) => Err(format!(
                "network = {word:?} isn't \"all\", \"none\" or a table of ports"
            )),
            Network::Ports { connect, bind } => Ok(Net::Ports {
                connect: connect.clone(),
                bind: bind.clone(),
            }),
        }
    }
}

impl Profile {
    /// The `sockets`, as names in the runtime folder (`autark-gate`). Each must be `$XDG_RUNTIME_DIR/` and a
    /// relative path that stays inside it, and must not be one of [`NEVER`].
    pub fn socket_names(&self) -> Result<Vec<PathBuf>, String> {
        self.sockets
            .iter()
            .map(|entry| {
                let name = entry
                    .strip_prefix(RUNTIME)
                    .map(Path::new)
                    .filter(|name| {
                        name.components().next().is_some()
                            && name
                                .components()
                                .all(|part| matches!(part, std::path::Component::Normal(_)))
                            && !entry.contains("/./")
                            && !entry.ends_with("/.")
                    })
                    .ok_or_else(|| {
                        format!("sockets: {entry:?} isn't a name under {RUNTIME} (no . or ..)")
                    })?;
                let first = name.components().next().unwrap().as_os_str();
                let first = first.to_string_lossy();
                if NEVER.contains(&first.as_ref()) || first.starts_with("wayland-") {
                    return Err(format!(
                        "sockets: {entry:?} is never handed to a sandbox ({first} belongs to the desktop)"
                    ));
                }
                Ok(name.to_path_buf())
            })
            .collect()
    }
}

/// `~` and `~/…` under `home`; anything else must be absolute.
pub fn expand(path: &str, home: &Path) -> Result<PathBuf, String> {
    let expanded = if path == "~" {
        home.to_path_buf()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(path)
    };
    if !expanded.is_absolute() {
        return Err(format!("{path}: paths must be absolute or start with ~/"));
    }
    if expanded
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(format!("{path}: no .. in paths"));
    }
    Ok(expanded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Profile {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn network_defaults_to_none() {
        assert_eq!(parse("exec = \"/opt/a/a\"").net(), Ok(Net::None));
        assert_eq!(
            parse("exec = \"/opt/a/a\"\nnetwork = \"all\"").net(),
            Ok(Net::All)
        );
        assert_eq!(
            parse("exec = \"/opt/a/a\"\nnetwork = { connect = [443] }").net(),
            Ok(Net::Ports {
                connect: vec![443],
                bind: vec![]
            })
        );
        assert!(
            parse("exec = \"/opt/a/a\"\nnetwork = \"some\"")
                .net()
                .is_err()
        );
        let profile = parse("exec = \"/opt/a/a\"");
        assert!(profile.wayland && profile.gpu && !profile.audio && !profile.dbus);
    }

    #[test]
    fn paths_expand_under_home() {
        let home = Path::new("/home/me");
        assert_eq!(
            expand("~/Downloads", home),
            Ok(PathBuf::from("/home/me/Downloads"))
        );
        assert_eq!(expand("~", home), Ok(PathBuf::from("/home/me")));
        assert!(expand("Downloads", home).is_err());
        assert!(expand("~/../other", home).is_err());
    }

    #[test]
    fn sockets_name_places_in_the_runtime_folder() {
        let profile = parse(
            "exec = \"/opt/a/a\"\nsockets = [\"$XDG_RUNTIME_DIR/autark-gate\", \"$XDG_RUNTIME_DIR/x/y.sock\"]",
        );
        assert_eq!(
            profile.socket_names(),
            Ok(vec![
                PathBuf::from("autark-gate"),
                PathBuf::from("x/y.sock")
            ])
        );
        assert_eq!(parse("exec = \"/opt/a/a\"").socket_names(), Ok(vec![]));
    }

    #[test]
    fn sockets_outside_the_runtime_folder_or_climbing_out_of_it_are_refused() {
        for entry in [
            "/run/dbus/system_bus_socket",
            "~/.ssh/agent.sock",
            "$XDG_RUNTIME_DIR",
            "$XDG_RUNTIME_DIR/",
            "$XDG_RUNTIME_DIR/../1001/bus",
            "$XDG_RUNTIME_DIR/autark-gate/../bus",
            "$XDG_RUNTIME_DIR/./bus",
            "$HOME/x",
        ] {
            let profile = parse(&format!("exec = \"/opt/a/a\"\nsockets = [{entry:?}]"));
            assert!(profile.socket_names().is_err(), "{entry} was let through");
        }
    }

    #[test]
    fn sockets_that_would_hand_over_the_desktop_are_refused() {
        for name in [
            "bus",
            "systemd",
            "systemd/private",
            "dbus-1",
            "autark",
            "autark/night.sock",
            "autark-approve",
            "autark-approve/approve.sock",
            "wayland-1",
            "pipewire-0",
            "pulse/native",
            "at-spi",
            "gnupg",
            "keyring",
            "docker.sock",
        ] {
            let profile = parse(&format!(
                "exec = \"/opt/a/a\"\nsockets = [\"$XDG_RUNTIME_DIR/{name}\"]"
            ));
            let error = profile.socket_names().unwrap_err();
            assert!(error.contains("never"), "{name}: {error}");
        }
    }

    #[test]
    fn the_system_list_is_the_desktop_one_unless_the_profile_asks_for_the_minimal_one() {
        assert_eq!(parse("exec = \"/opt/a/a\"").system, System::Desktop);
        assert_eq!(
            parse("exec = \"/opt/a/a\"\nsystem = \"minimal\"").system,
            System::Minimal
        );
        assert!(toml::from_str::<Profile>("exec = \"/a\"\nsystem = \"none\"").is_err());
    }

    #[test]
    fn a_profile_with_bad_sockets_does_not_load() {
        let dir = std::env::temp_dir().join(format!("autark-sandbox-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("bad.toml"),
            "exec = \"/opt/a/a\"\nsockets = [\"$XDG_RUNTIME_DIR/autark-approve\"]",
        )
        .unwrap();
        assert!(Profile::load(&dir, "bad").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_fields_and_missing_profiles_are_refused() {
        assert!(toml::from_str::<Profile>("exec = \"/a\"\nwrites = []").is_err());
        let error = Profile::load(Path::new("/nonexistent"), "zoom").unwrap_err();
        assert!(error.contains("has no profile"));
        assert!(Profile::load(Path::new("/etc"), "../passwd").is_err());
    }
}
