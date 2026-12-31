//! Battery & Power's picture: the charge, how long it lasts, and the limit on a drawing of the battery. While it
//! charges, a bolt stands on it and a light runs through the charge.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, PI};
use std::rc::Rc;

use autark_common::{motion, theme};
use gtk::prelude::*;

use crate::ui::live;

pub(super) const CHARGING: u32 = 1;
pub(super) const DISCHARGING: u32 = 2;

/// The design's picture, which the drawing keeps to the right of.
const WIDE: f64 = 620.0;
/// The battery's outline and, inside it, what the charge fills: x, y, width, height.
const BODY: [f64; 4] = [268.0, 62.0, 315.0, 91.0];
const INNER: [f64; 4] = [273.5, 67.5, 305.0, 80.0];
/// The light through the charge: how wide, and how long one crossing takes in seconds.
const BAND: f64 = 40.0;
const CROSSING: f64 = 2.4;
/// How long the bolt and the glow take to come once the cable is in.
const WAKE: f64 = 0.6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tone {
    Plain,
    Charging,
    Low,
}

/// How the battery is drawn: charging, at or under the level it warns at (`warn`, 0 for never) without the cable, or
/// neither.
fn tone(percent: f64, state: u32, warn: i64) -> Tone {
    if state == CHARGING {
        Tone::Charging
    } else if state == DISCHARGING && warn > 0 && percent.round() <= warn as f64 {
        Tone::Low
    } else {
        Tone::Plain
    }
}

/// How far along the picture `percent` of the battery reaches.
fn along(percent: f64) -> f64 {
    INNER[0] + INNER[2] * percent.clamp(0.0, 100.0) / 100.0
}

/// Where the charge limit's mark stands; none without a limit short of full.
fn mark(limit: Option<u8>) -> Option<f64> {
    limit
        .filter(|limit| *limit < 100)
        .map(|limit| along(limit.into()))
}

/// The left edge of the light, `seconds` in, on its way from `from` to `to` over and over.
fn light(seconds: f64, from: f64, to: f64) -> f64 {
    let share = seconds.rem_euclid(CROSSING) / CROSSING;
    from - BAND + share * (to - from + BAND)
}

/// "Battery health: 80% of its original capacity", with the cycles when the battery counts them; none when it
/// doesn't say what it held new.
fn health(full: f64, design: f64, cycles: i32) -> Option<String> {
    if design <= 0.0 {
        return None;
    }
    let share = (full / design * 100.0).min(100.0);
    let mut said = format!("Battery health: {share:.0}% of its original capacity");
    if cycles > 0 {
        said.push_str(&format!(" · {cycles} cycles"));
    }
    Some(said)
}

/// What the battery is doing, as UPower tells it.
pub(super) struct Charge {
    pub percent: f64,
    pub state: u32,
    pub status: String,
    /// Full and design energy, and the cycles counted.
    pub full: f64,
    pub design: f64,
    pub cycles: i32,
}

#[derive(Default)]
struct State {
    /// None for a computer with no battery.
    percent: Option<f64>,
    /// UPower's word for what it is doing.
    doing: u32,
    tone: Option<Tone>,
    limit: Option<u8>,
    /// Seconds since the cable went in, while the picture moves.
    since: f64,
    began: Option<i64>,
}

struct Parts {
    state: RefCell<State>,
    area: gtk::DrawingArea,
    percent: gtk::Label,
    status: gtk::Label,
    health: gtk::Label,
    over: gtk::Fixed,
    bubble: gtk::Label,
    width: Cell<f64>,
    warn: Cell<i64>,
    drive: motion::Drive,
}

#[derive(Clone)]
pub(super) struct Picture {
    pub frame: gtk::Overlay,
    parts: Rc<Parts>,
}

