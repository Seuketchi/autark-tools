//! The look: `theme.toml` (light, dark or auto, the accent, wallpaper, text size, font, reduced motion and
//! more contrast) and the colour tokens it gives. Linen is taken from `design/canvas/Colors.dc.html` in the
//! Autark repo; its dark side is derived from the four dark tokens there. Frost is the macOS-like second look
//! (`docs/design/macos-look.md`). With the `style` feature, [`install`] loads a tool's stylesheet with the tokens
//! and the length variables and restyles it live when the theme changes.
//!
//! ```toml
//! theme = "auto"        # "light", "dark", or "auto" (dark from sunset to sunrise, as night light works it out)
//! look = "linen"        # linen, or frost: the macOS-like look
//! blur = true           # Frost only: false makes every glass fill near-opaque, for a compositor that can't blur
//! window_blur = false   # Frost only: true once the compositor blurs app windows and popups too (data/wayfire/blur.ini),
//!                       # which lets the window frame and the menus be see-through
//! controls = "dots"     # Frost only: "dots" (coloured, top left) or "quiet" (Linen's grey buttons, top right)
//! accent = "sage"       # sage, blue, teal, plum, coral or stone
//! wallpaper = "linen"   # linen, ridge, dusk, daylight, frost, or a picture's path (missing: the look's own)
//! text_size = 100       # percent: 100, 115 or 130
//! font = "Geist"        # Geist or Inter
//! reduce_motion = false
//! contrast = false
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Light,
    Dark,
    Auto,
}

/// Which design the look follows: Linen, or Frost (the macOS-like one). It is `theme.toml`'s `look` key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Design {
    #[default]
    Linen,
    Frost,
}

/// The window buttons: coloured dots at the top left, or Linen's quiet grey ones at the top right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Controls {
    #[default]
    Dots,
    Quiet,
}

/// `theme.toml` as written. [`Theme`] is this with what's missing filled in for the design.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawTheme {
    theme: Mode,
    #[serde(rename = "look")]
    design: Design,
    blur: bool,
    window_blur: bool,
    controls: Controls,
    accent: Option<String>,
    wallpaper: Option<String>,
    text_size: u32,
    font: Option<String>,
    reduce_motion: bool,
    contrast: bool,
}

impl Default for RawTheme {
    fn default() -> Self {
        Self {
            theme: Mode::Light,
            design: Design::Linen,
            blur: true,
            window_blur: false,
            controls: Controls::Dots,
            accent: None,
            wallpaper: None,
            text_size: 100,
            font: None,
            reduce_motion: false,
            contrast: false,
        }
    }
}

impl From<RawTheme> for Theme {
    fn from(raw: RawTheme) -> Self {
        let set = |value: Option<String>| value.filter(|value| !value.trim().is_empty());
        let (accent, font, wallpaper) = match raw.design {
            Design::Linen => ("sage", "Geist", "linen"),
            Design::Frost => ("blue", "Inter", "frost"),
        };
        Self {
            theme: raw.theme,
            design: raw.design,
            blur: raw.blur,
            window_blur: raw.window_blur,
            controls: raw.controls,
            accent: set(raw.accent).unwrap_or_else(|| accent.into()),
            wallpaper: set(raw.wallpaper).unwrap_or_else(|| wallpaper.into()),
            text_size: raw.text_size,
            font: set(raw.font).unwrap_or_else(|| font.into()),
            reduce_motion: raw.reduce_motion,
            contrast: raw.contrast,
        }
    }
}

/// `theme.toml`. A missing `accent`, `font` or `wallpaper` is the design's own: sage, Geist and the linen scene for
/// Linen, blue, Inter and the frost scene for Frost; so these three always hold a name.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(from = "RawTheme")]
pub struct Theme {
    pub theme: Mode,
    /// The `look` key.
    pub design: Design,
    /// Whether the compositor blurs glass. Off makes Frost's glass fills near-opaque; Linen is unaffected.
    pub blur: bool,
    /// Frost only: the compositor blurs app windows and popups too (`data/wayfire/blur.ini`), so the window frame and
    /// the menus can be see-through. Off by default: unblurred, what is behind them would show sharp.
    pub window_blur: bool,
    /// Frost's window buttons. Linen always has the quiet ones, whatever this says: see [`Theme::dots`].
    pub controls: Controls,
    pub accent: String,
    pub wallpaper: String,
    pub text_size: u32,
    pub font: String,
    pub reduce_motion: bool,
    pub contrast: bool,
}

impl Default for Theme {
    fn default() -> Self {
        RawTheme::default().into()
    }
}

/// The accents: name, light hex, dark hex, and the text on the dark one.
pub const ACCENTS: [(&str, &str, &str, &str); 6] = [
    ("sage", "#3F7A5F", "#7FC1A1", "#0F2219"),
    ("blue", "#3D63E8", "#7C9BFF", "#0B1533"),
    ("teal", "#12807A", "#4CC9BF", "#062220"),
    ("plum", "#7B5CD6", "#A993F0", "#1A1033"),
    ("coral", "#C4503C", "#F28B76", "#2B0E08"),
    ("stone", "#6B655C", "#B3ACA2", "#1A1916"),
];

impl Theme {
    pub fn load() -> Self {
        crate::config::load("theme")
    }

    /// Whether it's dark now: always, never, or at night.
    pub fn dark(&self) -> bool {
        match self.theme {
            Mode::Light => false,
            Mode::Dark => true,
            Mode::Auto => is_night(),
        }
    }

    /// The colour tokens for this look.
    pub fn palette(&self) -> Palette {
        match self.design {
            Design::Linen => Palette::linen(self.dark(), &self.accent, self.contrast),
            Design::Frost => Palette::frost_with(
                self.dark(),
                &self.accent,
                self.contrast,
                self.blur,
                self.window_blur,
            ),
        }
    }

    /// Whether the window buttons are Frost's coloured dots: only in the Frost look, and only with
    /// `controls = "dots"`.
    pub fn dots(&self) -> bool {
        self.design == Design::Frost && self.controls == Controls::Dots
    }

    /// The font stack for CSS, the chosen font first.
    pub fn font_stack(&self) -> String {
        match self.font.as_str() {
            "Inter" => "\"Inter\", \"Geist\", sans-serif".into(),
            "Geist" | "" => "\"Geist\", \"Inter\", sans-serif".into(),
            other => format!("\"{other}\", \"Geist\", sans-serif"),
        }
    }

    /// The font stack for large text (the `.display` class, see [`adjust`]): Inter Display when the font is Inter,
    /// since Inter's text cut is drawn for small sizes; otherwise the chosen font's stack.
    pub fn display_stack(&self) -> String {
        match self.font.as_str() {
            "Inter" => "\"Inter Display\", \"Inter\", sans-serif".into(),
            _ => self.font_stack(),
        }
    }

    pub fn text_scale(&self) -> f64 {
        f64::from(self.text_size.clamp(80, 200)) / 100.0
    }
}

/// `$XDG_RUNTIME_DIR/autark/night`: "1" from sunset to sunrise, written by the night light daemon for the
/// auto theme.
pub fn night_path() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    runtime.join("autark").join("night")
}

pub fn is_night() -> bool {
    std::fs::read_to_string(night_path()).is_ok_and(|text| text.trim() == "1")
}

/// GTK's own size for its default font, in points, at the default text size.
const GTK_FONT_POINTS: f64 = 11.0;

/// Passes the theme on to other GTK apps through `gtk-3.0` and `gtk-4.0`'s `settings.ini`: dark or not, the
/// font and its size, animations or none. Other keys and lines in those files stay. GTK reads them as an app
/// starts, so it's apps opened afterwards that follow. GNOME's own settings, which GTK 3 on Wayland reads over
/// those files, are told about dark and animations.
pub fn write_gtk_settings(theme: &Theme) -> std::io::Result<()> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    let font = if theme.font.is_empty() {
        "Geist"
    } else {
        &theme.font
    };
    let points = (GTK_FONT_POINTS * theme.text_scale()).round();
    let keys = [
        (
            "gtk-application-prefer-dark-theme",
            if theme.dark() {
                "1".to_owned()
            } else {
                "0".to_owned()
            },
        ),
        ("gtk-font-name", format!("{font} {points}")),
        // Where the window buttons go: Frost's dots at the left, Autark's quiet ones at the right.
        ("gtk-decoration-layout", gtk_decoration_layout(theme).into()),
        (
            "gtk-enable-animations",
            u8::from(!theme.reduce_motion).to_string(),
        ),
    ];
    for version in ["gtk-3.0", "gtk-4.0"] {
        let path = config.join(version).join("settings.ini");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let updated = set_ini(&text, &keys);
        if updated != text {
            std::fs::create_dir_all(config.join(version))?;
            std::fs::write(&path, updated)?;
        }
    }
    // libadwaita apps (the browser) learn the system is dark from GNOME's colour-scheme setting, which they only read with the portal
    // off (ADW_DISABLE_PORTAL=1, set for the session and in the browser's launcher). Without it their pages stay light.
    let _ = std::process::Command::new("gsettings")
        .args([
            "set",
            "org.gnome.desktop.interface",
            "color-scheme",
            if theme.dark() {
                "prefer-dark"
            } else {
                "default"
            },
        ])
        .output();
    let _ = std::process::Command::new("gsettings")
        .args([
            "set",
            "org.gnome.desktop.interface",
            "enable-animations",
            if theme.reduce_motion { "false" } else { "true" },
        ])
        .output();
    write_gtk_css(&config.join("gtk-4.0"), theme)
}

/// Where other GTK apps put the window buttons: the dots at the left, in a Mac's order, or Autark's quiet ones
/// at the right.
fn gtk_decoration_layout(theme: &Theme) -> &'static str {
    if theme.dots() {
        "close,minimize,maximize:"
    } else {
        ":minimize,maximize,close"
    }
}

const GTK_CSS_MARK: &str = "/* Written by Autark (theme.rs)";

/// `gtk-4.0/gtk.css`: the look for libadwaita apps (the browser, and anything else built on it), as the named colours
/// it reads and the same window buttons. It replaces only a file this wrote, found by its first line, so a `gtk.css`
/// of your own is left alone. Autark's own apps read it too, as every GTK app does, and their buttons carry
/// `autark-controls`, which the button rules skip. It defines none of the names their stylesheets read (`@text`, the
/// dots' colours): GTK loads this above an app's own stylesheet and only as the app starts, so such a name would pin
/// the app to the colours of that moment, and the auto theme's flip would leave its text as it was.
fn write_gtk_css(folder: &Path, theme: &Theme) -> std::io::Result<()> {
    let path = folder.join("gtk.css");
    if let Ok(existing) = std::fs::read_to_string(&path)
        && !existing.starts_with(GTK_CSS_MARK)
    {
        return Ok(());
    }
    let text = gtk_css_text(theme);
    if std::fs::read_to_string(&path).is_ok_and(|existing| existing == text) {
        return Ok(());
    }
    std::fs::create_dir_all(folder)?;
    std::fs::write(&path, text)
}

/// What `gtk-4.0/gtk.css` holds for this theme.
fn gtk_css_text(theme: &Theme) -> String {
    let palette = theme.palette();
    let p = &palette;
    let (look, buttons) = if theme.dots() {
        // The colours as values, not as `@define-color` names: this file outlives a change of the theme in every GTK app
        // that is already running, and Autark's own read those names too (see `resolve_tokens`).
        (
            "Frost",
            resolve_tokens(&dots_css("windowcontrols:not(.autark-controls)"), p),
        )
    } else {
        (
            if theme.design == Design::Frost {
                "Frost"
            } else {
                "Linen"
            },
            quiet_buttons_css(p),
        )
    };
    format!(
        "{GTK_CSS_MARK}: {look} for libadwaita apps. Edits here are overwritten when the theme changes; delete the first line to keep your own. */
@define-color window_bg_color {surface};
@define-color window_fg_color {text};
@define-color view_bg_color {surface};
@define-color view_fg_color {text};
@define-color headerbar_bg_color {sidebar};
@define-color headerbar_fg_color {text};
@define-color headerbar_backdrop_color {sidebar};
@define-color headerbar_border_color {border};
@define-color sidebar_bg_color {sidebar};
@define-color sidebar_fg_color {text};
@define-color sidebar_backdrop_color {sidebar};
@define-color card_bg_color {raised};
@define-color card_fg_color {text};
@define-color popover_bg_color {raised};
@define-color popover_fg_color {text};
@define-color dialog_bg_color {raised};
@define-color dialog_fg_color {text};
@define-color accent_bg_color {accent};
@define-color accent_fg_color {on_accent};
@define-color accent_color {accent_text};
@define-color destructive_bg_color {danger};
@define-color destructive_fg_color {on_danger};
@define-color error_bg_color {danger};
@define-color error_fg_color {on_danger};

{buttons}",
        surface = p.surface,
        text = p.text,
        sidebar = p.sidebar,
        border = p.border,
        raised = p.raised,
        accent = p.accent,
        on_accent = p.on_accent,
        accent_text = p.accent_text,
        danger = p.danger,
        on_danger = p.on_danger,
    )
}

/// Linen's window buttons for libadwaita apps: quiet rounded buttons, close turning red under the pointer.
fn quiet_buttons_css(p: &Palette) -> String {
    format!(
        "windowcontrols:not(.autark-controls) button {{
  min-width: 28px;
  min-height: 28px;
  margin: 0 0 0 2px;
  padding: 0;
  border: none;
  border-radius: 8px;
  box-shadow: none;
  background: none;
  color: {text2};
}}

windowcontrols:not(.autark-controls) button:hover {{
  background-color: alpha({text}, 0.08);
  color: {text};
}}

windowcontrols:not(.autark-controls) button.close:hover {{
  background-color: {danger};
  color: {on_danger};
}}
",
        text = p.text,
        text2 = p.text2,
        danger = p.danger,
        on_danger = p.on_danger,
    )
}

/// `css` with each `@token` of the palette written as its value, for a stylesheet that must not define the names (see
/// `write_gtk_css`).
fn resolve_tokens(css: &str, palette: &Palette) -> String {
    let tokens = palette.tokens();
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find('@') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        match tokens.iter().find(|(name, _)| *name == &after[..end]) {
            Some((_, value)) => out.push_str(value),
            None => out.push_str(&rest[at..at + 1 + end]),
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// Frost's window buttons as CSS for the `windowcontrols` matched by `controls`: three 12 px dots in
/// `@dot_close`, `@dot_minimize` and `@dot_zoom`, going grey when the window isn't focused, each showing its glyph
/// only while the pointer is over the group, and each with a 1 px ring in `@text` inside its 12 px, which keeps its
/// edge over any glass. It needs those three colours and `@text` defined. The dots are CSS
/// circles with the icon theme's own symbolic glyphs; nothing is drawn from Apple's artwork.
pub fn dots_css(controls: &str) -> String {
    format!(
        "{controls} {{
  margin: 0 6px;
}}

{controls} button {{
  min-width: 12px;
  min-height: 12px;
  margin: 0 4px;
  padding: 0;
  border: none;
  border-radius: 999px;
  box-shadow: inset 0 0 0 1px @text;
  background: none;
  color: alpha(#000000, 0.62);
}}

{controls} button.close {{
  background-color: @dot_close;
}}

{controls} button.minimize {{
  background-color: @dot_minimize;
}}

{controls} button.maximize {{
  background-color: @dot_zoom;
}}

{controls} button:backdrop {{
  background-color: alpha(@text, 0.18);
}}

{controls} button:active {{
  filter: brightness(0.82);
}}

{controls} button image {{
  -gtk-icon-size: 8px;
  min-width: 0;
  min-height: 0;
  opacity: 0;
}}

{controls}:hover button image {{
  opacity: 1;
}}
"
    )
}

/// `text` with `keys` set in its `[Settings]` section, which is added when there isn't one.
fn set_ini(text: &str, keys: &[(&str, String)]) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let start = match lines.iter().position(|line| line.trim() == "[Settings]") {
        Some(start) => start,
        None => {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[Settings]".into());
            lines.len() - 1
        }
    };
    let end = lines
        .iter()
        .skip(start + 1)
        .position(|line| line.trim_start().starts_with('['))
        .map_or(lines.len(), |offset| start + 1 + offset);
    let mut insert_at = end;
    while insert_at > start + 1 && lines[insert_at - 1].trim().is_empty() {
        insert_at -= 1;
    }
    for (key, value) in keys {
        let line = format!("{key}={value}");
        let existing = lines[start + 1..insert_at].iter().position(|line| {
            line.split_once('=')
                .is_some_and(|(name, _)| name.trim() == *key)
        });
        match existing {
            Some(offset) => lines[start + 1 + offset] = line,
            None => {
                lines.insert(insert_at, line);
                insert_at += 1;
            }
        }
    }
    lines.join("\n") + "\n"
}

/// Frost's accents, which are also Apple's accent row: name, light hex, dark hex, and the text on it. Blue is what
/// controls measure as on a Mac today (`#007AFF`), a little off the HIG's 2025 `#0088FF`. Green is the design's own
/// selected row, with near-black on its night shade.
pub const FROST_ACCENTS: [(&str, &str, &str, &str); 9] = [
    ("blue", "#007AFF", "#0A84FF", "#FFFFFF"),
    ("purple", "#CB30E0", "#DB34F2", "#FFFFFF"),
    ("pink", "#FF2D55", "#FF375F", "#FFFFFF"),
    ("red", "#FF383C", "#FF4245", "#FFFFFF"),
    ("orange", "#FF8D28", "#FF9230", "#FFFFFF"),
    ("yellow", "#FFCC00", "#FFD600", "#1D1D1F"),
    ("green", "#2C6049", "#93CDB1", "#FFFFFF"),
    ("teal", "#00C3D0", "#00D2E0", "#FFFFFF"),
    ("graphite", "#8E8E93", "#8E8E93", "#FFFFFF"),
];

/// Linen's accent names, as Frost knows them.
const FROST_ALIASES: [(&str, &str); 4] = [
    ("sage", "green"),
    ("plum", "purple"),
    ("coral", "red"),
    ("stone", "graphite"),
];

