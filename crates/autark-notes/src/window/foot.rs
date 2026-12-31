//! The foot of a note, as a picture: the notes that link here on the left, the notes it links to on the right, and
//! the note between them. It is one fixed height, or one line when folded.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use autark_common::{kit, motion, theme};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use super::Notes;
use crate::colours;
use crate::paper;
use crate::vault::Vault;

/// The picture's height, open and folded.
const HIGH: i32 = 168;
const FOLDED: i32 = 44;
/// The middle of the note's disc, from the top.
const MIDDLE: i32 = 94;
const PILL: i32 = 26;
/// How many names a side shows; with more, the last place says how many are left.
const ROWS: usize = 4;
/// How long a new link takes to arrive, and its line to run, in milliseconds.
const ARRIVES: f64 = 700.0;
const RUNS: f64 = 300.0;
/// When its name starts to show, and how far short of its place it starts.
const NAMED: f64 = 120.0;
const SHORT: f64 = 10.0;
/// A pointer's rest on a name before the note is shown.
const REST: std::time::Duration = std::time::Duration::from_millis(400);
const PAGE: &str =
    "M6 3.5L14 3.5L18.5 8L18.5 20.5L6 20.5ZM14 3.5L14 8L18.5 8M9 12L15.5 12M9 15.5L15.5 15.5";

/// The foot's widgets.
pub(super) struct State {
    pub(super) footer: gtk::Box,
    picture: gtk::Overlay,
    lines: gtk::DrawingArea,
    from: gtk::Label,
    to: gtk::Label,
    none_from: gtk::Label,
    none_to: gtk::Label,
    fold: gtk::Button,
    /// Where each thing on the picture goes, and what the lines are drawn from.
    scene: Rc<RefCell<Scene>>,
    /// What it was last built from, so that a save that changes no link leaves it be.
    shown: RefCell<Option<Key>>,
    arriving: motion::Drive,
    resting: Rc<RefCell<Option<glib::SourceId>>>,
    peeking: Rc<RefCell<Option<gtk::Popover>>>,
    wired: Cell<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Side {
    From,
    To,
}

#[derive(Clone, Copy)]
enum Spot {
    Head(Side),
    None(Side),
    Fold,
    /// A name: its side, its row, and how many rows that side has.
    Name(Side, usize, usize),
}

#[derive(Default)]
struct Scene {
    placed: Vec<(gtk::Widget, Spot)>,
    from: usize,
    to: usize,
    folded: bool,
    /// The name the pointer is on.
    lit: Option<(Side, usize)>,
    /// The rows on the right that have just been linked, how long ago, and how far their names still are from their
    /// places.
    new: Vec<usize>,
    age: f64,
    short: f64,
}

/// A note at one end of a line. Without a path it is not made yet.
#[derive(Clone, PartialEq)]
struct Link {
    path: Option<String>,
    name: String,
    colour: &'static str,
}

#[derive(Clone, PartialEq)]
struct Key {
    note: String,
    from: Vec<Link>,
    to: Vec<Link>,
    folded: bool,
}

impl State {
    pub(super) fn new() -> Self {
        let picture = kit::picture(HIGH);
        let lines = gtk::DrawingArea::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .can_target(false)
            .build();
        theme::redraw_on_change(&lines);
        picture.add_overlay(&lines);
        let from = words("foot-head");
        let to = words("foot-head");
        from.set_wrap(false);
        to.set_wrap(false);
        let none_from = words("foot-none");
        none_from.set_label("No other note links here yet");
        let none_to = words("foot-none");
        none_to.set_label("Type [[ to link to a note");
        let fold = gtk::Button::new();
        fold.add_css_class("foot-fold");
        for widget in [
            from.upcast_ref::<gtk::Widget>(),
            to.upcast_ref(),
            none_from.upcast_ref(),
            none_to.upcast_ref(),
            fold.upcast_ref(),
        ] {
            picture.add_overlay(widget);
        }
        let footer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        footer.add_css_class("backlinks");
        footer.append(&picture);

        let scene = Rc::new(RefCell::new(Scene::default()));
        let placed = scene.clone();
        picture.connect_get_child_position(move |picture, child| {
            let scene = placed.borrow();
            let spot = scene.placed.iter().find(|(widget, _)| widget == child)?.1;
            let place = place(spot, picture.width(), child);
            Some(match spot {
                Spot::Name(Side::To, row, _) if scene.new.contains(&row) => gdk::Rectangle::new(
                    place.x() - scene.short.round() as i32,
                    place.y(),
                    place.width(),
                    place.height(),
                ),
                _ => place,
            })
        });
        let drawn = scene.clone();
        lines.set_draw_func(move |_, cr, width, _| draw(cr, width, &drawn.borrow()));

        Self {
            footer,
            picture,
            lines,
            from,
            to,
            none_from,
            none_to,
            fold,
            scene,
            shown: RefCell::default(),
            arriving: motion::Drive::default(),
            resting: Rc::default(),
            peeking: Rc::default(),
            wired: Cell::new(false),
        }
    }

