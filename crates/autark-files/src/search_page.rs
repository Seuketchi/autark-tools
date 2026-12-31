//! The page of search results. A search that takes a while gets its picture over the rows: rings running out from a
//! lens, the folders being read and what has been found, coming forward. When it ends the finds line up and the
//! picture goes. It moves only while it is on screen, and not at all under Reduce motion.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::{kit, motion, theme};
use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib, pango};

use crate::entry::Entry;
use crate::menus::Ctx;
use crate::search::Hit;
use crate::window::Window;
use crate::{icons, page, speak};

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

const HEIGHT: i32 = 330;
/// The width the places below were drawn for; a narrower picture brings them closer.
const WIDTH: f64 = 932.0;
/// How far down the lens is, and how large.
const CENTRE: f64 = 168.0;
const LENS: f64 = 32.0;
/// Each ring's radius and strength at rest.
const RINGS: [(f64, f64); 5] = [
    (70.0, 0.2),
    (124.0, 0.14),
    (184.0, 0.1),
    (250.0, 0.07),
    (330.0, 0.05),
];
/// Seconds a ring takes to reach the next one's place, a find to come forward, and the finds to line up.
const RUN: f64 = 1.6;
const COMES: f64 = 0.22;
const SORTS: f64 = 0.4;
/// Where the finds stand, from the lens: the first found nearest.
const FINDS: [(f64, f64); 6] = [
    (-68.0, 96.0),
    (-142.0, -58.0),
    (142.0, -64.0),
    (232.0, 58.0),
    (-264.0, 62.0),
    (360.0, -46.0),
];
/// How far apart they stand in line at the end.
const APART: f64 = 120.0;
/// Where the folders being read are named, and how long a name stays before the next, so it can be read.
const LOOKED: [(f64, f64); 3] = [(-366.0, -45.0), (134.0, 129.0), (374.0, 113.0)];
const READ: Duration = Duration::from_millis(400);

const LENS_SIGN: &str = "M4 10.5A6.5 6.5 0 0 1 17 10.5A6.5 6.5 0 0 1 4 10.5ZM15.5 15.5L20.5 20.5";
const FOLDER_SIGN: &str = "M3 18L3 6.5A1.5 1.5 0 0 1 4.5 5L9 5L11.4 7.5L19.5 7.5A1.5 1.5 0 0 1 21 9L21 18\
     A1.5 1.5 0 0 1 19.5 19.5L4.5 19.5A1.5 1.5 0 0 1 3 18Z";

/// The window's picture, and what the search under way has for it.
#[derive(Default)]
struct Part {
    stage: RefCell<Option<Rc<Stage>>>,
    /// Where the search looks.
    root: RefCell<PathBuf>,
    /// The first finds, as many as the picture has places for.
    found: RefCell<Vec<Entry>>,
    /// The picture is this search's: its finds are on it.
    up: Cell<bool>,
}

/// How far the picture has got.
#[derive(Clone, Copy, PartialEq, Debug)]
enum End {
    Searching,
    /// The finds are to line up, from the next frame on.
    Due,
    /// They have been lining up since this many seconds.
    Sorting(f64),
}

struct Find {
    card: gtk::Widget,
    /// When it came, in the picture's seconds.
    born: Cell<Option<f64>>,
}

/// What moves, as of the last frame.
struct Scene {
    finds: RefCell<Vec<Find>>,
    looked: [(gtk::Box, gtk::Label); 3],
    /// Seconds since the picture came on screen.
    time: Cell<f64>,
    end: Cell<End>,
}

impl Scene {
    /// How far the finds have lined up, 0 to 1.
    fn sorted(&self) -> f64 {
        match self.end.get() {
            End::Sorting(since) => {
                motion::ease(((self.time.get() - since) / SORTS).clamp(0.0, 1.0))
            }
            _ => 0.0,
        }
    }

