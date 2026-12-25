//! The System page: cards for the CPU, memory, free disk space, network, battery and power, and a detail for each with a
//! graph of the readings since the page opened, some rows and the busiest processes.
//!
//! The readings come from `autark-stats`, `org.autark.Stats1`. `set_active(true)` reads once (`Snapshot`) and then
//! calls `Watch(2000)`, which makes the service read `/proc` every two seconds and send `Updated`; `set_active(false)`
//! calls `Unwatch()`, drops the proxy and forgets the history. With nobody watching, the service reads nothing, so the
//! page costs nothing while it is closed, and it has no timer of its own: the free space of the disk is read when an
//! update arrives. The cards show only what the snapshot carries (a machine with no battery has no battery card); the
//! service does not read temperatures, fans or a GPU, so there are no cards for them.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use autark_common::stats::Snapshot;
use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;
use gtk::{gdk, gio};

use super::{ModulePage, PageEvent};

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    Some(Page::new())
}

// ---------------------------------------------------------------------------------------------------------------------
// The model: a snapshot, and what the cards and details say of it. No widgets.

/// The cards, in the order they are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Cpu,
    Memory,
    Disk,
    Network,
    Battery,
    Power,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::Cpu,
        Kind::Memory,
        Kind::Disk,
        Kind::Network,
        Kind::Battery,
        Kind::Power,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Kind::Cpu => "CPU",
            Kind::Memory => "Memory",
            Kind::Disk => "Disk",
            Kind::Network => "Network",
            Kind::Battery => "Battery",
            Kind::Power => "Power",
        }
    }
}

/// A meter turns warm at this share used.
pub const WARM_PERCENT: f64 = 85.0;
/// And the battery below this share (when it is not charging), and the disk with this share of it free or less.
pub const LOW_BATTERY: f64 = 20.0;
pub const LOW_DISK: f64 = 10.0;

/// The free space of the disk the home folder is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Space {
    pub free: u64,
    pub total: u64,
}

impl Space {
    /// The share of the disk that is free, 0 to 100.
    pub fn free_percent(self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.free as f64 * 100.0 / self.total as f64
        }
    }
}

/// What a card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub kind: Kind,
    /// The big figure.
    pub figure: String,
    /// The small line under it.
    pub detail: String,
    /// How full the meter is, 0 to 1; nothing for a card with no meter.
    pub fraction: Option<f64>,
    /// The meter is warm: the load is high, or the battery or the disk is low.
    pub warm: bool,
}

/// `1.2 GB`, `640 KB`, `12 B`: sizes in powers of 1000, as the disk makers say them.
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    for (limit, unit) in [(1e12, "TB"), (1e9, "GB"), (1e6, "MB"), (1e3, "KB")] {
        if n >= limit {
            let value = n / limit;
            return if value >= 100.0 {
                format!("{value:.0} {unit}")
            } else {
                format!("{value:.1} {unit}")
            };
        }
    }
    format!("{n:.0} B")
}

/// A rate in `bytes` a second.
pub fn rate(n: u64) -> String {
    format!("{}/s", bytes(n))
}

fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

/// The cards for `snapshot`, in order: only those it has the readings for.
pub fn readings(snapshot: &Snapshot, space: Option<Space>) -> Vec<Reading> {
    let mut out = Vec::new();
    out.push(Reading {
        kind: Kind::Cpu,
        figure: format!("{:.0}%", snapshot.cpu.total),
        detail: match snapshot.cpu.cores.len() {
            0 => String::new(),
            1 => "1 core".to_owned(),
            n => format!("{n} cores"),
        },
        fraction: Some((snapshot.cpu.total / 100.0).clamp(0.0, 1.0)),
        warm: snapshot.cpu.total >= WARM_PERCENT,
    });
    let memory = &snapshot.memory;
    if memory.total > 0 {
        let used = percent(memory.used, memory.total);
        out.push(Reading {
            kind: Kind::Memory,
            figure: format!("{used:.0}%"),
            detail: format!("{} of {}", bytes(memory.used), bytes(memory.total)),
            fraction: Some((used / 100.0).clamp(0.0, 1.0)),
            warm: used >= WARM_PERCENT,
        });
    }
    if let Some(space) = space.filter(|space| space.total > 0) {
        let free = space.free_percent();
        out.push(Reading {
            kind: Kind::Disk,
            figure: format!("{} free", bytes(space.free)),
            detail: format!("of {}", bytes(space.total)),
            fraction: Some(((100.0 - free) / 100.0).clamp(0.0, 1.0)),
            warm: free <= LOW_DISK,
        });
    }
    out.push(Reading {
        kind: Kind::Network,
        figure: format!("↓ {}", rate(snapshot.network.read)),
        detail: format!("↑ {}", rate(snapshot.network.write)),
        fraction: None,
        warm: false,
    });
    if let Some(battery) = &snapshot.battery {
        let charging = matches!(
            battery.status.as_str(),
            "Charging" | "Full" | "Not charging"
        );
        out.push(Reading {
            kind: Kind::Battery,
            figure: format!("{:.0}%", battery.percent),
            detail: battery.status.clone(),
            fraction: Some((battery.percent / 100.0).clamp(0.0, 1.0)),
            warm: !charging && battery.percent <= LOW_BATTERY,
        });
    }
    if let Some(power) = &snapshot.power {
        out.push(Reading {
            kind: Kind::Power,
            figure: format!("{:.1} W", power.watts),
            detail: match power.source.as_str() {
                "rapl" if card_is_counted(snapshot) => "CPU and graphics card".to_owned(),
                "rapl" => "CPU package".to_owned(),
                "battery" => "Whole machine".to_owned(),
                other => other.to_owned(),
            },
            fraction: None,
            warm: false,
        });
    }
    out
}

