//! The module grid's model, with no widgets: which tiles a search leaves, where the highlight is and where it goes on a key,
//! how many columns fit, and which rows are showing. The grid page draws what this says and sends it keys, so all of it is
//! tested without a compositor.
//!
//! Three rows show at once; the rest step in a whole row at a time, so the grid only ever rests on a row boundary. The
//! highlight is always on a tile that is shown, and scrolling brings it into view with the least movement.

use std::ops::Range;

#[cfg(test)]
use super::registry::MODULES;
use super::registry::Module;

/// A tile's size and the gap between tiles, in px.
pub const TILE_W: i32 = 92;
pub const TILE_H: i32 = 86;
pub const GAP: i32 = 8;
/// Kept free at the right edge for the row dots.
pub const INDICATOR: i32 = 12;
/// How many rows show at once.
pub const VISIBLE_ROWS: usize = 3;

/// How many columns fit in `width` px (the width of the grid's area): at least one.
pub fn columns_for(width: i32) -> usize {
    ((width - INDICATOR + GAP) / (TILE_W + GAP)).max(1) as usize
}

/// A letter as the search sees it: lower case, and without its accent (for the Latin letters).
fn plain(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĺ' | 'ļ' | 'ľ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' | 'ŧ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

/// `text` with case and accents folded away.
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(plain)
        .collect()
}

/// Whether `module` answers `query`: every word of the query is found in its name or in one of its extra words, whatever
/// the case or accents. An empty query is answered by every module.
pub fn matches(module: &Module, query: &str) -> bool {
    let haystack = fold(&format!("{} {}", module.title, module.words.join(" ")));
    fold(query)
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

/// The row to rest on so that `row` shows, moving as little as possible: where it is now if the row is in view already.
pub fn reveal(top: usize, row: usize, rows: usize) -> usize {
    let wanted = if row < top {
        row
    } else if row >= top + VISIBLE_ROWS {
        row + 1 - VISIBLE_ROWS
    } else {
        top
    };
    wanted.min(rows.saturating_sub(VISIBLE_ROWS))
}

/// A way to move the highlight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    /// Tab.
    Next,
    /// Shift+Tab.
    Previous,
}

/// The grid: the tiles that are in it, what was searched for, the highlight and the rows in view.
#[derive(Debug)]
pub struct Nav {
    all: Vec<&'static Module>,
    query: String,
    /// Indexes into `all`, in order, of the tiles the query leaves.
    shown: Vec<usize>,
    /// Which of `shown` is highlighted.
    cursor: usize,
    columns: usize,
    /// The first row in view.
    top: usize,
}

impl Nav {
    /// A grid of these tiles (in this order, normally the modules that have a page) with `columns` columns.
    pub fn new(all: Vec<&'static Module>, columns: usize) -> Nav {
        let shown = (0..all.len()).collect();
        Nav {
            all,
            query: String::new(),
            shown,
            cursor: 0,
            columns: columns.max(1),
            top: 0,
        }
    }

    /// The whole table, as a grid: for the tests.
    #[cfg(test)]
    pub fn of_all(columns: usize) -> Nav {
        Nav::new(MODULES.iter().collect(), columns)
    }

    /// The ids of the tiles in the grid, in order.
    pub fn all_ids(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.all.iter().map(|m| m.id)
    }

    /// A query is being typed (the keys on the left and right belong to the text then).
    pub fn typing(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// Searches: the tiles that answer are left, in their order, and the highlight is on the first.
    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
        self.shown = self
            .all
            .iter()
            .enumerate()
            .filter(|(_, m)| matches(m, query))
            .map(|(i, _)| i)
            .collect();
        self.cursor = 0;
        self.top = 0;
    }

