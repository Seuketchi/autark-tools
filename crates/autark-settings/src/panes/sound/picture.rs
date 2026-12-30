//! What Sound draws: the two sides of the output with what's playing, the microphone with what it hears, and the
//! flat line there is when PipeWire isn't running.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::f64::consts::{PI, TAU};
use std::rc::Rc;

use autark_common::theme::{self, Palette};
use gtk::cairo::Context;
use gtk::prelude::*;

use crate::icon;
use crate::ui::live;

/// How many bars stand between the two sides, and how many the microphone's line remembers.
pub const BARS: usize = 28;
const HEARD: usize = 72;

/// A bar and the space after it.
const STEP: f64 = 10.0;

/// Below this nothing is playing.
const SILENT: f32 = 0.005;

pub const SPEAKER: &str = "M7 3h10v18H7zM12 11a3.5 3.5 0 1 0 0 7a3.5 3.5 0 1 0 0-7zM12 7h.01";
pub const HEADPHONES: &str =
    "M4 18v-5a8 8 0 0 1 16 0v5M4 14h3v6H5a1 1 0 0 1-1-1zM20 14h-3v6h2a1 1 0 0 0 1-1z";
pub const MONITOR: &str = "M3 5h18v11H3zM9 20h6M12 16v4";
pub const MUTE: &str = "M4 9h4l5-4v14l-5-4H4zM17 9.5l5 5M22 9.5l-5 5";
pub const LOUD: &str = "M4 9h4l5-4v14l-5-4H4zM16.5 8.5a5 5 0 0 1 0 7M19 6a9 9 0 0 1 0 12";
const MICROPHONE: &str =
    "M12 3a3 3 0 0 0-3 3v5a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3zM5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21";

/// Which sides the test sound is on `ms` after it starts, left then right: as [`audio::test_sequence`] plays it.
///
/// [`audio::test_sequence`]: autark_common::audio::test_sequence
pub fn sounding(ms: u64) -> Option<[bool; 2]> {
    match ms {
        0..500 => Some([true, false]),
        500..1000 => Some([false, true]),
        1000..1500 => Some([true, true]),
        _ => None,
    }
}

/// Adds the latest `peak` to the bars, the oldest going; while nothing plays they all come down.
pub fn pushed(bars: &mut VecDeque<f32>, peak: f32) {
    if peak < SILENT {
        for bar in bars.iter_mut() {
            *bar *= 0.6;
        }
    }
    bars.pop_front();
    bars.push_back(peak);
}

fn flat(count: usize) -> VecDeque<f32> {
    std::iter::repeat_n(0.0, count).collect()
}

/// A palette token's colour at `alpha` of its own.
fn wash(cr: &Context, colour: &str, alpha: f64) {
    let rgba = gtk::gdk::RGBA::parse(theme::now(colour)).unwrap_or(gtk::gdk::RGBA::TRANSPARENT);
    cr.set_source_rgba(
        rgba.red().into(),
        rgba.green().into(),
        rgba.blue().into(),
        f64::from(rgba.alpha()) * alpha,
    );
}

/// A sign `size` wide centred on `x`, `y`.
fn sign(cr: &Context, path: &str, (x, y): (f64, f64), size: f64, colour: &str) {
    let _ = cr.save();
    cr.translate(x - size / 2.0, y - size / 2.0);
    wash(cr, colour, 1.0);
    icon::stroke(cr, path, size);
    let _ = cr.restore();
}

/// A bar `height` high, its ends round, centred on `x`, `y`.
fn bar(cr: &Context, x: f64, y: f64, height: f64) {
    cr.set_line_width(4.0);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.new_path();
    cr.move_to(x, y - (height - 4.0) / 2.0);
    cr.line_to(x, y + (height - 4.0) / 2.0 + 0.01);
    let _ = cr.stroke();
}

/// A small sign of its own, as a widget.
pub fn drawn(size: i32, path: &'static str, colour: fn(&Palette) -> &str) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .valign(gtk::Align::Center)
        .build();
    area.set_draw_func(move |_, cr, width, _| {
        let look = theme::look();
        wash(cr, colour(&look.palette), 1.0);
        icon::stroke(cr, path, f64::from(width));
    });
    theme::redraw_on_change(&area);
    area
}