    /// Where the middle of `child` goes in a picture `width` wide, if it is one the scene places.
    fn place(&self, child: &gtk::Widget, width: f64) -> Option<(f64, f64)> {
        let scale = (width / WIDTH).min(1.0);
        let at =
            |(x, y): (f64, f64), near: f64| (width / 2.0 + x * scale * near, CENTRE + y * near);
        if let Some(n) = self
            .looked
            .iter()
            .position(|(pill, _)| pill.upcast_ref::<gtk::Widget>() == child)
        {
            return Some(at(LOOKED[n], 1.0));
        }
        let finds = self.finds.borrow();
        let n = finds.iter().position(|find| &find.card == child)?;
        let came = match finds[n].born.get() {
            _ if !motion::enabled() => 1.0,
            Some(born) => motion::ease(((self.time.get() - born) / COMES).clamp(0.0, 1.0)),
            None => 0.0,
        };
        let (x, y) = at(FINDS[n], 0.6 + 0.4 * came);
        let line = width / 2.0 + (n as f64 - (finds.len() as f64 - 1.0) / 2.0) * APART * scale;
        let sorted = self.sorted();
        Some((x + (line - x) * sorted, y + (CENTRE - y) * sorted))
    }
}

struct Stage {
    root: gtk::Overlay,
    rings: gtk::DrawingArea,
    scene: Rc<Scene>,
    drive: motion::Drive,
    /// When a folder was last named, and which pill is next.
    named: Cell<Option<Instant>>,
    next: Cell<usize>,
}

impl Stage {
    fn new(win: &Window) -> Rc<Self> {
        let root = kit::picture(HEIGHT);
        root.add_css_class("search-stage");
        speak::name(&root, "Searching");
        let rings = gtk::DrawingArea::new();
        rings.set_can_target(false);
        root.add_overlay(&rings);
        let says = gtk::Label::builder()
            .label("Searching…")
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(24)
            .margin_top(18)
            .build();
        says.add_css_class("search-says");
        root.add_overlay(&says);
        let looked = std::array::from_fn(|_| {
            let pill = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            pill.add_css_class("search-looked");
            pill.set_visible(false);
            pill.append(&kit::sign(FOLDER_SIGN, 14, |palette| &palette.text));
            let name = gtk::Label::builder()
                .ellipsize(pango::EllipsizeMode::Middle)
                .max_width_chars(16)
                .build();
            pill.append(&name);
            root.add_overlay(&pill);
            (pill, name)
        });
        let scene = Rc::new(Scene {
            finds: RefCell::default(),
            looked,
            time: Cell::new(0.0),
            end: Cell::new(End::Searching),
        });
        let drawn = Rc::downgrade(&scene);
        rings.set_draw_func(move |_, cr, width, _| {
            if let Some(scene) = drawn.upgrade() {
                draw(cr, &scene, f64::from(width));
            }
        });
        let placed = Rc::downgrade(&scene);
        root.connect_get_child_position(move |root, child| {
            let (x, y) = placed.upgrade()?.place(child, f64::from(root.width()))?;
            let (_, size) = child.preferred_size();
            Some(gdk::Rectangle::new(
                (x - f64::from(size.width()) / 2.0).round() as i32,
                (y - f64::from(size.height()) / 2.0).round() as i32,
                size.width(),
                size.height(),
            ))
        });
        let this = Rc::new(Self {
            root,
            rings,
            scene,
            drive: motion::Drive::default(),
            named: Cell::new(None),
            next: Cell::new(0),
        });
        let (me, window) = (Rc::downgrade(&this), win.me.clone());
        this.root.connect_map(move |_| {
            if let Some(this) = me.upgrade() {
                this.run(&window);
            }
            // Thumbnails asked for before it was on screen are waiting to be looked at again.
            let window = window.clone();
            glib::idle_add_local_once(move || {
                if let Some(win) = window.upgrade() {
                    win.app.thumbnails.nudge();
                }
            });
        });
        let me = Rc::downgrade(&this);
        this.root.connect_unmap(move |_| {
            if let Some(this) = me.upgrade() {
                this.drive.stop();
            }
        });
        this
    }

    /// Moves the picture for as long as it is on screen, unless Reduce motion says not to.
    fn run(self: &Rc<Self>, win: &std::rc::Weak<Window>) {
        if !motion::enabled() {
            return;
        }
        let (me, win) = (Rc::downgrade(self), win.clone());
        // The picture's time goes on from where it was when it left the screen.
        let (began, had) = (Cell::new(None), self.scene.time.get());
        self.drive.start(&self.root, move |now| {
            let (Some(this), Some(win)) = (me.upgrade(), win.upgrade()) else {
                return false;
            };
            let first = began.get().unwrap_or(now - (had * 1e6) as i64);
            began.set(Some(first));
            this.step(&win, (now - first) as f64 / 1e6)
        });
    }

