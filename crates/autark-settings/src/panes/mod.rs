//! The pages, in the sidebar's order, and what search finds them by. Each page's names for search are in its own
//! file under `names/`.

mod about;
mod accessibility;
mod accounts;
mod app_access;
mod appearance;
mod bluetooth;
mod datetime;
mod defaults;
mod display;
mod dns;
mod dock;
mod fans;
mod features;
mod graphics;
mod hardware;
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
mod person;
mod power;
mod privacy;
mod private_address;
mod shortcuts;
mod sound;
mod startup;
mod storage;
mod system;
mod terminal;
mod updates;
mod users;
mod vpn;
mod wifi;
mod wifi_details;
mod wired;

mod names {
    pub mod about;
    pub mod accessibility;
    pub mod accounts;
    pub mod app_access;
    pub mod appearance;
    pub mod bluetooth;
    pub mod datetime;
    pub mod defaults;
    pub mod display;
    pub mod dns;
    pub mod dock;
    pub mod fans;
    pub mod features;
    pub mod graphics;
    pub mod hardware;
    pub mod island;
    pub mod keyboard;
    pub mod language;
    pub mod launcher;
    pub mod lock;
    pub mod mouse;
    pub mod network;
    pub mod notifications;
    pub mod person;
    pub mod power;
    pub mod privacy;
    pub mod private_address;
    pub mod shortcuts;
    pub mod sound;
    pub mod startup;
    pub mod storage;
    pub mod system;
    pub mod terminal;
    pub mod updates;
    pub mod users;
    pub mod vpn;
    pub mod wifi;
    pub mod wifi_details;
    pub mod wired;
}

use gtk::prelude::*;

use crate::ui;

/// What search and the shell are told about a page.
pub struct Names {
    /// The page's rows, each with the other words people type for it.
    pub rows: &'static [(&'static str, &'static [&'static str])],
    /// Other words for the page itself.
    pub also: &'static [&'static str],
    /// Not built yet: no door leads to it and search doesn't find it.
    pub hidden: bool,
    /// Why the page is built once and kept (S22), for one that holds something a rebuild would double: a task that
    /// listens to a service and never ends (it holds the page), a D-Bus agent that answers for it, or a thread. It
    /// follows its service live; a hidden second copy would keep listening, or answer, beside the new one.
    pub kept: Option<&'static str>,
    /// The page draws the doors to its sub-pages itself.
    pub own_doors: bool,
    /// Its settings are on its parent now: opening it opens the parent.
    pub merged: bool,
}

impl Names {
    pub const NONE: Names = Names {
        rows: &[],
        also: &[],
        hidden: false,
        kept: None,
        own_doors: false,
        merged: false,
    };
}

pub struct Pane {
    pub id: &'static str,
    pub label: &'static str,
    /// SVG path data on a 24-unit grid.
    pub glyph: &'static str,
    /// The tile's gradient, top to bottom.
    pub tile: (&'static str, &'static str),
    /// The page this is a sub-page of; none for a row of the sidebar.
    pub parent: Option<&'static str>,
    /// The sidebar leaves a gap above this row: it starts a block.
    pub gap: bool,
    pub names: &'static Names,
}

/// What an entry of `PANES` leaves unsaid.
const PAGE: Pane = Pane {
    id: "",
    label: "",
    glyph: "",
    tile: ("", ""),
    parent: None,
    gap: false,
    names: &Names::NONE,
};

const BLUE: (&str, &str) = ("#6AB0FF", "#2C6BE0");
const GRAPHITE: (&str, &str) = ("#454A55", "#141619");
const PINK: (&str, &str) = ("#FF7A96", "#D92B55");
const SILVER: (&str, &str) = ("#C3C9D2", "#6A717E");

