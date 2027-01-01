//! The desktop background: a layer-shell surface behind everything on each display, showing the wallpaper
//! `theme.toml` names. That's one of the four drawn scenes, or a picture's path, which covers the display as
//! a picture set to fill would. The file is watched, so Settings' choice shows at once, and displays coming
//! and going get a background each. A new background crossfades over the old one (over
//! [`motion::STANDARD`], or at once with reduced motion), so a flip between light and dark eases here as it does
//! in every stylesheet.
//!
//! A drawn scene takes a few hundred milliseconds of cairo at a display's size, longer than the crossfade, so it is
//! drawn once into a texture away from the main loop, and the other side of it (its dark colours in the light,
//! its light ones in the dark) is drawn too, once, so that a flip has nothing left to draw.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use autark_common::{files, motion, theme, wallpaper};
use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use toml_edit::{DocumentMut, Item};

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Wallpaper")
        .build();
    app.connect_startup(|_| theme::install(include_str!("wallpaper.css")));
    app.connect_activate(start);
    app.run()
}

thread_local!(static WINDOWS: RefCell<Vec<Rc<Background>>> = RefCell::default());

/// What a background shows: a picture, or a drawn scene.
#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Picture(PathBuf),
    Scene(wallpaper::Scene),
}

/// What `name` shows in the light or the dark: the same picture either way; a scene in its dark colours if it
/// has them; Linen when it names nothing.
fn shown(name: &str, dark: bool) -> Shown {
    if wallpaper::is_picture(name) {
        return Shown::Picture(wallpaper::picture_path(name));
    }
    Shown::Scene(*wallpaper::scene_for(name, dark).unwrap_or(&wallpaper::SCENES[0]))
}

/// One display's background: its window, and the stack its pictures crossfade in.
struct Background {
    window: gtk::ApplicationWindow,
    monitor: gdk::Monitor,
    stack: gtk::Stack,
    shown: RefCell<Option<Shown>>,
    /// The scenes drawn for this display, at the size they were drawn: what is shown and its other side.
    drawn: Rc<RefCell<Vec<(Drawn, gdk::Texture)>>>,
}

/// A scene drawn at a size in pixels and a scale.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drawn {
    scene: wallpaper::Scene,
    size: (i32, i32),
    scale: f64,
}

impl Background {
    /// Shows `next`, crossfading from what was there; nothing happens when it is what is there already, so a
    /// change of accent, say, doesn't load a picture again.
    fn show(self: &Rc<Self>, next: Shown) {
        if self.shown.borrow().as_ref() == Some(&next) {
            return;
        }
        *self.shown.borrow_mut() = Some(next.clone());
        match next {
            Shown::Picture(path) => self.put(picture(&path).unwrap_or_else(|| {
                // Linen when the picture won't load.
                self.scene_now(wallpaper::SCENES[0])
            })),
            Shown::Scene(scene) => {
                let want = self.drawn_for(scene);
                let found = self
                    .drawn
                    .borrow()
                    .iter()
                    .find(|(drawn, _)| *drawn == want)
                    .map(|(_, texture)| texture.clone());
                match found {
                    Some(texture) => self.put(texture_widget(&texture)),
                    None => {
                        let this = self.clone();
                        glib::spawn_future_local(async move {
                            let Some(texture) = draw(want).await else {
                                return;
                            };
                            this.keep(want, texture.clone());
                            // Only if it is still what should be shown: another change may have come meanwhile.
                            if *this.shown.borrow() == Some(Shown::Scene(scene)) {
                                this.put(texture_widget(&texture));
                            }
                        });
                    }
                }
                self.other_side(scene);
            }
        }
    }

    /// `child` in the stack, crossfading over what was there.
    fn put(&self, child: gtk::Widget) {
        self.stack.add_child(&child);
        self.stack.set_visible_child(&child);
        if !self.stack.is_transition_running() {
            drop_hidden(&self.stack);
        }
    }

    /// A scene drawn here and now, for the rare picture that won't load.
    fn scene_now(&self, scene: wallpaper::Scene) -> gtk::Widget {
        let area = gtk::DrawingArea::new();
        area.set_draw_func(move |_, cr, width, height| {
            wallpaper::draw(cr, &scene, f64::from(width), f64::from(height))
        });
        area.upcast()
    }

    /// What `scene` is drawn at on this display now.
    fn drawn_for(&self, scene: wallpaper::Scene) -> Drawn {
        let geometry = self.monitor.geometry();
        Drawn {
            scene,
            size: (geometry.width().max(1), geometry.height().max(1)),
            scale: self.monitor.scale().max(1.0),
        }
    }