    fn step(&self, win: &Window, seconds: f64) -> bool {
        let scene = &self.scene;
        scene.time.set(seconds);
        // Reduce motion was turned on meanwhile: everything goes to rest.
        if !motion::enabled() {
            if scene.end.get() == End::Searching {
                for find in scene.finds.borrow().iter() {
                    find.card.set_opacity(1.0);
                }
                self.root.queue_allocate();
                self.rings.queue_draw();
            } else {
                page::header(win, None);
            }
            return false;
        }
        for find in scene.finds.borrow().iter() {
            let born = find.born.get().unwrap_or(seconds);
            find.born.set(Some(born));
            find.card
                .set_opacity(motion::ease(((seconds - born) / COMES).clamp(0.0, 1.0)));
        }
        match scene.end.get() {
            End::Searching => {}
            End::Due => scene.end.set(End::Sorting(seconds)),
            End::Sorting(since) if seconds - since >= SORTS => {
                page::header(win, None);
                return false;
            }
            End::Sorting(_) => {
                let fade = 1.0 - scene.sorted();
                for (pill, _) in &scene.looked {
                    pill.set_opacity(fade);
                }
            }
        }
        self.root.queue_allocate();
        self.rings.queue_draw();
        true
    }

    /// Starts over for another search.
    fn reset(&self) {
        for find in self.scene.finds.take() {
            self.root.remove_overlay(&find.card);
        }
        for (pill, _) in &self.scene.looked {
            pill.set_visible(false);
            pill.set_opacity(1.0);
        }
        self.scene.end.set(End::Searching);
        self.named.set(None);
        self.next.set(0);
        self.rings.queue_draw();
    }

    fn add(&self, win: &Window, entry: &Entry) {
        let card = card(win, entry);
        card.set_opacity(if motion::enabled() { 0.0 } else { 1.0 });
        self.scene.finds.borrow_mut().push(Find {
            card: card.clone(),
            born: Cell::new(None),
        });
        self.root.add_overlay(&card);
    }

    /// Names `folder`, which is being read, unless a name has only just come.
    fn reading(&self, folder: &str) {
        let looked = &self.scene.looked;
        if self.named.get().is_some_and(|at| at.elapsed() < READ)
            || looked
                .iter()
                .any(|(pill, name)| pill.get_visible() && name.label() == folder)
        {
            return;
        }
        let (pill, name) = &looked[self.next.get() % looked.len()];
        name.set_label(folder);
        pill.set_visible(true);
        self.named.set(Some(Instant::now()));
        self.next.set(self.next.get() + 1);
    }
}

/// The rings and the lens they leave. At rest, and under Reduce motion, the rings stand where the design has them.
fn draw(cr: &cairo::Context, scene: &Scene, width: f64) {
    let look = theme::look();
    let blue = gdk::RGBA::parse(theme::now(&look.palette.sys_blue)).unwrap_or(gdk::RGBA::BLUE);
    let fade = 1.0 - scene.sorted();
    let middle = width / 2.0;
    let run = (scene.time.get() % RUN) / RUN;
    let out = 1.0 - (1.0 - run).powi(3);
    let mut from = (LENS, RINGS[0].1);
    for (n, &(radius, strength)) in RINGS.iter().enumerate() {
        let (radius, strength) = if motion::enabled() {
            // Each runs to where the next one set out from; the last fades away.
            let to = if n + 1 == RINGS.len() { 0.0 } else { strength };
            let now = (
                from.0 + (radius - from.0) * out,
                from.1 + (to - from.1) * out,
            );
            from = (radius, strength);
            now
        } else {
            (radius, strength)
        };
        cr.new_path();
        cr.arc(middle, CENTRE, radius, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(
            blue.red().into(),
            blue.green().into(),
            blue.blue().into(),
            strength * fade,
        );
        let _ = cr.fill_preserve();
        cr.set_line_width(1.5);
        let _ = cr.stroke();
    }
    cr.push_group();
    kit::disc(cr, middle, CENTRE, LENS, &look.palette.accent);
    kit::source(cr, &look.palette.on_accent);
    cr.translate(middle - 12.0, CENTRE - 12.0);
    kit::stroke(cr, LENS_SIGN, 24.0);
    let _ = cr.pop_group_to_source();
    let _ = cr.paint_with_alpha(fade);
}

/// A find: how it looks, over its name.
fn card(win: &Window, entry: &Entry) -> gtk::Widget {
    let icon = icons::icon(entry, 84, 70, &win.app.thumbnails);
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::End);
    icon.set_vexpand(true);
    let look = gtk::Box::new(gtk::Orientation::Vertical, 0);
    look.set_size_request(96, 72);
    look.append(&icon);
    let name = gtk::Label::builder()
        .label(entry.display_name())
        .ellipsize(pango::EllipsizeMode::Middle)
        .max_width_chars(14)
        .halign(gtk::Align::Center)
        .build();
    name.add_css_class("search-find-name");
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.set_can_target(false);
    card.append(&look);
    card.append(&name);
    card.upcast()
}

