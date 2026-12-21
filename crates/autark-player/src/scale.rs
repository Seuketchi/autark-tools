//! The player's seek bar and volume: a thin slider drawn in code, as the shared one is, but in the control bar's own
//! colours. Under Frost the bar is the Island's black in light and dark alike, so the track is a faint white and the
//! part before the value and the knob are white; under Linen it is the shared slider's accent on a quiet track. The shared
//! slider draws from the theme's palette, which on black would be dark in the light theme.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;

use autark_common::theme::{self, Design};

type Changed = RefCell<Option<Box<dyn Fn(f64)>>>;

pub struct Scale {
    pub widget: gtk::DrawingArea,
    value: Cell<f64>,
    dragging: Cell<bool>,
    changed: Changed,
}

const TRACK: f64 = 4.0;
const KNOB: f64 = 7.0;

/// How the bar's slider is drawn: the colours of the track, the filled part and the knob.
#[derive(Clone, Debug, PartialEq)]
struct Paint {
    track: Colour,
    fill: Colour,
    knob: Colour,
}

/// One colour of the bar: a palette token at an alpha, painted with [`theme::set_source`] so that it fades on a
/// flip between light and dark, or one that is the same in both.
#[derive(Clone, Debug, PartialEq)]
enum Colour {
    Token(String, f64),
    Fixed([f64; 4]),
}

/// The paint for a Frost bar: white on the Island's black, whatever the theme.
const WHITE_ON_BLACK: Paint = Paint {
    track: Colour::Fixed([1.0, 1.0, 1.0, 0.22]),
    fill: Colour::Fixed([1.0, 1.0, 1.0, 1.0]),
    knob: Colour::Fixed([1.0, 1.0, 1.0, 1.0]),
};

/// The bar's paint in `theme`, whose palette is `palette`.
fn paint_for(theme: &theme::Theme, palette: &theme::Palette) -> Paint {
    if theme.design == Design::Frost {
        return WHITE_ON_BLACK;
    }
    Paint {
        track: Colour::Token(palette.text.clone(), 0.16),
        fill: Colour::Token(palette.accent.clone(), 1.0),
        knob: Colour::Token(palette.accent.clone(), 1.0),
    }
}

impl Scale {
    /// `value` is 0 to 1.
    pub fn new(value: f64) -> Rc<Self> {
        let widget = gtk::DrawingArea::builder()
            .height_request(20)
            .valign(gtk::Align::Center)
            .build();
        widget.add_css_class("slider");
        let scale = Rc::new(Self {
            widget,
            value: Cell::new(value.clamp(0.0, 1.0)),
            dragging: Cell::new(false),
            changed: RefCell::default(),
        });
        scale.widget.set_draw_func({
            let scale = Rc::downgrade(&scale);
            move |_, cr, width, height| {
                if let Some(scale) = scale.upgrade() {
                    scale.draw(cr, f64::from(width), f64::from(height));
                }
            }
        });
        theme::redraw_on_change(&scale.widget);

        // Pressing sets the value where it lands, and dragging carries on from there.
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin({
            let scale = Rc::downgrade(&scale);
            move |_, x, _| {
                if let Some(scale) = scale.upgrade() {
                    scale.dragging.set(true);
                    scale.user_set(x);
                }
            }
        });
        drag.connect_drag_update({
            let (scale, drag_) = (Rc::downgrade(&scale), drag.clone());
            move |_, dx, _| {
                if let (Some(scale), Some((x, _))) = (scale.upgrade(), drag_.start_point()) {
                    scale.user_set(x + dx);
                }
            }
        });
        drag.connect_drag_end({
            let scale = Rc::downgrade(&scale);
            move |_, _, _| {
                if let Some(scale) = scale.upgrade() {
                    scale.dragging.set(false);
                }
            }
        });
        scale.widget.add_controller(drag);
        scale
    }

    pub fn value(&self) -> f64 {
        self.value.get()
    }

    /// Moves the knob without telling `connect_changed`, which is for what you do.
    pub fn set_value(&self, value: f64) {
        let value = value.clamp(0.0, 1.0);
        if (value - self.value.get()).abs() > f64::EPSILON {
            self.value.set(value);
            self.widget.queue_draw();
        }
    }

