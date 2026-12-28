//! The live picture a page opens on: the wallpaper under a veil, what lies on it, and its motion.

// The shared kit comes before the pages that draw with it.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::{motion, theme, wallpaper};
use gtk::prelude::*;

/// How high a page's picture is: a line of things, or a scene.
pub const LINE: i32 = 184;
pub const SCENE: i32 = 220;

/// The frame of a page's picture, `height` high: the desktop's wallpaper under the veil, following a change of it.
/// What the page draws goes on top, with `add_overlay`. With the class `off` it is a plain panel.
pub fn picture(height: i32) -> gtk::Overlay {
    let frame = gtk::Overlay::new();
    frame.add_css_class("picture");
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.set_size_request(-1, height);
    // As autark-wallpaper chooses: a picture of the person's own, else the scene the theme names.
    let scene = gtk::DrawingArea::new();
    scene.add_css_class("wall");
    scene.set_draw_func(|_, cr, width, height| {
        let look = theme::look();
        let scene = wallpaper::scene_for(&look.theme.wallpaper, look.dark)
            .unwrap_or(&wallpaper::SCENES[0]);
        wallpaper::draw(cr, scene, width.into(), height.into());
    });
    let own = gtk::Picture::new();
    own.add_css_class("wall");
    own.set_content_fit(gtk::ContentFit::Cover);
    own.set_can_shrink(true);
    let veil = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    veil.add_css_class("picture-veil");
    frame.set_child(Some(&scene));
    frame.add_overlay(&own);
    frame.add_overlay(&veil);
    // Called on every frame of a fade: the file is read only when the choice changes.
    let shown = RefCell::new(String::new());
    let show = move || {
        let chosen = theme::look().theme.wallpaper.clone();
        if *shown.borrow() != chosen {
            let file = wallpaper::is_picture(&chosen).then(|| wallpaper::picture_path(&chosen));
            own.set_visible(file.is_some());
            own.set_filename(file);
            shown.replace(chosen);
        }
        scene.queue_draw();
    };
    show();
    theme::on_fade(&frame, show);
    frame
}

/// Sets `colour`, a palette token's value (`#RRGGBB` or `rgba(...)`), for cairo to paint with.
pub fn source(cr: &gtk::cairo::Context, colour: &str) {
    let rgba = gtk::gdk::RGBA::parse(theme::now(colour)).unwrap_or(gtk::gdk::RGBA::TRANSPARENT);
    cr.set_source_rgba(
        rgba.red().into(),
        rgba.green().into(),
        rgba.blue().into(),
        rgba.alpha().into(),
    );
}

/// A filled disc of a palette token's colour.
pub fn disc(cr: &gtk::cairo::Context, x: f64, y: f64, radius: f64, colour: &str) {
    cr.new_path();
    cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
    source(cr, colour);
    let _ = cr.fill();
}

