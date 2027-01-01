//! The desktop's grid and where each widget sits on it: places 168 square with 16 between, starting 48 from the
//! left and 24 under the bar, ending 40 above the dock, or nearer where that makes one more row or column. At
//! 1920 x 1080 that is ten by five.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Size {
    /// One place.
    Small,
    /// Two side by side.
    Medium,
    /// Two by two.
    Large,
}

/// The side of a place, and the space between two.
pub const PLACE: i32 = 168;
pub const GAP: i32 = 16;
/// The room around the grid: left of it, between the bar and it, and between it and the dock.
pub const LEFT: i32 = 48;
pub const TOP: i32 = 24;
pub const BOTTOM: i32 = 40;
/// How far the margin right of the grid, and the one under it, give way for one more column or row, so that no
/// screen loses one for a few pixels: down to 32 and to 24.
const GIVE: i32 = 16;

impl Size {
    /// As `widgets.toml` writes it.
    pub fn key(self) -> &'static str {
        match self {
            Size::Small => "small",
            Size::Medium => "medium",
            Size::Large => "large",
        }
    }

    /// Columns and rows.
    pub fn span(self) -> (u32, u32) {
        match self {
            Size::Small => (1, 1),
            Size::Medium => (2, 1),
            Size::Large => (2, 2),
        }
    }

    /// Width and height.
    pub fn pixels(self) -> (i32, i32) {
        let (columns, rows) = self.span();
        let side = |places: u32| places as i32 * (PLACE + GAP) - GAP;
        (side(columns), side(rows))
    }
}

/// The top left of a place, from that of the room the bar and the dock leave.
pub fn origin(column: u32, row: u32) -> (i32, i32) {
    (
        LEFT + column as i32 * (PLACE + GAP),
        TOP + row as i32 * (PLACE + GAP),
    )
}

/// A widget and its place, as `widgets.toml` keeps it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Place {
    pub kind: String,
    pub size: Size,
    pub column: u32,
    pub row: u32,
}

/// The layout of someone who has none.
pub fn first_layout() -> Vec<Place> {
    use Size::{Large, Medium, Small};
    [
        ("clock", Large, 0, 0),
        ("manor-coming-up", Medium, 2, 0),
        ("weather", Small, 2, 1),
        ("manor-chores", Small, 3, 1),
        ("battery", Medium, 0, 2),
        ("resources", Medium, 2, 2),
        ("note", Large, 8, 0),
        ("manor-fridge-power", Medium, 8, 2),
        ("manor-meal", Small, 8, 3),
        ("manor-groceries", Small, 9, 3),
    ]
    .map(|(kind, size, column, row)| Place {
        kind: kind.to_owned(),
        size,
        column,
        row,
    })
    .to_vec()
}

/// How many columns and rows fit in a room of `width` by `height`, which is what the bar and the dock leave.
pub fn places(width: i32, height: i32) -> (u32, u32) {
    let fit = |room: i32| (room + GAP).max(0) as u32 / (PLACE + GAP) as u32;
    (
        fit(width - 2 * LEFT + GIVE),
        fit(height - TOP - BOTTOM + GIVE),
    )
}

/// Whether a widget of `size` at `column`, `row` is on the grid and clear of `taken`.
pub(super) fn free_at(
    taken: &[Place],
    size: Size,
    column: u32,
    row: u32,
    columns: u32,
    rows: u32,
) -> bool {
    let (width, height) = size.span();
    column.saturating_add(width) <= columns
        && row.saturating_add(height) <= rows
        && taken.iter().all(|other| {
            let (other_width, other_height) = other.size.span();
            column >= other.column + other_width
                || other.column >= column + width
                || row >= other.row + other_height
                || other.row >= row + height
        })
}

/// The first place, row by row, where a widget of `size` fits beside `taken`.
pub fn free(taken: &[Place], size: Size, columns: u32, rows: u32) -> Option<(u32, u32)> {
    (0..rows)
        .flat_map(|row| (0..columns).map(move |column| (column, row)))
        .find(|&(column, row)| free_at(taken, size, column, row, columns, rows))
}

