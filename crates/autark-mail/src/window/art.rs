//! The drawings Mail's pages share: envelopes, and the line from you to an account. All are drawn in code, in the
//! palette of the moment, and stand still: nothing here ticks. A page that moves one (a flap folding, a light on its
//! way) calls its `set` from its own `kit::animate`.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::rc::Rc;

use autark_common::kit;
use autark_common::theme::{self, Palette};
use gtk::cairo::{Context, LinearGradient};
use gtk::prelude::*;
use gtk::{gdk, pango};

/// The signs of an account and of a place where one can be added, on 24 units.
pub const ACCOUNT: &str = "M5 5.5L19 5.5A2 2 0 0 1 21 7.5L21 16.5A2 2 0 0 1 19 18.5L5 18.5A2 2 0 0 1 3 16.5L3 7.5A2 2 0 0 1 5 5.5ZM3.8 7.2L12 13L20.2 7.2";
pub const PLUS: &str = "M12 5L12 19M5 12L19 12";

/// The shades of a letter's paper, lit from above: its top, its foot and the point of its flap. As a sheet of paper,
/// it keeps them in the light and the dark look; at night it is only dimmer.
const DAY: [&str; 3] = ["#FFFFFF", "#EDF1EF", "#E6ECE9"];
const NIGHT: [&str; 3] = ["#DCE5E6", "#AEBCC2", "#9DADB4"];
/// The inside of a flap that stands open, at its point.
const FLAP_INSIDE: &str = "#DDE5E1";
const SHADOW: &str = "#0A141A";

/// A soft shadow: how far down it falls, how far it spreads and how dark it is.
#[derive(Clone, Copy)]
struct Shade(f64, f64, f64);

const LIFT: Shade = Shade(10.0, 24.0, 0.2);
const HIGH: Shade = Shade(22.0, 44.0, 0.28);
const FRONT: Shade = Shade(4.0, 14.0, 0.2);

fn rgba(colour: &str) -> gdk::RGBA {
    gdk::RGBA::parse(theme::now(colour)).unwrap_or(gdk::RGBA::TRANSPARENT)
}

/// Sets a token's colour, `alpha` times as strong as it is.
fn ink(cr: &Context, colour: &str, alpha: f64) {
    let colour = rgba(colour);
    cr.set_source_rgba(
        colour.red().into(),
        colour.green().into(),
        colour.blue().into(),
        f64::from(colour.alpha()) * alpha,
    );
}

/// Fills the current path, shaded from `top` at height `from` to `foot` at height `to`.
fn shaded(cr: &Context, (from, to): (f64, f64), top: &str, foot: &str) {
    let gradient = LinearGradient::new(0.0, from, 0.0, to);
    for (at, colour) in [(0.0, top), (1.0, foot)] {
        let colour = rgba(colour);
        gradient.add_color_stop_rgb(
            at,
            colour.red().into(),
            colour.green().into(),
            colour.blue().into(),
        );
    }
    if cr.set_source(&gradient).is_ok() {
        let _ = cr.fill();
    }
}

fn rounded(cr: &Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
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
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

/// The shadow under a rounded box `width` by `height` at the origin (a disc, when the radius is half of it): cairo
/// has no blur, so it is laid down in thin coats, each a little wider.
fn shadow(cr: &Context, width: f64, height: f64, radius: f64, Shade(down, spread, dark): Shade) {
    const COATS: u32 = 8;
    for coat in 0..COATS {
        let out = spread * (f64::from(coat) / f64::from(COATS - 1) - 0.5);
        let radius = (radius + out).max(0.0);
        rounded(
            cr,
            -out,
            down - out,
            width + 2.0 * out,
            height + 2.0 * out,
            radius,
        );
        ink(cr, SHADOW, dark / f64::from(COATS));
        let _ = cr.fill();
    }
}

/// How high a closed envelope `width` across is.
pub fn envelope_height(width: i32) -> i32 {
    ((f64::from(width) * 0.33).round() as i32 * 2).max(2)
}

/// How far above its envelope an open flap stands.
pub fn flap_height(width: i32) -> i32 {
    (f64::from(envelope_height(width)) * 0.28).round() as i32 * 2
}

/// How a letter lies.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    /// Degrees it is turned, about its middle.
    pub tilt: f64,
    /// Held high above the page, with a deeper shadow.
    pub high: bool,
    /// The flap, from 0 (closed, under the sender's face) to 1 (standing open).
    pub flap: f64,
    /// How much of the sheet is out above the envelope, in px.
    pub up: f64,
}

