//! The stage: the one widget of the island window. It draws the black capsule at the size [`Motion`] says, [`TOP`] px
//! down from the screen's edge, lays the card out at the biggest size the move passes through, and floats the round
//! satellite buttons beside the open card.
//!
//! Why a widget of its own: the layer-shell window takes the size this widget asks for, and a layer surface is resized
//! by the compositor, at a round trip, each time it changes. A notch that grew by changing its own size request (a CSS
//! transition on `min-width`, a revealer) would resize the window on every frame of its animation. Here the request
//! changes twice per move: at the start to the biggest size the move reaches (the spring's overshoot included), and at the
//! end to the size it ended at. The frames between only change what is drawn: the notch's rectangle and how far out the
//! satellites are. The frame clock is asked for only while a move is going on.
//!
//! The surface that catches a click outside the card (see `autark_common::outside`) is told the rectangles the Island
//! takes at a move's start (where the move *ends*) and at its settle; the layouts in between are not told to it at all
//! (they are the notch on its way, and the surface must not shrink to them). So a move is two commits of that
//! full-screen surface at most, not one a frame.

use std::cell::{Cell, RefCell};

use gtk::gdk;
use gtk::glib;
use gtk::graphene;
use gtk::gsk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use autark_common::motion::{self as shared, Drive};

use super::motion::{Fade, Motion, Size};
use super::state::Mode;
use gtk4_layer_shell::KeyboardMode;

/// The diameter of a satellite.
pub const SATELLITE: i32 = 44;
/// The gap between a satellite and the card, and between two satellites.
pub const GAP: i32 = 12;
/// How much room one side of the card gives its satellites.
pub const SPAN: i32 = SATELLITE + GAP;
/// Where the first satellite's top is, from the capsule's top: below the head, beside the body of the card.
pub const SATELLITE_TOP: i32 = 52;
/// How tall the strip is that listens at the top while a full-screen window hides the Island, and how wide.
pub const HOT_ZONE: i32 = 6;
pub const HOT_WIDTH: i32 = 200;
/// How far down from the screen's top edge the capsule hangs, in the middle of the bar's row.
pub const TOP: i32 = 4;
/// How tall the closed capsule is (`.island-head` in `island.css`, which the tests hold to this).
#[cfg(test)]
pub const HEIGHT: i32 = 24;
/// The roundest the capsule's corners get.
const MAX_RADIUS: f64 = 28.0;

/// The left edge of a satellite's resting place, in a window `width` wide beside a card `card` wide: `side` is -1 for
/// the left of the card and 1 for the right.
pub fn satellite_rest_x(width: i32, card: f64, side: f64) -> f64 {
    let edge = f64::from(width) / 2.0 + side * (card / 2.0 + f64::from(GAP));
    if side < 0.0 {
        edge - f64::from(SATELLITE)
    } else {
        edge
    }
}
/// The opacity of the notch while it is out of sight: not seen, but still there for the pointer.
const COVERED_OPACITY: f64 = 0.01;

/// The radius of the capsule's corners: half its height, so that it is a true capsule, up to 28 px for the open cards. It
/// follows the height of the frame being drawn, so that corner and size move together: a radius in the stylesheet would
/// change at once, on the first frame of a move, while the size is still the old one.
pub fn corner_radius(height: f64) -> f64 {
    (height / 2.0).min(MAX_RADIUS)
}

/// The capsule's outline: all four corners round.
pub fn outline(rect: &graphene::Rect, radius: f32) -> gsk::RoundedRect {
    let round = graphene::Size::new(radius, radius);
    gsk::RoundedRect::new(*rect, round, round, round, round)
}

/// A rectangle of the window: x, y, width, height.
pub type InputRect = (i32, i32, i32, i32);

/// Told the window's width and the rectangles that take the pointer.
type TakingFn = Box<dyn Fn(i32, &[InputRect])>;

/// The surface that catches a click outside the Island is wanted exactly while a card is open, and not while a page's
/// file dialog is: that is a window of its own, under the surface, and its clicks would close the card.
pub fn outside_wanted(mode: Mode, dialog: bool) -> bool {
    mode == Mode::Expanded && !dialog
}

