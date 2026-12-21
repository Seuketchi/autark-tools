//! What each part of the Control Center says for the state it is given. No widgets here: the tiles, the sliders and
//! the strip only show these, so the words and the rules are tested without a display.

use autark_common::theme::Mode;

use super::bluetooth::Bluetooth;
use crate::wifi::Wifi;

/// How a tile looks: lit or not, and the line under its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub on: bool,
    pub sub: String,
}

fn tile(on: bool, sub: impl Into<String>) -> Tile {
    Tile {
        on,
        sub: sub.into(),
    }
}

/// The Wi-Fi tile, or nothing on a machine with no Wi-Fi device (the tile is then left out).
pub fn wifi_tile(status: &Wifi) -> Option<Tile> {
    match status {
        Wifi::Unavailable => None,
        Wifi::Off => Some(tile(false, "Off")),
        Wifi::Disconnected => Some(tile(true, "Not connected")),
        Wifi::Connected { name, .. } => Some(tile(true, name.as_str())),
    }
}

/// The Bluetooth tile, or nothing without an adapter. It names the device that is connected, or counts several.
pub fn bluetooth_tile(state: &Bluetooth) -> Option<Tile> {
    match state {
        Bluetooth::Absent => None,
        Bluetooth::Off => Some(tile(false, "Off")),
        Bluetooth::On { connected } => Some(tile(
            true,
            match connected.as_slice() {
                [] => "On".to_owned(),
                [one] => one.clone(),
                many => format!("{} devices", many.len()),
            },
        )),
    }
}

/// Do Not Disturb is the notification daemon's Focus.
pub fn focus_tile(on: bool) -> Tile {
    tile(on, if on { "On" } else { "Off" })
}

/// Dark mode: lit when the desktop is dark now, and "Auto" under it while the theme follows the night.
pub fn dark_tile(mode: Mode, dark: bool) -> Tile {
    tile(
        dark,
        match mode {
            Mode::Auto => "Auto",
            _ if dark => "On",
            _ => "Off",
        },
    )
}

/// What a click on the dark mode tile writes: the other of light and dark, whatever it was (Auto included).
pub fn dark_toggle(dark: bool) -> &'static str {
    if dark { "light" } else { "dark" }
}