/// Whether the graphics card's draw is in the power figure: it is whenever the card says what it draws.
fn card_is_counted(snapshot: &Snapshot) -> bool {
    snapshot.card.as_ref().is_some_and(|card| card.watts.is_some())
}

/// The readings kept while the page is open, one list for each graph, oldest first.
#[derive(Default)]
pub struct History {
    cpu: VecDeque<f64>,
    memory: VecDeque<f64>,
    disk: VecDeque<f64>,
    network: VecDeque<f64>,
    battery: VecDeque<f64>,
    power: VecDeque<f64>,
}

/// How many readings a graph keeps: four minutes at one every two seconds.
pub const KEPT: usize = 120;

fn keep(list: &mut VecDeque<f64>, value: f64) {
    list.push_back(value);
    while list.len() > KEPT {
        list.pop_front();
    }
}

impl History {
    pub fn push(&mut self, snapshot: &Snapshot) {
        keep(&mut self.cpu, snapshot.cpu.total);
        keep(
            &mut self.memory,
            percent(snapshot.memory.used, snapshot.memory.total),
        );
        keep(
            &mut self.disk,
            (snapshot.disk.read + snapshot.disk.write) as f64,
        );
        keep(&mut self.network, snapshot.network.read as f64);
        if let Some(battery) = &snapshot.battery {
            keep(&mut self.battery, battery.percent);
        }
        if let Some(power) = &snapshot.power {
            keep(&mut self.power, power.watts);
        }
    }

    /// What the graph of `kind` draws: the disk's is the traffic of the disk, and the network's what came in.
    pub fn series(&self, kind: Kind) -> Vec<f64> {
        let list = match kind {
            Kind::Cpu => &self.cpu,
            Kind::Memory => &self.memory,
            Kind::Disk => &self.disk,
            Kind::Network => &self.network,
            Kind::Battery => &self.battery,
            Kind::Power => &self.power,
        };
        list.iter().copied().collect()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.cpu.len()
    }
}

/// The top of a graph: 100 for a share, else the biggest reading (at least 1, so that a flat zero is not a division).
pub fn graph_max(kind: Kind, series: &[f64]) -> f64 {
    match kind {
        Kind::Cpu | Kind::Memory | Kind::Battery => 100.0,
        _ => series.iter().copied().fold(1.0, f64::max),
    }
}

/// The rows under a detail's graph: a label and a value each.
pub fn rows(kind: Kind, snapshot: &Snapshot, space: Option<Space>) -> Vec<(String, String)> {
    let row = |label: &str, value: String| (label.to_owned(), value);
    match kind {
        Kind::Cpu => {
            let cores = &snapshot.cpu.cores;
            let busiest = cores.iter().copied().fold(0.0, f64::max);
            vec![
                row("Total", format!("{:.0}%", snapshot.cpu.total)),
                row("Cores", cores.len().to_string()),
                row("Busiest core", format!("{busiest:.0}%")),
            ]
        }
        Kind::Memory => {
            let memory = &snapshot.memory;
            let mut rows = vec![
                row("Used", bytes(memory.used)),
                row("Available", bytes(memory.available)),
                row("Total", bytes(memory.total)),
            ];
            if memory.swap_total > 0 {
                rows.push(row(
                    "Swap",
                    format!(
                        "{} of {}",
                        bytes(memory.swap_used),
                        bytes(memory.swap_total)
                    ),
                ));
            }
            rows
        }
        Kind::Disk => {
            let mut rows = Vec::new();
            if let Some(space) = space {
                rows.push(row("Free", bytes(space.free)));
                rows.push(row("Used", bytes(space.total.saturating_sub(space.free))));
                rows.push(row("Size", bytes(space.total)));
            }
            rows.push(row("Reading", rate(snapshot.disk.read)));
            rows.push(row("Writing", rate(snapshot.disk.write)));
            rows
        }
        Kind::Network => vec![
            row("Download", rate(snapshot.network.read)),
            row("Upload", rate(snapshot.network.write)),
        ],
        Kind::Battery => {
            let mut rows = Vec::new();
            if let Some(battery) = &snapshot.battery {
                rows.push(row("Charge", format!("{:.0}%", battery.percent)));
                rows.push(row("State", battery.status.clone()));
                if let Some(health) = battery.health {
                    rows.push(row("Health", format!("{health:.0}%")));
                }
                if let Some(cycles) = battery.cycles {
                    rows.push(row("Cycles", cycles.to_string()));
                }
                if let Some(watts) = battery.watts {
                    rows.push(row("Draw", format!("{watts:.1} W")));
                }
            }
            rows
        }
        Kind::Power => {
            let mut rows = Vec::new();
            if let Some(power) = &snapshot.power {
                rows.push(row("Draw", format!("{:.1} W", power.watts)));
                let source = match power.source.as_str() {
                    "rapl" if card_is_counted(snapshot) => "rapl and graphics card",
                    source => source,
                };
                rows.push(row("Measured at", source.to_owned()));
            }
            rows
        }
    }
}

