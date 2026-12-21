//! Whether a window covers the screen: the one with focus is full screen and not minimized. It is read from the
//! compositor's window list (the same events as the focused app's name, with nothing polled), and tells the Island to get
//! out of the way.

use autark_common::toplevels::Window;

use crate::shared::Shared;

/// Whether a full-screen window has the focus. A full-screen window that is not the focused one (on another workspace, or
/// behind the one in use) does not cover what the person is looking at.
pub fn covers(windows: &[Window]) -> bool {
    windows
        .iter()
        .any(|window| window.fullscreen && window.activated && !window.minimized)
}

/// Watches the compositor; `false` while no window covers the screen or the compositor lacks the protocol.
pub fn source() -> Shared<bool> {
    let shared = Shared::new(false);
    let watched = shared.clone();
    let result = autark_common::toplevels::watch(move |windows| {
        let covered = covers(windows);
        if watched.get() != covered {
            watched.set(covered);
        }
    });
    if let Err(err) = result {
        eprintln!("fullscreen: {err}");
    }
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u32, activated: bool, fullscreen: bool, minimized: bool) -> Window {
        Window {
            id,
            activated,
            fullscreen,
            minimized,
            ..Window::default()
        }
    }

    #[test]
    fn only_the_focused_full_screen_window_covers_the_screen() {
        assert!(!covers(&[]));
        assert!(covers(&[window(1, true, true, false)]));
        // Full screen but not the one in use, or put away: the Island stays.
        assert!(!covers(&[
            window(1, false, true, false),
            window(2, true, false, false)
        ]));
        assert!(!covers(&[window(1, true, true, true)]));
        assert!(covers(&[
            window(1, false, false, false),
            window(2, true, true, false)
        ]));
    }
}