    /// The columns changed (the card was resized): the highlight stays on its tile and stays in view.
    #[cfg(test)]
    pub fn set_columns(&mut self, columns: usize) {
        self.columns = columns.max(1);
        self.top = reveal(self.top, self.cursor / self.columns, self.rows());
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    /// The tile that Enter opens with `text` in the search field. The field tells of a change a moment after it, and
    /// Enter comes at once: what is in the field counts, not the query last told.
    pub fn chosen(&mut self, text: &str) -> Option<&'static str> {
        if self.query != text {
            self.set_query(text);
        }
        self.highlighted().map(|m| m.id)
    }

    /// The tiles left by the query, in order.
    pub fn shown(&self) -> Vec<&'static Module> {
        self.shown.iter().map(|&i| self.all[i]).collect()
    }

    /// The highlighted tile, if any tile is shown.
    pub fn highlighted(&self) -> Option<&'static Module> {
        self.shown.get(self.cursor).map(|&i| self.all[i])
    }

    /// Where the highlight is among the tiles shown.
    pub fn highlight(&self) -> Option<usize> {
        (!self.shown.is_empty()).then_some(self.cursor)
    }

    /// Rows of tiles, in all.
    pub fn rows(&self) -> usize {
        self.shown.len().div_ceil(self.columns)
    }

    /// The first row in view.
    pub fn top(&self) -> usize {
        self.top
    }

    /// How many places the grid can rest in: one dot each.
    pub fn positions(&self) -> usize {
        self.rows().saturating_sub(VISIBLE_ROWS) + 1
    }

    /// Which of the tiles shown are in view (the rest take no clicks).
    pub fn visible(&self) -> Range<usize> {
        let first = self.top * self.columns;
        first.min(self.shown.len())..(first + VISIBLE_ROWS * self.columns).min(self.shown.len())
    }

    /// Moves the view by whole rows (the wheel, the keys), never past the first or last resting place.
    pub fn scroll_by(&mut self, rows: isize) {
        let last = self.positions() - 1;
        self.top = self.top.saturating_add_signed(rows).min(last);
    }

    /// Rests at the given place (a dot was clicked).
    pub fn rest_at(&mut self, position: usize) {
        self.top = position.min(self.positions() - 1);
    }

    /// Moves the highlight; whether it moved. Arrows move on the grid; while a query is typed, left and right belong to
    /// the text (nothing moves) and up and down step through the matches in order. Tab and Shift+Tab go round through
    /// the tiles either way.
    pub fn go(&mut self, to: Move) -> bool {
        let count = self.shown.len();
        if count == 0 {
            return false;
        }
        let at = self.cursor;
        let columns = self.columns;
        let target = match (to, self.typing()) {
            (Move::Next, _) => (at + 1) % count,
            (Move::Previous, _) => (at + count - 1) % count,
            (Move::Left | Move::Right, true) => at,
            (Move::Up, true) => at.saturating_sub(1),
            (Move::Down, true) => (at + 1).min(count - 1),
            (Move::Left, false) => at.saturating_sub(1),
            (Move::Right, false) => (at + 1).min(count - 1),
            (Move::Up, false) => at.checked_sub(columns).unwrap_or(at),
            (Move::Down, false) => {
                if at + columns < count {
                    at + columns
                } else if at / columns < (count - 1) / columns {
                    // The row below is a short one that has no tile under this column: its last tile.
                    count - 1
                } else {
                    at
                }
            }
        };
        self.cursor = target;
        self.top = reveal(self.top, target / columns, self.rows());
        target != at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(nav: &Nav) -> Vec<&'static str> {
        nav.shown().iter().map(|m| m.id).collect()
    }

    fn highlighted(nav: &Nav) -> &'static str {
        nav.highlighted().unwrap().id
    }

    #[test]
    fn enter_opens_what_the_field_says_even_before_the_search_has_caught_up() {
        let mut nav = Nav::of_all(5);
        nav.set_query("");
        assert_eq!(nav.chosen("tim"), Some("timer"));
        assert_eq!(highlighted(&nav), "timer");
    }

    #[test]
    fn fourteen_tiles_at_540_px_are_five_columns_by_three_rows_that_all_show() {
        assert_eq!(columns_for(540), 5);
        let nav = Nav::of_all(columns_for(540));
        assert_eq!((nav.columns(), nav.rows(), nav.positions()), (5, 3, 1));
        assert_eq!(nav.visible(), 0..14);
        // Narrower, fewer fit and more rows step in; one column is the least.
        assert_eq!(columns_for(360), 3);
        assert_eq!(columns_for(10), 1);
        let nav = Nav::of_all(columns_for(360));
        assert_eq!((nav.rows(), nav.positions(), nav.visible()), (5, 3, 0..9));
    }

    #[test]
    fn a_query_is_words_that_must_all_be_found_whatever_the_case_or_accents() {
        let mut nav = Nav::of_all(5);
        assert_eq!(nav.shown().len(), 14);
        nav.set_query("mus");
        assert_eq!(ids(&nav), ["music"]);
        // The extra words answer too, and so does the name.
        nav.set_query("  NOW  play ");
        assert_eq!(ids(&nav), ["music"]);
        nav.set_query("player");
        assert_eq!(ids(&nav), ["music"]);
        nav.set_query("cámerá");
        assert_eq!(ids(&nav), ["camera"]);
        nav.set_query("Ünïcödé");
        assert!(ids(&nav).is_empty());
        // Every word has to be found, each in the same module.
        nav.set_query("screen recording");
        assert_eq!(ids(&nav), ["captures"]);
        nav.set_query("screen music");
        assert!(ids(&nav).is_empty());
        // Nothing matching leaves nothing to highlight and nothing moves.
        assert_eq!(nav.highlighted(), None);
        assert!(!nav.go(Move::Next));
        nav.set_query("");
        assert_eq!(nav.shown().len(), 14);
    }

    #[test]
    fn with_a_query_up_and_down_step_through_the_matches_and_left_and_right_are_the_texts() {
        let mut nav = Nav::of_all(5);
        nav.set_query("o");
        let found = ids(&nav);
        assert!(found.len() > 5, "{found:?}");
        // The highlight starts on the first match, and Down goes to the next one in order, not a row below.
        assert_eq!(highlighted(&nav), found[0]);
        assert!(nav.go(Move::Down));
        assert_eq!(highlighted(&nav), found[1]);
        assert!(nav.go(Move::Down));
        assert_eq!(highlighted(&nav), found[2]);
        assert!(nav.go(Move::Up));
        assert_eq!(highlighted(&nav), found[1]);
        assert!(!nav.go(Move::Left) && !nav.go(Move::Right));
        assert_eq!(highlighted(&nav), found[1]);
        // The ends hold.
        nav.go(Move::Up);
        assert!(!nav.go(Move::Up));
        for _ in 0..found.len() {
            nav.go(Move::Down);
        }
        assert_eq!(highlighted(&nav), *found.last().unwrap());
        // A new query goes back to the first match.
        nav.set_query("t");
        assert_eq!(nav.highlight(), Some(0));
    }

    #[test]
    fn the_arrows_move_on_the_grid_and_tab_goes_round() {
        let mut nav = Nav::of_all(5);
        assert_eq!(highlighted(&nav), "controls");
        assert!(nav.go(Move::Right));
        assert_eq!(highlighted(&nav), "mixer");
        assert!(nav.go(Move::Down));
        assert_eq!(nav.highlight(), Some(6));
        assert!(nav.go(Move::Up));
        assert_eq!(nav.highlight(), Some(1));
        // The edges hold: nothing above the first row, nothing left of the first tile.
        assert!(!nav.go(Move::Up));
        nav.go(Move::Left);
        assert!(!nav.go(Move::Left));
        // Tab goes round, both ways.
        assert!(nav.go(Move::Previous));
        assert_eq!(nav.highlight(), Some(13));
        assert!(nav.go(Move::Next));
        assert_eq!(nav.highlight(), Some(0));
        // Down on a short last row goes to its last tile when there is none right below.
        let mut nav = Nav::new(MODULES.iter().take(7).collect(), 3);
        nav.go(Move::Right);
        nav.go(Move::Right);
        nav.go(Move::Down);
        assert_eq!(nav.highlight(), Some(5));
        nav.go(Move::Down);
        assert_eq!(nav.highlight(), Some(6));
        assert!(!nav.go(Move::Down));
    }

    #[test]
    fn rows_step_in_whole_and_the_grid_only_rests_on_a_row_boundary() {
        let mut nav = Nav::of_all(3);
        assert_eq!((nav.rows(), nav.positions()), (5, 3));
        // Whatever is asked, the first tile in view starts a row, and three rows are in view.
        for ask in [-4, 1, 1, 1, 5, -1, 0] {
            nav.scroll_by(ask);
            let view = nav.visible();
            assert_eq!(view.start % 3, 0, "{ask}");
            assert_eq!(view.start / 3, nav.top());
            assert!(nav.top() < nav.positions());
            assert!(view.len() <= VISIBLE_ROWS * 3);
        }
        nav.rest_at(9);
        assert_eq!(nav.top(), 2);
        assert_eq!(nav.visible(), 6..14);
        nav.rest_at(1);
        assert_eq!(nav.visible(), 3..12);
        // A grid of fewer rows than fit has one place to rest and does not move.
        let mut small = Nav::new(MODULES.iter().take(10).collect(), 5);
        small.scroll_by(3);
        assert_eq!((small.top(), small.positions()), (0, 1));
    }

    #[test]
    fn the_highlight_is_brought_into_view_with_the_least_movement() {
        assert_eq!(reveal(0, 0, 5), 0);
        // In view already: nothing moves.
        assert_eq!(reveal(1, 3, 5), 1);
        // Below the view by one row: it steps in by one, not to the row itself.
        assert_eq!(reveal(0, 3, 5), 1);
        assert_eq!(reveal(1, 4, 5), 2);
        // Above the view: that row is the first.
        assert_eq!(reveal(2, 0, 5), 0);
        assert_eq!(reveal(2, 1, 5), 1);
        // Never past the last resting place.
        assert_eq!(reveal(0, 9, 5), 2);
        // The same on a grid of 3 columns: rows 0 to 2 are in view from the start, row 3 brings one row in, row 4 another.
        let mut nav = Nav::of_all(3);
        nav.go(Move::Down);
        nav.go(Move::Down);
        assert_eq!(nav.top(), 0);
        nav.go(Move::Down);
        assert_eq!(nav.top(), 1);
        nav.go(Move::Down);
        assert_eq!(nav.top(), 2);
        // Back up: the rows still in view do not move it; the first one above does, by one.
        nav.go(Move::Up);
        nav.go(Move::Up);
        assert_eq!(nav.top(), 2, "row 2 is still in view");
        nav.go(Move::Up);
        assert_eq!(nav.top(), 1);
        nav.go(Move::Up);
        assert_eq!(nav.top(), 0);
        // Tab round to the last tile scrolls to it; Tab again is back on the first.
        nav.go(Move::Previous);
        assert_eq!(nav.top(), 2);
        nav.go(Move::Next);
        assert_eq!(nav.top(), 0);
    }

    #[test]
    fn narrowing_the_card_keeps_the_highlight_in_view() {
        let mut nav = Nav::of_all(5);
        for _ in 0..12 {
            nav.go(Move::Right);
        }
        assert_eq!(nav.highlight(), Some(12));
        nav.set_columns(2);
        assert_eq!(nav.rows(), 7);
        let view = nav.visible();
        assert!(view.contains(&12), "{view:?}");
        nav.set_columns(5);
        assert!(nav.visible().contains(&12));
        assert_eq!(nav.columns(), 5);
    }
}