    /// Keeps `texture` for `drawn`, with at most one other: what is shown and its other side.
    fn keep(&self, drawn: Drawn, texture: gdk::Texture) {
        let mut kept = self.drawn.borrow_mut();
        kept.retain(|(old, _)| *old != drawn && old.size == drawn.size && old.scale == drawn.scale);
        kept.insert(0, (drawn, texture));
        kept.truncate(2);
    }

    /// Draws the light or dark side of `scene` that isn't shown, if it has one, so a flip finds it drawn.
    fn other_side(self: &Rc<Self>, scene: wallpaper::Scene) {
        let Some(other) = other_side(scene) else {
            return;
        };
        let want = self.drawn_for(other);
        if self.drawn.borrow().iter().any(|(drawn, _)| *drawn == want) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Some(texture) = draw(want).await {
                // Behind what is shown: kept second, so it doesn't push the shown scene out.
                let mut kept = this.drawn.borrow_mut();
                kept.retain(|(old, _)| {
                    old.scene != other && old.size == want.size && old.scale == want.scale
                });
                kept.truncate(1);
                kept.push((want, texture));
            }
        });
    }
}

/// The other side of a scene that has a light and a dark one.
fn other_side(scene: wallpaper::Scene) -> Option<wallpaper::Scene> {
    [false, true]
        .iter()
        .filter_map(|&dark| wallpaper::scene_for(scene.id, dark).copied())
        .find(|side| *side != scene)
}

/// Draws `drawn` away from the main loop.
async fn draw(drawn: Drawn) -> Option<gdk::Texture> {
    let Drawn { scene, size, scale } = drawn;
    let pixels = (
        (f64::from(size.0) * scale).ceil() as i32,
        (f64::from(size.1) * scale).ceil() as i32,
    );
    let painted = gtk::gio::spawn_blocking(move || -> Option<(Vec<u8>, usize)> {
        let mut surface =
            gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, pixels.0, pixels.1)
                .ok()?;
        surface.set_device_scale(scale, scale);
        {
            let cr = gtk::cairo::Context::new(&surface).ok()?;
            wallpaper::draw(&cr, &scene, f64::from(size.0), f64::from(size.1));
        }
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().ok()?.to_vec();
        Some((data, stride))
    })
    .await
    .ok()
    .flatten();
    let Some((data, stride)) = painted else {
        eprintln!("autark-wallpaper: couldn't draw {}", scene.id);
        return None;
    };
    // Cairo's ARGB32 is premultiplied BGRA in memory, on the little-endian machines Autark runs on.
    let texture = gdk::MemoryTexture::new(
        pixels.0,
        pixels.1,
        gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &glib::Bytes::from_owned(data),
        stride,
    );
    Some(texture.upcast())
}

fn texture_widget(texture: &gdk::Texture) -> gtk::Widget {
    let picture = gtk::Picture::for_paintable(texture);
    picture.set_content_fit(gtk::ContentFit::Fill);
    picture.upcast()
}

/// The picture at `path`, covering the display; `None` when it won't load.
fn picture(path: &std::path::Path) -> Option<gtk::Widget> {
    match gdk::Texture::from_filename(path) {
        Ok(texture) => {
            let picture = gtk::Picture::for_paintable(&texture);
            picture.set_content_fit(gtk::ContentFit::Cover);
            Some(picture.upcast())
        }
        Err(error) => {
            eprintln!("autark-wallpaper: {}: {error}", path.display());
            None
        }
    }
}

/// Takes away what the stack no longer shows, once a crossfade is over.
fn drop_hidden(stack: &gtk::Stack) {
    let visible = stack.visible_child();
    let mut child = stack.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if Some(&widget) != visible.as_ref() {
            stack.remove(&widget);
        }
    }
}

fn start(app: &gtk::Application) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    // Held for as long as the app runs, as it has no ordinary window to keep it going.
    std::mem::forget(app.hold());
    cover(app, &display);
    display.monitors().connect_items_changed({
        let app = app.clone();
        move |_, _, _, _| cover(&app, &display)
    });
    theme::on_change(|look| {
        WINDOWS.with_borrow(|windows| {
            for background in windows {
                background.show(shown(&look.theme.wallpaper, look.dark));
            }
        })
    });
}

