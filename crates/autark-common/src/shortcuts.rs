//! Every shortcut Wayfire is set to answer, as one list: read from `wayfire.ini`, named for people, with the marks
//! that matter (two things on the same keys, a program or plugin that isn't there) and what it takes to change, add or
//! reset one. The shortcut sheet (`autark-keys`) shows the list; Settings > Keyboard edits it. Nothing here touches
//! a window or a file it wasn't handed, so both read it the same way.
//!
//! The file is the truth: a binding changed in Settings or by hand shows as it now is. The table below only says what
//! each binding is *for* and what the shipped `wayfire.ini` sets it to (its default, for Reset and for a shortcut that
//! the file has lost).

use std::collections::HashMap;
use std::path::PathBuf;

/// What a shortcut can be made of, which is what a window asking for new keys has to listen for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// Modifiers and a key, or a function or media key alone.
    Keys,
    /// As `Keys`, or modifiers alone (Super, for the overview).
    KeysOrModifier,
    /// Modifiers and a mouse button (Super and drag).
    Mouse,
    /// Modifiers alone, held while scrolling.
    Modifier,
}

impl Style {
    /// What an unnamed option's value says it is.
    pub fn infer(combo: &str) -> Self {
        if combo.contains("BTN_") {
            Self::Mouse
        } else if combo.contains("KEY_") {
            Self::Keys
        } else {
            Self::Modifier
        }
    }
}

