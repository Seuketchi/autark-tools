//! The sheet's head: the line on top and the figures under it, the keys, and the page's graph of the last ten minutes,
//! the whole laptop as a grey line and the picked app as the green part of it.

use std::cell::RefCell;
use std::rc::Rc;

use autark_common::stats::Snapshot;
use autark_common::theme;
use gtk::pango;
use gtk::prelude::*;

use crate::sidebar::{Sign, sign};
use crate::stats::model::{self, Page, Pick, Tone, memory, rate, watts};
use crate::stats::{AppSample, History, Sample};
use crate::window::{View, lists_apps, picked_app};

/// Its height, with the rule under it.
const HEIGHT: i32 = 186;
const GRAPH: i32 = 88;
/// The scale's width, right of the graph.
const SCALE: i32 = 64;
/// Readings in ten minutes, one a second.
const FULL: usize = 600;
/// The fact that reads amber: swap from 85% of its room.
const NEARLY_FULL: &str = "Nearly full";

/// The words over the graph.
#[derive(Debug, Default, PartialEq)]
struct Head {
    title: String,
    /// Beside the title: a note on it, or Network's second figure.
    beside: Option<String>,
    /// Whether `beside` reads as loud as the title.
    strong: bool,
    /// Amber, with the warning sign: memory is short, or the figures are old.
    warn: bool,
    /// The app the title names, which a click on it picks.
    app: Option<Pick>,
    facts: Vec<String>,
}

/// What the graph draws, oldest first.
#[derive(Default)]
struct Graph {
    /// What the grey line is called.
    key: &'static str,
    /// The whole laptop.
    whole: Vec<f64>,
    /// The picked app's name and its part; it may have started later, so it ends where `whole` ends.
    app: Option<(String, Vec<f64>)>,
    /// Network's second line, drawn broken.
    sent: Option<Vec<f64>>,
    /// The value at the graph's top.
    top: f64,
    /// What the top and the half of it are labelled.
    marks: [String; 2],
}

/// A key at the head's right: its mark and its name.
struct Key {
    root: gtk::Box,
    label: gtk::Label,
}

#[derive(Clone, Copy)]
enum Mark {
    /// The whole laptop's grey line.
    Line,
    /// The picked app's green part.
    Part,
    /// The broken line.
    Broken,
}

pub struct Chart {
    root: gtk::Box,
    warning: gtk::DrawingArea,
    line: gtk::Button,
    title: gtk::Label,
    beside: gtk::Label,
    facts: gtk::Box,
    whole: Key,
    app: Key,
    sent: Key,
    area: gtk::DrawingArea,
    graph: Rc<RefCell<Graph>>,
    marks: [gtk::Label; 2],
    from: gtk::Label,
    to: gtk::Label,
    /// The app the title names now.
    named: Rc<RefCell<Option<Pick>>>,
}

impl Key {
    fn new(mark: Mark) -> Self {
        let drawn = gtk::DrawingArea::builder()
            .content_width(12)
            .content_height(if matches!(mark, Mark::Part) { 10 } else { 2 })
            .valign(gtk::Align::Center)
            .build();
        theme::redraw_on_change(&drawn);
        drawn.set_draw_func(move |_, cr, width, height| {
            draw_mark(mark, cr, f64::from(width), f64::from(height));
        });
        let label = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(24)
            .build();
        label.add_css_class("chart-key");
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        root.append(&drawn);
        root.append(&label);
        Self { root, label }
    }
}

/// A label of the scale or of the time axis.
fn mark_label() -> gtk::Label {
    // Its words at the top: the scale's upper label is as tall as half the graph.
    let label = gtk::Label::builder().xalign(0.0).yalign(0.0).build();
    label.add_css_class("chart-mark");
    label
}

