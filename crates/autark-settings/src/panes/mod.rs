//! The panes, in the sidebar's order, and the names search finds.

mod about;
mod accessibility;
mod accounts;
mod appearance;
mod bluetooth;
mod datetime;
mod defaults;
mod display;
mod dock;
mod features;
mod graphics;
mod island;
mod keyboard;
mod language;
mod launcher;
mod lock;
mod mouse;
mod network;
mod night;
mod notifications;
mod password;
mod power;
mod privacy;
mod sound;
mod storage;
mod terminal;
mod updates;
mod users;
mod vpn;
mod wifi;

use gtk::prelude::*;

use crate::ui;

pub struct Pane {
    pub id: &'static str,
    pub label: &'static str,
    /// SVG path data on a 24-unit grid.
    pub glyph: &'static str,
    /// The tile's gradient, top to bottom.
    pub tile: (&'static str, &'static str),
    /// The heading the sidebar puts above this pane and the ones after it, up to the next heading.
    pub group: Option<&'static str>,
}

const BLUE: (&str, &str) = ("#6AB0FF", "#2C6BE0");
const GRAPHITE: (&str, &str) = ("#454A55", "#141619");
const PINK: (&str, &str) = ("#FF7A96", "#D92B55");
const SILVER: (&str, &str) = ("#C3C9D2", "#6A717E");

