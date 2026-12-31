//! Display: the monitors drawn as arranged (drag one to move it), the chosen one's brightness, scale, resolution,
//! refresh rate and rotation, night light, and the way to the Graphics card page. Monitors go through `org.autark.Displays1`, which
//! remembers each arrangement; brightness through logind, which may set the backlight without root.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;
use serde::{Deserialize, Serialize};

use autark_common::{theme, wallpaper};

use crate::ui::live;
use crate::{bus, config, ui};

#[zbus::proxy(
    interface = "org.autark.Displays1",
    default_service = "org.autark.Displays1",
    default_path = "/org/autark/Displays1"
)]
trait Displays {
    fn list(&self) -> zbus::Result<String>;
    fn apply(&self, outputs: &str) -> zbus::Result<()>;
    #[zbus(name = "Try")]
    fn try_outputs(&self, outputs: &str) -> zbus::Result<()>;
    fn keep(&self) -> zbus::Result<()>;
    fn revert(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    fn changed(&self, heads: &str) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1/session/auto"
)]
trait Session {
    fn set_brightness(&self, subsystem: &str, name: &str, brightness: u32) -> zbus::Result<()>;
}

/// `autark-displays`' monitor, as `List` gives it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Mode {
    width: i32,
    height: i32,
    /// Millihertz.
    refresh: i32,
    preferred: bool,
}

impl Mode {
    fn text(&self) -> String {
        format!(
            "{}x{}@{:.2}",
            self.width,
            self.height,
            f64::from(self.refresh) / 1000.0
        )
    }

