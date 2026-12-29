//! Desktop & Dock's picture: a small desktop whose dock tries each choice. It takes the size, stands on the chosen
//! edge, leaves and comes back when it hides, and swells under the pointer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::{motion, theme, wallpaper};
use gtk::prelude::*;

use crate::panes::appearance::picture::{self as desktop, APPS};
use crate::ui::live;

/// The picture's height, its hairline in it: places below are counted from outside the hairline, as the design's are.
const HIGH: f64 = live::SCENE as f64;
/// Where the icons of a dock along the bottom stand, and the middle of one up a side.
const FLOOR: f64 = 200.0;
const MIDDLE: f64 = 117.5;
/// How many icons away the pointer still lifts one, as autark-dock has it.
const SPREAD: f64 = 2.2;
/// How long the dock takes to catch up with the pointer, and to settle or to hide, in seconds.
const CATCH_UP: f64 = 0.12;
const SETTLE: f64 = 0.2;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Side {
    Left,
    Bottom,
    Right,
}

/// What of the dock's settings the picture shows.
#[derive(Clone, Copy)]
pub(super) struct Choices {
    /// The slider's, 32 to 80; the icon here is nine thirteenths of it.
    pub size: f64,
    pub magnify: bool,
    pub dots: bool,
    pub side: Side,
    pub autohide: bool,
}

/// Where the dock stands on the picture: its shelf as [x, y, width, height] and its icons as [x, y, size].
struct Dock {
    shelf: [f64; 4],
    icons: [[f64; 3]; 6],
}

/// An icon's size at rest and the gap between two. Up a side they are smaller, so six stand under the bar.
fn measures(choices: &Choices) -> (f64, f64) {
    if choices.side == Side::Bottom {
        return (choices.size * 9.0 / 13.0, 6.0);
    }
    let icon = if choices.size <= 52.0 {
        17.0 + (choices.size - 32.0) * 0.35
    } else {
        24.0 + (choices.size - 52.0) * 3.0 / 28.0
    };
    (icon, 6.0 - (icon - 24.0).max(0.0) * 2.0 / 3.0)
}

/// Where the dock's first icon starts, along the dock, when nothing lifts it.
fn first(choices: &Choices, width: f64) -> f64 {
    let (icon, gap) = measures(choices);
    let middle = if choices.side == Side::Bottom {
        width / 2.0
    } else {
        MIDDLE
    };
    middle - (6.0 * icon + 5.0 * gap + 19.0) / 2.0 + 9.0
}

/// Which icon is under `along`, in icons from the first one's middle.
fn hovered(choices: &Choices, width: f64, along: f64) -> f64 {
    let (icon, gap) = measures(choices);
    (along - first(choices, width) - icon / 2.0) / (icon + gap)
}

/// The dock on a picture `width` wide: lifted around `along` by as much as `swell` (0 to 1), and `shown` (0 to 1) of
/// its way out of hiding.
fn place(choices: &Choices, width: f64, along: Option<f64>, swell: f64, shown: f64) -> Dock {
    let (icon, gap) = measures(choices);
    let lifted = along
        .filter(|_| choices.magnify)
        .map(|along| hovered(choices, width, along));
    let sizes: [f64; 6] = std::array::from_fn(|index| {
        let closeness = lifted.map_or(0.0, |at| {
            (1.0 - (index as f64 - at).abs() / SPREAD).max(0.0)
        });
        icon * (1.0 + 2.0 / 3.0 * swell * closeness)
    });
    let length = sizes.iter().sum::<f64>() + 5.0 * gap + 19.0;
    let depth = icon + 19.0;
    let away = 1.0 - shown;
    let mut shelf = match choices.side {
        Side::Bottom => [(width - length) / 2.0, FLOOR - icon - 8.0, length, depth],
        Side::Left => [8.0, MIDDLE - length / 2.0, depth, length],
        Side::Right => [width - 8.0 - depth, MIDDLE - length / 2.0, depth, length],
    };
    // Hidden, a rim of it is left at its edge.
    let (dx, dy) = match choices.side {
        Side::Bottom => (0.0, away * (HIGH - 12.0 - shelf[1])),
        Side::Left => (-away * (shelf[0] + depth - 11.0), 0.0),
        Side::Right => (away * (width - 11.0 - shelf[0]), 0.0),
    };
    shelf[0] += dx;
    shelf[1] += dy;
    let mut at = 9.0
        + if choices.side == Side::Bottom {
            shelf[0]
        } else {
            shelf[1]
        };
    let icons = sizes.map(|size| {
        let icon = match choices.side {
            Side::Bottom => [at, FLOOR - size + dy, size],
            Side::Left => [shelf[0] + 9.5, at, size],
            Side::Right => [shelf[0] + depth - 9.5 - size, at, size],
        };
        at += size + gap;
        icon
    });
    Dock { shelf, icons }
}

