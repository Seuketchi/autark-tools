//! The Camera mirror page: you, mirrored, in a rounded box.
//!
//! GStreamer is not in the bar. A helper program, `autark-camera`, owns it: the page starts that program on a click, reads
//! mirrored RGBA pictures from its pipe (`autark_common::frames`) on a thread of its own, and makes a texture of each on the
//! main one. Leaving the page (or the button) ends the program, which is what turns the camera's light off. Nothing runs
//! while the page is not shown or the camera is off: there is no timer, no watch and no helper.
//!
//! The cameras are the `/dev/video` nodes with a capture function (the first node of each device in
//! `/sys/class/video4linux`; the others are metadata). The one chosen is kept in `island-camera.toml`
//! (`device = "/dev/video2"`). With `AUTARK_CAMERA_SOURCE=test` in the environment a moving test pattern stands in for a
//! camera, for the look tests.

use std::cell::{Cell, RefCell};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;

use autark_common::frames::{Failure, read_frame};
use gtk::glib;
use gtk::prelude::*;
use serde::Deserialize;

use super::tiles::Events;
use super::{ModulePage, PageEvent};

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    let config: Config = autark_common::config::load("island-camera");
    Some(Page::new(config.device))
}

/// `island-camera.toml`.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// The camera chosen, as `/dev/videoN`; empty is the first one.
    device: String,
}

/// The helper's name, which is looked for beside the bar and then on `PATH`.
const HELPER: &str = "autark-camera";
/// The box the picture is fitted into.
const BOX_W: i32 = 320;
const BOX_H: i32 = 200;

// ---------------------------------------------------------------------------------------------------------------------
// What can be said without a camera: the list of them, the fit of a picture, what each state says.

#[derive(Clone, Debug, PartialEq, Eq)]
struct Camera {
    /// `/dev/videoN`; empty for the test pattern.
    path: String,
    name: String,
}

/// The cameras under `sys` (`/sys/class/video4linux`) whose node exists under `dev`, by number. Only the first node of a
/// device captures: the next ones of the same device are metadata (index 1 and up).
fn list_cameras(sys: &Path, dev: &Path) -> Vec<Camera> {
    let mut found: Vec<(u32, Camera)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(sys) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let node = entry.file_name().to_string_lossy().into_owned();
        let Some(number) = node
            .strip_prefix("video")
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let read = |file: &str| std::fs::read_to_string(entry.path().join(file)).ok();
        let index = read("index")
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(0);
        if index != 0 || !dev.join(&node).exists() {
            continue;
        }
        let name = read("name")
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| node.clone());
        found.push((
            number,
            Camera {
                path: dev.join(&node).to_string_lossy().into_owned(),
                name,
            },
        ));
    }
    found.sort_by_key(|(number, _)| *number);
    found.into_iter().map(|(_, camera)| camera).collect()
}

/// The cameras of this machine, or the test pattern when the environment asks for it.
fn cameras() -> Vec<Camera> {
    if std::env::var("AUTARK_CAMERA_SOURCE").is_ok_and(|v| v == "test") {
        return vec![Camera {
            path: String::new(),
            name: "Test pattern".into(),
        }];
    }
    list_cameras(Path::new("/sys/class/video4linux"), Path::new("/dev"))
}

/// Which camera to use: the one the file names while it is there, else the first.
fn choose(cameras: &[Camera], saved: &str) -> Option<usize> {
    if cameras.is_empty() {
        return None;
    }
    Some(
        cameras
            .iter()
            .position(|camera| !saved.is_empty() && camera.path == saved)
            .unwrap_or(0),
    )
}

/// The largest size with the picture's shape that fits the box: a 16:9 picture fills the width, a 4:3 one the height.
fn fit(width: u32, height: u32, box_w: i32, box_h: i32) -> (i32, i32) {
    if width == 0 || height == 0 {
        return (box_w, box_h);
    }
    let (w, h) = (i64::from(width), i64::from(height));
    let (bw, bh) = (i64::from(box_w), i64::from(box_h));
    if w * bh >= h * bw {
        (box_w, ((h * bw) / w).max(1) as i32)
    } else {
        (((w * bh) / h).max(1) as i32, box_h)
    }
}

/// The helper: beside the bar's own program, else on `PATH`.
fn helper_path(exe: Option<&Path>, path: &str) -> Option<PathBuf> {
    let beside = exe
        .and_then(Path::parent)
        .map(|dir| dir.join(HELPER))
        .filter(|candidate| candidate.is_file());
    beside.or_else(|| crate::island::quick::find_in_path(HELPER, path))
}

