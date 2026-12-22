//! Find in a pane: a floating bar at its top right, every match in sight marked over the text, and which of how many the
//! current one is. The text is searched here, with GLib's regex, because VTE marks no match but the one it selects and
//! says nothing of the others.

use std::cell::{Cell as Flag, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use autark_common::theme::{self, Palette};
use gtk::glib::Unichar;
use gtk::glib::translate::{FromGlibPtrFull, ToGlibPtr};
use gtk::prelude::*;
use gtk::{accessible, cairo, gdk, glib, graphene};
use vte::{Terminal, TerminalExt};

use crate::pane::Pane;
use crate::{colors, config};

/// The most matches kept: the newest ones.
pub const MAX_MATCHES: usize = 1000;
/// The most rows searched, up from the cursor.
const MAX_ROWS: i64 = 50_000;
/// How long one search may match for before it is given up on: the window waits for it.
const BUDGET: Duration = Duration::from_millis(500);
/// How long output and typing are left to settle before the text is searched again.
const SETTLE: Duration = Duration::from_millis(150);
/// How strongly a match is tinted, the current one and the others.
const CURRENT_TINT: f64 = 0.3;
const TINT: f64 = 0.22;
/// Rows at the top that the bar can be over.
const UNDER_BAR: f64 = 3.0;

/// A cell of the terminal: its row, counted as `cursor_position` counts, and its column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cell {
    pub row: i64,
    pub column: i64,
}

/// From a match's first cell to just after its last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: Cell,
    pub end: Cell,
}

#[derive(Debug, Default)]
pub struct Found {
    /// Oldest first.
    pub matches: Vec<Match>,
    /// There are older ones than these.
    pub more: bool,
    /// The search was given up on: the pattern costs more than the window can wait for.
    pub slow: bool,
}

/// What to look for: None when nothing was typed, and what is wrong with it when it is a bad regex.
pub fn pattern(text: &str, regex: bool, case: bool) -> Result<Option<glib::Regex>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    let source = if regex {
        text.into()
    } else {
        glib::Regex::escape_string(text)
    };
    let mut flags = glib::RegexCompileFlags::OPTIMIZE;
    if !case {
        flags |= glib::RegexCompileFlags::CASELESS;
    }
    glib::Regex::new(&source, flags, glib::RegexMatchFlags::empty())
        .map_err(|error| format!("Bad regex: {}", error.message()))
}

/// How many columns `c` takes at `column` of a row `columns` wide, as VTE lays text out.
fn width(c: char, column: i64, columns: i64) -> i64 {
    if c == '\t' {
        (8 - column % 8).min(columns - column).max(0)
    } else if c.is_ascii() {
        1
    } else if c.is_zero_width() {
        0
    } else if c.is_wide() {
        2
    } else {
        1
    }
}

/// Lays a line out over rows `columns` wide, telling `each` character's byte, row (from the line's first), column and
/// width. Returns how many rows the line takes.
fn lay(line: &str, columns: i64, mut each: impl FnMut(usize, i64, i64, i64)) -> i64 {
    let (mut row, mut column) = (0, 0);
    for (byte, c) in line.char_indices() {
        let mut wide = width(c, column, columns);
        // What doesn't fit goes to the next row whole.
        if wide > 0 && column + wide > columns {
            (row, column) = (row + 1, 0);
            wide = width(c, column, columns);
        }
        each(byte, row, column, wide);
        column += wide;
    }
    row + 1
}

fn rows_of(line: &str, columns: i64) -> i64 {
    // Most lines need no walking.
    if line.is_ascii() && !line.contains('\t') {
        (line.len() as i64 + columns - 1).div_euclid(columns).max(1)
    } else {
        lay(line, columns, |_, _, _, _| {})
    }
}

