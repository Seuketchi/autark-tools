//! Dock with magnification and running-app indicators, at the bottom or either side of the screen, shown
//! always or only when the pointer reaches its edge. `dock.toml` is watched, so Settings' changes apply at once.

mod aim;
mod config;
mod speak;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use autark_common::graphics::{self, Change as Switch, Choices};
use autark_common::motion::{self, Drive, SPRING_FOLLOW, SPRING_SETTLE, Spring, SpringValue};
use autark_common::toplevels::{self, Toplevels, Window};
use gdk_wayland::prelude::*;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use wayland_client::protocol::wl_output::WlOutput;

use config::Position;

/// Space between icons, as in the design.
const GAP: i32 = 8;
/// How far magnification spreads, in icons either side of the pointer.
const SPREAD: f64 = 2.2;
/// The gap between the dock and its edge of the screen.
const MARGIN: i32 = 6;
/// How far Frost's menu stands off its icon: the shelf's padding and the gap the design draws above it.
const MENU_OFFSET: i32 = 31;
/// How long the pointer must be gone before a hiding dock goes.
const HIDE_AFTER: Duration = Duration::from_millis(400);
/// How long the compositor has to give the dock the keyboard it asked for before the dock looks whether it will.
const KEYS_WITHIN: Duration = Duration::from_millis(250);

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Dock")
        .build();
    app.connect_startup(|_| load_css());
    app.connect_activate(start);
    app.run()
}

/// One icon: a pinned app, or a running app that isn't pinned.
struct App {
    /// The desktop file name, or the window's app ID when no desktop entry matches.
    id: String,
    info: Option<gio::AppInfo>,
    pinned: bool,
    windows: Vec<Window>,
}

struct Dock {
    config: RefCell<config::Dock>,
    window: gtk::ApplicationWindow,
    /// Slides the panel out of sight when it hides.
    revealer: gtk::Revealer,
    /// The nearly clear strip along the screen edge that keeps the window painted (see `start`).
    edge: gtk::Box,
    panel: gtk::Box,
    /// The widget of each app's icon, in order: kept while the list of apps stays the same (see [`change`]).
    items: RefCell<Vec<gtk::Box>>,
    /// The config the icons were last built for.
    built: RefCell<Option<config::Dock>>,
    /// One per app, in order, with the separator before the first unpinned app.
    icons: RefCell<Vec<gtk::Image>>,
    /// The widget that draws each icon offset while its app launches, in the same order.
    lifts: RefCell<Vec<Lift>>,
    /// Each icon's size on its spring, stepped on the window's frame clock only while one is on its way.
    magnifier: RefCell<Magnifier>,
    magnifying: Drive,
    /// Icons are growing or shrinking: clicks land on a pad around the dock (see [`input_rect`]).
    moving: Cell<bool>,
    /// The apps that were clicked to start and have shown no window yet, by app ID, bouncing.
    launching: RefCell<HashMap<String, Launch>>,
    bouncing: Drive,
    apps: RefCell<Vec<App>>,
    /// The open windows as last reported, to rebuild from when the config changes.
    windows: RefCell<Vec<Window>>,
    toplevels: RefCell<Option<Toplevels>>,
    /// Tells the compositor where each window goes when it is minimised (see [`Dock::aim`]).
    aim: RefCell<Option<Rc<aim::Aim>>>,
    /// The pointer in the window while it's over the dock.
    pointer: Cell<Option<(f64, f64)>>,
    /// The desktop file of each app id seen, `None` when it had none; the misses are forgotten when the number of
    /// installed apps changes (`installed_count`), so an app installed while its window is open gets its icon.
    desktop_ids: RefCell<HashMap<String, Option<String>>>,
    installed_count: Cell<usize>,
    hide_timer: RefCell<Option<glib::SourceId>>,
    /// The input region last set, as setting it again lays the surface out again.
    region: Rc<Cell<(i32, i32, i32, i32)>>,
    _watch: RefCell<Option<autark_common::watch::Watch>>,
}

fn start(app: &gtk::Application) {
    if app.active_window().is_some() {
        return;
    }
    let window = gtk::ApplicationWindow::new(app);
    window.init_layer_shell();
    window.set_layer(Layer::Top);
    window.set_namespace(Some("autark-dock"));
    window.add_css_class("dock");

    let panel = gtk::Box::new(gtk::Orientation::Horizontal, GAP);
    panel.add_css_class("panel");
    let revealer = gtk::Revealer::builder()
        .child(&panel)
        .reveal_child(true)
        .transition_duration(motion::millis(motion::STANDARD))
        .build();
    // A window with nothing painted gets no buffer, and the compositor never maps a surface without one: a hidden dock
    // would never see the pointer reach its edge. The strip along the edge is painted, nearly clear.
    let edge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    edge.add_css_class("edge");
    edge.set_can_target(false);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&revealer));
    overlay.add_overlay(&edge);
    overlay.set_measure_overlay(&edge, false);
    window.set_child(Some(&overlay));

    let dock = Rc::new(Dock {
        config: RefCell::new(config::Dock::load()),
        window,
        revealer,
        edge,
        panel,
        items: RefCell::default(),
        built: RefCell::default(),
        icons: RefCell::default(),
        lifts: RefCell::default(),
        magnifier: RefCell::new(Magnifier::new(0, 0)),
        magnifying: Drive::default(),
        moving: Cell::new(false),
        launching: RefCell::default(),
        bouncing: Drive::default(),
        apps: RefCell::default(),
        windows: RefCell::default(),
        toplevels: RefCell::default(),
        aim: RefCell::default(),
        pointer: Cell::new(None),
        desktop_ids: RefCell::default(),
        installed_count: Cell::new(0),
        hide_timer: RefCell::default(),
        region: Rc::default(),
        _watch: RefCell::default(),
    });

    let motion = gtk::EventControllerMotion::new();
    let moved = {
        let dock = Rc::downgrade(&dock);
        move |_: &gtk::EventControllerMotion, x: f64, y: f64| {
            if let Some(dock) = dock.upgrade() {
                dock.pointer.set(Some((x, y)));
                dock.show();
                dock.magnify();
            }
        }
    };
    // Once a menu has closed, GTK makes enters of its own where the pointer last was on the dock, wherever it is now:
    // only one the compositor bears out is the pointer. Its movements are always real.
    motion.connect_enter({
        let (dock, moved) = (Rc::downgrade(&dock), moved.clone());
        move |motion, x, y| {
            if dock.upgrade().is_some_and(|dock| pointer_on(&dock.window)) {
                moved(motion, x, y);
            }
        }
    });
    motion.connect_motion(moved);
    motion.connect_leave({
        let dock = Rc::downgrade(&dock);
        move |_| {
            if let Some(dock) = dock.upgrade() {
                dock.pointer.set(None);
                dock.magnify();
                dock.hide_soon();
            }
        }
    });
    dock.window.add_controller(motion);
    dock.revealer.connect_child_revealed_notify({
        let dock = Rc::downgrade(&dock);
        move |_| {
            if let Some(dock) = dock.upgrade() {
                dock.update_input_region();
            }
        }
    });

    // The input region depends on the window's size, which the compositor gives after it's shown.
    dock.window.connect_realize({
        let dock = Rc::downgrade(&dock);
        move |window| {
            let Some(surface) = window.surface() else {
                return;
            };
            surface.connect_layout({
                let (dock, size) = (dock.clone(), Cell::new((0, 0)));
                move |_, width, height| {
                    if size.replace((width, height)) != (width, height)
                        && let Some(dock) = dock.upgrade()
                    {
                        dock.update_input_region();
                    }
                }
            });
            surface.connect_enter_monitor({
                let dock = dock.clone();
                move |_, _| {
                    if let Some(dock) = dock.upgrade() {
                        dock.aim(true);
                    }
                }
            });
            // Whatever moved the icons drew a frame, and by its end they are laid out.
            if let Some(clock) = window.frame_clock() {
                let dock = dock.clone();
                clock.connect_after_paint(move |_| {
                    if let Some(dock) = dock.upgrade() {
                        dock.aim(false);
                    }
                });
            }
        }
    });

    // The keyboard's way in: `gapplication action org.autark.Dock focus` (bound to a key in wayfire.ini) gives the dock
    // the keyboard with its first icon focused. Arrows and Tab move along, Enter opens, the Menu key or Shift+F10 opens
    // the icon's menu, and Escape gives the keyboard back.
    let focus = gio::SimpleAction::new("focus", None);
    focus.connect_activate({
        let dock = Rc::downgrade(&dock);
        move |_, _| {
            if let Some(dock) = dock.upgrade() {
                dock.take_keyboard();
            }
        }
    });
    app.add_action(&focus);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let dock = Rc::downgrade(&dock);
        move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(dock) = dock.upgrade() {
                dock.let_go_of_keyboard();
            }
            glib::Propagation::Stop
        }
    });
    dock.window.add_controller(keys);
    dock.window.connect_is_active_notify({
        let dock = Rc::downgrade(&dock);
        move |window| {
            if !window.is_active()
                && let Some(dock) = dock.upgrade()
            {
                dock.let_go_of_keyboard();
            }
        }
    });

    let watched = Rc::downgrade(&dock);
    autark_common::theme::on_change(move |_| {
        if let Some(dock) = watched.upgrade() {
            dock.arrange();
            dock.magnify();
        }
    });

    let watched = Rc::downgrade(&dock);
    *dock._watch.borrow_mut() = Some(autark_common::watch::config("dock", move || {
        if let Some(dock) = watched.upgrade() {
            dock.reload();
        }
    }));

    dock.arrange();
    let watched = Rc::downgrade(&dock);
    match toplevels::watch(move |windows| {
        if let Some(dock) = watched.upgrade() {
            // An event that changes nothing the dock shows is let go, once there is a dock to show: at a login with no
            // window open, the first report is the empty list the dock starts with.
            if dock.built.borrow().is_some() && *dock.windows.borrow() == windows {
                return;
            }
            *dock.windows.borrow_mut() = windows.to_vec();
            dock.update();
            dock.aim(true);
        }
    }) {
        Ok(toplevels) => *dock.toplevels.borrow_mut() = Some(toplevels),
        Err(err) => {
            eprintln!("dock: no running-app indicators: {err}");
            dock.update();
        }
    }
    let watched = Rc::downgrade(&dock);
    *dock.aim.borrow_mut() = aim::Aim::new(&WidgetExt::display(&dock.window), move || {
        if let Some(dock) = watched.upgrade() {
            dock.aim(false);
        }
    });
    dock.window.present();
    // Everything else holds the dock weakly; it lives as long as the program.
    DOCK.set(Some(dock));
}

thread_local!(static DOCK: RefCell<Option<Rc<Dock>>> = const { RefCell::new(None) });

impl Dock {
    /// Reads `dock.toml` again after it changed, and applies what's different.
    fn reload(self: &Rc<Self>) {
        let config = config::Dock::load();
        if *self.config.borrow() == config {
            return;
        }
        *self.config.borrow_mut() = config;
        self.arrange();
        self.update();
    }

