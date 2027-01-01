//! Resources from `autark-stats`: watched while the widget is on the desktop, and not at all otherwise.

use std::cell::RefCell;
use std::f64::consts::TAU;
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::stats::Snapshot;
use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;

use super::clock::{drawing, ink};
use super::grid::Size;
use super::pace::Pace;
use super::{Sources, frame};
use crate::shared::Shared;

#[zbus::proxy(
    interface = "org.autark.Stats1",
    default_service = "org.autark.Stats1",
    default_path = "/org/autark/Stats1"
)]
pub trait Stats {
    fn watch(&self, interval_ms: u32) -> zbus::Result<()>;
    fn unwatch(&self) -> zbus::Result<()>;
    fn snapshot(&self) -> zbus::Result<String>;
    #[zbus(signal)]
    fn updated(&self, snapshot: &str) -> zbus::Result<()>;
}

#[derive(Clone)]
pub enum Feed {
    Waiting,
    Reading(Rc<History>),
    /// The service isn't there.
    Unavailable,
}

/// The readings of the last minute, however often they come, the oldest first and never none.
pub struct History(Vec<Sample>);

#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    /// Percent of the whole processor.
    cpu: f64,
    /// Bytes used, and that as a part of all there is.
    memory: (u64, f64),
    watts: Option<f64>,
}

/// How far back the graphs go.
const KEPT: Duration = Duration::from_secs(60);

/// `feed` with a reading taken `at` added and what is over a minute older gone.
fn add(feed: &Feed, snapshot: &Snapshot, at: Instant) -> Feed {
    let mut samples = match feed {
        Feed::Reading(history) => history.0.clone(),
        _ => Vec::new(),
    };
    samples.retain(|sample| at.saturating_duration_since(sample.at) <= KEPT);
    let Snapshot { memory, .. } = snapshot;
    let share = if memory.total > 0 {
        memory.used as f64 / memory.total as f64
    } else {
        0.0
    };
    samples.push(Sample {
        at,
        cpu: snapshot.cpu.total,
        memory: (memory.used, share),
        watts: snapshot.power.as_ref().map(|power| power.watts),
    });
    Feed::Reading(Rc::new(History(samples)))
}

impl History {
    fn last(&self) -> Sample {
        self.0[self.0.len() - 1]
    }

