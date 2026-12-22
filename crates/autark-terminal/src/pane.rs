//! A pane: one terminal of a tab. An overlay with the terminal as its child, so that things can be drawn over the
//! terminal's rows without the terminal knowing of them.

use std::cell::Cell;
use std::io;
use std::rc::Rc;
use std::time::Duration;

use autark_common::theme;
use gtk::prelude::*;
use gtk::{gdk, gio, graphene};
use vte::{Terminal, TerminalExt};

use crate::integration;
use crate::marks::Mark;

pub struct Pane {
    /// What the tab lays out. Layers over the terminal are added here.
    pub overlay: gtk::Overlay,
    pub terminal: Terminal,
}

impl Pane {
    pub fn new(terminal: Terminal) -> Self {
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&terminal));
        remember_top(&terminal);
        if integration::attached(&terminal) {
            gutter(&overlay, &terminal);
        }
        Self { overlay, terminal }
    }

    /// The pane a terminal is in.
    pub fn of(terminal: &Terminal) -> Option<Self> {
        let overlay = terminal.parent().and_downcast::<gtk::Overlay>()?;
        Some(Self {
            overlay,
            terminal: terminal.clone(),
        })
    }

    /// Where the top of `row` is, in pixels from the top of the overlay, or None when the row is out of sight or gone from the
    /// scrollback. Rows are counted as `cursor_position` counts them: from the first the terminal ever had, however many have
    /// been dropped since. A row is `terminal.char_height()` pixels tall, and one partly in sight can start above the
    /// terminal's first.
    pub fn row_y(&self, row: i64) -> Option<f64> {
        let adjustment = self.terminal.vadjustment()?;
        let oldest = oldest_row(&self.terminal, adjustment.upper() as i64);
        if row < oldest {
            return None;
        }
        // The row at the top. At the end of the scrollback it is a screen from the end, whatever the position says: clearing
        // the scrollback from there (CSI 3J) doesn't move it. Scrolled back, it is the one noted when the view was put there.
        let end = end(&adjustment);
        let top = if adjustment.value() < end {
            // SAFETY: only `remember_top` sets this key, always with this type, and GTK objects stay on one thread.
            unsafe { self.terminal.data::<Rc<Cell<f64>>>(TOP)?.as_ref().get() }
        } else {
            oldest as f64 + end
        };
        let y = in_view(
            row,
            top,
            self.terminal.char_height() as f64,
            f64::from(self.terminal.height()),
        )?;
        // The terminal's own coordinates start inside its padding.
        self.terminal
            .compute_point(&self.overlay, &graphene::Point::new(0.0, y as f32))
            .map(|point| f64::from(point.y()))
    }
}

/// The strip in the terminal's left padding where a command that failed or took long has its mark, beside the line it
/// was typed on. Pointing at a mark says what happened.
fn gutter(overlay: &gtk::Overlay, terminal: &Terminal) {
    let strip = gtk::DrawingArea::builder()
        .halign(gtk::Align::Start)
        .margin_start(4)
        .width_request(10)
        .has_tooltip(true)
        .can_focus(false)
        .build();
    let weak = terminal.downgrade();
    strip.set_draw_func({
        let weak = weak.clone();
        move |strip, context, _, _| {
            let Some(terminal) = weak.upgrade() else {
                return;
            };
            for (mark, top, height) in placed(&terminal) {
                let color = if mark.failed() {
                    gdk::RGBA::parse(theme::look().palette.danger.as_str()).ok()
                } else {
                    None
                };
                // A long command that went well is marked in the text's colour, faintly.
                let color = color.unwrap_or_else(|| strip.color().with_alpha(0.35));
                context.set_source_rgba(
                    color.red().into(),
                    color.green().into(),
                    color.blue().into(),
                    color.alpha().into(),
                );
                context.rectangle(0.0, top + 2.0, 4.0, height - 4.0);
                // Nothing to do about a mark that can't be drawn.
                let _ = context.fill();
            }
        }
    });
    strip.connect_query_tooltip({
        let weak = weak.clone();
        move |_, _, y, _, tooltip| {
            let y = f64::from(y);
            let Some((mark, ..)) = weak.upgrade().and_then(|terminal| {
                placed(&terminal)
                    .into_iter()
                    .find(|&(_, top, height)| y >= top && y < top + height)
            }) else {
                return false;
            };
            tooltip.set_text(Some(&describe(&mark)));
            true
        }
    });
    let redraw = {
        let strip = strip.downgrade();
        move || {
            if let Some(strip) = strip.upgrade() {
                strip.queue_draw();
            }
        }
    };
    theme::on_fade(&strip, redraw.clone());
    terminal.connect_contents_changed({
        let redraw = redraw.clone();
        move |_| redraw()
    });
    if let Some(adjustment) = terminal.vadjustment() {
        adjustment.connect_value_changed(move |_| redraw());
    }
    overlay.add_overlay(&strip);
}