    fn hertz(&self) -> String {
        let hertz = f64::from(self.refresh) / 1000.0;
        if (hertz - hertz.round()).abs() < 0.05 {
            format!("{hertz:.0} Hz")
        } else {
            format!("{hertz:.2} Hz")
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Head {
    name: String,
    description: String,
    make: String,
    model: String,
    physical: (i32, i32),
    modes: Vec<Mode>,
    enabled: bool,
    mode: Option<Mode>,
    x: i32,
    y: i32,
    scale: f64,
    transform: String,
}

impl Head {
    fn internal(&self) -> bool {
        ["eDP", "LVDS", "DSI"]
            .iter()
            .any(|prefix| self.name.starts_with(prefix))
    }

    fn title(&self) -> String {
        if self.internal() {
            return "Built-in display".into();
        }
        let name = [self.make.as_str(), self.model.as_str()]
            .iter()
            .filter(|part| !part.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        if !self.model.is_empty() {
            self.model.clone()
        } else if !name.is_empty() {
            name
        } else if !self.description.is_empty() {
            self.description.clone()
        } else {
            self.name.clone()
        }
    }

    /// "BOE NE160QDM-NY1 · 16″", or "Dell Inc. · 27″ · DisplayPort".
    fn details(&self) -> String {
        let mut parts = Vec::new();
        let name = if self.internal() {
            format!("{} {}", self.make, self.model)
        } else {
            self.make.clone()
        };
        if !name.trim().is_empty() {
            parts.push(name.trim().to_owned());
        }
        let (width, height) = self.physical;
        if width > 0 && height > 0 {
            parts.push(format!(
                "{:.0}″",
                f64::from(width).hypot(f64::from(height)) / 25.4
            ));
        }
        let connector = self.name.split('-').next().unwrap_or_default();
        let kind = match connector {
            "DP" => "DisplayPort",
            "HDMI" => "HDMI",
            "DVI" => "DVI",
            "VGA" => "VGA",
            _ => "",
        };
        if !kind.is_empty() {
            parts.push(kind.into());
        }
        parts.join(" · ")
    }

    /// Size on the desktop in logical pixels, as it is now.
    fn logical(&self) -> (i32, i32) {
        let Some(mode) = &self.mode else {
            return (0, 0);
        };
        let (width, height) = if self.transform.ends_with("90") || self.transform.ends_with("270") {
            (mode.height, mode.width)
        } else {
            (mode.width, mode.height)
        };
        let scale = self.scale.max(0.25);
        (
            (f64::from(width) / scale).round() as i32,
            (f64::from(height) / scale).round() as i32,
        )
    }

    /// Room it takes on the desktop: none when off.
    fn extent(&self) -> (i32, i32) {
        if self.enabled { self.logical() } else { (0, 0) }
    }

    fn output(&self) -> Output {
        Output {
            id: self.name.clone(),
            enabled: self.enabled,
            mode: self.mode.as_ref().map(Mode::text),
            position: (self.x, self.y),
            scale: self.scale,
            transform: self.transform.clone(),
        }
    }
}

/// What `Apply` takes for one monitor.
#[derive(Serialize)]
struct Output {
    id: String,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    position: (i32, i32),
    scale: f64,
    transform: String,
}

const SCALES: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
const ROTATIONS: [(&str, &str); 4] = [
    ("normal", "Standard"),
    ("90", "90°"),
    ("180", "180°"),
    ("270", "270°"),
];

/// A monitor in the arrangement: its screen, its name and size, and where the screen is drawn, in pixels.
struct Tile {
    head: usize,
    screen: gtk::DrawingArea,
    words: gtk::Box,
    rect: (f64, f64, f64, f64),
    /// Where its words go, from the screen's corner: under it, or inside it when another monitor is under it.
    said_at: f64,
}

/// The arrangement's room for the hint above the screens and for their names below them.
const HINT_ROOM: f64 = 40.0;
const WORDS_ROOM: f64 = 40.0;
/// How large a screen is drawn at most, in pixels per logical pixel: the design's laptop is 198 wide.
const LARGEST: f64 = 0.103;

struct Display {
    heads: RefCell<Vec<Head>>,
    selected: RefCell<String>,
    proxy: RefCell<Option<DisplaysProxy<'static>>>,
    area: gtk::DrawingArea,
    fixed: gtk::Fixed,
    tiles: RefCell<Vec<Tile>>,
    /// Pixels per logical pixel, and where logical (0, 0) is drawn.
    view: Cell<(f64, f64, f64)>,
    monitor: gtk::Box,
    status: gtk::Label,
    backlight: Option<Backlight>,
}

/// Seconds the daemon waits for Keep before it goes back (its `trial::KEEP_FOR`).
const KEEP_SECONDS: u32 = 15;

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Display", None));

    let picture = live::picture(live::SCENE);
    // Its size is what the screens are fitted into.
    let area = gtk::DrawingArea::new();
    picture.add_overlay(&area);
    let fixed = gtk::Fixed::new();
    picture.add_overlay(&fixed);
    let hint = gtk::Label::new(Some("Drag displays to arrange them"));
    hint.add_css_class("arrangement-hint");
    hint.set_halign(gtk::Align::Start);
    hint.set_valign(gtk::Align::Start);
    hint.set_can_target(false);
    picture.add_overlay(&hint);
    column.append(&picture);

    let monitor = gtk::Box::new(gtk::Orientation::Vertical, 10);
    column.append(&monitor);
    let status = ui::note("");
    status.set_wrap(true);
    status.set_visible(false);
    ui::status_at_top(&column, &status);

    let display = Rc::new(Display {
        heads: RefCell::default(),
        selected: RefCell::default(),
        proxy: RefCell::default(),
        area: area.clone(),
        fixed,
        tiles: RefCell::default(),
        view: Cell::new((1.0, 0.0, 0.0)),
        monitor,
        status,
        backlight: Backlight::find(),
    });
    area.connect_resize({
        let display = Rc::downgrade(&display);
        move |_, _, _| {
            if let Some(display) = display.upgrade() {
                display.place();
            }
        }
    });
    display.drag(&picture);
    glib::spawn_future_local(watch(display.clone()));

    column.append(&super::night::build());
    column.append(&card_door(&page));
    page.upcast()
}

/// The way to the Graphics card page, saying what it is set to each time the page is shown.
fn card_door(page: &impl IsA<gtk::Widget>) -> gtk::Box {
    let group = ui::group();
    let said = {
        let group = group.clone();
        move || {
            ui::clear(&group);
            group.append(&ui::door(
                &ui::tile(32, |palette| &palette.sys_indigo, super::graphics::CHIP),
                "Graphics card",
                Some(&super::graphics::said()),
                |door| {
                    let _ = door.activate_action("win.show-pane", Some(&"graphics".to_variant()));
                },
            ));
        }
    };
    said();
    page.connect_map(move |_| said());
    group
}

/// Lists the monitors, then follows `Changed`.
async fn watch(display: Rc<Display>) {
    let connected = async {
        let connection = bus::session().await?;
        let proxy = DisplaysProxy::new(&connection).await?;
        let changes = proxy.receive_changed().await?;
        let json = proxy.list().await?;
        Ok::<_, zbus::Error>((proxy, changes, json))
    };
    let (proxy, mut changes, json) = match connected.await {
        Ok(connected) => connected,
        Err(error) => {
            display.fail(&bus::message(
                error,
                "The displays daemon (autark-displays)",
            ));
            // There is nothing to arrange.
            if let Some(picture) = display.area.parent() {
                picture.set_visible(false);
            }
            return;
        }
    };
    *display.proxy.borrow_mut() = Some(proxy);
    display.update(&json);
    while let Some(signal) = changes.next().await {
        if let Ok(args) = signal.args() {
            display.update(args.heads);
        }
    }
}

impl Display {
    fn fail(&self, message: &str) {
        self.status.set_label(message);
        self.status.add_css_class("error");
        self.status.set_visible(true);
    }

    fn update(self: &Rc<Self>, json: &str) {
        let Ok(heads) = serde_json::from_str::<Vec<Head>>(json) else {
            return;
        };
        if *self.heads.borrow() == heads && !self.tiles.borrow().is_empty() {
            return;
        }
        {
            let mut selected = self.selected.borrow_mut();
            if !heads.iter().any(|head| head.name == *selected) {
                // The built-in panel first, as it's the one nearest.
                *selected = heads
                    .iter()
                    .find(|head| head.internal() && head.enabled)
                    .or_else(|| heads.iter().find(|head| head.enabled))
                    .or(heads.first())
                    .map(|head| head.name.clone())
                    .unwrap_or_default();
            }
        }
        *self.heads.borrow_mut() = heads;
        self.status.set_visible(false);
        self.status.remove_css_class("error");
        self.tiles();
        self.rows();
    }

    fn select(self: &Rc<Self>, name: &str) {
        *self.selected.borrow_mut() = name.to_owned();
        self.place();
        self.rows();
    }

    /// One screen per monitor; switched-off ones go after the rest, dimmed.
    fn tiles(self: &Rc<Self>) {
        for tile in self.tiles.borrow_mut().drain(..) {
            self.fixed.remove(&tile.screen);
            self.fixed.remove(&tile.words);
        }
        let heads = self.heads.borrow();
        let mut tiles = Vec::new();
        for (index, head) in heads.iter().enumerate() {
            let screen = screen();
            if !head.enabled {
                screen.add_css_class("off");
            }
            let words = gtk::Box::new(gtk::Orientation::Vertical, 1);
            let name = gtk::Label::new(Some(&head.title()));
            name.add_css_class("monitor-name");
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            words.append(&name);
            let (width, height) = head.logical();
            let looks = gtk::Label::new(Some(&if head.enabled {
                format!("{width} × {height}")
            } else {
                "Off".into()
            }));
            looks.add_css_class("monitor-size");
            words.append(&looks);
            self.fixed.put(&screen, 0.0, 0.0);
            self.fixed.put(&words, 0.0, 0.0);
            tiles.push(Tile {
                head: index,
                screen,
                words,
                rect: (0.0, 0.0, 0.0, 0.0),
                said_at: 0.0,
            });
        }
        drop(heads);
        *self.tiles.borrow_mut() = tiles;
        self.place();
    }

    /// Lays the tiles out to fit the area: monitors where they are on the desktop, switched-off ones after.
    fn place(&self) {
        let heads = self.heads.borrow();
        let (area_width, area_height) = (
            f64::from(self.area.width().max(300)),
            f64::from(self.area.height().max(live::SCENE)),
        );
        let on: Vec<&Head> = heads
            .iter()
            .filter(|head| head.enabled && head.mode.is_some())
            .collect();
        let off = heads.iter().filter(|head| !head.enabled).count();
        let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for head in &on {
            let (width, height) = head.logical();
            (left, top) = (left.min(head.x), top.min(head.y));
            (right, bottom) = (right.max(head.x + width), bottom.max(head.y + height));
        }
        if on.is_empty() {
            (left, top, right, bottom) = (0, 0, 1920, 1080);
        }
        // Room for each switched-off monitor as a small 16:10 tile.
        let off_width = 1920 * off as i32;
        let (total_width, total_height) =
            (f64::from(right - left + off_width), f64::from(bottom - top));
        let room = area_height - HINT_ROOM - WORDS_ROOM;
        let k = ((area_width - 60.0) / total_width)
            .min(room / total_height)
            .min(LARGEST);
        let origin_x = (area_width - total_width * k) / 2.0 - f64::from(left) * k;
        let origin_y = HINT_ROOM + (room - total_height * k) / 2.0 - f64::from(top) * k;
        self.view.set((k, origin_x, origin_y));
        let mut next_off = f64::from(right) * k + origin_x + 8.0;
        let selected = self.selected.borrow();
        for tile in self.tiles.borrow_mut().iter_mut() {
            let head = &heads[tile.head];
            let rect = if head.enabled && head.mode.is_some() {
                let (width, height) = head.logical();
                (
                    origin_x + f64::from(head.x) * k + 2.0,
                    origin_y + f64::from(head.y) * k + 2.0,
                    f64::from(width) * k - 4.0,
                    f64::from(height) * k - 4.0,
                )
            } else {
                let rect = (
                    next_off,
                    origin_y + f64::from(top) * k,
                    1800.0 * k,
                    1125.0 * k,
                );
                next_off += 1920.0 * k;
                rect
            };
            tile.rect = rect;
            let (width, height) = (rect.2.max(24.0) as i32, rect.3.max(12.0) as i32);
            tile.screen.set_size_request(width, height);
            self.fixed.move_(&tile.screen, rect.0, rect.1);
            // With another monitor under it there is no room below: the words go on the screen.
            let covered = head.enabled
                && on.iter().any(|other| {
                    other.y >= head.y + head.logical().1
                        && other.x < head.x + head.logical().0
                        && head.x < other.x + other.logical().0
                });
            tile.said_at = if covered {
                f64::from(height) - 34.0
            } else {
                f64::from(height) + 6.0
            };
            tile.words.set_visible(!covered || height >= 44);
            tile.words.set_size_request(width, -1);
            if let Some(name) = tile.words.first_child().and_downcast::<gtk::Label>() {
                // An ellipsized label asks for next to nothing in a Fixed, so it is told how long it is.
                let chars = name.label().chars().count() as i32 + 1;
                name.set_width_chars(chars.min((width / 8).max(3)));
                name.set_max_width_chars((width / 8).max(3));
            }
            self.fixed.move_(&tile.words, rect.0, rect.1 + tile.said_at);
            if head.name == *selected {
                tile.screen.add_css_class("selected");
            } else {
                tile.screen.remove_css_class("selected");
            }
            tile.screen.queue_draw();
        }
    }

    /// A press selects the monitor under it; dragging one moves it, and dropping it snaps it to the others'
    /// edges. The gesture is on the arrangement, which stays put, so its offsets don't drift as the tile moves.
    fn drag(self: &Rc<Self>, arrangement: &gtk::Overlay) {
        let gesture = gtk::GestureDrag::new();
        let pressed: Rc<Cell<Option<usize>>> = Rc::default();
        gesture.connect_drag_begin({
            let (display, pressed) = (Rc::downgrade(self), pressed.clone());
            move |_, x, y| {
                let Some(display) = display.upgrade() else {
                    return;
                };
                let tiles = display.tiles.borrow();
                let hit = tiles.iter().find(|tile| {
                    x >= tile.rect.0
                        && x <= tile.rect.0 + tile.rect.2
                        && y >= tile.rect.1
                        && y <= tile.rect.1 + tile.rect.3
                });
                pressed.set(hit.map(|tile| tile.head));
            }
        });
        gesture.connect_drag_update({
            let (display, pressed) = (Rc::downgrade(self), pressed.clone());
            move |gesture, dx, dy| {
                let (Some(display), Some(index)) = (display.upgrade(), pressed.get()) else {
                    return;
                };
                if !display.movable(index) || dx.hypot(dy) <= 3.0 {
                    return;
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let tiles = display.tiles.borrow();
                if let Some(tile) = tiles.iter().find(|tile| tile.head == index) {
                    let (x, y) = (tile.rect.0 + dx, tile.rect.1 + dy);
                    display.fixed.move_(&tile.screen, x, y);
                    display.fixed.move_(&tile.words, x, y + tile.said_at);
                }
            }
        });
        gesture.connect_drag_end({
            let display = Rc::downgrade(self);
            move |_, dx, dy| {
                let (Some(display), Some(index)) = (display.upgrade(), pressed.take()) else {
                    return;
                };
                let name = display
                    .heads
                    .borrow()
                    .get(index)
                    .map(|head| head.name.clone())
                    .unwrap_or_default();
                display.select(&name);
                if display.movable(index) && dx.hypot(dy) > 3.0 {
                    display.dropped(index, dx, dy);
                }
            }
        });
        arrangement.add_controller(gesture);
    }

    /// Whether a monitor can be dragged: it's on, and there's another on to put it against.
    fn movable(&self, index: usize) -> bool {
        let heads = self.heads.borrow();
        heads.get(index).is_some_and(|head| head.enabled)
            && heads.iter().filter(|head| head.enabled).count() >= 2
    }

    fn dropped(self: &Rc<Self>, index: usize, dx: f64, dy: f64) {
        let (k, _, _) = self.view.get();
        let mut heads = self.heads.borrow().clone();
        let size = heads[index].logical();
        let wanted = (
            heads[index].x + (dx / k).round() as i32,
            heads[index].y + (dy / k).round() as i32,
        );
        let others: Vec<(i32, i32, i32, i32)> = heads
            .iter()
            .enumerate()
            .filter(|(other, head)| *other != index && head.enabled && head.mode.is_some())
            .map(|(_, head)| {
                let (width, height) = head.logical();
                (head.x, head.y, width, height)
            })
            .collect();
        let (x, y) = snap(size, wanted, &others);
        (heads[index].x, heads[index].y) = (x, y);
        // The desktop starts at 0, 0.
        let enabled = heads.iter().filter(|head| head.enabled);
        let (left, top) = enabled.fold((i32::MAX, i32::MAX), |(left, top), head| {
            (left.min(head.x), top.min(head.y))
        });
        for head in heads.iter_mut().filter(|head| head.enabled) {
            (head.x, head.y) = (head.x - left, head.y - top);
        }
        let outputs: Vec<Output> = heads
            .iter()
            .filter(|head| head.enabled)
            .map(Head::output)
            .collect();
        self.apply(outputs);
    }

    /// Sends outputs to the daemon; the tiles follow its `Changed`, or snap back on a refusal.
    fn apply(self: &Rc<Self>, outputs: Vec<Output>) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let display = self.clone();
        glib::spawn_future_local(async move {
            let json = serde_json::to_string(&outputs).unwrap_or_default();
            match proxy.apply(&json).await {
                Ok(()) => display.status.set_visible(false),
                Err(error) => {
                    display.fail(&bus::message(
                        error,
                        "The displays daemon (autark-displays)",
                    ));
                    display.place();
                    display.rows();
                }
            }
        });
    }

    /// Changes the chosen monitor, moving the ones beside it to keep the row packed, and tries it: it goes back
    /// by itself unless kept.
    fn change(self: &Rc<Self>, change: impl FnOnce(&mut Head)) {
        let selected = self.selected.borrow().clone();
        let mut heads = self.heads.borrow().clone();
        let Some(index) = heads.iter().position(|head| head.name == selected) else {
            return;
        };
        let before = heads[index].extent();
        change(&mut heads[index]);
        let moved = repack(&mut heads, index, before);
        let outputs = std::iter::once(index)
            .chain(moved)
            .map(|index| heads[index].output())
            .collect();
        self.try_outputs(outputs);
    }

    /// Like `apply`, then asks for 15 seconds whether to keep it.
    fn try_outputs(self: &Rc<Self>, outputs: Vec<Output>) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let display = self.clone();
        glib::spawn_future_local(async move {
            let json = serde_json::to_string(&outputs).unwrap_or_default();
            match proxy.try_outputs(&json).await {
                Ok(()) => {
                    display.status.set_visible(false);
                    display.ask_to_keep();
                }
                Err(error) => {
                    display.fail(&bus::message(
                        error,
                        "The displays daemon (autark-displays)",
                    ));
                    display.place();
                    display.rows();
                }
            }
        });
    }

    /// Asks whether to keep what is being tried; the daemon goes back by itself after `KEEP_SECONDS`.
    fn ask_to_keep(self: &Rc<Self>) {
        let display = Rc::downgrade(self);
        keep_question(&self.area, KEEP_SECONDS, move |keep| {
            if let Some(display) = display.upgrade() {
                display.decide(keep);
            }
        });
    }

    /// Keep or Go back pressed.
    fn decide(self: &Rc<Self>, keep: bool) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let display = self.clone();
        glib::spawn_future_local(async move {
            let result = if keep {
                proxy.keep().await
            } else {
                proxy.revert().await
            };
            if let Err(error) = result {
                display.fail(&bus::message(
                    error,
                    "The displays daemon (autark-displays)",
                ));
            }
        });
    }

    /// The rows for the chosen monitor.
    fn rows(self: &Rc<Self>) {
        ui::clear(&self.monitor);
        let heads = self.heads.borrow();
        let selected = self.selected.borrow().clone();
        let Some(head) = heads.iter().find(|head| head.name == selected).cloned() else {
            return;
        };
        let several = heads.len() > 1;
        drop(heads);
        let group = ui::group();
        let aside = gtk::Label::new(Some(&head.details()));
        self.monitor
            .append(&ui::section(&head.title(), Some(&aside), &group));

        if several {
            let display = self.clone();
            let use_it = ui::switch(head.enabled, move |on| display.switched(on));
            group.append(&ui::row("Use this display", None, &use_it));
        }
        let Some(mode) = head.mode.clone().filter(|_| head.enabled) else {
            return;
        };

        if head.internal()
            && let Some(backlight) = &self.backlight
        {
            group.append(&brightness_row(backlight));
        }
        group.append(&self.scale_row(&head));

        // Resolutions, largest first, and the refresh rates of the one in use.
        let mut sizes: Vec<(i32, i32)> = Vec::new();
        for offered in &head.modes {
            if !sizes.contains(&(offered.width, offered.height)) {
                sizes.push((offered.width, offered.height));
            }
        }
        sizes.sort_by_key(|(width, height)| std::cmp::Reverse((width * height, *width)));
        let values: Vec<String> = sizes
            .iter()
            .map(|(width, height)| format!("{width}x{height}"))
            .collect();
        let labels: Vec<String> = sizes
            .iter()
            .map(|(width, height)| format!("{width} × {height}"))
            .collect();
        let options: Vec<(&str, &str)> = values
            .iter()
            .map(String::as_str)
            .zip(labels.iter().map(String::as_str))
            .collect();
        let modes = head.modes.clone();
        let refresh = mode.refresh;
        let display = self.clone();
        let resolution = ui::choice(
            &options,
            &format!("{}x{}", mode.width, mode.height),
            move |value| {
                let Some((width, height)) = value.split_once('x').and_then(|(width, height)| {
                    Some((width.parse::<i32>().ok()?, height.parse::<i32>().ok()?))
                }) else {
                    return;
                };
                // Keep the refresh rate where the new size has it, else take its fastest.
                let same: Vec<&Mode> = modes
                    .iter()
                    .filter(|offered| offered.width == width && offered.height == height)
                    .collect();
                let Some(chosen) = same
                    .iter()
                    .find(|offered| (offered.refresh - refresh).abs() <= 500)
                    .or_else(|| same.iter().max_by_key(|offered| offered.refresh))
                else {
                    return;
                };
                let chosen = (*chosen).clone();
                display.change(|head| head.mode = Some(chosen));
            },
        );
        group.append(&ui::row("Resolution", None, &resolution));

        let mut rates: Vec<Mode> = head
            .modes
            .iter()
            .filter(|offered| offered.width == mode.width && offered.height == mode.height)
            .cloned()
            .collect();
        rates.sort_by_key(|offered| std::cmp::Reverse(offered.refresh));
        rates.dedup_by_key(|offered| offered.refresh);
        let saves = head.internal() && saves_at_60(&rates);
        if rates.len() > 1 {
            let values: Vec<String> = rates.iter().map(|rate| rate.refresh.to_string()).collect();
            let labels: Vec<String> = rates.iter().map(Mode::hertz).collect();
            let options: Vec<(&str, &str)> = values
                .iter()
                .map(String::as_str)
                .zip(labels.iter().map(String::as_str))
                .collect();
            let current = rates
                .iter()
                .min_by_key(|rate| (rate.refresh - mode.refresh).abs())
                .map(|rate| rate.refresh.to_string())
                .unwrap_or_default();
            let display = self.clone();
            let refresh = ui::choice(&options, &current, move |value| {
                let Some(chosen) = rates
                    .iter()
                    .find(|rate| rate.refresh.to_string() == value)
                    .cloned()
                else {
                    return;
                };
                display.change(|head| head.mode = Some(chosen));
            });
            group.append(&ui::row("Refresh rate", None, &refresh));
        }
        if saves {
            group.append(&self.battery_row());
        }

        let display = self.clone();
        let rotation = ui::choice(&ROTATIONS, &head.transform, move |value| {
            let value = value.to_owned();
            display.change(|head| head.transform = value);
        });
        group.append(&ui::row("Rotation", None, &rotation));
    }

    /// "Scale": a sample of each, the one in use picked, and what the screen then looks like.
    fn scale_row(self: &Rc<Self>, head: &Head) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 10);
        ui::mark_row(&row);
        row.add_css_class("scale-row");
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        top.append(&ui::row_label("Scale", None));
        let (width, height) = head.logical();
        let looks = ui::note(&format!("Looks like {width} × {height}"));
        looks.set_wrap(false);
        top.append(&looks);
        row.append(&top);
        let cards = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        cards.set_homogeneous(true);
        for scale in scales(head.scale) {
            let face = gtk::Box::new(gtk::Orientation::Vertical, 6);
            face.set_valign(gtk::Align::Center);
            let sample = gtk::Label::new(Some("Aa"));
            // The sample grows with the scale, from the text's own size.
            let attributes = gtk::pango::AttrList::new();
            attributes.insert(gtk::pango::AttrSize::new_size_absolute(
                (11.0 * scale * f64::from(gtk::pango::SCALE)) as i32,
            ));
            sample.set_attributes(Some(&attributes));
            face.append(&sample);
            let percent = format!("{:.0}%", scale * 100.0);
            face.append(&gtk::Label::new(Some(&percent)));
            let card = gtk::Button::builder().child(&face).build();
            card.add_css_class("scale-card");
            ui::name(&card, &percent);
            let picked = (scale - head.scale).abs() < 0.005;
            if picked {
                card.add_css_class("picked");
            }
            card.update_state(&[gtk::accessible::State::Pressed(if picked {
                gtk::AccessibleTristate::True
            } else {
                gtk::AccessibleTristate::False
            })]);
            let display = self.clone();
            card.connect_clicked(move |_| {
                if !picked {
                    display.change(|head| head.scale = scale);
                }
            });
            cards.append(&card);
        }
        row.append(&cards);
        row
    }

    /// "60 Hz on battery": `battery_60hz` in displays.toml, which the daemon reads again when it changes.
    fn battery_row(self: &Rc<Self>) -> gtk::Box {
        let on = config::get_bool(&config::read("displays"), BATTERY_60HZ).unwrap_or(false);
        let display = Rc::downgrade(self);
        let switch = ui::switch(on, move |on| {
            ui::kept(
                config::edit("displays", |document| {
                    config::set_in(document, BATTERY_60HZ, on)
                }),
                |result| {
                    let Some(display) = display.upgrade() else {
                        return;
                    };
                    match result {
                        Ok(()) => display.status.set_visible(false),
                        Err(error) => display.fail(&error),
                    }
                },
            )
        });
        ui::name(&switch, "60 Hz on battery");
        ui::row(
            "60 Hz on battery",
            Some("Saves power. The full rate returns when plugged in."),
            &switch,
        )
    }

    /// Turns the chosen monitor on, to the right of the others at its preferred mode, or off.
    fn switched(self: &Rc<Self>, on: bool) {
        let right = self
            .heads
            .borrow()
            .iter()
            .filter(|head| head.enabled)
            .map(|head| head.x + head.logical().0)
            .max()
            .unwrap_or(0);
        self.change(|head| {
            head.enabled = on;
            if on {
                head.mode = head
                    .modes
                    .iter()
                    .find(|mode| mode.preferred)
                    .or(head.modes.first())
                    .cloned();
                (head.x, head.y) = (right, 0);
                if head.scale <= 0.0 {
                    head.scale = 1.0;
                }
            }
        });
    }
}

