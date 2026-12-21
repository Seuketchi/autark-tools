//! Which app has the focus, from the compositor's wlr-foreign-toplevel list (the protocol Wayfire offers for it): the
//! app ID of the activated window, or none. The focus boost reads this; it never acts on a window.

use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};

use async_io::Async;
use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

#[derive(Clone, Default)]
struct Window {
    app_id: String,
    activated: bool,
}

#[derive(Default)]
struct State {
    manager: bool,
    /// Applied on each handle's `done`, as the protocol asks.
    pending: HashMap<ObjectId, Window>,
    windows: HashMap<ObjectId, Window>,
}

impl State {
    fn pending(&mut self, id: &ObjectId) -> &mut Window {
        let current = self.windows.get(id).cloned().unwrap_or_default();
        self.pending.entry(id.clone()).or_insert(current)
    }

    /// The app ID of the window that has the focus; none if no window does, or it has no app ID.
    fn focused(&self) -> Option<String> {
        self.windows
            .values()
            .find(|window| window.activated)
            .map(|window| window.app_id.clone())
            .filter(|app_id| !app_id.is_empty())
    }
}

pub struct Focus {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    fd: Async<OwnedFd>,
    /// What `changed` last returned.
    last: Option<String>,
}

impl Focus {
    pub fn connect() -> Result<Self, String> {
        let connection =
            Connection::connect_to_env().map_err(|error| format!("no Wayland display: {error}"))?;
        let mut queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        let mut state = State::default();
        for _ in 0..2 {
            queue
                .roundtrip(&mut state)
                .map_err(|error| format!("Wayland: {error}"))?;
        }
        if !state.manager {
            return Err("the compositor doesn't offer wlr-foreign-toplevel-management".into());
        }
        let fd = connection
            .as_fd()
            .try_clone_to_owned()
            .map_err(|error| format!("Wayland: {error}"))?;
        let fd = Async::new_nonblocking(fd).map_err(|error| format!("Wayland: {error}"))?;
        let last = state.focused();
        Ok(Self {
            connection,
            queue,
            state,
            fd,
            last,
        })
    }

    /// The app that has the focus now.
    pub fn current(&self) -> Option<String> {
        self.last.clone()
    }

    /// Waits until the focus moves to a different app (or to none), and returns it.
    pub async fn changed(&mut self) -> Result<Option<String>, String> {
        let failed = |error: &dyn std::fmt::Display| format!("Wayland: {error}");
        loop {
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(|error| failed(&error))?;
            self.connection.flush().map_err(|error| failed(&error))?;
            let focused = self.state.focused();
            if focused != self.last {
                self.last = focused.clone();
                return Ok(focused);
            }
            if let Some(guard) = self.queue.prepare_read() {
                self.fd.readable().await.map_err(|error| failed(&error))?;
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(error))
                        if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(failed(&error)),
                }
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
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
            state.manager = true;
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
            state.pending(&toplevel.id());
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
        let id = handle.id();
        match event {
            Event::AppId { app_id } => state.pending(&id).app_id = app_id,
            Event::State { state: states } => {
                let activated = states
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|bytes| u32::from_ne_bytes(*bytes))
                    .any(|value| value == zwlr_foreign_toplevel_handle_v1::State::Activated as u32);
                state.pending(&id).activated = activated;
            }
            Event::Done => {
                if let Some(window) = state.pending.remove(&id) {
                    state.windows.insert(id, window);
                }
            }
            Event::Closed => {
                state.pending.remove(&id);
                state.windows.remove(&id);
                handle.destroy();
            }
            _ => {}
        }
    }
}
