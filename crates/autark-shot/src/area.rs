//! The chosen area's geometry on the options bar: which of its handles, edges or inside a point is on, what a drag
//! of that makes of it, and what the arrow keys do. No toolkit in here, so it is tested on its own.

/// A rectangle by its sides, in the surface's logical pixels. Always `left <= right` and `top <= bottom`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

/// What a press on the area takes hold of: a side or corner to resize from (`h` and `v` are -1 for the left or top
/// edge, 1 for the right or bottom, 0 for neither), or the whole of it to move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Resize { h: i8, v: i8 },
    Move,
}

/// How near a handle or an edge a press has to be, in pixels.
pub const REACH: f64 = 8.0;

/// The smallest an area is made by resizing or arrow keys: the capture wants more than one pixel each way.
const SMALLEST: f64 = 2.0;

impl Rect {
    /// The rectangle between two corners, in either order.
    pub fn from_corners(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self {
            left: x0.min(x1),
            top: y0.min(y1),
            right: x0.max(x1),
            bottom: y0.max(y1),
        }
    }

    #[cfg(test)]
    pub fn width(&self) -> f64 {
        self.right - self.left
    }

    #[cfg(test)]
    pub fn height(&self) -> f64 {
        self.bottom - self.top
    }
}

impl Grab {
    /// The pointer cursor that says what a press here would do.
    pub fn cursor(self) -> &'static str {
        match self {
            Grab::Move => "move",
            Grab::Resize { h, v } => match (h, v) {
                (-1, -1) => "nw-resize",
                (0, -1) => "n-resize",
                (1, -1) => "ne-resize",
                (-1, 0) => "w-resize",
                (1, 0) => "e-resize",
                (-1, 1) => "sw-resize",
                (0, 1) => "s-resize",
                _ => "se-resize",
            },
        }
    }
}

/// What a press at (x, y) takes hold of: the nearest of the eight handles, else a side of the rectangle, else
/// the inside to move it. Outside all of that is nothing: a press there starts a new area.
pub fn hit(rect: Rect, x: f64, y: f64, reach: f64) -> Option<Grab> {
    let (mid_x, mid_y) = (
        (rect.left + rect.right) / 2.0,
        (rect.top + rect.bottom) / 2.0,
    );
    let along = |side: i8, low: f64, mid: f64, high: f64| match side {
        -1 => low,
        0 => mid,
        _ => high,
    };
    let mut nearest: Option<(f64, Grab)> = None;
    for h in [-1i8, 0, 1] {
        for v in [-1i8, 0, 1] {
            if h == 0 && v == 0 {
                continue;
            }
            let (hx, hy) = (
                along(h, rect.left, mid_x, rect.right),
                along(v, rect.top, mid_y, rect.bottom),
            );
            let distance = (x - hx).hypot(y - hy);
            if distance <= reach && nearest.is_none_or(|(best, _)| distance < best) {
                nearest = Some((distance, Grab::Resize { h, v }));
            }
        }
    }
    if let Some((_, grab)) = nearest {
        return Some(grab);
    }
    // A side between the handles: within reach of the line, and of the rectangle's extent along it.
    let within_x = x >= rect.left - reach && x <= rect.right + reach;
    let within_y = y >= rect.top - reach && y <= rect.bottom + reach;
    let h = if within_y && (x - rect.left).abs() <= reach {
        -1
    } else if within_y && (x - rect.right).abs() <= reach {
        1
    } else {
        0
    };
    let v = if within_x && (y - rect.top).abs() <= reach {
        -1
    } else if within_x && (y - rect.bottom).abs() <= reach {
        1
    } else {
        0
    };
    if h != 0 || v != 0 {
        return Some(Grab::Resize { h, v });
    }
    (x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom).then_some(Grab::Move)
}

/// `rect` as it is once `grab` has been dragged by (dx, dy) from where it was pressed, kept inside `bounds` (width,
/// height). A side dragged past the one across from it makes the area the other way round, as dragging a new one does.
pub fn drag(rect: Rect, grab: Grab, dx: f64, dy: f64, bounds: (f64, f64)) -> Rect {
    let (width, height) = bounds;
    match grab {
        Grab::Move => translate(rect, dx, dy, bounds),
        Grab::Resize { h, v } => {
            let (mut left, mut top, mut right, mut bottom) =
                (rect.left, rect.top, rect.right, rect.bottom);
            match h {
                -1 => left = (rect.left + dx).clamp(0.0, width),
                1 => right = (rect.right + dx).clamp(0.0, width),
                _ => {}
            }
            match v {
                -1 => top = (rect.top + dy).clamp(0.0, height),
                1 => bottom = (rect.bottom + dy).clamp(0.0, height),
                _ => {}
            }
            Rect::from_corners(left, top, right, bottom)
        }
    }
}

/// `rect` moved by (dx, dy), stopping at the edges of `bounds` with its size kept.
pub fn translate(rect: Rect, dx: f64, dy: f64, bounds: (f64, f64)) -> Rect {
    let dx = dx.clamp(-rect.left, (bounds.0 - rect.right).max(-rect.left));
    let dy = dy.clamp(-rect.top, (bounds.1 - rect.bottom).max(-rect.top));
    Rect {
        left: rect.left + dx,
        top: rect.top + dy,
        right: rect.right + dx,
        bottom: rect.bottom + dy,
    }
}

