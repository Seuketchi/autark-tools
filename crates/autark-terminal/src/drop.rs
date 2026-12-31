//! The drop-down window: `autark-terminal --drop-down` brings it down below the bar, and the same again puts it away,
//! which the compositor has on Super+`. It is a layer-shell surface on the Top layer, under the Island's cards, the
//! screen's width and 45% of its height. A click outside puts it away too. Put away, its shells run on; closing it (its
//! last shell exiting, or its panes closed) ends it, and the next time makes another.

use std::cell::RefCell;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;

use autark_common::outside;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::window::Window;

/// The surface's namespace, which the compositor's rules can match.
pub const NAMESPACE: &str = "autark-terminal-drop";

/// Flush with the screen's edges: none of a floating window's shadow or rounded corners, and a line where it ends over
/// whatever is below.
const CSS: &str = "window.terminal-drop { margin: 0; border-radius: 0; box-shadow: none; \
    border-bottom: 1px solid @border; }";

/// The drop-down's height on a screen this high.
fn height(screen: i32) -> i32 {
    screen * 45 / 100
}

/// The one drop-down of the running terminal.
#[derive(Default)]
pub struct DropDown(Rc<State>);

#[derive(Default)]
struct State {
    open: RefCell<Option<Open>>,
    /// What catches a click outside, while the drop-down is up and asks nothing.
    catcher: RefCell<Option<outside::Catcher>>,
}

/// The drop-down's window, and what was connected for it outside of it.
struct Open {
    window: Rc<Window>,
    /// The application's window-added.
    added: glib::SignalHandlerId,
    /// The list of all windows changing.
    listed: glib::SignalHandlerId,
}

impl DropDown {
    /// Brings the drop-down down, or puts it away. `folder` and `command` are for its first tab, when there is none
    /// to bring down.
    pub fn toggle(
        &self,
        app: &gtk::Application,
        folder: Option<&Path>,
        command: Option<&[String]>,
    ) {
        let Some(window) = self.window() else {
            return self.open(app, folder, command);
        };
        match question(&window) {
            // A question waits for its answer: the drop-down is not put away from under it.
            Some(question) => {
                window.present();
                forward(&question);
            }
            None if window.is_visible() => window.set_visible(false),
            None => window.present(),
        }
    }

    fn window(&self) -> Option<gtk::ApplicationWindow> {
        self.0.window()
    }

    fn open(&self, app: &gtk::Application, folder: Option<&Path>, command: Option<&[String]>) {
        let made = Window::new(app, folder, command);
        let window = made.window.clone();
        install_css();
        window.add_css_class("terminal-drop");
        window.init_layer_shell();
        window.set_namespace(Some(NAMESPACE));
        window.set_layer(Layer::Top);
        for edge in [Edge::Top, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        // Below the bar, which keeps its room; so does what catches a click outside, and the two start together.
        window.set_exclusive_zone(0);
        // The keys are its own while it is down, as for any popover: on demand, they would not come back after a question.
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        size(&window);
        seat_title_row(&window);

        let state = Rc::downgrade(&self.0);
        window.connect_map({
            let state = state.clone();
            move |_| later(&state)
        });
        window.connect_unmap({
            let state = state.clone();
            move |_| {
                if let Some(state) = state.upgrade() {
                    state.catcher.take();
                }
            }
        });
        window.connect_focus_widget_notify({
            let state = state.clone();
            move |_| later(&state)
        });
        window.connect_is_active_notify({
            let state = state.clone();
            move |_| later(&state)
        });
        // Which screen it came down on is known only once it is there.
        window.connect_realize({
            let state = state.clone();
            move |window| {
                let Some(surface) = window.surface() else {
                    return;
                };
                let (state, window) = (state.clone(), window.downgrade());
                surface.connect_enter_monitor(move |_, _| {
                    if let Some(window) = window.upgrade() {
                        size(&window);
                        if let Some(state) = state.upgrade() {
                            state.catcher.take();
                            state.settle();
                        }
                    }
                });
            }
        });
        // Closed, not put away: a window that is destroyed is unrealized.
        window.connect_unrealize({
            let (state, app) = (state.clone(), app.downgrade());
            move |_| {
                let Some(state) = state.upgrade() else {
                    return;
                };
                state.catcher.take();
                if let Some(open) = state.open.take() {
                    if let Some(app) = app.upgrade() {
                        app.disconnect(open.added);
                    }
                    gtk::Window::toplevels().disconnect(open.listed);
                }
            }
        });
        // Another window of the terminal (Ctrl+Shift+N, or a second launch) is not to come up under this one.
        let added = app.connect_window_added({
            let drop_down = window.downgrade();
            move |_, other| {
                if other.is::<gtk::ApplicationWindow>()
                    && let Some(drop_down) = drop_down.upgrade()
                {
                    drop_down.set_visible(false);
                }
            }
        });
        // A question before closing is a window of its own.
        let listed = gtk::Window::toplevels().connect_items_changed({
            let state = state.clone();
            move |_, _, _, _| later(&state)
        });
        *self.0.open.borrow_mut() = Some(Open {
            window: made,
            added,
            listed,
        });
        window.present();
    }

    #[cfg(test)]
    fn catches(&self) -> bool {
        self.0.catcher.borrow().is_some()
    }
}

impl State {
    fn window(&self) -> Option<gtk::ApplicationWindow> {
        self.open
            .borrow()
            .as_ref()
            .map(|open| open.window.window.clone())
    }