/// The sidebar's panes, in order. A new pane is one entry here, its name or names in `INDEX`, and its page in
/// `build`.
pub const PANES: &[Pane] = &[
    Pane {
        id: "wifi",
        label: "Wi-Fi",
        glyph: "M2 8.5a15 15 0 0 1 20 0M5 12a10 10 0 0 1 14 0M8.5 15.5a5 5 0 0 1 7 0M12 19h.01",
        tile: BLUE,
        group: Some("Connections"),
    },
    Pane {
        id: "network",
        label: "Network",
        glyph: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18",
        tile: BLUE,
        group: None,
    },
    Pane {
        id: "bluetooth",
        label: "Bluetooth",
        glyph: "M7 7l10 10l-5 4V3l5 4L7 17",
        tile: BLUE,
        group: None,
    },
    Pane {
        id: "vpn",
        label: "VPN",
        glyph: "M12 3l8 3v6c0 5-3.5 8-8 9c-4.5-1-8-4-8-9V6zM9 12h6v5H9zM10.5 12v-1.5a1.5 1.5 0 0 1 3 0V12",
        tile: BLUE,
        group: None,
    },
    Pane {
        id: "accounts",
        label: "Accounts",
        glyph: "M12 8a4 4 0 1 0 0 8a4 4 0 1 0 0-8zM16 8v5a2.5 2.5 0 0 0 5 0v-1a9 9 0 1 0-4 7.5",
        tile: BLUE,
        group: None,
    },
    Pane {
        id: "appearance",
        label: "Appearance",
        glyph: "M12 3a9 9 0 1 0 0 18zM12 3a9 9 0 0 1 0 18",
        tile: GRAPHITE,
        group: Some("Desktop"),
    },
    Pane {
        id: "dock",
        label: "Desktop & Dock",
        glyph: "M3 5h18v11H3zM8 20h8M7 16v4M17 16v4",
        tile: GRAPHITE,
        group: None,
    },
    Pane {
        id: "island",
        label: "Island",
        glyph: "M3 6h18a0 0 0 0 1 0 0v0a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4zM9 15h6M11 19h2",
        tile: GRAPHITE,
        group: None,
    },
    Pane {
        id: "display",
        label: "Display",
        glyph: "M3 4h18v12H3zM9 20h6M12 16v4",
        tile: ("#4FD8E6", "#1380C4"),
        group: None,
    },
    Pane {
        id: "graphics",
        label: "Graphics card",
        glyph: "M3 5v15M3 7h18v10H3M7 17v3h6v-3M15 9.5a2.5 2.5 0 1 0 0 5a2.5 2.5 0 1 0 0-5z",
        tile: ("#8C86FF", "#4A3FD6"),
        group: None,
    },
    Pane {
        id: "sound",
        label: "Sound",
        glyph: "M4 9h4l5-4v14l-5-4H4zM16.5 8.5a5 5 0 0 1 0 7",
        tile: PINK,
        group: None,
    },
    Pane {
        id: "notifications",
        label: "Notifications",
        glyph: "M6 9a6 6 0 0 1 12 0c0 6 2 7 2 7H4s2-1 2-7zM10 20a2 2 0 0 0 4 0",
        tile: ("#FF8F7A", "#D9402B"),
        group: None,
    },
    Pane {
        id: "keyboard",
        label: "Keyboard",
        glyph: "M3 6h18v12H3zM7 10h.01M11 10h.01M15 10h.01M7 14h10",
        tile: SILVER,
        group: Some("Input"),
    },
    Pane {
        id: "mouse",
        label: "Mouse & Touchpad",
        glyph: "M7 3h10a3 3 0 0 1 3 3v12a3 3 0 0 1-3 3H7a3 3 0 0 1-3-3V6a3 3 0 0 1 3-3zM12 3v7M4 10h16",
        tile: SILVER,
        group: None,
    },
    Pane {
        id: "accessibility",
        label: "Accessibility",
        glyph: "M12 4a1.5 1.5 0 1 0 0 3a1.5 1.5 0 1 0 0-3zM5 9l7 1l7-1M12 10v4l-3 6M12 14l3 6",
        tile: BLUE,
        group: None,
    },
    Pane {
        id: "datetime",
        label: "Date & Time",
        glyph: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM12 7v5l3 2",
        tile: ("#FFBE5C", "#EE7418"),
        group: Some("General"),
    },
    Pane {
        id: "language",
        label: "Language & Region",
        glyph: "M3 5h12M9 3v2M5 5c1 5 4 8 8 10M13 5c-1 5-4 8-8 10M13 21l4-10l4 10M14.5 18h5",
        tile: ("#A88BFF", "#5537D2"),
        group: None,
    },
    Pane {
        id: "defaults",
        label: "Default Apps",
        glyph: "M5 5h6v6H5zM13 5h6v6h-6zM5 13h6v6H5zM15 13l2 2l4-4",
        tile: ("#5EDC94", "#1C9A57"),
        group: None,
    },
    Pane {
        id: "launcher",
        label: "Launcher",
        glyph: "M11 4a7 7 0 1 0 0 14a7 7 0 1 0 0-14zM16 16l5 5",
        tile: ("#A88BFF", "#5537D2"),
        group: None,
    },
    Pane {
        id: "terminal",
        label: "Terminal",
        glyph: "M3 5h18v14H3zM7 10l3 2-3 2M12 15h5",
        tile: GRAPHITE,
        group: None,
    },
    Pane {
        id: "power",
        label: "Power",
        glyph: "M13 3L5 13h6l-1 8l8-10h-6z",
        tile: ("#5EDC94", "#1C9A57"),
        group: Some("Power & security"),
    },
    Pane {
        id: "privacy",
        label: "Privacy & Security",
        glyph: "M12 3l8 3v6c0 5-3.5 8-8 9c-4.5-1-8-4-8-9V6zM9 12l2 2l4-4",
        tile: ("#5A606C", "#1E2127"),
        group: None,
    },
    Pane {
        id: "lock",
        label: "Fingerprint & Lock",
        glyph: "M6 11h12v10H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3",
        tile: PINK,
        group: None,
    },
    Pane {
        id: "storage",
        label: "Storage",
        glyph: "M4 7c0-2 4-3 8-3s8 1 8 3s-4 3-8 3s-8-1-8-3zM4 7v10c0 2 4 3 8 3s8-1 8-3V7M4 12c0 2 4 3 8 3s8-1 8-3",
        tile: SILVER,
        group: Some("System"),
    },
    Pane {
        id: "users",
        label: "Users & Accounts",
        glyph: "M12 4a4 4 0 1 0 0 8a4 4 0 1 0 0-8zM4 20c0-4 4-6 8-6s8 2 8 6",
        tile: SILVER,
        group: None,
    },
    Pane {
        id: "updates",
        label: "Software Updates",
        glyph: "M20 12a8 8 0 1 1-2.3-5.7M20 4v5h-5",
        tile: ("#5EDC94", "#1C9A57"),
        group: None,
    },
    Pane {
        id: "features",
        label: "Features",
        glyph: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM16.5 13v8M12.5 17h8",
        tile: ("#5EDC94", "#1C9A57"),
        group: None,
    },
    Pane {
        id: "about",
        label: "About Autark",
        glyph: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM12 11v5M12 8h.01",
        tile: SILVER,
        group: None,
    },
];

