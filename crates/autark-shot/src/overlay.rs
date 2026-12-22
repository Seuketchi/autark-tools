//! Choosing what to capture, over a frozen copy of the screen: one layer-shell surface per output showing its
//! capture, dimmed outside the choice. Drag for an area; Space switches to picking a window; Escape leaves.
//! With the options bar (Shift+Super+5) the choice stays until Capture, and the bar switches modes.
//! `pick` is the other use: the same surfaces over the same frozen screens, but with no area to choose. A [`Point`]
//! is told where the pointer is and draws over it (a magnifier), and a click or Enter ends it.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::area::{self, Grab, Rect};
use crate::capture::Shot;
use crate::options::{Options, SaveTo};
use crate::windows::Window;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Screen,
    Window,
    Area,
}

/// What was chosen. Rectangles are logical pixels relative to the output.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Screen(usize),
    Area(usize, i32, i32, i32, i32),
    /// The options bar's colour button: go on to the colour picker, over the same frozen screens.
    Pick,
    Cancel,
}

/// What `pick` hands the surfaces to ask of: where the pointer is, which keys it takes, and what it draws.
pub trait Point {
    /// The pointer moved to (x, y) on output `index`, whose surface is `width` by `height` logical pixels.
    fn moved(&self, index: usize, x: f64, y: f64, width: f64, height: f64);
    /// A key other than Escape, Enter and Space (which end the pick). True if it was used: the surfaces redraw.
    fn key(&self, key: gdk::Key) -> bool;
    /// Draws on output `index`'s surface, over its capture, which is not dimmed.
    fn draw(&self, cr: &gtk::cairo::Context, index: usize, shot: &Shot, width: f64, height: f64);
}

struct State {
    /// Set when this is a `pick`: it replaces the area and window choosing.
    point: Option<Rc<dyn Point>>,
    mode: Mode,
    /// Output index and two corners, while dragging or once dragged.
    area: Option<(usize, f64, f64, f64, f64)>,
    dragging: bool,
    /// What a press took hold of on the area, with the area as it was then: it is resized or moved from that.
    grab: Option<(Grab, Rect)>,
    pointer: Option<(usize, f64, f64)>,
    windows: Vec<Window>,
    options: Options,
    bar: bool,
    done: Option<Box<dyn FnOnce(Choice, Options)>>,
    surfaces: Vec<(gtk::ApplicationWindow, gtk::DrawingArea)>,
}

/// Surfaces over every output for picking a point instead of a rectangle. A click or Enter or Space ends it with
/// `Choice::Screen(output the pointer was on)`, Escape or any other button with `Choice::Cancel`; what is under the
/// pointer is for `point` to remember as it is told (see [`Point`]).
pub fn pick(
    app: &gtk::Application,
    shots: Rc<Vec<Shot>>,
    point: Rc<dyn Point>,
    done: impl FnOnce(Choice) + 'static,
) {
    open(
        app,
        shots,
        Vec::new(),
        Options::default(),
        false,
        Some(point),
        move |choice, _| done(choice),
    );
}

pub fn choose(
    app: &gtk::Application,
    shots: Rc<Vec<Shot>>,
    windows: Vec<Window>,
    options: Options,
    bar: bool,
    done: impl FnOnce(Choice, Options) + 'static,
) {
    open(app, shots, windows, options, bar, None, done);
}

