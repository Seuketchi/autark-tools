//! The map of the notes: a dot for each, coloured by its folder and sized by its links, with a line for each link. The
//! open note and its neighbours stand out; a press on a dot opens its note. One widget for the Graph page and, as a
//! short banner, for the head of Home, a folder, a tag or a search. It is itself the page's picture (`kit::picture`):
//! what a page writes on it goes on top, with `widget.add_overlay`.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::f64::consts::TAU;
use std::rc::Rc;

use autark_common::{kit, motion, theme};
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::colours::{self, Colour};
use crate::editor::Callback;
use crate::vault::Vault;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The whole page: the count at the foot.
    Page,
    /// The short picture at the head of a page, with room on its left for the page's words.
    Banner,
}

/// The dot under the pointer or with the keyboard, and its note's path; nothing once it is left.
pub type Pointed = Option<(String, gtk::Widget)>;

/// Note paths, sorted, and links as pairs of indexes into them.
type Shape = (Vec<String>, Vec<(usize, usize)>);

/// How long the dots take to settle, once, and when in it the open note lights up; in seconds.
const SETTLE: f64 = 0.64;
const LIGHTS: f64 = 0.5;
/// The settle as drawn: seconds, how much of its way each dot has come (5 % too far before it rests) and how strong
/// the lines are.
const KEYS: [(f64, f64, f64); 5] = [
    (0.0, 0.0, 0.0),
    (0.16, 0.4, 0.25),
    (0.34, 0.8, 0.6),
    (LIGHTS, 1.05, 1.0),
    (SETTLE, 1.0, 1.0),
];
/// Past this many notes only the best linked keep their names and their size.
const HUNDREDS: usize = 100;
const HUBS: usize = 6;
/// The room over the dots of a page with no links, for the words about that.
const UNLINKED_ROOM: f64 = 112.0;
/// A name longer than this is cut short.
const NAME_CHARS: usize = 24;
/// A name's pill: its height, and its distance under its dot.
const PILL: f64 = 20.0;
const UNDER: f64 = 4.0;
/// What is not lit, among what is.
const FAINT: f64 = 0.22;
/// A letter typed: how long what it changes takes to fade, and when the names are back; in seconds.
const FADE: f64 = 0.16;
const NAMES_BACK: f64 = FADE + 0.08;
const BANNER_HEIGHT: i32 = 232;
const COLOURS: [Colour; 5] = [
    Colour::Green,
    Colour::Orange,
    Colour::Purple,
    Colour::Blue,
    Colour::Gray,
];

struct Node {
    path: String,
    /// Where the settle starts it and where the layout puts it, in the unit square.
    from: (f64, f64),
    to: (f64, f64),
    links: usize,
    /// Among hundreds, one of the best linked.
    hub: bool,
    radius: f64,
    button: gtk::Button,
    dot: gtk::Box,
    name: gtk::Label,
}

pub struct Graph {
    pub widget: gtk::Overlay,
    kind: Kind,
    area: gtk::DrawingArea,
    fixed: gtk::Fixed,
    caption: gtk::Label,
    /// The dots on the page and their links: those of the last layout that landed.
    nodes: RefCell<Vec<Node>>,
    edges: RefCell<Vec<(usize, usize)>>,
    /// The notes and links a layout was last asked for, so a new open note only recolours.
    shape: RefCell<Shape>,
    /// Each note's title and folder colour, as last shown.
    notes: RefCell<HashMap<String, (String, Colour)>>,
    current: RefCell<Option<String>>,
    /// The note pointed at: while there is one, it stands in for the open note.
    pointed: RefCell<Option<String>>,
    lit: RefCell<Option<HashSet<String>>>,
    /// The lit set being faded from, the seconds since, and `NAMES_BACK` once there is nothing left of a fade.
    was_lit: RefCell<Option<HashSet<String>>>,
    faded: Cell<f64>,
    fading: motion::Drive,
    size: Cell<(f64, f64)>,
    /// Counts the layouts asked for: only the newest lands.
    asked: Cell<u64>,
    /// Seconds into the settle; `SETTLE` at rest.
    clock: Cell<f64>,
    settled: Cell<bool>,
    on_open: Callback<String>,
    on_hover: Callback<Pointed>,
}