/// The Manor's colours (`docs/design/manor-widgets.md`, section 4): the token, its name in the Island, and the
/// values in Frost light, Frost dark, Linen light and Linen dark, where eight digits end in the alpha. A stylesheet
/// says `@manor_card` or `@cat_food`. The Island is black in every theme, so it says `@island_cat_food`, which is
/// always the look's dark value. They don't follow the accent.
pub const MANOR: [(&str, &str, [&str; 4]); 20] = [
    (
        "manor_card",
        "island_manor_card",
        ["#FFFDFAEB", "#1F1B18EB", "#FFFFFFF0", "#26241FF0"],
    ),
    (
        "manor_line",
        "island_manor_line",
        ["#0000001F", "#0000008C", "#24221E1A", "#ECE8E11A"],
    ),
    (
        "manor_chip",
        "island_manor_chip",
        ["#F1E8DC", "#2F2925", "#F1EEE7", "#35312A"],
    ),
    (
        "manor_rule",
        "island_manor_rule",
        ["#E4D9CB", "#3A332D", "#E2DDD3", "#3F3B34"],
    ),
    (
        "manor_text",
        "island_manor_text",
        ["#2A231D", "#F4EFEA", "#24221E", "#ECE8E1"],
    ),
    (
        "manor_text2",
        "island_manor_text2",
        ["#5E544A", "#B5ACA3", "#5A544D", "#B6B0A7"],
    ),
    (
        "manor_time",
        "island_manor_time",
        ["#7D4F0C", "#FFE2B8", "#71511D", "#F0DDBB"],
    ),
    (
        "cat_calendar",
        "island_cat_calendar",
        ["#2857B8", "#8AB4FF", "#3150BC", "#A3B8FF"],
    ),
    (
        "cat_calendar_ink",
        "island_cat_calendar_ink",
        ["#FFFFFF", "#14110F", "#FFFFFF", "#14110F"],
    ),
    (
        "cat_chores",
        "island_cat_chores",
        ["#865206", "#F5B661", "#80550F", "#E8B762"],
    ),
    (
        "cat_food",
        "island_cat_food",
        ["#1F6B3F", "#7ED9A0", "#2F6149", "#96CCB2"],
    ),
    (
        "cat_power",
        "island_cat_power",
        ["#6F5600", "#FFD95A", "#6A5A10", "#E3D06A"],
    ),
    (
        "cat_power_solid",
        "island_cat_power_solid",
        ["#FFD95A", "#FFD95A", "#EBD66B", "#E3D06A"],
    ),
    (
        "cat_money",
        "island_cat_money",
        ["#5F3DB0", "#C2A8FF", "#6548B8", "#BFAEF5"],
    ),
    (
        "cat_alert",
        "island_cat_alert",
        ["#A33022", "#FF9C91", "#A03F2E", "#F5A595"],
    ),
    (
        "manor_switch",
        "island_manor_switch",
        ["#3A2F25", "#FFE2B8", "#3E3A34", "#F0DDBB"],
    ),
    (
        "manor_switch_ink",
        "island_manor_switch_ink",
        ["#FFF6E8", "#14110F", "#FFFFFF", "#1A1916"],
    ),
    (
        "cat_alert_solid",
        "island_cat_alert_solid",
        ["#FF6F61", "#FF6F61", "#F5A595", "#F5A595"],
    ),
    (
        "manor_tile",
        "island_manor_tile",
        ["#1F1B18", "#1F1B18", "#211F1B", "#211F1B"],
    ),
    (
        "cat_solid_ink",
        "island_cat_solid_ink",
        ["#14110F", "#14110F", "#14110F", "#14110F"],
    ),
];

/// The colours of people's faces, the same in every look, each with white initials on it: Mail's seven (moss, sea,
/// plum, clay, gold, slate, teal), then Contacts' six. `kit::face_colour` picks from one of the two ranges.
pub const FACES: [&str; 13] = [
    "#2C6049", "#28547A", "#6B4468", "#8F4B2A", "#75591A", "#424F78", "#2B625F", "#3565C9",
    "#B4482B", "#2C7A55", "#9B4F92", "#8A6410", "#2B7489",
];
pub const MAIL_FACES: std::ops::Range<usize> = 0..7;
pub const CONTACT_FACES: std::ops::Range<usize> = 7..13;

/// The tokens before the Manor's.
const SHARED: usize = 92;

/// The tokens a desktop widget changes to while a window is in front: every colour gives way to the ink on clear
/// glass. Each is `behind_` and the name of the token it stands in for; what has none stays as it is.
pub const BEHIND: [&str; 35] = [
    "behind_widget",
    "behind_surface",
    "behind_border",
    "behind_text",
    "behind_text2",
    "behind_accent",
    "behind_on_accent",
    "behind_accent_soft",
    "behind_accent_text",
    "behind_glass_edge",
    "behind_glass_line",
    "behind_glass_shadow",
    "behind_control",
    "behind_track",
    "behind_knob",
    "behind_sys_blue",
    "behind_sys_gray",
    "behind_sys_cyan",
    "behind_sys_red",
    "behind_sys_orange",
    "behind_sys_purple",
    "behind_sys_green",
    "behind_sys_indigo",
    "behind_sys_yellow",
    "behind_danger",
    "behind_warning",
    "behind_bubble_line",
    "behind_card",
    "behind_alert",
    "behind_sun",
    "behind_dot_blue",
    "behind_on_event",
    "behind_dot_orange",
    "behind_cold",
    "behind_cloud",
];

/// The colour tokens of a look, as `#RRGGBB` or CSS colour strings. [`Palette::gtk_css`] emits them all as
/// `@define-color` lines, so a stylesheet says `@glass` and gets the right one in either look.
///
/// Glass (`bar`, `glass_thin`, `glass`, `glass_thick`) is the translucent fill of a panel the compositor blurs behind.
/// Frost keeps every glass fill at alpha 0.26 or more, as a clearer one barely blurs. `glass_window` and `glass_menu`
/// are an app's window frame and menus, nearly opaque until `window_blur` has them blurred; `glass_app` (alerts,
/// tooltips, the sidebar of an app that is not a pane) is always nearly opaque
/// (`frost_app_text_reads_over_unblurred_content`). Linen has the same tokens with its present, nearly opaque values,
/// so shared CSS works in both looks.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub ground: String,
    pub surface: String,
    pub sidebar: String,
    pub border: String,
    pub text: String,
    pub text2: String,
    /// Quieter than text2: captions, placeholders, headings in sidebars.
    pub text3: String,
    /// Section headings.
    pub heading: String,
    /// Disabled things and separators drawn as text.
    pub faint: String,
    pub accent: String,
    /// Text and icons on the accent.
    pub on_accent: String,
    pub accent_soft: String,
    pub accent_text: String,
    pub wall: String,
    pub bar: String,
    /// Cards a shade off the surface.
    pub raised: String,
    pub danger: String,
    /// Text and icons on a `danger` fill: white where it reads, else near-black (the dark looks' danger is a light red).
    pub on_danger: String,
    /// Things to look at soon: an app busy for minutes, power draw.
    pub warning: String,
    /// Good news whatever the accent: connected, healthy.
    pub good: String,
    /// The colour shadows are made from.
    pub shadow: String,
    /// The dock.
    pub glass_thin: String,
    /// The launcher's results, notifications, the small label and the switcher.
    pub glass: String,
    /// Lock-screen cards, the OSD, the polkit dialog.
    pub glass_thick: String,
    /// Glass under an app's own text.
    pub glass_app: String,
    /// The frame of a window that is one pane: its sidebar, toolbar and title bar.
    pub glass_window: String,
    /// Menus, popovers and Control Center.
    pub glass_menu: String,
    /// The caret and the rings on the Island's black.
    pub island_accent: String,
    /// Grouped rows inside a glass panel.
    pub card_on_glass: String,
    /// A 1 px highlight just inside a glass edge.
    pub glass_edge: String,
    /// A 1 px hairline just outside a glass edge.
    pub glass_line: String,
    /// A button, pop-up or field.
    pub control: String,
    pub control_hover: String,
    /// A slider's or progress bar's groove.
    pub track: String,
    /// The selected row when its window isn't focused.
    pub selection_inactive: String,
    /// The wash over the wallpaper in a page's picture.
    pub veil: String,
    /// A disc, label or button lying on that picture, and its hairline.
    pub bubble: String,
    pub bubble_line: String,
    /// The part of a segmented choice that is on.
    pub control_on: String,
    /// The knob of a slider, and of a switch that is off.
    pub knob: String,
    /// The light behind something lit in a picture, in the accent's brighter shade.
    pub glow: String,
    /// Something running hot. Its words go on a `bubble`, never straight on the picture: there they are under
    /// 3:1 over many wallpapers.
    pub heat: String,
    /// Words written straight on the picture.
    pub on_picture: String,
    /// Frost's window dots.
    pub dot_close: String,
    pub dot_minimize: String,
    pub dot_zoom: String,
    /// The system colours (Apple's Human Interface Guidelines table): settings icon tiles, badges.
    pub sys_red: String,
    pub sys_orange: String,
    pub sys_yellow: String,
    pub sys_green: String,
    pub sys_mint: String,
    pub sys_teal: String,
    pub sys_cyan: String,
    pub sys_blue: String,
    pub sys_indigo: String,
    pub sys_purple: String,
    pub sys_pink: String,
    pub sys_gray: String,
    /// The two-tone folder of Files, and the lit edge of its front.
    pub folder_back: String,
    pub folder_front: String,
    pub folder_edge: String,
    /// A drawn page and what is on it, the same in light and dark, as a sheet of paper is.
    pub paper: String,
    pub paper_ink: String,
    pub paper_line: String,
    pub paper_rule: String,
    pub paper_green: String,
    pub paper_leaf: String,
    pub paper_wash: String,
    /// A letter on the paper: its quieter words, the folds of its envelope and the envelope's inside.
    pub paper_ink2: String,
    pub paper_fold: String,
    pub paper_inside: String,
    /// A drawn page of code: its night and its inks, the same in light and dark.
    pub code_night: String,
    pub code_ink: String,
    pub code_key: String,
    pub code_text: String,
    pub code_note: String,
    /// A drawn drive, the same in light and dark.
    pub drive_body: String,
    pub drive_shade: String,
    pub drive_dark: String,
    /// A sheet of paper that turns dark at night: a note's card.
    pub card: String,
    /// The folders of Notes as dots: the system colours, deepened by day so that a dot reads on a page's picture.
    pub dot_green: String,
    pub dot_orange: String,
    pub dot_purple: String,
    pub dot_blue: String,
    /// A note in no folder.
    pub dot_gray: String,
    /// A desktop widget's own glass.
    pub widget: String,
    /// What is kept cold: the Fridge's drawing.
    pub cold: String,
    /// A cloud in the weather's sky.
    pub cloud: String,
    /// Words on a `dot_blue` fill: an event in Coming up.
    pub on_event: String,
    /// The sun on the clock's day line and in the weather's sky.
    pub sun: String,
    /// The plate under something to look at soon.
    pub alert: String,
    /// Under a widget's glass.
    pub glass_shadow: String,
    /// What [`BEHIND`]'s tokens are in this theme: a widget while a window is in front.
    pub behind: [String; BEHIND.len()],
    /// [`MANOR`]'s colours in this theme, then in the Island.
    pub manor: [String; 2 * MANOR.len()],
}

/// The text on a filled accent, and the fill: `on` if it reads at 4.5:1 on `fill`, else white on a fill darkened by
/// at most a fifth (the accent stays itself), else near-black text on `fill` as it is. So white on Apple's green
/// (2.2:1) becomes dark text, and white on blue (4.0:1) a slightly deeper blue.
fn readable_fill(fill: &str, on: &str) -> (String, String) {
    const READABLE: f64 = 4.5;
    const DARK: &str = "#1D1D1F";
    if contrast_ratio(fill, on) >= READABLE {
        return (fill.to_owned(), on.to_owned());
    }
    for percent in 0..=20 {
        let deeper = mix("#000000", fill, f64::from(percent) / 100.0);
        if contrast_ratio(&deeper, "#FFFFFF") >= READABLE {
            return (deeper, "#FFFFFF".to_owned());
        }
    }
    if contrast_ratio(fill, DARK) >= READABLE {
        return (fill.to_owned(), DARK.to_owned());
    }
    (fill.to_owned(), on.to_owned())
}