fn open(
    app: &gtk::Application,
    shots: Rc<Vec<Shot>>,
    windows: Vec<Window>,
    options: Options,
    bar: bool,
    point: Option<Rc<dyn Point>>,
    done: impl FnOnce(Choice, Options) + 'static,
) {
    let area = options.area.as_ref().and_then(|(name, x, y, w, h)| {
        let index = shots.iter().position(|shot| shot.name == *name)?;
        Some((
            index,
            f64::from(*x),
            f64::from(*y),
            f64::from(x + w),
            f64::from(y + h),
        ))
    });
    let state = Rc::new(RefCell::new(State {
        point,
        mode: Mode::Area,
        area: if bar { area } else { None },
        dragging: false,
        grab: None,
        pointer: None,
        windows,
        options,
        bar,
        done: Some(Box::new(done)),
        surfaces: Vec::new(),
    }));
    let monitors = gdk::Display::default()
        .map(|display| display.monitors())
        .into_iter()
        .flat_map(|list| list.iter::<gdk::Monitor>().flatten().collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let bar_output = state.borrow().area.map_or(0, |(index, ..)| index);
    for (index, shot) in shots.iter().enumerate() {
        let window = gtk::ApplicationWindow::new(app);
        window.add_css_class("shot-overlay");
        autark_common::app::adopt(&window);
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some("autark-shot"));
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_exclusive_zone(-1);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        if let Some(monitor) = monitors.iter().find(|monitor| {
            monitor
                .connector()
                .is_some_and(|name| name == shot.name.as_str())
        }) {
            window.set_monitor(Some(monitor));
        }
        let picture = gtk::Picture::for_paintable(&crate::texture(&shot.image));
        picture.set_content_fit(gtk::ContentFit::Fill);
        picture.set_can_shrink(true);
        let area = gtk::DrawingArea::new();
        area.set_cursor_from_name(Some("crosshair"));
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&picture));
        overlay.add_overlay(&area);
        if bar && index == bar_output {
            overlay.add_overlay(&options_bar(&state, &shots));
        }
        window.set_child(Some(&overlay));

        // The one strong hold on the state; `finish` lets go of it.
        let (draw_state, draw_shots) = (state.clone(), shots.clone());
        area.set_draw_func(move |_, cr, width, height| {
            draw(
                cr,
                &draw_state.borrow(),
                index,
                &draw_shots[index],
                f64::from(width),
                f64::from(height),
            )
        });
        input(&state, &shots, index, &window, &area);
        state.borrow_mut().surfaces.push((window.clone(), area));
        window.present();
    }
}

fn redraw(state: &State) {
    for (_, area) in &state.surfaces {
        area.queue_draw();
    }
}

fn finish(state: &Rc<RefCell<State>>, choice: Choice) {
    let (done, surfaces, options) = {
        let mut state = state.borrow_mut();
        (
            state.done.take(),
            std::mem::take(&mut state.surfaces),
            state.options.clone(),
        )
    };
    for (window, area) in surfaces {
        area.set_draw_func(|_, _, _, _| {});
        window.close();
    }
    if let Some(done) = done {
        done(choice, options);
    }
}

/// The current choice, ready to capture.
fn current(state: &State, shots: &[Shot]) -> Option<Choice> {
    if state.point.is_some() {
        return None;
    }
    match state.mode {
        Mode::Screen => Some(Choice::Screen(state.pointer.map_or(0, |(index, ..)| index))),
        Mode::Window | Mode::Area => {
            let (index, x0, y0, x1, y1) = state.area?;
            let (x, y) = (x0.min(x1).round() as i32, y0.min(y1).round() as i32);
            let (w, h) = (
                (x1 - x0).abs().round() as i32,
                (y1 - y0).abs().round() as i32,
            );
            let shot = shots.get(index)?;
            (w > 1 && h > 1).then(|| {
                Choice::Area(
                    index,
                    x.max(0),
                    y.max(0),
                    w.min(shot.width - x.max(0)),
                    h.min(shot.height - y.max(0)),
                )
            })
        }
    }
}

/// The window under a point on an output, as an area on that output.
fn window_at(
    state: &State,
    shot: &Shot,
    index: usize,
    x: f64,
    y: f64,
) -> Option<(usize, f64, f64, f64, f64)> {
    let (gx, gy) = (x + f64::from(shot.x), y + f64::from(shot.y));
    let window = state.windows.iter().find(|w| {
        gx >= f64::from(w.x)
            && gx < f64::from(w.x + w.width)
            && gy >= f64::from(w.y)
            && gy < f64::from(w.y + w.height)
    })?;
    let (x0, y0) = (
        f64::from(window.x - shot.x).max(0.0),
        f64::from(window.y - shot.y).max(0.0),
    );
    let (x1, y1) = (
        f64::from(window.x + window.width - shot.x).min(f64::from(shot.width)),
        f64::from(window.y + window.height - shot.y).min(f64::from(shot.height)),
    );
    Some((index, x0, y0, x1, y1))
}

/// Tells a pick's point where the pointer is on output `index`'s surface.
fn tell_point(state: &State, index: usize, area: &gtk::DrawingArea, x: f64, y: f64) {
    if let Some(point) = &state.point {
        point.moved(
            index,
            x,
            y,
            f64::from(area.width()),
            f64::from(area.height()),
        );
    }
}