const BATTERY_60HZ: &str = "battery_60hz";

/// Whether the panel has both a 60 Hz mode and a faster one, so running at 60 Hz on battery means something.
fn saves_at_60(rates: &[Mode]) -> bool {
    rates
        .iter()
        .any(|mode| (mode.refresh - 60_000).abs() <= 500)
        && rates.iter().any(|mode| mode.refresh > 60_500)
}

/// Moves the monitors right of or below `index` by as much as it grew or shrank from `before` (its old
/// `extent`), so no gap or overlap opens beside it. Says which moved.
fn repack(heads: &mut [Head], index: usize, before: (i32, i32)) -> Vec<usize> {
    let after = heads[index].extent();
    let (dx, dy) = (after.0 - before.0, after.1 - before.1);
    let (x, y) = (heads[index].x, heads[index].y);
    let mut moved = Vec::new();
    for (other, head) in heads.iter_mut().enumerate() {
        if other == index || !head.enabled {
            continue;
        }
        let mut shifted = false;
        if dx != 0 && head.x >= x + before.0 {
            head.x += dx;
            shifted = true;
        }
        if dy != 0 && head.y >= y + before.1 {
            head.y += dy;
            shifted = true;
        }
        if shifted {
            moved.push(other);
        }
    }
    moved
}