/// The marks in view, each with the top and height of its row in the overlay.
fn placed(terminal: &Terminal) -> Vec<(Mark, f64, f64)> {
    let Some(pane) = Pane::of(terminal) else {
        return Vec::new();
    };
    let height = terminal.char_height() as f64;
    integration::shown(terminal)
        .into_iter()
        .filter_map(|mark| Some((mark, pane.row_y(mark.row)?, height)))
        .collect()
}

/// What a mark's tooltip says.
fn describe(mark: &Mark) -> String {
    let took = mark.took.filter(|_| mark.long()).map(spell);
    match (mark.status.filter(|&status| status != 0), took) {
        (Some(status), Some(took)) => format!("Failed with status {status} after {took}"),
        (Some(status), None) => format!("Failed with status {status}"),
        (None, Some(took)) => format!("Took {took}"),
        (None, None) => String::new(),
    }
}

pub(crate) fn spell(time: Duration) -> String {
    let seconds = time.as_secs();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds} s"),
        (0, minutes, seconds) => format!("{minutes} min {seconds} s"),
        (hours, minutes, _) => format!("{hours} h {minutes} min"),
    }
}

/// Where the scroll position is at the end of the scrollback.
fn end(adjustment: &gtk::Adjustment) -> f64 {
    adjustment.upper() - adjustment.page_size()
}

/// Where `remember_top` keeps the row at the top of a view that is scrolled back.
const TOP: &str = "autark-pane-top";

/// VTE's scroll position counts from the oldest row held, and it isn't moved when rows are dropped under a view that is
/// scrolled back. So the row at the top is noted each time the position is set, which is while it is still right.
fn remember_top(terminal: &Terminal) {
    let Some(adjustment) = terminal.vadjustment() else {
        return;
    };
    let top = Rc::new(Cell::new(0.0));
    // SAFETY: the key is this module's own and always holds this type.
    unsafe { terminal.set_data(TOP, top.clone()) };
    let weak = terminal.downgrade();
    adjustment.connect_value_changed(move |adjustment| {
        if let Some(terminal) = weak.upgrade()
            && adjustment.value() < end(adjustment)
        {
            let oldest = oldest_row(&terminal, adjustment.upper() as i64);
            top.set(oldest as f64 + adjustment.value());
        }
    });
}

/// The oldest row VTE still holds, counted as `cursor_position` counts; `held` is how many the scroll position has.
///
/// VTE doesn't say. But what it writes out starts at that row, and text asked for by row number is empty before it, so
/// the blank rows at the start of each differ by the distance between the two starts. With no text held at all, a whole
/// screen is taken to be one just cleared, with the cursor at its top, and less than that to end at the cursor: a
/// program that moves the cursor over an empty screen gets a wrong answer until it writes something.
pub(crate) fn oldest_row(terminal: &Terminal, held: i64) -> i64 {
    let cursor = terminal.cursor_position().1;
    let screen = terminal.row_count();
    let columns = terminal.column_count();
    // Surely no later than the oldest row, with a screen to spare.
    let from = (cursor - held - screen).max(0);
    let mut asked = Blank::new(columns);
    let mut next = from;
    while !asked.text && next <= cursor + screen {
        let (text, _) = terminal.text_range_format(vte::Format::Text, next, 0, next + screen, 0);
        asked.take(text.as_deref().unwrap_or_default().as_bytes());
        next += screen;
    }
    let stream = gio::WriteOutputStream::new(Blank::new(columns));
    // It fails once there is text, which stops VTE writing out the whole scrollback.
    let _ = terminal.write_contents_sync(&stream, vte::WriteFlags::Default, gio::Cancellable::NONE);
    let written = stream
        .close_and_take()
        .downcast::<Blank>()
        .expect("what the stream was made with");
    if asked.text && written.text {
        from + asked.rows - written.rows
    } else if held <= screen && written.rows >= screen {
        cursor
    } else {
        (cursor + 1 - written.rows).max(0)
    }
}