    /// Whether it's being dragged, so playback doesn't pull the knob from under the pointer.
    pub fn dragging(&self) -> bool {
        self.dragging.get()
    }

    /// Calls `changed` with the new value when you press or drag.
    pub fn connect_changed(&self, changed: impl Fn(f64) + 'static) {
        *self.changed.borrow_mut() = Some(Box::new(changed));
    }

    fn user_set(&self, x: f64) {
        let value = value_at(x, f64::from(self.widget.width()));
        self.set_value(value);
        if let Some(changed) = &*self.changed.borrow() {
            changed(value);
        }
    }

    fn draw(&self, cr: &gtk::cairo::Context, width: f64, height: f64) {
        let look = theme::look();
        let paint = paint_for(&look.theme, &look.palette);
        let source = |colour: &Colour| match colour {
            Colour::Token(hex, alpha) => theme::set_source(cr, hex, *alpha),
            Colour::Fixed([r, g, b, a]) => cr.set_source_rgba(*r, *g, *b, *a),
        };
        let (x0, x1, y) = (KNOB, width - KNOB, height / 2.0);
        let x = x0 + (x1 - x0) * self.value.get();
        let track = |from: f64, to: f64| {
            cr.new_sub_path();
            cr.arc(
                to - TRACK / 2.0,
                y,
                TRACK / 2.0,
                -std::f64::consts::FRAC_PI_2,
                std::f64::consts::FRAC_PI_2,
            );
            cr.arc(
                from + TRACK / 2.0,
                y,
                TRACK / 2.0,
                std::f64::consts::FRAC_PI_2,
                3.0 * std::f64::consts::FRAC_PI_2,
            );
            cr.close_path();
        };
        track(x0 - TRACK / 2.0, x1 + TRACK / 2.0);
        source(&paint.track);
        let _ = cr.fill();
        if x > x0 {
            track(x0 - TRACK / 2.0, x + TRACK / 2.0);
            source(&paint.fill);
            let _ = cr.fill();
        }
        cr.arc(x, y, KNOB - 1.0, 0.0, 2.0 * std::f64::consts::PI);
        source(&paint.knob);
        let _ = cr.fill();
    }
}

/// The value, 0 to 1, of a press at `x` on a slider `width` wide: the knob's own width is the margin at each end.
fn value_at(x: f64, width: f64) -> f64 {
    ((x - KNOB) / (width - 2.0 * KNOB).max(1.0)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_maps_across_the_track_and_stops_at_the_ends() {
        assert_eq!(value_at(0.0, 107.0), 0.0);
        assert_eq!(value_at(KNOB, 107.0), 0.0);
        assert_eq!(value_at(107.0 - KNOB, 107.0), 1.0);
        assert!((value_at(53.5, 107.0) - 0.5).abs() < 1e-9);
        assert_eq!(value_at(500.0, 107.0), 1.0);
    }

    #[test]
    fn a_linen_bar_paints_with_the_palette_so_it_fades_on_a_flip() {
        let theme = theme::Theme {
            design: Design::Linen,
            ..theme::Theme::default()
        };
        let palette = theme.palette();
        let paint = paint_for(&theme, &palette);
        assert_eq!(paint.track, Colour::Token(palette.text.clone(), 0.16));
        assert_eq!(paint.fill, Colour::Token(palette.accent.clone(), 1.0));
        assert_eq!(paint.knob, paint.fill);
        let frost = theme::Theme {
            design: Design::Frost,
            ..theme::Theme::default()
        };
        assert_eq!(paint_for(&frost, &frost.palette()), WHITE_ON_BLACK);
    }

    #[test]
    fn a_frost_bar_is_white_on_black_in_every_theme() {
        assert_eq!(WHITE_ON_BLACK.fill, Colour::Fixed([1.0, 1.0, 1.0, 1.0]));
        assert_eq!(WHITE_ON_BLACK.knob, WHITE_ON_BLACK.fill);
        let Colour::Fixed([_, _, _, track]) = std::hint::black_box(WHITE_ON_BLACK).track else {
            panic!("a fixed track");
        };
        assert!(track < 0.5, "a faint track");
    }
}
