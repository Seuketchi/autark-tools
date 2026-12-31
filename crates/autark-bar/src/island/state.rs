//! The island's three states and the notices it shows, as a state machine with no widgets and no clock of its own: the
//! time comes in with each input, and [`Island::deadline`] says when to call [`Input::Tick`] next.
//!
//! - **Rest**: a small pill, nothing to read.
//! - **Strip**: a wider line that says one thing: the current notice, or what the first page has to show. It comes when
//!   the pointer is over the pill, when a notice arrives, or when a page asks for a peek.
//! - **Expanded**: the full card, with its pages and quick buttons. A click opens it and closes it, Escape closes it, and
//!   it closes by itself a few seconds after the pointer leaves.
//!
//! While the launcher is open the Island is **quiet** ([`Input::Quiet`]): it stays at rest, nothing opens it, and notices
//! wait their turn.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How long the strip stays after the pointer leaves it, so that passing over the edge does not make it flicker.
pub const LINGER: Duration = Duration::from_millis(700);
/// How long the expanded card stays after the pointer leaves it.
pub const COLLAPSE: Duration = Duration::from_secs(4);
/// How long a notice stays on after the pointer leaves it.
pub const AFTER_HOVER: Duration = Duration::from_millis(1500);
/// How many notices wait their turn; the oldest waiting one is dropped beyond this.
pub const QUEUE: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Rest,
    Strip,
    Expanded,
}

/// One line for the strip. A notice with the key of one already shown or waiting replaces it, so that a status that
/// changes ("2 agents working", then "3") is one notice and not a queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub key: String,
    pub text: String,
    pub ttl: Duration,
}

impl Notice {
    pub fn new(key: &str, text: &str, ttl: Duration) -> Notice {
        Notice {
            key: key.to_owned(),
            text: text.to_owned(),
            ttl,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// The pointer entered the island.
    Enter,
    /// The pointer left it.
    Leave,
    /// The island was clicked: opens the card, or closes it.
    Click,
    /// The card is asked for (a shortcut, the bus): opens it if it is closed.
    Expand,
    Escape,
    /// A click landed outside the open card (see [`super::outside`]): closes it, as a click away from a popover does.
    Outside,
    Notice(Notice),
    /// A page wants to be seen for a moment (the strip, for this long).
    Peek(Duration),
    /// Time passed: expire what is due.
    Tick,
    /// A key was pressed in the open card: the person is typing there, so the wait to close starts again.
    Key,
    /// A page has something of its own open over the card (a menu, a file dialog), or has closed it: while it is open the
    /// card does not close by itself, wherever the pointer is.
    Hold(bool),
    /// A page's file dialog is open (`true`), or closed again. It is a window under the card: while it is open the card is
    /// folded away, so that all of the dialog shows, and it comes back when the dialog has closed.
    Dialog(bool),
    /// The launcher is open, or has closed: see [`Island::quiet`].
    Quiet(bool),
}

/// What Escape does while the card is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Escape {
    /// The page closed a layer of its own (a search, a month grid).
    Page,
    /// The grid is left for the page it was opened from.
    Grid,
    /// The card closes.
    Close,
}

/// Escape goes first to the grid if it shows, then to the page (`page_layer` asks it to close a layer of its own, and says
/// whether there was one), and only then closes the card. The page is asked only if the grid is not showing.
pub fn escape(grid: bool, page_layer: impl FnOnce() -> bool) -> Escape {
    if grid {
        Escape::Grid
    } else if page_layer() {
        Escape::Page
    } else {
        Escape::Close
    }
}

/// Whether the timer that redraws the minutes left of a keep-awake hold is wanted: while a hold runs and something shows
/// them (the strip or the card). At rest, or with no hold, nothing wakes up.
pub fn hold_timer_needed(holding: bool, mode: Mode) -> bool {
    holding && mode != Mode::Rest
}

/// What there is to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub mode: Mode,
    pub notice: Option<String>,
    /// Notices waiting behind the one shown.
    pub waiting: usize,
}