impl Picture {
    /// `warn` is the level the low battery warning comes at.
    pub fn new(warn: i64, limit: Option<u8>) -> Self {
        let frame = live::picture(live::LINE);
        let area = gtk::DrawingArea::new();
        frame.add_overlay(&area);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
        words.add_css_class("charge");
        words.set_halign(gtk::Align::Start);
        words.set_valign(gtk::Align::Center);
        let percent = gtk::Label::new(None);
        percent.add_css_class("charge-percent");
        let status = gtk::Label::new(None);
        status.add_css_class("charge-status");
        let health = gtk::Label::new(None);
        health.add_css_class("charge-health");
        for label in [&percent, &status, &health] {
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.set_max_width_chars(36);
            words.append(label);
        }
        percent.set_visible(false);
        health.set_visible(false);
        frame.add_overlay(&words);
        let over = gtk::Fixed::new();
        over.set_can_target(false);
        let bubble = gtk::Label::new(None);
        bubble.add_css_class("limit-bubble");
        bubble.set_visible(false);
        over.put(&bubble, 0.0, 0.0);
        frame.add_overlay(&over);
        let parts = Rc::new(Parts {
            state: RefCell::new(State {
                limit,
                ..State::default()
            }),
            area: area.clone(),
            percent,
            status,
            health,
            over,
            bubble,
            width: Cell::new(WIDE),
            warn: Cell::new(warn),
            drive: motion::Drive::default(),
        });
        let weak = Rc::downgrade(&parts);
        area.set_draw_func(move |_, cr, _, _| {
            if let Some(parts) = weak.upgrade() {
                parts.draw(cr);
            }
        });
        theme::redraw_on_change(&area);
        let weak = Rc::downgrade(&parts);
        area.connect_resize(move |_, width, _| {
            if let Some(parts) = weak.upgrade() {
                parts.width.set(width.into());
                // Not while the picture is being laid out.
                let weak = Rc::downgrade(&parts);
                gtk::glib::idle_add_local_once(move || {
                    if let Some(parts) = weak.upgrade() {
                        parts.place_bubble();
                    }
                });
            }
        });
        let weak = Rc::downgrade(&parts);
        area.connect_map(move |_| {
            if let Some(parts) = weak.upgrade() {
                parts.run();
            }
        });
        let weak = Rc::downgrade(&parts);
        area.connect_unmap(move |_| {
            if let Some(parts) = weak.upgrade() {
                parts.drive.stop();
            }
        });
        Picture { frame, parts }
    }

    /// Shows what the battery is doing.
    pub fn show(&self, charge: &Charge) {
        let parts = &self.parts;
        {
            let mut state = parts.state.borrow_mut();
            state.percent = Some(charge.percent);
            state.doing = charge.state;
        }
        parts.percent.set_label(&format!("{:.0}%", charge.percent));
        parts.percent.set_visible(true);
        parts.retone();
        parts.status.set_label(&charge.status);
        let health = health(charge.full, charge.design, charge.cycles);
        parts.health.set_visible(health.is_some());
        parts
            .health
            .set_label(health.as_deref().unwrap_or_default());
        parts.place_bubble();
        parts.run();
    }

    /// No battery to draw: `said` stands beside its outline.
    pub fn none(&self, said: &str) {
        let parts = &self.parts;
        {
            let mut state = parts.state.borrow_mut();
            state.percent = None;
            state.tone = None;
        }
        parts.drive.stop();
        parts.percent.set_visible(false);
        parts.health.set_visible(false);
        parts.status.set_label(said);
        parts.place_bubble();
        parts.area.queue_draw();
    }

    /// The level the warning comes at has changed.
    pub fn warn_at(&self, warn: i64) {
        self.parts.warn.set(warn);
        self.parts.retone();
        self.parts.run();
    }

    /// The charge limit, as the slider beside the picture has it.
    pub fn limit(&self, limit: u8) {
        self.parts.state.borrow_mut().limit = Some(limit);
        self.parts.place_bubble();
        self.parts.area.queue_draw();
    }
}

impl Parts {
    fn retone(&self) {
        let mut state = self.state.borrow_mut();
        let Some(percent) = state.percent else {
            return;
        };
        let tone = tone(percent, state.doing, self.warn.get());
        if state.tone != Some(tone) {
            // A page opened while charging is past its waking.
            state.since = if state.tone.is_none() { WAKE } else { 0.0 };
            state.began = None;
            state.tone = Some(tone);
        }
        if tone == Tone::Low {
            self.percent.add_css_class("low");
        } else {
            self.percent.remove_css_class("low");
        }
    }

