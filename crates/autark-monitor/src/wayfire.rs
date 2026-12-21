//! Open windows over Wayfire's IPC socket (`$WAYFIRE_SOCKET`, plugins `ipc` and `ipc-rules`): who owns which window,
//! which one is in front, and a polite close of one. Nothing is watched; it is read when Quit apps opens and when it acts.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: i64,
    pub pid: u32,
    pub title: String,
    /// The window that has the keyboard now (else, by focus time, the one used last).
    pub frontmost: bool,
    /// When it last had the keyboard, in Wayfire's clock; 0 when not known.
    pub last_focus: i64,
}

/// The windows people see, from `window-rules/list-views`: mapped toplevels (the bar, the dock and the launcher are not).
/// The frontmost is the one Wayfire calls activated, else the one used last.
pub fn parse(views: &serde_json::Value) -> Vec<Window> {
    let Some(views) = views.as_array() else {
        return Vec::new();
    };
    let mut windows: Vec<(Window, bool, i64)> = views
        .iter()
        .filter(|view| view["role"] == "toplevel" && view["mapped"].as_bool().unwrap_or(false))
        .filter_map(|view| {
            Some((
                Window {
                    id: view["id"].as_i64()?,
                    pid: u32::try_from(view["pid"].as_i64()?).ok()?,
                    title: view["title"].as_str().unwrap_or_default().to_owned(),
                    frontmost: false,
                    last_focus: view["last-focus-timestamp"].as_i64().unwrap_or(0),
                },
                view["activated"].as_bool().unwrap_or(false),
                view["last-focus-timestamp"].as_i64().unwrap_or(0),
            ))
        })
        .collect();
    let front = windows
        .iter()
        .position(|(_, activated, _)| *activated)
        .or_else(|| {
            windows
                .iter()
                .enumerate()
                .max_by_key(|(_, (_, _, focused))| *focused)
                .map(|(index, _)| index)
        });
    if let Some(front) = front {
        windows[front].0.frontmost = true;
    }
    windows.into_iter().map(|(window, _, _)| window).collect()
}

/// The open windows; none when Wayfire's IPC isn't there.
pub fn list() -> Vec<Window> {
    request("window-rules/list-views", serde_json::json!({}))
        .map(|views| parse(&views))
        .unwrap_or_default()
}

/// Asks the window to close, as its close button does: the app may ask about unsaved work.
pub fn close(id: i64) -> Result<(), String> {
    let reply = request("window-rules/close-view", serde_json::json!({ "id": id }))
        .ok_or("Wayfire's IPC isn't on (add ipc and ipc-rules to its plugins)")?;
    match reply.get("error").and_then(serde_json::Value::as_str) {
        Some(error) => Err(error.to_owned()),
        None => Ok(()),
    }
}

fn request(method: &str, data: serde_json::Value) -> Option<serde_json::Value> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|runtime| !runtime.is_empty());
    let names = runtime
        .as_ref()
        .and_then(|runtime| std::fs::read_dir(runtime).ok())
        .map(|entries| entries.flatten().map(|entry| entry.file_name()).collect())
        .unwrap_or_default();
    let path = socket_path(
        std::env::var_os("WAYFIRE_SOCKET"),
        runtime.as_deref(),
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        names,
    )?;
    call(path.as_os_str(), method, data)
}

/// The socket `$WAYFIRE_SOCKET` names, else the one Wayfire made in the runtime folder for this Wayland display
/// (`wayfire-<display>-<x display>.socket`, among the folder's `names`).
fn socket_path(
    named: Option<OsString>,
    runtime: Option<&OsStr>,
    display: Option<&OsStr>,
    names: Vec<OsString>,
) -> Option<PathBuf> {
    if let Some(named) = named.filter(|named| !named.is_empty()) {
        return Some(named.into());
    }
    let prefix = format!("wayfire-{}-", display?.to_str().filter(|d| !d.is_empty())?);
    let mut found: Vec<&OsString> = names
        .iter()
        .filter(|name| {
            name.to_str()
                .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".socket"))
        })
        .collect();
    found.sort();
    Some(Path::new(runtime?).join(found.first()?))
}