/// How a binding is recognised.
#[derive(Clone, Copy)]
enum Is {
    /// A `[command]` binding whose command is exactly this.
    Command(&'static str),
    /// A `[command]` binding whose command contains this.
    Runs(&'static str),
    /// A named option in a plugin's section.
    Setting(&'static str, &'static str),
}

use Is::{Command, Runs, Setting};

/// What it takes to make a `[command]` binding the file doesn't have.
#[derive(Clone, Copy)]
struct Make {
    /// The name after `binding_` and `command_`.
    name: &'static str,
    command: &'static str,
    /// `repeatable_binding_`, for keys that are held (volume, brightness).
    repeat: bool,
}

/// One thing a shortcut can do, and where it's listed.
#[derive(Clone, Copy)]
struct Action {
    group: &'static str,
    label: &'static str,
    is: Is,
    make: Option<Make>,
    /// What the shipped file sets it to; `none` is a binding that ships off.
    default: Option<&'static str>,
    style: Style,
    /// Used only inside something else (the overview's number keys, scroll modifiers): never a clash with the rest.
    local: bool,
}

impl Action {
    const fn new(group: &'static str, label: &'static str, is: Is) -> Self {
        Self {
            group,
            label,
            is,
            make: None,
            default: None,
            style: Style::Keys,
            local: false,
        }
    }

    /// A Wayfire option, set to `default` by the shipped file.
    const fn option(
        group: &'static str,
        label: &'static str,
        section: &'static str,
        key: &'static str,
        default: &'static str,
    ) -> Self {
        let mut action = Self::new(group, label, Setting(section, key));
        action.default = Some(default);
        action
    }

    /// A `[command]` binding that runs `command`, named `name` when the file has to get one.
    const fn command(
        group: &'static str,
        label: &'static str,
        is: Is,
        name: &'static str,
        command: &'static str,
        default: &'static str,
    ) -> Self {
        let mut action = Self::new(group, label, is);
        action.make = Some(Make {
            name,
            command,
            repeat: false,
        });
        action.default = Some(default);
        action
    }

    const fn repeat(mut self) -> Self {
        if let Some(make) = &mut self.make {
            make.repeat = true;
        }
        self
    }

    const fn styled(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    const fn local(mut self) -> Self {
        self.local = true;
        self
    }
}

const GROUPS: [&str; 7] = [
    "Apps",
    "Island",
    "Windows",
    "Workspaces",
    "Screen",
    "Sound and display",
    "System",
];

/// An Island page: opened with `org.autark.Island1.Open '<id>'`; the names are the pages' own titles (the Island's
/// registry), so a shortcut reads as what it opens.
macro_rules! island {
    ($label:expr, $id:literal, $key:literal) => {
        Action::command(
            "Island",
            $label,
            Runs(concat!("Island1.Open '", $id, "'")),
            concat!("autark_island_", $id),
            concat!(
                "gdbus call --session --dest org.autark.Island1 --object-path /org/autark/Island --method org.autark.Island1.Open '",
                $id,
                "'"
            ),
            concat!("<super> <alt> KEY_", $key),
        )
    };
}

/// An app Autark ships, started in its own scope.
macro_rules! app {
    ($label:expr, $program:literal, $name:literal, $default:literal) => {
        Action::command(
            "Apps",
            $label,
            Runs($program),
            $name,
            concat!("autark-launch --app ", $program, " -- ", $program),
            $default,
        )
    };
}

/// Every known binding, in the order it's listed. The first that fits an option wins, so the narrow come before the
/// wide. An entry with no `command` or `option` default only names what a file already has (older spellings).
const KNOWN: &[Action] = &[
    Action::command(
        "Apps",
        "Launcher",
        Command("autark-launcher"),
        "launcher",
        "autark-launcher",
        "<super> KEY_SPACE",
    ),
    Action::command(
        "Apps",
        "All apps",
        Runs("autark-launcher --apps"),
        "autark_apps",
        "autark-launcher --apps",
        "<super> KEY_A",
    ),
    Action::command(
        "Apps",
        "Clipboard history",
        Runs("autark-launcher --clipboard"),
        "autark_clipboard",
        "autark-launcher --clipboard",
        "<super> KEY_V",
    ),
    // Ahead of Terminal, whose command this one's holds.
    Action::command(
        "Apps",
        "Drop-down terminal",
        Runs("autark-terminal --drop-down"),
        "autark_dropdown",
        "autark-launch --app autark-terminal -- autark-terminal --drop-down",
        "<super> KEY_GRAVE",
    ),
    Action::command(
        "Apps",
        "Terminal",
        Runs("autark-terminal"),
        "terminal",
        "autark-launch --app autark-terminal -- autark-terminal",
        "<super> KEY_ENTER",
    ),
    Action::command(
        "Apps",
        "Terminal",
        Runs("autark-terminal"),
        "terminal_alt",
        "autark-launch --app autark-terminal -- autark-terminal",
        "<ctrl> <alt> KEY_T",
    ),
    Action::new("Apps", "Terminal", Command("foot")),
    app!("Files", "autark-files", "autark_files", "<super> KEY_E"),
    app!("Notes", "autark-notes", "autark_notes", "<super> KEY_N"),
    app!("Calculator", "autark-calc", "autark_calc", "<super> KEY_C"),
    app!(
        "Settings",
        "autark-settings",
        "autark_settings",
        "<super> KEY_COMMA"
    ),
    app!("Clock", "autark-clock", "autark_clock", "<super> KEY_T"),
    app!(
        "Keyboard shortcuts",
        "autark-keys",
        "autark_keys",
        "<super> KEY_SLASH"
    ),
    Action::command(
        "Apps",
        "Force quit",
        Runs("autark-monitor --force-quit"),
        "autark_force_quit",
        "autark-launch --app autark-monitor -- autark-monitor --force-quit",
        "<ctrl> <alt> KEY_ESC",
    ),
    Action::command(
        "Apps",
        "Activity",
        Runs("autark-monitor"),
        "autark_activity",
        "autark-launch --app autark-monitor -- autark-monitor",
        "<ctrl> <shift> KEY_ESC",
    ),
    island!("Controls", "controls", "C"),
    island!("Volume mixer", "mixer", "V"),
    island!("Now Playing", "music", "M"),
    island!("Clipboard", "clipboard", "B"),
    island!("Recent captures", "captures", "S"),
    island!("Files", "files", "F"),
    island!("System", "system", "I"),
    island!("Tools", "tools", "T"),
    island!("Notifications", "notifications", "N"),
    island!("Timer", "timer", "R"),
    island!("Camera mirror", "camera", "W"),
    island!("Downloads", "downloads", "D"),
    island!("Scratchpad", "scratchpad", "P"),
    island!("AI Agents", "agents", "G"),
    // The Island's own grid of pages: the bus has had `ShowGrid` since the Island, and no key opened it (#80, I34).
    Action::command(
        "Island",
        "All Island pages",
        Runs("Island1.ShowGrid"),
        "autark_island_grid",
        "gdbus call --session --dest org.autark.Island1 --object-path /org/autark/Island --method org.autark.Island1.ShowGrid",
        "<super> <alt> KEY_SPACE",
    ),
    Action::option(
        "Windows",
        "Close window",
        "core",
        "close_top_view",
        "<super> KEY_Q | <alt> KEY_F4",
    ),
    Action::option(
        "Windows",
        "Full screen",
        "wm-actions",
        "toggle_fullscreen",
        "<super> KEY_F",
    ),
    Action::option(
        "Windows",
        "Maximise",
        "wm-actions",
        "toggle_maximize",
        "<super> KEY_M",
    ),
    Action::option(
        "Windows",
        "Minimise",
        "wm-actions",
        "minimize",
        "<super> KEY_H",
    ),
    Action::option(
        "Windows",
        "Keep on top",
        "wm-actions",
        "toggle_always_on_top",
        "<super> KEY_X",
    ),
    Action::new(
        "Windows",
        "Show the desktop",
        Setting("wm-actions", "toggle_showdesktop"),
    ),
    Action::command(
        "Windows",
        "Show the desktop",
        Runs("autark-showdesktop"),
        "autark_showdesktop",
        "autark-showdesktop",
        "<super> KEY_D",
    ),
    Action::command(
        "Windows",
        "Next window of the app",
        Runs("autark-switcher next-window"),
        "autark_switch_window_next",
        "autark-switcher next-window",
        "<alt> KEY_GRAVE",
    ),
    Action::command(
        "Windows",
        "Previous window of the app",
        Runs("autark-switcher prev-window"),
        "autark_switch_window_prev",
        "autark-switcher prev-window",
        "<alt> <shift> KEY_GRAVE",
    ),
    Action::command(
        "Windows",
        "Next app",
        Runs("autark-switcher next"),
        "autark_switch_next",
        "autark-switcher next",
        "<alt> KEY_TAB",
    ),
    Action::command(
        "Windows",
        "Previous app",
        Runs("autark-switcher prev"),
        "autark_switch_prev",
        "autark-switcher prev",
        "<alt> <shift> KEY_TAB",
    ),
    Action::option(
        "Windows",
        "Next window",
        "switcher",
        "next_view",
        "<alt> KEY_ESC",
    ),
    Action::option(
        "Windows",
        "Previous window",
        "switcher",
        "prev_view",
        "<alt> <shift> KEY_ESC",
    ),
    Action::option(
        "Windows",
        "Quick window switch",
        "fast-switcher",
        "activate",
        "none",
    ),
    // Super on its own shows every window, big enough to read (Wayfire's scale).
    Action::option(
        "Windows",
        "Overview of windows",
        "scale",
        "toggle",
        "<super>",
    )
    .styled(Style::KeysOrModifier),
    Action::option(
        "Windows",
        "Overview of every workspace's windows",
        "scale",
        "toggle_all",
        "<super> <shift> KEY_TAB",
    ),
    Action::option(
        "Windows",
        "Tile left",
        "grid",
        "slot_l",
        "<super> KEY_LEFT | <super> KEY_KP4",
    ),
    Action::option(
        "Windows",
        "Tile right",
        "grid",
        "slot_r",
        "<super> KEY_RIGHT | <super> KEY_KP6",
    ),
    Action::option(
        "Windows",
        "Centre the window",
        "grid",
        "slot_c",
        "<super> KEY_UP | <super> KEY_KP5",
    ),
    Action::option(
        "Windows",
        "Restore its size",
        "grid",
        "restore",
        "<super> KEY_DOWN | <super> KEY_KP0",
    ),
    Action::option("Windows", "Tile top", "grid", "slot_t", "<super> KEY_KP8"),
    Action::option(
        "Windows",
        "Tile bottom",
        "grid",
        "slot_b",
        "<super> KEY_KP2",
    ),
    Action::option(
        "Windows",
        "Tile top left",
        "grid",
        "slot_tl",
        "<super> KEY_KP7",
    ),
    Action::option(
        "Windows",
        "Tile top right",
        "grid",
        "slot_tr",
        "<super> KEY_KP9",
    ),
    Action::option(
        "Windows",
        "Tile bottom left",
        "grid",
        "slot_bl",
        "<super> KEY_KP1",
    ),
    Action::option(
        "Windows",
        "Tile bottom right",
        "grid",
        "slot_br",
        "<super> KEY_KP3",
    ),
    Action::option(
        "Windows",
        "Move a window (drag)",
        "move",
        "activate",
        "<super> BTN_LEFT",
    )
    .styled(Style::Mouse),
    Action::option(
        "Windows",
        "Resize a window (drag)",
        "resize",
        "activate",
        "<super> BTN_RIGHT",
    )
    .styled(Style::Mouse),
    Action::option(
        "Windows",
        "Rotate a window (drag)",
        "wrot",
        "activate",
        "<super> <ctrl> BTN_RIGHT",
    )
    .styled(Style::Mouse),
    Action::option(
        "Windows",
        "Zoom the desktop (scroll)",
        "zoom",
        "modifier",
        "<super>",
    )
    .styled(Style::Modifier)
    .local(),
    Action::option(
        "Windows",
        "Fade a window (scroll)",
        "alpha",
        "modifier",
        "<super> <alt>",
    )
    .styled(Style::Modifier)
    .local(),
    Action::option(
        "Workspaces",
        "Overview of workspaces",
        "expo",
        "toggle",
        "<super> KEY_TAB",
    ),
    Action::option(
        "Workspaces",
        "Workspace left",
        "vswitch",
        "binding_left",
        "<ctrl> <super> KEY_LEFT",
    ),
    Action::option(
        "Workspaces",
        "Workspace right",
        "vswitch",
        "binding_right",
        "<ctrl> <super> KEY_RIGHT",
    ),
    Action::option(
        "Workspaces",
        "Workspace up",
        "vswitch",
        "binding_up",
        "<ctrl> <super> KEY_UP",
    ),
    Action::option(
        "Workspaces",
        "Workspace down",
        "vswitch",
        "binding_down",
        "<ctrl> <super> KEY_DOWN",
    ),
    Action::option(
        "Workspaces",
        "Take the window left",
        "vswitch",
        "with_win_left",
        "<ctrl> <super> <shift> KEY_LEFT",
    ),
    Action::option(
        "Workspaces",
        "Take the window right",
        "vswitch",
        "with_win_right",
        "<ctrl> <super> <shift> KEY_RIGHT",
    ),
    Action::option(
        "Workspaces",
        "Take the window up",
        "vswitch",
        "with_win_up",
        "<ctrl> <super> <shift> KEY_UP",
    ),
    Action::option(
        "Workspaces",
        "Take the window down",
        "vswitch",
        "with_win_down",
        "<ctrl> <super> <shift> KEY_DOWN",
    ),
    Action::option(
        "Workspaces",
        "Next display",
        "oswitch",
        "next_output",
        "<super> KEY_O",
    ),
    Action::option(
        "Workspaces",
        "Take the window to the next display",
        "oswitch",
        "next_output_with_win",
        "<super> <shift> KEY_O",
    ),
    Action::option(
        "Workspaces",
        "Show the cube (drag)",
        "cube",
        "activate",
        "<ctrl> <alt> BTN_LEFT",
    )
    .styled(Style::Mouse),
    Action::option(
        "Workspaces",
        "Workspace 1, in the overview",
        "expo",
        "select_workspace_1",
        "KEY_1",
    )
    .local(),
    Action::option(
        "Workspaces",
        "Workspace 2, in the overview",
        "expo",
        "select_workspace_2",
        "KEY_2",
    )
    .local(),
    Action::option(
        "Workspaces",
        "Workspace 3, in the overview",
        "expo",
        "select_workspace_3",
        "KEY_3",
    )
    .local(),
    Action::option(
        "Workspaces",
        "Workspace 4, in the overview",
        "expo",
        "select_workspace_4",
        "KEY_4",
    )
    .local(),
    Action::option(
        "Workspaces",
        "Workspace 5, in the overview",
        "expo",
        "select_workspace_5",
        "KEY_5",
    )
    .local(),
    Action::option(
        "Workspaces",
        "Workspace 6, in the overview",
        "expo",
        "select_workspace_6",
        "KEY_6",
    )
    .local(),
    Action::option(
        "Workspaces",
        "Workspace 7, in the overview",
        "expo",
        "select_workspace_7",
        "KEY_7",
    )
    .local(),
    Action::option(
        "Workspaces",
        "Workspace 8, in the overview",
        "expo",
        "select_workspace_8",
        "KEY_8",
    )
    .local(),
    Action::option(
        "Workspaces",
        "Workspace 9, in the overview",
        "expo",
        "select_workspace_9",
        "KEY_9",
    )
    .local(),
    Action::command(
        "Screen",
        "Screenshot: whole screen",
        Runs("autark-shot screen"),
        "screenshot",
        "autark-shot screen",
        "KEY_SYSRQ",
    ),
    Action::command(
        "Screen",
        "Screenshot: whole screen",
        Runs("autark-shot screen"),
        "autark_shot_screen",
        "autark-shot screen",
        "<super> <shift> KEY_3",
    ),
    Action::command(
        "Screen",
        "Screenshot: an area",
        Runs("autark-shot area"),
        "screenshot_interactive",
        "autark-shot area",
        "<shift> KEY_SYSRQ",
    ),
    Action::command(
        "Screen",
        "Screenshot: an area",
        Runs("autark-shot area"),
        "autark_shot_area",
        "autark-shot area",
        "<super> <shift> KEY_4",
    ),
    Action::command(
        "Screen",
        "Screenshot options",
        Runs("autark-shot options"),
        "autark_shot_options",
        "autark-shot options",
        "<super> <shift> KEY_5",
    ),
    Action::command(
        "Screen",
        "Record an area",
        Runs("autark-shot record area"),
        "autark_record_area",
        "autark-shot record area",
        "<super> <shift> KEY_7",
    ),
    Action::command(
        "Screen",
        "Record the screen",
        Runs("autark-shot record"),
        "autark_record",
        "autark-shot record",
        "<super> <shift> KEY_6",
    ),
    Action::option(
        "Screen",
        "Invert colours",
        "invert",
        "toggle",
        "<super> KEY_I",
    ),
    // A fisheye effect: its plugin isn't installed, so the shipped file's binding does nothing until it is.
    Action::option(
        "Screen",
        "Fisheye",
        "fisheye",
        "toggle",
        "<super> <ctrl> KEY_F",
    ),
    Action::command(
        "Sound and display",
        "Volume up",
        Runs("autark-osd volume up"),
        "volume_up",
        "autark-osd volume up",
        "KEY_VOLUMEUP",
    )
    .repeat(),
    Action::new(
        "Sound and display",
        "Volume up",
        Runs("set-volume -l 1.0 @DEFAULT_AUDIO_SINK@"),
    ),
    Action::command(
        "Sound and display",
        "Volume down",
        Runs("autark-osd volume down"),
        "volume_down",
        "autark-osd volume down",
        "KEY_VOLUMEDOWN",
    )
    .repeat(),
    Action::new(
        "Sound and display",
        "Volume down",
        Runs("set-volume @DEFAULT_AUDIO_SINK@ 5%-"),
    ),
    Action::command(
        "Sound and display",
        "Mute",
        Runs("autark-osd volume mute"),
        "mute",
        "autark-osd volume mute",
        "KEY_MUTE",
    ),
    Action::new(
        "Sound and display",
        "Mute",
        Runs("set-mute @DEFAULT_AUDIO_SINK@"),
    ),
    Action::command(
        "Sound and display",
        "Mute the microphone",
        Runs("autark-osd mic mute"),
        "autark_mic_mute",
        "autark-osd mic mute",
        "KEY_MICMUTE",
    ),
    Action::new(
        "Sound and display",
        "Mute the microphone",
        Runs("set-mute @DEFAULT_AUDIO_SOURCE@"),
    ),
    Action::command(
        "Sound and display",
        "Project to another screen",
        Runs("autark-osd screens"),
        "autark_project",
        "autark-osd screens",
        "<super> KEY_P",
    ),
    Action::command(
        "Sound and display",
        "Touchpad on or off",
        Runs("autark-osd touchpad"),
        "autark_touchpad",
        "autark-osd touchpad",
        "<ctrl> <super> KEY_F24",
    ),
    Action::command(
        "Sound and display",
        "Bluetooth on or off",
        Runs("autark-osd bluetooth"),
        "autark_bluetooth",
        "autark-osd bluetooth",
        "KEY_BLUETOOTH",
    ),
    Action::command(
        "Sound and display",
        "Brighter",
        Runs("autark-osd brightness up"),
        "light_up",
        "autark-osd brightness up",
        "KEY_BRIGHTNESSUP",
    )
    .repeat(),
    Action::new("Sound and display", "Brighter", Runs("light -A")),
    Action::command(
        "Sound and display",
        "Dimmer",
        Runs("autark-osd brightness down"),
        "light_down",
        "autark-osd brightness down",
        "KEY_BRIGHTNESSDOWN",
    )
    .repeat(),
    Action::new("Sound and display", "Dimmer", Runs("light -U")),
    Action::command(
        "System",
        "Lock the screen",
        Runs("autark-lock"),
        "lock",
        "autark-lock",
        "<super> <shift> KEY_ESC",
    ),
    Action::command(
        "System",
        "Lock the screen",
        Runs("autark-lock"),
        "autark_lock_l",
        "autark-lock",
        "<super> KEY_L",
    ),
    Action::command(
        "System",
        "Log out",
        Runs("wlogout"),
        "logout",
        "wlogout",
        "<super> KEY_ESC",
    ),
    Action::command(
        "System",
        "Notification centre",
        Runs("org.autark.Notifications1"),
        "autark_notification_centre",
        "gdbus call --session --dest org.autark.Notifications1 --object-path /org/autark/Notifications --method org.autark.Notifications1.Toggle",
        "<super> <shift> KEY_N",
    ),
];

// ───────────────────────────── reading the file ─────────────────────────────

/// `$WAYFIRE_CONFIG_FILE`, or `~/.config/wayfire.ini`.
pub fn path() -> PathBuf {
    std::env::var_os("WAYFIRE_CONFIG_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config/wayfire.ini")
        })
}

/// One binding as written in the file.
#[derive(Debug, PartialEq, Eq)]
pub struct Binding {
    pub section: String,
    pub key: String,
    /// The keys, as written: `<super> KEY_E | <alt> KEY_F4`.
    pub keys: String,
    /// For a `[command]` binding, what it runs.
    pub command: Option<String>,
}

fn is_binding(value: &str) -> bool {
    value != "none" && (value.contains("KEY_") || value.contains("BTN_") || value.starts_with('<'))
}

/// The part of a line before its first unescaped `#`, which starts a comment (as wf-config reads it).
fn code(line: &str) -> &str {
    let mut escaped = false;
    for (index, c) in line.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '#' => return &line[..index],
            _ => {}
        }
    }
    line
}