    /// Puts away the preview, and the one a resting pointer was about to get.
    fn unpeek(&self) {
        if let Some(timer) = self.resting.take() {
            timer.remove();
        }
        if let Some(popover) = self.peeking.take() {
            popover.popdown();
            popover.unparent();
        }
    }
}

fn words(class: &str) -> gtk::Label {
    let label = gtk::Label::builder().xalign(0.0).wrap(true).build();
    label.add_css_class(class);
    label
}

/// How wide a name is in a picture `width` wide.
fn name_width(width: i32) -> i32 {
    ((width - 168) / 2 - 16).clamp(60, 168)
}

/// The middle of row `row` of `of`.
fn row_middle(row: usize, of: usize) -> i32 {
    let gap = if of > 3 { 30 } else { 36 };
    MIDDLE - (of as i32 - 1) * gap / 2 + row as i32 * gap
}

fn place(spot: Spot, width: i32, child: &gtk::Widget) -> gdk::Rectangle {
    let (min, natural, ..) = child.measure(gtk::Orientation::Horizontal, -1);
    let name = name_width(width);
    let left = |side| match side {
        Side::From => 16,
        Side::To => width - 16 - name,
    };
    let height = |wide: i32| child.measure(gtk::Orientation::Vertical, wide).1;
    match spot {
        Spot::Head(side) => gdk::Rectangle::new(left(side), 14, natural, height(natural)),
        Spot::None(side) => {
            let wide = natural.min(width / 2 - 60).max(min);
            gdk::Rectangle::new(left(side), MIDDLE - 16, wide, height(wide))
        }
        Spot::Fold => gdk::Rectangle::new(width - 36, 8, 28.max(min), height(28).max(28)),
        Spot::Name(side, row, of) => {
            let wide = name.max(min);
            let high = height(wide).max(PILL);
            gdk::Rectangle::new(left(side), row_middle(row, of) - high / 2, wide, high)
        }
    }
}

/// A point of the line from (`x1`, `y1`) to (`x2`, `y2`) that leaves and arrives level, `u` of the way along it.
fn along(x1: f64, y1: f64, x2: f64, y2: f64, u: f64) -> (f64, f64) {
    let mid = (x1 + x2) / 2.0;
    let a = 1.0 - u;
    let x = a * a * a * x1 + 3.0 * a * a * u * mid + 3.0 * a * u * u * mid + u * u * u * x2;
    let y = a * a * a * y1 + 3.0 * a * a * u * y1 + 3.0 * a * u * u * y2 + u * u * u * y2;
    (x, y)
}

/// The lines, and the note they meet at.
fn draw(cr: &gtk::cairo::Context, width: i32, scene: &Scene) {
    if scene.folded {
        return;
    }
    let look = theme::look();
    let palette = &look.palette;
    let (centre, middle) = (f64::from(width) / 2.0, f64::from(MIDDLE));
    let name = name_width(width);
    for (side, rows) in [(Side::From, scene.from), (Side::To, scene.to)] {
        for row in 0..rows {
            let y = f64::from(row_middle(row, rows));
            // From the left to the note, and from the note to the right.
            let (x1, y1, x2, y2) = match side {
                Side::From => (f64::from(16 + name), y, centre - 30.0, middle),
                Side::To => (centre + 30.0, middle, f64::from(width - 16 - name), y),
            };
            let new = side == Side::To && scene.new.contains(&row);
            let upto = if new {
                motion::ease((scene.age / RUNS).min(1.0))
            } else {
                1.0
            };
            cr.new_path();
            cr.move_to(x1, y1);
            for step in 1..=20 {
                let (x, y) = along(x1, y1, x2, y2, f64::from(step) / 20.0 * upto);
                cr.line_to(x, y);
            }
            let lit = scene.lit == Some((side, row));
            cr.set_line_width(if lit { 2.5 } else { 1.8 });
            theme::set_source(cr, &palette.accent, 0.75);
            let _ = cr.stroke();
            if upto >= 1.0 {
                // A dot on its way, each line at its own place.
                let at = [8, 12, 6, 13, 7, 11, 9][row % 7];
                let (x, y) = along(x1, y1, x2, y2, f64::from(at) / 20.0);
                kit::disc(cr, x, y, 3.0, &palette.accent);
            }
        }
    }
    for (radius, alpha) in [(43.0, 0.1), (35.0, 0.14)] {
        cr.new_path();
        cr.arc(centre, middle, radius, 0.0, std::f64::consts::TAU);
        theme::set_source(cr, &palette.accent, alpha);
        let _ = cr.fill();
    }
    kit::disc(cr, centre, middle, 26.0, &palette.accent);
    let _ = cr.save();
    cr.translate(centre - 12.0, middle - 12.0);
    theme::set_source(cr, &palette.on_accent, 1.0);
    kit::stroke(cr, PAGE, 24.0);
    let _ = cr.restore();
}

/// The notes `path` links to, as written, each once: those there are, then what is not made yet where it stands.
fn links_to(vault: &Vault, path: &str) -> Vec<Link> {
    let Some(note) = vault.get(path) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for target in &note.links {
        let link = match vault.resolve(target) {
            // Itself is not at the other end of anything.
            Some(found) if found.path == path => continue,
            Some(found) => Link {
                path: Some(found.path.clone()),
                name: found.title.clone(),
                colour: colours::of(&vault.folders, &found.folder).class(),
            },
            None => {
                let name = target.trim().trim_end_matches(".md");
                if name.is_empty() {
                    continue;
                }
                Link {
                    path: None,
                    name: name.to_owned(),
                    colour: "",
                }
            }
        };
        let which = link
            .path
            .clone()
            .unwrap_or_else(|| link.name.to_lowercase());
        if seen.insert(which) {
            links.push(link);
        }
    }
    links
}

/// A link's dot and name.
fn face(link: &Link) -> gtk::Box {
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("folder-dot");
    dot.add_css_class(if link.path.is_some() {
        link.colour
    } else {
        "hollow"
    });
    dot.set_valign(gtk::Align::Center);
    let name = gtk::Label::builder()
        .label(&link.name)
        .xalign(0.0)
        .hexpand(true)
        .max_width_chars(1)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    let face = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    face.append(&dot);
    face.append(&name);
    face
}

impl Notes {
    /// Lights the name on the right that `target` goes to, and its line, as the pointer on it does; with nothing,
    /// puts that out. For a link pointed at in the text.
    pub(super) fn light_link(&self, target: Option<&str>) {
        let row = target.and_then(|target| {
            let path = self
                .vault
                .borrow()
                .resolve(target)
                .map(|note| note.path.clone());
            let name = target.trim().trim_end_matches(".md");
            let shown = self.foot.shown.borrow();
            let links = &shown.as_ref()?.to;
            links
                .iter()
                .take(shown_names(links.len()))
                .position(|link| match &link.path {
                    Some(to) => path.as_ref() == Some(to),
                    None => link.name.eq_ignore_ascii_case(name),
                })
        });
        let mut scene = self.foot.scene.borrow_mut();
        let before = scene.lit;
        for (widget, spot) in &scene.placed {
            let Spot::Name(Side::To, at, _) = *spot else {
                continue;
            };
            if row == Some(at) {
                widget.add_css_class("lit");
            } else if before == Some((Side::To, at)) {
                widget.remove_css_class("lit");
            }
        }
        scene.lit = row.map(|row| (Side::To, row));
        drop(scene);
        self.foot.lines.queue_draw();
    }

