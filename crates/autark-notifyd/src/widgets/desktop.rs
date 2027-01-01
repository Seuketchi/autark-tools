//! The desktop layer: each widget where the layout puts it, under every window, on the first screen. It covers the
//! whole screen, so that the glass lies on the wallpaper pixel for pixel; where the bar and the dock leave room on it
//! Wayfire says, and two strips a pixel across that keep clear of them say when that has changed.

use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use autark_common::desk::{self, Rect};
use autark_common::{theme, watch};
use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use super::glass::Wanted;
use super::grid::{self, Place};
use super::settings::Settings;
use super::{Sources, frame, manor, menu};

/// The bar's height, for as long as nothing has said what it takes.
const BAR: i32 = 32;

struct Desktop {
    window: gtk::ApplicationWindow,
    grid: gtk::Fixed,
    /// One as high as the room and one as wide, anchored so that the bar and the dock push them in.
    strips: [gtk::ApplicationWindow; 2],
    sources: Weak<Sources>,
    /// The first screen's size.
    screen: Cell<(i32, i32)>,
    /// The room's size, as the strips have it.
    measured: Cell<(i32, i32)>,
    /// Where the room is, as Wayfire says.
    told: Cell<Option<Rect>>,
    /// A redraw is on its way.
    pending: Cell<bool>,
    /// Follows `dock.toml`.
    dock: Cell<Option<watch::Watch>>,
    menu: menu::Held,
}

pub fn window(app: &gtk::Application, sources: &Rc<Sources>) -> gtk::ApplicationWindow {
    let window = surface(
        app,
        "autark-desktop-widgets",
        &[Edge::Top, Edge::Right, Edge::Bottom, Edge::Left],
    );
    // The whole screen, under the bar and the dock too.
    window.set_exclusive_zone(-1);
    window.add_css_class("desktop-widgets");
    crate::frost::mark(&window, false);
    let grid = gtk::Fixed::new();
    window.set_child(Some(&grid));
    sources
        .behind
        .watch(&window, |window, &behind| set_behind(window, behind));

    let strips = [
        [Edge::Top, Edge::Bottom, Edge::Left],
        [Edge::Left, Edge::Right, Edge::Top],
    ]
    .map(|edges| {
        let strip = surface(app, "autark-desktop-room", &edges);
        strip.set_default_size(1, 1);
        strip.set_child(Some(&dot()));
        strip
    });
    let desktop = Rc::new(Desktop {
        window: window.clone(),
        grid,
        strips,
        sources: Rc::downgrade(sources),
        screen: Cell::default(),
        measured: Cell::default(),
        told: Cell::default(),
        pending: Cell::default(),
        dock: Cell::default(),
        menu: menu::Held::default(),
    });
    desktop.measure();
    desktop.follow_screens();
    desktop.follow_dock();
    let me = desktop.clone();
    theme::on_change(move |_| me.later());
    let me = desktop.clone();
    sources.editing.watch(&window, move |_, _| me.later());
    let me = desktop.clone();
    sources.locked.watch(&window, move |_, &locked| {
        if locked {
            me.menu.close();
        }
    });
    let me = desktop.clone();
    sources.settings.watch(&window, move |_, _| {
        me.ask();
        me.later();
    });
    // Nothing of the Manor has a place without an account.
    let account = Cell::new(false);
    sources.manor.watch(&window, move |_, snapshot| {
        let now = manor::has_account(snapshot.as_ref());
        if account.replace(now) != now {
            desktop.later();
        }
    });
    window
}

/// The look with a window in front: every widget steps back to one ink on clear glass, and comes forward again.
pub fn set_behind(window: &gtk::ApplicationWindow, behind: bool) {
    if behind {
        window.add_css_class("behind");
    } else {
        window.remove_css_class("behind");
    }
}

/// One pixel, all but clear, for a strip to hold. With nothing drawn GTK gives the compositor no picture: the strip
/// never comes up, and commits at every frame for ever.
fn dot() -> gtk::DrawingArea {
    let dot = gtk::DrawingArea::builder()
        .content_width(1)
        .content_height(1)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .build();
    dot.set_draw_func(|_, cr, _, _| {
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.004);
        let _ = cr.paint();
    });
    dot
}

