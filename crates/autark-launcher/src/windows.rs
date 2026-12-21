//! Open windows, from Wayfire's IPC socket (`$WAYFIRE_SOCKET`, plugins `ipc` and `ipc-rules`): read when the launcher opens,
//! and one window focused when it is picked. Nothing is watched; without the socket there are no window results.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: i64,
    pub title: String,
    pub app_id: String,
}

#[derive(Deserialize)]
struct View {
    id: i64,
    #[serde(default)]
    title: String,
    #[serde(rename = "app-id", default)]
    app_id: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    mapped: bool,
    #[serde(rename = "last-focus-timestamp", default)]
    focused_at: i64,
}

/// The windows people would switch to, the one used last first: mapped toplevels (the bar, the dock and the launcher
/// are not).
pub fn parse(views: serde_json::Value) -> Vec<Window> {
    let mut views: Vec<View> = serde_json::from_value(views).unwrap_or_default();
    views.retain(|view| view.role == "toplevel" && view.mapped);
    views.sort_by_key(|view| std::cmp::Reverse(view.focused_at));
    views
        .into_iter()
        .map(|view| Window {
            id: view.id,
            title: view.title,
            app_id: view.app_id,
        })
        .collect()
}

/// What `wtype` presses to paste into a window of `app_id`: Ctrl+V, or Ctrl+Shift+V in a terminal, where Ctrl+V is a key
/// of the program running in it.
pub fn paste_keys(app_id: &str) -> &'static [&'static str] {
    const TERMINALS: [&str; 8] = [
        "foot",
        "footclient",
        "kitty",
        "alacritty",
        "konsole",
        "org.kde.konsole",
        "org.gnome.console",
        "com.mitchellh.ghostty",
    ];
    let id = app_id.to_lowercase();
    if id.contains("term") || TERMINALS.contains(&id.as_str()) {
        &[
            "-M", "ctrl", "-M", "shift", "v", "-m", "shift", "-m", "ctrl",
        ]
    } else {
        &["-M", "ctrl", "v", "-m", "ctrl"]
    }
}

/// The open windows; none when Wayfire's IPC isn't there.
pub fn list() -> Vec<Window> {
    request("window-rules/list-views", serde_json::json!({}))
        .map(parse)
        .unwrap_or_default()
}

/// Raises and focuses the window.
pub fn focus(id: i64) -> Result<(), String> {
    let reply = request("window-rules/focus-view", serde_json::json!({ "id": id }))
        .ok_or("Wayfire's IPC isn't on (add ipc and ipc-rules to its plugins)")?;
    match reply.get("error").and_then(serde_json::Value::as_str) {
        Some(error) => Err(error.to_owned()),
        None => Ok(()),
    }
}

/// One IPC call: a little-endian length, then JSON, each way. A reply that is an object with an `error` comes back as it is.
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

/// Wayfire's IPC socket: the one `$WAYFIRE_SOCKET` names (Wayfire sets it for what it starts), else the one it makes in the
/// runtime folder for the Wayland display this runs on (`wayfire-<display>-<x display>.socket`, among the folder's `names`),
/// for a launcher that was started some other way.
fn socket_path(
    named: Option<std::ffi::OsString>,
    runtime: Option<&std::ffi::OsStr>,
    display: Option<&std::ffi::OsStr>,
    names: Vec<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    if let Some(named) = named.filter(|named| !named.is_empty()) {
        return Some(named.into());
    }
    let prefix = format!("wayfire-{}-", display?.to_str().filter(|d| !d.is_empty())?);
    let mut found: Vec<&std::ffi::OsString> = names
        .iter()
        .filter(|name| {
            name.to_str()
                .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".socket"))
        })
        .collect();
    found.sort();
    Some(std::path::Path::new(runtime?).join(found.first()?))
}

