//! The clipboard through wlr-data-control. GTK's clipboard needs a focused window and a capture bound to a key
//! has none, so the compositor would refuse it. The picture is served from a thread of its own, on its own
//! connection, until something else is copied.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop, event_created_child};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1, zwlr_data_control_manager_v1, zwlr_data_control_offer_v1,
    zwlr_data_control_source_v1,
};

#[derive(Default)]
struct State {
    seat: Option<wl_seat::WlSeat>,
    manager: Option<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1>,
    /// What is served, and the types it is offered as.
    data: Arc<Vec<u8>>,
    types: &'static [&'static str],
    cancelled: bool,
    /// The pastes being written (see `paste`).
    pastes: Vec<JoinHandle<()>>,
}

/// How long pastes that are still being written may take once something else is copied, before the process may end.
const FINISH: Duration = Duration::from_secs(5);

/// How many pastes are written at once: more than anyone makes, and few enough that an app that asks again and again
/// cannot fill the process with threads.
const MAX_PASTES: usize = 32;
/// How long an app may read nothing of its paste before it is given up.
const STALLED: Duration = Duration::from_secs(30);

/// Writes `data` to the pipe `fd`, giving up when its reader takes nothing for `stalled`.
fn write_within(fd: OwnedFd, mut data: &[u8], stalled: Duration) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::Errno;
    let flags = rustix::fs::fcntl_getfl(&fd)?;
    rustix::fs::fcntl_setfl(&fd, flags | rustix::fs::OFlags::NONBLOCK)?;
    let timeout = Timespec {
        tv_sec: stalled.as_secs() as _,
        tv_nsec: stalled.subsec_nanos() as _,
    };
    while !data.is_empty() {
        match rustix::io::write(&fd, data) {
            Ok(written) => data = &data[written..],
            Err(Errno::INTR) => {}
            // The pipe is full: wait until there is room, or the reader is gone (the next write says so).
            Err(Errno::AGAIN) => match poll(&mut [PollFd::new(&fd, PollFlags::OUT)], Some(&timeout)) {
                Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            },
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Writes `data` to `fd`, the pipe of an app that pastes, on a thread of its own: a pipe holds 64 KB, so writing a
/// picture waits for the app to read it, and one that never does must not keep the others from pasting.
fn paste(data: Arc<Vec<u8>>, fd: OwnedFd) -> io::Result<JoinHandle<()>> {
    std::thread::Builder::new().spawn(move || {
        // An error is the app having closed its end, or not reading: there is no one to tell.
        let _ = write_within(fd, &data, STALLED);
    })
}

/// Waits for `pastes` to be written, for no longer than `limit`.
fn finish(pastes: &[JoinHandle<()>], limit: Duration) {
    let start = Instant::now();
    while start.elapsed() < limit && pastes.iter().any(|paste| !paste.is_finished()) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Puts `png` on the clipboard; the thread ends when another app takes the clipboard over.
pub fn serve(png: Vec<u8>) -> Result<JoinHandle<()>, String> {
    serve_as(png, &["image/png"])
}

/// Puts `text` on the clipboard, as the text types apps ask for.
pub fn serve_text(text: String) -> Result<JoinHandle<()>, String> {
    serve_as(
        text.into_bytes(),
        &[
            "text/plain;charset=utf-8",
            "text/plain",
            "UTF8_STRING",
            "STRING",
        ],
    )
}

fn serve_as(data: Vec<u8>, types: &'static [&'static str]) -> Result<JoinHandle<()>, String> {
    let connection =
        Connection::connect_to_env().map_err(|error| format!("no Wayland display: {error}"))?;
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let mut state = State {
        data: Arc::new(data),
        types,
        ..State::default()
    };
    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("Wayland: {error}"))?;
    let seat = state.seat.clone().ok_or("the compositor has no seat")?;
    let manager = state
        .manager
        .clone()
        .ok_or("the compositor doesn't offer wlr-data-control, so nothing can be copied")?;
    let source = manager.create_data_source(&handle, ());
    for mime in types {
        source.offer((*mime).into());
    }
    let device = manager.get_data_device(&seat, &handle, ());
    device.set_selection(Some(&source));
    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("Wayland: {error}"))?;
    Ok(std::thread::spawn(move || {
        while !state.cancelled {
            if queue.blocking_dispatch(&mut state).is_err() {
                break;
            }
        }
        source.destroy();
        device.destroy();
        drop(connection);
        finish(&state.pastes, FINISH);
    }))
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_seat" if state.seat.is_none() => {
                state.seat = Some(registry.bind(name, version.min(1), handle, ()))
            }
            "zwlr_data_control_manager_v1" => {
                state.manager = Some(registry.bind(name, version.min(2), handle, ()))
            }
            _ => {}
        }
    }
}