/// What the page is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    /// A camera is there and is off.
    Idle,
    /// Asked for, and no picture yet.
    Starting,
    Live,
    /// The camera is there and this user may not use it.
    Denied,
    /// Another program has it.
    Busy,
    /// There is no camera.
    NoCamera,
    Failed(String),
}

impl State {
    /// What the helper's stopping means.
    fn after(failure: Option<Failure>) -> State {
        match failure {
            Some(Failure::Denied) => State::Denied,
            Some(Failure::Busy) => State::Busy,
            Some(Failure::NoDevice) => State::NoCamera,
            Some(Failure::Other(text)) => State::Failed(text),
            None => State::Failed("The camera stopped".into()),
        }
    }

    /// The line the page says about it: nothing while the picture shows.
    fn problem(&self) -> &str {
        match self {
            State::Idle | State::Live => "",
            State::Starting => "Starting…",
            State::Denied => "Not allowed to use the camera",
            State::Busy => "The camera is in use by another app",
            State::NoCamera => "No camera found",
            State::Failed(_) => "The camera could not start",
        }
    }

    fn running(&self) -> bool {
        matches!(self, State::Starting | State::Live)
    }
}

/// Whether the card is held open: while the mirror is on (the listener is looking at the picture, not at the card's
/// edge, so the card must not close 4 s after the pointer leaves it) and while the chooser menu is open (a surface
/// of its own, see [`PageEvent::Hold`]).
fn holds(state: &State, menu_open: bool) -> bool {
    menu_open || state.running()
}

/// A line for the config file: only a `/dev/video` node is kept, so the string needs no escaping.
fn config_text(device: &str) -> Option<String> {
    let number = device.strip_prefix("/dev/video")?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .then(|| format!("device = \"{device}\"\n"))
}