    /// Puts the window on its edge, for the position and hiding.
    fn arrange(&self) {
        let config = self.config.borrow();
        let edge = match config.position {
            Position::Bottom => Edge::Bottom,
            Position::Left => Edge::Left,
            Position::Right => Edge::Right,
        };
        // The window spans its whole edge, so a hidden dock comes back wherever the pointer meets the edge;
        // clicks pass through everywhere but the dock (see `update_input_region`).
        let vertical = config.position != Position::Bottom;
        for side in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            let along = if vertical {
                matches!(side, Edge::Top | Edge::Bottom)
            } else {
                matches!(side, Edge::Left | Edge::Right)
            };
            self.window.set_anchor(side, side == edge || along);
            self.window.set_margin(side, 0);
        }
        self.panel.set_orientation(if vertical {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        let (halign, valign, transition) = match config.position {
            Position::Bottom => (
                gtk::Align::Center,
                gtk::Align::End,
                gtk::RevealerTransitionType::SlideUp,
            ),
            Position::Left => (
                gtk::Align::Start,
                gtk::Align::Center,
                gtk::RevealerTransitionType::SlideRight,
            ),
            Position::Right => (
                gtk::Align::End,
                gtk::Align::Center,
                gtk::RevealerTransitionType::SlideLeft,
            ),
        };
        // The edge strip lies along the screen edge the dock is on, as thick as the pointer's trigger.
        let (edge_halign, edge_valign, edge_size) = match config.position {
            Position::Bottom => (gtk::Align::Fill, gtk::Align::End, (1, EDGE)),
            Position::Left => (gtk::Align::Start, gtk::Align::Fill, (EDGE, 1)),
            Position::Right => (gtk::Align::End, gtk::Align::Fill, (EDGE, 1)),
        };
        self.edge.set_halign(edge_halign);
        self.edge.set_valign(edge_valign);
        self.edge.set_size_request(edge_size.0, edge_size.1);
        self.revealer.set_halign(halign);
        self.revealer.set_valign(valign);
        self.revealer.set_transition_type(transition);
        self.revealer
            .set_margin_bottom(if config.position == Position::Bottom {
                MARGIN
            } else {
                0
            });
        self.revealer
            .set_margin_start(if config.position == Position::Left {
                MARGIN
            } else {
                0
            });
        self.revealer
            .set_margin_end(if config.position == Position::Right {
                MARGIN
            } else {
                0
            });
        for (class, position) in [
            ("bottom", Position::Bottom),
            ("left", Position::Left),
            ("right", Position::Right),
        ] {
            if config.position == position {
                self.window.add_css_class(class);
            } else {
                self.window.remove_css_class(class);
            }
        }
        if config.dots {
            self.window.add_css_class("dots");
        } else {
            self.window.remove_css_class("dots");
        }
        if frost() {
            self.window.add_css_class("frost");
        } else {
            self.window.remove_css_class("frost");
        }
        self.revealer.set_transition_duration(if motion::enabled() {
            motion::millis(motion::STANDARD)
        } else {
            0
        });
        // A hiding dock stays up while the pointer is on it: a change of look must not pull it away.
        self.revealer.set_reveal_child(
            !config.autohide || self.pointer.get().is_some() || self.menu_open(),
        );
    }

    /// Brings the icons up to date with the pinned list and the open windows. The icons are only made again when the
    /// list of apps or the config changes; a title, focus or a window coming and going changes the icons that are there
    /// (see [`Dock::refresh`]), so the widget under the pointer stays the one that was pressed and no click is lost.
    fn update(self: &Rc<Self>) {
        let installed = gio::AppInfo::all();
        if self.installed_count.replace(installed.len()) != installed.len() {
            self.desktop_ids
                .borrow_mut()
                .retain(|_, found| found.is_some());
        }
        let find = |id: &str| find_installed(&installed, id);
        let config = self.config.borrow().clone();

        let pinned: Vec<(String, gio::AppInfo)> = config
            .pinned
            .iter()
            .map(|id| desktop_file_id(id))
            .filter_map(|id| Some((id.clone(), find(&id)?)))
            .collect();
        let pinned_ids: Vec<String> = pinned.iter().map(|(id, _)| id.clone()).collect();
        let windows = self.windows.borrow();
        let groups = group(&pinned_ids, &windows, |app_id| {
            self.desktop_ids
                .borrow_mut()
                .entry(app_id.to_owned())
                .or_insert_with(|| autark_common::desktop::desktop_id(app_id))
                .clone()
        });
        drop(windows);
        let apps: Vec<App> = groups
            .into_iter()
            .map(|group| App {
                info: find(&group.id),
                id: group.id,
                pinned: group.pinned,
                windows: group.windows,
            })
            .collect();

        let same_config = self.built.borrow().as_ref() == Some(&config);
        let change = change(&self.apps.borrow(), &apps);
        match change {
            Change::Nothing if same_config => return,
            Change::Refresh if same_config => {
                self.refresh(apps);
                return;
            }
            _ => {}
        }
        *self.built.borrow_mut() = Some(config.clone());

        while let Some(child) = self.panel.first_child() {
            self.panel.remove(&child);
        }
        let vertical = config.position != Position::Bottom;
        let mut icons = Vec::new();
        let mut lifts = Vec::new();
        let mut items = Vec::new();
        for (index, app) in apps.iter().enumerate() {
            if !app.pinned
                && apps
                    .get(index.wrapping_sub(1))
                    .is_some_and(|before| before.pinned)
            {
                let separator = gtk::Box::new(gtk::Orientation::Vertical, 0);
                separator.add_css_class("separator");
                let length = config.size * 85 / 100;
                if vertical {
                    separator.set_size_request(length, 1);
                } else {
                    separator.set_size_request(1, length);
                }
                self.panel.append(&separator);
            }
            let (item, icon, lift) = self.item(app, index, &config);
            self.panel.append(&item);
            items.push(item);
            icons.push(icon);
            lifts.push(lift);
        }
        {
            // New icons start at their size; the same icons keep where they are.
            let mut magnifier = self.magnifier.borrow_mut();
            if !magnifier.fits(icons.len(), config.size) {
                *magnifier = Magnifier::new(icons.len(), config.size);
            }
        }
        *self.items.borrow_mut() = items;
        *self.icons.borrow_mut() = icons;
        *self.lifts.borrow_mut() = lifts;
        *self.apps.borrow_mut() = apps;

        // The window is as deep as the dock at its most magnified, so it never resizes under the pointer.
        let depth = config.size * 3 / 2 + 30;
        if vertical {
            self.window.set_default_size(depth, -1);
            self.window.set_size_request(depth, -1);
        } else {
            self.window.set_default_size(-1, depth);
            self.window.set_size_request(-1, depth);
        }
        self.window
            .set_exclusive_zone(if config.autohide { 0 } else { config.size + 30 });
        self.magnify();
    }

    fn item(
        self: &Rc<Self>,
        app: &App,
        index: usize,
        config: &config::Dock,
    ) -> (gtk::Box, gtk::Image, Lift) {
        let icon = match &app.info {
            Some(info) => info.icon().map(|icon| gtk::Image::from_gicon(&icon)),
            None => None,
        }
        .unwrap_or_else(|| gtk::Image::from_icon_name("application-x-executable"));
        icon.set_pixel_size(config.size);
        let lift = Lift::new(&icon);
        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        dot.add_css_class("dot");
        dot.set_halign(gtk::Align::Center);
        dot.set_valign(gtk::Align::Center);

        // The dot sits on the screen-edge side of the icon. Each icon is a button to the keyboard and screen readers.
        let new_item = |orientation| {
            let item = gtk::Box::builder()
                .orientation(orientation)
                .accessible_role(gtk::AccessibleRole::Button)
                .focusable(true)
                .build();
            item.add_css_class("item");
            item
        };
        let item = match config.position {
            Position::Bottom => {
                let item = new_item(gtk::Orientation::Vertical);
                item.set_valign(gtk::Align::End);
                item.append(&lift);
                item.append(&dot);
                item
            }
            Position::Left => {
                let item = new_item(gtk::Orientation::Horizontal);
                item.set_halign(gtk::Align::Start);
                item.append(&dot);
                item.append(&lift);
                item
            }
            Position::Right => {
                let item = new_item(gtk::Orientation::Horizontal);
                item.set_halign(gtk::Align::End);
                item.append(&lift);
                item.append(&dot);
                item
            }
        };
        show_app(&item, app);
        speak::name(&item, &app_name(app));
        // Under Frost the tooltip is a glass label, which needs its window to carry the `frost` class; the plain text
        // tooltip stays for Linen. The text is read when shown, as it changes with the windows' titles.
        item.connect_query_tooltip(move |item, _, _, _, tooltip| {
            if !frost() {
                return false;
            }
            let text = item.tooltip_text().unwrap_or_default();
            let label = gtk::Label::new(Some(&text));
            tooltip.set_custom(Some(&label));
            if let Some(native) = label.native() {
                native.add_css_class("frost");
            }
            true
        });

        let click = gtk::GestureClick::builder().button(0).build();
        click.connect_released({
            let (dock, item) = (Rc::downgrade(self), item.downgrade());
            move |gesture, _, _, _| {
                let (Some(dock), Some(item)) = (dock.upgrade(), item.upgrade()) else {
                    return;
                };
                match gesture.current_button() {
                    // Right-click opens the app's menu: its windows by title, New window, Keep in Dock and Quit.
                    gdk::BUTTON_SECONDARY => dock.menu(index, &item),
                    // Middle-click opens another window of the app.
                    button => dock.open(index, button == gdk::BUTTON_MIDDLE),
                }
            }
        });
        item.add_controller(click);
        let pointer = gtk::EventControllerMotion::new();
        pointer.connect_enter(|pointer, _, _| {
            if let Some(item) = pointer.widget().and_downcast::<gtk::Box>() {
                pointer_entered(&item);
            }
        });
        pointer.connect_leave(|pointer| {
            if let Some(item) = pointer.widget().and_downcast::<gtk::Box>() {
                pointer_left(&item);
            }
        });
        item.add_controller(pointer);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let (dock, item) = (Rc::downgrade(self), item.downgrade());
            move |_, key, _, state| {
                let (Some(dock), Some(item)) = (dock.upgrade(), item.upgrade()) else {
                    return glib::Propagation::Proceed;
                };
                match key {
                    gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space => {
                        dock.let_go_of_keyboard();
                        dock.open(index, false);
                    }
                    gdk::Key::Menu => dock.menu(index, &item),
                    gdk::Key::F10 if state.contains(gdk::ModifierType::SHIFT_MASK) => {
                        dock.menu(index, &item)
                    }
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        });
        item.add_controller(keys);
        (item, icon, lift)
    }

    /// The same apps with other windows: each icon keeps its widget and only its dot, tooltip and windows change.
    fn refresh(&self, apps: Vec<App>) {
        for (item, app) in self.items.borrow().iter().zip(&apps) {
            show_app(item, app);
        }
        *self.apps.borrow_mut() = apps;
    }

    /// Gives the dock the keyboard, shown, with its first icon focused.
    fn take_keyboard(self: &Rc<Self>) {
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        self.show();
        if let Some(item) = self.items.borrow().first() {
            item.grab_focus();
        }
        let dock = Rc::downgrade(self);
        glib::timeout_add_local_once(KEYS_WITHIN, move || {
            if let Some(dock) = dock.upgrade() {
                dock.take_back_unanswered();
            }
        });
    }

    /// A surface that holds the keyboard for itself, as the widgets' edit mode does, leaves the request standing: the
    /// dock would get the keys when that one closes, with nobody asking for them by then. So it is taken back.
    fn take_back_unanswered(self: &Rc<Self>) {
        // Returns once the compositor has dealt with all it was asked: a slow one is waited for, not taken for a no.
        WidgetExt::display(&self.window).sync();
        let dock = Rc::downgrade(self);
        // After GTK has handled what came back with that.
        glib::idle_add_local_once(move || {
            if let Some(dock) = dock.upgrade()
                && !dock.window.is_active()
            {
                dock.let_go_of_keyboard();
            }
        });
    }

    /// Gives the keyboard back to the windows, and lets a hiding dock go.
    fn let_go_of_keyboard(self: &Rc<Self>) {
        if self.window.keyboard_mode() == KeyboardMode::None {
            return;
        }
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.hide_soon();
    }

    /// What a click on the app does (see [`click`]). Windows are focused and put away through
    /// wlr-foreign-toplevel-management, which Wayfire offers for it; ext-foreign-toplevel-list only lists.
    fn open(self: &Rc<Self>, index: usize, new_window: bool) {
        let apps = self.apps.borrow();
        let Some(app) = apps.get(index) else {
            return;
        };
        match click(&app.windows, new_window) {
            Click::Launch => {
                let Some(info) = &app.info else {
                    return;
                };
                let context = WidgetExt::display(&self.window).app_launch_context();
                autark_common::launch::launch_app_later("dock", info, &context);
                let id = app.id.clone();
                drop(apps);
                self.bounce(id);
            }
            Click::Activate(id) => {
                if let Some(toplevels) = &*self.toplevels.borrow() {
                    toplevels.activate(id);
                }
            }
            Click::Minimize(id) => {
                if let Some(toplevels) = &*self.toplevels.borrow() {
                    toplevels.set_minimized(id, true);
                }
            }
        }
    }

    /// The app's menu (see [`menu_entries`]), on its icon.
    fn menu(self: &Rc<Self>, index: usize, item: &gtk::Box) {
        let apps = self.apps.borrow();
        let Some(app) = apps.get(index) else {
            return;
        };
        let card = app
            .info
            .as_ref()
            .and_then(|info| card_now(info, !app.windows.is_empty()));
        let entries = menu_entries(&app.windows, app.info.is_some(), app.pinned, card);
        drop(apps);
        if entries.is_empty() {
            return;
        }
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let popover = gtk::Popover::builder().child(&list).build();
        popover.add_css_class("windows");
        // However the menu goes (picked, dismissed, or its icon made again), a dock that waited for it may hide.
        popover.connect_unmap({
            let dock = Rc::downgrade(self);
            move |_| {
                if let Some(dock) = dock.upgrade() {
                    dock.hide_soon();
                }
            }
        });
        let mut after_windows = false;
        for (label, pick) in entries {
            let window = matches!(pick, Pick::Window(_));
            if window {
                after_windows = true;
            } else if std::mem::take(&mut after_windows) {
                list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            let card = match pick {
                Pick::Card(card) => Some(card),
                _ => None,
            };
            let button = match card {
                Some(card) => card_button(&label, card),
                None => gtk::Button::with_label(&label),
            };
            button.add_css_class("flat");
            if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                label.set_xalign(0.0);
            }
            button.connect_clicked({
                let (dock, popover) = (Rc::downgrade(self), popover.clone());
                move |_| {
                    popover.popdown();
                    if let Some(dock) = dock.upgrade() {
                        dock.let_go_of_keyboard();
                        dock.pick(index, &pick);
                    }
                }
            });
            list.append(&button);
            // Under a line that can't be picked, and not dimmed with it: it says why.
            if let Some(CardLine {
                enabled: false,
                note: Some(note),
                ..
            }) = card
            {
                list.append(&card_note(note));
            }
        }
        // Frost's menu is the shell's glass panel (frost.css): no arrow, and held clear of the shelf.
        if frost() {
            let (side, x, y) = match self.config.borrow().position {
                Position::Bottom => (gtk::PositionType::Top, 0, -MENU_OFFSET),
                Position::Left => (gtk::PositionType::Right, MENU_OFFSET, 0),
                Position::Right => (gtk::PositionType::Left, -MENU_OFFSET, 0),
            };
            popover.set_has_arrow(false);
            popover.set_position(side);
            popover.set_offset(x, y);
        }
        // In the menu the pointer is off the icon, which is not always told (see [`pointer_entered`]).
        let pointer = gtk::EventControllerMotion::new();
        pointer.connect_enter({
            let (item, popover) = (item.downgrade(), popover.downgrade());
            move |_, x, y| {
                if let (Some(item), Some(popover)) = (item.upgrade(), popover.upgrade()) {
                    menu_entered(&item, &popover, x, y);
                }
            }
        });
        popover.add_controller(pointer);
        popover.set_parent(item);
        // Gone once closed, so menus don't pile up on an icon that stays.
        popover.connect_closed(|popover| {
            if let Some(item) = popover.parent().and_downcast::<gtk::Box>() {
                return_tooltips(&item);
            }
            let popover = popover.clone();
            glib::idle_add_local_once(move || popover.unparent());
        });
        item.connect_destroy({
            let popover = popover.clone();
            move |_| popover.unparent()
        });
        let hovered = item.state_flags().contains(gtk::StateFlags::PRELIGHT);
        popover.popup();
        hush_tooltips(item, hovered);
    }

    /// Does what was picked in an app's menu.
    fn pick(self: &Rc<Self>, index: usize, pick: &Pick) {
        let (id, windows) = match self.apps.borrow().get(index) {
            Some(app) => (app.id.clone(), app.windows.clone()),
            None => return,
        };
        match pick {
            Pick::Window(window) => {
                if let Some(toplevels) = &*self.toplevels.borrow() {
                    toplevels.activate(*window);
                }
            }
            Pick::NewWindow => self.open(index, true),
            Pick::Card(card) => {
                let entry = self
                    .apps
                    .borrow()
                    .get(index)
                    .and_then(|app| app.info.as_ref()?.id());
                if let Some(entry) = entry
                    && let Err(error) = card_picked(
                        &autark_common::config::paths("graphics"),
                        &graphics::switch_id(&entry),
                        *card,
                    )
                {
                    eprintln!("dock: the graphics card switch was not saved: {error}");
                }
            }
            Pick::Pin | Pick::Unpin => {
                let pins = toggle_pin(&self.config.borrow().pinned, &id);
                let paths = autark_common::config::paths("dock");
                let saved = match paths.as_slice() {
                    [user, system, ..] => save_pins(user, system, &pins),
                    _ => Err("no folder for dock.toml".to_owned()),
                };
                match saved {
                    // The watch would see the file too; this applies it at once.
                    Ok(()) => self.reload(),
                    Err(error) => eprintln!("dock: the pinned apps were not saved: {error}"),
                }
            }
            // Each window is asked to close, as its own close button would, so an app with unsaved work can ask. A
            // window that is put away comes back first: put away, it never hears the request.
            Pick::Quit => {
                if let Some(toplevels) = &*self.toplevels.borrow() {
                    for window in &windows {
                        if window.minimized {
                            toplevels.set_minimized(window.id, false);
                        }
                        toplevels.close(window.id);
                    }
                }
            }
        }
    }

    /// Brings a hiding dock back while the pointer is on it.
    fn show(&self) {
        if let Some(timer) = self.hide_timer.borrow_mut().take() {
            timer.remove();
        }
        self.revealer.set_reveal_child(true);
    }

    /// Whether an icon's menu is up. It hangs from the dock, so the dock stays shown under it.
    fn menu_open(&self) -> bool {
        self.items.borrow().first().is_some_and(menu_open)
    }

    fn hide_soon(self: &Rc<Self>) {
        if !self.config.borrow().autohide {
            return;
        }
        if let Some(timer) = self.hide_timer.borrow_mut().take() {
            timer.remove();
        }
        let dock = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(HIDE_AFTER, move || {
            if let Some(dock) = dock.upgrade() {
                dock.hide_timer.borrow_mut().take();
                if dock.pointer.get().is_none() && !dock.menu_open() {
                    dock.revealer.set_reveal_child(false);
                    dock.update_input_region();
                }
            }
        });
        *self.hide_timer.borrow_mut() = Some(id);
    }

    /// Sends the icons to the sizes for the pointer's position (see [`magnified_sizes`]): each follows its target on
    /// its own spring, stepped on the window's frame clock rather than once per motion event, and eases back with
    /// the settling spring when the pointer has left. With `magnify = false` or reduced motion the icons stay
    /// still and nothing ticks.
    fn magnify(self: &Rc<Self>) {
        let config = self.config.borrow();
        let vertical = config.position != Position::Bottom;
        let length = if vertical {
            self.window.height()
        } else {
            self.window.width()
        };
        let animate = config.magnify && motion::enabled();
        let pointer = self.pointer.get();
        let along = pointer
            .filter(|_| animate)
            .map(|(x, y)| if vertical { y } else { x });
        let targets = magnified_sizes(
            self.icons.borrow().len(),
            config.size,
            f64::from(length),
            along,
        );
        let spring = if pointer.is_some() {
            SPRING_FOLLOW
        } else {
            SPRING_SETTLE
        };
        drop(config);
        self.magnifier
            .borrow_mut()
            .retarget(&targets, spring, animate);
        self.apply_sizes();
        let running = self.magnifier.borrow().running();
        if !running && !self.magnifying.running() {
            // Once GTK has laid out what changed, set where clicks land.
            let dock = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(dock) = dock.upgrade() {
                    dock.update_input_region();
                }
            });
            return;
        }
        if running && !self.magnifying.running() {
            // The icons are about to grow: clicks land on a pad around the dock until they have settled.
            self.moving.set(true);
            self.update_input_region();
        }
        let (dock, settled) = (Rc::downgrade(self), Cell::new(false));
        self.magnifying.start(&self.window, move |frame_time| {
            let Some(dock) = dock.upgrade() else {
                return false;
            };
            let more = dock.magnifier.borrow_mut().step(frame_time);
            dock.apply_sizes();
            if more {
                settled.set(false);
                return true;
            }
            // One more frame, so that the layout of the final sizes is done when the region is read.
            if !settled.replace(true) {
                return true;
            }
            dock.moving.set(false);
            dock.update_input_region();
            false
        });
    }

    /// Gives the icons the sizes their springs are at; an icon whose size didn't change is left alone.
    fn apply_sizes(&self) {
        for (icon, size) in self
            .icons
            .borrow()
            .iter()
            .zip(self.magnifier.borrow().sizes())
        {
            if icon.pixel_size() != size {
                icon.set_pixel_size(size);
            }
        }
    }

    /// Makes the icon of the app with this ID bounce, until its first window shows up or it has bounced three times.
    /// Not with `magnify = false` or reduced motion.
    fn bounce(self: &Rc<Self>, id: String) {
        if !self.config.borrow().magnify || !motion::enabled() {
            return;
        }
        self.launching
            .borrow_mut()
            .entry(id)
            .or_insert_with(Launch::new);
        if self.bouncing.running() {
            return;
        }
        let dock = Rc::downgrade(self);
        self.bouncing.start(&self.window, move |frame_time| {
            let Some(dock) = dock.upgrade() else {
                return false;
            };
            dock.step_bounces(frame_time)
        });
    }

    /// One frame of every bouncing icon; says whether any is still bouncing.
    fn step_bounces(&self, frame_time: i64) -> bool {
        let (apps, lifts) = (self.apps.borrow(), self.lifts.borrow());
        let config = self.config.borrow();
        let size = f64::from(config.size);
        let mut launching = self.launching.borrow_mut();
        launching.retain(|id, launch| {
            let Some(index) = apps.iter().position(|app| &app.id == id) else {
                return false;
            };
            if !apps[index].windows.is_empty() {
                launch.finish(frame_time);
            }
            let lift = launch.lift(frame_time, size);
            if let Some(widget) = lifts.get(index) {
                let up = lift.unwrap_or(0.0) as f32;
                // Away from the screen edge the dock sits on.
                let (x, y) = match config.position {
                    Position::Bottom => (0.0, -up),
                    Position::Left => (up, 0.0),
                    Position::Right => (-up, 0.0),
                };
                widget.set_offset(x, y);
            }
            lift.is_some()
        });
        !launching.is_empty()
    }

    /// Tells the compositor where each window goes when it is minimised and comes from when it is restored: its app's
    /// icon, where it is while the dock is shown, or the middle of the dock's edge for one with no icon here. `again`:
    /// also the windows whose icon has not moved (see [`aim::Aim::point`]).
    fn aim(&self, again: bool) {
        // Not on every frame of the magnification: the icons are pointed at once they have settled.
        if self.moving.get() {
            return;
        }
        let (aim, surface) = (self.aim.borrow(), self.window.surface());
        let (Some(aim), Some(surface)) = (&*aim, surface) else {
            return;
        };
        // GTK doesn't lay out what a hidden dock doesn't show: icons made since it hid, or all of them if it started so.
        if !self.panel.is_mapped() {
            let (_, width, ..) = self.panel.measure(gtk::Orientation::Horizontal, -1);
            let (_, height, ..) = self.panel.measure(gtk::Orientation::Vertical, width);
            self.panel.allocate(width, height, -1, None);
        }
        let window = (surface.width(), surface.height());
        let Some(shelf) = bounds(&self.panel, &self.panel).filter(|_| window.0 > 0) else {
            return;
        };
        let Some(wl_surface) = surface
            .downcast_ref::<gdk_wayland::WaylandSurface>()
            .and_then(|surface| surface.wl_surface())
        else {
            return;
        };
        let display = WidgetExt::display(&self.window);
        let ours = display.monitor_at_surface(&surface);
        let config = self.config.borrow();
        let (apps, icons) = (self.apps.borrow(), self.icons.borrow());
        aim.point(&wl_surface, again, |app_id, outputs| {
            let size = |monitor: &gdk::Monitor| {
                let geometry = monitor.geometry();
                (geometry.width(), geometry.height())
            };
            let ours = ours.as_ref()?;
            let away = monitor_away(&display, ours, outputs);
            let icon = apps
                .iter()
                .position(|app| app.windows.iter().any(|window| window.app_id == app_id))
                .and_then(|index| icons.get(index));
            match (away, icon) {
                // Made again and not laid out yet: the frame that does it comes here too.
                (None, Some(icon)) => bounds(icon, &self.panel)
                    .map(|icon| aim::slot(config.position, window, shelf, icon)),
                (away, _) => {
                    let theirs = away.as_ref().unwrap_or(ours);
                    let (ours, theirs) = (size(ours), size(theirs));
                    Some(aim::edge(
                        config.position,
                        window,
                        ours,
                        theirs,
                        config.size,
                    ))
                }
            }
        });
    }

    fn update_input_region(&self) {
        let pad = if self.moving.get() {
            self.config.borrow().size
        } else {
            0
        };
        set_input_region(
            &self.window,
            &self.revealer,
            self.config.borrow().position,
            &self.region,
            pad,
        );
    }
}