/// Where a monitor of `size` dropped at `wanted` goes: against the nearest edge of another, sharing some of
/// it, without covering any; lined up with that monitor's top, bottom or middle when close.
fn snap(size: (i32, i32), wanted: (i32, i32), others: &[(i32, i32, i32, i32)]) -> (i32, i32) {
    let (width, height) = size;
    let overlaps = |(x, y): (i32, i32)| {
        others.iter().any(|&(ox, oy, ow, oh)| {
            x < ox + ow && ox < x + width && y < oy + oh && oy < y + height
        })
    };
    let mut candidates = Vec::new();
    for &(ox, oy, ow, oh) in others {
        let free_y = wanted.1.clamp(oy - height + 1, oy + oh - 1);
        let free_x = wanted.0.clamp(ox - width + 1, ox + ow - 1);
        let align = |free: i32, start: i32, length: i32, own: i32| {
            let threshold = (own.min(length) / 10).max(1);
            [start, start + length - own, start + (length - own) / 2]
                .into_iter()
                .filter(|line| (free - line).abs() <= threshold)
                .min_by_key(|line| (free - line).abs())
                .unwrap_or(free)
        };
        let y = align(free_y, oy, oh, height);
        let x = align(free_x, ox, ow, width);
        candidates.extend([
            (ox + ow, y),
            (ox - width, y),
            (x, oy + oh),
            (x, oy - height),
        ]);
    }
    let distance =
        |(x, y): (i32, i32)| (i64::from(x - wanted.0)).pow(2) + (i64::from(y - wanted.1)).pow(2);
    candidates
        .into_iter()
        .filter(|candidate| !overlaps(*candidate))
        .min_by_key(|candidate| distance(*candidate))
        .unwrap_or(wanted)
}