#[derive(Debug, Default)]
pub struct Island {
    expanded: bool,
    hover: bool,
    current: Option<(Notice, Instant)>,
    queue: VecDeque<Notice>,
    peek_until: Option<Instant>,
    linger_until: Option<Instant>,
    collapse_at: Option<Instant>,
    /// A page has a menu of its own open (see [`Input::Hold`]).
    held: bool,
    /// A page has a file dialog open (see [`Input::Dialog`]): kept apart from `held`, which a menu closing clears.
    dialog: bool,
    /// The open card is out of a dialog's way (see [`Input::Dialog`]).
    folded: bool,
    /// The launcher has the screen (see [`Input::Quiet`]).
    quiet: bool,
}

impl Island {
    /// The open card is waiting to close itself (the pointer left it).
    pub fn closing(&self) -> bool {
        self.collapse_at.is_some()
    }

    /// The card is open, but out of a dialog's way for now: its pages stay as they are, to come back to.
    pub fn folded(&self) -> bool {
        self.expanded && self.folded
    }

    /// The launcher is open: the Island stays at rest until it has closed.
    pub fn quiet(&self) -> bool {
        self.quiet
    }

    pub fn view(&self) -> View {
        // The pointer is still followed while quiet, so that the strip is right when it ends.
        let strip = !self.quiet
            && (self.hover
                || self.current.is_some()
                || self.peek_until.is_some()
                || self.linger_until.is_some());
        View {
            mode: if self.expanded && !self.folded {
                Mode::Expanded
            } else if strip {
                Mode::Strip
            } else {
                Mode::Rest
            },
            notice: self.current.as_ref().map(|(notice, _)| notice.text.clone()),
            waiting: self.queue.len(),
        }
    }

    /// Applies an input at `now`. Returns whether what there is to draw changed.
    pub fn update(&mut self, input: Input, now: Instant) -> bool {
        let before = self.view();
        // Nothing opens under the launcher, and a peek asked for now would be stale by the time it closed.
        if self.quiet && matches!(input, Input::Click | Input::Expand | Input::Peek(_)) {
            return false;
        }
        match input {
            Input::Enter => {
                self.hover = true;
                self.linger_until = None;
                self.collapse_at = None;
            }
            Input::Leave => {
                self.hover = false;
                if self.expanded {
                    // A held card waits for its menu or dialog to close.
                    if !self.held && !self.dialog {
                        self.collapse_at = Some(now + COLLAPSE);
                    }
                } else {
                    self.linger_until = Some(now + LINGER);
                }
                // A notice that was being read is not taken away at once.
                if let Some((_, until)) = &mut self.current {
                    *until = (*until).max(now + AFTER_HOVER);
                }
            }
            Input::Click => {
                // A card folded away for a dialog is asked for, not closed.
                self.expanded = std::mem::take(&mut self.folded) || !self.expanded;
                self.collapse_at = None;
                self.linger_until = None;
                // A card closed by a click with the pointer still on it stays a strip.
            }
            Input::Expand => {
                self.expanded = true;
                self.folded = false;
                self.collapse_at = None;
                self.linger_until = None;
            }
            Input::Escape => {
                self.expanded = false;
                self.folded = false;
                self.collapse_at = None;
            }
            Input::Outside => {
                // The pointer is not on the card, whatever the last Enter said; a closed card has nothing to close.
                if self.expanded {
                    self.expanded = false;
                    self.hover = false;
                    self.collapse_at = None;
                    self.linger_until = None;
                }
            }
            Input::Notice(notice) => self.notice(notice, now),
            Input::Peek(span) => {
                self.peek_until = Some(
                    self.peek_until
                        .map_or(now + span, |until| until.max(now + span)),
                );
            }
            Input::Tick => self.expire(now),
            Input::Key => {
                if self.expanded && self.collapse_at.is_some() {
                    self.collapse_at = Some(now + COLLAPSE);
                }
            }
            Input::Quiet(on) => self.set_quiet(on, now),
            Input::Hold(on) => {
                self.held = on;
                self.wait_to_close(now);
            }
            Input::Dialog(on) => {
                self.dialog = on;
                self.folded = on;
                if on {
                    // The card goes from under the pointer, whatever the last Enter said.
                    self.hover = false;
                    self.linger_until = None;
                }
                self.wait_to_close(now);
            }
        }
        self.view() != before
    }

