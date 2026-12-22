//! A click outside an open panel closes it, like a popover. While the panel is open, a transparent layer-shell surface
//! (`autark-outside`) covers the whole output except where the panel's own window takes the pointer; a click on it is
//! the click outside. Make it when the panel opens and drop it when it has closed: there is no surface, no timer and
//! no controller in between.
//!
//! The closing click is taken by this surface and does not reach the window underneath (nor the bar): the panel
//! closes and the next click works as usual. Scrolling over the surface is taken too, while it is there.
//!
//! The panel's window keeps its own input region, and this surface leaves exactly those rectangles out of its own
//! (see [`catching`]). Every change of the region is a commit of a full-screen surface, so a panel that moves sends
//! its rectangles with [`Catcher::set_hole_now`] at the start and the end of a move, or gathers them with
//! [`Catcher::set_hole`] and sends them once with [`Catcher::flush`]: at most twice a move, never once a frame. The
//! surface draws nothing to see, and the compositor is told by name ([`NAMESPACE`]) to neither blur nor fade it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::cairo::{RectangleInt, Region};
use gtk::glib;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// The surface's namespace, which the compositor's rules match.
pub const NAMESPACE: &str = "autark-outside";

/// A rectangle in a surface's own pixels: x, y, width, height.
pub type Rect = (i32, i32, i32, i32);

/// Where a click on the surface is a click outside: the whole `size` of the output but for the panel's `holes`,
/// which are in the panel window's coordinates; that window (`panel_width` wide) sits at the top, centred.
pub fn catching(size: (i32, i32), panel_width: i32, holes: &[Rect]) -> Region {
    let region = Region::create_rectangle(&RectangleInt::new(0, 0, size.0, size.1));
    let left = (size.0 - panel_width) / 2;
    for &(x, y, w, h) in holes {
        let _ = region.subtract_rectangle(&RectangleInt::new(left + x, y, w, h));
    }
    region
}

/// The panel window's width and the rectangles of it that take the pointer.
type Hole = (i32, Vec<Rect>);

/// The transparent surface. Dropping it takes it away.
pub struct Catcher {
    window: gtk::Window,
    state: Rc<State>,
}

#[derive(Default)]
struct State {
    /// The output's size, once the compositor has given the surface one.
    size: Cell<(i32, i32)>,
    /// The hole as the caller last gave it.
    hole: RefCell<Hole>,
    /// What the surface was last told: the output's size and the hole. Nothing is sent again while it holds.
    sent: RefCell<Option<((i32, i32), Hole)>>,
    /// The region that came of it: a panel window that changes width moves its rectangles in its own coordinates and
    /// leaves the region where it was, and that is no new commit.
    region: RefCell<Option<Region>>,
}

impl State {
    /// Sends the region, unless the surface has it already; true when it was sent.
    fn apply(&self, window: &gtk::Window) -> bool {
        let size = self.size.get();
        if size.0 <= 0 || size.1 <= 0 {
            return false;
        }
        let hole = self.hole.borrow();
        let now = (size, hole.clone());
        if self.sent.borrow().as_ref() == Some(&now) {
            return false;
        }
        let Some(surface) = window.surface() else {
            return false;
        };
        let region = catching(size, hole.0, &hole.1);
        if self
            .region
            .borrow()
            .as_ref()
            .is_some_and(|sent| *sent == region)
        {
            *self.sent.borrow_mut() = Some(now);
            return false;
        }
        surface.set_input_region(Some(&region));
        *self.region.borrow_mut() = Some(region);
        // A region is sent with the next commit, and a surface with nothing moving does not commit by itself. The first
        // one is sent from the layout that gives the surface its size, which is before its first buffer can be attached
        // (a layer surface draws only once it has been configured), so that commit carries it and needs no second.
        if self.sent.borrow().is_some() {
            window.queue_draw();
        }
        *self.sent.borrow_mut() = Some(now);
        true
    }
}