/// Every page: the sidebar's rows in order, each followed by its sub-pages. A new page is one entry here, its
/// names in `names/` and its page in `build_with`.
pub const PANES: &[Pane] = &[
    Pane {
        id: "wifi",
        label: "Wi-Fi",
        glyph: "M2 8.5a15 15 0 0 1 20 0M5 12a10 10 0 0 1 14 0M8.5 15.5a5 5 0 0 1 7 0M12 19h.01",
        tile: BLUE,
        names: &names::wifi::NAMES,
        ..PAGE
    },
    Pane {
        id: "bluetooth",
        label: "Bluetooth",
        glyph: "M7 7l10 10l-5 4V3l5 4L7 17",
        tile: BLUE,
        names: &names::bluetooth::NAMES,
        ..PAGE
    },
    Pane {
        id: "network",
        label: "Network",
        glyph: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18",
        tile: BLUE,
        names: &names::network::NAMES,
        ..PAGE
    },
    Pane {
        id: "wired",
        label: "Wired",
        glyph: "M9 3v4M15 3v4M7 7h10v5a5 5 0 0 1-10 0zM12 17v4",
        tile: BLUE,
        names: &names::wired::NAMES,
        parent: Some("network"),
        ..PAGE
    },
    Pane {
        id: "vpn",
        label: "VPN",
        glyph: "M12 3l8 3v6c0 5-3.5 8-8 9c-4.5-1-8-4-8-9V6zM9 12h6v5H9zM10.5 12v-1.5a1.5 1.5 0 0 1 3 0V12",
        tile: BLUE,
        names: &names::vpn::NAMES,
        parent: Some("network"),
        ..PAGE
    },
    Pane {
        id: "dns",
        label: "DNS servers",
        glyph: "M4 4h16v7H4zM4 13h16v7H4zM8 7.5h.01M8 16.5h.01",
        tile: BLUE,
        names: &names::dns::NAMES,
        parent: Some("network"),
        ..PAGE
    },
    Pane {
        id: "private-address",
        label: "Private Wi-Fi address",
        glyph: "M3 12c3-5 6-7 9-7s6 2 9 7c-3 5-6 7-9 7s-6-2-9-7zM4 20L20 4",
        tile: BLUE,
        names: &names::private_address::NAMES,
        parent: Some("network"),
        ..PAGE
    },
    Pane {
        id: "wifi-details",
        label: "Wi-Fi details",
        glyph: "M2 8.5a15 15 0 0 1 20 0M5 12a10 10 0 0 1 14 0M8.5 15.5a5 5 0 0 1 7 0M12 19h.01",
        tile: BLUE,
        names: &names::wifi_details::NAMES,
        parent: Some("network"),
        ..PAGE
    },
    Pane {
        id: "display",
        label: "Display",
        glyph: "M3 4h18v12H3zM9 20h6M12 16v4",
        tile: ("#4FD8E6", "#1380C4"),
        names: &names::display::NAMES,
        gap: true,
        ..PAGE
    },
    Pane {
        id: "graphics",
        label: "Graphics card",
        glyph: "M3 5v15M3 7h18v10H3M7 17v3h6v-3M15 9.5a2.5 2.5 0 1 0 0 5a2.5 2.5 0 1 0 0-5z",
        tile: ("#8C86FF", "#4A3FD6"),
        names: &names::graphics::NAMES,
        parent: Some("display"),
        ..PAGE
    },
    Pane {
        id: "sound",
        label: "Sound",
        glyph: "M4 9h4l5-4v14l-5-4H4zM16.5 8.5a5 5 0 0 1 0 7",
        tile: PINK,
        names: &names::sound::NAMES,
        ..PAGE
    },
    Pane {
        id: "notifications",
        label: "Notifications",
        glyph: "M6 9a6 6 0 0 1 12 0c0 6 2 7 2 7H4s2-1 2-7zM10 20a2 2 0 0 0 4 0",
        tile: ("#FF8F7A", "#D9402B"),
        names: &names::notifications::NAMES,
        ..PAGE
    },
    Pane {
        id: "appearance",
        label: "Appearance",
        glyph: "M12 3a9 9 0 1 0 0 18zM12 3a9 9 0 0 1 0 18",
        tile: GRAPHITE,
        names: &names::appearance::NAMES,
        gap: true,
        ..PAGE
    },
    Pane {
        id: "dock",
        label: "Desktop & Dock",
        glyph: "M3 5h18v11H3zM8 20h8M7 16v4M17 16v4",
        tile: GRAPHITE,
        names: &names::dock::NAMES,
        ..PAGE
    },
    Pane {
        id: "island",
        label: "Island",
        glyph: "M3 6h18a0 0 0 0 1 0 0v0a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4zM9 15h6M11 19h2",
        tile: GRAPHITE,
        names: &names::island::NAMES,
        parent: Some("dock"),
        ..PAGE
    },
    Pane {
        id: "launcher",
        label: "Launcher",
        glyph: "M11 4a7 7 0 1 0 0 14a7 7 0 1 0 0-14zM16 16l5 5",
        tile: ("#A88BFF", "#5537D2"),
        names: &names::launcher::NAMES,
        parent: Some("dock"),
        ..PAGE
    },
    Pane {
        id: "terminal",
        label: "Terminal",
        glyph: "M3 5h18v14H3zM7 10l3 2-3 2M12 15h5",
        tile: GRAPHITE,
        names: &names::terminal::NAMES,
        parent: Some("dock"),
        ..PAGE
    },
    Pane {
        id: "power",
        label: "Battery & Power",
        glyph: "M13 3L5 13h6l-1 8l8-10h-6z",
        tile: ("#5EDC94", "#1C9A57"),
        names: &names::power::NAMES,
        gap: true,
        ..PAGE
    },
    Pane {
        id: "fans",
        label: "Fans & Automations",
        glyph: "M12 10C11 6 12 3 15 4C17 5 16 9 13.7 11M14 12.5C18 11.5 21 13 20 15.5C19 17.8 15 16.5 13 14M10.5 13.5C9 17 6 19 4.5 17C3 15 5 12 10 11.5M12 10.5a1.5 1.5 0 1 0 0 3a1.5 1.5 0 1 0 0-3z",
        tile: ("#FFBE5C", "#EE7418"),
        names: &names::fans::NAMES,
        ..PAGE
    },
    Pane {
        id: "keyboard",
        label: "Keyboard",
        glyph: "M3 6h18v12H3zM7 10h.01M11 10h.01M15 10h.01M7 14h10",
        tile: SILVER,
        names: &names::keyboard::NAMES,
        ..PAGE
    },
    Pane {
        id: "shortcuts",
        label: "Shortcuts",
        glyph: "M9 6a3 3 0 1 0-3 3h12a3 3 0 1 0-3-3v12a3 3 0 1 0 3-3H6a3 3 0 1 0 3 3z",
        tile: SILVER,
        names: &names::shortcuts::NAMES,
        parent: Some("keyboard"),
        ..PAGE
    },
    Pane {
        id: "mouse",
        label: "Mouse & Touchpad",
        glyph: "M7 3h10a3 3 0 0 1 3 3v12a3 3 0 0 1-3 3H7a3 3 0 0 1-3-3V6a3 3 0 0 1 3-3zM12 3v7M4 10h16",
        tile: SILVER,
        names: &names::mouse::NAMES,
        ..PAGE
    },
    Pane {
        id: "accounts",
        label: "Accounts",
        glyph: "M12 8a4 4 0 1 0 0 8a4 4 0 1 0 0-8zM16 8v5a2.5 2.5 0 0 0 5 0v-1a9 9 0 1 0-4 7.5",
        tile: BLUE,
        names: &names::accounts::NAMES,
        gap: true,
        ..PAGE
    },
    Pane {
        id: "users",
        label: "Users",
        glyph: "M12 4a4 4 0 1 0 0 8a4 4 0 1 0 0-8zM4 20c0-4 4-6 8-6s8 2 8 6",
        tile: SILVER,
        names: &names::users::NAMES,
        parent: Some("accounts"),
        ..PAGE
    },
    Pane {
        id: "person",
        label: "Person",
        glyph: "M12 4a4 4 0 1 0 0 8a4 4 0 1 0 0-8zM4 20c0-4 4-6 8-6s8 2 8 6",
        tile: SILVER,
        names: &names::person::NAMES,
        parent: Some("accounts"),
        ..PAGE
    },
    Pane {
        id: "lock",
        label: "Lock & Privacy",
        glyph: "M6 11h12v10H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3",
        tile: PINK,
        names: &names::lock::NAMES,
        ..PAGE
    },
    Pane {
        id: "privacy",
        label: "Privacy & Security",
        glyph: "M12 3l8 3v6c0 5-3.5 8-8 9c-4.5-1-8-4-8-9V6zM9 12l2 2l4-4",
        tile: ("#5A606C", "#1E2127"),
        names: &names::privacy::NAMES,
        parent: Some("lock"),
        ..PAGE
    },
    Pane {
        id: "app-access",
        label: "App access",
        glyph: "M12 3l8 3v6c0 5-3.5 8-8 9c-4.5-1-8-4-8-9V6z",
        tile: PINK,
        names: &names::app_access::NAMES,
        parent: Some("lock"),
        ..PAGE
    },
    Pane {
        id: "defaults",
        label: "Apps",
        glyph: "M5 5h6v6H5zM13 5h6v6h-6zM5 13h6v6H5zM15 13l2 2l4-4",
        tile: ("#5EDC94", "#1C9A57"),
        names: &names::defaults::NAMES,
        ..PAGE
    },
    Pane {
        id: "startup",
        label: "Startup apps",
        glyph: "M12 3v9M7 6a8 8 0 1 0 10 0",
        tile: ("#5EDC94", "#1C9A57"),
        names: &names::startup::NAMES,
        parent: Some("defaults"),
        ..PAGE
    },
    Pane {
        id: "features",
        label: "Optional tools",
        glyph: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM16.5 13v8M12.5 17h8",
        tile: ("#5EDC94", "#1C9A57"),
        names: &names::features::NAMES,
        parent: Some("defaults"),
        ..PAGE
    },
    Pane {
        id: "accessibility",
        label: "Accessibility",
        glyph: "M12 4a1.5 1.5 0 1 0 0 3a1.5 1.5 0 1 0 0-3zM5 9l7 1l7-1M12 10v4l-3 6M12 14l3 6",
        tile: BLUE,
        names: &names::accessibility::NAMES,
        ..PAGE
    },
    Pane {
        id: "system",
        label: "System",
        glyph: "M10.3 5L10.4 2.5L13.6 2.5L13.7 5L15.7 5.8L17.6 4.2L19.8 6.4L18.2 8.3L19 10.3L21.5 10.4L21.5 13.6L19 13.7L18.2 15.7L19.8 17.6L17.6 19.8L15.7 18.2L13.7 19L13.6 21.5L10.4 21.5L10.3 19L8.3 18.2L6.4 19.8L4.2 17.6L5.8 15.7L5 13.7L2.5 13.6L2.5 10.4L5 10.3L5.8 8.3L4.2 6.4L6.4 4.2L8.3 5.8ZM9 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0z",
        tile: SILVER,
        names: &names::system::NAMES,
        ..PAGE
    },
    Pane {
        id: "updates",
        label: "Software Updates",
        glyph: "M20 12a8 8 0 1 1-2.3-5.7M20 4v5h-5",
        tile: ("#5EDC94", "#1C9A57"),
        names: &names::updates::NAMES,
        parent: Some("system"),
        ..PAGE
    },
    Pane {
        id: "storage",
        label: "Storage",
        glyph: "M4 7c0-2 4-3 8-3s8 1 8 3s-4 3-8 3s-8-1-8-3zM4 7v10c0 2 4 3 8 3s8-1 8-3V7M4 12c0 2 4 3 8 3s8-1 8-3",
        tile: SILVER,
        names: &names::storage::NAMES,
        parent: Some("system"),
        ..PAGE
    },
    Pane {
        id: "hardware",
        label: "Hardware",
        glyph: "M7 7h10v10H7zM10 10h4v4h-4zM10 3v4M14 3v4M10 17v4M14 17v4M3 10h4M3 14h4M17 10h4M17 14h4",
        tile: SILVER,
        names: &names::hardware::NAMES,
        parent: Some("system"),
        ..PAGE
    },
    Pane {
        id: "datetime",
        label: "Date & Time",
        glyph: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM12 7v5l3 2",
        tile: ("#FFBE5C", "#EE7418"),
        names: &names::datetime::NAMES,
        parent: Some("system"),
        ..PAGE
    },
    Pane {
        id: "language",
        label: "Language & Region",
        glyph: "M3 5h12M9 3v2M5 5c1 5 4 8 8 10M13 5c-1 5-4 8-8 10M13 21l4-10l4 10M14.5 18h5",
        tile: ("#A88BFF", "#5537D2"),
        names: &names::language::NAMES,
        parent: Some("system"),
        ..PAGE
    },
    Pane {
        id: "about",
        label: "About Autark",
        glyph: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM12 11v5M12 8h.01",
        tile: SILVER,
        names: &names::about::NAMES,
        parent: Some("system"),
        ..PAGE
    },
];

