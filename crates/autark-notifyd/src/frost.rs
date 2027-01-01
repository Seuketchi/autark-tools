//! What differs under the Frost look: a `frost` class on every window (the stylesheet's Frost rules all start
//! with `.frost`, so Linen's are untouched), the banner width, and how notifications from one app stack.

use autark_common::theme::Design;
use autark_common::theme::{self, Look};
use gtk::prelude::*;

/// A banner's width under Frost; Linen's is [`crate::WIDTH`].
pub const WIDTH: i32 = 344;

/// How many cards peek out behind a stack's front.
const BEHIND: usize = 2;

pub fn is_frost(look: &Look) -> bool {
    look.theme.design == Design::Frost
}

/// Whether the look is Frost now.
pub fn on() -> bool {
    is_frost(&theme::look())
}

/// Gives `window` the `frost` class while the look is Frost, and the width that goes with it, now and when the
/// look changes.
pub fn mark(window: &gtk::ApplicationWindow, sized: bool) {
    let apply = move |window: &gtk::ApplicationWindow, look: &Look| {
        if is_frost(look) {
            window.add_css_class("frost");
        } else {
            window.remove_css_class("frost");
        }
        if sized {
            window.set_default_size(if is_frost(look) { WIDTH } else { crate::WIDTH }, -1);
        }
    };
    apply(window, &theme::look());
    let window = window.downgrade();
    theme::on_change(move |look| {
        if let Some(window) = window.upgrade() {
            apply(&window, look);
        }
    });
}

/// What a banner does where those from one app stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// The only one from its app.
    Alone,
    /// The newest of several, drawn with `behind` cards peeking out under it; the rest are hidden.
    Front { behind: usize },
    /// Under the front of a stack.
    Hidden,
}

/// The slot of each notification, given the app of each, newest first. A stack is every notification of one app;
/// it sits where its newest member is. Notifications with no app name never stack.
pub fn stacks(apps: &[&str]) -> Vec<Slot> {
    apps.iter()
        .enumerate()
        .map(|(index, app)| {
            let same = |other: &str| !app.is_empty() && other == *app;
            let count = apps.iter().filter(|other| same(other)).count();
            if count < 2 {
                return Slot::Alone;
            }
            if apps[..index].iter().any(|other| same(other)) {
                return Slot::Hidden;
            }
            Slot::Front {
                behind: (count - 1).min(BEHIND),
            }
        })
        .collect()
}

