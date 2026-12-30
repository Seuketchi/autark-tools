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
use std::path::PathBuf;
use std::rc::Rc;

use autark_common::{motion, theme, wallpaper};
use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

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

/// What the desktop's right-click menu offers: a label and the command it runs.
const MENU: [(&str, &[&str]); 5] = [
    ("Change Wallpaper", &["autark-settings", "dock"]),
    ("Display Settings", &["autark-settings", "display"]),
    ("Open Files", &["autark-files"]),
    ("Activity", &["autark-monitor"]),
    ("Settings", &["autark-settings"]),
];

/// The menu at the pointer, gone once a choice is made or a click lands elsewhere.
fn menu(window: &gtk::ApplicationWindow, x: f64, y: f64) {
    let popover = gtk::Popover::new();
    popover.set_parent(window);
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for (label, command) in MENU {
        let button = gtk::Button::with_label(label);
        button.add_css_class("flat");
        button.connect_clicked({
            let popover = popover.clone();
            move |_| {
                popover.popdown();
                let command: Vec<&std::ffi::OsStr> =
                    command.iter().map(std::ffi::OsStr::new).collect();
                if let Err(error) =
                    gtk::gio::Subprocess::newv(&command, gtk::gio::SubprocessFlags::NONE)
                {
                    eprintln!(
                        "autark-wallpaper: {}: {error}",
                        command[0].to_string_lossy()
                    );
                }
            }
        });
        list.append(&button);
    }
    popover.set_child(Some(&list));
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_wallpaper_opens_the_page_with_the_picker() {
        let (_, command) = MENU
            .into_iter()
            .find(|(label, _)| *label == "Change Wallpaper")
            .expect("in the desktop's menu");
        assert_eq!(command, ["autark-settings", "dock"]);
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