/// The scales offered as samples: the five, and the one in use where it is none of them.
fn scales(current: f64) -> Vec<f64> {
    let mut scales = SCALES.to_vec();
    if !scales.iter().any(|scale| (scale - current).abs() < 0.005) {
        scales.push(current);
        scales.sort_by(f64::total_cmp);
    }
    scales
}

fn brightness_row(backlight: &Backlight) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let said = gtk::Label::new(Some(&format!("{:.0}%", backlight.percent())));
    said.add_css_class("value");
    said.set_width_chars(4);
    said.set_xalign(1.0);
    let slider = ui::slider(5.0, 100.0, 1.0, backlight.percent(), "", "", {
        let (backlight, said) = (backlight.clone(), said.clone());
        move |percent| {
            said.set_label(&format!("{percent:.0}%"));
            backlight.set(percent);
        }
    });
    line.append(&slider);
    line.append(&said);
    ui::row("Brightness", None, &line)
}

/// A monitor drawn as a small desktop: the wallpaper, a window and the dock, edged in the accent when picked.
fn screen() -> gtk::DrawingArea {
    let screen = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    screen.add_css_class("screen");
    theme::redraw_on_change(&screen);
    screen.set_draw_func(|screen, cr, width, height| {
        let (width, height) = (f64::from(width), f64::from(height));
        let look = theme::look();
        cr.push_group();
        rounded(cr, 0.0, 0.0, width, height, 8.0);
        live::source(cr, &look.palette.knob);
        let _ = cr.fill();
        let (w, h) = (width - 6.0, height - 6.0);
        let _ = cr.save();
        rounded(cr, 3.0, 3.0, w, h, 5.0);
        cr.clip();
        cr.translate(3.0, 3.0);
        let scene =
            wallpaper::scene_for(&look.theme.wallpaper, look.dark).unwrap_or(&wallpaper::SCENES[0]);
        wallpaper::draw(cr, scene, w, h);
        let paint = |colour: &str, alpha: f32| {
            if let Ok(rgba) = gtk::gdk::RGBA::parse(theme::now(colour)) {
                cr.set_source_rgba(
                    rgba.red().into(),
                    rgba.green().into(),
                    rgba.blue().into(),
                    alpha.into(),
                );
                let _ = cr.fill();
            }
        };
        cr.rectangle(0.0, 0.0, w, h * 0.06);
        paint(&look.palette.knob, 0.55);
        let (x, y, ww, wh) = (w * 0.25, h * 0.2, w * 0.5, h * 0.48);
        rounded(cr, x, y, ww, wh, 3.0);
        paint(&look.palette.knob, 0.92);
        rounded(cr, x + ww * 0.05, y + wh * 0.12, ww * 0.23, wh * 0.74, 2.0);
        paint(&look.palette.text2, 0.25);
        rounded(cr, w * 0.33, h * 0.86, w * 0.34, h * 0.08, 2.0);
        paint(&look.palette.knob, 0.85);
        let _ = cr.restore();
        if screen.has_css_class("selected") {
            rounded(cr, 1.0, 1.0, width - 2.0, height - 2.0, 7.0);
            live::source(cr, &look.palette.accent);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
        }
        let _ = cr.pop_group_to_source();
        let _ = cr.paint_with_alpha(if screen.has_css_class("off") {
            0.45
        } else {
            1.0
        });
    });
    screen
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let radius = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    let quarter = std::f64::consts::FRAC_PI_2;
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -quarter, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        quarter,
    );
    cr.arc(
        x + radius,
        y + height - radius,
        radius,
        quarter,
        2.0 * quarter,
    );
    cr.arc(x + radius, y + radius, radius, 2.0 * quarter, 3.0 * quarter);
    cr.close_path();
}