/// `rect` with its right and bottom sides moved by (dx, dy): what Ctrl and the arrow keys do. It does not get
/// smaller than two pixels each way, nor larger than `bounds`.
pub fn resize_by(rect: Rect, dx: f64, dy: f64, bounds: (f64, f64)) -> Rect {
    Rect {
        right: (rect.right + dx).clamp((rect.left + SMALLEST).min(bounds.0), bounds.0),
        bottom: (rect.bottom + dy).clamp((rect.top + SMALLEST).min(bounds.1), bounds.1),
        ..rect
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        left: 100.0,
        top: 100.0,
        right: 300.0,
        bottom: 200.0,
    };
    const SCREEN: (f64, f64) = (800.0, 600.0);

    #[test]
    fn handles_edges_and_inside_are_told_apart() {
        let corner = Some(Grab::Resize { h: -1, v: -1 });
        assert_eq!(hit(AREA, 100.0, 100.0, REACH), corner);
        assert_eq!(hit(AREA, 95.0, 104.0, REACH), corner);
        assert_eq!(
            hit(AREA, 200.0, 100.0, REACH),
            Some(Grab::Resize { h: 0, v: -1 })
        );
        assert_eq!(
            hit(AREA, 300.0, 150.0, REACH),
            Some(Grab::Resize { h: 1, v: 0 })
        );
        assert_eq!(
            hit(AREA, 300.0, 200.0, REACH),
            Some(Grab::Resize { h: 1, v: 1 })
        );
        // Along a side, away from its handle.
        assert_eq!(
            hit(AREA, 150.0, 197.0, REACH),
            Some(Grab::Resize { h: 0, v: 1 })
        );
        assert_eq!(hit(AREA, 200.0, 150.0, REACH), Some(Grab::Move));
        // Outside: a new area.
        assert_eq!(hit(AREA, 50.0, 50.0, REACH), None);
        assert_eq!(hit(AREA, 200.0, 250.0, REACH), None);
        // On the line of a side, but far past its end.
        assert_eq!(hit(AREA, 100.0, 400.0, REACH), None);
    }

    #[test]
    fn the_nearer_handle_wins_on_a_small_area() {
        let small = Rect::from_corners(100.0, 100.0, 112.0, 112.0);
        assert_eq!(
            hit(small, 111.0, 111.0, REACH),
            Some(Grab::Resize { h: 1, v: 1 })
        );
        assert_eq!(
            hit(small, 101.0, 101.0, REACH),
            Some(Grab::Resize { h: -1, v: -1 })
        );
    }

    #[test]
    fn a_handle_resizes_from_its_own_side_only() {
        let wider = drag(AREA, Grab::Resize { h: 1, v: 0 }, 50.0, 30.0, SCREEN);
        assert_eq!(
            wider,
            Rect {
                right: 350.0,
                ..AREA
            }
        );
        let corner = drag(AREA, Grab::Resize { h: -1, v: -1 }, -20.0, 10.0, SCREEN);
        assert_eq!(
            (corner.left, corner.top, corner.right, corner.bottom),
            (80.0, 110.0, 300.0, 200.0)
        );
    }

    #[test]
    fn resizing_stops_at_the_screen_and_may_turn_the_area_over() {
        let at_edge = drag(AREA, Grab::Resize { h: 1, v: 1 }, 5000.0, 5000.0, SCREEN);
        assert_eq!((at_edge.right, at_edge.bottom), (800.0, 600.0));
        let over = drag(AREA, Grab::Resize { h: -1, v: 0 }, 250.0, 0.0, SCREEN);
        assert_eq!((over.left, over.right), (300.0, 350.0));
    }

    #[test]
    fn moving_keeps_the_size_and_stays_on_the_screen() {
        let moved = drag(AREA, Grab::Move, 40.0, -20.0, SCREEN);
        assert_eq!(
            (moved.left, moved.top, moved.width(), moved.height()),
            (140.0, 80.0, 200.0, 100.0)
        );
        let far = drag(AREA, Grab::Move, -9000.0, 9000.0, SCREEN);
        assert_eq!(
            (far.left, far.bottom, far.width(), far.height()),
            (0.0, 600.0, 200.0, 100.0)
        );
        let right = drag(AREA, Grab::Move, 9000.0, 0.0, SCREEN);
        assert_eq!(right.right, 800.0);
    }

    #[test]
    fn arrow_keys_move_and_ctrl_arrows_resize() {
        let nudged = translate(AREA, 1.0, 0.0, SCREEN);
        assert_eq!((nudged.left, nudged.right), (101.0, 301.0));
        let grown = resize_by(AREA, 10.0, 1.0, SCREEN);
        assert_eq!(
            (grown.left, grown.top, grown.right, grown.bottom),
            (100.0, 100.0, 310.0, 201.0)
        );
        // Not smaller than two pixels, not past the screen.
        let thin = resize_by(AREA, -9000.0, -9000.0, SCREEN);
        assert_eq!((thin.width(), thin.height()), (2.0, 2.0));
        assert_eq!(resize_by(AREA, 9000.0, 0.0, SCREEN).right, 800.0);
    }

    #[test]
    fn every_grab_has_a_cursor() {
        assert_eq!(Grab::Move.cursor(), "move");
        assert_eq!(Grab::Resize { h: -1, v: 1 }.cursor(), "sw-resize");
        assert_eq!(Grab::Resize { h: 0, v: -1 }.cursor(), "n-resize");
        assert_eq!(Grab::Resize { h: 1, v: 1 }.cursor(), "se-resize");
    }
}
