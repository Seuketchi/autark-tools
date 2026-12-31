//! The way traffic goes, drawn on a page's picture: a disc for this laptop, for what it goes through and for where it
//! ends, with their words under them, and the legs between. A leg is plain, sealed in a tunnel, waiting or not reached.
//! A tunnel's disc slides in, its seal draws outwards, and while it is waited for or up something runs along the legs.
//! Nothing moves while the page is hidden or motion is reduced.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use autark_common::{motion, theme};
use gtk::prelude::*;
use gtk::{gdk, pango};

use super::live;
use crate::icon;

/// The design's signs, on 24 units.
pub const LAPTOP: &str = "M6.2 5L17.8 5A1.2 1.2 0 0 1 19 6.2L19 14.3A1.2 1.2 0 0 1 17.8 15.5L6.2 15.5A1.2 1.2 0 0 1 5 14.3L5 6.2A1.2 1.2 0 0 1 6.2 5ZM2.5 19L21.5 19";
pub const ROUTER: &str = "M4.5 13L19.5 13A1.5 1.5 0 0 1 21 14.5L21 18.5A1.5 1.5 0 0 1 19.5 20L4.5 20A1.5 1.5 0 0 1 3 18.5L3 14.5A1.5 1.5 0 0 1 4.5 13ZM7 16.5L7.01 16.5M11 16.5L11.01 16.5M16 13L16 8.5M12.5 6A5 5 0 0 1 19.5 6";
pub const SHIELD: &str =
    "M12 3L20 6L20 12C20 17 16.5 20 12 21C7.5 20 4 17 4 12L4 6ZM8.5 12L11 14.5L15.5 9.5";
pub const GLOBE: &str = "M3.5 12A8.5 8.5 0 1 1 20.5 12A8.5 8.5 0 1 1 3.5 12ZM3.5 12L20.5 12M12 3.5C7.4 8 7.4 16 12 20.5C16.6 16 16.6 8 12 3.5Z";

/// From the picture's side to the middle of the first and last disc, the height of their middles, their radius, and
/// where the words under them start.
const MARGIN: f64 = 60.0;
const MIDDLE: f64 = 72.0;
const RADIUS: f64 = 28.0;
const WORDS: i32 = 108;

/// Seconds for a new disc to take its place, and for a tunnel to draw.
const SLIDE: f64 = 0.3;
const DRAW: f64 = 0.4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub said: Option<String>,
    pub glyph: &'static str,
    /// On the accent: this laptop, and a tunnel that is up.
    pub filled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leg {
    Plain,
    Sealed,
    Waiting,
    Unreached,
}

/// The discs from left to right, and the legs between them: one fewer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chain {
    pub nodes: Vec<Node>,
    pub legs: Vec<Leg>,
}

impl Chain {
    /// Whether something runs along the legs.
    pub fn alive(&self) -> bool {
        self.legs
            .iter()
            .any(|leg| matches!(leg, Leg::Sealed | Leg::Waiting))
    }

    /// Where the disc at `index` stands on a picture `width` wide.
    fn place(&self, index: usize, width: f64) -> f64 {
        match self.nodes.len() {
            0 | 1 => width / 2.0,
            count => MARGIN + index as f64 * (width - 2.0 * MARGIN) / (count - 1) as f64,
        }
    }
}

struct Shown {
    now: Chain,
    /// What was shown before the last change, and when that was: none for the first chain.
    before: Chain,
    since: Option<Instant>,
    born: Instant,
}

impl Shown {
    /// How far along a change that takes `seconds` is, from 0 to 1.
    fn along(&self, seconds: f64) -> f64 {
        match self.since {
            Some(since) if motion::enabled() => (since.elapsed().as_secs_f64() / seconds).min(1.0),
            _ => 1.0,
        }
    }

    /// Where each disc is now, and how much of it shows: one that wasn't there slides in from between its neighbours.
    fn places(&self, width: f64) -> Vec<(f64, f64)> {
        let t = self.along(SLIDE);
        let eased = t * t * (3.0 - 2.0 * t);
        let was = |node: &Node| {
            self.before
                .nodes
                .iter()
                .position(|old| old.glyph == node.glyph)
                .map(|index| self.before.place(index, width))
        };
        self.now
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let to = self.now.place(index, width);
                if eased >= 1.0 {
                    return (to, 1.0);
                }
                match was(node) {
                    Some(from) => (from + (to - from) * eased, 1.0),
                    None => (to, eased),
                }
            })
            .collect()
    }

    fn moving(&self) -> bool {
        self.along(DRAW) < 1.0 || self.now.alive()
    }
}

/// A page's picture of a [`Chain`].
#[derive(Clone)]
pub struct Picture {
    pub frame: gtk::Overlay,
    area: gtk::DrawingArea,
    words: Rc<RefCell<Vec<gtk::Box>>>,
    shown: Rc<RefCell<Shown>>,
    drive: motion::Drive,
}