/// Every option as (section, key, value), in file order. A value that runs over several lines (a trailing `\`) is
/// one, and comments are cut off.
fn entries(text: &str) -> Vec<(String, String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut section = String::new();
    let mut found = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        index += 1;
        let trimmed = line.trim();
        if let Some(name) = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            section = name.trim().to_owned();
            continue;
        }
        if trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let Some((key, first)) = code(line).split_once('=') else {
            continue;
        };
        let mut value = first.to_owned();
        let mut last = code(line);
        while last.trim_end().ends_with('\\') && index < lines.len() {
            last = code(lines[index]);
            value.push(' ');
            value.push_str(last);
            index += 1;
        }
        let words: Vec<&str> = value
            .split_whitespace()
            .filter(|word| *word != "\\")
            .map(|word| word.trim_end_matches('\\'))
            .filter(|word| !word.is_empty())
            .collect();
        found.push((section.clone(), key.trim().to_owned(), words.join(" ")));
    }
    found
}

/// The binding options a `[command]` section's key can be: `binding_x`, `repeatable_binding_x`, `always_binding_x`.
fn binding_name(key: &str) -> Option<&str> {
    ["binding_", "repeatable_binding_", "always_binding_"]
        .iter()
        .find_map(|prefix| key.strip_prefix(prefix))
}

/// An option that might be a shortcut, with the command it runs if it's a `[command]` binding.
struct Opt {
    section: String,
    key: String,
    value: String,
    command: Option<String>,
}

impl Opt {
    fn option(&self) -> String {
        format!("{}/{}", self.section, self.key)
    }
}

/// The options that can hold a shortcut: `[command]` bindings (with their command, and none that have none) and every
/// other option.
fn options(text: &str) -> Vec<Opt> {
    let all = entries(text);
    let mut found = Vec::new();
    for (section, key, value) in &all {
        if section == "command" {
            let Some(name) = binding_name(key) else {
                continue;
            };
            let command = all
                .iter()
                .find(|(other, other_key, _)| {
                    other == "command" && other_key.strip_prefix("command_") == Some(name)
                })
                .map(|(.., command)| command.clone());
            if command.is_some() {
                found.push(Opt {
                    section: section.clone(),
                    key: key.clone(),
                    value: value.clone(),
                    command,
                });
            }
        } else {
            found.push(Opt {
                section: section.clone(),
                key: key.clone(),
                value: value.clone(),
                command: None,
            });
        }
    }
    found
}

