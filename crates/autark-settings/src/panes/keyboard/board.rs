//! The keyboard as a picture: its keys, the light behind them and the keys of a shortcut lit.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::{motion, theme};
use autark_hw::kbd_light::{Effect, Setting};
use gtk::prelude::*;
use gtk::{cairo, gdk};

use super::light::{self, Shine};
use crate::ui::{self, live};

/// The keys' own size, inside their case.
pub(in crate::panes) const SIZE: (f64, f64) = (507.0, 169.0);
const GAP: f64 = 3.0;
/// The case around the keys.
const EDGE: (f64, f64, f64, f64) = (13.5, 12.0, 13.5, 11.0);
// The laptop's keyboard is black in either theme.
const CASE: (f64, f64, f64) = (0.082, 0.094, 0.118);
const KEY: (f64, f64, f64) = (0.149, 0.173, 0.208);
const PRINT: (f64, f64, f64) = (0.894, 0.906, 0.922);
const FAINT: (f64, f64, f64) = (0.541, 0.569, 0.612);

/// Each row's top and height, then its keys' widths and what each is called: a shortcut's cap, where it has one.
type Run = (f64, f64, &'static [(f64, &'static str)]);
const F: f64 = (SIZE.0 - 13.0 * GAP) / 14.0;
const ROWS: [Run; 6] = [
    (
        0.0,
        16.0,
        &[
            (F, "Esc"),
            (F, "F1"),
            (F, "F2"),
            (F, "F3"),
            (F, "F4"),
            (F, "F5"),
            (F, "F6"),
            (F, "F7"),
            (F, "F8"),
            (F, "F9"),
            (F, "F10"),
            (F, "F11"),
            (F, "F12"),
            (F, "Delete"),
        ],
    ),
    (
        22.0,
        27.0,
        &[
            (31.0, "`"),
            (31.0, "1"),
            (31.0, "2"),
            (31.0, "3"),
            (31.0, "4"),
            (31.0, "5"),
            (31.0, "6"),
            (31.0, "7"),
            (31.0, "8"),
            (31.0, "9"),
            (31.0, "0"),
            (31.0, "-"),
            (31.0, "="),
            (65.0, "Backspace"),
        ],
    ),
    (
        52.0,
        27.0,
        &[
            (48.0, "Tab"),
            (31.0, "Q"),
            (31.0, "W"),
            (31.0, "E"),
            (31.0, "R"),
            (31.0, "T"),
            (31.0, "Y"),
            (31.0, "U"),
            (31.0, "I"),
            (31.0, "O"),
            (31.0, "P"),
            (31.0, "["),
            (31.0, "]"),
            (48.0, "\\"),
        ],
    ),
    (
        82.0,
        27.0,
        &[
            (56.5, "Caps"),
            (31.0, "A"),
            (31.0, "S"),
            (31.0, "D"),
            (31.0, "F"),
            (31.0, "G"),
            (31.0, "H"),
            (31.0, "J"),
            (31.0, "K"),
            (31.0, "L"),
            (31.0, ";"),
            (31.0, "'"),
            (73.5, "Enter"),
        ],
    ),
    (
        112.0,
        27.0,
        &[
            (73.5, "Shift"),
            (31.0, "Z"),
            (31.0, "X"),
            (31.0, "C"),
            (31.0, "V"),
            (31.0, "B"),
            (31.0, "N"),
            (31.0, "M"),
            (31.0, ","),
            (31.0, "."),
            (31.0, "/"),
            (90.5, "Shift"),
        ],
    ),
    (
        142.0,
        27.0,
        &[
            (39.5, "Ctrl"),
            (31.0, "Fn"),
            (39.5, "Super"),
            (39.5, "Alt"),
            (175.5, "Space"),
            (31.0, "Alt"),
            (31.0, "Ctrl"),
            (31.0, "←"),
            (31.0, "↑"),
            (31.0, "→"),
        ],
    ),
];

pub(in crate::panes) struct Key {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub name: &'static str,
}

pub(in crate::panes) fn keys() -> Vec<Key> {
    let mut keys = Vec::new();
    for (y, h, row) in ROWS {
        let mut x = 0.0;
        for &(w, name) in row {
            keys.push(Key { x, y, w, h, name });
            x += w + GAP;
        }
    }
    keys
}

/// The key each of a shortcut's caps is on: the first of two with one name.
pub(in crate::panes) fn lit(caps: &[String]) -> Vec<usize> {
    let keys = keys();
    caps.iter()
        .filter_map(|cap| keys.iter().position(|key| key.name == cap))
        .collect()
}

#[derive(Default)]
struct State {
    lit: Vec<usize>,
    /// What the light is set to, and how far into its round the picture is.
    light: Option<Setting>,
    seconds: f64,
}

/// The picture with the keyboard on it.
#[derive(Clone)]
pub(in crate::panes) struct Board {
    pub frame: gtk::Overlay,
    area: gtk::DrawingArea,
    state: Rc<RefCell<State>>,
    drive: motion::Drive,
}