impl Pose {
    pub fn open() -> Self {
        Self {
            flap: 1.0,
            ..Self::default()
        }
    }

    fn is_open(&self) -> bool {
        self.flap >= 0.5
    }
}

/// An envelope's measures: width and height, and the unit its design was drawn in.
#[derive(Clone, Copy)]
struct Paper {
    width: f64,
    height: f64,
    unit: f64,
}

impl Paper {
    fn new(width: i32) -> Self {
        Self {
            width: width.into(),
            height: envelope_height(width).into(),
            unit: f64::from(width) / 240.0,
        }
    }

    fn corner(&self) -> f64 {
        if self.width > 180.0 { 8.0 } else { 6.0 }
    }

    /// The seal's width: the face sizes there are, the nearest to the envelope's.
    fn seal(&self) -> i32 {
        let wanted = 46.0 * self.unit;
        [24, 26, 32, 36, 44, 56]
            .into_iter()
            .min_by(|a, b| {
                (f64::from(*a) - wanted)
                    .abs()
                    .total_cmp(&(f64::from(*b) - wanted).abs())
            })
            .unwrap_or(24)
    }

    fn ring(&self) -> i32 {
        if self.seal() > 40 { 3 } else { 2 }
    }

    /// The middle of the seal, on the point of the closed flap, as the letter lies.
    fn seal_at(&self, pose: Pose) -> (f64, f64) {
        let down = self.height * 0.58 * (1.0 - 2.0 * pose.flap) - f64::from(self.seal()) * 0.12;
        let (middle, from_middle) = (self.width / 2.0, down - self.height / 2.0);
        let turn = pose.tilt.to_radians();
        (
            middle - from_middle * turn.sin(),
            self.height / 2.0 + from_middle * turn.cos(),
        )
    }

    fn turn(&self, cr: &Context, degrees: f64) {
        cr.translate(self.width / 2.0, self.height / 2.0);
        cr.rotate(degrees.to_radians());
        cr.translate(-self.width / 2.0, -self.height / 2.0);
    }

    /// The flap, hanging from the top edge to its point.
    fn flap(&self, cr: &Context) {
        let (w, s) = (self.width, self.unit);
        let (r, tip) = (8.0 * s, self.height * 0.58);
        cr.new_path();
        cr.move_to(r, 0.0);
        cr.line_to(w - r, 0.0);
        cr.curve_to(w - r * 0.4, 0.0, w, r * 0.6, w - r * 0.35, r * 1.4);
        cr.line_to(w / 2.0 + 14.0 * s, tip - 9.0 * s);
        cr.curve_to(
            w / 2.0 + 5.0 * s,
            tip - 3.0 * s,
            w / 2.0 - 5.0 * s,
            tip - 3.0 * s,
            w / 2.0 - 14.0 * s,
            tip - 9.0 * s,
        );
        cr.line_to(r * 0.35, r * 1.4);
        cr.curve_to(0.0, r * 0.6, r * 0.4, 0.0, r, 0.0);
        cr.close_path();
    }

    /// The flap as far over as `pose` has it: hanging down, edge on, or standing above the envelope.
    fn folded_flap(&self, cr: &Context, pose: Pose) {
        // Never quite nothing: cairo can't scale by it.
        let over = 1.0 - 2.0 * pose.flap.clamp(0.0, 1.0);
        let over = if over.abs() < 0.01 { 0.01 } else { over };
        let _ = cr.save();
        cr.scale(1.0, over);
        self.flap(cr);
        let _ = cr.restore();
    }

    fn folds(&self, cr: &Context, palette: &Palette, night: bool, ends: [(f64, f64); 3]) {
        let [left, middle, right] = ends;
        cr.new_path();
        cr.move_to(left.0, left.1);
        cr.line_to(middle.0, middle.1);
        cr.line_to(right.0, right.1);
        if night {
            ink(cr, &palette.paper_ink2, 0.4);
        } else {
            ink(cr, &palette.paper_fold, 1.0);
        }
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    }
}

