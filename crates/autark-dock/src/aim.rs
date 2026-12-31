//! Tells the compositor where each window's icon is, so that a minimised window goes into its icon and a restored one
//! comes out of it. The compositor's animation has nowhere to aim until the dock says so, with wlr-foreign-toplevel's
//! `set_rectangle`: a rectangle on a surface of the client that asks. That surface is GTK's, so this follows the windows
//! on GTK's own connection rather than on the one of its own that `autark_common::toplevels` has.

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::rc::Rc;

use gdk_wayland::prelude::*;
use gtk::{gdk, glib};
use wayland_client::protocol::{wl_output::WlOutput, wl_registry, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use crate::MARGIN;
use crate::config::Position;

/// A rectangle: x, y, width, height.
pub type Rect = (i32, i32, i32, i32);

/// The open windows as GTK's connection sees them.
pub struct Aim {
    connection: Connection,
    queue: RefCell<EventQueue<State>>,
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    windows: Vec<Target>,
    changed: bool,
}

struct Target {
    handle: ZwlrForeignToplevelHandleV1,
    app_id: String,
    /// The monitors it is on.
    outputs: Vec<WlOutput>,
    /// The rectangle last given.
    told: Option<Rect>,
}

impl Aim {
    /// Follows the open windows, and calls `on_change` when one opens, or changes app ID or monitor. None on a display
    /// that isn't Wayland's.
    pub fn new(display: &gdk::Display, on_change: impl Fn() + 'static) -> Option<Rc<Self>> {
        let display = display.downcast_ref::<gdk_wayland::WaylandDisplay>()?;
        let wl_display = display.wl_display()?;
        let connection = Connection::from_backend(wl_display.backend().upgrade()?);
        let queue: EventQueue<State> = connection.new_event_queue();
        wl_display.get_registry(&queue.handle(), ());
        let _ = connection.flush();
        let fd = connection.backend().poll_fd().as_raw_fd();
        let aim = Rc::new(Self {
            connection,
            queue: RefCell::new(queue),
            state: RefCell::default(),
        });
        // GTK reads the connection, and puts what is for this queue in it, before anything is dispatched.
        let followed = Rc::downgrade(&aim);
        glib_unix::unix_fd_add_local(fd, glib::IOCondition::IN, move |_, _| {
            let Some(aim) = followed.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if let Err(err) = aim.dispatch() {
                eprintln!("dock: windows no longer minimise into their icons: {err}");
                return glib::ControlFlow::Break;
            }
            if std::mem::take(&mut aim.state.borrow_mut().changed) {
                on_change();
            }
            glib::ControlFlow::Continue
        });
        Some(aim)
    }

    fn dispatch(&self) -> Result<usize, wayland_client::DispatchError> {
        self.queue
            .borrow_mut()
            .dispatch_pending(&mut self.state.borrow_mut())
    }

    /// Gives every window the rectangle on `surface` that `place` finds for its app ID and monitor. One that has it
    /// already is only told again when `again`: the compositor works out where on the screen it is as it is told, so a
    /// dock that has moved with its icons where they were has to say so.
    pub fn point(
        &self,
        surface: &WlSurface,
        again: bool,
        place: impl Fn(&str, &[WlOutput]) -> Option<Rect>,
    ) {
        // What was read while GTK drew has woken nothing (see `new`).
        let _ = self.dispatch();
        for window in &mut self.state.borrow_mut().windows {
            let Some(rect) = place(&window.app_id, &window.outputs) else {
                continue;
            };
            if window.told.replace(rect) != Some(rect) || again {
                let (x, y, width, height) = rect;
                window.handle.set_rectangle(surface, x, y, width, height);
            }
        }
        let _ = self.connection.flush();
    }
}

/// Where an icon is in a dock window of `window` size while the dock is shown, whether it is now or not. `shelf` and
/// `icon` are where the shelf and the icon on it are, both measured from the same point.
pub fn slot(position: Position, window: (i32, i32), shelf: Rect, icon: Rect) -> Rect {
    let (left, top, width, height) = shelf;
    let (x, y) = match position {
        Position::Bottom => ((window.0 - width) / 2, window.1 - MARGIN - height),
        Position::Left => (MARGIN, (window.1 - height) / 2),
        Position::Right => (window.0 - MARGIN - width, (window.1 - height) / 2),
    };
    (x + icon.0 - left, y + icon.1 - top, icon.2, icon.3)
}

/// The middle of the dock's edge of the screen, the size of an icon: for a window with no icon, or on another monitor
/// than the dock. The compositor takes a rectangle's place on the dock's monitor for one on the window's, so for a
/// monitor of another size (`theirs`, the dock's being `ours`) it is given as far from the dock's window as that
/// monitor's edge is.
pub fn edge(
    position: Position,
    window: (i32, i32),
    ours: (i32, i32),
    theirs: (i32, i32),
    size: i32,
) -> Rect {
    let (wider, taller) = (theirs.0 - ours.0, theirs.1 - ours.1);
    let (x, y) = match position {
        Position::Bottom => ((window.0 + wider - size) / 2, window.1 + taller - size),
        Position::Left => (0, (window.1 + taller - size) / 2),
        Position::Right => (window.0 + wider - size, (window.1 + taller - size) / 2),
    };
    (x, y, size, size)
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        _: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == ZwlrForeignToplevelManagerV1::interface().name
        {
            registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(name, version.min(3), queue, ());
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state.windows.push(Target {
                handle: toplevel,
                app_id: String::new(),
                outputs: Vec::new(),
                told: None,
            });
        }
    }

    event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Event;
        let Some(index) = state.windows.iter().position(|w| &w.handle == handle) else {
            return;
        };
        let window = &mut state.windows[index];
        match event {
            Event::AppId { app_id } => window.app_id = app_id,
            Event::OutputEnter { output } => window.outputs.push(output),
            Event::OutputLeave { output } => window.outputs.retain(|on| on != &output),
            Event::Closed => {
                state.windows.remove(index);
                handle.destroy();
                return;
            }
            // The title and the state, which change often, have no say in where the icon is.
            _ => return,
        }
        state.changed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_is_where_the_shown_dock_has_it_even_while_the_dock_is_hidden() {
        // A shelf 300 by 70 with its padding and border starting at (-11, -9), and an icon on it.
        let (shelf, icon) = ((-11, -9, 300, 70), (60, 0, 52, 52));
        // Centred along the bottom of a 1280 wide window, MARGIN above its edge.
        assert_eq!(
            slot(Position::Bottom, (1280, 108), shelf, icon),
            (490 + 71, 108 - MARGIN - 70 + 9, 52, 52)
        );
        let (shelf, icon) = ((-5, -11, 70, 300), (8, 60, 52, 52));
        assert_eq!(
            slot(Position::Left, (108, 768), shelf, icon),
            (MARGIN + 13, 234 + 71, 52, 52)
        );
        assert_eq!(
            slot(Position::Right, (108, 768), shelf, icon),
            (108 - MARGIN - 70 + 13, 234 + 71, 52, 52)
        );
    }

    #[test]
    fn a_window_with_no_icon_goes_to_the_middle_of_the_docks_edge() {
        let monitor = (1280, 800);
        assert_eq!(
            edge(Position::Bottom, (1280, 108), monitor, monitor, 52),
            (614, 56, 52, 52)
        );
        assert_eq!(
            edge(Position::Left, (108, 768), monitor, monitor, 52),
            (0, 358, 52, 52)
        );
        assert_eq!(
            edge(Position::Right, (108, 768), monitor, monitor, 52),
            (56, 358, 52, 52)
        );
    }

    #[test]
    fn on_a_monitor_of_another_size_it_is_the_middle_of_that_monitors_edge() {
        // The dock's window starts at y = 692 of its 1280x800 monitor; the other one is 1920x1200.
        let (x, y, width, height) =
            edge(Position::Bottom, (1280, 108), (1280, 800), (1920, 1200), 52);
        assert_eq!((x + width / 2, 692 + y + height), (960, 1200));
    }
}