impl Board {
    /// `faint` prints the letters quietly, for a page where what is lit is the point.
    pub fn new(faint: bool) -> Self {
        let frame = live::picture(live::SCENE);
        let area = gtk::DrawingArea::new();
        ui::name(&area, "Picture of the keyboard");
        let state = Rc::new(RefCell::new(State::default()));
        area.set_draw_func({
            let state = state.clone();
            move |_, cr, width, height| {
                draw(cr, width.into(), height.into(), &state.borrow(), faint)
            }
        });
        theme::redraw_on_change(&area);
        frame.add_overlay(&area);
        let drive = motion::Drive::default();
        area.connect_map({
            let (state, drive) = (state.clone(), drive.clone());
            move |area| play(area, &state, &drive)
        });
        area.connect_unmap({
            let drive = drive.clone();
            move |_| drive.stop()
        });
        Self {
            frame,
            area,
            state,
            drive,
        }
    }

    /// Shows the light as `setting` has it, its effect moving while the page is open and motion is on.
    pub fn light(&self, setting: Option<Setting>) {
        {
            let mut state = self.state.borrow_mut();
            state.light = setting;
            state.seconds = 0.0;
        }
        self.drive.stop();
        if self.area.is_mapped() {
            play(&self.area, &self.state, &self.drive);
        }
        self.area.queue_draw();
    }

    /// Lights the keys of a shortcut, or none.
    pub fn show_keys(&self, caps: &[String]) {
        self.state.borrow_mut().lit = lit(caps);
        self.area.queue_draw();
    }
}

/// Runs the effect's frames, if it moves.
fn play(area: &gtk::DrawingArea, state: &Rc<RefCell<State>>, drive: &motion::Drive) {
    let moves = state.borrow().light.is_some_and(|light| {
        matches!(
            light.effect,
            Effect::Breathing | Effect::ColorCycle | Effect::Wave
        )
    });
    if !moves || !motion::enabled() {
        return;
    }
    let (state, weak, began) = (state.clone(), area.downgrade(), Cell::new(None));
    drive.start(area, move |now| {
        if !motion::enabled() {
            return false;
        }
        let first = began.get().unwrap_or(now);
        began.set(Some(first));
        state.borrow_mut().seconds = (now - first) as f64 / 1e6;
        if let Some(area) = weak.upgrade() {
            area.queue_draw();
        }
        true
    });
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let quarter = std::f64::consts::FRAC_PI_2;
    cr.new_path();
    cr.arc(x + w - radius, y + radius, radius, -quarter, 0.0);
    cr.arc(x + w - radius, y + h - radius, radius, 0.0, quarter);
    cr.arc(x + radius, y + h - radius, radius, quarter, 2.0 * quarter);
    cr.arc(x + radius, y + radius, radius, 2.0 * quarter, 3.0 * quarter);
    cr.close_path();
}

fn paint(cr: &cairo::Context, (r, g, b): (f64, f64, f64)) {
    cr.set_source_rgb(r, g, b);
}

/// The accent, paled so that a lit key stands out of the black.
fn glow() -> (f64, f64, f64) {
    let look = theme::look();
    let accent = gdk::RGBA::parse(theme::now(&look.palette.accent)).unwrap_or(gdk::RGBA::WHITE);
    let pale = |part: f32| f64::from(part) * 0.55 + 0.45;
    (
        pale(accent.red()),
        pale(accent.green()),
        pale(accent.blue()),
    )
}

/// What is printed on a key while it isn't lit: letters, figures and signs.
fn printed(name: &str) -> bool {
    name.chars().count() == 1 && !["\\", "←", "↑", "→"].contains(&name)
}

fn write(cr: &cairo::Context, words: &str, key: &Key, bold: bool) {
    let weight = if bold {
        cairo::FontWeight::Bold
    } else {
        cairo::FontWeight::Normal
    };
    cr.select_font_face("Geist Mono", cairo::FontSlant::Normal, weight);
    cr.set_font_size(10.0);
    let Ok(ink) = cr.text_extents(words) else {
        return;
    };
    // Every word sits on one line, a capital's height about the middle of the key.
    cr.move_to(
        key.x + (key.w - ink.x_advance()) / 2.0,
        key.y + key.h / 2.0 + 3.5,
    );
    let _ = cr.show_text(words);
}

fn part(value: u8) -> f64 {
    f64::from(value) / 255.0
}

/// The light spilling out under the case, each zone's below it.
fn halo(cr: &cairo::Context, width: f64, height: f64, shine: &Shine) {
    for (at, zone) in shine.zones.iter().enumerate() {
        let (x, y) = (width * (2.0 * at as f64 + 1.0) / 8.0, height - 14.0);
        let spill = cairo::RadialGradient::new(x, y, 0.0, x, y, 84.0);
        let (r, g, b) = (part(zone.0), part(zone.1), part(zone.2));
        spill.add_color_stop_rgba(0.0, r, g, b, shine.strength);
        spill.add_color_stop_rgba(0.45, r, g, b, shine.strength * 0.6);
        spill.add_color_stop_rgba(1.0, r, g, b, 0.0);
        let _ = cr.set_source(&spill);
        cr.rectangle(x - 84.0, y - 84.0, 168.0, 168.0);
        let _ = cr.fill();
    }
}