fn input(
    state: &Rc<RefCell<State>>,
    shots: &Rc<Vec<Shot>>,
    index: usize,
    window: &gtk::ApplicationWindow,
    area: &gtk::DrawingArea,
) {
    let motion = gtk::EventControllerMotion::new();
    let (weak, shots_for_motion) = (Rc::downgrade(state), shots.clone());
    let motion_area = area.downgrade();
    motion.connect_motion(move |_, x, y| {
        let Some(state) = weak.upgrade() else { return };
        let mut st = state.borrow_mut();
        st.pointer = Some((index, x, y));
        if let Some(area) = motion_area.upgrade() {
            tell_point(&st, index, &area, x, y);
        }
        if st.mode == Mode::Window {
            st.area = window_at(&st, &shots_for_motion[index], index, x, y);
        }
        // Over the area's handles and inside it, the cursor says what a press would do.
        if st.mode == Mode::Area
            && st.bar
            && !st.dragging
            && st.grab.is_none()
            && let Some(area) = motion_area.upgrade()
        {
            area.set_cursor_from_name(Some(
                grab_at(&st, index, x, y).map_or("crosshair", Grab::cursor),
            ));
        }
        redraw(&st);
    });
    // A pick that starts from a key binding has the pointer where it was, still: no motion comes, but the pointer
    // enters the surface, and that is told to the point like a motion.
    if state.borrow().point.is_some() {
        let weak = Rc::downgrade(state);
        let enter_area = area.downgrade();
        motion.connect_enter(move |_, x, y| {
            let (Some(state), Some(area)) = (weak.upgrade(), enter_area.upgrade()) else {
                return;
            };
            let mut st = state.borrow_mut();
            st.pointer = Some((index, x, y));
            tell_point(&st, index, &area, x, y);
            redraw(&st);
        });
    }
    area.add_controller(motion);

    let drag = gtk::GestureDrag::new();
    let weak = Rc::downgrade(state);
    drag.connect_drag_begin(move |_, x, y| {
        let Some(state) = weak.upgrade() else { return };
        let mut st = state.borrow_mut();
        if st.mode == Mode::Area {
            // On the bar, a press on the area's handle, side or inside takes hold of it; anywhere else starts a new one.
            if let Some(grab) = grab_at(&st, index, x, y)
                && let Some((_, x0, y0, x1, y1)) = st.area
            {
                st.grab = Some((grab, Rect::from_corners(x0, y0, x1, y1)));
            } else {
                st.area = Some((index, x, y, x, y));
                st.dragging = true;
            }
        }
        redraw(&st);
    });
    let (weak, shots_for_update) = (Rc::downgrade(state), shots.clone());
    drag.connect_drag_update(move |gesture, dx, dy| {
        let Some(state) = weak.upgrade() else { return };
        let mut st = state.borrow_mut();
        if let Some((grab, from)) = st.grab {
            let shot = &shots_for_update[index];
            let moved = area::drag(
                from,
                grab,
                dx,
                dy,
                (f64::from(shot.width), f64::from(shot.height)),
            );
            st.area = Some((index, moved.left, moved.top, moved.right, moved.bottom));
        } else if st.dragging
            && let (Some((i, x0, y0, _, _)), Some((sx, sy))) = (st.area, gesture.start_point())
        {
            st.area = Some((i, x0, y0, sx + dx, sy + dy));
            st.pointer = Some((index, sx + dx, sy + dy));
        }
        redraw(&st);
    });
    let (weak, shots_for_end) = (Rc::downgrade(state), shots.clone());
    drag.connect_drag_end(move |_, _, _| {
        let Some(state) = weak.upgrade() else { return };
        let choice = {
            let mut st = state.borrow_mut();
            st.dragging = false;
            st.grab = None;
            // The corners in order, so a handle is where it looks like it is whichever way the area was drawn.
            if let Some((i, x0, y0, x1, y1)) = st.area {
                let rect = Rect::from_corners(x0, y0, x1, y1);
                st.area = Some((i, rect.left, rect.top, rect.right, rect.bottom));
            }
            redraw(&st);
            // Without the bar a release captures, as on a Mac; a click without a drag is nothing.
            if st.bar {
                None
            } else {
                current(&st, &shots_for_end)
            }
        };
        if let Some(choice) = choice {
            finish(&state, choice);
        }
    });
    area.add_controller(drag);

    // A pick ends on a click: the primary button takes the pixel, any other leaves.
    if state.borrow().point.is_some() {
        let click = gtk::GestureClick::new();
        click.set_button(0);
        let weak = Rc::downgrade(state);
        let click_area = area.downgrade();
        click.connect_released(move |gesture, _, x, y| {
            let (Some(state), Some(area)) = (weak.upgrade(), click_area.upgrade()) else {
                return;
            };
            let choice = if gesture.current_button() == gdk::BUTTON_PRIMARY {
                // The click's own place is what is taken, whatever motion was or was not seen before it.
                let mut st = state.borrow_mut();
                st.pointer = Some((index, x, y));
                tell_point(&st, index, &area, x, y);
                Choice::Screen(index)
            } else {
                Choice::Cancel
            };
            finish(&state, choice);
        });
        area.add_controller(click);
    }

    let keys = gtk::EventControllerKey::new();
    let (weak, shots_for_keys) = (Rc::downgrade(state), shots.clone());
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(state) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let point = state.borrow().point.clone();
        if let Some(point) = point {
            match key {
                gdk::Key::Escape => finish(&state, Choice::Cancel),
                gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space => {
                    let output = state.borrow().pointer.map_or(index, |(output, ..)| output);
                    finish(&state, Choice::Screen(output))
                }
                _ if point.key(key) => redraw(&state.borrow()),
                _ => return glib::Propagation::Proceed,
            }
            return glib::Propagation::Stop;
        }
        match key {
            gdk::Key::Escape => finish(&state, Choice::Cancel),
            gdk::Key::space => {
                let mut st = state.borrow_mut();
                if !st.windows.is_empty() {
                    st.mode = if st.mode == Mode::Window {
                        Mode::Area
                    } else {
                        Mode::Window
                    };
                    st.area = None;
                    if let (Mode::Window, Some((i, x, y))) = (st.mode, st.pointer) {
                        st.area = window_at(&st, &shots_for_keys[i], i, x, y);
                    }
                    let cursor = if st.mode == Mode::Window {
                        "pointer"
                    } else {
                        "crosshair"
                    };
                    for (_, area) in &st.surfaces {
                        area.set_cursor_from_name(Some(cursor));
                    }
                    redraw(&st);
                }
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                let choice = current(&state.borrow(), &shots_for_keys);
                if let Some(choice) = choice {
                    finish(&state, choice);
                }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    window.add_controller(keys);

    // Arrow keys move the area a pixel (ten with Shift), and with Ctrl grow or shrink it from its bottom right. They are
    // taken before a focused button of the bar can use them to move the focus.
    let arrows = gtk::EventControllerKey::new();
    arrows.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (weak, shots_for_arrows) = (Rc::downgrade(state), shots.clone());
    arrows.connect_key_pressed(move |_, key, _, modifiers| {
        let Some(state) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let mut st = state.borrow_mut();
        let Some((i, x0, y0, x1, y1)) = st.area else {
            return glib::Propagation::Proceed;
        };
        if st.point.is_some() || st.mode != Mode::Area || st.dragging || st.grab.is_some() {
            return glib::Propagation::Proceed;
        }
        let step = if modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
            10.0
        } else {
            1.0
        };
        let (dx, dy) = match key {
            gdk::Key::Left => (-step, 0.0),
            gdk::Key::Right => (step, 0.0),
            gdk::Key::Up => (0.0, -step),
            gdk::Key::Down => (0.0, step),
            _ => return glib::Propagation::Proceed,
        };
        let shot = &shots_for_arrows[i];
        let bounds = (f64::from(shot.width), f64::from(shot.height));
        let rect = Rect::from_corners(x0, y0, x1, y1);
        let moved = if modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
            area::resize_by(rect, dx, dy, bounds)
        } else {
            area::translate(rect, dx, dy, bounds)
        };
        st.area = Some((i, moved.left, moved.top, moved.right, moved.bottom));
        redraw(&st);
        glib::Propagation::Stop
    });
    window.add_controller(arrows);
}

