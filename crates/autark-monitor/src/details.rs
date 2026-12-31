//! Details of one app, in the sheet's place: when it started and where it runs from, its last ten minutes, and its
//! processes.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use autark_common::stats::{App, Snapshot};
use autark_common::{hours, theme};
use gtk::prelude::*;
use gtk::{glib, pango};

use crate::stats::model::{self, Column, Order, Pick, Row};
use crate::stats::{AppSample, History};
use crate::window::{View, app_icon, patch, picked_app};

/// The unit of a start time in `/proc/<pid>/stat`, in ticks a second.
const TICKS: u64 = 100;
/// How many readings the history keeps: ten minutes.
const TEN_MINUTES: usize = 600;

#[derive(Debug, Default, PartialEq)]
struct Facts {
    /// Seconds since 1970.
    started: Option<i64>,
    path: Option<String>,
}

/// Read from the app's first process, the one that started earliest.
fn facts(root: &Path, app: &App) -> Facts {
    let Some(first) = app
        .processes
        .iter()
        .min_by_key(|process| (process.start, process.pid))
    else {
        return Facts::default();
    };
    let boot = std::fs::read_to_string(root.join("stat"))
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("btime ")?.trim().parse::<i64>().ok())
        });
    let process = root.join(first.pid.to_string());
    // The pid may be another program's by now.
    let same = std::fs::read_to_string(process.join("stat"))
        .is_ok_and(|stat| start_of(&stat) == Some(first.start));
    // Another user's can't be read.
    let path = std::fs::read_link(process.join("exe"))
        .ok()
        .filter(|_| same)
        .map(|path| {
            let path = path.to_string_lossy();
            // The kernel marks a program whose file was replaced, as by an update.
            path.strip_suffix(" (deleted)").unwrap_or(&path).to_owned()
        });
    Facts {
        started: boot
            .filter(|_| first.start > 0)
            .map(|boot| boot + (first.start / TICKS) as i64),
        path,
    }
}

/// Field 22 of `/proc/<pid>/stat`, counted from after the name, which may hold spaces and brackets.
fn start_of(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// "Today, 2:06 PM", or the date in place of "Today"; the time on the 12- or 24-hour clock.
fn when(at: &glib::DateTime, now: &glib::DateTime, twelve: bool) -> String {
    let day = |time: &glib::DateTime| (time.year(), time.day_of_year());
    let date = if day(at) == day(now) {
        "Today".to_owned()
    } else {
        at.format("%-e %b").map(Into::into).unwrap_or_default()
    };
    let time = hours::hm(at.hour() as u32, at.minute() as u32, twelve);
    format!("{date}, {time}")
}

/// One of the four graphs.
#[derive(Debug, Default, PartialEq)]
struct Graph {
    title: &'static str,
    now: String,
    /// The app's readings, oldest first; `None` where the figure wasn't known.
    points: Vec<Option<f64>>,
    top: f64,
    /// The scale's words, at the top and half way.
    marks: [String; 2],
}

fn graphs(snapshot: &Snapshot, history: &History, app: &App) -> [Graph; 4] {
    let samples = history.app(&app.id);
    let series = |figure: fn(&AppSample) -> Option<f64>| -> Vec<Option<f64>> {
        samples.into_iter().flatten().map(figure).collect()
    };
    let graph = |title, now, points: Vec<Option<f64>>, top: f64, mark: fn(f64) -> String| {
        let marks = if points.iter().all(Option::is_none) {
            Default::default()
        } else {
            [mark(top), mark(top / 2.0)]
        };
        Graph {
            title,
            now,
            points,
            top,
            marks,
        }
    };
    let cores = snapshot.cpu.cores.len().max(1) as f64;
    let power = series(|sample| sample.watts);
    let disk = series(|sample| sample.disk);
    let peak = |series: &[Option<f64>]| series.iter().flatten().copied().fold(0.0, f64::max);
    let (most_power, most_disk) = (ceiling(peak(&power), 1.0), ceiling(peak(&disk), 1e6));
    [
        graph(
            "Processor",
            model::percent(app.cpu / cores),
            series(|sample| Some(sample.cpu)),
            100.0,
            model::percent,
        ),
        graph(
            "Memory",
            model::memory(app.memory),
            series(|sample| Some(sample.memory as f64)),
            snapshot.memory.total as f64,
            |bytes| model::memory(bytes as u64),
        ),
        graph(
            "Power",
            model::watts(app.watts),
            power,
            most_power,
            |watts| model::watts(Some(watts)),
        ),
        graph(
            "Disk",
            if app.disk_unknown {
                "—".to_owned()
            } else {
                model::rate((app.disk.read + app.disk.write) as f64)
            },
            disk,
            most_disk,
            model::rate,
        ),
    ]
}

/// The smallest of 1, 2 or 5 times a power of ten that holds `peak`, and no less than `least`, which is above zero.
fn ceiling(peak: f64, least: f64) -> f64 {
    let peak = peak.max(least);
    let unit = 10f64.powf(peak.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|step| step * unit)
        .find(|top| *top >= peak)
        .unwrap_or(peak)
}

/// What the graphs cover, after this many readings.
fn span_title(readings: usize) -> &'static str {
    if readings >= TEN_MINUTES {
        "Last 10 minutes"
    } else {
        "Since Activity opened"
    }
}