/// A clear surface under the windows that never takes the keyboard.
fn surface(app: &gtk::Application, namespace: &str, edges: &[Edge]) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::new(app);
    window.init_layer_shell();
    window.set_layer(Layer::Bottom);
    window.set_namespace(Some(namespace));
    for &edge in edges {
        window.set_anchor(edge, true);
    }
    window.set_keyboard_mode(KeyboardMode::None);
    window.add_css_class("notifications");
    window
}

impl Desktop {
    /// Takes the room's size from the strips, which the compositor changes with the bar and the dock. They take no
    /// pointer.
    fn measure(self: &Rc<Self>) {
        for (which, strip) in self.strips.iter().enumerate() {
            let me = self.clone();
            strip.connect_realize(move |strip| {
                let Some(surface) = strip.surface() else {
                    return;
                };
                let me = me.clone();
                surface.connect_layout(move |surface, width, height| {
                    surface.set_input_region(Some(&cairo::Region::create()));
                    let mut measured = me.measured.get();
                    match which {
                        0 => measured.1 = height,
                        _ => measured.0 = width,
                    }
                    if me.measured.replace(measured) != measured {
                        me.ask();
                        me.later();
                    }
                });
            });
        }
    }

    /// Goes to the first screen, now and as screens come, go, move and change size.
    fn follow_screens(self: &Rc<Self>) {
        let Some(display) = gdk::Display::default() else {
            return;
        };
        let watch = |me: &Rc<Self>, monitor: gdk::Monitor| {
            let me = me.clone();
            monitor.connect_geometry_notify(move |_| me.arrange());
        };
        let monitors = display.monitors();
        for monitor in monitors.iter::<gdk::Monitor>().flatten() {
            watch(self, monitor);
        }
        let me = self.clone();
        monitors.connect_items_changed(move |monitors, position, _, added| {
            for at in position..position + added {
                if let Some(monitor) = monitors.item(at).and_downcast() {
                    watch(&me, monitor);
                }
            }
            me.arrange();
        });
        self.arrange();
    }

    /// Asks again after the dock's settings change. A dock moved from one side to the other takes as much of the
    /// screen as before: no strip changes size, and Wayfire says nothing.
    fn follow_dock(self: &Rc<Self>) {
        let me = self.clone();
        self.dock.set(Some(watch::config("dock", move || {
            // Once the dock has had time to go, and again in case it was slow.
            for milliseconds in [300, 2000] {
                let me = me.clone();
                let wait = Duration::from_millis(milliseconds);
                glib::timeout_add_local_once(wait, move || me.ask());
            }
        })));
    }

    /// Puts every surface on the first screen.
    fn arrange(self: &Rc<Self>) {
        let Some(monitor) = first_monitor() else {
            return;
        };
        for window in [&self.window].into_iter().chain(&self.strips) {
            if window.monitor().as_ref() != Some(&monitor) {
                window.set_monitor(Some(&monitor));
            }
        }
        let screen = monitor.geometry();
        self.screen.set((screen.width(), screen.height()));
        self.ask();
        self.later();
    }