/// The CSS class that draws `behind` cards under a front card, or none.
pub fn stack_class(behind: usize) -> Option<&'static str> {
    match behind {
        0 => None,
        1 => Some("stack-1"),
        _ => Some("stack-2"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_from_an_app_is_alone() {
        assert_eq!(stacks(&["Files"]), [Slot::Alone]);
        assert_eq!(stacks(&["Files", "Mail", "Clock"]), [Slot::Alone; 3]);
    }

    #[test]
    fn three_from_one_app_stack_under_the_newest() {
        assert_eq!(
            stacks(&["Files", "Files", "Files"]),
            [Slot::Front { behind: 2 }, Slot::Hidden, Slot::Hidden]
        );
    }

    #[test]
    fn two_peek_one_card_and_many_peek_two() {
        assert_eq!(stacks(&["Files", "Files"])[0], Slot::Front { behind: 1 });
        let many = ["Files"; 6];
        assert_eq!(stacks(&many)[0], Slot::Front { behind: 2 });
    }

    #[test]
    fn a_stack_sits_where_its_newest_member_is() {
        assert_eq!(
            stacks(&["Mail", "Files", "Mail", "Files", "Clock"]),
            [
                Slot::Front { behind: 1 },
                Slot::Front { behind: 1 },
                Slot::Hidden,
                Slot::Hidden,
                Slot::Alone
            ]
        );
    }

    #[test]
    fn notifications_with_no_app_never_stack() {
        assert_eq!(stacks(&["", ""]), [Slot::Alone; 2]);
    }

    #[test]
    fn the_class_follows_how_many_peek_out() {
        assert_eq!(stack_class(0), None);
        assert_eq!(stack_class(1), Some("stack-1"));
        assert_eq!(stack_class(2), Some("stack-2"));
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

    /// The rules of a stylesheet, comments cut out, as `(selector, body)`.
    fn rules(css: &str) -> Vec<(String, String)> {
        let plain: String = css
            .split("/*")
            .enumerate()
            .map(|(at, part)| {
                if at == 0 {
                    part
                } else {
                    part.split_once("*/").map_or("", |p| p.1)
                }
            })
            .collect();
        plain
            .split('}')
            .filter_map(|rule| {
                let (selector, body) = rule.split_once('{')?;
                Some((selector.trim().to_string(), body.to_string()))
            })
            .collect()
    }

    /// The selectors that match an element of a Frost window, weakest first: a banner, or with `desktop` the
    /// desktop's widgets.
    fn frost(selectors: &[String], desktop: bool) -> Vec<String> {
        let window = if desktop {
            ".frost.desktop-widgets"
        } else {
            ".frost:not(.desktop-widgets)"
        };
        [None, Some(".frost"), Some(window)]
            .into_iter()
            .flat_map(|prefix| {
                selectors.iter().map(move |s| match prefix {
                    Some(prefix) => format!("{prefix} {s}"),
                    None => s.clone(),
                })
            })
            .collect()
    }

    #[test]
    fn frosts_banners_are_glass_and_the_desktops_widgets_as_before() {
        let rules = rules(include_str!("notifyd.css"));
        let said = |element: &str, desktop: bool, property: &str| {
            value(&rules, &frost(&[element.to_owned()], desktop), property)
        };
        assert_eq!(
            said(".card", false, "background-color").as_deref(),
            Some("@glass")
        );
        assert_eq!(
            said(".card", true, "background-color").as_deref(),
            Some("alpha(@surface, 0.92)")
        );
        assert_eq!(
            said(".card", false, "border-radius").as_deref(),
            Some("var(--radius-panel)")
        );
    }

    #[test]
    fn frosts_stack_peeks_are_drawn_for_glass() {
        let rules = rules(include_str!("notifyd.css"));
        let said = |elements: &[&str], desktop: bool, property: &str| {
            let elements: Vec<String> = elements.iter().map(|e| e.to_string()).collect();
            value(&rules, &frost(&elements, desktop), property).expect(property)
        };
        for (card, peeks) in [
            (".stack-1 > .card", &["0 6px 0 -3px"][..]),
            (".stack-2 > .card", &["0 6px 0 -3px", "0 12px 0 -6px"][..]),
        ] {
            let shadow = said(&[card], false, "box-shadow");
            for peek in peeks {
                assert!(
                    shadow.contains(&format!("{peek} @glass,")),
                    "{card}: {shadow}"
                );
            }
        }
    }

    /// #78 V4: a banner's text reads at 4.5:1 whatever the wallpaper is, a black photo or a white one included.
    #[test]
    fn a_banners_text_reads_on_a_black_and_a_white_wallpaper() {
        // Each case is the elements from the wallpaper up, separated by `|`; the last one's colour is the text's.
        let cases = [
            ".card|.card .meta",
            ".card|.card .summary",
            ".card|.card .body",
            ".card|.card .close",
            ".card|.card .when",
            ".card|.card .action",
            ".card|.card .tile",
        ];
        let mut failures = Vec::new();
        for look in themes() {
            let palette = look.palette();
            let rules = rules(&theme::adjust(include_str!("notifyd.css"), &look));
            for case in cases {
                for wallpaper in ["#000000", "#FFFFFF"] {
                    let mut under = wallpaper.to_owned();
                    let mut ink = value(&rules, &["window.notifications".to_owned()], "color");
                    for element in case.split('|') {
                        let mut selectors = vec![element.to_owned()];
                        if look.design == Design::Frost {
                            selectors = frost(&selectors, false);
                        }
                        if let Some(value) = value(&rules, &selectors, "background-color")
                            && let Some((hex, alpha)) = paint(&value, &palette)
                        {
                            under = theme::mix(&hex, &under, alpha);
                        }
                        ink = value(&rules, &selectors, "color").or(ink);
                    }
                    let (ink, _) = paint(&ink.expect("a text colour"), &palette).unwrap();
                    let ratio = theme::contrast_ratio(&ink, &under);
                    if ratio < 4.5 {
                        failures.push(format!(
                            "{:?} {:?} {} contrast={} over {wallpaper}: {case}: {ink} on {under} is {ratio:.2}",
                            look.design, look.theme, look.accent, look.contrast
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