/// A background for each display. A display that already has one keeps it, with what it has drawn, so plugging a screen in
/// does not flash the others; the backgrounds of displays that are gone are closed.
fn cover(app: &gtk::Application, display: &gdk::Display) {
    let name = theme::look().theme.wallpaper.clone();
    let monitors = display.monitors();
    let mut before = WINDOWS.take();
    let windows = (0..monitors.n_items())
        .filter_map(|index| monitors.item(index).and_downcast::<gdk::Monitor>())
        .map(
            |monitor| match before.iter().position(|kept| kept.monitor == monitor) {
                Some(at) => before.remove(at),
                None => background(app, &monitor, &name),
            },
        )
        .collect();
    WINDOWS.replace(windows);
    for background in before {
        background.window.destroy();
    }
}

fn background(app: &gtk::Application, monitor: &gdk::Monitor, name: &str) -> Rc<Background> {
    let window = gtk::ApplicationWindow::new(app);
    window.init_layer_shell();
    window.set_layer(Layer::Background);
    window.set_namespace(Some("autark-wallpaper"));
    window.set_monitor(Some(monitor));
    window.set_keyboard_mode(KeyboardMode::None);
    window.set_exclusive_zone(-1);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.add_css_class("wallpaper");
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(motion::millis(motion::STANDARD))
        .hhomogeneous(true)
        .vhomogeneous(true)
        .build();
    stack.connect_transition_running_notify(|stack| {
        if !stack.is_transition_running() {
            drop_hidden(stack);
        }
    });
    window.set_child(Some(&stack));
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    click.connect_pressed({
        let window = window.clone();
        move |_, _, x, y| menu(&window, x, y)
    });
    window.add_controller(click);
    window.present();
    let background = Rc::new(Background {
        window,
        monitor: monitor.clone(),
        stack,
        shown: RefCell::new(None),
        drawn: Rc::default(),
    });
    background.show(shown(name, theme::look().dark));
    // A new size or scale draws again what is shown, at the new size.
    let redraw = {
        let weak = Rc::downgrade(&background);
        move || {
            if let Some(background) = weak.upgrade()
                && let Some(shown) = background.shown.take()
            {
                background.show(shown);
            }
        }
    };
    monitor.connect_geometry_notify({
        let redraw = redraw.clone();
        move |_| redraw()
    });
    monitor.connect_scale_notify(move |_| redraw());
    background
}

/// The desktop's right-click menu under the widgets' two lines: a label and the command it runs.
const MENU: [(&str, &[&str]); 5] = [
    ("Change Wallpaper", &["autark-settings", "dock"]),
    ("Display Settings", &["autark-settings", "display"]),
    ("Open Files", &["autark-files"]),
    ("Activity", &["autark-monitor"]),
    ("Settings", &["autark-settings"]),
];

/// The widgets' state file, which `autark-notifyd` keeps and watches: `$XDG_STATE_HOME/autark/widgets.toml`.
fn widgets_file() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/state"));
    state.join("autark/widgets.toml")
}

/// The file as it stands; an empty one if there is none yet.
fn widgets_document(path: &Path) -> Result<DocumentMut, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .parse()
            .map_err(|error: toml_edit::TomlError| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(error) => Err(error.to_string()),
    }
}

/// Whether the widgets are on the desktop.
fn widgets_shown(path: &Path) -> bool {
    widgets_document(path)
        .ok()
        .and_then(|document| document.get("desktop")?.as_bool())
        .unwrap_or(false)
}

/// How long the menu waits for another program that is writing the widgets' file; the desktop is held still meanwhile.
const TURN: Duration = Duration::from_millis(500);

/// Writes `desktop` and leaves the rest of the file as it is, in turn with notifyd and Settings, which write it too.
/// A file that can't be read or parsed is not written over, as that would lose the layout.
fn show_widgets(path: &Path, shown: bool) -> Result<(), String> {
    files::locked(path, TURN, || {
        let mut document = widgets_document(path)?;
        match document.get_mut("desktop").and_then(Item::as_value_mut) {
            // The comment after the old value stays.
            Some(old) => {
                let decor = old.decor().clone();
                *old = shown.into();
                *old.decor_mut() = decor;
            }
            None => {
                document.insert("desktop", toml_edit::value(shown));
            }
        }
        files::write_atomically(path, document.to_string().as_bytes())
            .map_err(|error| error.to_string())
    })
    .map_err(|error| error.to_string())?
}

