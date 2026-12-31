//! The desktop as the choices below would draw it: its wallpaper, bar, two windows and dock. Night sweeps across it
//! when the theme goes dark, and back; Auto shows it half and half.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::rc::Rc;

use autark_common::theme::{self, Look, Mode, Palette, Theme};
use autark_common::{motion, wallpaper};
use gtk::gdk;
use gtk::prelude::*;

use super::rounded;
use crate::ui::live;

/// How long night takes to cross the picture, in seconds.
const SWEEP: f64 = 0.42;
/// The width the things on the picture are placed for; they stay in the middle of a wider or narrower one.
const WIDE: f64 = 620.0;

pub(super) struct Desktop {
    pub frame: gtk::Box,
    area: gtk::DrawingArea,
    /// How much of the picture, from its left, is night: 0 to 1.
    night: Rc<Cell<f64>>,
    target: Cell<Option<f64>>,
    drive: motion::Drive,
    /// The person's own wallpaper, when they chose one, and which it is.
    own: Rc<RefCell<(String, Option<gtk::cairo::ImageSurface>)>>,
}

impl Desktop {
    pub fn new(blur_available: bool) -> Self {
        let area = gtk::DrawingArea::builder()
            // With the frame's hairline, as high as a scene.
            .content_height(live::SCENE - 2)
            .hexpand(true)
            .build();
        let night = Rc::new(Cell::new(0.0));
        let own = Rc::new(RefCell::new((String::new(), None)));
        area.set_draw_func({
            let (night, own) = (night.clone(), own.clone());
            move |_, cr, width, height| {
                let look = theme::look();
                let (width, height) = (f64::from(width), f64::from(height));
                let edge = (width * night.get()).round();
                for (mode, from, to) in [(Mode::Dark, 0.0, edge), (Mode::Light, edge, width)] {
                    if to <= from {
                        continue;
                    }
                    cr.save().ok();
                    cr.rectangle(from, 0.0, to - from, height);
                    cr.clip();
                    let mut chosen = look.theme.clone();
                    chosen.theme = mode;
                    chosen.blur &= blur_available;
                    desktop(cr, &chosen, own.borrow().1.as_ref(), width, height);
                    cr.restore().ok();
                }
                if edge > 0.0 && edge < width {
                    seam(cr, edge, height);
                }
            }
        });
        theme::redraw_on_change(&area);
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("picture");
        frame.add_css_class("desktop");
        frame.set_overflow(gtk::Overflow::Hidden);
        frame.append(&area);
        // It says nothing the choices below don't.
        frame.set_accessible_role(gtk::AccessibleRole::Presentation);
        Desktop {
            frame,
            area,
            night,
            target: Cell::new(None),
            drive: motion::Drive::default(),
            own,
        }
    }

    /// Draws what `look` chose, sweeping night in or out if the theme changed while the picture is on screen.
    pub fn show(&self, look: &Look) {
        let chosen = &look.theme.wallpaper;
        if self.own.borrow().0 != *chosen {
            let file = wallpaper::is_picture(chosen).then(|| wallpaper::picture_path(chosen));
            *self.own.borrow_mut() = (chosen.clone(), file.and_then(|file| load(&file)));
        }
        let target = night_under(look.theme.theme);
        let before = self.target.replace(Some(target));
        if before == Some(target) {
            self.area.queue_draw();
            return;
        }
        self.drive.stop();
        if before.is_none() || !motion::enabled() || !self.area.is_mapped() {
            self.night.set(target);
            self.area.queue_draw();
            return;
        }
        let (from, night) = (self.night.get(), self.night.clone());
        let began = Cell::new(None);
        let area = self.area.downgrade();
        self.drive.start(&self.area, move |now| {
            let first = began.get().unwrap_or(now);
            began.set(Some(first));
            let seconds = if motion::enabled() {
                (now - first) as f64 / 1e6
            } else {
                SWEEP
            };
            night.set(swept(from, target, seconds));
            if let Some(area) = area.upgrade() {
                area.queue_draw();
            }
            seconds < SWEEP
        });
    }
}

/// How much of the picture is night under `mode`.
fn night_under(mode: Mode) -> f64 {
    match mode {
        Mode::Light => 0.0,
        Mode::Dark => 1.0,
        Mode::Auto => 0.5,
    }
}

/// Where night's edge is, `seconds` into its way from `from` to `to`: it eases in and out.
fn swept(from: f64, to: f64, seconds: f64) -> f64 {
    let t = (seconds / SWEEP).clamp(0.0, 1.0);
    from + (to - from) * t * t * (3.0 - 2.0 * t)
}

