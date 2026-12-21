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
}
