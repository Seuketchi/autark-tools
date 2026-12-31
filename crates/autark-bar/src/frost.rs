//! What the bar does differently under the Frost look (the macOS-like one), and nothing under Linen.
//!
//! The stylesheets are shared by both looks. Everything Frost changes is a rule under the `frost` class, so Linen's
//! rules are untouched and Linen draws exactly what it did. This file puts that class on the bar, the Island and the
//! panels while the look is Frost, and keeps it in step when `theme.toml` changes; the one number that CSS can't set
//! (a panel's gap under the bar) is set here, from the same look.
//!
//! The Island's accent: under Frost with `controls = "quiet"` (not `Theme::dots()`) the Island shows no accent colour,
//! so it also has a `quiet` class (see island.css).

use autark_common::theme::{self, Design, Look};
use gtk::prelude::*;

/// On a widget while the look is Frost.
pub const FROST: &str = "frost";
/// On the Island while the look is Frost and the window buttons are the quiet ones.
pub const QUIET: &str = "quiet";

/// A panel's gap under the bar. The button it hangs from is as tall as the 32 px bar (measured in a shot: GTK stretches
/// it over the whole row), so this is all the panel is pushed down.
const PANEL_GAP: i32 = 6;

/// Whether the look is Frost, and whether Frost's window buttons are the quiet ones.
pub fn flags(design: Design, dots: bool) -> (bool, bool) {
    let frost = design == Design::Frost;
    (frost, frost && !dots)
}

/// How far to push a panel down from its button: nothing for Linen.
pub fn panel_offset(frost: bool) -> i32 {
    if frost { PANEL_GAP } else { 0 }
}

fn apply(widget: &gtk::Widget, look: &Look) {
    let (frost, quiet) = flags(look.theme.design, look.theme.dots());
    for (class, on) in [(FROST, frost), (QUIET, quiet)] {
        if widget.has_css_class(class) != on {
            if on {
                widget.add_css_class(class);
            } else {
                widget.remove_css_class(class);
            }
        }
    }
}

/// Keeps the `frost` and `quiet` classes of `widget` in step with the look.
pub fn follow(widget: &impl IsA<gtk::Widget>) {
    follow_with(widget, |_| {});
}

/// [`follow`], and `then` is called with the look now and each time it changes, for what CSS can't do.
pub fn follow_with(widget: &impl IsA<gtk::Widget>, then: impl Fn(&Look) + 'static) {
    let widget = widget.as_ref().clone();
    let look = theme::look();
    apply(&widget, &look);
    then(&look);
    let weak = widget.downgrade();
    theme::on_change(move |look| {
        if let Some(widget) = weak.upgrade() {
            apply(&widget, look);
            then(look);
        }
    });
}