    /// Puts the surface, and what catches a click outside it, as they belong now. A question of the drop-down's is an
    /// ordinary window, so while one is up the drop-down goes to the Bottom layer and takes no clicks. Clicks are
    /// caught only while it has the keys. A menu may hang below the drop-down, where the catcher is over it: there is
    /// none while one is up (the menu's own grab closes it on a click elsewhere).
    fn settle(self: &Rc<Self>) {
        let Some(window) = self.window() else {
            return;
        };
        let asking = question(&window).is_some();
        // The keys go with the layer: held on to from underneath, what is typed into the question, or into any other
        // window, would run in the drop-down's shell.
        let (layer, keys) = if asking {
            (Layer::Bottom, KeyboardMode::OnDemand)
        } else {
            (Layer::Top, KeyboardMode::Exclusive)
        };
        if window.layer() != layer {
            window.set_layer(layer);
            window.set_keyboard_mode(keys);
        }
        // Without the keys it is under a full-screen window, or an Island card is over it: the clicks are not for it.
        if asking || !window.is_mapped() || !window.is_active() || menu_up(&window) {
            self.catcher.take();
            return;
        }
        if self.catcher.borrow().is_some() {
            return;
        }
        let state = Rc::downgrade(self);
        let monitor = monitor(&window);
        let (width, screen) = monitor.as_ref().map(extent).unwrap_or_default();
        let catcher = outside::Catcher::new(
            move || {
                let state = state.clone();
                // Not from inside the click: the surface it came to goes with the drop-down.
                outside::later(move || {
                    if let Some(window) = state.upgrade().and_then(|state| state.window()) {
                        window.set_visible(false);
                    }
                });
            },
            width,
            vec![(0, 0, width, height(screen))],
            monitor.as_ref(),
        );
        catcher.below_bars();
        *self.catcher.borrow_mut() = Some(catcher);
    }
}

/// [`State::settle`], once what is going on has happened: a window is listed before it says whose it is.
fn later(state: &Weak<State>) {
    let state = state.clone();
    // Not an idle: that waits out everything with a higher priority, the frames of an opening menu too.
    glib::timeout_add_local_once(Duration::ZERO, move || {
        if let Some(state) = state.upgrade() {
            state.settle();
        }
    });
}

/// The question `window` has up: a window of its own.
fn question(window: &gtk::ApplicationWindow) -> Option<gtk::Window> {
    let windows: gio::ListModel = gtk::Window::toplevels();
    (0..windows.n_items())
        .filter_map(|at| windows.item(at).and_downcast::<gtk::Window>())
        .find(|other| {
            other.is_visible() && other.transient_for().as_ref() == Some(window.upcast_ref())
        })
}

/// Brings a question out on top with the keys. Hidden first: presenting a window that is up is only a wish, which
/// nothing but a new window is sure to get.
fn forward(question: &gtk::Window) {
    question.set_visible(false);
    question.present();
}

/// Whether a popover of `window`'s is up: an open one has the keys.
fn menu_up(window: &gtk::ApplicationWindow) -> bool {
    gtk::prelude::GtkWindowExt::focus(window).is_some_and(|focus| {
        focus.is::<gtk::Popover>() || focus.ancestor(gtk::Popover::static_type()).is_some()
    })
}

/// The screen the drop-down is on; before it is on one, the first.
fn monitor(window: &gtk::ApplicationWindow) -> Option<gdk::Monitor> {
    let display = WidgetExt::display(window);
    window
        .surface()
        .and_then(|surface| display.monitor_at_surface(&surface))
        .or_else(|| display.monitors().item(0).and_downcast())
}

fn extent(monitor: &gdk::Monitor) -> (i32, i32) {
    let area = monitor.geometry();
    (area.width(), area.height())
}

fn size(window: &gtk::ApplicationWindow) {
    if let Some((width, screen)) = monitor(window).as_ref().map(extent) {
        window.set_default_size(width, height(screen));
    }
}

/// Moves the title bar, which the tabs are in, to the top of the window's content: GTK takes a layer surface to be
/// full screen, and shows it no title bar. Its buttons go: a layer surface can't be minimised or maximised, and a
/// click on close would end the shells that putting it away keeps.
fn seat_title_row(window: &gtk::ApplicationWindow) {
    let row = window.titlebar();
    let column = window.child().and_downcast::<gtk::Box>();
    let (Some(row), Some(column)) = (row, column) else {
        return;
    };
    window.set_titlebar(None::<&gtk::Widget>);
    // The class GTK gives a title bar, which the sheets' rules hang on.
    row.add_css_class("titlebar");
    column.prepend(&row);
    hide_controls(&row);
}

fn hide_controls(widget: &gtk::Widget) {
    if let Some(controls) = widget.downcast_ref::<gtk::WindowControls>() {
        controls.set_visible(false);
        // They show themselves again whenever their buttons are set anew.
        controls.connect_visible_notify(|controls| {
            if controls.is_visible() {
                controls.set_visible(false);
            }
        });
        return;
    }
    for child in std::iter::successors(widget.first_child(), WidgetExt::next_sibling) {
        hide_controls(&child);
    }
}

fn install_css() {
    thread_local! {
        static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if DONE.replace(true) {
        return;
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            // Over the app sheet's own window rules.
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 20,
        );
    }
}

#[cfg(test)]
mod tests {
    use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
    use vte::Terminal;