/// Which processes a detail lists, and by what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busiest {
    Cpu,
    Memory,
    Power,
}

/// The kind of detail that lists processes, and by what; none for the others.
pub fn busiest_for(kind: Kind) -> Option<Busiest> {
    match kind {
        Kind::Cpu => Some(Busiest::Cpu),
        Kind::Memory => Some(Busiest::Memory),
        Kind::Power => Some(Busiest::Power),
        _ => None,
    }
}

/// How many are listed.
pub const TOP: usize = 5;

/// The top [`TOP`] of the processes (the apps, for power) by `by`: a name and the figure.
pub fn top(snapshot: &Snapshot, by: Busiest) -> Vec<(String, String)> {
    match by {
        Busiest::Power => {
            let mut apps: Vec<(&str, f64)> = snapshot
                .apps
                .iter()
                .filter_map(|app| Some((app.name.as_str(), app.watts?)))
                .collect();
            apps.sort_by(|a, b| b.1.total_cmp(&a.1));
            apps.into_iter()
                .take(TOP)
                .map(|(name, watts)| (name.to_owned(), format!("{watts:.1} W")))
                .collect()
        }
        by => {
            let mut processes: Vec<(&str, f64, u64)> = snapshot
                .apps
                .iter()
                .flat_map(|app| &app.processes)
                .map(|process| (process.name.as_str(), process.cpu, process.memory))
                .collect();
            if by == Busiest::Cpu {
                processes.sort_by(|a, b| b.1.total_cmp(&a.1));
            } else {
                processes.sort_by_key(|process| std::cmp::Reverse(process.2));
            }
            processes
                .into_iter()
                .take(TOP)
                .map(|(name, cpu, memory)| {
                    let figure = if by == Busiest::Cpu {
                        format!("{cpu:.0}%")
                    } else {
                        bytes(memory)
                    };
                    (name.to_owned(), figure)
                })
                .collect()
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The bus.

#[zbus::proxy(
    interface = "org.autark.Stats1",
    default_service = "org.autark.Stats1",
    default_path = "/org/autark/Stats1"
)]
trait Stats1 {
    fn watch(&self, interval_ms: u32) -> zbus::Result<()>;
    fn unwatch(&self) -> zbus::Result<()>;
    fn snapshot(&self) -> zbus::Result<String>;
    #[zbus(signal)]
    fn updated(&self, snapshot: &str) -> zbus::Result<()>;
}

/// How often the service reads while the page is open, in milliseconds.
const INTERVAL_MS: u32 = 2000;

/// What the page hears from the bus.
enum Heard {
    Update(Box<Snapshot>),
    /// The service came on the bus, or left it.
    Owner(bool),
}

/// The free space of the disk the home folder is on: one `statvfs`, read when an update arrives.
fn disk_space() -> Option<Space> {
    let info = gio::File::for_path(glib::home_dir())
        .query_filesystem_info("filesystem::size,filesystem::free", gio::Cancellable::NONE)
        .ok()?;
    Some(Space {
        free: info.attribute_uint64("filesystem::free"),
        total: info.attribute_uint64("filesystem::size"),
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// The page.

/// What a graph draws, shared with its draw function.
#[derive(Default)]
struct Graph {
    values: Vec<f64>,
    max: f64,
    warm: bool,
}

/// The widgets of one card, made once and set from each reading.
struct Card {
    kind: Kind,
    root: gtk::FlowBoxChild,
    figure: gtk::Label,
    detail: gtk::Label,
    meter: gtk::ProgressBar,
}

/// How the page reaches the Island.
type Tell = Rc<dyn Fn(PageEvent)>;

pub struct Page {
    widget: gtk::Box,
    top: gtk::Box,
    stack: gtk::Stack,
    cards: Vec<Card>,
    status: gtk::Label,
    back_title: gtk::Label,
    big: gtk::Label,
    graph_area: gtk::DrawingArea,
    graph: Rc<RefCell<Graph>>,
    rows: gtk::Box,
    busiest_title: gtk::Label,
    busiest: gtk::Box,
    snapshot: RefCell<Option<Snapshot>>,
    space: Cell<Option<Space>>,
    history: RefCell<History>,
    /// The detail that is open, if one is.
    open: Cell<Option<Kind>>,
    proxy: RefCell<Option<Stats1Proxy<'static>>>,
    follower: RefCell<Option<glib::JoinHandle<()>>>,
    on_event: RefCell<Option<Tell>>,
    active: Cell<bool>,
    me: std::rc::Weak<Page>,
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for class in classes {
        l.add_css_class(class);
    }
    l
}

/// The graph: a line with a faint fill under it, in white, or amber when the reading is warm.
fn draw_graph(graph: &Graph, cr: &gtk::cairo::Context, width: i32, height: i32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let (r, g, b) = if graph.warm {
        (0.96, 0.66, 0.2)
    } else {
        (1.0, 1.0, 1.0)
    };
    // The baseline and the half line.
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
    cr.set_line_width(1.0);
    for fraction in [0.0, 0.5, 1.0] {
        let y = (h - 1.0) * (1.0 - fraction) + 0.5;
        cr.move_to(0.0, y);
        cr.line_to(w, y);
    }
    let _ = cr.stroke();
    let values = &graph.values;
    if values.len() < 2 || graph.max <= 0.0 {
        return;
    }
    let step = w / (KEPT - 1) as f64;
    // The newest reading is at the right edge, and a short history starts part of the way along.
    let x0 = w - step * (values.len() - 1) as f64;
    let point = |i: usize| {
        let value = (values[i] / graph.max).clamp(0.0, 1.0);
        (x0 + step * i as f64, (h - 2.0) * (1.0 - value) + 1.0)
    };
    cr.move_to(point(0).0, h);
    for i in 0..values.len() {
        let (x, y) = point(i);
        cr.line_to(x, y);
    }
    cr.line_to(point(values.len() - 1).0, h);
    cr.close_path();
    cr.set_source_rgba(r, g, b, 0.16);
    let _ = cr.fill();
    let (x, y) = point(0);
    cr.move_to(x, y);
    for i in 1..values.len() {
        let (x, y) = point(i);
        cr.line_to(x, y);
    }
    cr.set_source_rgba(r, g, b, 0.9);
    cr.set_line_width(1.5);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    let _ = cr.stroke();
}

impl Page {
    fn new() -> Rc<Page> {
        autark_common::theme::install(include_str!("system.css"));
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.add_css_class("island-system");

        // The top row: Activity, which has the whole picture.
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let activity = gtk::Button::from_icon_name("lucide-activity-symbolic");
        activity.add_css_class("island-quick");
        activity.add_css_class("island-sys-button");
        activity.set_tooltip_text(Some("Open Activity"));
        crate::island::speak::name(&activity, "Open Activity");
        activity.set_focusable(false);
        top.append(&activity);

        let status = label("", &["island-caption"]);
        status.set_margin_top(18);
        status.set_margin_bottom(18);
        status.set_visible(false);
        widget.append(&status);

        let stack = gtk::Stack::new();
        stack.set_vhomogeneous(false);
        stack.set_hhomogeneous(false);

        // The cards: three across, so that the six of them are two rows and the page is wide and short.
        let flow = gtk::FlowBox::new();
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_min_children_per_line(3);
        flow.set_max_children_per_line(3);
        flow.set_homogeneous(true);
        flow.set_row_spacing(6);
        flow.set_column_spacing(6);
        flow.set_activate_on_single_click(true);
        let mut cards = Vec::new();
        for kind in Kind::ALL {
            let inside = gtk::Box::new(gtk::Orientation::Vertical, 2);
            inside.add_css_class("island-sys-card");
            let title = label(kind.title(), &["island-card-title"]);
            let figure = label("", &["island-sys-figure"]);
            let detail = label("", &["island-caption", "island-small"]);
            let meter = gtk::ProgressBar::new();
            meter.add_css_class("island-sys-meter");
            crate::island::speak::name(&meter, &format!("{} usage", kind.title()));
            for l in [&figure, &detail] {
                l.set_ellipsize(gtk::pango::EllipsizeMode::End);
            }
            inside.append(&title);
            inside.append(&figure);
            inside.append(&detail);
            inside.append(&meter);
            let root = gtk::FlowBoxChild::new();
            root.set_child(Some(&inside));
            crate::island::speak::name(&root, &format!("{} details", kind.title()));
            root.set_focusable(false);
            root.set_visible(false);
            flow.append(&root);
            cards.push(Card {
                kind,
                root,
                figure,
                detail,
                meter,
            });
        }
        stack.add_named(&flow, Some("cards"));

        // The detail: a back button and the title, the big figure, the graph, the rows and the busiest.
        let detail = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let back = gtk::Button::from_icon_name("lucide-chevron-left-symbolic");
        back.add_css_class("island-quick");
        back.add_css_class("island-sys-button");
        back.set_tooltip_text(Some("Back"));
        crate::island::speak::name(&back, "Back to all meters");
        back.set_focusable(false);
        let back_title = label("", &["island-title"]);
        back_title.set_hexpand(true);
        head.append(&back);
        head.append(&back_title);
        detail.append(&head);
        let big = label("", &["island-sys-big"]);
        big.set_xalign(0.0);
        let graph = Rc::new(RefCell::new(Graph::default()));
        let graph_area = gtk::DrawingArea::new();
        graph_area.set_content_height(84);
        graph_area.set_hexpand(true);
        graph_area.add_css_class("island-sys-graph");
        graph_area.set_draw_func({
            let graph = graph.clone();
            move |_, cr, w, h| draw_graph(&graph.borrow(), cr, w, h)
        });
        // The figure and the graph on the left, the rows on the right: wide, not tall.
        let picture = gtk::Box::new(gtk::Orientation::Vertical, 4);
        picture.set_hexpand(true);
        picture.append(&big);
        picture.append(&graph_area);
        // The rows and the busiest on the right.
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let busiest_title = label("Busiest", &["island-card-title"]);
        busiest_title.set_margin_top(4);
        let busiest = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        list.set_hexpand(true);
        list.append(&rows);
        list.append(&busiest_title);
        list.append(&busiest);
        let across = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        across.set_homogeneous(true);
        across.append(&picture);
        across.append(&list);
        detail.append(&across);
        stack.add_named(&detail, Some("detail"));
        widget.append(&stack);

        let page = Rc::new_cyclic(|me| Page {
            me: me.clone(),
            widget,
            top,
            stack,
            cards,
            status,
            back_title,
            big,
            graph_area,
            graph,
            rows,
            busiest_title,
            busiest,
            snapshot: RefCell::default(),
            space: Cell::new(None),
            history: RefCell::default(),
            open: Cell::new(None),
            proxy: RefCell::default(),
            follower: RefCell::default(),
            on_event: RefCell::default(),
            active: Cell::new(false),
        });

        flow.connect_child_activated({
            let page = Rc::downgrade(&page);
            move |_, child| {
                let Some(page) = page.upgrade() else { return };
                let kind = page
                    .cards
                    .iter()
                    .find(|card| &card.root == child)
                    .map(|card| card.kind);
                if let Some(kind) = kind {
                    page.open_detail(kind);
                }
            }
        });
        back.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.close_detail();
                }
            }
        });
        activity.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                autark_common::launch::run_later("island", &["autark-monitor"]);
                if let Some(page) = page.upgrade() {
                    page.tell(PageEvent::Close);
                }
            }
        });
        page
    }

    fn tell(&self, event: PageEvent) {
        let f = self.on_event.borrow().clone();
        if let Some(f) = f {
            f(event);
        }
    }

    fn open_detail(&self, kind: Kind) {
        self.open.set(Some(kind));
        self.stack.set_visible_child_name("detail");
        self.refresh_detail();
        self.tell(PageEvent::Changed);
    }

    fn close_detail(&self) {
        if self.open.take().is_some() {
            self.stack.set_visible_child_name("cards");
            self.tell(PageEvent::Changed);
        }
    }

    /// Sets the cards, and the detail that is open, from the latest snapshot.
    fn refresh(&self) {
        let held = self.snapshot.borrow();
        let Some(snapshot) = held.as_ref() else {
            return;
        };
        let readings = readings(snapshot, self.space.get());
        for card in &self.cards {
            let reading = readings.iter().find(|r| r.kind == card.kind);
            card.root.set_visible(reading.is_some());
            let Some(reading) = reading else { continue };
            card.figure.set_text(&reading.figure);
            card.detail.set_text(&reading.detail);
            card.meter.set_visible(reading.fraction.is_some());
            card.meter.set_fraction(reading.fraction.unwrap_or(0.0));
            if reading.warm {
                card.meter.add_css_class("warm");
                card.figure.add_css_class("warm");
            } else {
                card.meter.remove_css_class("warm");
                card.figure.remove_css_class("warm");
            }
        }
        drop(held);
        self.refresh_detail();
    }

    fn refresh_detail(&self) {
        let Some(kind) = self.open.get() else { return };
        let snapshot = self.snapshot.borrow();
        let Some(snapshot) = snapshot.as_ref() else {
            return;
        };
        let reading = readings(snapshot, self.space.get())
            .into_iter()
            .find(|r| r.kind == kind);
        self.back_title.set_text(kind.title());
        match &reading {
            Some(reading) => self.big.set_text(&reading.figure),
            None => self.big.set_text("—"),
        }
        let series = self.history.borrow().series(kind);
        {
            let mut graph = self.graph.borrow_mut();
            graph.max = graph_max(kind, &series);
            graph.values = series;
            graph.warm = reading.is_some_and(|r| r.warm);
        }
        self.graph_area.queue_draw();
        clear(&self.rows);
        for (name, value) in rows(kind, snapshot, self.space.get()) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let name = label(&name, &["island-caption"]);
            name.set_hexpand(true);
            let value = label(&value, &["island-small"]);
            row.append(&name);
            row.append(&value);
            self.rows.append(&row);
        }
        clear(&self.busiest);
        let listed = busiest_for(kind)
            .map(|by| top(snapshot, by))
            .unwrap_or_default();
        self.busiest_title.set_visible(!listed.is_empty());
        for (name, value) in listed {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let name = label(&name, &["island-small"]);
            name.set_hexpand(true);
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let value = label(&value, &["island-caption", "island-small"]);
            row.append(&name);
            row.append(&value);
            self.busiest.append(&row);
        }
    }

    /// Takes a new snapshot in: into the history, and onto the cards.
    fn take(&self, snapshot: Snapshot) {
        self.space.set(disk_space());
        self.history.borrow_mut().push(&snapshot);
        // The card's height follows what is shown: the first reading (or one after the service came back) fills it.
        let first = self.snapshot.borrow().is_none();
        *self.snapshot.borrow_mut() = Some(snapshot);
        self.status.set_visible(false);
        self.refresh();
        if first {
            self.tell(PageEvent::Changed);
        }
    }

    /// Says the service is out of reach, in place of the cards.
    fn unavailable(&self, why: &str) {
        eprintln!("island: system page: {why}");
        *self.snapshot.borrow_mut() = None;
        self.open.set(None);
        self.stack.set_visible_child_name("cards");
        for card in &self.cards {
            card.root.set_visible(false);
        }
        self.status.set_text("autark-stats is not running");
        self.status.set_visible(true);
        self.tell(PageEvent::Changed);
    }
}

fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if !active {
            if let Some(follower) = self.follower.borrow_mut().take() {
                follower.abort();
            }
            // The service stops reading when the last watcher says so.
            if let Some(proxy) = self.proxy.borrow_mut().take() {
                glib::spawn_future_local(async move {
                    if let Err(err) = proxy.unwatch().await {
                        eprintln!("island: system page: Unwatch: {err}");
                    }
                });
            }
            *self.history.borrow_mut() = History::default();
            *self.snapshot.borrow_mut() = None;
            self.space.set(None);
            self.open.set(None);
            self.stack.set_visible_child_name("cards");
            for card in &self.cards {
                card.root.set_visible(false);
            }
            self.status.set_visible(false);
            return;
        }
        self.status.set_text("Reading…");
        self.status.set_visible(true);
        let weak = self.me.clone();
        *self.follower.borrow_mut() = Some(glib::spawn_future_local(async move {
            let proxy = match zbus::Connection::session().await {
                Ok(connection) => Stats1Proxy::new(&connection).await,
                Err(err) => Err(err),
            };
            let proxy = match proxy {
                Ok(proxy) => proxy,
                Err(err) => {
                    if let Some(page) = weak.upgrade() {
                        page.unavailable(&err.to_string());
                    }
                    return;
                }
            };
            if let Some(page) = weak.upgrade() {
                *page.proxy.borrow_mut() = Some(proxy.clone());
            }
            let updates = proxy.receive_updated().await.map(|stream| {
                stream.filter_map(|update| async move {
                    let args = update.args().ok()?;
                    serde_json::from_str::<Snapshot>(args.snapshot)
                        .ok()
                        .map(|snapshot| Heard::Update(Box::new(snapshot)))
                })
            });
            let owner = proxy
                .inner()
                .receive_owner_changed()
                .await
                .map(|stream| stream.map(|name| Heard::Owner(name.is_some())));
            let (Ok(updates), Ok(owner)) = (updates, owner) else {
                if let Some(page) = weak.upgrade() {
                    page.unavailable("could not listen to the service");
                }
                return;
            };
            let mut heard = Box::pin(futures_util::stream::select(updates, owner));
            // One reading now, so that the page is not empty for the first two seconds, then the service reads on.
            let start = async {
                let json = proxy.snapshot().await?;
                proxy.watch(INTERVAL_MS).await?;
                Ok::<_, zbus::Error>(json)
            };
            match start.await {
                Ok(json) => {
                    if let (Some(page), Ok(snapshot)) =
                        (weak.upgrade(), serde_json::from_str::<Snapshot>(&json))
                    {
                        page.take(snapshot);
                    }
                }
                Err(err) => {
                    if let Some(page) = weak.upgrade() {
                        page.unavailable(&err.to_string());
                    }
                }
            }
            while let Some(event) = heard.next().await {
                let Some(page) = weak.upgrade() else { return };
                match event {
                    Heard::Update(snapshot) => page.take(*snapshot),
                    // The service came back: ask for readings again.
                    Heard::Owner(true) => {
                        match async {
                            let json = proxy.snapshot().await?;
                            proxy.watch(INTERVAL_MS).await?;
                            Ok::<_, zbus::Error>(json)
                        }
                        .await
                        {
                            Ok(json) => {
                                if let Ok(snapshot) = serde_json::from_str::<Snapshot>(&json) {
                                    page.take(snapshot);
                                }
                            }
                            Err(err) => page.unavailable(&err.to_string()),
                        }
                    }
                    Heard::Owner(false) => page.unavailable("autark-stats left the bus"),
                }
            }
        }));
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.on_event.borrow_mut() = Some(f);
    }

    fn title_extra(&self) -> Option<gtk::Widget> {
        Some(self.top.clone().upcast())
    }

    fn key(&self, key: gdk::Key, _mods: gdk::ModifierType) -> bool {
        // Backspace goes back from a detail, as the button does.
        if key == gdk::Key::BackSpace && self.open.get().is_some() {
            self.close_detail();
            return true;
        }
        false
    }

    /// Escape closes a detail first.
    fn escape(&self) -> bool {
        if self.open.get().is_some() {
            self.close_detail();
            return true;
        }
        false
    }
}

