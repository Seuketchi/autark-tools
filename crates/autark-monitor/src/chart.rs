//! The sheet's head: what the page's graph says, and the graph.

use std::cell::RefCell;
use std::rc::Rc;

use autark_common::theme;
use gtk::prelude::*;

use crate::stats::Sample;
use crate::stats::model::{Page, Pick};
use crate::window::{View, bytes, rate};

/// Its height, with the rule under it.
const HEIGHT: i32 = 186;

/// What the graph draws.
#[derive(Default)]
struct Series {
    values: Vec<f64>,
    second: Option<Vec<f64>>,
    /// The top of the graph, when it isn't the largest value's.
    top: Option<f64>,
}

pub struct Chart {
    root: gtk::Box,
    stale: gtk::Image,
    title: gtk::Label,
    caption: gtk::Label,
    area: gtk::DrawingArea,
    series: Rc<RefCell<Series>>,
    /// For the first line, which picks the app it names.
    #[allow(dead_code)]
    on_pick: Box<dyn Fn(Pick)>,
}

impl Chart {
    pub fn new(on_pick: impl Fn(Pick) + 'static) -> Self {
        let stale = gtk::Image::from_icon_name("dialog-warning-symbolic");
        stale.add_css_class("stale");
        let title = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        title.add_css_class("chart-title");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&stale);
        line.append(&title);
        let caption = gtk::Label::builder().xalign(0.0).build();
        caption.add_css_class("chart-caption");
        let area = gtk::DrawingArea::builder().vexpand(true).build();
        theme::redraw_on_change(&area);
        let series = Rc::new(RefCell::new(Series::default()));
        let drawn = series.clone();
        area.set_draw_func(move |_, cr, width, height| {
            draw(&drawn.borrow(), cr, f64::from(width), f64::from(height));
        });
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.add_css_class("chart");
        root.set_size_request(-1, HEIGHT);
        root.set_vexpand(false);
        root.append(&line);
        root.append(&caption);
        root.append(&area);
        Self {
            root,
            stale,
            title,
            caption,
            area,
            series,
            on_pick: Box::new(on_pick),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn update(&self, view: &View) {
        let samples = &view.history.samples;
        let take = |f: fn(&Sample) -> f64| samples.iter().map(f).collect::<Vec<f64>>();
        let (values, second, top): (_, Option<Vec<f64>>, _) = match view.page {
            Page::Processor => (take(|s| s.cpu), None, Some(100.0)),
            Page::Memory => (take(|s| s.memory), None, Some(100.0)),
            Page::Energy => (take(|s| s.watts.unwrap_or(0.0)), None, None),
            Page::Disk => (take(|s| s.disk_read), Some(take(|s| s.disk_write)), None),
            Page::Network | Page::Ports => (take(|s| s.received), Some(take(|s| s.sent)), None),
            Page::Card => (Vec::new(), None, None),
        };
        self.series.replace(Series {
            values,
            second,
            top,
        });
        self.area.queue_draw();
        let (title, caption) = text(view);
        self.stale.set_visible(view.stale);
        if view.stale {
            self.title.add_css_class("stale");
        } else {
            self.title.remove_css_class("stale");
        }
        self.title.set_label(&title);
        self.caption.set_label(&caption);
    }
}

/// The line on top and the figures under it. Old figures are said to be so in the line's place.
fn text(view: &View) -> (String, String) {
    let Some(snapshot) = view.snapshot else {
        return Default::default();
    };
    let samples = &view.history.samples;
    let minutes = (samples.len() as f64 / 60.0).ceil().max(1.0) as u64;
    let span = if minutes >= 10 {
        "last 10 minutes".to_owned()
    } else {
        format!("last {minutes} min")
    };
    let watts: Vec<f64> = samples.iter().filter_map(|s| s.watts).collect();
    let (title, caption) = match view.page {
        Page::Processor => (
            format!("Processor load, {span}"),
            format!(
                "Now {:.0}%  ·  {} cores",
                snapshot.cpu.total,
                snapshot.cpu.cores.len()
            ),
        ),
        Page::Memory => (
            format!("Memory used, {span}"),
            format!(
                "{} of {}",
                bytes(snapshot.memory.used),
                bytes(snapshot.memory.total)
            ),
        ),
        Page::Energy => (
            format!("Power draw, {span}"),
            match &snapshot.power {
                Some(power) => format!(
                    "Now {:.1} W  ·  average {:.1} W",
                    power.watts,
                    watts.iter().sum::<f64>() / watts.len().max(1) as f64
                ),
                None => "Not measurable on AC without the power helper".to_owned(),
            },
        ),
        Page::Disk => (
            format!("Read and written, {span}"),
            format!(
                "Read {}  ·  written {}",
                rate(snapshot.disk.read as f64),
                rate(snapshot.disk.write as f64)
            ),
        ),
        Page::Card => (view.page.title().to_owned(), String::new()),
        Page::Network | Page::Ports => (
            format!("Received and sent, {span}"),
            format!(
                "In {}  ·  out {}",
                rate(snapshot.network.read as f64),
                rate(snapshot.network.write as f64)
            ),
        ),
    };
    let title = if view.stale {
        "These figures are old. Waiting for new ones…".to_owned()
    } else {
        title
    };
    (title, caption)
}

fn draw(series: &Series, cr: &gtk::cairo::Context, width: f64, height: f64) {
    let values = &series.values;
    if values.len() < 2 {
        return;
    }
    let peak = values
        .iter()
        .chain(series.second.iter().flatten())
        .copied()
        .fold(0.0, f64::max);
    let max = series.top.unwrap_or((peak * 1.15).max(1e-9));
    let point = |i: usize, count: usize, v: f64| {
        (
            i as f64 / (count - 1) as f64 * width,
            height - 2.0 - (v / max).min(1.0) * (height - 4.0),
        )
    };
    let trace = |series: &[f64]| {
        for (i, &v) in series.iter().enumerate() {
            let (x, y) = point(i, series.len(), v);
            if i == 0 {
                cr.move_to(x, y)
            } else {
                cr.line_to(x, y)
            }
        }
    };
    trace(values);
    cr.line_to(width, height);
    cr.line_to(0.0, height);
    cr.close_path();
    let palette = &theme::look().palette;
    theme::set_source(cr, &palette.accent, 0.14);
    let _ = cr.fill();
    cr.set_line_width(2.0);
    trace(values);
    theme::set_source(cr, &palette.accent, 1.0);
    let _ = cr.stroke();
    if let Some(second) = &series.second {
        trace(second);
        theme::set_source(cr, &palette.warning, 1.0);
        let _ = cr.stroke();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::Event;
    use crate::window::State;

    #[test]
    fn old_figures_are_said_to_be_old_on_the_first_line() {
        let mut state = State::default();
        state.receive(Event::Snapshot(Box::default()));
        assert_eq!(text(&View::of(&state)).0, "Processor load, last 1 min");
        state.receive(Event::Unavailable("it stopped".into()));
        assert_eq!(
            text(&View::of(&state)).0,
            "These figures are old. Waiting for new ones…"
        );
    }
}
