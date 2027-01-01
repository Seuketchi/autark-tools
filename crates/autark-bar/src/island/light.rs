//! How a voice assistant is drawn: rings and a line of light, silver, with lamplight for what comes next. A light is a thin,
//! nearly white line with softer and softer light round it, made of a few strokes over each other: no blur, so a step of
//! [`super::live::BEAT`] is one cheap redraw of a small widget. Everything here is drawn for a beat (`phase`), never for a time,
//! so nothing asks for a frame.

use std::f64::consts::TAU;

use gtk::cairo::{Context, LineCap, LineJoin, LinearGradient};

use super::live::Assistant;

type Colour = (f64, f64, f64);

const WHITE: Colour = (1.0, 1.0, 1.0);
const SILVER: Colour = (0.79, 0.80, 0.84);
/// What is not lit: 5.8:1 on the black.
const DIM: Colour = (0.52, 0.525, 0.55);
const LAMP: Colour = (1.0, 0.60, 0.24);
const LAMP_HOT: Colour = (1.0, 0.85, 0.66);
const COOL: Colour = (0.56, 0.65, 0.85);

/// Beats in which everything that turns or sways comes round.
pub const ROUND: u32 = 12;

/// How strong the light is at a beat, 0 to 1: it swells and sinks over four beats.
pub fn glow(phase: u32) -> f64 {
    [0.70, 0.85, 1.0, 0.85][phase as usize % 4]
}

/// The strokes of soft light round a line, widest first: how much wider than the line, and how strong.
const FALL: [(f64, f64); 4] = [(7.0, 0.05), (4.6, 0.09), (2.8, 0.16), (1.4, 0.30)];

fn plain(cr: &Context, colour: Colour, width: f64) {
    cr.set_source_rgb(colour.0, colour.1, colour.2);
    cr.set_line_width(width);
    let _ = cr.stroke();
}

/// The path as a light: `hot` in the middle, `round` falling off. `px` is how far a step of the fall is.
fn lit(cr: &Context, hot: Colour, round: Colour, width: f64, px: f64, strength: f64) {
    for (wider, alpha) in FALL {
        cr.set_source_rgba(round.0, round.1, round.2, alpha * strength);
        cr.set_line_width(width + wider * px);
        let _ = cr.stroke_preserve();
    }
    plain(cr, hot, width);
}

/// A part of a circle, in degrees from the top, clockwise.
fn arc(cr: &Context, at: (f64, f64), radius: f64, from: f64, to: f64) {
    cr.new_sub_path();
    cr.arc(
        at.0,
        at.1,
        radius,
        (from - 90.0).to_radians(),
        (to - 90.0).to_radians(),
    );
}

/// The two halves of the outer ring, which do not meet.
fn halves(cr: &Context, at: (f64, f64), radius: f64) {
    arc(cr, at, radius, 18.0, 168.0);
    arc(cr, at, radius, 198.0, 348.0);
}

/// The small ring of the closed capsule, in the middle of a `width` by `height` box.
pub fn ring(cr: &Context, width: f64, height: f64, state: Assistant, phase: u32) {
    let at = (width / 2.0, height / 2.0);
    let (outer, inner) = (6.7, 3.7);
    cr.set_line_cap(LineCap::Round);
    match state {
        Assistant::Waiting => {
            halves(cr, at, outer);
            arc(cr, at, 2.1, 0.0, 360.0);
            plain(cr, DIM, 1.0);
        }
        Assistant::Listening => {
            halves(cr, at, outer);
            arc(cr, at, inner, 0.0, 360.0);
            lit(cr, WHITE, SILVER, 1.0, 0.8, glow(phase));
        }
        Assistant::Finding => {
            let turn = f64::from(phase % ROUND) * 360.0 / f64::from(ROUND);
            arc(cr, at, outer, turn + 120.0, turn + 348.0);
            arc(cr, at, inner, 0.0, 360.0);
            plain(cr, DIM, 1.0);
            arc(cr, at, outer, turn + 10.0, turn + 98.0);
            lit(cr, LAMP_HOT, LAMP, 1.1, 0.9, 1.0);
        }
        Assistant::Speaking => {
            halves(cr, at, outer);
            lit(cr, WHITE, SILVER, 1.0, 0.7, 0.8);
            voice(cr, (at.0 - 4.6, at.1 - 3.5), (9.2, 7.0), phase);
        }
        Assistant::Stranger => {
            arc(cr, at, outer, 40.0, 140.0);
            arc(cr, at, outer, 220.0, 320.0);
            plain(cr, DIM, 1.0);
        }
    }
}

/// How high the line of light is at `x` (0 to 1), -1 to 1: still at both ends, and swaying with the beat.
fn sway(x: f64, phase: u32) -> f64 {
    let turn = TAU * f64::from(phase % ROUND) / f64::from(ROUND);
    let ends = (std::f64::consts::PI * x).sin().powf(1.3);
    ends * ((x - 0.5) * TAU * 1.25 - 0.6 + turn).sin() * (0.8 + 0.2 * (2.0 * turn).cos())
}