/// The page with its cards, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let page = page().expect("the system page");
    root.append(&page.widget());
    if let Some(extra) = page.title_extra() {
        root.append(&extra);
    }
    root.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use autark_common::stats::{App, Battery, Cpu, Memory, Power, Process, Rate};

    fn snapshot() -> Snapshot {
        Snapshot {
            time: 1,
            cpu: Cpu {
                total: 37.4,
                cores: vec![10.0, 80.0, 20.0, 40.0],
                temperature: None,
            },
            memory: Memory {
                total: 16_000_000_000,
                used: 8_000_000_000,
                available: 8_000_000_000,
                swap_total: 4_000_000_000,
                swap_used: 1_000_000_000,
                pressure: Default::default(),
            },
            disk: Rate {
                read: 1_500_000,
                write: 500_000,
            },
            network: Rate {
                read: 2_400_000,
                write: 90_000,
            },
            power: None,
            battery: None,
            apps: Vec::new(),
            card: None,
        }
    }

    fn reading(snapshot: &Snapshot, space: Option<Space>, kind: Kind) -> Option<Reading> {
        readings(snapshot, space)
            .into_iter()
            .find(|r| r.kind == kind)
    }

    #[test]
    fn a_snapshot_from_the_service_becomes_the_cards() {
        let json = r#"{"time":5,"cpu":{"total":12.5,"cores":[10.0,15.0]},
            "memory":{"total":8000000000,"used":2000000000,"available":6000000000,"swap_total":0,"swap_used":0},
            "disk":{"read":0,"write":0},"network":{"read":1000,"write":2000},
            "power":{"watts":7.25,"source":"rapl"},
            "battery":{"percent":64.0,"status":"Discharging","health":91.0,"cycles":210,"watts":6.5},
            "apps":[]}"#;
        let snapshot: Snapshot = serde_json::from_str(json).unwrap();
        let cards = readings(
            &snapshot,
            Some(Space {
                free: 200_000_000_000,
                total: 500_000_000_000,
            }),
        );
        let kinds: Vec<Kind> = cards.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, Kind::ALL);
        assert_eq!(cards[0].figure, "12%");
        assert_eq!(cards[0].detail, "2 cores");
        assert_eq!(cards[1].figure, "25%");
        assert_eq!(cards[1].detail, "2.0 GB of 8.0 GB");
        assert_eq!(cards[2].figure, "200 GB free");
        assert_eq!(cards[3].figure, "↓ 1.0 KB/s");
        assert_eq!(cards[3].detail, "↑ 2.0 KB/s");
        assert_eq!(cards[4].figure, "64%");
        assert_eq!(cards[4].detail, "Discharging");
        assert_eq!(cards[5].figure, "7.2 W");
        assert_eq!(cards[5].detail, "CPU package");
    }

    #[test]
    fn a_machine_with_no_battery_power_or_disk_reading_has_no_such_cards() {
        let cards = readings(&snapshot(), None);
        let kinds: Vec<Kind> = cards.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [Kind::Cpu, Kind::Memory, Kind::Network]);
        // And no memory card when the total is not known.
        let mut none = snapshot();
        none.memory.total = 0;
        assert!(reading(&none, None, Kind::Memory).is_none());
    }

    #[test]
    fn meters_turn_warm_at_85_percent_and_for_a_low_battery_or_disk() {
        let mut s = snapshot();
        s.cpu.total = 84.9;
        assert!(!reading(&s, None, Kind::Cpu).unwrap().warm);
        s.cpu.total = 85.0;
        assert!(reading(&s, None, Kind::Cpu).unwrap().warm);
        s.memory.used = 13_600_000_000;
        assert!(reading(&s, None, Kind::Memory).unwrap().warm);
        s.memory.used = 13_500_000_000;
        assert!(!reading(&s, None, Kind::Memory).unwrap().warm);

        let battery = |percent: f64, status: &str| Battery {
            percent,
            status: status.to_owned(),
            ..Battery::default()
        };
        s.battery = Some(battery(20.0, "Discharging"));
        assert!(reading(&s, None, Kind::Battery).unwrap().warm);
        s.battery = Some(battery(21.0, "Discharging"));
        assert!(!reading(&s, None, Kind::Battery).unwrap().warm);
        // Low but on the charger is not a warning.
        s.battery = Some(battery(5.0, "Charging"));
        assert!(!reading(&s, None, Kind::Battery).unwrap().warm);

        let disk = |free: u64| Some(Space { free, total: 100 });
        assert!(reading(&s, disk(10), Kind::Disk).unwrap().warm);
        assert!(!reading(&s, disk(11), Kind::Disk).unwrap().warm);
        assert_eq!(
            reading(&s, disk(25), Kind::Disk).unwrap().fraction,
            Some(0.75)
        );
    }

    #[test]
    fn sizes_and_rates_are_in_powers_of_a_thousand() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1_000), "1.0 KB");
        assert_eq!(bytes(1_500_000), "1.5 MB");
        assert_eq!(bytes(250_000_000), "250 MB");
        assert_eq!(bytes(16_000_000_000), "16.0 GB");
        assert_eq!(bytes(2_000_000_000_000), "2.0 TB");
        assert_eq!(rate(2_500), "2.5 KB/s");
    }

    #[test]
    fn the_history_keeps_the_latest_readings_and_a_graph_has_its_own_top() {
        let mut history = History::default();
        let mut s = snapshot();
        for i in 0..(KEPT + 10) {
            s.cpu.total = i as f64;
            history.push(&s);
        }
        let cpu = history.series(Kind::Cpu);
        assert_eq!(cpu.len(), KEPT);
        assert_eq!(cpu[0], 10.0);
        assert_eq!(*cpu.last().unwrap(), (KEPT + 9) as f64);
        assert_eq!(history.len(), KEPT);
        // The battery and power lists only grow when the snapshot has them.
        assert!(history.series(Kind::Battery).is_empty());
        assert!(history.series(Kind::Power).is_empty());
        assert_eq!(history.series(Kind::Disk)[0], 2_000_000.0);
        assert_eq!(history.series(Kind::Network)[0], 2_400_000.0);

        assert_eq!(graph_max(Kind::Cpu, &[3.0]), 100.0);
        assert_eq!(graph_max(Kind::Network, &[3.0, 9.0, 4.0]), 9.0);
        assert_eq!(graph_max(Kind::Network, &[0.0, 0.0]), 1.0);
        assert_eq!(graph_max(Kind::Power, &[]), 1.0);
    }

    #[test]
    fn power_that_has_the_cards_in_it_says_so() {
        let mut s = snapshot();
        s.power = Some(Power {
            watts: 40.0,
            source: "rapl".into(),
        });
        let said = |s: &Snapshot| {
            let detail = reading(s, None, Kind::Power).unwrap().detail;
            (detail, rows(Kind::Power, s, None)[1].1.clone())
        };
        s.card = Some(autark_common::stats::Card {
            awake: true,
            watts: Some(12.0),
            ..Default::default()
        });
        assert_eq!(
            said(&s),
            ("CPU and graphics card".into(), "rapl and graphics card".into())
        );
        // Asleep, or not saying what it draws, none of it is in the figure.
        s.card = Some(autark_common::stats::Card::default());
        assert_eq!(said(&s), ("CPU package".into(), "rapl".into()));
    }

    #[test]
    fn a_detail_has_its_rows() {
        let s = snapshot();
        let get = |kind| {
            rows(
                kind,
                &s,
                Some(Space {
                    free: 40,
                    total: 100,
                }),
            )
        };
        assert_eq!(
            get(Kind::Cpu),
            [
                ("Total".to_owned(), "37%".to_owned()),
                ("Cores".to_owned(), "4".to_owned()),
                ("Busiest core".to_owned(), "80%".to_owned()),
            ]
        );
        let memory = get(Kind::Memory);
        assert_eq!(memory.len(), 4);
        assert_eq!(
            memory[3],
            ("Swap".to_owned(), "1.0 GB of 4.0 GB".to_owned())
        );
        let disk = get(Kind::Disk);
        assert_eq!(disk[0], ("Free".to_owned(), "40 B".to_owned()));
        assert_eq!(disk[1], ("Used".to_owned(), "60 B".to_owned()));
        assert_eq!(disk[3], ("Reading".to_owned(), "1.5 MB/s".to_owned()));
        assert!(get(Kind::Battery).is_empty());
        assert!(get(Kind::Power).is_empty());
        let mut with = snapshot();
        with.battery = Some(Battery {
            percent: 50.0,
            status: "Full".into(),
            health: Some(88.0),
            cycles: Some(300),
            watts: None,
            seconds_left: None,
        });
        with.power = Some(Power {
            watts: 9.0,
            source: "battery".into(),
        });
        assert_eq!(rows(Kind::Battery, &with, None).len(), 4);
        assert_eq!(
            rows(Kind::Power, &with, None)[1],
            ("Measured at".to_owned(), "battery".to_owned())
        );
    }

    #[test]
    fn the_busiest_are_the_top_five_by_cpu_or_memory_and_by_watts_for_power() {
        let process = |name: &str, cpu: f64, memory: u64| Process {
            pid: 1,
            name: name.to_owned(),
            cpu,
            memory,
            start: 0,
            card: None,
            watts: None,
        };
        let app = |name: &str, watts: Option<f64>, processes: Vec<Process>| App {
            name: name.to_owned(),
            watts,
            processes,
            ..App::default()
        };
        let mut s = snapshot();
        s.apps = vec![
            app(
                "Browser",
                Some(3.0),
                vec![
                    process("tab a", 40.0, 900),
                    process("tab b", 5.0, 3_000_000),
                ],
            ),
            app(
                "Editor",
                Some(1.5),
                vec![process("lsp", 22.0, 500), process("ui", 2.0, 100)],
            ),
            app("Mail", None, vec![process("mail", 1.0, 80_000_000)]),
            app(
                "A",
                Some(0.2),
                vec![process("a1", 0.5, 1), process("a2", 0.4, 2)],
            ),
        ];
        let by_cpu = top(&s, Busiest::Cpu);
        assert_eq!(by_cpu.len(), TOP);
        assert_eq!(by_cpu[0], ("tab a".to_owned(), "40%".to_owned()));
        assert_eq!(by_cpu[1].0, "lsp");
        let by_memory = top(&s, Busiest::Memory);
        assert_eq!(by_memory[0], ("mail".to_owned(), "80.0 MB".to_owned()));
        assert_eq!(by_memory[1].0, "tab b");
        let by_power = top(&s, Busiest::Power);
        assert_eq!(
            by_power,
            [
                ("Browser".to_owned(), "3.0 W".to_owned()),
                ("Editor".to_owned(), "1.5 W".to_owned()),
                ("A".to_owned(), "0.2 W".to_owned()),
            ]
        );
        assert_eq!(busiest_for(Kind::Cpu), Some(Busiest::Cpu));
        assert_eq!(busiest_for(Kind::Network), None);
    }
}