    /// Asks Wayfire where the room is.
    fn ask(self: &Rc<Self>) {
        let me = self.clone();
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(desk::first_output).await {
                Ok(Ok(output)) => {
                    if me.told.replace(Some(output.workarea)) != Some(output.workarea) {
                        me.later();
                    }
                }
                Ok(Err(err)) => eprintln!("notifyd: the bar's and the dock's room: {err}"),
                Err(_) => eprintln!("notifyd: asking Wayfire stopped"),
            }
        });
    }

    /// Redraws once the value being watched has reached everyone: the cards watch some of the same ones.
    fn later(self: &Rc<Self>) {
        if self.pending.replace(true) {
            return;
        }
        let me = self.clone();
        glib::idle_add_local_once(move || {
            me.pending.set(false);
            me.draw();
        });
    }

    fn draw(self: &Rc<Self>) {
        let Some(sources) = self.sources.upgrade() else {
            return;
        };
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        let account = sources
            .manor
            .with(|snapshot| manor::has_account(snapshot.as_ref()));
        let settings = sources.settings.get();
        // With the widgets off there is no surface at all.
        for strip in &self.strips {
            strip.set_visible(settings.desktop);
        }
        if settings.desktop {
            let look = theme::look();
            let wanted = Wanted {
                wallpaper: look.theme.wallpaper.clone(),
                dark: look.dark,
                screen: self.screen.get(),
            };
            let me = self.clone();
            sources.glass.want(wanted, move || {
                me.later();
                // Edit mode draws the same glass, and hears of it this way.
                if let Some(sources) = me.sources.upgrade() {
                    sources.stage.set(sources.stage.get());
                }
            });
        }
        let room = room(self.told.get(), self.screen.get(), self.measured.get());
        let stage = Stage {
            room,
            screen: self.screen.get(),
        };
        if sources.stage.get() != stage {
            sources.stage.set(stage);
        }
        // Only the cards take the pointer: the rest of the desktop is the wallpaper's.
        let taken = cairo::Region::create();
        let mut drawn = Vec::new();
        let cards = cards(&settings, account, room);
        self.menu.keep(cards.iter().map(|(place, _)| place));
        for (place, at) in cards {
            let Some(card) = sources.card(&place) else {
                continue;
            };
            drawn.push(at);
            let (x, y) = (f64::from(at.x), f64::from(at.y));
            self.grid.put(&sources.glass.pane(at), x, y);
            let slot = frame::slot(&card, at.width, at.height);
            menu::attach(&slot, &self.window, &sources, &place, &self.menu);
            self.grid.put(&slot, x, y);
            let rectangle = cairo::RectangleInt::new(at.x, at.y, at.width, at.height);
            if let Err(err) = taken.union_rectangle(&rectangle) {
                eprintln!("notifyd: the widgets' clickable room: {err}");
            }
        }
        // Edit mode shows the cards itself, over everything.
        self.window
            .set_visible(!sources.editing.get() && self.grid.first_child().is_some());
        if let Some(surface) = self.window.surface() {
            surface.set_input_region(Some(&taken));
        }
        sources.cards_drawn(drawn);
    }
}

/// The room for the grid, in the screen's pixels: what Wayfire says, unless that was of a larger screen; else what the
/// strips measure, under a bar.
fn room(told: Option<Rect>, screen: (i32, i32), measured: (i32, i32)) -> Rect {
    let (width, height) = screen;
    if let Some(told) = told
        && told.x + told.width <= width
        && told.y + told.height <= height
    {
        return told;
    }
    let (width, height, top) = match measured {
        (0, _) | (_, 0) => (width, height - BAR, BAR),
        (wide, high) => (
            wide.min(width),
            high.min(height),
            (height - high).clamp(0, BAR),
        ),
    };
    Rect {
        x: 0,
        y: top,
        width,
        height,
    }
}

/// The screen the widgets are on, and the room the grid has on it; nothing until they are first drawn.
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) struct Stage {
    pub room: Rect,
    pub screen: (i32, i32),
}

/// The screen the widgets are on.
pub(super) fn first_monitor() -> Option<gdk::Monitor> {
    let monitors: Vec<gdk::Monitor> = gdk::Display::default()?
        .monitors()
        .iter()
        .flatten()
        .collect();
    let places = monitors.iter().map(|monitor| {
        let screen = monitor.geometry();
        (screen.x(), screen.y())
    });
    desk::first(places).map(|at| monitors[at].clone())
}

