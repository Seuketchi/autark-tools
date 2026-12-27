//! The terminal's colours: the theme's own tokens for the background, the text, the cursor and the selection, or the
//! preset's own where it has them, and for what programs paint the sixteen of the preset asked for (presets.rs). The
//! lines between panes are in the body's colours, and in Linen so are the title bar and the status bar; Frost's frame
//! is the desktop's glass, but for `iterm2`'s title bar, which stays the body's. The background can let the desktop
//! through.

use autark_common::shortcuts;
use autark_common::theme::{Design, Look, Palette, contrast_ratio, mix};
use gtk::gdk;
use gtk::prelude::*;

use crate::config::{Config, Scheme};
use crate::presets::Preset;
use vte::{Terminal, TerminalExt, TerminalExtManual};

fn parse(hex: &str) -> Option<gdk::RGBA> {
    gdk::RGBA::parse(hex.trim()).ok()
}

fn rgba(hex: &str) -> gdk::RGBA {
    parse(hex).unwrap_or(gdk::RGBA::BLACK)
}

/// The palette the terminal uses, and whether it's dark: the desktop's, or the light or dark one `terminal.toml`
/// asks for, in the desktop's own look (Linen or Frost) with its accent.
pub fn scheme(look: &Look, config: &Config) -> (Palette, bool) {
    match config.scheme {
        Scheme::Follow => (look.palette.clone(), look.dark),
        Scheme::Light | Scheme::Dark => {
            let dark = config.scheme == Scheme::Dark;
            let theme = &look.theme;
            let palette = match theme.design {
                Design::Linen => Palette::linen(dark, &theme.accent, theme.contrast),
                Design::Frost => Palette::frost_with(
                    dark,
                    &theme.accent,
                    theme.contrast,
                    theme.blur,
                    theme.window_blur,
                ),
            };
            (palette, dark)
        }
    }
}

/// Everything a window's own stylesheet says over the desktop's. In Linen: the title bar with its tabs, the status bar
/// and the lines between panes in the body's colours, and the rest of the window in the terminal's scheme when that is
/// its own. In Frost the frame is the desktop's glass (terminal.css), so only the tabs' fills, the lines between panes
/// and what floats over the body are written; with `iterm2` the title bar stays in the body's colours.
pub fn chrome_css(look: &Look, config: &Config) -> String {
    let (palette, _) = scheme(look, config);
    // The colours as they end up: GTK's transitions fade the bar with the desktop.
    let bar = Bar::of(&body(look, config, &str::to_owned));
    let frost = look.theme.design == Design::Frost;
    let dots = look.theme.dots();
    let mut css = if !frost {
        title_css(&bar, &palette, dots) + &status_css(&bar, &palette)
    } else if config.preset == Preset::Iterm2 {
        // iterm2 was asked for with its black or white title bar, which the glass is not to take. The body meets it
        // flush: round corners on the sheet would show the glass between the two.
        title_css(&bar, &palette, dots)
            + "window.terminal-window notebook.terminal-sheet, window.terminal-window .terminal-frame \
               { border-top-left-radius: 0; border-top-right-radius: 0; }\n"
    } else {
        frame_css(&hex(&look.palette.text), dots)
    };
    css.push_str(&line_css(&bar));
    if config.scheme != Scheme::Follow {
        if !frost {
            css.push_str(&window_css(&palette));
        }
        css.push_str(&scheme_css(&palette));
    }
    css
}

/// What the title bar, the status bar and the lines between panes are painted in, as `#RRGGBB`: the body's background,
/// and shades between it and the body's foreground that read on it.
struct Bar {
    background: String,
    /// The title's, and a button's under the pointer.
    ink: String,
    /// A tab's name, the buttons' and the status bar's.
    quiet: String,
    hover: String,
    on_hover: String,
    /// The current tab's pill, and the lines between panes.
    active: String,
    on_active: String,
}