fn save_device(device: &str) {
    let Some(text) = config_text(device) else {
        return;
    };
    let Some(path) = autark_common::config::paths("island-camera")
        .into_iter()
        .next()
    else {
        return;
    };
    if let Some(dir) = path.parent()
        && std::fs::create_dir_all(dir).is_err()
    {
        return;
    }
    if let Err(err) = std::fs::write(&path, text) {
        eprintln!("island: camera: {}: {err}", path.display());
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The page.

/// What the thread that reads the helper's pipe sends.
enum Msg {
    Frame {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    },
    /// The pipe ended, and what the helper said as it went.
    Ended(Option<Failure>),
}

/// Ends the helper and reaps it on a thread of its own: killed, the kernel closes the camera, and the light goes off. The
/// thread is returned for the test that waits for it.
fn release(mut child: Child) -> std::thread::JoinHandle<()> {
    let _ = child.kill();
    std::thread::spawn(move || {
        let _ = child.wait();
    })
}

/// A helper that runs, and which start it was.
struct Session {
    id: u64,
    child: Child,
}

struct Page {
    widget: gtk::Box,
    picture: gtk::Picture,
    status: gtk::Label,
    hint: gtk::Label,
    toggle: gtk::Button,
    chooser: gtk::MenuButton,
    chooser_name: gtk::Label,
    chooser_list: gtk::Box,
    state: RefCell<State>,
    cameras: RefCell<Vec<Camera>>,
    chosen: Cell<usize>,
    /// What `island-camera.toml` chose, as `/dev/videoN`; the listener's choice replaces it.
    saved: RefCell<String>,
    session: RefCell<Option<Session>>,
    /// Counts starts, so that what an earlier helper said late is not taken for the present one's.
    starts: Cell<u64>,
    active: Cell<bool>,
    /// The chooser menu is open.
    menu_open: Cell<bool>,
    /// What the Island was last told with `Hold`, so that it is told only when it changes.
    held: Cell<bool>,
    events: RefCell<Option<Events>>,
    me: std::rc::Weak<Page>,
}

impl Page {
    fn new(saved: String) -> Rc<Page> {
        autark_common::theme::install(include_str!("camera.css"));
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        widget.add_css_class("island-camera");

        // The mirror: the picture, fitted to its shape inside a box that does not change size, so the card does not move.
        let picture = gtk::Picture::new();
        picture.add_css_class("island-cam-picture");
        picture.set_overflow(gtk::Overflow::Hidden);
        picture.set_can_shrink(true);
        picture.set_halign(gtk::Align::Center);
        picture.set_valign(gtk::Align::Center);
        picture.set_visible(false);
        let status = gtk::Label::new(None);
        status.add_css_class("island-cam-problem");
        let icon = gtk::Image::from_icon_name("lucide-webcam-symbolic");
        icon.set_pixel_size(48);
        icon.add_css_class("island-cam-hint");
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        empty.append(&icon);
        empty.append(&status);
        let view = gtk::Overlay::new();
        view.add_css_class("island-cam-view");
        view.set_overflow(gtk::Overflow::Hidden);
        view.set_size_request(BOX_W, BOX_H);
        view.set_child(Some(&empty));
        view.add_overlay(&picture);

        let title = gtk::Label::builder().label("Mirror").xalign(0.0).build();
        title.add_css_class("island-cam-title");
        let hint = gtk::Label::builder().xalign(0.0).wrap(true).build();
        hint.add_css_class("island-cam-hint");
        let popover = gtk::Popover::new();
        popover.add_css_class("island-menu");
        popover.set_has_arrow(false);
        let chooser_list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        popover.set_child(Some(&chooser_list));
        let chooser_name = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(22)
            .build();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.append(&chooser_name);
        row.append(&gtk::Image::from_icon_name("lucide-chevron-down-symbolic"));
        let chooser = gtk::MenuButton::new();
        chooser.set_popover(Some(&popover));
        chooser.set_child(Some(&row));
        chooser.set_focusable(false);
        chooser.set_halign(gtk::Align::Start);
        chooser.add_css_class("island-source");
        crate::island::speak::name(&chooser, "Choose the camera");
        chooser.set_visible(false);
        let toggle = gtk::Button::with_label("Turn on");
        toggle.add_css_class("island-quick");
        crate::island::speak::name(&toggle, "Turn the mirror on");
        toggle.set_halign(gtk::Align::Start);

        let side = gtk::Box::new(gtk::Orientation::Vertical, 8);
        side.set_hexpand(true);
        side.set_valign(gtk::Align::Center);
        for child in [
            title.upcast_ref::<gtk::Widget>(),
            hint.upcast_ref(),
            chooser.upcast_ref(),
            toggle.upcast_ref(),
        ] {
            side.append(child);
        }
        widget.append(&view);
        widget.append(&side);
        widget.set_visible(false);

        let page = Rc::new_cyclic(|me| Page {
            widget,
            picture,
            status,
            hint,
            toggle,
            chooser,
            chooser_name,
            chooser_list,
            state: RefCell::new(State::Idle),
            cameras: RefCell::default(),
            chosen: Cell::new(0),
            saved: RefCell::new(saved),
            session: RefCell::default(),
            starts: Cell::new(0),
            active: Cell::new(false),
            menu_open: Cell::new(false),
            held: Cell::new(false),
            events: RefCell::default(),
            me: me.clone(),
        });
        let weak = Rc::downgrade(&page);
        page.toggle.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                if page.state.borrow().running() {
                    page.stop(State::Idle);
                } else {
                    page.start();
                }
            }
        });
        // A menu is a surface of its own: while it is open the Island is held (see `PageEvent::Hold`), and it stays held
        // while the mirror is on, whether the menu is open or not (`Page::hold`).
        if let Some(popover) = page.chooser.popover() {
            let weak = Rc::downgrade(&page);
            popover.connect_show({
                let weak = weak.clone();
                move |_| {
                    if let Some(page) = weak.upgrade() {
                        page.menu_open.set(true);
                        page.hold();
                    }
                }
            });
            popover.connect_closed(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.menu_open.set(false);
                    page.hold();
                }
            });
        }
        page
    }

    /// Tells the Island to hold the card or let it go, when that has changed (see [`holds`]).
    fn hold(&self) {
        let on = holds(&self.state.borrow(), self.menu_open.get());
        if self.held.replace(on) != on {
            self.send(PageEvent::Hold(on));
        }
    }

    fn send(&self, event: PageEvent) {
        let events = self.events.borrow().clone();
        if let Some(events) = events {
            events(event);
        }
    }

    /// Reads the cameras again (a plug in or out is seen whenever the page opens), and the one to use.
    fn read_cameras(self: &Rc<Self>) {
        let list = cameras();
        self.chosen
            .set(choose(&list, &self.saved.borrow()).unwrap_or(0));
        *self.cameras.borrow_mut() = list;
        self.show_chooser();
    }

    fn show_chooser(self: &Rc<Self>) {
        let list = self.cameras.borrow().clone();
        let chosen = self.chosen.get();
        self.chooser.set_visible(list.len() > 1);
        if let Some(camera) = list.get(chosen) {
            self.chooser_name.set_label(&camera.name);
            crate::island::speak::name(
                &self.chooser,
                &format!("Camera: {}, choose another", camera.name),
            );
        }
        while let Some(child) = self.chooser_list.first_child() {
            self.chooser_list.remove(&child);
        }
        for (at, camera) in list.iter().enumerate() {
            let button = gtk::Button::with_label(&camera.name);
            button.add_css_class("island-choice");
            if at == chosen {
                button.add_css_class("on");
            }
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    if let Some(popover) = page.chooser.popover() {
                        popover.popdown();
                    }
                    page.choose(at);
                }
            });
            self.chooser_list.append(&button);
        }
        let idle = if list.is_empty() {
            State::NoCamera
        } else {
            State::Idle
        };
        let now = self.state.borrow().clone();
        if matches!(now, State::Idle | State::NoCamera) {
            self.set_state(idle);
        }
    }

    /// The listener chose another camera: it is kept, and a camera that is on moves to it.
    fn choose(self: &Rc<Self>, at: usize) {
        let was_running = self.state.borrow().running();
        self.chosen.set(at);
        let path = self.cameras.borrow().get(at).map(|c| c.path.clone());
        if let Some(path) = path {
            save_device(&path);
            *self.saved.borrow_mut() = path;
        }
        self.show_chooser();
        if was_running {
            self.stop(State::Idle);
            self.start();
        }
    }

    fn set_state(&self, state: State) {
        self.status.set_label(state.problem());
        self.status.set_visible(!state.problem().is_empty());
        let live = state == State::Live;
        self.picture.set_visible(live);
        crate::island::speak::name(
            &self.toggle,
            if state.running() {
                "Turn the mirror off"
            } else {
                "Turn the mirror on"
            },
        );
        self.toggle.set_label(if state.running() {
            "Turn off"
        } else {
            "Turn on"
        });
        self.toggle
            .set_sensitive(!matches!(state, State::NoCamera) || !self.cameras.borrow().is_empty());
        let hint = match &state {
            State::Idle => "The camera is off. Turn it on to see yourself.".to_owned(),
            State::Live => "Mirrored, as in a mirror. The camera's light is on.".to_owned(),
            State::Starting => String::new(),
            State::Denied => "Your account needs to be in the video group.".to_owned(),
            State::Busy => "Close the other app, then turn it on again.".to_owned(),
            State::NoCamera => "Plug one in; the list is read when this page opens.".to_owned(),
            State::Failed(text) => text.clone(),
        };
        self.hint.set_label(&hint);
        *self.state.borrow_mut() = state;
        self.hold();
    }

    /// Starts the helper, which lights the camera, and reads its pictures.
    fn start(self: &Rc<Self>) {
        if self.session.borrow().is_some() {
            return;
        }
        let Some(camera) = self.cameras.borrow().get(self.chosen.get()).cloned() else {
            self.set_state(State::NoCamera);
            return;
        };
        let exe = std::env::current_exe().ok();
        let path = std::env::var("PATH").unwrap_or_default();
        let Some(helper) = helper_path(exe.as_deref(), &path) else {
            self.set_state(State::Failed(format!("{HELPER} is not installed")));
            return;
        };
        let mut command = Command::new(helper);
        if !camera.path.is_empty() {
            command.arg("--device").arg(&camera.path);
        }
        let mut child = match command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                self.set_state(State::Failed(format!("{HELPER}: {err}")));
                return;
            }
        };
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill();
            self.set_state(State::Failed("no pipe to the camera program".into()));
            return;
        };
        let id = self.starts.get() + 1;
        self.starts.set(id);
        let (sender, receiver) = async_channel::bounded::<Msg>(2);
        std::thread::spawn(move || {
            let mut input = BufReader::with_capacity(1 << 20, stdout);
            loop {
                let mut pixels = Vec::new();
                match read_frame(&mut input, &mut pixels) {
                    Ok(Some((width, height))) => {
                        // A picture the page has not taken up yet is dropped, so the mirror shows the newest.
                        let _ = sender.try_send(Msg::Frame {
                            width,
                            height,
                            pixels,
                        });
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            let mut said = String::new();
            let _ = stderr.take(4096).read_to_string(&mut said);
            let _ = sender.send_blocking(Msg::Ended(Failure::parse(&said)));
        });
        *self.session.borrow_mut() = Some(Session { id, child });
        self.set_state(State::Starting);
        let weak = self.me.clone();
        glib::spawn_future_local(async move {
            while let Ok(msg) = receiver.recv().await {
                let Some(page) = weak.upgrade() else { break };
                if page.session.borrow().as_ref().map(|s| s.id) != Some(id) {
                    break;
                }
                match msg {
                    Msg::Frame {
                        width,
                        height,
                        pixels,
                    } => page.show_frame(width, height, pixels),
                    Msg::Ended(failure) => {
                        page.end_session();
                        page.set_state(State::after(failure));
                        break;
                    }
                }
            }
        });
    }

    fn show_frame(&self, width: u32, height: u32, pixels: Vec<u8>) {
        let texture = gtk::gdk::MemoryTexture::new(
            width as i32,
            height as i32,
            gtk::gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_owned(pixels),
            width as usize * 4,
        );
        let (w, h) = fit(width, height, BOX_W, BOX_H);
        self.picture.set_size_request(w, h);
        self.picture.set_paintable(Some(&texture));
        if *self.state.borrow() != State::Live {
            self.set_state(State::Live);
        }
    }

    /// Lets go of the helper: it is ended (which turns the light off) and reaped on a thread of its own.
    fn end_session(&self) {
        let session = self.session.borrow_mut().take();
        if let Some(session) = session {
            release(session.child);
        }
    }

    /// Ends the camera and goes to `then`.
    fn stop(&self, then: State) {
        self.end_session();
        self.picture.set_paintable(None::<&gtk::gdk::Paintable>);
        self.set_state(then);
    }
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn reload(&self) {
        let config: Config = autark_common::config::load("island-camera");
        if self.saved.replace(config.device.clone()) == config.device {
            return;
        }
        // An open page with the camera off shows the new choice at once; a camera that is on keeps running, and the choice
        // is read again when the page is left.
        let Some(page) = self.me.upgrade() else {
            return;
        };
        if self.active.get() && !self.state.borrow().running() {
            page.read_cameras();
        }
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        let Some(page) = self.me.upgrade() else {
            return;
        };
        if active {
            // Only the list is read. The camera stays off until the button is pressed.
            page.read_cameras();
        } else {
            // Leaving the page puts the camera off.
            page.stop(State::Idle);
            page.read_cameras();
        }
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.events.borrow_mut() = Some(f);
    }
}

/// The page with two cameras to choose from, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let page = Page::new(String::new());
    *page.cameras.borrow_mut() = ["One", "Two"]
        .map(|name| Camera {
            path: String::new(),
            name: name.to_owned(),
        })
        .to_vec();
    page.show_chooser();
    page.widget.clone().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "autark-island-camera-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A fake `/sys/class/video4linux` and `/dev`: `(node, name, index)`, the node existing under `/dev` or not.
    fn fake(nodes: &[(&str, &str, &str, bool)]) -> (PathBuf, PathBuf) {
        let root = temp(&format!("fake{}", nodes.len()));
        let (sys, dev) = (root.join("sys"), root.join("dev"));
        std::fs::create_dir_all(&sys).unwrap();
        std::fs::create_dir_all(&dev).unwrap();
        for (node, name, index, exists) in nodes {
            std::fs::create_dir_all(sys.join(node)).unwrap();
            std::fs::write(sys.join(node).join("name"), format!("{name}\n")).unwrap();
            std::fs::write(sys.join(node).join("index"), format!("{index}\n")).unwrap();
            if *exists {
                std::fs::write(dev.join(node), "").unwrap();
            }
        }
        (sys, dev)
    }

    #[test]
    fn the_cameras_are_the_first_node_of_each_device_that_is_in_dev_by_number() {
        let (sys, dev) = fake(&[
            ("video10", "Studio", "0", true),
            ("video2", "Laptop camera", "0", true),
            ("video3", "Laptop camera", "1", true),
            ("video4", "Gone", "0", false),
            ("media0", "Not video", "0", true),
        ]);
        let list = list_cameras(&sys, &dev);
        assert_eq!(
            list.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["Laptop camera", "Studio"],
            "by number, metadata nodes and missing nodes left out"
        );
        assert!(list[0].path.ends_with("/dev/video2"));
        assert!(
            list_cameras(&dev.join("nothing"), &dev).is_empty(),
            "no such folder"
        );
    }

    #[test]
    fn the_saved_camera_is_used_while_it_is_there_and_the_first_otherwise() {
        let list = vec![
            Camera {
                path: "/dev/video0".into(),
                name: "A".into(),
            },
            Camera {
                path: "/dev/video2".into(),
                name: "B".into(),
            },
        ];
        assert_eq!(choose(&list, "/dev/video2"), Some(1));
        assert_eq!(choose(&list, "/dev/video9"), Some(0));
        assert_eq!(choose(&list, ""), Some(0));
        assert_eq!(choose(&[], "/dev/video0"), None);
    }

    #[test]
    fn a_wide_picture_fills_the_width_and_a_squarer_one_the_height() {
        assert_eq!(fit(1280, 720, 320, 200), (320, 180), "16:9");
        assert_eq!(fit(640, 480, 320, 200), (266, 200), "4:3");
        assert_eq!(fit(480, 270, 320, 200), (320, 180));
        assert_eq!(fit(200, 200, 320, 200), (200, 200), "square");
        assert_eq!(fit(100, 1000, 320, 200), (20, 200), "tall");
        assert_eq!(fit(0, 0, 320, 200), (320, 200), "no picture yet");
        let (w, h) = fit(10_000, 1, 320, 200);
        assert!(w == 320 && h >= 1, "a sliver is still a pixel high");
    }

    #[test]
    fn what_the_helper_says_is_what_the_page_says() {
        assert_eq!(State::after(Some(Failure::Denied)), State::Denied);
        assert_eq!(State::after(Some(Failure::Busy)), State::Busy);
        assert_eq!(State::after(Some(Failure::NoDevice)), State::NoCamera);
        assert_eq!(
            State::after(Some(Failure::Other("x".into()))),
            State::Failed("x".into())
        );
        assert!(
            matches!(State::after(None), State::Failed(_)),
            "it ended and said nothing"
        );
        assert_eq!(State::Denied.problem(), "Not allowed to use the camera");
        assert_eq!(State::Idle.problem(), "");
        assert_eq!(State::Live.problem(), "");
        assert!(State::Starting.running() && State::Live.running());
        assert!(!State::Idle.running() && !State::Busy.running() && !State::Denied.running());
    }

    #[test]
    fn the_helper_is_found_beside_the_bar_or_on_the_path() {
        use std::os::unix::fs::PermissionsExt;
        let (beside, on_path) = (temp("beside"), temp("onpath"));
        let make = |dir: &Path| {
            std::fs::write(dir.join(HELPER), "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(dir.join(HELPER), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        };
        let exe = beside.join("autark-bar");
        let path = on_path.display().to_string();
        assert_eq!(helper_path(Some(&exe), &path), None, "nowhere yet");
        make(&on_path);
        assert_eq!(helper_path(Some(&exe), &path), Some(on_path.join(HELPER)));
        make(&beside);
        assert_eq!(
            helper_path(Some(&exe), &path),
            Some(beside.join(HELPER)),
            "beside wins"
        );
        assert_eq!(helper_path(None, &path), Some(on_path.join(HELPER)));
    }

    #[test]
    fn the_card_is_held_while_the_mirror_is_on_or_the_menu_is_open() {
        // I17: only the menu held the card, so a live mirror closed 4 s after the pointer left.
        assert!(holds(&State::Live, false), "live: held");
        assert!(holds(&State::Starting, false), "starting: held");
        assert!(holds(&State::Idle, true), "menu open: held");
        assert!(holds(&State::Live, true));
        assert!(!holds(&State::Idle, false));
        assert!(!holds(&State::Denied, false));
        assert!(!holds(&State::NoCamera, false));
    }

    #[test]
    fn only_a_video_node_is_written_to_the_config() {
        assert_eq!(
            config_text("/dev/video2").as_deref(),
            Some("device = \"/dev/video2\"\n")
        );
        for bad in [
            "",
            "/dev/video",
            "/dev/video2\"\nx = 1",
            "/etc/passwd",
            "/dev/videoX",
        ] {
            assert_eq!(config_text(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn releasing_the_helper_ends_the_process_so_the_camera_is_let_go() {
        // A stand-in that would run for a long time, as the helper does while the camera is on.
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        assert!(Path::new(&format!("/proc/{pid}")).exists());
        release(child).join().unwrap();
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "the helper is gone and reaped"
        );
    }
}