/// Whether the dock is to be out: always, unless it hides; then when the pointer reaches its edge, and for as long as
/// the pointer is on it.
fn comes(choices: &Choices, width: f64, pointer: Option<(f64, f64)>, out: bool) -> bool {
    if !choices.autohide {
        return true;
    }
    let Some((x, y)) = pointer else {
        return false;
    };
    let at_edge = match choices.side {
        Side::Bottom => y >= FLOOR,
        Side::Left => x <= 20.0,
        Side::Right => x >= width - 20.0,
    };
    at_edge || (out && on(choices, width, (x, y)).is_some())
}

/// Where along the dock the pointer is, when it is on it (or just past it, where a lifted icon reaches).
fn on(choices: &Choices, width: f64, (x, y): (f64, f64)) -> Option<f64> {
    let [left, top, wide, high] = place(choices, width, None, 0.0, 1.0).shelf;
    let reach = measures(choices).0 * 2.0 / 3.0;
    let (along, start, length, inside) = match choices.side {
        Side::Bottom => (x, left, wide, y >= top - reach),
        Side::Left => (y, top, high, x <= left + wide + reach),
        Side::Right => (y, top, high, x >= left - reach),
    };
    (inside && along >= start - reach / 2.0 && along <= start + length + reach / 2.0)
        .then_some(along)
}

/// `value` a step of `dt` seconds nearer `target`, easing out, there once `over` seconds have passed.
fn approach(value: f64, target: f64, dt: f64, over: f64) -> f64 {
    if dt >= over {
        return target;
    }
    let next = value + (target - value) * (1.0 - (-4.0 * dt / over).exp());
    if (target - next).abs() < 0.005 {
        target
    } else {
        next
    }
}

struct State {
    choices: Choices,
    pointer: Option<(f64, f64)>,
    along: f64,
    swell: f64,
    shown: f64,
    /// The last frame's time while something moves.
    last: Option<i64>,
    /// The person's own wallpaper, when they chose one, and which it is.
    own: (String, Option<gtk::cairo::ImageSurface>),
}

struct Parts {
    state: RefCell<State>,
    area: gtk::DrawingArea,
    names: gtk::Fixed,
    name: gtk::Label,
    drive: motion::Drive,
    /// The picture's width, its hairline in it.
    width: Cell<f64>,
}

/// The picture, and the choices it shows.
#[derive(Clone)]
pub(super) struct Preview {
    pub frame: gtk::Overlay,
    parts: Rc<Parts>,
}