/// How many rows at the start of a terminal's text have nothing in them, read a piece at a time.
struct Blank {
    columns: i64,
    column: i64,
    rows: i64,
    /// Whether text has been reached, after which there is nothing more to count.
    text: bool,
}

impl Blank {
    fn new(columns: i64) -> Self {
        Self {
            columns,
            column: 0,
            rows: 0,
            text: false,
        }
    }

    fn take(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.text {
                return;
            }
            if byte == b'\n' {
                self.rows += 1;
                self.column = 0;
                continue;
            }
            // A row that runs on into the next has no newline.
            if self.column == self.columns {
                self.rows += 1;
                self.column = 0;
            }
            // A cell never written to comes out as a NUL.
            if matches!(byte, b' ' | 0) {
                self.column += 1;
            } else {
                self.text = true;
            }
        }
    }
}

impl io::Write for Blank {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.take(bytes);
        if self.text {
            Err(io::Error::other("text reached"))
        } else {
            Ok(bytes.len())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The top of `row` in a view `height` pixels tall whose top is at row `first` (a fraction while scrolling smoothly), with
/// rows `cell` pixels tall; None when no part of the row is in the view.
fn in_view(row: i64, first: f64, cell: f64, height: f64) -> Option<f64> {
    let y = (row as f64 - first) * cell;
    (y + cell > 0.0 && y < height).then_some(y)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gtk::glib;

    use super::*;

    #[test]
    fn a_row_has_a_place_only_while_some_of_it_is_in_view() {
        assert_eq!(in_view(100, 100.0, 17.0, 340.0), Some(0.0));
        assert_eq!(in_view(119, 100.0, 17.0, 340.0), Some(323.0));
        assert_eq!(in_view(120, 100.0, 17.0, 340.0), None);
        assert_eq!(in_view(99, 100.0, 17.0, 340.0), None);
        // Scrolled half a row on: the first row still shows its lower half.
        assert_eq!(in_view(100, 100.5, 17.0, 340.0), Some(-8.5));
    }

    #[test]
    fn a_marks_tooltip_says_how_the_command_ended_and_how_long_a_long_one_took() {
        let said = |status, seconds| {
            describe(&Mark {
                row: 0,
                status: Some(status),
                took: Some(Duration::from_secs(seconds)),
            })
        };
        assert_eq!(said(1, 2), "Failed with status 1");
        assert_eq!(said(130, 75), "Failed with status 130 after 1 min 15 s");
        assert_eq!(said(0, 6), "Took 6 s");
        assert_eq!(said(0, 7260), "Took 2 h 1 min");
    }

    #[test]
    fn blank_rows_are_counted_up_to_the_first_text() {
        let count = |pieces: &[&[u8]]| {
            let mut blank = Blank::new(4);
            for piece in pieces {
                blank.take(piece);
            }
            (blank.rows, blank.text)
        };
        assert_eq!(count(&[b"\n\n  x\n\n"]), (2, true));
        assert_eq!(count(&[b"\n", b"\0\0\n \n"]), (3, false));
        // Spaces that run on: a full row, then the text on the next.
        assert_eq!(count(&[b"    ", b"  x"]), (1, true));
        assert_eq!(count(&[b"    x"]), (1, true));
        assert_eq!(count(&[b"    \nx"]), (1, true));
    }

    fn settle(millis: u64) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(millis) {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The helper against what VTE itself finds under a point, with padding as the app has: the view scrolled back, the
    /// oldest rows trimmed off the scrollback, and the scrollback cleared.
    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_rows_place_is_where_vte_has_the_row() {
        let css = gtk::CssProvider::new();
        css.load_from_string("vte-terminal { padding: 18px 22px; }");
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().expect("a display"),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        // Before any terminal of the test run: VTE takes our termprops only then.
        integration::install();
        let pane = Pane::new(Terminal::new());
        let terminal = &pane.terminal;
        // Taller rows and larger letters, as line_height and zoom make them.
        terminal.set_cell_height_scale(1.5);
        terminal.set_font_scale(1.3);
        let regex = vte::Regex::for_match(r"row-[0-9]+", 0x0000_0400).expect("a regex");
        terminal.match_add_regex(&regex, 0);
        let window = gtk::Window::builder()
            .default_width(600)
            .default_height(400)
            .child(&pane.overlay)
            .build();
        window.present();
        settle(500);
        let feed = |text: &str| {
            terminal.feed(text.as_bytes());
            settle(300);
        };
        let cursor = || terminal.cursor_position().1;
        // Each line says which row it is on, counted as the cursor is.
        let lines = |rows: std::ops::Range<i64>| {
            rows.map(|row| format!("row-{row}\r\n")).collect::<String>()
        };
        // `row`, which says so, is where the helper has it.
        let check = |row: i64, when: &str| {
            let top = pane
                .row_y(row)
                .unwrap_or_else(|| panic!("row {row} is out of view, {when}"));
            let cell = terminal.char_height() as f64;
            // VTE can keep the text it searched from before the last output; this makes it read again. After the helper has
            // answered, since it also brings the scroll position up to date.
            terminal.set_scrollback_lines(terminal.scrollback_lines());
            // VTE is asked in the terminal's coordinates.
            let at = |y: f64| {
                let point = pane
                    .overlay
                    .compute_point(terminal, &graphene::Point::new(30.0, y as f32))
                    .expect("one window");
                terminal
                    .check_match_at(f64::from(point.x()), f64::from(point.y()))
                    .0
            };
            let name = Some(format!("row-{row}").into());
            assert_eq!(at(top + 1.0), name, "the row's top, {when}");
            assert_eq!(at(top + cell - 1.0), name, "its bottom, {when}");
            assert_ne!(at(top - 1.0), name, "above it, {when}");
        };
        let adjustment = terminal.vadjustment().expect("a scroll position");
        let scroll_to = |value: f64| {
            adjustment.set_value(value);
            settle(200);
        };

        feed(&lines(0..200));
        check(199, "at the end");
        for value in [50.0, 50.5] {
            scroll_to(value);
            check(53, "scrolled back");
        }
        assert_eq!(pane.row_y(0), None);

        // A short scrollback: the oldest rows are gone, and the scroll position counts from the oldest one left.
        terminal.set_scrollback_lines(60);
        scroll_to(adjustment.upper());
        feed(&lines(200..400));
        let oldest = 400 + 1 - adjustment.upper() as i64;
        assert!(oldest > 0, "nothing was trimmed");
        check(cursor() - 1, "with rows trimmed");
        scroll_to(10.0);
        check(oldest + 12, "with rows trimmed, scrolled back");
        assert_eq!(pane.row_y(0), None);

        // The same, when the oldest rows left have no text in them.
        scroll_to(adjustment.upper());
        let held = adjustment.upper() as i64;
        let start = cursor();
        feed(&"\r\n".repeat(100));
        feed(&lines(start + 100..start + 100 + held - 10));
        scroll_to(5.0);
        // Ten blank rows, then text: the view starts five rows into the blank ones.
        check(start + 100, "with blank rows the oldest");

        // Scrolled back while output goes on: the view stays on its rows while older ones are dropped, and VTE doesn't move the
        // scroll position to match.
        scroll_to(adjustment.upper());
        let start = cursor();
        feed(&lines(start..start + 100));
        let top = start + 100 + 1 - adjustment.upper() as i64 + 30;
        scroll_to(30.0);
        feed(&lines(start + 100..start + 110));
        check(top + 2, "scrolled back, with rows trimmed since");
        feed(&lines(start + 110..start + 160));
        assert_eq!(pane.row_y(top + 2), None, "the row has been dropped");

        // CSI 3J alone: the scrollback goes and the screen stays.
        scroll_to(adjustment.upper());
        feed("\x1b[3J");
        check(cursor() - 1, "after CSI 3J");

        // As `clear` does it. The cursor is in sight before there is any text.
        feed("\x1b[H\x1b[2J\x1b[3J");
        let row = cursor();
        assert_eq!(
            pane.row_y(row),
            Some(18.0),
            "the cursor on a screen just cleared"
        );
        feed(&format!("row-{row}"));
        check(row, "after clear");
        assert_eq!(pane.row_y(row - 1), None);
        window.destroy();
    }
}