/// A disc lying on the picture, with its hairline; the sign on it is the caller's, in `text`.
pub fn bubble(cr: &gtk::cairo::Context, x: f64, y: f64, radius: f64) {
    let look = theme::look();
    disc(cr, x, y, radius, &look.palette.bubble);
    cr.arc(x, y, radius - 0.5, 0.0, std::f64::consts::TAU);
    source(cr, &look.palette.bubble_line);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

/// Calls `step` on every frame of `widget`'s with the seconds since it started, and redraws it, for as long as `step`
/// returns true. Only while the widget is mapped and motion is on: otherwise no tick callback stays on it, and the
/// picture rests as it was built. A new map starts again from nought.
pub fn animate(widget: &impl IsA<gtk::Widget>, step: impl FnMut(f64) -> bool + 'static) {
    let step = Rc::new(RefCell::new(step));
    let drive = motion::Drive::default();
    let start = {
        let drive = drive.clone();
        move |widget: &gtk::Widget| {
            if !motion::enabled() {
                return;
            }
            let (step, began) = (step.clone(), Cell::new(None));
            let weak = widget.downgrade();
            drive.start(widget, move |now| {
                if !motion::enabled() {
                    return false;
                }
                let first = began.get().unwrap_or(now);
                began.set(Some(first));
                let more = step.borrow_mut()((now - first) as f64 / 1e6);
                if let Some(widget) = weak.upgrade() {
                    widget.queue_draw();
                }
                more
            });
        }
    };
    let widget = widget.upcast_ref::<gtk::Widget>();
    if widget.is_mapped() {
        start(widget);
    }
    widget.connect_map(start);
    widget.connect_unmap(move |_| drive.stop());
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    fn settle(ms: u64) {
        let context = gtk::glib::MainContext::default();
        let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < until {
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// How many steps come in the next 300 ms.
    fn moved(steps: &Cell<u32>) -> u32 {
        // What was already on its way gets there.
        settle(100);
        let before = steps.get();
        settle(300);
        steps.get() - before
    }

    /// The pixel at `x`, `y` as (red, green, blue, alpha), premultiplied, as cairo keeps it.
    fn pixel(surface: &mut gtk::cairo::ImageSurface, x: usize, y: usize) -> [u8; 4] {
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().expect("the pixels");
        let at = y * stride + x * 4;
        let argb = u32::from_ne_bytes(data[at..at + 4].try_into().unwrap());
        let [a, r, g, b] = argb.to_be_bytes();
        [r, g, b, a]
    }

    #[test]
    fn a_disc_takes_a_token_with_or_without_alpha() {
        for (colour, centre) in [
            ("#FF0000", [255, 0, 0, 255]),
            ("rgba(255, 0, 0, 0.50)", [128, 0, 0, 128]),
        ] {
            let mut surface =
                gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 20, 20).unwrap();
            {
                let cr = gtk::cairo::Context::new(&surface).unwrap();
                disc(&cr, 10.0, 10.0, 8.0, colour);
            }
            assert_eq!(pixel(&mut surface, 10, 10), centre, "{colour}");
            assert_eq!(pixel(&mut surface, 1, 1), [0, 0, 0, 0], "round: {colour}");
        }
    }

    /// The colour `widget` shows at `x`, `y`, as (red, green, blue).
    fn shown(widget: &impl IsA<gtk::Widget>, x: usize, y: usize) -> [u8; 3] {
        let widget = widget.upcast_ref::<gtk::Widget>();
        let (width, height) = (widget.width(), widget.height());
        let snapshot = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(widget)).snapshot(
            &snapshot,
            f64::from(width),
            f64::from(height),
        );
        let texture = widget
            .native()
            .and_then(|native| native.renderer())
            .expect("a renderer")
            .render_texture(
                snapshot.to_node().expect("something drawn"),
                Some(&gtk::graphene::Rect::new(
                    0.0,
                    0.0,
                    width as f32,
                    height as f32,
                )),
            );
        let stride = width as usize * 4;
        let mut data = vec![0; stride * height as usize];
        texture.download(&mut data, stride);
        // Blue, green, red, alpha.
        let at = y * stride + x * 4;
        [data[at + 2], data[at + 1], data[at]]
    }

    fn near(colour: [u8; 3], to: [u8; 3]) -> bool {
        colour.iter().zip(to).all(|(a, b)| a.abs_diff(b) <= 6)
    }

    /// The wallpaper the desktop has, a scene or a picture of the person's, washed by the veil; and the next one, when
    /// it is changed while the page is open.
    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_picture_shows_the_wallpaper_under_the_veil_and_follows_it() {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        let config = std::path::PathBuf::from(&home).join(".config/autark");
        std::fs::create_dir_all(&config).unwrap();
        let theme = |wallpaper: &str| {
            std::fs::write(
                config.join("theme.toml"),
                format!("look = \"linen\"\ntheme = \"light\"\nwallpaper = \"{wallpaper}\"\n"),
            )
            .unwrap();
        };
        theme("daylight");
        gtk::init().expect("a display");
        crate::load_css();
        let frame = picture(LINE);
        frame.set_valign(gtk::Align::Start);
        let window = gtk::Window::new();
        window.set_default_size(600, 300);
        window.set_child(Some(&frame));
        window.present();
        settle(400);
        // With its hairline.
        assert_eq!(frame.measure(gtk::Orientation::Vertical, -1).1, LINE);
        // Daylight's sky, #DCE6F2, under 60 % of Linen's white.
        let colour = shown(&frame, 20, 20);
        assert!(near(colour, [241, 245, 250]), "the scene, veiled: {colour:?}");

        let red = std::path::PathBuf::from(&home).join("red.png");
        gtk::gdk::MemoryTexture::new(
            64,
            64,
            gtk::gdk::MemoryFormat::R8g8b8,
            &gtk::glib::Bytes::from_owned([255u8, 0, 0].repeat(64 * 64)),
            64 * 3,
        )
        .save_to_png(&red)
        .expect("a picture of red");
        theme(red.to_str().unwrap());
        settle(1500);
        let colour = shown(&frame, 20, 20);
        assert!(near(colour, [255, 153, 153]), "the picture, veiled: {colour:?}");
        window.close();
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_picture_moves_only_while_shown_and_while_motion_is_on() {
        gtk::init().expect("a display");
        let settings = gtk::Settings::default().expect("settings");
        settings.set_gtk_enable_animations(true);
        let area = gtk::DrawingArea::builder()
            .content_width(100)
            .content_height(100)
            .build();
        let steps = Rc::new(Cell::new(0));
        animate(&area, {
            let steps = steps.clone();
            move |_| {
                steps.set(steps.get() + 1);
                true
            }
        });
        let window = gtk::Window::new();
        window.set_child(Some(&area));
        window.present();
        settle(200);
        assert!(moved(&steps) > 1, "it moves once it is shown");

        area.set_visible(false);
        assert_eq!(moved(&steps), 0, "it stops once hidden");
        area.set_visible(true);
        assert!(moved(&steps) > 1, "and goes on when shown again");

        settings.set_gtk_enable_animations(false);
        assert_eq!(moved(&steps), 0, "it stops under reduced motion");
        area.set_visible(false);
        settle(100);
        area.set_visible(true);
        assert_eq!(moved(&steps), 0, "and does not start under it");
        window.close();
    }
}