/// The app's processes, the busiest first, in the list's steadied order.
#[derive(Default)]
struct Listed {
    order: Order,
    /// The reading the order was last worked out from: the window looks again for other reasons too.
    time: Option<u64>,
    rows: Vec<Row>,
}

impl Listed {
    fn of(&mut self, snapshot: &Snapshot, app: &str) -> &[Row] {
        if self.time != Some(snapshot.time) {
            self.time = Some(snapshot.time);
            // An app of the Background row has its processes there.
            let rows = model::rows(snapshot)
                .into_iter()
                .flat_map(|row| row.children)
                .filter(|row| matches!(&row.pick, Pick::Process { app: id, .. } if id == app))
                .collect();
            self.rows = self.order.arrange(rows, Column::Processor, true, false);
        }
        &self.rows
    }
}

fn gone_line(name: &str) -> String {
    format!("{name} has already quit")
}

/// What a graph's area draws.
#[derive(Default)]
struct Trace {
    points: Vec<Option<f64>>,
    top: f64,
    /// How many readings the width stands for, so that a later app's line starts part of the way along.
    span: usize,
}

fn draw(trace: &Trace, cr: &gtk::cairo::Context, width: f64, height: f64) {
    let palette = &theme::look().palette;
    let rule = |y: f64| {
        cr.set_line_width(1.0);
        theme::set_source(cr, &palette.text, 0.08);
        cr.move_to(0.0, y);
        cr.line_to(width, y);
        let _ = cr.stroke();
    };
    rule(0.5);
    rule((height / 2.0).floor() + 0.5);
    let count = trace.points.len();
    let span = trace.span.max(count);
    let runs = if count < 2 || trace.top <= 0.0 {
        Vec::new()
    } else {
        runs(&trace.points)
    };
    let x = |at: usize| (span - count + at) as f64 / (span - 1) as f64 * width;
    let line = |run: &[(usize, f64)]| {
        for &(at, value) in run {
            let y = height - 1.0 - (value / trace.top).min(1.0) * (height - 2.0);
            // With no point yet, this moves there.
            cr.line_to(x(at), y);
        }
    };
    for run in &runs {
        line(run);
        cr.line_to(x(run[run.len() - 1].0), height);
        cr.line_to(x(run[0].0), height);
        cr.close_path();
        theme::set_source(cr, &palette.accent_soft, 1.0);
        let _ = cr.fill();
    }
    // Over the fills, which would hide it.
    rule(height - 0.5);
    for run in &runs {
        line(run);
        cr.set_line_width(1.5);
        theme::set_source(cr, &palette.accent, 1.0);
        let _ = cr.stroke();
    }
}

/// The unbroken stretches of known readings, each reading with its place among all of them.
fn runs(points: &[Option<f64>]) -> Vec<Vec<(usize, f64)>> {
    let mut run = Vec::new();
    let mut runs = Vec::new();
    for (at, point) in points.iter().enumerate() {
        match point {
            Some(value) => run.push((at, *value)),
            None => runs.push(std::mem::take(&mut run)),
        }
    }
    runs.push(run);
    runs.retain(|run| !run.is_empty());
    runs
}