    /// Runs the light while the battery charges, the picture is on screen and motion is on.
    fn run(self: &Rc<Self>) {
        self.area.queue_draw();
        if self.state.borrow().tone != Some(Tone::Charging)
            || !motion::enabled()
            || !self.area.is_mapped()
        {
            self.drive.stop();
            return;
        }
        let weak = Rc::downgrade(self);
        self.drive.start(&self.area, move |now| {
            let Some(parts) = weak.upgrade() else {
                return false;
            };
            let on = motion::enabled();
            {
                let mut state = parts.state.borrow_mut();
                let back = (state.since * 1e6) as i64;
                let began = *state.began.get_or_insert(now - back);
                state.since = (now - began) as f64 / 1e6;
            }
            parts.area.queue_draw();
            on
        });
    }

    fn place_bubble(&self) {
        let state = self.state.borrow();
        let Some(at) = state.percent.and(mark(state.limit)) else {
            self.bubble.set_visible(false);
            return;
        };
        self.bubble
            .set_label(&format!("Charge limit {}%", state.limit.unwrap_or(100)));
        self.bubble.set_visible(true);
        let wide = f64::from(self.bubble.measure(gtk::Orientation::Horizontal, -1).1);
        let shift = self.width.get() + 2.0 - WIDE;
        let left = (at - wide / 2.0).min(WIDE - 20.0 - wide) + shift;
        self.over.move_(&self.bubble, left - 1.0, 27.0);
    }

    fn draw(&self, cr: &gtk::cairo::Context) {
        let look = theme::look();
        let palette = &look.palette;
        let state = self.state.borrow();
        // Places are counted from outside the frame's hairline, and kept to the right of a wider picture.
        cr.translate(self.width.get() + 2.0 - WIDE - 1.0, -1.0);
        let [x, y, wide, high] = BODY;
        let Some(percent) = state.percent else {
            live::source(cr, &palette.text2);
            cr.set_line_width(1.5);
            cr.set_dash(&[8.0, 6.0], 0.0);
            rounded(cr, x, y, wide, high, 22.0);
            cr.stroke().ok();
            rounded(cr, 588.0, 89.5, 7.0, 36.0, 3.5);
            cr.stroke().ok();
            cr.set_dash(&[], 0.0);
            return;
        };
        let tone = state.tone.unwrap_or(Tone::Plain);
        let wake = if motion::enabled() {
            (state.since / WAKE).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let wake = 1.0 - (1.0 - wake) * (1.0 - wake);
        let fill = if tone == Tone::Low {
            &palette.danger
        } else {
            &palette.accent
        };
        // A soft light behind it.
        match tone {
            Tone::Charging => glow(
                cr,
                x + wide / 2.0,
                y + high / 2.0,
                &palette.good,
                0.45 * wake,
            ),
            Tone::Low => glow(cr, along(percent), y + high / 2.0, &palette.danger, 0.3),
            Tone::Plain => {}
        }
        live::source(cr, &palette.bubble);
        rounded(cr, x, y, wide, high, 22.0);
        cr.fill().ok();
        let [left, top, inside, tall] = INNER;
        cr.save().ok();
        rounded(cr, left, top, inside, tall, 16.0);
        cr.clip();
        // Past the limit nothing is charged.
        if let Some(at) = mark(state.limit) {
            live::source(cr, &palette.control);
            cr.rectangle(at, top, left + inside - at, tall);
            cr.fill().ok();
        }
        cr.restore().ok();
        let end = along(percent);
        cr.save().ok();
        rounded(cr, left, top, (end - left).max(3.0), tall, 16.0);
        cr.clip();
        live::source(cr, fill);
        cr.paint().ok();
        // Its upper half catches the light.
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.09);
        cr.rectangle(left, top, inside, tall / 2.0);
        cr.fill().ok();
        if tone == Tone::Charging && motion::enabled() && state.since >= WAKE / 2.0 {
            let at = light(state.since - WAKE / 2.0, left, end);
            let shine = gtk::cairo::LinearGradient::new(at, 0.0, at + BAND, 0.0);
            for (stop, alpha) in [(0.0, 0.0), (0.5, 0.35), (1.0, 0.0)] {
                shine.add_color_stop_rgba(stop, 1.0, 1.0, 1.0, alpha);
            }
            cr.set_source(&shine).ok();
            cr.rectangle(at, top, BAND, tall);
            cr.fill().ok();
        }
        cr.restore().ok();
        live::source(cr, &palette.text2);
        cr.set_line_width(1.5);
        rounded(cr, x, y, wide, high, 22.0);
        cr.stroke().ok();
        rounded(cr, 588.0, 89.5, 7.0, 36.0, 3.5);
        cr.fill().ok();
        if let Some(at) = mark(state.limit) {
            live::source(cr, &palette.text);
            cr.rectangle(at - 1.0, 54.0, 2.0, 107.0);
            cr.fill().ok();
        }
        if tone == Tone::Charging {
            // The bolt, in the middle of the battery.
            let (cx, cy) = (373.5, y + high / 2.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, wake);
            cr.new_path();
            cr.move_to(cx + 3.0, cy - 17.0);
            cr.line_to(cx - 12.0, cy + 3.0);
            cr.line_to(cx - 2.0, cy + 3.0);
            cr.line_to(cx - 4.0, cy + 17.0);
            cr.line_to(cx + 12.0, cy - 4.0);
            cr.line_to(cx + 2.0, cy - 4.0);
            cr.close_path();
            cr.fill().ok();
        }
    }
}