impl Catcher {
    /// Puts the surface over the output. `clicked` is called (from the main loop, not inside the click) when it is
    /// clicked; `width` and `holes` are what the panel takes of its window now (see [`Catcher::set_hole`]).
    /// `monitor` is the panel's screen: without one the compositor picks, which with two screens may be the other one.
    pub fn new(
        clicked: impl Fn() + 'static,
        width: i32,
        holes: Vec<Rect>,
        monitor: Option<&gtk::gdk::Monitor>,
    ) -> Catcher {
        install_css();
        let window = gtk::Window::new();
        window.add_css_class(NAMESPACE);
        window.set_decorated(false);
        window.init_layer_shell();
        window.set_namespace(Some(NAMESPACE));
        window.set_layer(Layer::Overlay);
        window.set_monitor(monitor);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        // Over the bar and everything else, not pushing anything aside, and never holding the keyboard.
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);

        let state = Rc::new(State::default());
        *state.hole.borrow_mut() = (width, holes);
        window.connect_realize({
            let state = state.clone();
            move |window| {
                let Some(surface) = window.surface() else {
                    return;
                };
                let (state, window) = (state.clone(), window.clone());
                // Said again with every frame, but it is a new size only now and then.
                surface.connect_layout(move |_, w, h| {
                    if state.size.replace((w, h)) != (w, h) {
                        state.apply(&window);
                    }
                });
            }
        });
        // Released, not pressed: the surface takes the whole click, so the window under it never sees half of one.
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.connect_released(move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            clicked();
        });
        window.add_controller(click);
        window.present();
        Catcher { window, state }
    }

    /// For a panel that opens below the bar instead of over it: leaves the bars the room they keep, so the surface
    /// starts where that panel does and the holes still line up. A click on a bar is then the bar's.
    pub fn below_bars(&self) {
        self.window.set_exclusive_zone(0);
    }

    /// Notes the part of the panel's window that takes the pointer now, to be sent with the next
    /// [`flush`](Self::flush) or [`set_hole_now`](Self::set_hole_now). Cheap: call it on every layout of a move.
    pub fn set_hole(&self, width: i32, holes: &[Rect]) {
        *self.state.hole.borrow_mut() = (width, holes.to_vec());
    }

    /// Sends the hole last given, if the surface doesn't have it yet; true when that took a commit.
    pub fn flush(&self) -> bool {
        self.state.apply(&self.window)
    }

    /// Notes the hole and sends it at once (a move's start, with the rectangles it ends at, and its settle).
    pub fn set_hole_now(&self, width: i32, holes: &[Rect]) -> bool {
        self.set_hole(width, holes);
        self.flush()
    }
}

