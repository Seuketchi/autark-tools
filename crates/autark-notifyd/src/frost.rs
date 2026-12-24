//! What differs under the Frost look: a `frost` class on every window (the stylesheet's Frost rules all start
//! with `.frost`, so Linen's are untouched), the banner width, and how notifications from one app stack.

use autark_common::theme::Design;
use autark_common::theme::{self, Look};
use gtk::prelude::*;

/// A banner or centre card's width under Frost; Linen's is [`crate::WIDTH`].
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

/// What a notification does in a list where those from one app stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// The only one from its app.
    Alone,
    /// The newest of several, drawn with `behind` cards peeking out under it; `more` are hidden.
    Front { behind: usize, more: usize },
    /// Under the front of a stack that is closed.
    Hidden,
    /// One of a stack that is open; `first` is the newest, which gets the "Show less".
    Open { first: bool },
}

/// The slot of each notification, given the app of each, newest first. A stack is every notification of one app;
/// it sits where its newest member is. `open` says whether an app's stack is spread out. Notifications with no
/// app name never stack.
pub fn stacks(apps: &[&str], open: impl Fn(&str) -> bool) -> Vec<Slot> {
    apps.iter()
        .enumerate()
        .map(|(index, app)| {
            let same = |other: &str| !app.is_empty() && other == *app;
            let count = apps.iter().filter(|other| same(other)).count();
            if count < 2 {
                return Slot::Alone;
            }
            let first = !apps[..index].iter().any(|other| same(other));
            match (open(app), first) {
                (true, first) => Slot::Open { first },
                (false, true) => Slot::Front {
                    behind: (count - 1).min(BEHIND),
                    more: count - 1,
                },
                (false, false) => Slot::Hidden,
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

    fn closed(_: &str) -> bool {
        false
    }

    #[test]
    fn one_from_an_app_is_alone() {
        assert_eq!(stacks(&["Files"], closed), [Slot::Alone]);
        assert_eq!(
            stacks(&["Files", "Mail", "Clock"], closed),
            [Slot::Alone; 3]
        );
    }

    #[test]
    fn three_from_one_app_stack_under_the_newest() {
        assert_eq!(
            stacks(&["Files", "Files", "Files"], closed),
            [
                Slot::Front { behind: 2, more: 2 },
                Slot::Hidden,
                Slot::Hidden
            ]
        );
    }

    #[test]
    fn two_peek_one_card_and_many_peek_two() {
        assert_eq!(
            stacks(&["Files", "Files"], closed)[0],
            Slot::Front { behind: 1, more: 1 }
        );
        let many = ["Files"; 6];
        assert_eq!(stacks(&many, closed)[0], Slot::Front { behind: 2, more: 5 });
    }

    #[test]
    fn a_stack_sits_where_its_newest_member_is() {
        assert_eq!(
            stacks(&["Mail", "Files", "Mail", "Files", "Clock"], closed),
            [
                Slot::Front { behind: 1, more: 1 },
                Slot::Front { behind: 1, more: 1 },
                Slot::Hidden,
                Slot::Hidden,
                Slot::Alone
            ]
        );
    }

    #[test]
    fn an_open_stack_shows_every_card() {
        let open = |app: &str| app == "Files";
        assert_eq!(
            stacks(&["Files", "Mail", "Files"], open),
            [
                Slot::Open { first: true },
                Slot::Alone,
                Slot::Open { first: false }
            ]
        );
    }

    #[test]
    fn notifications_with_no_app_never_stack() {
        assert_eq!(stacks(&["", ""], closed), [Slot::Alone; 2]);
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

    /// The selectors that match an element of a Frost window, weakest first: a banner or the centre, or with
    /// `desktop` the desktop's widgets.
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
    fn frosts_banners_and_centre_are_glass_and_the_desktops_widgets_as_before() {
        let rules = rules(include_str!("notifyd.css"));
        let said = |element: &str, desktop: bool, property: &str| {
            value(&rules, &frost(&[element.to_owned()], desktop), property)
        };
        for element in [".card", ".header", ".none", ".footer", ".stack-toggle"] {
            assert_eq!(
                said(element, false, "background-color").as_deref(),
                Some("@glass"),
                "{element}"
            );
            assert_eq!(
                said(element, true, "background-color").as_deref(),
                Some("alpha(@surface, 0.92)"),
                "{element} on the desktop"
            );
        }
        assert_eq!(
            said(".card", false, "border-radius").as_deref(),
            Some("var(--radius-panel)")
        );
    }

    #[test]
    fn frosts_stack_peeks_and_meters_are_drawn_for_glass() {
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
        // An accent on glass can be faint, so the centre's meters are the main ink; the desktop's stay.
        for meter in [&[".meter"][..], &[".meter", ".meter.power"][..]] {
            assert_eq!(said(meter, false, "color"), "@text", "{meter:?}");
        }
        assert_eq!(said(&[".meter"], true, "color"), "@accent");
        assert_eq!(said(&[".meter", ".meter.power"], true, "color"), "@warning");
    }

    /// #78 V4: all text of the centre (and the banners and desktop widgets, which share its stylesheet) reads at
    /// 4.5:1 whatever the wallpaper is, a black photo or a white one included.
    #[test]
    fn centre_text_reads_on_a_black_and_a_white_wallpaper() {
        // Each case is the elements from the wallpaper up, separated by `|`; an element is the selectors that match
        // it, separated by `+`. The last one's colour is the text's.
        const CARD: &str = ".card";
        const LARGE: &str = ".card+.large.card";
        let mut cases: Vec<String> = [
            ".header|.header .heading",
            ".header|.clear",
            ".none",
            ".footer|.footer .detail",
            ".footer|.footer .edit > button",
            ".switch|.switch button",
            ".switch|.switch button:checked",
            ".stack-toggle",
            ".card|.clock .weekday",
            ".card|.quick .tile-label",
            ".card|.card .action",
            ".card|.card .tile",
            ".card|.quick .toggle",
            ".card|.quick .toggle|.quick .toggle .state",
            ".card|.quick .toggle:checked",
            ".card|.quick .toggle:checked|.quick .toggle .state+.quick .toggle:checked .state",
            ".card|.quick .tile-state",
            ".card|.clock .calendar .today",
            ".card+.large.card|.clock .calendar .today",
        ]
        .map(str::to_owned)
        .into();
        for card in [CARD, LARGE] {
            for text in [
                ".card .meta",
                ".card .summary",
                ".card .body",
                ".card .close",
                ".card .when",
                ".caption",
                ".widget .name",
                ".widget .detail",
                ".widget .value",
                ".ring-number",
                ".clock .weekday",
                ".clock .date",
                ".clock .calendar .day-name",
                ".note .item",
                ".note .item.done",
            ] {
                cases.push(format!("{card}|{text}"));
            }
        }
        let mut failures = Vec::new();
        // The desktop's widgets are the same windows' rules with one more class, and are filled differently.
        for (look, desktop) in themes()
            .into_iter()
            .flat_map(|look| [(look.clone(), false), (look, true)])
        {
            let palette = look.palette();
            let rules = rules(&theme::adjust(include_str!("notifyd.css"), &look));
            for case in &cases {
                // Linen's tile has its state inside the button; Frost's is under it (`.tile-state`).
                if look.design == Design::Frost && case.contains(".state") {
                    continue;
                }
                for wallpaper in ["#000000", "#FFFFFF"] {
                    let mut under = wallpaper.to_owned();
                    let mut ink = value(&rules, &["window.notifications".to_owned()], "color");
                    for element in case.split('|') {
                        let mut selectors: Vec<String> =
                            element.split('+').map(str::to_owned).collect();
                        if look.design == Design::Frost {
                            selectors = frost(&selectors, desktop);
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
                            "{:?} {:?} {} contrast={} desktop={desktop} over {wallpaper}: {case}: {ink} on {under} is {ratio:.2}",
                            look.design, look.theme, look.accent, look.contrast
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Which half of the Notifications / Widgets switch is pressed can be seen: its fill or its ring stands 3:1 off
    /// the track, over a black or a white wallpaper (WCAG's floor for a state that is not text).
    #[test]
    fn the_pressed_half_of_the_switch_stands_off_its_track() {
        let mut failures = Vec::new();
        for look in themes() {
            let palette = look.palette();
            let rules = rules(&theme::adjust(include_str!("notifyd.css"), &look));
            let element = |selector: &str| {
                let mut selectors = vec![selector.to_owned()];
                if look.design == Design::Frost {
                    selectors.push(format!(".frost {selector}"));
                }
                selectors
            };
            let checked = element(".switch button:checked");
            for wallpaper in ["#000000", "#FFFFFF"] {
                let over = |value: Option<String>, under: &str| {
                    value
                        .and_then(|value| paint(&value, &palette))
                        .map_or(under.to_owned(), |(hex, alpha)| {
                            theme::mix(&hex, under, alpha)
                        })
                };
                let track = over(
                    value(&rules, &element(".switch"), "background-color"),
                    wallpaper,
                );
                let fill = over(value(&rules, &checked, "background-color"), &track);
                // A ring is an `inset 0 0 0 <width> <colour>` among the shadows.
                let ring = value(&rules, &checked, "box-shadow").and_then(|shadows| {
                    let (_, after) = shadows.split_once("inset 0 0 0 ")?;
                    let (_, colour) = after.split_once(' ')?;
                    Some(colour.split(", ").next()?.to_owned())
                });
                let ring = over(ring, &track);
                let ratio =
                    theme::contrast_ratio(&fill, &track).max(theme::contrast_ratio(&ring, &track));
                if ratio < 3.0 {
                    failures.push(format!(
                        "{:?} {:?} {} contrast={} over {wallpaper}: pressed {fill} (ring {ring}) on {track} is {ratio:.2}",
                        look.design, look.theme, look.accent, look.contrast
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