/// What of an open letter lies behind its sheet: its shadow, the flap standing up and the inside of the envelope.
fn draw_back(cr: &Context, palette: &Palette, width: i32, pose: Pose) {
    if !pose.is_open() {
        return;
    }
    let paper = Paper::new(width);
    let _ = cr.save();
    paper.turn(cr, pose.tilt);
    let shade = if pose.high { HIGH } else { FRONT };
    shadow(cr, paper.width, paper.height, paper.corner(), shade);
    paper.folded_flap(cr, pose);
    let top = -paper.height * 0.58;
    shaded(cr, (top, 0.0), FLAP_INSIDE, &palette.paper_inside);
    rounded(cr, 0.0, 0.0, paper.width, paper.height, paper.corner());
    ink(cr, &palette.paper_inside, 1.0);
    let _ = cr.fill();
    let _ = cr.restore();
}

/// What lies in front of the sheet: of an open letter the front of the envelope, of a closed one all of it, with the
/// ring its face sits in when it is `sealed`.
fn draw_front(cr: &Context, palette: &Palette, night: bool, width: i32, pose: Pose, sealed: bool) {
    let paper = Paper::new(width);
    let (w, h, s, r) = (paper.width, paper.height, paper.unit, paper.corner());
    let [top, foot, point] = if night { NIGHT } else { DAY };
    let _ = cr.save();
    paper.turn(cr, pose.tilt);
    if pose.is_open() {
        cr.new_path();
        cr.move_to(0.0, 10.0 * s);
        cr.line_to(w / 2.0, h * 0.6);
        cr.line_to(w, 10.0 * s);
        cr.arc(w - r, h - r, r, 0.0, FRAC_PI_2);
        cr.arc(r, h - r, r, FRAC_PI_2, PI);
        cr.close_path();
        shaded(cr, (0.0, h), top, foot);
        let ends = [(3.0, h - 3.0), (w / 2.0, h * 0.6), (w - 3.0, h - 3.0)];
        paper.folds(cr, palette, night, ends);
    } else {
        shadow(cr, w, h, r, if pose.high { HIGH } else { LIFT });
        rounded(cr, 0.0, 0.0, w, h, r);
        shaded(cr, (0.0, h), top, foot);
        for side in [-1.0, 1.0] {
            let from = (w / 2.0 + side * (w / 2.0 - 3.0 * s), h - 3.0 * s);
            let to = (w / 2.0 + side * 12.0 * s, h * 0.5);
            paper.folds(cr, palette, night, [from, to, to]);
        }
        // The flap's own shadow on the paper under it.
        let _ = cr.save();
        cr.translate(0.0, 2.0 * s);
        paper.folded_flap(cr, pose);
        ink(cr, SHADOW, 0.1);
        let _ = cr.fill();
        let _ = cr.restore();
        paper.folded_flap(cr, pose);
        shaded(cr, (0.0, h * 0.58), top, point);
    }
    let _ = cr.restore();
    if sealed && !pose.is_open() {
        let (x, y) = paper.seal_at(pose);
        cr.new_path();
        cr.arc(x, y, f64::from(paper.seal()) / 2.0, 0.0, TAU);
        ink(cr, &palette.paper, 1.0);
        let _ = cr.fill();
    }
}

/// A widget `width` by `height` in the layout, for drawings that spill past it (see `layer`): a shadow, a turned
/// corner, an open flap.
fn spilling(width: i32, height: i32) -> gtk::Overlay {
    let room = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    room.set_size_request(width, height);
    gtk::Overlay::builder()
        .child(&room)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build()
}

/// A drawing over the whole of a `spilling` widget and `pad` px past it; `draw` is given the widget's own corner as
/// its origin.
fn layer(pad: i32, draw: impl Fn(&Context, &theme::Look) + 'static) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |_, cr, _, _| {
        cr.translate(pad.into(), pad.into());
        draw(cr, &theme::look());
    });
    theme::redraw_on_change(&area);
    area
}

/// A letter: an envelope `width` across, closed under its sender's face, or open with its sheet part of the way out.
/// A screen reader passes it by: who it is from is written beside it.
#[derive(Clone)]
pub struct Letter {
    pub widget: gtk::Overlay,
    pose: Rc<Cell<Pose>>,
    layers: [gtk::DrawingArea; 2],
    seal: Option<gtk::Overlay>,
    /// What comes out of it, between the envelope's back and front.
    sheet: Rc<RefCell<Option<gtk::Widget>>>,
}