/// What search finds by name: a setting and the pane it's on.
pub const INDEX: &[(&str, &str)] = &[
    ("Wi-Fi", "wifi"),
    ("Known networks", "wifi"),
    ("Join a hidden network", "wifi"),
    ("Airplane mode", "network"),
    ("Wired", "network"),
    ("IP address", "network"),
    ("DNS", "network"),
    // Privacy shows it too, but it is set in Network: one home (S41).
    ("Encrypted DNS", "network"),
    ("Bluetooth", "bluetooth"),
    ("Nearby", "bluetooth"),
    ("VPN", "vpn"),
    ("Use the graphics card", "graphics"),
    ("OpenVPN", "vpn"),
    ("Add profile", "vpn"),
    ("Saved logins", "vpn"),
    ("Your accounts", "accounts"),
    ("Add account", "accounts"),
    ("Look", "appearance"),
    ("Blur", "appearance"),
    ("Window buttons", "appearance"),
    ("Theme", "appearance"),
    ("Accent colour", "appearance"),
    ("Wallpaper", "appearance"),
    ("Text size", "appearance"),
    ("Font", "appearance"),
    ("Reduce motion", "appearance"),
    ("Increase contrast", "appearance"),
    ("Size", "dock"),
    ("Magnify icons", "dock"),
    ("Position on screen", "dock"),
    ("Hide and show the dock automatically", "dock"),
    ("Widgets on the desktop", "dock"),
    ("Island", "island"),
    ("Show the Island", "island"),
    ("AI Agents page height", "island"),
    ("Camera for the mirror", "island"),
    ("Compact cards", "island"),
    ("Downloads folder", "island"),
    ("Drag displays to arrange them", "display"),
    ("Resolution", "display"),
    ("Refresh rate", "display"),
    ("Scale", "display"),
    ("Brightness", "display"),
    ("Rotation", "display"),
    ("Night light", "display"),
    ("Fade", "display"),
    ("Volume", "sound"),
    ("Output", "sound"),
    ("Microphone", "sound"),
    ("Sound effects", "sound"),
    ("Battery", "power"),
    ("Battery health", "power"),
    ("Screen off", "power"),
    ("Sleep", "power"),
    ("Warn when the battery is low", "power"),
    ("Efficient cores", "power"),
    ("Background work", "power"),
    ("Favour the app in front", "power"),
    ("Power mode", "power"),
    ("Power saver", "power"),
    ("Balanced", "power"),
    ("Performance", "power"),
    ("Processor", "power"),
    ("Closing the lid", "power"),
    ("Lid", "power"),
    ("Fingerprints", "lock"),
    ("Lock screen", "lock"),
    ("Password", "lock"),
    ("Fingerprint for sudo", "lock"),
    ("Lock before the laptop sleeps", "lock"),
    ("Time zone", "datetime"),
    ("Set time automatically", "datetime"),
    ("12-hour clock", "datetime"),
    ("Language", "language"),
    ("Region", "language"),
    ("Web browser", "defaults"),
    ("Default apps", "defaults"),
    ("Terminal", "defaults"),
    ("Launcher", "launcher"),
    ("Clean URL", "launcher"),
    ("Copied links", "launcher"),
    ("Tracking parameters", "launcher"),
    ("Tracking", "launcher"),
    ("Snippets", "launcher"),
    ("Screenshots", "launcher"),
    ("Save screenshots in", "launcher"),
    ("Focus", "notifications"),
    ("Banners", "notifications"),
    ("System alerts", "notifications"),
    ("Alerts", "notifications"),
    ("Overloaded processor", "notifications"),
    ("Overloaded", "notifications"),
    ("Hot processor", "notifications"),
    ("Temperature", "notifications"),
    ("Disk encryption", "privacy"),
    ("Secure Boot", "privacy"),
    ("Firewall", "privacy"),
    ("Text size", "accessibility"),
    ("Pointer size", "accessibility"),
    ("Zoom the screen", "accessibility"),
    ("Zoom", "accessibility"),
    ("Magnifier", "accessibility"),
    ("Zoom key", "accessibility"),
    ("Zoom speed", "accessibility"),
    ("Move windows", "accessibility"),
    ("Fill the left half", "accessibility"),
    ("Fill the right half", "accessibility"),
    ("Move with the mouse", "accessibility"),
    ("Resize with the mouse", "accessibility"),
    ("Disks", "storage"),
    ("Empty Trash", "storage"),
    ("Caches", "storage"),
    ("Cache", "storage"),
    ("Free up space", "storage"),
    ("Cleaner", "storage"),
    ("Reclaim", "storage"),
    ("Clean up", "storage"),
    ("Thumbnails", "storage"),
    ("Free up", "storage"),
    ("Administrator", "users"),
    ("Security watch", "updates"),
    ("Kernel", "updates"),
    ("Optional tools", "features"),
    ("Pointer speed", "mouse"),
    ("Natural scrolling", "mouse"),
    ("Tap to click", "mouse"),
    ("Left-handed", "mouse"),
    ("Touchpad", "mouse"),
    ("Key repeat", "keyboard"),
    ("Caps Lock", "keyboard"),
    ("Layouts", "keyboard"),
    ("Shortcuts", "keyboard"),
    ("Colour theme", "terminal"),
    ("Colours", "terminal"),
    ("Opacity", "terminal"),
    ("Tab bar", "terminal"),
    ("Status bar", "terminal"),
    ("Cursor and history", "terminal"),
    ("Scrollback", "terminal"),
];