/// Asks `autark-notifyd` for edit mode, where widgets are added, moved and removed.
fn edit_widgets() {
    glib::spawn_future_local(async {
        match zbus::Connection::session().await {
            Ok(bus) => ask_for_edit_widgets(&bus).await,
            Err(error) => eprintln!("autark-wallpaper: Edit widgets: {error}"),
        }
    });
}

async fn ask_for_edit_widgets(bus: &zbus::Connection) {
    let asked = bus
        .call_method(
            Some("org.autark.Notifications1"),
            "/org/autark/Notifications",
            Some("org.autark.Notifications1"),
            "EditWidgets",
            &(),
        )
        .await;
    if let Err(error) = asked {
        let why = format!("autark-notifyd did not answer: {error}");
        tell_failure(bus, "Edit widgets could not be opened", &why).await;
    }
}

/// Says in a notification that a line of the menu did not do its work: nobody reads this process's log.
async fn tell_failure(bus: &zbus::Connection, summary: &str, why: &str) {
    let hints: std::collections::HashMap<&str, zbus::Variant<'_>> = Default::default();
    let sent = bus
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                "Autark",
                0u32,
                "dialog-error",
                summary,
                why,
                Vec::<&str>::new(),
                hints,
                -1i32,
            ),
        )
        .await;
    if let Err(error) = sent {
        eprintln!("autark-wallpaper: {summary}: {why} (not said: {error})");
    }
}

fn run(command: &[&str]) {
    let command: Vec<&std::ffi::OsStr> = command.iter().map(std::ffi::OsStr::new).collect();
    if let Err(error) = gtk::gio::Subprocess::newv(&command, gtk::gio::SubprocessFlags::NONE) {
        eprintln!(
            "autark-wallpaper: {}: {error}",
            command[0].to_string_lossy()
        );
    }
}

/// A line of the menu, its words after a tick's place, which is filled while a line that has a tick is on.
fn line(popover: &gtk::Popover, label: &str, ticked: Option<bool>) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let tick = gtk::Image::from_icon_name("object-select-symbolic");
    tick.set_opacity(if ticked == Some(true) { 1.0 } else { 0.0 });
    content.append(&tick);
    content.append(&gtk::Label::builder().label(label).xalign(0.0).build());
    let role = match ticked {
        Some(_) => gtk::AccessibleRole::MenuItemCheckbox,
        None => gtk::AccessibleRole::Button,
    };
    let button = gtk::Button::builder()
        .child(&content)
        .accessible_role(role)
        .build();
    button.add_css_class("flat");
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    if let Some(on) = ticked {
        let checked = if on {
            gtk::AccessibleTristate::True
        } else {
            gtk::AccessibleTristate::False
        };
        button.update_state(&[gtk::accessible::State::Checked(checked)]);
    }
    button.connect_clicked({
        let popover = popover.downgrade();
        move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
        }
    });
    button
}

/// What the menu holds: the widgets' two lines, as `widgets` has them now, and under a rule the rest.
fn lines(popover: &gtk::Popover, widgets: &Path) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let edit = line(popover, "Edit widgets…", None);
    edit.connect_clicked(|_| edit_widgets());
    list.append(&edit);
    let shown = widgets_shown(widgets);
    let show = line(popover, "Show widgets on the desktop", Some(shown));
    let widgets = widgets.to_owned();
    show.connect_clicked(move |_| {
        let Err(error) = show_widgets(&widgets, !shown) else {
            return;
        };
        let why = format!("{}: {error}", widgets.display());
        glib::spawn_future_local(async move {
            let summary = "The widgets could not be switched";
            match zbus::Connection::session().await {
                Ok(bus) => tell_failure(&bus, summary, &why).await,
                Err(error) => eprintln!("autark-wallpaper: {summary}: {why} (no bus: {error})"),
            }
        });
    });
    list.append(&show);
    list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    for (label, command) in MENU {
        let button = line(popover, label, None);
        button.connect_clicked(move |_| run(command));
        list.append(&button);
    }
    list
}