/// Where `widget` is laid out, measured from `from`. None before it has been.
fn bounds(widget: &impl IsA<gtk::Widget>, from: &gtk::Box) -> Option<aim::Rect> {
    let bounds = widget.compute_bounds(from)?;
    let round = |value: f32| value.round() as i32;
    (bounds.width() > 0.0 && bounds.height() > 0.0).then(|| {
        (
            round(bounds.x()),
            round(bounds.y()),
            round(bounds.width()),
            round(bounds.height()),
        )
    })
}

/// The monitor a window on `outputs` is on, unless that is `ours`, the dock's.
fn monitor_away(
    display: &gdk::Display,
    ours: &gdk::Monitor,
    outputs: &[WlOutput],
) -> Option<gdk::Monitor> {
    let is_on = |monitor: &gdk::Monitor| {
        monitor
            .downcast_ref::<gdk_wayland::WaylandMonitor>()
            .and_then(|monitor| monitor.wl_output())
            .is_some_and(|output| outputs.contains(&output))
    };
    if is_on(ours) {
        return None;
    }
    display
        .monitors()
        .iter::<gdk::Monitor>()
        .flatten()
        .find(is_on)
}

/// Whether the compositor has the pointer on the window's own surface; a menu is a surface of its own.
fn pointer_on(window: &gtk::ApplicationWindow) -> bool {
    let pointer = WidgetExt::display(window)
        .default_seat()
        .and_then(|seat| seat.pointer());
    match (window.surface(), pointer) {
        (Some(surface), Some(pointer)) => surface.device_position(&pointer).is_some(),
        _ => false,
    }
}