/// Where each of `saved` is drawn on a grid of `columns` by `rows`: at its own place where that fits, else at the
/// first free one, else not at all. In `saved`'s order. The saved places are not touched: a larger screen gets
/// them back.
pub fn fit(saved: &[Place], columns: u32, rows: u32) -> Vec<Place> {
    let mut taken: Vec<Place> = Vec::new();
    let mut drawn: Vec<Option<Place>> = saved
        .iter()
        .map(|place| {
            let stays = free_at(&taken, place.size, place.column, place.row, columns, rows);
            stays.then(|| {
                taken.push(place.clone());
                place.clone()
            })
        })
        .collect();
    // Only then the rest, so none of them takes the place of one that fits where it was.
    for (place, drawn) in saved.iter().zip(&mut drawn) {
        if drawn.is_none()
            && let Some((column, row)) = free(&taken, place.size, columns, rows)
        {
            let moved = Place {
                column,
                row,
                ..place.clone()
            };
            taken.push(moved.clone());
            *drawn = Some(moved);
        }
    }
    drawn.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the design's `desktop-main`.
    #[test]
    fn the_first_layout_is_the_designs() {
        use Size::{Large, Medium, Small};
        let got: Vec<(String, Size, u32, u32)> = first_layout()
            .into_iter()
            .map(|p| (p.kind, p.size, p.column, p.row))
            .collect();
        let want = [
            ("clock", Large, 0, 0),
            ("manor-coming-up", Medium, 2, 0),
            ("weather", Small, 2, 1),
            ("manor-chores", Small, 3, 1),
            ("battery", Medium, 0, 2),
            ("resources", Medium, 2, 2),
            ("note", Large, 8, 0),
            ("manor-fridge-power", Medium, 8, 2),
            ("manor-meal", Small, 8, 3),
            ("manor-groceries", Small, 9, 3),
        ]
        .map(|(kind, size, column, row)| (kind.to_owned(), size, column, row));
        assert_eq!(got, want);
    }

    #[test]
    fn a_1920_by_1080_screen_has_ten_by_five_places() {
        // 32 of bar and about 80 of dock are not the grid's.
        assert_eq!(places(1920, 968), (10, 5));
        assert_eq!(places(1280, 640), (6, 3));
        assert_eq!(places(100, 100), (0, 0));
    }

    /// Each usual screen, also at a scale of 1.25, under a bar of 32 and over the dock as it comes, which takes 82:
    /// none loses a column or a row for a few pixels.
    #[test]
    fn no_usual_screen_loses_a_column_or_a_row_for_a_few_pixels() {
        for (width, height, wanted) in [
            (1920, 1080, (10, 5)),
            (1366, 768, (7, 3)),
            (1536, 864, (8, 3)),
            (1920, 1200, (10, 5)),
            (2560, 1440, (13, 7)),
            // 2560 x 1440, 1920 x 1200 and 1366 x 768 at 1.25.
            (2048, 1152, (10, 5)),
            (1536, 960, (8, 4)),
            (1093, 614, (5, 2)),
        ] {
            assert_eq!(
                places(width, height - 32 - 82),
                wanted,
                "{width} x {height}"
            );
        }
    }

    fn overlap(a: &Place, b: &Place) -> bool {
        let ((aw, ah), (bw, bh)) = (a.size.span(), b.size.span());
        a.column < b.column + bw
            && b.column < a.column + aw
            && a.row < b.row + bh
            && b.row < a.row + ah
    }

    #[test]
    fn a_smaller_screen_draws_what_fits_and_keeps_the_saved_places() {
        let saved = first_layout();
        let drawn = fit(&saved, 6, 4);
        assert_eq!(saved, first_layout());
        assert_eq!(drawn.len(), saved.len());
        for (at, place) in drawn.iter().enumerate() {
            let (width, height) = place.size.span();
            assert!(
                place.column + width <= 6 && place.row + height <= 4,
                "{place:?}"
            );
            assert!(
                !drawn[at + 1..].iter().any(|other| overlap(place, other)),
                "{place:?}"
            );
        }
        // What fitted stays; the note goes to the first free place, row by row.
        assert_eq!(drawn[..6], saved[..6]);
        assert_eq!((drawn[6].column, drawn[6].row), (4, 0));
    }

    #[test]
    fn what_fits_nowhere_is_not_drawn() {
        let drawn = fit(&first_layout(), 2, 2);
        let kinds: Vec<&str> = drawn.iter().map(|p| p.kind.as_str()).collect();
        assert_eq!(kinds, ["clock"]);
    }

    #[test]
    fn a_place_far_off_the_grid_does_not_overflow() {
        let far = Place {
            kind: "clock".to_owned(),
            size: Size::Large,
            column: u32::MAX,
            row: u32::MAX,
        };
        assert_eq!(fit(&[far], 10, 5)[0].column, 0);
    }
}