impl Drop for Catcher {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

/// Clear to the eye, not the theme's window colour. Not quite clear: a window with nothing in it that is fully
/// transparent never gets mapped by the compositor, so it would catch nothing.
fn install_css() {
    thread_local! {
        static DONE: Cell<bool> = const { Cell::new(false) };
    }
    if DONE.replace(true) {
        return;
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&format!(
        "window.{NAMESPACE} {{ background: rgba(0, 0, 0, 0.01); box-shadow: none; border: none; }}"
    ));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// Runs `f` once the current event has been handled, so that the surface is not taken away from inside its own click.
pub fn later(f: impl FnOnce() + 'static) {
    glib::idle_add_local_once(f);
}

#[cfg(test)]
mod tests {
    use super::*;

    // A 1280x800 output; the panel's window is 640 wide, so it starts at x = 320. Its card is the middle 400 of it,
    // with a satellite on each side and a gap between.
    const OUTPUT: (i32, i32) = (1280, 800);
    const PANEL: i32 = 640;
    fn holes() -> Vec<Rect> {
        vec![(120, 0, 400, 300), (60, 52, 44, 44), (536, 52, 44, 44)]
    }

    fn caught(x: i32, y: i32) -> bool {
        catching(OUTPUT, PANEL, &holes()).contains_point(x, y)
    }

    #[test]
    fn outside_is_named_for_the_compositor_rules() {
        assert_eq!(NAMESPACE, "autark-outside");
    }

    #[test]
    fn outside_a_click_far_from_the_card_is_outside() {
        assert!(caught(100, 600));
        assert!(caught(1200, 20));
        assert!(caught(640, 700), "below the card");
    }

    #[test]
    fn outside_a_click_in_the_card_is_not_outside() {
        assert!(!caught(640, 100));
        assert!(!caught(440, 0), "the card's corner, 320 + 120");
        assert!(!caught(839, 299));
        assert!(caught(840, 299), "just right of it");
        assert!(caught(640, 300), "just below it");
    }

    #[test]
    fn outside_the_satellites_still_get_their_clicks() {
        // Left satellite at 320 + 60, right at 320 + 536; the gap between a satellite and the card is outside.
        assert!(!caught(400, 70));
        assert!(!caught(876, 70));
        assert!(caught(430, 70));
    }

    #[test]
    fn outside_a_window_that_changes_width_can_leave_the_region_as_it_was() {
        // 658 wide with the card at x = 59 and 652 wide with it at x = 56 are the same place on the output.
        let before = catching(OUTPUT, 658, &[(59, 0, 540, 414)]);
        let after = catching(OUTPUT, 652, &[(56, 0, 540, 414)]);
        assert!(before == after);
        assert!(before != catching(OUTPUT, 652, &[(57, 0, 540, 414)]));
    }

    #[test]
    fn outside_nothing_is_left_out_before_the_panel_says_what_it_takes() {
        assert!(catching(OUTPUT, PANEL, &[]).contains_point(640, 10));
    }

    #[test]
    fn outside_the_holes_follow_the_panel_window_as_it_changes_width() {
        let narrow = catching(OUTPUT, 400, &[(100, 0, 200, 40)]);
        // 400 wide starts at 440, so the hole is 540..740.
        assert!(!narrow.contains_point(540, 10));
        assert!(narrow.contains_point(539, 10));
    }

    /// Below the bars the surface is the output less the room they keep, so it starts where a panel that leaves them
    /// that room does.
    #[test]
    #[ignore = "needs a Wayland display with layer-shell (tests/look/session.sh)"]
    fn outside_below_the_bars_leaves_them_their_room() {
        gtk::init().expect("a display");
        let bar = gtk::Window::new();
        bar.init_layer_shell();
        for edge in [Edge::Top, Edge::Left, Edge::Right] {
            bar.set_anchor(edge, true);
        }
        bar.set_default_size(100, 40);
        bar.set_exclusive_zone(40);
        bar.present();
        let catcher = Catcher::new(|| {}, PANEL, holes(), None);
        let context = glib::MainContext::default();
        let height = || catcher.state.size.get().1;
        let wait = |done: &dyn Fn() -> bool| {
            for _ in 0..200 {
                while context.iteration(false) {}
                if done() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        wait(&|| height() > 0);
        let whole = height();
        catcher.below_bars();
        wait(&|| height() != whole);
        assert_eq!(height(), whole - 40);
        bar.destroy();
    }

    /// The region changes at most twice a move however often the layout reports, and not at all while it holds.
    #[test]
    #[ignore = "needs a Wayland display with layer-shell (tests/look/session.sh)"]
    fn outside_a_move_sends_the_region_twice_at_most() {
        gtk::init().expect("a display");
        let catcher = Catcher::new(|| {}, PANEL, holes(), None);
        let context = glib::MainContext::default();
        for _ in 0..200 {
            while context.iteration(false) {}
            if catcher.state.sent.borrow().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            catcher.state.sent.borrow().is_some(),
            "the first region, once mapped"
        );
        assert!(!catcher.flush(), "nothing new to send");
        // A move: the end's rectangles at its start, every frame's on the way, and the end's again at its settle.
        let end = [(100, 0, 440, 320)];
        assert!(catcher.set_hole_now(PANEL, &end));
        let mut sent = 1;
        for frame in 0..40 {
            catcher.set_hole(PANEL, &[(120 - frame / 2, 0, 400 + frame, 300 + frame / 2)]);
        }
        catcher.set_hole(PANEL, &end);
        sent += usize::from(catcher.flush());
        assert_eq!(sent, 1, "settling where the start said is no second commit");
        catcher.set_hole(PANEL, &[(0, 0, 10, 10)]);
        assert!(catcher.flush());
        let size = catcher.state.size.get();
        assert_eq!(
            *catcher.state.sent.borrow(),
            Some((size, (PANEL, vec![(0, 0, 10, 10)])))
        );
    }
}