/// The plugins `text` has Wayfire load (`[core] plugins`), or `None` when it doesn't say.
pub fn plugins(text: &str) -> Option<Vec<String>> {
    entries(text)
        .into_iter()
        .find(|(section, key, _)| section == "core" && key == "plugins")
        .map(|(.., value)| value.split_whitespace().map(str::to_owned).collect())
}

/// Every binding in `text`: the `[command]` ones paired with their commands, and any other option whose value is keys.
pub fn parse(text: &str) -> Vec<Binding> {
    options(text)
        .into_iter()
        .filter(|opt| is_binding(&opt.value))
        .map(|opt| Binding {
            section: opt.section,
            key: opt.key,
            keys: opt.value,
            command: opt.command,
        })
        .collect()
}

/// A binding's alternatives, each as its keys: `a | b` is two, and `none` is no keys at all.
pub fn alternatives(keys: &str) -> Vec<String> {
    keys.split('|')
        .map(|combo| combo.trim().to_owned())
        .filter(|combo| !combo.is_empty() && combo != "none")
        .collect()
}

/// A binding's keys in one canonical form, so two spellings of the same keys compare equal: modifiers under one name
/// each (`<win>` and `<logo>` are `<super>`, `<control>` is `<ctrl>`), keys in capitals, and the order ignored
/// (`<shift> <super> KEY_3` is `<super> <shift> KEY_3`). Settings' `wayfire::canonical_binding` does the same.
pub fn canonical(binding: &str) -> String {
    let mut parts: Vec<String> = binding
        .split_whitespace()
        .map(
            |part| match part.strip_prefix('<').and_then(|p| p.strip_suffix('>')) {
                Some(modifier) => match modifier.to_lowercase().as_str() {
                    "win" | "logo" | "super" => "<super>".to_owned(),
                    "control" | "ctrl" => "<ctrl>".to_owned(),
                    other => format!("<{other}>"),
                },
                None => part.to_uppercase(),
            },
        )
        .collect();
    parts.sort();
    parts.join(" ")
}

// ───────────────────────────── the list ─────────────────────────────

/// One set of keys of a shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    /// As written: `<super> <shift> KEY_3`.
    pub combo: String,
    /// What else has these keys, by name ("Files"). Empty when nothing does.
    pub clashes: Vec<String>,
}

/// One option of `wayfire.ini` that holds a shortcut's keys: its own, or one the file doesn't have yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Way {
    /// `section/key`, as Settings writes it.
    pub option: String,
    /// Whether the file has it. When not, `edit` also writes the command.
    pub in_file: bool,
    pub slots: Vec<Slot>,
    pub style: Style,
    /// For a `[command]` binding, what it runs.
    pub command: Option<String>,
    /// What the shipped file sets it to.
    pub default: Option<String>,
    /// Why it does nothing, when it can't: a program that isn't installed, a plugin that isn't on.
    pub missing: Option<String>,
    /// `command/command_<name>` and the command, to write with the keys of a way the file doesn't have.
    make: Option<(String, String)>,
}

impl Way {
    fn current(&self) -> Vec<String> {
        self.slots.iter().map(|slot| slot.combo.clone()).collect()
    }

    /// The writes that put `combo` in place of slot `index`, take slot `index` out (`combo` is `None`), or add `combo`
    /// as another way to do it (`index` is `None`). Each is (`section/key`, value); none left is `none`.
    pub fn edit(&self, index: Option<usize>, combo: Option<&str>) -> Vec<(String, String)> {
        let mut keys = self.current();
        match (index, combo) {
            (Some(at), Some(combo)) if at < keys.len() => keys[at] = combo.to_owned(),
            (Some(at), None) if at < keys.len() => {
                keys.remove(at);
            }
            // Keys it already has aren't added twice, however their modifiers are ordered.
            (_, Some(combo)) if !keys.iter().any(|have| canonical(have) == canonical(combo)) => {
                keys.push(combo.to_owned());
            }
            _ => {}
        }
        // A change to keys another set already has leaves one of them, not both.
        let mut seen: Vec<String> = Vec::new();
        keys.retain(|combo| {
            let key = canonical(combo);
            let new = !seen.contains(&key);
            seen.push(key);
            new
        });
        self.write(&keys)
    }

    fn write(&self, keys: &[String]) -> Vec<(String, String)> {
        let value = if keys.is_empty() {
            "none".to_owned()
        } else {
            keys.join(" | ")
        };
        let mut writes = vec![(self.option.clone(), value)];
        if let (false, Some((key, command))) = (self.in_file, &self.make) {
            writes.push((key.clone(), command.clone()));
        }
        writes
    }

    /// Whether the keys are what the shipped file has (no keys, for a way it doesn't have).
    pub fn at_default(&self) -> bool {
        let Some(default) = &self.default else {
            return self.slots.is_empty();
        };
        let mut want: Vec<String> = alternatives(default).iter().map(|c| canonical(c)).collect();
        let mut have: Vec<String> = self.slots.iter().map(|s| canonical(&s.combo)).collect();
        want.sort();
        have.sort();
        want == have
    }

    /// The writes that bring the shipped keys back, or turn off keys the shipped file doesn't have. Nothing when it's
    /// already so.
    pub fn reset(&self) -> Vec<(String, String)> {
        if self.at_default() {
            return Vec::new();
        }
        match &self.default {
            Some(default) => self.write(&alternatives(default)),
            None => self.write(&[]),
        }
    }
}

/// One thing a shortcut does, with every way to do it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub group: String,
    pub label: String,
    pub ways: Vec<Way>,
}

impl Row {
    /// Every set of keys, as (way, slot).
    pub fn slots(&self) -> impl Iterator<Item = (usize, usize, &Slot)> {
        self.ways.iter().enumerate().flat_map(|(way, w)| {
            w.slots
                .iter()
                .enumerate()
                .map(move |(slot, s)| (way, slot, s))
        })
    }

    /// Whether any keys are set.
    pub fn is_set(&self) -> bool {
        self.ways.iter().any(|way| !way.slots.is_empty())
    }

    /// The way a new set of keys goes into: the first the file has, or else the first it could have.
    pub fn add_to(&self) -> Option<usize> {
        self.ways
            .iter()
            .position(|way| way.in_file && !way.slots.is_empty())
            .or_else(|| self.ways.iter().position(|way| way.in_file))
            .or(if self.ways.is_empty() { None } else { Some(0) })
    }

    /// Whether the shipped file has something to bring back for this.
    pub fn resettable(&self) -> bool {
        self.ways.iter().any(|way| way.default.is_some())
    }

    pub fn at_default(&self) -> bool {
        self.ways.iter().all(Way::at_default)
    }

    /// The writes that bring the shipped keys back for every way.
    pub fn reset(&self) -> Vec<(String, String)> {
        self.ways.iter().flat_map(Way::reset).collect()
    }