/// The person's picture, no larger than the picture can use.
pub(in crate::panes) fn load(file: &std::path::Path) -> Option<gtk::cairo::ImageSurface> {
    let pixbuf = gtk::gdk_pixbuf::Pixbuf::from_file_at_size(file, 1600, 1600).ok()?;
    let texture = gdk::Texture::for_pixbuf(&pixbuf);
    let mut surface = gtk::cairo::ImageSurface::create(
        gtk::cairo::Format::ARgb32,
        texture.width(),
        texture.height(),
    )
    .ok()?;
    let stride = usize::try_from(surface.stride()).ok()?;
    texture.download(&mut surface.data().ok()?, stride);
    Some(surface)
}

/// The soft bright edge between day and night.
fn seam(cr: &gtk::cairo::Context, edge: f64, height: f64) {
    let glow = gtk::cairo::LinearGradient::new(edge - 14.0, 0.0, edge, 0.0);
    glow.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.0);
    glow.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.18);
    cr.set_source(&glow).ok();
    cr.rectangle(edge - 14.0, 0.0, 14.0, height);
    cr.fill().ok();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    cr.rectangle(edge - 1.0, 0.0, 2.0, height);
    cr.fill().ok();
}

fn fill(cr: &gtk::cairo::Context, colour: &str, [x, y, width, height]: [f64; 4], radius: f64) {
    live::source(cr, colour);
    shape(cr, [x, y, width, height], radius);
    cr.fill().ok();
}

fn shape(cr: &gtk::cairo::Context, [x, y, width, height]: [f64; 4], radius: f64) {
    cr.new_path();
    if radius > 0.0 {
        rounded(cr, x, y, width, height, radius);
    } else {
        cr.rectangle(x, y, width, height);
    }
}

/// A short stroke standing for a line of words.
fn words(cr: &gtk::cairo::Context, colour: &str, x: f64, y: f64, width: f64) {
    fill(cr, colour, [x, y, width, 4.0], 2.0);
}

/// A dock app: its name, the top and bottom of its tile's colour, and the sign on it, drawn on a 36 by 36 tile.
pub(in crate::panes) struct App {
    pub name: &'static str,
    shade: (&'static str, &'static str),
    sign: fn(&gtk::cairo::Context),
}

const fn app(
    name: &'static str,
    top: &'static str,
    bottom: &'static str,
    sign: fn(&gtk::cairo::Context),
) -> App {
    App {
        name,
        shade: (top, bottom),
        sign,
    }
}

pub(in crate::panes) const APPS: [App; 6] = [
    app("Files", "#589C81", "#2A6049", folder),
    app("Browser", "#5A8FB4", "#2A587E", globe),
    app("Terminal", "#515D69", "#222A32", prompt),
    app("Messages", "#D49066", "#A45C37", bubbles),
    app("Notes", "#D9B55E", "#A98129", note),
    app("Music", "#A0769F", "#654063", wave),
];

/// The desktop under `chosen`, with its dock at rest.
fn desktop(
    cr: &gtk::cairo::Context,
    chosen: &Theme,
    own: Option<&gtk::cairo::ImageSurface>,
    width: f64,
    height: f64,
) {
    backdrop(cr, chosen, own, width, height);
    let palette = chosen.palette();
    cr.save().ok();
    cr.translate(((width - WIDE) / 2.0).round(), -1.0);
    shelf(cr, &palette, [178.0, 156.0, 265.0, 55.0]);
    for (index, app) in APPS.iter().enumerate() {
        let x = 187.0 + 42.0 * index as f64;
        app_icon(cr, app, x, 164.0, 36.0);
        if index < 3 {
            live::disc(cr, x + 18.0, 206.0, 2.0, &palette.text);
        }
    }
    cr.restore().ok();
}

/// What the dock lies on: the wallpaper, the bar and two windows.
pub(in crate::panes) fn backdrop(
    cr: &gtk::cairo::Context,
    chosen: &Theme,
    own: Option<&gtk::cairo::ImageSurface>,
    width: f64,
    height: f64,
) {
    let palette = chosen.palette();
    let dark = chosen.dark();
    match own {
        Some(picture) => cover(cr, picture, width, height),
        None => {
            let scene =
                wallpaper::scene_for(&chosen.wallpaper, dark).unwrap_or(&wallpaper::SCENES[0]);
            wallpaper::draw(cr, scene, width, height);
        }
    }
    bar(cr, &palette, width);
    cr.save().ok();
    // The places are the design's, counted from outside the hairline.
    cr.translate(((width - WIDE) / 2.0).round(), -1.0);
    terminal(cr, dark);
    window(cr, &palette, chosen.dots());
    cr.restore().ok();
}