impl Chart {
    pub fn new(on_pick: impl Fn(Pick) + 'static) -> Self {
        let warning = sign(Sign::Warning);
        warning.add_css_class("warn");
        warning.set_margin_end(4);
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        title.add_css_class("chart-title");
        let line = gtk::Button::builder().child(&title).build();
        line.add_css_class("chart-line");
        let named = Rc::new(RefCell::new(None::<Pick>));
        let clicked = named.clone();
        line.connect_clicked(move |_| {
            // Out of the cell first: picking shows the window again, which writes to it.
            let pick = clicked.borrow().clone();
            if let Some(pick) = pick {
                on_pick(pick);
            }
        });
        let beside = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        beside.add_css_class("chart-note");
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        top.append(&warning);
        top.append(&line);
        top.append(&beside);
        let facts = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
        words.set_hexpand(true);
        words.append(&top);
        words.append(&facts);

        let whole = Key::new(Mark::Line);
        let app = Key::new(Mark::Part);
        let sent = Key::new(Mark::Broken);
        sent.label.set_label("Sent");
        let keys = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        keys.set_valign(gtk::Align::Start);
        keys.append(&whole.root);
        keys.append(&app.root);
        keys.append(&sent.root);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        head.append(&words);
        head.append(&keys);

        let area = gtk::DrawingArea::builder()
            .content_height(GRAPH)
            .hexpand(true)
            .build();
        theme::redraw_on_change(&area);
        let graph = Rc::new(RefCell::new(Graph::default()));
        let drawn = graph.clone();
        area.set_draw_func(move |_, cr, width, height| {
            draw(&drawn.borrow(), cr, f64::from(width), f64::from(height));
        });
        let from = mark_label();
        from.set_hexpand(true);
        let to = mark_label();
        let time = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        // Kept when the figures are old and it says nothing: nothing moves when a state changes.
        time.set_size_request(-1, 16);
        time.append(&from);
        time.append(&to);
        let plot = gtk::Box::new(gtk::Orientation::Vertical, 4);
        plot.append(&area);
        plot.append(&time);
        let marks = [mark_label(), mark_label()];
        let scale = gtk::Box::new(gtk::Orientation::Vertical, 0);
        scale.set_size_request(SCALE, -1);
        marks[0].set_size_request(-1, GRAPH / 2);
        scale.append(&marks[0]);
        scale.append(&marks[1]);
        let drawing = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        drawing.append(&plot);
        drawing.append(&scale);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.add_css_class("chart");
        root.set_size_request(-1, HEIGHT);
        root.set_vexpand(false);
        root.append(&head);
        root.append(&drawing);
        Self {
            root,
            warning,
            line,
            title,
            beside,
            facts,
            whole,
            app,
            sent,
            area,
            graph,
            marks,
            from,
            to,
            named,
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn update(&self, view: &View) {
        let head = head(view);
        self.warning.set_visible(head.warn);
        for widget in [
            self.title.upcast_ref::<gtk::Widget>(),
            self.warning.upcast_ref(),
        ] {
            set_class(widget, "warn", head.warn);
        }
        self.title.set_label(&head.title);
        // A line that names no app is words, not a button.
        self.line.set_can_target(head.app.is_some());
        self.line.set_focusable(head.app.is_some());
        self.named.replace(head.app);
        self.beside.set_visible(head.beside.is_some());
        self.beside
            .set_label(head.beside.as_deref().unwrap_or_default());
        self.beside
            .set_margin_start(if head.strong { 16 } else { 10 });
        set_class(self.beside.upcast_ref(), "strong", head.strong);

        let mut child = self.facts.first_child();
        for fact in &head.facts {
            let label = child.and_downcast::<gtk::Label>().unwrap_or_else(|| {
                let label = gtk::Label::new(None);
                label.add_css_class("chart-caption");
                self.facts.append(&label);
                label
            });
            label.set_label(fact);
            set_class(label.upcast_ref(), "warn", fact == NEARLY_FULL);
            label.set_visible(true);
            child = label.next_sibling();
        }
        while let Some(spare) = child {
            spare.set_visible(false);
            child = spare.next_sibling();
        }

        let graph = graph(view);
        self.whole.label.set_label(graph.key);
        self.app.root.set_visible(graph.app.is_some());
        if let Some((name, _)) = &graph.app {
            self.app.label.set_label(name);
        }
        self.sent.root.set_visible(graph.sent.is_some());
        for (label, mark) in self.marks.iter().zip(&graph.marks) {
            label.set_label(mark);
        }
        // "Now" would be untrue of old figures.
        let from = since(view.history.samples.len());
        self.from.set_label(if view.stale { "" } else { &from });
        self.to.set_label(if view.stale { "" } else { "Now" });
        self.graph.replace(graph);
        self.area.queue_draw();
    }
}

fn set_class(widget: &gtk::Widget, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

/// A rate in a fact's words, where nothing moving is still a figure.
fn moving(bytes_per_second: u64) -> String {
    Some(rate(bytes_per_second as f64))
        .filter(|rate| !rate.is_empty())
        .unwrap_or_else(|| "0 KB/s".to_owned())
}

/// The line on top and the figures under it. Old figures are said to be so in the line's place.
fn head(view: &View) -> Head {
    let Some(snapshot) = view.snapshot else {
        return Head::default();
    };
    let mut head = match view.page {
        // Network has no line on top: its two rates stand there.
        Page::Network | Page::Ports => Head {
            title: format!("Received {}", moving(snapshot.network.read)),
            beside: Some(format!("Sent {}", moving(snapshot.network.write))),
            strong: true,
            ..Head::default()
        },
        // The card's note stands under its line, with the figures.
        Page::Card => model::first_line(view.page, snapshot, view.pick)
            .map(|line| Head {
                title: line.text,
                app: line.app,
                ..Head::default()
            })
            .unwrap_or_default(),
        page => model::first_line(page, snapshot, view.pick)
            .map(|line| Head {
                title: line.text,
                // The model words Energy's saving as a note; the memory page's is one too.
                beside: line.note,
                warn: line.tone != Tone::Plain,
                app: line.app,
                ..Head::default()
            })
            .unwrap_or_default(),
    };
    if view.stale {
        head = Head {
            title: "These figures are old. Waiting for new ones…".to_owned(),
            warn: true,
            ..Head::default()
        };
    }
    head.facts = facts(view.page, snapshot, view.history);
    head
}

fn facts(page: Page, snapshot: &Snapshot, history: &History) -> Vec<String> {
    match page {
        Page::Processor => {
            let cores = &snapshot.cpu.cores;
            let mut facts = Vec::new();
            if !cores.is_empty() {
                facts.push(format!("{} cores", cores.len()));
                let busiest = cores.iter().copied().fold(0.0, f64::max);
                facts.push(format!("Busiest core {busiest:.0}%"));
            }
            if let Some(temperature) = snapshot.cpu.temperature {
                facts.push(format!("Temperature {temperature:.0} °C"));
            }
            facts
        }
        Page::Memory => {
            let used = &snapshot.memory;
            let mut facts = vec![
                format!("{} of {} used", memory(used.used), memory(used.total)),
                format!("{} available", memory(used.available)),
            ];
            if used.swap_total > 0 {
                facts.push(format!(
                    "Swap used {} of {}",
                    memory(used.swap_used),
                    memory(used.swap_total)
                ));
                if used.swap_used * 100 >= used.swap_total * 85 {
                    facts.push(NEARLY_FULL.to_owned());
                }
            }
            facts
        }
        Page::Energy => energy_facts(snapshot, history),
        Page::Disk => vec![
            format!("Read {}", moving(snapshot.disk.read)),
            format!("Written {}", moving(snapshot.disk.write)),
        ],
        Page::Network | Page::Ports => vec![span(history.samples.len())],
        // Its memory while it is awake, and when it wakes while it sleeps.
        Page::Card => model::first_line(page, snapshot, None)
            .and_then(|line| line.note)
            .into_iter()
            .collect(),
    }
}

fn energy_facts(snapshot: &Snapshot, history: &History) -> Vec<String> {
    let mut facts = Vec::new();
    match &snapshot.power {
        Some(power) => {
            let measured: Vec<f64> = history.samples.iter().filter_map(|s| s.watts).collect();
            let average = measured.iter().sum::<f64>() / measured.len().max(1) as f64;
            facts.push(format!(
                "{} now · {} average",
                watts(Some(power.watts)),
                watts(Some(average))
            ));
        }
        // On battery the charger is not why nothing is measured.
        None if (snapshot.battery.as_ref())
            .is_some_and(|battery| battery.status == "Discharging") => {}
        None => facts.push("No power figures while plugged in".to_owned()),
    }
    let Some(battery) = &snapshot.battery else {
        facts.push("No battery".to_owned());
        return facts;
    };
    facts.push(format!("Battery {:.0}%", battery.percent));
    let status = match battery.status.as_str() {
        "Discharging" => Some("On battery"),
        "Charging" => Some("Charging"),
        "Full" => Some("Full"),
        "Not charging" => Some("Not charging"),
        _ => None,
    };
    facts.extend(status.map(str::to_owned));
    if let Some(seconds) = battery.seconds_left {
        let (hours, minutes) = (seconds / 3600, seconds % 3600 / 60);
        facts.push(if hours == 0 {
            format!("{minutes} min left")
        } else {
            format!("{hours} h {minutes} min left")
        });
    }
    facts
}

/// The minutes the graph covers, for as many readings as it has.
fn minutes(samples: usize) -> usize {
    samples.min(FULL).div_ceil(60).max(1)
}

fn span(samples: usize) -> String {
    match minutes(samples) {
        1 => "Last minute".to_owned(),
        10 => "Last 10 minutes".to_owned(),
        minutes => format!("Last {minutes} min"),
    }
}

fn since(samples: usize) -> String {
    format!("{} min ago", minutes(samples))
}

/// The next of 1, 2, 5 and 10 times a power of ten that holds `peak`, and no less than `least`.
pub fn ceiling(peak: f64, least: f64) -> f64 {
    let peak = peak.max(least);
    let power = 10f64.powf(peak.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|step| step * power)
        .find(|&top| top >= peak)
        .unwrap_or(peak)
}

/// What the page's graph draws of the laptop and of the picked app.
fn graph(view: &View) -> Graph {
    let samples = &view.history.samples;
    let take = |figure: fn(&Sample) -> f64| samples.iter().map(figure).collect::<Vec<f64>>();
    // The picked app's series, when its figure can be read at all.
    let app = |figure: &dyn Fn(&AppSample) -> Option<f64>| {
        let id = view
            .pick
            .filter(|_| lists_apps(view.page))
            .and_then(picked_app)?;
        let series = view.history.app(id)?;
        series.iter().any(|s| figure(s).is_some()).then(|| {
            let name = view
                .snapshot
                .and_then(|snapshot| snapshot.apps.iter().find(|app| app.id == id))
                .map_or_else(String::new, |app| app.name.clone());
            let values = series.iter().map(|s| figure(s).unwrap_or(0.0)).collect();
            (name, values)
        })
    };
    let peak = |values: &[f64]| values.iter().copied().fold(0.0, f64::max);
    match view.page {
        Page::Processor => Graph {
            key: "Processor",
            whole: take(|s| s.cpu),
            app: app(&|s| Some(s.cpu)),
            top: 100.0,
            marks: ["100%".to_owned(), "50%".to_owned()],
            ..Graph::default()
        },
        Page::Memory => {
            let total = view.snapshot.map_or(0, |snapshot| snapshot.memory.total);
            Graph {
                key: "Memory used",
                whole: samples
                    .iter()
                    .map(|s| s.memory / 100.0 * total as f64)
                    .collect(),
                app: app(&|s| Some(s.memory as f64)),
                top: (total as f64).max(1.0),
                marks: [memory(total), memory(total / 2)],
                ..Graph::default()
            }
        }
        Page::Energy => {
            // Nothing measured is no line, not one at 0 W.
            let measured = samples.iter().any(|s| s.watts.is_some());
            let whole = if measured {
                take(|s| s.watts.unwrap_or(0.0))
            } else {
                Vec::new()
            };
            let top = ceiling(peak(&whole), 10.0);
            Graph {
                key: "Power",
                whole,
                app: app(&|s| s.watts),
                top,
                marks: [watts(Some(top)), watts(Some(top / 2.0))],
                ..Graph::default()
            }
        }
        Page::Disk => {
            let whole = take(Sample::disk);
            let top = ceiling(peak(&whole), 1e6);
            Graph {
                key: "Disk",
                whole,
                app: app(&|s| s.disk),
                top,
                marks: [rate(top), rate(top / 2.0)],
                ..Graph::default()
            }
        }
        Page::Network | Page::Ports => {
            let (received, sent) = (take(|s| s.received), take(|s| s.sent));
            let top = ceiling(peak(&received).max(peak(&sent)), 1e6);
            Graph {
                key: "Received",
                whole: received,
                sent: Some(sent),
                top,
                marks: [rate(top), rate(top / 2.0)],
                ..Graph::default()
            }
        }
        Page::Card => {
            // A card that never said how busy it is has no line, not one at 0%.
            let measured = samples.iter().any(|s| s.card.is_some());
            let whole = if measured {
                take(|s| s.card.unwrap_or(0.0))
            } else {
                Vec::new()
            };
            Graph {
                key: "Graphics card",
                whole,
                app: app(&|s| s.card),
                top: 100.0,
                marks: ["100%".to_owned(), "50%".to_owned()],
                ..Graph::default()
            }
        }
    }
}

fn draw_mark(mark: Mark, cr: &gtk::cairo::Context, width: f64, height: f64) {
    let palette = &theme::look().palette;
    match mark {
        Mark::Line => {
            theme::set_source(cr, &palette.text2, 1.0);
            cr.rectangle(0.0, 0.0, width, height);
            let _ = cr.fill();
        }
        Mark::Part => {
            theme::set_source(cr, &palette.accent_soft, 1.0);
            cr.rectangle(0.0, 0.0, width, height);
            let _ = cr.fill();
            theme::set_source(cr, &palette.accent, 1.0);
            cr.set_line_width(1.0);
            cr.rectangle(0.5, 0.5, width - 1.0, height - 1.0);
            let _ = cr.stroke();
        }
        Mark::Broken => {
            theme::set_source(cr, &palette.text2, 1.0);
            for x in [0.0, 8.0] {
                cr.rectangle(x, 0.0, 4.0, height);
            }
            let _ = cr.fill();
        }
    }
}

/// The scale lines, the app's part, the laptop's line over it and the app's edge on top.
fn draw(graph: &Graph, cr: &gtk::cairo::Context, width: f64, height: f64) {
    let palette = &theme::look().palette;
    let stroke = |colour: &str, alpha: f64, line: f64| {
        theme::set_source(cr, colour, alpha);
        cr.set_line_width(line);
        let _ = cr.stroke();
    };
    let level = |y: f64| {
        cr.move_to(0.0, y);
        cr.line_to(width, y);
    };
    level(0.5);
    level((height / 2.0).floor() + 0.5);
    stroke(&palette.border, 1.0, 1.0);

    let count = graph.whole.len();
    // A series that began later ends where the laptop's does.
    let trace = |values: &[f64]| {
        let first = count.saturating_sub(values.len());
        for (i, &value) in values.iter().enumerate() {
            let x = (first + i) as f64 / (count - 1) as f64 * width;
            // Inset by half the line, so that a full reading is not cut in two.
            let y = height - 1.0 - (value / graph.top).clamp(0.0, 1.0) * (height - 2.0);
            if i == 0 {
                cr.move_to(x, y);
            } else {
                cr.line_to(x, y);
            }
        }
    };
    if count >= 2 {
        let app = graph
            .app
            .as_ref()
            .map(|(_, values)| values.as_slice())
            .filter(|values| values.len() >= 2);
        if let Some(values) = app {
            trace(values);
            let first = count.saturating_sub(values.len()) as f64 / (count - 1) as f64 * width;
            cr.line_to(width, height);
            cr.line_to(first, height);
            cr.close_path();
            theme::set_source(cr, &palette.accent_soft, 1.0);
            let _ = cr.fill();
        }
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        trace(&graph.whole);
        stroke(&palette.text2, 1.0, 1.5);
        if let Some(sent) = &graph.sent {
            trace(sent);
            cr.set_dash(&[4.0, 4.0], 0.0);
            stroke(&palette.text2, 1.0, 1.5);
            cr.set_dash(&[], 0.0);
        }
        if let Some(values) = app {
            trace(values);
            stroke(&palette.accent, 1.0, 1.5);
        }
    }
    level(height - 0.5);
    stroke(&palette.text2, 0.6, 1.0);
}

#[cfg(test)]
mod tests {
    use autark_common::stats::{
        App, Battery, Card, CardUse, Cpu, Memory, Power, Pressure, Rate, Snapshot,
    };

    use super::*;
    use crate::stats::Event;
    use crate::window::State;

    const GB: u64 = 1_000_000_000;
    const MB: u64 = 1_000_000;

    fn scope(name: &str) -> String {
        format!(
            "user.slice/user-1000.slice/user@1000.service/app.slice/app-autark-{name}-0a1b2c3d.scope"
        )
    }

    fn app(name: &str, share: f64, memory: u64, watts: f64, disk: u64) -> App {
        let id = scope(&name.to_lowercase());
        App {
            cgroups: vec![id.clone()],
            id,
            name: name.into(),
            cpu: share * 12.0,
            memory,
            watts: Some(watts),
            disk: Rate {
                read: disk,
                write: 0,
            },
            ..App::default()
        }
    }

    /// The design's sample laptop, in short.
    fn laptop() -> Snapshot {
        let mut cores = vec![91.0; 12];
        cores[0] = 100.0;
        Snapshot {
            cpu: Cpu {
                total: 92.0,
                cores,
                temperature: Some(88.0),
            },
            memory: Memory {
                total: 25 * GB,
                used: 21_400 * MB,
                available: 3_600 * MB,
                swap_total: 12_400 * MB,
                swap_used: 9_800 * MB,
                pressure: Pressure::Tight,
            },
            disk: Rate {
                read: 44 * MB,
                write: 9 * MB,
            },
            network: Rate {
                read: 1_200_000,
                write: 80_000,
            },
            power: Some(Power {
                watts: 36.0,
                source: "battery".into(),
            }),
            battery: Some(Battery {
                percent: 58.0,
                status: "Discharging".into(),
                seconds_left: Some(48 * 60),
                ..Battery::default()
            }),
            apps: vec![
                app("Kiln", 71.0, 9_600 * MB, 24.0, 50 * MB),
                app("Lantern", 8.0, 5_400 * MB, 3.1, 0),
            ],
            ..Snapshot::default()
        }
    }

    fn heard(state: &mut State, snapshot: Snapshot) {
        state.receive(Event::Snapshot(Box::new(snapshot)));
    }

    fn on(page: Page, snapshot: Snapshot) -> State {
        let mut state = State::default();
        heard(&mut state, snapshot);
        state.show_page(page);
        state
    }

    fn said(page: Page, snapshot: Snapshot) -> Head {
        head(&View::of(&on(page, snapshot)))
    }

    #[test]
    fn processor_says_who_is_busy_and_the_cores() {
        let head = said(Page::Processor, laptop());
        assert_eq!(head.title, "Kiln is using most of the processor");
        assert_eq!(head.app, Some(Pick::App(scope("kiln"))));
        assert_eq!((head.beside, head.warn), (None, false));
        assert_eq!(
            head.facts,
            ["12 cores", "Busiest core 100%", "Temperature 88 °C"]
        );
    }

    #[test]
    fn memory_says_it_is_tight_in_amber_with_the_note_beside() {
        let head = said(Page::Memory, laptop());
        assert_eq!(head.title, "Memory is tight. Kiln is using the most.");
        assert_eq!(
            head.beside.as_deref(),
            Some("Apps are starting to wait for memory.")
        );
        assert!(head.warn);
        assert_eq!(
            head.facts,
            [
                "21.4 GB of 25.0 GB used",
                "3.6 GB available",
                "Swap used 9.8 GB of 12.4 GB"
            ]
        );
        let mut full = laptop();
        full.memory.swap_used = 11_000 * MB;
        assert_eq!(said(Page::Memory, full).facts[3], "Nearly full");
        // From 85% of the swap, and not a byte under it.
        let mut edge = laptop();
        edge.memory.swap_used = 10_540 * MB;
        assert_eq!(said(Page::Memory, edge.clone()).facts[3], "Nearly full");
        edge.memory.swap_used -= 1;
        assert_eq!(said(Page::Memory, edge).facts.len(), 3);
        let mut calm = laptop();
        calm.memory.pressure = Pressure::Normal;
        calm.memory.swap_total = 0;
        let head = said(Page::Memory, calm);
        assert_eq!((head.title.as_str(), head.warn), ("Memory: normal", false));
        assert_eq!(head.facts.len(), 2);
    }

    #[test]
    fn energy_says_the_share_the_saving_and_the_battery() {
        let head = said(Page::Energy, laptop());
        assert_eq!(head.title, "Kiln is using 67% of the power");
        assert_eq!(
            head.beside.as_deref(),
            Some("Quitting it saves about 24.0 W")
        );
        assert_eq!(
            head.facts,
            [
                "36.0 W now · 36.0 W average",
                "Battery 58%",
                "On battery",
                "48 min left"
            ]
        );
        let mut mains = laptop();
        mains.power = None;
        mains.battery = None;
        assert_eq!(
            said(Page::Energy, mains).facts,
            ["No power figures while plugged in", "No battery"]
        );
        // On battery with nothing measured, the charger is not why.
        let mut unread = laptop();
        unread.power = None;
        assert_eq!(
            said(Page::Energy, unread).facts,
            ["Battery 58%", "On battery", "48 min left"]
        );
        // The second figure is the average of what has been measured.
        let mut state = on(Page::Energy, laptop());
        let mut less = laptop();
        less.power.as_mut().expect("a figure").watts = 24.0;
        heard(&mut state, less);
        assert_eq!(
            super::head(&View::of(&state)).facts[0],
            "24.0 W now · 30.0 W average"
        );
        let mut long = laptop();
        long.battery.as_mut().expect("a battery").seconds_left = Some(2 * 3600 + 5 * 60);
        assert_eq!(said(Page::Energy, long).facts[3], "2 h 5 min left");
    }

    #[test]
    fn disk_says_who_and_both_ways() {
        let head = said(Page::Disk, laptop());
        assert_eq!(head.title, "Kiln is using most of the disk");
        assert_eq!(head.facts, ["Read 44 MB/s", "Written 9 MB/s"]);
        let mut idle = laptop();
        idle.disk = Rate::default();
        assert_eq!(
            said(Page::Disk, idle).facts,
            ["Read 0 KB/s", "Written 0 KB/s"]
        );
    }

    /// The laptop with the design's card: Kiln at work on it, Lantern a little.
    fn with_card() -> Snapshot {
        let mut laptop = laptop();
        laptop.card = Some(Card {
            awake: true,
            busy: Some(72.0),
            memory_used: Some(2_600 * MB),
            memory_total: Some(4_000 * MB),
            watts: Some(14.0),
        });
        for (app, busy) in laptop.apps.iter_mut().zip([64.0, 6.0]) {
            app.card = Some(CardUse {
                busy: Some(busy),
                memory: Some(300 * MB),
            });
        }
        laptop
    }

    /// The same asleep: who has it open is known, and nothing else.
    fn asleep() -> Snapshot {
        let mut laptop = with_card();
        laptop.card = Some(Card::default());
        for app in &mut laptop.apps {
            app.card = Some(CardUse {
                busy: Some(0.0),
                memory: None,
            });
        }
        laptop
    }

    #[test]
    fn the_card_says_who_is_on_it_with_its_memory_under() {
        let head = said(Page::Card, with_card());
        assert_eq!(head.title, "Kiln is using most of the graphics card");
        assert_eq!(head.app, Some(Pick::App(scope("kiln"))));
        assert_eq!((head.beside, head.warn), (None, false));
        assert_eq!(head.facts, ["2.6 GB of 4.0 GB card memory used"]);
        let mut calm = with_card();
        calm.apps[0].card = calm.apps[1].card;
        let head = said(Page::Card, calm);
        assert_eq!(head.title, "Nothing stands out on the graphics card");
        assert_eq!(head.app, None);
    }

    #[test]
    fn a_sleeping_card_says_so_and_when_it_wakes() {
        let head = said(Page::Card, asleep());
        assert_eq!(head.title, "The graphics card is asleep");
        assert_eq!((head.beside, head.app), (None, None));
        assert_eq!(head.facts, ["It wakes when an app needs it."]);
    }

    #[test]
    fn the_cards_graph_keeps_what_was_before_it_slept() {
        let mut state = on(Page::Card, with_card());
        heard(&mut state, asleep());
        let drawn = graph(&View::of(&state));
        assert_eq!(drawn.key, "Graphics card");
        assert_eq!((drawn.whole, drawn.top), (vec![72.0, 0.0], 100.0));
        assert_eq!(drawn.marks, ["100%", "50%"]);
        assert_eq!(drawn.app, None, "nothing is picked");
        state.picked = Some(Pick::App(scope("kiln")));
        let drawn = graph(&View::of(&state));
        assert_eq!(drawn.app, Some(("Kiln".into(), vec![64.0, 0.0])));
        // A card that never said how busy it is has no line, not one at 0%.
        let mut mute = with_card();
        mute.card = Some(Card {
            awake: true,
            ..Card::default()
        });
        for app in &mut mute.apps {
            app.card = Some(CardUse::default());
        }
        let mut state = on(Page::Card, mute);
        state.picked = Some(Pick::App(scope("kiln")));
        let drawn = graph(&View::of(&state));
        assert_eq!((drawn.whole, drawn.app), (Vec::new(), None));
    }

    #[test]
    fn network_gives_both_rates_and_how_long() {
        let head = said(Page::Network, laptop());
        assert_eq!(head.title, "Received 1.2 MB/s");
        assert_eq!(head.beside.as_deref(), Some("Sent 80 KB/s"));
        assert!(head.strong);
        assert_eq!(head.app, None);
        assert_eq!(head.facts, ["Last minute"]);
        assert_eq!([61, 600].map(span), ["Last 2 min", "Last 10 minutes"]);
        assert_eq!(
            [1, 240, 600].map(since),
            ["1 min ago", "4 min ago", "10 min ago"]
        );
    }

    #[test]
    fn old_figures_are_said_to_be_old_in_the_lines_place() {
        let mut state = on(Page::Memory, laptop());
        state.receive(Event::Unavailable("it stopped".into()));
        let old = head(&View::of(&state));
        assert_eq!(old.title, "These figures are old. Waiting for new ones…");
        assert_eq!((old.beside, old.app, old.warn), (None, None, true));
        assert_eq!(old.facts[0], "21.4 GB of 25.0 GB used");
    }

    #[test]
    fn a_search_never_changes_the_first_line() {
        let mut state = on(Page::Processor, laptop());
        let before = head(&View::of(&state));
        state.picked = Some(Pick::App(scope("kiln")));
        state.search("lantern");
        assert_eq!(before.title, "Kiln is using most of the processor");
        assert_eq!(head(&View::of(&state)), before);
    }

    #[test]
    fn the_graph_draws_the_laptop_and_the_picked_apps_part() {
        let mut state = State::default();
        // Lantern started a reading after the laptop's history did.
        let mut without = laptop();
        without.apps.truncate(1);
        heard(&mut state, without);
        heard(&mut state, laptop());
        let drawn = graph(&View::of(&state));
        assert_eq!((drawn.whole.clone(), drawn.top), (vec![92.0, 92.0], 100.0));
        assert_eq!(drawn.key, "Processor");
        assert_eq!(drawn.app, None, "nothing is picked");
        assert_eq!(drawn.marks, ["100%", "50%"]);
        state.picked = Some(Pick::App(scope("lantern")));
        let drawn = graph(&View::of(&state));
        assert_eq!(drawn.app, Some(("Lantern".into(), vec![8.0])));
        assert_eq!(drawn.sent, None);

        state.show_page(Page::Memory);
        let drawn = graph(&View::of(&state));
        assert_eq!(drawn.key, "Memory used");
        assert_eq!(drawn.whole[0], 21.4e9);
        assert_eq!(drawn.marks, ["25.0 GB", "12.5 GB"]);
        assert_eq!(drawn.app, Some(("Lantern".into(), vec![5.4e9])));

        state.picked = Some(Pick::App(scope("kiln")));
        state.show_page(Page::Energy);
        let drawn = graph(&View::of(&state));
        assert_eq!((drawn.key, drawn.top), ("Power", 50.0));
        assert_eq!(drawn.marks, ["50.0 W", "25.0 W"]);
        assert_eq!(drawn.app, Some(("Kiln".into(), vec![24.0, 24.0])));

        state.show_page(Page::Disk);
        let drawn = graph(&View::of(&state));
        assert_eq!((drawn.key, drawn.top), ("Disk", 100e6));
        assert_eq!(drawn.marks, ["100 MB/s", "50 MB/s"]);
        assert_eq!(drawn.app, Some(("Kiln".into(), vec![50e6, 50e6])));

        // Network lists no apps: received, and sent as a broken line.
        state.show_page(Page::Network);
        let drawn = graph(&View::of(&state));
        assert_eq!((drawn.key, drawn.app), ("Received", None));
        assert_eq!(drawn.sent, Some(vec![80_000.0, 80_000.0]));
        assert_eq!(drawn.marks, ["2 MB/s", "1 MB/s"]);
    }

    #[test]
    fn energy_with_no_watts_measured_draws_no_line() {
        let mut unread = laptop();
        unread.power = None;
        unread.apps.iter_mut().for_each(|app| app.watts = None);
        let drawn = graph(&View::of(&on(Page::Energy, unread)));
        assert_eq!((drawn.whole, drawn.app), (Vec::new(), None));
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn nearly_full_swap_is_amber_and_its_label_drops_it_when_it_says_something_else() {
        gtk::init().expect("a display");
        let chart = Chart::new(|_| {});
        let mut full = laptop();
        full.memory.swap_used = 10_540 * MB;
        let mut state = on(Page::Memory, full);
        chart.update(&View::of(&state));
        let facts = || {
            let mut out = Vec::new();
            let mut child = chart.facts.first_child().and_downcast::<gtk::Label>();
            while let Some(label) = child {
                out.push((label.label().to_string(), label.has_css_class("warn")));
                child = label.next_sibling().and_downcast::<gtk::Label>();
            }
            out
        };
        assert_eq!(facts()[3], ("Nearly full".to_owned(), true));
        assert!(!facts()[2].1);
        state.show_page(Page::Energy);
        chart.update(&View::of(&state));
        assert!(facts().iter().all(|(_, warn)| !warn), "{:?}", facts());
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_click_on_the_line_picks_its_app_and_old_figures_have_no_times() {
        gtk::init().expect("a display");
        let picked = Rc::new(RefCell::new(Vec::new()));
        let heard_picks = picked.clone();
        let chart = Chart::new(move |pick| heard_picks.borrow_mut().push(pick));
        let mut state = on(Page::Processor, laptop());
        chart.update(&View::of(&state));
        chart.line.emit_clicked();
        assert_eq!(*picked.borrow(), [Pick::App(scope("kiln"))]);
        assert_eq!(
            (chart.from.label().as_str(), chart.to.label().as_str()),
            ("1 min ago", "Now")
        );
        state.receive(Event::Unavailable("it stopped".into()));
        chart.update(&View::of(&state));
        // The line names no app now.
        chart.line.emit_clicked();
        assert_eq!(picked.borrow().len(), 1);
        assert_eq!(
            (chart.from.label().as_str(), chart.to.label().as_str()),
            ("", "")
        );
    }

    #[test]
    fn a_scale_is_the_next_round_figure() {
        assert_eq!(
            [36.0, 53e6, 3.1e6, 100.0].map(|peak| ceiling(peak, 1.0)),
            [50.0, 100e6, 5e6, 100.0]
        );
        assert_eq!(ceiling(0.0, 1e6), 1e6);
    }
}
