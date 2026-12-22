//! Keeping a dialog over the window of the app that asked for it, which belongs to another process. The portal passes
//! that window as `wayland:HANDLE`, a handle the app got for it from the compositor (xdg-foreign), or as `x11:XID`.

use gtk::prelude::*;

/// The longest handle taken. A compositor's own are a few dozen characters; one longer than a Wayland message can carry
/// ends the connection, and with it every dialog there is.
const LONGEST: usize = 256;

/// The handle in a portal's `parent_window`, if it names a Wayland window. An X11 one can't be a parent here: Autark is
/// a Wayland desktop, where an app under Xwayland gets its dialog as a window of its own.
fn wayland_handle(parent: &str) -> Option<&str> {
    parent
        .strip_prefix("wayland:")
        .filter(|handle| (1..=LONGEST).contains(&handle.len()))
}

/// Puts `window` over the window `parent` names. Call it before the window is presented. Whether it could: a dialog
/// with no parent is still one that can be used.
pub fn attach(window: &gtk::Window, parent: &str) -> bool {
    let Some(handle) = wayland_handle(parent) else {
        return false;
    };
    // The surface is there once the window is realized, and the parent has to be set before it is shown.
    WidgetExt::realize(window);
    window
        .surface()
        .and_downcast::<gdk_wayland::WaylandToplevel>()
        .is_some_and(|surface| surface.set_transient_for_exported(handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_wayland_window_can_be_the_parent() {
        assert_eq!(wayland_handle("wayland:abc-1:2"), Some("abc-1:2"));
        let longest = "a".repeat(LONGEST);
        let handle = |name: &str| wayland_handle(&format!("wayland:{name}")).map(str::to_owned);
        assert_eq!(handle(&longest), Some(longest.clone()));
        assert_eq!(handle(&format!("{longest}a")), None);
        assert_eq!(handle(&"a".repeat(10_000)), None);
        for other in ["", "wayland:", "x11:1a2b", "abc", "Wayland:abc"] {
            assert_eq!(wayland_handle(other), None, "{other}");
        }
    }
}