impl Picture {
    pub fn new() -> Picture {
        let frame = live::picture(live::LINE);
        let area = gtk::DrawingArea::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        theme::redraw_on_change(&area);
        frame.add_overlay(&area);
        let shown = Rc::new(RefCell::new(Shown {
            now: Chain::default(),
            before: Chain::default(),
            since: None,
            born: Instant::now(),
        }));
        let words: Rc<RefCell<Vec<gtk::Box>>> = Rc::default();
        area.set_draw_func({
            let shown = shown.clone();
            move |_, cr, width, _| draw(cr, &shown.borrow(), width.into())
        });
        // Each disc's words stand under it, however wide the picture is.
        frame.connect_get_child_position({
            let (shown, words) = (shown.clone(), words.clone());
            move |frame, child| {
                let index = words
                    .borrow()
                    .iter()
                    .position(|words| words.upcast_ref::<gtk::Widget>() == child)?;
                let shown = shown.borrow();
                let width = f64::from(frame.width());
                let (middle, _) = *shown.places(width).get(index)?;
                let room = match shown.now.nodes.len() {
                    0 | 1 => width,
                    count => (width - 2.0 * MARGIN) / (count - 1) as f64,
                };
                let room = room.min(2.0 * MARGIN) as i32 - 4;
                let wide = child.measure(gtk::Orientation::Horizontal, -1).1.min(room);
                let high = child.measure(gtk::Orientation::Vertical, wide).1;
                Some(gdk::Rectangle::new(
                    middle as i32 - wide / 2,
                    WORDS,
                    wide,
                    high,
                ))
            }
        });
        let picture = Picture {
            frame,
            area,
            words,
            shown,
            drive: motion::Drive::default(),
        };
        // The handlers hold nothing that holds the area.
        let (shown, drive, frame) = (
            picture.shown.clone(),
            picture.drive.clone(),
            picture.frame.downgrade(),
        );
        picture
            .area
            .connect_map(move |area| go(area, &frame, &shown, &drive));
        let drive = picture.drive.clone();
        picture.area.connect_unmap(move |_| drive.stop());
        picture
    }

    pub fn show(&self, chain: Chain) {
        {
            let mut shown = self.shown.borrow_mut();
            if shown.now == chain {
                return;
            }
            shown.since = (!shown.now.nodes.is_empty()).then(Instant::now);
            shown.before = std::mem::replace(&mut shown.now, chain);
        }
        let mut words = self.words.borrow().clone();
        for old in words.drain(..) {
            self.frame.remove_overlay(&old);
        }
        for node in &self.shown.borrow().now.nodes {
            let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
            for (class, text) in [
                ("chain-name", Some(&node.name)),
                ("chain-said", node.said.as_ref()),
            ] {
                let Some(text) = text else {
                    continue;
                };
                let label = gtk::Label::new(Some(text));
                label.add_css_class(class);
                label.set_ellipsize(pango::EllipsizeMode::End);
                column.append(&label);
            }
            words.push(column);
        }
        // Known before they are added, so each is placed as it comes.
        self.words.replace(words.clone());
        for column in &words {
            self.frame.add_overlay(column);
        }
        self.area.queue_draw();
        self.drive.stop();
        if self.area.is_mapped() {
            go(
                &self.area,
                &self.frame.downgrade(),
                &self.shown,
                &self.drive,
            );
        }
    }
}

/// Redraws on each frame for as long as something moves.
fn go(
    area: &gtk::DrawingArea,
    frame: &gtk::glib::WeakRef<gtk::Overlay>,
    shown: &Rc<RefCell<Shown>>,
    drive: &motion::Drive,
) {
    if !motion::enabled() || !shown.borrow().moving() {
        return;
    }
    let (weak, frame, shown) = (area.downgrade(), frame.clone(), shown.clone());
    // One more frame after the slide ends, to set the words where they stay.
    let mut sliding = true;
    drive.start(area, move |_| {
        let (Some(area), true) = (weak.upgrade(), motion::enabled()) else {
            return false;
        };
        let shown = shown.borrow();
        if sliding && let Some(frame) = frame.upgrade() {
            frame.queue_allocate();
        }
        sliding = shown.along(SLIDE) < 1.0;
        area.queue_draw();
        shown.moving()
    });
}