    /// Something else has some of its keys.
    pub fn clashes(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for (.., slot) in self.slots() {
            for name in &slot.clashes {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        names
    }

    /// Why it does nothing, if it can't.
    pub fn missing(&self) -> Option<&str> {
        self.ways.iter().find_map(|way| way.missing.as_deref())
    }

    /// What is wrong with it, a line each: the keys something else has too, and why it can't run.
    pub fn marks(&self) -> Vec<String> {
        let mut marks = Vec::new();
        for (.., slot) in self.slots() {
            if !slot.clashes.is_empty() {
                marks.push(format!(
                    "{} is also {}",
                    caps(&slot.combo).join("+"),
                    slot.clashes.join(" and ")
                ));
            }
        }
        if let Some(why) = self.missing() {
            marks.push(format!("Does nothing: {why}"));
        }
        marks
    }

    /// What it's called when another row has its keys: the Island's pages share names with apps.
    pub fn name(&self) -> String {
        if self.group == "Island" {
            format!("{} (Island)", self.label)
        } else {
            self.label.clone()
        }
    }

    /// Whether `query` (words, in any order; `Super+E` is `super e`) fits its name, group or keys.
    pub fn matches(&self, query: &str) -> bool {
        let words: Vec<String> = query
            .split(|c: char| c.is_whitespace() || c == '+')
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect();
        if words.is_empty() {
            return true;
        }
        let mut hay = format!("{} {}", self.label, self.group).to_lowercase();
        for (.., slot) in self.slots() {
            hay.push(' ');
            hay.push_str(&caps(&slot.combo).join(" ").to_lowercase());
        }
        words.iter().all(|word| hay.contains(word.as_str()))
    }
}

/// What a way is called in the file, in a few words, when nothing else names it.
fn plain_name(opt: &Opt) -> String {
    match &opt.command {
        Some(command) => command
            .split_whitespace()
            .take(3)
            .collect::<Vec<_>>()
            .join(" "),
        None => {
            let name = format!("{} {}", opt.section, opt.key.replace('_', " "));
            let mut letters = name.chars();
            letters
                .next()
                .map(|first| format!("Wayfire: {}{}", first.to_lowercase(), letters.as_str()))
                .unwrap_or_default()
        }
    }
}

fn fits(is: &Is, opt: &Opt) -> bool {
    match (is, &opt.command) {
        (Command(exact), Some(command)) => command == exact,
        (Runs(part), Some(command)) => command.contains(part),
        (Setting(section, key), None) => opt.section == *section && opt.key == *key,
        _ => false,
    }
}

/// The program a `[command]` command starts: `autark-launch --app x -- prog` is `prog`. Nothing for a shell snippet.
pub fn program_of(command: &str) -> Option<String> {
    let mut words: Vec<&str> = command.split_whitespace().collect();
    let base = |word: &str| word.rsplit('/').next().unwrap_or(word).to_owned();
    if words
        .first()
        .is_some_and(|word| base(word) == "autark-launch")
    {
        let dashes = words.iter().position(|word| *word == "--")?;
        words.drain(..=dashes);
    }
    let program = *words.first()?;
    if matches!(base(program).as_str(), "sh" | "bash" | "env") {
        return None;
    }
    Some(program.to_owned())
}

/// Whether `program` (a path, or a name on `$PATH`) is there to run.
pub fn installed(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let runs = |path: &std::path::Path| {
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return runs(std::path::Path::new(program));
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| runs(&dir.join(program))))
}

/// The plugin a section belongs to, when it's one: the options of `[command]` belong to the `command` plugin.
fn plugin_of(section: &str) -> Option<&str> {
    match section {
        "core" | "input" | "autostart" | "window-rules" => None,
        other if other.contains(':') => None,
        other => Some(other),
    }
}

/// Every shortcut in `text`, listed and marked, with what's installed asked of the system.
pub fn rows(text: &str) -> Vec<Row> {
    rows_with(text, &installed)
}

/// `rows`, with `installed` saying whether a program is there.
pub fn rows_with(text: &str, installed: &dyn Fn(&str) -> bool) -> Vec<Row> {
    let opts = options(text);
    let plugins = plugins(text);

    // Which action each option is for. First by its own name (the shipped names), so two ways to one thing keep their
    // own keys, then by what it is.
    let mut owner: Vec<Option<usize>> = vec![None; opts.len()];
    let mut primary: Vec<Option<usize>> = vec![None; KNOWN.len()];
    for (index, action) in KNOWN.iter().enumerate() {
        let found = opts.iter().enumerate().position(|(at, opt)| {
            let named = match (&action.make, &action.is) {
                (Some(make), _) => {
                    binding_name(&opt.key) == Some(make.name) && opt.section == "command"
                }
                (None, Setting(section, key)) => opt.section == *section && opt.key == *key,
                _ => false,
            };
            owner[at].is_none() && named && fits(&action.is, opt)
        });
        if let Some(at) = found {
            owner[at] = Some(index);
            primary[index] = Some(at);
        }
    }
    let mut extras: Vec<(usize, usize)> = Vec::new();
    for (index, action) in KNOWN.iter().enumerate() {
        for (at, opt) in opts.iter().enumerate() {
            if owner[at].is_none() && fits(&action.is, opt) {
                owner[at] = Some(index);
                if primary[index].is_none() {
                    primary[index] = Some(at);
                } else {
                    extras.push((index, at));
                }
            }
        }
    }

    let way_of = |opt: &Opt, style: Style, default: Option<&str>| {
        let slots: Vec<Slot> = alternatives(&opt.value)
            .into_iter()
            .map(|combo| Slot {
                combo,
                clashes: Vec::new(),
            })
            .collect();
        let bare = !slots.is_empty()
            && slots
                .iter()
                .all(|slot| !slot.combo.contains("KEY_") && !slot.combo.contains("BTN_"));
        let style = if style == Style::Keys && bare {
            Style::KeysOrModifier
        } else {
            style
        };
        let mut missing = None;
        if !slots.is_empty() {
            if let Some(program) = opt.command.as_deref().and_then(program_of)
                && !installed(&program)
            {
                missing = Some(format!(
                    "{} isn't installed",
                    program.rsplit('/').next().unwrap_or(&program)
                ));
            } else if let (Some(plugins), Some(plugin)) = (&plugins, plugin_of(&opt.section))
                && !plugins.iter().any(|name| name == plugin)
            {
                missing = Some(format!("Wayfire's {plugin} plugin isn't on"));
            }
        }
        Way {
            option: opt.option(),
            in_file: true,
            slots,
            style,
            command: opt.command.clone(),
            default: default.map(str::to_owned),
            missing,
            make: None,
        }
    };

    let mut rows: Vec<Row> = Vec::new();
    fn row_for(rows: &mut Vec<Row>, group: &str, label: &str) -> usize {
        match rows
            .iter()
            .position(|row| row.group == group && row.label == label)
        {
            Some(at) => at,
            None => {
                rows.push(Row {
                    group: group.to_owned(),
                    label: label.to_owned(),
                    ways: Vec::new(),
                });
                rows.len() - 1
            }
        }
    }
    let mut used = command_names(text);
    for (index, action) in KNOWN.iter().enumerate() {
        match primary[index] {
            Some(at) => {
                let way = way_of(&opts[at], action.style, action.default);
                let row = row_for(&mut rows, action.group, action.label);
                rows[row].ways.push(way);
            }
            None if action.default.is_some() => {
                let (option, command, make) = match (&action.make, &action.is) {
                    (Some(make), _) => {
                        let prefix = if make.repeat {
                            "repeatable_binding_"
                        } else {
                            "binding_"
                        };
                        // The shipped name may be the file's already, for another command: never write over that.
                        let name = free_name(make.name, &mut used);
                        (
                            format!("command/{prefix}{name}"),
                            Some(make.command.to_owned()),
                            Some((format!("command/command_{name}"), make.command.to_owned())),
                        )
                    }
                    (None, Setting(section, key)) => (format!("{section}/{key}"), None, None),
                    _ => continue,
                };
                let row = row_for(&mut rows, action.group, action.label);
                rows[row].ways.push(Way {
                    option,
                    in_file: false,
                    slots: Vec::new(),
                    style: action.style,
                    command,
                    default: action.default.map(str::to_owned),
                    missing: None,
                    make,
                });
            }
            None => {}
        }
    }
    for (index, at) in extras {
        let action = &KNOWN[index];
        let way = way_of(&opts[at], action.style, None);
        let row = row_for(&mut rows, action.group, action.label);
        rows[row].ways.push(way);
    }
    // Whatever else is bound, by what it runs.
    for (at, opt) in opts.iter().enumerate() {
        // A `[command]` binding turned off stays: it is listed to be set again.
        if owner[at].is_some() || !(is_binding(&opt.value) || opt.command.is_some()) {
            continue;
        }
        if opt.command.is_none()
            && matches!(
                opt.section.as_str(),
                "core" | "input" | "autostart" | "window-rules"
            )
        {
            continue;
        }
        let style = alternatives(&opt.value)
            .first()
            .map_or(Style::Keys, |combo| Style::infer(combo));
        let way = way_of(opt, style, None);
        rows.push(Row {
            group: "Other".to_owned(),
            label: plain_name(opt),
            ways: vec![way],
        });
    }

    // The table's order, not the file's; "Other" in the file's.
    let order = |row: &Row| -> (usize, usize) {
        let group = GROUPS
            .iter()
            .position(|name| *name == row.group)
            .unwrap_or(GROUPS.len());
        let within = KNOWN
            .iter()
            .position(|action| action.group == row.group && action.label == row.label)
            .unwrap_or(usize::MAX);
        (group, within)
    };
    rows.sort_by_key(order);

    // Two rows on the same keys. What is used only inside another (the overview's numbers, a scroll modifier) isn't.
    let mut by_keys: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, row) in rows.iter().enumerate() {
        for way in &row.ways {
            if way.style == Style::Modifier || is_local(row, way) {
                continue;
            }
            for slot in &way.slots {
                let users = by_keys.entry(canonical(&slot.combo)).or_default();
                if !users.contains(&at) {
                    users.push(at);
                }
            }
        }
    }
    let names: Vec<String> = rows.iter().map(Row::name).collect();
    for (at, row) in rows.iter_mut().enumerate() {
        for way in &mut row.ways {
            let local = way.style == Style::Modifier;
            for slot in &mut way.slots {
                if local {
                    continue;
                }
                if let Some(users) = by_keys.get(&canonical(&slot.combo)) {
                    slot.clashes = users
                        .iter()
                        .filter(|other| **other != at)
                        .map(|other| names[*other].clone())
                        .collect();
                }
            }
        }
    }
    rows.retain(|row| !row.ways.is_empty());
    rows
}