/// One IPC call: a little-endian length, then JSON, each way.
fn call(socket: &OsStr, method: &str, data: serde_json::Value) -> Option<serde_json::Value> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .ok()?;
    stream
        .set_write_timeout(Some(Duration::from_millis(500)))
        .ok()?;
    let body = serde_json::json!({ "method": method, "data": data }).to_string();
    stream.write_all(&(body.len() as u32).to_le_bytes()).ok()?;
    stream.write_all(body.as_bytes()).ok()?;
    let mut length = [0; 4];
    stream.read_exact(&mut length).ok()?;
    let length = u32::from_le_bytes(length) as usize;
    if length > 4 << 20 {
        return None;
    }
    let mut reply = vec![0; length];
    stream.read_exact(&mut reply).ok()?;
    serde_json::from_slice(&reply).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(windows: &[Window]) -> Vec<(i64, u32, bool)> {
        windows.iter().map(|w| (w.id, w.pid, w.frontmost)).collect()
    }

    #[test]
    fn only_mapped_toplevels_are_listed_and_the_activated_one_is_in_front() {
        let views = serde_json::json!([
            {"id": 1, "pid": 100, "title": "a", "role": "toplevel", "mapped": true, "activated": false, "last-focus-timestamp": 9},
            {"id": 2, "pid": 5, "title": "bar", "role": "desktop-environment", "mapped": true},
            {"id": 3, "pid": 300, "title": "c", "role": "toplevel", "mapped": true, "activated": true, "last-focus-timestamp": 5},
            {"id": 4, "pid": 400, "role": "toplevel", "mapped": false},
        ]);
        assert_eq!(summary(&parse(&views)), [(1, 100, false), (3, 300, true)]);
    }

    #[test]
    fn with_none_activated_the_one_used_last_is_in_front() {
        let views = serde_json::json!([
            {"id": 1, "pid": 100, "role": "toplevel", "mapped": true, "last-focus-timestamp": 5},
            {"id": 2, "pid": 200, "role": "toplevel", "mapped": true, "last-focus-timestamp": 9},
        ]);
        assert_eq!(summary(&parse(&views)), [(1, 100, false), (2, 200, true)]);
    }

    #[test]
    fn a_view_without_an_id_or_a_pid_is_left_out_and_a_reply_that_is_not_a_list_is_no_windows() {
        let views = serde_json::json!([
            {"id": 1, "role": "toplevel", "mapped": true},
            {"pid": 7, "role": "toplevel", "mapped": true},
        ]);
        assert_eq!(parse(&views), []);
        assert_eq!(parse(&serde_json::json!({"error": "nope"})), []);
        assert_eq!(parse(&serde_json::json!(null)), []);
    }

    #[test]
    fn a_close_sends_the_method_and_the_id_and_an_error_reply_is_an_error() {
        use std::os::unix::net::UnixListener;
        let path = std::env::temp_dir().join(format!("autark-mon-ipc-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut length = [0; 4];
            stream.read_exact(&mut length).unwrap();
            let mut body = vec![0; u32::from_le_bytes(length) as usize];
            stream.read_exact(&mut body).unwrap();
            let reply = serde_json::json!({"error": "no such view"}).to_string();
            stream
                .write_all(&(reply.len() as u32).to_le_bytes())
                .unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        });
        let reply = call(
            path.as_os_str(),
            "window-rules/close-view",
            serde_json::json!({ "id": 7 }),
        )
        .unwrap();
        let asked = server.join().unwrap();
        assert_eq!(reply["error"], "no such view");
        assert_eq!(asked["method"], "window-rules/close-view");
        assert_eq!(asked["data"]["id"], 7);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_socket_is_the_named_one_else_the_one_wayfire_made_for_this_display() {
        let os = |text: &str| Some(OsString::from(text));
        let names = |names: &[&str]| names.iter().map(OsString::from).collect::<Vec<_>>();
        let run = Some(OsStr::new("/run/user/1"));
        let display = Some(OsStr::new("wayland-1"));
        assert_eq!(
            socket_path(os("/tmp/w.socket"), run, display, vec![]),
            Some("/tmp/w.socket".into())
        );
        let beside = names(&[
            "bus",
            "wayfire-wayland-0-0.socket",
            "wayfire-wayland-1-.socket",
        ]);
        assert_eq!(
            socket_path(None, run, display, beside.clone()),
            Some("/run/user/1/wayfire-wayland-1-.socket".into())
        );
        assert_eq!(
            socket_path(None, run, Some(OsStr::new("wayland-2")), beside.clone()),
            None
        );
        assert_eq!(socket_path(None, None, display, beside), None);
    }

    #[test]
    fn no_socket_is_no_answer() {
        assert!(
            call(
                OsStr::new("/nonexistent/socket"),
                "x",
                serde_json::json!({})
            )
            .is_none()
        );
    }
}