/// What a press at (x, y) on output `index` takes hold of in the area: only on the options bar, where the area stays
/// to be adjusted, and only on the output it is on.
fn grab_at(state: &State, index: usize, x: f64, y: f64) -> Option<Grab> {
    if !state.bar || state.mode != Mode::Area {
        return None;
    }
    let (i, x0, y0, x1, y1) = state.area?;
    (i == index)
        .then(|| area::hit(Rect::from_corners(x0, y0, x1, y1), x, y, area::REACH))
        .flatten()
}

fn draw(
    cr: &gtk::cairo::Context,
    state: &State,
    index: usize,
    shot: &Shot,
    width: f64,
    height: f64,
) {
    if let Some(point) = &state.point {
        return point.draw(cr, index, shot, width, height);
    }
    let (sx, sy) = (
        width / f64::from(shot.width.max(1)),
        height / f64::from(shot.height.max(1)),
    );
    let chosen = match (state.mode, state.area) {
        (Mode::Screen, _) => state
            .pointer
            .is_none_or(|(i, ..)| i == index)
            .then_some((0.0, 0.0, width, height)),
        (_, Some((i, x0, y0, x1, y1))) if i == index => Some((
            x0.min(x1) * sx,
            y0.min(y1) * sy,
            (x1 - x0).abs() * sx,
            (y1 - y0).abs() * sy,
        )),
        _ => None,
    };
    // Dim everything but the choice.
    cr.set_source_rgba(36.0 / 255.0, 34.0 / 255.0, 30.0 / 255.0, 0.38);
    cr.rectangle(0.0, 0.0, width, height);
    if let Some((x, y, w, h)) = chosen {
        cr.rectangle(x, y + h, w, -h);
    }
    cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
    let _ = cr.fill();
    if let Some((x, y, w, h)) = chosen
        && state.mode != Mode::Screen
    {
        if state.mode == Mode::Window {
            autark_common::theme::set_source(
                cr,
                &autark_common::theme::look().palette.accent,
                0.16,
            );
            cr.rectangle(x, y, w, h);
            let _ = cr.fill();
        }
        cr.set_line_width(1.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
        cr.rectangle(
            x.round() + 0.5,
            y.round() + 0.5,
            w.round() - 1.0,
            h.round() - 1.0,
        );
        let _ = cr.stroke();
        if state.mode == Mode::Area && !state.dragging {
            for (hx, hy) in [
                (0.0, 0.0),
                (0.5, 0.0),
                (1.0, 0.0),
                (0.0, 0.5),
                (1.0, 0.5),
                (0.0, 1.0),
                (0.5, 1.0),
                (1.0, 1.0),
            ] {
                cr.arc(x + w * hx, y + h * hy, 4.0, 0.0, std::f64::consts::TAU);
                cr.set_source_rgb(1.0, 1.0, 1.0);
                let _ = cr.fill_preserve();
                cr.set_source_rgba(36.0 / 255.0, 34.0 / 255.0, 30.0 / 255.0, 0.35);
                let _ = cr.stroke();
            }
        }
        let scale = shot.scale();
        label(
            cr,
            x,
            (y - 26.0).max(4.0),
            &format!(
                "{} × {}",
                (w / sx * scale).round(),
                (h / sy * scale).round()
            ),
        );
    } else if let (Mode::Area, Some((i, px, py))) = (state.mode, state.pointer)
        && i == index
    {
        label(
            cr,
            px + 14.0,
            py + 14.0,
            &format!("{}, {}", px.round(), py.round()),
        );
    }
}

/// A small dark label with monospaced text, its top-left at (x, y).
fn label(cr: &gtk::cairo::Context, x: f64, y: f64, text: &str) {
    cr.select_font_face(
        "Geist Mono",
        gtk::cairo::FontSlant::Normal,
        gtk::cairo::FontWeight::Normal,
    );
    cr.set_font_size(11.0);
    let Ok(extents) = cr.text_extents(text) else {
        return;
    };
    let (w, h) = (extents.x_advance() + 12.0, 20.0);
    cr.new_sub_path();
    let r = 6.0;
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        1.5 * std::f64::consts::PI,
    );
    cr.close_path();
    cr.set_source_rgba(36.0 / 255.0, 34.0 / 255.0, 30.0 / 255.0, 0.78);
    let _ = cr.fill();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.move_to(x + 6.0, y + 14.0);
    let _ = cr.show_text(text);
}

