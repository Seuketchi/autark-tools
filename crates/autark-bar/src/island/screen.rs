//! The screen in use. There is one Island, and it belongs on the output the person is working on: the one Wayfire has
//! focused. Wayfire says which over its IPC socket (`$WAYFIRE_SOCKET`, plugins `ipc` and `ipc-rules`): once when asked,
//! and then with an event each time another output gains focus. A thread blocks on the socket, so nothing polls.
//! Without the socket nothing is followed, and the Island stays where the compositor put it.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;

use serde_json::{Value, json};

/// The event that says another output is the one in use.
const FOCUS: &str = "output-gain-focus";
/// A message longer than this is not one of the two this reads.
const LONGEST: usize = 1 << 20;

/// The connector (`eDP-1`, `DP-2`) a message names: the answer to `window-rules/get-focused-output`, or an
/// `output-gain-focus` event.
fn named(message: &Value) -> Option<&str> {
    let answer = message.get("info");
    let event = (message.get("event").and_then(Value::as_str) == Some(FOCUS))
        .then(|| message.get("output"))
        .flatten();
    answer.or(event)?.get("name")?.as_str()
}

/// Which of the screens there are (by connector) is the one in use; none when it is not known, or not there yet.
pub fn pick(in_use: Option<&str>, connectors: &[Option<String>]) -> Option<usize> {
    let in_use = in_use?;
    connectors
        .iter()
        .position(|connector| connector.as_deref() == Some(in_use))
}

fn send(stream: &mut UnixStream, method: &str, data: Value) -> std::io::Result<()> {
    let body = json!({ "method": method, "data": data }).to_string();
    stream.write_all(&(body.len() as u32).to_le_bytes())?;
    stream.write_all(body.as_bytes())
}

fn receive(stream: &mut UnixStream) -> std::io::Result<Value> {
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > LONGEST {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(std::io::Error::from)
}

/// Asks which output is in use and then listens, calling `told` with each one until the socket ends or `told` says no
/// more.
fn listen(mut stream: UnixStream, mut told: impl FnMut(String) -> bool) -> std::io::Result<()> {
    send(&mut stream, "window-rules/get-focused-output", json!({}))?;
    send(
        &mut stream,
        "window-rules/events/watch",
        json!({ "events": [FOCUS] }),
    )?;
    loop {
        if let Some(name) = named(&receive(&mut stream)?)
            && !told(name.to_owned())
        {
            return Ok(());
        }
    }
}

/// The connection that is followed; dropping it hangs up, which ends the thread that reads it.
pub struct Following(UnixStream);

impl Drop for Following {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// Follows the output in use: its connector comes down `sender` now and whenever it changes, until what is returned is
/// dropped. `None` when there is no compositor socket to ask.
pub fn follow(sender: async_channel::Sender<String>) -> Option<Following> {
    let path = std::env::var_os("WAYFIRE_SOCKET")?;
    let stream = UnixStream::connect(path)
        .inspect_err(|err| eprintln!("island: screen: {err}"))
        .ok()?;
    let hangup = stream.try_clone().ok()?;
    std::thread::spawn(move || {
        // It ends with an error when the Island hangs up, and there is nothing to say about that.
        let _ = listen(stream, |name| sender.send_blocking(name).is_ok());
    });
    Some(Following(hangup))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_in_use_is_read_from_the_answer_and_from_the_event() {
        let answer = json!({ "result": "ok", "info": { "id": 1, "name": "eDP-1" } });
        assert_eq!(named(&answer), Some("eDP-1"));
        let event = json!({ "event": FOCUS, "output": { "id": 3, "name": "DP-2" } });
        assert_eq!(named(&event), Some("DP-2"));
        for other in [
            json!({ "result": "ok" }),
            json!({ "error": "No such method found!" }),
            json!({ "event": "view-mapped", "output": { "name": "DP-2" } }),
            json!({ "result": "ok", "info": null }),
        ] {
            assert_eq!(named(&other), None, "{other}");
        }
    }

    #[test]
    fn the_island_goes_to_the_screen_in_use_once_it_is_there() {
        let laptop = vec![Some("eDP-1".to_owned())];
        let both = vec![None, Some("eDP-1".to_owned()), Some("DP-2".to_owned())];
        assert_eq!(pick(Some("DP-2"), &both), Some(2));
        // Unplugged, or plugged in again and not yet known: no screen is named, and the compositor's choice holds.
        assert_eq!(pick(Some("DP-2"), &laptop), None);
        assert_eq!(pick(None, &both), None);
    }

    #[test]
    fn the_socket_is_asked_once_and_then_listened_to_until_hung_up() {
        let (ours, mut compositor) = UnixStream::pair().unwrap();
        let (sender, receiver) = async_channel::unbounded();
        let hangup = Following(ours.try_clone().unwrap());
        let reading = std::thread::spawn(move || {
            listen(ours, |name| sender.send_blocking(name).is_ok()).is_err()
        });
        let asked = receive(&mut compositor).unwrap();
        assert_eq!(asked["method"], "window-rules/get-focused-output");
        let watched = receive(&mut compositor).unwrap();
        assert_eq!(watched["method"], "window-rules/events/watch");
        assert_eq!(watched["data"]["events"], json!([FOCUS]));
        for message in [
            json!({ "result": "ok", "info": { "name": "eDP-1" } }),
            json!({ "result": "ok" }),
            json!({ "event": FOCUS, "output": { "name": "DP-2" } }),
        ] {
            let body = message.to_string();
            compositor
                .write_all(&(body.len() as u32).to_le_bytes())
                .unwrap();
            compositor.write_all(body.as_bytes()).unwrap();
        }
        assert_eq!(receiver.recv_blocking().unwrap(), "eDP-1");
        assert_eq!(receiver.recv_blocking().unwrap(), "DP-2");
        drop(hangup);
        assert!(reading.join().unwrap(), "hanging up ends the thread");
    }
}