/// The bytes of each match in a line, a match of nothing left out, and whether the pattern proved too slow for it:
/// GLib gave up on the line, or `until` passed between two matches. Matched through GLib's C call: the binding's
/// `match_full` asserts that an error comes with no match info, and GLib always gives one.
fn spans(line: &str, regex: &glib::Regex, until: Instant) -> (Vec<(usize, usize)>, bool) {
    // A cell never written to can come out as a NUL: a blank. And a GString, for GLib reads the NUL after the text.
    let line = glib::GString::from(line.replace('\0', " "));
    let (mut info, mut error) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: the text is NUL-terminated, given with its length, and outlives the match info, which is freed as it
    // drops; both out-pointers start null, and GLib sets the match info whether or not it sets the error.
    let (info, mut error): (glib::MatchInfo, Option<glib::Error>) = unsafe {
        glib::ffi::g_regex_match_full(
            regex.to_glib_none().0,
            line.as_ptr(),
            line.len() as isize,
            0,
            glib::ffi::G_REGEX_MATCH_DEFAULT,
            &mut info,
            &mut error,
        );
        (
            FromGlibPtrFull::from_glib_full(info),
            FromGlibPtrFull::from_glib_full(error),
        )
    };
    let mut spans = Vec::new();
    while error.is_none() && info.matches() {
        if let Some((from, to)) = info.fetch_pos(0)
            && to > from
        {
            spans.push((from as usize, to as usize));
        }
        if Instant::now() >= until {
            return (spans, true);
        }
        error = info.next().err();
    }
    if let Some(error) = &error {
        eprintln!("autark-terminal: search: {error}");
    }
    (spans, error.is_some())
}

/// The matches in `text`, as VTE writes it: a newline where a line ends and nothing where it only wraps. `first` is the
/// row the text starts on, in a terminal `columns` wide.
pub fn search(text: &str, first: i64, columns: i64, regex: &glib::Regex) -> Found {
    let columns = columns.max(1);
    let mut row = first;
    let lines: Vec<(i64, &str)> = text
        .split('\n')
        .map(|line| {
            let at = row;
            row += rows_of(line, columns);
            (at, line)
        })
        .collect();
    // From the newest line back, so that the cap, or a pattern too slow, leaves out the oldest.
    let mut newest = Vec::new();
    let until = Instant::now() + BUDGET;
    let mut slow = false;
    for &(row, line) in lines.iter().rev() {
        if slow || Instant::now() >= until {
            slow = true;
            break;
        }
        let (spans, gave_up) = spans(line, regex, until);
        slow = gave_up;
        if spans.is_empty() {
            continue;
        }
        let mut cells: Vec<(Option<Cell>, Cell)> =
            vec![(None, Cell { row, column: 0 }); spans.len()];
        let mut at = 0;
        lay(line, columns, |byte, down, column, wide| {
            while at < spans.len() && byte >= spans[at].1 {
                at += 1;
            }
            if at < spans.len() && byte >= spans[at].0 {
                let (start, end) = &mut cells[at];
                let row = row + down;
                start.get_or_insert(Cell { row, column });
                *end = Cell {
                    row,
                    column: column + wide,
                };
            }
        });
        newest.extend(
            cells
                .into_iter()
                .rev()
                .filter_map(|(start, end)| Some(Match { start: start?, end })),
        );
        if newest.len() > MAX_MATCHES {
            break;
        }
    }
    let more = slow || newest.len() > MAX_MATCHES;
    newest.truncate(MAX_MATCHES);
    newest.reverse();
    Found {
        matches: newest,
        more,
        slow,
    }
}

/// The text the pane's terminal holds, up to `MAX_ROWS` above the cursor, the row it starts on, and whether rows it
/// holds above that were left out.
fn text_of(pane: &Pane) -> (String, i64, bool) {
    let terminal = &pane.terminal;
    let cursor = terminal.cursor_position().1;
    let held = terminal
        .vadjustment()
        .map_or(0, |adjustment| adjustment.upper() as i64);
    let screen = terminal.row_count();
    // Surely no later than the oldest row held; the rows before that one come out empty.
    let from = (cursor - held - screen).max(cursor - MAX_ROWS).max(0);
    let (text, _) = terminal.text_range_format(vte::Format::Text, from, 0, cursor + screen, 0);
    let left_out = oldest_row(pane).is_some_and(|oldest| oldest < from);
    (
        text.map(|text| text.to_string()).unwrap_or_default(),
        from,
        left_out,
    )
}

/// The oldest row the pane's terminal holds, counted as `cursor_position` counts.
fn oldest_row(pane: &Pane) -> Option<i64> {
    let adjustment = pane.terminal.vadjustment()?;
    let end = adjustment.upper() - adjustment.page_size();
    Some((top_row(pane)? - adjustment.value().min(end)).round() as i64)
}

