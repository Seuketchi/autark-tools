//! Moving a widget, or one from the gallery, by the pointer, and sizing one by its corner.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::desk::Rect;
use autark_common::motion::{self, Spring, SpringValue};
use autark_common::theme;
use gtk::prelude::*;
use gtk::{cairo, gdk};

use super::super::grid::{self, Place, Size};
use super::super::menu::{self, Choice};
use super::super::settings::Settings;
use super::super::{Sources, desktop, frame, manor};
use super::{Board, Editor, NO_ROOM, SIZES, Target, gallery, put, resize, size_word, sizes};

/// From one place to the next.
const STEP: i32 = grid::PLACE + grid::GAP;
/// The corner that is pulled, and how much of it lies over its widget.
const GRIP: i32 = 28;
const GRIP_OVER: i32 = 24;

/// The place nearest a card of `size` whose top left is at `left`, `top` on the screen; none with its middle off the
/// grid's room.
fn nearest(
    room: Rect,
    (columns, rows): (u32, u32),
    size: Size,
    left: i32,
    top: i32,
) -> Option<(u32, u32)> {
    let (width, height) = size.span();
    let last = (columns.checked_sub(width)?, rows.checked_sub(height)?);
    let (wide, high) = size.pixels();
    let middle = (left + wide / 2, top + high / 2);
    if !holds(room, middle.0, middle.1) {
        return None;
    }
    let place = |at: i32, first: i32, last: u32| {
        u32::try_from((at - first + STEP / 2).div_euclid(STEP)).map_or(0, |at| at.min(last))
    };
    let (x, y) = grid::origin(0, 0);
    Some((
        place(left, room.x + x, last.0),
        place(top, room.y + y, last.1),
    ))
}

fn holds(rect: Rect, x: i32, y: i32) -> bool {
    (rect.x..rect.x + rect.width).contains(&x) && (rect.y..rect.y + rect.height).contains(&y)
}

/// Moves the widget of `kind` to `column`, `row`, where that is free and not where it is. Says whether it moved.
fn move_to(settings: &mut Settings, board: &Board, kind: &str, column: u32, row: u32) -> bool {
    let Some(now) = board.find(kind) else {
        return false;
    };
    let others = board.others(kind);
    if (now.column, now.row) == (column, row)
        || !grid::free_at(&others, now.size, column, row, board.columns, board.rows)
    {
        return false;
    }
    put(
        settings,
        Place {
            column,
            row,
            ..now.clone()
        },
    );
    true
}

/// Puts the widget of `kind`, if it is not out, small at `column`, `row`, where that is free. Says whether it did.
fn add_at(settings: &mut Settings, board: &Board, kind: &str, column: u32, row: u32) -> bool {
    let size = Size::Small;
    if board.find(kind).is_some()
        || !grid::free_at(&board.drawn, size, column, row, board.columns, board.rows)
    {
        return false;
    }
    settings.hidden.retain(|hidden| hidden != kind);
    put(
        settings,
        Place {
            kind: kind.to_owned(),
            size,
            column,
            row,
        },
    );
    true
}

/// The size a pull to `x`, `y` from the widget's top left asks for: the one it is half way over the next place of.
/// `edge` is how far from there the grid ends on the right: with no next place, half the margin past it will do.
fn pulled(kind: &str, x: i32, y: i32, edge: i32) -> Size {
    let half = STEP + grid::PLACE / 2;
    let wide = x >= half.min(edge + grid::LEFT / 2);
    let size = match (wide, y >= half) {
        (true, true) => Size::Large,
        (true, false) => Size::Medium,
        (false, _) => Size::Small,
    };
    if sizes(kind).contains(&size) {
        size
    } else {
        Size::Medium
    }
}

/// How large a card pulled to `x`, `y` is shown meanwhile: from one place to the largest its widget has.
fn stretched(kind: &str, x: i32, y: i32) -> (i32, i32) {
    let largest = sizes(kind)
        .last()
        .map_or((grid::PLACE, grid::PLACE), |size| size.pixels());
    (
        x.clamp(grid::PLACE, largest.0),
        y.clamp(grid::PLACE, largest.1),
    )
}