/// Whether a way is one that only counts inside another action (see `Action::local`).
fn is_local(row: &Row, way: &Way) -> bool {
    KNOWN.iter().any(|action| {
        action.local
            && action.group == row.group
            && action.label == row.label
            && match action.is {
                Setting(section, key) => way.option == format!("{section}/{key}"),
                _ => false,
            }
    })
}

/// `rows` by group, in the order the groups are listed (empty ones left out).
pub fn grouped(rows: Vec<Row>) -> Vec<(String, Vec<Row>)> {
    let mut groups: Vec<(String, Vec<Row>)> = Vec::new();
    for row in rows {
        match groups.iter_mut().find(|(name, _)| *name == row.group) {
            Some((_, list)) => list.push(row),
            None => groups.push((row.group.clone(), vec![row])),
        }
    }
    groups
}

/// The names the file's `[command]` section has used, after `binding_` (or its variants) and `command_`.
fn command_names(text: &str) -> Vec<String> {
    entries(text)
        .into_iter()
        .filter(|(section, ..)| section == "command")
        .filter_map(|(_, key, _)| {
            binding_name(&key)
                .or_else(|| key.strip_prefix("command_"))
                .map(str::to_owned)
        })
        .collect()
}

/// `name`, or the first `name_2`, `name_3`… that isn't in `used`; it goes into `used`.
fn free_name(name: &str, used: &mut Vec<String>) -> String {
    let free = std::iter::once(name.to_owned())
        .chain((2..).map(|n| format!("{name}_{n}")))
        .find(|candidate| !used.contains(candidate))
        .unwrap_or_default();
    used.push(free.clone());
    free
}

/// The writes that make a shortcut of your own: `combo` runs `command`, in the first `custom_N` the file hasn't used.
/// A command `wayfire.ini` can't hold as written is refused, with what to say: `#` starts a comment there and a
/// trailing `\` carries the value on to the next line, so either would change what runs.
pub fn new_custom(text: &str, command: &str, combo: &str) -> Result<Vec<(String, String)>, String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("Say what to run.".to_owned());
    }
    if command.contains('#') || command.contains('\\') {
        return Err(
            "A command can't have # or \\ in it here: wayfire.ini would read them as a comment or a line that goes on. Put it in a script and run that."
                .to_owned(),
        );
    }
    if command.chars().any(char::is_control) {
        return Err("A command is one line.".to_owned());
    }
    let used = command_names(text);
    let name = (1..)
        .map(|n| format!("custom_{n}"))
        .find(|candidate| !used.contains(candidate))
        .unwrap_or_default();
    Ok(vec![
        (format!("command/binding_{name}"), combo.to_owned()),
        (format!("command/command_{name}"), command.to_owned()),
    ])
}

// ───────────────────────────── keycaps ─────────────────────────────

/// `<super> <shift> KEY_3` as `["Super", "Shift", "3"]`.
pub fn caps(combo: &str) -> Vec<String> {
    combo
        .split_whitespace()
        .map(|part| match part {
            "<super>" | "<win>" | "<logo>" => "Super".to_owned(),
            "<ctrl>" | "<control>" => "Ctrl".to_owned(),
            "<alt>" => "Alt".to_owned(),
            "<shift>" => "Shift".to_owned(),
            other => other
                .strip_prefix("KEY_")
                .or_else(|| other.strip_prefix("BTN_"))
                .map_or_else(
                    || other.to_owned(),
                    |name| key_name(name, other.starts_with("BTN_")),
                ),
        })
        .collect()
}

fn key_name(name: &str, button: bool) -> String {
    if button {
        return format!("Mouse {}", name.to_lowercase());
    }
    match name {
        "SPACE" => "Space",
        "ENTER" => "Enter",
        "ESC" => "Esc",
        "TAB" => "Tab",
        "LEFT" => "←",
        "RIGHT" => "→",
        "UP" => "↑",
        "DOWN" => "↓",
        "COMMA" => ",",
        "DOT" => ".",
        "SLASH" => "/",
        "MINUS" => "-",
        "EQUAL" => "=",
        "SEMICOLON" => ";",
        "APOSTROPHE" => "'",
        "GRAVE" => "`",
        "BACKSLASH" => "\\",
        "LEFTBRACE" => "[",
        "RIGHTBRACE" => "]",
        "SYSRQ" => "Print",
        "MUTE" => "Mute key",
        "MICMUTE" => "Mic mute key",
        "VOLUMEUP" => "Volume up key",
        "VOLUMEDOWN" => "Volume down key",
        "BRIGHTNESSUP" => "Brightness up key",
        "BRIGHTNESSDOWN" => "Brightness down key",
        "BLUETOOTH" => "Bluetooth key",
        "BACKSPACE" => "Backspace",
        "DELETE" => "Delete",
        "PAGEUP" => "Page up",
        "PAGEDOWN" => "Page down",
        other if other.starts_with("KP") && other.len() > 2 => {
            return format!("Num {}", other[2..].to_lowercase());
        }
        other if other.len() > 1 && !other.starts_with('F') => {
            let mut chars = other.chars();
            return chars
                .next()
                .map(|first| first.to_string() + &chars.as_str().to_lowercase())
                .unwrap_or_default();
        }
        other => return other.to_owned(),
    }
    .to_owned()
}

// ───────────────────────────── tests ─────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const INI: &str = "\
[core]
close_top_view = <super> KEY_Q | <alt> KEY_F4
plugins = expo \\
  grid \\
  command

[command]
binding_launcher = <super> KEY_SPACE
command_launcher = autark-launcher
binding_autark_super = <super>
command_autark_super = autark-launcher
repeatable_binding_volume_up = KEY_VOLUMEUP
command_volume_up = wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+
binding_mine = <ctrl> KEY_9
command_mine = my-script --now please
binding_unset = none
command_unset = ignored

[wayfire-shell]
toggle_menu = none

[expo]
toggle = <super> KEY_TAB
select_workspace_1 = KEY_1