/// Other names for a pane, the plain words people type: each finds the pane itself, at its top.
const ALIASES: &[(&str, &str)] = &[
    ("Wireless", "wifi"),
    ("Internet", "network"),
    ("Aeroplane mode", "network"),
    ("Flight mode", "network"),
    ("Ethernet cable", "network"),
    ("Colours", "appearance"),
    ("Background", "appearance"),
    ("Dark theme", "appearance"),
    ("Monitor", "display"),
    ("Screen", "display"),
    ("Audio", "sound"),
    ("GPU", "graphics"),
    ("NVIDIA", "graphics"),
    ("Speakers", "sound"),
    ("Headphones", "sound"),
    ("Clock", "datetime"),
    ("Timezone", "datetime"),
    ("Date", "datetime"),
    ("Default programs", "defaults"),
    ("Security", "privacy"),
    ("Encryption", "privacy"),
    ("Sign in", "lock"),
    ("Screen lock", "lock"),
    ("Trackpad", "mouse"),
    ("Pointer", "mouse"),
    ("Disk", "storage"),
    ("Drive", "storage"),
    ("People", "users"),
    ("Email", "accounts"),
    ("Mail account", "accounts"),
    ("Google account", "accounts"),
    ("Outlook", "accounts"),
    ("iCloud", "accounts"),
    ("Fastmail", "accounts"),
    ("Yahoo", "accounts"),
    ("Manor", "accounts"),
    ("Contacts", "accounts"),
    ("WireGuard", "vpn"),
    ("wg", "vpn"),
    ("Upgrade", "updates"),
    ("Packages", "features"),
    ("Version", "about"),
    // Names for a setting that its row doesn't say, so they can't be in `INDEX`.
    ("Add a VPN profile", "vpn"),
    ("Saved VPN login", "vpn"),
    ("Pair a device", "bluetooth"),
    ("Linen and Frost", "appearance"),
    ("Dark mode", "appearance"),
    ("Dock size", "dock"),
    ("Dock position", "dock"),
    ("Island tiles", "island"),
    ("Compact clipboard", "island"),
    ("Arrange displays", "display"),
    ("Night light fade", "display"),
    ("Fade length", "display"),
    ("Output device", "sound"),
    ("Do not disturb", "notifications"),
    ("CPU pressure", "notifications"),
    ("Overheating", "notifications"),
    ("Thermal", "notifications"),
    ("Keyboard layouts", "keyboard"),
    ("Snap windows", "accessibility"),
    ("Window keys", "accessibility"),
    ("Keyboard window snapping", "accessibility"),
    ("Default browser", "defaults"),
    ("Default terminal", "defaults"),
    ("Text snippets", "launcher"),
    ("Screenshot folder", "launcher"),
    ("Terminal font", "terminal"),
    ("iTerm2 colours", "terminal"),
    ("Terminal colours", "terminal"),
    ("Terminal cursor", "terminal"),
    ("Low battery warning", "power"),
    ("E-cores", "power"),
    ("Focus boost", "power"),
    ("Power profile", "power"),
    ("CPU", "power"),
    ("Laptop lid", "power"),
    ("Lid close", "power"),
    ("Lock on sleep", "lock"),
    ("Disk space", "storage"),
    ("Clear the cache", "storage"),
    ("Account type", "users"),
    ("Optional features", "features"),
    ("Install a tool", "features"),
    ("Remove a tool", "features"),
];

