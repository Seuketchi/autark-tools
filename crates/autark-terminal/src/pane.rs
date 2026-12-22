//! A pane: what a tab's page is. An overlay with the terminal as its child, so that things can be drawn over the
//! terminal's rows without the terminal knowing of them.

use gtk::graphene;
use gtk::prelude::*;
use vte::{Terminal, TerminalExt};

pub struct Pane {
    /// The notebook's page. Layers over the terminal are added here.
    pub overlay: gtk::Overlay,
    pub terminal: Terminal,
}

impl Pane {
    pub fn new(terminal: Terminal) -> Self {
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&terminal));
        Self { overlay, terminal }
    }

    /// The pane that a notebook page is.
    pub fn of(page: &gtk::Widget) -> Option<Self> {
        let overlay = page.downcast_ref::<gtk::Overlay>()?.clone();
        let terminal = overlay.child().and_downcast::<Terminal>()?;
        Some(Self { overlay, terminal })
    }

    /// Where the top of `row` is, in pixels from the top of the overlay, or None when the row is scrolled out of sight. Rows
    /// are counted as VTE counts them (`cursor_position`): from the start of the scrollback, not of the screen. A row is
    /// `terminal.char_height()` pixels tall, and one partly in sight can start above the terminal's first.
    #[allow(dead_code)] // Nothing is drawn over the rows yet.
    pub fn row_y(&self, row: i64) -> Option<f64> {
        let y = in_view(
            row,
            self.terminal.vadjustment()?.value(),
            self.terminal.char_height() as f64,
            f64::from(self.terminal.height()),
        )?;
        // The terminal's own coordinates start inside its padding.
        self.terminal
            .compute_point(&self.overlay, &graphene::Point::new(0.0, y as f32))
            .map(|point| f64::from(point.y()))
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

    fn settle(millis: u64) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(millis) {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The helper against what VTE itself finds under a point, with padding as the app has and the view scrolled back.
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
        for row in 0..200 {
            terminal.feed(format!("row-{row}\r\n").as_bytes());
        }
        settle(300);
        let adjustment = terminal.vadjustment().expect("a scroll position");
        for scrolled_to in [adjustment.value(), 50.0, 50.5] {
            adjustment.set_value(scrolled_to);
            settle(200);
            let row = scrolled_to as i64 + 3;
            let top = pane.row_y(row).expect("in view");
            let cell = terminal.char_height() as f64;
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
            assert_eq!(at(top + 1.0), name, "the row's top, at {scrolled_to}");
            assert_eq!(at(top + cell - 1.0), name, "its bottom, at {scrolled_to}");
            assert_ne!(at(top - 1.0), name, "above it, at {scrolled_to}");
        }
        assert_eq!(pane.row_y(0), None);
        window.destroy();
    }
}