    /// One measure over the minute: how far along it each reading is, and how high, both from 0 to 1.
    fn line(&self, measure: Measure) -> Vec<(f64, f64)> {
        let now = self.last().at;
        self.0
            .iter()
            .filter_map(|sample| {
                let ago = now.saturating_duration_since(sample.at).as_secs_f64();
                let height = measure.height(sample)?;
                Some((1.0 - ago / KEPT.as_secs_f64(), height.clamp(0.0, 1.0)))
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Measure {
    Cpu,
    Memory,
    Power,
}

impl Measure {
    const ALL: [Measure; 3] = [Measure::Cpu, Measure::Memory, Measure::Power];

    fn name(self) -> &'static str {
        match self {
            Measure::Cpu => "CPU",
            Measure::Memory => "Memory",
            Measure::Power => "Power",
        }
    }

    fn height(self, sample: &Sample) -> Option<f64> {
        match self {
            Measure::Cpu => Some(sample.cpu / 100.0),
            Measure::Memory => Some(sample.memory.1),
            // Twenty watts fills the graph: about what a laptop draws flat out.
            Measure::Power => sample.watts.map(|watts| watts / 20.0),
        }
    }

    /// The figure beside the graph; none where it can't be measured.
    fn value(self, sample: &Sample) -> Option<String> {
        match self {
            Measure::Cpu => Some(format!("{:.0}%", sample.cpu)),
            Measure::Memory => Some(format!("{:.1} GB", sample.memory.0 as f64 / 1e9)),
            // Without RAPL or a discharging battery there's no power figure to show.
            Measure::Power => sample.watts.map(|watts| format!("{watts:.1} W")),
        }
    }
}

/// What the card says while it has nothing to draw.
fn waiting(feed: &Feed) -> Option<&'static str> {
    match feed {
        Feed::Waiting => Some("Reading…"),
        Feed::Unavailable => Some("Readings are off"),
        Feed::Reading(_) => None,
    }
}

/// Watches until dropped, then unwatches. Retries every five seconds if the service is gone.
pub async fn follow(feed: Shared<Feed>, pace: Pace) {
    let interval_ms = if pace == Pace::Slow { 10_000 } else { 2000 };
    loop {
        let result = async {
            let connection = zbus::Connection::session().await?;
            watch(&connection, &feed, interval_ms).await
        };
        if result.await.is_err() {
            feed.set(Feed::Unavailable);
        }
        glib::timeout_future(Duration::from_secs(5)).await;
    }
}

/// What `watch` hears.
enum Heard {
    Update(Updated),
    /// The service's name changed hands: whether anyone has it now.
    Service(bool),
}

/// Watches over `connection` until it ends. A service that stops is said to be gone, and one that starts knows of no
/// watcher, so it is asked again.
async fn watch(
    connection: &zbus::Connection,
    feed: &Shared<Feed>,
    interval_ms: u32,
) -> zbus::Result<()> {
    let proxy = StatsProxy::new(connection).await?;
    let updates = proxy.receive_updated().await?.map(Heard::Update);
    let owners = proxy.inner().receive_owner_changed().await?;
    let owners = owners.map(|owner| Heard::Service(owner.is_some()));
    proxy.watch(interval_ms).await?;
    // Unwatches on the way out, however this future ends.
    let _unwatch = Unwatch(proxy.clone());
    let mut heard = std::pin::pin!(futures_util::stream::select(updates, owners));
    while let Some(next) = heard.next().await {
        match next {
            Heard::Update(update) => {
                match serde_json::from_str::<Snapshot>(update.args()?.snapshot) {
                    Ok(snapshot) => feed.set(add(&feed.get(), &snapshot, Instant::now())),
                    Err(err) => eprintln!("notifyd: a stats update didn't parse: {err}"),
                }
            }
            Heard::Service(false) => feed.set(Feed::Unavailable),
            Heard::Service(true) => {
                if matches!(feed.get(), Feed::Unavailable) {
                    feed.set(Feed::Waiting);
                }
                proxy.watch(interval_ms).await?;
            }
        }
    }
    Ok(())
}

/// Sends `Unwatch` when dropped. Leaving the bus would do too, but notifyd never leaves it.
struct Unwatch(StatsProxy<'static>);

impl Drop for Unwatch {
    fn drop(&mut self) {
        let proxy = self.0.clone();
        glib::spawn_future_local(async move {
            let _ = proxy.unwatch().await;
        });
    }
}

/// The minute as a line over its own shade, with a dot at now. `inset` keeps the dot clear of the right edge.
fn draw_graph(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    (width, height): (f64, f64),
    inset: f64,
    line: &[(f64, f64)],
) {
    let points: Vec<(f64, f64)> = line
        .iter()
        .map(|(along, up)| (along * (width - inset), height - 2.0 - up * (height - 8.0)))
        .collect();
    let (Some(&(first, _)), Some(&(last, now))) = (points.first(), points.last()) else {
        return;
    };
    let trace = || {
        cr.new_path();
        for &(x, y) in &points {
            cr.line_to(x, y);
        }
    };
    trace();
    cr.line_to(last, height);
    cr.line_to(first, height);
    ink(area, cr, "accent", 0.18);
    let _ = cr.fill();
    ink(area, cr, "accent", 1.0);
    cr.set_line_width(2.0);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    trace();
    let _ = cr.stroke();
    cr.arc(last, now, 3.5, 0.0, TAU);
    let _ = cr.fill();
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class(class);
    label
}

/// A measure's name, figure and graph, laid out as `size` has it, and where its figure goes.
fn part(
    size: Size,
    measure: Measure,
    feed: &Rc<RefCell<Feed>>,
) -> (gtk::Box, gtk::Label, gtk::DrawingArea) {
    let name = label(measure.name(), "name");
    let value = label("", "value");
    let graph = drawing({
        let feed = feed.clone();
        let inset = if size == Size::Small { 16.0 } else { 5.0 };
        move |area, cr, width, height| {
            if let Feed::Reading(history) = &*feed.borrow() {
                draw_graph(area, cr, (width, height), inset, &history.line(measure));
            }
        }
    });
    graph.add_css_class("graph");
    graph.set_hexpand(true);
    let part = gtk::Box::new(gtk::Orientation::Vertical, 0);
    part.set_hexpand(true);
    match size {
        Size::Small => {
            part.append(&value);
            part.append(&name);
            // As wide as the margins it reaches out by (css/resources.css), or it measures less than nothing.
            graph.set_content_width(2 * 14);
            graph.set_content_height(60);
            graph.set_vexpand(true);
            graph.set_valign(gtk::Align::End);
        }
        Size::Medium => {
            part.append(&name);
            part.append(&value);
            graph.set_content_height(54);
            graph.set_margin_top(6);
        }
        Size::Large => {
            let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            name.set_hexpand(true);
            head.append(&name);
            head.append(&value);
            part.append(&head);
            graph.set_content_height(62);
        }
    }
    part.append(&graph);
    (part, value, graph)
}

pub fn card(sources: &Sources, size: Size) -> gtk::Box {
    let frame = frame::frame(size, "activity", "sys_blue", "Resources");
    frame.card.add_css_class("resources");
    // The small card's graph runs to its edges.
    frame.card.set_overflow(gtk::Overflow::Hidden);
    let tile = frame
        .card
        .first_child()
        .and_then(|header| header.first_child());

    let feed = Rc::new(RefCell::new(Feed::Waiting));
    let parts = gtk::Box::new(
        if size == Size::Medium {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        },
        if size == Size::Medium { 12 } else { 6 },
    );
    parts.set_homogeneous(size == Size::Medium);
    parts.set_vexpand(true);
    // Small has room for the processor alone.
    let shown = if size == Size::Small { 1 } else { 3 };
    let drawn: Vec<_> = Measure::ALL
        .into_iter()
        .take(shown)
        .map(|measure| {
            let (part, value, graph) = part(size, measure, &feed);
            parts.append(&part);
            (measure, part, value, graph)
        })
        .collect();
    frame.body.append(&parts);

    let flat = drawing(|area, cr, width, height| {
        ink(area, cr, "text2", 0.6);
        cr.set_line_width(2.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_dash(&[2.0, 6.0], 0.0);
        cr.move_to(2.0, height / 2.0);
        cr.line_to(width - 2.0, height / 2.0);
        let _ = cr.stroke();
    });
    flat.set_content_height(24);
    flat.set_vexpand(true);
    flat.set_valign(gtk::Align::Center);
    let words = frame::quiet("");
    let nothing = gtk::Box::new(gtk::Orientation::Vertical, 0);
    nothing.set_vexpand(true);
    nothing.append(&flat);
    nothing.append(&words);
    frame.body.append(&nothing);

    sources.feed.watch(&frame.card, move |_, now| {
        feed.replace(now.clone());
        let said = waiting(now);
        nothing.set_visible(said.is_some());
        parts.set_visible(said.is_none());
        words.set_label(said.unwrap_or(""));
        // The sign loses its colour while there is nothing to draw.
        if let Some(tile) = &tile {
            if said.is_some() {
                tile.remove_css_class("sys_blue");
            } else {
                tile.add_css_class("sys_blue");
            }
        }
        let Feed::Reading(history) = now else { return };
        for (measure, part, value, graph) in &drawn {
            let figure = measure.value(&history.last());
            part.set_visible(figure.is_some());
            value.set_label(figure.as_deref().unwrap_or(""));
            graph.queue_draw();
        }
    });
    frame.card
}

#[cfg(test)]
mod tests {
    use autark_common::stats::{Cpu, Memory, Power};

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::battery::bus::Bus;
    use super::*;

    fn snapshot(cpu: f64, watts: Option<f64>) -> Snapshot {
        Snapshot {
            cpu: Cpu {
                total: cpu,
                ..Cpu::default()
            },
            memory: Memory {
                total: 16_000_000_000,
                used: 9_400_000_000,
                ..Memory::default()
            },
            power: watts.map(|watts| Power {
                watts,
                source: "rapl".to_owned(),
            }),
            ..Snapshot::default()
        }
    }

    /// A minute and ten seconds of readings, `every` so many seconds, and the history after them.
    fn after_seventy_seconds(every: usize) -> Rc<History> {
        let start = Instant::now();
        let mut feed = Feed::Waiting;
        for second in (0..=70).step_by(every) {
            feed = add(
                &feed,
                &snapshot(23.0, None),
                start + Duration::from_secs(second),
            );
        }
        match feed {
            Feed::Reading(history) => history,
            _ => panic!("nothing read"),
        }
    }

    #[test]
    fn the_graph_stays_one_minute_at_either_pace() {
        for (every, readings) in [(2, 31), (10, 7)] {
            let line = after_seventy_seconds(every).line(Measure::Cpu);
            assert_eq!(line.len(), readings, "every {every} s");
            assert_eq!(line[0], (0.0, 0.23));
            assert_eq!(line[readings - 1], (1.0, 0.23));
        }
    }

    #[test]
    fn the_figures_are_the_last_readings_and_power_shows_only_where_it_is_measured() {
        let at = Instant::now();
        let read = |watts| match add(&Feed::Waiting, &snapshot(23.4, watts), at) {
            Feed::Reading(history) => history,
            _ => panic!("nothing read"),
        };
        let with = read(Some(14.2));
        let figures: Vec<_> = Measure::ALL
            .into_iter()
            .map(|measure| measure.value(&with.last()))
            .collect();
        assert_eq!(
            figures,
            ["23%", "9.4 GB", "14.2 W"].map(|figure| Some(figure.to_owned()))
        );
        assert_eq!(Measure::Power.value(&read(None).last()), None);
        assert!(read(None).line(Measure::Power).is_empty());
        // More than the graph holds stays at its top.
        assert_eq!(read(Some(45.0)).line(Measure::Power), [(1.0, 1.0)]);
    }

    #[test]
    fn with_nothing_to_draw_it_says_why() {
        assert_eq!(waiting(&Feed::Waiting), Some("Reading…"));
        assert_eq!(waiting(&Feed::Unavailable), Some("Readings are off"));
        assert_eq!(
            waiting(&add(
                &Feed::Unavailable,
                &snapshot(1.0, None),
                Instant::now()
            )),
            None
        );
    }

    /// A stand-in for autark-stats that counts its watchers.
    struct Fake(Arc<AtomicUsize>);

    #[zbus::interface(name = "org.autark.Stats1")]
    impl Fake {
        fn watch(&self, _interval_ms: u32) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn unwatch(&self) {}
    }

    /// Runs the main loop until `done`, or fails after five seconds.
    fn until(context: &glib::MainContext, what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(5), "never: {what}");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_service_that_stops_is_said_to_be_gone_and_one_that_starts_is_watched() {
        let Some(bus) = Bus::start() else {
            eprintln!("skipped: no dbus-daemon to run a private bus with");
            return;
        };
        let serve = |watches: &Arc<AtomicUsize>| {
            zbus::block_on(async {
                bus.builder()
                    .name("org.autark.Stats1")
                    .serve_at("/org/autark/Stats1", Fake(watches.clone()))
                    .build()
                    .await
            })
            .expect("a private bus")
        };
        let update = |service: &zbus::Connection| {
            let json = serde_json::to_string(&Snapshot::default()).expect("json");
            zbus::block_on(service.emit_signal(
                None::<()>,
                "/org/autark/Stats1",
                "org.autark.Stats1",
                "Updated",
                &json,
            ))
            .expect("a signal");
        };
        let watches = Arc::new(AtomicUsize::new(0));
        let service = serve(&watches);
        let client = zbus::block_on(bus.builder().build()).expect("a private bus");
        let feed = Shared::new(Feed::Waiting);
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let watching = glib::spawn_future_local({
                    let feed = feed.clone();
                    async move {
                        let _ = watch(&client, &feed, 2000).await;
                    }
                });
                let reading = || feed.with(|feed| matches!(feed, Feed::Reading(_)));
                let asked = |watches: &AtomicUsize| watches.load(Ordering::SeqCst) == 1;
                until(&context, "watched", || asked(&watches));
                update(&service);
                until(&context, "read", reading);

                drop(service);
                until(&context, "said to be gone", || {
                    feed.with(|feed| matches!(feed, Feed::Unavailable))
                });
                let watches = Arc::new(AtomicUsize::new(0));
                let service = serve(&watches);
                until(&context, "the new one is watched", || asked(&watches));
                update(&service);
                until(&context, "read again", reading);
                watching.abort();
            })
            .expect("a main context of the test's own");
    }
}