impl Preview {
    pub fn new(choices: Choices) -> Self {
        let area = gtk::DrawingArea::builder()
            // With the frame's hairline, as high as a scene.
            .content_height(live::SCENE - 2)
            .hexpand(true)
            .build();
        let name = gtk::Label::new(None);
        name.add_css_class("dock-name");
        name.set_visible(false);
        let names = gtk::Fixed::new();
        names.set_can_target(false);
        names.put(&name, 0.0, 0.0);
        let frame = gtk::Overlay::new();
        frame.add_css_class("picture");
        frame.add_css_class("desktop");
        frame.set_overflow(gtk::Overflow::Hidden);
        frame.set_child(Some(&area));
        frame.add_overlay(&names);
        // It says nothing the choices below don't.
        frame.set_accessible_role(gtk::AccessibleRole::Presentation);
        let parts = Rc::new(Parts {
            state: RefCell::new(State {
                choices,
                pointer: None,
                along: 0.0,
                swell: 0.0,
                shown: if choices.autohide { 0.0 } else { 1.0 },
                last: None,
                own: (String::new(), None),
            }),
            area: area.clone(),
            names,
            name,
            drive: motion::Drive::default(),
            width: Cell::new(620.0),
        });
        let weak = Rc::downgrade(&parts);
        area.set_draw_func(move |_, cr, width, height| {
            if let Some(parts) = weak.upgrade() {
                parts.width.set(f64::from(width) + 2.0);
                parts.draw(cr, f64::from(width), f64::from(height));
            }
        });
        theme::redraw_on_change(&area);
        let pointer = gtk::EventControllerMotion::new();
        let moved = {
            let weak = Rc::downgrade(&parts);
            move |at: Option<(f64, f64)>| {
                if let Some(parts) = weak.upgrade() {
                    parts.state.borrow_mut().pointer = at;
                    parts.update();
                }
            }
        };
        pointer.connect_enter({
            let moved = moved.clone();
            move |_, x, y| moved(Some((x + 1.0, y + 1.0)))
        });
        pointer.connect_motion({
            let moved = moved.clone();
            move |_, x, y| moved(Some((x + 1.0, y + 1.0)))
        });
        pointer.connect_leave(move |_| moved(None));
        frame.add_controller(pointer);
        let weak = Rc::downgrade(&parts);
        area.connect_unmap(move |_| {
            if let Some(parts) = weak.upgrade() {
                parts.drive.stop();
                parts.state.borrow_mut().pointer = None;
                parts.rest();
            }
        });
        Preview { frame, parts }
    }

    /// Takes a choice just made, and moves to it.
    pub fn change(&self, choose: impl FnOnce(&mut Choices)) {
        {
            let mut state = self.parts.state.borrow_mut();
            let side = state.choices.side;
            choose(&mut state.choices);
            // It slides in at its new edge.
            if state.choices.side != side {
                state.shown = 0.0;
                state.swell = 0.0;
            }
        }
        self.parts.update();
    }
}

impl Parts {
    /// Moves towards what the choices and the pointer ask for, or is there at once when nothing is to move.
    fn update(self: &Rc<Self>) {
        if !motion::enabled() || !self.area.is_mapped() {
            self.drive.stop();
            self.rest();
            return;
        }
        let weak = Rc::downgrade(self);
        self.drive.start(&self.area, move |now| {
            let Some(parts) = weak.upgrade() else {
                return false;
            };
            if !motion::enabled() {
                parts.rest();
                return false;
            }
            let more = parts.step(now);
            parts.label();
            parts.area.queue_draw();
            more
        });
    }

    /// Where it all ends up with no motion: out or hidden, and nothing swollen (Reduce motion turns that off).
    fn rest(&self) {
        {
            let mut state = self.state.borrow_mut();
            let out = comes(
                &state.choices,
                self.width.get(),
                state.pointer,
                state.shown > 0.5,
            );
            state.shown = if out { 1.0 } else { 0.0 };
            state.swell = 0.0;
            state.last = None;
        }
        self.label();
        self.area.queue_draw();
    }

    /// One frame; false once there.
    fn step(&self, now: i64) -> bool {
        let width = self.width.get();
        let mut state = self.state.borrow_mut();
        let dt = (now - state.last.replace(now).unwrap_or(now)) as f64 / 1e6;
        let out = comes(&state.choices, width, state.pointer, state.shown > 0.5);
        let under = state
            .pointer
            .filter(|_| out)
            .and_then(|pointer| on(&state.choices, width, pointer));
        let swell = if state.choices.magnify && under.is_some() {
            1.0
        } else {
            0.0
        };
        if let Some(under) = under {
            // It starts where the pointer comes in, and follows from there.
            state.along = if state.swell == 0.0 {
                under
            } else {
                approach(state.along, under, dt, CATCH_UP)
            };
        }
        let over = if swell > 0.0 { CATCH_UP } else { SETTLE };
        state.swell = approach(state.swell, swell, dt, over);
        let shown = if out { 1.0 } else { 0.0 };
        state.shown = approach(state.shown, shown, dt, SETTLE);
        let more = state.swell != swell
            || state.shown != shown
            || under.is_some_and(|under| state.along != under);
        if !more {
            state.last = None;
        }
        more
    }