    /// Something that holds the card has come or gone. Let go of with the pointer away, the card closes after the usual
    /// wait.
    fn wait_to_close(&mut self, now: Instant) {
        self.collapse_at = None;
        if !self.held && !self.dialog && self.expanded && !self.hover {
            self.collapse_at = Some(now + COLLAPSE);
        }
    }

    fn set_quiet(&mut self, on: bool, now: Instant) {
        // An end with no start (a launcher that only closes) leaves the card's timers alone.
        if on == self.quiet {
            return;
        }
        self.quiet = on;
        self.expanded = false;
        self.peek_until = None;
        self.linger_until = None;
        self.collapse_at = None;
        if on {
            // The notice that was up goes back to the head of the line.
            if let Some((shown, _)) = self.current.take() {
                self.queue.push_front(shown);
            }
        } else {
            self.current = self.queue.pop_front().map(|next| {
                let until = now + next.ttl;
                (next, until)
            });
        }
    }

    fn notice(&mut self, notice: Notice, now: Instant) {
        match &mut self.current {
            Some((shown, until)) if shown.key == notice.key => {
                *until = now + notice.ttl;
                *shown = notice;
                return;
            }
            None if !self.quiet => {
                self.current = Some((notice.clone(), now + notice.ttl));
                return;
            }
            _ => {}
        }
        if let Some(waiting) = self.queue.iter_mut().find(|n| n.key == notice.key) {
            *waiting = notice;
            return;
        }
        self.queue.push_back(notice);
        while self.queue.len() > QUEUE {
            self.queue.pop_front();
        }
    }

    fn expire(&mut self, now: Instant) {
        let due = |at: &mut Option<Instant>| {
            let is_due = at.is_some_and(|at| at <= now);
            if is_due {
                *at = None;
            }
            is_due
        };
        due(&mut self.peek_until);
        due(&mut self.linger_until);
        if due(&mut self.collapse_at) && !self.hover {
            self.expanded = false;
        }
        // A notice stays while it is being read.
        if !self.hover
            && self
                .current
                .as_ref()
                .is_some_and(|(_, until)| *until <= now)
        {
            self.current = self.queue.pop_front().map(|next| {
                let until = now + next.ttl;
                (next, until)
            });
        }
    }

    /// When [`Input::Tick`] is next needed, if ever.
    pub fn deadline(&self) -> Option<Instant> {
        if self.quiet {
            return None;
        }
        let notice = if self.hover {
            None
        } else {
            self.current.as_ref().map(|(_, until)| *until)
        };
        [notice, self.peek_until, self.linger_until, self.collapse_at]
            .into_iter()
            .flatten()
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn notice(key: &str, text: &str) -> Notice {
        Notice::new(key, text, secs(4))
    }

    #[test]
    fn a_dialog_folds_the_card_away_and_closing_it_brings_the_card_back() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        island.update(Input::Enter, t);
        island.update(Input::Dialog(true), t);
        assert_eq!(island.view().mode, Mode::Rest, "nothing over the dialog");
        // The card went from under the pointer, and it does not close behind the dialog however long that stays.
        island.update(Input::Leave, t);
        island.update(Input::Tick, t + secs(60));
        island.update(Input::Dialog(false), t + secs(60));
        assert_eq!(island.view().mode, Mode::Expanded, "back");
        // With the pointer away it then closes after the usual wait.
        island.update(Input::Tick, t + secs(60) + COLLAPSE);
        assert_eq!(island.view().mode, Mode::Rest);
    }