/// The rules of a stylesheet, comments cut out, as `(selector, body)`, for the tests that read the CSS.
#[cfg(test)]
pub(crate) fn rules(css: &str) -> Vec<(String, String)> {
    let mut plain = String::new();
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        plain.push_str(&rest[..start]);
        rest = &rest[start..];
        rest = rest.find("*/").map_or("", |end| &rest[end + 2..]);
    }
    plain.push_str(rest);
    plain
        .split('}')
        .filter_map(|rule| {
            let (selector, body) = rule.split_once('{')?;
            Some((selector.trim().to_string(), body.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `@name` and `var(--name)` in `text`.
    fn references(text: &str) -> (Vec<String>, Vec<String>) {
        let word = |from: &str| -> String {
            from.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect()
        };
        let colours = text.split('@').skip(1).map(word).collect();
        let lengths = text.split("var(--").skip(1).map(word).collect();
        (colours, lengths)
    }

    #[test]
    fn frost_rules_use_tokens_and_var_only() {
        let palette = theme::Palette::frost(false, "blue", false, true);
        let tokens: Vec<&str> = palette.tokens().iter().map(|(name, _)| *name).collect();
        let lengths = theme::lengths(Design::Frost);
        for (name, css) in [
            ("bar.css", include_str!("bar.css")),
            ("island.css", include_str!("island/island.css")),
        ] {
            let mut frost_rules = 0;
            for (selector, body) in rules(css) {
                if !selector.contains(".frost") {
                    continue;
                }
                frost_rules += 1;
                assert!(
                    !body.contains('#') && !body.contains("rgb"),
                    "{name}: `{selector}` has a colour of its own, not a token"
                );
                let (colours, vars) = references(&body);
                for colour in colours {
                    assert!(
                        tokens.contains(&colour.as_str()),
                        "{name}: `{selector}` uses @{colour}, no such token"
                    );
                }
                for var in vars {
                    assert!(
                        lengths.contains(&format!("--{var}:")),
                        "{name}: `{selector}` uses var(--{var}), no such length"
                    );
                }
            }
            assert!(frost_rules >= 3, "{name} has no Frost rules");
        }
    }

    #[test]
    fn only_frost_gets_the_class_and_only_with_quiet_buttons_the_quiet_one() {
        assert_eq!(flags(Design::Linen, true), (false, false));
        assert_eq!(flags(Design::Linen, false), (false, false));
        assert_eq!(flags(Design::Frost, true), (true, false));
        assert_eq!(flags(Design::Frost, false), (true, true));
    }

    #[test]
    fn a_panel_hangs_six_px_under_the_bar() {
        assert_eq!(panel_offset(false), 0);
        // Measured in a shot: the button fills the 32 px bar, so the offset is the whole gap.
        assert_eq!(panel_offset(true), 6);
    }

    /// A hovered item and an open menu are seen: a fill of their own, with the words on it at 9:1 or better.
    #[test]
    fn frosts_hovered_and_open_items_are_filled_and_read_at_nine_to_one() {
        let rules = rules(include_str!("bar.css"));
        let fill = |selector: &str| {
            value(&rules, &[selector.to_owned()], "background-color").expect(selector)
        };
        for selector in [
            ".frost button.item:hover",
            ".frost menubutton.item > button:hover",
            ".frost menubutton.item > button:checked",
        ] {
            assert_eq!(fill(selector), "@control_hover", "{selector}");
        }
        for look in themes().into_iter().filter(|t| t.design == Design::Frost) {
            let palette = look.palette();
            // Opaque, so what is behind the bar does not come into it.
            let (hex, alpha) = paint("@control_hover", &palette).unwrap();
            assert_eq!(alpha, 1.0);
            let ratio = theme::contrast_ratio(&palette.text, &hex);
            assert!(
                ratio >= 9.0,
                "{:?} contrast={}: {ratio:.2}",
                look.theme,
                look.contrast
            );
        }
    }

    #[test]
    fn frosts_hover_leaves_the_recording_button_its_fill() {
        // The two are as specific, so the later one wins.
        let css = include_str!("bar.css");
        let at = |selector: &str| css.find(selector).expect(selector);
        assert!(at(".frost button.item:hover") < at(".bar button.item.recording {"));
    }

    #[test]
    fn frosts_bar_is_filled_with_the_bar_token() {
        let rules = rules(include_str!("bar.css"));
        let bar = [".bar".to_owned(), ".bar.frost".to_owned()];
        assert_eq!(
            value(&rules, &bar, "background-color").as_deref(),
            Some("@bar")
        );
    }

    /// A token or `alpha(@token, a)` as colour and alpha; `None` for `none` and `transparent`.
    fn paint(value: &str, palette: &theme::Palette) -> Option<(String, f64)> {
        let token = |name: &str| {
            let found = palette
                .tokens()
                .iter()
                .find(|(n, _)| *n == name)
                .map(|t| t.1.to_owned());
            found.unwrap_or_else(|| panic!("no token {name}"))
        };
        if value == "none" || value == "transparent" {
            return None;
        }
        if let Some(rest) = value.strip_prefix("alpha(@") {
            let (name, alpha) = rest.trim_end_matches(')').split_once(',').unwrap();
            let (hex, was) = paint(&format!("@{name}"), palette)?;
            return Some((hex, was * alpha.trim().parse::<f64>().unwrap()));
        }
        let value = token(
            value
                .strip_prefix('@')
                .unwrap_or_else(|| panic!("colour {value}")),
        );
        if value == "transparent" {
            return None;
        }
        let Some(rest) = value.strip_prefix("rgba(") else {
            return Some((value, 1.0));
        };
        let p: Vec<f64> = rest
            .trim_end_matches(')')
            .split(',')
            .map(|p| p.trim().parse().unwrap())
            .collect();
        Some((
            format!("#{:02X}{:02X}{:02X}", p[0] as u8, p[1] as u8, p[2] as u8),
            p[3],
        ))
    }

    /// What `property` is for an element matched by `selectors` (weakest first): the last rule that says it.
    fn value(rules: &[(String, String)], selectors: &[String], property: &str) -> Option<String> {
        selectors.iter().rev().find_map(|wanted| {
            rules
                .iter()
                .rev()
                .filter(|(list, _)| list.split(',').any(|s| s.trim() == wanted))
                .find_map(|(_, body)| {
                    body.split(';').rev().find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        (name.trim() == property).then(|| value.trim().to_owned())
                    })
                })
        })
    }

    /// Every look, mode, accent and contrast setting.
    fn themes() -> Vec<theme::Theme> {
        let accents = theme::ACCENTS
            .iter()
            .map(|a| a.0)
            .chain(theme::FROST_ACCENTS.iter().map(|a| a.0));
        let mut themes = Vec::new();
        for accent in accents {
            for design in [Design::Linen, Design::Frost] {
                for mode in [theme::Mode::Light, theme::Mode::Dark] {
                    for contrast in [false, true] {
                        themes.push(theme::Theme {
                            design,
                            theme: mode,
                            accent: accent.into(),
                            contrast,
                            ..Default::default()
                        });
                    }
                }
            }
        }
        themes
    }

    /// #78 V4: the bar's text reads at 4.5:1 whatever is behind the bar, a black photo or a white one included.
    #[test]
    fn bar_text_reads_on_a_black_and_a_white_wallpaper() {
        // Each element is the selectors that match it; the first is the bar, the rest sit on it.
        let cases: [(&str, &[&[&str]]); 6] = [
            ("text", &[]),
            // Frost's only: Linen's logo is a mark in the accent, not text, and is left so.
            ("logo", &[&[".logo", ".bar.frost .logo"]]),
            (
                "hovered item",
                &[&["button.item:hover", ".frost button.item:hover"]],
            ),
            (
                "open menu",
                &[&[
                    "menubutton.item > button:checked",
                    ".frost menubutton.item > button:checked",
                ]],
            ),
            ("recording", &[&[".bar button.item.recording"]]),
            (
                "recording label",
                &[
                    &[".bar button.item.recording"],
                    &[".bar button.item.recording label"],
                ],
            ),
        ];
        let mut failures = Vec::new();
        for look in themes() {
            let palette = look.palette();
            let rules = rules(&theme::adjust(include_str!("bar.css"), &look));
            let mut bar = vec![".bar".to_owned()];
            if look.design == Design::Frost {
                bar.push(".bar.frost".to_owned());
            }
            for (what, above) in cases {
                if what == "logo" && look.design == Design::Linen {
                    continue;
                }
                let mut stack = vec![bar.clone()];
                stack.extend(above.iter().map(|element| {
                    element
                        .iter()
                        .filter(|s| look.design == Design::Frost || !s.contains(".frost"))
                        .map(|s| s.to_string())
                        .collect()
                }));
                for wallpaper in ["#000000", "#FFFFFF"] {
                    let mut under = wallpaper.to_owned();
                    let mut ink = None;
                    for element in &stack {
                        if let Some(value) = value(&rules, element, "background-color")
                            && let Some((hex, alpha)) = paint(&value, &palette)
                        {
                            under = theme::mix(&hex, &under, alpha);
                        }
                        ink = value(&rules, element, "color")
                            .filter(|c| c != "inherit")
                            .or(ink);
                    }
                    let (ink, _) = paint(&ink.expect("a text colour"), &palette).unwrap();
                    let ratio = theme::contrast_ratio(&ink, &under);
                    if ratio < 4.5 {
                        failures.push(format!(
                            "{:?} {:?} {} contrast={} over {wallpaper}: {what} {ink} on {under} is {ratio:.2}",
                            look.design, look.theme, look.accent, look.contrast
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The Control Center is the bar's only panel. Under Frost it is glass, so every word on it is the main ink: it
    /// reads at 4.5:1 (an icon at 3:1) over a black or a white wallpaper, with app popups blurred or not.
    #[test]
    fn frosts_panel_words_read_on_a_black_and_a_white_wallpaper() {
        // The elements on the panel's fill, outermost first, each as the end of its selector.
        const WORDS: [&[&str]; 20] = [
            &[".heading"],
            &[".caption"],
            &[".caption+.control-caption"],
            &[".card", ".row"],
            &[".card", ".row+.row:hover"],
            &[".card", ".row", ".lock"],
            &[".card", ".row", ".check"],
            &["button.control-tile", ".control-name"],
            &["button.control-tile", ".control-sub"],
            &[
                "button.control-tile+button.control-tile:hover",
                ".control-sub",
            ],
            &[".control-level-row", ".control-level-icon"],
            &["button.control-link"],
            &["button.control-link+button.control-link:hover"],
            &[".control-strip", ".control-name"],
            &[".control-strip", ".control-sub"],
            &[".control-strip", ".control-cover"],
            &[".control-strip", "button.control-round"],
            &[".control-vpn-note"],
            &["button.control-vpn-cancel"],
            &["button.control-vpn-cancel+button.control-vpn-cancel:hover"],
        ];
        const ICONS: [&str; 3] = [
            ".control-level-icon",
            ".control-cover",
            "button.control-round",
        ];
        let under_all = [
            "popover.panel",
            "popover.panel.frost",
            "popover.panel.control-center",
            "popover.panel.control-center.frost",
        ];
        let element = |names: &str| -> Vec<String> {
            under_all
                .iter()
                .flat_map(|panel| names.split('+').map(move |name| format!("{panel} {name}")))
                .collect()
        };
        let contents = element("> contents");
        let css = concat!(include_str!("bar.css"), include_str!("control/control.css"));
        let mut failures = Vec::new();
        for mut look in themes().into_iter().filter(|t| t.design == Design::Frost) {
            for window_blur in [false, true] {
                look.window_blur = window_blur;
                let palette = look.palette();
                let rules = rules(&theme::adjust(css, &look));
                for case in WORDS {
                    for wallpaper in ["#000000", "#FFFFFF"] {
                        let mut under = wallpaper.to_owned();
                        let mut ink = None;
                        for selectors in [contents.clone()]
                            .into_iter()
                            .chain(case.iter().map(|names| element(names)))
                        {
                            if let Some(value) = value(&rules, &selectors, "background-color")
                                && let Some((hex, alpha)) = paint(&value, &palette)
                            {
                                under = theme::mix(&hex, &under, alpha);
                            }
                            ink = value(&rules, &selectors, "color")
                                .filter(|c| c != "inherit")
                                .or(ink);
                        }
                        let (ink, alpha) = paint(&ink.expect("a text colour"), &palette).unwrap();
                        let shown = theme::mix(&ink, &under, alpha);
                        let ratio = theme::contrast_ratio(&shown, &under);
                        let wanted = if ICONS.contains(case.last().unwrap()) {
                            3.0
                        } else {
                            4.5
                        };
                        if ratio < wanted {
                            failures.push(format!(
                                "{:?} {} contrast={} window_blur={window_blur} over {wallpaper}: {case:?} {shown} on {under} is {ratio:.2}",
                                look.theme, look.accent, look.contrast
                            ));
                        }
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Text on an accent fill is `on_accent`, which reads on it; `surface` does not on every accent.
    #[test]
    fn the_join_button_is_written_in_on_accent() {
        let rules = rules(include_str!("bar.css"));
        assert_eq!(
            value(&rules, &["popover.panel .join".to_owned()], "color").as_deref(),
            Some("@on_accent")
        );
    }
}
