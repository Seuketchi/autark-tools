//! The fan, turning as fast as it does; how hot the processor is; and the last ten minutes of it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::{motion, theme};
use gtk::cairo;
use gtk::prelude::*;

use crate::ui::live;

const HEIGHT: i32 = 210;
/// How far back the line goes.
pub(super) const KEPT: Duration = Duration::from_secs(10 * 60);
/// The degrees at the graph's floor and ceiling.
const FLOOR: f64 = 30.0;
const CEILING: f64 = 100.0;
/// Seconds for one turn of the fan, when calm and at full speed, and the speeds those stand for.
const TURN: (f64, f64) = (1.6, 0.5);
const RPM: (f64, f64) = (2000.0, 5500.0);
/// How long the colour takes to turn hot, and to fade back, in seconds.
const WARM: f64 = 0.4;
const COOL: f64 = 0.8;

#[derive(Default)]
struct Drawn {
    /// When each reading was taken, and it in degrees.
    history: VecDeque<(Instant, f64)>,
    /// Where the line Cooler Boost comes on is drawn, when it is on to come.
    line: Option<f64>,
    hot: bool,
    /// From calm (0) to hot (1), on its way to `hot`.
    warmth: f64,
    /// The fan's angle, and the seconds it takes to turn once; none when it stands.
    angle: f64,
    turn: Option<f64>,
}

pub(super) struct Picture {
    pub frame: gtk::Overlay,
    fan: gtk::DrawingArea,
    graph: gtk::DrawingArea,
    temp: gtk::Label,
    words: gtk::Label,
    rpm: gtk::Label,
    fan_name: gtk::Label,
    line: gtk::Label,
    drawn: Rc<RefCell<Drawn>>,
}

impl Picture {
    pub fn new() -> Self {
        let frame = live::picture(HEIGHT);
        let drawn: Rc<RefCell<Drawn>> = Rc::default();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        row.add_css_class("fans-picture");

        let left = gtk::Box::new(gtk::Orientation::Vertical, 8);
        left.set_valign(gtk::Align::Center);
        let fan = gtk::DrawingArea::builder()
            .content_width(108)
            .content_height(108)
            .halign(gtk::Align::Center)
            .build();
        fan.set_draw_func({
            let drawn = drawn.clone();
            move |_, cr, width, height| draw_fan(cr, width.into(), height.into(), &drawn.borrow())
        });
        let speed = gtk::Box::new(gtk::Orientation::Vertical, 0);
        speed.add_css_class("fans-bubble");
        speed.set_halign(gtk::Align::Center);
        let rpm = label("fans-rpm", "fans:rpm");
        let fan_name = label("fans-small", "fans:fan");
        speed.append(&rpm);
        speed.append(&fan_name);
        left.append(&fan);
        left.append(&speed);
        row.append(&left);

        let middle = gtk::Box::new(gtk::Orientation::Vertical, 2);
        middle.add_css_class("fans-bubble");
        middle.set_valign(gtk::Align::Center);
        let what = label("fans-small", "fans:what");
        what.set_label("Processor");
        let temp = label("fans-temp", "fans:temp");
        temp.set_width_chars(5);
        let words = label("fans-small", "fans:words");
        for label in [&what, &temp, &words] {
            label.set_xalign(0.0);
            middle.append(label);
        }
        row.append(&middle);

        let right = gtk::Box::new(gtk::Orientation::Vertical, 2);
        right.add_css_class("fans-bubble");
        right.set_hexpand(true);
        right.set_valign(gtk::Align::Center);
        let line = label("fans-small", "fans:line");
        line.set_xalign(0.0);
        right.append(&line);
        let graph = gtk::DrawingArea::builder()
            .content_height(112)
            .hexpand(true)
            .build();
        graph.set_draw_func({
            let drawn = drawn.clone();
            move |_, cr, width, height| draw_graph(cr, width.into(), height.into(), &drawn.borrow())
        });
        right.append(&graph);
        let ends = gtk::CenterBox::new();
        let (from, to) = (label("fans-small", ""), label("fans-small", ""));
        from.set_label("10 min ago");
        to.set_label("Now");
        ends.set_start_widget(Some(&from));
        ends.set_end_widget(Some(&to));
        right.append(&ends);
        row.append(&right);
        frame.add_overlay(&row);

        for area in [&fan, &graph] {
            theme::redraw_on_change(area);
        }
        // The fan turns and the colour moves only while the page shows and motion is on.
        let last = Cell::new(0.0);
        live::animate(&fan, {
            let (drawn, graph) = (drawn.clone(), graph.clone());
            move |seconds| {
                let passed = (seconds - last.replace(seconds)).clamp(0.0, 0.1);
                let mut drawn = drawn.borrow_mut();
                if let Some(turn) = drawn.turn {
                    drawn.angle = (drawn.angle + TAU * passed / turn) % TAU;
                }
                let (to, takes) = if drawn.hot { (1.0, WARM) } else { (0.0, COOL) };
                if drawn.warmth != to {
                    let step = passed / takes;
                    drawn.warmth = if to > drawn.warmth {
                        (drawn.warmth + step).min(to)
                    } else {
                        (drawn.warmth - step).max(to)
                    };
                    graph.queue_draw();
                }
                true
            }
        });

        Self {
            frame,
            fan,
            graph,
            temp,
            words,
            rpm,
            fan_name,
            line,
            drawn,
        }
    }