/// Asks whether to keep a change, over the window `from` is in, counting `seconds` down. Keep and Go back answer
/// it; closing it goes back. At nought the daemon has gone back by itself, and the question only leaves.
fn keep_question(
    from: &impl IsA<gtk::Widget>,
    seconds: u32,
    answer: impl Fn(bool) + 'static,
) -> gtk::Window {
    let parent = from.root().and_downcast::<gtk::Window>();
    let window = gtk::Window::builder()
        .title("Keep these display settings?")
        .modal(true)
        .resizable(false)
        .default_width(400)
        .build();
    window.set_transient_for(parent.as_ref());
    window.set_application(parent.and_then(|parent| parent.application()).as_ref());
    window.add_css_class("settings");
    window.add_css_class("dialog");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.add_css_class("page");
    column.add_css_class("keep-display");

    let left = Rc::new(Cell::new(seconds));
    let ring = gtk::DrawingArea::builder()
        .content_width(112)
        .content_height(112)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&ring);
    ring.set_draw_func({
        let left = left.clone();
        move |_, cr, _, _| {
            let look = theme::look();
            let part = f64::from(left.get()) / f64::from(seconds.max(1));
            let top = -std::f64::consts::FRAC_PI_2;
            cr.set_line_width(8.0);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.arc(56.0, 56.0, 50.0, 0.0, std::f64::consts::TAU);
            live::source(cr, &look.palette.control);
            let _ = cr.stroke();
            cr.arc(56.0, 56.0, 50.0, top, top + part * std::f64::consts::TAU);
            live::source(cr, &look.palette.accent);
            let _ = cr.stroke();
        }
    });
    let number = gtk::Label::new(Some(&seconds.to_string()));
    number.add_css_class("keep-number");
    let face = gtk::Overlay::builder()
        .child(&ring)
        .halign(gtk::Align::Center)
        .build();
    face.add_overlay(&number);
    column.append(&face);
    let heading = gtk::Label::new(Some("Keep these display settings?"));
    heading.add_css_class("title");
    heading.set_wrap(true);
    column.append(&heading);
    let going = |left: u32| format!("Going back in {left} s");
    let said = gtk::Label::new(Some(&going(seconds)));
    column.append(&said);

    // Set once it is answered or has left by itself, so that closing it then says nothing more.
    let done = Rc::new(Cell::new(false));
    let answer = Rc::new(answer);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::Center);
    buttons.set_margin_top(12);
    // Go back first, so it has the focus: a screen that cannot be read is left with Enter.
    for (label, keep) in [("Go back", false), ("Keep", true)] {
        let (window, done, answer) = (window.downgrade(), done.clone(), answer.clone());
        let button = ui::button(label, move |_| {
            if !done.replace(true) {
                answer(keep);
            }
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
        if keep {
            button.add_css_class("suggested");
        }
        buttons.append(&button);
    }
    column.append(&buttons);
    window.set_child(Some(&column));
    window.connect_close_request({
        let done = done.clone();
        move |_| {
            if !done.replace(true) {
                answer(false);
            }
            glib::Propagation::Proceed
        }
    });
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let window = window.downgrade();
        move |_, key, _, _| match (key, window.upgrade()) {
            (gtk::gdk::Key::Escape, Some(window)) => {
                window.close();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    window.add_controller(keys);
    let shown = window.downgrade();
    glib::timeout_add_seconds_local(1, move || {
        if done.get() {
            return glib::ControlFlow::Break;
        }
        left.set(left.get().saturating_sub(1));
        if left.get() == 0 {
            done.set(true);
            if let Some(window) = shown.upgrade() {
                window.close();
            }
            return glib::ControlFlow::Break;
        }
        number.set_label(&left.get().to_string());
        said.set_label(&going(left.get()));
        ring.queue_draw();
        glib::ControlFlow::Continue
    });
    window.present();
    window
}

/// The laptop's backlight, set through logind.
#[derive(Clone)]
struct Backlight(autark_common::backlight::Backlight);

impl Backlight {
    fn find() -> Option<Self> {
        autark_common::backlight::Backlight::find().map(Self)
    }

    fn percent(&self) -> f64 {
        self.0.percent()
    }

    fn set(&self, percent: f64) {
        let value = self.0.value(percent);
        let name = self.0.name.clone();
        glib::spawn_future_local(async move {
            let set = async {
                let connection = bus::system().await?;
                SessionProxy::new(&connection)
                    .await?
                    .set_brightness("backlight", &name, value)
                    .await
            };
            if let Err(error) = set.await {
                eprintln!("settings: brightness: {error}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side_by_side() -> Vec<Head> {
        let monitor = |name: &str, x: i32| Head {
            name: name.into(),
            enabled: true,
            mode: Some(Mode {
                width: 1920,
                height: 1080,
                refresh: 60_000,
                preferred: true,
            }),
            x,
            scale: 1.0,
            transform: "normal".into(),
            ..Head::default()
        };
        vec![monitor("DP-1", 0), monitor("DP-2", 1920)]
    }

    #[test]
    fn a_monitor_that_changes_size_keeps_the_row_packed() {
        // Scaled up, the left one shrinks to 1280 wide: the right one follows it.
        let mut heads = side_by_side();
        let before = heads[0].extent();
        heads[0].scale = 1.5;
        assert_eq!(repack(&mut heads, 0, before), vec![1]);
        assert_eq!((heads[1].x, heads[1].y), (1280, 0));

        // Turned to portrait, the left one narrows to 1080: the right one follows it.
        let mut heads = side_by_side();
        let before = heads[0].extent();
        heads[0].transform = "90".into();
        repack(&mut heads, 0, before);
        assert_eq!(heads[1].x, 1080);

        // The right one changing moves nothing.
        let mut heads = side_by_side();
        let before = heads[1].extent();
        heads[1].scale = 2.0;
        assert!(repack(&mut heads, 1, before).is_empty());
        assert_eq!(heads[0].x, 0);
    }

    #[test]
    fn the_battery_switch_shows_only_where_60_hz_is_slower() {
        let rates = |hertz: &[i32]| -> Vec<Mode> {
            hertz
                .iter()
                .map(|hertz| Mode {
                    refresh: *hertz,
                    ..Mode::default()
                })
                .collect()
        };
        assert!(saves_at_60(&rates(&[165_000, 60_002])));
        assert!(!saves_at_60(&rates(&[60_000])));
        assert!(!saves_at_60(&rates(&[165_000, 120_000])));
    }

    #[test]
    fn dropped_monitors_snap_to_an_edge() {
        let laptop = (0, 0, 1707, 1067);
        // Dropped overlapping its right half: goes to the right, tops lined up.
        assert_eq!(snap((2560, 1440), (1200, 30), &[laptop]), (1707, 0));
        // Dropped above: sits on top, centred when nearly so.
        assert_eq!(snap((2560, 1440), (-400, -1300), &[laptop]), (-426, -1440));
        // Bottoms lined up when close.
        assert_eq!(snap((1920, 1080), (-1900, -12), &[laptop]), (-1920, -13));
    }

    #[test]
    fn the_scale_cards_are_the_five_samples_and_a_scale_already_set() {
        assert_eq!(scales(1.0), [1.0, 1.25, 1.5, 1.75, 2.0]);
        assert_eq!(scales(1.33), [1.0, 1.25, 1.33, 1.5, 1.75, 2.0]);
    }

    fn pump(for_how_long: std::time::Duration) {
        let until = std::time::Instant::now() + for_how_long;
        while std::time::Instant::now() < until {
            gtk::glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn button(root: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(button) = root.downcast_ref::<gtk::Button>()
            && button.label().as_deref() == Some(label)
        {
            return Some(button.clone());
        }
        std::iter::successors(root.first_child(), |child| child.next_sibling())
            .find_map(|child| button(&child, label))
    }

    /// The 15 seconds are the daemon's: at nought it has gone back by itself, so the question only leaves.
    #[test]
    #[ignore = "needs a Wayland display"]
    fn the_question_leaves_at_nought_and_each_way_out_answers_once() {
        gtk::init().expect("a display");
        let answers = Rc::new(RefCell::new(Vec::new()));
        let from = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let ask = |seconds| {
            let answers = answers.clone();
            let window = keep_question(&from, seconds, move |keep| answers.borrow_mut().push(keep));
            pump(std::time::Duration::from_millis(50));
            assert!(window.is_visible() && window.is_modal());
            window
        };
        let press = |window: &gtk::Window, label: &str| {
            let root = window.child().expect("a card");
            button(&root, label).expect(label).emit_clicked();
            pump(std::time::Duration::from_millis(50));
            assert!(!window.is_visible(), "{label}");
        };

        let window = ask(1);
        pump(std::time::Duration::from_millis(2300));
        assert!(!window.is_visible());
        assert!(answers.borrow().is_empty());

        press(&ask(15), "Keep");
        press(&ask(15), "Go back");
        // Closing it any other way goes back.
        let window = ask(15);
        window.close();
        pump(std::time::Duration::from_millis(50));
        assert_eq!(*answers.borrow(), [true, false, false]);
    }
}