    /// The name over the icon under the pointer.
    fn label(&self) {
        let width = self.width.get();
        let state = self.state.borrow();
        let under = state
            .pointer
            .filter(|_| state.shown > 0.5)
            .and_then(|pointer| on(&state.choices, width, pointer));
        let Some(under) = under else {
            self.name.set_visible(false);
            return;
        };
        let index = hovered(&state.choices, width, under)
            .round()
            .clamp(0.0, 5.0) as usize;
        let dock = place(
            &state.choices,
            width,
            Some(state.along),
            state.swell,
            state.shown,
        );
        let [x, y, size] = dock.icons[index];
        self.name.set_label(APPS[index].name);
        self.name.set_visible(true);
        let natural = |orientation| f64::from(self.name.measure(orientation, -1).1);
        let (wide, high) = (
            natural(gtk::Orientation::Horizontal),
            natural(gtk::Orientation::Vertical),
        );
        let (left, top) = match state.choices.side {
            Side::Bottom => (x + (size - wide) / 2.0, y - 10.0 - high),
            Side::Left => (x + size + 12.0, y + (size - high) / 2.0),
            Side::Right => (x - 12.0 - wide, y + (size - high) / 2.0),
        };
        // The overlay starts inside the hairline.
        self.names.move_(&self.name, left - 1.0, top - 1.0);
    }

    fn draw(&self, cr: &gtk::cairo::Context, width: f64, height: f64) {
        let look = theme::look();
        let mut state = self.state.borrow_mut();
        let chosen = &look.theme.wallpaper;
        if state.own.0 != *chosen {
            let file = wallpaper::is_picture(chosen).then(|| wallpaper::picture_path(chosen));
            state.own = (chosen.clone(), file.and_then(|file| desktop::load(&file)));
        }
        desktop::backdrop(cr, &look.theme, state.own.1.as_ref(), width, height);
        let dock = place(
            &state.choices,
            width + 2.0,
            Some(state.along),
            state.swell,
            state.shown,
        );
        let palette = &look.palette;
        cr.save().ok();
        cr.translate(-1.0, -1.0);
        desktop::shelf(cr, palette, dock.shelf);
        let [left, top, wide, high] = dock.shelf;
        for (index, (app, [x, y, size])) in APPS.iter().zip(dock.icons).enumerate() {
            desktop::app_icon(cr, app, x, y, size);
            if state.choices.dots && index < 3 {
                let (x, y) = match state.choices.side {
                    Side::Bottom => (x + size / 2.0, top + high - 5.0),
                    Side::Left => (left + 4.5, y + size / 2.0),
                    Side::Right => (left + wide - 4.5, y + size / 2.0),
                };
                live::disc(cr, x, y, 2.0, &palette.text);
            }
        }
        cr.restore().ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT_52: Choices = Choices {
        size: 52.0,
        magnify: true,
        dots: true,
        side: Side::Bottom,
        autohide: false,
    };
    /// The design's picture, hairline and all.
    const WIDTH: f64 = 620.0;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1.5
    }

    fn assert_rect(rect: [f64; 4], design: [f64; 4]) {
        assert!(
            rect.iter().zip(design).all(|(a, b)| close(*a, b)),
            "{rect:?} is not {design:?}"
        );
    }

    #[test]
    fn at_rest_the_dock_lies_where_the_design_has_it() {
        let dock = place(&AT_52, WIDTH, None, 0.0, 1.0);
        assert_rect(dock.shelf, [177.0, 156.0, 266.0, 55.0]);
        for (index, [x, y, size]) in dock.icons.into_iter().enumerate() {
            assert!(close(x, 186.5 + 42.0 * index as f64), "{index}: {x}");
            assert!(close(y, 164.0) && close(size, 36.0), "{index}: {y} {size}");
        }
    }

    #[test]
    fn the_size_slider_sizes_the_icons_on_a_bottom_edge_they_keep() {
        for (size, icon) in [(32.0, 22.0), (80.0, 55.0)] {
            let dock = place(&Choices { size, ..AT_52 }, WIDTH, None, 0.0, 1.0);
            let [_, y, grown] = dock.icons[0];
            assert!(close(grown, icon), "{size}: {grown}");
            assert!(close(y + grown, 200.0));
        }
    }

