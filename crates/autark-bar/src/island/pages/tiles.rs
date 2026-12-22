//! The rail of tiles that the Controls and Tools pages share: a glyph over a name, an "on" dot, an order and a set of
//! hidden tiles kept in the page's own toml, and (for Tools) an edit mode with drag to reorder, a minus badge to hide and a
//! tray of the hidden ones.
//!
//! [`Layout`] is the order and the hidden set, with no widgets, so it is tested without a compositor. [`Rail`] draws it.
//! Nothing here runs on a timer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use autark_common::audio::{self, Snapshot};
use gtk::prelude::*;
use gtk::{gdk, glib};
use serde::Deserialize;

use super::PageEvent;
use crate::shared::Shared;

/// How many tiles fit across the card (332 px of room: 60 px tiles with 8 px between).
pub const COLUMNS: usize = 5;
const TILE_W: i32 = 60;
const GAP: u32 = 8;

/// How long the card takes to hide (the stage's move) and a moment more: what a tool that looks at the screen waits for.
const HIDE_WAIT: Duration = Duration::from_millis(450);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileDef {
    pub id: &'static str,
    pub title: &'static str,
    /// A `lucide-<name>-symbolic` icon (see `icons.rs`).
    pub icon: &'static str,
}

/// The order of the tiles and which are hidden, as `island-<page>.toml` keeps them:
///
/// ```toml
/// order = ["keep-awake", "mic"]   # the tiles that are named come first, in this order; the rest follow in the default order
/// hidden = ["timer"]              # absent: the page's own default
/// ```
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Layout {
    pub order: Vec<String>,
    pub hidden: Option<Vec<String>>,
}

impl Layout {
    pub fn load(name: &str) -> Layout {
        autark_common::config::load(name)
    }

    /// The file's text. The ids are the page's own words, never anything with a quote in it.
    pub fn to_toml(&self) -> String {
        let list = |ids: &[String]| {
            ids.iter()
                .map(|id| format!("\"{}\"", id.replace(['"', '\\'], "")))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut text = format!("order = [{}]\n", list(&self.order));
        if let Some(hidden) = &self.hidden {
            text.push_str(&format!("hidden = [{}]\n", list(hidden)));
        }
        text
    }

    /// Writes the user's file (`$XDG_CONFIG_HOME/autark/<name>.toml`).
    pub fn save(&self, name: &str) {
        let Some(path) = autark_common::config::paths(name).into_iter().next() else {
            return;
        };
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, self.to_toml()));
        if let Err(err) = written {
            eprintln!("island: {}: {err}", path.display());
        }
    }

    /// Every tile, in order: the ones the file names, then the rest as the page lists them.
    pub fn ordered(&self, defs: &[TileDef]) -> Vec<TileDef> {
        let mut all: Vec<TileDef> = self
            .order
            .iter()
            .filter_map(|id| defs.iter().find(|d| d.id == id))
            .copied()
            .collect();
        for def in defs {
            if !all.iter().any(|d| d.id == def.id) {
                all.push(*def);
            }
        }
        all
    }

    fn hidden_ids<'a>(&'a self, default_hidden: &'a [&'a str]) -> Vec<&'a str> {
        match &self.hidden {
            Some(ids) => ids.iter().map(String::as_str).collect(),
            None => default_hidden.to_vec(),
        }
    }

    /// The tiles on the rail, in order.
    pub fn shown(&self, defs: &[TileDef], default_hidden: &[&str]) -> Vec<TileDef> {
        let hidden = self.hidden_ids(default_hidden);
        let mut tiles = self.ordered(defs);
        tiles.retain(|d| !hidden.contains(&d.id));
        tiles
    }

    /// The tiles in the tray, in order.
    pub fn tray(&self, defs: &[TileDef], default_hidden: &[&str]) -> Vec<TileDef> {
        let hidden = self.hidden_ids(default_hidden);
        let mut tiles = self.ordered(defs);
        tiles.retain(|d| hidden.contains(&d.id));
        tiles
    }

    /// Takes a tile off the rail.
    pub fn hide(&mut self, id: &str, defs: &[TileDef], default_hidden: &[&str]) {
        let mut hidden: Vec<String> = self
            .hidden_ids(default_hidden)
            .into_iter()
            .map(str::to_owned)
            .collect();
        if !hidden.iter().any(|h| h == id) {
            hidden.push(id.to_owned());
        }
        self.order = self.ordered(defs).iter().map(|d| d.id.to_owned()).collect();
        self.hidden = Some(hidden);
    }

    /// Puts a tile back, at the end of the rail.
    pub fn show(&mut self, id: &str, defs: &[TileDef], default_hidden: &[&str]) {
        let hidden: Vec<String> = self
            .hidden_ids(default_hidden)
            .into_iter()
            .filter(|h| *h != id)
            .map(str::to_owned)
            .collect();
        let mut order: Vec<String> = self
            .ordered(defs)
            .iter()
            .map(|d| d.id.to_owned())
            .filter(|d| d != id)
            .collect();
        // The end of the shown ones: after the last tile that is not hidden.
        let at = order
            .iter()
            .rposition(|d| !hidden.contains(d))
            .map_or(0, |i| i + 1);
        order.insert(at.min(order.len()), id.to_owned());
        self.order = order;
        self.hidden = Some(hidden);
    }

    /// Moves a tile in front of `target` (the end of the rail when there is none).
    pub fn move_before(&mut self, id: &str, target: Option<&str>, defs: &[TileDef]) {
        let mut order: Vec<String> = self.ordered(defs).iter().map(|d| d.id.to_owned()).collect();
        let Some(from) = order.iter().position(|d| d == id) else {
            return;
        };
        let moved = order.remove(from);
        let at = target
            .and_then(|t| order.iter().position(|d| d == t))
            .unwrap_or(order.len());
        order.insert(at, moved);
        self.order = order;
    }
}