fn cover(cr: &gtk::cairo::Context, picture: &gtk::cairo::ImageSurface, width: f64, height: f64) {
    let (w, h) = (f64::from(picture.width()), f64::from(picture.height()));
    let scale = (width / w).max(height / h);
    cr.save().ok();
    cr.translate((width - w * scale) / 2.0, (height - h * scale) / 2.0);
    cr.scale(scale, scale);
    cr.set_source_surface(picture, 0.0, 0.0).ok();
    cr.paint().ok();
    cr.restore().ok();
}

/// The top bar, with the Island in its middle.
fn bar(cr: &gtk::cairo::Context, palette: &Palette, width: f64) {
    fill(cr, &palette.bar, [0.0, 0.0, width, 15.0], 0.0);
    live::disc(cr, 14.0, 7.0, 3.0, &palette.accent);
    fill(cr, "#000000", [width / 2.0 - 32.0, 2.0, 64.0, 10.0], 5.0);
    faded(cr, &palette.text, width - 83.0, 5.0, 18.0, 0.7);
    faded(cr, &palette.text, width - 55.0, 5.0, 40.0, 0.7);
}

/// [`words`] let through: the quieter lines.
fn faded(cr: &gtk::cairo::Context, colour: &str, x: f64, y: f64, width: f64, alpha: f64) {
    cr.push_group();
    words(cr, colour, x, y, width);
    cr.pop_group_to_source().ok();
    cr.paint_with_alpha(alpha).ok();
}

fn terminal(cr: &gtk::cairo::Context, dark: bool) {
    let ground = if dark { "#171D29" } else { "#232A36" };
    fill(cr, ground, [76.0, 40.0, 200.0, 116.0], 8.0);
    for (colour, y, width) in [
        ("#3ED65A", 54.0, 60.0),
        ("#EEF1F4", 66.0, 96.0),
        ("#EEF1F4", 78.0, 78.0),
        ("#479FF8", 90.0, 40.0),
    ] {
        words(cr, colour, 88.0, y, width);
    }
}

/// A Settings window: its sidebar, a card of switches and a button, with the buttons the look gives it.
fn window(cr: &gtk::cairo::Context, palette: &Palette, dots: bool) {
    // Its shadow.
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.14);
    shape(cr, [258.0, 28.0, 264.0, 140.0], 8.0);
    cr.fill().ok();
    cr.save().ok();
    shape(cr, [258.0, 26.0, 264.0, 140.0], 8.0);
    cr.clip();
    fill(cr, &palette.surface, [258.0, 26.0, 264.0, 140.0], 0.0);
    fill(cr, &palette.sidebar, [258.0, 26.0, 76.0, 140.0], 0.0);
    fill(cr, &palette.raised, [334.0, 44.0, 184.0, 118.0], 6.0);
    cr.restore().ok();

    if dots {
        for (x, colour) in [
            (269.0, &palette.dot_close),
            (279.0, &palette.dot_minimize),
            (289.0, &palette.dot_zoom),
        ] {
            live::disc(cr, x, 36.0, 3.0, colour);
        }
    } else {
        for x in [488.0, 498.0, 508.0] {
            live::disc(cr, x, 35.0, 2.5, &palette.faint);
        }
    }

    fill(cr, &palette.accent, [265.0, 50.0, 62.0, 13.0], 3.0);
    words(cr, &palette.on_accent, 270.0, 54.5, 36.0);
    for (y, width) in [(71.0, 40.0), (86.0, 32.0), (101.0, 46.0), (116.0, 36.0)] {
        faded(cr, &palette.text, 270.0, y, width, 0.45);
    }

    faded(cr, &palette.text, 348.0, 56.0, 58.0, 0.8);
    fill(cr, &palette.control, [348.0, 70.0, 156.0, 62.0], 4.0);
    for (y, width, on) in [
        (82.0, 54.0, true),
        (102.0, 70.0, false),
        (122.0, 44.0, true),
    ] {
        faded(cr, &palette.text, 358.0, y - 2.0, width, 0.55);
        let track = if on { &palette.accent } else { &palette.track };
        fill(cr, track, [480.0, y - 5.0, 16.0, 10.0], 5.0);
        let (x, knob) = if on {
            (491.0, &palette.on_accent)
        } else {
            (485.0, &palette.knob)
        };
        live::disc(cr, x, y, 3.5, knob);
    }
    fill(cr, &palette.accent, [460.0, 140.0, 44.0, 14.0], 4.0);
}

/// The dock's sheet of glass.
pub(in crate::panes) fn shelf(
    cr: &gtk::cairo::Context,
    palette: &Palette,
    [x, y, width, height]: [f64; 4],
) {
    fill(cr, &palette.glass_thin, [x, y, width, height], 18.0);
    shape(cr, [x + 0.5, y + 0.5, width - 1.0, height - 1.0], 17.5);
    live::source(cr, &palette.glass_edge);
    cr.set_line_width(1.0);
    cr.stroke().ok();
}