/// The keyboard is the open card's, however it was opened, and nobody else's: the keys typed go into it whatever the
/// pointer does. Closed, the Island takes no key, so the next one goes to the window behind. A page's file dialog takes
/// the keys while it is open.
pub fn keyboard_wanted(mode: Mode, dialog: bool) -> KeyboardMode {
    if mode == Mode::Expanded && !dialog {
        KeyboardMode::Exclusive
    } else {
        KeyboardMode::None
    }
}

/// Where the satellites float: stacked pairs on the left and the right of the card (the first of each pair on top), and one
/// below it.
#[derive(Debug, PartialEq)]
pub struct Slots<T> {
    pub left: Vec<T>,
    pub right: Vec<T>,
    pub below: Option<T>,
}

/// Splits the satellites into [`Slots`]: the first four go left, right, left, right (two pairs, stacked), the fifth goes below
/// the card, and any more go on as the first four did.
pub fn slots<T>(items: Vec<T>) -> Slots<T> {
    let mut out = Slots {
        left: Vec::new(),
        right: Vec::new(),
        below: None,
    };
    let mut side = 0;
    for (i, item) in items.into_iter().enumerate() {
        if i == 4 {
            out.below = Some(item);
        } else {
            if side % 2 == 0 {
                &mut out.left
            } else {
                &mut out.right
            }
            .push(item);
            side += 1;
        }
    }
    out
}

