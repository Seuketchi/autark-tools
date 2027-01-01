//! Wayfire over its IPC socket (plugins `ipc` and `ipc-rules`), for the desktop widgets: where the screens are, what
//! the bar and the dock leave of them, and which windows lie over the desktop.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A rectangle in logical pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// A screen as Wayfire lists it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Output {
    /// What a view's `output-id` names.
    pub id: i64,
    /// Where it lies among the screens.
    pub geometry: Rect,
    /// What panels leave of it, from its own top left.
    pub workarea: Rect,
    /// The window set it shows, as a view's `wset-index` names it.
    pub wset: i64,
}

/// What the windows on a screen's shown workspace do to the widgets there.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Cover {
    /// No window: the desktop is showing.
    #[default]
    Clear,
    /// A window is open, and some widget still shows.
    InFront,
    /// Every widget lies under windows.
    Covered,
}

/// The open windows over `screen`'s shown workspace, in Wayfire's `window-rules/list-views` reply: each as far as it
/// reaches onto the screen, in the screen's own pixels. A minimised window is not among them, nor a shell surface.
pub fn windows(reply: &Value, screen: &Output) -> Vec<Rect> {
    let shown = Rect {
        x: 0,
        y: 0,
        width: screen.geometry.width,
        height: screen.geometry.height,
    };
    reply
        .as_array()
        .into_iter()
        .flatten()
        .filter(|view| {
            view["role"] == "toplevel"
                && view["mapped"] == true
                && view["minimized"] == false
                && view["output-id"].as_i64() == Some(screen.id)
                && view["wset-index"].as_i64() == Some(screen.wset)
        })
        // Placed from the shown workspace: another one's lies a screen's width or height away.
        .filter_map(|view| rect(view.get("geometry")?)?.within(shown))
        .collect()
}

/// What `windows` do to the widgets drawn at `cards`.
pub fn cover(cards: &[Rect], windows: &[Rect]) -> Cover {
    if windows.is_empty() {
        return Cover::Clear;
    }
    let under = |card: &Rect| {
        let mut showing = vec![*card];
        for &window in windows {
            showing = showing
                .into_iter()
                .flat_map(|piece| piece.without(window))
                .collect();
        }
        showing.is_empty()
    };
    if !cards.is_empty() && cards.iter().all(under) {
        Cover::Covered
    } else {
        Cover::InFront
    }
}

impl Rect {
    /// What it shares with `other`, if anything.
    fn within(self, other: Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = (self.x + self.width).min(other.x + other.width) - x;
        let height = (self.y + self.height).min(other.y + other.height) - y;
        (width > 0 && height > 0).then_some(Rect {
            x,
            y,
            width,
            height,
        })
    }

    /// What is left of it with `other` over it, in up to four pieces.
    fn without(self, other: Rect) -> Vec<Rect> {
        let Some(hidden) = self.within(other) else {
            return vec![self];
        };
        let (right, bottom) = (self.x + self.width, self.y + self.height);
        let (from, below) = (hidden.x + hidden.width, hidden.y + hidden.height);
        // Above and below the whole width, then left and right of what is hidden.
        [
            (self.x, self.y, self.width, hidden.y - self.y),
            (self.x, below, self.width, bottom - below),
            (self.x, hidden.y, hidden.x - self.x, hidden.height),
            (from, hidden.y, right - from, hidden.height),
        ]
        .into_iter()
        .filter(|&(_, _, width, height)| width > 0 && height > 0)
        .map(|(x, y, width, height)| Rect {
            x,
            y,
            width,
            height,
        })
        .collect()
    }
}

/// What can change which windows lie over the desktop. Only these are asked for: a title rewritten or a key pressed
/// wakes nobody.
const EVENTS: [&str; 10] = [
    "view-mapped",
    "view-unmapped",
    "view-geometry-changed",
    "view-minimized",
    "view-set-output",
    "view-wset-changed",
    "view-sticky",
    "wset-workspace-changed",
    "output-wset-changed",
    "output-layout-changed",
];

/// A connection Wayfire tells of changes on, until dropped.
pub struct Watch(UnixStream);