/// The menu at the pointer, gone once a choice is made or a click lands elsewhere.
fn menu(window: &gtk::ApplicationWindow, x: f64, y: f64) {
    let popover = gtk::Popover::new();
    popover.set_parent(window);
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.set_child(Some(&lines(&popover, &widgets_file())));
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::BufRead;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use super::*;

    #[test]
    fn change_wallpaper_opens_the_page_with_the_picker() {
        let (_, command) = MENU
            .into_iter()
            .find(|(label, _)| *label == "Change Wallpaper")
            .expect("in the desktop's menu");
        assert_eq!(command, ["autark-settings", "dock"]);
    }

    const STATE: &str = "# mine\nhidden = [\"manor-meal\"]\ndesktop = false # for now\nlayout = [\n    \
                         { kind = \"clock\", size = \"large\", column = 0, row = 0 },\n]\n";

    /// A folder of this test's own, and the widgets' file in it.
    fn widgets_in(name: &str, text: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-wallpaper-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("widgets.toml");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn the_switch_writes_only_desktop_and_keeps_the_layout() {
        let path = widgets_in("switch", STATE);
        assert!(!widgets_shown(&path));
        show_widgets(&path, true).unwrap();
        assert_eq!(read(&path), STATE.replace("false", "true"));
        assert!(widgets_shown(&path));
        show_widgets(&path, false).unwrap();
        assert_eq!(read(&path), STATE);

        // As a hand would write it: the key goes above the tables.
        let tables = "[[layout]]\nkind = \"note\"\nsize = \"large\"\ncolumn = 3\nrow = 0\n";
        let path = widgets_in("tables", tables);
        show_widgets(&path, true).unwrap();
        assert_eq!(read(&path), format!("desktop = true\n{tables}"));
    }

    #[test]
    fn the_switch_and_another_writer_lose_nothing_of_each_others() {
        let path = widgets_in("turns", "desktop = false\nweather = false\n");
        for round in 0..60 {
            let on = round % 2 == 0;
            let together = std::sync::Barrier::new(2);
            std::thread::scope(|writers| {
                writers.spawn(|| {
                    together.wait();
                    show_widgets(&path, on).unwrap();
                });
                // As notifyd writes: under the lock, its own key.
                writers.spawn(|| {
                    together.wait();
                    files::locked(&path, Duration::from_secs(2), || {
                        let mut document = widgets_document(&path).unwrap();
                        document["weather"] = toml_edit::value(on);
                        files::write_atomically(&path, document.to_string().as_bytes()).unwrap();
                    })
                    .unwrap();
                });
            });
            assert_eq!(
                read(&path),
                format!("desktop = {on}\nweather = {on}\n"),
                "round {round}"
            );
        }
    }

    #[test]
    fn the_switch_gives_up_on_a_file_another_program_holds() {
        let path = widgets_in("held", "desktop = false\n");
        let (held, holding) = std::sync::mpsc::channel();
        std::thread::scope(|other| {
            other.spawn(|| {
                files::locked(&path, Duration::ZERO, || {
                    held.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(1500));
                })
                .unwrap();
            });
            holding.recv().unwrap();
            let why = show_widgets(&path, true).expect_err("not while it is held");
            assert_eq!(why, "another program is writing it");
            assert_eq!(read(&path), "desktop = false\n");
        });
    }

    #[test]
    fn with_no_file_yet_the_switch_makes_one() {
        let path = widgets_in("none", "")
            .with_file_name("new")
            .join("widgets.toml");
        assert!(!widgets_shown(&path));
        show_widgets(&path, true).unwrap();
        assert_eq!(read(&path), "desktop = true\n");
    }

    #[test]
    fn a_file_that_does_not_parse_is_left_as_it_is() {
        let path = widgets_in("broken", "desktop = tru\n");
        assert!(show_widgets(&path, true).is_err());
        assert_eq!(read(&path), "desktop = tru\n");
    }

    /// A bus of the test's own, stopped when this drops.
    struct Bus(std::process::Child, String);

    impl Bus {
        fn start() -> Self {
            let mut daemon = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("dbus-daemon");
            let mut address = String::new();
            std::io::BufReader::new(daemon.stdout.take().expect("its output"))
                .read_line(&mut address)
                .expect("its address");
            Self(daemon, address.trim().to_owned())
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// What it was told: each notification's summary and body.
    #[derive(Clone, Default)]
    struct Notifications(Arc<Mutex<Vec<(String, String)>>>);

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Notifications {
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &self,
            _app_name: String,
            _replaces_id: u32,
            _app_icon: String,
            summary: String,
            body: String,
            _actions: Vec<String>,
            _hints: HashMap<String, zbus::OwnedVariant>,
            _expire_timeout: i32,
        ) -> u32 {
            self.0.lock().unwrap().push((summary, body));
            1
        }
    }

    /// Serves `told` as the notification server of the bus that `builder` connects to.
    async fn serve(
        builder: zbus::connection::Builder<'_>,
        told: &Notifications,
    ) -> zbus::Connection {
        builder
            .serve_at("/org/freedesktop/Notifications", told.clone())
            .name("org.freedesktop.Notifications")
            .build()
            .await
            .expect("on the bus, with no other notification server on it")
    }

    #[test]
    fn edit_widgets_with_nothing_to_answer_it_is_said_in_a_notification() {
        let bus = Bus::start();
        let told = Notifications::default();
        glib::MainContext::new().block_on(async {
            let address = bus.1.as_str();
            let _server = serve(zbus::connection::Builder::address(address), &told).await;
            let ours = zbus::connection::Builder::address(address)
                .build()
                .await
                .expect("connected");
            ask_for_edit_widgets(&ours).await;
        });
        let told = told.0.lock().unwrap();
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].0, "Edit widgets could not be opened");
        assert!(
            told[0].1.starts_with("autark-notifyd did not answer: "),
            "{told:?}"
        );
    }

    /// The menu's buttons, top to bottom: words, and the tick's opacity.
    fn buttons(list: &gtk::Box) -> Vec<(String, gtk::Button, f64)> {
        std::iter::successors(list.first_child(), gtk::Widget::next_sibling)
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .map(|button| {
                let content = button.child().expect("its line");
                let tick = content.first_child().expect("a tick's place");
                let words = tick.next_sibling().and_downcast::<gtk::Label>();
                let words = words.expect("words").text().to_string();
                (words, button, tick.opacity())
            })
            .collect()
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn the_widgets_lines_come_first_and_the_tick_follows_the_file() {
        gtk::init().expect("a display");
        let path = widgets_in("menu", STATE);
        let popover = gtk::Popover::new();
        let open = || buttons(&lines(&popover, &path));
        let words: Vec<String> = open().into_iter().map(|(words, ..)| words).collect();
        assert_eq!(
            words,
            [
                "Edit widgets…",
                "Show widgets on the desktop",
                "Change Wallpaper",
                "Display Settings",
                "Open Files",
                "Activity",
                "Settings",
            ]
        );
        let (_, switch, tick) = open().swap_remove(1);
        assert_eq!(tick, 0.0);
        switch.emit_clicked();
        assert_eq!(read(&path), STATE.replace("false", "true"));
        let (_, switch, tick) = open().swap_remove(1);
        assert_eq!(tick, 1.0);
        switch.emit_clicked();
        assert_eq!(read(&path), STATE);

        // A file that does not parse is left alone, and that is said.
        let told = Notifications::default();
        let _server =
            glib::MainContext::new().block_on(serve(zbus::connection::Builder::session(), &told));
        std::fs::write(&path, "desktop = tru\n").unwrap();
        let (_, switch, _) = open().swap_remove(1);
        switch.emit_clicked();
        let end = Instant::now() + Duration::from_secs(10);
        while told.0.lock().unwrap().is_empty() {
            assert!(Instant::now() < end, "nothing was said");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
        let told = told.0.lock().unwrap();
        assert_eq!(told[0].0, "The widgets could not be switched");
        assert!(
            told[0].1.starts_with(&format!("{}: ", path.display())),
            "{told:?}"
        );
        assert_eq!(read(&path), "desktop = tru\n");
    }

    #[test]
    fn a_flip_changes_only_what_has_a_dark_side() {
        assert_ne!(shown("linen", false), shown("linen", true));
        assert_ne!(shown("frost", false), shown("frost", true));
        assert_eq!(shown("ridge", false), shown("ridge", true));
        assert_eq!(
            shown("/home/me/hill.jpg", false),
            shown("/home/me/hill.jpg", true)
        );
        assert_eq!(
            shown("/home/me/hill.jpg", true),
            Shown::Picture("/home/me/hill.jpg".into())
        );
    }

    #[test]
    fn the_other_side_is_the_same_scene_in_the_other_colours() {
        let light = *wallpaper::scene_for("frost", false).unwrap();
        let dark = *wallpaper::scene_for("frost", true).unwrap();
        assert_eq!(other_side(light), Some(dark));
        assert_eq!(other_side(dark), Some(light));
        assert_eq!(other_side(*wallpaper::scene("ridge").unwrap()), None);
    }

    #[test]
    fn a_name_that_is_nothing_shows_linen() {
        assert_eq!(shown("nowhere", false), Shown::Scene(wallpaper::SCENES[0]));
        assert_eq!(wallpaper::SCENES[0].id, "linen");
    }
}