/// A search from `root` has begun: what the last one had is forgotten.
pub fn looking(win: &Window, root: &Path) {
    let part = win.part::<Part>();
    part.root.replace(root.to_path_buf());
    part.found.borrow_mut().clear();
    let stage = part.stage.borrow().clone();
    // One still on the window from the search before stays, and takes this one's finds as they come.
    let there = stage
        .as_ref()
        .is_some_and(|stage| stage.root.parent().is_some());
    part.up.set(there);
    if let Some(stage) = stage {
        stage.reset();
    }
}

/// What the search has found since it was last asked, and the folder it is reading.
pub fn news(win: &Window, reading: Option<&Path>, hits: &[Hit]) {
    let part = win.part::<Part>();
    let stage = part.stage.borrow().clone().filter(|_| part.up.get());
    let mut best: Vec<&Hit> = hits.iter().collect();
    best.sort_by_key(|hit| std::cmp::Reverse(hit.score));
    let room = FINDS.len().saturating_sub(part.found.borrow().len());
    for hit in best.into_iter().take(room) {
        part.found.borrow_mut().push(hit.entry.clone());
        if let Some(stage) = &stage {
            stage.add(win, &hit.entry);
        }
    }
    if let Some(stage) = &stage
        && let Some(folder) = reading
        && folder != part.root.borrow().as_path()
        && let Some(name) = folder.file_name()
    {
        stage.reading(&name.to_string_lossy());
    }
}

/// Puts the picture over the rows: the search is taking a while.
pub fn show(win: &Window) {
    let part = win.part::<Part>();
    let made = part.stage.borrow().clone();
    let stage = made.unwrap_or_else(|| {
        let stage = Stage::new(win);
        part.stage.replace(Some(stage.clone()));
        stage
    });
    if !part.up.replace(true) {
        stage.reset();
        let found = part.found.borrow().clone();
        for entry in &found {
            stage.add(win, entry);
        }
    }
    // The window may have taken it down, or never had it.
    if stage.root.parent().is_none() {
        page::header(win, Some(stage.root.clone().upcast()));
    }
}

/// The search has ended: the finds line up and the picture goes, at once if there is no motion to show.
pub fn finish(win: &Window) {
    let stage = win.part::<Part>().stage.borrow().clone();
    let Some(stage) = stage.filter(|stage| stage.root.parent().is_some()) else {
        return;
    };
    if stage.drive.running() && motion::enabled() {
        stage.scene.end.set(End::Due);
    } else {
        page::header(win, None);
    }
}

/// Takes the picture away: there is no search any more.
pub fn dismiss(win: &Window) {
    let stage = win.part::<Part>().stage.borrow().clone();
    if stage.is_some_and(|stage| stage.root.parent().is_some()) {
        page::header(win, None);
    }
}

/// Whether the picture is on the window, and whether it is moving.
#[cfg(test)]
pub fn shown(win: &Window) -> (bool, bool) {
    let stage = win.part::<Part>().stage.borrow().clone();
    stage.map_or((false, false), |stage| {
        (stage.root.parent().is_some(), stage.drive.running())
    })
}

pub fn install(_win: &Rc<Window>) {}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}