impl Drop for Watch {
    fn drop(&mut self) {
        // Ends the thread that waits on it.
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// Calls `changed`, from a thread of its own, when the windows over the desktop may have changed: once as soon as
/// Wayfire has taken the request, then at each event. `changed` is dropped when the connection ends.
pub fn watch(socket: &Path, changed: impl Fn() + Send + 'static) -> io::Result<Watch> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(WAIT))?;
    send(
        &mut stream,
        "window-rules/events/watch",
        json!({ "events": EVENTS }),
    )?;
    let mut hearing = stream.try_clone()?;
    std::thread::Builder::new()
        .name("wayfire-events".to_owned())
        .spawn(move || {
            // An event that does not parse still says something may have changed: only a read that fails ends it.
            while frame(&mut hearing).is_ok() {
                changed();
            }
        })?;
    Ok(Watch(stream))
}

/// Which of the screens lying at `places` is the first: the one at 0,0, else the leftmost, then the highest. The same
/// answer however they are listed, so one that goes off and on again does not take the widgets with it.
pub fn first(places: impl IntoIterator<Item = (i32, i32)>) -> Option<usize> {
    places
        .into_iter()
        .enumerate()
        .min_by_key(|&(_, (x, y))| (x != 0 || y != 0, x, y))
        .map(|(at, _)| at)
}

/// A rectangle as Wayfire writes one.
fn rect(value: &Value) -> Option<Rect> {
    // Wayfire writes these with a decimal point.
    let side = |key: &str| Some(value.get(key)?.as_f64()?.round() as i32);
    Some(Rect {
        x: side("x")?,
        y: side("y")?,
        width: side("width")?,
        height: side("height")?,
    })
}

/// The screens in Wayfire's `window-rules/list-outputs` reply; none when it is something else.
pub fn outputs(reply: &Value) -> Vec<Output> {
    reply
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|output| {
            Some(Output {
                id: output.get("id")?.as_i64()?,
                geometry: rect(output.get("geometry")?)?,
                workarea: rect(output.get("workarea")?)?,
                wset: output.get("wset-index")?.as_i64()?,
            })
        })
        .collect()
}

/// Wayfire's IPC socket.
pub fn socket() -> io::Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|runtime| !runtime.is_empty());
    let names = runtime
        .as_ref()
        .and_then(|runtime| std::fs::read_dir(runtime).ok())
        .map(|entries| entries.flatten().map(|entry| entry.file_name()).collect())
        .unwrap_or_default();
    let display = std::env::var("WAYLAND_DISPLAY").ok();
    socket_path(
        std::env::var_os("WAYFIRE_SOCKET"),
        runtime,
        display.as_deref(),
        names,
    )
    .ok_or_else(|| io::Error::other("no IPC socket (Wayfire's plugins ipc and ipc-rules)"))
}

/// Asks Wayfire for the first screen (see [`first`]). Blocks: run it off the main thread.
pub fn first_output() -> io::Result<Output> {
    first_of(&socket()?)
}

/// Asks Wayfire which windows lie over the first screen (see [`windows`]).
fn over_the_desktop(socket: &Path) -> io::Result<Vec<Rect>> {
    let screen = first_of(socket)?;
    let reply = call(socket, "window-rules/list-views", json!({}))?;
    if !reply.is_array() {
        return Err(io::Error::other(format!(
            "no views in Wayfire's reply: {reply}"
        )));
    }
    Ok(windows(&reply, &screen))
}

/// How long [`follow`] waits.
#[derive(Clone, Copy)]
pub struct Waits {
    /// From an answer to the next question, however fast the events come.
    pub gap: Duration,
    /// Before it asks again after a failure, and before it first connects again.
    pub again: Duration,
    /// The longest it grows to before connecting again.
    pub most: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            gap: Duration::from_millis(200),
            again: Duration::from_secs(1),
            most: Duration::from_secs(60),
        }
    }
}

enum Notice {
    Changed,
    Gone,
    Stop,
}

/// Says when the watch's thread drops it, which is when the connection ends.
struct Ear(mpsc::Sender<Notice>);

impl Ear {
    fn changed(&self) {
        let _ = self.0.send(Notice::Changed);
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        let _ = self.0.send(Notice::Gone);
    }
}

/// Ends its [`follow`] when dropped.
pub struct Follower(mpsc::Sender<Notice>);

impl Drop for Follower {
    fn drop(&mut self) {
        let _ = self.0.send(Notice::Stop);
    }
}

/// Failures in a row after which what was last heard no longer holds.
const GIVE_UP: u32 = 3;