/// What a tile looks like: a round glyph (Controls) or a rounded square (Tools).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Round,
    Square,
}

/// How a page reaches the Island (`ModulePage::on_event`).
pub type Events = Rc<dyn Fn(PageEvent)>;

type Activate = Box<dyn Fn(&'static str)>;

pub struct Rail {
    pub widget: gtk::Box,
    grid: gtk::Grid,
    tray: gtk::Grid,
    tray_title: gtk::Label,
    defs: Vec<TileDef>,
    name: &'static str,
    default_hidden: &'static [&'static str],
    shape: Shape,
    layout: RefCell<Layout>,
    /// The tiles with their dot on.
    on: RefCell<Vec<&'static str>>,
    editing: Cell<bool>,
    /// The tile the keys are on, once a key moved it.
    cursor: Cell<Option<usize>>,
    on_activate: RefCell<Option<Activate>>,
    on_resize: RefCell<Option<Box<dyn Fn()>>>,
}

impl Rail {
    /// `defs`: the tiles there are on this machine, in the page's default order. `name`: the toml (`island-tools`).
    pub fn new(
        defs: Vec<TileDef>,
        name: &'static str,
        default_hidden: &'static [&'static str],
        shape: Shape,
    ) -> Rc<Rail> {
        static CSS: &str = include_str!("tiles.css");
        thread_local!(static INSTALLED: Cell<bool> = const { Cell::new(false) });
        if !INSTALLED.replace(true) {
            autark_common::theme::install(CSS);
        }
        let grid = gtk::Grid::new();
        let tray = gtk::Grid::new();
        for g in [&grid, &tray] {
            g.set_row_spacing(GAP);
            g.set_column_spacing(GAP);
            // The columns share the card's whole width and each tile sits in the middle of its column, so the rail is not a
            // knot at the left with the rest of the card empty.
            g.set_column_homogeneous(true);
            g.set_hexpand(true);
            g.set_halign(gtk::Align::Fill);
        }
        let tray_title = gtk::Label::builder().label("Hidden").xalign(0.0).build();
        tray_title.add_css_class("island-caption");
        tray_title.set_visible(false);
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.add_css_class("island-rail");
        widget.append(&grid);
        widget.append(&tray_title);
        widget.append(&tray);
        let rail = Rc::new(Rail {
            widget,
            grid,
            tray,
            tray_title,
            defs,
            name,
            default_hidden,
            shape,
            layout: RefCell::new(Layout::load(name)),
            on: RefCell::default(),
            editing: Cell::new(false),
            cursor: Cell::new(None),
            on_activate: RefCell::new(None),
            on_resize: RefCell::new(None),
        });
        rail.redraw();
        rail
    }

    /// What to do with the id of the tile that was chosen.
    pub fn set_on_activate(&self, f: impl Fn(&'static str) + 'static) {
        *self.on_activate.borrow_mut() = Some(Box::new(f));
    }

    /// Called when the rail's height may have changed (a row more or less).
    pub fn set_on_resize(&self, f: impl Fn() + 'static) {
        *self.on_resize.borrow_mut() = Some(Box::new(f));
    }

    /// Puts a tile's dot on or off; redraws only when that changed something.
    pub fn set_on(self: &Rc<Self>, id: &'static str, on: bool) {
        let changed = {
            let mut ids = self.on.borrow_mut();
            let was = ids.contains(&id);
            if on && !was {
                ids.push(id);
            } else if !on && was {
                ids.retain(|i| *i != id);
            }
            on != was
        };
        if changed {
            self.redraw();
        }
    }

    /// The ids of the tiles that are on the rail now, in order.
    pub fn shown_ids(&self) -> Vec<&'static str> {
        self.layout
            .borrow()
            .shown(&self.defs, self.default_hidden)
            .iter()
            .map(|d| d.id)
            .collect()
    }

    pub fn editing(&self) -> bool {
        self.editing.get()
    }

    pub fn set_editing(self: &Rc<Self>, editing: bool) {
        if self.editing.replace(editing) != editing {
            self.cursor.set(None);
            self.redraw();
        }
    }

    fn activate(&self, id: &'static str) {
        if self.editing.get() {
            return;
        }
        if let Some(f) = self.on_activate.borrow().as_ref() {
            f(id);
        }
    }

    /// A key while the page is shown; whether the rail used it: the arrows move, Return chooses, 1 to 9 choose a tile.
    pub fn key(self: &Rc<Self>, key: gdk::Key) -> bool {
        let shown = self.shown_ids();
        let count = shown.len();
        if count == 0 {
            return false;
        }
        if let Some(digit) = key.to_unicode().and_then(|c| c.to_digit(10))
            && (1..=9).contains(&digit)
        {
            if let Some(id) = shown.get(digit as usize - 1) {
                self.activate(id);
            }
            return true;
        }
        let at = self.cursor.get();
        let next = match key {
            gdk::Key::Left => Some(at.map_or(0, |i| i.saturating_sub(1))),
            gdk::Key::Right => Some(at.map_or(0, |i| (i + 1).min(count - 1))),
            gdk::Key::Up => Some(at.map_or(0, |i| i.saturating_sub(COLUMNS))),
            gdk::Key::Down => Some(at.map_or(0, |i| (i + COLUMNS).min(count - 1))),
            gdk::Key::Return | gdk::Key::KP_Enter => {
                if let Some(id) = at.and_then(|i| shown.get(i)) {
                    self.activate(id);
                }
                return at.is_some();
            }
            _ => None,
        };
        let Some(next) = next else { return false };
        if at != Some(next) {
            self.cursor.set(Some(next));
            self.redraw();
        }
        true
    }

    /// A tile: its glyph with the dot, and its name.
    fn button(&self, def: TileDef, hot: bool) -> gtk::Button {
        let glyph = gtk::Image::from_icon_name(def.icon);
        glyph.set_pixel_size(18);
        // In the middle of its circle: a lone child of a box that is wider than it sits at the start otherwise (I21).
        glyph.set_halign(gtk::Align::Center);
        glyph.set_valign(gtk::Align::Center);
        glyph.set_hexpand(true);
        let disc = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        disc.set_halign(gtk::Align::Center);
        disc.set_valign(gtk::Align::Center);
        disc.add_css_class("island-glyph");
        disc.append(&glyph);
        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        dot.add_css_class("island-rail-dot");
        dot.set_halign(gtk::Align::End);
        dot.set_valign(gtk::Align::Start);
        let on = self.on.borrow().contains(&def.id);
        dot.set_visible(on);
        let over = gtk::Overlay::new();
        over.set_child(Some(&disc));
        over.add_overlay(&dot);
        over.set_halign(gtk::Align::Center);
        let name = gtk::Label::builder()
            .label(def.title)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(9)
            .build();
        name.add_css_class("island-rail-name");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        content.append(&over);
        content.append(&name);
        let button = gtk::Button::new();
        button.set_child(Some(&content));
        button.set_size_request(TILE_W, -1);
        button.set_tooltip_text(Some(def.title));
        button.add_css_class("island-rail-tile");
        button.add_css_class(&format!("island-rail-{}", def.id));
        button.add_css_class(match self.shape {
            Shape::Round => "round",
            Shape::Square => "square",
        });
        if on {
            button.add_css_class("on");
        }
        if hot {
            button.add_css_class("hot");
        }
        button
    }

    fn redraw(self: &Rc<Self>) {
        for g in [&self.grid, &self.tray] {
            while let Some(child) = g.first_child() {
                g.remove(&child);
            }
        }
        let (shown, tray) = {
            let layout = self.layout.borrow();
            (
                layout.shown(&self.defs, self.default_hidden),
                layout.tray(&self.defs, self.default_hidden),
            )
        };
        let editing = self.editing.get();
        let cursor = self.cursor.get().filter(|i| *i < shown.len());
        for (i, def) in shown.iter().enumerate() {
            let button = self.button(*def, cursor == Some(i));
            let weak = Rc::downgrade(self);
            let id = def.id;
            button.connect_clicked(move |_| {
                if let Some(rail) = weak.upgrade() {
                    rail.activate(id);
                }
            });
            let cell: gtk::Widget = if editing {
                self.editable(*def, button, true)
            } else {
                button.upcast()
            };
            cell.set_halign(gtk::Align::Center);
            self.grid
                .attach(&cell, (i % COLUMNS) as i32, (i / COLUMNS) as i32, 1, 1);
        }
        self.tray_title.set_visible(editing && !tray.is_empty());
        if editing {
            for (i, def) in tray.iter().enumerate() {
                let button = self.button(*def, false);
                let cell = self.editable(*def, button, false);
                cell.set_halign(gtk::Align::Center);
                self.tray
                    .attach(&cell, (i % COLUMNS) as i32, (i / COLUMNS) as i32, 1, 1);
            }
        }
        if let Some(f) = self.on_resize.borrow().as_ref() {
            f();
        }
    }

    /// A tile in edit mode: a badge (minus on the rail, plus in the tray), and a tile that can be dragged to another's place.
    fn editable(self: &Rc<Self>, def: TileDef, button: gtk::Button, on_rail: bool) -> gtk::Widget {
        let badge = gtk::Button::from_icon_name(if on_rail {
            "lucide-minus-symbolic"
        } else {
            "lucide-plus-symbolic"
        });
        badge.add_css_class("island-rail-badge");
        badge.set_halign(gtk::Align::Start);
        badge.set_valign(gtk::Align::Start);
        badge.set_tooltip_text(Some(if on_rail { "Hide" } else { "Show" }));
        crate::island::speak::name(
            &badge,
            &format!("{} {}", if on_rail { "Hide" } else { "Show" }, def.title),
        );
        let weak = Rc::downgrade(self);
        badge.connect_clicked(move |_| {
            let weak = weak.clone();
            // The tile is about to be replaced: that is done once the click is over.
            glib::idle_add_local_once(move || {
                if let Some(rail) = weak.upgrade() {
                    rail.change(|layout, defs, hidden| {
                        if on_rail {
                            layout.hide(def.id, defs, hidden);
                        } else {
                            layout.show(def.id, defs, hidden);
                        }
                    });
                }
            });
        });
        let over = gtk::Overlay::new();
        over.set_child(Some(&button));
        over.add_overlay(&badge);
        if on_rail {
            let source = gtk::DragSource::new();
            source.set_actions(gdk::DragAction::MOVE);
            source.connect_prepare(move |_, _, _| {
                Some(gdk::ContentProvider::for_value(&def.id.to_value()))
            });
            button.add_controller(source);
            let target = gtk::DropTarget::new(String::static_type(), gdk::DragAction::MOVE);
            let weak = Rc::downgrade(self);
            target.connect_drop(move |_, value, _, _| {
                let Ok(from) = value.get::<String>() else {
                    return false;
                };
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(rail) = weak.upgrade() {
                        rail.change(|layout, defs, _| {
                            layout.move_before(&from, Some(def.id), defs)
                        });
                    }
                });
                true
            });
            button.add_controller(target);
        }
        over.upcast()
    }

    /// Changes the layout, keeps it in the toml and draws it again.
    fn change(self: &Rc<Self>, edit: impl FnOnce(&mut Layout, &[TileDef], &[&str])) {
        edit(
            &mut self.layout.borrow_mut(),
            &self.defs,
            self.default_hidden,
        );
        self.layout.borrow().save(self.name);
        self.cursor.set(None);
        self.redraw();
    }
}