    pub(super) fn refresh_backlinks(self: &Rc<Self>) {
        self.wire_foot();
        let foot = &self.foot;
        let Some(current) = self.current.borrow().clone() else {
            foot.unpeek();
            foot.footer.set_visible(false);
            foot.shown.replace(None);
            return;
        };
        foot.footer.set_visible(true);
        let key = {
            let vault = self.vault.borrow();
            let from = vault
                .backlinks(&current)
                .into_iter()
                .map(|note| Link {
                    path: Some(note.path.clone()),
                    name: note.title.clone(),
                    colour: colours::of(&vault.folders, &note.folder).class(),
                })
                .collect();
            Key {
                from,
                to: links_to(&vault, &current),
                folded: self.state.borrow().linked_folded,
                note: current,
            }
        };
        if foot.shown.borrow().as_ref() == Some(&key) {
            return;
        }
        let before = foot.shown.replace(Some(key.clone()));
        // Links that were not there a moment ago, in the note that was open then too.
        let added: Vec<usize> = before
            .filter(|before| before.note == key.note && !key.folded)
            .map(|before| {
                let was = |link: &Link| {
                    before
                        .to
                        .iter()
                        .any(|old| old.name.eq_ignore_ascii_case(&link.name))
                };
                (0..shown_names(key.to.len()))
                    .filter(|&row| !was(&key.to[row]))
                    .collect()
            })
            .unwrap_or_default();
        self.build_foot(&key, added);
    }