/// One line of search results: where it goes, and the row to bring up there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    /// What the result says: a setting's name, or a pane's own.
    pub label: &'static str,
    pub pane: &'static str,
    /// The row to scroll to and flash on arrival (looked for by its words); none for a pane as a whole.
    pub row: Option<&'static str>,
}

/// The words of `text` as search compares them: lower case, "Wi-Fi" as "wifi", every other mark a space, and the
/// American spelling as the one the panes use ("color" for "colour").
pub fn plain_words(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace("color", "colour");
    text.chars()
        .filter(|c| !matches!(c, '-' | '\'' | '\u{2019}' | '.'))
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Whether every word asked for is in `text`, in any place of it.
fn has_all(asked: &[String], text: &str) -> bool {
    let text = plain_words(text).join(" ");
    asked.iter().all(|word| text.contains(word.as_str()))
}

/// What a search for `query` finds, best first: panes by their name, panes by another name, then the settings
/// in `INDEX`. Each pane is there once as itself, and a setting that is only the pane's name is the pane.
pub fn search(query: &str) -> Vec<Hit> {
    let asked = plain_words(query);
    let Some(first) = asked.first() else {
        return Vec::new();
    };
    let mut found: Vec<(u8, Hit)> = Vec::new();
    for pane in PANES {
        if has_all(&asked, pane.label) {
            let starts = plain_words(pane.label)
                .join(" ")
                .starts_with(first.as_str());
            found.push((
                if starts { 0 } else { 1 },
                Hit {
                    label: pane.label,
                    pane: pane.id,
                    row: None,
                },
            ));
        }
    }
    for (alias, id) in ALIASES {
        if let (true, Some(pane)) = (has_all(&asked, alias), find(id)) {
            // An alias that merely contains the word ("Clock" for "lock") comes after the settings named by it.
            let starts = plain_words(alias).join(" ").starts_with(first.as_str());
            found.push((
                if starts { 2 } else { 5 },
                Hit {
                    label: pane.label,
                    pane: pane.id,
                    row: None,
                },
            ));
        }
    }
    for (label, id) in INDEX {
        if has_all(&asked, label) {
            let starts = plain_words(label).join(" ").starts_with(first.as_str());
            found.push((
                if starts { 3 } else { 4 },
                Hit {
                    label,
                    pane: id,
                    row: Some(label),
                },
            ));
        }
    }
    found.sort_by_key(|(rank, _)| *rank);
    let mut hits: Vec<Hit> = Vec::new();
    for (_, hit) in found {
        let again = hits.iter().any(|seen| {
            seen.pane == hit.pane
                && (seen.row.is_none() && hit.row.is_none()
                    || plain_words(seen.label) == plain_words(hit.label))
        });
        if !again {
            hits.push(hit);
        }
    }
    hits
}

/// The heading of the sidebar group a pane is in.
pub fn group_of(id: &str) -> &'static str {
    let end = PANES
        .iter()
        .position(|pane| pane.id == id)
        .map_or(0, |at| at + 1);
    PANES[..end]
        .iter()
        .rev()
        .find_map(|pane| pane.group)
        .unwrap_or("")
}

/// The panes that are built once and kept (S22), each with why. Every other pane is built afresh when it is opened
/// from another, so it shows what the files and services say now. These hold something for good that a rebuild would
/// double: a task that listens to a service and never ends (it holds the page), a D-Bus agent that answers for it, or
/// a thread, and a hidden second copy would keep listening, or answer for the service, beside the new one. They follow
/// their service live and refresh themselves. A pane built afresh also loses what was half typed in the one before.
pub const KEPT: &[(&str, &str)] = &[
    (
        "appearance",
        "watches theme.toml and the Night light file, and listens for theme changes, for good",
    ),
    (
        "display",
        "follows the displays daemon's Changed signal from a task that holds the page for good",
    ),
    (
        "power",
        "follows UPower from a task that holds the page for good",
    ),
    ("sound", "runs a PipeWire thread and a task on it for good"),
    (
        "wifi",
        "iwd::watch never ends, and the passphrase agent it registered answers for this copy only",
    ),
    (
        "bluetooth",
        "bluez::watch never ends, and the pairing agent it registered answers for this copy only",
    ),
    (
        "vpn",
        "client::follow never ends and the page is built from what it hears",
    ),
    (
        "lock",
        "a fingerprint being enrolled is a task on this copy that holds the sensor until it is done",
    ),
    (
        "accounts",
        "a sign-in in the browser is a task on this copy until it is done, and another follows AccountsChanged for good",
    ),
];