/// Every row's name and the page it is on.
#[cfg(test)]
pub static INDEX: std::sync::LazyLock<Vec<(&'static str, &'static str)>> =
    std::sync::LazyLock::new(|| {
        PANES
            .iter()
            .flat_map(|pane| pane.names.rows.iter().map(|(label, _)| (*label, pane.id)))
            .collect()
    });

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

/// What a search for `query` finds, best first: pages by their name, pages by another name, then their rows. Each
/// page is there once as itself, and a row that is only the page's name is the page.
pub fn search(query: &str) -> Vec<Hit> {
    search_in(PANES, query)
}

fn search_in(panes: &'static [Pane], query: &str) -> Vec<Hit> {
    let asked = plain_words(query);
    let Some(first) = asked.first() else {
        return Vec::new();
    };
    let starts = |text: &str| plain_words(text).join(" ").starts_with(first.as_str());
    let mut found: Vec<(u8, Hit)> = Vec::new();
    for pane in panes {
        if !reachable_in(panes, pane) {
            continue;
        }
        let Some(shown) = resolve_in(panes, pane.id) else {
            continue;
        };
        let page = Hit {
            label: shown.label,
            pane: shown.id,
            row: None,
        };
        if has_all(&asked, pane.label) {
            found.push((if starts(pane.label) { 0 } else { 1 }, page));
        }
        // Another name that merely contains the word ("Clock" for "lock") comes after the rows named by it.
        for also in pane.names.also {
            if has_all(&asked, also) {
                found.push((if starts(also) { 2 } else { 5 }, page));
            }
        }
        for &(label, synonyms) in pane.names.rows {
            let mut names = std::iter::once(label).chain(synonyms.iter().copied());
            if let Some(name) = names.find(|name| has_all(&asked, name)) {
                let hit = Hit {
                    label,
                    pane: shown.id,
                    row: Some(label),
                };
                found.push((if starts(name) { 3 } else { 4 }, hit));
            }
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

pub fn find(id: &str) -> Option<&'static Pane> {
    find_in(PANES, id)
}

fn find_in(panes: &'static [Pane], id: &str) -> Option<&'static Pane> {
    panes.iter().find(|pane| pane.id == id)
}

/// The page that opening `id` shows: itself, or the parent its settings were merged into.
pub fn resolve(id: &str) -> Option<&'static Pane> {
    resolve_in(PANES, id)
}

fn resolve_in(panes: &'static [Pane], id: &str) -> Option<&'static Pane> {
    let mut pane = find_in(panes, id)?;
    while pane.names.merged
        && let Some(parent) = pane.parent
    {
        pane = find_in(panes, parent)?;
    }
    Some(pane)
}

/// The sidebar row `pane` is, or is under.
pub fn root(pane: &'static Pane) -> &'static Pane {
    std::iter::successors(Some(pane), |pane| pane.parent.and_then(find))
        .last()
        .unwrap_or(pane)
}

/// The sub-pages a page has doors to.
pub fn doors(id: &str) -> Vec<&'static Pane> {
    doors_in(PANES, id)
}

fn doors_in(panes: &'static [Pane], id: &str) -> Vec<&'static Pane> {
    panes
        .iter()
        .filter(|pane| pane.parent == Some(id) && !pane.names.hidden && !pane.names.merged)
        .collect()
}

/// Whether there is a way to `pane`: neither it nor a page it is under is hidden.
fn reachable_in(panes: &'static [Pane], pane: &'static Pane) -> bool {
    !pane.names.hidden
        && pane
            .parent
            .and_then(|parent| find_in(panes, parent))
            .is_none_or(|parent| reachable_in(panes, parent))
}

/// The names of the pages `pane` is under, outermost first ("Desktop & Dock"); empty for a row of the sidebar.
pub fn path(pane: &Pane) -> String {
    let mut names = Vec::new();
    let mut up = pane.parent.and_then(find);
    while let Some(parent) = up {
        names.insert(0, parent.label);
        up = parent.parent.and_then(find);
    }
    names.join(" \u{203a} ")
}

/// Whether a page is built afresh each time it is opened from another (see `Names::kept`).
pub fn rebuilds_on_show(id: &str) -> bool {
    find(id).is_none_or(|pane| pane.names.kept.is_none())
}

/// A page, built when it's first opened.
#[cfg(test)]
pub fn build(id: &str) -> gtk::Widget {
    build_with(id, None)
}

/// A page, opened about `argument` for one that shows one of several things (a person).
pub fn build_with(id: &str, argument: Option<&str>) -> gtk::Widget {
    match id {
        "wifi" => wifi::build(),
        "bluetooth" => bluetooth::build(),
        "network" => network::build(),
        "wired" => wired::build(),
        "vpn" => vpn::build(),
        "dns" => dns::build(),
        "private-address" => private_address::build(),
        "wifi-details" => wifi_details::build(),
        "display" => display::build(),
        "graphics" => graphics::build(),
        "sound" => sound::build(),
        "notifications" => notifications::build(),
        "appearance" => appearance::build(),
        "dock" => dock::build(),
        "island" => island::build(),
        "launcher" => launcher::build(),
        "terminal" => terminal::build(),
        "power" => power::build(),
        "fans" => fans::build(),
        "keyboard" => keyboard::build(),
        "shortcuts" => shortcuts::build(),
        "mouse" => mouse::build(),
        "accounts" => accounts::build(),
        "users" => users::build(),
        "lock" => lock::build(),
        "privacy" => privacy::build(),
        "app-access" => app_access::build(),
        "defaults" => defaults::build(),
        "startup" => startup::build(),
        "features" => features::build(),
        "accessibility" => accessibility::build(),
        "system" => system::build(),
        "updates" => updates::build(),
        "storage" => storage::build(),
        "hardware" => hardware::build(),
        "datetime" => datetime::build(),
        "language" => language::build(),
        "about" => about::build(),
        "person" => person::build(argument),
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
            ("users", "accounts"),
            ("privacy", "lock"),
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
            assert_eq!(
                (hit.pane, hit.row),
                ("network", Some("Airplane mode")),
                "{query}"
            );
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
        assert_eq!(first("encrypted dns"), Some("dns"));
        assert_eq!(first("dns encrypted"), Some("dns"));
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
        // The pages of the link's details and of the private address have the word in their names, and come after.
        assert!(
            hits.iter()
                .all(|hit| ["wifi", "wifi-details", "private-address"].contains(&hit.pane)),
            "{hits:?}"
        );
        assert_eq!(hits[0].pane, "wifi");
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
    fn every_page_is_here_once() {
        let mut ids: Vec<_> = PANES.iter().map(|pane| pane.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), PANES.len(), "a page twice");
        assert!(ids.iter().all(|id| find(id).is_some()));
    }

    /// S41: seventeen rows in five blocks, and each setting has one home.
    #[test]
    fn the_sidebar_has_seventeen_rows_in_five_blocks() {
        let mut blocks: Vec<Vec<&str>> = vec![Vec::new()];
        for pane in PANES.iter().filter(|pane| pane.parent.is_none()) {
            if pane.gap {
                blocks.push(Vec::new());
            }
            blocks.last_mut().expect("a block").push(pane.id);
        }
        assert_eq!(
            blocks,
            [
                vec!["wifi", "bluetooth", "network"],
                vec!["display", "sound", "notifications"],
                vec!["appearance", "dock"],
                vec!["power", "fans", "keyboard", "mouse"],
                vec!["accounts", "lock", "defaults", "accessibility", "system"],
            ]
        );
        let mut homes: Vec<(&str, &str)> = INDEX.clone();
        homes.sort_unstable();
        homes.dedup();
        for pair in homes.windows(2) {
            // "Text size" is in Appearance and Accessibility by design: both show the one control (S26). The
            // terminal has a font and a text size of its own.
            if pair[0].0 == pair[1].0 && !["Text size", "Font"].contains(&pair[0].0) {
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

    /// Callers know the old ids; each is a page still, under the row it moved to.
    #[test]
    fn every_old_id_is_a_page_under_its_row() {
        for (id, row) in [
            ("vpn", "network"),
            ("graphics", "display"),
            ("island", "dock"),
            ("launcher", "dock"),
            ("terminal", "dock"),
            ("shortcuts", "keyboard"),
            ("privacy", "lock"),
            ("users", "accounts"),
            ("features", "defaults"),
            ("datetime", "system"),
            ("language", "system"),
            ("updates", "system"),
            ("storage", "system"),
            ("about", "system"),
            ("hardware", "system"),
        ] {
            let pane = find(id).expect(id);
            assert_eq!(root(pane).id, row, "{id}");
        }
        // A sub-page comes after its row, which is a row of the sidebar.
        let mut row = "";
        for pane in PANES {
            match pane.parent {
                None => row = pane.id,
                Some(parent) => assert_eq!(parent, row, "{}", pane.id),
            }
        }
    }

    const HIDDEN: Names = Names {
        hidden: true,
        also: &["Secret"],
        ..Names::NONE
    };
    const MERGED: Names = Names {
        merged: true,
        rows: &[("Spare setting", &["Extra"])],
        ..Names::NONE
    };
    static MADE_UP: &[Pane] = &[
        Pane {
            id: "home",
            label: "Home",
            glyph: "",
            tile: BLUE,
            names: &Names::NONE,
            ..PAGE
        },
        Pane {
            id: "unbuilt",
            label: "Unbuilt",
            glyph: "",
            tile: BLUE,
            names: &HIDDEN,
            parent: Some("home"),
            ..PAGE
        },
        Pane {
            id: "folded",
            label: "Folded",
            glyph: "",
            tile: BLUE,
            names: &MERGED,
            parent: Some("home"),
            ..PAGE
        },
        Pane {
            id: "shown",
            label: "Shown",
            glyph: "",
            tile: BLUE,
            names: &Names::NONE,
            parent: Some("home"),
            ..PAGE
        },
    ];

    #[test]
    fn a_hidden_page_has_no_door_and_is_not_found() {
        let doors: Vec<&str> = doors_in(MADE_UP, "home")
            .iter()
            .map(|pane| pane.id)
            .collect();
        assert_eq!(doors, ["shown"]);
        for query in ["unbuilt", "secret"] {
            assert_eq!(search_in(MADE_UP, query), [], "{query}");
        }
    }

    #[test]
    fn a_merged_page_opens_its_parent_and_its_settings_are_found_there() {
        assert_eq!(
            resolve_in(MADE_UP, "folded").map(|pane| pane.id),
            Some("home")
        );
        assert_eq!(
            resolve_in(MADE_UP, "shown").map(|pane| pane.id),
            Some("shown")
        );
        assert!(resolve_in(MADE_UP, "printer").is_none());
        let found = |query| {
            search_in(MADE_UP, query)
                .first()
                .map(|hit| (hit.label, hit.pane, hit.row))
        };
        assert_eq!(found("folded"), Some(("Home", "home", None)));
        assert_eq!(
            found("extra"),
            Some(("Spare setting", "home", Some("Spare setting")))
        );
    }

    #[test]
    fn a_page_says_which_pages_it_is_under() {
        assert_eq!(path(find("vpn").expect("vpn")), "Network");
        assert_eq!(path(find("wifi").expect("wifi")), "");
        assert_eq!(path(find("island").expect("island")), "Desktop & Dock");
    }

    /// Only a page with something a rebuild would double is kept.
    #[test]
    fn only_the_pages_that_hold_something_for_good_are_kept() {
        for pane in PANES {
            match pane.names.kept {
                Some(why) => assert!(why.len() > 20, "{} needs its reason", pane.id),
                None => assert!(rebuilds_on_show(pane.id), "{}", pane.id),
            }
        }
        // The pages that listen to a service or register an agent are the kept ones.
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