    fn wire_foot(self: &Rc<Self>) {
        if self.foot.wired.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        self.foot.fold.connect_clicked(move |_| {
            let Some(notes) = weak.upgrade() else { return };
            // What is kept about a folder is not saved from half a read of it.
            if !notes.ready() {
                return;
            }
            {
                let mut state = notes.state.borrow_mut();
                state.linked_folded = !state.linked_folded;
                state.save(&notes.vault.borrow().root);
            }
            notes.refresh_backlinks();
        });
    }

    fn build_foot(self: &Rc<Self>, key: &Key, added: Vec<usize>) {
        let foot = &self.foot;
        foot.unpeek();
        foot.arriving.stop();
        let old: Vec<gtk::Widget> = {
            let mut scene = foot.scene.borrow_mut();
            let old = scene
                .placed
                .drain(..)
                .filter(|(_, spot)| matches!(spot, Spot::Name(..)))
                .map(|(widget, _)| widget)
                .collect();
            *scene = Scene {
                from: shown_rows(key.from.len()),
                to: shown_rows(key.to.len()),
                folded: key.folded,
                new: added,
                ..Scene::default()
            };
            old
        };
        for widget in old {
            foot.picture.remove_overlay(&widget);
        }

        foot.from
            .set_label(&format!("Linked from ({})", key.from.len()));
        foot.to.set_label(&format!("Links to ({})", key.to.len()));
        foot.none_from
            .set_visible(!key.folded && key.from.is_empty());
        foot.none_to.set_visible(!key.folded && key.to.is_empty());
        foot.lines.set_visible(!key.folded);
        foot.picture
            .set_size_request(-1, if key.folded { FOLDED } else { HIGH });
        let (icon, says) = if key.folded {
            ("pan-up-symbolic", "Show the links")
        } else {
            ("pan-down-symbolic", "Fold the links")
        };
        foot.fold.set_icon_name(icon);
        foot.fold.set_tooltip_text(Some(says));
        foot.fold
            .update_property(&[gtk::accessible::Property::Label(says)]);

        let mut placed: Vec<(gtk::Widget, Spot)> = vec![
            (foot.from.clone().upcast(), Spot::Head(Side::From)),
            (foot.to.clone().upcast(), Spot::Head(Side::To)),
            (foot.none_from.clone().upcast(), Spot::None(Side::From)),
            (foot.none_to.clone().upcast(), Spot::None(Side::To)),
            (foot.fold.clone().upcast(), Spot::Fold),
        ];
        if !key.folded {
            for (side, links) in [(Side::From, &key.from), (Side::To, &key.to)] {
                let rows = shown_rows(links.len());
                for (row, link) in links.iter().take(shown_names(links.len())).enumerate() {
                    let pill = self.pill(link, side, row);
                    placed.push((pill.upcast(), Spot::Name(side, row, rows)));
                }
                if links.len() > ROWS {
                    let more = self.more(&links[ROWS - 1..]);
                    placed.push((more.upcast(), Spot::Name(side, ROWS - 1, rows)));
                }
            }
        }
        let names: Vec<gtk::Widget> = placed
            .iter()
            .filter(|(_, spot)| matches!(spot, Spot::Name(..)))
            .map(|(widget, _)| widget.clone())
            .collect();
        foot.scene.borrow_mut().placed = placed;
        for name in names {
            foot.picture.add_overlay(&name);
        }
        foot.lines.queue_draw();
        self.arrive();
    }