/// Where the size buttons go under a widget at `at`: across its bottom edge, or below it where the widget is so
/// narrow that they would lie over the corner.
pub(super) fn bar_top(at: Rect) -> i32 {
    if at.width >= SIZES + 2 * GRIP {
        at.y + at.height - 14
    } else {
        at.y + at.height + GRIP - GRIP_OVER + 2
    }
}

/// A rectangle on its way to another, by a spring on each of its numbers.
struct Glide([SpringValue; 4]);

impl Glide {
    fn new(spring: Spring, from: Rect) -> Self {
        Self(
            [from.x, from.y, from.width, from.height]
                .map(|value| SpringValue::new(spring, f64::from(value))),
        )
    }

    fn go(&mut self, spring: Spring, to: Rect) {
        let to = [to.x, to.y, to.width, to.height];
        for (value, to) in self.0.iter_mut().zip(to) {
            value.go_with(spring, f64::from(to));
        }
    }

    fn step(&mut self, time: i64) {
        for value in &mut self.0 {
            value.step(time);
        }
    }

    fn at(&self) -> Rect {
        let [x, y, width, height] = self.0.each_ref().map(|value| value.value().round() as i32);
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn running(&self) -> bool {
        self.0.iter().any(SpringValue::running)
    }
}

/// A widget's card as edit mode holds it, on the grid or in the hand: its glass, the card cut to it, and a button
/// around both. Its own buttons and words take neither pointer nor keyboard.
#[derive(Clone)]
pub(super) struct Shape {
    pub holder: gtk::Button,
    pane: gtk::DrawingArea,
    slot: gtk::Overlay,
    at: Rc<Cell<Rect>>,
}

impl Shape {
    pub fn new(sources: &Sources, card: &gtk::Widget, at: Rect) -> Self {
        let slot = frame::slot(card, at.width, at.height);
        slot.set_can_target(false);
        slot.set_can_focus(false);
        let pane = sources.glass.pane(at);
        let both = gtk::Overlay::builder().child(&pane).build();
        both.add_overlay(&slot);
        let holder = gtk::Button::builder().child(&both).build();
        holder.add_css_class("edit-widget");
        Self {
            holder,
            pane,
            slot,
            at: Rc::new(Cell::new(at)),
        }
    }

    /// Where it is in `fixed`, and how large.
    fn set(&self, fixed: &gtk::Fixed, at: Rect) {
        if self.at.replace(at) == at {
            return;
        }
        fixed.move_(&self.holder, f64::from(at.x), f64::from(at.y));
        self.pane.set_content_width(at.width);
        self.pane.set_content_height(at.height);
        if let Some(floor) = self.slot.child() {
            floor.set_size_request(at.width, at.height);
        }
    }
}

/// What the pointer can take up.
#[derive(Clone, Copy, PartialEq)]
enum Took {
    /// A widget on the grid.
    Widget,
    /// One from the gallery.
    Preview,
    /// A widget's corner.
    Corner,
}

/// What the pointer has come down on, until it has moved far enough to be taking it.
struct Pressed {
    took: Took,
    kind: String,
    x: f64,
    y: f64,
}

/// What is in the hand.
struct Lifted {
    took: Took,
    kind: String,
    /// From the card's top left to the pointer, as it was taken.
    grip: (i32, i32),
    /// Where it was.
    home: Rect,
    size: Size,
    /// The size a corner has been pulled to.
    lit: Size,
    /// The place a card would land on.
    aim: Option<(u32, u32)>,
    ghost: Shape,
    /// Around where it would land.
    outline: gtk::Box,
}

/// What edit mode keeps for the pointer.
#[derive(Default)]
pub(super) struct Hand {
    pressed: RefCell<Option<Pressed>>,
    lifted: RefCell<Option<Lifted>>,
    /// Each widget's card as drawn.
    pub shapes: RefCell<Vec<(String, Shape)>>,
    /// Each widget's minus, size buttons and corner.
    pub tools: RefCell<Vec<(String, gtk::Widget)>>,
    /// Which of the tools are corners.
    corners: RefCell<Vec<(String, gtk::Widget)>>,
    /// Where each widget was shown when a change was asked for: it glides from there.
    from: RefCell<Vec<(String, Rect)>>,
    moving: RefCell<Vec<(Shape, Glide)>>,
    drive: motion::Drive,
    /// A widget's menu, while it is open.
    menu: RefCell<Option<gtk::Popover>>,
}

impl Hand {
    /// Whether something is in it: nothing is drawn again meanwhile.
    pub fn holds(&self) -> bool {
        self.lifted.borrow().is_some()
    }