/// A closed letter, sealed with the face of `from` (initials and colour, as `kit::face` takes them) if there is one.
pub fn envelope(width: i32, from: Option<(&str, usize)>) -> Letter {
    let paper = Paper::new(width);
    let height = envelope_height(width);
    let pad = height.max(48);
    let pose = Rc::new(Cell::new(Pose::default()));
    let widget = spilling(width, height);
    let sealed = from.is_some();
    let back = layer(pad, {
        let pose = pose.clone();
        move |cr, look| draw_back(cr, &look.palette, width, pose.get())
    });
    let front = layer(pad, {
        let pose = pose.clone();
        move |cr, look| draw_front(cr, &look.palette, look.dark, width, pose.get(), sealed)
    });
    let seal = from.map(|(initials, colour)| {
        let face = kit::face(initials, colour, paper.seal() - 2 * paper.ring());
        face.set_can_target(false);
        face
    });
    widget.add_overlay(&back);
    widget.add_overlay(&front);
    if let Some(face) = &seal {
        widget.add_overlay(face);
    }
    let letter = Letter {
        widget,
        pose,
        layers: [back, front],
        seal,
        sheet: Rc::default(),
    };
    let (pose, sheet) = (letter.pose.clone(), letter.sheet.clone());
    let (layers, face) = (letter.layers.clone(), letter.seal.clone());
    letter.widget.connect_get_child_position(move |_, child| {
        // Measured first, as GTK wants of whatever is given a size.
        let _ = child.measure(gtk::Orientation::Horizontal, -1);
        let pose = pose.get();
        if layers.iter().any(|layer| layer == child) {
            let (wide, high) = (width + 2 * pad, height + 2 * pad);
            return Some(gdk::Rectangle::new(-pad, -pad, wide, high));
        }
        if sheet.borrow().as_ref() == Some(child) {
            let edge = (12.0 * paper.unit).round() as i32;
            let up = pose.up.round() as i32;
            let top = (8.0 * paper.unit).round() as i32 - up;
            let high = height + up - (14.0 * paper.unit).round() as i32;
            return Some(gdk::Rectangle::new(edge, top, width - 2 * edge, high));
        }
        // Anything a page lays over the letter is left where the page's own margins put it.
        face.as_ref().filter(|face| *face == child)?;
        let (x, y) = paper.seal_at(pose);
        let size = paper.seal() - 2 * paper.ring();
        let half = f64::from(size) / 2.0;
        let corner = |middle: f64| (middle - half).round() as i32;
        Some(gdk::Rectangle::new(corner(x), corner(y), size, size))
    });
    letter
}

impl Letter {
    /// Lays the letter as `pose` says.
    pub fn set(&self, pose: Pose) {
        self.pose.set(pose);
        if let Some(seal) = &self.seal {
            seal.set_visible(!pose.is_open());
        }
        if let Some(sheet) = self.sheet.borrow().as_ref() {
            sheet.set_visible(pose.is_open());
        }
        self.widget.queue_allocate();
        for layer in &self.layers {
            layer.queue_draw();
        }
    }

    /// Puts `sheet` in the envelope: it shows while the letter is open, as far out as the pose's `up`.
    pub fn put_sheet(&self, sheet: &impl IsA<gtk::Widget>) {
        let sheet = sheet.clone().upcast::<gtk::Widget>();
        sheet.set_visible(self.pose.get().is_open());
        self.widget.add_overlay(&sheet);
        // Over the back, under the front.
        sheet.insert_after(&self.widget, Some(&self.layers[0]));
        *self.sheet.borrow_mut() = Some(sheet);
    }
}

/// Words on a drawing, or under one, centred: `size` px and `weight`, in the window's own ink.
fn words(text: &str, size: i32, weight: pango::Weight) -> gtk::Label {
    let look = pango::AttrList::new();
    look.insert(pango::AttrInt::new_weight(weight));
    look.insert(pango::AttrSize::new_size_absolute(size * pango::SCALE));
    gtk::Label::builder()
        .label(text)
        .attributes(&look)
        .justify(gtk::Justification::Center)
        .wrap(true)
        .build()
}