fn draw(cr: &gtk::cairo::Context, shown: &Shown, width: f64) {
    let look = theme::look();
    let palette = &look.palette;
    let places = shown.places(width);
    let running = motion::enabled() && shown.now.alive();
    let seconds = if running {
        shown.born.elapsed().as_secs_f64()
    } else {
        0.0
    };
    // A tunnel that has just sealed draws from the laptop outwards, leg by leg.
    let fresh: Vec<usize> = (0..shown.now.legs.len())
        .filter(|&leg| {
            shown.now.legs[leg] == Leg::Sealed && shown.before.legs.get(leg) != Some(&Leg::Sealed)
        })
        .collect();
    let left = 1.0 - shown.along(DRAW);
    let drawn = (1.0 - left * left * left) * fresh.len() as f64;

    for (index, leg) in shown.now.legs.iter().enumerate() {
        let (Some(&(from, _)), Some(&(to, _))) = (places.get(index), places.get(index + 1)) else {
            continue;
        };
        let (start, end) = (from + RADIUS, to - RADIUS);
        match leg {
            Leg::Plain | Leg::Sealed => {
                let mut end = end;
                if *leg == Leg::Sealed {
                    if let Some(turn) = fresh.iter().position(|&fresh| fresh == index) {
                        end = start + (end - start) * (drawn - turn as f64).clamp(0.0, 1.0);
                    }
                    if end - start > 19.0 {
                        theme::set_source(cr, &palette.accent, 0.18);
                        cr.set_line_width(18.0);
                        cr.set_line_cap(gtk::cairo::LineCap::Round);
                        cr.move_to(start + 10.0, MIDDLE);
                        cr.line_to(end - 10.0, MIDDLE);
                        let _ = cr.stroke();
                    }
                }
                let (start, end) = (start + 9.0, end - 9.0);
                if end <= start {
                    continue;
                }
                theme::set_source(cr, &palette.accent, 1.0);
                cr.set_line_width(2.5);
                cr.set_line_cap(gtk::cairo::LineCap::Round);
                cr.move_to(start, MIDDLE);
                cr.line_to(end, MIDDLE);
                let _ = cr.stroke();
                // Halfway along when still, and once along every three seconds.
                let along = (0.5 + seconds / 3.0).fract();
                live::disc(
                    cr,
                    start + (end - start) * along,
                    MIDDLE,
                    4.5,
                    &palette.accent,
                );
            }
            Leg::Waiting | Leg::Unreached => {
                let waiting = *leg == Leg::Waiting;
                let colour = if waiting {
                    &palette.sys_blue
                } else {
                    &palette.text2
                };
                // The bright dot steps on every 240 ms.
                let step = (seconds / 0.24) as usize;
                let mut at = start + 9.0;
                let mut dot = 0;
                while at <= end - 9.0 {
                    let bright = waiting && (dot + 4 - step % 4).is_multiple_of(4);
                    theme::set_source(cr, colour, if bright { 1.0 } else { 0.45 });
                    cr.new_path();
                    cr.arc(at, MIDDLE, 2.25, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                    at += 11.0;
                    dot += 1;
                }
            }
        }
    }

    for (node, &(middle, seen)) in shown.now.nodes.iter().zip(&places) {
        cr.push_group();
        // A soft shadow, in two rings.
        theme::set_source(cr, &palette.shadow, 0.04);
        for (drop, spread) in [(3.0, 1.0), (5.0, 3.0)] {
            cr.new_path();
            cr.arc(
                middle,
                MIDDLE + drop,
                RADIUS + spread,
                0.0,
                std::f64::consts::TAU,
            );
            let _ = cr.fill();
        }
        let ink = if node.filled {
            live::disc(cr, middle, MIDDLE, RADIUS, &palette.accent);
            &palette.on_accent
        } else {
            live::bubble(cr, middle, MIDDLE, RADIUS);
            &palette.text
        };
        cr.save().ok();
        cr.translate(middle - 12.0, MIDDLE - 12.0);
        theme::set_source(cr, ink, 1.0);
        cr.new_path();
        icon::stroke(cr, node.glyph, 24.0);
        cr.restore().ok();
        let _ = cr.pop_group_to_source();
        let _ = cr.paint_with_alpha(seen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(glyph: &'static str) -> Node {
        Node {
            name: String::new(),
            said: None,
            glyph,
            filled: false,
        }
    }

    #[test]
    fn discs_stand_evenly_between_the_margins() {
        let chain = Chain {
            nodes: vec![node(LAPTOP), node(ROUTER), node(SHIELD), node(GLOBE)],
            legs: vec![Leg::Plain; 3],
        };
        let at: Vec<f64> = (0..4).map(|i| chain.place(i, 620.0).round()).collect();
        assert_eq!(at, [60.0, 227.0, 393.0, 560.0]);
    }

    #[test]
    fn something_runs_only_along_a_tunnel_or_to_one() {
        let chain = |legs: &[Leg]| Chain {
            nodes: Vec::new(),
            legs: legs.to_vec(),
        };
        assert!(!chain(&[Leg::Plain, Leg::Plain]).alive());
        assert!(!chain(&[Leg::Unreached]).alive());
        assert!(chain(&[Leg::Plain, Leg::Waiting, Leg::Unreached]).alive());
        assert!(chain(&[Leg::Sealed, Leg::Sealed, Leg::Plain]).alive());
    }
}