[grid]
slot_l = <super> KEY_LEFT | <super> KEY_KP4
slot_r = <super> KEY_RIGHT # to the right
";

    fn row<'a>(rows: &'a [Row], group: &str, label: &str) -> &'a Row {
        rows.iter()
            .find(|row| row.group == group && row.label == label)
            .unwrap_or_else(|| panic!("no {group} / {label} in {rows:#?}"))
    }

    fn everything_installed(_: &str) -> bool {
        true
    }

    fn combos(row: &Row) -> Vec<&str> {
        row.slots().map(|(.., slot)| slot.combo.as_str()).collect()
    }

    #[test]
    fn bindings_pair_with_their_commands_and_skip_what_is_off() {
        let bindings = parse(INI);
        assert!(bindings.iter().any(
            |b| b.key == "binding_launcher" && b.command.as_deref() == Some("autark-launcher")
        ));
        assert!(
            bindings
                .iter()
                .any(|b| b.section == "expo" && b.keys == "<super> KEY_TAB" && b.command.is_none())
        );
        assert!(
            !bindings
                .iter()
                .any(|b| b.key == "toggle_menu" || b.key == "binding_unset" || b.key == "plugins")
        );
    }

    #[test]
    fn two_ways_to_one_thing_make_one_row() {
        let rows = rows_with(INI, &everything_installed);
        let launcher = row(&rows, "Apps", "Launcher");
        assert_eq!(combos(launcher), ["<super> KEY_SPACE", "<super>"]);
        let close = row(&rows, "Windows", "Close window");
        assert_eq!(combos(close), ["<super> KEY_Q", "<alt> KEY_F4"]);
        let mine = row(&rows, "Other", "my-script --now please");
        assert_eq!(combos(mine), ["<ctrl> KEY_9"]);
        assert!(rows.iter().any(|row| row.group == "Sound and display"));
    }

    #[test]
    fn a_continued_value_and_a_comment_after_one_are_read_whole() {
        let rows = rows_with(INI, &everything_installed);
        assert_eq!(
            combos(row(&rows, "Windows", "Tile right")),
            ["<super> KEY_RIGHT"]
        );
        let ini = "[core]\nclose_top_view = <super> KEY_Q \\\n  | <alt> KEY_F4\n";
        let rows = rows_with(ini, &everything_installed);
        assert_eq!(
            combos(row(&rows, "Windows", "Close window")),
            ["<super> KEY_Q", "<alt> KEY_F4"]
        );
    }

    #[test]
    fn super_on_its_own_is_the_overview_and_grid_slots_are_listed() {
        let ini = "[scale]\ntoggle = <super>\ntoggle_all = <super> <shift> KEY_TAB\n\
                   [grid]\nslot_tl = <super> KEY_KP7\nslot_b = <super> KEY_KP2\n";
        let rows = rows_with(ini, &everything_installed);
        let overview = row(&rows, "Windows", "Overview of windows");
        assert_eq!(combos(overview), ["<super>"]);
        assert_eq!(caps("<super>"), ["Super"]);
        assert_eq!(overview.ways[0].style, Style::KeysOrModifier);
        assert_eq!(
            combos(row(&rows, "Windows", "Tile top left")),
            ["<super> KEY_KP7"]
        );
        assert_eq!(
            combos(row(&rows, "Windows", "Tile bottom")),
            ["<super> KEY_KP2"]
        );
        assert!(rows.iter().all(|row| row.group != "Other"), "{rows:#?}");
    }

    #[test]
    fn what_the_file_lacks_is_listed_unset_with_what_it_would_get() {
        let rows = rows_with("[command]\n", &everything_installed);
        let files = row(&rows, "Apps", "Files");
        assert!(!files.is_set());
        let way = &files.ways[0];
        assert!(!way.in_file);
        assert_eq!(way.default.as_deref(), Some("<super> KEY_E"));
        // Setting it makes the binding and its command.
        assert_eq!(
            way.edit(None, Some("<super> KEY_E")),
            [
                (
                    "command/binding_autark_files".to_owned(),
                    "<super> KEY_E".to_owned()
                ),
                (
                    "command/command_autark_files".to_owned(),
                    "autark-launch --app autark-files -- autark-files".to_owned()
                ),
            ]
        );
        // A held key is a repeatable binding.
        let volume = &row(&rows, "Sound and display", "Volume up").ways[0];
        assert_eq!(volume.option, "command/repeatable_binding_volume_up");
        // The Island's grid has a way to open it.
        let grid = &row(&rows, "Island", "All Island pages").ways[0];
        assert!(
            grid.command
                .as_deref()
                .unwrap()
                .ends_with("org.autark.Island1.ShowGrid")
        );
        assert_eq!(grid.default.as_deref(), Some("<super> <alt> KEY_SPACE"));
    }

    #[test]
    fn a_change_keeps_the_other_ways_and_none_left_is_none() {
        let rows = rows_with(INI, &everything_installed);
        let way = &row(&rows, "Windows", "Close window").ways[0];
        assert_eq!(
            way.edit(Some(1), Some("<alt> KEY_F5")),
            [(
                "core/close_top_view".to_owned(),
                "<super> KEY_Q | <alt> KEY_F5".to_owned()
            )]
        );
        assert_eq!(
            way.edit(Some(0), None),
            [("core/close_top_view".to_owned(), "<alt> KEY_F4".to_owned())]
        );
        assert_eq!(
            way.edit(None, Some("<ctrl> KEY_W")),
            [(
                "core/close_top_view".to_owned(),
                "<super> KEY_Q | <alt> KEY_F4 | <ctrl> KEY_W".to_owned()
            )]
        );
        let one = &row(&rows, "Windows", "Tile right").ways[0];
        assert_eq!(
            one.edit(Some(0), None),
            [("grid/slot_r".to_owned(), "none".to_owned())]
        );
        // An option that is `none` still has its place.
        let off = rows_with("[grid]\nslot_r = none\n", &everything_installed);
        let way = &row(&off, "Windows", "Tile right").ways[0];
        assert!(way.in_file && way.slots.is_empty());
        assert_eq!(
            way.edit(None, Some("<super> KEY_RIGHT")),
            [("grid/slot_r".to_owned(), "<super> KEY_RIGHT".to_owned())]
        );
    }

    #[test]
    fn reset_brings_the_shipped_keys_back_and_turns_off_what_it_never_had() {
        let rows = rows_with(INI, &everything_installed);
        let close = row(&rows, "Windows", "Close window");
        assert!(close.at_default());
        assert!(close.reset().is_empty());
        let ini = "[core]\nclose_top_view = <ctrl> KEY_W\n[command]\nbinding_launcher = <super> KEY_SPACE\n\
                   command_launcher = autark-launcher\nbinding_old = <super>\ncommand_old = autark-launcher\n";
        let rows = rows_with(ini, &everything_installed);
        let close = row(&rows, "Windows", "Close window");
        assert!(!close.at_default() && close.resettable());
        assert_eq!(
            close.reset(),
            [(
                "core/close_top_view".to_owned(),
                "<super> KEY_Q | <alt> KEY_F4".to_owned()
            )]
        );
        // The shipped file never had Super for the launcher: it goes off, the other stays.
        let launcher = row(&rows, "Apps", "Launcher");
        assert!(!launcher.at_default());
        assert_eq!(
            launcher.reset(),
            [("command/binding_old".to_owned(), "none".to_owned())]
        );
        // Another way of spelling the same keys is the same keys.
        let spelled = "[core]\nclose_top_view = <alt> KEY_F4 | KEY_Q <win>\n";
        let rows = rows_with(spelled, &everything_installed);
        assert!(row(&rows, "Windows", "Close window").at_default());
        // Your own commands have nothing to go back to.
        let rows = rows_with(INI, &everything_installed);
        assert!(!row(&rows, "Other", "my-script --now please").resettable());
    }

    #[test]
    fn the_same_keys_on_two_things_are_marked_on_both() {
        let ini = "[command]\nbinding_a = <super> KEY_E\ncommand_a = autark-launch --app autark-files -- autark-files\n\
                   binding_b = <super> KEY_E\ncommand_b = autark-launcher --apps\n\
                   binding_c = <super> <shift> KEY_3\ncommand_c = autark-shot screen\n\
                   binding_d = <shift> <super> KEY_3\ncommand_d = autark-shot screen\n\
                   [scale]\ntoggle = <super>\n[zoom]\nmodifier = <super>\n";
        let rows = rows_with(ini, &everything_installed);
        let files = row(&rows, "Apps", "Files");
        assert_eq!(files.clashes(), ["All apps"]);
        assert_eq!(row(&rows, "Apps", "All apps").clashes(), ["Files"]);
        // The same keys for two ways to one thing, in another order, are one thing.
        assert!(
            row(&rows, "Screen", "Screenshot: whole screen")
                .clashes()
                .is_empty()
        );
        // A scroll modifier is Super too, and no clash.
        assert!(
            row(&rows, "Windows", "Overview of windows")
                .clashes()
                .is_empty()
        );
        // Super on its own for the launcher is.
        let old = "[command]\nbinding_x = <super>\ncommand_x = autark-launcher\n[scale]\ntoggle = <super>\n";
        let rows = rows_with(old, &everything_installed);
        assert_eq!(
            row(&rows, "Windows", "Overview of windows").clashes(),
            ["Launcher"]
        );
        // The Island's pages are told from the apps of the same name.
        let two = "[command]\nbinding_a = <super> KEY_E\ncommand_a = autark-launch --app autark-files -- autark-files\n\
                   binding_autark_island_files = <super> KEY_E\n\
                   command_autark_island_files = gdbus call --session --dest org.autark.Island1 --object-path /org/autark/Island --method org.autark.Island1.Open 'files'\n";
        let rows = rows_with(two, &everything_installed);
        assert_eq!(row(&rows, "Apps", "Files").clashes(), ["Files (Island)"]);
    }

    #[test]
    fn a_clash_and_a_missing_program_are_said_in_words() {
        let rows = rows_with(
            "[command]\nbinding_a = <super> KEY_E\ncommand_a = autark-launch --app autark-files -- autark-files\n\
             binding_b = <super> KEY_E\ncommand_b = autark-launcher --apps\n",
            &|program| program != "autark-files",
        );
        assert_eq!(
            row(&rows, "Apps", "Files").marks(),
            [
                "Super+E is also All apps",
                "Does nothing: autark-files isn't installed"
            ]
        );
        assert_eq!(
            row(&rows, "Apps", "All apps").marks(),
            ["Super+E is also Files"]
        );
    }

    #[test]
    fn the_same_keys_added_again_are_not_a_second_way() {
        let rows = rows_with(INI, &everything_installed);
        let way = &row(&rows, "Windows", "Close window").ways[0];
        assert_eq!(
            way.edit(None, Some("KEY_F4 <alt>"))[0].1,
            "<super> KEY_Q | <alt> KEY_F4"
        );
    }

    #[test]
    fn a_program_or_plugin_that_is_not_there_is_marked() {
        let ini = "[core]\nplugins = expo command\n[command]\nbinding_a = <super> KEY_E\n\
                   command_a = autark-launch --app autark-files -- /opt/gone/autark-files\n\
                   binding_b = <super> KEY_C\ncommand_b = sh -c 'whatever'\n\
                   [expo]\ntoggle = <super> KEY_TAB\n[fisheye]\ntoggle = <super> <ctrl> KEY_F\n";
        let rows = rows_with(ini, &|program| program != "/opt/gone/autark-files");
        assert_eq!(
            row(&rows, "Apps", "Files").missing(),
            Some("autark-files isn't installed")
        );
        assert_eq!(
            row(&rows, "Screen", "Fisheye").missing(),
            Some("Wayfire's fisheye plugin isn't on")
        );
        assert_eq!(
            row(&rows, "Workspaces", "Overview of workspaces").missing(),
            None
        );
        // A shell snippet has no program to look for.
        assert_eq!(row(&rows, "Other", "sh -c 'whatever'").missing(), None);
        // With no list of plugins in the file there is no saying which are off.
        let rows = rows_with("[fisheye]\ntoggle = <super> KEY_F\n", &everything_installed);
        assert_eq!(row(&rows, "Screen", "Fisheye").missing(), None);
    }

    #[test]
    fn the_program_is_found_through_the_launch_wrapper() {
        assert_eq!(
            program_of("autark-launch --app autark-files -- /home/ada/bin/autark-files --x")
                .as_deref(),
            Some("/home/ada/bin/autark-files")
        );
        assert_eq!(
            program_of("autark-shot area").as_deref(),
            Some("autark-shot")
        );
        assert_eq!(program_of("autark-launch --app x"), None);
        assert_eq!(program_of("sh -c 'a && b'"), None);
        assert!(installed("sh"));
        assert!(!installed("autark-no-such-program-anywhere"));
    }

    #[test]
    fn rows_are_found_by_their_name_or_their_keys() {
        let rows = rows_with(INI, &everything_installed);
        let launcher = row(&rows, "Apps", "Launcher");
        assert!(launcher.matches(""));
        assert!(launcher.matches("launch"));
        assert!(launcher.matches("super space"));
        assert!(launcher.matches("Super+Space"));
        assert!(launcher.matches("apps"));
        assert!(!launcher.matches("files"));
        assert!(row(&rows, "Windows", "Tile left").matches("num 4"));
    }

    #[test]
    fn a_shortcut_of_your_own_gets_a_name_the_file_has_not_used() {
        assert_eq!(
            new_custom("[command]\n", "my-script", "<ctrl> KEY_9").unwrap(),
            [
                (
                    "command/binding_custom_1".to_owned(),
                    "<ctrl> KEY_9".to_owned()
                ),
                (
                    "command/command_custom_1".to_owned(),
                    "my-script".to_owned()
                ),
            ]
        );
        let used = "[command]\nbinding_custom_1 = <ctrl> KEY_8\ncommand_custom_1 = a\ncommand_custom_2 = b\n";
        assert_eq!(
            new_custom(used, "c", "KEY_F9").unwrap()[0].0,
            "command/binding_custom_3"
        );
    }

    /// What Settings writes into the file, as the file would read it: `option` is `section/key`.
    fn written(text: &str, writes: &[(String, String)]) -> String {
        let mut text = text.to_owned();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        for (option, value) in writes {
            let (section, key) = option.split_once('/').unwrap();
            assert_eq!(section, "command", "only [command] is made here");
            text.push_str(&format!("{key} = {value}\n"));
        }
        text
    }

    #[test]
    fn a_command_of_your_own_reads_back_as_written_or_is_refused() {
        for command in [
            "my-script --msg \"hi there\" -n 3",
            "sh -c 'a && b'",
            "notify-send it's",
        ] {
            let writes = new_custom("[command]\n", command, "<ctrl> KEY_9").unwrap();
            let rows = rows_with(&written("[command]\n", &writes), &|_| true);
            let other = rows.iter().find(|row| row.group == "Other").unwrap();
            assert_eq!(other.ways[0].command.as_deref(), Some(command), "{command}");
            assert_eq!(other.ways[0].slots[0].combo, "<ctrl> KEY_9", "{command}");
        }
        // A # would start a comment and a trailing \ would carry the value on: neither is written.
        for command in ["echo a # b", "echo \\", "echo a \\\nb", "a\nb", "  "] {
            assert!(
                new_custom("[command]\n", command, "<ctrl> KEY_9").is_err(),
                "{command:?}"
            );
        }
    }

    #[test]
    fn a_shipped_name_the_file_has_for_another_command_is_not_written_over() {
        let ini = "[command]\nbinding_launcher = <super> KEY_X\ncommand_launcher = wofi\n";
        let rows = rows_with(ini, &everything_installed);
        let launcher = row(&rows, "Apps", "Launcher");
        assert_eq!(launcher.ways[0].option, "command/binding_launcher_2");
        let writes = launcher.ways[0].edit(None, Some("<super> KEY_SPACE"));
        assert_eq!(
            writes,
            [
                (
                    "command/binding_launcher_2".to_owned(),
                    "<super> KEY_SPACE".to_owned()
                ),
                (
                    "command/command_launcher_2".to_owned(),
                    "autark-launcher".to_owned()
                ),
            ]
        );
        // And the user's own is still there to see.
        assert_eq!(combos(row(&rows, "Other", "wofi")), ["<super> KEY_X"]);
    }

    #[test]
    fn a_binding_turned_off_stays_listed_to_set_again() {
        let ini = "[command]\nbinding_custom_1 = none\ncommand_custom_1 = my-script --now\n";
        let rows = rows_with(ini, &everything_installed);
        let off = row(&rows, "Other", "my-script --now");
        assert!(!off.is_set());
        assert_eq!(off.add_to(), Some(0));
        assert_eq!(
            off.ways[0].edit(None, Some("<ctrl> KEY_9")),
            [(
                "command/binding_custom_1".to_owned(),
                "<ctrl> KEY_9".to_owned()
            )]
        );
    }

    #[test]
    fn changing_to_keys_another_set_has_leaves_one() {
        let rows = rows_with(INI, &everything_installed);
        let way = &row(&rows, "Windows", "Close window").ways[0];
        assert_eq!(
            way.edit(Some(1), Some("KEY_Q <super>"))[0].1,
            "<super> KEY_Q"
        );
    }

    #[test]
    fn keys_read_as_keycaps() {
        assert_eq!(caps("<super> <shift> KEY_3"), ["Super", "Shift", "3"]);
        assert_eq!(caps("<super>"), ["Super"]);
        assert_eq!(caps("<ctrl> <super> KEY_LEFT"), ["Ctrl", "Super", "←"]);
        assert_eq!(caps("<super> BTN_LEFT"), ["Super", "Mouse left"]);
        assert_eq!(caps("<super> KEY_KP7"), ["Super", "Num 7"]);
        assert_eq!(caps("KEY_SYSRQ"), ["Print"]);
        assert_eq!(caps("<alt> KEY_F4"), ["Alt", "F4"]);
        assert_eq!(caps("<super> KEY_PAGEUP"), ["Super", "Page up"]);
        assert_eq!(caps("<win> KEY_MINUS"), ["Super", "-"]);
    }

    #[test]
    fn spellings_of_the_same_keys_are_the_same() {
        assert_eq!(
            canonical("<shift> <super> KEY_3"),
            canonical("<super> <shift> KEY_3")
        );
        assert_eq!(canonical("<win> KEY_e"), canonical("<super> KEY_E"));
        assert_ne!(canonical("<super> KEY_E"), canonical("<ctrl> KEY_E"));
    }
}