/// Each widget that is drawn in `room`, and where on the screen.
pub(super) fn cards(settings: &Settings, account: bool, room: Rect) -> Vec<(Place, Rect)> {
    if !settings.desktop {
        return Vec::new();
    }
    let shown: Vec<Place> = settings
        .layout
        .iter()
        .filter(|place| settings.shows(&place.kind))
        .filter(|place| account || !place.kind.starts_with("manor-"))
        .cloned()
        .collect();
    let (columns, rows) = grid::places(room.width, room.height);
    grid::fit(&shown, columns, rows)
        .into_iter()
        .map(|place| {
            let (x, y) = grid::origin(place.column, place.row);
            let (width, height) = place.size.pixels();
            let at = Rect {
                x: room.x + x,
                y: room.y + y,
                width,
                height,
            };
            (place, at)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (i32, i32) = (1920, 1080);
    /// Under a bar of 32 and over a dock of 80.
    const LEFT_BY_PANELS: Rect = Rect {
        x: 0,
        y: 32,
        width: 1920,
        height: 968,
    };

    fn on() -> Settings {
        Settings {
            desktop: true,
            ..Settings::default()
        }
    }

    fn at(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn the_cards_lie_inside_what_the_panels_leave() {
        let drawn = cards(&on(), true, LEFT_BY_PANELS);
        assert_eq!(drawn.len(), 10);
        assert_eq!(drawn[0].1, at(48, 56, 352, 352));
        assert_eq!(drawn[9].1, at(1704, 608, 168, 168));
        // A dock at the left moves the grid over with it.
        let drawn = cards(&on(), true, at(96, 32, 1824, 1048));
        assert_eq!((drawn[0].1.x, drawn[0].1.y), (144, 56));
    }

    #[test]
    fn nothing_is_drawn_with_the_widgets_off() {
        let off = Settings::default();
        assert!(cards(&off, true, LEFT_BY_PANELS).is_empty());
        assert_eq!(cards(&on(), true, LEFT_BY_PANELS).len(), 10);
    }

    #[test]
    fn a_hidden_widget_and_the_manor_without_an_account_are_left_out() {
        let mut settings = on();
        settings.hidden = vec!["clock".to_owned()];
        let kinds: Vec<String> = cards(&settings, false, LEFT_BY_PANELS)
            .into_iter()
            .map(|(place, _)| place.kind)
            .collect();
        assert_eq!(kinds, ["weather", "battery", "resources", "note"]);
    }

    #[test]
    fn what_has_no_room_comes_back_when_the_room_grows() {
        assert!(cards(&on(), true, at(0, 32, 200, 200)).is_empty());
        assert_eq!(cards(&on(), true, LEFT_BY_PANELS).len(), 10);
    }

    /// The dock as it comes leaves 966 of 1080, two short of five rows and their margins.
    #[test]
    fn the_fifth_row_stays_over_the_dock_and_comes_back_with_its_room() {
        let mut settings = on();
        settings.layout = vec![Place {
            kind: "battery".to_owned(),
            size: grid::Size::Small,
            column: 3,
            row: 4,
        }];
        let over_the_dock = at(0, 32, 1920, 966);
        let saved = at(600, 792, 168, 168);
        assert_eq!(cards(&settings, true, over_the_dock)[0].1, saved);
        // A larger dock takes the row, and gives it back.
        assert_eq!(cards(&settings, true, at(0, 32, 1920, 938))[0].1.y, 56);
        assert_eq!(cards(&settings, true, over_the_dock)[0].1, saved);
    }

    #[test]
    fn until_wayfire_says_the_room_is_what_the_strips_measure_under_the_bar() {
        assert_eq!(room(Some(LEFT_BY_PANELS), SCREEN, (0, 0)), LEFT_BY_PANELS);
        assert_eq!(room(None, SCREEN, (1920, 968)), LEFT_BY_PANELS);
        // Nothing measured yet: the screen under a bar.
        assert_eq!(room(None, SCREEN, (0, 0)), at(0, 32, 1920, 1048));
        // No bar: the room is the screen.
        assert_eq!(room(None, SCREEN, SCREEN), at(0, 0, 1920, 1080));
        // What was said of a larger screen is not believed of a smaller one.
        assert_eq!(
            room(Some(LEFT_BY_PANELS), (1280, 720), (1280, 608)),
            at(0, 32, 1280, 608)
        );
    }
}