    #[test]
    fn on_a_side_it_stands_up_in_the_middle_of_that_edge() {
        let left = place(
            &Choices {
                side: Side::Left,
                ..AT_52
            },
            WIDTH,
            None,
            0.0,
            1.0,
        );
        assert_rect(left.shelf, [8.0, 21.0, 43.0, 193.0]);
        assert!(close(left.icons[0][0], 17.5) && close(left.icons[0][2], 24.0));
        assert!(close(left.icons[1][1] - left.icons[0][1], 30.0));
        let right = place(
            &Choices {
                side: Side::Right,
                ..AT_52
            },
            WIDTH,
            None,
            0.0,
            1.0,
        );
        assert_rect(right.shelf, [WIDTH - 51.0, 21.0, 43.0, 193.0]);
        // Even at its largest it fits under the bar.
        let large = Choices {
            side: Side::Left,
            size: 80.0,
            ..AT_52
        };
        let [_, y, _, height] = place(&large, WIDTH, None, 0.0, 1.0).shelf;
        assert!(y >= 15.0 && y + height <= 219.0, "{y} {height}");
    }

    #[test]
    fn the_icons_swell_under_the_pointer_by_up_to_two_thirds() {
        let rest = place(&AT_52, WIDTH, None, 0.0, 1.0);
        let [x, _, size] = rest.icons[2];
        let dock = place(&AT_52, WIDTH, Some(x + size / 2.0), 1.0, 1.0);
        let sizes: Vec<f64> = dock.icons.iter().map(|icon| icon[2]).collect();
        for (size, design) in sizes.iter().zip([38.0, 49.0, 60.0, 49.0, 38.0, 36.0]) {
            assert!(close(*size, design), "{sizes:?}");
        }
        assert!(dock.icons.iter().all(|[_, y, size]| close(y + size, 200.0)));
        assert_eq!(dock.shelf[3], rest.shelf[3], "only the icons grow");
        assert!(
            dock.shelf[2] > rest.shelf[2] + 50.0,
            "and the shelf holds them"
        );
        let off = Choices {
            magnify: false,
            ..AT_52
        };
        let still = place(&off, WIDTH, Some(x + size / 2.0), 1.0, 1.0);
        assert!(still.icons.iter().all(|icon| close(icon[2], 36.0)));
    }

    #[test]
    fn hidden_only_its_rim_is_left_at_the_edge() {
        let hidden = place(&AT_52, WIDTH, None, 0.0, 0.0);
        assert!(close(hidden.shelf[1], 208.0), "{:?}", hidden.shelf);
        let left = place(
            &Choices {
                side: Side::Left,
                ..AT_52
            },
            WIDTH,
            None,
            0.0,
            0.0,
        );
        assert!(
            close(left.shelf[0] + left.shelf[2], 11.0),
            "{:?}",
            left.shelf
        );
        let right = place(
            &Choices {
                side: Side::Right,
                ..AT_52
            },
            WIDTH,
            None,
            0.0,
            0.0,
        );
        assert!(close(right.shelf[0], WIDTH - 11.0), "{:?}", right.shelf);
    }

    #[test]
    fn a_hidden_dock_comes_when_the_pointer_reaches_its_edge_and_stays_while_on_it() {
        let hiding = Choices {
            autohide: true,
            ..AT_52
        };
        assert!(comes(&AT_52, WIDTH, None, false), "it never leaves unasked");
        assert!(!comes(&hiding, WIDTH, None, false));
        assert!(!comes(&hiding, WIDTH, Some((300.0, 100.0)), false));
        assert!(comes(&hiding, WIDTH, Some((300.0, 212.0)), false));
        assert!(comes(&hiding, WIDTH, Some((300.0, 170.0)), true), "on it");
        assert!(
            !comes(&hiding, WIDTH, Some((300.0, 170.0)), false),
            "where it was"
        );
        let left = Choices {
            side: Side::Left,
            ..hiding
        };
        assert!(comes(&left, WIDTH, Some((5.0, 100.0)), false));
        assert!(!comes(&left, WIDTH, Some((300.0, 212.0)), false));
    }

    #[test]
    fn a_move_eases_out_and_arrives() {
        let halfway = approach(0.0, 1.0, 0.03, 0.12);
        assert!(halfway > 0.5 && halfway < 0.8, "{halfway}");
        assert_eq!(approach(0.0, 1.0, 0.2, 0.12), 1.0);
        assert_eq!(approach(1.0, 0.0, 0.4, 0.2), 0.0);
    }
}