impl Graph {
    pub fn new(kind: Kind) -> Rc<Self> {
        let widget = kit::picture(match kind {
            Kind::Page => -1,
            Kind::Banner => BANNER_HEIGHT,
        });
        widget.add_css_class("graph");
        widget.set_hexpand(true);
        match kind {
            Kind::Page => widget.set_vexpand(true),
            Kind::Banner => widget.add_css_class("banner"),
        }
        let area = gtk::DrawingArea::new();
        theme::redraw_on_change(&area);
        let fixed = gtk::Fixed::new();
        let caption = gtk::Label::new(None);
        caption.add_css_class("caption");
        caption.set_halign(gtk::Align::Start);
        caption.set_valign(gtk::Align::End);
        caption.set_visible(kind == Kind::Page);
        widget.add_overlay(&area);
        widget.add_overlay(&fixed);
        widget.add_overlay(&caption);
        let graph = Rc::new(Self {
            widget,
            kind,
            area,
            fixed,
            caption,
            nodes: RefCell::default(),
            edges: RefCell::default(),
            shape: RefCell::default(),
            notes: RefCell::default(),
            current: RefCell::default(),
            pointed: RefCell::default(),
            lit: RefCell::default(),
            was_lit: RefCell::default(),
            faded: Cell::new(NAMES_BACK),
            fading: motion::Drive::default(),
            size: Cell::new((0.0, 0.0)),
            asked: Cell::new(0),
            clock: Cell::new(SETTLE),
            settled: Cell::new(false),
            on_open: RefCell::default(),
            on_hover: RefCell::default(),
        });
        let weak = Rc::downgrade(&graph);
        graph.area.connect_resize(move |_, width, height| {
            let Some(graph) = weak.upgrade() else { return };
            graph.size.set((width.into(), height.into()));
            // After this layout pass: showing and hiding names inside it would leave widgets without a size.
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(graph) = weak.upgrade() {
                    graph.place();
                }
            });
        });
        let weak = Rc::downgrade(&graph);
        graph.area.set_draw_func(move |_, cr, _, _| {
            if let Some(graph) = weak.upgrade() {
                graph.draw(cr);
            }
        });
        // Put away mid-fade, it comes back faded.
        let weak = Rc::downgrade(&graph);
        graph.widget.connect_unmap(move |_| {
            if let Some(graph) = weak.upgrade()
                && graph.faded.get() < NAMES_BACK
            {
                graph.end_fade();
                graph.recolour();
            }
        });
        // Reduce motion turned on while the page was away: it comes back settled.
        let weak = Rc::downgrade(&graph);
        graph.widget.connect_map(move |_| {
            if let Some(graph) = weak.upgrade()
                && !motion::enabled()
            {
                graph.step(SETTLE);
            }
        });
        graph
    }

    pub fn connect_open(&self, f: impl Fn(String) + 'static) {
        *self.on_open.borrow_mut() = Some(Box::new(f));
    }

    /// Calls `f` as the pointer or the keyboard comes to a dot and leaves it.
    pub fn connect_hover(&self, f: impl Fn(Pointed) + 'static) {
        *self.on_hover.borrow_mut() = Some(Box::new(f));
    }

    /// Lights the notes at these paths and leaves the rest faint; `None` lights them all.
    pub fn light(&self, lit: Option<HashSet<String>>) {
        self.end_fade();
        self.lit.replace(lit);
        self.recolour();
    }

    /// `light` for a letter typed: what changes fades over `FADE`, and the names come back a moment after, so that fast
    /// typing never flickers. At once with motion off or the map away.
    pub fn fade_to(self: &Rc<Self>, lit: Option<HashSet<String>>) {
        // A letter that changes nothing leaves the names be.
        if *self.lit.borrow() == lit {
            return;
        }
        if !motion::enabled() || !self.widget.is_mapped() {
            self.light(lit);
            return;
        }
        let was = self.lit.replace(lit);
        self.was_lit.replace(was);
        self.faded.set(0.0);
        self.recolour();
        let (weak, began) = (Rc::downgrade(self), Cell::new(None));
        self.fading.start(&self.widget, move |now| {
            let Some(graph) = weak.upgrade() else {
                return false;
            };
            let first = began.get().unwrap_or(now);
            began.set(Some(first));
            let seconds = if motion::enabled() {
                (now - first) as f64 / 1e6
            } else {
                NAMES_BACK
            };
            graph.fade(seconds);
            seconds < NAMES_BACK
        });
    }

    /// The picture `seconds` into a fade.
    fn fade(&self, seconds: f64) {
        let before = self.faded.replace(seconds.min(NAMES_BACK));
        if before < FADE || seconds >= NAMES_BACK {
            self.recolour();
            self.area.queue_draw();
        }
    }

    fn end_fade(&self) {
        self.fading.stop();
        self.faded.set(NAMES_BACK);
    }

    /// Puts this note forward as the open one is: with what it links to lit, and the other dots, names and lines faint.
    /// `None` puts the open note back.
    pub fn point_at(&self, path: Option<&str>) {
        self.pointed.replace(path.map(str::to_owned));
        self.recolour();
    }

    /// How many notes and links the map was last given.
    pub fn counts(&self) -> (usize, usize) {
        let shape = self.shape.borrow();
        (shape.0.len(), shape.1.len())
    }

    /// Shows the vault's notes. A change of notes or links lays them out again, off the main thread: the dots as they
    /// were stay until the new places are known.
    pub fn show(self: &Rc<Self>, vault: &Vault, current: Option<&str>) {
        self.current.replace(current.map(str::to_owned));
        let notes: HashMap<String, (String, Colour)> = vault
            .notes
            .iter()
            .map(|note| {
                let colour = colours::of(&vault.folders, &note.folder);
                (note.path.clone(), (note.title.clone(), colour))
            })
            .collect();
        let mut paths: Vec<String> = notes.keys().cloned().collect();
        paths.sort();
        self.notes.replace(notes);
        let mut edges = Vec::new();
        let mut seen = HashSet::new();
        let by_path: HashMap<&str, &[String]> = vault
            .notes
            .iter()
            .map(|note| (note.path.as_str(), note.links.as_slice()))
            .collect();
        for (i, path) in paths.iter().enumerate() {
            for link in by_path[path.as_str()] {
                let Some(target) = vault.resolve(link) else {
                    continue;
                };
                let Ok(j) = paths.binary_search(&target.path) else {
                    continue;
                };
                let edge = (i.min(j), i.max(j));
                if i != j && seen.insert(edge) {
                    edges.push(edge);
                }
            }
        }
        self.caption.set_label(&format!(
            "{} notes, {} links. Click a note to open it.",
            paths.len(),
            edges.len()
        ));
        let shape = (paths, edges);
        if *self.shape.borrow() != shape {
            let (count, links) = (shape.0.len(), shape.1.clone());
            self.shape.replace(shape);
            let asked = self.asked.get() + 1;
            self.asked.set(asked);
            let job = gio::spawn_blocking(move || layout(count, &links));
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                if let Ok(at) = job.await
                    && let Some(graph) = weak.upgrade()
                {
                    graph.land(asked, &at);
                }
            });
        }
        self.recolour();
    }

    /// Moves the lit note: the notes and links are as `show` last had them.
    pub fn set_current(&self, current: Option<&str>) {
        self.current.replace(current.map(str::to_owned));
        self.recolour();
    }

    /// Puts up the dots of layout number `asked`, unless a newer one has been asked for since.
    fn land(self: &Rc<Self>, asked: u64, at: &[(f64, f64)]) -> bool {
        if asked != self.asked.get() {
            return false;
        }
        self.rebuild(at);
        // Once, and not with Reduce motion: then the dots are in their places already.
        if !at.is_empty() && !self.settled.replace(true) && motion::enabled() {
            self.settle();
        }
        self.recolour();
        true
    }

    fn rebuild(self: &Rc<Self>, at: &[(f64, f64)]) {
        // Taken first: removing a dot that has the keyboard calls back into the map.
        for node in self.nodes.take() {
            self.fixed.remove(&node.button);
        }
        let (paths, edges) = self.shape.borrow().clone();
        let mut links = vec![0; paths.len()];
        for &(a, b) in &edges {
            links[a] += 1;
            links[b] += 1;
        }
        let count = paths.len();
        let nodes = paths
            .into_iter()
            .zip(at)
            .zip(links)
            .enumerate()
            .map(|(i, ((path, &to), links))| {
                let title = self.notes.borrow()[&path].0.clone();
                let (button, dot, name) = self.dot(&path, &title);
                self.fixed.put(&button, 0.0, 0.0);
                // As drawn, the spiral is narrower than it is high.
                let (x, y) = spiral(i, count);
                Node {
                    path,
                    from: (0.5 + (x - 0.5) * 0.6, y),
                    to,
                    links,
                    hub: false,
                    radius: 0.0,
                    button,
                    dot,
                    name,
                }
            })
            .collect();
        self.edges.replace(edges);
        self.nodes.replace(nodes);
    }

    /// A note's button: its dot, with its name under it.
    fn dot(self: &Rc<Self>, path: &str, title: &str) -> (gtk::Button, gtk::Box, gtk::Label) {
        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        dot.add_css_class("dot");
        dot.set_halign(gtk::Align::Center);
        let name = gtk::Label::builder()
            .label(title)
            .halign(gtk::Align::Center)
            .visible(false)
            .build();
        name.add_css_class("name");
        // The fixed gives a child its least width and no more, which for a label that may be cut short is "…": a
        // name asks for the whole of itself, and only a very long one is cut, at what it asks for.
        if title.chars().count() > NAME_CHARS {
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            name.set_width_chars(NAME_CHARS as i32);
            name.set_max_width_chars(NAME_CHARS as i32);
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, UNDER as i32);
        content.append(&dot);
        content.append(&name);
        // No tooltip: it would lie over the card of the pointed-at note, which says the same.
        let button = gtk::Button::builder().child(&content).build();
        button.add_css_class("node");
        button.update_property(&[gtk::accessible::Property::Label(title)]);
        let (weak, open) = (Rc::downgrade(self), path.to_owned());
        button.connect_clicked(move |_| {
            if let Some(graph) = weak.upgrade()
                && let Some(on_open) = &*graph.on_open.borrow()
            {
                on_open(open.clone());
            }
        });
        let report = {
            let (weak, path, button) = (Rc::downgrade(self), path.to_owned(), button.downgrade());
            move |on: bool| {
                let (Some(graph), Some(button)) = (weak.upgrade(), button.upgrade()) else {
                    return;
                };
                if let Some(on_hover) = &*graph.on_hover.borrow() {
                    on_hover(on.then(|| (path.clone(), button.upcast())));
                }
            }
        };
        let pointer = gtk::EventControllerMotion::new();
        let (enter, leave) = (report.clone(), report.clone());
        pointer.connect_enter(move |_, _, _| enter(true));
        pointer.connect_leave(move |_| leave(false));
        button.add_controller(pointer);
        let keyboard = gtk::EventControllerFocus::new();
        let (enter, leave) = (report.clone(), report);
        keyboard.connect_enter(move |_| enter(true));
        keyboard.connect_leave(move |_| leave(false));
        button.add_controller(keyboard);
        (button, dot, name)
    }

    /// Lets the dots go from the spiral to their places.
    fn settle(self: &Rc<Self>) {
        self.clock.set(0.0);
        let weak = Rc::downgrade(self);
        kit::animate(&self.widget, move |seconds| {
            let Some(graph) = weak.upgrade() else {
                return false;
            };
            if graph.clock.get() >= SETTLE {
                return false;
            }
            graph.step(seconds);
            seconds < SETTLE
        });
    }

    /// The picture `seconds` into the settle.
    fn step(&self, seconds: f64) {
        let phase = |clock: f64| (clock >= LIGHTS, clock >= SETTLE);
        let was = phase(self.clock.get());
        self.clock.set(seconds.min(SETTLE));
        if phase(self.clock.get()) == was {
            self.place();
        } else {
            self.recolour();
        }
    }

    /// The dot that stands out: the note pointed at, or else the open one.
    fn current_dot(&self, nodes: &[Node]) -> Option<usize> {
        let pointed = self.pointed.borrow();
        let current = self.current.borrow();
        let wanted = pointed.as_deref().or(current.as_deref());
        nodes
            .iter()
            .position(|node| wanted == Some(node.path.as_str()))
    }

    /// Gives each dot its colour, size and strength as things are now.
    fn recolour(&self) {
        {
            let mut nodes = self.nodes.borrow_mut();
            let current = self.current_dot(&nodes);
            let pointed = self.pointed.borrow().is_some();
            let lights = self.clock.get() >= LIGHTS;
            let near: HashSet<usize> = current
                .filter(|_| lights || pointed)
                .map(|current| {
                    self.edges
                        .borrow()
                        .iter()
                        .filter_map(|&(a, b)| match current {
                            _ if a == current => Some(b),
                            _ if b == current => Some(a),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let many = nodes.len() > HUNDREDS;
            let hubs: HashSet<usize> = best(&nodes, 0..nodes.len(), current)
                .into_iter()
                .take(if many { HUBS } else { 0 })
                .filter(|&i| nodes[i].links > 0 || Some(i) == current)
                .collect();
            let notes = self.notes.borrow();
            let lit = self.lit.borrow();
            let was = self.was_lit.borrow();
            let share = motion::ease(self.faded.get() / FADE);
            for (i, node) in nodes.iter_mut().enumerate() {
                node.hub = hubs.contains(&i);
                let size = diameter(self.kind, node.links, many, node.hub);
                node.radius = size / 2.0;
                node.dot.set_size_request(size as i32, size as i32);
                let linked = !pointed || Some(i) == current || near.contains(&i);
                let strength = |lit: &Option<HashSet<String>>| {
                    let shown = linked && lit.as_ref().is_none_or(|lit| lit.contains(&node.path));
                    if shown { 1.0 } else { FAINT }
                };
                let from = if share < 1.0 {
                    strength(&was)
                } else {
                    strength(&lit)
                };
                node.dot.set_opacity(from + (strength(&lit) - from) * share);
                node.name.set_opacity(if linked { 1.0 } else { FAINT });
                // A note the vault has lost keeps its colour until the new layout lands.
                if let Some(&(_, colour)) = notes.get(&node.path) {
                    for other in COLOURS {
                        set_class(&node.dot, other.class(), other == colour);
                    }
                }
                set_class(&node.dot, "small", node.radius <= 5.0);
                for widget in [node.dot.upcast_ref::<gtk::Widget>(), node.name.upcast_ref()] {
                    set_class(widget, "current", lights && Some(i) == current);
                    set_class(widget, "near", near.contains(&i));
                }
            }
        }
        self.place();
    }

    /// A dot's centre, in pixels.
    ///
    /// On a page with no links, the words that say so lie over the top: the dots keep under them.
    fn point(&self, node: &Node) -> (f64, f64) {
        let (width, height) = self.size.get();
        let (left, right, top, bottom) = match self.kind {
            Kind::Page => {
                let side = (width * 0.11).min(110.0);
                (
                    side,
                    side,
                    if self.edges.borrow().is_empty() {
                        UNLINKED_ROOM
                    } else {
                        (height * 0.1).min(70.0)
                    },
                    (height * 0.2).min(140.0),
                )
            }
            Kind::Banner => (
                (width * 0.3).min(290.0),
                (width * 0.05).min(46.0),
                34.0,
                48.0,
            ),
        };
        let come = keyframe(self.clock.get()).0;
        let x = node.from.0 + (node.to.0 - node.from.0) * come;
        let y = node.from.1 + (node.to.1 - node.from.1) * come;
        (
            left + x * (width - left - right).max(0.0),
            top + y * (height - top - bottom).max(0.0),
        )
    }

    /// The dots that carry their name: of the lit ones, or all, the open note first and then the best linked, each only
    /// where its pill covers no other; among hundreds, the first few.
    fn named(&self, nodes: &[Node]) -> Vec<usize> {
        let lit = self.lit.borrow();
        let may = (0..nodes.len())
            .filter(|&i| lit.as_ref().is_none_or(|lit| lit.contains(&nodes[i].path)));
        let mut order = best(nodes, may, self.current_dot(nodes));
        if order.len() > HUNDREDS {
            order.truncate(HUBS);
        }
        let pills: Vec<(f64, f64, f64)> = order
            .iter()
            .map(|&i| {
                let node = &nodes[i];
                // A hidden widget measures nothing.
                node.name.set_visible(true);
                let width = f64::from(node.name.measure(gtk::Orientation::Horizontal, -1).1);
                let (x, y) = self.point(node);
                (x - width / 2.0, y + node.radius + UNDER, width)
            })
            .collect();
        order
            .into_iter()
            .zip(fits(&pills))
            .filter_map(|(i, fits)| fits.then_some(i))
            .collect()
    }

    fn place(&self) {
        let nodes = self.nodes.borrow();
        // Names arrive once the dots rest, and after a fade.
        let named: HashSet<usize> = if self.clock.get() >= SETTLE && self.faded.get() >= NAMES_BACK
        {
            self.named(&nodes).into_iter().collect()
        } else {
            HashSet::new()
        };
        for (i, node) in nodes.iter().enumerate() {
            node.name.set_visible(named.contains(&i));
            let (x, y) = self.point(node);
            let width = f64::from(node.button.measure(gtk::Orientation::Horizontal, -1).1);
            self.fixed
                .move_(&node.button, x - width / 2.0, y - node.radius);
        }
        self.area.queue_draw();
    }

    /// The links, and the light around the open note.
    fn draw(&self, cr: &gtk::cairo::Context) {
        let nodes = self.nodes.borrow();
        let look = theme::look();
        let palette = &look.palette;
        let lines = keyframe(self.clock.get()).1;
        let lit = self.lit.borrow();
        let many = nodes.len() > HUNDREDS;
        let pointed = self.pointed.borrow().is_some();
        let current = self
            .current_dot(&nodes)
            .filter(|_| pointed || self.clock.get() >= LIGHTS);
        let was = self.was_lit.borrow();
        let share = motion::ease(self.faded.get() / FADE);
        for &(a, b) in self.edges.borrow().iter() {
            let (Some(one), Some(other)) = (nodes.get(a), nodes.get(b)) else {
                continue;
            };
            let mine = current == Some(a) || current == Some(b);
            let both = |lit: &Option<HashSet<String>>| {
                if pointed {
                    Some(mine)
                } else {
                    lit.as_ref()
                        .map(|lit| lit.contains(&one.path) && lit.contains(&other.path))
                }
            };
            let line = |both_lit: Option<bool>| match both_lit {
                _ if mine && !many => (&palette.accent, 0.9, 2.0),
                Some(true) => (&palette.accent, 0.7, 1.4),
                Some(false) => (&palette.text2, 0.1, if many { 0.8 } else { 1.4 }),
                None if one.hub && other.hub => (&palette.accent, 0.6, 2.0),
                None if many => (&palette.text2, 0.22, 0.8),
                None => (&palette.text2, 0.35, 1.4),
            };
            let ((ax, ay), (bx, by)) = (self.point(one), self.point(other));
            let stroke = |(colour, strength, width): (&String, f64, f64), share: f64| {
                theme::set_source(cr, colour, strength * lines * share);
                cr.set_line_width(width);
                cr.move_to(ax, ay);
                cr.line_to(bx, by);
                let _ = cr.stroke();
            };
            // Mid-fade, a line that changes is the old one going and the new one coming.
            let (now, before) = (both(&lit), both(&was));
            if share < 1.0 && before != now {
                stroke(line(before), 1.0 - share);
                stroke(line(now), share);
            } else {
                stroke(line(now), 1.0);
            }
        }
        let Some(node) = current.filter(|_| !many).map(|i| &nodes[i]) else {
            return;
        };
        if !pointed && lit.as_ref().is_some_and(|lit| !lit.contains(&node.path)) {
            return;
        }
        let (x, y) = self.point(node);
        let (wide, middle) = match self.kind {
            Kind::Page => (68.0, 48.0),
            Kind::Banner => (50.0, 36.0),
        };
        for (radius, strength) in [(wide, 0.07), (middle, 0.1), (node.radius + 8.0, 0.2)] {
            cr.new_path();
            cr.arc(x, y, radius, 0.0, TAU);
            theme::set_source(cr, &palette.accent, strength);
            let _ = cr.fill();
        }
    }
}

fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

/// How much of its way a dot has come, and how strong the lines are, `seconds` into the settle.
fn keyframe(seconds: f64) -> (f64, f64) {
    let seconds = seconds.clamp(0.0, SETTLE);
    let next = KEYS
        .iter()
        .position(|key| key.0 >= seconds)
        .unwrap_or(KEYS.len() - 1)
        .max(1);
    let ((start, come, lines), (end, to_come, to_lines)) = (KEYS[next - 1], KEYS[next]);
    let share = (seconds - start) / (end - start);
    (
        come + (to_come - come) * share,
        lines + (to_lines - lines) * share,
    )
}

/// The dots of `among`, the open note first, then by links.
fn best(nodes: &[Node], among: impl Iterator<Item = usize>, current: Option<usize>) -> Vec<usize> {
    let mut order: Vec<usize> = among.collect();
    order.sort_by_key(|&i| (Some(i) != current, Reverse(nodes[i].links), i));
    order
}

/// A dot's width: the more its note is linked the bigger; among hundreds only the best linked stay big.
fn diameter(kind: Kind, links: usize, many: bool, hub: bool) -> f64 {
    let scale = match kind {
        Kind::Page => 1.3,
        Kind::Banner => 0.75,
    };
    let by_links = (12.0 + 3.0 * links as f64).min(36.0);
    let width = match (many, hub) {
        (false, _) => by_links * scale,
        (true, true) => 36.0 * scale / 1.3,
        (true, false) => by_links * 0.4 * scale / 1.3,
    };
    2.0 * (width / 2.0).round()
}

/// Of pills given as left, top and width, in their order of claim, which cover none kept before them.
fn fits(pills: &[(f64, f64, f64)]) -> Vec<bool> {
    let mut kept: Vec<(f64, f64, f64)> = Vec::new();
    pills
        .iter()
        .map(|&(left, top, width)| {
            let free = kept.iter().all(|&(other, its_top, its_width)| {
                left >= other + its_width || other >= left + width || (top - its_top).abs() >= PILL
            });
            if free {
                kept.push((left, top, width));
            }
            free
        })
        .collect()
}

/// Where dot `i` of `count` starts, for the layout and for the settle: an even spiral, turned by the golden angle.
fn spiral(i: usize, count: usize) -> (f64, f64) {
    let angle = i as f64 * 2.399_963;
    let radius = 0.5 * ((i as f64 + 0.5) / count as f64).sqrt();
    (0.5 + radius * angle.cos(), 0.5 + radius * angle.sin())
}

/// Fruchterman–Reingold: links pull, every pair pushes, and a little gravity keeps unlinked
/// notes in view. Deterministic, so the graph looks the same each time. Positions come back
/// spread over the unit square.
pub fn layout(count: usize, edges: &[(usize, usize)]) -> Vec<(f64, f64)> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![(0.5, 0.5)];
    }
    let k = (1.0 / count as f64).sqrt();
    let mut pos: Vec<(f64, f64)> = (0..count).map(|i| spiral(i, count)).collect();
    let rounds = if count > 300 { 60 } else { 250 };
    for round in 0..rounds {
        let temperature = 0.1 * (1.0 - round as f64 / rounds as f64) + 0.002;
        let mut push = vec![(0.0, 0.0); count];
        for i in 0..count {
            for j in i + 1..count {
                let (dx, dy) = (pos[i].0 - pos[j].0, pos[i].1 - pos[j].1);
                let distance = (dx * dx + dy * dy).sqrt().max(0.001);
                let force = k * k / distance;
                let (fx, fy) = (dx / distance * force, dy / distance * force);
                push[i].0 += fx;
                push[i].1 += fy;
                push[j].0 -= fx;
                push[j].1 -= fy;
            }
        }
        for &(a, b) in edges {
            let (dx, dy) = (pos[a].0 - pos[b].0, pos[a].1 - pos[b].1);
            let distance = (dx * dx + dy * dy).sqrt().max(0.001);
            let force = distance * distance / k;
            let (fx, fy) = (dx / distance * force, dy / distance * force);
            push[a].0 -= fx;
            push[a].1 -= fy;
            push[b].0 += fx;
            push[b].1 += fy;
        }
        for (i, (fx, fy)) in push.into_iter().enumerate() {
            let (fx, fy) = (fx + (0.5 - pos[i].0) * 0.3, fy + (0.5 - pos[i].1) * 0.3);
            let length = (fx * fx + fy * fy).sqrt().max(0.000_001);
            let step = length.min(temperature);
            pos[i].0 += fx / length * step;
            pos[i].1 += fy / length * step;
        }
    }
    let (min_x, max_x) = pos.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
        (lo.min(p.0), hi.max(p.0))
    });
    let (min_y, max_y) = pos.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
        (lo.min(p.1), hi.max(p.1))
    });
    let scale = |v: f64, lo: f64, hi: f64| {
        if hi - lo < 1e-9 {
            0.5
        } else {
            (v - lo) / (hi - lo)
        }
    };
    pos.into_iter()
        .map(|(x, y)| (scale(x, min_x, max_x), scale(y, min_y, max_y)))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant, SystemTime};

    use autark_common::theme::{Palette, contrast_ratio};

    use super::*;
    use crate::vault::Note;

    #[test]
    fn linked_notes_sit_closer_than_unlinked_ones() {
        let pos = layout(4, &[(0, 1), (1, 2)]);
        let distance = |a: usize, b: usize| {
            ((pos[a].0 - pos[b].0).powi(2) + (pos[a].1 - pos[b].1).powi(2)).sqrt()
        };
        assert!(distance(0, 1) < distance(0, 3));
        assert!(
            pos.iter()
                .all(|&(x, y)| (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y))
        );
    }

    #[test]
    fn the_same_notes_are_laid_out_the_same_way() {
        let edges: Vec<(usize, usize)> = (1..40).map(|i| (i / 3, i)).collect();
        assert_eq!(layout(40, &edges), layout(40, &edges));
    }

    #[test]
    fn the_settle_goes_a_twentieth_too_far_and_rests() {
        assert_eq!(keyframe(0.0), (0.0, 0.0));
        assert_eq!(keyframe(0.16), (0.4, 0.25));
        assert_eq!(keyframe(LIGHTS), (1.05, 1.0));
        assert_eq!(keyframe(SETTLE), (1.0, 1.0));
        assert_eq!(keyframe(9.0), (1.0, 1.0));
        let (come, lines) = keyframe(0.08);
        assert!((come - 0.2).abs() < 1e-9 && (lines - 0.125).abs() < 1e-9);
    }

    #[test]
    fn a_name_that_would_cover_another_is_left_out() {
        let pills = [
            (100.0, 100.0, 80.0),
            (150.0, 110.0, 80.0),
            (180.0, 100.0, 60.0),
            (100.0, 120.0, 80.0),
        ];
        assert_eq!(fits(&pills), [true, false, true, true]);
    }

    #[test]
    fn every_folder_dot_has_an_edge_it_reads_against_in_either_look() {
        for dark in [false, true] {
            for palette in [
                Palette::linen(dark, "sage", false),
                Palette::frost(dark, "blue", false, true),
            ] {
                for colour in COLOURS {
                    let dot = colour.dot()(&palette);
                    let ratio = contrast_ratio(dot, &palette.raised);
                    assert!(ratio >= 3.0, "{dot} on {} is {ratio:.2}", palette.raised);
                }
            }
        }
        // The edge is that ring, in both looks' rules.
        let css = include_str!("css/map.css");
        assert_eq!(css.matches("0 0 0 1px @raised").count(), 2);
    }

    /// A vault of notes given as path and link targets.
    fn vault(notes: &[(&str, &[&str])]) -> Vault {
        let mut folders: Vec<String> = Vec::new();
        let notes = notes
            .iter()
            .map(|&(path, links)| {
                let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
                if !folder.is_empty() && !folders.iter().any(|known| known == folder) {
                    folders.push(folder.to_owned());
                }
                let text = links.iter().map(|to| format!("[[{to}]] ")).collect();
                let title = file.trim_end_matches(".md").to_owned();
                Note::new(
                    path.to_owned(),
                    title,
                    folder.to_owned(),
                    SystemTime::UNIX_EPOCH,
                    text,
                )
            })
            .collect();
        folders.sort();
        Vault {
            root: "/nowhere/autark-notes-map".into(),
            notes,
            folders,
        }
    }

    fn garden() -> Vault {
        vault(&[
            ("Garden/Compost.md", &[]),
            (
                "Garden/Kitchen garden.md",
                &["Compost", "Tomatoes", "Shopping"],
            ),
            ("Garden/Tomatoes.md", &[]),
            ("Home/House jobs.md", &["Shopping"]),
            ("Shopping.md", &[]),
            ("Someday.md", &[]),
        ])
    }

    const KITCHEN: &str = "Garden/Kitchen garden.md";

    fn open(kind: Kind, motion: bool) -> (gtk::Window, Rc<Graph>) {
        crate::load_css();
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(motion);
        let window = gtk::Window::new();
        window.add_css_class("notes");
        window.set_default_size(1000, 700);
        let graph = Graph::new(kind);
        window.set_child(Some(&graph.widget));
        window.present();
        (window, graph)
    }

    fn pump(time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait(until: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !until() {
            assert!(Instant::now() < deadline, "the map never got there");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn at_rest(graph: &Graph) -> bool {
        !graph.nodes.borrow().is_empty() && graph.clock.get() >= SETTLE && graph.size.get().0 > 0.0
    }

    /// Waits for the vault's dots to be up and at rest.
    fn shown(graph: &Graph, vault: &Vault) {
        wait(|| at_rest(graph) && graph.nodes.borrow().len() == vault.notes.len());
        pump(Duration::from_millis(100));
    }

    fn paths(graph: &Graph) -> Vec<String> {
        let nodes = graph.nodes.borrow();
        nodes.iter().map(|node| node.path.clone()).collect()
    }

    fn named(graph: &Graph) -> Vec<String> {
        let nodes = graph.nodes.borrow();
        nodes
            .iter()
            .filter(|node| node.name.is_visible())
            .map(|node| node.name.text().to_string())
            .collect()
    }

    fn dot(graph: &Graph, path: &str) -> (gtk::Button, gtk::Box) {
        let nodes = graph.nodes.borrow();
        let node = nodes.iter().find(|node| node.path == path).unwrap();
        (node.button.clone(), node.dot.clone())
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_newer_show_drops_an_older_layouts_result() {
        let (window, graph) = open(Kind::Page, false);
        graph.show(&garden(), None);
        let first = graph.asked.get();
        let newer = vault(&[("Ferry.md", &["Tent"]), ("Tent.md", &[])]);
        graph.show(&newer, None);
        shown(&graph, &newer);
        assert_eq!(paths(&graph), ["Ferry.md", "Tent.md"]);
        assert!(!graph.land(first, &[(0.0, 0.0); 6]));
        assert_eq!(paths(&graph), ["Ferry.md", "Tent.md"]);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn dots_wear_their_folders_colours_and_the_open_note_and_its_links_stand_out() {
        let (window, graph) = open(Kind::Page, false);
        let vault = garden();
        graph.show(&vault, Some(KITCHEN));
        shown(&graph, &vault);
        let kitchen = dot(&graph, KITCHEN).1;
        assert!(kitchen.has_css_class("dot-green") && kitchen.has_css_class("current"));
        assert!(
            dot(&graph, "Home/House jobs.md")
                .1
                .has_css_class("dot-orange")
        );
        assert!(dot(&graph, "Shopping.md").1.has_css_class("dot-gray"));
        assert!(dot(&graph, "Shopping.md").1.has_css_class("near"));
        assert!(!dot(&graph, "Someday.md").1.has_css_class("near"));
        // Three links against none: the bigger dot.
        assert!(kitchen.width() > dot(&graph, "Someday.md").1.width());
        assert_eq!(
            graph.caption.text(),
            "6 notes, 4 links. Click a note to open it."
        );
        assert!(graph.caption.is_visible());
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_dots_name_is_written_out_and_only_a_very_long_one_is_cut() {
        let (window, graph) = open(Kind::Page, false);
        let long = "A title that goes on far past what a pill can hold";
        let file = format!("{long}.md");
        let vault = vault(&[("Kitchen garden.md", &[]), (&file, &[])]);
        graph.show(&vault, None);
        shown(&graph, &vault);
        let nodes = graph.nodes.borrow();
        for node in nodes.iter() {
            let cut = node.name.layout().is_ellipsized();
            assert_eq!(cut, node.name.text() == long, "{}", node.name.text());
            // Cut, it still says most of what a pill has room for.
            assert!(node.name.width() > 60, "{}", node.name.width());
        }
        drop(nodes);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn every_dot_has_its_notes_name_and_is_reached_with_the_keyboard() {
        let (window, graph) = open(Kind::Page, false);
        let vault = garden();
        graph.show(&vault, None);
        shown(&graph, &vault);
        // A dot that has stepped back is still a dot.
        graph.light(Some(HashSet::from([KITCHEN.to_owned()])));
        pump(Duration::from_millis(100));
        let buttons: Vec<gtk::Button> = paths(&graph)
            .iter()
            .map(|path| dot(&graph, path).0)
            .collect();
        for (button, note) in buttons.iter().zip(paths(&graph)) {
            assert!(gtk::test_accessible_has_property(
                button,
                gtk::AccessibleProperty::Label
            ));
            // Nothing of its own to lie over the card of the note.
            assert_eq!(button.tooltip_text(), None, "{note}");
        }
        let mut reached = Vec::new();
        for _ in 0..buttons.len() * 2 {
            window.child_focus(gtk::DirectionType::TabForward);
            if let Some(widget) = gtk::prelude::GtkWindowExt::focus(&window) {
                reached.push(widget);
            }
        }
        assert!(
            buttons
                .iter()
                .all(|button| reached.contains(button.upcast_ref()))
        );
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_dot_opens_its_note_and_reports_the_keyboard_on_it() {
        let (window, graph) = open(Kind::Page, false);
        let opened = Rc::new(RefCell::new(Vec::new()));
        let pointed = Rc::new(RefCell::new(Vec::new()));
        let into = opened.clone();
        graph.connect_open(move |path| into.borrow_mut().push(path));
        let into = pointed.clone();
        graph
            .connect_hover(move |over: Pointed| into.borrow_mut().push(over.map(|(path, _)| path)));
        let vault = garden();
        graph.show(&vault, None);
        shown(&graph, &vault);
        let button = dot(&graph, KITCHEN).0;
        button.emit_clicked();
        assert_eq!(*opened.borrow(), [KITCHEN]);
        button.grab_focus();
        gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
        // The session's own pointer may have passed over a dot before.
        assert!(
            pointed
                .borrow()
                .ends_with(&[Some(KITCHEN.to_owned()), None])
        );
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_lit_set_keeps_its_strength_and_its_names_and_the_rest_is_faint() {
        let (window, graph) = open(Kind::Banner, false);
        let vault = garden();
        graph.show(&vault, None);
        shown(&graph, &vault);
        assert_eq!(graph.widget.height_request(), BANNER_HEIGHT);
        assert!(!graph.caption.is_visible());
        graph.light(Some(HashSet::from([KITCHEN.to_owned()])));
        pump(Duration::from_millis(100));
        assert_eq!(named(&graph), ["Kitchen garden"]);
        assert!((dot(&graph, KITCHEN).1.opacity() - 1.0).abs() < 0.01);
        assert!((dot(&graph, "Shopping.md").1.opacity() - FAINT).abs() < 0.01);
        graph.light(None);
        pump(Duration::from_millis(100));
        assert!((dot(&graph, "Shopping.md").1.opacity() - 1.0).abs() < 0.01);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_pointed_note_stands_in_for_the_open_one_and_the_rest_is_faint() {
        let (window, graph) = open(Kind::Page, false);
        let vault = garden();
        graph.show(&vault, Some(KITCHEN));
        shown(&graph, &vault);
        graph.point_at(Some("Home/House jobs.md"));
        pump(Duration::from_millis(100));
        let (house, shopping) = (
            dot(&graph, "Home/House jobs.md").1,
            dot(&graph, "Shopping.md").1,
        );
        assert!(house.has_css_class("current") && shopping.has_css_class("near"));
        assert!((shopping.opacity() - 1.0).abs() < 0.01);
        assert!(!dot(&graph, KITCHEN).1.has_css_class("current"));
        assert!((dot(&graph, KITCHEN).1.opacity() - FAINT).abs() < 0.01);
        // Its name stays, as faint as its dot.
        let faint = graph
            .nodes
            .borrow()
            .iter()
            .find(|node| node.path == KITCHEN)
            .map(|node| node.name.opacity())
            .unwrap();
        assert!((faint - FAINT).abs() < 0.01);
        graph.point_at(None);
        assert!(dot(&graph, KITCHEN).1.has_css_class("current"));
        assert!((dot(&graph, "Someday.md").1.opacity() - 1.0).abs() < 0.01);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_letters_fade_takes_its_time_and_the_names_follow() {
        let (window, graph) = open(Kind::Banner, true);
        let vault = garden();
        graph.show(&vault, None);
        shown(&graph, &vault);
        let other = dot(&graph, "Shopping.md").1;
        graph.fade_to(Some(HashSet::from([KITCHEN.to_owned()])));
        assert!((other.opacity() - 1.0).abs() < 0.01);
        assert!(named(&graph).is_empty());
        wait(|| graph.faded.get() >= NAMES_BACK);
        assert!((other.opacity() - FAINT).abs() < 0.01);
        assert_eq!(named(&graph), ["Kitchen garden"]);
        assert!(!graph.fading.running() || graph.faded.get() >= NAMES_BACK);
        // With motion off, or the map away, it is all there at once.
        window.set_visible(false);
        graph.fade_to(None);
        assert!((other.opacity() - 1.0).abs() < 0.01);
        assert_eq!(graph.faded.get(), NAMES_BACK);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn with_reduce_motion_the_map_opens_settled() {
        let (window, graph) = open(Kind::Page, false);
        let vault = garden();
        graph.show(&vault, Some(KITCHEN));
        wait(|| !graph.nodes.borrow().is_empty());
        assert_eq!(graph.clock.get(), SETTLE);
        shown(&graph, &vault);
        assert!(named(&graph).contains(&"Kitchen garden".to_owned()));
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_open_note_lights_late_in_the_settle_and_names_arrive_at_rest() {
        let (window, graph) = open(Kind::Page, false);
        let vault = garden();
        graph.show(&vault, Some(KITCHEN));
        shown(&graph, &vault);
        graph.step(0.34);
        assert!(!dot(&graph, KITCHEN).1.has_css_class("current"));
        assert!(named(&graph).is_empty());
        graph.step(LIGHTS);
        assert!(dot(&graph, KITCHEN).1.has_css_class("current"));
        assert!(named(&graph).is_empty());
        graph.step(SETTLE);
        assert!(!named(&graph).is_empty());
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_settle_runs_once_and_stops_while_the_map_is_hidden() {
        let (window, graph) = open(Kind::Page, true);
        let vault = garden();
        graph.show(&vault, None);
        wait(|| !graph.nodes.borrow().is_empty());
        window.set_visible(false);
        let at = graph.clock.get();
        assert!(at < SETTLE);
        pump(Duration::from_millis(900));
        assert_eq!(graph.clock.get(), at);
        window.present();
        shown(&graph, &vault);
        // Neither a new open note nor coming back starts it again.
        graph.show(&vault, Some(KITCHEN));
        window.set_visible(false);
        window.present();
        pump(Duration::from_millis(100));
        assert_eq!(graph.clock.get(), SETTLE);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn four_hundred_and_twelve_notes_open_without_holding_the_main_loop() {
        // Five folders' worth, six of them linked by many.
        let folders = ["Garden/", "Home/", "Reading/", "Trips/", ""];
        let paths: Vec<String> = (0..412)
            .map(|i| format!("{}Note {i:03}.md", folders[i % 5]))
            .collect();
        let links: Vec<Vec<String>> = (0..412)
            .map(|i| {
                let mut links = Vec::new();
                if i >= 6 {
                    links.push(format!("Note {:03}", i % 6));
                }
                if i % 5 == 0 && i > 10 {
                    links.push(format!("Note {:03}", i - 1));
                }
                links
            })
            .collect();
        let links: Vec<Vec<&str>> = links
            .iter()
            .map(|links| links.iter().map(String::as_str).collect())
            .collect();
        let notes: Vec<(&str, &[&str])> = paths
            .iter()
            .zip(&links)
            .map(|(path, links)| (path.as_str(), links.as_slice()))
            .collect();
        let vault = vault(&notes);
        let (window, graph) = open(Kind::Page, true);
        pump(Duration::from_millis(300));

        let began = Instant::now();
        graph.show(&vault, Some("Garden/Note 000.md"));
        let mut worst = began.elapsed();
        let mut after = 0;
        while after < 100 {
            let turn = Instant::now();
            glib::MainContext::default().iteration(false);
            worst = worst.max(turn.elapsed());
            std::thread::sleep(Duration::from_millis(2));
            after += u32::from(at_rest(&graph));
            assert!(began.elapsed() < Duration::from_secs(20), "never at rest");
        }
        eprintln!("412 notes: the main loop was held for {worst:?} at most");
        assert!(worst < Duration::from_millis(100), "{worst:?}");
        assert_eq!(graph.nodes.borrow().len(), 412);
        // Only the best linked are named, and of those the ones that have room.
        assert!(
            (1..=HUBS).contains(&named(&graph).len()),
            "{:?}",
            named(&graph)
        );
        window.destroy();
    }
}
