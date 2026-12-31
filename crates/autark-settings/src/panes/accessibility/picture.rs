//! The Accessibility page's picture: a sample row that takes the page's text size, contrast and pointer, and a small
//! screen that shows what zoom and the window keys do while the pointer or the keys are on their rows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use autark_common::{motion, theme, wallpaper};
use gtk::cairo::Context;
use gtk::prelude::*;

use super::super::appearance;
use crate::ui::{self, live};

/// What the small screen shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    /// A window in the middle.
    #[default]
    Rest,
    Zoom,
    Left,
    Right,
    Top,
    Bottom,
    Full,
    Moved,
    Resized,
}

/// The window on the small screen, and how far the screen is zoomed into it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Pose {
    x: f64,
    y: f64,
    wide: f64,
    high: f64,
    zoom: f64,
}

const SCREEN: (i32, i32) = (235, 155);
/// Seconds the window takes from one place to the next.
const MOVE: f64 = 0.3;

fn pose(show: Show) -> Pose {
    let at = |x, y, wide, high| Pose {
        x,
        y,
        wide,
        high,
        zoom: 1.0,
    };
    match show {
        Show::Rest => at(53.0, 33.0, 128.0, 88.0),
        Show::Zoom => Pose {
            zoom: 2.6,
            ..pose(Show::Rest)
        },
        Show::Left => at(3.0, 13.0, 113.0, 139.0),
        Show::Right => at(119.0, 13.0, 113.0, 139.0),
        Show::Top => at(3.0, 13.0, 229.0, 68.0),
        Show::Bottom => at(3.0, 84.0, 229.0, 68.0),
        Show::Full => at(3.0, 13.0, 229.0, 139.0),
        Show::Moved => at(92.0, 50.0, 128.0, 88.0),
        Show::Resized => at(40.0, 27.0, 166.0, 112.0),
    }
}

fn between(from: Pose, to: Pose, t: f64) -> Pose {
    let t = t.clamp(0.0, 1.0);
    let t = t * t * (3.0 - 2.0 * t);
    let mix = |from: f64, to: f64| from + (to - from) * t;
    Pose {
        x: mix(from.x, to.x),
        y: mix(from.y, to.y),
        wide: mix(from.wide, to.wide),
        high: mix(from.high, to.high),
        zoom: mix(from.zoom, to.zoom),
    }
}

/// Where the screen is on its way from one pose to another, and since when.
#[derive(Clone, Copy)]
struct Way {
    from: Pose,
    to: Pose,
    since: Option<Instant>,
}

impl Way {
    fn now(&self) -> Pose {
        match self.since {
            Some(since) => between(self.from, self.to, since.elapsed().as_secs_f64() / MOVE),
            None => self.to,
        }
    }
}

#[derive(Clone)]
pub struct Picture {
    pub frame: gtk::Overlay,
    screen: gtk::DrawingArea,
    pointer: gtk::DrawingArea,
    way: Rc<RefCell<Way>>,
    size: Rc<Cell<f64>>,
    drive: motion::Drive,
}

impl Picture {
    /// The picture with the pointer drawn at `size` pixels.
    pub fn new(size: f64) -> Picture {
        let frame = live::picture(212);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 30);
        line.set_halign(gtk::Align::Center);
        line.set_valign(gtk::Align::Center);

        let size = Rc::new(Cell::new(size));
        let pointer = drawing();
        pointer.set_draw_func({
            let size = size.clone();
            move |_, cr, _, _| arrow(cr, 265.0, 115.0, size.get() / 24.0)
        });
        let sample = gtk::Overlay::new();
        sample.set_child(Some(&sample_row()));
        sample.add_overlay(&pointer);
        sample.set_size_request(298, SCREEN.1);
        line.append(&sample);

        let start = pose(Show::Rest);
        let way = Rc::new(RefCell::new(Way {
            from: start,
            to: start,
            since: None,
        }));
        let screen = drawing();
        screen.set_content_width(SCREEN.0);
        screen.set_content_height(SCREEN.1);
        screen.set_draw_func({
            let way = way.clone();
            move |_, cr, _, _| small_screen(cr, way.borrow().now())
        });
        let drive = motion::Drive::default();
        screen.connect_unmap({
            let (way, drive) = (way.clone(), drive.clone());
            move |_| {
                drive.stop();
                way.borrow_mut().since = None;
            }
        });
        line.append(&screen);
        frame.add_overlay(&line);
        Picture {
            frame,
            screen,
            pointer,
            way,
            size,
            drive,
        }
    }

    pub fn set_pointer(&self, size: f64) {
        self.size.set(size);
        self.pointer.queue_draw();
    }

    /// Takes the small screen to `show`: moving there, or at once with motion reduced.
    pub fn show(&self, show: Show) {
        let moving = motion::enabled() && self.screen.is_mapped();
        {
            let mut way = self.way.borrow_mut();
            *way = Way {
                from: way.now(),
                to: pose(show),
                since: moving.then(Instant::now),
            };
        }
        self.drive.stop();
        self.screen.queue_draw();
        if !moving {
            return;
        }
        let (screen, way) = (self.screen.downgrade(), self.way.clone());
        self.drive.start(&self.screen, move |_| {
            let Some(screen) = screen.upgrade() else {
                return false;
            };
            screen.queue_draw();
            let mut way = way.borrow_mut();
            let going = way
                .since
                .is_some_and(|since| since.elapsed().as_secs_f64() < MOVE);
            if !going {
                way.since = None;
            }
            going
        });
    }
}