    use super::*;
    use crate::tab;
    use crate::window::tests::{app, settled, until};

    fn terminal_in(widget: &gtk::Widget) -> Option<Terminal> {
        widget.downcast_ref::<Terminal>().cloned().or_else(|| {
            std::iter::successors(widget.first_child(), WidgetExt::next_sibling)
                .find_map(|child| terminal_in(&child))
        })
    }

    fn controls_in(widget: &gtk::Widget) -> Option<gtk::WindowControls> {
        widget.downcast_ref().cloned().or_else(|| {
            std::iter::successors(widget.first_child(), WidgetExt::next_sibling)
                .find_map(|child| controls_in(&child))
        })
    }

    fn shell(window: &gtk::ApplicationWindow) -> Option<i32> {
        tab::groups(&terminal_in(window.upcast_ref())?).map(|(session, _)| session)
    }

    /// Brings the drop-down down for the first time, with its shell started.
    fn down(app: &gtk::Application) -> (DropDown, gtk::ApplicationWindow) {
        let drop_down = DropDown::default();
        drop_down.toggle(app, None, None);
        let window = drop_down.window().expect("a drop-down window");
        until("the drop-down's shell", || {
            window.is_mapped() && shell(&window).is_some()
        });
        (drop_down, window)
    }

    #[test]
    fn the_height_is_45_percent_of_the_screens() {
        assert_eq!(height(800), 360);
        assert_eq!(height(1440), 648);
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display with layer-shell (tests/look/session.sh)"]
    fn the_drop_down_is_a_top_layer_across_the_screen() {
        let app = app();
        let (_drop_down, window) = down(&app);
        assert!(window.is_layer_window());
        assert_eq!(window.namespace().as_deref(), Some("autark-terminal-drop"));
        assert_eq!(window.layer(), Layer::Top, "under the Island's cards");
        assert_eq!(window.keyboard_mode(), KeyboardMode::Exclusive);
        assert!(window.is_anchor(Edge::Top) && window.is_anchor(Edge::Left));
        assert!(window.is_anchor(Edge::Right) && !window.is_anchor(Edge::Bottom));
        assert_eq!(window.exclusive_zone(), 0, "below the bar, not over it");
        let screen = WidgetExt::display(&window)
            .monitors()
            .item(0)
            .and_downcast::<gdk::Monitor>()
            .expect("a screen")
            .geometry();
        let want = (screen.width(), height(screen.height()));
        settled();
        let surface = window.surface().expect("a surface");
        assert_eq!((surface.width(), surface.height()), want);
        let row = window.child().and_then(|child| child.first_child());
        let row = row.expect("the tabs' row");
        assert!(row.has_css_class("terminal-titlebar"));
        assert!(row.is_mapped() && row.height() > 0, "the tabs' row is up");
        assert!(controls_in(&row).is_some_and(|controls| !controls.is_visible()));
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display with layer-shell (tests/look/session.sh)"]
    fn the_same_again_puts_it_away_and_its_shell_is_there_when_it_comes_back() {
        let app = app();
        let (drop_down, window) = down(&app);
        let first = shell(&window);
        for round in 0..3 {
            drop_down.toggle(&app, None, None);
            until("away", || !window.is_mapped());
            assert!(!drop_down.catches(), "round {round}: still taking clicks");
            settled();
            drop_down.toggle(&app, None, None);
            until("down", || window.is_mapped());
            until("catching clicks", || drop_down.catches());
            assert_eq!(drop_down.window().as_ref(), Some(&window));
            assert_eq!(shell(&window), first, "round {round}");
        }
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display with layer-shell (tests/look/session.sh)"]
    fn a_drop_down_that_was_closed_is_made_anew() {
        let app = app();
        let (drop_down, window) = down(&app);
        window.close();
        until("closed", || drop_down.window().is_none());
        assert!(!drop_down.catches());
        drop_down.toggle(&app, None, None);
        let next = drop_down.window().expect("another");
        assert_ne!(next, window);
        next.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display with layer-shell (tests/look/session.sh)"]
    fn a_question_the_drop_down_asks_is_not_left_under_it() {
        let app = app();
        let (drop_down, window) = down(&app);
        until("catching clicks", || drop_down.catches());
        // As the question before closing is: a window of its own, for this one.
        let question = gtk::Window::builder()
            .transient_for(&window)
            .modal(true)
            .build();
        question.present();
        until("out of its way", || {
            window.layer() == Layer::Bottom && !drop_down.catches()
        });
        // Nor does it hold on to the keys, or what is typed elsewhere would run in its shell.
        assert_eq!(window.keyboard_mode(), KeyboardMode::OnDemand);
        // The same again brings the question forward; it doesn't put the drop-down away from under it.
        drop_down.toggle(&app, None, None);
        settled();
        assert!(window.is_visible() && question.is_visible());
        question.destroy();
        until("back on top", || {
            window.layer() == Layer::Top && drop_down.catches()
        });
        assert_eq!(window.keyboard_mode(), KeyboardMode::Exclusive);
        window.destroy();
    }

    /// A menu may hang below the drop-down, where what catches a click outside would take the pointer from it.
    #[gtk::test]
    #[ignore = "needs a Wayland display with layer-shell (tests/look/session.sh)"]
    fn nothing_catches_clicks_while_a_menu_of_the_drop_downs_is_up() {
        let app = app();
        let (drop_down, window) = down(&app);
        until("catching clicks", || drop_down.catches());
        let terminal = terminal_in(window.upcast_ref()).expect("a terminal");
        let menu = std::iter::successors(terminal.first_child(), WidgetExt::next_sibling)
            .find_map(|child| child.downcast::<gtk::PopoverMenu>().ok())
            .expect("the right-click menu");
        menu.popup();
        until("out of the menu's way", || !drop_down.catches());
        menu.popdown();
        until("catching clicks again", || drop_down.catches());
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display with layer-shell (tests/look/session.sh)"]
    fn another_window_of_the_terminal_puts_the_drop_down_away() {
        let app = app();
        let (drop_down, window) = down(&app);
        until("catching clicks", || drop_down.catches());
        let other = gtk::ApplicationWindow::new(&app);
        other.present();
        until("away", || !window.is_visible());
        assert!(
            !drop_down.catches(),
            "nothing is left to take clicks unseen"
        );
        other.destroy();
        window.destroy();
    }
}