/// A graph's widgets: its name and figure over it, its scale beside it.
struct Card {
    root: gtk::Grid,
    title: gtk::Label,
    now: gtk::Label,
    marks: [gtk::Label; 2],
    area: gtk::DrawingArea,
    trace: Rc<RefCell<Trace>>,
}

impl Card {
    fn new() -> Self {
        let title = label("details-key");
        title.set_hexpand(true);
        let now = label("details-now");
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&title);
        head.append(&now);
        let area = gtk::DrawingArea::builder()
            .hexpand(true)
            .content_height(72)
            .build();
        theme::redraw_on_change(&area);
        let trace = Rc::new(RefCell::new(Trace::default()));
        let drawn = trace.clone();
        area.set_draw_func(move |_, cr, width, height| {
            draw(&drawn.borrow(), cr, f64::from(width), f64::from(height));
        });
        // Each word hangs under its line: the first under the top, the second under the middle.
        let scale = gtk::Box::new(gtk::Orientation::Vertical, 0);
        scale.add_css_class("details-scale");
        scale.set_homogeneous(true);
        scale.set_size_request(64, -1);
        let marks = [label("number"), label("number")];
        for mark in &marks {
            mark.set_valign(gtk::Align::Start);
            scale.append(mark);
        }
        let root = gtk::Grid::builder()
            .column_spacing(8)
            .row_spacing(4)
            .build();
        root.attach(&head, 0, 0, 1, 1);
        root.attach(&area, 0, 1, 1, 1);
        root.attach(&scale, 1, 1, 1, 1);
        Self {
            root,
            title,
            now,
            marks,
            area,
            trace,
        }
    }

    fn show(&self, graph: Graph, span: usize) {
        self.title.set_label(graph.title);
        self.now.set_label(&graph.now);
        for (mark, word) in self.marks.iter().zip(&graph.marks) {
            mark.set_label(word);
        }
        self.trace.replace(Trace {
            points: graph.points,
            top: graph.top,
            span,
        });
        self.area.queue_draw();
    }
}

fn label(class: &str) -> gtk::Label {
    let label = gtk::Label::builder().xalign(0.0).build();
    label.add_css_class(class);
    label
}

/// A line of the process table: the name, then its four numbers.
fn table_row(name: &gtk::Widget, numbers: [gtk::Widget; 4], width: i32) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    name.set_hexpand(true);
    row.append(name);
    for number in numbers {
        number.set_size_request(width, -1);
        row.append(&number);
    }
    row
}

fn number(text: &str) -> gtk::Widget {
    let label = gtk::Label::builder().label(text).xalign(1.0).build();
    label.add_css_class("number");
    label.upcast()
}

/// A process's row, named after it so that `patch` keeps it.
fn process_row(row: &Row, width: i32) -> gtk::Box {
    let pid = match row.pick {
        Pick::Process { pid, .. } => pid.to_string(),
        _ => String::new(),
    };
    let name = gtk::Label::builder()
        .label(&row.name)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    let line = table_row(
        name.upcast_ref(),
        [
            number(&pid),
            number(&row.cell(Column::Processor)),
            number(&row.cell(Column::Memory)),
            number(&row.cell(Column::Power)),
        ],
        width,
    );
    line.set_widget_name(&pid);
    line.add_css_class("details-row");
    line
}

/// The process table's headings. It is sorted by the processor, and stays so.
fn headings() -> (gtk::Box, [gtk::Widget; 4]) {
    let sorted = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    sorted.add_css_class("sorted");
    // Not the arrow's: its room is within the column.
    sorted.set_hexpand(false);
    let arrow = gtk::Image::from_icon_name("pan-down-symbolic");
    arrow.set_hexpand(true);
    arrow.set_halign(gtk::Align::End);
    sorted.append(&arrow);
    sorted.append(&gtk::Label::new(Some("Processor")));
    let numbers = [
        number("Process ID"),
        sorted.upcast(),
        number("Memory"),
        number("Power"),
    ];
    let name = gtk::Label::builder()
        .label("Processes")
        .xalign(0.0)
        .build();
    let row = table_row(name.upcast_ref(), numbers.clone(), 160);
    row.add_css_class("details-columns");
    (row, numbers)
}

