//! A tab's panes: `Tree` says how they divide the space between them, and `Splits`, the notebook's page, lays their
//! widgets out by it.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, subclass};
use vte::Terminal;

use crate::pane::Pane;

/// Pixels between two panes, where the line that divides them is drawn.
const GAP: i32 = 1;
/// How far one press moves a divider, as a share of the space it divides.
const STEP: f64 = 0.05;
/// The least share of that space either side of a divider is left with.
const LEAST: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// Side by side.
    Across,
    /// One above the other.
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Across,
            Self::Up | Self::Down => Axis::Down,
        }
    }

    /// Towards the second side of a split: right or down.
    fn onward(self) -> bool {
        matches!(self, Self::Right | Self::Down)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Where everything goes: each leaf, and each divider with the axis of its split, in the tree's order.
pub struct Layout<L> {
    pub leaves: Vec<(L, Area)>,
    pub dividers: Vec<(Axis, Area)>,
}

/// Panes as a tree of splits in two: `share` is how much of the space the first side has.
#[derive(Clone, Debug, PartialEq)]
pub enum Tree<L> {
    Leaf(L),
    Split {
        axis: Axis,
        share: f64,
        first: Box<Tree<L>>,
        second: Box<Tree<L>>,
    },
}

impl<L: Clone + PartialEq> Tree<L> {
    /// Left to right, top to bottom.
    pub fn leaves(&self) -> Vec<L> {
        match self {
            Self::Leaf(leaf) => vec![leaf.clone()],
            Self::Split { first, second, .. } => [first.leaves(), second.leaves()].concat(),
        }
    }

    fn contains(&self, wanted: &L) -> bool {
        match self {
            Self::Leaf(leaf) => leaf == wanted,
            Self::Split { first, second, .. } => first.contains(wanted) || second.contains(wanted),
        }
    }

    /// Halves the space of `at` along `axis`, with `new` to its right or below it. False if `at` isn't there.
    pub fn split(&mut self, at: &L, axis: Axis, new: L) -> bool {
        match self {
            Self::Leaf(leaf) if leaf == at => {
                *self = Self::Split {
                    axis,
                    share: 0.5,
                    first: Box::new(Self::Leaf(leaf.clone())),
                    second: Box::new(Self::Leaf(new)),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                if first.contains(at) {
                    first.split(at, axis, new)
                } else {
                    second.split(at, axis, new)
                }
            }
        }
    }

    /// Takes `gone` out, giving its space to what it was split from, and returns the leaf there that was next to it. None,
    /// with the tree as it was, when `gone` isn't there or is all there is.
    pub fn remove(&mut self, gone: &L) -> Option<L> {
        let Self::Split { first, second, .. } = self else {
            return None;
        };
        let is_gone = |side: &Self| matches!(side, Self::Leaf(leaf) if leaf == gone);
        if is_gone(first) {
            let stays = (**second).clone();
            let next = stays.leaves().into_iter().next();
            *self = stays;
            next
        } else if is_gone(second) {
            let stays = (**first).clone();
            let next = stays.leaves().pop();
            *self = stays;
            next
        } else {
            first.remove(gone).or_else(|| second.remove(gone))
        }
    }

    /// The least length the whole can have along `axis`, when each leaf needs `least` of it.
    pub fn length(&self, axis: Axis, gap: i32, least: &impl Fn(&L, Axis) -> i32) -> i32 {
        match self {
            Self::Leaf(leaf) => least(leaf, axis),
            Self::Split {
                axis: split,
                first,
                second,
                ..
            } => {
                let (first, second) = (
                    first.length(axis, gap, least),
                    second.length(axis, gap, least),
                );
                if *split == axis {
                    first + gap + second
                } else {
                    first.max(second)
                }
            }
        }
    }

    /// Divides `area` between the leaves by the shares, keeping each side its least length while there is room for both.
    pub fn layout(&self, area: Area, gap: i32, least: &impl Fn(&L, Axis) -> i32) -> Layout<L> {
        let mut layout = Layout {
            leaves: Vec::new(),
            dividers: Vec::new(),
        };
        self.place(area, gap, least, &mut layout);
        layout
    }

    fn place(
        &self,
        area: Area,
        gap: i32,
        least: &impl Fn(&L, Axis) -> i32,
        layout: &mut Layout<L>,
    ) {
        match self {
            Self::Leaf(leaf) => layout.leaves.push((leaf.clone(), area)),
            Self::Split {
                axis,
                share,
                first,
                second,
            } => {
                let across = *axis == Axis::Across;
                let room = (if across { area.width } else { area.height } - gap).max(0);
                let low = first.length(*axis, gap, least);
                let high = room - second.length(*axis, gap, least);
                let mut near = (f64::from(room) * share).round() as i32;
                if low <= high {
                    near = near.clamp(low, high);
                }
                // The part of `area` that starts `from` along the axis and is `length` long.
                let part = |from: i32, length: i32| {
                    if across {
                        Area {
                            x: area.x + from,
                            width: length,
                            ..area
                        }
                    } else {
                        Area {
                            y: area.y + from,
                            height: length,
                            ..area
                        }
                    }
                };
                first.place(part(0, near), gap, least, layout);
                layout.dividers.push((*axis, part(near, gap)));
                second.place(part(near + gap, room - near), gap, least, layout);
            }
        }
    }

    /// The leaf to go to from `from`: of those on that side, the nearest, and of those the one that runs along most of it.
    pub fn neighbour(&self, from: &L, toward: Direction) -> Option<L> {
        // Large enough that rounding to whole units doesn't matter.
        let square = Area {
            x: 0,
            y: 0,
            width: 10_000,
            height: 10_000,
        };
        let leaves = self.layout(square, 0, &|_, _| 0).leaves;
        let here = leaves.iter().find(|(leaf, _)| leaf == from)?.1;
        leaves
            .iter()
            .filter_map(|(leaf, there)| {
                let distance = match toward {
                    Direction::Left => here.x - (there.x + there.width),
                    Direction::Right => there.x - (here.x + here.width),
                    Direction::Up => here.y - (there.y + there.height),
                    Direction::Down => there.y - (here.y + here.height),
                };
                let shared = if toward.axis() == Axis::Across {
                    (here.y + here.height).min(there.y + there.height) - here.y.max(there.y)
                } else {
                    (here.x + here.width).min(there.x + there.width) - here.x.max(there.x)
                };
                (distance >= 0 && shared > 0).then_some(((distance, -shared), leaf))
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, leaf)| leaf.clone())
    }

    /// Moves a divider beside `leaf` one step `toward`: the one on that side of it if there is one, else the one on the
    /// other. False when nothing divides it along that axis.
    pub fn resize(&mut self, leaf: &L, toward: Direction) -> bool {
        self.nudge(leaf, toward, true) || self.nudge(leaf, toward, false)
    }

    /// Moves the innermost divider around `leaf` that runs across `toward`; with `facing`, only one on that side of it.
    fn nudge(&mut self, leaf: &L, toward: Direction, facing: bool) -> bool {
        let Self::Split {
            axis,
            share,
            first,
            second,
        } = self
        else {
            return false;
        };
        let near = first.contains(leaf);
        let side = if near { first } else { second };
        if !side.contains(leaf) {
            return false;
        }
        if side.nudge(leaf, toward, facing) {
            return true;
        }
        // The divider is onward of the first side and back from the second.
        if *axis != toward.axis() || (facing && near != toward.onward()) {
            return false;
        }
        let step = if toward.onward() { STEP } else { -STEP };
        *share = (*share + step).clamp(LEAST, 1.0 - LEAST);
        true
    }
}

glib::wrapper! {
    pub struct Splits(ObjectSubclass<imp::Splits>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// What a `Splits` holds.
struct State {
    tree: Tree<Terminal>,
    /// The pane the keys go to, or did before something else took them.
    current: Terminal,
    /// Whether the current pane has the whole tab to itself.
    zoomed: bool,
    /// The lines between panes, one for each split.
    dividers: Vec<gtk::Separator>,
}

/// The least length of a terminal's pane.
fn least(terminal: &Terminal, axis: Axis) -> i32 {
    let orientation = match axis {
        Axis::Across => gtk::Orientation::Horizontal,
        Axis::Down => gtk::Orientation::Vertical,
    };
    terminal
        .parent()
        .map_or(0, |pane| pane.measure(orientation, -1).0)
}

impl Splits {
    /// A tab with one pane in it.
    pub fn new(pane: Pane) -> Self {
        let this: Self = glib::Object::new();
        pane.overlay.set_parent(&this);
        this.imp().state.replace(Some(State {
            tree: Tree::Leaf(pane.terminal.clone()),
            current: pane.terminal,
            zoomed: false,
            dividers: Vec::new(),
        }));
        this
    }

    /// Reads the state. Nothing that can run a signal handler belongs in `read` or `change`.
    fn read<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(self.imp().state.borrow().as_ref().expect("made by new"))
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(self.imp().state.borrow_mut().as_mut().expect("made by new"))
    }

    pub fn terminals(&self) -> Vec<Terminal> {
        self.read(|state| state.tree.leaves())
    }

    pub fn current(&self) -> Terminal {
        self.read(|state| state.current.clone())
    }

    /// Notes which pane has the keys.
    pub fn set_current(&self, terminal: &Terminal) {
        if self.read(|state| state.tree.contains(terminal) && state.current != *terminal) {
            self.unzoom();
            self.change(|state| state.current = terminal.clone());
        }
    }

    /// Whether the current pane has room to be two along `axis`.
    pub fn fits(&self, axis: Axis) -> bool {
        let (tree, current) = self.read(|state| (state.tree.clone(), state.current.clone()));
        let need = 2 * least(&current, axis) + GAP;
        tree.layout(self.area(), GAP, &least)
            .leaves
            .iter()
            .any(|(terminal, area)| {
                let length = match axis {
                    Axis::Across => area.width,
                    Axis::Down => area.height,
                };
                *terminal == current && length >= need
            })
    }

    /// Puts `pane` to the right of the current one or below it, and makes it the current one.
    pub fn split(&self, axis: Axis, pane: Pane) {
        self.unzoom();
        pane.overlay.set_parent(self);
        let line = gtk::Separator::new(gtk::Orientation::Horizontal);
        line.set_parent(self);
        self.change(|state| {
            state
                .tree
                .split(&state.current, axis, pane.terminal.clone());
            state.current = pane.terminal;
            state.dividers.push(line);
        });
        self.turn_dividers();
    }

    /// Takes a pane out. False, with nothing done, when it is the only one: the tab goes instead.
    pub fn remove(&self, terminal: &Terminal) -> bool {
        if self.read(|state| state.tree.leaves().len() < 2 || !state.tree.contains(terminal)) {
            return false;
        }
        // A hidden pane can go and leave a zoomed one as it is, while there is still a pane for it to be zoomed over.
        if self.read(|state| state.current == *terminal || state.tree.leaves().len() == 2) {
            self.unzoom();
        }
        let line = self.change(|state| {
            if let Some(next) = state.tree.remove(terminal)
                && state.current == *terminal
            {
                state.current = next;
            }
            state.dividers.pop()
        });
        if let Some(pane) = Pane::of(terminal) {
            pane.overlay.unparent();
        }
        if let Some(line) = line {
            line.unparent();
        }
        self.turn_dividers();
        true
    }

    /// The pane to go to from the current one.
    pub fn neighbour(&self, toward: Direction) -> Option<Terminal> {
        self.read(|state| state.tree.neighbour(&state.current, toward))
    }

    /// Moves a divider beside the current pane.
    pub fn resize(&self, toward: Direction) {
        self.unzoom();
        if self.change(|state| state.tree.resize(&state.current, toward)) {
            self.queue_allocate();
        }
    }

    /// Gives the current pane the whole tab, or gives the others their places back.
    pub fn toggle_zoom(&self) {
        let zoom = self.read(|state| !state.zoomed && state.tree.leaves().len() > 1);
        self.show_only_current(zoom);
    }

    fn unzoom(&self) {
        if self.read(|state| state.zoomed) {
            self.show_only_current(false);
        }
    }

    fn show_only_current(&self, zoomed: bool) {
        let current = self.change(|state| {
            state.zoomed = zoomed;
            state.current.clone()
        });
        let shown = Pane::of(&current).map(|pane| pane.overlay.upcast::<gtk::Widget>());
        let mut child = self.first_child();
        while let Some(widget) = child {
            widget.set_child_visible(!zoomed || Some(&widget) == shown.as_ref());
            child = widget.next_sibling();
        }
        self.queue_resize();
    }

    /// Each line runs across the axis of its split.
    fn turn_dividers(&self) {
        let (tree, dividers) = self.read(|state| (state.tree.clone(), state.dividers.clone()));
        let splits = tree.layout(self.area(), GAP, &|_, _| 0).dividers;
        for (line, (axis, _)) in dividers.iter().zip(splits) {
            line.set_orientation(match axis {
                Axis::Across => gtk::Orientation::Vertical,
                Axis::Down => gtk::Orientation::Horizontal,
            });
        }
        self.queue_resize();
    }

    fn area(&self) -> Area {
        Area {
            x: 0,
            y: 0,
            width: self.width(),
            height: self.height(),
        }
    }
}

/// Gives a child its place.
fn put(child: &impl IsA<gtk::Widget>, area: Area) {
    // GTK wants a widget measured before it is given a size.
    let _ = child.measure(gtk::Orientation::Horizontal, -1);
    let _ = child.measure(gtk::Orientation::Vertical, area.width);
    child.size_allocate(
        &gtk::Allocation::new(area.x, area.y, area.width, area.height),
        -1,
    );
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Splits {
        pub(super) state: RefCell<Option<State>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Splits {
        const NAME: &'static str = "AutarkTerminalSplits";
        type Type = super::Splits;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Splits {
        fn dispose(&self) {
            self.state.take();
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl subclass::widget::WidgetImpl for Splits {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(tree) = self.state.borrow().as_ref().map(|state| state.tree.clone()) else {
                return (0, 0, -1, -1);
            };
            // A tab with one pane is as that pane is.
            if let Tree::Leaf(terminal) = &tree {
                return terminal
                    .parent()
                    .map_or((0, 0, -1, -1), |pane| pane.measure(orientation, for_size));
            }
            let axis = match orientation {
                gtk::Orientation::Horizontal => Axis::Across,
                _ => Axis::Down,
            };
            let length = tree.length(axis, GAP, &least);
            (length, length, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let Some((tree, current, zoomed, dividers)) =
                self.state.borrow().as_ref().map(|state| {
                    (
                        state.tree.clone(),
                        state.current.clone(),
                        state.zoomed,
                        state.dividers.clone(),
                    )
                })
            else {
                return;
            };
            let area = Area {
                x: 0,
                y: 0,
                width,
                height,
            };
            // A zoomed pane is given everything; the hidden ones keep the size they had, so their programs see no change.
            if zoomed {
                if let Some(pane) = Pane::of(&current) {
                    put(&pane.overlay, area);
                }
                return;
            }
            let layout = tree.layout(area, GAP, &least);
            for (terminal, area) in layout.leaves {
                if let Some(pane) = Pane::of(&terminal) {
                    put(&pane.overlay, area);
                }
            }
            for (line, (_, area)) in dividers.iter().zip(layout.dividers) {
                put(line, area);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 on the left, 2 above 3 on the right.
    fn three() -> Tree<u32> {
        let mut tree = Tree::Leaf(1);
        assert!(tree.split(&1, Axis::Across, 2));
        assert!(tree.split(&2, Axis::Down, 3));
        tree
    }

    fn areas(tree: &Tree<u32>, least: i32) -> Vec<(u32, i32, i32, i32, i32)> {
        let area = Area {
            x: 0,
            y: 0,
            width: 101,
            height: 61,
        };
        tree.layout(area, 1, &|_, _| least)
            .leaves
            .into_iter()
            .map(|(leaf, at)| (leaf, at.x, at.y, at.width, at.height))
            .collect()
    }

    #[test]
    fn a_split_halves_one_pane_and_the_new_one_comes_after_it() {
        let mut tree = three();
        assert_eq!(tree.leaves(), [1, 2, 3]);
        assert_eq!(
            areas(&tree, 0),
            [(1, 0, 0, 50, 61), (2, 51, 0, 50, 30), (3, 51, 31, 50, 30)]
        );
        assert!(!tree.split(&9, Axis::Across, 4));
        assert_eq!(tree.leaves(), [1, 2, 3]);
    }

    #[test]
    fn a_closed_panes_space_goes_to_what_it_was_split_from() {
        let mut tree = three();
        assert_eq!(tree.remove(&2), Some(3));
        assert_eq!(areas(&tree, 0), [(1, 0, 0, 50, 61), (3, 51, 0, 50, 61)]);
        assert_eq!(tree.remove(&3), Some(1));
        assert_eq!(tree, Tree::Leaf(1));
        assert_eq!(tree.remove(&1), None, "the last pane stays");

        let mut tree = three();
        assert_eq!(tree.remove(&1), Some(2), "a whole side takes the place");
        assert_eq!(tree.leaves(), [2, 3]);
        assert_eq!(tree.remove(&9), None);
    }

    #[test]
    fn each_side_keeps_its_least_length_while_there_is_room() {
        let mut tree = Tree::Leaf(1);
        tree.split(&1, Axis::Across, 2);
        tree.split(&2, Axis::Across, 3);
        // Halves of 100 would leave 2 and 3 with 25 and 24; they need 30 each.
        assert_eq!(
            areas(&tree, 30),
            [(1, 0, 0, 39, 61), (2, 40, 0, 30, 61), (3, 71, 0, 30, 61)]
        );
        assert_eq!(tree.length(Axis::Across, 1, &|_, _| 30), 92);
        assert_eq!(tree.length(Axis::Down, 1, &|_, _| 30), 30);
    }

    #[test]
    fn the_arrows_go_to_the_pane_on_that_side() {
        use Direction::{Down, Left, Right, Up};
        let tree = three();
        assert_eq!(tree.neighbour(&1, Right), Some(2), "level: the first");
        assert_eq!(tree.neighbour(&3, Left), Some(1));
        assert_eq!(tree.neighbour(&3, Up), Some(2));
        assert_eq!(tree.neighbour(&2, Down), Some(3));
        assert_eq!(tree.neighbour(&1, Left), None);
        assert_eq!(tree.neighbour(&1, Down), None);
        // Two by two: straight across, not diagonally; and past nothing to the far pane.
        let mut grid = three();
        grid.split(&1, Axis::Down, 4);
        assert_eq!(grid.neighbour(&4, Right), Some(3));
        assert_eq!(grid.neighbour(&3, Left), Some(4));
        // The one that runs along most of it.
        let mut uneven = three();
        uneven.resize(&3, Up);
        uneven.resize(&3, Up);
        assert_eq!(uneven.neighbour(&1, Right), Some(3));
    }

    #[test]
    fn a_resize_moves_the_divider_the_way_the_arrow_points() {
        use Direction::{Down, Left, Right, Up};
        let widths =
            |tree: &Tree<u32>| areas(tree, 0).iter().map(|area| area.3).collect::<Vec<_>>();
        let mut tree = three();
        assert!(tree.resize(&1, Right));
        assert_eq!(widths(&tree), [55, 45, 45]);
        // From the other side of the same divider it moves the same way.
        assert!(tree.resize(&3, Right));
        assert_eq!(widths(&tree), [60, 40, 40]);
        assert!(tree.resize(&1, Left));
        assert_eq!(widths(&tree), [55, 45, 45]);
        assert!(tree.resize(&2, Down));
        assert!(!tree.resize(&1, Up), "nothing above or below it");
        assert!(!Tree::Leaf(1).resize(&1, Right));
        for _ in 0..40 {
            tree.resize(&1, Right);
        }
        assert_eq!(widths(&tree), [90, 10, 10]);

        // Of two dividers, the one on the side the arrow points to.
        let mut row = Tree::Leaf(1);
        row.split(&1, Axis::Across, 2);
        row.split(&2, Axis::Across, 3);
        let before = widths(&row);
        assert!(row.resize(&2, Left));
        assert_eq!(widths(&row)[0], before[0] - 5, "its left one");
        let before = widths(&row);
        assert!(row.resize(&2, Right));
        assert_eq!(widths(&row)[0], before[0], "its right one");
        assert!(widths(&row)[1] > before[1]);
    }
}