    fn pill(self: &Rc<Self>, link: &Link, side: Side, row: usize) -> gtk::Button {
        let pill = gtk::Button::builder().child(&face(link)).build();
        pill.add_css_class("foot-pill");
        let says = if link.path.is_some() {
            link.name.clone()
        } else {
            pill.add_css_class("missing");
            pill.set_tooltip_text(Some("Not made yet: click to make it"));
            format!("{}, not made yet", link.name)
        };
        pill.update_property(&[gtk::accessible::Property::Label(&says)]);
        let (weak, link) = (Rc::downgrade(self), link.clone());
        let path = link.path.clone();
        pill.connect_clicked(move |_| {
            let Some(notes) = weak.upgrade() else { return };
            notes.foot.unpeek();
            match &link.path {
                Some(path) => notes.open(path),
                None => notes.follow(&link.name, false),
            }
        });
        let pointer = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        pointer.connect_enter(move |pointer, _, _| {
            let Some(notes) = weak.upgrade() else { return };
            notes.foot.unpeek();
            notes.foot.scene.borrow_mut().lit = Some((side, row));
            notes.foot.lines.queue_draw();
            let (Some(path), Some(pill)) = (path.clone(), pointer.widget()) else {
                return;
            };
            let weak = Rc::downgrade(&notes);
            let timer = glib::timeout_add_local_once(REST, move || {
                let Some(notes) = weak.upgrade() else { return };
                notes.foot.resting.take();
                let rect = gdk::Rectangle::new(0, 0, pill.width(), pill.height());
                let popover = paper::peek(&notes.vault.borrow(), &path, &pill, &rect);
                notes.foot.peeking.replace(Some(popover));
            });
            notes.foot.resting.replace(Some(timer));
        });
        let weak = Rc::downgrade(self);
        pointer.connect_leave(move |_| {
            if let Some(notes) = weak.upgrade() {
                notes.foot.unpeek();
                notes.foot.scene.borrow_mut().lit = None;
                notes.foot.lines.queue_draw();
            }
        });
        pill.add_controller(pointer);
        pill
    }

    /// The last place of a side with too many names: how many are left, and all of those in a list.
    fn more(self: &Rc<Self>, rest: &[Link]) -> gtk::MenuButton {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let popover = gtk::Popover::new();
        popover.add_css_class("foot-more");
        for link in rest {
            let item = gtk::Button::builder().child(&face(link)).build();
            item.add_css_class("foot-item");
            let (weak, link, popover) = (Rc::downgrade(self), link.clone(), popover.downgrade());
            item.connect_clicked(move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                let Some(notes) = weak.upgrade() else { return };
                match &link.path {
                    Some(path) => notes.open(path),
                    None => notes.follow(&link.name, false),
                }
            });
            list.append(&item);
        }
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .max_content_height(240)
            .propagate_natural_height(true)
            .min_content_width(200)
            .child(&list)
            .build();
        popover.set_child(Some(&scroller));
        let more = gtk::MenuButton::builder()
            .label(format!("+{} more", rest.len()))
            .popover(&popover)
            .direction(gtk::ArrowType::Up)
            .build();
        more.add_css_class("foot-more-pill");
        more
    }