/// Follows the windows over the first screen's desktop until dropped, from a thread of its own: `tell` hears them
/// each time they may have changed, None for a failure, which leaves what it last heard standing, and no windows once
/// failures go on. What fails is tried again for as long as it takes: a question and a connection, each after a wait
/// that grows from `again` to `most`.
pub fn follow(
    socket: impl Fn() -> io::Result<PathBuf> + Send + 'static,
    waits: Waits,
    tell: impl Fn(Option<Vec<Rect>>) + Send + 'static,
) -> io::Result<Follower> {
    let (send, notices) = mpsc::channel();
    let watching = send.clone();
    std::thread::Builder::new()
        .name("wayfire-follow".to_owned())
        .spawn(move || {
            let mut failures: u32 = 0;
            let mut wait = waits.again;
            let failed = |failures: &mut u32, why: &str| {
                // Said once, until it answers again.
                if *failures == 0 {
                    eprintln!("desk: which windows lie over the desktop: {why}");
                }
                *failures = failures.saturating_add(1);
                tell((*failures >= GIVE_UP).then(Vec::new));
            };
            loop {
                let ear = Ear(watching.clone());
                let connected =
                    socket().and_then(|path| Ok((watch(&path, move || ear.changed())?, path)));
                match connected {
                    // The watch ends its connection when it is dropped, at the end of this arm.
                    Ok((_watch, path)) => {
                        // Set after a failure: how long until it asks again with nothing heard.
                        let mut again = None;
                        'heard: loop {
                            let first = if let Some(after) = again {
                                match notices.recv_timeout(after) {
                                    Ok(notice) => notice,
                                    Err(RecvTimeoutError::Timeout) => Notice::Changed,
                                    Err(RecvTimeoutError::Disconnected) => return,
                                }
                            } else {
                                match notices.recv() {
                                    Ok(notice) => notice,
                                    Err(_) => return,
                                }
                            };
                            // One question stands for every notice so far.
                            for notice in std::iter::once(first).chain(notices.try_iter()) {
                                match notice {
                                    Notice::Changed => {}
                                    Notice::Gone => break 'heard,
                                    Notice::Stop => return,
                                }
                            }
                            match over_the_desktop(&path) {
                                Ok(windows) => {
                                    (failures, wait, again) = (0, waits.again, None);
                                    tell(Some(windows));
                                }
                                Err(err) => {
                                    failed(&mut failures, &err.to_string());
                                    // Further apart once it looks to be for good.
                                    again = Some(match again {
                                        Some(after) if failures >= GIVE_UP => {
                                            (after * 2).min(waits.most)
                                        }
                                        _ => waits.again,
                                    });
                                }
                            }
                            std::thread::sleep(waits.gap);
                        }
                        failed(&mut failures, "Wayfire ended the connection");
                    }
                    Err(err) => failed(&mut failures, &err.to_string()),
                }
                if stopped_within(&notices, wait) {
                    return;
                }
                wait = (wait * 2).min(waits.most);
            }
        })?;
    Ok(Follower(send))
}

/// Waits `wait` out, unless told to stop. Anything else heard meanwhile is of a connection that has gone.
fn stopped_within(notices: &mpsc::Receiver<Notice>, wait: Duration) -> bool {
    let until = Instant::now() + wait;
    loop {
        match notices.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Notice::Stop) | Err(RecvTimeoutError::Disconnected) => return true,
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => return false,
        }
    }
}

fn first_of(socket: &Path) -> io::Result<Output> {
    let reply = call(socket, "window-rules/list-outputs", json!({}))?;
    let mut outputs = outputs(&reply);
    let at = first(outputs.iter().map(|o| (o.geometry.x, o.geometry.y)))
        .ok_or_else(|| io::Error::other(format!("no screens in Wayfire's reply: {reply}")))?;
    Ok(outputs.swap_remove(at))
}

/// The socket `$WAYFIRE_SOCKET` names, else the one Wayfire made in the runtime folder for this Wayland display
/// (`wayfire-<display>-<x display>.socket`, among the folder's `names`).
fn socket_path(
    named: Option<OsString>,
    runtime: Option<OsString>,
    display: Option<&str>,
    names: Vec<OsString>,
) -> Option<PathBuf> {
    if let Some(named) = named.filter(|named| !named.is_empty()) {
        return Some(named.into());
    }
    let prefix = format!("wayfire-{}-", display.filter(|d| !d.is_empty())?);
    let found = names
        .iter()
        .filter(|name| {
            let name = OsStr::to_str(name);
            name.is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".socket"))
        })
        .min()?;
    Some(Path::new(&runtime?).join(found))
}