/// How thick the strip along the screen edge is that brings a hidden dock back, in pixels.
const EDGE: i32 = 2;

/// Where clicks and the pointer land while the dock is hidden, in a window (surface) of `window` size: a thin strip
/// along the screen edge. None while the surface has no size yet: an empty region would take the pointer nowhere.
fn hidden_rect(position: Position, window: (i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let (width, height) = window;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(match position {
        Position::Bottom => (0, height - EDGE, width, EDGE),
        Position::Left => (0, 0, EDGE, height),
        Position::Right => (width - EDGE, 0, EDGE, height),
    })
}

/// Clicks land on the dock and the gap between it and the screen edge, or, while it's hidden, on a thin strip
/// along the edge that brings it back. Everywhere else they pass through to the windows below.
fn set_input_region(
    window: &gtk::ApplicationWindow,
    revealer: &gtk::Revealer,
    position: Position,
    last: &Cell<(i32, i32, i32, i32)>,
    pad: i32,
) {
    let Some(surface) = window.surface() else {
        return;
    };
    // The surface's own size, which the compositor gave: the window's allocation may not have caught up with it yet,
    // and a region worked out from nothing would take the pointer nowhere.
    let (width, height) = (surface.width(), surface.height());
    if width <= 0 || height <= 0 {
        return;
    }
    let shown = revealer.reveals_child() || revealer.is_child_revealed();
    let rect = match (
        shown,
        revealer
            .child()
            .and_then(|panel| panel.compute_bounds(window)),
    ) {
        (true, Some(bounds)) => {
            let panel = (
                bounds.x() as i32,
                bounds.y() as i32,
                bounds.width().ceil() as i32,
                bounds.height().ceil() as i32,
            );
            Some(input_rect(position, panel, (width, height), pad))
        }
        _ => hidden_rect(position, (width, height)),
    };
    let Some((x, y, w, h)) = rect else {
        return;
    };
    let rectangle = gtk::cairo::RectangleInt::new(x, y, w, h);
    let key = (
        rectangle.x(),
        rectangle.y(),
        rectangle.width(),
        rectangle.height(),
    );
    if last.replace(key) != key {
        surface.set_input_region(Some(&gtk::cairo::Region::create_rectangle(&rectangle)));
        // GTK hands it to the compositor with the next frame. This may come after the last one: without another, a still
        // dock would keep the old region, and miss the clicks on its new icons.
        window.queue_draw();
    }
}

/// An icon's worth of windows: what the dock shows for one app.
#[derive(Debug, PartialEq)]
struct Group {
    /// The desktop file name, or the window's app ID when no desktop entry matches.
    id: String,
    pinned: bool,
    windows: Vec<Window>,
}

/// Sorts the open windows into the dock's icons: the pinned apps first, in order, each with its windows, then
/// the other running apps in the order their first window opened. A window belongs to the pinned app whose
/// desktop file name is its app ID with `.desktop` (any case), or else to the one `resolve` names for the app ID
/// (the compositor's app ID need not be the file name: see `autark_common::desktop::desktop_id`), or else to an
/// icon of its own named by the app ID. Windows with no app ID are left out. Needs no compositor.
fn group(
    pinned: &[String],
    windows: &[Window],
    mut resolve: impl FnMut(&str) -> Option<String>,
) -> Vec<Group> {
    let mut groups: Vec<Group> = pinned
        .iter()
        .map(|id| Group {
            id: id.clone(),
            pinned: true,
            windows: Vec::new(),
        })
        .collect();
    for window in windows.iter().filter(|window| !window.app_id.is_empty()) {
        let named = format!("{}.desktop", window.app_id);
        let id = groups
            .iter()
            .find(|group| group.pinned && group.id.eq_ignore_ascii_case(&named))
            .map(|group| group.id.clone())
            .or_else(|| resolve(&window.app_id))
            .unwrap_or_else(|| window.app_id.clone());
        match groups.iter_mut().find(|group| group.id == id) {
            Some(group) => group.windows.push(window.clone()),
            None => groups.push(Group {
                id,
                pinned: false,
                windows: vec![window.clone()],
            }),
        }
    }
    groups
}

/// The icons' target sizes (pixels, not rounded) for a pointer at `along` (its position along the dock, in the
/// window), or none: measured against the unmagnified layout, so growing icons don't move what's under the pointer.
/// `length` is the window's length along the dock.
fn magnified_sizes(count: usize, size: i32, length: f64, along: Option<f64>) -> Vec<f64> {
    let size = f64::from(size);
    let slot = size + f64::from(GAP);
    let start = length / 2.0 - slot * count as f64 / 2.0;
    let hovered = along.map(|along| (along - start) / slot - 0.5);
    (0..count)
        .map(|index| {
            let closeness = hovered.map_or(0.0, |hovered| {
                (1.0 - (index as f64 - hovered).abs() / SPREAD).max(0.0)
            });
            size * (1.0 + 0.5 * closeness)
        })
        .collect()
}

/// Every icon's size on its own spring: the stepped state of the magnification, with no GTK in it.
struct Magnifier {
    base: i32,
    springs: Vec<SpringValue>,
}

impl Magnifier {
    fn new(count: usize, size: i32) -> Self {
        Self {
            base: size,
            springs: (0..count)
                .map(|_| SpringValue::new(SPRING_SETTLE, f64::from(size)))
                .collect(),
        }
    }

    /// Whether this is for `count` icons of `size`, else it is made again.
    fn fits(&self, count: usize, size: i32) -> bool {
        self.base == size && self.springs.len() == count
    }

    /// Sends every icon to its target: with `spring`, or at once when `animate` is off.
    fn retarget(&mut self, targets: &[f64], spring: Spring, animate: bool) {
        for (value, target) in self.springs.iter_mut().zip(targets) {
            if animate {
                value.go_with(spring, *target);
            } else {
                value.set(*target);
            }
        }
    }

    /// Moves on to the frame at `frame_time`; says whether any icon is still on its way.
    fn step(&mut self, frame_time: i64) -> bool {
        for value in &mut self.springs {
            value.step(frame_time);
        }
        self.running()
    }

    fn running(&self) -> bool {
        self.springs.iter().any(SpringValue::running)
    }

    fn sizes(&self) -> Vec<i32> {
        self.springs
            .iter()
            .map(|value| value.value().round() as i32)
            .collect()
    }
}

/// How long one bounce of a launching icon takes, and how many it makes at most.
const BOUNCE: Duration = Duration::from_millis(560);
const BOUNCES: u32 = 3;

/// A launching app's icon bouncing: up by a third of its size and back, [`BOUNCES`] times at most.
struct Launch {
    started: Option<i64>,
    bounces: u32,
}

impl Launch {
    fn new() -> Self {
        Self {
            started: None,
            bounces: BOUNCES,
        }
    }

    /// The app's first window is up: the bounce in the air comes down, and there is no other.
    fn finish(&mut self, frame_time: i64) {
        self.bounces = match self.started {
            None => 0,
            Some(started) => {
                let current = (frame_time - started).max(0) as f64 / (BOUNCE.as_secs_f64() * 1e6);
                self.bounces.min(current as u32 + 1)
            }
        };
    }

    /// How far up the icon is at the frame at `frame_time`, or none once the bouncing is over. A rise is the
    /// motion curve and the fall is the same backwards.
    fn lift(&mut self, frame_time: i64, size: f64) -> Option<f64> {
        if self.bounces == 0 {
            return None;
        }
        let started = *self.started.get_or_insert(frame_time);
        let elapsed = (frame_time - started).max(0) as f64 / 1e6;
        let bounce = BOUNCE.as_secs_f64();
        if elapsed >= f64::from(self.bounces) * bounce {
            return None;
        }
        let phase = (elapsed % bounce) / bounce;
        let share = if phase < 0.5 {
            motion::ease(2.0 * phase)
        } else {
            motion::ease(2.0 * (1.0 - phase))
        };
        Some(size / 3.0 * share)
    }
}

/// An icon that can be drawn offset from where it is laid out: the bounce of a launching app. Only the drawing
/// moves; nothing is measured or allocated again, so the dock's surface never changes.
mod lift {
    use std::cell::{Cell, RefCell};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    mod imp {
        use super::*;

        #[derive(Default)]
        pub struct Lift {
            pub offset: Cell<(f32, f32)>,
            pub child: RefCell<Option<gtk::Widget>>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for Lift {
            const NAME: &'static str = "AutarkDockLift";
            type Type = super::Lift;
            type ParentType = gtk::Widget;

            fn class_init(class: &mut Self::Class) {
                class.set_layout_manager_type::<gtk::BinLayout>();
            }
        }

        impl ObjectImpl for Lift {
            fn dispose(&self) {
                if let Some(child) = self.child.take() {
                    child.unparent();
                }
            }
        }

        impl WidgetImpl for Lift {
            fn snapshot(&self, snapshot: &gtk::Snapshot) {
                let (x, y) = self.offset.get();
                if x == 0.0 && y == 0.0 {
                    self.parent_snapshot(snapshot);
                    return;
                }
                snapshot.save();
                snapshot.translate(&gtk::graphene::Point::new(x, y));
                self.parent_snapshot(snapshot);
                snapshot.restore();
            }
        }
    }

    glib::wrapper! {
        pub struct Lift(ObjectSubclass<imp::Lift>)
            @extends gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl Lift {
        pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
            let lift: Self = glib::Object::new();
            child.set_parent(&lift);
            *lift.imp().child.borrow_mut() = Some(child.clone().upcast());
            lift
        }

        /// Draws the child `(x, y)` pixels from where it is.
        pub fn set_offset(&self, x: f32, y: f32) {
            if self.imp().offset.replace((x, y)) != (x, y) {
                self.queue_draw();
            }
        }
    }
}

use lift::Lift;

/// The rectangle clicks land on (x, y, width, height) for a shown dock whose panel is at `panel` in a window of
/// `window` size: the panel and the gap between it and the screen edge, or, while icons are moving, that and `pad`
/// more all round, for icons that are about to grow into it.
fn input_rect(
    position: Position,
    panel: (i32, i32, i32, i32),
    window: (i32, i32),
    pad: i32,
) -> (i32, i32, i32, i32) {
    let ((x, y, w, h), (width, height)) = (panel, window);
    let (left, top) = ((x - pad).max(0), (y - pad).max(0));
    let (right, bottom) = ((x + w + pad).min(width), (y + h + pad).min(height));
    match position {
        // Down to the screen edge.
        Position::Bottom => (left, top, right - left, height - top),
        Position::Left => (0, top, right, bottom - top),
        Position::Right => (left, top, width - left, bottom - top),
    }
}

/// What happened to the dock's apps since the icons were last made.
#[derive(Debug, PartialEq)]
enum Change {
    /// Nothing the dock shows.
    Nothing,
    /// The same apps in the same order, with other windows: the icons stay and are brought up to date.
    Refresh,
    /// Apps came, went or moved: the icons are made again.
    Rebuild,
}

fn change(before: &[App], after: &[App]) -> Change {
    let key = |app: &App| {
        (
            app.id.clone(),
            app.pinned,
            app.info.as_ref().and_then(|info| info.id()),
        )
    };
    if before.len() != after.len() || before.iter().zip(after).any(|(a, b)| key(a) != key(b)) {
        return Change::Rebuild;
    }
    if before
        .iter()
        .zip(after)
        .all(|(a, b)| a.windows == b.windows)
    {
        Change::Nothing
    } else {
        Change::Refresh
    }
}

/// The app's name as its desktop entry gives it, or its ID.
fn app_name(app: &App) -> String {
    app.info
        .as_ref()
        .map(|info| info.display_name().to_string())
        .unwrap_or_else(|| app.id.clone())
}

/// What changes on an icon with its app's windows: the running dot and the tooltip.
fn show_app(item: &gtk::Box, app: &App) {
    if app.windows.is_empty() {
        item.remove_css_class("running");
    } else {
        item.add_css_class("running");
    }
    let text = tooltip(&app_name(app), &app.windows);
    if item.tooltip_text().as_deref() != Some(text.as_str()) {
        // Setting the text brings the tooltip back, so one put away for a menu (see [`hush_tooltips`]) is put away again.
        let hushed = item.tooltip_text().is_some() && !item.has_tooltip();
        item.set_tooltip_text(Some(&text));
        if hushed {
            item.set_has_tooltip(false);
        }
    }
}

/// On an icon whose tooltip is put away: it is due back once no menu of the dock is open.
const POINTER_LEFT: &str = "pointer-left";

/// The icons of the dock that `item` is one of, itself among them: what has a tooltip on its shelf.
fn icons(item: &gtk::Box) -> impl Iterator<Item = gtk::Box> {
    let first = item.parent().and_then(|shelf| shelf.first_child());
    std::iter::successors(first, |child| child.next_sibling())
        .filter_map(|child| child.downcast::<gtk::Box>().ok())
        .filter(|icon| icon.tooltip_text().is_some())
}

/// Puts every icon's tooltip away as a menu opens on `item`, as one would draw over the dock. They come back as the
/// menu closes, but that of the menu's own icon waits until the pointer has left the icon too. `hovered`: the pointer
/// was on the icon as the menu opened. Call it with the menu already up, as popping it up makes a leave of its own,
/// with the pointer where it was.
fn hush_tooltips(item: &gtk::Box, hovered: bool) {
    for icon in icons(item) {
        if icon == *item {
            if hovered {
                icon.remove_css_class(POINTER_LEFT);
            } else {
                icon.add_css_class(POINTER_LEFT);
            }
        } else if icon.has_tooltip() {
            // Nothing to leave. One already put away keeps waiting as it was.
            icon.add_css_class(POINTER_LEFT);
        }
        icon.set_has_tooltip(false);
    }
}

/// The pointer is on this icon, so it has left the others: popping a menu up already told GTK the pointer was off the
/// menu's icon, and going straight on to another one makes no second leave.
fn pointer_entered(item: &gtk::Box) {
    for icon in icons(item).filter(|icon| icon != item) {
        pointer_left(&icon);
    }
}

/// The pointer is in the menu of `item`, at `x`, `y` of it, so it is off the icon. Popping a menu up makes an enter
/// of its own, before the menu has a size; that one is not the pointer.
fn menu_entered(item: &gtk::Box, menu: &gtk::Popover, x: f64, y: f64) {
    if menu.contains(x, y) {
        pointer_left(item);
    }
}

/// The pointer left the icon.
fn pointer_left(item: &gtk::Box) {
    if !item.has_tooltip() {
        item.add_css_class(POINTER_LEFT);
        return_tooltips(item);
    }
}

/// Whether a menu is open on any icon of the dock that `item` is one of.
fn menu_open(item: &gtk::Box) -> bool {
    icons(item).any(|icon| {
        std::iter::successors(icon.first_child(), |child| child.next_sibling())
            .any(|child| child.is::<gtk::Popover>() && child.is_visible())
    })
}

/// Gives back the tooltips that were put away and are due (see [`hush_tooltips`]), on the dock `item` is in.
fn return_tooltips(item: &gtk::Box) {
    if menu_open(item) {
        return;
    }
    for icon in icons(item).filter(|icon| icon.has_css_class(POINTER_LEFT)) {
        icon.remove_css_class(POINTER_LEFT);
        icon.set_has_tooltip(true);
    }
}

/// One line of an app's menu.
#[derive(Clone, Debug, PartialEq)]
enum Pick {
    /// Bring up this window.
    Window(u32),
    NewWindow,
    Pin,
    Unpin,
    /// Close every window of the app.
    Quit,
    /// Turn the app's graphics card switch the other way.
    Card(CardLine),
}

/// The graphics card's line of an app's menu.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CardLine {
    ticked: bool,
    /// Whether it can be picked.
    enabled: bool,
    /// What is said under it.
    note: Option<&'static str>,
}

/// The line for an app whose own switch is `on`: `locked` when the switches do nothing, the card `ready` or not, and
/// `running` what the app, if it is open, was started with.
fn card_line(on: bool, locked: bool, ready: bool, running: Option<bool>) -> CardLine {
    let later = !locked && running.is_some_and(|card| card != on);
    CardLine {
        ticked: ready && on,
        enabled: !locked,
        note: if !ready {
            Some("The card isn't ready")
        } else {
            later.then_some("From the next time it opens")
        },
    }
}

/// [`card_line`] for an installed app as things are now; `open` when it has windows.
fn card_now(app: &gio::AppInfo, open: bool) -> Option<CardLine> {
    let id = app.id()?;
    let choices = Choices::load();
    let ready = graphics::ready();
    let running = open
        .then(|| {
            let exec = app.commandline().unwrap_or_default();
            let apps = graphics::open_apps(std::path::Path::new("/proc"));
            graphics::started_on_card(&apps, &id, &exec.to_string_lossy())
        })
        .flatten();
    Some(card_line(
        choices.app_on(&graphics::switch_id(&id)),
        choices.locked(ready),
        ready,
        running,
    ))
}

/// An app's menu: its windows by title, then New window and Keep in Dock (or Remove from Dock) for an installed app,
/// its graphics card switch, and Quit while it has windows.
fn menu_entries(
    windows: &[Window],
    installed: bool,
    pinned: bool,
    card: Option<CardLine>,
) -> Vec<(String, Pick)> {
    let mut entries: Vec<(String, Pick)> = windows
        .iter()
        .map(|window| (window_label(window), Pick::Window(window.id)))
        .collect();
    if installed {
        entries.push(("New window".to_owned(), Pick::NewWindow));
        entries.push(if pinned {
            ("Remove from Dock".to_owned(), Pick::Unpin)
        } else {
            ("Keep in Dock".to_owned(), Pick::Pin)
        });
    }
    if let Some(card) = card {
        entries.push(("Use the graphics card".to_owned(), Pick::Card(card)));
    }
    if !windows.is_empty() {
        entries.push(("Quit".to_owned(), Pick::Quit));
    }
    entries
}

/// The graphics card's line as a button: the label, under it what is waiting, and a tick at the end while it is on.
fn card_button(label: &str, line: CardLine) -> gtk::Button {
    let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
    words.set_hexpand(true);
    let name = gtk::Label::new(Some(label));
    name.set_xalign(0.0);
    words.append(&name);
    // A line that can't be picked has its note below the button instead, where it is not dimmed.
    if let Some(note) = line.note.filter(|_| line.enabled) {
        words.append(&card_note(note));
    }
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    content.append(&words);
    let tick = gtk::Image::from_icon_name("object-select-symbolic");
    tick.set_valign(gtk::Align::Start);
    tick.set_opacity(if line.ticked { 1.0 } else { 0.0 });
    content.append(&tick);
    let button = gtk::Button::builder()
        .child(&content)
        .accessible_role(gtk::AccessibleRole::MenuItemCheckbox)
        .sensitive(line.enabled)
        .build();
    let checked = if line.ticked {
        gtk::AccessibleTristate::True
    } else {
        gtk::AccessibleTristate::False
    };
    button.update_state(&[gtk::accessible::State::Checked(checked)]);
    button.update_property(&[
        gtk::accessible::Property::Label(label),
        gtk::accessible::Property::Description(line.note.unwrap_or_default()),
    ]);
    button
}

fn card_note(note: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(note));
    label.set_xalign(0.0);
    label.add_css_class("note");
    label
}

