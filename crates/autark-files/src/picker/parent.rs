//! Keeping a dialog over the window of the app that asked for it, which belongs to another process. The portal passes
//! that window as `wayland:HANDLE`, a handle the app got for it from the compositor (xdg-foreign), or as `x11:XID`.

use gtk::prelude::*;

/// The handle in a portal's `parent_window`, if it names a Wayland window. An X11 one can't be a parent here: Autark is
/// a Wayland desktop, where an app under Xwayland gets its dialog as a window of its own.
fn wayland_handle(parent: &str) -> Option<&str> {
    parent
        .strip_prefix("wayland:")
        .filter(|handle| !handle.is_empty())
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
        for other in ["", "wayland:", "x11:1a2b", "abc", "Wayland:abc"] {
            assert_eq!(wayland_handle(other), None, "{other}");
        }
    }
}