/// The Shift+Super+5 bar: close, the three modes, copy text, pick a colour, Record, Options and Capture.
fn options_bar(state: &Rc<RefCell<State>>, shots: &Rc<Vec<Shot>>) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    bar.add_css_class("shot-bar");
    bar.set_halign(gtk::Align::Center);
    bar.set_valign(gtk::Align::End);
    bar.set_margin_bottom(96);

    let close = gtk::Button::new();
    close.set_child(Some(&glyph(Glyph::Close, false)));
    close.set_tooltip_text(Some("Close (Esc)"));
    let weak = Rc::downgrade(state);
    close.connect_clicked(move |_| {
        if let Some(state) = weak.upgrade() {
            finish(&state, Choice::Cancel);
        }
    });
    bar.append(&close);
    bar.append(&separator());

    let mut buttons: Vec<(Mode, gtk::ToggleButton)> = Vec::new();
    let has_windows = !state.borrow().windows.is_empty();
    for (mode, tip) in [
        (Mode::Screen, "Capture the entire screen"),
        (Mode::Window, "Capture a window"),
        (Mode::Area, "Capture an area"),
    ] {
        let button = gtk::ToggleButton::new();
        button.add_css_class("mode");
        button.set_tooltip_text(Some(tip));
        button.set_active(mode == Mode::Area);
        button.set_sensitive(mode != Mode::Window || has_windows);
        button.set_child(Some(&glyph(Glyph::Mode(mode), mode == Mode::Area)));
        if let Some((_, first)) = buttons.first() {
            button.set_group(Some(first));
        }
        let weak = Rc::downgrade(state);
        button.connect_toggled(move |button| {
            if let Some(child) = button.child()
                && let Ok(area) = child.downcast::<gtk::DrawingArea>()
            {
                set_glyph(&area, Glyph::Mode(mode), button.is_active());
            }
            let Some(state) = weak.upgrade() else { return };
            if button.is_active() {
                let mut st = state.borrow_mut();
                st.mode = mode;
                if mode != Mode::Area {
                    st.area = None;
                }
                redraw(&st);
            }
        });
        buttons.push((mode, button.clone()));
        bar.append(&button);
    }
    bar.append(&separator());

    // Copy text: Capture reads the QR code or text in what is chosen instead of saving it. QR needs nothing; text needs
    // Tesseract, which the tip says when it is not there.
    let text = gtk::ToggleButton::new();
    text.add_css_class("mode");
    text.set_child(Some(&glyph(Glyph::Text, false)));
    text.set_tooltip_text(Some(crate::text::text_tip(crate::text::ocr_available())));
    let weak = Rc::downgrade(state);
    text.connect_toggled(move |button| {
        if let Some(child) = button.child()
            && let Ok(area) = child.downcast::<gtk::DrawingArea>()
        {
            set_glyph(&area, Glyph::Text, button.is_active());
        }
        if let Some(state) = weak.upgrade() {
            state.borrow_mut().options.read_text = button.is_active();
        }
    });
    bar.append(&text);

    // Pick a colour: closes the bar and shows the magnifier over the same frozen screens.
    let pick = gtk::Button::new();
    pick.add_css_class("mode");
    pick.set_child(Some(&glyph(Glyph::Pick, false)));
    pick.set_tooltip_text(Some("Pick a colour from the screen"));
    let weak = Rc::downgrade(state);
    pick.connect_clicked(move |_| {
        if let Some(state) = weak.upgrade() {
            finish(&state, Choice::Pick);
        }
    });
    bar.append(&pick);
    bar.append(&separator());

    // Record: the chosen screen, window or area, as Capture takes it. With a recording going, it stops that one.
    let record = gtk::Button::new();
    record.set_child(Some(&glyph(Glyph::Record, false)));
    let recording = crate::record::running();
    record.set_tooltip_text(Some(if recording {
        "Stop the recording"
    } else {
        "Record the screen, a window or an area (sound is in Options)"
    }));
    let (weak, shots_for_record) = (Rc::downgrade(state), shots.clone());
    record.connect_clicked(move |_| {
        let Some(state) = weak.upgrade() else { return };
        if recording {
            if let Err(error) = crate::record::stop() {
                crate::fail("Couldn't stop the recording", &error.to_string());
            }
            return finish(&state, Choice::Cancel);
        }
        let choice = current(&state.borrow(), &shots_for_record);
        if let Some(choice) = choice {
            {
                let mut st = state.borrow_mut();
                st.options.record = true;
                st.options.read_text = false;
            }
            finish(&state, choice);
        }
    });
    bar.append(&record);
    bar.append(&separator());

    let menu = gtk::ToggleButton::new();
    menu.add_css_class("options");
    let label = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    label.append(&gtk::Label::new(Some("Options")));
    label.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
    menu.set_child(Some(&label));
    let popover = options_menu(state);
    popover.add_css_class("shot-popover");
    follow_frost(&popover);
    popover.set_parent(&menu);
    let parented = popover.clone();
    menu.connect_destroy(move |_| parented.unparent());
    popover.set_position(gtk::PositionType::Top);
    let shown = popover.clone();
    menu.connect_toggled(move |menu| {
        if menu.is_active() {
            shown.popup()
        } else {
            shown.popdown()
        }
    });
    let weak = menu.downgrade();
    popover.connect_closed(move |_| {
        if let Some(menu) = weak.upgrade() {
            menu.set_active(false);
        }
    });
    bar.append(&menu);

    let capture = gtk::Button::with_label("Capture");
    capture.add_css_class("capture");
    let (weak, shots) = (Rc::downgrade(state), shots.clone());
    capture.connect_clicked(move |_| {
        let Some(state) = weak.upgrade() else { return };
        let choice = current(&state.borrow(), &shots);
        if let Some(choice) = choice {
            finish(&state, choice);
        }
    });
    bar.append(&capture);
    bar
}