/// A soft round light of `colour`, `strength` at its heart.
fn glow(cr: &gtk::cairo::Context, x: f64, y: f64, colour: &str, strength: f64) {
    let [r, g, b] = theme::rgb(&theme::now(colour));
    let soft = gtk::cairo::RadialGradient::new(x, y, 20.0, x, y, 170.0);
    soft.add_color_stop_rgba(0.0, r, g, b, strength);
    soft.add_color_stop_rgba(1.0, r, g, b, 0.0);
    cr.set_source(&soft).ok();
    cr.paint().ok();
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let radius = radius.min(width / 2.0).min(height / 2.0);
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, PI + FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charging_and_low_are_told_apart_from_the_rest() {
        assert_eq!(tone(66.0, CHARGING, 10), Tone::Charging);
        assert_eq!(tone(5.0, CHARGING, 10), Tone::Charging);
        assert_eq!(tone(9.0, DISCHARGING, 10), Tone::Low);
        assert_eq!(tone(10.0, DISCHARGING, 10), Tone::Low);
        assert_eq!(tone(64.0, DISCHARGING, 10), Tone::Plain);
        // "Never" warns at nothing.
        assert_eq!(tone(1.0, DISCHARGING, 0), Tone::Plain);
    }

    /// Where the design has the charge's end and the limit's mark, on its 620 px picture.
    #[test]
    fn the_charge_and_the_limit_stand_where_the_design_has_them() {
        assert!((along(66.0) - 474.0).abs() <= 2.0, "{}", along(66.0));
        assert!((mark(Some(80)).unwrap() - 517.0).abs() <= 2.0);
        assert!(along(100.0) <= 579.0 && along(0.0) >= 273.0);
        // No limit, or a limit of full, has no mark.
        assert_eq!(mark(None), None);
        assert_eq!(mark(Some(100)), None);
    }

    #[test]
    fn the_light_crosses_the_charge_every_2400_ms() {
        let (from, to) = (100.0, 300.0);
        assert!(light(0.0, from, to) <= from);
        assert!((light(1.2, from, to) - light(3.6, from, to)).abs() < 1e-9);
        assert!(light(2.39, from, to) >= to - BAND);
        assert!(light(0.6, from, to) < light(1.8, from, to));
    }

    #[test]
    fn health_is_said_against_the_original_capacity_with_cycles_when_reported() {
        assert_eq!(
            health(54.0, 60.0, -1).as_deref(),
            Some("Battery health: 90% of its original capacity")
        );
        assert_eq!(
            health(61.0, 60.0, 143).as_deref(),
            Some("Battery health: 100% of its original capacity · 143 cycles")
        );
        assert_eq!(health(54.0, 0.0, 5), None);
    }
}