/// Saves the switch of the app `id` the other way from what `line` shows, into the first of `paths`.
fn card_picked(paths: &[std::path::PathBuf], id: &str, line: CardLine) -> Result<(), String> {
    graphics::save_in(paths, Switch::App(id, !line.ticked))
}

/// The pinned list with the app of this desktop file name taken off, or added at the end when it isn't there.
fn toggle_pin(pinned: &[String], id: &str) -> Vec<String> {
    if pinned.iter().any(|pin| desktop_file_id(pin) == id) {
        pinned
            .iter()
            .filter(|pin| desktop_file_id(pin) != id)
            .cloned()
            .collect()
    } else {
        pinned.iter().cloned().chain([id.to_owned()]).collect()
    }
}

/// Writes `pinned` into the user's `dock.toml` (`user`), keeping its comments and other keys. A user's file that isn't
/// there yet starts from the system's (`system`), since it replaces it. A user's file that can't be read or parsed is
/// left as it is.
fn save_pins(
    user: &std::path::Path,
    system: &std::path::Path,
    pinned: &[String],
) -> Result<(), String> {
    let text = match std::fs::read_to_string(user) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::read_to_string(system).unwrap_or_default()
        }
        Err(error) => return Err(format!("{}: {error}", user.display())),
    };
    let mut document: toml_edit::DocumentMut = text
        .parse()
        .map_err(|error| format!("{}: {error}", user.display()))?;
    let list: toml_edit::Array = pinned.iter().map(String::as_str).collect();
    document["pinned"] = toml_edit::value(list);
    if let Some(folder) = user.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("{}: {error}", folder.display()))?;
    }
    // Written beside it and moved over, so the watch never reads half a file.
    let next = user.with_extension("toml.new");
    std::fs::write(&next, document.to_string())
        .and_then(|()| std::fs::rename(&next, user))
        .map_err(|error| format!("{}: {error}", user.display()))
}