/// Keeps `frost` on the popover while the look is Frost: a popover isn't inside the window, so the window's class
/// doesn't reach it, and its rules for Frost hang on its own.
fn follow_frost(popover: &gtk::Popover) {
    let set = |popover: &gtk::Popover, look: &autark_common::theme::Look| {
        if look.theme.design == autark_common::theme::Design::Frost {
            popover.add_css_class("frost");
        } else {
            popover.remove_css_class("frost");
        }
    };
    set(popover, &autark_common::theme::look());
    let weak = popover.downgrade();
    autark_common::theme::on_change(move |look| {
        if let Some(popover) = weak.upgrade() {
            set(&popover, look);
        }
    });
}

fn separator() -> gtk::Separator {
    let separator = gtk::Separator::new(gtk::Orientation::Vertical);
    separator.add_css_class("bar-separator");
    separator
}

/// Save to, timer, and what to show: radio groups and checks, stored in the options as they change.
fn options_menu(state: &Rc<RefCell<State>>) -> gtk::Popover {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    column.add_css_class("shot-menu");
    let options = state.borrow().options.clone();
    let heading = |text: &str| {
        let label = gtk::Label::new(Some(text));
        label.add_css_class("heading");
        label.set_xalign(0.0);
        label
    };
    column.append(&heading("SAVE TO"));
    let mut first: Option<gtk::CheckButton> = None;
    for (label, value) in [
        ("Screenshots folder", SaveTo::Folder),
        ("Clipboard", SaveTo::Clipboard),
        ("Both", SaveTo::Both),
    ] {
        let check = gtk::CheckButton::with_label(label);
        check.set_group(first.as_ref());
        check.set_active(options.save_to == value);
        let weak = Rc::downgrade(state);
        check.connect_toggled(move |check| {
            if check.is_active()
                && let Some(state) = weak.upgrade()
            {
                state.borrow_mut().options.save_to = value;
            }
        });
        first.get_or_insert(check.clone());
        column.append(&check);
    }
    column.append(&heading("TIMER"));
    let mut first: Option<gtk::CheckButton> = None;
    for (label, seconds) in [("None", 0), ("5 seconds", 5), ("10 seconds", 10)] {
        let check = gtk::CheckButton::with_label(label);
        check.set_group(first.as_ref());
        check.set_active(options.timer == seconds);
        let weak = Rc::downgrade(state);
        check.connect_toggled(move |check| {
            if check.is_active()
                && let Some(state) = weak.upgrade()
            {
                state.borrow_mut().options.timer = seconds;
            }
        });
        first.get_or_insert(check.clone());
        column.append(&check);
    }
    column.append(&heading("SHOW"));
    for (label, on, set) in [
        (
            "Pointer",
            options.pointer,
            (|options: &mut Options, on| options.pointer = on) as fn(&mut Options, bool),
        ),
        (
            "Thumbnail afterwards",
            options.thumbnail,
            |options: &mut Options, on| options.thumbnail = on,
        ),
    ] {
        let check = gtk::CheckButton::with_label(label);
        check.set_active(on);
        let weak = Rc::downgrade(state);
        check.connect_toggled(move |check| {
            if let Some(state) = weak.upgrade() {
                set(&mut state.borrow_mut().options, check.is_active());
            }
        });
        column.append(&check);
    }
    column.append(&heading("RECORD"));
    let sound = gtk::CheckButton::with_label("Sound");
    sound.set_active(options.record_audio);
    let weak = Rc::downgrade(state);
    sound.connect_toggled(move |check| {
        if let Some(state) = weak.upgrade() {
            state.borrow_mut().options.record_audio = check.is_active();
        }
    });
    sound.set_tooltip_text(Some("Record what is playing along with the screen"));
    column.append(&sound);
    let popover = gtk::Popover::new();
    popover.set_child(Some(&column));
    popover
}