/// The light between the keys: the four zones left to right, dying away into the edge of the case.
fn under(cr: &cairo::Context, width: f64, height: f64, shine: &Shine) {
    let across = cairo::LinearGradient::new(0.0, 0.0, width, 0.0);
    for (at, zone) in shine.zones.iter().enumerate() {
        let start = at as f64 / 4.0;
        for offset in [start + 0.04, start + 0.21] {
            across.add_color_stop_rgba(
                offset,
                part(zone.0),
                part(zone.1),
                part(zone.2),
                shine.strength,
            );
        }
    }
    rounded(cr, 4.0, 4.0, width - 8.0, height - 8.0, 9.0);
    let _ = cr.set_source(&across);
    let _ = cr.fill();
    for (inset, alpha) in [(5.0, 0.55), (7.0, 0.3), (9.0, 0.15)] {
        rounded(
            cr,
            inset,
            inset,
            width - 2.0 * inset,
            height - 2.0 * inset,
            8.0,
        );
        cr.set_source_rgba(CASE.0, CASE.1, CASE.2, alpha);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
    }
}

fn draw(cr: &cairo::Context, width: f64, height: f64, state: &State, faint: bool) {
    let (left, top, right, bottom) = EDGE;
    let (case_w, case_h) = (SIZE.0 + left + right, SIZE.1 + top + bottom);
    // A window narrower than the keyboard shows all of it, smaller.
    let scale = ((width - 24.0) / case_w).min(1.0);
    cr.translate(
        (width - case_w * scale) / 2.0,
        (height - case_h * scale) / 2.0,
    );
    cr.scale(scale, scale);
    let shine = state
        .light
        .and_then(|setting| light::shine(&setting, state.seconds));
    if let Some(shine) = &shine {
        halo(cr, case_w, case_h, shine);
    }
    rounded(cr, 0.0, 0.0, case_w, case_h, 12.0);
    paint(cr, CASE);
    let _ = cr.fill();
    if let Some(shine) = &shine {
        under(cr, case_w, case_h, shine);
    }
    let faint = faint && shine.is_none();
    cr.translate(left, top);
    let glow = glow();
    for (at, key) in keys().iter().enumerate() {
        let lit = state.lit.contains(&at);
        rounded(cr, key.x, key.y, key.w, key.h, 4.0);
        paint(cr, if lit { glow } else { KEY });
        let _ = cr.fill();
        if lit {
            paint(cr, CASE);
            write(cr, key.name, key, true);
        } else if printed(key.name) {
            paint(cr, if faint { FAINT } else { PRINT });
            write(cr, key.name, key, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use autark_common::shortcuts;

    use super::*;

    #[test]
    fn every_row_of_keys_fills_the_board_with_the_same_gap() {
        let keys = keys();
        let rows: Vec<f64> = keys
            .iter()
            .filter(|key| key.x == 0.0)
            .map(|key| key.y)
            .collect();
        assert_eq!(rows.len(), 6);
        for y in rows {
            let row: Vec<&Key> = keys.iter().filter(|key| key.y == y).collect();
            for pair in row.windows(2) {
                let gap = pair[1].x - (pair[0].x + pair[0].w);
                assert!(
                    (gap - GAP).abs() < 0.01,
                    "{} and {}",
                    pair[0].name,
                    pair[1].name
                );
            }
            let last = row[row.len() - 1];
            assert!((last.x + last.w - SIZE.0).abs() < 0.01, "{}", last.name);
            assert!(y + last.h <= SIZE.1);
        }
    }

    #[test]
    fn a_shortcut_lights_one_key_for_each_of_its_caps() {
        let names = |combo: &str| -> Vec<&str> {
            let keys = keys();
            lit(&shortcuts::caps(combo))
                .into_iter()
                .map(|at| keys[at].name)
                .collect()
        };
        assert_eq!(names("<super> KEY_E"), ["Super", "E"]);
        assert_eq!(names("<ctrl> <alt> KEY_T"), ["Ctrl", "Alt", "T"]);
        assert_eq!(names("<super> KEY_SPACE"), ["Super", "Space"]);
        assert_eq!(names("<alt> KEY_F4"), ["Alt", "F4"]);
        // The left one of two.
        assert_eq!(lit(&["Shift".to_owned()]).len(), 1);
        assert_eq!(keys()[lit(&["Shift".to_owned()])[0]].x, 0.0);
        // A media key has no place on the board.
        assert_eq!(names("KEY_VOLUMEUP"), Vec::<&str>::new());
    }
}