/// What the two sides show.
pub struct Sides {
    /// The sign of the output's kind.
    pub sign: &'static str,
    /// Each side's volume, 0 to 1.
    pub volume: [f64; 2],
    pub muted: bool,
    /// Set while the test sound plays: which sides it is on.
    pub test: Option<[bool; 2]>,
    pub bars: VecDeque<f32>,
}

impl Default for Sides {
    fn default() -> Self {
        Self {
            sign: SPEAKER,
            volume: [0.0; 2],
            muted: false,
            test: None,
            bars: flat(BARS),
        }
    }
}

fn sides(cr: &Context, width: f64, shown: &Sides) {
    let look = theme::look();
    let palette = &look.palette;
    for (side, x) in [(0, 80.0), (1, width - 80.0)] {
        let (y, volume) = (80.0, shown.volume[side].clamp(0.0, 1.0));
        let on = !shown.muted && shown.test.map_or(volume > 0.0, |test| test[side]);
        if !on {
            live::bubble(cr, x, y, 28.0);
            let path = if shown.muted { MUTE } else { shown.sign };
            sign(cr, path, (x, y), 24.0, &palette.text);
            continue;
        }
        wash(cr, &palette.sys_blue, 0.14);
        cr.new_path();
        cr.arc(x, y, 36.0 + 24.0 * volume, 0.0, TAU);
        let _ = cr.fill();
        // Waves going towards the middle, more of them the louder it is.
        let facing = if side == 0 { 0.0 } else { PI };
        for (wave, alpha) in [0.9, 0.5, 0.2].into_iter().enumerate() {
            if wave > 0 && volume <= wave as f64 * 0.25 {
                break;
            }
            wash(cr, &palette.sys_blue, alpha);
            cr.set_line_width(2.5);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.new_path();
            cr.arc(x, y, 38.0 + 10.0 * wave as f64, facing - 0.7, facing + 0.7);
            let _ = cr.stroke();
        }
        live::disc(cr, x, y, 28.0, &palette.accent);
        sign(cr, shown.sign, (x, y), 24.0, &palette.on_accent);
    }
    if shown.muted {
        return;
    }
    wash(cr, &palette.sys_blue, 0.6);
    let left = width / 2.0 - STEP * (shown.bars.len() as f64 - 1.0) / 2.0;
    for (index, peak) in shown.bars.iter().enumerate() {
        bar(
            cr,
            left + STEP * index as f64,
            112.0,
            4.0 + 40.0 * f64::from(*peak).min(1.0).sqrt(),
        );
    }
}

/// The microphone, and what it has been hearing.
pub struct Heard {
    pub muted: bool,
    pub bars: VecDeque<f32>,
}

impl Default for Heard {
    fn default() -> Self {
        Self {
            muted: false,
            bars: flat(HEARD),
        }
    }
}

fn heard(cr: &Context, width: f64, height: f64, shown: &Heard) {
    let look = theme::look();
    let palette = &look.palette;
    let y = height / 2.0;
    let count = (width / STEP).ceil() as usize;
    // The latest at the right.
    for index in 0..count {
        let peak = shown
            .bars
            .len()
            .checked_sub(count - index)
            .and_then(|at| shown.bars.get(at))
            .copied()
            .filter(|_| !shown.muted)
            .unwrap_or(0.0);
        if shown.muted {
            wash(cr, &palette.text, 0.25);
        } else {
            wash(cr, &palette.accent, 0.6);
        }
        bar(
            cr,
            4.0 + STEP * index as f64,
            y,
            4.0 + 68.0 * f64::from(peak).min(1.0).sqrt(),
        );
    }
    if shown.muted {
        live::bubble(cr, 56.0, y, 32.0);
        sign(cr, MICROPHONE, (56.0, y), 26.0, &palette.text);
    } else {
        live::disc(cr, 56.0, y, 32.0, &palette.accent);
        sign(cr, MICROPHONE, (56.0, y), 26.0, &palette.on_accent);
    }
}

/// A picture's drawing, from what `shown` holds now.
fn canvas<T: 'static>(
    shown: &Rc<RefCell<T>>,
    draw: impl Fn(&Context, f64, f64, &T) + 'static,
) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    let shown = shown.clone();
    area.set_draw_func(move |_, cr, width, height| {
        draw(cr, width.into(), height.into(), &shown.borrow());
    });
    theme::redraw_on_change(&area);
    area
}

fn words(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label
}