#[derive(Clone, Copy)]
enum Glyph {
    Close,
    Mode(Mode),
    Text,
    Pick,
    Record,
}

fn glyph(kind: Glyph, on: bool) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(22)
        .content_height(18)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    set_glyph(&area, kind, on);
    area
}

/// The design's bar glyphs: a screen outline with a filled screen, window or dashed area inside.
fn set_glyph(area: &gtk::DrawingArea, kind: Glyph, on: bool) {
    area.set_draw_func(move |_, cr, _, _| {
        let palette = &autark_common::theme::look().palette;
        let colour = if on {
            palette.accent_text.clone()
        } else {
            palette.text.clone()
        };
        autark_common::theme::set_source(cr, &colour, 1.0);
        cr.set_line_width(1.5);
        match kind {
            Glyph::Close => {
                autark_common::theme::set_source(cr, &palette.text2, 1.0);
                cr.move_to(6.0, 4.0);
                cr.line_to(16.0, 14.0);
                cr.move_to(16.0, 4.0);
                cr.line_to(6.0, 14.0);
                let _ = cr.stroke();
            }
            Glyph::Mode(mode) => {
                if mode == Mode::Area {
                    cr.set_dash(&[2.5, 2.0], 0.0);
                }
                cr.rectangle(1.0, 1.0, 20.0, 16.0);
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
                let (x, y, w, h) = match mode {
                    Mode::Screen => (3.0, 3.0, 16.0, 12.0),
                    Mode::Window => (5.0, 4.0, 12.0, 10.0),
                    Mode::Area => (6.0, 5.0, 10.0, 8.0),
                };
                autark_common::theme::set_source(cr, &colour, if on { 0.35 } else { 0.18 });
                cr.rectangle(x, y, w, h);
                let _ = cr.fill();
            }
            Glyph::Text => {
                // A "T" in a frame whose corners are open, like a text-recognition viewfinder.
                for (x, y, dx, dy) in [
                    (1.0, 1.0, 1.0, 1.0),
                    (21.0, 1.0, -1.0, 1.0),
                    (1.0, 17.0, 1.0, -1.0),
                    (21.0, 17.0, -1.0, -1.0),
                ] {
                    cr.move_to(x, y + 4.0 * dy);
                    cr.line_to(x, y);
                    cr.line_to(x + 4.0 * dx, y);
                }
                let _ = cr.stroke();
                cr.move_to(7.0, 5.0);
                cr.line_to(15.0, 5.0);
                cr.move_to(11.0, 5.0);
                cr.line_to(11.0, 13.0);
                let _ = cr.stroke();
            }
            Glyph::Pick => {
                // A dropper: a slanted tube with a bulb at the top and a tip at the bottom left.
                cr.move_to(4.0, 15.0);
                cr.line_to(13.0, 6.0);
                let _ = cr.stroke();
                cr.arc(15.5, 4.0, 2.4, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
                cr.move_to(3.0, 16.5);
                cr.line_to(4.5, 14.0);
                let _ = cr.stroke();
            }
            Glyph::Record => {
                cr.rectangle(1.0, 1.0, 20.0, 16.0);
                let _ = cr.stroke();
                cr.arc(11.0, 9.0, 3.4, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            }
        }
    });
    area.queue_draw();
}