/// An open, empty envelope `width` across with `text` under it, for a page with nothing to show; what else it offers
/// goes under that, with `append`.
pub fn open_envelope(width: i32, text: &str) -> gtk::Box {
    let letter = envelope(width, None);
    letter.set(Pose::open());
    letter.widget.set_margin_top(flap_height(width));
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.set_halign(gtk::Align::Center);
    page.set_valign(gtk::Align::Center);
    page.append(&letter.widget);
    page.append(&words(text, 14, pango::Weight::Medium));
    page
}

/// The wallpaper's card with `content` on it, as tall as `content` is at the width it is given. The card lies
/// under `content`, not around it: its scene asks for one size, and so would have `content` measured unwrapped.
pub fn on_card(content: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    let card = kit::picture(0);
    let page = gtk::Overlay::new();
    page.set_child(Some(content));
    page.add_overlay(&card);
    card.insert_before(&page, Some(content));
    page
}

/// How the way from you to an account stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// It answers.
    Whole,
    /// It is being reached.
    Dotted,
    /// It can't be reached: broken half way, with a cross.
    Broken,
    /// Nothing goes this way.
    Off,
}

impl Way {
    /// What a screen reader is told of it.
    fn said(self) -> &'static str {
        match self {
            Way::Whole => "connected",
            Way::Dotted => "on its way",
            Way::Broken => "not reached",
            Way::Off => "not connected",
        }
    }
}

/// One way of a line picture, with a light on it: `light` of the way along, when there is one.
#[derive(Clone, Copy, Debug)]
struct Stretch {
    from: (f64, f64),
    to: (f64, f64),
    way: Way,
    light: Option<f64>,
}

fn draw_ways(cr: &Context, palette: &Palette, ways: &[Stretch]) {
    for Stretch {
        from,
        to,
        way,
        light,
    } in ways.iter().copied()
    {
        let along = |part: f64| {
            (
                from.0 + (to.0 - from.0) * part,
                from.1 + (to.1 - from.1) * part,
            )
        };
        let (colour, alpha) = match way {
            Way::Broken => (&palette.danger, 1.0),
            Way::Off => (&palette.text2, 0.6),
            Way::Whole | Way::Dotted => (&palette.accent, 1.0),
        };
        let end = along(if way == Way::Broken { 0.5 } else { 1.0 });
        let _ = cr.save();
        if matches!(way, Way::Dotted | Way::Off) {
            cr.set_dash(&[2.0, 7.0], 0.0);
        }
        cr.new_path();
        cr.move_to(from.0, from.1);
        cr.line_to(end.0, end.1);
        ink(cr, colour, alpha);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        let _ = cr.restore();
        if way == Way::Broken {
            kit::disc(cr, end.0, end.1, 14.0, &palette.danger);
            let _ = cr.save();
            cr.translate(end.0 - 8.0, end.1 - 8.0);
            ink(cr, &palette.on_danger, 1.0);
            kit::stroke(cr, "M6.5 6.5L17.5 17.5M17.5 6.5L6.5 17.5", 16.0);
            let _ = cr.restore();
        } else if let Some(light) = light.filter(|_| way != Way::Off) {
            let (x, y) = along(light.clamp(0.0, 1.0));
            for (radius, strength) in [(9.0, 0.22), (4.0, 1.0)] {
                cr.new_path();
                cr.arc(x, y, radius, 0.0, TAU);
                ink(cr, colour, strength);
                let _ = cr.fill();
            }
        }
    }
}

/// What kind of place a disc on a line picture stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    /// An account.
    On,
    /// One that is shut.
    Off,
    /// One in trouble.
    Bad,
    /// A place where one can be added.
    Slot,
}

