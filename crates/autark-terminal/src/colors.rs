//! The terminal's colours: Linen's surface and text for the background and foreground, and a muted warm set of sixteen for
//! what programs paint. Light and dark each have their own sixteen, tuned so every colour reads on its own background
//! (the "bright black" is a readable grey, not the invisible one many terminals ship).

use autark_common::theme::{Design, Look, Palette};
use gtk::gdk;

use crate::config::{Config, Scheme};
use vte::{Terminal, TerminalExt, TerminalExtManual};

const LIGHT: [&str; 16] = [
    "#3A3731", "#B5483A", "#4F7A52", "#9A7420", "#3F6A98", "#8A5A8F", "#2F7F80",
    "#CFC9BE", // black … white
    "#6B665C", "#CB5A4A", "#5F8F62", "#B08A2C", "#527FAE", "#A06FA6", "#3D9496",
    "#F2EEE6", // bright
];

const DARK: [&str; 16] = [
    "#2E2B26", "#E0806F", "#8DBE8A", "#D8B263", "#7FA6D6", "#C092C6", "#6DBDBE",
    "#D8D2C6", // black … white
    "#7C766A", "#EE9A8A", "#A3D0A0", "#E6C77E", "#98BCE6", "#D3A8D8", "#88CFCF",
    "#F4F0E8", // bright
];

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
                Design::Frost => Palette::frost(dark, &theme.accent, theme.contrast, theme.blur),
            };
            (palette, dark)
        }
    }
}

/// The window's title bar, buttons, tabs and bars in `palette`, for a window marked `scheme-override`. The desktop's stylesheet gives the
/// window the desktop's colours; when the terminal's own scheme is the other one, these rules (as literal colours, since the
/// named ones are the desktop's) win over them. With `dots`, Frost's window dots keep their own colours: the quiet
/// buttons' rules would turn them grey.
pub fn chrome_css(p: &Palette, dots: bool) -> String {
    let w = "window.terminal-window.scheme-override";
    let buttons = if dots {
        String::new()
    } else {
        format!(
            "{w} windowcontrols button {{ color: {text2}; }}
{w} windowcontrols button:hover {{ background-color: alpha({text}, 0.08); color: {text}; }}
{w} windowcontrols button.close:hover {{ background-color: {danger}; color: {on_danger}; }}
",
            text = p.text,
            text2 = p.text2,
            danger = p.danger,
            on_danger = p.on_danger,
        )
    };
    format!(
        "{w} {{ background-color: {sidebar}; color: {heading}; }}
{w} .terminal-titlebar {{ border-bottom-color: alpha({text}, 0.06); }}
{w} .terminal-titlebar .window-title {{ color: {heading}; }}
{buttons}{w} .tabs > header {{ background-color: {sidebar}; border-bottom-color: {border}; }}
{w} .tabs > header.top > tabs > tab {{ color: {text2}; }}
{w} .tabs > header.top > tabs > tab:hover {{ color: {text}; }}
{w} .tabs > header.top > tabs > tab:checked {{ background-color: {surface}; color: {text}; }}
{w} .tabs > header button.flat {{ color: {text3}; }}
{w} .tabs > header button.flat:hover {{ background-color: {accent_soft}; color: {text}; }}
{w} .paste-warning {{ background-color: {raised}; border-bottom-color: {border}; color: {text}; }}
{w} .paste-warning label {{ color: {danger}; }}
{w} searchbar {{ background-color: {sidebar}; border-bottom-color: {border}; }}
",
        sidebar = p.sidebar,
        heading = p.heading,
        text = p.text,
        text2 = p.text2,
        text3 = p.text3,
        danger = p.danger,
        border = p.border,
        surface = p.surface,
        accent_soft = p.accent_soft,
        raised = p.raised,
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
/// ([`autark_common::theme::now`], so that it fades with the desktop on a flip); a scheme of its own, or a colour
/// `terminal.toml` sets, is left as it is.
pub fn body(look: &Look, config: &Config, shade: &dyn Fn(&str) -> String) -> Body {
    let (palette, _) = scheme(look, config);
    let token = |hex: &str| match config.scheme {
        Scheme::Follow => shade(hex),
        Scheme::Light | Scheme::Dark => hex.to_owned(),
    };
    let pick = |custom: &Option<String>, fallback: &str| match custom.as_deref() {
        Some(custom) if parse(custom).is_some() => custom.to_owned(),
        _ => token(fallback),
    };
    Body {
        foreground: pick(&config.foreground, &palette.heading),
        background: pick(&config.background, &palette.sidebar),
        cursor: pick(&config.cursor_color, &palette.text),
        highlight: token(&palette.accent_soft),
        highlight_text: token(&palette.text),
    }
}

/// Paints `terminal` as the design's Terminal window: the sidebar's warm linen behind the heading colour, a block cursor in the
/// text colour, the accent on the selection. `config` can force a light or dark body and replace any of the colours.
/// While the desktop fades between light and dark, its colours are where the fade has them (the sixteen change at
/// once).
pub fn apply(terminal: &Terminal, look: &Look, config: &Config) {
    let (_, dark) = scheme(look, config);
    let mut sixteen: Vec<gdk::RGBA> = (if dark { DARK } else { LIGHT })
        .iter()
        .map(|hex| rgba(hex))
        .collect();
    if let Some(custom) = config.palette.as_ref().filter(|custom| custom.len() == 16) {
        let parsed: Vec<gdk::RGBA> = custom.iter().filter_map(|hex| parse(hex)).collect();
        if parsed.len() == 16 {
            sixteen = parsed;
        }
    }
    let sixteen: Vec<&gdk::RGBA> = sixteen.iter().collect();
    let body = body(look, config, &autark_common::theme::now);
    let background = rgba(&body.background);
    terminal.set_colors(Some(&rgba(&body.foreground)), Some(&background), &sixteen);
    terminal.set_color_cursor(Some(&rgba(&body.cursor)));
    terminal.set_color_cursor_foreground(Some(&background));
    terminal.set_color_highlight(Some(&rgba(&body.highlight)));
    terminal.set_color_highlight_foreground(Some(&rgba(&body.highlight_text)));
}

#[cfg(test)]
mod tests {
    use autark_common::theme::Theme;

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
                Design::Frost => Palette::frost(dark, &theme.accent, theme.contrast, theme.blur),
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
    fn following_the_desktop_is_the_desktops_palette() {
        for design in [Design::Linen, Design::Frost] {
            for dark in [false, true] {
                let look = look(design, dark);
                let (palette, now_dark) = scheme(&look, &forced(Scheme::Follow));
                assert_eq!((palette, now_dark), (look.palette.clone(), dark));
            }
        }
    }

    #[test]
    fn the_overrides_leave_frosts_dots_alone() {
        let palette = Palette::frost(true, "blue", false, true);
        let quiet = chrome_css(&palette, false);
        assert!(quiet.contains("windowcontrols button.close:hover"));
        assert!(
            quiet.contains(&format!(
                "background-color: {}; color: {};",
                palette.danger, palette.on_danger
            )),
            "the close hover's text is the palette's on_danger, not white"
        );
        let dots = chrome_css(&palette, true);
        assert!(!dots.contains("windowcontrols"));
        // The rest of the window is still in the palette.
        assert!(dots.contains(&palette.sidebar));
        assert!(dots.contains(".paste-warning"));
        assert!(quiet.contains(&palette.sidebar));
    }
}