/// How long a compositor is given to answer.
const WAIT: Duration = Duration::from_millis(500);

/// One call: a little-endian length, then JSON, each way. A compositor that does not answer is given up on.
pub fn call(socket: &Path, method: &str, data: Value) -> io::Result<Value> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(WAIT))?;
    stream.set_write_timeout(Some(WAIT))?;
    send(&mut stream, method, data)?;
    receive(&mut stream)
}

fn send(stream: &mut UnixStream, method: &str, data: Value) -> io::Result<()> {
    let body = json!({ "method": method, "data": data }).to_string();
    let length = u32::try_from(body.len()).map_err(io::Error::other)?;
    stream.write_all(&length.to_le_bytes())?;
    stream.write_all(body.as_bytes())
}

fn receive(stream: &mut UnixStream) -> io::Result<Value> {
    serde_json::from_slice(&frame(stream)?).map_err(io::Error::other)
}

/// One message as it lies on the socket.
fn frame(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    // No reply of Wayfire's is anywhere near this.
    if length > 4 << 20 {
        return Err(io::Error::other("the reply is too long"));
    }
    let mut reply = vec![0; length];
    stream.read_exact(&mut reply)?;
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;

    /// As Wayfire 0.11 lists two screens, the one at 0,0 second.
    fn listed() -> Value {
        json!([
            {"id": 2, "name": "HDMI-A-1", "geometry": {"x": 1920.0, "y": 0.0, "width": 2560.0, "height": 1440.0},
             "workarea": {"x": 0.0, "y": 0.0, "width": 2560.0, "height": 1440.0}, "wset-index": 2},
            {"id": 1, "name": "eDP-1", "geometry": {"x": 0.0, "y": 0.0, "width": 1920.0, "height": 1080.0},
             "workarea": {"x": 0.0, "y": 32.0, "width": 1920.0, "height": 966.0}, "wset-index": 1},
        ])
    }

    #[test]
    fn the_first_screen_is_the_one_at_the_origin_however_they_are_listed() {
        assert_eq!(first([(1920, 0), (0, 0)]), Some(1));
        assert_eq!(first([(0, 0), (1920, 0)]), Some(0));
        // None there: the leftmost, then the highest, whatever the order.
        assert_eq!(first([(1920, 0), (0, 1080)]), Some(1));
        assert_eq!(first([(0, 1080), (1920, 0)]), Some(0));
        assert_eq!(first([]), None);
    }

    #[test]
    fn wayfires_screens_say_what_the_panels_leave_of_the_first() {
        let outputs = outputs(&listed());
        assert_eq!(outputs.len(), 2);
        let at = first(outputs.iter().map(|o| (o.geometry.x, o.geometry.y))).unwrap();
        assert_eq!(outputs[at].id, 1);
        assert_eq!(
            outputs[at].workarea,
            Rect {
                x: 0,
                y: 32,
                width: 1920,
                height: 966
            }
        );
    }

    /// Wayfire writes a screen's sides with a decimal point (`"width":1920.0`), its id without one.
    #[test]
    fn wayfires_sides_are_read_with_their_decimal_point() {
        let reply = r#"[{"geometry":{"height":1080.0,"width":1920.0,"x":0.0,"y":0.0},"id":1,"name":"HEADLESS-1",
            "workarea":{"height":1048.0,"width":1920.0,"x":0.0,"y":32.0},"wset-index":1}]"#;
        let outputs = outputs(&serde_json::from_str(reply).unwrap());
        assert_eq!(
            outputs.first().map(|output| output.workarea),
            Some(Rect {
                x: 0,
                y: 32,
                width: 1920,
                height: 1048
            })
        );
    }

    /// Recorded from Wayfire 0.11 in the sandbox (the fields that are read, and a few that say what each is): the
    /// wallpaper, the bar, the widgets, a terminal on this workspace, one sent to another and one minimised.
    fn recorded() -> Value {
        serde_json::from_str(
            r#"[
            {"id":3,"app-id":"autark-wallpaper","role":"desktop-environment","mapped":true,"minimized":false,"layer":"background",
             "output-id":1,"wset-index":-1,"geometry":{"x":0.0,"y":0.0,"width":1920.0,"height":1080.0}},
            {"id":5,"app-id":"autark-bar","role":"desktop-environment","mapped":true,"minimized":false,"layer":"top",
             "output-id":1,"wset-index":-1,"geometry":{"x":0.0,"y":0.0,"width":1920.0,"height":32.0}},
            {"id":9,"app-id":"autark-desktop-widgets","role":"desktop-environment","mapped":true,"minimized":false,
             "layer":"bottom","output-id":1,"wset-index":-1,"geometry":{"x":0.0,"y":0.0,"width":1920.0,"height":1080.0}},
            {"id":10,"app-id":"lk.window1","role":"toplevel","mapped":true,"minimized":false,"layer":"workspace",
             "output-id":1,"wset-index":1,"geometry":{"x":424.0,"y":136.0,"width":600.0,"height":400.0}},
            {"id":12,"app-id":"lk.window2","role":"toplevel","mapped":true,"minimized":false,"layer":"workspace",
             "output-id":1,"wset-index":1,"geometry":{"x":2896.0,"y":300.0,"width":820.0,"height":640.0}},
            {"id":14,"app-id":"lk.window3","role":"toplevel","mapped":true,"minimized":true,"layer":"workspace",
             "output-id":1,"wset-index":1,"geometry":{"x":100.0,"y":600.0,"width":300.0,"height":200.0}}
        ]"#,
        )
        .unwrap()
    }

    /// The screen the list was recorded on.
    fn screen() -> Output {
        Output {
            id: 1,
            geometry: at(0, 0, 1920, 1080),
            workarea: at(0, 32, 1920, 966),
            wset: 1,
        }
    }

    fn at(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// The recorded list with `key` of the view `id` changed.
    fn changed(id: i64, key: &str, value: Value) -> Value {
        let mut views = recorded();
        for view in views.as_array_mut().unwrap() {
            if view["id"] == id {
                view[key] = value.clone();
            }
        }
        views
    }

    #[test]
    fn only_an_open_window_of_this_workspace_lies_over_the_desktop() {
        // The first terminal alone: not the one on another workspace, the minimised one or a shell surface.
        assert_eq!(windows(&recorded(), &screen()), [at(424, 136, 600, 400)]);
    }

    #[test]
    fn a_minimised_window_counts_again_when_it_is_restored() {
        let restored = windows(&changed(14, "minimized", json!(false)), &screen());
        assert_eq!(restored, [at(424, 136, 600, 400), at(100, 600, 300, 200)]);
    }

    #[test]
    fn a_window_of_another_screen_or_set_or_not_up_does_not_count() {
        for (key, value) in [
            ("output-id", json!(2)),
            ("wset-index", json!(2)),
            ("mapped", json!(false)),
        ] {
            assert_eq!(windows(&changed(10, key, value), &screen()), [], "{key}");
        }
        assert_eq!(windows(&json!({"error": "no"}), &screen()), []);
    }

    /// Wayfire gives a window of another workspace a place a screen's width or height away.
    #[test]
    fn a_window_across_the_edge_counts_for_what_is_on_the_screen() {
        let moved = |x: f64, y: f64| {
            let geometry = json!({"x": x, "y": y, "width": 600.0, "height": 400.0});
            windows(&changed(10, "geometry", geometry), &screen())
        };
        assert_eq!(moved(1700.0, 100.0), [at(1700, 100, 220, 400)]);
        assert_eq!(moved(-220.0, -980.0), []);
        assert_eq!(moved(-220.0, -100.0), [at(0, 0, 380, 300)]);
        assert_eq!(moved(1920.0, 0.0), []);
    }

    #[test]
    fn covered_is_every_card_under_windows_and_in_front_is_any_window() {
        let cards = [at(48, 56, 352, 352), at(600, 56, 168, 168)];
        assert_eq!(cover(&cards, &[]), Cover::Clear);
        // Beside every card, or over one of the two only.
        assert_eq!(cover(&cards, &[at(1000, 500, 400, 400)]), Cover::InFront);
        assert_eq!(cover(&cards, &[at(0, 0, 450, 450)]), Cover::InFront);
        assert_eq!(cover(&cards, &[at(0, 0, 800, 450)]), Cover::Covered);
        // Windows cover together; a line of pixels left showing is not covered.
        let halves = [at(0, 0, 200, 450), at(200, 0, 600, 450)];
        assert_eq!(cover(&cards, &halves), Cover::Covered);
        let gap = [at(0, 0, 200, 450), at(201, 0, 600, 450)];
        assert_eq!(cover(&cards, &gap), Cover::InFront);
        let around = [
            at(0, 0, 800, 100),
            at(0, 100, 100, 300),
            at(300, 100, 500, 300),
            at(0, 400, 800, 100),
        ];
        assert_eq!(cover(&cards, &around), Cover::InFront);
        // With no card drawn there is nothing to cover: what a card waits for is still read.
        assert_eq!(cover(&[], &[at(0, 0, 1920, 1080)]), Cover::InFront);
    }

    #[test]
    fn a_watch_asks_for_the_events_by_name_and_says_each_one_until_dropped() {
        let path = std::env::temp_dir().join(format!("autark-desk-watch-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let (heard, hear) = std::sync::mpsc::channel();
        let watch = watch(&path, move || {
            let _ = heard.send(());
        })
        .unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut stream = listener.accept().expect("nobody connected").0;
        stream.set_nonblocking(false).unwrap();
        let wait = Duration::from_secs(5);
        stream.set_read_timeout(Some(wait)).unwrap();
        let asked = read_message(&mut stream);
        assert_eq!(asked["method"], "window-rules/events/watch");
        let events = asked["data"]["events"].as_array().unwrap();
        for event in ["view-mapped", "view-minimized", "wset-workspace-changed"] {
            assert!(events.contains(&json!(event)), "{event}");
        }
        // A title rewritten or a key pressed must not wake anyone.
        assert!(!events.contains(&json!("view-title-changed")));
        // The reply, then an event: each may have changed something.
        for said in [json!({"result": "ok"}), json!({"event": "view-mapped"})] {
            write_message(&mut stream, &said);
            hear.recv_timeout(wait).unwrap();
        }
        drop(watch);
        assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0, "still connected");
        std::fs::remove_file(&path).unwrap();
    }

    fn read_message(stream: &mut UnixStream) -> Value {
        let mut length = [0; 4];
        stream.read_exact(&mut length).unwrap();
        let mut body = vec![0; u32::from_le_bytes(length) as usize];
        stream.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    fn write_message(stream: &mut UnixStream, message: &Value) {
        let body = message.to_string();
        stream
            .write_all(&(body.len() as u32).to_le_bytes())
            .unwrap();
        stream.write_all(body.as_bytes()).unwrap();
    }

    /// A Wayfire that answers as told, over a socket a test can take away.
    #[derive(Clone)]
    struct Fake {
        path: PathBuf,
        state: Arc<Mutex<FakeState>>,
    }

    #[derive(Default)]
    struct FakeState {
        /// The windows of the shown workspace.
        windows: Vec<Rect>,
        /// Leave questions unanswered.
        mute: bool,
        /// Answer them with an error.
        refuse: bool,
        /// Questions about the views.
        asked: usize,
        watching: Vec<UnixStream>,
        serving: Option<Arc<AtomicBool>>,
    }

    impl Fake {
        /// Not yet serving.
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("autark-desk-{name}-{}", std::process::id()));
            let _ = std::fs::remove_file(&path);
            Self {
                path,
                state: Arc::default(),
            }
        }

        fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
            self.state.lock().unwrap()
        }

        fn serve(&self) {
            let listener = UnixListener::bind(&self.path).unwrap();
            listener.set_nonblocking(true).unwrap();
            let serving = Arc::new(AtomicBool::new(true));
            self.state().serving = Some(serving.clone());
            let fake = self.clone();
            std::thread::spawn(move || {
                while serving.load(Ordering::Relaxed) {
                    let Ok((stream, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    };
                    stream.set_nonblocking(false).unwrap();
                    let fake = fake.clone();
                    std::thread::spawn(move || fake.answer(stream));
                }
            });
        }

        fn answer(&self, mut stream: UnixStream) {
            let asked = read_message(&mut stream);
            let method = asked["method"].as_str().unwrap().to_owned();
            if method == "window-rules/events/watch" {
                write_message(&mut stream, &json!({"result": "ok"}));
                self.state().watching.push(stream);
                return;
            }
            let reply = {
                let mut state = self.state();
                if method == "window-rules/list-views" {
                    state.asked += 1;
                }
                if state.mute {
                    None
                } else if state.refuse {
                    Some(json!({"error": "no such method"}))
                } else if method == "window-rules/list-outputs" {
                    Some(listed())
                } else {
                    let views = state.windows.iter().map(|w| {
                        json!({"role": "toplevel", "mapped": true, "minimized": false, "output-id": 1,
                               "wset-index": 1, "geometry":
                               {"x": w.x, "y": w.y, "width": w.width, "height": w.height}})
                    });
                    Some(Value::Array(views.collect()))
                }
            };
            match reply {
                Some(reply) => write_message(&mut stream, &reply),
                // Until the caller gives up.
                None => {
                    let _ = stream.read(&mut [0; 1]);
                }
            }
        }

        /// As a compositor's socket goes: nobody listens, and the connections end.
        fn cut(&self) {
            let mut state = self.state();
            if let Some(serving) = state.serving.take() {
                serving.store(false, Ordering::Relaxed);
            }
            for stream in state.watching.drain(..) {
                let _ = stream.shutdown(Shutdown::Both);
            }
            drop(state);
            // The listener goes with its thread.
            std::thread::sleep(Duration::from_millis(30));
            std::fs::remove_file(&self.path).unwrap();
        }

        fn say(&self, frame: &[u8]) {
            for stream in &mut self.state().watching {
                let length = (frame.len() as u32).to_le_bytes();
                stream.write_all(&length).unwrap();
                stream.write_all(frame).unwrap();
            }
        }

        fn event(&self) {
            self.say(br#"{"event":"view-geometry-changed"}"#);
        }

        /// Follows it with waits short enough for a test.
        fn follow(&self) -> (Follower, mpsc::Receiver<Option<Vec<Rect>>>) {
            self.follow_with(Waits {
                gap: Duration::from_millis(100),
                again: Duration::from_millis(50),
                most: Duration::from_millis(200),
            })
        }

        fn follow_with(&self, waits: Waits) -> (Follower, mpsc::Receiver<Option<Vec<Rect>>>) {
            let (tell, told) = mpsc::channel();
            let path = self.path.clone();
            let follower = follow(
                move || Ok(path.clone()),
                waits,
                move |windows| {
                    let _ = tell.send(windows);
                },
            );
            (follower.unwrap(), told)
        }
    }

    /// What is told until `wanted`, which must come within a few seconds.
    fn until(told: &mpsc::Receiver<Option<Vec<Rect>>>, wanted: &[Rect]) -> Vec<Option<Vec<Rect>>> {
        let mut heard = Vec::new();
        let wanted = Some(wanted.to_vec());
        while heard.last() != Some(&wanted) {
            match told.recv_timeout(Duration::from_secs(3)) {
                Ok(next) => heard.push(next),
                Err(err) => panic!("never told {wanted:?}: {err}, after {heard:?}"),
            }
        }
        heard
    }

    fn window(x: i32) -> Rect {
        at(x, 100, 600, 400)
    }

    #[test]
    fn a_socket_that_is_not_there_yet_is_looked_for_again() {
        let fake = Fake::new("late");
        fake.state().windows = vec![window(1)];
        let (_follower, told) = fake.follow();
        // Said at once that it could not be asked, which leaves what was known standing.
        assert_eq!(told.recv_timeout(Duration::from_secs(3)), Ok(None));
        std::thread::sleep(Duration::from_millis(400));
        fake.serve();
        until(&told, &[window(1)]);
    }

    #[test]
    fn a_lost_answer_keeps_what_was_heard_and_is_asked_again() {
        let fake = Fake::new("mute");
        fake.state().windows = vec![window(1)];
        fake.serve();
        let (_follower, told) = fake.follow();
        until(&told, &[window(1)]);
        fake.state().mute = true;
        fake.state().windows = vec![window(2)];
        fake.event();
        assert_eq!(told.recv_timeout(Duration::from_secs(3)), Ok(None));
        fake.state().mute = false;
        // No other event: it asks by itself.
        let heard = until(&told, &[window(2)]);
        assert!(!heard.contains(&Some(Vec::new())), "{heard:?}");
    }

    #[test]
    fn failures_that_go_on_leave_no_windows_and_a_connection_cut_comes_back() {
        let fake = Fake::new("cut");
        fake.state().windows = vec![window(1)];
        fake.serve();
        let (_follower, told) = fake.follow();
        until(&told, &[window(1)]);
        fake.cut();
        let heard = until(&told, &[]);
        // Not at the first failure.
        assert!(heard.len() >= 3, "{heard:?}");
        fake.serve();
        until(&told, &[window(1)]);
    }

    #[test]
    fn an_event_that_does_not_parse_is_passed_over() {
        let fake = Fake::new("garbage");
        fake.serve();
        let (_follower, told) = fake.follow();
        until(&told, &[]);
        fake.say(b"\xff\xfe not UTF-8");
        std::thread::sleep(Duration::from_millis(400));
        fake.state().windows = vec![window(3)];
        fake.event();
        until(&told, &[window(3)]);
    }

    /// A Wayfire that cannot say is not asked every second for ever.
    #[test]
    fn questions_that_go_on_failing_are_asked_further_and_further_apart() {
        let fake = Fake::new("refused");
        fake.state().refuse = true;
        fake.serve();
        let (_follower, told) = fake.follow_with(Waits {
            gap: Duration::from_millis(1),
            again: Duration::from_millis(50),
            most: Duration::from_millis(800),
        });
        std::thread::sleep(Duration::from_secs(2));
        // 50, 50, 100, 200, 400 and 800 ms apart; every 50 ms would be some forty.
        let said = told.try_iter().count();
        assert!((4..=12).contains(&said), "failed {said} times");
    }

    /// A window being resized sends events by the hundred.
    #[test]
    fn events_in_a_rush_are_asked_about_a_few_times_and_once_after_the_last() {
        let fake = Fake::new("rush");
        fake.serve();
        let (_follower, told) = fake.follow();
        until(&told, &[]);
        let before = fake.state().asked;
        for x in 0..60 {
            fake.state().windows = vec![window(x)];
            fake.event();
            std::thread::sleep(Duration::from_millis(5));
        }
        until(&told, &[window(59)]);
        // 300 ms and more of events, 100 ms between questions.
        let asked = fake.state().asked - before;
        assert!(asked <= 8, "asked {asked} times");
    }

    #[test]
    fn a_follower_dropped_lets_go_of_the_socket() {
        let fake = Fake::new("dropped");
        fake.serve();
        let (follower, told) = fake.follow();
        until(&told, &[]);
        drop(follower);
        let mut watching = fake.state().watching.pop().unwrap();
        let wait = Some(Duration::from_secs(3));
        watching.set_read_timeout(wait).unwrap();
        assert_eq!(watching.read(&mut [0; 1]).unwrap(), 0, "still connected");
    }

    #[test]
    fn a_reply_that_is_no_list_is_no_screens() {
        assert_eq!(outputs(&json!({"error": "no such method"})), []);
        assert_eq!(outputs(&json!([{"id": 1}])), []);
    }

    #[test]
    fn a_call_is_the_length_and_then_the_json_both_ways() {
        let path = std::env::temp_dir().join(format!("autark-desk-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut length = [0; 4];
            stream.read_exact(&mut length).unwrap();
            let mut body = vec![0; u32::from_le_bytes(length) as usize];
            stream.read_exact(&mut body).unwrap();
            let reply = listed().to_string();
            stream
                .write_all(&(reply.len() as u32).to_le_bytes())
                .unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        });
        let reply = call(&path, "window-rules/list-outputs", json!({})).unwrap();
        let asked = server.join().unwrap();
        assert_eq!(asked["method"], "window-rules/list-outputs");
        assert_eq!(reply, listed());
        std::fs::remove_file(&path).unwrap();
        // Nobody there is an error.
        assert!(call(&path, "window-rules/list-outputs", json!({})).is_err());
    }

    #[test]
    fn the_socket_is_the_one_named_else_the_displays() {
        let names = ["wayfire-wayland-1-:0.socket", "wayfire-wayland-2-.socket"];
        let names = || names.iter().map(OsString::from).collect::<Vec<_>>();
        let found = |named: Option<&str>, display: Option<&str>| {
            socket_path(
                named.map(OsString::from),
                Some("/run/me".into()),
                display,
                names(),
            )
        };
        assert_eq!(found(Some("/tmp/s"), None), Some("/tmp/s".into()));
        assert_eq!(
            found(None, Some("wayland-2")),
            Some("/run/me/wayfire-wayland-2-.socket".into())
        );
        assert_eq!(found(None, Some("wayland-9")), None);
    }
}