impl Dispatch<zwlr_data_control_source_v1::ZwlrDataControlSourceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { mime_type, fd }
                if state.types.contains(&mime_type.as_str()) =>
            {
                state.pastes.retain(|paste| !paste.is_finished());
                if state.pastes.len() >= MAX_PASTES {
                    eprintln!("autark-shot: {MAX_PASTES} apps are pasting already; one more gets nothing");
                    return;
                }
                match paste(state.data.clone(), fd) {
                    Ok(paste) => state.pastes.push(paste),
                    Err(error) => eprintln!("autark-shot: a paste could not be written: {error}"),
                }
            }
            zwlr_data_control_source_v1::Event::Cancelled => state.cancelled = true,
            _ => {}
        }
    }
}

impl Dispatch<zwlr_data_control_device_v1::ZwlrDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // Offers of what others copy, this one's own included; they're not read, only let go.
            zwlr_data_control_device_v1::Event::DataOffer { id } => id.destroy(),
            zwlr_data_control_device_v1::Event::Finished => state.cancelled = true,
            _ => {}
        }
    }

    event_created_child!(State, zwlr_data_control_device_v1::ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (zwlr_data_control_offer_v1::ZwlrDataControlOfferV1, ()),
    ]);
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: zwlr_data_control_manager_v1::ZwlrDataControlManagerV1);
delegate_noop!(State: ignore zwlr_data_control_offer_v1::ZwlrDataControlOfferV1);

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn an_app_that_never_reads_its_paste_does_not_hold_up_the_next_one() {
        // More than a pipe holds (64 KB), so a write to a pipe nobody reads blocks.
        let data = Arc::new(vec![7u8; 300_000]);
        let (stuck, writer) = std::io::pipe().unwrap();
        let first = paste(data.clone(), writer.into()).unwrap();
        let (mut reader, writer) = std::io::pipe().unwrap();
        let second = paste(data.clone(), writer.into()).unwrap();
        let mut read = Vec::new();
        reader.read_to_end(&mut read).unwrap();
        assert!(read == *data, "the second paste is whole");

        // The process ends all the same, but not before a paste that is being read is written.
        let start = Instant::now();
        finish(&[first, second], Duration::from_millis(200));
        assert!(start.elapsed() >= Duration::from_millis(200));
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(stuck);
    }

    #[test]
    fn a_paste_nobody_reads_is_given_up() {
        let (mut reader, writer) = std::io::pipe().unwrap();
        let start = Instant::now();
        let stalled = Duration::from_millis(200);
        let given_up = write_within(writer.into(), &[7; 300_000], stalled);
        assert_eq!(given_up.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() >= stalled);
        // The pipe is closed, so the app that reads on after all comes to an end.
        let mut read = Vec::new();
        reader.read_to_end(&mut read).unwrap();
        assert!(!read.is_empty() && read.len() < 300_000);

        // A slow reader is no stalled one.
        let (mut reader, writer) = std::io::pipe().unwrap();
        let slow = std::thread::spawn(move || {
            let (mut read, mut chunk) = (0, [0u8; 60_000]);
            loop {
                std::thread::sleep(Duration::from_millis(60));
                match reader.read(&mut chunk).unwrap() {
                    0 => return read,
                    some => read += some,
                }
            }
        });
        write_within(writer.into(), &[7; 500_000], stalled).unwrap();
        assert_eq!(slow.join().unwrap(), 500_000);
    }
}
