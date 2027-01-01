//! Hearing that the network came back.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::prelude::*;

use super::{Mail, states};

/// A network coming up is told of several times over: the servers are asked no more often than this for it, and the
/// minute's check does the rest.
const AGAIN_AFTER: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct State {
    /// When the network's return last had the Inboxes asked.
    asked: Cell<Option<Instant>>,
}

/// Called once, as the window is made.
pub(super) fn watch(me: &Rc<Mail>) {
    let weak = Rc::downgrade(me);
    gio::NetworkMonitor::default().connect_network_changed(move |_, available| {
        if let Some(me) = weak.upgrade() {
            heard(&me, available);
        }
    });
}

/// What the network monitor says, or a test in its place.
pub fn heard(me: &Rc<Mail>, available: bool) {
    let lately = (me.net.asked.get()).is_some_and(|at| at.elapsed() < AGAIN_AFTER);
    if available && !lately && states::returning(me) {
        me.net.asked.set(Some(Instant::now()));
    }
}