    /// Takes a reading for the line, and lets those older than it goes back.
    pub fn sample(&self, degrees: f64) {
        let now = Instant::now();
        let mut drawn = self.drawn.borrow_mut();
        drawn.history.push_back((now, degrees));
        while drawn
            .history
            .front()
            .is_some_and(|&(at, _)| now.duration_since(at) > KEPT)
        {
            drawn.history.pop_front();
        }
        drop(drawn);
        self.graph.queue_draw();
    }

    /// Shows how things stand. `boost_at` is where Cooler Boost comes on, when it may; `fan` is its name and speed.
    pub fn show(
        &self,
        degrees: Option<f64>,
        words: &str,
        fan: Option<(&str, u32)>,
        boost_at: Option<u8>,
        hot: bool,
    ) {
        self.temp.set_label(
            &degrees.map_or_else(|| "–".to_owned(), |degrees| format!("{degrees:.0} °C")),
        );
        if hot {
            self.temp.add_css_class("hot");
        } else {
            self.temp.remove_css_class("hot");
        }
        self.words.set_label(words);
        let (name, rpm) = fan.unwrap_or(("Fan", 0));
        self.rpm.set_label(&if rpm > 0 {
            format!("{rpm} rpm")
        } else {
            "Still".to_owned()
        });
        self.fan_name.set_label(name);
        self.line
            .set_label(&boost_at.map_or_else(String::new, |at| format!("{at} °C")));
        {
            let mut drawn = self.drawn.borrow_mut();
            drawn.line = boost_at.map(f64::from);
            drawn.hot = hot;
            if !motion::enabled() || !self.fan.is_mapped() {
                drawn.warmth = if hot { 1.0 } else { 0.0 };
            }
            drawn.turn = (rpm > 0).then(|| {
                let speed = ((f64::from(rpm) - RPM.0) / (RPM.1 - RPM.0)).clamp(0.0, 1.0);
                TURN.0 + (TURN.1 - TURN.0) * speed
            });
        }
        self.fan.queue_draw();
        self.graph.queue_draw();
    }
}

fn label(class: &str, name: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.add_css_class(class);
    label.set_widget_name(name);
    label
}

/// The accent when calm, the heat colour when hot, and what lies between.
fn colour(warmth: f64) -> (f64, f64, f64) {
    let look = theme::look();
    let parse = |token: &str| {
        gtk::gdk::RGBA::parse(theme::now(token)).unwrap_or(gtk::gdk::RGBA::TRANSPARENT)
    };
    let (calm, heat) = (parse(&look.palette.accent), parse(&look.palette.heat));
    let mix = |a: f32, b: f32| f64::from(a) + (f64::from(b) - f64::from(a)) * warmth;
    (
        mix(calm.red(), heat.red()),
        mix(calm.green(), heat.green()),
        mix(calm.blue(), heat.blue()),
    )
}