fn draw_node(cr: &Context, palette: &Palette, kind: Node, sign: &str, size: i32) {
    let across = f64::from(size);
    let radius = across / 2.0;
    if matches!(kind, Node::On | Node::Bad) {
        shadow(cr, across, across, radius, LIFT);
    }
    cr.new_path();
    if kind == Node::Slot {
        cr.arc(radius, radius, radius - 1.0, 0.0, TAU);
        let _ = cr.save();
        cr.set_dash(&[5.0, 5.0], 0.0);
        cr.set_line_width(1.5);
        ink(cr, &palette.text2, 0.6);
        let _ = cr.stroke();
        let _ = cr.restore();
    } else {
        cr.arc(radius, radius, radius, 0.0, TAU);
        let fill = if kind == Node::Off {
            &palette.control
        } else {
            &palette.surface
        };
        ink(cr, fill, 1.0);
        let _ = cr.fill();
    }
    let colour = match kind {
        Node::On => &palette.text,
        Node::Bad => &palette.danger,
        Node::Off | Node::Slot => &palette.text2,
    };
    let mark = if kind == Node::Slot { 20.0 } else { 24.0 };
    let _ = cr.save();
    cr.translate(radius - mark / 2.0, radius - mark / 2.0);
    ink(cr, colour, 1.0);
    kit::stroke(cr, sign, mark);
    let _ = cr.restore();
}

/// A disc `size` across with `sign` in it, to stand for an account on a line picture; a badge can be laid over it.
pub fn node(kind: Node, sign: &'static str, size: i32) -> gtk::Overlay {
    let pad = 48;
    let widget = spilling(size, size);
    let disc = layer(pad, move |cr, look| {
        draw_node(cr, &look.palette, kind, sign, size)
    });
    widget.add_overlay(&disc);
    widget.connect_get_child_position(move |_, child| {
        let _ = child.measure(gtk::Orientation::Horizontal, -1);
        (child == &disc).then(|| gdk::Rectangle::new(-pad, -pad, size + 2 * pad, size + 2 * pad))
    });
    widget
}

/// Someone or something on a line picture: the middle of it, its drawing (a face, a `node`) and how wide that is,
/// with its name and a second line under it (either may be empty).
pub struct Place {
    pub at: (i32, i32),
    pub drawing: gtk::Widget,
    pub size: i32,
    pub name: String,
    pub under: String,
}

/// How wide the words under a place may be.
const UNDER: i32 = 180;

/// The picture of you and the accounts around you, or of you and whom you write to.
pub struct Line {
    /// More can be put on it: an envelope on its way, a badge.
    pub widget: gtk::Fixed,
    ways: Rc<RefCell<Vec<Stretch>>>,
    drawn: gtk::DrawingArea,
    /// Whom each way goes to.
    names: Vec<String>,
}

/// A line from `you` to each of `ends`, standing as each says with its light, `width` by `height`.
pub fn line(width: i32, height: i32, you: Place, ends: Vec<(Place, Way, Option<f64>)>) -> Line {
    let middle = |place: &Place| (f64::from(place.at.0), f64::from(place.at.1));
    let ways: Rc<RefCell<Vec<Stretch>>> = Rc::new(RefCell::new(
        ends.iter()
            .map(|(place, way, light)| Stretch {
                from: middle(&you),
                to: middle(place),
                way: *way,
                light: *light,
            })
            .collect(),
    ));
    let widget = gtk::Fixed::builder()
        .width_request(width)
        .height_request(height)
        .halign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Img)
        .build();
    let drawn = gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    drawn.set_draw_func({
        let ways = ways.clone();
        move |_, cr, _, _| draw_ways(cr, &theme::look().palette, &ways.borrow())
    });
    theme::redraw_on_change(&drawn);
    widget.put(&drawn, 0.0, 0.0);
    let names = ends.iter().map(|(place, ..)| place.name.clone()).collect();
    for place in std::iter::once(you).chain(ends.into_iter().map(|(place, ..)| place)) {
        let (x, y) = place.at;
        let half = place.size / 2;
        widget.put(&place.drawing, f64::from(x - half), f64::from(y - half));
        let below = gtk::Box::new(gtk::Orientation::Vertical, 2);
        below.set_size_request(UNDER, -1);
        for (text, size, weight) in [
            (&place.name, 12, pango::Weight::Medium),
            (&place.under, 11, pango::Weight::Normal),
        ] {
            if !text.is_empty() {
                let label = words(text, size, weight);
                label.set_wrap(false);
                label.set_ellipsize(pango::EllipsizeMode::End);
                label.set_max_width_chars(1);
                label.set_hexpand(true);
                below.append(&label);
            }
        }
        widget.put(&below, f64::from(x - UNDER / 2), f64::from(y + half + 8));
    }
    let line = Line {
        widget,
        ways,
        drawn,
        names,
    };
    line.describe();
    line
}