    pub fn menu_open(&self) -> bool {
        self.menu
            .borrow()
            .as_ref()
            .is_some_and(WidgetExt::is_visible)
    }

    /// Forgets what was drawn, which is about to go.
    pub fn clear(&self) {
        self.moving.borrow_mut().clear();
        self.shapes.borrow_mut().clear();
        self.tools.borrow_mut().clear();
        self.corners.borrow_mut().clear();
    }

    /// Lets go of everything, as edit mode closes.
    pub fn drop_all(&self) {
        self.pressed.take();
        self.lifted.take();
        self.clear();
        if let Some(menu) = self.menu.take() {
            menu.popdown();
        }
    }
}

/// The corner to pull, as the design draws it: a rounded line with a casing that shows it on any card.
fn corner() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(GRIP)
        .content_height(GRIP)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.add_css_class("edit-grip");
    area.set_cursor_from_name(Some("nwse-resize"));
    area.set_draw_func(|_, cr, _, _| {
        let look = theme::look();
        let tokens = look.palette.tokens();
        for (name, width) in [("card", 7.0), ("text", 3.0)] {
            let Some((_, ink)) = tokens.iter().find(|(held, _)| *held == name) else {
                continue;
            };
            theme::set_source(cr, ink, 1.0);
            cr.set_line_width(width);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.move_to(24.0, 4.0);
            cr.line_to(24.0, 12.0);
            cr.arc(12.0, 12.0, 12.0, 0.0, std::f64::consts::FRAC_PI_2);
            cr.line_to(4.0, 24.0);
            let _ = cr.stroke();
        }
    });
    theme::redraw_on_change(&area);
    area
}