/// The row at the top of the view, a fraction while it is scrolled between two, by way of a row the pane can place.
pub fn top_row(pane: &Pane) -> Option<f64> {
    let terminal = &pane.terminal;
    let adjustment = terminal.vadjustment()?;
    let cell = terminal.char_height() as f64;
    let origin = terminal.compute_point(&pane.overlay, &graphene::Point::zero())?;
    let rows = terminal.row_count();
    // Where the view most likely is; out by up to a screen when the cursor isn't on the last row.
    let value = adjustment
        .value()
        .min(adjustment.upper() - adjustment.page_size());
    let guess = terminal.cursor_position().1 + 1 - adjustment.upper() as i64 + value as i64;
    let middle = guess + rows / 2;
    (0..=2 * rows)
        .flat_map(|away| [middle + away, middle - away])
        .find_map(|row| {
            let y = pane.row_y(row)?;
            Some(row as f64 - (y - f64::from(origin.y())) / cell)
        })
}

/// The colours a match is tinted with: the current one's, and the others'.
fn tints(palette: &Palette) -> [(&str, f64); 2] {
    [(&palette.warning, CURRENT_TINT), (&palette.accent, TINT)]
}

/// Which match to make current after a search.
#[derive(Clone, Copy)]
enum Pick {
    /// The first from the top of the view on, brought into sight: something new is looked for.
    Typed,
    /// The first from the top of the view on, the view left where it is: the bar came to another pane.
    Came,
    /// The one that was current, where it is: the text changed under it.
    Same,
}

/// The pane the bar is on.
struct On {
    terminal: Terminal,
    changed: glib::SignalHandlerId,
    scrolled: Option<(gtk::Adjustment, glib::SignalHandlerId)>,
}

pub struct Find {
    pub bar: gtk::Box,
    pub entry: gtk::SearchEntry,
    pub case: gtk::ToggleButton,
    pub regex: gtk::ToggleButton,
    pub count: gtk::Label,
    pub error: gtk::Label,
    /// The layer over the terminal where the matches are tinted.
    marks: gtk::DrawingArea,
    open: Flag<bool>,
    on: RefCell<Option<On>>,
    found: RefCell<Found>,
    current: Flag<usize>,
    /// What `found` was looked for with.
    looked_for: RefCell<String>,
    /// A search is due once the output settles.
    due: Flag<bool>,
}

fn toggle(label: &str, name: &str) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::with_label(label);
    button.add_css_class("flat");
    button.set_tooltip_text(Some(name));
    button.update_property(&[accessible::Property::Label(name)]);
    button.set_focus_on_click(false);
    button
}

impl Find {
    pub fn new() -> Rc<Self> {
        let entry = gtk::SearchEntry::builder()
            .placeholder_text("Find")
            // As narrow as a narrow pane asks, and no wider than this.
            .width_chars(2)
            .max_width_chars(18)
            .search_delay(SETTLE.as_millis() as u32)
            .build();
        let case = toggle("Aa", "Match case");
        let regex = toggle(".*", "Regular expression");
        let count = gtk::Label::builder()
            .width_chars(4)
            .css_classes(["find-count"])
            .build();
        let error = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(36)
            .visible(false)
            .css_classes(["find-error"])
            .build();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.append(&entry);
        row.append(&case);
        row.append(&regex);
        row.append(&count);
        let bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .css_classes(["find-bar"])
            .build();
        bar.append(&row);
        bar.append(&error);
        let marks = gtk::DrawingArea::builder()
            .can_target(false)
            .can_focus(false)
            .build();

        let this = Rc::new(Self {
            bar,
            entry,
            case,
            regex,
            count,
            error,
            marks,
            open: Flag::new(false),
            on: RefCell::default(),
            found: RefCell::default(),
            current: Flag::new(0),
            looked_for: RefCell::default(),
            due: Flag::new(false),
        });
        this.signals();
        this
    }

