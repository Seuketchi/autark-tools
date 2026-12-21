//! The Frost look on the lock screen, and nothing under Linen.
//!
//! The stylesheet is shared by both looks; everything Frost changes is a rule under the `frost` class, which this puts
//! on a lock window while the look is Frost. Frost also draws the wallpaper, blurred and dimmed, behind the form (see
//! [`crate::backdrop`]); Linen keeps its flat colour, and is drawn exactly as before.
//!
//! This is the look only. Nothing here is near unlocking: not the password check, not the keyboard focus, not the
//! session-lock instance.

use autark_common::theme::{self, Design, Look};
use gtk::prelude::*;

/// On the lock window while the look is Frost.
pub const FROST: &str = "frost";
/// On the clock while the look is Frost: the large Inter Display cut (see `Theme::display_stack`).
pub const DISPLAY: &str = "display";

pub fn is_frost(look: &Look) -> bool {
    look.theme.design == Design::Frost
}

/// Keeps the `frost` class of `window` in step with the look, and calls `then` with whether it is Frost now and
/// each time the look changes.
pub fn follow(window: &impl IsA<gtk::Widget>, then: impl Fn(bool) + 'static) {
    let apply = move |window: &gtk::Widget, look: &Look| {
        let frost = is_frost(look);
        if window.has_css_class(FROST) != frost {
            if frost {
                window.add_css_class(FROST);
            } else {
                window.remove_css_class(FROST);
            }
        }
        then(frost);
    };
    let window = window.as_ref();
    apply(window, &theme::look());
    let weak = window.downgrade();
    theme::on_change(move |look| {
        if let Some(window) = weak.upgrade() {
            apply(&window, look);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rules of a stylesheet, comments cut out, as `(selector, body)`.
    fn rules(css: &str) -> Vec<(String, String)> {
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

    fn words(text: &str, after: &str) -> Vec<String> {
        text.split(after)
            .skip(1)
            .map(|rest| {
                rest.chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect()
            })
            .collect()
    }

    #[test]
    fn frost_rules_use_tokens_and_var_only() {
        let palette = theme::Palette::frost(false, "blue", false, true);
        let tokens: Vec<&str> = palette.tokens().iter().map(|(name, _)| *name).collect();
        let lengths = theme::lengths(Design::Frost);
        let mut frost_rules = 0;
        for (selector, body) in rules(include_str!("lock.css")) {
            if !selector.contains(".frost") {
                continue;
            }
            frost_rules += 1;
            assert!(
                !body.contains('#') && !body.contains("rgb"),
                "`{selector}` has a colour of its own, not a token"
            );
            for colour in words(&body, "@") {
                assert!(
                    tokens.contains(&colour.as_str()),
                    "`{selector}` uses @{colour}, no such token"
                );
            }
            for var in words(&body, "var(--") {
                assert!(
                    lengths.contains(&format!("--{var}:")),
                    "`{selector}` uses var(--{var}), no such length"
                );
            }
        }
        assert!(frost_rules > 8, "the lock has no Frost rules");
    }

    #[test]
    fn linens_rules_are_not_touched_by_the_frost_ones() {
        // Every rule after the marker is a Frost one; every rule before it is Linen's, so nothing of Linen's changed
        // if the Frost ones only add.
        let css = include_str!("lock.css");
        let (linen, frost) = css.split_once("/* Frost:").expect("the Frost marker");
        assert!(!linen.contains(".frost"));
        for (selector, _) in rules(frost) {
            assert!(
                selector.contains(".frost"),
                "`{selector}` is not under .frost"
            );
        }
    }

    #[test]
    fn the_clock_uses_the_display_class_the_stylesheet_names() {
        assert!(include_str!("lock.css").contains(&format!(".time.{DISPLAY}")));
    }
}