impl Editor {
    /// Takes what is pressed and moved, and opens a widget's menu on a right click.
    pub(super) fn take_pointer(&self) {
        let drag = gtk::GestureDrag::new();
        drag.set_button(gdk::BUTTON_PRIMARY);
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.me.clone();
        drag.connect_drag_begin(move |drag, x, y| {
            let Some(me) = me.upgrade() else {
                return;
            };
            let pressed = me.under(x, y);
            if pressed.is_none() {
                drag.set_state(gtk::EventSequenceState::Denied);
            }
            me.hand.pressed.replace(pressed);
        });
        let me = self.me.clone();
        drag.connect_drag_update(move |drag, dx, dy| {
            let (Some(me), Some((x, y))) = (me.upgrade(), drag.start_point()) else {
                return;
            };
            let (to_x, to_y) = (x + dx, y + dy);
            let far = me
                .fixed
                .drag_check_threshold(x as i32, y as i32, to_x as i32, to_y as i32);
            if !me.hand.holds() && far && me.hand.pressed.borrow().is_some() {
                // The button under it is not clicked when it is let go.
                drag.set_state(gtk::EventSequenceState::Claimed);
                me.lift();
            }
            me.carry(to_x, to_y);
        });
        let me = self.me.clone();
        drag.connect_drag_end(move |drag, dx, dy| {
            let (Some(me), Some((x, y))) = (me.upgrade(), drag.start_point()) else {
                return;
            };
            me.hand.pressed.take();
            me.put_down(x + dx, y + dy);
        });
        let me = self.me.clone();
        drag.connect_cancel(move |_, _| {
            if let Some(me) = me.upgrade() {
                me.let_fall();
            }
        });
        self.fixed.add_controller(drag);

        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_SECONDARY);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.me.clone();
        click.connect_pressed(move |click, _, x, y| {
            let Some(me) = me.upgrade() else {
                return;
            };
            if let Some(Pressed {
                took: Took::Widget | Took::Corner,
                kind,
                ..
            }) = me.under(x, y)
            {
                click.set_state(gtk::EventSequenceState::Claimed);
                me.open_menu(&kind, x, y);
            }
        });
        self.fixed.add_controller(click);
    }

    /// What can be taken up at `x`, `y`: a corner, a widget, or a preview that can be pressed.
    fn under(&self, x: f64, y: f64) -> Option<Pressed> {
        let mut at = self.fixed.pick(x, y, gtk::PickFlags::DEFAULT)?;
        let pressed = |took, kind: &str| {
            Some(Pressed {
                took,
                kind: kind.to_owned(),
                x,
                y,
            })
        };
        loop {
            for (kind, corner) in self.hand.corners.borrow().iter() {
                if *corner == at {
                    return pressed(Took::Corner, kind);
                }
            }
            for (target, widget) in self.targets.borrow().iter() {
                if *widget == at {
                    return match target {
                        Target::Widget(kind) => pressed(Took::Widget, kind),
                        Target::Item(kind) => pressed(Took::Preview, kind),
                        _ => None,
                    };
                }
            }
            at = at.parent()?;
        }
    }

    /// The grid as it is on screen now.
    fn board(&self, sources: &Sources) -> Board {
        let account = sources
            .manor
            .with(|snapshot| manor::has_account(snapshot.as_ref()));
        Board::new(&sources.settings.get(), account, sources.stage.get().room)
    }

    /// Takes up what was pressed.
    fn lift(&self) {
        let (Some(pressed), Some(sources)) = (self.hand.pressed.take(), self.sources.upgrade())
        else {
            return;
        };
        let Pressed { took, kind, x, y } = pressed;
        let board = self.board(&sources);
        let (home, size) = if took == Took::Preview {
            let Some(at) = self.preview_at(&kind) else {
                return;
            };
            (at, Size::Small)
        } else {
            let shapes = self.hand.shapes.borrow();
            let Some((_, shape)) = shapes.iter().find(|(held, _)| *held == kind) else {
                return;
            };
            let Some(place) = board.find(&kind) else {
                return;
            };
            (shape.at.get(), place.size)
        };
        let card = if took == Took::Preview {
            gallery::preview(&sources, &sources.settings.get(), &kind)
        } else {
            sources.card(&Place {
                kind: kind.clone(),
                size,
                column: 0,
                row: 0,
            })
        };
        let Some(card) = card else {
            return;
        };
        let outline = gtk::Box::builder().can_target(false).visible(false).build();
        outline.add_css_class("edit-target");
        self.fixed.put(&outline, 0.0, 0.0);
        let ghost = self.ghost(&sources, &card, home);
        if took != Took::Preview {
            // Its own card and what can be done to it are out of the way; a redraw brings them back.
            for (held, shape) in self.hand.shapes.borrow().iter() {
                if *held == kind {
                    shape.holder.set_opacity(0.0);
                }
            }
            for (held, tool) in self.hand.tools.borrow().iter() {
                if *held == kind {
                    tool.set_opacity(0.0);
                }
            }
        }
        match took {
            Took::Widget => self.dash(&board.others(&kind), sources.stage.get().room),
            Took::Corner => {
                self.window.add_css_class("pulling");
                self.mind_tools();
            }
            Took::Preview => {}
        }
        self.hand.lifted.replace(Some(Lifted {
            took,
            grip: (x as i32 - home.x, y as i32 - home.y),
            kind,
            home,
            size,
            lit: size,
            aim: None,
            ghost,
            outline,
        }));
        // The gallery steps down, so that the bottom row can be reached.
        self.place_gallery();
    }

    /// A card in the hand: over the others, and taking no pointer.
    fn ghost(&self, sources: &Sources, card: &gtk::Widget, at: Rect) -> Shape {
        let ghost = Shape::new(sources, card, at);
        ghost.holder.add_css_class("edit-lifted");
        ghost.holder.set_can_target(false);
        ghost.holder.set_can_focus(false);
        self.fixed
            .put(&ghost.holder, f64::from(at.x), f64::from(at.y));
        ghost
    }

    /// Where the gallery's card of `kind` is on screen.
    fn preview_at(&self, kind: &str) -> Option<Rect> {
        let targets = self.targets.borrow();
        let (_, item) = targets
            .iter()
            .find(|(target, _)| matches!(target, Target::Item(held) if held == kind))?;
        let bounds = item.compute_bounds(&self.fixed)?;
        let (width, height) = Size::Small.pixels();
        Some(Rect {
            x: bounds.x() as i32 + (bounds.width() as i32 - width) / 2,
            y: bounds.y() as i32,
            width,
            height,
        })
    }

    /// What is in the hand goes with the pointer, to `x`, `y`.
    fn carry(&self, x: f64, y: f64) {
        let (Some(mut lifted), Some(sources)) = (self.hand.lifted.take(), self.sources.upgrade())
        else {
            return;
        };
        match lifted.took {
            Took::Corner => self.pull(&mut lifted, &sources, x as i32, y as i32),
            Took::Widget | Took::Preview => self.hover(&mut lifted, &sources, x as i32, y as i32),
        }
        self.hand.lifted.replace(Some(lifted));
    }

    fn hover(&self, lifted: &mut Lifted, sources: &Sources, x: i32, y: i32) {
        let (wide, high) = lifted.size.pixels();
        let (left, top) = (x - lifted.grip.0, y - lifted.grip.1);
        lifted.ghost.set(
            &self.fixed,
            Rect {
                x: left,
                y: top,
                width: wide,
                height: high,
            },
        );
        let board = self.board(sources);
        let room = sources.stage.get().room;
        // Over what shows of the gallery it lands nowhere.
        let gallery = self.gallery_shown().is_some_and(|at| holds(at, x, y));
        let others = board.others(&lifted.kind);
        lifted.aim = nearest(room, (board.columns, board.rows), lifted.size, left, top)
            .filter(|_| !gallery)
            .filter(|&(column, row)| {
                grid::free_at(&others, lifted.size, column, row, board.columns, board.rows)
            });
        let at = lifted.aim.map(|(column, row)| {
            let (left, top) = grid::origin(column, row);
            Rect {
                x: room.x + left,
                y: room.y + top,
                width: wide,
                height: high,
            }
        });
        self.outline(&lifted.outline, at);
    }

    /// The corner follows the pointer; half way over the next place that size lights up, and the neighbours step
    /// aside.
    fn pull(&self, lifted: &mut Lifted, sources: &Sources, x: i32, y: i32) {
        let home = lifted.home;
        let board = self.board(sources);
        let room = sources.stage.get().room;
        let (x, y) = (x - home.x, y - home.y);
        let edge = room.x + grid::LEFT + board.columns as i32 * STEP - grid::GAP - home.x;
        let lit = pulled(&lifted.kind, x, y, edge);
        let (width, height) = stretched(&lifted.kind, x, y);
        let to = Rect {
            width,
            height,
            ..home
        };
        if lit != lifted.lit {
            lifted.lit = lit;
            let account = sources
                .manor
                .with(|snapshot| manor::has_account(snapshot.as_ref()));
            let mut preview = sources.settings.get();
            let fits = lit == lifted.size || resize(&mut preview, &board, &lifted.kind, lit);
            let cards = desktop::cards(&preview, account, room);
            let at = |kind: &str| {
                let card = cards.iter().find(|(place, _)| place.kind == kind);
                card.map(|&(_, at)| at)
            };
            for (kind, shape) in self.hand.shapes.borrow().iter() {
                if *kind != lifted.kind
                    && let Some(at) = at(kind)
                {
                    self.send(shape, at, motion::SPRING_SETTLE);
                }
            }
            self.outline(&lifted.outline, fits.then(|| at(&lifted.kind)).flatten());
            let place = Place {
                kind: lifted.kind.clone(),
                size: lit,
                column: 0,
                row: 0,
            };
            if fits && let Some(card) = sources.card(&place) {
                // What is inside goes over to the new size.
                let now = lifted.ghost.at.get();
                self.hand
                    .moving
                    .borrow_mut()
                    .retain(|(shape, _)| shape.holder != lifted.ghost.holder);
                self.fixed.remove(&lifted.ghost.holder);
                lifted.ghost = self.ghost(sources, &card, now);
                lifted.ghost.slot.add_css_class("edit-fresh");
            }
        }
        self.send(&lifted.ghost, to, motion::SPRING_FOLLOW);
    }

    fn outline(&self, outline: &gtk::Box, at: Option<Rect>) {
        outline.set_visible(at.is_some());
        if let Some(at) = at {
            outline.set_size_request(at.width, at.height);
            self.fixed.move_(outline, f64::from(at.x), f64::from(at.y));
        }
    }

    /// Lets go of what is in the hand at `x`, `y`. A card on a free place stays there; anything else goes back.
    fn put_down(&self, x: f64, y: f64) {
        self.carry(x, y);
        let Some(lifted) = self.hand.lifted.take() else {
            return;
        };
        self.remember();
        let Lifted {
            took,
            kind,
            size,
            lit,
            aim,
            ghost,
            outline,
            ..
        } = lifted;
        {
            // The one let go goes on from where the hand has it.
            let mut from = self.hand.from.borrow_mut();
            from.retain(|(held, _)| *held != kind);
            from.push((kind.clone(), ghost.at.get()));
        }
        self.unhand(&ghost, &outline);
        *self.focus_next.borrow_mut() = Some(Target::Widget(kind.clone()));
        let moved = kind.clone();
        match (took, aim) {
            (Took::Widget, Some((column, row))) => {
                if self.change(move |settings, board| move_to(settings, board, &moved, column, row))
                {
                    self.tell(&kind);
                }
            }
            (Took::Preview, Some((column, row))) => {
                if self.change(move |settings, board| add_at(settings, board, &moved, column, row))
                {
                    self.tell(&kind);
                }
            }
            (Took::Preview, None) => {
                // Back in the gallery, where it came from.
                self.focus_next.take();
                self.hand
                    .from
                    .borrow_mut()
                    .retain(|(held, _)| *held != kind);
            }
            (Took::Corner, _) if lit != size => {
                if self.change(move |settings, board| resize(settings, board, &moved, lit)) {
                    self.tell(&kind);
                } else {
                    self.refuse(NO_ROOM);
                }
            }
            _ => {}
        }
        self.later();
    }

    /// The hand is empty again, with nothing changed.
    fn let_fall(&self) {
        self.hand.pressed.take();
        let Some(lifted) = self.hand.lifted.take() else {
            return;
        };
        self.unhand(&lifted.ghost, &lifted.outline);
        self.later();
    }

    fn unhand(&self, ghost: &Shape, outline: &gtk::Box) {
        self.hand.moving.borrow_mut().clear();
        self.fixed.remove(&ghost.holder);
        self.fixed.remove(outline);
        self.window.remove_css_class("pulling");
        self.mind_tools();
    }

    /// While a corner is pulled, or cards are on their way, what is done to a widget is out of sight (css/drag.css)
    /// and takes no press either.
    fn mind_tools(&self) {
        let away = ["pulling", "moving"].map(|class| self.window.has_css_class(class));
        for (_, tool) in self.hand.tools.borrow().iter() {
            tool.set_can_target(!away.contains(&true));
        }
    }

    /// Notes where each widget is shown, for it to glide from after the change that is coming.
    pub(super) fn remember(&self) {
        let shapes = self.hand.shapes.borrow();
        let from = shapes
            .iter()
            .map(|(kind, shape)| (kind.clone(), shape.at.get()))
            .collect();
        self.hand.from.replace(from);
    }

    /// Sends each widget just drawn from where it was shown before to its place: about 280 ms, a touch past it.
    pub(super) fn settle(&self) {
        let from = self.hand.from.take();
        for (kind, shape) in self.hand.shapes.borrow().iter() {
            let to = shape.at.get();
            let Some(&(_, was)) = from.iter().find(|(held, _)| held == kind) else {
                continue;
            };
            if was == to {
                continue;
            }
            if (was.width, was.height) != (to.width, to.height) {
                shape.slot.add_css_class("edit-fresh");
            }
            self.window.add_css_class("moving");
            shape.set(&self.fixed, was);
            self.send(shape, to, motion::SPRING_OPEN);
        }
        self.mind_tools();
    }

    /// Sends `shape` to `to`, from wherever it is on its way.
    fn send(&self, shape: &Shape, to: Rect, spring: Spring) {
        if !motion::enabled() {
            shape.set(&self.fixed, to);
            self.window.remove_css_class("moving");
            self.mind_tools();
            return;
        }
        {
            let mut moving = self.hand.moving.borrow_mut();
            match moving
                .iter_mut()
                .find(|(held, _)| held.holder == shape.holder)
            {
                Some((_, glide)) => glide.go(spring, to),
                None => {
                    let mut glide = Glide::new(spring, shape.at.get());
                    glide.go(spring, to);
                    moving.push((shape.clone(), glide));
                }
            }
        }
        let me = self.me.clone();
        self.hand.drive.start(&self.fixed, move |time| {
            let Some(me) = me.upgrade() else {
                return false;
            };
            let mut moving = me.hand.moving.borrow_mut();
            moving.retain_mut(|(shape, glide)| {
                glide.step(time);
                shape.set(&me.fixed, glide.at());
                glide.running()
            });
            if moving.is_empty() {
                me.window.remove_css_class("moving");
                me.mind_tools();
            }
            !moving.is_empty()
        });
    }

    /// The corner of the widget of `kind`, drawn at `at`.
    pub(super) fn add_corner(&self, kind: &str, at: Rect) {
        let corner = corner();
        self.fixed.put(
            &corner,
            f64::from(at.x + at.width - GRIP_OVER),
            f64::from(at.y + at.height - GRIP_OVER),
        );
        let entry = (kind.to_owned(), corner.upcast::<gtk::Widget>());
        self.hand.tools.borrow_mut().push(entry.clone());
        self.hand.corners.borrow_mut().push(entry);
    }

    fn open_menu(&self, kind: &str, x: f64, y: f64) {
        let Some(sources) = self.sources.upgrade() else {
            return;
        };
        let board = self.board(&sources);
        let Some(now) = board.find(kind).map(|place| place.size) else {
            return;
        };
        let fits = |size| resize(&mut sources.settings.get(), &board, kind, size);
        let lines = menu::lines(sizes(kind), size_word, now, fits, true);
        let (me, kind) = (self.me.clone(), kind.to_owned());
        let popover = menu::open(&self.window, x, y, lines, move |choice| {
            let Some(me) = me.upgrade() else {
                return;
            };
            match choice {
                Choice::Size(size) => me.size(&kind, now, size),
                Choice::Remove => me.take_off(&kind),
                // Not offered here.
                Choice::Edit => {}
            }
        });
        if let Some(open) = self.hand.menu.replace(Some(popover)) {
            open.popdown();
        }
    }

    /// Gives the widget of `kind`, which has `now`, the size asked for.
    pub(super) fn size(&self, kind: &str, now: Size, size: Size) {
        self.remember();
        let sized = kind.to_owned();
        if self.change(move |settings, board| resize(settings, board, &sized, size)) {
            self.tell(kind);
        } else if size != now {
            // The size it has is pressed in again by the redraw; that is no refusal.
            self.refuse(NO_ROOM);
        }
    }

    /// Where the gallery can be pressed: all of it, or its header where it has stepped down.
    fn gallery_shown(&self) -> Option<Rect> {
        let (sheet, at) = self.sheet.borrow().clone()?;
        let mut at = at;
        if sheet.has_css_class("lowered") {
            at.y += super::LOWERED;
        }
        Some(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::edit::tests::{ROOM, on, place, tiny, with};
    use crate::widgets::grid::Size::{Large, Medium, Small};

    #[test]
    fn a_drag_aims_at_the_place_nearest_the_card_it_lifts() {
        let aim = |size, left, top| nearest(ROOM, (10, 5), size, left, top);
        // The grid starts 48 and 24 into the room, which is 32 down: places 184 apart.
        assert_eq!(aim(Small, 48, 56), Some((0, 0)));
        assert_eq!(aim(Small, 800, 78), Some((4, 0)));
        assert_eq!(aim(Small, 48 + 91, 56 + 93), Some((0, 1)));
        // Never further than the grid goes, for the size that is held.
        assert_eq!(aim(Small, 1800, 850), Some((9, 4)));
        assert_eq!(aim(Large, 1700, 780), Some((8, 3)));
        assert_eq!(aim(Medium, -40, 20), Some((0, 0)));
        // With the card's middle off the room there is nowhere to land.
        assert_eq!(aim(Small, -100, 56), None);
        assert_eq!(aim(Small, 48, -60), None);
        assert_eq!(aim(Small, 48, 950), None);
        assert_eq!(nearest(ROOM, (1, 1), Medium, 48, 56), None);
    }

    #[test]
    fn a_drag_ends_on_a_free_place_and_one_on_a_taken_place_goes_back() {
        let mut settings = with(&[place("weather", Small, 0, 0), place("note", Large, 4, 0)]);
        let before = settings.clone();
        let board = on(&settings);
        for (column, row) in [(4, 0), (5, 1), (0, 0), (10, 0), (0, 5)] {
            assert!(
                !move_to(&mut settings, &board, "weather", column, row),
                "{column} {row}"
            );
        }
        assert_eq!(settings, before);
        assert!(move_to(&mut settings, &board, "weather", 6, 2));
        assert_eq!(settings.layout[0], place("weather", Small, 6, 2));
        assert_eq!(settings.layout[1], before.layout[1]);
        // A large one may lie on its own old places.
        let board = on(&settings);
        assert!(move_to(&mut settings, &board, "note", 5, 0));
        assert_eq!(settings.layout[1], place("note", Large, 5, 0));
        // One that has gone since it was taken up is not put back.
        let board = on(&settings);
        assert!(!move_to(&mut settings, &board, "battery", 0, 0));
    }

    #[test]
    fn a_preview_dragged_onto_a_free_place_is_put_out_small_there() {
        let mut settings = with(&[place("clock", Large, 0, 0)]);
        settings.hidden = vec!["weather".to_owned()];
        let board = on(&settings);
        assert!(!add_at(&mut settings, &board, "weather", 1, 1));
        // One of each.
        assert!(!add_at(&mut settings, &board, "clock", 5, 0));
        assert!(add_at(&mut settings, &board, "weather", 5, 2));
        assert_eq!(settings.layout[1], place("weather", Small, 5, 2));
        assert!(settings.shows("weather"));
        let before = settings.clone();
        assert!(!add_at(&mut settings, &tiny(&before), "note", 0, 0));
        assert_eq!(settings, before);
    }

    /// Half way over the next place, that size lights up.
    #[test]
    fn a_pulled_corner_asks_for_the_size_it_is_half_way_over() {
        let far = 2000;
        let pull = |x, y| pulled("note", x, y, far);
        assert_eq!(pull(168, 168), Small);
        assert_eq!(pull(267, 168), Small);
        assert_eq!(pull(268, 168), Medium);
        assert_eq!(pull(400, 267), Medium);
        assert_eq!(pull(268, 268), Large);
        // Tall alone is no size.
        assert_eq!(pull(168, 500), Small);
        assert_eq!(pull(-30, -30), Small);
        // The meal has no large one.
        assert_eq!(pulled("manor-meal", 400, 400, far), Medium);
        // At the grid's right edge there is no next place: half the margin past it will do.
        assert_eq!(pulled("note", 180, 168, 168), Small);
        assert_eq!(pulled("note", 192, 168, 168), Medium);
    }

    #[test]
    fn a_pulled_card_follows_the_pointer_from_one_place_to_its_largest() {
        assert_eq!(stretched("note", 250, 190), (250, 190));
        assert_eq!(stretched("note", 20, -10), (168, 168));
        assert_eq!(stretched("note", 900, 900), (352, 352));
        assert_eq!(stretched("manor-meal", 900, 900), (352, 168));
    }

    #[test]
    fn a_glide_goes_from_one_rectangle_to_another_and_stops() {
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let from = rect(0, 0, 168, 168);
        let to = rect(184, 40, 352, 168);
        let mut glide = Glide::new(motion::SPRING_OPEN, from);
        assert!(!glide.running());
        glide.go(motion::SPRING_OPEN, to);
        let mut widest = 0;
        let mut time = 0;
        while glide.running() && time < 2_000_000 {
            glide.step(time);
            widest = widest.max(glide.at().width);
            time += 16_667;
        }
        assert_eq!(glide.at(), to);
        // "A touch past its place", and done in about 280 ms.
        assert!(widest > to.width && widest < to.width + 12, "{widest}");
        assert!(time < 450_000, "{time}");
    }

    #[test]
    fn a_narrow_widgets_size_buttons_clear_its_corner() {
        let at = |width| Rect {
            x: 100,
            y: 100,
            width,
            height: 168,
        };
        // Across the bottom edge where the corner is well beside them; below it where it would be under them.
        assert_eq!(bar_top(at(352)), 100 + 168 - 14);
        assert!(bar_top(at(168)) >= 100 + 168 + 4);
    }
}