/// An app's icon, `size` square with its corner at `x`, `y`.
pub(in crate::panes) fn app_icon(cr: &gtk::cairo::Context, app: &App, x: f64, y: f64, size: f64) {
    let shade = gtk::cairo::LinearGradient::new(x, y, x, y + size);
    for (at, hex) in [(0.0, app.shade.0), (1.0, app.shade.1)] {
        let [r, g, b] = theme::rgb(hex);
        shade.add_color_stop_rgb(at, r, g, b);
    }
    cr.set_source(&shade).ok();
    shape(cr, [x, y, size, size], size / 4.0);
    cr.fill().ok();
    cr.save().ok();
    cr.translate(x, y);
    cr.scale(size / 36.0, size / 36.0);
    (app.sign)(cr);
    cr.restore().ok();
}

/// What the signs on the icons are drawn in.
const PAPER: &str = "#F6F4EF";

fn folder(cr: &gtk::cairo::Context) {
    fill(cr, "#B9D3C7", [8.0, 10.0, 10.0, 6.0], 2.0);
    fill(cr, "#B9D3C7", [8.0, 12.5, 20.0, 9.0], 2.0);
    fill(cr, PAPER, [8.0, 16.0, 20.0, 11.0], 2.0);
}

fn globe(cr: &gtk::cairo::Context) {
    live::source(cr, PAPER);
    cr.set_line_width(1.8);
    cr.new_path();
    cr.arc(18.0, 18.0, 10.0, 0.0, TAU);
    cr.move_to(8.0, 18.0);
    cr.line_to(28.0, 18.0);
    cr.stroke().ok();
    cr.save().ok();
    cr.translate(18.0, 18.0);
    cr.scale(0.45, 1.0);
    cr.new_path();
    cr.arc(0.0, 0.0, 10.0, -FRAC_PI_2, PI * 1.5);
    cr.restore().ok();
    cr.stroke().ok();
}

fn prompt(cr: &gtk::cairo::Context) {
    live::source(cr, PAPER);
    cr.set_line_width(2.5);
    cr.new_path();
    cr.move_to(9.0, 12.0);
    cr.line_to(15.0, 18.0);
    cr.line_to(9.0, 24.0);
    cr.stroke().ok();
    fill(cr, "#8FCBAF", [18.0, 22.0, 10.0, 2.5], 1.0);
}

fn bubbles(cr: &gtk::cairo::Context) {
    fill(cr, "#EBC3AA", [13.0, 9.0, 16.0, 12.0], 3.0);
    fill(cr, PAPER, [7.0, 13.0, 18.0, 13.0], 3.5);
    cr.new_path();
    cr.move_to(10.0, 25.0);
    cr.line_to(10.0, 30.0);
    cr.line_to(16.0, 25.0);
    cr.fill().ok();
    fill(cr, "#A45C37", [10.5, 17.0, 11.0, 2.0], 1.0);
    fill(cr, "#A45C37", [10.5, 21.0, 8.0, 2.0], 1.0);
}

fn note(cr: &gtk::cairo::Context) {
    fill(cr, PAPER, [9.0, 7.0, 17.0, 22.0], 2.5);
    for (y, width) in [(12.0, 11.0), (16.5, 11.0), (21.0, 6.0)] {
        fill(cr, "#8A6A1F", [12.0, y, width, 2.0], 1.0);
    }
    live::source(cr, "#6E5316");
    cr.set_line_width(3.0);
    cr.new_path();
    cr.move_to(20.0, 28.0);
    cr.line_to(29.0, 18.0);
    cr.stroke().ok();
}

fn wave(cr: &gtk::cairo::Context) {
    for (x, height) in [
        (8.0, 8.0),
        (12.5, 16.0),
        (17.0, 22.0),
        (21.5, 12.0),
        (26.0, 16.0),
    ] {
        fill(cr, PAPER, [x, 18.0 - height / 2.0, 2.5, height], 1.25);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_sweeps_across_in_420_ms_easing_in_and_out() {
        assert_eq!(night_under(Mode::Light), 0.0);
        assert_eq!(night_under(Mode::Dark), 1.0);
        assert_eq!(night_under(Mode::Auto), 0.5);
        assert_eq!(swept(0.0, 1.0, 0.0), 0.0);
        assert!((swept(0.0, 1.0, 0.21) - 0.5).abs() < 1e-9);
        assert!(swept(0.0, 1.0, 0.105) < 0.25, "it starts slowly");
        assert_eq!(swept(0.0, 1.0, 0.42), 1.0);
        assert_eq!(swept(1.0, 0.0, 9.0), 0.0, "and day sweeps back");
        assert!((swept(1.0, 0.5, 0.21) - 0.75).abs() < 1e-9);
    }
}