    fn signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let with = |act: fn(&Rc<Self>)| {
            let weak = weak.clone();
            move || {
                if let Some(this) = Weak::upgrade(&weak) {
                    act(&this);
                }
            }
        };
        let changed = with(|this| this.look(Pick::Typed));
        self.entry.connect_search_changed(move |_| changed());
        let again = with(|this| this.look(Pick::Typed));
        self.case.connect_toggled(move |_| again());
        let again = with(|this| this.look(Pick::Typed));
        self.regex.connect_toggled(move |_| again());
        // Enter finds the next one, as Ctrl+G does.
        let next = with(|this| this.step(true));
        self.entry.connect_activate(move |_| next());
        let next = with(|this| this.step(true));
        self.entry.connect_next_match(move |_| next());
        let previous = with(|this| this.step(false));
        self.entry.connect_previous_match(move |_| previous());
        let close = with(|this| this.close());
        self.entry.connect_stop_search(move |_| close());
        // Escape closes from the toggles too; in the field the entry's own `stop-search` has it first.
        let close = with(|this| this.close());
        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed(move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            close();
            glib::Propagation::Stop
        });
        self.bar.add_controller(escape);
        // Another width puts the text on other rows.
        let resized = with(Self::look_later);
        self.marks.connect_resize(move |_, _, _| resized());
        let weak = Rc::downgrade(self);
        self.marks.set_draw_func(move |_, context, _, _| {
            if let Some(this) = weak.upgrade() {
                this.draw(context);
            }
        });
        let weak = self.marks.downgrade();
        theme::on_fade(&self.marks, move || {
            if let Some(marks) = weak.upgrade() {
                marks.queue_draw();
            }
        });
    }

    /// Puts the bar on `terminal`'s pane with the keys in it.
    pub fn open(self: &Rc<Self>, terminal: &Terminal) {
        self.open.set(true);
        self.follow(terminal);
        self.focus();
        self.entry.select_region(0, -1);
        self.look(Pick::Typed);
    }

    /// Takes the bar away and gives the pane it was on the keys.
    pub fn close(&self) {
        self.open.set(false);
        let terminal = self.terminal();
        self.lift();
        self.found.take();
        if let Some(terminal) = terminal {
            terminal.grab_focus();
        }
    }

    pub fn focus(&self) {
        if self.open.get() {
            self.entry.grab_focus();
        }
    }

    /// Whether the keys are in the bar.
    pub fn holds_keys(&self) -> bool {
        self.bar
            .root()
            .and_then(|root| root.focus())
            .is_some_and(|focus| focus.is_ancestor(&self.bar))
    }

    /// The pane the bar is on.
    pub fn terminal(&self) -> Option<Terminal> {
        self.on.borrow().as_ref().map(|on| on.terminal.clone())
    }

    /// Moves a bar that is up to `terminal`'s pane. The keys are the caller's to place.
    pub fn follow(self: &Rc<Self>, terminal: &Terminal) {
        if !self.open.get() || self.terminal().as_ref() == Some(terminal) {
            return;
        }
        let Some(pane) = Pane::of(terminal) else {
            return;
        };
        self.lift();
        pane.overlay.add_overlay(&self.marks);
        pane.overlay.add_overlay(&self.bar);
        // A pane narrower than the bar at its narrowest cuts it off, not its neighbour.
        pane.overlay.set_clip_overlay(&self.bar, true);
        let changed = terminal.connect_contents_changed({
            let this = Rc::downgrade(self);
            move |_| {
                // Output is not searched with a pattern that proved too slow: the window would stall at every burst.
                if let Some(this) = this.upgrade()
                    && !this.found.borrow().slow
                {
                    this.look_later();
                }
            }
        });
        let scrolled = terminal.vadjustment().map(|adjustment| {
            let marks = self.marks.downgrade();
            let handler = adjustment.connect_value_changed(move |_| {
                if let Some(marks) = marks.upgrade() {
                    marks.queue_draw();
                }
            });
            (adjustment, handler)
        });
        self.on.replace(Some(On {
            terminal: terminal.clone(),
            changed,
            scrolled,
        }));
        self.look(Pick::Came);
    }

    /// Takes the bar off its pane, to be put on another or back: it stays up.
    pub fn lift(&self) {
        let Some(on) = self.on.take() else {
            return;
        };
        on.terminal.disconnect(on.changed);
        if let Some((adjustment, handler)) = on.scrolled {
            adjustment.disconnect(handler);
        }
        for layer in [
            self.marks.upcast_ref::<gtk::Widget>(),
            self.bar.upcast_ref(),
        ] {
            if let Some(overlay) = layer.parent().and_downcast::<gtk::Overlay>() {
                overlay.remove_overlay(layer);
            }
        }
    }

    fn look_later(self: &Rc<Self>) {
        // Not put off again by more output, or a busy program would never be searched.
        if self.due.replace(true) {
            return;
        }
        let this = Rc::downgrade(self);
        glib::timeout_add_local_once(SETTLE, move || {
            if let Some(this) = this.upgrade() {
                this.due.set(false);
                this.look(Pick::Same);
            }
        });
    }

    /// Searches the pane's text for what the bar says.
    fn look(self: &Rc<Self>, pick: Pick) {
        let Some(pane) = self.terminal().as_ref().and_then(Pane::of) else {
            return;
        };
        let text = self.entry.text();
        self.looked_for.replace(text.to_string());
        let pattern = pattern(&text, self.regex.is_active(), self.case.is_active());
        let was = self
            .found
            .borrow()
            .matches
            .get(self.current.get())
            .map(|found| found.start);
        let found = match &pattern {
            Ok(Some(regex)) => {
                let (held, first, left_out) = text_of(&pane);
                let mut found = search(&held, first, pane.terminal.column_count(), regex);
                found.more |= left_out;
                found
            }
            _ => Found::default(),
        };
        let wrong = match &pattern {
            Err(error) => error.as_str(),
            Ok(_) if found.slow => "Pattern too slow",
            Ok(_) => "",
        };
        self.error.set_label(wrong);
        self.error.set_visible(!wrong.is_empty());
        let from = match pick {
            Pick::Same => was,
            Pick::Typed | Pick::Came => top_row(&pane).map(|top| Cell {
                row: top.ceil() as i64,
                column: 0,
            }),
        };
        let current = from.map_or(0, |from| {
            found.matches.partition_point(|found| found.start < from)
        });
        self.current
            .set(current.min(found.matches.len().saturating_sub(1)));
        self.found.replace(found);
        self.say(matches!(pattern, Ok(Some(_))));
        if matches!(pick, Pick::Typed) {
            self.reveal();
        }
        self.marks.queue_draw();
    }

    fn step(self: &Rc<Self>, next: bool) {
        // Enter can come before the typing has settled.
        if *self.looked_for.borrow() != self.entry.text() {
            self.look(Pick::Typed);
            return;
        }
        let count = self.found.borrow().matches.len();
        if count == 0 {
            return;
        }
        let by = if next { 1 } else { count - 1 };
        self.current.set((self.current.get() + by) % count);
        self.say(true);
        self.reveal();
        self.marks.queue_draw();
    }

    /// The count: which match is current, of how many.
    fn say(&self, looking: bool) {
        let found = self.found.borrow();
        let more = if found.more { "+" } else { "" };
        let text = match found.matches.len() {
            _ if !looking => String::new(),
            0 => format!("0/0{more}"),
            count => format!("{}/{count}{more}", self.current.get() + 1),
        };
        self.count.set_label(&text);
    }

    #[cfg(test)]
    pub fn matches(&self) -> Vec<Match> {
        self.found.borrow().matches.clone()
    }

    /// The current match, if any.
    pub fn current(&self) -> Option<Match> {
        self.found.borrow().matches.get(self.current.get()).copied()
    }

    /// Scrolls the pane to the current match, unless it is in sight and clear of the bar.
    fn reveal(&self) {
        let (Some(terminal), Some(found)) = (self.terminal(), self.current()) else {
            return;
        };
        let (Some(pane), Some(adjustment)) = (Pane::of(&terminal), terminal.vadjustment()) else {
            return;
        };
        let Some(top) = top_row(&pane) else {
            return;
        };
        let row = found.start.row as f64;
        if row >= top + UNDER_BAR && row < top + adjustment.page_size() {
            return;
        }
        let end = adjustment.upper() - adjustment.page_size();
        let oldest = top - adjustment.value().min(end);
        let middle = row - oldest - (adjustment.page_size() / 2.0).floor();
        adjustment.set_value(middle.round().min(end).max(adjustment.lower()));
    }

    fn draw(&self, context: &cairo::Context) {
        let Some(terminal) = self.terminal() else {
            return;
        };
        let Some(pane) = Pane::of(&terminal) else {
            return;
        };
        let (Some(top), Some(origin)) = (
            top_row(&pane),
            terminal.compute_point(&self.marks, &graphene::Point::zero()),
        ) else {
            return;
        };
        let (x, y) = (f64::from(origin.x()), f64::from(origin.y()));
        let (wide, tall) = (terminal.char_width() as f64, terminal.char_height() as f64);
        let columns = terminal.column_count();
        let (palette, _) = colors::scheme(&theme::look(), &config::current());
        let [current_tint, tint] = tints(&palette);
        context.rectangle(x, y, terminal.width().into(), terminal.height().into());
        context.clip();
        let found = self.found.borrow();
        let bottom = top + terminal.row_count() as f64;
        let first = found
            .matches
            .partition_point(|found| (found.end.row as f64) < top - 1.0);
        for (at, found) in found.matches.iter().enumerate().skip(first) {
            if found.start.row as f64 > bottom {
                break;
            }
            let current = at == self.current.get();
            let (hex, alpha) = if current { current_tint } else { tint };
            let color = gdk::RGBA::parse(hex).unwrap_or(gdk::RGBA::BLUE);
            for row in found.start.row..=found.end.row {
                let from = if row == found.start.row {
                    found.start.column
                } else {
                    0
                };
                let to = if row == found.end.row {
                    found.end.column
                } else {
                    columns
                };
                let (left, up) = (x + from as f64 * wide, y + (row as f64 - top) * tall);
                let length = (to - from) as f64 * wide;
                context.set_source_rgba(
                    color.red().into(),
                    color.green().into(),
                    color.blue().into(),
                    alpha,
                );
                context.rectangle(left, up, length, tall);
                // Nothing to do about a mark that can't be drawn.
                let _ = context.fill();
                // The current one has a ring too, so that it doesn't rest on its colour.
                if current {
                    context.set_source_rgba(
                        color.red().into(),
                        color.green().into(),
                        color.blue().into(),
                        1.0,
                    );
                    context.set_line_width(1.5);
                    context.rectangle(left + 0.75, up + 0.75, length - 1.5, tall - 1.5);
                    let _ = context.stroke();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(row: i64, column: i64) -> Cell {
        Cell { row, column }
    }

    /// The matches in `text`, whose first row is 0, in a terminal `columns` wide, as (start, end).
    fn spans(text: &str, columns: i64, wanted: &str) -> Vec<(Cell, Cell)> {
        let regex = pattern(wanted, true, false)
            .expect("a regex")
            .expect("something");
        search(text, 0, columns, &regex)
            .matches
            .iter()
            .map(|found| (found.start, found.end))
            .collect()
    }

    #[test]
    fn a_match_is_found_across_a_wrapped_line() {
        // Ten columns: "0123456789" then "abcdef" on the next row; a hard line after it starts a row of its own.
        assert_eq!(
            spans("0123456789abcdef\nabc\n", 10, "89ab|abc"),
            [(at(0, 8), at(1, 2)), (at(2, 0), at(2, 3))]
        );
        // A line that just fills its rows takes no row more.
        assert_eq!(spans("0123456789\nx\n", 10, "x"), [(at(1, 0), at(1, 1))]);
        // Empty rows count.
        assert_eq!(spans("\n\nx", 10, "x"), [(at(2, 0), at(2, 1))]);
    }

    #[test]
    fn wide_characters_take_two_columns_and_wrap_whole() {
        assert_eq!(spans("漢字 ok", 10, "ok"), [(at(0, 5), at(0, 7))]);
        assert_eq!(spans("漢字", 10, "字"), [(at(0, 2), at(0, 4))]);
        // Four columns of "abc", one left: the wide one goes to the next row.
        assert_eq!(spans("abc漢z", 4, "漢z"), [(at(1, 0), at(1, 3))]);
        // A combining mark takes none; a tab goes to the next eighth column.
        assert_eq!(
            spans("e\u{301}x\ty", 20, "x|y"),
            [(at(0, 1), at(0, 2)), (at(0, 8), at(0, 9))]
        );
    }

    #[test]
    fn a_bad_regex_says_what_is_wrong_and_plain_text_is_never_one() {
        let message = pattern("a(", true, false).expect_err("unclosed");
        assert!(
            !message.is_empty() && !message.contains('\n'),
            "{message:?}"
        );
        let plain = pattern("a(", false, false)
            .expect("plain text")
            .expect("something");
        assert_eq!(search("xa(y", 0, 80, &plain).matches.len(), 1);
        assert!(
            pattern("", false, false)
                .expect("nothing to look for")
                .is_none()
        );
    }

    #[test]
    fn case_is_minded_only_when_asked() {
        let count = |case| {
            let regex = pattern("needle", false, case)
                .expect("plain")
                .expect("something");
            search("Needle NEEDLE needle", 0, 80, &regex).matches.len()
        };
        assert_eq!((count(false), count(true)), (3, 1));
    }

    #[test]
    fn a_match_of_nothing_is_no_match_and_anchors_are_a_lines() {
        assert_eq!(spans("abc\n", 80, "x*"), []);
        assert_eq!(spans("ab\nab\n", 80, "^a|b$").len(), 4);
    }

    #[test]
    fn past_the_cap_the_newest_are_kept_and_it_says_so() {
        let regex = pattern("x", false, false)
            .expect("plain")
            .expect("something");
        let text = "x x\n".repeat(MAX_MATCHES);
        let found = search(&text, 0, 80, &regex);
        assert_eq!(found.matches.len(), MAX_MATCHES);
        assert!(found.more);
        assert_eq!(
            found.matches.last().expect("one").start,
            at(MAX_MATCHES as i64 - 1, 2)
        );
        assert_eq!(found.matches[0].start, at(MAX_MATCHES as i64 / 2, 0));
        assert!(!search("x x\n", 0, 80, &regex).more);
    }

    /// Some patterns cost more than a window can wait for: GLib gives up on a line, or is only slow on each of them.
    #[test]
    fn a_pattern_too_slow_is_given_up_on_and_what_was_found_is_kept() {
        let prose = "the quick brown fox jumps over the lazy dog again and again.\n".repeat(10_000);
        // Backtracks for milliseconds on each line, and never past GLib's limit.
        let costly = format!("{}!x\n", "a".repeat(21)).repeat(2_000);
        for (wanted, text) in [(r"(\w+\s?)+$", &prose), ("(.*a){20}x", &costly)] {
            let regex = pattern(wanted, true, false)
                .expect("a regex")
                .expect("something");
            let start = std::time::Instant::now();
            let found = search(text, 0, 80, &regex);
            let took = start.elapsed();
            eprintln!("too slow, {wanted:?}: given up after {took:?}");
            assert!(found.slow && found.more, "{wanted}");
            assert!(
                took < std::time::Duration::from_secs(2),
                "{wanted}: {took:?}"
            );
        }
        let regex = pattern(r"(\w+\s?)+$", true, false)
            .expect("a regex")
            .expect("something");
        let found = search(&format!("{prose}ends with a word"), 0, 80, &regex);
        assert_eq!(found.matches.len(), 1, "what the newer lines held");
        assert!(!search("a short line", 0, 80, &regex).slow);
    }

    /// Recorded: 2–4 ms in a release build, 20–60 ms in a debug one. The bound only catches a search gone badly wrong:
    /// this runs as a debug build, on machines loaded enough to make it many times slower.
    #[test]
    fn ten_thousand_lines_are_searched_quickly() {
        let text = "the quick brown fox jumps over the lazy dog, 漢字 and all, again and again\n"
            .repeat(10_000);
        for (wanted, regex) in [("nowhere", false), ("fox", false), (r"qu\w+ br", true)] {
            let regex = pattern(wanted, regex, false)
                .expect("fine")
                .expect("something");
            let start = std::time::Instant::now();
            search(&text, 0, 80, &regex);
            let took = start.elapsed();
            eprintln!("10k lines, {wanted:?}: {took:?}");
            assert!(took < std::time::Duration::from_secs(2), "{took:?}");
        }
    }

    /// A tint lies over the letters as much as under them: the body's text still reads through it.
    #[test]
    fn text_reads_through_a_matchs_tint() {
        use autark_common::theme::{ACCENTS, contrast_ratio, mix};
        for (accent, ..) in ACCENTS {
            for dark in [false, true] {
                for contrast in [false, true] {
                    for palette in [
                        Palette::linen(dark, accent, contrast),
                        Palette::frost(dark, accent, contrast, true),
                    ] {
                        for (tint, alpha) in tints(&palette) {
                            let through = |colour: &str| mix(tint, colour, alpha);
                            let ratio = contrast_ratio(
                                &through(&palette.heading),
                                &through(&palette.sidebar),
                            );
                            assert!(ratio >= 4.5, "{accent} dark={dark} {tint}: {ratio:.2}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_nul_in_the_text_is_a_blank() {
        assert_eq!(spans("a\0b x", 80, "x"), [(at(0, 4), at(0, 5))]);
    }
}