/// The assistant's voice: one line of light in the box at `from`, warm above and cool below, gone at both ends.
pub fn voice(cr: &Context, from: (f64, f64), size: (f64, f64), phase: u32) {
    const POINTS: u32 = 32;
    let middle = from.1 + size.1 / 2.0;
    let tall = size.1 * 0.24;
    cr.set_line_join(LineJoin::Round);
    cr.set_line_cap(LineCap::Butt);
    let line = |colour: Colour, alpha: f64, width: f64, down: f64| {
        cr.new_path();
        for point in 0..=POINTS {
            let x = f64::from(point) / f64::from(POINTS);
            cr.line_to(from.0 + x * size.0, middle + down + tall * sway(x, phase));
        }
        let fade = LinearGradient::new(from.0, 0.0, from.0 + size.0, 0.0);
        for (at, part) in [(0.0, 0.0), (0.28, 1.0), (0.72, 1.0), (1.0, 0.0)] {
            fade.add_color_stop_rgba(at, colour.0, colour.1, colour.2, alpha * part);
        }
        let _ = cr.set_source(&fade);
        cr.set_line_width(width);
        let _ = cr.stroke();
    };
    line(LAMP, 0.10, 8.0, -1.2);
    line(LAMP, 0.18, 5.4, -1.0);
    line(COOL, 0.35, 3.0, 0.9);
    line(LAMP, 0.55, 2.8, -0.7);
    line(WHITE, 1.0, 1.1, 0.0);
}

/// The card's rings in a square of `size`: the clock's ticks, two lit halves with their heavy parts, and the inner ring with
/// the voice across it. Off or waiting they are dim and still.
pub fn rings(cr: &Context, size: f64, state: Option<Assistant>, phase: u32) {
    let at = (size / 2.0, size / 2.0);
    let radius = size * 0.43;
    let on = state.is_some_and(|state| !matches!(state, Assistant::Waiting | Assistant::Stranger));
    cr.set_line_cap(LineCap::Round);
    for tick in 0..60 {
        let hour = tick % 5 == 0;
        let angle = (f64::from(tick) * 6.0).to_radians();
        let (sin, cos) = (angle.sin(), -angle.cos());
        cr.move_to(at.0 + radius * 0.855 * sin, at.1 + radius * 0.855 * cos);
        cr.line_to(at.0 + radius * 0.915 * sin, at.1 + radius * 0.915 * cos);
        let alpha = if hour { 0.85 } else { 0.4 } * if on { 1.0 } else { 0.6 };
        cr.set_source_rgba(SILVER.0, SILVER.1, SILVER.2, alpha);
        cr.set_line_width(if hour { 0.8 } else { 0.5 });
        let _ = cr.stroke();
    }
    let strength = if state == Some(Assistant::Listening) {
        glow(phase)
    } else {
        0.8
    };
    let draw = |width: f64| {
        if on {
            lit(cr, WHITE, SILVER, width, 1.0, strength);
        } else {
            plain(cr, DIM, width);
        }
    };
    arc(cr, at, radius, 14.0, 160.0);
    arc(cr, at, radius, 186.0, 342.0);
    draw(0.9);
    arc(cr, at, radius, 24.0, 48.0);
    arc(cr, at, radius, 206.0, 246.0);
    draw(2.0);
    arc(cr, at, radius * 0.5, -20.0, 120.0);
    arc(cr, at, radius * 0.5, 150.0, 310.0);
    draw(1.0);
    match state {
        Some(Assistant::Finding) => {
            let turn = f64::from(phase % ROUND) * 360.0 / f64::from(ROUND);
            arc(cr, at, radius * 0.72, turn, turn + 60.0);
            lit(cr, LAMP_HOT, LAMP, 1.2, 1.0, 1.0);
        }
        Some(Assistant::Speaking) => {
            let (wide, tall) = (radius * 0.86, radius * 0.6);
            voice(
                cr,
                (at.0 - wide / 2.0, at.1 - tall / 2.0),
                (wide, tall),
                phase,
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_voice_is_still_at_its_ends_and_moves_between_them_by_small_steps() {
        for phase in 0..ROUND {
            assert!(sway(0.0, phase).abs() < 1e-6 && sway(1.0, phase).abs() < 1e-6);
            for x in [0.25, 0.5, 0.75] {
                let step = (sway(x, phase + 1) - sway(x, phase)).abs();
                assert!(sway(x, phase).abs() <= 1.0 && step < 0.8, "{step} at {x}");
            }
        }
        assert!(
            (sway(0.5, 0) - sway(0.5, ROUND)).abs() < 1e-9,
            "it comes round"
        );
    }

    #[test]
    fn the_light_never_goes_out_while_it_breathes() {
        for phase in 0..8 {
            assert!((0.6..=1.0).contains(&glow(phase)));
        }
    }
}