impl Line {
    /// Changes how the way to end number `end` stands, and where its light is.
    pub fn set(&self, end: usize, way: Way, light: Option<f64>) {
        if let Some(stretch) = self.ways.borrow_mut().get_mut(end) {
            stretch.way = way;
            stretch.light = light;
        }
        self.drawn.queue_draw();
        self.describe();
    }

    fn describe(&self) {
        let said: Vec<String> = (self.names.iter())
            .zip(self.ways.borrow().iter())
            .map(|(name, stretch)| format!("{name}: {}", stretch.way.said()))
            .collect();
        self.widget
            .update_property(&[gtk::accessible::Property::Label(&said.join(", "))]);
    }
}

#[cfg(test)]
mod tests {
    use gtk::cairo::{Format, ImageSurface};
    use gtk::glib;

    use super::*;

    fn palette() -> Palette {
        Palette::frost(false, "#2C6049", false, false)
    }

    /// A surface with `draw` on it, its origin `at` px in from the top left.
    fn drawn(width: i32, height: i32, at: f64, draw: impl FnOnce(&Context)) -> ImageSurface {
        let surface = ImageSurface::create(Format::ARgb32, width, height).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            cr.translate(at, at);
            draw(&cr);
        }
        surface
    }

    /// Red, green, blue and alpha at `x`, `y`.
    fn pixel(surface: &mut ImageSurface, x: i32, y: i32) -> [u8; 4] {
        let stride = surface.stride();
        let data = surface.data().unwrap();
        let at = (y * stride + x * 4) as usize;
        // Blue first.
        [data[at + 2], data[at + 1], data[at], data[at + 3]]
    }

    fn solid(colour: &str) -> [u8; 4] {
        let colour = rgba(colour);
        [colour.red(), colour.green(), colour.blue(), 1.0].map(|c| (c * 255.0).round() as u8)
    }

    #[test]
    fn a_closed_letter_is_paper_under_the_ring_of_its_seal() {
        let palette = palette();
        let letter = |night, pose, sealed| {
            drawn(360, 280, 60.0, |cr| {
                draw_back(cr, &palette, 240, pose);
                draw_front(cr, &palette, night, 240, pose, sealed);
            })
        };
        let mut day = letter(false, Pose::default(), true);
        let mut night = letter(true, Pose::default(), true);
        // High on the flap, then the ring the face sits in, then above the envelope.
        let flap = pixel(&mut day, 180, 80);
        assert!(flap[3] == 255 && flap[0] > 230, "{flap:?}");
        assert!(pixel(&mut night, 180, 80)[0] < flap[0], "dimmer at night");
        let (x, y) = Paper::new(240).seal_at(Pose::default());
        assert_eq!(
            pixel(&mut day, 60 + x as i32, 60 + y as i32),
            solid(&palette.paper)
        );
        assert_eq!(pixel(&mut day, 180, 20)[3], 0, "nothing above it");
        // Turned, a corner rises out of the box it lies in.
        let turned = Pose {
            tilt: 9.0,
            high: true,
            ..Pose::default()
        };
        assert_eq!(pixel(&mut letter(false, turned, false), 80, 50)[3], 255);
        assert_eq!(pixel(&mut day, 80, 50)[3], 0);
    }

    #[test]
    fn an_open_letter_shows_its_inside_under_a_standing_flap() {
        let palette = palette();
        let mut open = drawn(360, 320, 100.0, |cr| {
            draw_back(cr, &palette, 240, Pose::open());
            draw_front(cr, &palette, false, 240, Pose::open(), true);
        });
        assert_eq!(pixel(&mut open, 220, 130), solid(&palette.paper_inside));
        assert_eq!(pixel(&mut open, 220, 60)[3], 255, "the flap stands above");
        assert!(pixel(&mut open, 220, 240)[0] > 230, "the front");
        // Edge on, half way over, it is neither: and cairo still draws.
        let half = Pose {
            flap: 0.5,
            ..Pose::default()
        };
        let mut edge = drawn(360, 320, 100.0, |cr| {
            draw_back(cr, &palette, 240, half);
            draw_front(cr, &palette, false, 240, half, false);
            assert!(cr.status().is_ok());
        });
        assert_eq!(pixel(&mut edge, 220, 60)[3], 0);
        assert_eq!(envelope_height(240), 158);
        assert_eq!(flap_height(240), 88);
    }

    #[test]
    fn the_way_is_whole_dotted_broken_or_off() {
        let palette = palette();
        let way = |way, light| {
            let stretch = Stretch {
                from: (10.0, 20.0),
                to: (190.0, 20.0),
                way,
                light,
            };
            drawn(200, 40, 0.0, |cr| draw_ways(cr, &palette, &[stretch]))
        };
        // How much of the row the line runs along is painted.
        let painted = |surface: &mut ImageSurface, from: i32, to: i32| {
            (from..to).filter(|x| pixel(surface, *x, 20)[3] > 0).count() as i32
        };
        let mut whole = way(Way::Whole, None);
        assert_eq!(painted(&mut whole, 12, 188), 176);
        assert_eq!(pixel(&mut whole, 60, 20), solid(&palette.accent));
        let dots = painted(&mut way(Way::Dotted, None), 12, 188);
        assert!((20..80).contains(&dots), "{dots}");
        let mut broken = way(Way::Broken, Some(0.2));
        assert_eq!(pixel(&mut broken, 100, 10), solid(&palette.danger));
        assert_eq!(painted(&mut broken, 130, 188), 0, "nothing past the cross");
        assert_eq!(pixel(&mut broken, 46, 13)[3], 0, "no light");
        let mut off = way(Way::Off, Some(0.2));
        assert!(painted(&mut off, 12, 188) < 80);
        assert_eq!(pixel(&mut off, 46, 13)[3], 0, "no light");
        assert_eq!(
            pixel(&mut way(Way::Whole, Some(0.5)), 100, 17),
            solid(&palette.accent)
        );
    }

    #[test]
    fn each_kind_of_account_disc_draws() {
        let palette = palette();
        for kind in [Node::On, Node::Off, Node::Bad, Node::Slot] {
            let mut disc = drawn(160, 160, 48.0, |cr| {
                draw_node(cr, &palette, kind, ACCOUNT, 64);
                assert!(cr.status().is_ok());
            });
            let painted = (48..112).any(|x| pixel(&mut disc, x, 80)[3] > 0);
            assert!(painted, "{kind:?}");
            // Only an account that can be reached is lifted off the page.
            let shaded = pixel(&mut disc, 80, 118)[3] > 0;
            assert_eq!(shaded, matches!(kind, Node::On | Node::Bad), "{kind:?}");
        }
    }

    /// Lets GTK run for `millis`.
    fn spin(millis: u64) {
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + std::time::Duration::from_millis(millis);
        while std::time::Instant::now() < end {
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    #[ignore = "needs a private display"]
    fn the_drawings_show_and_stand_still() {
        gtk::init().expect("a display");
        let place = |at, drawing: gtk::Widget, name: &str| Place {
            at,
            drawing,
            size: 64,
            name: name.to_owned(),
            under: String::new(),
        };
        let you = place((88, 74), kit::face("AR", 0, 64).upcast(), "You");
        let google = place((400, 74), node(Node::Bad, ACCOUNT, 64).upcast(), "Google");
        let picture = line(480, 176, you, vec![(google, Way::Broken, None)]);
        let letter = envelope(240, Some(("LB", 3)));
        letter.put_sheet(&gtk::Label::new(Some("Saturday dinner?")));
        let page = gtk::Box::new(gtk::Orientation::Vertical, 24);
        page.append(&picture.widget);
        page.append(&letter.widget);
        page.append(&open_envelope(200, "No messages here."));
        let window = gtk::Window::builder().child(&page).build();
        window.present();
        spin(700);
        assert_eq!((letter.widget.width(), letter.widget.height()), (240, 158));
        picture.set(0, Way::Dotted, Some(0.4));
        letter.set(Pose {
            up: 60.0,
            ..Pose::open()
        });
        spin(700);
        // With nothing moving, the window asks for no more frames.
        let frames = Rc::new(Cell::new(0));
        let counted = frames.clone();
        let clock = window.frame_clock().expect("a shown window");
        let listening = clock.connect_update(move |_| counted.set(counted.get() + 1));
        spin(500);
        clock.disconnect(listening);
        assert_eq!(frames.get(), 0);
        window.close();
    }
}