    #[test]
    fn a_card_asked_for_while_its_dialog_is_up_shows() {
        for ask in [Input::Click, Input::Expand] {
            let (mut island, t) = (Island::default(), Instant::now());
            island.update(Input::Expand, t);
            island.update(Input::Dialog(true), t);
            island.update(ask.clone(), t);
            assert_eq!(island.view().mode, Mode::Expanded, "{ask:?}");
        }
    }

    #[test]
    fn a_card_closed_while_its_dialog_is_up_stays_closed() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        island.update(Input::Dialog(true), t);
        island.update(Input::Escape, t);
        island.update(Input::Dialog(false), t);
        assert_eq!(island.view().mode, Mode::Rest);
    }

    #[test]
    fn a_menu_closing_does_not_let_go_of_the_card_while_a_dialog_is_up() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        island.update(Input::Dialog(true), t);
        island.update(Input::Click, t);
        island.update(Input::Hold(true), t);
        island.update(Input::Hold(false), t);
        island.update(Input::Tick, t + secs(60));
        assert_eq!(island.view().mode, Mode::Expanded, "the dialog holds it");
        // Nor does a dialog that closes under a menu that is still open.
        island.update(Input::Hold(true), t + secs(60));
        island.update(Input::Dialog(false), t + secs(60));
        island.update(Input::Tick, t + secs(120));
        assert_eq!(island.view().mode, Mode::Expanded, "the menu holds it");
    }

    #[test]
    fn a_card_is_folded_only_while_it_is_open_behind_a_dialog() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        assert!(!island.folded());
        island.update(Input::Dialog(true), t);
        assert!(island.folded(), "its pages stay as they are");
        island.update(Input::Escape, t);
        assert!(
            !island.folded(),
            "a card that was closed puts its pages away"
        );
    }

    #[test]
    fn quiet_closes_the_card_and_the_strip_at_once_and_nothing_opens_it() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Enter, t);
        island.update(Input::Expand, t);
        island.update(Input::Quiet(true), t);
        assert_eq!(island.view().mode, Mode::Rest);
        for input in [
            Input::Enter,
            Input::Click,
            Input::Expand,
            Input::Peek(secs(3)),
            Input::Leave,
        ] {
            island.update(input.clone(), t);
            assert_eq!(island.view().mode, Mode::Rest, "{input:?}");
        }
        assert_eq!(island.deadline(), None, "nothing wakes while quiet");
        island.update(Input::Quiet(false), t);
        assert_eq!(
            island.view().mode,
            Mode::Rest,
            "nothing that was asked for meanwhile opens late"
        );
    }

    #[test]
    fn an_end_of_quiet_that_never_began_leaves_an_open_card_to_close_itself() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        island.update(Input::Leave, t);
        island.update(Input::Quiet(false), t);
        assert_eq!(island.view().mode, Mode::Expanded);
        assert_eq!(island.deadline(), Some(t + COLLAPSE));
    }

    #[test]
    fn a_notice_waits_out_the_quiet_and_then_has_its_whole_time() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Notice(notice("a", "first")), t);
        island.update(Input::Quiet(true), t);
        assert_eq!(island.view().notice, None);
        island.update(Input::Notice(notice("b", "second")), t + secs(1));
        assert_eq!(island.view().notice, None);
        assert_eq!(island.view().mode, Mode::Rest);
        let later = t + secs(60);
        island.update(Input::Tick, later);
        island.update(Input::Quiet(false), later);
        assert_eq!(island.view().notice.as_deref(), Some("first"));
        assert_eq!(island.view().mode, Mode::Strip);
        assert_eq!(island.deadline(), Some(later + secs(4)));
        island.update(Input::Tick, later + secs(4));
        assert_eq!(island.view().notice.as_deref(), Some("second"));
    }

    #[test]
    fn typing_in_the_open_card_keeps_it_open_with_the_pointer_away() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        island.update(Input::Leave, t);
        island.update(Input::Key, t + secs(3));
        island.update(Input::Tick, t + secs(5));
        assert_eq!(
            island.view().mode,
            Mode::Expanded,
            "a key starts the wait again"
        );
        island.update(Input::Tick, t + secs(3) + COLLAPSE);
        assert_ne!(
            island.view().mode,
            Mode::Expanded,
            "then it closes as before"
        );
    }

    #[test]
    fn a_key_with_nothing_waiting_to_close_changes_nothing() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        assert!(!island.update(Input::Key, t));
        assert_eq!(
            island.deadline(),
            None,
            "the pointer is on the card: no wait"
        );
    }

    #[test]
    fn a_held_card_stays_open_while_the_pointer_is_away() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        island.update(Input::Hold(true), t);
        island.update(Input::Leave, t);
        island.update(Input::Tick, t + secs(60));
        assert_eq!(island.view().mode, Mode::Expanded, "held: no closing");
        island.update(Input::Hold(false), t + secs(60));
        island.update(Input::Tick, t + secs(60) + COLLAPSE);
        assert_ne!(
            island.view().mode,
            Mode::Expanded,
            "let go with the pointer away: it closes after the wait"
        );
    }

    #[test]
    fn letting_go_with_the_pointer_on_the_card_leaves_it_open() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Enter, t);
        island.update(Input::Click, t);
        island.update(Input::Hold(true), t);
        island.update(Input::Hold(false), t + secs(1));
        island.update(Input::Tick, t + secs(60));
        assert_eq!(island.view().mode, Mode::Expanded);
    }

    #[test]
    fn it_rests_until_something_happens() {
        let island = Island::default();
        assert_eq!(
            island.view(),
            View {
                mode: Mode::Rest,
                notice: None,
                waiting: 0
            }
        );
        assert_eq!(island.deadline(), None);
    }

    #[test]
    fn the_pointer_makes_a_strip_that_lingers_a_moment_after_it_leaves() {
        let (mut island, t) = (Island::default(), Instant::now());
        assert!(island.update(Input::Enter, t));
        assert_eq!(island.view().mode, Mode::Strip);
        assert!(
            !island.update(Input::Tick, t + secs(60)),
            "hovering never times out"
        );
        island.update(Input::Leave, t + secs(60));
        assert_eq!(island.view().mode, Mode::Strip);
        assert_eq!(island.deadline(), Some(t + secs(60) + LINGER));
        assert!(island.update(Input::Tick, t + secs(60) + LINGER));
        assert_eq!(island.view().mode, Mode::Rest);
        assert_eq!(island.deadline(), None);
    }

    #[test]
    fn coming_back_within_the_linger_keeps_the_strip_and_cancels_the_timer() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Enter, t);
        island.update(Input::Leave, t);
        island.update(Input::Enter, t + Duration::from_millis(300));
        island.update(Input::Tick, t + secs(5));
        assert_eq!(island.view().mode, Mode::Strip);
    }

    #[test]
    fn a_click_opens_the_card_and_another_closes_it() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Enter, t);
        island.update(Input::Click, t);
        assert_eq!(island.view().mode, Mode::Expanded);
        island.update(Input::Click, t);
        assert_eq!(
            island.view().mode,
            Mode::Strip,
            "the pointer is still on it"
        );
        island.update(Input::Click, t);
        island.update(Input::Escape, t);
        assert_eq!(island.view().mode, Mode::Strip);
        island.update(Input::Leave, t);
        island.update(Input::Tick, t + LINGER);
        assert_eq!(island.view().mode, Mode::Rest);
    }

    #[test]
    fn the_card_closes_itself_a_while_after_the_pointer_leaves_and_not_while_it_is_on() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Enter, t);
        island.update(Input::Click, t);
        island.update(Input::Tick, t + secs(600));
        assert_eq!(island.view().mode, Mode::Expanded);
        island.update(Input::Leave, t + secs(600));
        assert_eq!(island.deadline(), Some(t + secs(600) + COLLAPSE));
        island.update(Input::Tick, t + secs(601));
        assert_eq!(island.view().mode, Mode::Expanded);
        island.update(Input::Tick, t + secs(600) + COLLAPSE);
        assert_eq!(island.view().mode, Mode::Rest);
        // Coming back before it closes cancels it.
        island.update(Input::Click, t + secs(700));
        island.update(Input::Leave, t + secs(700));
        island.update(Input::Enter, t + secs(702));
        island.update(Input::Tick, t + secs(800));
        assert_eq!(island.view().mode, Mode::Expanded);
    }

    #[test]
    fn a_notice_shows_the_strip_for_its_time_and_then_the_island_rests() {
        let (mut island, t) = (Island::default(), Instant::now());
        assert!(island.update(Input::Notice(notice("a", "Claude finished")), t));
        assert_eq!(
            island.view(),
            View {
                mode: Mode::Strip,
                notice: Some("Claude finished".into()),
                waiting: 0
            }
        );
        assert_eq!(island.deadline(), Some(t + secs(4)));
        assert!(!island.update(Input::Tick, t + secs(3)));
        assert!(island.update(Input::Tick, t + secs(4)));
        assert_eq!(
            island.view(),
            View {
                mode: Mode::Rest,
                notice: None,
                waiting: 0
            }
        );
    }

    #[test]
    fn notices_wait_their_turn_and_one_with_the_same_key_replaces_instead_of_queueing() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Notice(notice("agents", "1 agent working")), t);
        island.update(Input::Notice(notice("net", "Wi-Fi connected")), t);
        island.update(Input::Notice(notice("net", "Wi-Fi: Hotel")), t);
        island.update(
            Input::Notice(notice("agents", "2 agents working")),
            t + secs(1),
        );
        assert_eq!(island.view().notice.as_deref(), Some("2 agents working"));
        assert_eq!(island.view().waiting, 1);
        // The shown one was renewed at t+1, so it ends at t+5; then the waiting one, with its own time.
        island.update(Input::Tick, t + secs(5));
        assert_eq!(island.view().notice.as_deref(), Some("Wi-Fi: Hotel"));
        assert_eq!(island.deadline(), Some(t + secs(9)));
        island.update(Input::Tick, t + secs(9));
        assert_eq!(island.view().mode, Mode::Rest);
    }

    #[test]
    fn too_many_waiting_notices_drop_the_oldest() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Notice(notice("shown", "x")), t);
        for n in 0..QUEUE + 3 {
            island.update(Input::Notice(notice(&format!("k{n}"), &format!("n{n}"))), t);
        }
        assert_eq!(island.view().waiting, QUEUE);
        island.update(Input::Tick, t + secs(4));
        assert_eq!(
            island.view().notice.as_deref(),
            Some("n3"),
            "n0 to n2 were dropped"
        );
    }

    #[test]
    fn a_notice_being_read_is_not_taken_away_and_stays_a_little_after_the_pointer_leaves() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Notice(notice("a", "Done")), t);
        island.update(Input::Enter, t + secs(1));
        assert_eq!(island.deadline(), None);
        island.update(Input::Tick, t + secs(30));
        assert_eq!(island.view().notice.as_deref(), Some("Done"));
        island.update(Input::Leave, t + secs(30));
        island.update(Input::Tick, t + secs(30) + LINGER);
        assert_eq!(island.view().notice.as_deref(), Some("Done"));
        island.update(Input::Tick, t + secs(30) + AFTER_HOVER);
        assert_eq!(island.view().notice, None);
    }

    #[test]
    fn a_notice_does_not_open_the_card_but_is_there_when_it_is_open() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Enter, t);
        island.update(Input::Click, t);
        island.update(Input::Notice(notice("a", "Done")), t);
        assert_eq!(island.view().mode, Mode::Expanded);
        assert_eq!(island.view().notice.as_deref(), Some("Done"));
    }

    #[test]
    fn a_peek_shows_the_strip_for_its_time_and_the_longest_wins() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Peek(secs(3)), t);
        island.update(Input::Peek(secs(1)), t);
        assert_eq!(island.view().mode, Mode::Strip);
        assert_eq!(island.deadline(), Some(t + secs(3)));
        island.update(Input::Tick, t + secs(3));
        assert_eq!(island.view().mode, Mode::Rest);
    }

    #[test]
    fn escape_closes_the_card_and_does_nothing_else() {
        let (mut island, t) = (Island::default(), Instant::now());
        assert!(!island.update(Input::Escape, t));
        island.update(Input::Click, t);
        assert!(island.update(Input::Escape, t));
        assert_eq!(island.view().mode, Mode::Rest);
    }

    #[test]
    fn a_click_outside_closes_the_open_card_and_leaves_a_closed_island_alone() {
        let (mut island, t) = (Island::default(), Instant::now());
        // Closed: nothing to close, and nothing changes (a strip stays a strip).
        island.update(Input::Enter, t);
        assert!(!island.update(Input::Outside, t));
        assert_eq!(island.view().mode, Mode::Strip);
        island.update(Input::Click, t);
        island.update(Input::Leave, t);
        assert!(
            island.deadline().is_some(),
            "the card would close by itself"
        );
        assert!(island.update(Input::Outside, t + secs(1)));
        assert_eq!(island.view().mode, Mode::Rest);
        assert_eq!(island.deadline(), None, "no timer is left behind");
    }

    #[test]
    fn a_click_outside_while_the_pointer_is_held_on_the_card_still_closes_it_to_rest() {
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        island.update(Input::Enter, t); // a page holds the card open the way the pointer does
        island.update(Input::Outside, t);
        assert_eq!(island.view().mode, Mode::Rest);
        assert_eq!(island.deadline(), None);
    }

    #[test]
    fn what_is_inside_the_card_keeps_it_open() {
        // Clicks in the card and on its satellites are not Outside (see outside.rs); a notice, a peek and a tick do not
        // close it either.
        let (mut island, t) = (Island::default(), Instant::now());
        island.update(Input::Expand, t);
        island.update(Input::Notice(notice("a", "Done")), t);
        island.update(Input::Peek(secs(2)), t);
        island.update(Input::Tick, t + secs(3));
        assert_eq!(island.view().mode, Mode::Expanded);
    }

    #[test]
    fn expand_opens_the_card_and_escape_closes_it() {
        let mut island = Island::default();
        let now = Instant::now();
        assert!(island.update(Input::Expand, now));
        assert_eq!(island.view().mode, Mode::Expanded);
        // Asking again changes nothing, where a click would close it.
        assert!(!island.update(Input::Expand, now));
        island.update(Input::Escape, now);
        assert_eq!(island.view().mode, Mode::Rest);
    }

    #[test]
    fn escape_goes_to_the_grid_then_the_page_then_the_card() {
        let mut asked = 0;
        // The grid shows: it is left, and the page is not asked.
        assert_eq!(
            escape(true, || {
                asked += 1;
                true
            }),
            Escape::Grid
        );
        assert_eq!(asked, 0);
        // A page with a layer open closes it.
        assert_eq!(escape(false, || true), Escape::Page);
        // Otherwise the card closes.
        assert_eq!(escape(false, || false), Escape::Close);
    }

    #[test]
    fn the_hold_timer_exists_only_while_a_hold_is_shown() {
        assert!(!hold_timer_needed(false, Mode::Expanded));
        assert!(!hold_timer_needed(true, Mode::Rest));
        assert!(hold_timer_needed(true, Mode::Strip));
        assert!(hold_timer_needed(true, Mode::Expanded));
    }
}