glib::wrapper! {
    pub struct Stage(ObjectSubclass<imp::Stage>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Stage {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Stage {
    pub fn new(size: Size) -> Stage {
        let stage = Stage::default();
        *stage.imp().motion.borrow_mut() = Motion::new(size);
        stage
    }

    /// The capsule's own box: the look follows it too (see `crate::frost::follow`).
    pub fn shape(&self) -> gtk::Box {
        self.imp()
            .shape
            .get()
            .expect("made when the stage is")
            .clone()
    }

    /// Adds or removes a CSS class on the stage and on the notch, so that rules for what is inside and rules for the black
    /// shape both see the mode.
    pub fn set_class(&self, class: &str, on: bool) {
        for widget in [self.upcast_ref::<gtk::Widget>(), self.shape().upcast_ref()] {
            if widget.has_css_class(class) != on {
                if on {
                    widget.add_css_class(class);
                } else {
                    widget.remove_css_class(class);
                }
            }
        }
    }

    /// Lights the capsule's edge from inside, 0 (not at all) to 1: an assistant listens. Silver on the black, drawn inside the
    /// capsule's outline, so that nothing of it is on the bar.
    pub fn set_light(&self, light: f64) {
        if self.imp().light.replace(light) != light {
            self.queue_draw();
        }
    }

    /// The Island is out of sight (a full-screen window covers the screen): nothing is drawn, and only a thin strip at the top
    /// centre takes the pointer, so that it can bring the Island back.
    pub fn set_covered(&self, covered: bool) {
        let imp = self.imp();
        if imp.covered.replace(covered) != covered {
            // The notch and what it holds are made all but clear over `FAST`: GTK does not pick a widget with no opacity at
            // all, and the pointer at the top is what brings the Island back.
            let opacity = if covered { COVERED_OPACITY } else { 1.0 };
            imp.fade.borrow_mut().go(opacity, shared::enabled());
            imp.apply_fade();
            // The window is at least as wide as the strip that listens while covered, and gives the room back after.
            self.queue_resize();
            if let Some(window) = self.root().and_downcast::<gtk::Window>() {
                window.set_default_size(-1, -1);
            }
            if imp.fade.borrow().running() {
                let weak = self.downgrade();
                imp.fade_drive.start(self, move |now| {
                    let Some(stage) = weak.upgrade() else {
                        return false;
                    };
                    let more = stage.imp().fade.borrow_mut().step(now);
                    stage.imp().apply_fade();
                    more
                });
            } else {
                imp.fade_drive.stop();
            }
            self.queue_allocate();
        }
    }

    /// The card: what is clipped to the notch.
    pub fn set_content(&self, content: &impl IsA<gtk::Widget>) {
        let imp = self.imp();
        if let Some(old) = imp.content.borrow_mut().take() {
            old.unparent();
        }
        content.set_parent(self);
        *imp.content.borrow_mut() = Some(content.clone().upcast());
        imp.apply_fade();
    }

    /// The satellites, by where they float: the two sides of the card, and below it. They are hidden until the card opens.
    pub fn set_satellites(
        &self,
        left: &[gtk::Widget],
        right: &[gtk::Widget],
        below: Option<&gtk::Widget>,
    ) {
        let imp = self.imp();
        for old in imp.satellites() {
            old.unparent();
        }
        imp.left.borrow_mut().clear();
        imp.right.borrow_mut().clear();
        imp.below.borrow_mut().take();
        for widget in left.iter().chain(right).chain(below) {
            widget.set_parent(self);
            widget.set_visible(false);
        }
        *imp.left.borrow_mut() = left.to_vec();
        *imp.right.borrow_mut() = right.to_vec();
        *imp.below.borrow_mut() = below.cloned();
    }

    /// Puts the notch at `size` at once, with no move: for the first size it has.
    pub fn jump(&self, size: Size) {
        *self.imp().motion.borrow_mut() = Motion::new(size);
        self.queue_resize();
        self.queue_allocate();
        self.queue_draw();
    }

    /// Whether the satellites are out, or on their way out.
    pub fn satellites_out(&self) -> bool {
        self.imp().wanted.get()
    }

    /// Called when a move ends and the window has been given its size back.
    pub fn connect_settled(&self, f: impl Fn() + 'static) {
        *self.imp().settled.borrow_mut() = Some(Box::new(f));
    }

    /// The window's width and the rectangles of it that take the pointer (the notch and the satellites): where a move that
    /// is going on ends, and as last laid out when none is.
    pub fn taking(&self) -> (i32, Vec<InputRect>) {
        let imp = self.imp();
        if imp.motion.borrow().running() {
            imp.end_taking()
        } else {
            imp.taking.borrow().clone()
        }
    }

    /// Called when what `taking` says changes: at a move's start (with the rectangles it ends at), at its settle, and from
    /// a layout when no move is going on. Not from the layouts of a move.
    pub fn connect_taking(&self, f: impl Fn(i32, &[InputRect]) + 'static) {
        *self.imp().taking_changed.borrow_mut() = Some(Box::new(f));
    }

    /// The size the notch is going to (or has).
    pub fn target(&self) -> Size {
        self.imp().motion.borrow().target()
    }

    pub fn running(&self) -> bool {
        self.imp().motion.borrow().running()
    }

    /// Moves the notch to `size`, with the satellites out or not. The window is asked for the room before the first
    /// frame, and gives it back at the last.
    pub fn go(&self, size: Size, satellites: bool) {
        self.send(size, satellites, shared::enabled());
    }

    /// As [`go`](Self::go), but there at once whatever the motion setting says.
    pub fn snap(&self, size: Size, satellites: bool) {
        self.send(size, satellites, false);
    }

    fn send(&self, size: Size, satellites: bool, animate: bool) {
        let imp = self.imp();
        let was = imp.motion.borrow().target();
        imp.wanted.set(satellites);
        if satellites {
            imp.card.set(size.width);
        }
        if satellites && !imp.shown.get() {
            imp.shown.set(true);
            for widget in imp.satellites() {
                widget.set_visible(true);
            }
        }
        imp.motion.borrow_mut().go(size, satellites, animate);
        if was != size || satellites != imp.shown.get() {
            self.queue_resize();
        }
        if imp.motion.borrow().running() {
            // The catcher gets the rectangles the move ends at now, once, and not every frame of it.
            imp.announce();
            self.start_ticks();
        } else {
            imp.settle(self);
        }
        self.queue_allocate();
        self.queue_draw();
    }

    fn start_ticks(&self) {
        let weak = self.downgrade();
        // Started again while it runs, this takes the place of the step on the same tick callback.
        self.imp().drive.start(self, move |now| {
            let Some(stage) = weak.upgrade() else {
                return false;
            };
            let imp = stage.imp();
            let running = imp.motion.borrow_mut().step(now);
            stage.queue_allocate();
            stage.queue_draw();
            if !running {
                imp.settle(&stage);
            }
            running
        });
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Stage {
        pub motion: RefCell<Motion>,
        /// The black notch itself: a box with the `island-pill` class that [`Stage`] sizes each frame, so that GTK draws
        /// its CSS background at the notch's size and not over the whole stage.
        pub shape: std::cell::OnceCell<gtk::Box>,
        pub content: RefCell<Option<gtk::Widget>>,
        pub left: RefCell<Vec<gtk::Widget>>,
        pub right: RefCell<Vec<gtk::Widget>>,
        /// The satellite under the card, if there is one.
        pub below: RefCell<Option<gtk::Widget>>,
        /// The satellites are shown (and the window has room for them): from the start of the move that opens the card to
        /// the end of the one that closes it.
        pub shown: Cell<bool>,
        /// Where the satellites are going: out, or in.
        pub wanted: Cell<bool>,
        /// The width of the card they are beside, or were last.
        pub card: Cell<f64>,
        /// The frame clock's tick callback, there only while a move runs.
        pub drive: Drive,
        /// How opaque the Island is: down to [`COVERED_OPACITY`] while a full-screen window covers it.
        pub fade: RefCell<Fade>,
        pub fade_drive: Drive,
        /// Out of sight: see [`super::Stage::set_covered`].
        pub covered: Cell<bool>,
        /// How strong the light at the capsule's edge is: see [`super::Stage::set_light`].
        pub light: Cell<f64>,
        pub settled: RefCell<Option<Box<dyn Fn()>>>,
        /// The window's width and the rectangles that take the pointer, as last laid out, and who wants to hear when they change.
        pub taking: RefCell<(i32, Vec<InputRect>)>,
        pub taking_changed: RefCell<Option<TakingFn>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Stage {
        const NAME: &'static str = "AutarkIslandStage";
        type Type = super::Stage;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("island-stage");
        }
    }

    impl Stage {
        /// Gives the notch and its content the opacity the fade has.
        pub fn apply_fade(&self) {
            let opacity = self.fade.borrow().value();
            if let Some(shape) = self.shape.get() {
                shape.set_opacity(opacity);
            }
            if let Some(content) = &*self.content.borrow() {
                content.set_opacity(opacity);
            }
        }

        /// Tells whoever listens what the window takes where the move ends (or has ended).
        pub fn announce(&self) {
            let (width, rects) = self.end_taking();
            if let Some(told) = &*self.taking_changed.borrow() {
                told(width, &rects);
            }
        }

        /// The width the window asks for.
        fn window_width(&self, reserve: Size) -> i32 {
            let span = if self.shown.get() { 2 * SPAN } else { 0 };
            let hot = if self.covered.get() { HOT_WIDTH } else { 0 };
            (reserve.width.ceil() as i32 + span).max(hot)
        }

        /// The window's width and the rectangles that take the pointer once the move has got where it is going, in the
        /// window the move runs in.
        pub fn end_taking(&self) -> (i32, Vec<InputRect>) {
            let motion = self.motion.borrow().clone();
            let width = self.window_width(motion.reserve());
            let openness = if self.wanted.get() { 1.0 } else { 0.0 };
            let (notch, places) = self.layout(width, motion.target(), openness);
            (width, self.rects(width, notch, &places, openness))
        }

        /// Where the capsule and the visible satellites go in a window `width` wide, with the capsule at `size` and the
        /// satellites `openness` out: the capsule's rectangle and each satellite's top left.
        fn layout(
            &self,
            width: i32,
            size: Size,
            openness: f64,
        ) -> (InputRect, Vec<(gtk::Widget, i32, i32)>) {
            let width_f = f64::from(width);
            let slide = (1.0 - openness) * f64::from(SPAN);
            let notch_half = size.width / 2.0;
            let notch = (
                ((width_f - size.width) / 2.0).floor() as i32,
                TOP,
                size.width.ceil() as i32,
                size.height.ceil() as i32,
            );
            let mut places = Vec::new();
            for (side, widgets) in [(-1.0, &self.left), (1.0, &self.right)] {
                for (i, widget) in widgets.borrow().iter().enumerate() {
                    if !widget.is_visible() {
                        continue;
                    }
                    // Resting places are beside the open card; the slide starts from its edge. All the way out, they go with
                    // the card as it changes width between pages.
                    let card = if openness >= 1.0 {
                        size.width
                    } else {
                        self.card.get()
                    };
                    let card_half = card / 2.0;
                    let rest_x = satellite_rest_x(width, card, side);
                    let hidden_x = width_f / 2.0 + side * notch_half.min(card_half)
                        - if side < 0.0 {
                            f64::from(SATELLITE)
                        } else {
                            0.0
                        };
                    let x = rest_x + (hidden_x - rest_x) * (slide / f64::from(SPAN));
                    let y = TOP + SATELLITE_TOP + i as i32 * (SATELLITE + GAP);
                    places.push((widget.clone(), x.round() as i32, y));
                }
            }
            if let Some(widget) = &*self.below.borrow()
                && widget.is_visible()
            {
                let bottom = f64::from(TOP) + size.height;
                let rest_y = bottom + f64::from(GAP);
                let hidden_y = bottom - f64::from(SATELLITE);
                let y = rest_y + (hidden_y - rest_y) * (slide / f64::from(SPAN));
                places.push((widget.clone(), (width - SATELLITE) / 2, y.round() as i32));
            }
            (notch, places)
        }

        /// The rectangles that take the pointer: the capsule, with the room over it up to the screen's edge, and the satellites that are mostly out. Only these take it: the
        /// rest of the window is clear, and what is under it keeps its clicks. Out of sight, only a thin strip does, at
        /// the top where the notch rests.
        fn rects(
            &self,
            width: i32,
            notch: InputRect,
            places: &[(gtk::Widget, i32, i32)],
            openness: f64,
        ) -> Vec<InputRect> {
            if self.covered.get() {
                return vec![((width - HOT_WIDTH) / 2, 0, HOT_WIDTH, HOT_ZONE)];
            }
            let (x, y, w, h) = notch;
            let mut rects = vec![(x, 0, w, y + h)];
            if openness > 0.5 {
                rects.extend(
                    places
                        .iter()
                        .map(|(_, x, y)| (*x, *y, SATELLITE, SATELLITE)),
                );
            }
            rects
        }

        pub fn satellites(&self) -> Vec<gtk::Widget> {
            self.left
                .borrow()
                .iter()
                .chain(self.right.borrow().iter())
                .chain(self.below.borrow().iter())
                .cloned()
                .collect()
        }

        /// A move ended: the window gets its size back, the satellites go if they were on their way out of the picture,
        /// and whoever listens is told.
        pub fn settle(&self, obj: &super::Stage) {
            if !self.wanted.get() && self.shown.get() {
                self.shown.set(false);
                for widget in self.satellites() {
                    widget.set_visible(false);
                }
            }
            for widget in self.satellites() {
                widget.set_opacity(1.0);
            }
            obj.queue_resize();
            // A layer-shell window grows to fit what it shows but does not shrink by itself: asking for the default
            // size again makes it fit once more.
            if let Some(window) = obj.root().and_downcast::<gtk::Window>() {
                window.set_default_size(-1, -1);
            }
            // The catcher gets the rectangles the window has now that the move is over.
            self.announce();
            if let Some(settled) = &*self.settled.borrow() {
                settled();
            }
        }

        /// How many satellites sit on the taller side.
        fn rows(&self) -> i32 {
            self.left.borrow().len().max(self.right.borrow().len()) as i32
        }

        /// The room under the card for the satellite that floats there: nothing while it is not shown.
        fn below_height(&self) -> i32 {
            if self.shown.get() && self.below.borrow().is_some() {
                GAP + SATELLITE
            } else {
                0
            }
        }

        /// The room for satellites, from the screen's edge: nothing while there are none shown.
        fn satellites_height(&self) -> i32 {
            if self.shown.get() && self.rows() > 0 {
                TOP + SATELLITE_TOP + self.rows() * SATELLITE + (self.rows() - 1) * GAP
            } else {
                0
            }
        }
    }

    impl ObjectImpl for Stage {
        fn constructed(&self) {
            self.parent_constructed();
            // The class is what the stylesheet's rules for what is on the notch hang from.
            self.obj().add_css_class("island-stage");
            let shape = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            shape.add_css_class("island-pill");
            shape.set_parent(&*self.obj());
            let _ = self.shape.set(shape);
        }

        fn dispose(&self) {
            self.drive.stop();
            self.fade_drive.stop();
            if let Some(content) = self.content.borrow_mut().take() {
                content.unparent();
            }
            if let Some(shape) = self.shape.get() {
                shape.unparent();
            }
            for widget in self.satellites() {
                widget.unparent();
            }
        }
    }

    impl WidgetImpl for Stage {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let reserve = self.motion.borrow().reserve();
            let size = match orientation {
                gtk::Orientation::Horizontal => self.window_width(reserve),
                _ => (TOP + reserve.height.ceil() as i32 + self.below_height())
                    .max(self.satellites_height()),
            };
            (size, size, -1, -1)
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let obj = self.obj();
            let motion = self.motion.borrow().clone();
            let reserve = motion.reserve();
            let size = motion.size();
            if let Some(content) = &*self.content.borrow() {
                let (min_w, _, _, _) = content.measure(gtk::Orientation::Horizontal, -1);
                let w = (reserve.width.ceil() as i32).max(min_w);
                let (min_h, _, _, _) = content.measure(gtk::Orientation::Vertical, w);
                let h = (reserve.height.ceil() as i32).max(min_h);
                let x = (width - w) / 2;
                content.size_allocate(&gtk::Allocation::new(x, TOP, w, h), -1);
            }
            // The satellites come out from behind the card and fade in as it opens, and go back as it closes.
            let openness = motion.openness();
            let (notch, places) = self.layout(width, size, openness);
            if let Some(shape) = self.shape.get() {
                shape.size_allocate(
                    &gtk::Allocation::new(notch.0, notch.1, notch.2, notch.3),
                    -1,
                );
            }
            for (widget, x, y) in &places {
                widget.set_opacity(openness);
                widget.size_allocate(&gtk::Allocation::new(*x, *y, SATELLITE, SATELLITE), -1);
            }
            let rects = self.rects(width, notch, &places, openness);
            if let Some(surface) = obj.native().and_then(|native| native.surface()) {
                let region = gtk::cairo::Region::create();
                for &(x, y, w, h) in &rects {
                    let _ = region.union_rectangle(&gtk::cairo::RectangleInt::new(x, y, w, h));
                }
                surface.set_input_region(Some(&region));
            }
            let changed = {
                let mut taking = self.taking.borrow_mut();
                let changed = taking.0 != width || taking.1 != rects;
                if changed {
                    *taking = (width, rects.clone());
                }
                changed
            };
            // Told when no move is going on (a page changed under the card, the output was resized); the move that is going on
            // has said where it ends, and the layouts of it are the notch on its way.
            if changed
                && !motion.running()
                && let Some(told) = &*self.taking_changed.borrow()
            {
                told(width, &rects);
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            // The satellites first, so that they come out from behind the notch and not over it.
            for widget in self.satellites() {
                obj.snapshot_child(&widget, snapshot);
            }
            // The capsule and what is on it are cut to the same outline, at the size of this frame.
            let height = self.motion.borrow().size().height;
            if let Some(shape) = self.shape.get()
                && let Some(bounds) = shape.compute_bounds(&*obj)
            {
                let edge = outline(&bounds, corner_radius(height) as f32);
                snapshot.push_rounded_clip(&edge);
                obj.snapshot_child(shape, snapshot);
                if let Some(content) = &*self.content.borrow() {
                    obj.snapshot_child(content, snapshot);
                }
                snapshot.pop();
                let light = self.light.get() as f32;
                if light > 0.0 {
                    let silver = |alpha| gdk::RGBA::new(0.87, 0.88, 0.93, alpha * light);
                    // Ring inside ring, each weaker: a blurred shadow shows its seams where the ends are this round.
                    for (ring, alpha) in [0.95, 0.34, 0.24, 0.17, 0.12, 0.08, 0.05, 0.03]
                        .into_iter()
                        .enumerate()
                    {
                        let inset = ring as f32;
                        let ring = bounds.inset_r(inset, inset);
                        let round = (corner_radius(height) as f32 - inset).max(0.0);
                        snapshot.append_border(
                            &outline(&ring, round),
                            &[1.0; 4],
                            &[silver(alpha); 4],
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_satellites_stack_as_pairs_on_each_side_and_the_fifth_goes_below() {
        let of = |n: u8| slots((1..=n).collect::<Vec<u8>>());
        assert_eq!(
            slots::<u8>(vec![]),
            Slots {
                left: vec![],
                right: vec![],
                below: None
            }
        );
        assert_eq!(of(1).left, vec![1]);
        assert_eq!((of(2).left, of(2).right), (vec![1], vec![2]));
        let four = of(4);
        assert_eq!(
            (four.left, four.right, four.below),
            (vec![1, 3], vec![2, 4], None)
        );
        let five = of(5);
        assert_eq!(
            (five.left, five.right, five.below),
            (vec![1, 3], vec![2, 4], Some(5))
        );
        let six = of(6);
        assert_eq!(
            (six.left, six.right, six.below),
            (vec![1, 3, 6], vec![2, 4], Some(5))
        );
    }

    #[test]
    fn the_catcher_is_wanted_exactly_while_a_card_is_open() {
        assert!(outside_wanted(Mode::Expanded, false));
        assert!(!outside_wanted(Mode::Strip, false));
        assert!(!outside_wanted(Mode::Rest, false));
        assert!(
            !outside_wanted(Mode::Expanded, true),
            "a file dialog is under it: its clicks are not clicks outside"
        );
    }

    #[test]
    fn the_open_card_holds_the_keyboard_and_a_closed_one_gives_it_back() {
        assert_eq!(
            keyboard_wanted(Mode::Expanded, false),
            KeyboardMode::Exclusive
        );
        for mode in [Mode::Strip, Mode::Rest] {
            assert_eq!(keyboard_wanted(mode, false), KeyboardMode::None, "{mode:?}");
        }
        assert_eq!(
            keyboard_wanted(Mode::Expanded, true),
            KeyboardMode::None,
            "the dialog has the keys"
        );
    }

    #[test]
    fn the_capsules_corners_are_half_its_height_up_to_28() {
        for (height, radius) in [
            (24.0, 12.0),
            (40.0, 20.0),
            (56.0, 28.0),
            (124.0, 28.0),
            (300.0, 28.0),
        ] {
            assert_eq!(corner_radius(height), radius, "{height}");
        }
    }

    #[test]
    fn the_capsule_hangs_4_px_down_in_the_middle_of_the_bar_in_both_looks() {
        use autark_common::theme::{Design, lengths};
        // Linen's bar has a 1 px line under it (bar.css).
        for (design, line) in [(Design::Linen, 1), (Design::Frost, 0)] {
            let css = lengths(design);
            let after = css.split("--bar-height: ").nth(1).expect("a bar height");
            let bar: i32 = after.split("px").next().unwrap().parse().unwrap();
            assert_eq!(TOP * 2 + HEIGHT, bar + line, "{design:?}");
        }
    }

    #[test]
    fn the_satellites_rest_beside_the_card_whatever_its_width() {
        for card in [352.0, 540.0] {
            let half = card / 2.0 + f64::from(GAP);
            assert_eq!(
                satellite_rest_x(700, card, -1.0),
                350.0 - half - f64::from(SATELLITE)
            );
            assert_eq!(satellite_rest_x(700, card, 1.0), 350.0 + half);
        }
    }

    #[test]
    fn the_capsule_is_round_at_all_four_corners() {
        let rect = graphene::Rect::new(0.0, 0.0, 72.0, 24.0);
        let corners: Vec<f32> = outline(&rect, 12.0)
            .corner()
            .iter()
            .map(|size| size.width())
            .collect();
        assert_eq!(corners, [12.0, 12.0, 12.0, 12.0]);
    }

    #[test]
    fn a_satellite_fits_its_gap_and_the_first_clears_the_head() {
        assert_eq!(SPAN, SATELLITE + GAP);
        // A satellite starts below the head.
        const { assert!(SATELLITE_TOP >= HEIGHT + GAP / 2) };
    }
}