pub struct Details {
    root: gtk::Box,
    icon: gtk::Box,
    name: gtk::Label,
    busy: gtk::Label,
    #[cfg(test)]
    done: gtk::Button,
    gone: gtk::Label,
    body: gtk::Box,
    started: gtk::Label,
    path: gtk::Label,
    span: gtk::Label,
    cards: [Card; 4],
    headings: [gtk::Widget; 4],
    rows: gtk::Box,
    listed: RefCell<Listed>,
    /// The app it is open on, by `App::id`.
    app: RefCell<Option<String>>,
    #[cfg(test)]
    pub closes: std::cell::Cell<u32>,
}

impl Details {
    pub fn new(on_close: impl Fn() + 'static) -> Self {
        let icon = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let name = label("details-name");
        name.set_ellipsize(pango::EllipsizeMode::End);
        let busy = label("details-busy");
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
        titles.set_hexpand(true);
        titles.set_valign(gtk::Align::Center);
        titles.append(&name);
        titles.append(&busy);
        let done = gtk::Button::with_label("Done");
        done.add_css_class("primary");
        done.set_valign(gtk::Align::Center);
        done.connect_clicked(move |_| on_close());
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        head.add_css_class("details-head");
        head.append(&icon);
        head.append(&titles);
        head.append(&done);

        let gone = label("details-gone");
        gone.set_visible(false);

        let (started, path) = (label("number"), label("details-path"));
        path.set_hexpand(true);
        path.set_ellipsize(pango::EllipsizeMode::Middle);
        path.set_selectable(true);
        let facts = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        facts.add_css_class("details-facts");
        let key = |text: &str| {
            let key = label("details-key");
            key.set_label(text);
            key
        };
        facts.append(&key("Started"));
        facts.append(&started);
        let location = key("Runs from");
        location.set_margin_start(24);
        facts.append(&location);
        facts.append(&path);

        let history = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = label("details-section");
        title.set_label("History");
        let span = label("details-key");
        history.append(&title);
        history.append(&span);
        let cards = [Card::new(), Card::new(), Card::new(), Card::new()];
        let grid = gtk::Grid::builder()
            .column_spacing(20)
            .row_spacing(12)
            .column_homogeneous(true)
            .build();
        for (at, card) in (0..).zip(&cards) {
            grid.attach(&card.root, at % 2, at / 2, 1, 1);
        }
        let graphs = gtk::Box::new(gtk::Orientation::Vertical, 12);
        graphs.add_css_class("details-history");
        graphs.append(&history);
        graphs.append(&grid);

        let (columns, headings) = headings();
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&rows)
            .build();

        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.set_vexpand(true);
        body.append(&facts);
        body.append(&graphs);
        body.append(&columns);
        body.append(&scroll);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("details");
        root.set_vexpand(true);
        root.append(&head);
        root.append(&gone);
        root.append(&body);
        Self {
            root,
            icon,
            name,
            busy,
            #[cfg(test)]
            done,
            gone,
            body,
            started,
            path,
            span,
            cards,
            headings,
            rows,
            listed: RefCell::default(),
            app: RefCell::default(),
            #[cfg(test)]
            closes: std::cell::Cell::default(),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn open(&self, pick: &Pick) {
        self.app.replace(picked_app(pick).map(str::to_owned));
        self.listed.take();
        while let Some(old) = self.icon.first_child() {
            self.icon.remove(&old);
        }
    }

    pub fn close(&self) {
        #[cfg(test)]
        self.closes.set(self.closes.get() + 1);
        self.app.replace(None);
    }

    pub fn update(&self, view: &View) {
        let open = self.app.borrow();
        let Some((snapshot, id)) = view.snapshot.zip(open.as_deref()) else {
            return;
        };
        let app = snapshot.apps.iter().find(|app| app.id == id);
        self.gone.set_visible(app.is_none());
        self.body.set_visible(app.is_some());
        let flag = app.and_then(|_| view.history.flag(id));
        self.busy.set_visible(flag.is_some());
        self.busy.set_label(flag.as_deref().unwrap_or_default());
        // An app that has quit keeps its name.
        let Some(app) = app else {
            self.gone.set_label(&gone_line(&self.name.label()));
            return;
        };
        self.name.set_label(&app.name);
        if self.icon.first_child().is_none() {
            self.icon.append(&app_icon(app, 36));
        }

        let facts = facts(&crate::ports::proc_root(), app);
        let started = facts.started.and_then(|at| {
            let at = glib::DateTime::from_unix_local(at).ok()?;
            let now = glib::DateTime::now_local().ok()?;
            Some(when(&at, &now, hours::twelve()))
        });
        self.started.set_label(started.as_deref().unwrap_or("—"));
        let path = facts.path.as_deref().unwrap_or("—");
        self.path.set_label(path);
        self.path.set_tooltip_text(facts.path.as_deref());

        let readings = view.history.samples.len();
        self.span.set_label(span_title(readings));
        for (card, graph) in self.cards.iter().zip(graphs(snapshot, view.history, app)) {
            card.show(graph, readings);
        }

        let width = if view.narrow { 128 } else { 160 };
        for heading in &self.headings {
            heading.set_size_request(width, -1);
        }
        let fresh = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for row in self.listed.borrow_mut().of(snapshot, id) {
            fresh.append(&process_row(row, width));
        }
        patch(&self.rows, &fresh);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;

    use autark_common::stats::{Cpu, Memory, Process, Rate};

    use super::*;
    use crate::stats::Event;
    use crate::window::State;

    const KILN: &str =
        "user.slice/user-1000.slice/user@1000.service/app.slice/app-autark-kiln-0a1b2c3d.scope";

    fn process(pid: u32, name: &str, share: f64, start: u64) -> Process {
        Process {
            pid,
            name: name.into(),
            // Of 4 cores.
            cpu: share * 4.0,
            memory: 600_000_000,
            start,
            watts: Some(1.0),
            card: None,
        }
    }

    /// Kiln on 4 cores and 25 GB, with these processes.
    fn reading(time: u64, processes: Vec<Process>) -> Snapshot {
        Snapshot {
            time,
            cpu: Cpu {
                total: 92.0,
                cores: vec![92.0; 4],
                temperature: None,
            },
            memory: Memory {
                total: 25_000_000_000,
                ..Memory::default()
            },
            apps: vec![App {
                id: KILN.into(),
                cgroups: vec![KILN.into()],
                name: "Kiln".into(),
                desktop_id: Some("kiln.desktop".into()),
                cpu: 71.0 * 4.0,
                memory: 9_600_000_000,
                disk: Rate {
                    read: 42_000_000,
                    write: 8_000_000,
                },
                watts: Some(24.0),
                processes,
                ..App::default()
            }],
            ..Snapshot::default()
        }
    }

    fn kiln(time: u64) -> Snapshot {
        reading(
            time,
            vec![
                process(4117, "kiln-worker", 14.0, 5_076_117),
                process(4101, "kiln", 3.0, 5_076_101),
            ],
        )
    }

    /// A made-up `/proc` where process 4101 started at `start` and runs `exe`.
    fn proc_tree(test: &str, start: u64, exe: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "autark-mon-details-{test}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("4101")).unwrap();
        std::fs::write(root.join("stat"), "cpu  0 0 0\nbtime 1000\n").unwrap();
        let stat = format!("4101 (a ) name) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {start} 0 0\n");
        std::fs::write(root.join("4101/stat"), stat).unwrap();
        std::os::unix::fs::symlink(exe, root.join("4101/exe")).unwrap();
        root
    }

    #[test]
    fn the_start_and_the_path_are_the_first_processs() {
        let root = proc_tree("first", 5_076_101, "/opt/kiln/bin/kiln");
        assert_eq!(
            facts(&root, &kiln(1).apps[0]),
            Facts {
                started: Some(1000 + 50_761),
                path: Some("/opt/kiln/bin/kiln".into()),
            }
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pid_that_is_another_programs_by_now_gives_no_path() {
        let root = proc_tree("reused", 9_999_999, "/usr/bin/other");
        let read = facts(&root, &kiln(1).apps[0]);
        assert_eq!(read.path, None);
        assert_eq!(read.started, Some(1000 + 50_761));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_program_replaced_since_it_started_keeps_its_path() {
        let root = proc_tree("replaced", 5_076_101, "/usr/bin/kiln (deleted)");
        assert_eq!(
            facts(&root, &kiln(1).apps[0]).path.as_deref(),
            Some("/usr/bin/kiln")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn what_cannot_be_read_is_unknown() {
        let nowhere = Path::new("/nonexistent/proc");
        assert_eq!(facts(nowhere, &kiln(1).apps[0]), Facts::default());
        assert_eq!(facts(nowhere, &App::default()), Facts::default());
    }

    #[test]
    fn a_reading_without_start_times_gives_no_start() {
        // A service older than this window sends none, which reads as 0: not "started when the laptop did".
        let root = proc_tree("no-start", 5_076_101, "/opt/kiln/bin/kiln");
        let now = reading(1, vec![process(4101, "kiln", 3.0, 0)]);
        assert_eq!(facts(&root, &now.apps[0]).started, None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_start_reads_as_today_or_as_its_date() {
        let at = |day: i32, hour: i32, minute: i32| {
            glib::DateTime::from_local(2026, 12, day, hour, minute, 0.0).unwrap()
        };
        let (today, earlier, now) = (at(25, 14, 6), at(3, 9, 30), at(25, 18, 0));
        // As Settings has the clock.
        assert_eq!(when(&today, &now, true), "Today, 2:06 PM");
        assert_eq!(when(&earlier, &now, true), "3 Dec, 9:30 AM");
        assert_eq!(when(&today, &now, false), "Today, 14:06");
        assert_eq!(when(&earlier, &now, false), "3 Dec, 09:30");
    }

    #[test]
    fn four_graphs_show_the_apps_history_with_their_scales() {
        let mut history = History::default();
        let mut earlier = kiln(1);
        earlier.apps[0].cpu = 40.0 * 4.0;
        earlier.apps[0].disk.read = 83_000_000;
        history.add(&earlier);
        let now = kiln(2);
        history.add(&now);
        let [processor, memory, power, disk] = graphs(&now, &history, &now.apps[0]);
        let words = |graph: &Graph| {
            (
                graph.title,
                graph.now.clone(),
                graph.marks.clone(),
                graph.top,
            )
        };
        let marks = |top: &str, half: &str| [top.to_owned(), half.to_owned()];
        assert_eq!(
            words(&processor),
            ("Processor", "71%".into(), marks("100%", "50%"), 100.0)
        );
        assert_eq!(processor.points, [Some(40.0), Some(71.0)]);
        assert_eq!(
            words(&memory),
            (
                "Memory",
                "9.6 GB".into(),
                marks("25.0 GB", "12.5 GB"),
                25e9
            )
        );
        assert_eq!(
            words(&power),
            ("Power", "24.0 W".into(), marks("50.0 W", "25.0 W"), 50.0)
        );
        // Read and written together, under the largest of the history.
        assert_eq!(
            words(&disk),
            ("Disk", "50 MB/s".into(), marks("100 MB/s", "50 MB/s"), 1e8)
        );
        assert_eq!(disk.points, [Some(91e6), Some(50e6)]);
    }

    #[test]
    fn power_and_disk_that_are_not_known_show_a_dash_and_no_scale() {
        let mut now = kiln(1);
        now.apps[0].watts = None;
        now.apps[0].disk_unknown = true;
        let mut history = History::default();
        history.add(&now);
        let [_, _, power, disk] = graphs(&now, &history, &now.apps[0]);
        for graph in [power, disk] {
            assert_eq!(graph.now, "—", "{}", graph.title);
            assert_eq!(graph.marks, [String::new(), String::new()]);
            assert_eq!(graph.points, [None], "{}", graph.title);
        }
    }

    #[test]
    fn a_reading_with_no_power_leaves_a_gap_where_it_was() {
        let mut history = History::default();
        history.add(&kiln(1));
        // Unplugged and plugged in again, where only the battery measures power.
        let mut unmeasured = kiln(2);
        unmeasured.apps[0].watts = None;
        history.add(&unmeasured);
        let now = kiln(3);
        history.add(&now);
        let [_, _, power, _] = graphs(&now, &history, &now.apps[0]);
        assert_eq!(power.points, [Some(24.0), None, Some(24.0)]);
        // Drawn as two stretches, each where its readings were.
        assert_eq!(runs(&power.points), [vec![(0, 24.0)], vec![(2, 24.0)]]);
    }

    #[test]
    fn the_baseline_shows_over_the_fill() {
        let trace = Trace {
            points: vec![Some(50.0); 4],
            top: 100.0,
            span: 4,
        };
        let mut surface =
            gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 100, 72).expect("a surface");
        let cr = gtk::cairo::Context::new(&surface).expect("a context");
        draw(&trace, &cr, 100.0, 72.0);
        drop(cr);
        let stride = surface.stride() as usize;
        let data = surface.data().expect("the pixels");
        let pixel = |x: usize, y: usize| data[y * stride + x * 4..][..4].to_vec();
        // Both are under the app's line; only the lower one is on the baseline.
        assert_ne!(pixel(50, 71), pixel(50, 60));
    }

    #[test]
    fn a_scale_tops_out_at_one_two_or_five() {
        assert_eq!(
            [0.0, 1.0, 1.5, 24.0, 50.0, 51.0].map(|peak| ceiling(peak, 1.0)),
            [1.0, 1.0, 2.0, 50.0, 50.0, 100.0]
        );
    }

    #[test]
    fn under_ten_minutes_of_history_says_so() {
        assert_eq!(span_title(599), "Since Activity opened");
        assert_eq!(span_title(600), "Last 10 minutes");
    }

    fn pids(rows: &[Row]) -> Vec<u32> {
        rows.iter()
            .filter_map(|row| match row.pick {
                Pick::Process { pid, .. } => Some(pid),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_processes_are_the_apps_own_busiest_first() {
        let mut now = kiln(1);
        let mut other = now.apps[0].clone();
        other.id = KILN.replace("kiln", "lantern");
        other.processes = vec![process(5201, "lantern", 90.0, 1)];
        now.apps.push(other);
        assert_eq!(pids(Listed::default().of(&now, KILN)), [4117, 4101]);
    }

    #[test]
    fn a_program_of_the_background_has_its_processes_too() {
        let mut now = kiln(1);
        let id = "user.slice/user-1000.slice/session-1.scope#4101";
        now.apps[0].id = id.into();
        now.apps[0].desktop_id = None;
        assert_eq!(pids(Listed::default().of(&now, id)), [4117, 4101]);
    }

    #[test]
    fn the_processes_are_reordered_only_by_a_new_reading() {
        let two = |time: u64, a: f64, b: f64| {
            reading(time, vec![process(1, "a", a, 1), process(2, "b", b, 1)])
        };
        let mut listed = Listed::default();
        listed.of(&two(1, 40.0, 20.0), KILN);
        // 0.8 of the old and 0.2 of the new: a is 34, b is 32, however often the window looks.
        for _ in 0..3 {
            assert_eq!(pids(listed.of(&two(2, 10.0, 80.0), KILN)), [1, 2]);
        }
        assert_eq!(pids(listed.of(&two(3, 10.0, 80.0), KILN)), [2, 1]);
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_headings_keep_to_the_width_of_the_numbers_under_them() {
        gtk::init().expect("a display");
        let (_row, headings) = headings();
        for heading in headings {
            assert!(!heading.compute_expand(gtk::Orientation::Horizontal));
        }
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn an_app_that_quits_is_said_to_have_quit_and_done_leaves() {
        gtk::init().expect("a display");
        let left = Rc::new(Cell::new(0));
        let counted = left.clone();
        let details = Details::new(move || counted.set(counted.get() + 1));
        let mut state = State::default();
        state.receive(Event::Snapshot(Box::new(kiln(1))));
        details.open(&Pick::App(KILN.into()));
        details.update(&View::of(&state));
        assert!(details.body.is_visible() && !details.gone.is_visible());
        assert_eq!(details.name.label(), "Kiln");

        let mut without = kiln(2);
        without.apps.clear();
        state.receive(Event::Snapshot(Box::new(without)));
        details.update(&View::of(&state));
        assert!(details.gone.is_visible() && !details.body.is_visible());
        assert_eq!(details.gone.label(), "Kiln has already quit");
        assert_eq!(details.name.label(), "Kiln");

        details.done.emit_clicked();
        assert_eq!(left.get(), 1);
    }
}