/// What a plain click on an icon does.
#[derive(Debug, PartialEq)]
enum Click {
    /// Start the app: it has no window, or a new one was asked for.
    Launch,
    Activate(u32),
    Minimize(u32),
}

/// A click on an app's icon: it starts the app if it has no window; it brings up the app's first window if none has
/// focus; with focus on one of several windows it goes on to the next; and with focus on its only window it puts
/// that window away. `new_window` (middle click) always starts another.
fn click(windows: &[Window], new_window: bool) -> Click {
    if new_window || windows.is_empty() {
        return Click::Launch;
    }
    match windows.iter().position(|window| window.activated) {
        None => Click::Activate(windows[0].id),
        Some(_) if windows.len() == 1 => Click::Minimize(windows[0].id),
        Some(focused) => Click::Activate(windows[(focused + 1) % windows.len()].id),
    }
}

/// The longest title shown in a tooltip or a menu.
const TITLE_WIDTH: usize = 48;
/// The most windows a tooltip lists before it counts the rest.
const TOOLTIP_WINDOWS: usize = 8;

/// A window's title for a label: cut to [`TITLE_WIDTH`] characters, with a note if it is put away.
fn window_label(window: &Window) -> String {
    let title = if window.title.is_empty() {
        window.app_id.as_str()
    } else {
        window.title.as_str()
    };
    let mut label: String = title.chars().take(TITLE_WIDTH).collect();
    if title.chars().count() > TITLE_WIDTH {
        label.push('…');
    }
    if window.minimized {
        label.push_str(" (minimised)");
    }
    label
}

/// The app's name, then a line for each window's title when it has any.
fn tooltip(name: &str, windows: &[Window]) -> String {
    let mut text = name.to_owned();
    for window in windows.iter().take(TOOLTIP_WINDOWS) {
        text.push('\n');
        text.push_str(if window.activated { "▸ " } else { "• " });
        text.push_str(&window_label(window));
    }
    if windows.len() > TOOLTIP_WINDOWS {
        text.push_str(&format!("\n+ {} more", windows.len() - TOOLTIP_WINDOWS));
    }
    text
}

/// Whether the desktop is in the Frost look now.
fn frost() -> bool {
    autark_common::theme::look().theme.design == autark_common::theme::Design::Frost
}

fn load_css() {
    autark_common::theme::install(include_str!("dock.css"));
    // Frost's rules, which only apply under the `frost` class (see `Dock::arrange`).
    autark_common::theme::install(include_str!("frost.css"));
}

/// The desktop file name for a pinned entry, which may leave off the `.desktop`.
fn desktop_file_id(pinned: &str) -> String {
    if pinned.ends_with(".desktop") {
        pinned.to_string()
    } else {
        format!("{pinned}.desktop")
    }
}