fn drawing() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .can_target(false)
        .build();
    theme::redraw_on_change(&area);
    area
}

/// A row as the page draws them, with a switch that does nothing. Its words take the text size and contrast as all of
/// the app's do. Not a row of the page, so that search never lands on it.
fn sample_row() -> gtk::Box {
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_hexpand(true);
    words.set_valign(gtk::Align::Center);
    for (class, text) in [("a11y-title", "Text size"), ("note", appearance::SIZE_NOTE)] {
        let label = gtk::Label::new(Some(text));
        label.add_css_class(class);
        label.set_xalign(0.0);
        label.set_wrap(true);
        words.append(&label);
    }
    let switch = gtk::Switch::new();
    switch.set_active(true);
    switch.set_valign(gtk::Align::Center);
    switch.set_can_target(false);
    switch.set_focusable(false);
    ui::name(&switch, "Sample switch");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("a11y-sample");
    row.append(&words);
    row.append(&switch);
    row
}

/// The pointer's arrow with its tip at `x`, `y`, `scale` times the size it has at 24 px.
fn arrow(cr: &Context, x: f64, y: f64, scale: f64) {
    let palette = theme::look().palette.clone();
    cr.save().ok();
    cr.translate(x, y);
    cr.scale(scale, scale);
    cr.new_path();
    for (dx, dy) in [
        (0.0, 0.0),
        (0.0, 16.0),
        (4.0, 12.5),
        (6.5, 18.0),
        (9.5, 16.5),
        (7.0, 11.5),
        (12.0, 11.0),
    ] {
        cr.line_to(dx, dy);
    }
    cr.close_path();
    live::source(cr, &palette.text);
    let _ = cr.fill_preserve();
    live::source(cr, &palette.surface);
    cr.set_line_width(1.2);
    let _ = cr.stroke();
    cr.restore().ok();
}

fn rounded(cr: &Context, x: f64, y: f64, wide: f64, high: f64, radius: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_path();
    cr.arc(x + wide - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(x + wide - radius, y + high - radius, radius, 0.0, FRAC_PI_2);
    cr.arc(x + radius, y + high - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

fn small_screen(cr: &Context, pose: Pose) {
    let look = theme::look();
    let palette = &look.palette;
    let (wide, high) = (f64::from(SCREEN.0), f64::from(SCREEN.1));
    rounded(cr, 0.0, 0.0, wide, high, 12.0);
    cr.clip();
    // Zoomed, the middle of the window stays in the middle of the screen.
    let (middle_x, middle_y) = (pose.x + pose.wide / 2.0, pose.y + pose.high / 2.0);
    cr.translate(middle_x, middle_y);
    cr.scale(pose.zoom, pose.zoom);
    cr.translate(-middle_x, -middle_y);
    let scene =
        wallpaper::scene_for(&look.theme.wallpaper, look.dark).unwrap_or(&wallpaper::SCENES[0]);
    wallpaper::draw(cr, scene, wide, high);
    live::source(cr, &palette.bubble);
    cr.rectangle(0.0, 0.0, wide, 9.0);
    let _ = cr.fill();

    let Pose {
        x, y, wide, high, ..
    } = pose;
    rounded(cr, x, y + 2.0, wide, high, 7.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.12);
    let _ = cr.fill();
    rounded(cr, x, y, wide, high, 7.0);
    live::source(cr, &palette.surface);
    let _ = cr.fill();
    for (index, colour) in [&palette.dot_close, &palette.dot_minimize, &palette.dot_zoom]
        .into_iter()
        .enumerate()
    {
        live::disc(cr, x + 9.0 + 8.0 * index as f64, y + 9.0, 2.5, colour);
    }
    let [r, g, b] = theme::rgb(&palette.text);
    for (top, share, thick, seen) in [
        (22.0, 0.45, 5.0, 0.75),
        (36.0, 0.80, 3.0, 0.4),
        (46.0, 0.70, 3.0, 0.4),
        (56.0, 0.76, 3.0, 0.4),
    ] {
        cr.set_source_rgba(r, g, b, seen);
        rounded(cr, x + 10.0, y + top, wide * share, thick, thick / 2.0);
        let _ = cr.fill();
    }
    rounded(cr, x + wide - 46.0, y + high - 22.0, 36.0, 12.0, 4.0);
    live::source(cr, &palette.accent);
    let _ = cr.fill();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_goes_from_where_it_is_to_where_the_key_sends_it() {
        let (rest, left) = (pose(Show::Rest), pose(Show::Left));
        assert_eq!(between(rest, left, 0.0), rest);
        assert_eq!(between(rest, left, 1.0), left);
        assert_eq!(between(rest, left, 2.0), left);
        assert_eq!(between(rest, left, 0.5).x, (rest.x + left.x) / 2.0);
    }

    #[test]
    fn halves_stay_on_their_side_of_the_screen() {
        let (left, right) = (pose(Show::Left), pose(Show::Right));
        assert!(left.x + left.wide < right.x);
        let (top, bottom) = (pose(Show::Top), pose(Show::Bottom));
        assert!(top.y + top.high < bottom.y);
    }
}