/// The output's picture: its name and volume, the two sides, the bars, and `pill` along the bottom.
pub struct Output {
    pub frame: gtk::Overlay,
    pub area: gtk::DrawingArea,
    pub name: gtk::Label,
    pub said: gtk::Label,
    pub shown: Rc<RefCell<Sides>>,
}

pub fn output(pill: &impl IsA<gtk::Widget>) -> Output {
    let frame = live::picture(live::SCENE);
    let shown = Rc::new(RefCell::new(Sides::default()));
    let area = canvas(&shown, |cr, width, _, shown| sides(cr, width, shown));
    frame.add_overlay(&area);
    let name = words("", "sound-name");
    let said = words("Output volume 0%", "sound-said");
    let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    text.set_valign(gtk::Align::Start);
    text.set_margin_top(24);
    // Clear of the two sides.
    text.set_margin_start(150);
    text.set_margin_end(150);
    text.append(&name);
    text.append(&said);
    frame.add_overlay(&text);
    for (side, align) in [("Left", gtk::Align::Start), ("Right", gtk::Align::End)] {
        let label = words(side, "sound-side");
        label.set_size_request(160, -1);
        label.set_halign(align);
        label.set_valign(gtk::Align::Start);
        label.set_margin_top(116);
        frame.add_overlay(&label);
    }
    pill.set_valign(gtk::Align::End);
    pill.set_margin_start(32);
    pill.set_margin_end(32);
    pill.set_margin_bottom(20);
    frame.add_overlay(pill);
    Output {
        frame,
        area,
        name,
        said,
        shown,
    }
}

/// The microphone's picture.
pub struct Input {
    pub frame: gtk::Overlay,
    pub area: gtk::DrawingArea,
    pub shown: Rc<RefCell<Heard>>,
}

pub fn input() -> Input {
    let frame = live::picture(136);
    let shown = Rc::new(RefCell::new(Heard::default()));
    let area = canvas(&shown, heard);
    frame.add_overlay(&area);
    Input { frame, area, shown }
}

/// The picture there is while PipeWire isn't running, with `restart` under its words.
pub fn silent(restart: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    let frame = live::picture(live::SCENE);
    frame.add_css_class("off");
    let area = canvas(&Rc::new(RefCell::new(())), |cr, width, _, ()| {
        let look = theme::look();
        let y = 62.0;
        wash(cr, &look.palette.text, 0.3);
        for index in 0..(width / STEP).ceil() as usize {
            let height = [4.0, 4.0, 4.0, 10.0, 11.0, 9.0, 4.0][index / 2 % 7];
            let x = 4.0 + STEP * index as f64;
            // None under the disc.
            if (x - width / 2.0).abs() > 30.0 {
                bar(cr, x, y, height);
            }
        }
        live::bubble(cr, width / 2.0, y, 28.0);
        sign(cr, MUTE, (width / 2.0, y), 24.0, &look.palette.text);
    });
    frame.add_overlay(&area);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 6);
    text.set_valign(gtk::Align::Start);
    text.set_margin_top(122);
    text.append(&words("Sound isn’t running", "sound-name"));
    text.append(&words(
        "There’s nothing to set until it starts again.",
        "sound-said",
    ));
    restart.set_halign(gtk::Align::Center);
    text.append(restart);
    frame.add_overlay(&text);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_sound_is_followed_left_then_right_then_both() {
        for (ms, sides) in [
            (0, Some([true, false])),
            (499, Some([true, false])),
            (500, Some([false, true])),
            (1000, Some([true, true])),
            (1500, None),
        ] {
            assert_eq!(sounding(ms), sides, "at {ms} ms");
        }
    }

    #[test]
    fn the_bars_move_along_and_rest_when_nothing_plays() {
        let mut bars: VecDeque<f32> = VecDeque::from([0.0, 0.0, 0.0]);
        pushed(&mut bars, 0.5);
        pushed(&mut bars, 1.0);
        assert_eq!(bars, [0.0, 0.5, 1.0]);
        // Twelve ticks of silence are 400 ms at 30 a second.
        let mut bars: VecDeque<f32> = VecDeque::from([1.0; 28]);
        for _ in 0..12 {
            pushed(&mut bars, 0.0);
        }
        assert_eq!(bars.len(), 28);
        assert!(bars.iter().all(|bar| *bar < 0.01), "{bars:?}");
    }
}