fn draw_fan(cr: &cairo::Context, width: f64, height: f64, drawn: &Drawn) {
    let look = theme::look();
    let (red, green, blue) = colour(drawn.warmth);
    let radius = width.min(height) / 2.0 * 0.84;
    let (x, y) = (width / 2.0, height / 2.0);
    let glow = cairo::RadialGradient::new(x, y, radius * 0.8, x, y, radius / 0.84);
    glow.add_color_stop_rgba(0.0, red, green, blue, 0.2 + 0.25 * drawn.warmth);
    glow.add_color_stop_rgba(1.0, red, green, blue, 0.0);
    if cr.set_source(&glow).is_ok() {
        cr.arc(x, y, radius / 0.84, 0.0, TAU);
        cr.fill().ok();
    }
    live::disc(cr, x, y, radius, &look.palette.surface);
    cr.new_path();
    theme::set_source(cr, &look.palette.text, 0.10);
    cr.set_line_width(2.0);
    cr.arc(x, y, radius - 1.0, 0.0, TAU);
    cr.stroke().ok();
    cr.translate(x, y);
    cr.rotate(drawn.angle);
    cr.set_source_rgb(red, green, blue);
    let blade = radius * 0.68;
    for _ in 0..4 {
        cr.move_to(0.0, 0.0);
        cr.curve_to(
            -0.15 * blade,
            -0.6 * blade,
            0.25 * blade,
            -1.1 * blade,
            0.72 * blade,
            -0.72 * blade,
        );
        cr.curve_to(
            0.5 * blade,
            -0.45 * blade,
            0.45 * blade,
            -0.1 * blade,
            0.0,
            0.0,
        );
        cr.fill().ok();
        cr.rotate(FRAC_PI_2);
    }
    live::disc(cr, 0.0, 0.0, radius * 0.12, &look.palette.surface);
}

fn draw_graph(cr: &cairo::Context, width: f64, height: f64, drawn: &Drawn) {
    let look = theme::look();
    let (left, right) = (1.0, width - 9.0);
    let up = |degrees: f64| {
        height - (degrees.clamp(FLOOR, CEILING) - FLOOR) / (CEILING - FLOOR) * height
    };
    cr.set_line_width(1.0);
    theme::set_source(cr, &look.palette.text, 0.10);
    for part in [0.33, 0.66] {
        cr.move_to(left, (height * part).round() + 0.5);
        cr.line_to(right, (height * part).round() + 0.5);
    }
    cr.stroke().ok();
    if let Some(at) = drawn.line {
        theme::set_source(cr, &look.palette.warning, 1.0);
        cr.set_line_width(1.5);
        cr.set_dash(&[5.0, 4.0], 0.0);
        cr.move_to(left, up(at));
        cr.line_to(right, up(at));
        cr.stroke().ok();
        cr.set_dash(&[], 0.0);
    }
    let Some(&(now, last)) = drawn.history.back() else {
        return;
    };
    let across = |at: Instant| {
        let age = now.duration_since(at).as_secs_f64() / KEPT.as_secs_f64();
        right - age.min(1.0) * (right - left)
    };
    let (red, green, blue) = colour(drawn.warmth);
    let trace = |cr: &cairo::Context| {
        for (index, &(at, degrees)) in drawn.history.iter().enumerate() {
            if index == 0 {
                cr.move_to(across(at), up(degrees));
            } else {
                cr.line_to(across(at), up(degrees));
            }
        }
    };
    if let Some(&(first, _)) = drawn.history.front() {
        trace(cr);
        cr.line_to(right, height);
        cr.line_to(across(first), height);
        cr.close_path();
        cr.set_source_rgba(red, green, blue, 0.18);
        cr.fill().ok();
    }
    trace(cr);
    cr.set_source_rgb(red, green, blue);
    cr.set_line_width(2.0);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.stroke().ok();
    cr.set_source_rgba(red, green, blue, 0.25);
    cr.arc(right, up(last), 8.0, 0.0, TAU);
    cr.fill().ok();
    cr.set_source_rgb(red, green, blue);
    cr.arc(right, up(last), 3.5, 0.0, TAU);
    cr.fill().ok();
}