/// The relative luminance of a `#RRGGBB` colour (WCAG 2).
fn luminance(hex: &str) -> f64 {
    let [r, g, b] = rgb(hex).map(|c| {
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The WCAG 2 contrast ratio of two `#RRGGBB` colours, 1 to 21: text needs 4.5.
pub fn contrast_ratio(a: &str, b: &str) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `hex` with `alpha`, as `rgba(r, g, b, a)`.
fn rgba(hex: &str, alpha: f64) -> String {
    let [r, g, b] = channels(hex);
    format!("rgba({r}, {g}, {b}, {alpha:.2})")
}

impl Palette {
    /// Every token empty, for the constructors to fill in.
    fn blank() -> Self {
        Self {
            ground: String::new(),
            surface: String::new(),
            sidebar: String::new(),
            border: String::new(),
            text: String::new(),
            text2: String::new(),
            text3: String::new(),
            heading: String::new(),
            faint: String::new(),
            accent: String::new(),
            on_accent: String::new(),
            accent_soft: String::new(),
            accent_text: String::new(),
            wall: String::new(),
            bar: String::new(),
            raised: String::new(),
            danger: String::new(),
            on_danger: String::new(),
            warning: String::new(),
            good: String::new(),
            shadow: String::new(),
            glass_thin: String::new(),
            glass: String::new(),
            glass_thick: String::new(),
            glass_app: String::new(),
            glass_window: String::new(),
            glass_menu: String::new(),
            island_accent: String::new(),
            card_on_glass: String::new(),
            glass_edge: String::new(),
            glass_line: String::new(),
            control: String::new(),
            control_hover: String::new(),
            track: String::new(),
            selection_inactive: String::new(),
            veil: String::new(),
            bubble: String::new(),
            bubble_line: String::new(),
            control_on: String::new(),
            knob: String::new(),
            glow: String::new(),
            heat: String::new(),
            on_picture: String::new(),
            dot_close: String::new(),
            dot_minimize: String::new(),
            dot_zoom: String::new(),
            sys_red: String::new(),
            sys_orange: String::new(),
            sys_yellow: String::new(),
            sys_green: String::new(),
            sys_mint: String::new(),
            sys_teal: String::new(),
            sys_cyan: String::new(),
            sys_blue: String::new(),
            sys_indigo: String::new(),
            sys_purple: String::new(),
            sys_pink: String::new(),
            sys_gray: String::new(),
            folder_back: String::new(),
            folder_front: String::new(),
            folder_edge: String::new(),
            paper: String::new(),
            paper_ink: String::new(),
            paper_line: String::new(),
            paper_rule: String::new(),
            paper_green: String::new(),
            paper_leaf: String::new(),
            paper_wash: String::new(),
            paper_ink2: String::new(),
            paper_fold: String::new(),
            paper_inside: String::new(),
            code_night: String::new(),
            code_ink: String::new(),
            code_key: String::new(),
            code_text: String::new(),
            code_note: String::new(),
            drive_body: String::new(),
            drive_shade: String::new(),
            drive_dark: String::new(),
            card: String::new(),
            dot_green: String::new(),
            dot_orange: String::new(),
            dot_purple: String::new(),
            dot_blue: String::new(),
            dot_gray: String::new(),
            widget: String::new(),
            cold: String::new(),
            cloud: String::new(),
            on_event: String::new(),
            sun: String::new(),
            alert: String::new(),
            glass_shadow: String::new(),
            behind: std::array::from_fn(|_| String::new()),
            manor: std::array::from_fn(|_| String::new()),
        }
    }

    fn set_manor(&mut self, design: Design, dark: bool) {
        let look = |dark: bool| 2 * usize::from(design == Design::Linen) + usize::from(dark);
        let css = |value: &str| match value.get(7..) {
            Some(alpha) if !alpha.is_empty() => rgba(
                &value[..7],
                f64::from(u8::from_str_radix(alpha, 16).unwrap_or(u8::MAX)) / 255.0,
            ),
            _ => value.to_owned(),
        };
        self.manor = std::array::from_fn(|at| {
            let dark = dark || at >= MANOR.len();
            css(MANOR[at % MANOR.len()].2[look(dark)])
        });
    }

    /// The desktop widgets' tokens, after the rest of the look. No fill is more see-through than `floor`. Frost's are
    /// the design's; Linen has no drawing, so its are derived from its surface and its ink.
    fn set_widgets(&mut self, design: Design, dark: bool, floor: f64) {
        let pick = |light: &str, night: &str| if dark { night } else { light }.to_owned();
        let frost = design == Design::Frost;
        let surface = self.surface.clone();
        self.widget = rgba(&surface, floor.max(if dark { 0.90 } else { 0.92 }));
        (self.cold, self.alert) = if frost {
            (pick("#DCEAF6", "#22344C"), pick("#FCEDE6", "#3A2A2B"))
        } else {
            (
                mix(&self.sys_blue, &surface, if dark { 0.20 } else { 0.14 }),
                mix(&self.sys_orange, &surface, if dark { 0.16 } else { 0.12 }),
            )
        };
        self.cloud = if dark {
            if frost { "#C9D4E4" } else { "#D9D3C9" }.to_owned()
        } else {
            rgba("#FFFFFF", 0.95)
        };
        self.on_event = match (dark, frost) {
            (false, _) => "#FFFFFF".to_owned(),
            (true, true) => "#0B1524".to_owned(),
            (true, false) => surface.clone(),
        };
        self.sun = pick("#F2A33A", "#FFD08A");
        self.glass_shadow = rgba("#000000", if dark { 0.35 } else { 0.25 });

        let paper = if dark { surface } else { "#FFFFFF".to_owned() };
        let ink = |alpha: f64| rgba(&self.text, alpha);
        let tint = match (frost, dark) {
            (true, false) => "#F7F9F9",
            (true, true) => "#1B2B4A",
            (false, _) => &self.surface,
        };
        self.behind = BEHIND.map(|name| match name {
            "behind_widget" => rgba(tint, floor.max(if dark { 0.50 } else { 0.45 })),
            "behind_surface" | "behind_glass_shadow" => "transparent".to_owned(),
            "behind_border" | "behind_track" => ink(0.18),
            "behind_text" | "behind_text2" | "behind_accent_text" | "behind_danger"
            | "behind_warning" | "behind_dot_orange" => self.text.clone(),
            "behind_accent" | "behind_dot_blue" => ink(0.75),
            "behind_on_accent" | "behind_on_event" | "behind_knob" => paper.clone(),
            "behind_accent_soft" => ink(if dark { 0.10 } else { 0.08 }),
            "behind_glass_edge" => rgba("#FFFFFF", if dark { 0.24 } else { 0.60 }),
            "behind_glass_line" if dark => rgba("#000000", 0.18),
            "behind_glass_line" => rgba("#1C2A33", 0.08),
            "behind_control" => ink(if dark { 0.12 } else { 0.09 }),
            "behind_bubble_line" if frost => pick("#3A4642", "#1B2B4A"),
            "behind_bubble_line" => pick("#4A453F", "#3A3731"),
            "behind_card" => rgba("#FFFFFF", if dark { 0.08 } else { 0.30 }),
            "behind_alert" | "behind_cold" => ink(if dark { 0.08 } else { 0.07 }),
            "behind_sun" => "#FFFFFF".to_owned(),
            "behind_cloud" if frost => pick("#65727A", "#8E9BB3"),
            "behind_cloud" => pick("#736E66", "#9A948A"),
            // The system colours.
            _ => ink(if dark { 0.80 } else { 0.65 }),
        });
    }

    /// The tokens of a page's picture and of the controls, which differ between the looks only in the shades given.
    fn set_picture(&mut self, dark: bool, night_bubble: &str, control_on: &str, glow: &str) {
        self.veil = rgba(&self.surface, 0.64);
        (self.bubble, self.bubble_line, self.heat) = if dark {
            (
                rgba(night_bubble, 0.60),
                rgba("#FFFFFF", 0.20),
                "#FF9230".into(),
            )
        } else {
            (rgba("#FFFFFF", 0.85), "#FFFFFF".into(), "#C8440F".into())
        };
        self.control_on = control_on.into();
        self.knob = "#FFFFFF".into();
        self.glow = glow.into();
        self.on_picture = self.text.clone();
    }

    /// The tokens both looks share: the window dots, the system colours and what Files draws with.
    fn system(dark: bool) -> Self {
        let pick = |light: &str, dark_hex: &str| if dark { dark_hex } else { light }.to_owned();
        Self {
            dot_close: "#EC6765".into(),
            dot_minimize: "#F7CE46".into(),
            dot_zoom: "#65C466".into(),
            sys_red: pick("#FF383C", "#FF4245"),
            sys_orange: pick("#FF8D28", "#FF9230"),
            sys_yellow: pick("#FFCC00", "#FFD600"),
            sys_green: pick("#34C759", "#30D158"),
            sys_mint: pick("#00C8B3", "#00DAC3"),
            sys_teal: pick("#00C3D0", "#00D2E0"),
            sys_cyan: pick("#00C0E8", "#3CD3FE"),
            sys_blue: pick("#0088FF", "#0091FF"),
            sys_indigo: pick("#6155F5", "#6D7CFF"),
            sys_purple: pick("#CB30E0", "#DB34F2"),
            sys_pink: pick("#FF2D55", "#FF375F"),
            sys_gray: "#8E8E93".into(),
            folder_back: pick("#2C6049", "#3F7A60"),
            folder_front: pick("#4F9073", "#74B497"),
            folder_edge: pick("#8FC4AC", "#A9D6C0"),
            paper: "#FFFFFF".into(),
            paper_ink: "#26332E".into(),
            paper_line: "#C3CCC8".into(),
            paper_rule: "#E3E8E6".into(),
            paper_green: "#2C6049".into(),
            paper_leaf: "#A9C6B8".into(),
            paper_wash: "#E8F0EC".into(),
            paper_ink2: "#4C5A54".into(),
            paper_fold: "#D3DBD8".into(),
            paper_inside: "#C9D6D0".into(),
            code_night: "#151C27".into(),
            code_ink: "#C9D3DC".into(),
            code_key: "#93CDB1".into(),
            code_text: "#F0CFA0".into(),
            code_note: "#7C8A98".into(),
            drive_body: "#E9ECEB".into(),
            drive_shade: "#C9CFCD".into(),
            drive_dark: "#8D9693".into(),
            dot_green: pick("#12793A", "#30D158"),
            dot_orange: pick("#B04E00", "#FF9230"),
            dot_purple: pick("#A31BB8", "#DB34F2"),
            dot_blue: pick("#005FC4", "#0091FF"),
            dot_gray: pick("#5C6166", "#8E8E93"),
            ..Self::blank()
        }
    }

    /// Linen, light or dark, with an accent from [`ACCENTS`] (sage when unknown).
    pub fn linen(dark: bool, accent: &str, contrast: bool) -> Self {
        let (name, light_hex, dark_hex, on_dark) = ACCENTS
            .iter()
            .find(|(name, ..)| *name == accent)
            .copied()
            .unwrap_or(ACCENTS[0]);
        let glow = dark_hex;
        let (dark_hex, on_dark) = readable_fill(dark_hex, on_dark);
        let (light_hex, on_light) = readable_fill(light_hex, "#FFFFFF");
        let mut palette = if dark {
            let surface = "#26241F";
            Self {
                ground: "#1A1916".into(),
                surface: surface.into(),
                sidebar: "#201E1A".into(),
                border: "#3A3731".into(),
                text: "#ECE8E1".into(),
                text2: "#B6B0A7".into(),
                text3: "#A5A097".into(),
                heading: "#D9D3C9".into(),
                faint: "#5C574F".into(),
                accent: dark_hex.clone(),
                on_accent: on_dark,
                accent_soft: mix(&dark_hex, surface, 0.22),
                accent_text: mix(&dark_hex, "#FFFFFF", 0.82),
                wall: "#1F1D19".into(),
                bar: "rgba(38, 36, 31, 0.78)".into(),
                raised: "#2E2B26".into(),
                danger: "#EB9C8C".into(),
                warning: "#E3B866".into(),
                good: "#7FB89A".into(),
                shadow: "#000000".into(),
                ..Self::system(true)
            }
        } else {
            // Sage's soft and text shades are the design's own; the others are mixed the same way.
            let (soft, text) = if name == "sage" {
                ("#E1EDE6".to_owned(), "#336650".to_owned())
            } else {
                (
                    mix(&light_hex, "#FFFFFF", 0.14),
                    mix(&light_hex, "#000000", 0.84),
                )
            };
            Self {
                ground: "#F6F4EF".into(),
                surface: "#FFFFFF".into(),
                sidebar: "#EFECE5".into(),
                border: "#E2DDD3".into(),
                text: "#24221E".into(),
                text2: "#5A544D".into(),
                text3: "#666158".into(),
                heading: "#3E3A34".into(),
                faint: "#C9C2B6".into(),
                accent: light_hex,
                on_accent: on_light,
                accent_soft: soft,
                accent_text: text,
                wall: "#E7E1D6".into(),
                bar: "rgba(255, 253, 249, 0.75)".into(),
                raised: "#FBFAF7".into(),
                danger: "#973E2F".into(),
                warning: "#8E6119".into(),
                good: "#336650".into(),
                shadow: "#463A28".into(),
                ..Self::system(false)
            }
        };
        // Linen's answers to Frost's tokens, from what it draws today.
        palette.card = if dark {
            palette.raised.clone()
        } else {
            "#FFFFFF".into()
        };
        palette.set_manor(Design::Linen, dark);
        palette.glass_thin = palette.bar.clone();
        palette.glass = rgba(&palette.surface, 0.94);
        palette.glass_thick = rgba(&palette.sidebar, 0.94);
        palette.glass_app = palette.glass_thick.clone();
        palette.glass_window = palette.glass_app.clone();
        palette.glass_menu = palette.glass.clone();
        palette.island_accent = palette.accent.clone();
        palette.card_on_glass = palette.raised.clone();
        palette.glass_edge = "transparent".into();
        palette.glass_line = rgba(&palette.text, 0.10);
        palette.control = rgba(&palette.text, 0.06);
        palette.control_hover = rgba(&palette.text, 0.12);
        palette.track = rgba(&palette.text, 0.12);
        palette.selection_inactive = rgba(&palette.text, 0.08);
        let control_on = if dark {
            mix(&palette.text, &palette.surface, 0.16)
        } else {
            palette.surface.clone()
        };
        palette.set_picture(dark, &control_on, &control_on, glow);
        // Linen's night surface is lighter than Frost's: more of it has to lie over a pale photo.
        palette.veil = rgba(&palette.surface, 0.70);
        palette.legible_accent_text(dark, None);
        palette.set_on_danger();
        palette.set_widgets(Design::Linen, dark, if contrast { 0.92 } else { 0.0 });
        if contrast {
            let (text2, text3, border, faint) = if dark {
                ("#CFC8BD", "#B3AC9F", "#5A554D", "#7D776C")
            } else {
                ("#4A453F", "#57524B", "#C2BAAC", "#9E978B")
            };
            (palette.text2, palette.text3, palette.border, palette.faint) =
                (text2.into(), text3.into(), border.into(), faint.into());
        }
        palette
    }

    /// Frost, light or dark, with an accent from [`FROST_ACCENTS`] (Linen's names work too; blue when unknown).
    /// With `blur` off, or `contrast` on, the glass fills are made near-opaque (alpha 0.94 and 0.92 at the least)
    /// so text stays readable without the blur behind it. The window frame and menus are near-opaque too, as with
    /// `window_blur` off (see [`Palette::frost_with`]).
    pub fn frost(dark: bool, accent: &str, contrast: bool, blur: bool) -> Self {
        Self::frost_with(dark, accent, contrast, blur, false)
    }

    /// [`Palette::frost`], saying whether the compositor blurs app windows and popups (`window_blur`). Only then,
    /// with `blur` on and `contrast` off, are `glass_window` and `glass_menu` as see-through as the design draws
    /// them; otherwise they are at least 0.94 solid by day and 0.95 by night.
    pub fn frost_with(
        dark: bool,
        accent: &str,
        contrast: bool,
        blur: bool,
        window_blur: bool,
    ) -> Self {
        let accent = FROST_ALIASES
            .iter()
            .find(|(linen, _)| *linen == accent)
            .map_or(accent, |(_, frost)| frost);
        let (name, light_hex, dark_hex, on_accent) = FROST_ACCENTS
            .iter()
            .find(|(name, ..)| *name == accent)
            .copied()
            .unwrap_or(FROST_ACCENTS[0]);
        let floor = if !blur {
            0.94
        } else if contrast {
            0.92
        } else {
            0.0
        };
        let glass = |hex: &str, alpha: f64| rgba(hex, alpha.max(floor));
        // Nothing but `window_blur` has an app's windows and popups blurred. 0.94 is not enough at night: what is behind
        // would show at 1.24:1, over the 1.20 that keeps its words unreadable.
        let pane_floor = match (blur && window_blur && !contrast, dark) {
            (true, _) => 0.0,
            (false, true) => 0.95,
            (false, false) => 0.94,
        };
        let pane = |hex: &str, alpha: f64| rgba(hex, alpha.max(pane_floor));
        // The night green is a mint, with the design's own near-black on it.
        let on_accent = if name == "green" && dark {
            "#0D1D17"
        } else {
            on_accent
        };
        // The soft shade is mixed from the accent as drawn; the fill under white or dark text may be a shade deeper.
        let designed = if dark { dark_hex } else { light_hex };
        let (accent_hex, on_accent) = readable_fill(designed, on_accent);
        // Blue's text shades are measured; the others are mixed the same way.
        let accent_text = match (name, dark) {
            ("blue", false) => "#0062CC".to_owned(),
            ("blue", true) => "#4DA3FF".to_owned(),
            (_, false) => mix(light_hex, "#000000", 0.80),
            (_, true) => mix(dark_hex, "#FFFFFF", 0.74),
        };
        let mut palette = if dark {
            let surface = "#151C27";
            Self {
                ground: "#1B2330".into(),
                surface: surface.into(),
                sidebar: "#1B2330".into(),
                border: "#2C3645".into(),
                text: "#F1F4F5".into(),
                text2: "#B9C4CF".into(),
                text3: "#A5A5AA".into(),
                heading: "#F1F4F5".into(),
                faint: "#48484A".into(),
                accent: accent_hex.clone(),
                on_accent,
                accent_soft: mix(designed, surface, 0.22),
                accent_text,
                wall: "#1C1C1E".into(),
                bar: glass("#131E35", 0.65),
                // No lighter than the sheet it lies on: a field on a card stands off it, and the hairline draws the card.
                raised: "#161D29".into(),
                danger: "#FF9597".into(),
                warning: "#FF9230".into(),
                good: "#30D158".into(),
                shadow: "#000000".into(),
                glass_thin: glass("#2A4066", 0.28),
                glass: glass("#1B2B4A", 0.71),
                glass_thick: glass("#2C2C2E", 0.84),
                glass_app: glass("#1B2330", 0.95),
                glass_window: pane("#1B2B4A", 0.71),
                glass_menu: pane("#1B2B4A", 0.71),
                // Any more white and the night glass over a white wallpaper takes text under 4.5:1.
                card_on_glass: rgba("#FFFFFF", 0.04),
                glass_edge: rgba("#FFFFFF", 0.42),
                glass_line: rgba("#000000", 0.24),
                control: "#263041".into(),
                control_hover: "#34415A".into(),
                track: "#3C4860".into(),
                selection_inactive: "#3A465C".into(),
                ..Self::system(true)
            }
        } else {
            let surface = "#FCFCFB";
            Self {
                ground: "#F2F4F3".into(),
                surface: surface.into(),
                sidebar: "#F2F4F3".into(),
                border: "#DDE2E0".into(),
                text: "#17201D".into(),
                text2: "#48554F".into(),
                text3: "#5F5F63".into(),
                // The main ink, a step darker: the Terminal writes in it over its sets' coloured backgrounds.
                heading: "#151E1B".into(),
                faint: "#C7C7CC".into(),
                accent: accent_hex.clone(),
                on_accent,
                accent_soft: mix(designed, surface, 0.16),
                accent_text,
                wall: "#D9DEE6".into(),
                bar: glass("#F7F9F9", 0.57),
                raised: "#F5F5F7".into(),
                danger: "#AB2528".into(),
                warning: "#9B5600".into(),
                good: "#1F7734".into(),
                shadow: "#000000".into(),
                glass_thin: glass("#FFFFFF", 0.34),
                glass: glass("#FAFBFB", 0.57),
                glass_thick: glass("#ECECEC", 0.84),
                glass_app: glass("#ECECEC", 0.95),
                glass_window: pane("#F7F9F9", 0.57),
                glass_menu: pane("#FAFBFB", 0.57),
                card_on_glass: rgba("#FFFFFF", 0.55),
                glass_edge: rgba("#FFFFFF", 0.90),
                glass_line: rgba("#1C2A33", 0.12),
                control: "#E9EDEB".into(),
                // Opaque, so that a hovered button on the window glass over something black still reads.
                control_hover: "#DDE2E0".into(),
                track: "#D1D1D6".into(),
                selection_inactive: "#DCDCDC".into(),
                ..Self::system(false)
            }
        };
        palette.island_accent = "#93CDB1".into();
        palette.card = if dark { "#212B3B" } else { "#FFFFFF" }.into();
        let (control_on, glow) = match (dark, name) {
            (true, _) => ("#464F5E", dark_hex),
            // The design's own light behind things; its accent by day is a deep green.
            (false, "green") => ("#FCFCFB", "#74CFA2"),
            (false, _) => ("#FCFCFB", dark_hex),
        };
        palette.set_picture(dark, "#344360", control_on, glow);
        // By day the darkest thing accent words sit on is a notification's card, `surface` at 0.92, over black.
        let card = mix(&palette.surface, "#000000", 0.92);
        palette.legible_accent_text(dark, (!dark).then_some(card.as_str()));
        palette.set_on_danger();
        palette.set_manor(Design::Frost, dark);
        palette.set_widgets(Design::Frost, dark, floor);
        if contrast {
            let (text2, text3, border, faint) = if dark {
                ("#D1D1D6", "#AEAEB2", "#636366", "#7C7C80")
            } else {
                ("#3A3A3C", "#55555A", "#B5B5BA", "#A1A1A6")
            };
            (palette.text2, palette.text3, palette.border, palette.faint) =
                (text2.into(), text3.into(), border.into(), faint.into());
        }
        palette
    }

    /// `on_danger`: white where it reads on `danger` at 4.5:1, else near-black. The dark looks' danger is a light red
    /// (so that it reads as text), and white on it is under 3:1.
    fn set_on_danger(&mut self) {
        self.on_danger = if contrast_ratio(&self.danger, "#FFFFFF") >= 4.5 {
            "#FFFFFF"
        } else {
            "#1D1D1F"
        }
        .into();
    }

    /// Moves `accent_text` toward black (light) or white (dark), a percent at a time, until it reads at 4.5:1 on
    /// every ground it can sit on and on `accent_soft`: the accent's own shade is only a start, and a light
    /// accent like yellow or green has no dark-enough shade of itself.
    fn legible_accent_text(&mut self, dark: bool, also: Option<&str>) {
        let grounds = [
            &self.ground,
            &self.surface,
            &self.sidebar,
            &self.raised,
            &self.accent_soft,
        ];
        let toward = if dark { "#FFFFFF" } else { "#000000" };
        let start = self.accent_text.clone();
        let reads = |hex: &str| {
            grounds
                .iter()
                .map(|ground| ground.as_str())
                .chain(also)
                .all(|ground| contrast_ratio(hex, ground) >= 4.55)
        };
        self.accent_text = (0..=100)
            .map(|percent| mix(toward, &start, f64::from(percent) / 100.0))
            .find(|hex| reads(hex))
            .unwrap_or(start);
    }

    /// GTK CSS `@define-color` lines, so stylesheets say `@accent` instead of a hex value.
    pub fn gtk_css(&self) -> String {
        self.tokens()
            .iter()
            .map(|(name, value)| format!("@define-color {name} {value};\n"))
            .collect()
    }

    pub fn tokens(&self) -> [(&'static str, &str); SHARED + 2 * MANOR.len() + BEHIND.len()] {
        let shared: [(&'static str, &str); SHARED] = [
            ("ground", &self.ground),
            ("surface", &self.surface),
            ("sidebar", &self.sidebar),
            ("border", &self.border),
            ("text", &self.text),
            ("text2", &self.text2),
            ("text3", &self.text3),
            ("heading", &self.heading),
            ("faint", &self.faint),
            ("accent", &self.accent),
            ("on_accent", &self.on_accent),
            ("accent_soft", &self.accent_soft),
            ("accent_text", &self.accent_text),
            ("wall", &self.wall),
            ("bar", &self.bar),
            ("raised", &self.raised),
            ("danger", &self.danger),
            ("on_danger", &self.on_danger),
            ("warning", &self.warning),
            ("good", &self.good),
            ("shadow", &self.shadow),
            ("glass_thin", &self.glass_thin),
            ("glass", &self.glass),
            ("glass_thick", &self.glass_thick),
            ("glass_app", &self.glass_app),
            ("glass_window", &self.glass_window),
            ("glass_menu", &self.glass_menu),
            ("island_accent", &self.island_accent),
            ("card_on_glass", &self.card_on_glass),
            ("glass_edge", &self.glass_edge),
            ("glass_line", &self.glass_line),
            ("control", &self.control),
            ("control_hover", &self.control_hover),
            ("track", &self.track),
            ("selection_inactive", &self.selection_inactive),
            ("veil", &self.veil),
            ("bubble", &self.bubble),
            ("bubble_line", &self.bubble_line),
            ("control_on", &self.control_on),
            ("knob", &self.knob),
            ("glow", &self.glow),
            ("heat", &self.heat),
            ("on_picture", &self.on_picture),
            ("dot_close", &self.dot_close),
            ("dot_minimize", &self.dot_minimize),
            ("dot_zoom", &self.dot_zoom),
            ("sys_red", &self.sys_red),
            ("sys_orange", &self.sys_orange),
            ("sys_yellow", &self.sys_yellow),
            ("sys_green", &self.sys_green),
            ("sys_mint", &self.sys_mint),
            ("sys_teal", &self.sys_teal),
            ("sys_cyan", &self.sys_cyan),
            ("sys_blue", &self.sys_blue),
            ("sys_indigo", &self.sys_indigo),
            ("sys_purple", &self.sys_purple),
            ("sys_pink", &self.sys_pink),
            ("sys_gray", &self.sys_gray),
            ("folder_back", &self.folder_back),
            ("folder_front", &self.folder_front),
            ("folder_edge", &self.folder_edge),
            ("paper", &self.paper),
            ("paper_ink", &self.paper_ink),
            ("paper_line", &self.paper_line),
            ("paper_rule", &self.paper_rule),
            ("paper_green", &self.paper_green),
            ("paper_leaf", &self.paper_leaf),
            ("paper_wash", &self.paper_wash),
            ("code_night", &self.code_night),
            ("code_ink", &self.code_ink),
            ("code_key", &self.code_key),
            ("code_text", &self.code_text),
            ("code_note", &self.code_note),
            ("drive_body", &self.drive_body),
            ("drive_shade", &self.drive_shade),
            ("drive_dark", &self.drive_dark),
            // Added tokens go last: `faded` takes the first token of a value.
            ("card", &self.card),
            ("dot_green", &self.dot_green),
            ("dot_orange", &self.dot_orange),
            ("dot_purple", &self.dot_purple),
            ("dot_blue", &self.dot_blue),
            ("dot_gray", &self.dot_gray),
            ("widget", &self.widget),
            ("cold", &self.cold),
            ("cloud", &self.cloud),
            ("on_event", &self.on_event),
            ("sun", &self.sun),
            ("alert", &self.alert),
            ("glass_shadow", &self.glass_shadow),
            ("paper_ink2", &self.paper_ink2),
            ("paper_fold", &self.paper_fold),
            ("paper_inside", &self.paper_inside),
        ];
        std::array::from_fn(|at| {
            shared.get(at).copied().unwrap_or_else(|| {
                let at = at - SHARED;
                if let Some(behind) = at.checked_sub(2 * MANOR.len()) {
                    return (BEHIND[behind], self.behind[behind].as_str());
                }
                let (name, island, _) = MANOR[at % MANOR.len()];
                let name = if at < MANOR.len() { name } else { island };
                (name, self.manor[at].as_str())
            })
        })
    }
}

/// The length variables as CSS custom properties on `:root`: radii, spacing on the 4 px grid, bar and row heights,
/// shadows, easing and durations. [`install`] puts them before every stylesheet, so a stylesheet says
/// `border-radius: var(--radius-panel)`. Linen's are what its surfaces use today (16 px panels, 8 px controls, a
/// 31 px bar), so moving a stylesheet onto `var()` changes nothing under Linen.
pub fn lengths(skin: Design) -> String {
    let (window, panel, card, control, dock, bar, panel_shadow, window_shadow) = match skin {
        Design::Linen => (
            "12px",
            "16px",
            "12px",
            "8px",
            "20px",
            "31px",
            "0 6px 22px rgba(0, 0, 0, 0.16)",
            "0 10px 30px rgba(0, 0, 0, 0.22)",
        ),
        Design::Frost => (
            "12px",
            "18px",
            "10px",
            "6px",
            "24px",
            "32px",
            "0 10px 32px rgba(0, 0, 0, 0.25)",
            "0 22px 70px rgba(0, 0, 0, 0.35)",
        ),
    };
    format!(
        ":root {{
  --radius-window: {window};
  --radius-sheet: 8px;
  --radius-panel: {panel};
  --radius-card: {card};
  --radius-control: {control};
  --radius-capsule: 999px;
  --radius-tiny: 2px;
  --radius-dock: {dock};
  --space-1: 4px;
  --space-2: 8px;
  --space-3: 12px;
  --space-4: 16px;
  --space-5: 20px;
  --space-6: 24px;
  --bar-height: {bar};
  --row-height: 28px;
  --menu-row: 22px;
  --shadow-panel: {panel_shadow};
  --shadow-window: {window_shadow};
  --ease: {ease};
  --ease-spring: cubic-bezier(0.34, 1.3, 0.64, 1);
  --dur-fast: {fast}ms;
  --dur: {standard}ms;
  --dur-spring: 300ms;
}}
",
        ease = crate::motion::EASE_CSS,
        fast = crate::motion::millis(crate::motion::FAST),
        standard = crate::motion::millis(crate::motion::STANDARD),
    )
}

fn channels(hex: &str) -> [f64; 3] {
    let hex = hex.trim_start_matches('#');
    let channel = |at: usize| {
        u8::from_str_radix(hex.get(at..at + 2).unwrap_or("00"), 16).map_or(0.0, f64::from)
    };
    [channel(0), channel(2), channel(4)]
}

/// A `#RRGGBB` colour's channels, from 0 to 1, for cairo.
pub fn rgb(hex: &str) -> [f64; 3] {
    channels(hex).map(|channel| channel / 255.0)
}

/// `amount` of `a` and the rest of `b`, as `#RRGGBB`.
pub fn mix(a: &str, b: &str, amount: f64) -> String {
    let (a, b) = (channels(a), channels(b));
    let mixed: Vec<String> = (0..3)
        .map(|index| {
            format!(
                "{:02X}",
                (a[index] * amount + b[index] * (1.0 - amount)).round() as u8
            )
        })
        .collect();
    format!("#{}", mixed.concat())
}

/// Whether `css` has a selector for the class `name`, and not for one that only starts like it.
fn uses_class(css: &str, name: &str) -> bool {
    let needle = format!(".{name}");
    css.match_indices(&needle).any(|(at, _)| {
        !css[at + needle.len()..]
            .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// A stylesheet adjusted for the theme: the chosen font where the Linen stack is named, font sizes scaled
/// for the text size, and the faint `alpha(@text, …)` lines and fills made stronger for more contrast. A
/// stylesheet that uses a `.display` class gets that class its `font-family` from [`Theme::display_stack`]: put
/// it on large labels (titles, the Spotlight field, the lock-screen clock) and leave their font to it.
pub fn adjust(css: &str, theme: &Theme) -> String {
    let css = css.replace("\"Geist\", \"Inter\", sans-serif", &theme.font_stack());
    let scale = theme.text_scale();
    let mut out = String::with_capacity(css.len());
    let mut rest = css.as_str();
    while let Some(at) = rest.find("font-size:") {
        let (before, after) = rest.split_at(at + "font-size:".len());
        out.push_str(before);
        let spaces = after.len() - after.trim_start().len();
        let digits = after[spaces..]
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(0);
        let number = &after[spaces..spaces + digits];
        match (
            number.parse::<f64>(),
            after[spaces + digits..].starts_with("px"),
        ) {
            (Ok(size), true) if (scale - 1.0).abs() > 0.001 => {
                out.push_str(&after[..spaces]);
                out.push_str(&format!("{}", (size * scale * 10.0).round() / 10.0));
            }
            _ => out.push_str(&after[..spaces + digits]),
        }
        rest = &after[spaces + digits..];
    }
    out.push_str(rest);
    if uses_class(&out, "display") {
        out.push_str(&format!(
            "\n.display {{ font-family: {}; }}\n",
            theme.display_stack()
        ));
    }
    if !theme.contrast {
        return out;
    }
    let mut boosted = String::with_capacity(out.len());
    let mut rest = out.as_str();
    while let Some(at) = rest.find("alpha(@text, ") {
        let (before, after) = rest.split_at(at + "alpha(@text, ".len());
        boosted.push_str(before);
        let end = after.find(')').unwrap_or(0);
        match after[..end].trim().parse::<f64>() {
            Ok(alpha) => boosted.push_str(&format!("{:.2}", (alpha * 1.8).min(1.0))),
            Err(_) => boosted.push_str(&after[..end]),
        }
        rest = &after[end..];
    }
    boosted.push_str(rest);
    boosted
}

/// What every stylesheet ends with while the look fades between light and dark: each colour eases to its new value
/// over [`crate::motion::STANDARD`], in every process at once, as GTK transitions the colours a reloaded stylesheet
/// changes. A widget whose own rule sets `transition` keeps its own.
pub fn fading_css() -> String {
    format!(
        "* {{ transition-property: color, background-color, border-color, outline-color, box-shadow; \
         transition-duration: {}ms; transition-timing-function: {}; }}\n",
        crate::motion::millis(crate::motion::STANDARD),
        crate::motion::EASE_CSS,
    )
}

/// `hex`, a token of the palette `to`, as it is `progress` (0 to 1, eased) of the way from the same token of `from`.
/// A colour that is no token of `to`, or not `#RRGGBB` in both, is `hex` as it is.
pub fn faded(hex: &str, from: &Palette, to: &Palette, progress: f64) -> String {
    let old = to
        .tokens()
        .iter()
        .zip(from.tokens())
        .find(|((_, new), _)| new.eq_ignore_ascii_case(hex))
        .map(|(_, (_, old))| old);
    match old {
        Some(old) if progress < 1.0 && old.starts_with('#') && hex.starts_with('#') => {
            mix(hex, old, progress.clamp(0.0, 1.0))
        }
        _ => hex.to_owned(),
    }
}

#[cfg(feature = "style")]
pub use style::{Look, install, look, now, on_change, on_fade, redraw_on_change, set_source};
#[cfg(feature = "style")]
pub(crate) use style::{Sheet, install_sheet};
#[cfg(all(test, feature = "style"))]
pub(crate) use style::{apply, fading, listeners, on_change_while, text};

#[cfg(feature = "style")]
mod style {
    //! The live part: every stylesheet a tool installs is rebuilt when `theme.toml` or the night flag changes.

    use std::cell::RefCell;
    use std::rc::Rc;

    use gtk::glib;
    use gtk::prelude::*;

    use super::{Palette, Theme, adjust, night_path};
    use crate::motion;

    /// The theme as it is now, with its palette worked out.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Look {
        pub theme: Theme,
        pub dark: bool,
        pub palette: Palette,
    }

    impl Look {
        fn now() -> Self {
            let theme = Theme::load();
            let dark = theme.dark();
            let palette = theme.palette();
            Self {
                theme,
                dark,
                palette,
            }
        }
    }

    type Listener = Rc<dyn Fn(&Look)>;

    #[derive(Default)]
    struct State {
        look: Option<Rc<Look>>,
        sheets: Vec<(gtk::CssProvider, &'static str, Sheet)>,
        /// Each with its number, so one tied to a widget can be let go of when the widget goes.
        listeners: Vec<(u64, Listener)>,
        /// The last listener's number.
        listened: u64,
        watch: Option<crate::watch::Watch>,
        /// A fade between light and dark under way, if one is.
        fade: Option<Fade>,
        /// Counts fades, so the end of one that another replaced does nothing.
        fades: u64,
    }

    /// A fade from one palette to the current one, started at `start` (monotonic microseconds).
    struct Fade {
        from: Rc<Palette>,
        start: i64,
    }

    impl Fade {
        /// How far it is, eased; 1 once it is over.
        fn progress(&self, now: i64) -> f64 {
            let length = motion::STANDARD.as_micros() as f64;
            motion::ease((now - self.start) as f64 / length)
        }
    }

    /// Whether the look is fading between light and dark now.
    pub(crate) fn fading() -> bool {
        STATE.with_borrow(|state| state.fade.is_some())
    }

    thread_local!(static STATE: RefCell<State> = RefCell::default());

    /// The current look, for colours drawn in code.
    pub fn look() -> Rc<Look> {
        STATE.with_borrow_mut(|state| {
            state
                .look
                .get_or_insert_with(|| Rc::new(Look::now()))
                .clone()
        })
    }

    /// Calls `changed` whenever the look changes (after the stylesheets are reloaded), for as long as the process
    /// runs.
    pub fn on_change(changed: impl Fn(&Look) + 'static) {
        listen(changed);
    }

    fn listen(changed: impl Fn(&Look) + 'static) -> u64 {
        STATE.with_borrow_mut(|state| {
            state.listened += 1;
            state.listeners.push((state.listened, Rc::new(changed)));
            state.listened
        })
    }

    /// Calls `changed` whenever the look changes, until `object` is gone: then the listener goes too, so a widget
    /// built and thrown away on every refresh leaves nothing behind.
    pub(crate) fn on_change_while(
        object: &impl IsA<glib::Object>,
        changed: impl Fn(&Look) + 'static,
    ) {
        let id = listen(changed);
        object.add_weak_ref_notify_local(move || {
            // Dropped once out of the state, in case dropping it lets go of a widget whose own listener goes too. The
            // state may be gone already at the thread's end.
            let gone = STATE
                .try_with(|state| {
                    let mut state = state.try_borrow_mut().ok()?;
                    let at = state
                        .listeners
                        .iter()
                        .position(|(listener, _)| *listener == id)?;
                    Some(state.listeners.remove(at))
                })
                .ok()
                .flatten();
            drop(gone);
        });
    }

    /// How many listeners there are, for the tests.
    #[cfg(test)]
    pub(crate) fn listeners() -> usize {
        STATE.with_borrow(|state| state.listeners.len())
    }

    /// Calls `step` when the look changes and, while light and dark fade into each other, on every frame of
    /// `widget`'s until the fade is over: the last call comes once it is, so [`now`] gives the new colours
    /// themselves. At rest nothing runs. The listener goes with the widget.
    pub fn on_fade(widget: &impl IsA<gtk::Widget>, step: impl Fn() + 'static) {
        let step = Rc::new(step);
        let weak = widget.downgrade();
        on_change_while(widget.upcast_ref::<gtk::Widget>(), move |_| {
            let Some(widget) = weak.upgrade() else {
                return;
            };
            step();
            if !fading() {
                return;
            }
            let step = step.clone();
            motion::drive(&widget, move |_| {
                step();
                fading()
            });
        });
    }

    /// Redraws `widget` when the look changes, for colours drawn in code; while light and dark fade into each
    /// other, on every frame until the fade is over, so that its [`set_source`] colours fade with the stylesheets.
    /// The listener goes with the widget.
    pub fn redraw_on_change(widget: &impl IsA<gtk::Widget>) {
        let weak = widget.downgrade();
        on_fade(widget, move || {
            if let Some(widget) = weak.upgrade() {
                widget.queue_draw();
            }
        });
    }

    /// `hex` as it is to be shown now: while light and dark fade into each other, a `#RRGGBB` token of the palette
    /// is as far between its old and new colour as the stylesheets are; otherwise, and for any other colour, `hex`.
    /// For colours that are not painted with cairo (a terminal's palette, a text tag), with [`on_fade`].
    pub fn now(hex: &str) -> String {
        STATE
            .with_borrow(|state| {
                let (fade, look) = (state.fade.as_ref()?, state.look.as_ref()?);
                let progress = fade.progress(glib::monotonic_time());
                Some(super::faded(hex, &fade.from, &look.palette, progress))
            })
            .unwrap_or_else(|| hex.to_owned())
    }

    /// Paints with a `#RRGGBB` token at `alpha`, or with one of the see-through `rgba()` tokens at `alpha` of its own.
    /// While light and dark fade into each other, a `#RRGGBB` token of the palette is painted as far between its old
    /// and new colour as the stylesheets are.
    pub fn set_source(cr: &gtk::cairo::Context, token: &str, alpha: f64) {
        let token = now(token);
        match token
            .starts_with("rgba(")
            .then(|| gtk::gdk::RGBA::parse(token.as_str()))
        {
            Some(Ok(colour)) => cr.set_source_rgba(
                colour.red().into(),
                colour.green().into(),
                colour.blue().into(),
                alpha * f64::from(colour.alpha()),
            ),
            _ => {
                let [r, g, b] = super::rgb(&token);
                cr.set_source_rgba(r, g, b, alpha);
            }
        }
    }

    /// Loads `css` for the whole display with the theme's tokens, and keeps it current. This is the shell's way
    /// (the bar, the dock, the launcher...); an app window loads its stylesheet with [`crate::app::install`], which
    /// adds the look's shared app sheet.
    pub fn install(css: &'static str) {
        install_sheet(css, Sheet::Shell);
    }

    /// Whose stylesheet it is: the shell's, or an app's, which gets the look's shared app sheet (`crate::app::sheet`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Sheet {
        Shell,
        App,
    }

    pub(crate) fn install_sheet(css: &'static str, sheet: Sheet) {
        let provider = gtk::CssProvider::new();
        let look = look();
        provider.load_from_string(&sheet_text(css, &look, sheet, fading()));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        prefer_dark(look.dark);
        animate(&look.theme);
        STATE.with_borrow_mut(|state| {
            state.sheets.push((provider, css, sheet));
            if state.watch.is_none() {
                let mut paths = crate::config::paths("theme");
                paths.push(night_path());
                state.watch = Some(crate::watch::files(&paths, reload));
            }
        });
    }

    /// What a provider is loaded with: the tokens, the length variables, the shared app sheet (for an app, under
    /// Frost), the window buttons and then `css`, all adjusted for the theme.
    pub(crate) fn text(css: &str, look: &Look, sheet: Sheet) -> String {
        let mut text = look.palette.gtk_css();
        text.push_str(&super::lengths(look.theme.design));
        if look.theme.reduce_motion {
            text.push_str("* { transition-duration: 0s; animation: none; }\n");
        }
        // The app sheet goes before the window buttons, so none of its button rules can reach the dots.
        if sheet == Sheet::App {
            text.push_str(&adjust(crate::app::sheet(look.theme.design), &look.theme));
        }
        text.push_str(&crate::chrome::css(look.theme.dots()));
        text.push_str(&adjust(css, &look.theme));
        text
    }

    /// [`text`], ending with [`super::fading_css`] while light and dark fade into each other.
    fn sheet_text(css: &str, look: &Look, sheet: Sheet, fading: bool) -> String {
        let mut text = text(css, look, sheet);
        if fading {
            text.push_str(&super::fading_css());
        }
        text
    }

    /// Reloads every stylesheet for the current look.
    fn reload_sheets(look: &Look, sheets: &[(gtk::CssProvider, &'static str, Sheet)]) {
        let fading = fading();
        for (provider, css, sheet) in sheets {
            provider.load_from_string(&sheet_text(css, look, *sheet, fading));
        }
    }

    /// Ends fade `which`, unless another took its place: the stylesheets lose their transitions again, so that a
    /// hover still changes colour as quickly as its own rules say.
    fn end_fade(which: u64) {
        let (look, sheets) = STATE.with_borrow_mut(|state| {
            if state.fades != which || state.fade.take().is_none() {
                return (None, Vec::new());
            }
            (state.look.clone(), state.sheets.clone())
        });
        if let Some(look) = look {
            reload_sheets(&look, &sheets);
        }
    }

    fn prefer_dark(dark: bool) {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(dark);
        }
    }

    /// GTK's own animations (Revealer, Stack, Popover) follow `reduce_motion` too, as [`crate::motion::enabled`]
    /// does.
    fn animate(theme: &Theme) {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(!theme.reduce_motion);
        }
    }

    fn reload() {
        apply(Look::now());
    }

    /// Makes `look` the current look: reloads every stylesheet and tells the listeners, unless it is the look
    /// already. `reload` calls it with what the files say; a test calls it with a look of its own.
    ///
    /// Between light and dark, with motion on, the change fades over [`motion::STANDARD`]: the stylesheets carry
    /// [`super::fading_css`] until it is over, and one timeout then reloads them without it. At rest nothing runs.
    pub(crate) fn apply(look: Look) {
        let look = Rc::new(look);
        animate(&look.theme);
        let moving = !look.theme.reduce_motion
            && gtk::Settings::default().is_none_or(|settings| settings.is_gtk_enable_animations());
        let (sheets, listeners, fade) = STATE.with_borrow_mut(|state| {
            if state.look.as_deref() == Some(&look) {
                return (Vec::new(), Vec::new(), None);
            }
            let before = state.look.replace(look.clone());
            let shown = !(state.sheets.is_empty() && state.listeners.is_empty());
            let mut fade = None;
            match before {
                Some(before) if before.dark != look.dark && moving && shown => {
                    state.fades += 1;
                    fade = Some(state.fades);
                    state.fade = Some(Fade {
                        from: Rc::new(before.palette.clone()),
                        start: glib::monotonic_time(),
                    });
                }
                _ if !moving => state.fade = None,
                _ => {}
            }
            (state.sheets.clone(), state.listeners.clone(), fade)
        });
        if sheets.is_empty() && listeners.is_empty() {
            return;
        }
        prefer_dark(look.dark);
        reload_sheets(&look, &sheets);
        if let Some(which) = fade {
            // A frame past the end, so the last frame of every transition is drawn first.
            let after = motion::STANDARD + std::time::Duration::from_millis(50);
            glib::timeout_add_local_once(after, move || end_fade(which));
        }
        for (_, listener) in listeners {
            listener(&look);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stylesheets_follow_the_theme() {
        let theme = Theme {
            text_size: 115,
            font: "Inter".into(),
            contrast: true,
            ..Theme::default()
        };
        let css = "window { font-family: \"Geist\", \"Inter\", sans-serif; font-size: 13px; border: 1px solid alpha(@text, 0.06); } .big { font-size:22px; }";
        assert_eq!(
            adjust(css, &theme),
            "window { font-family: \"Inter\", \"Geist\", sans-serif; font-size: 15px; border: 1px solid alpha(@text, 0.11); } .big { font-size:25.3px; }"
        );
        assert_eq!(adjust(css, &Theme::default()), css);
    }

    #[test]
    fn gtk_settings_keep_other_lines() {
        let keys = [
            ("gtk-application-prefer-dark-theme", "1".to_owned()),
            ("gtk-font-name", "Inter 13".to_owned()),
        ];
        assert_eq!(
            set_ini("", &keys),
            "[Settings]\ngtk-application-prefer-dark-theme=1\ngtk-font-name=Inter 13\n"
        );
        let text = "# mine\n[Settings]\ngtk-icon-theme-name=Adwaita\ngtk-font-name = Cantarell 11\n\n[Other]\na=b\n";
        assert_eq!(
            set_ini(text, &keys),
            "# mine\n[Settings]\ngtk-icon-theme-name=Adwaita\ngtk-font-name=Inter 13\ngtk-application-prefer-dark-theme=1\n\n[Other]\na=b\n"
        );
    }

    #[test]
    fn accents_mix_their_shades() {
        assert_eq!(mix("#000000", "#FFFFFF", 0.5), "#808080");
        let light = Palette::linen(false, "blue", false);
        assert_eq!(
            (light.accent.as_str(), light.on_accent.as_str()),
            ("#3D63E8", "#FFFFFF")
        );
        let dark = Palette::linen(true, "nonsense", false);
        assert_eq!(dark.accent, "#7FC1A1");
    }

    fn token<'a>(palette: &'a Palette, name: &str) -> &'a str {
        palette
            .tokens()
            .iter()
            .find(|(token, _)| *token == name)
            .unwrap_or_else(|| panic!("no token {name}"))
            .1
    }

    /// The alpha of an `rgba(r, g, b, a)` token.
    fn alpha_of(value: &str) -> f64 {
        let inner = value
            .strip_prefix("rgba(")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or_else(|| panic!("not an rgba: {value}"));
        inner.rsplit(',').next().unwrap().trim().parse().unwrap()
    }

    #[test]
    fn theme_keys_for_the_new_look() {
        let theme = Theme::default();
        assert_eq!(
            (theme.design, theme.blur, theme.controls),
            (Design::Linen, true, Controls::Dots)
        );
        assert!(!theme.window_blur, "app glass is off until it is asked for");
        let glass: Theme = toml::from_str("look = \"frost\"\nwindow_blur = true\n").unwrap();
        assert!(glass.window_blur);
        assert!(!theme.dots(), "Linen keeps its grey buttons by default");
        let theme: Theme =
            toml::from_str("look = \"frost\"\nblur = false\ncontrols = \"quiet\"\n").unwrap();
        assert_eq!(
            (theme.design, theme.blur, theme.controls),
            (Design::Frost, false, Controls::Quiet)
        );
        assert!(!theme.dots());
        let theme: Theme = toml::from_str("look = \"frost\"").unwrap();
        assert!(theme.dots());
        assert!(toml::from_str::<Theme>("look = \"aqua\"").is_err());
    }

    #[test]
    fn a_missing_accent_and_font_are_the_designs_own() {
        let linen = Theme::default();
        assert_eq!(
            (linen.accent.as_str(), linen.font.as_str()),
            ("sage", "Geist")
        );
        let frost: Theme = toml::from_str("look = \"frost\"").unwrap();
        assert_eq!(
            (frost.accent.as_str(), frost.font.as_str()),
            ("blue", "Inter")
        );
        assert_eq!(
            frost.palette().accent,
            "#0071ED",
            "blue, a shade deeper for white text"
        );
        // Said out loud, they stay: sage in Frost is green.
        let said: Theme =
            toml::from_str("look = \"frost\"\naccent = \"sage\"\nfont = \"Geist\"\n").unwrap();
        assert_eq!(
            (said.accent.as_str(), said.font.as_str()),
            ("sage", "Geist")
        );
        assert_eq!(said.palette().accent, "#2C6049");
        // An empty one is a missing one.
        let empty: Theme =
            toml::from_str("look = \"frost\"\naccent = \"\"\nfont = \" \"\n").unwrap();
        assert_eq!(
            (empty.accent.as_str(), empty.font.as_str()),
            ("blue", "Inter")
        );
        let linen: Theme = toml::from_str("theme = \"dark\"").unwrap();
        assert_eq!(linen.accent, "sage");
        assert!(toml::from_str::<Theme>("colour = \"red\"").is_err());
    }

    #[test]
    fn a_missing_wallpaper_is_the_designs_own() {
        assert_eq!(Theme::default().wallpaper, "linen");
        let frost: Theme = toml::from_str("look = \"frost\"").unwrap();
        assert_eq!(frost.wallpaper, "frost");
        let linen: Theme = toml::from_str("look = \"linen\"\ntheme = \"dark\"").unwrap();
        assert_eq!(linen.wallpaper, "linen");
        // Said out loud, it stays, a picture's path included.
        let said: Theme = toml::from_str("look = \"frost\"\nwallpaper = \"linen\"").unwrap();
        assert_eq!(said.wallpaper, "linen");
        let path: Theme =
            toml::from_str("look = \"frost\"\nwallpaper = \"/home/me/sea.png\"").unwrap();
        assert_eq!(path.wallpaper, "/home/me/sea.png");
        let other: Theme = toml::from_str("wallpaper = \"dusk\"").unwrap();
        assert_eq!(other.wallpaper, "dusk");
        // An empty one is a missing one.
        let empty: Theme = toml::from_str("look = \"frost\"\nwallpaper = \" \"").unwrap();
        assert_eq!(empty.wallpaper, "frost");
    }

    #[test]
    fn large_text_uses_inter_display() {
        let inter = Theme {
            font: "Inter".into(),
            ..Theme::default()
        };
        assert_eq!(inter.font_stack(), "\"Inter\", \"Geist\", sans-serif");
        assert_eq!(
            inter.display_stack(),
            "\"Inter Display\", \"Inter\", sans-serif"
        );
        let geist = Theme::default();
        assert_eq!(geist.display_stack(), geist.font_stack());
        let css = ".clock.display { font-size: 96px; }\n.displayed { color: red; }";
        assert_eq!(
            adjust(css, &inter),
            format!(
                "{css}\n.display {{ font-family: \"Inter Display\", \"Inter\", sans-serif; }}\n"
            )
        );
        assert_eq!(
            adjust(".displayed { color: red; }", &inter),
            ".displayed { color: red; }"
        );
        // Sizes scale for the display class as for any other.
        let big = Theme {
            text_size: 130,
            ..inter
        };
        assert!(adjust(css, &big).contains("font-size: 124.8px;"));
    }

    #[test]
    fn linen_gtk_css_is_what_it_always_was() {
        let old = "/* Written by Autark (theme.rs): Linen for libadwaita apps. Edits here are overwritten when the theme changes; delete the first line to keep your own. */
@define-color window_bg_color #FFFFFF;
@define-color window_fg_color #24221E;
@define-color view_bg_color #FFFFFF;
@define-color view_fg_color #24221E;
@define-color headerbar_bg_color #EFECE5;
@define-color headerbar_fg_color #24221E;
@define-color headerbar_backdrop_color #EFECE5;
@define-color headerbar_border_color #E2DDD3;
@define-color sidebar_bg_color #EFECE5;
@define-color sidebar_fg_color #24221E;
@define-color sidebar_backdrop_color #EFECE5;
@define-color card_bg_color #FBFAF7;
@define-color card_fg_color #24221E;
@define-color popover_bg_color #FBFAF7;
@define-color popover_fg_color #24221E;
@define-color dialog_bg_color #FBFAF7;
@define-color dialog_fg_color #24221E;
@define-color accent_bg_color #3F7A5F;
@define-color accent_fg_color #FFFFFF;
@define-color accent_color #336650;
@define-color destructive_bg_color #973E2F;
@define-color destructive_fg_color #FFFFFF;
@define-color error_bg_color #973E2F;
@define-color error_fg_color #FFFFFF;

windowcontrols:not(.autark-controls) button {
  min-width: 28px;
  min-height: 28px;
  margin: 0 0 0 2px;
  padding: 0;
  border: none;
  border-radius: 8px;
  box-shadow: none;
  background: none;
  color: #5A544D;
}

windowcontrols:not(.autark-controls) button:hover {
  background-color: alpha(#24221E, 0.08);
  color: #24221E;
}

windowcontrols:not(.autark-controls) button.close:hover {
  background-color: #973E2F;
  color: #FFFFFF;
}
";
        assert_eq!(gtk_css_text(&Theme::default()), old);
        // Frost with the quiet buttons keeps those rules too.
        let quiet = Theme {
            design: Design::Frost,
            controls: Controls::Quiet,
            ..Theme::default()
        };
        assert!(gtk_css_text(&quiet).ends_with("color: #FFFFFF;\n}\n"));
        let dots = gtk_css_text(&Theme {
            controls: Controls::Dots,
            ..quiet
        });
        assert!(!dots.contains("@define-color dot_close"));
        assert!(dots.contains("background-color: #EC6765;"));
        assert!(dots.contains("windowcontrols:not(.autark-controls) button.close {"));
        assert!(dots.ends_with("}\n"));
    }

    /// `gtk-4.0/gtk.css` is GTK's user stylesheet, read once as an app starts and above every stylesheet an app loads
    /// itself, so a token it defined (`@text` was one, for Frost's dots) would hold the colour of the moment the app
    /// started: after the auto theme flipped, the bar's and the widgets' text stayed dark on dark while their
    /// backgrounds followed.
    #[test]
    fn gtk_css_defines_none_of_the_names_autark_stylesheets_read() {
        for theme in [
            Theme::default(),
            Theme {
                design: Design::Frost,
                controls: Controls::Dots,
                ..Theme::default()
            },
            Theme {
                design: Design::Frost,
                controls: Controls::Quiet,
                ..Theme::default()
            },
        ] {
            let css = gtk_css_text(&theme);
            for (name, _) in theme.palette().tokens() {
                assert!(
                    !css.contains(&format!("@define-color {name} ")),
                    "gtk.css defines @{name}, which every Autark stylesheet reads: it would outlive a flip of the theme"
                );
                assert!(
                    !css.contains(&format!("@{name};")) && !css.contains(&format!("@{name},")),
                    "gtk.css uses @{name}, which it doesn't define for apps that aren't Autark's"
                );
            }
        }
    }

    #[test]
    fn the_look_picks_the_palette() {
        let linen = Theme::default();
        assert_eq!(linen.palette(), Palette::linen(false, "sage", false));
        let frost = Theme {
            design: Design::Frost,
            ..Theme::default()
        };
        assert_eq!(frost.palette(), Palette::frost(false, "sage", false, true));
        let glass = Theme {
            window_blur: true,
            ..frost.clone()
        };
        assert_eq!(
            glass.palette(),
            Palette::frost_with(false, "sage", false, true, true)
        );
        let opaque = Theme {
            blur: false,
            ..frost
        };
        assert_eq!(
            opaque.palette(),
            Palette::frost(false, "sage", false, false)
        );
    }

    #[test]
    fn frost_colours_follow_the_design() {
        let light = Palette::frost_with(false, "blue", false, true, true);
        let dark = Palette::frost_with(true, "blue", false, true, true);
        for (name, want_light, want_dark) in [
            ("ground", "#F2F4F3", "#1B2330"),
            ("surface", "#FCFCFB", "#151C27"),
            ("sidebar", "#F2F4F3", "#1B2330"),
            ("border", "#DDE2E0", "#2C3645"),
            ("text", "#17201D", "#F1F4F5"),
            ("text2", "#48554F", "#B9C4CF"),
            ("text3", "#5F5F63", "#A5A5AA"),
            ("heading", "#151E1B", "#F1F4F5"),
            ("faint", "#C7C7CC", "#48484A"),
            ("accent", "#0071ED", "#0975E3"),
            ("on_accent", "#FFFFFF", "#FFFFFF"),
            ("accent_text", "#0062CC", "#4DA3FF"),
            ("wall", "#D9DEE6", "#1C1C1E"),
            ("raised", "#F5F5F7", "#161D29"),
            ("danger", "#AB2528", "#FF9597"),
            ("on_danger", "#FFFFFF", "#1D1D1F"),
            ("warning", "#9B5600", "#FF9230"),
            ("good", "#1F7734", "#30D158"),
            ("shadow", "#000000", "#000000"),
            (
                "glass_thin",
                "rgba(255, 255, 255, 0.34)",
                "rgba(42, 64, 102, 0.28)",
            ),
            ("bar", "rgba(247, 249, 249, 0.57)", "rgba(19, 30, 53, 0.65)"),
            (
                "glass",
                "rgba(250, 251, 251, 0.57)",
                "rgba(27, 43, 74, 0.71)",
            ),
            (
                "glass_window",
                "rgba(247, 249, 249, 0.57)",
                "rgba(27, 43, 74, 0.71)",
            ),
            (
                "glass_menu",
                "rgba(250, 251, 251, 0.57)",
                "rgba(27, 43, 74, 0.71)",
            ),
            (
                "glass_thick",
                "rgba(236, 236, 236, 0.84)",
                "rgba(44, 44, 46, 0.84)",
            ),
            (
                "glass_app",
                "rgba(236, 236, 236, 0.95)",
                "rgba(27, 35, 48, 0.95)",
            ),
            (
                "card_on_glass",
                "rgba(255, 255, 255, 0.55)",
                "rgba(255, 255, 255, 0.04)",
            ),
            (
                "glass_edge",
                "rgba(255, 255, 255, 0.90)",
                "rgba(255, 255, 255, 0.42)",
            ),
            (
                "glass_line",
                "rgba(28, 42, 51, 0.12)",
                "rgba(0, 0, 0, 0.24)",
            ),
            ("island_accent", "#93CDB1", "#93CDB1"),
            ("control", "#E9EDEB", "#263041"),
            ("control_hover", "#DDE2E0", "#34415A"),
            ("track", "#D1D1D6", "#3C4860"),
            ("selection_inactive", "#DCDCDC", "#3A465C"),
            ("dot_close", "#EC6765", "#EC6765"),
            ("dot_minimize", "#F7CE46", "#F7CE46"),
            ("dot_zoom", "#65C466", "#65C466"),
            ("sys_red", "#FF383C", "#FF4245"),
            ("sys_orange", "#FF8D28", "#FF9230"),
            ("sys_yellow", "#FFCC00", "#FFD600"),
            ("sys_green", "#34C759", "#30D158"),
            ("sys_mint", "#00C8B3", "#00DAC3"),
            ("sys_teal", "#00C3D0", "#00D2E0"),
            ("sys_cyan", "#00C0E8", "#3CD3FE"),
            ("sys_blue", "#0088FF", "#0091FF"),
            ("sys_indigo", "#6155F5", "#6D7CFF"),
            ("sys_purple", "#CB30E0", "#DB34F2"),
            ("sys_pink", "#FF2D55", "#FF375F"),
            ("sys_gray", "#8E8E93", "#8E8E93"),
        ] {
            assert_eq!(token(&light, name), want_light, "{name}, light");
            assert_eq!(token(&dark, name), want_dark, "{name}, dark");
        }
        // The soft accent shade is mixed from the surface, as Linen does it.
        assert_eq!(light.accent_soft, mix("#007AFF", "#FCFCFB", 0.16));
        assert_eq!(dark.accent_soft, mix("#0A84FF", "#151C27", 0.22));
    }

    #[test]
    fn frost_accents_map_across() {
        let accent = |dark, name| Palette::frost(dark, name, false, true).accent;
        for (linen, frost) in [
            ("sage", "green"),
            ("teal", "teal"),
            ("plum", "purple"),
            ("coral", "red"),
            ("stone", "graphite"),
            ("blue", "blue"),
        ] {
            assert_eq!(accent(false, linen), accent(false, frost), "{linen}");
            assert_eq!(accent(true, linen), accent(true, frost), "{linen}");
        }
        // Light accents keep their colour and get dark text; the ones white nearly reads on are a shade deeper.
        assert_eq!(accent(false, "orange"), "#FF8D28");
        assert_eq!(accent(false, "yellow"), "#FFCC00");
        assert_eq!(accent(true, "pink"), "#DE3053");
        assert_eq!(
            accent(false, "nonsense"),
            "#0071ED",
            "Frost's own default is blue"
        );
        // Yellow is too light for white text.
        assert_eq!(
            Palette::frost(false, "yellow", false, true).on_accent,
            "#1D1D1F"
        );
    }

    #[test]
    fn glass_blurs_only_when_translucent_enough() {
        const SHELL: [&str; 4] = ["glass_thin", "glass", "glass_thick", "bar"];
        const PANES: [&str; 2] = ["glass_window", "glass_menu"];
        for dark in [false, true] {
            let glass = Palette::frost_with(dark, "blue", false, true, true);
            for name in SHELL.iter().chain(&PANES) {
                let alpha = alpha_of(token(&glass, name));
                assert!(alpha >= 0.26, "{name} is {alpha}: too clear to blur well");
                assert!(alpha < 0.9, "{name} is {alpha}: nothing to see through");
            }
            // No blur: near-opaque, so text stays readable. More contrast: at least 0.92.
            let opaque = Palette::frost_with(dark, "blue", false, false, true);
            let contrast = Palette::frost_with(dark, "blue", true, true, true);
            for name in SHELL {
                assert_eq!(alpha_of(token(&opaque, name)), 0.94, "{name}");
                assert!(alpha_of(token(&contrast, name)) >= 0.92, "{name}");
            }
            // The window frame and the menus stay near-solid unless app windows are blurred, the more so at night.
            let off = Palette::frost(dark, "blue", false, true);
            let floor = if dark { 0.95 } else { 0.94 };
            for name in PANES {
                for palette in [&off, &opaque, &contrast] {
                    assert_eq!(alpha_of(token(palette, name)), floor, "{name}");
                }
            }
            // ...and nothing else changes with that key.
            for name in SHELL {
                assert_eq!(token(&off, name), token(&glass, name), "{name}");
            }
            // The tint stays whatever the alpha.
            assert_eq!(
                token(&opaque, "glass").rsplit_once(',').unwrap().0,
                token(&glass, "glass").rsplit_once(',').unwrap().0
            );
        }
    }

    /// The colour of an `rgba(r, g, b, a)` or `#RRGGBB` token as painted over `under`.
    fn painted(value: &str, under: [f64; 3]) -> [f64; 3] {
        if value.starts_with('#') {
            return channels(value);
        }
        let parts: Vec<f64> = value
            .strip_prefix("rgba(")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or_else(|| panic!("not a colour: {value}"))
            .split(',')
            .map(|part| part.trim().parse().unwrap())
            .collect();
        std::array::from_fn(|at| parts[at] * parts[3] + under[at] * (1.0 - parts[3]))
    }

    /// WCAG's contrast ratio between two colours in sRGB channels.
    fn ratio(a: [f64; 3], b: [f64; 3]) -> f64 {
        let luminance = |colour: [f64; 3]| {
            let [r, g, b] = colour.map(|channel| {
                let c = channel / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// What sits on what in the app sheet is seen: a hovered or picked menu row on the menu's fill, as it is with
    /// `window_blur` off, and at night a field on a card.
    #[test]
    fn a_hovered_menu_row_and_a_field_on_a_card_are_seen() {
        let sheet = include_str!("app.css");
        for rule in [
            "popover.menu modelbutton:hover {\n  background-color: @control_hover;",
            "dropdown popover listview row:hover,\ndropdown popover listview row:selected {\n  background-color: @control_hover;",
        ] {
            assert!(sheet.contains(rule), "no rule: {rule}");
        }
        for dark in [false, true] {
            let p = Palette::frost(dark, "blue", false, true);
            for under in [[0.0; 3], [255.0; 3]] {
                let menu = painted(&p.glass_menu, under);
                let got = ratio(painted(&p.control_hover, menu), menu);
                assert!(
                    got >= 1.1,
                    "a hovered row is {got:.2}:1 on the menu (dark {dark})"
                );
            }
        }
        let night = Palette::frost(true, "blue", false, true);
        let got = contrast_ratio(&night.control, &night.raised);
        assert!(got >= 1.25, "a field on a card is {got:.2}:1");
    }

    /// App glass ships off: until `window_blur` says the compositor blurs app windows and popups, what is behind them
    /// is sharp, so their fills are checked bare, over the two ends of what can be there: black and white. Any other
    /// content lies between them. With it on the fills are the design's, and the main ink still reads over both.
    #[test]
    fn frost_app_text_reads_over_unblurred_content() {
        const BACKDROPS: [[f64; 3]; 2] = [[0.0; 3], [255.0; 3]];
        // The sidebar's section labels, as `app.css` colours them.
        const LABEL: f64 = 0.8;
        assert!(include_str!("app.css").contains(&format!(
            ".app-sidebar .app-section {{\n  color: alpha(@text, {LABEL});"
        )));
        let reads = |p: &Palette, fill: [f64; 3], name: &str, case: &str| {
            // Text bare, on a hovered row or button, and on a hovered menu row or a card.
            for (what, ground) in [
                ("", fill),
                (" on a hovered row", painted(&p.control, fill)),
                (" on a hovered button", painted(&p.control_hover, fill)),
                (" on a card", painted(&p.card_on_glass, fill)),
            ] {
                for (ink, text) in [("text", &p.text), ("heading", &p.heading)] {
                    let got = ratio(channels(text), ground);
                    assert!(got >= 4.5, "{ink}{what} on {name} is {got:.2}:1 ({case})");
                }
            }
        };
        for dark in [false, true] {
            for (accent, ..) in FROST_ACCENTS {
                for (contrast, blur, window_blur) in [
                    (false, true, false),
                    (true, true, false),
                    (false, false, false),
                    (true, false, false),
                    (true, true, true),
                    (false, false, true),
                    (true, false, true),
                ] {
                    let p = Palette::frost_with(dark, accent, contrast, blur, window_blur);
                    let case = format!(
                        "dark {dark}, {accent}, contrast {contrast}, blur {blur}, window_blur {window_blur}"
                    );
                    let floor = if dark { 0.95 } else { 0.94 };
                    for name in ["glass_window", "glass_menu", "glass_app"] {
                        let value = token(&p, name);
                        assert!(alpha_of(value) >= floor, "{name} is {value} ({case})");
                        let glass = BACKDROPS.map(|under| painted(value, under));
                        // What is behind shows as no more than a faint texture: its own black and white text ends up
                        // this close together. Text behind is read at a lower ratio on a light fill than on a dark one.
                        let ghost = ratio(glass[0], glass[1]);
                        let most = if dark { 1.20 } else { 1.15 };
                        assert!(
                            ghost <= most,
                            "what is behind {name} shows at {ghost:.2}:1 ({case})"
                        );
                        for fill in glass {
                            reads(&p, fill, name, &case);
                            let got = ratio(painted(&rgba(&p.text, LABEL), fill), fill);
                            assert!(got >= 4.5, "section label is {got:.2}:1 ({case})");
                            // For the rows apps draw in it.
                            let got = ratio(channels(&p.text2), fill);
                            assert!(got >= 4.5, "text2 is {got:.2}:1 ({case})");
                        }
                    }
                    // The shell's thinner fills: their main text holds too, blurred or not.
                    for (name, shell) in [("glass", &p.glass), ("glass_thick", &p.glass_thick)] {
                        for under in BACKDROPS {
                            reads(&p, painted(shell, under), name, &case);
                        }
                    }
                }
                let p = Palette::frost_with(dark, accent, false, true, true);
                let case = format!("dark {dark}, {accent}, app glass on");
                for (name, table) in [
                    ("glass_window", if dark { 0.71 } else { 0.57 }),
                    ("glass_menu", if dark { 0.71 } else { 0.57 }),
                ] {
                    let value = token(&p, name);
                    assert_eq!(alpha_of(value), table, "{name} ({case})");
                    for under in BACKDROPS {
                        reads(&p, painted(value, under), name, &case);
                    }
                }
                assert!(
                    p.surface.starts_with('#'),
                    "content is solid: {}",
                    p.surface
                );
            }
        }
    }

    /// A notification card is `surface` at 0.92 and may lie over something black; the day's accent words are on it.
    /// The day's heading is also the Terminal's text, which stands 3:1 off its sets' coloured backgrounds only if it is
    /// no lighter than this.
    #[test]
    fn frost_accent_words_and_headings_are_dark_enough_by_day() {
        for (name, ..) in FROST_ACCENTS {
            let palette = Palette::frost(false, name, false, true);
            let card = mix(&palette.surface, "#000000", 0.92);
            let ratio = contrast_ratio(&palette.accent_text, &card);
            assert!(
                ratio >= 4.5,
                "{name}: {} on {card} is {ratio:.2}",
                palette.accent_text
            );
        }
        let heading = Palette::frost(false, "blue", false, true).heading;
        assert!(contrast_ratio(&heading, "#FFFFFF") >= contrast_ratio("#1D1D1F", "#FFFFFF"));
    }

    /// The accent the design draws selected rows in: a deep green with white words by day, a mint with near-black ones
    /// by night.
    #[test]
    fn frost_green_is_the_designs_selected_row() {
        for name in ["green", "sage"] {
            let day = Palette::frost(false, name, false, true);
            assert_eq!(
                (day.accent.as_str(), day.on_accent.as_str()),
                ("#2C6049", "#FFFFFF")
            );
            let night = Palette::frost(true, name, false, true);
            assert_eq!(
                (night.accent.as_str(), night.on_accent.as_str()),
                ("#93CDB1", "#0D1D17")
            );
        }
    }

    #[test]
    fn frost_contrast_raises_the_quiet_greys() {
        let plain = Palette::frost(false, "blue", false, true);
        let more = Palette::frost(false, "blue", true, true);
        assert_ne!(more.text2, plain.text2);
        assert_ne!(more.text3, plain.text3);
        assert_ne!(more.border, plain.border);
        assert_ne!(more.faint, plain.faint);
    }

    /// Every look, light and dark, every accent of either palette, with and without more contrast: text reads at
    /// 4.5:1 on the grounds it sits on, and on the accent (a primary button) and its soft shade.
    #[test]
    fn text_reads_at_4_5_in_every_look_mode_and_accent() {
        const WANTED: f64 = 4.5;
        let accents: Vec<&str> = ACCENTS
            .iter()
            .map(|a| a.0)
            .chain(FROST_ACCENTS.iter().map(|a| a.0))
            .collect();
        let mut failures = Vec::new();
        let mut rings = Vec::new();
        for design in [Design::Linen, Design::Frost] {
            for mode in [Mode::Light, Mode::Dark] {
                for accent in &accents {
                    for contrast in [false, true] {
                        let theme = Theme {
                            design,
                            theme: mode,
                            accent: (*accent).into(),
                            contrast,
                            ..Theme::default()
                        };
                        let p = theme.palette();
                        let mut check = |what: &str, fg: &str, bg: &str| {
                            let ratio = contrast_ratio(fg, bg);
                            if ratio < WANTED {
                                failures.push(format!(
                                    "{design:?} {mode:?} {accent} contrast={contrast}: {what} {fg} on {bg} is {ratio:.2}"
                                ));
                            }
                        };
                        for (ground_name, ground) in [
                            ("ground", &p.ground),
                            ("surface", &p.surface),
                            ("sidebar", &p.sidebar),
                            ("raised", &p.raised),
                        ] {
                            for (name, text) in [
                                ("text", &p.text),
                                ("text2", &p.text2),
                                ("text3", &p.text3),
                                ("heading", &p.heading),
                                ("danger", &p.danger),
                                ("warning", &p.warning),
                                ("good", &p.good),
                                ("accent_text", &p.accent_text),
                            ] {
                                check(&format!("{name} on {ground_name}"), text, ground);
                            }
                        }
                        check("on_accent on accent", &p.on_accent, &p.accent);
                        check("on_danger on danger", &p.on_danger, &p.danger);
                        // A question's buttons rest on `track` and go a tenth toward the ink under the pointer
                        // (app.css).
                        for (ground_name, ground) in [
                            ("ground", &p.ground),
                            ("surface", &p.surface),
                            ("raised", &p.raised),
                        ] {
                            let rest = over(&p.track, ground);
                            let hover = mix(&p.text, &rest, 0.1);
                            check(&format!("text on track over {ground_name}"), &p.text, &rest);
                            check(
                                &format!("text on a hovered track over {ground_name}"),
                                &p.text,
                                &hover,
                            );
                        }
                        // A button's fill is translucent (Linen, Frost light) or opaque (Frost dark): what the
                        // text sits on is the fill over each ground. Text on a button is text, text2 or danger
                        // (.destructive); text3 is the placeholder in a field, which has the resting fill.
                        for (ground_name, ground) in [
                            ("ground", &p.ground),
                            ("surface", &p.surface),
                            ("sidebar", &p.sidebar),
                            ("raised", &p.raised),
                        ] {
                            for (fill_name, fill) in
                                [("control", &p.control), ("control_hover", &p.control_hover)]
                            {
                                let under = over(fill, ground);
                                let mut greys = vec![
                                    ("text", &p.text),
                                    ("text2", &p.text2),
                                    ("danger", &p.danger),
                                ];
                                if fill_name == "control" {
                                    greys.push(("text3", &p.text3));
                                }
                                for (name, text) in greys {
                                    check(
                                        &format!("{name} on {fill_name} over {ground_name}"),
                                        text,
                                        &under,
                                    );
                                }
                            }
                            // The focus ring (accent_text, see app.css) against what it is drawn on: 3:1.
                            let ring = contrast_ratio(&p.accent_text, ground);
                            if ring < 3.0 {
                                rings.push(format!(
                                    "{design:?} {mode:?} {accent} contrast={contrast}: focus ring {} on {ground_name} is {ring:.2}",
                                    p.accent_text
                                ));
                            }
                        }
                        check("accent_text on accent_soft", &p.accent_text, &p.accent_soft);
                    }
                }
            }
        }
        failures.extend(rings);
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// A fill (`#RRGGBB` or `rgba(r, g, b, a)`) over an opaque ground, as `#RRGGBB`.
    fn over(fill: &str, ground: &str) -> String {
        match fill.strip_prefix("rgba(") {
            None => fill.to_owned(),
            Some(rest) => {
                let parts: Vec<f64> = rest
                    .trim_end_matches(')')
                    .split(',')
                    .map(|part| part.trim().parse().unwrap())
                    .collect();
                let hex = format!(
                    "#{:02X}{:02X}{:02X}",
                    parts[0] as u8, parts[1] as u8, parts[2] as u8
                );
                mix(&hex, ground, parts[3])
            }
        }
    }

    #[test]
    fn a_translucent_fill_is_laid_over_its_ground() {
        assert_eq!(over("#434343", "#FFFFFF"), "#434343");
        assert_eq!(over("rgba(0, 0, 0, 0.50)", "#FFFFFF"), "#808080");
    }

    /// The focus ring is `accent_text`, not the accent: a light accent (yellow, green) is under 3:1 on white.
    #[test]
    fn the_focus_ring_is_drawn_in_the_text_shade_of_the_accent() {
        let sheet = include_str!("app.css");
        let ring = "box-shadow: 0 0 0 2px @accent_text;";
        for selector in ["\nentry:focus-within {", "entry.app-search:focus-within,"] {
            let at = sheet
                .find(selector)
                .unwrap_or_else(|| panic!("no rule {selector}"));
            let rest = &sheet[at..];
            assert!(rest[..rest.find('}').unwrap()].contains(ring), "{selector}");
        }
        let yellow = Palette::frost(false, "yellow", false, true);
        assert!(
            contrast_ratio(&yellow.accent, &yellow.surface) < 3.0,
            "the accent itself would not do"
        );
        assert!(contrast_ratio(&yellow.accent_text, &yellow.surface) >= 3.0);
    }

    #[test]
    fn contrast_ratio_is_wcag() {
        assert!((contrast_ratio("#000000", "#FFFFFF") - 21.0).abs() < 1e-9);
        assert!((contrast_ratio("#FFFFFF", "#FFFFFF") - 1.0).abs() < 1e-9);
        // The case from the field: white on Apple's green.
        assert!((contrast_ratio("#34C759", "#FFFFFF") - 2.22).abs() < 0.01);
    }

    /// Light accents get dark text, not white; a nearly-readable one gets a deeper fill; the rest stay as they are.
    #[test]
    fn a_light_accent_gets_dark_text_and_a_pale_blue_a_deeper_fill() {
        let yellow = Palette::frost(false, "yellow", false, true);
        assert_eq!(yellow.accent, "#FFCC00", "the yellow is the yellow");
        assert_eq!(yellow.on_accent, "#1D1D1F");
        let blue = Palette::frost(false, "blue", false, true);
        assert_eq!(blue.on_accent, "#FFFFFF");
        assert_ne!(blue.accent, "#007AFF", "a shade deeper for white text");
        assert!(contrast_ratio(&blue.accent, "#FFFFFF") >= 4.5);
        let sage = Palette::linen(false, "sage", false);
        assert_eq!(sage.accent, "#3F7A5F", "Linen's already read");
    }

    /// The app sheet's disk bars: the accent, amber (`high`, from 80 %) and red (`full`, from 90 %).
    #[test]
    fn the_app_sheet_draws_a_level_bar_in_the_accent_amber_and_red() {
        let sheet = include_str!("levelbar.css");
        let block = |class: &str| {
            let selector = format!("window.autark-app levelbar block{class},");
            let at = sheet
                .find(&selector)
                .unwrap_or_else(|| panic!("no rule for {class}"));
            let rest = &sheet[at..];
            rest[..rest.find('}').unwrap()].to_owned()
        };
        assert!(block(".filled").contains("background-color: @accent;"));
        assert!(block(".filled.high").contains("background-color: @warning;"));
        assert!(block(".filled.full").contains("background-color: @sys_red;"));
        assert!(block(".empty").contains("alpha(@text, 0.32)"));
    }

    /// G26 and V11: a focused search field shows the accent ring, and a row with a note has room above and below.
    #[test]
    fn a_focused_search_shows_its_ring_and_a_row_has_room() {
        let sheet = include_str!("app.css");
        let rule = |selector: &str| {
            let at = sheet
                .find(selector)
                .unwrap_or_else(|| panic!("no rule {selector}"));
            let rest = &sheet[at..];
            rest[..rest.find('}').unwrap()].to_owned()
        };
        let focused = rule("entry.app-search:focus-within,");
        assert!(
            focused.contains("box-shadow: 0 0 0 2px @accent_text;"),
            "{focused}"
        );
        assert!(!focused.contains("box-shadow: none"));
        // 28 px of content and 8 above and below is the 44 px a row had; min-height 44 would make it 60.
        for selector in [".app-group > .app-row {", "\n.app-row {"] {
            let row = rule(selector);
            assert!(row.contains("min-height: 28px;"), "{row}");
            assert!(
                row.contains("padding: var(--space-2) var(--space-4);"),
                "{row}"
            );
        }
        // GTK's search field is an `entry` with the class `search` (there is no `searchentry` node).
        assert!(!sheet.contains("searchentry"));
        assert!(sheet.contains("window.autark-app entry.search:focus-within"));
    }

    #[test]
    fn linen_keeps_its_values_and_gives_the_new_tokens() {
        let light = Palette::linen(false, "sage", false);
        let dark = Palette::linen(true, "sage", false);
        // Unchanged.
        assert_eq!(light.surface, "#FFFFFF");
        assert_eq!(light.bar, "rgba(255, 253, 249, 0.75)");
        assert_eq!(dark.bar, "rgba(38, 36, 31, 0.78)");
        assert_eq!(dark.accent_text, mix("#7FC1A1", "#FFFFFF", 0.82));
        // New: the Linen values the design lists, so shared CSS works in both looks.
        assert_eq!(token(&light, "glass_thin"), light.bar);
        assert_eq!(token(&light, "glass"), "rgba(255, 255, 255, 0.94)");
        assert_eq!(token(&dark, "glass"), "rgba(38, 36, 31, 0.94)");
        assert_eq!(token(&light, "glass_thick"), "rgba(239, 236, 229, 0.94)");
        assert_eq!(token(&light, "card_on_glass"), light.raised);
        assert_eq!(token(&light, "glass_edge"), "transparent");
        assert_eq!(token(&light, "glass_line"), "rgba(36, 34, 30, 0.10)");
        assert_eq!(token(&light, "control"), "rgba(36, 34, 30, 0.06)");
        assert_eq!(token(&light, "control_hover"), "rgba(36, 34, 30, 0.12)");
        assert_eq!(token(&light, "track"), "rgba(36, 34, 30, 0.12)");
        assert_eq!(
            token(&light, "selection_inactive"),
            "rgba(36, 34, 30, 0.08)"
        );
        // The system colours are the same in both looks.
        let frost = Palette::frost(false, "sage", false, true);
        for (name, _) in light
            .tokens()
            .iter()
            .filter(|(name, _)| name.starts_with("sys_"))
        {
            assert_eq!(token(&light, name), token(&frost, name));
        }
        assert_eq!(token(&light, "dot_close"), "#EC6765");
    }

    /// Linen's app and shell surfaces look as they did when they move onto the pane tokens.
    #[test]
    fn linens_pane_tokens_are_its_own_fills() {
        for dark in [false, true] {
            let linen = Palette::linen(dark, "sage", false);
            assert_eq!(token(&linen, "glass_window"), token(&linen, "glass_app"));
            assert_eq!(token(&linen, "glass_menu"), token(&linen, "glass"));
            assert_eq!(token(&linen, "island_accent"), linen.accent);
        }
    }

    #[test]
    fn the_manor_colours_read_on_their_cards_and_the_island_keeps_the_dark_ones() {
        let light = Palette::frost(false, "blue", false, true);
        let dark = Palette::frost(true, "blue", false, true);
        for (design, look) in [(Design::Linen, 2), (Design::Frost, 0)] {
            for night in [false, true] {
                let theme = Theme {
                    design,
                    theme: if night { Mode::Dark } else { Mode::Light },
                    ..Theme::default()
                };
                let palette = theme.palette();
                let tokens = palette.tokens();
                let token = |name: &str| {
                    tokens
                        .iter()
                        .find(|(token, _)| *token == name)
                        .unwrap_or_else(|| panic!("no {name}"))
                        .1
                        .to_owned()
                };
                // The card is nearly opaque: what reads on it must read over anything behind it.
                let written = MANOR[0].2[look + usize::from(night)];
                let alpha = f64::from(u8::from_str_radix(&written[7..], 16).unwrap()) / 255.0;
                let wall = if design == Design::Linen {
                    palette.wall.clone()
                } else {
                    "#808080".to_owned()
                };
                let cards =
                    ["#000000", "#FFFFFF", &wall].map(|under| mix(&written[..7], under, alpha));
                let text = [
                    "manor_text",
                    "manor_text2",
                    "manor_time",
                    "cat_calendar",
                    "cat_chores",
                    "cat_food",
                    "cat_power",
                    "cat_money",
                    "cat_alert",
                ];
                let mut pairs = Vec::new();
                for name in text {
                    pairs.extend(cards.iter().map(|card| (token(name), card.clone())));
                    pairs.push((token(&format!("island_{name}")), token("island_manor_tile")));
                }
                for (on, fill) in [
                    ("manor_text2", "manor_chip"),
                    ("cat_calendar_ink", "cat_calendar"),
                    ("cat_solid_ink", "cat_power_solid"),
                    ("cat_solid_ink", "cat_alert_solid"),
                    ("manor_switch_ink", "manor_switch"),
                ] {
                    pairs.push((token(on), token(fill)));
                }
                for (text, ground) in pairs {
                    let ratio = contrast_ratio(&text, &ground);
                    assert!(
                        ratio >= 4.5,
                        "{design:?} night {night}: {text} on {ground} is {ratio:.2}"
                    );
                }
            }
        }
        assert_eq!(light.manor[20..], dark.manor[20..]);
        assert_eq!(light.manor[20..], dark.manor[..20]);
        assert_ne!(light.manor[..20], dark.manor[..20]);
    }

    /// Every colour a shipped scene is drawn with.
    fn scene_colours() -> Vec<&'static str> {
        use crate::wallpaper::{Art, FROST_DARK, LINEN_DARK, SCENES};
        SCENES
            .iter()
            .chain([&LINEN_DARK, &FROST_DARK])
            .flat_map(|scene| match scene.art {
                Art::Hills {
                    sky,
                    band,
                    sun,
                    hills,
                } => [sky, band, sun].into_iter().chain(hills).collect(),
                Art::Fields {
                    top,
                    bottom,
                    fields,
                    sweep,
                } => [top, bottom, sweep.from, sweep.to]
                    .into_iter()
                    .chain(fields.iter().map(|field| field.colour))
                    .collect::<Vec<_>>(),
            })
            .collect()
    }

    /// What lies on a page's picture (the wallpaper under the veil) reads, plain and in a bubble: over every colour of
    /// every scene, and over black and white, which bound any photo.
    #[test]
    fn what_lies_on_a_picture_reads_in_both_looks() {
        for design in [Design::Linen, Design::Frost] {
            for dark in [false, true] {
                let theme = Theme {
                    design,
                    theme: if dark { Mode::Dark } else { Mode::Light },
                    ..Theme::default()
                };
                let palette = theme.palette();
                let token = |name| token(&palette, name);
                for colour in scene_colours().into_iter().chain(["#000000", "#FFFFFF"]) {
                    let ground = over(token("veil"), colour);
                    let bubble = over(token("bubble"), &ground);
                    for (ink, under, least) in [
                        ("on_picture", &ground, 4.5),
                        ("text", &bubble, 4.5),
                        // A large figure, which is written on a bubble only.
                        ("heat", &bubble, 3.0),
                    ] {
                        let ratio = contrast_ratio(token(ink), under);
                        assert!(
                            ratio >= least,
                            "{design:?} dark {dark}: {ink} on {under}, over {colour}, is {ratio:.2}"
                        );
                    }
                }
                // The choice that is on, in a segmented control.
                let on = over(token("control_on"), &palette.surface);
                assert!(
                    contrast_ratio(&palette.text, &on) >= 4.5,
                    "{design:?} dark {dark}: {on}"
                );
            }
        }
    }

    /// Each look and mode, with the look's own wallpaper.
    fn own_looks() -> impl Iterator<Item = (Theme, Palette)> {
        [(Design::Linen, "linen"), (Design::Frost, "frost")]
            .into_iter()
            .flat_map(|(design, wallpaper)| {
                [Mode::Light, Mode::Dark].map(|theme| {
                    let theme = Theme {
                        design,
                        theme,
                        wallpaper: wallpaper.into(),
                        ..Theme::default()
                    };
                    let palette = theme.palette();
                    (theme, palette)
                })
            })
    }

    /// The desktop widgets' tokens are the design's: a card's own glass, and what every colour becomes while a window
    /// is in front.
    #[test]
    fn widgets_have_the_designs_tokens_in_front_and_behind() {
        let day = Palette::frost(false, "green", false, true);
        let night = Palette::frost(true, "green", false, true);
        for (name, light, dark) in [
            (
                "widget",
                "rgba(252, 252, 251, 0.92)",
                "rgba(21, 28, 39, 0.90)",
            ),
            ("cold", "#DCEAF6", "#22344C"),
            ("cloud", "rgba(255, 255, 255, 0.95)", "#C9D4E4"),
            ("on_event", "#FFFFFF", "#0B1524"),
            ("sun", "#F2A33A", "#FFD08A"),
            ("alert", "#FCEDE6", "#3A2A2B"),
            ("glass_shadow", "rgba(0, 0, 0, 0.25)", "rgba(0, 0, 0, 0.35)"),
            (
                "behind_widget",
                "rgba(247, 249, 249, 0.45)",
                "rgba(27, 43, 74, 0.50)",
            ),
            ("behind_surface", "transparent", "transparent"),
            (
                "behind_border",
                "rgba(23, 32, 29, 0.18)",
                "rgba(241, 244, 245, 0.18)",
            ),
            ("behind_text", "#17201D", "#F1F4F5"),
            ("behind_text2", "#17201D", "#F1F4F5"),
            (
                "behind_accent",
                "rgba(23, 32, 29, 0.75)",
                "rgba(241, 244, 245, 0.75)",
            ),
            ("behind_on_accent", "#FFFFFF", "#151C27"),
            (
                "behind_accent_soft",
                "rgba(23, 32, 29, 0.08)",
                "rgba(241, 244, 245, 0.10)",
            ),
            ("behind_accent_text", "#17201D", "#F1F4F5"),
            (
                "behind_glass_edge",
                "rgba(255, 255, 255, 0.60)",
                "rgba(255, 255, 255, 0.24)",
            ),
            (
                "behind_glass_line",
                "rgba(28, 42, 51, 0.08)",
                "rgba(0, 0, 0, 0.18)",
            ),
            ("behind_glass_shadow", "transparent", "transparent"),
            (
                "behind_control",
                "rgba(23, 32, 29, 0.09)",
                "rgba(241, 244, 245, 0.12)",
            ),
            (
                "behind_track",
                "rgba(23, 32, 29, 0.18)",
                "rgba(241, 244, 245, 0.18)",
            ),
            ("behind_knob", "#FFFFFF", "#151C27"),
            (
                "behind_sys_blue",
                "rgba(23, 32, 29, 0.65)",
                "rgba(241, 244, 245, 0.80)",
            ),
            (
                "behind_sys_gray",
                "rgba(23, 32, 29, 0.65)",
                "rgba(241, 244, 245, 0.80)",
            ),
            (
                "behind_sys_cyan",
                "rgba(23, 32, 29, 0.65)",
                "rgba(241, 244, 245, 0.80)",
            ),
            (
                "behind_sys_red",
                "rgba(23, 32, 29, 0.65)",
                "rgba(241, 244, 245, 0.80)",
            ),
            (
                "behind_sys_orange",
                "rgba(23, 32, 29, 0.65)",
                "rgba(241, 244, 245, 0.80)",
            ),
            (
                "behind_sys_purple",
                "rgba(23, 32, 29, 0.65)",
                "rgba(241, 244, 245, 0.80)",
            ),
            (
                "behind_sys_green",
                "rgba(23, 32, 29, 0.65)",
                "rgba(241, 244, 245, 0.80)",
            ),
            (
                "behind_sys_indigo",
                "rgba(23, 32, 29, 0.65)",
                "rgba(241, 244, 245, 0.80)",
            ),
            (
                "behind_sys_yellow",
                "rgba(23, 32, 29, 0.65)",
                "rgba(241, 244, 245, 0.80)",
            ),
            ("behind_danger", "#17201D", "#F1F4F5"),
            ("behind_warning", "#17201D", "#F1F4F5"),
            ("behind_bubble_line", "#3A4642", "#1B2B4A"),
            (
                "behind_card",
                "rgba(255, 255, 255, 0.30)",
                "rgba(255, 255, 255, 0.08)",
            ),
            (
                "behind_alert",
                "rgba(23, 32, 29, 0.07)",
                "rgba(241, 244, 245, 0.08)",
            ),
            ("behind_sun", "#FFFFFF", "#FFFFFF"),
            (
                "behind_dot_blue",
                "rgba(23, 32, 29, 0.75)",
                "rgba(241, 244, 245, 0.75)",
            ),
            ("behind_on_event", "#FFFFFF", "#151C27"),
            ("behind_dot_orange", "#17201D", "#F1F4F5"),
            (
                "behind_cold",
                "rgba(23, 32, 29, 0.07)",
                "rgba(241, 244, 245, 0.08)",
            ),
            ("behind_cloud", "#65727A", "#8E9BB3"),
        ] {
            assert_eq!(token(&day, name), light, "{name} by day");
            assert_eq!(token(&night, name), dark, "{name} by night");
        }
        // More contrast leaves less of the wallpaper in a card, in front and behind.
        let clear = Palette::frost(true, "green", true, true);
        assert!(alpha_of(token(&clear, "widget")) >= 0.92);
        assert!(alpha_of(token(&clear, "behind_widget")) >= 0.92);
    }

    /// Linen has no drawing of its own: its widget tokens are derived from its surface and its ink.
    #[test]
    fn linen_derives_the_widget_tokens() {
        for dark in [false, true] {
            let linen = Palette::linen(dark, "sage", false);
            let card = token(&linen, "widget");
            assert_eq!(over(card, &linen.surface), linen.surface);
            assert_eq!(token(&linen, "behind_text"), linen.text);
            assert_eq!(
                token(&linen, "behind_on_accent"),
                token(&linen, "behind_on_event")
            );
            assert!(alpha_of(token(&linen, "behind_widget")) <= 0.50);
            assert!(alpha_of(token(&Palette::linen(dark, "sage", true), "behind_widget")) >= 0.92);
        }
    }

    #[test]
    fn notes_have_a_card_and_five_folder_dots() {
        for design in [Design::Linen, Design::Frost] {
            let [day, night] = [Mode::Light, Mode::Dark].map(|theme| {
                Theme {
                    design,
                    theme,
                    ..Theme::default()
                }
                .palette()
            });
            for (name, light, dark) in [
                ("dot_green", "#12793A", "#30D158"),
                ("dot_orange", "#B04E00", "#FF9230"),
                ("dot_purple", "#A31BB8", "#DB34F2"),
                ("dot_blue", "#005FC4", "#0091FF"),
                ("dot_gray", "#5C6166", "#8E8E93"),
            ] {
                assert_eq!(token(&day, name), light, "{design:?} {name}");
                assert_eq!(token(&night, name), dark, "{design:?} {name}");
                assert!(
                    day.gtk_css()
                        .contains(&format!("@define-color {name} {light};\n"))
                );
            }
            assert_eq!(token(&day, "card"), "#FFFFFF", "{design:?}");
            // At night the sheet is Frost's drawn blue-grey, and Linen's own warm one.
            let want = match design {
                Design::Frost => "#212B3B",
                Design::Linen => night.raised.as_str(),
            };
            assert_eq!(token(&night, "card"), want, "{design:?}");
        }
    }

    #[test]
    fn ink_reads_on_a_card() {
        for (theme, palette) in own_looks() {
            for ink in ["text", "text2", "text3"] {
                let ratio = contrast_ratio(token(&palette, ink), token(&palette, "card"));
                assert!(
                    ratio >= 4.5,
                    "{:?} {:?}: {ink} on card is {ratio:.2}",
                    theme.design,
                    theme.theme
                );
            }
        }
    }

    /// The picture's ground is the veil over the wallpaper. As the design's `contrast.mjs` does, every pixel of the
    /// look's own scene is tried. (A dot is a mark, so 3:1; over another scene or a photo it may be less.)
    #[test]
    fn the_folder_dots_are_seen_on_the_picture() {
        use gtk::cairo::{Context, Format, ImageSurface};

        for (theme, palette) in own_looks() {
            let scene =
                crate::wallpaper::scene_for(&theme.wallpaper, theme.theme == Mode::Dark).unwrap();
            let mut surface = ImageSurface::create(Format::ARgb32, 96, 60).unwrap();
            crate::wallpaper::draw(&Context::new(&surface).unwrap(), scene, 96.0, 60.0);
            let grounds: Vec<String> = surface
                .data()
                .unwrap()
                .chunks(4)
                .map(|p| {
                    let pixel = format!("#{:02X}{:02X}{:02X}", p[2], p[1], p[0]);
                    over(token(&palette, "veil"), &pixel)
                })
                .collect();
            for dot in [
                "dot_green",
                "dot_orange",
                "dot_purple",
                "dot_blue",
                "dot_gray",
            ] {
                let least = grounds
                    .iter()
                    .map(|ground| contrast_ratio(token(&palette, dot), ground))
                    .fold(f64::INFINITY, f64::min);
                assert!(
                    least >= 3.0,
                    "{:?} {:?}: {dot} on the picture is {least:.2}",
                    theme.design,
                    theme.theme
                );
            }
        }
    }

    #[test]
    fn folders_follow_the_theme_and_paper_code_and_drives_do_not() {
        for design in [Design::Linen, Design::Frost] {
            let [day, night] = [Mode::Light, Mode::Dark].map(|theme| {
                Theme {
                    design,
                    theme,
                    ..Theme::default()
                }
                .palette()
            });
            for (name, light, dark) in [
                ("folder_back", "#2C6049", "#3F7A60"),
                ("folder_front", "#4F9073", "#74B497"),
                ("folder_edge", "#8FC4AC", "#A9D6C0"),
            ] {
                assert_eq!(token(&day, name), light, "{design:?} {name}");
                assert_eq!(token(&night, name), dark, "{design:?} {name}");
            }
            for (name, value) in [
                ("paper", "#FFFFFF"),
                ("paper_ink", "#26332E"),
                ("paper_line", "#C3CCC8"),
                ("paper_rule", "#E3E8E6"),
                ("paper_green", "#2C6049"),
                ("paper_leaf", "#A9C6B8"),
                ("paper_wash", "#E8F0EC"),
                ("paper_ink2", "#4C5A54"),
                ("paper_fold", "#D3DBD8"),
                ("paper_inside", "#C9D6D0"),
                ("code_night", "#151C27"),
                ("code_ink", "#C9D3DC"),
                ("code_key", "#93CDB1"),
                ("code_text", "#F0CFA0"),
                ("code_note", "#7C8A98"),
                ("drive_body", "#E9ECEB"),
                ("drive_shade", "#C9CFCD"),
                ("drive_dark", "#8D9693"),
            ] {
                assert_eq!(token(&day, name), value, "{design:?} {name}");
                assert_eq!(token(&night, name), value, "{design:?} {name}");
            }
        }
    }

    /// 4.5:1 for words and what reads as words, 3:1 for a sign or a quieter mark.
    #[test]
    fn ink_reads_on_a_folder_and_on_paper() {
        for design in [Design::Linen, Design::Frost] {
            for theme in [Mode::Light, Mode::Dark] {
                let palette = Theme {
                    design,
                    theme,
                    ..Theme::default()
                }
                .palette();
                for (ink, ground, least) in [
                    // The emblem of a place, on the folder's front.
                    ("paper_ink", "folder_front", 3.0),
                    ("paper_ink", "paper", 4.5),
                    ("paper_ink", "paper_wash", 4.5),
                    ("paper_ink2", "paper", 4.5),
                    ("paper_green", "paper", 4.5),
                    ("paper_green", "paper_wash", 4.5),
                    ("code_ink", "code_night", 4.5),
                    ("code_key", "code_night", 4.5),
                    ("code_text", "code_night", 4.5),
                    ("code_note", "code_night", 3.0),
                ] {
                    let ratio = contrast_ratio(token(&palette, ink), token(&palette, ground));
                    assert!(
                        ratio >= least,
                        "{design:?} {theme:?}: {ink} on {ground} is {ratio:.2}"
                    );
                }
            }
        }
    }

    /// A page's picture is drawn by `kit::picture`, for any app, in either look.
    #[test]
    fn both_app_sheets_draw_a_pages_picture() {
        for design in [Design::Linen, Design::Frost] {
            let sheet = crate::app::sheet(design);
            for rule in [
                ".picture { border-radius: 12px; border: 1px solid @border; }",
                ".picture-veil { background-color: @veil; }",
            ] {
                assert!(sheet.contains(rule), "{design:?}: {rule}");
            }
        }
    }

    #[test]
    fn tokens_are_unique_and_all_emitted() {
        let palette = Palette::frost(true, "blue", false, true);
        let tokens = palette.tokens();
        assert_eq!(tokens.len(), 167);
        let mut names: Vec<_> = tokens.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), tokens.len());
        let css = palette.gtk_css();
        assert_eq!(css.lines().count(), tokens.len());
        assert!(css.contains("@define-color glass rgba(27, 43, 74, 0.71);\n"));
    }

    #[test]
    fn a_flip_fades_every_colour_on_the_standard_curve() {
        let css = fading_css();
        assert!(css.starts_with("* {"));
        for property in ["color", "background-color", "border-color", "box-shadow"] {
            assert!(css.contains(property), "{property}");
        }
        assert!(css.contains("transition-duration: 200ms;"));
        assert!(css.contains("transition-timing-function: cubic-bezier(0.25, 0.1, 0.25, 1);"));
    }

    #[test]
    fn a_drawn_token_fades_from_its_old_colour() {
        let light = Palette::linen(false, "sage", false);
        let dark = Palette::linen(true, "sage", false);
        let text = dark.text.clone();
        assert_eq!(faded(&text, &light, &dark, 0.0), light.text.to_uppercase());
        assert_eq!(faded(&text, &light, &dark, 1.0), text);
        let half = faded(&text, &light, &dark, 0.5);
        assert_eq!(half, mix(&text, &light.text, 0.5));
        assert_ne!(half, text);
        // Not one of the palette's colours: as it is.
        assert_eq!(faded("#123456", &light, &dark, 0.5), "#123456");
    }

    #[test]
    fn lengths_carry_the_motion_tokens() {
        for design in [Design::Linen, Design::Frost] {
            let css = lengths(design);
            assert!(css.contains("--dur-fast: 150ms;"));
            assert!(css.contains("--dur: 200ms;"));
            assert!(css.contains("--ease: cubic-bezier(0.25, 0.1, 0.25, 1);"));
        }
    }

    #[test]
    fn lengths_are_custom_properties_per_look() {
        let linen = lengths(Design::Linen);
        let frost = lengths(Design::Frost);
        for css in [&linen, &frost] {
            assert!(css.starts_with(":root {"));
            for name in [
                "radius-window",
                "radius-panel",
                "radius-card",
                "radius-control",
                "radius-capsule",
                "radius-dock",
                "radius-sheet",
                "space-1",
                "space-6",
                "bar-height",
                "row-height",
                "menu-row",
                "shadow-panel",
                "shadow-window",
                "ease",
                "ease-spring",
                "dur-fast",
                "dur",
                "dur-spring",
                "radius-tiny",
            ] {
                assert!(css.contains(&format!("--{name}: ")), "{name}");
            }
        }
        // Linen's present values: 16px panels, 8px controls, a 31px bar.
        assert!(linen.contains("--radius-panel: 16px;"));
        assert!(linen.contains("--radius-control: 8px;"));
        assert!(linen.contains("--bar-height: 31px;"));
        assert!(frost.contains("--radius-window: 12px;"));
        assert!(frost.contains("--radius-panel: 18px;"));
        assert!(frost.contains("--radius-card: 10px;"));
        assert!(frost.contains("--radius-control: 6px;"));
        assert!(frost.contains("--radius-dock: 24px;"));
        assert!(frost.contains("--bar-height: 32px;"));
        assert!(frost.contains("--radius-sheet: 8px;"));
        // Tiny pictures, such as what shows inside a folder.
        for css in [&linen, &frost] {
            assert!(css.contains("--radius-tiny: 2px;"), "{css}");
        }
        assert!(frost.contains("--row-height: 28px;"));
        assert!(frost.contains("--menu-row: 22px;"));
        assert!(frost.contains("--shadow-panel: 0 10px 32px rgba(0, 0, 0, 0.25);"));
        assert!(frost.contains("--ease: cubic-bezier(0.25, 0.1, 0.25, 1);"));
        assert!(frost.contains("--dur-spring: 300ms;"));
    }

    #[test]
    fn gtk_settings_layout_follows_the_buttons() {
        assert_eq!(
            gtk_decoration_layout(&Theme::default()),
            ":minimize,maximize,close"
        );
        let frost = Theme {
            design: Design::Frost,
            ..Theme::default()
        };
        assert_eq!(gtk_decoration_layout(&frost), "close,minimize,maximize:");
        let quiet = Theme {
            controls: Controls::Quiet,
            ..frost
        };
        assert_eq!(gtk_decoration_layout(&quiet), ":minimize,maximize,close");
    }
}

/// Renders real GTK widgets to pixels, to check what the CSS does: that `var()` lengths apply, and that the Frost
/// dots show their colours. They need a display, so they are ignored by default. Run them against a headless
/// compositor, with a `theme.toml` that says `look = "frost"`:
///
/// ```sh
/// XDG_CONFIG_HOME=$dir WAYLAND_DISPLAY=... cargo test -p autark-common --features style render -- --ignored --test-threads=1
/// ```
#[cfg(all(test, feature = "style"))]
mod render {
    use gtk::prelude::*;

    use super::*;

    const PROBE_CSS: &str = "
window.probe { background: none; }
/* An app's own rule for every button in its window must not stretch the dots into pills. */
window.probe button { min-height: 0; padding: 6px 14px; border-radius: 8px; }
.corner {
  min-width: 80px;
  min-height: 80px;
  background-color: #FF0000;
  border-radius: var(--radius-panel);
}
";

    struct Shot {
        width: usize,
        data: Vec<u8>,
    }

    impl Shot {
        /// The (premultiplied) BGRA pixel at `x`, `y` as `[r, g, b, a]`.
        fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
            let at = (y * self.width + x) * 4;
            [
                self.data[at + 2],
                self.data[at + 1],
                self.data[at],
                self.data[at + 3],
            ]
        }
    }

    fn pump(context: &glib::MainContext, rounds: u32) {
        for _ in 0..rounds {
            while context.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// What the CSS paints for `widget`'s background and border at `width` x `height`, as pixels. A headless
    /// compositor sends no frame callbacks, so this draws the widget's style directly instead of waiting for a
    /// frame; `window` only supplies a renderer.
    #[allow(deprecated)] // GtkStyleContext rendering is the one way to draw CSS without a frame.
    fn paint(
        window: &gtk::Window,
        widget: &impl IsA<gtk::Widget>,
        width: usize,
        height: usize,
    ) -> Shot {
        let context = glib::MainContext::default();
        window.present();
        for _ in 0..100 {
            pump(&context, 1);
            if window.is_mapped() {
                break;
            }
        }
        let snapshot = gtk::Snapshot::new();
        snapshot.render_background(
            &widget.style_context(),
            0.0,
            0.0,
            width as f64,
            height as f64,
        );
        snapshot.render_frame(
            &widget.style_context(),
            0.0,
            0.0,
            width as f64,
            height as f64,
        );
        let node = snapshot.to_node().expect("something was drawn");
        let renderer = window.native().and_then(|native| native.renderer());
        let texture = renderer
            .expect("a realized window has a renderer")
            .render_texture(&node, None);
        let mut data = vec![0; width * height * 4];
        texture.download(&mut data, width * 4);
        Shot { width, data }
    }

    fn hex(pixel: [u8; 4]) -> String {
        format!("#{:02X}{:02X}{:02X}", pixel[0], pixel[1], pixel[2])
    }

    #[test]
    #[ignore = "needs a Wayland display and a Frost theme.toml"]
    fn lengths_and_dots_render() {
        gtk::init().expect("a display to draw on");
        assert_eq!(
            look().theme.design,
            Design::Frost,
            "point XDG_CONFIG_HOME at a theme.toml with look = \"frost\""
        );
        install(PROBE_CSS);

        // A box with `border-radius: var(--radius-panel)`: the corner's missing area tells the radius.
        let window = gtk::Window::builder()
            .decorated(false)
            .css_classes(["probe"])
            .default_width(80)
            .default_height(80)
            .build();
        let corner = gtk::Box::builder().css_classes(["corner"]).build();
        window.set_child(Some(&corner));
        let shot = paint(&window, &corner, 80, 80);
        let probe = 24;
        let covered: f64 = (0..probe)
            .flat_map(|y| (0..probe).map(move |x| (x, y)))
            .map(|(x, y)| f64::from(shot.pixel(x, y)[3]) / 255.0)
            .sum();
        let missing = (probe * probe) as f64 - covered;
        let radius = (missing / (1.0 - std::f64::consts::FRAC_PI_4)).sqrt();
        eprintln!("corner radius measured: {radius:.2} px");
        assert!(
            (radius - 18.0).abs() < 0.75,
            "var(--radius-panel) should render as 18 px, measured {radius:.2}"
        );
        assert_eq!(hex(shot.pixel(40, 40)), "#FF0000");
        window.destroy();

        // The window buttons: three dots at the top left in the dots' colours.
        let window = gtk::Window::builder()
            .decorated(false)
            .css_classes(["probe"])
            .default_width(200)
            .default_height(40)
            .build();
        let controls = crate::chrome::controls(true);
        window.set_child(Some(&controls));
        let mut buttons = Vec::new();
        let mut stack = vec![controls.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = stack.pop() {
            if widget.css_name() == "button" {
                buttons.push(widget.clone());
            }
            let mut child = widget.last_child();
            while let Some(next) = child {
                child = next.prev_sibling();
                stack.push(next);
            }
        }
        // Left to right in the order they are packed.
        assert_eq!(controls.side(), gtk::PackType::Start);
        assert_eq!(controls.halign(), gtk::Align::Start, "at the top left");
        assert_eq!(buttons.len(), 3, "close, minimise and zoom");
        let colours: Vec<String> = buttons
            .iter()
            .map(|button| {
                let shot = paint(&window, button, 12, 12);
                assert_eq!(shot.pixel(0, 0)[3], 0, "a round dot has no corner");
                hex(shot.pixel(6, 6))
            })
            .collect();
        assert_eq!(colours, ["#EC6765", "#F7CE46", "#65C466"]);
        // Their real size, not the 12 px that was painted: the symbol inside must not hold a dot open.
        for button in &buttons {
            let size = (button.width(), button.height());
            eprintln!("a dot measures {size:?}");
            assert_eq!(size, (12, 12), "a dot is 12 px across");
        }
    }
}

#[cfg(all(test, feature = "style"))]
mod listening {
    use super::*;

    /// A listener tied to an object goes once the object does, not at the next change; one for the whole process
    /// stays.
    #[test]
    fn a_listener_goes_with_its_object() {
        let before = listeners();
        let object = gtk::glib::Object::new::<gtk::glib::Object>();
        on_change_while(&object, |_| {});
        on_change_while(&object, |_| {});
        assert_eq!(listeners(), before + 2);
        drop(object);
        assert_eq!(listeners(), before, "both went with it");
        on_change(|_| {});
        assert_eq!(listeners(), before + 1, "a plain listener stays");
    }

    /// Linen's track is `rgba()`, not `#RRGGBB`: painted as itself, at `alpha` of its own.
    #[test]
    fn a_see_through_token_is_painted_as_itself() {
        let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 1, 1).unwrap();
        let cr = gtk::cairo::Context::new(&surface).unwrap();
        let painted = |token: &str, alpha: f64| {
            set_source(&cr, token, alpha);
            let source = gtk::cairo::SolidPattern::try_from(cr.source()).unwrap();
            let (r, g, b, a) = source.rgba().unwrap();
            [r * 255.0, g * 255.0, b * 255.0, a].map(|part| (part * 100.0).round() / 100.0)
        };
        assert_eq!(
            painted("rgba(38, 36, 31, 0.12)", 1.0),
            [38.0, 36.0, 31.0, 0.12]
        );
        assert_eq!(painted("rgba(38,36,31,0.5)", 0.5), [38.0, 36.0, 31.0, 0.25]);
        assert_eq!(painted("#26241f", 0.5), [38.0, 36.0, 31.0, 0.5]);
    }

    /// Out of a fade a colour is itself.
    #[test]
    fn at_rest_a_colour_is_itself() {
        assert_eq!(now("#123456"), "#123456");
        assert_eq!(now("transparent"), "transparent");
    }
}

#[cfg(all(test, feature = "style"))]
mod fade {
    use std::time::{Duration, Instant};

    use gtk::prelude::*;

    use super::*;

    fn look(dark: bool, reduce_motion: bool) -> Look {
        let theme = Theme {
            theme: if dark { Mode::Dark } else { Mode::Light },
            reduce_motion,
            ..Theme::default()
        };
        Look {
            palette: theme.palette(),
            dark,
            theme,
        }
    }

    fn pump(ms: u64) {
        let context = gtk::glib::MainContext::default();
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn hex(colour: gtk::gdk::RGBA) -> String {
        let channel = |value: f32| (value * 255.0).round() as u8;
        format!(
            "#{:02X}{:02X}{:02X}",
            channel(colour.red()),
            channel(colour.green()),
            channel(colour.blue())
        )
    }

    /// A stylesheet with no transition of its own: a flip fades its colour all the same, over about 200 ms, and
    /// the fade's rule is gone once it is over. With reduced motion it is at once.
    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_flip_between_light_and_dark_fades() {
        gtk::init().expect("a display");
        apply(look(false, false));
        install("label.probe { color: @text; }");
        let window = gtk::Window::new();
        let label = gtk::Label::new(Some("probe"));
        label.add_css_class("probe");
        window.set_child(Some(&label));
        window.present();
        pump(400);
        let (light, dark) = (
            look(false, false).palette.text,
            look(true, false).palette.text,
        );
        assert_eq!(hex(label.color()), light.to_uppercase());

        // Drawn in code: a widget that redraws on change, painting the text token.
        let area = gtk::DrawingArea::builder()
            .content_width(20)
            .content_height(20)
            .build();
        let draws = std::rc::Rc::new(std::cell::Cell::new(0));
        let painted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        area.set_draw_func({
            let (draws, painted) = (draws.clone(), painted.clone());
            move |_, cr, _, _| {
                draws.set(draws.get() + 1);
                set_source(cr, &super::style::look().palette.text, 1.0);
                if let Ok(pattern) = gtk::cairo::SolidPattern::try_from(cr.source()) {
                    painted
                        .borrow_mut()
                        .push(pattern.rgba().map(|(r, _, _, _)| r).unwrap_or(0.0));
                }
            }
        });
        redraw_on_change(&area);
        let row = gtk::Box::new(gtk::Orientation::Vertical, 0);
        window.set_child(Some(&row));
        row.append(&label);
        row.append(&area);
        pump(300);
        draws.set(0);
        painted.borrow_mut().clear();

        let start = Instant::now();
        apply(look(true, false));
        assert!(fading());
        let mut seen = Vec::new();
        while start.elapsed() < Duration::from_millis(400) {
            pump(8);
            seen.push((start.elapsed().as_millis(), hex(label.color())));
        }
        eprintln!("{seen:?}");
        let between: Vec<_> = seen
            .iter()
            .filter(|(_, colour)| *colour != light.to_uppercase() && *colour != dark.to_uppercase())
            .collect();
        assert!(between.len() >= 5, "colours on the way: {between:?}");
        let last_between = between.last().unwrap().0;
        assert!(
            (120..=260).contains(&last_between),
            "the fade is about 200 ms long, ended at {last_between} ms"
        );
        assert_eq!(seen.last().unwrap().1, dark.to_uppercase());
        assert!(
            !fading(),
            "over, and the stylesheets have no transition left"
        );
        let painted = painted.borrow().clone();
        eprintln!("drawn {} times: {painted:?}", draws.get());
        assert!(draws.get() >= 10, "redrawn on every frame of the fade");
        let (from, to) = (rgb(&light)[0], rgb(&dark)[0]);
        assert!(
            painted
                .windows(2)
                .all(|pair| (pair[1] - pair[0]) * (to - from) >= -1e-9),
            "one way"
        );
        assert!(
            (painted.last().unwrap() - to).abs() < 1e-3,
            "ends on the new colour"
        );
        assert!(
            painted
                .iter()
                .filter(|&&r| (r - from).abs() > 0.01 && (r - to).abs() > 0.01)
                .count()
                >= 5,
            "colours on the way"
        );

        // Reduced motion: no fade at all.
        apply(look(false, true));
        assert!(!fading());
        pump(30);
        assert_eq!(hex(label.color()), light.to_uppercase());
        window.destroy();
    }

    /// A widget drawn in code and thrown away leaves no listener behind once it is gone.
    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_dropped_widget_lets_go_of_the_look() {
        gtk::init().expect("a display");
        let before = listeners();
        let row = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for _ in 0..20 {
            let area = gtk::DrawingArea::new();
            redraw_on_change(&area);
            on_fade(&area, || {});
            row.append(&area);
        }
        assert_eq!(listeners(), before + 40);
        while let Some(child) = row.first_child() {
            row.remove(&child);
        }
        assert_eq!(listeners(), before, "each went with its widget");
    }

    /// A colour that isn't painted with cairo: `on_fade` steps it on every frame of a flip with `now`'s colour,
    /// one way, ending on the new colour itself; then, at rest, nothing calls it.
    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_fade_steps_a_colour_set_in_code() {
        gtk::init().expect("a display");
        apply(look(false, false));
        install("label.probe { color: @text; }");
        let window = gtk::Window::new();
        let label = gtk::Label::new(Some("probe"));
        window.set_child(Some(&label));
        window.present();
        pump(300);
        let (light, dark) = (
            look(false, false).palette.text,
            look(true, false).palette.text,
        );
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        on_fade(&label, {
            let seen = seen.clone();
            move || {
                seen.borrow_mut()
                    .push(now(&super::style::look().palette.text))
            }
        });
        apply(look(true, false));
        pump(400);
        let steps = seen.borrow().clone();
        eprintln!("{} steps: {steps:?}", steps.len());
        assert!(steps.len() >= 10, "a step on every frame of the fade");
        let between = steps
            .iter()
            .filter(|colour| {
                !colour.eq_ignore_ascii_case(&light) && !colour.eq_ignore_ascii_case(&dark)
            })
            .count();
        assert!(between >= 5, "colours on the way");
        let (from, to) = (rgb(&light)[0], rgb(&dark)[0]);
        assert!(
            steps
                .windows(2)
                .all(|pair| (rgb(&pair[1])[0] - rgb(&pair[0])[0]) * (to - from) >= -1e-9),
            "one way"
        );
        assert!(
            steps.last().unwrap().eq_ignore_ascii_case(&dark),
            "ends on the new colour itself"
        );
        let done = steps.len();
        pump(300);
        assert_eq!(seen.borrow().len(), done, "nothing at rest");
        window.destroy();
    }
}