fn call(
    socket: &std::ffi::OsStr,
    method: &str,
    data: serde_json::Value,
) -> Option<serde_json::Value> {
    let mut stream = UnixStream::connect(socket).ok()?;
    // The launcher waits on this as it opens, so a compositor that does not answer is given up on quickly.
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
    // No reply of Wayfire's is anywhere near this.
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

    #[test]
    fn a_terminal_gets_ctrl_shift_v_and_other_windows_ctrl_v() {
        for app in [
            "autark-terminal",
            "foot",
            "org.gnome.Console",
            "kitty",
            "Alacritty",
            "org.wezfurlong.wezterm",
        ] {
            assert_eq!(
                paste_keys(app),
                [
                    "-M", "ctrl", "-M", "shift", "v", "-m", "shift", "-m", "ctrl"
                ],
                "{app}"
            );
        }
        for app in ["firefox", "org.gnome.TextEditor", "autark-notes", ""] {
            assert_eq!(paste_keys(app), ["-M", "ctrl", "v", "-m", "ctrl"], "{app}");
        }
    }

    #[test]
    fn only_mapped_toplevels_are_listed_the_one_used_last_first() {
        let views = serde_json::json!([
            {"id": 1, "title": "old", "app-id": "foot", "role": "toplevel", "mapped": true, "last-focus-timestamp": 5},
            {"id": 2, "title": "autark-bar", "app-id": "autark-bar", "role": "desktop-environment", "mapped": true},
            {"id": 3, "title": "new", "app-id": "firefox", "role": "toplevel", "mapped": true, "last-focus-timestamp": 9},
            {"id": 4, "title": "unmapped", "role": "toplevel", "mapped": false},
        ]);
        let windows = parse(views);
        assert_eq!(
            windows
                .iter()
                .map(|w| (w.id, w.title.as_str(), w.app_id.as_str()))
                .collect::<Vec<_>>(),
            [(3, "new", "firefox"), (1, "old", "foot")]
        );
    }

    #[test]
    fn a_reply_that_is_not_a_list_is_no_windows() {
        assert_eq!(parse(serde_json::json!({"error": "nope"})), []);
        assert_eq!(parse(serde_json::json!(null)), []);
    }

    #[test]
    fn a_call_sends_the_method_and_its_data_and_reads_the_reply() {
        // A stand-in socket that answers one call, as Wayfire's would.
        use std::os::unix::net::UnixListener;
        let path = std::env::temp_dir().join(format!("autark-ipc-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut length = [0; 4];
            stream.read_exact(&mut length).unwrap();
            let mut body = vec![0; u32::from_le_bytes(length) as usize];
            stream.read_exact(&mut body).unwrap();
            let reply = serde_json::json!({"result": "ok"}).to_string();
            stream
                .write_all(&(reply.len() as u32).to_le_bytes())
                .unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        });
        let reply = call(
            path.as_os_str(),
            "window-rules/focus-view",
            serde_json::json!({ "id": 7 }),
        );
        let asked = server.join().unwrap();
        assert_eq!(reply.unwrap()["result"], "ok");
        assert_eq!(asked["method"], "window-rules/focus-view");
        assert_eq!(asked["data"]["id"], 7);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_socket_is_the_named_one_else_the_one_wayfire_made_for_this_display() {
        use std::ffi::{OsStr, OsString};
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
            "wayland-1",
            "wayfire-wayland-0-0.socket",
            "wayfire-wayland-1-.socket",
        ]);
        assert_eq!(
            socket_path(None, run, display, beside.clone()),
            Some("/run/user/1/wayfire-wayland-1-.socket".into())
        );
        assert_eq!(
            socket_path(os(""), run, display, beside.clone()),
            Some("/run/user/1/wayfire-wayland-1-.socket".into())
        );
        // Another display's socket is not this one's, and with none there is none.
        assert_eq!(
            socket_path(None, run, Some(OsStr::new("wayland-2")), beside.clone()),
            None
        );
        assert_eq!(socket_path(None, run, display, names(&["bus"])), None);
        assert_eq!(socket_path(None, None, display, beside.clone()), None);
        assert_eq!(socket_path(None, run, None, beside), None);
    }

    #[test]
    fn no_socket_is_no_answer() {
        assert!(
            call(
                std::ffi::OsStr::new("/nonexistent/socket"),
                "x",
                serde_json::json!({})
            )
            .is_none()
        );
    }
}