/// Hides the card and runs `argv` once it has gone, for a tool that looks at the screen or opens its own window. The wait is
/// a single one-shot of a moment, from the click, and not a timer that is left running.
pub fn run_after_hide(events: &Option<Events>, argv: &'static [&'static str]) {
    if let Some(events) = events {
        events(PageEvent::Close);
    }
    glib::timeout_add_local_once(HIDE_WAIT, move || {
        autark_common::launch::run_later("island", argv);
    });
}

/// Passes on the latest value of a drag at most once in `SPACING`, so that a slider does not start a program for every pixel.
pub struct Throttle {
    send: Box<dyn Fn(f64)>,
    pending: Cell<Option<f64>>,
    timer: RefCell<Option<glib::SourceId>>,
}

pub const SPACING: Duration = Duration::from_millis(60);

impl Throttle {
    pub fn new(send: impl Fn(f64) + 'static) -> Rc<Throttle> {
        Rc::new(Throttle {
            send: Box::new(send),
            pending: Cell::new(None),
            timer: RefCell::new(None),
        })
    }

    pub fn push(self: &Rc<Self>, value: f64) {
        self.pending.set(Some(value));
        if self.timer.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        *self.timer.borrow_mut() = Some(glib::timeout_add_local_once(SPACING, move || {
            if let Some(this) = weak.upgrade() {
                this.timer.borrow_mut().take();
                if let Some(value) = this.pending.take() {
                    (this.send)(value);
                }
            }
        }));
    }