/// The installed app with this desktop file name.
fn find_installed(installed: &[gio::AppInfo], id: &str) -> Option<gio::AppInfo> {
    installed
        .iter()
        .find(|info| info.id().is_some_and(|known| known == id))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "AUTARK_TEST_DOCK_CHILD";

    /// Frame times at `hz` from 1 s, in microseconds.
    fn frames(hz: f64) -> impl Iterator<Item = i64> {
        (0..).map(move |n| 1_000_000 + (f64::from(n) * 1e6 / hz).round() as i64)
    }

    #[test]
    fn with_no_pointer_every_icon_is_its_size() {
        assert_eq!(magnified_sizes(5, 48, 600.0, None), vec![48.0; 5]);
    }

    #[test]
    fn the_icon_under_the_pointer_grows_by_half_and_its_neighbours_less() {
        // Five 48 px icons with 8 px gaps are 280 px wide, centred in 600: the middle icon is at 300.
        let sizes = magnified_sizes(5, 48, 600.0, Some(300.0));
        assert!((sizes[2] - 72.0).abs() < 1e-9, "{sizes:?}");
        assert!(sizes[1] > 48.0 && sizes[1] < sizes[2], "{sizes:?}");
        assert!((sizes[1] - sizes[3]).abs() < 1e-9, "symmetric: {sizes:?}");
        assert!(sizes[0] >= 48.0 && sizes[0] < sizes[1], "{sizes:?}");
        // Far away from the dock nothing grows.
        assert_eq!(magnified_sizes(5, 48, 600.0, Some(5.0)), vec![48.0; 5]);
    }

    #[test]
    fn the_icons_follow_the_pointer_over_frames_and_settle_back_after_it_leaves() {
        let mut magnifier = Magnifier::new(5, 48);
        assert!(!magnifier.running());
        assert!(!magnifier.step(1_000_000), "at rest nothing steps");
        magnifier.retarget(
            &magnified_sizes(5, 48, 600.0, Some(300.0)),
            SPRING_FOLLOW,
            true,
        );
        assert!(magnifier.running());
        assert_eq!(magnifier.sizes(), vec![48; 5], "it has not moved yet");
        let mut times = frames(144.0);
        let (mut moving, mut last) = (0, 48);
        let mut frames_taken = 0;
        for time in times.by_ref() {
            let more = magnifier.step(time);
            let middle = magnifier.sizes()[2];
            assert!(middle >= last && middle <= 72, "{middle} after {last}");
            if middle != last {
                moving += 1;
            }
            last = middle;
            frames_taken += 1;
            if !more {
                break;
            }
        }
        assert_eq!(magnifier.sizes()[2], 72);
        assert!(moving >= 8, "{moving} frames with a new size");
        assert!(frames_taken < 72, "settled in {frames_taken} frames");
        // The pointer leaves: back to its size with the settling spring, never below it.
        magnifier.retarget(&magnified_sizes(5, 48, 600.0, None), SPRING_SETTLE, true);
        let mut taken = 0;
        let mut now = 0;
        for time in times {
            let more = magnifier.step(time);
            for size in magnifier.sizes() {
                assert!(size >= 48, "{size}");
            }
            taken += 1;
            now = time;
            if !more {
                break;
            }
        }
        assert!(now > 0 && taken > 10, "it eased back over {taken} frames");
        assert_eq!(magnifier.sizes(), vec![48; 5]);
        assert!(!magnifier.running(), "nothing ticks once it is back");
    }

    #[test]
    fn a_target_changed_halfway_carries_on_from_where_the_icon_is() {
        let mut magnifier = Magnifier::new(5, 48);
        magnifier.retarget(
            &magnified_sizes(5, 48, 600.0, Some(300.0)),
            SPRING_FOLLOW,
            true,
        );
        let mut times = frames(144.0);
        for _ in 0..6 {
            magnifier.step(times.next().unwrap());
        }
        let before = magnifier.sizes();
        assert!(before[2] > 48 && before[2] < 72);
        magnifier.retarget(
            &magnified_sizes(5, 48, 600.0, Some(220.0)),
            SPRING_FOLLOW,
            true,
        );
        assert_eq!(magnifier.sizes(), before, "no jump when the target moves");
    }

    #[test]
    fn without_motion_the_icons_jump_to_their_sizes_and_nothing_runs() {
        let mut magnifier = Magnifier::new(5, 48);
        magnifier.retarget(
            &magnified_sizes(5, 48, 600.0, Some(300.0)),
            SPRING_FOLLOW,
            false,
        );
        assert!(!magnifier.running());
        assert_eq!(magnifier.sizes()[2], 72);
    }

    #[test]
    fn a_launching_icon_bounces_a_third_of_its_size_three_times_and_stops() {
        let mut launch = Launch::new();
        let size = 48.0;
        let mut lifts = Vec::new();
        for time in frames(144.0) {
            match launch.lift(time, size) {
                Some(lift) => lifts.push(((time - 1_000_000) as f64 / 1000.0, lift)),
                None => break,
            }
        }
        let (end, _) = *lifts.last().unwrap();
        assert!((1670.0..=1690.0).contains(&end), "over at {end} ms");
        let peak = lifts.iter().map(|&(_, lift)| lift).fold(0.0, f64::max);
        assert!((peak - 16.0).abs() < 0.2, "peak {peak}");
        assert!(lifts.iter().all(|&(_, lift)| lift >= 0.0));
        // Three peaks, one per 560 ms, at the middle of each.
        for bounce in 0..3 {
            let middle = f64::from(bounce) * 560.0 + 280.0;
            let near = lifts
                .iter()
                .min_by(|a, b| (a.0 - middle).abs().total_cmp(&(b.0 - middle).abs()))
                .unwrap();
            assert!(near.1 > 15.5, "bounce {bounce}: {near:?}");
        }
        // Down on the ground between them.
        let between = lifts
            .iter()
            .min_by(|a, b| (a.0 - 560.0).abs().total_cmp(&(b.0 - 560.0).abs()))
            .unwrap();
        assert!(between.1 < 0.5, "{between:?}");
        // Rising is the ease curve, falling is the same backwards.
        let rise = lifts.iter().find(|&&(time, _)| time >= 70.0).unwrap();
        let fall = lifts.iter().find(|&&(time, _)| time >= 490.0).unwrap();
        assert!(
            (rise.1 / 16.0 - motion::ease((rise.0 / 280.0).min(1.0))).abs() < 0.02,
            "{rise:?}"
        );
        assert!(
            (fall.1 / 16.0 - motion::ease(((560.0 - fall.0) / 280.0).min(1.0))).abs() < 0.02,
            "{fall:?}"
        );
    }

    #[test]
    fn a_bounce_in_the_air_comes_down_when_the_window_appears_and_none_follows() {
        let mut launch = Launch::new();
        let mut times = frames(144.0);
        let mut last = None;
        // A window appears 700 ms in: the second bounce is in its rising half.
        let mut over = None;
        for time in times.by_ref() {
            let elapsed = (time - 1_000_000) / 1000;
            if elapsed >= 700 {
                launch.finish(time);
                last = Some(time);
                break;
            }
            launch.lift(time, 48.0).expect("still bouncing");
        }
        for time in times {
            if launch.lift(time, 48.0).is_none() {
                over = Some((time - 1_000_000) as f64 / 1000.0);
                break;
            }
        }
        let over = over.expect("it ends");
        assert!(last.is_some());
        assert!((1110.0..=1130.0).contains(&over), "ends at {over} ms");
        // Before the first frame: no bounce at all.
        let mut early = Launch::new();
        early.finish(1_000_000);
        assert_eq!(early.lift(1_000_000, 48.0), None);
    }

    #[test]
    fn clicks_land_on_the_dock_and_on_a_pad_around_it_while_icons_move() {
        let window = (800, 100);
        let panel = (200, 40, 400, 60);
        assert_eq!(
            input_rect(Position::Bottom, panel, window, 0),
            (200, 40, 400, 60)
        );
        assert_eq!(
            input_rect(Position::Bottom, panel, window, 24),
            (176, 16, 448, 84)
        );
        // Never outside the window.
        assert_eq!(
            input_rect(Position::Bottom, (10, 5, 780, 95), window, 24),
            (0, 0, 800, 100)
        );
        // Along a side: from the screen edge to the panel's far side, and the pad along and across.
        let tall = (100, 800);
        assert_eq!(
            input_rect(Position::Left, (8, 200, 60, 400), tall, 0),
            (0, 200, 68, 400)
        );
        assert_eq!(
            input_rect(Position::Left, (8, 200, 60, 400), tall, 24),
            (0, 176, 92, 448)
        );
        assert_eq!(
            input_rect(Position::Right, (32, 200, 60, 400), tall, 0),
            (32, 200, 68, 400)
        );
        assert_eq!(
            input_rect(Position::Right, (32, 200, 60, 400), tall, 24),
            (8, 176, 92, 448)
        );
    }

    #[test]
    fn a_hidden_dock_takes_the_pointer_on_a_strip_along_its_edge() {
        assert_eq!(
            hidden_rect(Position::Bottom, (1920, 108)),
            Some((0, 106, 1920, 2))
        );
        assert_eq!(
            hidden_rect(Position::Left, (108, 1080)),
            Some((0, 0, 2, 1080))
        );
        assert_eq!(
            hidden_rect(Position::Right, (108, 1080)),
            Some((106, 0, 2, 1080))
        );
        // Before the compositor has given the surface a size there is no strip, rather than an empty region.
        assert_eq!(hidden_rect(Position::Bottom, (0, 0)), None);
        assert_eq!(hidden_rect(Position::Bottom, (1920, 0)), None);
    }

    #[test]
    fn the_hidden_dock_has_something_painted_or_the_compositor_never_maps_it() {
        // A window with nothing painted gets no buffer, so Wayfire never maps it and its strip never sees the
        // pointer. The strip along the edge is painted nearly clear (see `Dock::arrange`).
        let rule = include_str!("dock.css")
            .split('}')
            .find(|rule| rule.contains(".edge"))
            .expect("a rule for the edge strip");
        let alpha: f64 = rule
            .split("rgba(")
            .nth(1)
            .and_then(|rest| rest.split(')').next())
            .and_then(|colour| colour.split(',').nth(3))
            .and_then(|alpha| alpha.trim().parse().ok())
            .expect("a colour with an alpha");
        assert!(alpha > 0.0 && alpha <= 0.05, "{alpha}");
    }

    #[test]
    fn pinned_names_may_leave_off_the_extension() {
        assert_eq!(desktop_file_id("ubuntu-firefox"), "ubuntu-firefox.desktop");
        assert_eq!(
            desktop_file_id("ubuntu-firefox.desktop"),
            "ubuntu-firefox.desktop"
        );
    }

    fn window(id: u32, app_id: &str, title: &str) -> Window {
        Window {
            id,
            app_id: app_id.to_owned(),
            title: title.to_owned(),
            ..Window::default()
        }
    }

    fn pins(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn a_window_joins_the_pinned_app_named_by_its_app_id() {
        let windows = [
            window(1, "org.gnome.Nautilus", ""),
            window(2, "firefox", ""),
        ];
        let groups = group(
            &pins(&["firefox.desktop", "org.gnome.Nautilus.desktop"]),
            &windows,
            |_| None,
        );
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].windows, [window(2, "firefox", "")]);
        assert_eq!(groups[1].windows, [window(1, "org.gnome.Nautilus", "")]);
        assert!(groups.iter().all(|group| group.pinned));
    }

    #[test]
    fn the_case_of_the_app_id_does_not_matter_for_a_pinned_app() {
        let groups = group(
            &pins(&["firefox.desktop"]),
            &[window(1, "Firefox", "")],
            |_| None,
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].id, "firefox.desktop");
        assert_eq!(groups[0].windows.len(), 1);
    }

    #[test]
    fn an_app_id_that_is_not_a_file_name_goes_through_the_resolver() {
        let windows = [window(1, "Navigator", "")];
        let groups = group(&pins(&["firefox.desktop"]), &windows, |app_id| {
            (app_id == "Navigator").then(|| "firefox.desktop".to_owned())
        });
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].windows.len(), 1);
    }

    #[test]
    fn other_running_apps_follow_the_pinned_ones_and_share_an_icon_per_app() {
        let windows = [
            window(1, "gimp", "a"),
            window(2, "firefox", "b"),
            window(3, "gimp", "c"),
            window(4, "", "untitled"),
        ];
        let groups = group(&pins(&["firefox.desktop"]), &windows, |_| None);
        let ids: Vec<&str> = groups.iter().map(|group| group.id.as_str()).collect();
        assert_eq!(ids, ["firefox.desktop", "gimp"]);
        assert!(groups[0].pinned && !groups[1].pinned);
        assert_eq!(groups[1].windows.len(), 2);
    }

    #[test]
    fn a_pinned_app_with_no_window_still_has_its_icon() {
        let groups = group(&pins(&["firefox.desktop"]), &[], |_| None);
        assert_eq!(groups.len(), 1);
        assert!(groups[0].windows.is_empty());
    }

    /// The selectors of a stylesheet: what comes before each `{`, with comments left out.
    fn selectors(css: &str) -> Vec<String> {
        let mut plain = String::new();
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            plain.push_str(&rest[..start]);
            rest = rest[start..]
                .split_once("*/")
                .map_or("", |(_, after)| after);
        }
        plain.push_str(rest);
        plain
            .split('}')
            .filter_map(|rule| rule.split_once('{'))
            .map(|(selector, _)| selector.trim().to_owned())
            .collect()
    }

    #[test]
    fn frosts_rules_only_apply_under_its_class() {
        // Linen's dock is dock.css alone: nothing in frost.css may reach it, so every selector says `.frost`.
        let found = selectors(include_str!("frost.css"));
        assert!(found.len() >= 4, "{found:?}");
        for selector in found {
            assert!(
                selector.split(',').all(|one| one.contains(".frost")),
                "{selector} would apply to Linen's dock"
            );
        }
    }

    /// What the rule for `selector` says in frost.css.
    fn frost_rule(selector: &str) -> &'static str {
        include_str!("frost.css")
            .split_once(&format!("\n{selector} {{"))
            .and_then(|(_, rest)| rest.split_once('}'))
            .map_or("", |(body, _)| body)
    }

    #[test]
    fn frosts_running_dot_wears_a_ring_in_the_other_tone() {
        // The dot is @text, so its ring is the sheet's colour: light by day and dark by night.
        let ring = frost_rule("window.dock.frost.dots .running .dot");
        assert!(ring.contains("box-shadow: 0 0 0 1px @surface;"), "{ring}");
    }

    #[test]
    fn frosts_tooltip_is_a_small_glass_label() {
        let tooltip = frost_rule("tooltip.frost");
        assert!(tooltip.contains("background-color: @glass;"), "{tooltip}");
        assert!(tooltip.contains("border-radius: 12px;"), "{tooltip}");
        assert!(tooltip.contains("color: @text;"), "{tooltip}");
    }

    #[test]
    fn frosts_menu_is_the_shells_menu_glass() {
        let menu = frost_rule("window.dock.frost popover.windows > contents");
        assert!(menu.contains("background-color: @glass_menu;"), "{menu}");
        assert!(menu.contains("border: 1px solid @glass_line;"), "{menu}");
        assert!(menu.contains("border-radius: var(--radius-panel);"), "{menu}");
        assert!(menu.contains("box-shadow: var(--shadow-panel);"), "{menu}");
        let line = frost_rule("window.dock.frost popover.windows button");
        assert!(line.contains("border-radius: var(--radius-control);"), "{line}");
        // The menu hangs from its icon, so the shelf's tile rule reaches its tick too.
        let tick = frost_rule("window.dock.frost .panel popover.windows image");
        assert!(tick.contains("background-color: transparent;"), "{tick}");
    }

    /// What needs real widgets. Run it in a private headless desktop (tests/look/session.sh) with `LOOK=frost`, never on
    /// a desktop in use: `cargo test -p autark-dock --no-run`, then the test binary with `--ignored --exact
    /// tests::the_menu_and_the_tooltip_on_a_display`.
    #[test]
    #[ignore = "opens windows: only in a private headless desktop"]
    fn the_menu_and_the_tooltip_on_a_display() {
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
        assert!(runtime.starts_with("/tmp/lk."), "not a private desktop: {runtime}");
        gtk::init().expect("a display to draw on");
        load_css();
        a_title_changing_leaves_a_put_away_tooltip_away();
        a_put_away_tooltip_comes_back_once_the_pointer_has_left();
        a_menu_puts_every_icons_tooltip_away();
        for class in [&["dock"][..], &["dock", "frost"]] {
            the_lines_of_a_menu_start_together(class);
        }
    }

    /// Lets GTK lay out what was just put on screen.
    fn settle() {
        let context = glib::MainContext::default();
        for _ in 0..30 {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The words of the graphics card's line start where those of the menu's other lines do.
    fn the_lines_of_a_menu_start_together(classes: &[&str]) {
        let window = gtk::Window::builder()
            .css_classes(classes.to_vec())
            .build();
        let item = gtk::Box::new(gtk::Orientation::Vertical, 0);
        window.set_child(Some(&item));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let popover = gtk::Popover::builder().child(&list).build();
        popover.add_css_class("windows");
        popover.set_parent(&item);
        let plain = gtk::Button::with_label("Keep in Dock");
        let card = card_button("Use the graphics card", card_line(true, false, true, None));
        for button in [&plain, &card] {
            button.add_css_class("flat");
            list.append(button);
        }
        window.present();
        popover.popup();
        settle();
        let start = |widget: &gtk::Widget| {
            let bounds = widget.compute_bounds(&list).expect("laid out");
            bounds.x()
        };
        let plain = plain.child().expect("a label");
        let words = card
            .child()
            .and_then(|content| content.first_child()?.first_child())
            .expect("the card's label");
        assert_eq!(start(&plain), start(&words), "{classes:?}");
        popover.unparent();
        window.destroy();
    }

    fn a_title_changing_leaves_a_put_away_tooltip_away() {
        let item = gtk::Box::new(gtk::Orientation::Vertical, 0);
        show_app(&item, &app("x", false, vec![window(1, "x", "One")]));
        assert!(item.has_tooltip());
        item.set_has_tooltip(false);
        show_app(&item, &app("x", false, vec![window(1, "x", "Two")]));
        assert!(!item.has_tooltip(), "the new title brought the tooltip back");
        assert!(item.tooltip_text().is_some_and(|text| text.contains("Two")));
    }

    fn a_put_away_tooltip_comes_back_once_the_pointer_has_left() {
        let window = gtk::Window::new();
        let item = gtk::Box::new(gtk::Orientation::Vertical, 0);
        item.set_tooltip_text(Some("Editor"));
        window.set_child(Some(&item));
        let menu = gtk::Popover::builder()
            .child(&gtk::Button::with_label("New window"))
            .build();
        menu.set_parent(&item);
        window.present();
        settle();
        let open = |hovered| {
            menu.popup();
            hush_tooltips(&item, hovered);
            assert!(!item.has_tooltip(), "shown beside the open menu");
        };
        let close = || {
            menu.popdown();
            return_tooltips(&item);
        };

        // Closed with the pointer still on the icon: away until it leaves.
        open(true);
        close();
        assert!(!item.has_tooltip(), "back under a pointer that never left");
        pointer_left(&item);
        assert!(item.has_tooltip());
        // Left while the menu was open: back when it closes, not before.
        open(true);
        pointer_left(&item);
        assert!(!item.has_tooltip(), "back while the menu is open");
        close();
        assert!(item.has_tooltip());
        // Opened from the keyboard with the pointer elsewhere: there is nothing to leave.
        open(false);
        close();
        assert!(item.has_tooltip());
        menu.unparent();
        window.destroy();
    }

    fn a_menu_puts_every_icons_tooltip_away() {
        let window = gtk::Window::new();
        let panel = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        window.set_child(Some(&panel));
        let [icon, other] = ["Editor", "Files"].map(|name| {
            let item = gtk::Box::new(gtk::Orientation::Vertical, 0);
            item.set_tooltip_text(Some(name));
            panel.append(&item);
            item
        });
        let menu = gtk::Popover::builder()
            .child(&gtk::Button::with_label("New window"))
            .build();
        menu.set_parent(&icon);
        window.present();
        settle();

        menu.popup();
        hush_tooltips(&icon, true);
        assert!(!other.has_tooltip(), "another icon's tooltip beside the menu");
        // The pointer crosses the other icon and goes: its tooltip waits for the menu to close.
        pointer_left(&other);
        assert!(!other.has_tooltip(), "back while a menu of the dock is open");
        show_app(&other, &app("x", false, vec![self::window(1, "x", "Two")]));
        assert!(!other.has_tooltip(), "the new title brought it back");
        menu.popdown();
        return_tooltips(&icon);
        assert!(other.has_tooltip(), "not back with the menu closed");
        assert!(!icon.has_tooltip(), "back under a pointer that never left");
        pointer_left(&icon);
        assert!(icon.has_tooltip());
        // Popping up left the icon as far as GTK knows, so going on to another one makes no second leave.
        menu.popup();
        hush_tooltips(&icon, true);
        pointer_entered(&other);
        assert!(!icon.has_tooltip(), "back while the menu is open");
        menu.popdown();
        return_tooltips(&icon);
        assert!(icon.has_tooltip(), "the pointer has been on another icon");
        // Into the menu, likewise. The enter GTK makes at (-1, -1) as the menu pops up is not the pointer.
        for (at, left) in [(-1.0, false), (10.0, true)] {
            menu.popup();
            hush_tooltips(&icon, true);
            settle();
            menu_entered(&icon, &menu, at, at);
            menu.popdown();
            return_tooltips(&icon);
            assert_eq!(icon.has_tooltip(), left, "entered at {at}");
        }
        menu.unparent();
        window.destroy();
    }

    #[test]
    fn frosts_sheet_uses_tokens_and_lengths_that_exist() {
        use autark_common::theme::{Design, Palette, lengths};
        let css = include_str!("frost.css");
        let palette = Palette::frost(false, "blue", false, true);
        let tokens: Vec<&str> = palette.tokens().iter().map(|(name, _)| *name).collect();
        let variables = lengths(Design::Frost);
        for part in css.split('@').skip(1) {
            let name: String = part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            assert!(tokens.contains(&name.as_str()), "@{name} is not a token");
        }
        for part in css.split("var(--").skip(1) {
            let name: String = part.chars().take_while(|c| *c != ')').collect();
            assert!(
                variables.contains(&format!("--{name}:")),
                "--{name} is not a variable"
            );
        }
    }

    fn focused(mut window: Window) -> Window {
        window.activated = true;
        window
    }

    #[test]
    fn clicks_launch_focus_cycle_or_put_away() {
        assert_eq!(click(&[], false), Click::Launch);
        let (a, b) = (window(1, "x", ""), window(2, "x", ""));
        assert_eq!(click(&[a.clone(), b.clone()], true), Click::Launch);
        // No window has focus: the first comes up.
        assert_eq!(click(&[a.clone(), b.clone()], false), Click::Activate(1));
        // One of several has focus: the next.
        assert_eq!(
            click(&[focused(a.clone()), b.clone()], false),
            Click::Activate(2)
        );
        assert_eq!(click(&[a.clone(), focused(b)], false), Click::Activate(1));
        // The only window has focus: it goes away.
        assert_eq!(click(&[focused(a)], false), Click::Minimize(1));
    }

    fn app(id: &str, pinned: bool, windows: Vec<Window>) -> App {
        App {
            id: id.to_owned(),
            info: None,
            pinned,
            windows,
        }
    }

    #[test]
    fn a_title_changing_keeps_the_icons_and_only_a_new_app_makes_them_again() {
        // D1: every title change used to make every icon again, so a click pressed on one icon was let go on another
        // and lost. Now the icons stay unless the list of apps changes.
        let before = [
            app("firefox.desktop", true, vec![window(1, "firefox", "a")]),
            app("gimp", false, vec![window(2, "gimp", "b")]),
        ];
        let same = [
            app("firefox.desktop", true, vec![window(1, "firefox", "a")]),
            app("gimp", false, vec![window(2, "gimp", "b")]),
        ];
        assert_eq!(change(&before, &same), Change::Nothing);
        let retitled = [
            app("firefox.desktop", true, vec![window(1, "firefox", "a 2")]),
            app("gimp", false, vec![window(2, "gimp", "b")]),
        ];
        assert_eq!(change(&before, &retitled), Change::Refresh);
        let put_away = [
            app("firefox.desktop", true, vec![]),
            app("gimp", false, vec![window(2, "gimp", "b")]),
        ];
        assert_eq!(change(&before, &put_away), Change::Refresh);
        let gone = [app("firefox.desktop", true, vec![])];
        assert_eq!(change(&before, &gone), Change::Rebuild);
        let pinned = [
            app("firefox.desktop", true, vec![window(1, "firefox", "a")]),
            app("gimp", true, vec![window(2, "gimp", "b")]),
        ];
        assert_eq!(change(&before, &pinned), Change::Rebuild);
    }

    #[test]
    fn the_menu_has_the_windows_then_new_window_keep_in_dock_and_quit() {
        let windows = [window(1, "x", "One"), window(2, "x", "Two")];
        let picks: Vec<Pick> = menu_entries(&windows, true, false, None)
            .into_iter()
            .map(|(_, pick)| pick)
            .collect();
        assert_eq!(
            picks,
            [
                Pick::Window(1),
                Pick::Window(2),
                Pick::NewWindow,
                Pick::Pin,
                Pick::Quit
            ]
        );
        let labels: Vec<String> = menu_entries(&[], true, true, None)
            .into_iter()
            .map(|(label, _)| label)
            .collect();
        assert_eq!(labels, ["New window", "Remove from Dock"]);
        // An app with no desktop entry can't be started or pinned, only quit.
        let picks: Vec<Pick> = menu_entries(&[window(3, "x", "")], false, false, None)
            .into_iter()
            .map(|(_, pick)| pick)
            .collect();
        assert_eq!(picks, [Pick::Window(3), Pick::Quit]);
    }

    #[test]
    fn an_installed_apps_menu_has_the_graphics_line_above_quit() {
        let line = card_line(true, false, true, None);
        let entries = menu_entries(&[window(1, "x", "One")], true, false, Some(line));
        assert_eq!(entries[3].0, "Use the graphics card");
        let picks: Vec<Pick> = entries.into_iter().map(|(_, pick)| pick).collect();
        assert_eq!(
            picks,
            [
                Pick::Window(1),
                Pick::NewWindow,
                Pick::Pin,
                Pick::Card(line),
                Pick::Quit
            ]
        );
    }

    #[test]
    fn the_graphics_line_is_ticked_locked_or_waiting_for_the_next_start() {
        let line = |ticked, enabled, note| CardLine {
            ticked,
            enabled,
            note,
        };
        // (the app's own switch, locked, ready, what the open app was started with)
        assert_eq!(card_line(true, false, true, None), line(true, true, None));
        assert_eq!(card_line(false, false, true, None), line(false, true, None));
        assert_eq!(
            card_line(false, false, true, Some(false)),
            line(false, true, None)
        );
        let later = Some("From the next time it opens");
        assert_eq!(
            card_line(false, false, true, Some(true)),
            line(false, true, later)
        );
        assert_eq!(
            card_line(true, false, true, Some(false)),
            line(true, true, later)
        );
        // The main switch off keeps the choice, and there is nothing to wait for.
        assert_eq!(
            card_line(true, true, true, Some(false)),
            line(true, false, None)
        );
        assert_eq!(
            card_line(true, true, false, Some(false)),
            line(false, false, Some("The card isn't ready"))
        );
    }

    #[test]
    fn picking_the_graphics_line_saves_the_switch_the_other_way() {
        let folder =
            std::env::temp_dir().join(format!("autark-dock-card-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let paths = [folder.join("graphics.toml")];
        let saved = || std::fs::read_to_string(&paths[0]).unwrap_or_default();
        card_picked(&paths, "kiln.desktop", card_line(true, false, true, None)).unwrap();
        assert!(saved().contains("\"kiln.desktop\" = false"), "{}", saved());
        card_picked(&paths, "kiln.desktop", card_line(false, false, true, None)).unwrap();
        assert!(!saved().contains("kiln.desktop"), "{}", saved());
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn pinning_adds_at_the_end_and_unpinning_takes_off_any_spelling() {
        let pinned = pins(&["firefox", "galley.desktop"]);
        assert_eq!(
            toggle_pin(&pinned, "gimp.desktop"),
            pins(&["firefox", "galley.desktop", "gimp.desktop"])
        );
        assert_eq!(
            toggle_pin(&pinned, "firefox.desktop"),
            pins(&["galley.desktop"])
        );
    }

    #[test]
    fn pins_are_saved_with_the_files_comments_and_other_keys() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("dock-pins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let user = root.join("user/autark/dock.toml");
        let system = root.join("etc/dock.toml");
        std::fs::create_dir_all(system.parent().unwrap()).unwrap();
        std::fs::write(
            &system,
            "# from the system\nsize = 40\npinned = [\"firefox\"]\n",
        )
        .unwrap();
        // No user file yet: it starts from the system's.
        save_pins(&user, &system, &pins(&["firefox", "gimp.desktop"])).unwrap();
        let text = std::fs::read_to_string(&user).unwrap();
        assert!(text.contains("# from the system"), "{text}");
        let saved: config::Dock = autark_common::config::parse_file(&user).unwrap().unwrap();
        assert_eq!(saved.pinned, pins(&["firefox", "gimp.desktop"]));
        assert_eq!(saved.size, 40);
        // A user file that doesn't parse is left alone.
        std::fs::write(&user, "size = = 3\n").unwrap();
        assert!(save_pins(&user, &system, &pins(&[])).is_err());
        assert_eq!(std::fs::read_to_string(&user).unwrap(), "size = = 3\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tooltip_lists_the_titles() {
        let mut away = window(2, "x", "Notes");
        away.minimized = true;
        let text = tooltip("Editor", &[focused(window(1, "x", "main.rs")), away]);
        assert_eq!(text, "Editor\n▸ main.rs\n• Notes (minimised)");
        assert_eq!(tooltip("Editor", &[]), "Editor");
    }

    #[test]
    fn long_titles_are_cut_and_the_rest_counted() {
        let long = "x".repeat(TITLE_WIDTH + 10);
        assert_eq!(
            window_label(&window(1, "x", &long)),
            format!("{}…", "x".repeat(TITLE_WIDTH))
        );
        assert_eq!(window_label(&window(1, "gimp", "")), "gimp");
        let many: Vec<Window> = (0..TOOLTIP_WINDOWS as u32 + 3)
            .map(|i| window(i, "x", "w"))
            .collect();
        assert!(tooltip("X", &many).ends_with("\n+ 3 more"));
    }

    /// GIO reads `$XDG_DATA_HOME` once per process, so this runs `pinned_in_a_fresh_process` with a folder of its own.
    #[test]
    fn exported_apps_in_the_users_applications_folder_can_be_pinned() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("dock-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let apps = root.join("data/applications");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(root.join("system")).unwrap();
        // What distrobox-export and autark-box.sh write, with /bin/sh as the program (GIO leaves out an entry whose program
        // is not there).
        for (file, name) in [
            ("ubuntu-firefox.desktop", "Firefox (on ubuntu)"),
            ("untrusted-viber.desktop", "Viber"),
        ] {
            let text = format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=/bin/sh %u\nIcon=application-x-executable\n"
            );
            std::fs::write(apps.join(file), text).unwrap();
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::pinned_in_a_fresh_process",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_DATA_DIRS", root.join("system"))
            .env_remove("XDG_CURRENT_DESKTOP")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
    }

    #[test]
    fn pinned_in_a_fresh_process() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let installed = gio::AppInfo::all();
        for (pinned, name) in [
            ("ubuntu-firefox", "Firefox (on ubuntu)"),
            ("untrusted-viber.desktop", "Viber"),
        ] {
            let app = find_installed(&installed, &desktop_file_id(pinned))
                .unwrap_or_else(|| panic!("{pinned} is not found"));
            assert_eq!(app.display_name(), name);
        }
        assert!(find_installed(&installed, "not-installed.desktop").is_none());
    }
}