    /// Runs a new link's line out from the note, and fades its name in, landing with a small spring and lit until it
    /// rests. With motion off it is simply there.
    fn arrive(self: &Rc<Self>) {
        let foot = &self.foot;
        let rows = foot.scene.borrow().new.clone();
        if rows.is_empty() || !motion::enabled() {
            foot.scene.borrow_mut().new.clear();
            return;
        }
        let pills: Vec<gtk::Widget> = foot
            .scene
            .borrow()
            .placed
            .iter()
            .filter(|(_, spot)| matches!(spot, Spot::Name(Side::To, row, _) if rows.contains(row)))
            .map(|(widget, _)| widget.clone())
            .collect();
        for pill in &pills {
            pill.add_css_class("lit");
            pill.set_opacity(0.0);
        }
        let (scene, lines) = (foot.scene.clone(), foot.lines.clone());
        let picture = foot.picture.clone();
        let began = Cell::new(None);
        let mut landing = motion::SpringValue::new(motion::SPRING_OPEN, SHORT);
        landing.go(0.0);
        foot.scene.borrow_mut().short = SHORT;
        foot.arriving.start(&foot.lines, move |now| {
            let start = began.get().unwrap_or(now);
            began.set(Some(start));
            let age = if motion::enabled() {
                (now - start) as f64 / 1000.0
            } else {
                ARRIVES
            };
            let done = age >= ARRIVES;
            if age >= NAMED {
                landing.step(now);
            }
            for pill in &pills {
                pill.set_opacity(motion::ease(((age - NAMED) / RUNS).clamp(0.0, 1.0)));
                if done {
                    pill.remove_css_class("lit");
                    pill.set_opacity(1.0);
                }
            }
            {
                let mut scene = scene.borrow_mut();
                scene.age = age;
                scene.short = landing.value();
                if done {
                    scene.new.clear();
                }
            }
            lines.queue_draw();
            picture.queue_allocate();
            !done
        });
    }
}

/// How many of a side's links have their own name on the picture.
fn shown_names(links: usize) -> usize {
    if links > ROWS { ROWS - 1 } else { links }
}