    /// Sends what is waiting now and removes the timer.
    pub fn flush(&self) {
        if let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
        if let Some(value) = self.pending.take() {
            (self.send)(value);
        }
    }
}

/// What PipeWire says, watched once and from the first time a page that shows it is opened: the Island has no source of its
/// own for it, and the bar's belongs to the bar's widgets. (PipeWire runs its own thread and wakes it only when
/// something changes.)
pub fn audio() -> Shared<Snapshot> {
    thread_local!(static SOURCE: RefCell<Option<Shared<Snapshot>>> = const { RefCell::new(None) });
    SOURCE.with(|cell| {
        cell.borrow_mut()
            .get_or_insert_with(|| {
                let shared = Shared::new(Snapshot::default());
                let received = audio::spawn();
                glib::spawn_future_local({
                    let shared = shared.clone();
                    async move {
                        while let Ok(update) = received.recv().await {
                            shared.set(update);
                        }
                        shared.set(Snapshot::default());
                    }
                });
                shared
            })
            .clone()
    })
}

/// The arguments of `wpctl` that toggle the default microphone.
pub const MIC_TOGGLE: [&str; 3] = ["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"];

pub fn toggle_mic() {
    audio::wpctl(&MIC_TOGGLE);
}

/// Whether the default microphone is muted.
pub fn mic_muted(snapshot: &Snapshot) -> bool {
    snapshot
        .input()
        .and_then(|device| device.level)
        .is_some_and(|level| level.muted)
}