/// `theme.toml` with its `theme` key set to `mode`, nothing else touched: comments, other keys, and a `theme` key
/// inside a table all stay as they are. A file without the key gets it before its first table.
pub fn with_theme_mode(text: &str, mode: &str) -> String {
    let line = format!("theme = \"{mode}\"");
    let mut lines: Vec<String> = Vec::new();
    let mut first_table = None;
    let mut done = false;
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with('[') && first_table.is_none() {
            first_table = Some(lines.len());
        }
        if first_table.is_none() && !done && is_key(trimmed, "theme") {
            lines.push(format!("{line}{}", comment_after_string(trimmed)));
            done = true;
        } else {
            lines.push(raw.to_owned());
        }
    }
    if !done {
        lines.insert(first_table.unwrap_or(lines.len()), line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn is_key(line: &str, key: &str) -> bool {
    line.strip_prefix(key)
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

/// ` # note` when the value on this `key = "value" # note` line is followed by one.
fn comment_after_string(line: &str) -> String {
    let Some((_, value)) = line.split_once('=') else {
        return String::new();
    };
    let value = value.trim_start();
    let Some(rest) = value.strip_prefix('"') else {
        return String::new();
    };
    let Some((_, tail)) = rest.split_once('"') else {
        return String::new();
    };
    let tail = tail.trim_start();
    if tail.starts_with('#') {
        format!(" {tail}")
    } else {
        String::new()
    }
}

/// The speaker for a level, as the bar's volume icon and the Island draw it.
pub fn sound_icon(volume: f32, muted: bool) -> &'static str {
    if muted || volume <= 0.0 {
        "lucide-volume-x-symbolic"
    } else if volume < 0.34 {
        "lucide-volume-symbolic"
    } else if volume < 0.67 {
        "lucide-volume-1-symbolic"
    } else {
        "lucide-volume-2-symbolic"
    }
}

/// A screen is never put below 5 % (it looks off): the percentage for a slider position from 0 to 1.
/// Whether moving the sound level to `position` (0 to 1) unmutes it: a muted output dragged above zero is unmuted.
pub fn unmute_on_drag(muted: bool, position: f64) -> bool {
    muted && position > 0.0
}

pub fn display_percent(position: f64) -> f64 {
    (position * 100.0).clamp(5.0, 100.0)
}

/// The slider position for a percentage.
pub fn display_position(percent: f64) -> f64 {
    (percent / 100.0).clamp(0.0, 1.0)
}

/// The transport button's icon for the strip: pause while it plays.
pub fn play_icon(playing: bool) -> &'static str {
    if playing {
        "lucide-pause-symbolic"
    } else {
        "lucide-play-symbolic"
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dragging_a_muted_level_up_unmutes_it_and_dragging_to_zero_does_not() {
        assert!(super::unmute_on_drag(true, 0.4));
        assert!(!super::unmute_on_drag(true, 0.0));
        assert!(!super::unmute_on_drag(false, 0.4));
    }

    use super::*;

    #[test]
    fn the_wifi_tile_names_the_network_and_is_left_out_without_a_device() {
        assert_eq!(wifi_tile(&Wifi::Unavailable), None);
        assert_eq!(wifi_tile(&Wifi::Off), Some(tile(false, "Off")));
        assert_eq!(
            wifi_tile(&Wifi::Disconnected),
            Some(tile(true, "Not connected"))
        );
        assert_eq!(
            wifi_tile(&Wifi::Connected {
                name: "Home".into(),
                bars: 3
            }),
            Some(tile(true, "Home"))
        );
    }

    #[test]
    fn the_bluetooth_tile_names_one_device_counts_several_and_is_left_out_without_an_adapter() {
        let on = |names: &[&str]| Bluetooth::On {
            connected: names.iter().map(|name| (*name).to_owned()).collect(),
        };
        assert_eq!(bluetooth_tile(&Bluetooth::Absent), None);
        assert_eq!(bluetooth_tile(&Bluetooth::Off), Some(tile(false, "Off")));
        assert_eq!(bluetooth_tile(&on(&[])), Some(tile(true, "On")));
        assert_eq!(bluetooth_tile(&on(&["Buds"])), Some(tile(true, "Buds")));
        assert_eq!(
            bluetooth_tile(&on(&["Buds", "Mouse"])),
            Some(tile(true, "2 devices"))
        );
    }

    #[test]
    fn do_not_disturb_says_on_or_off() {
        assert_eq!(focus_tile(true), tile(true, "On"));
        assert_eq!(focus_tile(false), tile(false, "Off"));
    }

    #[test]
    fn dark_mode_is_lit_when_the_desktop_is_dark_and_says_auto_while_it_follows_the_night() {
        assert_eq!(dark_tile(Mode::Dark, true), tile(true, "On"));
        assert_eq!(dark_tile(Mode::Light, false), tile(false, "Off"));
        assert_eq!(dark_tile(Mode::Auto, true), tile(true, "Auto"));
        assert_eq!(dark_tile(Mode::Auto, false), tile(false, "Auto"));
        assert_eq!(dark_toggle(true), "light");
        assert_eq!(dark_toggle(false), "dark");
    }

    #[test]
    fn the_theme_key_is_replaced_in_place_with_its_comment_and_its_neighbours_kept() {
        let before = "# mine\ntheme = \"light\" # day\naccent = \"sage\"\n";
        assert_eq!(
            with_theme_mode(before, "dark"),
            "# mine\ntheme = \"dark\" # day\naccent = \"sage\"\n"
        );
        assert_eq!(
            with_theme_mode("theme='auto'\n", "dark"),
            "theme = \"dark\"\n"
        );
    }

    #[test]
    fn a_file_without_the_key_gets_it_before_its_first_table_and_an_empty_one_gets_just_it() {
        assert_eq!(with_theme_mode("", "dark"), "theme = \"dark\"\n");
        assert_eq!(
            with_theme_mode("accent = \"sage\"\n[extra]\nx = 1\n", "light"),
            "accent = \"sage\"\ntheme = \"light\"\n[extra]\nx = 1\n"
        );
        assert_eq!(
            with_theme_mode("accent = \"sage\"", "light"),
            "accent = \"sage\"\ntheme = \"light\"\n"
        );
    }

    #[test]
    fn a_theme_key_inside_a_table_or_a_longer_name_is_not_the_one() {
        let before = "themes = 1\n[other]\ntheme = \"x\"\n";
        assert_eq!(
            with_theme_mode(before, "dark"),
            "themes = 1\ntheme = \"dark\"\n[other]\ntheme = \"x\"\n"
        );
    }

    #[test]
    fn the_sound_icon_follows_the_level_and_mute() {
        assert_eq!(sound_icon(0.0, false), "lucide-volume-x-symbolic");
        assert_eq!(sound_icon(0.8, true), "lucide-volume-x-symbolic");
        assert_eq!(sound_icon(0.2, false), "lucide-volume-symbolic");
        assert_eq!(sound_icon(0.5, false), "lucide-volume-1-symbolic");
        assert_eq!(sound_icon(1.0, false), "lucide-volume-2-symbolic");
    }

    #[test]
    fn the_display_slider_stays_between_five_and_a_hundred_percent() {
        assert_eq!(display_percent(0.0), 5.0);
        assert_eq!(display_percent(0.5), 50.0);
        assert_eq!(display_percent(2.0), 100.0);
        assert_eq!(display_position(50.0), 0.5);
        assert_eq!(display_position(-3.0), 0.0);
    }

    #[test]
    fn the_transport_button_shows_what_a_click_does() {
        assert_eq!(play_icon(true), "lucide-pause-symbolic");
        assert_eq!(play_icon(false), "lucide-play-symbolic");
    }
}