/// `colour`, however `terminal.toml` wrote it, as `#RRGGBB`.
fn hex(colour: &str) -> String {
    let colour = rgba(colour);
    let [r, g, b] =
        [colour.red(), colour.green(), colour.blue()].map(|part| (part * 255.0).round() as u8);
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// `ink` where it reads on `under` at 4.5:1, else black or white, whichever reads better.
fn readable(ink: &str, under: &str) -> String {
    if contrast_ratio(ink, under) >= 4.5 {
        ink.to_owned()
    } else if contrast_ratio("#000000", under) > contrast_ratio("#FFFFFF", under) {
        "#000000".to_owned()
    } else {
        "#FFFFFF".to_owned()
    }
}

impl Bar {
    fn of(body: &Body) -> Self {
        let background = hex(&body.background);
        let ink = readable(&hex(&body.foreground), &background);
        let softer = mix(&ink, &background, 0.75);
        let quiet = if contrast_ratio(&softer, &background) >= 4.5 {
            softer
        } else {
            ink.clone()
        };
        let hover = mix(&ink, &background, 0.08);
        let on_hover = readable(&ink, &hover);
        // The least of the ink that, mixed into the bar, stands 3:1 off it; all of it stands 4.5:1.
        let active = (1..=100)
            .map(|percent| mix(&ink, &background, f64::from(percent) / 100.0))
            .find(|fill| contrast_ratio(fill, &background) >= 3.0)
            .unwrap_or_else(|| ink.clone());
        let on_active = readable(&ink, &active);
        Self {
            background,
            ink,
            quiet,
            hover,
            on_hover,
            active,
            on_active,
        }
    }
}

/// The title bar and its tabs in the body's colours. With `dots`, Frost's window dots keep their own colours, each
/// with a ring of the bar's so that it shows on a body of its own colour; only the grey they take behind another window
/// is the bar's, as the theme's could be lost on the body's.
fn title_css(bar: &Bar, p: &Palette, dots: bool) -> String {
    let w = "window.terminal-window";
    let Bar {
        background,
        ink,
        quiet,
        hover,
        on_hover,
        active,
        on_active,
    } = bar;
    let buttons = if dots {
        format!(
            "{w} windowcontrols button {{ box-shadow: 0 0 0 1px {active}; }}
{w} windowcontrols button:backdrop {{ background-color: {active}; }}
"
        )
    } else {
        format!(
            "{w} windowcontrols button {{ color: {quiet}; }}
{w} windowcontrols button:hover {{ background-color: alpha({ink}, 0.08); color: {ink}; }}
{w} windowcontrols button:active {{ background-color: alpha({ink}, 0.14); }}
{w} windowcontrols button.close:hover {{ background-color: {danger}; color: {on_danger}; }}
",
            danger = p.danger,
            on_danger = p.on_danger,
        )
    };
    format!(
        "{w} .terminal-titlebar {{ background-color: {background}; color: {ink}; border-bottom-color: alpha({ink}, 0.12); }}
{w} .terminal-titlebar .window-title {{ color: {ink}; }}
{w} .tabstrip .tab {{ color: {quiet}; }}
{w} .tabstrip .tab:hover {{ background-color: {hover}; color: {on_hover}; }}
{w} .tabstrip .tab.active {{ background-color: {active}; color: {on_active}; }}
{w} .tabstrip button:hover {{ background-color: alpha(currentColor, 0.15); }}
{w} .tabstrip button.tab-add {{ color: {quiet}; }}
{w} .tabstrip button.tab-add:hover {{ color: {ink}; }}
{buttons}"
    )
}

/// The status bar in the body's colours.
fn status_css(bar: &Bar, p: &Palette) -> String {
    let w = "window.terminal-window";
    let Bar {
        background,
        ink,
        quiet,
        ..
    } = bar;
    // A failed command's red, with only as much of the ink in it as reads on the body.
    let failed = (0..=100)
        .map(|percent| mix(ink, &p.danger, f64::from(percent) / 100.0))
        .find(|red| contrast_ratio(red, background) >= 4.5)
        .unwrap_or_else(|| ink.clone());
    format!(
        "{w} .status-bar {{ background-color: {background}; color: {quiet}; border-top-color: alpha({ink}, 0.12); }}
{w} .status-bar .failed {{ color: {failed}; }}
"
    )
}

/// The lines between panes, which lie on the body's sheet, in its colours.
fn line_css(bar: &Bar) -> String {
    format!(
        "window.terminal-window notebook > stack > widget > separator {{ background-color: {}; }}\n",
        bar.active
    )
}

/// Frost's part: the frame is one pane of the desktop's glass, so the title bar, the tabs' names and the status bar
/// are left to the sheet in the desktop's main ink, `ink`. The current tab is filled with the accent, as a shade of the
/// ink's can be the very shade of the glass over what is behind it. The dots keep the sheet's own ring.
fn frame_css(ink: &str, dots: bool) -> String {
    let w = "window.terminal-window";
    let buttons = if dots {
        String::new()
    } else {
        format!("{w} windowcontrols button {{ color: {ink}; }}\n")
    };
    format!(
        "{w} .tabstrip .tab:hover {{ background-color: alpha({ink}, 0.08); }}
{w} .tabstrip .tab.active {{ background-color: @accent; color: @on_accent; }}
{w} .tabstrip .tab.active button:focus-visible {{ outline-color: @on_accent; }}
{buttons}"
    )
}

/// The window itself in `palette`, for a window marked `scheme-override`: Linen's, whose frame goes with the body.
fn window_css(p: &Palette) -> String {
    let w = "window.terminal-window.scheme-override";
    format!(
        "{w} {{ background-color: {sidebar}; color: {heading}; }}
{w}.translucent {{ background-color: transparent; }}
",
        sidebar = p.sidebar,
        heading = p.heading,
    )
}

/// What floats over the body, in `palette`, for a window marked `scheme-override`. The desktop's stylesheet gives it
/// the desktop's colours; when the terminal's own scheme is the other one, these rules (as literal colours, since the
/// named ones are the desktop's) win over them.
fn scheme_css(p: &Palette) -> String {
    let w = "window.terminal-window.scheme-override";
    format!(
        "{w} .paste-warning {{ background-color: {raised}; border-bottom-color: {border}; color: {text}; }}
{w} .paste-warning label {{ color: {danger}; }}
{w} .paste-notice {{ background-color: {raised}; border-bottom-color: {border}; color: {text}; }}
{w} .find-bar {{ background-color: {raised}; border-color: {border}; color: {text}; }}
{w} .find-bar entry {{ background-color: {surface}; border-color: {border}; color: {text}; }}
{w} .find-bar button {{ color: {text2}; }}
{w} .find-bar button:hover {{ background-color: alpha({text}, 0.08); color: {text}; }}
{w} .find-bar button:checked {{ background-color: {accent_text}; color: {raised}; }}
{w} .find-bar .find-count {{ color: {text2}; }}
{w} .find-bar .find-error {{ color: {danger}; }}
",
        text = p.text,
        text2 = p.text2,
        danger = p.danger,
        border = p.border,
        raised = p.raised,
        surface = p.surface,
        accent_text = p.accent_text,
    )
}

/// The body's colours, as `#RRGGBB` (or whatever `terminal.toml` wrote).
#[derive(Debug, PartialEq)]
pub struct Body {
    pub foreground: String,
    pub background: String,
    pub cursor: String,
    pub highlight: String,
    pub highlight_text: String,
}

/// The body's colours for `look` and `config`. Following the desktop, each is the desktop's token as `shade` has it
/// ([`autark_common::theme::now`], so that it fades with the desktop on a flip); a scheme of its own, a preset's own
/// colours or a colour `terminal.toml` sets, is left as it is.
pub fn body(look: &Look, config: &Config, shade: &dyn Fn(&str) -> String) -> Body {
    let (palette, dark) = scheme(look, config);
    let token = |hex: &str| match config.scheme {
        Scheme::Follow => shade(hex),
        Scheme::Light | Scheme::Dark => hex.to_owned(),
    };
    // The preset's own foreground, background and cursor, if it has them.
    let [fg, bg, cursor] = match config.preset.body(dark) {
        Some(own) => own.map(|hex| Some(hex.to_owned())),
        None => [None, None, None],
    };
    let pick =
        |custom: &Option<String>, own: Option<String>, fallback: &str| match custom.as_deref() {
            Some(custom) if parse(custom).is_some() => custom.to_owned(),
            _ => own.unwrap_or_else(|| token(fallback)),
        };
    Body {
        foreground: pick(&config.foreground, fg, &palette.heading),
        background: pick(&config.background, bg, &palette.sidebar),
        cursor: pick(&config.cursor_color, cursor, &palette.text),
        highlight: token(&palette.accent_soft),
        highlight_text: token(&palette.text),
    }
}

/// Whether a `wayfire.ini` has Wayfire load its blur plugin. With none to read, or no list of plugins in it, it is
/// taken to.
fn blurs(ini: Option<&str>) -> bool {
    ini.and_then(shortcuts::plugins)
        .is_none_or(|plugins| plugins.iter().any(|plugin| plugin == "blur"))
}

/// [`blurs`] of the desktop's own `wayfire.ini`, read once.
fn wayfire_blurs() -> bool {
    thread_local!(static BLURS: std::cell::OnceCell<bool> = const { std::cell::OnceCell::new() });
    BLURS.with(|read| {
        *read.get_or_init(|| blurs(std::fs::read_to_string(shortcuts::path()).ok().as_deref()))
    })
}

/// How opaque the terminal's body is: as `terminal.toml` asks, but whole when nothing blurs the desktop behind it (text
/// over a sharp desktop is hard to read), by the theme's choice or with Wayfire's plugin not loaded, or when more
/// contrast is asked for.
pub fn opacity(look: &Look, config: &Config) -> f64 {
    if look.theme.blur && !look.theme.contrast && wayfire_blurs() {
        config.opacity
    } else {
        1.0
    }
}

/// Marks `window` for the stylesheets while the terminal's body lets the desktop through: the window then has no fill of
/// its own.
pub fn mark_translucent(window: &impl IsA<gtk::Widget>, look: &Look, config: &Config) {
    if opacity(look, config) < 1.0 {
        window.add_css_class("translucent");
    } else {
        window.remove_css_class("translucent");
    }
}

/// The sixteen colours programs paint with: the preset's for the terminal's light or dark, or sixteen written out in
/// `terminal.toml`.
fn sixteen(look: &Look, config: &Config) -> Vec<gdk::RGBA> {
    let custom: Vec<gdk::RGBA> = config
        .palette
        .iter()
        .flatten()
        .filter_map(|hex| parse(hex))
        .collect();
    if custom.len() == 16 && config.palette.as_ref().is_some_and(|all| all.len() == 16) {
        return custom;
    }
    let (_, dark) = scheme(look, config);
    config
        .preset
        .sixteen(dark)
        .iter()
        .map(|hex| rgba(hex))
        .collect()
}

/// Paints `terminal` as the design's Terminal window: the sidebar's warm linen behind the heading colour, a block cursor in the
/// text colour, the accent on the selection. `config` can force a light or dark body and replace any of the colours.
/// While the desktop fades between light and dark, its colours are where the fade has them (the sixteen change at
/// once).
pub fn apply(terminal: &Terminal, look: &Look, config: &Config) {
    let sixteen = sixteen(look, config);
    let sixteen: Vec<&gdk::RGBA> = sixteen.iter().collect();
    let body = body(look, config, &autark_common::theme::now);
    let background = rgba(&body.background);
    // Only the fill is let through: VTE draws text in the background's colour (reverse video, under the cursor) opaque.
    let mut fill = background;
    fill.set_alpha(opacity(look, config) as f32);
    terminal.set_colors(Some(&rgba(&body.foreground)), Some(&fill), &sixteen);
    terminal.set_color_cursor(Some(&rgba(&body.cursor)));
    terminal.set_color_cursor_foreground(Some(&background));
    terminal.set_color_highlight(Some(&rgba(&body.highlight)));
    terminal.set_color_highlight_foreground(Some(&rgba(&body.highlight_text)));
}

#[cfg(test)]
mod tests {
    use autark_common::theme::{Controls, FROST_ACCENTS, Theme};

    use super::*;

    fn look(design: Design, dark: bool) -> Look {
        let theme = Theme {
            design,
            accent: "blue".into(),
            ..Theme::default()
        };
        Look {
            palette: match design {
                Design::Linen => Palette::linen(dark, &theme.accent, theme.contrast),
                Design::Frost => Palette::frost_with(
                    dark,
                    &theme.accent,
                    theme.contrast,
                    theme.blur,
                    theme.window_blur,
                ),
            },
            theme,
            dark,
        }
    }

    fn forced(scheme: Scheme) -> Config {
        Config {
            scheme,
            ..Config::default()
        }
    }

    /// Following the desktop, the body's colours are the desktop's tokens, shaded so that they fade with it on a
    /// flip. A scheme of its own doesn't change with the desktop, so nothing of it is shaded: one of its colours
    /// that happened to be a token of the desktop's would otherwise flash through the other side.
    #[test]
    fn only_the_desktops_colours_fade_with_it() {
        let shade = |_: &str| "#010203".to_owned();
        let desktop = look(Design::Linen, true);
        let follow = body(&desktop, &Config::default(), &shade);
        assert_eq!(
            [
                &follow.foreground,
                &follow.background,
                &follow.cursor,
                &follow.highlight,
                &follow.highlight_text
            ],
            ["#010203"; 5]
        );
        let own = body(&desktop, &forced(Scheme::Dark), &shade);
        assert_eq!(
            own.background, desktop.palette.sidebar,
            "its own dark is the desktop's dark"
        );
        assert_eq!(own.foreground, desktop.palette.heading);
        // A colour set in terminal.toml is the user's, not a token: never shaded.
        let custom = Config {
            background: Some("#202020".into()),
            ..Config::default()
        };
        assert_eq!(body(&desktop, &custom, &shade).background, "#202020");
    }

    /// `iterm2` is a body as well as sixteen colours, in either of its modes; a colour `terminal.toml` sets still wins,
    /// and it is not faded with the desktop (its black and white are no tokens of the theme's).
    #[test]
    fn iterm2_brings_its_own_body() {
        let shade = |_: &str| "#010203".to_owned();
        let iterm = Config {
            preset: Preset::Iterm2,
            ..Config::default()
        };
        let of = |dark, config: &Config| {
            let body = body(&look(Design::Frost, dark), config, &shade);
            [body.foreground, body.background, body.cursor]
        };
        assert_eq!(of(true, &iterm), ["#C7C7C7", "#000000", "#C7C7C7"]);
        assert_eq!(of(false, &iterm), ["#000000", "#FFFFFF", "#000000"]);
        let forced = Config {
            scheme: Scheme::Dark,
            ..iterm.clone()
        };
        assert_eq!(of(false, &forced), ["#C7C7C7", "#000000", "#C7C7C7"]);
        let custom = Config {
            background: Some("#202020".into()),
            ..iterm.clone()
        };
        assert_eq!(of(true, &custom), ["#C7C7C7", "#202020", "#C7C7C7"]);
    }

    #[test]
    fn a_forced_scheme_is_in_the_desktops_look() {
        // The desktop is light Frost and the terminal asks for dark: Frost's dark, not Linen's.
        let frost = look(Design::Frost, false);
        let (palette, dark) = scheme(&frost, &forced(Scheme::Dark));
        assert!(dark);
        assert_eq!(palette, Palette::frost(true, "blue", false, true));
        assert_ne!(palette, Palette::linen(true, "blue", false));
        let (palette, dark) = scheme(&frost, &forced(Scheme::Light));
        assert!(!dark);
        assert_eq!(palette, Palette::frost(false, "blue", false, true));
        // And in Linen it is Linen's, as it was.
        let linen = look(Design::Linen, true);
        let (palette, dark) = scheme(&linen, &forced(Scheme::Light));
        assert!(!dark);
        assert_eq!(palette, Palette::linen(false, "blue", false));
    }

    #[test]
    fn a_forced_scheme_follows_the_looks_blur_and_contrast() {
        let mut frost = look(Design::Frost, false);
        frost.theme.blur = false;
        frost.theme.contrast = true;
        let (palette, _) = scheme(&frost, &forced(Scheme::Dark));
        assert_eq!(palette, Palette::frost(true, "blue", true, false));
    }

    #[test]
    fn a_forced_scheme_keeps_the_desktops_window_blur() {
        let mut frost = look(Design::Frost, false);
        frost.theme.window_blur = true;
        let (palette, _) = scheme(&frost, &forced(Scheme::Dark));
        assert_eq!(
            palette,
            Palette::frost_with(true, "blue", false, true, true)
        );
    }

    #[test]
    fn following_the_desktop_is_the_desktops_palette() {
        for design in [Design::Linen, Design::Frost] {
            for dark in [false, true] {
                let look = look(design, dark);
                let (palette, now_dark) = scheme(&look, &forced(Scheme::Follow));
                assert_eq!((palette, now_dark), (look.palette.clone(), dark));
            }
        }
    }

    /// What the stylesheet says of `property` in the rule for `selector` of the terminal's window.
    fn said(css: &str, selector: &str, property: &str) -> Option<String> {
        let wanted = format!("window.terminal-window {selector} {{");
        let rule = css
            .lines()
            .find_map(|line| line.strip_prefix(&wanted))
            .unwrap_or_else(|| panic!("no rule for {selector}"));
        rule.trim_end_matches('}')
            .split(';')
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.trim() == property)
            .map(|(_, value)| value.trim().to_owned())
    }

    /// The bodies the title bar has to read on: every preset's in both looks and modes, with and without more
    /// contrast, and ones written in terminal.toml, a middle grey and short forms among them.
    fn bodies() -> Vec<(String, Look, Config)> {
        let mut all = Vec::new();
        for design in [Design::Linen, Design::Frost] {
            for dark in [false, true] {
                for preset in [Preset::Warm, Preset::Vivid, Preset::Cool, Preset::Iterm2] {
                    for more in [false, true] {
                        let mut look = look(design, dark);
                        look.theme.contrast = more;
                        let config = Config {
                            preset,
                            ..Config::default()
                        };
                        let name = format!("{design:?} dark={dark} more={more} {preset:?}");
                        all.push((name, look, config));
                    }
                }
                for (fg, bg) in [
                    (None, "#000"),
                    (None, "white"),
                    (None, "#808080"),
                    (None, "rgb(40, 80, 200)"),
                    (Some("#222222"), "#202020"),
                    (Some("#777777"), "#FFFFFF"),
                ] {
                    let config = Config {
                        foreground: fg.map(str::to_owned),
                        background: Some(bg.to_owned()),
                        ..Config::default()
                    };
                    let name = format!("{design:?} dark={dark} {fg:?} on {bg}");
                    all.push((name, look(design, dark), config));
                }
            }
        }
        all
    }

    /// The title bar is the body's colour, and everything on it reads: the title and the tabs' names at 4.5:1, and the
    /// filled pill stands 3:1 off the bar.
    #[test]
    fn the_title_bar_takes_the_bodys_colour_and_reads_on_it() {
        for (name, look, config) in bodies() {
            let body = body(&look, &config, &|hex| hex.to_owned());
            let bar = Bar::of(&body);
            assert_eq!(
                rgba(&bar.background),
                rgba(&body.background),
                "{name}: the body's colour"
            );
            for (what, ink, under, floor) in [
                ("title", &bar.ink, &bar.background, 4.5),
                ("tab", &bar.quiet, &bar.background, 4.5),
                ("hovered tab", &bar.on_hover, &bar.hover, 4.5),
                ("filled pill", &bar.active, &bar.background, 3.0),
                ("its name", &bar.on_active, &bar.active, 4.5),
            ] {
                let ratio = contrast_ratio(ink, under);
                assert!(ratio >= floor, "{name}: {what} {ratio:.2}");
            }
            // The body's own foreground is the title's wherever it reads.
            if contrast_ratio(&body.foreground, &bar.background) >= 4.5 {
                assert_eq!(rgba(&bar.ink), rgba(&body.foreground), "{name}");
            }
        }
    }

    #[test]
    fn the_stylesheet_paints_the_bar_and_its_tabs_from_the_body() {
        for (name, look, config) in bodies() {
            // Frost's title bar is the window's glass, not the body's colour, but for iterm2's.
            if look.theme.design == Design::Frost && config.preset != Preset::Iterm2 {
                continue;
            }
            let bar = Bar::of(&body(&look, &config, &|hex| hex.to_owned()));
            let css = chrome_css(&look, &config);
            for (selector, property, wanted) in [
                (".terminal-titlebar", "background-color", &bar.background),
                (".terminal-titlebar", "color", &bar.ink),
                (".terminal-titlebar .window-title", "color", &bar.ink),
                (".tabstrip .tab", "color", &bar.quiet),
                (".tabstrip .tab:hover", "background-color", &bar.hover),
                (".tabstrip .tab:hover", "color", &bar.on_hover),
                (".tabstrip .tab.active", "background-color", &bar.active),
                (".tabstrip .tab.active", "color", &bar.on_active),
                (".tabstrip button.tab-add", "color", &bar.quiet),
                (".tabstrip button.tab-add:hover", "color", &bar.ink),
            ] {
                assert_eq!(
                    said(&css, selector, property).as_ref(),
                    Some(wanted),
                    "{name}: {selector} {property}"
                );
            }
        }
    }

    /// Frost's frame is the desktop's glass, which terminal.css paints: nothing here gives the title bar or the status
    /// bar a colour of the body's, the dots keep the sheet's ring, and what is computed for the tabs is in the desktop's
    /// ink, whatever scheme the body has.
    #[test]
    fn frosts_frame_is_the_desktops_whatever_the_body() {
        for (name, look, config) in bodies() {
            if look.theme.design != Design::Frost || config.preset == Preset::Iterm2 {
                continue;
            }
            for scheme in [Scheme::Follow, Scheme::Light, Scheme::Dark] {
                let config = Config {
                    scheme,
                    ..config.clone()
                };
                let css = chrome_css(&look, &config);
                for painted in [".terminal-titlebar", ".status-bar", "windowcontrols"] {
                    assert!(!css.contains(painted), "{name}: {painted}\n{css}");
                }
                for window in [
                    "window.terminal-window.scheme-override {",
                    "window.terminal-window.scheme-override.translucent {",
                ] {
                    assert!(!css.contains(window), "{name}: {window}\n{css}");
                }
                assert_eq!(
                    css.contains("scheme-override .find-bar "),
                    scheme != Scheme::Follow,
                    "{name}: a scheme of its own still has its find bar"
                );
                for (selector, property, wanted) in [
                    (".tabstrip .tab.active", "background-color", "@accent"),
                    (".tabstrip .tab.active", "color", "@on_accent"),
                    // The accent's ring would not show on the accent.
                    (
                        ".tabstrip .tab.active button:focus-visible",
                        "outline-color",
                        "@on_accent",
                    ),
                ] {
                    assert_eq!(
                        said(&css, selector, property).as_deref(),
                        Some(wanted),
                        "{name}: {selector} {property}"
                    );
                }
                assert_eq!(
                    said(&css, ".tabstrip .tab:hover", "background-color"),
                    Some(format!("alpha({}, 0.08)", hex(&look.palette.text))),
                    "{name}"
                );
            }
        }
    }

    /// In Frost the current tab's pill is on glass, so on whatever is behind it: over black and over white it is not the
    /// glass's own shade, and its name reads on it. (The floor is what the faintest accent reaches, not a mark's 3:1.)
    #[test]
    fn frosts_current_tab_shows_on_the_glass_over_black_and_white() {
        let mut found = Vec::new();
        for (accent, ..) in FROST_ACCENTS {
            for dark in [false, true] {
                let mut frost = look(Design::Frost, dark);
                frost.palette = Palette::frost_with(dark, accent, false, true, true);
                let css = chrome_css(&frost, &Config::default());
                let colour = |property: &str| {
                    let value = said(&css, ".tabstrip .tab.active", property).expect("a rule");
                    let Some(name) = value.strip_prefix('@') else {
                        return value;
                    };
                    let tokens = frost.palette.tokens();
                    let token = tokens.iter().find(|(token, _)| *token == name);
                    token.expect("a token").1.to_owned()
                };
                let (pill, on) = (colour("background-color"), colour("color"));
                assert!(contrast_ratio(&on, &pill) >= 4.5, "{accent} dark={dark}");
                let glass = &frost.palette.glass_window;
                for under in ["#000000", "#FFFFFF"] {
                    let behind = mix(&hex(glass), under, rgba(glass).alpha().into());
                    let ratio = contrast_ratio(&pill, &behind);
                    if ratio < 1.2 {
                        found.push(format!("{accent} dark={dark} over {under}: {ratio:.2}"));
                    }
                }
            }
        }
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    /// `iterm2` keeps its own title bar in Frost: the body's black or white with the tabs on it, and the dots ringed in
    /// a shade that stands off that. The status line is the glass, as with the others.
    #[test]
    fn iterm2_keeps_its_title_bar_in_frost() {
        for dark in [false, true] {
            for scheme in [Scheme::Follow, Scheme::Light, Scheme::Dark] {
                let config = Config {
                    preset: Preset::Iterm2,
                    scheme,
                    ..Config::default()
                };
                let mut frost = look(Design::Frost, dark);
                let body = body(&frost, &config, &|hex| hex.to_owned());
                let bar = Bar::of(&body);
                let css = chrome_css(&frost, &config);
                for (selector, property, wanted) in [
                    (".terminal-titlebar", "background-color", &bar.background),
                    (".terminal-titlebar", "color", &bar.ink),
                    (".terminal-titlebar .window-title", "color", &bar.ink),
                    (".tabstrip .tab", "color", &bar.quiet),
                    (".tabstrip .tab.active", "background-color", &bar.active),
                    (
                        "windowcontrols button:backdrop",
                        "background-color",
                        &bar.active,
                    ),
                ] {
                    assert_eq!(
                        said(&css, selector, property).as_ref(),
                        Some(wanted),
                        "dark={dark} {scheme:?}: {selector} {property}"
                    );
                }
                assert_eq!(
                    said(&css, "windowcontrols button", "box-shadow"),
                    Some(format!("0 0 0 1px {}", bar.active))
                );
                assert_eq!(rgba(&bar.background), rgba(&body.background));
                assert!(!css.contains(".status-bar"), "{css}");
                assert!(
                    !css.contains("window.terminal-window.scheme-override {"),
                    "{css}"
                );
                frost.theme.controls = Controls::Quiet;
                assert_eq!(
                    said(
                        &chrome_css(&frost, &config),
                        "windowcontrols button",
                        "color"
                    ),
                    Some(bar.quiet.clone())
                );
            }
        }
    }

    /// The status bar is the body's colour as the title bar is (in Linen), its text reads at 4.5:1, a failed command's
    /// still red where that reads, and in both looks the lines between panes stand 3:1 off the body.
    #[test]
    fn the_status_bar_and_the_pane_lines_take_the_bodys_colours() {
        for (name, look, config) in bodies() {
            let body = body(&look, &config, &|hex| hex.to_owned());
            let background = hex(&body.background);
            let css = chrome_css(&look, &config);
            let colour = |selector: &str, property: &str| {
                said(&css, selector, property).unwrap_or_else(|| panic!("{selector} {property}"))
            };
            let line = colour("notebook > stack > widget > separator", "background-color");
            assert!(
                contrast_ratio(&line, &background) >= 3.0,
                "{name}: pane line"
            );
            if look.theme.design == Design::Frost {
                continue;
            }
            assert_eq!(
                colour(".status-bar", "background-color"),
                background,
                "{name}"
            );
            let failed = colour(".status-bar .failed", "color");
            for (what, ink, floor) in [
                ("status", colour(".status-bar", "color"), 4.5),
                ("failed", failed.clone(), 4.5),
            ] {
                let ratio = contrast_ratio(&ink, &background);
                assert!(ratio >= floor, "{name}: {what} {ratio:.2}");
            }
            let (palette, _) = scheme(&look, &config);
            if contrast_ratio(&palette.danger, &background) >= 4.5 {
                assert_eq!(rgba(&failed), rgba(&palette.danger), "{name}");
            }
        }
    }

    /// Linen's quiet window buttons take the bar's ink, so they show on any body. Frost's are on the frame's glass (but
    /// for iterm2's title bar): the dots are left to the sheet, with their ring, and the quiet buttons take the desktop's
    /// main ink.
    #[test]
    fn the_window_buttons_show_on_the_title_bar() {
        let config = Config {
            preset: Preset::Iterm2,
            scheme: Scheme::Dark,
            ..Config::default()
        };
        let linen = look(Design::Linen, false);
        let bar = Bar::of(&body(&linen, &config, &|hex| hex.to_owned()));
        let css = chrome_css(&linen, &config);
        assert_eq!(
            said(&css, "windowcontrols button", "color").as_ref(),
            Some(&bar.quiet)
        );
        let (palette, _) = scheme(&linen, &config);
        assert_eq!(
            said(&css, "windowcontrols button.close:hover", "color").as_ref(),
            Some(&palette.on_danger),
            "the close hover's text is the palette's on_danger, not white"
        );
        // Pressed, a quiet button still says so.
        assert_eq!(
            said(&css, "windowcontrols button:active", "background-color"),
            Some(format!("alpha({}, 0.14)", bar.ink))
        );
        let mut frost = look(Design::Frost, false);
        assert!(frost.theme.dots());
        let config = Config {
            preset: Preset::Cool,
            ..config
        };
        assert!(!chrome_css(&frost, &config).contains("windowcontrols"));
        frost.theme.controls = Controls::Quiet;
        assert_eq!(
            said(
                &chrome_css(&frost, &config),
                "windowcontrols button",
                "color"
            ),
            Some(hex(&frost.palette.text))
        );
    }

    /// A scheme of the terminal's own also paints the rest of the window; following the desktop, the sheet does.
    #[test]
    fn only_a_scheme_of_its_own_repaints_the_rest_of_the_window() {
        let desktop = look(Design::Linen, false);
        assert!(!chrome_css(&desktop, &Config::default()).contains("scheme-override"));
        let dark = chrome_css(&desktop, &forced(Scheme::Dark));
        assert!(dark.contains("window.terminal-window.scheme-override .paste-warning"));
    }

    /// The find bar in a scheme of the terminal's own: what it says and what is typed in it reads at 4.5:1.
    #[test]
    fn a_forced_schemes_find_bar_reads() {
        for design in [Design::Linen, Design::Frost] {
            for dark in [false, true] {
                let scheme_of = if dark { Scheme::Dark } else { Scheme::Light };
                let (p, _) = scheme(&look(design, dark), &forced(scheme_of));
                let css = scheme_css(&p);
                let rule = |selector: &str| {
                    let wanted = format!("window.terminal-window.scheme-override {selector} {{");
                    css.lines()
                        .find_map(|line| line.strip_prefix(&wanted))
                        .unwrap_or_else(|| panic!("no rule for {selector}"))
                        .trim_end_matches('}')
                };
                let value = |body: &str, name: &str| {
                    body.split(';')
                        .filter_map(|line| line.split_once(':'))
                        .find(|(property, _)| property.trim() == name)
                        .map(|(_, value)| value.trim().to_owned())
                };
                let bar = value(rule(".find-bar"), "background-color").expect("the bar has a fill");
                for selector in [
                    ".find-bar",
                    ".find-bar entry",
                    ".find-bar button",
                    ".find-bar button:checked",
                    ".find-bar .find-error",
                ] {
                    let body = rule(selector);
                    let under = match value(body, "background-color") {
                        Some(fill) => match fill
                            .strip_prefix("alpha(")
                            .and_then(|rest| rest.strip_suffix(')'))
                            .and_then(|rest| rest.split_once(", "))
                        {
                            Some((hex, alpha)) => mix(hex, &bar, alpha.parse().expect("an alpha")),
                            None => fill,
                        },
                        None => bar.clone(),
                    };
                    let ink = value(body, "color").expect("a colour");
                    let ratio = contrast_ratio(&ink, &under);
                    assert!(
                        ratio >= 4.5,
                        "{design:?} dark={dark} {selector}: {ratio:.2}"
                    );
                }
            }
        }
    }

    /// A toggle that is on shows it: its fill stands 3:1 off the bar's, in the desktop's scheme and in one of the
    /// terminal's own.
    #[test]
    fn a_checked_toggle_stands_off_the_find_bar() {
        for design in [Design::Linen, Design::Frost] {
            for dark in [false, true] {
                let p = look(design, dark).palette;
                let token = |name: &str| {
                    p.tokens()
                        .iter()
                        .find(|(token, _)| *token == name)
                        .unwrap_or_else(|| panic!("no token {name}"))
                        .1
                        .to_owned()
                };
                let colour = |value: &str, under: &str| {
                    let plain = |value: &str| match value.strip_prefix('@') {
                        Some(name) => token(name),
                        None => value.to_owned(),
                    };
                    match value
                        .strip_prefix("alpha(")
                        .and_then(|rest| rest.strip_suffix(')'))
                        .and_then(|rest| rest.split_once(", "))
                    {
                        Some((hex, alpha)) => {
                            mix(&plain(hex), under, alpha.parse().expect("an alpha"))
                        }
                        None => plain(value),
                    }
                };
                let sheets = [
                    (
                        "window.terminal-window",
                        include_str!("terminal.css").to_owned(),
                    ),
                    ("window.terminal-window.scheme-override", scheme_css(&p)),
                ];
                for (window, css) in sheets {
                    let fill = |selector: &str| {
                        let (_, rule) = css
                            .split_once(&format!("{window} {selector} {{"))
                            .unwrap_or_else(|| panic!("no rule for {selector}"));
                        rule.split_once('}')
                            .expect("a rule's end")
                            .0
                            .split(';')
                            .filter_map(|line| line.split_once(':'))
                            .find(|(property, _)| property.trim() == "background-color")
                            .expect("a fill")
                            .1
                            .trim()
                            .to_owned()
                    };
                    let bar = colour(&fill(".find-bar"), &p.surface);
                    let checked = colour(&fill(".find-bar button:checked"), &bar);
                    let ratio = contrast_ratio(&checked, &bar);
                    assert!(ratio >= 3.0, "{design:?} dark={dark} {window}: {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn the_body_is_whole_with_blur_off_or_more_contrast_asked() {
        // Nor with Wayfire not set to blur: its ini is where that is read.
        let ini =
            |plugins: &str| format!("[core]\nplugins = {plugins}\n\n[blur]\nmethod = kawase\n");
        assert!(blurs(Some(&ini("animate blur command"))));
        assert!(blurs(Some(&ini("animate \\\n  blur \\\n  command"))));
        assert!(!blurs(Some(&ini("animate command"))));
        // With nothing to read, or nothing said of plugins, it is taken to blur.
        assert!(blurs(None));
        assert!(blurs(Some("[command]\n")));
        let config = Config {
            opacity: 0.6,
            ..Config::default()
        };
        for (blur, contrast, wanted) in [
            (true, false, 0.6),
            (false, false, 1.0),
            (true, true, 1.0),
            (false, true, 1.0),
        ] {
            let mut look = look(Design::Frost, false);
            (look.theme.blur, look.theme.contrast) = (blur, contrast);
            assert_eq!(
                opacity(&look, &config),
                wanted,
                "blur={blur} contrast={contrast}"
            );
        }
    }

    #[test]
    fn the_sixteen_are_the_presets_in_the_terminals_mode_unless_sixteen_are_written_out() {
        let desktop = look(Design::Linen, false);
        let of = |preset: Preset, dark| -> Vec<gdk::RGBA> {
            preset.sixteen(dark).iter().map(|hex| rgba(hex)).collect()
        };
        let cool = Config {
            preset: Preset::Cool,
            ..Config::default()
        };
        assert_eq!(sixteen(&desktop, &cool), of(Preset::Cool, false));
        let dark = Config {
            scheme: Scheme::Dark,
            ..cool.clone()
        };
        assert_eq!(sixteen(&desktop, &dark), of(Preset::Cool, true));
        let own = Config {
            palette: Some(vec!["#010203".to_owned(); 16]),
            ..cool.clone()
        };
        assert_eq!(sixteen(&desktop, &own), vec![rgba("#010203"); 16]);
        // Short of sixteen colours that parse, the preset's stay.
        for palette in [vec!["#010203".to_owned(); 15], vec!["no".to_owned(); 16]] {
            let short = Config {
                palette: Some(palette),
                ..cool.clone()
            };
            assert_eq!(sixteen(&desktop, &short), of(Preset::Cool, false));
        }
    }

    /// The window's own colours are the theme's tokens, so that they follow the look, the mode and more contrast.
    #[test]
    fn the_stylesheet_has_no_colour_of_its_own() {
        let mut rules = include_str!("terminal.css");
        let mut plain = String::new();
        while let Some((before, comment)) = rules.split_once("/*") {
            plain.push_str(before);
            rules = comment.split_once("*/").expect("a comment's end").1;
        }
        plain.push_str(rules);
        let words: Vec<&str> = plain
            .split(|c: char| !(c.is_ascii_alphanumeric() || "#-_@.".contains(c)))
            .collect();
        for word in words {
            assert!(
                !word.starts_with('#')
                    && !["black", "white", "rgb", "rgba", "hsl", "hsla"].contains(&word),
                "{word}"
            );
        }
    }
}