/// How many places a side takes: its names, and the one for the rest.
fn shown_rows(links: usize) -> usize {
    links.min(ROWS)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::super::testing::{app, current, notes, settle, typed, vault};
    use super::*;
    use crate::state;

    fn pump() {
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
        settle();
    }

    fn window(root: &Path, height: i32, open: &str) -> Rc<Notes> {
        let notes = notes(&app(), root);
        notes.window.set_default_size(1240, height);
        notes.window.present();
        notes.open(open);
        pump();
        notes
    }

    /// The names on one side of the picture, from the top, and the words of "+N more".
    fn names(notes: &Notes, side: Side) -> Vec<String> {
        fn said(widget: &gtk::Widget) -> Option<String> {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                return Some(label.text().into());
            }
            let mut next = widget.first_child();
            while let Some(child) = next {
                if let Some(words) = said(&child) {
                    return Some(words);
                }
                next = child.next_sibling();
            }
            None
        }
        notes
            .foot
            .scene
            .borrow()
            .placed
            .iter()
            .filter(|(_, spot)| matches!(spot, Spot::Name(of, ..) if *of == side))
            .filter_map(|(widget, _)| said(widget))
            .collect()
    }

    fn pill(notes: &Notes, words: &str) -> gtk::Button {
        let placed = notes.foot.scene.borrow().placed.clone();
        let at = names(notes, Side::To)
            .iter()
            .position(|name| name == words)
            .expect("the name");
        placed
            .into_iter()
            .filter(|(_, spot)| matches!(spot, Spot::Name(Side::To, ..)))
            .nth(at)
            .and_then(|(widget, _)| widget.downcast().ok())
            .expect("its button")
    }

    const LINKED: &[(&str, &str)] = &[
        ("A.md", "[[B]] [[b]] [[Gone]] [[A]]"),
        ("B.md", "[[A]]"),
        ("C.md", "see [[a]]"),
    ];

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn each_side_counts_the_notes_at_its_end_once() {
        let notes = window(&vault("foot-counts", LINKED), 760, "A.md");
        assert_eq!(notes.foot.from.text(), "Linked from (2)");
        assert_eq!(names(&notes, Side::From), ["B", "C"]);
        assert_eq!(notes.foot.to.text(), "Links to (2)");
        assert_eq!(names(&notes, Side::To), ["B", "Gone"]);
        assert!(pill(&notes, "Gone").has_css_class("missing"));
        assert!(!pill(&notes, "B").has_css_class("missing"));
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_click_on_a_note_not_made_yet_makes_it() {
        let root = vault("foot-missing", LINKED);
        let notes = window(&root, 760, "A.md");
        assert!(!root.join("Gone.md").exists());
        pill(&notes, "Gone").emit_clicked();
        settle();
        assert!(root.join("Gone.md").exists());
        assert_eq!(current(&notes).as_deref(), Some("Gone.md"));
        assert_eq!(names(&notes, Side::From), ["A"]);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_link_typed_is_on_the_picture_once_saved() {
        let notes = window(&vault("foot-typed", LINKED), 760, "C.md");
        assert_eq!(names(&notes, Side::To), ["A"]);
        typed(&notes, " and [[B]]");
        assert!(notes.save());
        pump();
        assert_eq!(notes.foot.to.text(), "Links to (2)");
        assert_eq!(names(&notes, Side::To), ["A", "B"]);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_hundred_links_fold_away_and_leave_the_note_its_room() {
        let links: String = (0..100).map(|n| format!("[[N{n}]] ")).collect();
        let others: Vec<(String, &str)> =
            (0..100).map(|n| (format!("N{n}.md"), "[[Hub]]")).collect();
        let mut all: Vec<(&str, &str)> = others
            .iter()
            .map(|(path, text)| (path.as_str(), *text))
            .collect();
        all.push(("Hub.md", &links));
        // Half a screen high.
        let notes = window(&vault("foot-hundred", &all), 380, "Hub.md");
        assert_eq!(notes.foot.from.text(), "Linked from (100)");
        assert_eq!(notes.foot.to.text(), "Links to (100)");
        for side in [Side::From, Side::To] {
            let names = names(&notes, side);
            assert_eq!(names.len(), 4, "{names:?}");
            assert_eq!(names[3], "+97 more");
        }
        let bounds = |widget: &gtk::Widget| widget.compute_bounds(&notes.window).unwrap();
        let foot = bounds(notes.foot.footer.upcast_ref());
        let editor = bounds(notes.editor.widget.upcast_ref());
        // The picture, its hairline and the room under it.
        assert!(foot.height() <= (HIGH + 18) as f32, "{}", foot.height());
        assert!(editor.height() > 0.0, "{}", editor.height());
        assert!(editor.y() + editor.height() <= foot.y() + 0.5);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn folding_to_one_line_is_remembered() {
        let root = vault("foot-folded", LINKED);
        let notes = window(&root, 760, "A.md");
        notes.foot.fold.emit_clicked();
        pump();
        assert!(state::State::load(&root).linked_folded);
        assert!(names(&notes, Side::To).is_empty());
        assert!(notes.foot.picture.height() <= FOLDED);
        assert_eq!(notes.foot.to.text(), "Links to (2)");
        notes.window.destroy();

        let notes = window(&root, 760, "A.md");
        assert!(names(&notes, Side::To).is_empty());
        notes.foot.fold.emit_clicked();
        pump();
        assert!(!state::State::load(&root).linked_folded);
        assert_eq!(names(&notes, Side::To), ["B", "Gone"]);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_note_with_no_links_says_how_to_make_one() {
        let notes = window(
            &vault("foot-none", &[("Alone.md", "words")]),
            760,
            "Alone.md",
        );
        assert!(notes.foot.none_from.is_visible());
        assert!(notes.foot.none_to.is_visible());
        assert_eq!(notes.foot.to.text(), "Links to (0)");
        notes.window.destroy();
    }
}