/// Whether a pane is built afresh each time it is opened from another (see `KEPT`).
pub fn rebuilds_on_show(id: &str) -> bool {
    !KEPT.iter().any(|(kept, _)| *kept == id)
}

pub fn find(id: &str) -> Option<&'static Pane> {
    PANES.iter().find(|pane| pane.id == id)
}

/// A pane's page, built when it's first opened.
pub fn build(id: &str) -> gtk::Widget {
    match id {
        "accounts" => accounts::build(),
        "appearance" => appearance::build(),
        "display" => display::build(),
        "dock" => dock::build(),
        "graphics" => graphics::build(),
        "island" => island::build(),
        "launcher" => launcher::build(),
        "sound" => sound::build(),
        "power" => power::build(),
        "lock" => lock::build(),
        "keyboard" => keyboard::build(),
        "mouse" => mouse::build(),
        "notifications" => notifications::build(),
        "privacy" => privacy::build(),
        "accessibility" => accessibility::build(),
        "storage" => storage::build(),
        "users" => users::build(),
        "updates" => updates::build(),
        "features" => features::build(),
        "datetime" => datetime::build(),
        "language" => language::build(),
        "defaults" => defaults::build(),
        "terminal" => terminal::build(),
        "wifi" => wifi::build(),
        "network" => network::build(),
        "bluetooth" => bluetooth::build(),
        "vpn" => vpn::build(),
        "about" => about::build(),
        _ => {
            let (page, column) = ui::page();
            column.append(&ui::title(find(id).map_or(id, |pane| pane.label), None));
            ui::unavailable(&column, "This pane isn't built yet.");
            page.upcast()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(query: &str) -> Option<&'static str> {
        search(query).first().map(|hit| hit.pane)
    }

    /// S37: the plain words each find their pane, as the first result.
    #[test]
    fn plain_words_find_their_pane() {
        for (query, pane) in [
            ("wifi", "wifi"),
            ("Wi-Fi", "wifi"),
            ("wi fi", "wifi"),
            ("update", "updates"),
            ("updates", "updates"),
            ("notifications", "notifications"),
            ("users", "users"),
            ("privacy", "privacy"),
            ("storage", "storage"),
            ("bluetooth", "bluetooth"),
            ("keyboard", "keyboard"),
            ("wireless", "wifi"),
            ("audio", "sound"),
            ("trackpad", "mouse"),
        ] {
            assert_eq!(first(query), Some(pane), "{query}");
        }
    }

    #[test]
    fn the_graphics_card_pane_follows_display_and_is_found() {
        let display = PANES.iter().position(|pane| pane.id == "display");
        assert_eq!(PANES[display.expect("Display") + 1].id, "graphics");
        for query in ["graphics card", "gpu", "nvidia"] {
            assert_eq!(first(query), Some("graphics"), "{query}");
        }
    }

    #[test]
    fn airplane_mode_is_found_on_network() {
        for query in ["airplane", "airplane mode"] {
            let hit = search(query).into_iter().next().expect(query);
            assert_eq!((hit.pane, hit.row), ("network", Some("Airplane mode")), "{query}");
        }
        for query in ["aeroplane mode", "flight mode"] {
            assert_eq!(first(query), Some("network"), "{query}");
        }
    }

    #[test]
    fn the_terminals_settings_are_found() {
        assert_eq!(first("terminal"), Some("terminal"));
        assert_eq!(first("iterm"), Some("terminal"));
        assert!(search("font").iter().any(|hit| hit.pane == "terminal"));
        for label in ["Colour theme", "Opacity", "Tab bar", "Status bar"] {
            assert!(
                search(label)
                    .iter()
                    .any(|hit| hit.pane == "terminal" && hit.row == Some(label)),
                "{label}"
            );
        }
    }

    #[test]
    fn spellings_and_word_order_do_not_matter() {
        for query in ["color", "colour", "Accent color", "COLOUR"] {
            let hits = search(query);
            assert!(
                hits.iter()
                    .any(|hit| hit.pane == "appearance" && hit.label == "Accent colour"),
                "{query}: {hits:?}"
            );
        }
        assert_eq!(first("encrypted dns"), Some("network"));
        assert_eq!(first("dns encrypted"), Some("network"));
        assert_eq!(first("e-cores"), Some("power"));
        assert_eq!(first("dock & desktop"), Some("dock"), "the `&` is no word");
        assert_eq!(first("Desktop & Dock"), Some("dock"));
    }

    #[test]
    fn wireguard_is_found_on_vpn() {
        for query in ["wireguard", "WireGuard", "wg"] {
            assert_eq!(first(query), Some("vpn"), "{query}");
        }
    }

    #[test]
    fn nothing_found_is_empty_and_so_is_nothing_asked() {
        assert!(search("printer").is_empty());
        assert!(search("").is_empty());
        assert!(search("  - . ").is_empty());
    }

    /// A pane is one result as itself; a setting is a result with a row to bring up.
    #[test]
    fn a_pane_is_listed_once_and_a_setting_names_its_row() {
        let hits = search("wi-fi");
        assert_eq!(
            hits.iter()
                .filter(|hit| hit.pane == "wifi" && hit.row.is_none())
                .count(),
            1
        );
        assert!(hits.iter().all(|hit| hit.pane == "wifi"), "{hits:?}");
        let hits = search("known");
        assert_eq!(
            hits,
            vec![Hit {
                label: "Known networks",
                pane: "wifi",
                row: Some("Known networks")
            }]
        );
        // The pane's own name comes before the settings in it.
        let hits = search("lock");
        assert!(
            hits[0].row.is_none() || hits.iter().all(|hit| hit.row.is_some()),
            "{hits:?}"
        );
    }

    #[test]
    fn every_name_points_at_a_pane() {
        for (label, id) in INDEX {
            assert!(find(id).is_some(), "{label} -> {id}");
        }
        for (alias, id) in ALIASES {
            assert!(find(id).is_some(), "{alias} -> {id}");
        }
        let mut ids: Vec<_> = PANES.iter().map(|pane| pane.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), PANES.len(), "a pane twice");
    }

    /// S41: every pane is under a heading, the first one has it, and each setting has one home in the index.
    #[test]
    fn every_pane_is_in_a_group() {
        assert!(PANES[0].group.is_some());
        for pane in PANES {
            assert!(!group_of(pane.id).is_empty(), "{}", pane.id);
        }
        assert_eq!(group_of("vpn"), "Connections");
        assert_eq!(group_of("storage"), "System");
        assert_eq!(group_of("about"), "System");
        let mut homes: Vec<(&str, &str)> = INDEX.iter().map(|(label, id)| (*label, *id)).collect();
        homes.sort_unstable();
        homes.dedup();
        for pair in homes.windows(2) {
            // "Text size" is in Appearance and Accessibility by design: both show the one control (S26).
            if pair[0].0 == pair[1].0 && pair[0].0 != "Text size" {
                panic!(
                    "{} has two homes: {} and {}",
                    pair[0].0, pair[0].1, pair[1].1
                );
            }
        }
        assert_eq!(
            search("encrypted dns")
                .iter()
                .filter(|hit| hit.row.is_some())
                .count(),
            1
        );
    }

    /// Every kept pane is a pane, has its reason, and is the only kind not rebuilt.
    #[test]
    fn only_the_panes_that_hold_something_for_good_are_kept() {
        for (id, why) in KEPT {
            assert!(find(id).is_some(), "{id}");
            assert!(why.len() > 20, "{id} needs its reason");
        }
        for pane in PANES {
            let kept = KEPT.iter().any(|(id, _)| *id == pane.id);
            assert_eq!(rebuilds_on_show(pane.id), !kept, "{}", pane.id);
        }
        // The panes that listen to a service or register an agent are the kept ones.
        for id in ["wifi", "bluetooth", "vpn"] {
            assert!(!rebuilds_on_show(id), "{id}");
        }
    }

    #[test]
    fn a_word_inside_another_comes_after_the_settings_named_by_it() {
        assert_eq!(first("timezone"), Some("datetime"));
        let hits = search("lock");
        let lock = hits
            .iter()
            .rposition(|hit| hit.pane == "lock")
            .expect("lock");
        let clock = hits
            .iter()
            .position(|hit| hit.pane == "datetime")
            .expect("Clock");
        assert!(lock < clock, "{hits:?}");
    }
}