/// A rail in edit mode, with a badge on each tile, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let defs = super::tools::TOOLS.to_vec();
    let rail = Rail::new(defs, "speak-test", &[], Shape::Round);
    rail.set_editing(true);
    rail.widget.clone().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFS: [TileDef; 4] = [
        TileDef {
            id: "a",
            title: "A",
            icon: "a-symbolic",
        },
        TileDef {
            id: "b",
            title: "B",
            icon: "b-symbolic",
        },
        TileDef {
            id: "c",
            title: "C",
            icon: "c-symbolic",
        },
        TileDef {
            id: "d",
            title: "D",
            icon: "d-symbolic",
        },
    ];

    fn ids(tiles: Vec<TileDef>) -> Vec<&'static str> {
        tiles.iter().map(|d| d.id).collect()
    }

    /// What the file says, read back the way the loader reads it. (The crate has no toml parser; the text is a TOML subset
    /// that is also JSON once its lines are in braces, so serde_json stands in, as in `config.rs`.)
    fn read(text: &str) -> Layout {
        let fields: Vec<String> = text
            .lines()
            .map(|line| {
                let (key, value) = line.split_once(" = ").unwrap();
                format!("\"{key}\": {value}")
            })
            .collect();
        serde_json::from_str(&format!("{{{}}}", fields.join(","))).unwrap()
    }

    #[test]
    fn with_no_file_the_tiles_are_in_the_pages_order_and_its_default_ones_are_hidden() {
        let layout = Layout::default();
        assert_eq!(ids(layout.shown(&DEFS, &["c"])), ["a", "b", "d"]);
        assert_eq!(ids(layout.tray(&DEFS, &["c"])), ["c"]);
        assert_eq!(layout.to_toml(), "order = []\n");
    }

    #[test]
    fn the_order_and_the_hidden_tiles_survive_the_toml_and_unknown_or_new_tiles_are_handled() {
        let mut layout = Layout::default();
        layout.move_before("d", Some("a"), &DEFS);
        layout.hide("b", &DEFS, &["c"]);
        assert_eq!(ids(layout.shown(&DEFS, &["c"])), ["d", "a"]);
        assert_eq!(ids(layout.tray(&DEFS, &["c"])), ["b", "c"]);
        let text = layout.to_toml();
        assert_eq!(
            text,
            "order = [\"d\", \"a\", \"b\", \"c\"]\nhidden = [\"c\", \"b\"]\n"
        );
        let back = read(&text);
        assert_eq!(back, layout);
        assert_eq!(ids(back.shown(&DEFS, &["c"])), ["d", "a"]);
        // A tile the file names that is gone is left out, and one that is new comes last.
        let old = read("order = [\"x\", \"c\"]\nhidden = []\n");
        assert_eq!(ids(old.shown(&DEFS, &[])), ["c", "a", "b", "d"]);
    }

    #[test]
    fn a_hidden_tile_comes_back_at_the_end_of_the_rail_and_dragging_puts_one_before_another() {
        let mut layout = Layout::default();
        layout.show("c", &DEFS, &["c"]);
        assert_eq!(ids(layout.shown(&DEFS, &["c"])), ["a", "b", "d", "c"]);
        assert!(layout.tray(&DEFS, &["c"]).is_empty());
        layout.move_before("c", Some("b"), &DEFS);
        assert_eq!(ids(layout.shown(&DEFS, &["c"])), ["a", "c", "b", "d"]);
        // No target: the end.
        layout.move_before("a", None, &DEFS);
        assert_eq!(ids(layout.shown(&DEFS, &["c"])), ["c", "b", "d", "a"]);
        // A tile that does not exist moves nothing.
        layout.move_before("zzz", Some("a"), &DEFS);
        assert_eq!(ids(layout.shown(&DEFS, &["c"])), ["c", "b", "d", "a"]);
    }

    #[test]
    fn the_mic_tile_toggles_the_default_source_with_wpctl() {
        assert_eq!(
            MIC_TOGGLE.join(" "),
            "set-mute @DEFAULT_AUDIO_SOURCE@ toggle"
        );
        let level = |muted| audio::Level { volume: 0.5, muted };
        let input = |muted| audio::Device {
            id: 7,
            name: "mic".into(),
            nick: "Mic".into(),
            kind: "Internal",
            level: Some(level(muted)),
        };
        let snapshot = |muted| Snapshot {
            inputs: vec![input(muted)],
            default_input: Some(7),
            ..Snapshot::default()
        };
        assert!(mic_muted(&snapshot(true)));
        assert!(!mic_muted(&snapshot(false)));
        assert!(!mic_muted(&Snapshot::default()));
    }

    #[test]
    fn a_file_with_a_key_we_do_not_know_is_refused() {
        assert!(serde_json::from_str::<Layout>("{\"colour\": 3}").is_err());
    }
}
