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

/// Frost's bar is 24 px tall (the `--bar-height` of the look). The Island is no longer under it: it is a notch in the bar's
/// row (the layer surface asks for an exclusive zone of -1, so its margin counts from the screen's edge), so the look
/// sets no distance for it.
const BAR: i32 = 24;
/// A panel's gap under the bar: its button is 20 px in the 24 px bar, so 2 px of that is the bar's own.
const PANEL_GAP: i32 = 6;
const FROST_ITEM: i32 = 20;

/// Whether the look is Frost, and whether Frost's window buttons are the quiet ones.
pub fn flags(design: Design, dots: bool) -> (bool, bool) {
    let frost = design == Design::Frost;
    (frost, frost && !dots)
}

/// How far to push a panel down from its button: nothing for Linen.
pub fn panel_offset(frost: bool) -> i32 {
    if frost {
        PANEL_GAP - (BAR - FROST_ITEM) / 2
    } else {
        0
    }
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
        // The bar's bottom is 2 px under the 20 px button's, so the panel is pushed 4 px to hang 6 under the bar.
        assert_eq!(panel_offset(true) + (BAR - FROST_ITEM) / 2, 6);
    }
}
