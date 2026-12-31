//! What Activity shows, worked out from a reading, with no GTK: the pages and their columns, the list's rows and their
//! order, the line on top and how numbers read. The words are the design's (`words.md`).

use std::cmp::Ordering;
use std::collections::HashMap;

use autark_common::stats::{
    App, CardUse, PART_NAMES, Pressure, Rate, Snapshot, is_desktop_part, is_launched_app,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    Processor,
    Memory,
    /// The graphics card, on a laptop that has one.
    Card,
    Energy,
    Disk,
    Network,
    Ports,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Column {
    Name,
    Processor,
    Memory,
    /// Of the laptop's memory.
    Share,
    Processes,
    /// Use of the graphics card.
    Card,
    CardMemory,
    Impact,
    Power,
    Read,
    Written,
    Received,
    Sent,
    Port,
    Protocol,
    Address,
}

/// What is picked in the list.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Pick {
    /// An app, by `App::id`.
    App(String),
    /// One process of an app: `start` tells it from a later process with the same pid.
    Process { app: String, pid: u32, start: u64 },
    /// The folded row of everything that is not an app.
    Background,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Apps,
    Background,
}

/// Why Quit and Force quit are off for a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    /// A part of Autark, Activity itself included.
    OwnPart,
    /// Started outside the launcher.
    Outside,
    /// The Background row.
    Group,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub pick: Pick,
    pub group: Group,
    pub name: String,
    pub desktop_id: Option<String>,
    /// `None` when Quit and Force quit are offered.
    pub off: Option<Off>,
    /// Share of the whole laptop's processor, 0 to 100.
    pub cpu: f64,
    pub memory: u64,
    /// Share of the laptop's memory, 0 to 100.
    pub share: f64,
    /// `None` when it can't be read.
    pub disk: Option<Rate>,
    pub watts: Option<f64>,
    /// `None` when it does not have the graphics card open.
    pub card: Option<CardUse>,
    /// Share of the power being used, or of the processor's work when power is not measured.
    pub impact: f64,
    /// How many processes are under it; 0 for a process's own row.
    pub processes: usize,
    /// Its processes, in the order of their pids.
    pub children: Vec<Row>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Plain,
    /// Amber: apps are waiting for memory.
    Tight,
    /// Red: memory is running low.
    Low,
}

/// The line on top of a page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub text: String,
    /// The quieter words beside it.
    pub note: Option<String>,
    /// The app it names, which selecting it picks.
    pub app: Option<Pick>,
    pub tone: Tone,
}

/// The list's order, which follows a running average so that a wobbling reading doesn't move a row every second.
#[derive(Default)]
pub struct Order {
    sorted: Option<(Column, bool)>,
    average: HashMap<Pick, f64>,
    last: Vec<Pick>,
}

impl Page {
    pub const ALL: [Page; 7] = [
        Page::Processor,
        Page::Memory,
        Page::Card,
        Page::Energy,
        Page::Disk,
        Page::Network,
        Page::Ports,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Processor => "Processor",
            Page::Memory => "Memory",
            Page::Card => "Graphics card",
            Page::Energy => "Energy",
            Page::Disk => "Disk",
            Page::Network => "Network",
            Page::Ports => "Ports",
        }
    }

    /// The pages the sidebar lists, on a laptop with a graphics card or without one.
    pub fn listed(card: bool) -> &'static [Page] {
        const WITHOUT: [Page; 6] = [
            Page::Processor,
            Page::Memory,
            Page::Energy,
            Page::Disk,
            Page::Network,
            Page::Ports,
        ];
        if card { &Page::ALL } else { &WITHOUT }
    }

    /// [`Page::columns`] for this reading: the Processor page has the card's beside the processor's on a laptop with
    /// one.
    pub fn columns_for(self, snapshot: &Snapshot) -> &'static [Column] {
        use Column::*;
        match self {
            Page::Processor if snapshot.card.is_some() => {
                &[Processor, Card, Memory, Power, Processes]
            }
            _ => self.columns(),
        }
    }

    /// The columns after the name. The first is the one the page is sorted by until a heading is clicked.
    pub fn columns(self) -> &'static [Column] {
        use Column::*;
        match self {
            Page::Processor => &[Processor, Memory, Power, Processes],
            Page::Memory => &[Memory, Share, Processor, Processes],
            Page::Card => &[Card, CardMemory, Processor, Memory],
            Page::Energy => &[Impact, Power, Processor, Memory],
            Page::Disk => &[Read, Written, Processor, Memory],
            Page::Network => &[Received, Sent],
            Page::Ports => &[Port, Protocol, Address],
        }
    }
}

impl Column {
    pub fn title(self) -> &'static str {
        match self {
            Column::Name => "App",
            Column::Processor => "Processor",
            Column::Memory => "Memory",
            Column::Share => "Share",
            Column::Processes => "Processes",
            Column::Card => "Graphics card",
            Column::CardMemory => "Card memory",
            Column::Impact => "Energy impact",
            Column::Power => "Power",
            Column::Read => "Read",
            Column::Written => "Written",
            Column::Received => "Received",
            Column::Sent => "Sent",
            Column::Port => "Port",
            Column::Protocol => "Protocol",
            Column::Address => "Address",
        }
    }
}

impl Row {
    /// What the row shows in a column of the app list. The columns of Network and Ports are not an app's.
    pub fn cell(&self, column: Column) -> String {
        let disk = |figure: fn(Rate) -> u64| {
            self.disk
                .map_or_else(|| "—".to_owned(), |disk| rate(figure(disk) as f64))
        };
        match column {
            Column::Name => self.name.clone(),
            Column::Processor => percent(self.cpu),
            Column::Memory => memory(self.memory),
            Column::Share => format!("{:.0}%", self.share),
            Column::Processes if self.processes == 0 => String::new(),
            Column::Processes => self.processes.to_string(),
            // Empty: not on the card. "Idle": it has the card open and is not using it.
            Column::Card => self.card.map_or_else(String::new, |card| match card.busy {
                Some(busy) if busy > 0.0 => percent(busy),
                Some(_) => "Idle".to_owned(),
                None => "—".to_owned(),
            }),
            Column::CardMemory => self.card.map_or_else(String::new, |card| {
                card.memory.map_or_else(|| "—".to_owned(), memory)
            }),
            Column::Impact => format!("{:.1}", self.impact),
            Column::Power => watts(self.watts),
            Column::Read => disk(|disk| disk.read),
            Column::Written => disk(|disk| disk.write),
            Column::Received | Column::Sent | Column::Port | Column::Protocol | Column::Address => {
                String::new()
            }
        }
    }

    /// The number the row is sorted by. What can't be read sorts below nothing.
    fn value(&self, column: Column) -> f64 {
        match column {
            Column::Processor => self.cpu,
            Column::Memory | Column::Share => self.memory as f64,
            Column::Processes => self.processes as f64,
            Column::Card => self.card.map_or(-1.0, |card| card.busy.unwrap_or(0.0)),
            Column::CardMemory => self
                .card
                .map_or(-1.0, |card| card.memory.unwrap_or(0) as f64),
            Column::Impact => self.impact,
            Column::Power => self.watts.unwrap_or(-1.0),
            Column::Read => self.disk.map_or(-1.0, |disk| disk.read as f64),
            Column::Written => self.disk.map_or(-1.0, |disk| disk.write as f64),
            Column::Name
            | Column::Received
            | Column::Sent
            | Column::Port
            | Column::Protocol
            | Column::Address => 0.0,
        }
    }
}

/// A share of the processor: whole percent, "<1%" under one, nothing at zero.
pub fn percent(share: f64) -> String {
    if share <= 0.0 {
        String::new()
    } else if share < 1.0 {
        "<1%".to_owned()
    } else {
        format!("{share:.0}%")
    }
}

/// "9.6 GB", or "300 MB" under a gigabyte.
pub fn memory(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= 999.5e6 {
        format!("{:.1} GB", bytes / 1e9)
    } else {
        format!("{:.0} MB", bytes / 1e6)
    }
}

/// "42 MB/s", "1.2 MB/s", "80 KB/s"; nothing at zero.
pub fn rate(bytes_per_second: f64) -> String {
    if bytes_per_second >= 999.5e3 {
        let megabytes = bytes_per_second / 1e6;
        let figure = if megabytes < 9.95 {
            format!("{megabytes:.1}")
        } else {
            format!("{megabytes:.0}")
        };
        format!("{} MB/s", figure.strip_suffix(".0").unwrap_or(&figure))
    } else if bytes_per_second >= 500.0 {
        format!("{:.0} KB/s", bytes_per_second / 1e3)
    } else {
        String::new()
    }
}

/// "24.0 W", or "—" when power is not measured.
pub fn watts(watts: Option<f64>) -> String {
    watts.map_or_else(|| "—".to_owned(), |watts| format!("{watts:.1} W"))
}

/// A page's figure in the sidebar. `ports` is how many listen, once that has been read.
pub fn figure(page: Page, snapshot: &Snapshot, ports: Option<usize>) -> String {
    match page {
        Page::Processor => format!("{:.0}%", snapshot.cpu.total),
        Page::Memory => format!("{:.1} GB", snapshot.memory.used as f64 / 1e9),
        Page::Card => match &snapshot.card {
            None => String::new(),
            Some(card) if !card.awake => "Asleep".to_owned(),
            Some(card) => card
                .busy
                .map_or_else(|| "—".to_owned(), |busy| format!("{busy:.0}%")),
        },
        Page::Energy => watts(snapshot.power.as_ref().map(|power| power.watts)),
        Page::Disk => rate((snapshot.disk.read + snapshot.disk.write) as f64),
        Page::Network => rate((snapshot.network.read + snapshot.network.write) as f64),
        Page::Ports => ports.map_or_else(String::new, |ports| ports.to_string()),
    }
}

/// Whether an app of the reading has a row of its own: one that was launched, or a program of the login session with a
/// desktop file (a part of the desktop has none). Everything else is in the Background row.
fn listed(app: &App) -> bool {
    is_launched_app(&app.id) || (app.id.contains('#') && app.desktop_id.is_some())
}

/// Whether an app of the reading is Autark's own.
fn own_part(app: &App) -> bool {
    is_desktop_part(&app.id)
        || PART_NAMES.iter().any(|&(_, name)| name == app.name)
        || app
            .id
            .rsplit('/')
            .next()
            .is_some_and(|unit| unit.starts_with("autark-"))
}

/// The list's rows: the apps in the reading's order, then the Background row.
pub fn rows(snapshot: &Snapshot) -> Vec<Row> {
    let cores = snapshot.cpu.cores.len().max(1) as f64;
    let total_memory = snapshot.memory.total.max(1) as f64;
    let total_cpu: f64 = snapshot.apps.iter().map(|app| app.cpu).sum();
    let impact = |watts: Option<f64>, cpu: f64| match (&snapshot.power, watts) {
        (Some(power), Some(watts)) if power.watts > 0.0 => watts / power.watts * 100.0,
        _ if total_cpu > 0.0 => cpu / total_cpu * 100.0,
        _ => 0.0,
    };
    let row = |app: &App, off: Option<Off>| {
        let mut children: Vec<Row> = app
            .processes
            .iter()
            .map(|process| {
                Row {
                    pick: Pick::Process {
                        app: app.id.clone(),
                        pid: process.pid,
                        start: process.start,
                    },
                    group: Group::Apps,
                    name: process.name.clone(),
                    desktop_id: None,
                    off,
                    cpu: process.cpu / cores,
                    memory: process.memory,
                    share: process.memory as f64 * 100.0 / total_memory,
                    disk: Some(Rate::default()),
                    watts: process.watts,
                    card: process.card,
                    impact: impact(process.watts, process.cpu),
                    processes: 0,
                    children: Vec::new(),
                }
            })
            .collect();
        children.sort_by(|a, b| a.pick.cmp(&b.pick));
        Row {
            pick: Pick::App(app.id.clone()),
            group: Group::Apps,
            name: app.name.clone(),
            desktop_id: app.desktop_id.clone(),
            off,
            cpu: app.cpu / cores,
            memory: app.memory,
            share: app.memory as f64 * 100.0 / total_memory,
            disk: (!app.disk_unknown).then_some(app.disk),
            watts: app.watts,
            card: app.card,
            impact: impact(app.watts, app.cpu),
            processes: app.processes.len(),
            children,
        }
    };
    let me = std::process::id();
    let mut rows: Vec<Row> = snapshot
        .apps
        .iter()
        .filter(|app| listed(app))
        .map(|app| {
            let off = if app.processes.iter().any(|process| process.pid == me) {
                Some(Off::OwnPart)
            } else if is_launched_app(&app.id)
                && !app.cgroups.is_empty()
                && app.cgroups.iter().all(|cgroup| is_launched_app(cgroup))
            {
                None
            } else {
                Some(Off::Outside)
            };
            row(app, off)
        })
        .collect();
    let rest: Vec<Row> = snapshot
        .apps
        .iter()
        .filter(|app| !listed(app))
        .map(|app| {
            let off = if own_part(app) {
                Off::OwnPart
            } else {
                Off::Outside
            };
            row(app, Some(off))
        })
        .collect();
    if rest.is_empty() {
        return rows;
    }
    let disk = rest
        .iter()
        .filter_map(|row| row.disk)
        .reduce(|sum, disk| Rate {
            read: sum.read + disk.read,
            write: sum.write + disk.write,
        });
    let mut background = Row {
        pick: Pick::Background,
        group: Group::Background,
        name: "Background".to_owned(),
        desktop_id: None,
        off: Some(Off::Group),
        cpu: rest.iter().map(|row| row.cpu).sum(),
        memory: rest.iter().map(|row| row.memory).sum(),
        share: rest.iter().map(|row| row.share).sum(),
        disk,
        watts: rest
            .iter()
            .filter_map(|row| row.watts)
            .reduce(|sum, watts| sum + watts),
        card: rest
            .iter()
            .filter_map(|row| row.card)
            .reduce(|sum, card| CardUse {
                busy: sum
                    .busy
                    .into_iter()
                    .chain(card.busy)
                    .reduce(|a, b| (a + b).min(100.0)),
                memory: sum
                    .memory
                    .into_iter()
                    .chain(card.memory)
                    .reduce(|a, b| a + b),
            }),
        impact: rest.iter().map(|row| row.impact).sum(),
        processes: rest.iter().map(|row| row.processes).sum(),
        children: Vec::new(),
    };
    background.children = rest.into_iter().flat_map(|row| row.children).collect();
    background
        .children
        .sort_by_key(|process| match process.pick {
            Pick::Process { pid, .. } => pid,
            _ => 0,
        });
    rows.push(background);
    rows
}

impl Order {
    /// `rows` sorted by `column`, Background last. With `hold` (the pointer is on the list) the rows keep the places
    /// they had and new ones go last, unless the sorting itself was changed.
    pub fn arrange(
        &mut self,
        rows: Vec<Row>,
        column: Column,
        descending: bool,
        hold: bool,
    ) -> Vec<Row> {
        if self.sorted.is_none_or(|(sorted, _)| sorted != column) {
            self.average.clear();
        }
        let resorted = self.sorted != Some((column, descending));
        self.sorted = Some((column, descending));
        self.average = rows
            .iter()
            .map(|row| {
                let now = row.value(column);
                let average = self
                    .average
                    .get(&row.pick)
                    .map_or(now, |before| before * 0.8 + now * 0.2);
                (row.pick.clone(), average)
            })
            .collect();
        let (mut apps, background): (Vec<Row>, Vec<Row>) =
            rows.into_iter().partition(|row| row.group == Group::Apps);
        let name = |a: &Row, b: &Row| a.name.to_lowercase().cmp(&b.name.to_lowercase());
        let by_column = |a: &Row, b: &Row| {
            let order = match column {
                Column::Name => name(a, b),
                _ => self.average[&a.pick].total_cmp(&self.average[&b.pick]),
            };
            let order = if descending { order.reverse() } else { order };
            order
                .then_with(|| name(a, b))
                .then_with(|| a.pick.cmp(&b.pick))
        };
        if hold && !resorted {
            let place = |row: &Row| {
                self.last
                    .iter()
                    .position(|pick| *pick == row.pick)
                    .unwrap_or(usize::MAX)
            };
            apps.sort_by(|a, b| place(a).cmp(&place(b)).then_with(|| by_column(a, b)));
        } else {
            apps.sort_by(by_column);
        }
        self.last = apps.iter().map(|row| row.pick.clone()).collect();
        apps.extend(background);
        apps
    }
}

/// The temperature alert's own default (`autark-stats`, `alerts::Config`).
const HOT_AT: f64 = 90.0;

fn most(rows: &[Row], figure: impl Fn(&Row) -> f64) -> Option<&Row> {
    rows.iter()
        .filter(|row| row.group == Group::Apps)
        .max_by(|a, b| figure(a).partial_cmp(&figure(b)).unwrap_or(Ordering::Equal))
}

/// The line on top of a page: the first that is true. Network and Ports have none. It is worked out from the whole
/// reading, so a search never changes it; `picked` matters only to the Energy page's saving line.
pub fn first_line(page: Page, snapshot: &Snapshot, picked: Option<&Pick>) -> Option<Line> {
    let rows = rows(snapshot);
    let pressure = snapshot.memory.pressure;
    let on_battery = snapshot
        .battery
        .as_ref()
        .is_some_and(|battery| battery.status == "Discharging");
    let power = snapshot.power.as_ref().map(|power| power.watts);
    let busiest = most(&rows, |row| row.cpu);
    let biggest = most(&rows, |row| row.memory as f64);
    let hungriest = most(&rows, |row| row.watts.unwrap_or(0.0));
    // Whether an app takes over a fifth of the power being used.
    let drains = |row: &Row| {
        power
            .zip(row.watts)
            .is_some_and(|(power, watts)| watts > power * 0.2)
    };
    let line = |text: String, app: Option<&Row>| Line {
        text,
        app: app.map(|row| row.pick.clone()),
        ..Line::default()
    };
    let calm = || line("Nothing stands out right now".to_owned(), None);
    let short_of_memory = || {
        let (start, tone) = match pressure {
            Pressure::Normal => return None,
            Pressure::Tight => ("Memory is tight", Tone::Tight),
            Pressure::Low => ("Memory is running low", Tone::Low),
        };
        let app = biggest?;
        Some(Line {
            tone,
            ..line(
                format!("{start}. {} is using the most.", app.name),
                Some(app),
            )
        })
    };
    Some(match page {
        Page::Processor => {
            // words.md also has a `top-both` line (busiest app and short memory in one). The picture of this page
            // shows the busiest app alone while memory is tight, and the picture wins.
            if let Some(app) = busiest.filter(|row| row.cpu > 50.0) {
                line(
                    format!("{} is using most of the processor", app.name),
                    Some(app),
                )
            } else if let Some(short) = short_of_memory() {
                short
            } else if let Some(app) = hungriest.filter(|row| on_battery && drains(row)) {
                let text = format!(
                    "{} is using the most power. Quitting it saves about {}.",
                    app.name,
                    watts(app.watts)
                );
                line(text, Some(app))
            } else if snapshot.cpu.temperature.is_some_and(|t| t >= HOT_AT) {
                line("The processor is running hot".to_owned(), None)
            } else if snapshot.cpu.total >= 85.0 {
                line(
                    "Several apps are keeping the processor busy".to_owned(),
                    None,
                )
            } else {
                calm()
            }
        }
        Page::Memory => {
            let note = match pressure {
                Pressure::Normal => "Apps have the memory they need.",
                Pressure::Tight => "Apps are starting to wait for memory.",
                Pressure::Low => "Apps are slowing down. Quit one to free memory.",
            };
            let with_note = |line: Line| Line {
                note: Some(note.to_owned()),
                ..line
            };
            if let Some(short) = short_of_memory() {
                with_note(short)
            } else if let Some(app) = biggest.filter(|row| row.memory > snapshot.memory.used / 2) {
                line(
                    format!("{} is using most of the memory", app.name),
                    Some(app),
                )
            } else {
                let state = match pressure {
                    Pressure::Normal => "Memory: normal",
                    Pressure::Tight => "Memory: tight",
                    Pressure::Low => "Memory: running low",
                };
                with_note(line(state.to_owned(), None))
            }
        }
        Page::Card => {
            let card = snapshot.card.as_ref()?;
            if !card.awake {
                return Some(Line {
                    note: Some("It wakes when an app needs it.".to_owned()),
                    ..line("The graphics card is asleep".to_owned(), None)
                });
            }
            // Over half of what the card is doing.
            let in_all = card.busy.unwrap_or(0.0);
            let use_of = |row: &Row| row.card.and_then(|card| card.busy).unwrap_or(0.0);
            let top = most(&rows, use_of)
                .filter(|row| in_all > 0.0 && use_of(row) > in_all / 2.0)
                .map_or_else(
                    || line("Nothing stands out on the graphics card".to_owned(), None),
                    |app| {
                        let text = format!("{} is using most of the graphics card", app.name);
                        line(text, Some(app))
                    },
                );
            Line {
                note: card
                    .memory_used
                    .zip(card.memory_total)
                    .map(|(used, total)| {
                        format!("{} of {} card memory used", memory(used), memory(total))
                    }),
                ..top
            }
        }
        Page::Disk => {
            let both = |row: &Row| row.disk.map_or(0, |disk| disk.read + disk.write);
            let total = snapshot.disk.read + snapshot.disk.write;
            match most(&rows, |row| both(row) as f64).filter(|row| both(row) > total / 2) {
                Some(app) => line(format!("{} is using most of the disk", app.name), Some(app)),
                None => calm(),
            }
        }
        Page::Energy => {
            let picked = picked.and_then(|pick| {
                let app = match pick {
                    Pick::App(app) | Pick::Process { app, .. } => app,
                    Pick::Background => return None,
                };
                rows.iter()
                    .find(|row| matches!(&row.pick, Pick::App(id) if id == app))
            });
            let measured = hungriest.is_some_and(|row| power.is_some() && row.watts.is_some());
            if !measured && let Some(app) = picked.or(busiest) {
                let text = format!("{} is using {:.0}% of the processor", app.name, app.cpu);
                line(text, Some(app))
            } else if let Some(app) = picked.or(hungriest.filter(|row| drains(row))) {
                let text = format!("{} is using {:.0}% of the power", app.name, app.impact);
                Line {
                    note: drains(app)
                        .then(|| format!("Quitting it saves about {}", watts(app.watts))),
                    ..line(text, Some(app))
                }
            } else if on_battery {
                line("Nothing is draining the battery".to_owned(), None)
            } else {
                line("Nothing is using much power".to_owned(), None)
            }
        }
        Page::Network | Page::Ports => return None,
    })
}

#[cfg(test)]
mod tests {
    use autark_common::stats::{Battery, Card, CardUse, Cpu, Memory, Power, Process};

    use super::*;

    const GB: u64 = 1_000_000_000;
    const MB: u64 = 1_000_000;

    fn scope(name: &str) -> String {
        format!(
            "user.slice/user-1000.slice/user@1000.service/app.slice/app-autark-{name}-0a1b2c3d.scope"
        )
    }

    fn app(name: &str, share: f64, memory: u64, watts: f64) -> App {
        let id = scope(&name.to_lowercase());
        App {
            cgroups: vec![id.clone()],
            id,
            name: name.into(),
            desktop_id: Some(format!("{}.desktop", name.to_lowercase())),
            cpu: share * 12.0,
            memory,
            watts: Some(watts),
            processes: vec![Process {
                pid: 9_000_001,
                name: name.to_lowercase(),
                cpu: share * 12.0,
                memory,
                start: 7,
                card: None,
                watts: Some(watts),
            }],
            ..App::default()
        }
    }

    /// The design's sample laptop, in short.
    fn laptop() -> Snapshot {
        let mut kiln = app("Kiln", 71.0, 9_600 * MB, 24.0);
        kiln.disk = Rate {
            read: 42 * MB,
            write: 8 * MB,
        };
        kiln.processes = vec![
            Process {
                pid: 9_000_102,
                name: "kiln-worker".into(),
                cpu: 68.0 * 12.0,
                memory: 9 * GB,
                start: 8,
                card: None,
                watts: Some(23.0),
            },
            Process {
                pid: 9_000_101,
                name: "kiln".into(),
                cpu: 3.0 * 12.0,
                memory: 600 * MB,
                start: 7,
                card: None,
                watts: Some(1.0),
            },
        ];
        let service = App {
            id: "user.slice/user-1000.slice/user@1000.service/app.slice/pipewire.service".into(),
            cgroups: vec![
                "user.slice/user-1000.slice/user@1000.service/app.slice/pipewire.service".into(),
            ],
            desktop_id: None,
            ..app("pipewire", 2.0, 2_000 * MB, 1.0)
        };
        let bar = App {
            id: "user.slice/user-1000.slice/user@1000.service/app.slice/autark-bar.service".into(),
            desktop_id: None,
            ..app("Menu bar", 1.0, 200 * MB, 0.1)
        };
        Snapshot {
            cpu: Cpu {
                total: 92.0,
                cores: vec![90.0; 12],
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
                ..Battery::default()
            }),
            apps: vec![
                kiln,
                app("Lantern", 8.0, 5_400 * MB, 3.1),
                app("Notes", 0.0, 200 * MB, 0.1),
                service,
                bar,
            ],
            ..Snapshot::default()
        }
    }

    fn names(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|row| row.name.as_str()).collect()
    }

    #[test]
    fn pages_have_the_pictures_columns() {
        let columns = |page: Page| {
            page.columns()
                .iter()
                .map(|column| column.title())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            Page::ALL.map(Page::title),
            [
                "Processor",
                "Memory",
                "Graphics card",
                "Energy",
                "Disk",
                "Network",
                "Ports"
            ]
        );
        assert_eq!(
            columns(Page::Card),
            ["Graphics card", "Card memory", "Processor", "Memory"]
        );
        assert_eq!(
            columns(Page::Processor),
            ["Processor", "Memory", "Power", "Processes"]
        );
        assert_eq!(
            columns(Page::Memory),
            ["Memory", "Share", "Processor", "Processes"]
        );
        assert_eq!(
            columns(Page::Energy),
            ["Energy impact", "Power", "Processor", "Memory"]
        );
        assert_eq!(
            columns(Page::Disk),
            ["Read", "Written", "Processor", "Memory"]
        );
        assert_eq!(columns(Page::Network), ["Received", "Sent"]);
        assert_eq!(columns(Page::Ports), ["Port", "Protocol", "Address"]);
        assert_eq!(Column::Name.title(), "App");
    }

    fn on_card(busy: f64, memory: u64) -> Option<CardUse> {
        Some(CardUse {
            busy: Some(busy),
            memory: Some(memory),
        })
    }

    /// The laptop with a card: Kiln at work on it, Lantern a little, and one of the background's programs idle.
    fn laptop_with_a_card() -> Snapshot {
        let mut laptop = laptop();
        laptop.card = Some(Card {
            awake: true,
            busy: Some(72.0),
            memory_used: Some(2_600 * MB),
            memory_total: Some(4_000 * MB),
            watts: Some(12.0),
        });
        laptop.apps[0].card = on_card(64.0, 2_100 * MB);
        // `kiln`, not its worker.
        laptop.apps[0].processes[1].card = on_card(64.0, 2_100 * MB);
        laptop.apps[1].card = on_card(6.0, 300 * MB);
        laptop.apps[3].card = on_card(0.0, 30 * MB);
        laptop
    }

    /// The same with the card asleep: who has it open is known, and nothing else.
    fn laptop_with_a_sleeping_card() -> Snapshot {
        let mut laptop = laptop_with_a_card();
        laptop.card = Some(Card::default());
        let asleep = |card: &mut Option<CardUse>| {
            if let Some(used) = card {
                (used.busy, used.memory) = (Some(0.0), None);
            }
        };
        for app in &mut laptop.apps {
            asleep(&mut app.card);
            for process in &mut app.processes {
                asleep(&mut process.card);
            }
        }
        laptop
    }

    /// The names and card cells of the rows.
    fn card_cells(rows: &[Row]) -> Vec<(&str, String, String)> {
        rows.iter()
            .map(|row| {
                let cell = |column| row.cell(column);
                (
                    row.name.as_str(),
                    cell(Column::Card),
                    cell(Column::CardMemory),
                )
            })
            .collect()
    }

    fn cells<'a>(rows: &[(&'a str, &str, &str)]) -> Vec<(&'a str, String, String)> {
        rows.iter()
            .map(|&(name, busy, memory)| (name, busy.to_owned(), memory.to_owned()))
            .collect()
    }

    #[test]
    fn the_card_column_says_a_figure_idle_or_nothing() {
        let list = rows(&laptop_with_a_card());
        assert_eq!(
            card_cells(&list),
            cells(&[
                ("Kiln", "64%", "2.1 GB"),
                ("Lantern", "6%", "300 MB"),
                ("Notes", "", ""),
                ("Background", "Idle", "30 MB"),
            ])
        );
        let processes: Vec<_> = card_cells(&list[0].children);
        assert_eq!(
            processes,
            cells(&[("kiln", "64%", "2.1 GB"), ("kiln-worker", "", "")])
        );
        // A card that did not say, which is not the same as idle.
        let mut mute = laptop_with_a_card();
        mute.apps[0].card = Some(CardUse::default());
        assert_eq!(
            card_cells(&rows(&mute))[0],
            ("Kiln", "—".into(), "—".into())
        );
        assert_eq!(
            card_cells(&rows(&laptop_with_a_sleeping_card()))[..3],
            cells(&[
                ("Kiln", "Idle", "—"),
                ("Lantern", "Idle", "—"),
                ("Notes", "", ""),
            ])
        );
    }

    #[test]
    fn a_laptop_without_the_card_has_no_page_line_or_column_for_it() {
        let without = laptop();
        assert!(!Page::listed(false).contains(&Page::Card));
        assert_eq!(Page::listed(true), Page::ALL);
        assert_eq!(Page::listed(false).len(), Page::ALL.len() - 1);
        assert_eq!(
            Page::Processor.columns_for(&without),
            Page::Processor.columns()
        );
        assert_eq!(first_line(Page::Card, &without, None), None);
        let with = laptop_with_a_card();
        assert_eq!(
            Page::Processor.columns_for(&with),
            [
                Column::Processor,
                Column::Card,
                Column::Memory,
                Column::Power,
                Column::Processes
            ]
        );
        assert_eq!(Page::Memory.columns_for(&with), Page::Memory.columns());
    }

    #[test]
    fn the_cards_figure_and_line() {
        let mut laptop = laptop_with_a_card();
        assert_eq!(figure(Page::Card, &laptop, None), "72%");
        let top = line(Page::Card, &laptop);
        assert_eq!(top.text, "Kiln is using most of the graphics card");
        assert_eq!(top.app, Some(Pick::App(scope("kiln"))));
        assert_eq!(
            top.note.as_deref(),
            Some("2.6 GB of 4.0 GB card memory used")
        );
        // Not over half of what the card is doing.
        laptop.apps[0].card = on_card(36.0, 2_100 * MB);
        let calm = line(Page::Card, &laptop);
        assert_eq!(calm.text, "Nothing stands out on the graphics card");
        assert_eq!(calm.app, None);

        let asleep = laptop_with_a_sleeping_card();
        assert_eq!(figure(Page::Card, &asleep, None), "Asleep");
        let top = line(Page::Card, &asleep);
        assert_eq!(top.text, "The graphics card is asleep");
        assert_eq!(top.note.as_deref(), Some("It wakes when an app needs it."));
    }

    #[test]
    fn the_card_column_sorts_those_off_the_card_last() {
        let list = Order::default().arrange(rows(&laptop_with_a_card()), Column::Card, true, false);
        assert_eq!(names(&list), ["Kiln", "Lantern", "Notes", "Background"]);
        let mut idle = laptop_with_a_card();
        idle.apps[2].card = on_card(0.0, 80 * MB);
        idle.apps[1].card = None;
        let list = Order::default().arrange(rows(&idle), Column::Card, true, false);
        assert_eq!(names(&list), ["Kiln", "Notes", "Lantern", "Background"]);
    }

    #[test]
    fn numbers_read_as_the_words_have_them() {
        assert_eq!([0.0, 0.4, 1.0, 71.2].map(percent), ["", "<1%", "1%", "71%"]);
        assert_eq!(
            [300 * MB, 9_600 * MB, 25 * GB, 999_700_000].map(memory),
            ["300 MB", "9.6 GB", "25.0 GB", "1.0 GB"]
        );
        assert_eq!(
            [0.0, 200.0, 80e3, 1.2e6, 2e6, 42e6, 999_700.0].map(rate),
            ["", "", "80 KB/s", "1.2 MB/s", "2 MB/s", "42 MB/s", "1 MB/s"]
        );
        assert_eq!(watts(Some(24.0)), "24.0 W");
        assert_eq!(watts(None), "—");
    }

    #[test]
    fn the_sidebar_adds_both_ways_of_disk_and_network() {
        let laptop = laptop();
        assert_eq!(
            Page::ALL.map(|page| figure(page, &laptop, Some(4))),
            ["92%", "21.4 GB", "", "36.0 W", "53 MB/s", "1.3 MB/s", "4"]
        );
        assert_eq!(figure(Page::Ports, &laptop, None), "");
    }

    #[test]
    fn apps_have_rows_and_the_rest_is_folded_into_one() {
        let rows = rows(&laptop());
        assert_eq!(names(&rows), ["Kiln", "Lantern", "Notes", "Background"]);
        let kiln = &rows[0];
        assert_eq!(kiln.pick, Pick::App(scope("kiln")));
        assert_eq!((kiln.group, kiln.off), (Group::Apps, None));
        let cells = |row: &Row, page: Page| {
            page.columns()
                .iter()
                .map(|&column| row.cell(column))
                .collect::<Vec<_>>()
        };
        // A share of the laptop, not of one core.
        assert_eq!(
            cells(kiln, Page::Processor),
            ["71%", "9.6 GB", "24.0 W", "2"]
        );
        assert_eq!(cells(kiln, Page::Memory)[1], "38%");
        assert_eq!(cells(kiln, Page::Energy)[0], "66.7");
        assert_eq!(cells(kiln, Page::Disk)[..2], ["42 MB/s", "8 MB/s"]);
        // Its processes, in the order of their pids, each with its part of the watts.
        assert_eq!(names(&kiln.children), ["kiln", "kiln-worker"]);
        assert_eq!(
            kiln.children[0].pick,
            Pick::Process {
                app: scope("kiln"),
                pid: 9_000_101,
                start: 7
            }
        );
        assert_eq!(
            cells(&kiln.children[0], Page::Processor),
            ["3%", "600 MB", "1.0 W", ""]
        );
        assert_eq!(cells(&kiln.children[0], Page::Disk)[..2], ["", ""]);
        let background = &rows[3];
        assert_eq!(background.pick, Pick::Background);
        assert_eq!(
            (background.group, background.off),
            (Group::Background, Some(Off::Group))
        );
        assert_eq!(
            cells(background, Page::Processor),
            ["3%", "2.2 GB", "1.1 W", "2"]
        );
        assert_eq!(background.children.len(), 2);
    }

    #[test]
    fn a_process_shows_the_watts_the_reading_gives_it() {
        let mut laptop = laptop();
        // The one that does little with the processor draws the most: it is the one on the card.
        laptop.apps[0].processes[0].watts = Some(4.0);
        laptop.apps[0].processes[1].watts = Some(20.0);
        let rows = rows(&laptop);
        let shown: Vec<(String, String)> = rows[0]
            .children
            .iter()
            .map(|row| (row.cell(Column::Power), row.cell(Column::Impact)))
            .collect();
        assert_eq!(
            shown,
            [
                ("20.0 W".into(), "55.6".into()),
                ("4.0 W".into(), "11.1".into())
            ]
        );
    }

    #[test]
    fn disk_that_cannot_be_read_shows_a_dash() {
        let mut laptop = laptop();
        laptop.apps[1].disk_unknown = true;
        let rows = rows(&laptop);
        assert_eq!(rows[1].cell(Column::Read), "—");
        assert_eq!(rows[2].cell(Column::Read), "");
    }

    #[test]
    fn only_launched_apps_are_offered() {
        let mut laptop = laptop();
        let session = |pid: u32, name: &str, desktop: Option<&str>| App {
            id: format!("user.slice/user-1000.slice/session-1.scope#{pid}"),
            cgroups: Vec::new(),
            desktop_id: desktop.map(str::to_owned),
            ..app(name, 1.0, MB, 0.0)
        };
        laptop
            .apps
            .push(session(50, "Files", Some("autark-files.desktop")));
        laptop.apps.push(session(60, "tmux", None));
        let mut this = app("Activity", 1.0, MB, 0.0);
        this.processes[0].pid = std::process::id();
        laptop.apps.push(this);
        let rows = rows(&laptop);
        assert_eq!(
            names(&rows),
            [
                "Kiln",
                "Lantern",
                "Notes",
                "Files",
                "Activity",
                "Background"
            ]
        );
        assert_eq!(rows[3].off, Some(Off::Outside));
        assert_eq!(rows[3].children[0].off, Some(Off::Outside));
        assert_eq!(rows[4].off, Some(Off::OwnPart));
        let background = &rows[5];
        let off = |name: &str| {
            background
                .children
                .iter()
                .find(|process| process.name == name)
                .map(|process| process.off)
        };
        assert_eq!(off("menu bar"), Some(Some(Off::OwnPart)));
        assert_eq!(off("pipewire"), Some(Some(Off::Outside)));
        assert_eq!(off("tmux"), Some(Some(Off::Outside)));
    }

    #[test]
    fn an_app_is_offered_only_with_launched_cgroups_to_end() {
        let mut laptop = laptop();
        laptop.apps[0].cgroups = Vec::new();
        laptop.apps[1]
            .cgroups
            .push("user.slice/user-1000.slice/user@1000.service/app.slice/pipewire.service".into());
        let rows = rows(&laptop);
        assert_eq!(rows[0].off, Some(Off::Outside));
        assert_eq!(rows[1].off, Some(Off::Outside));
        assert_eq!(rows[2].off, None);
    }

    fn some(pairs: &[(&str, f64)]) -> Vec<Row> {
        let mut snapshot = laptop();
        snapshot.apps = pairs
            .iter()
            .map(|&(name, share)| app(name, share, MB, 0.0))
            .collect();
        snapshot.apps.push(App {
            desktop_id: None,
            id: "user.slice/user-1000.slice/user@1000.service/app.slice/x.service".into(),
            ..app("x", 50.0, MB, 0.0)
        });
        rows(&snapshot)
    }

    #[test]
    fn any_column_sorts_both_ways_with_background_last() {
        let pairs = [("b", 5.0), ("c", 9.0), ("a", 5.0)];
        let mut order = Order::default();
        let sorted = order.arrange(some(&pairs), Column::Processor, true, false);
        assert_eq!(names(&sorted), ["c", "a", "b", "Background"]);
        let sorted = order.arrange(some(&pairs), Column::Processor, false, false);
        assert_eq!(names(&sorted), ["a", "b", "c", "Background"]);
        let sorted = order.arrange(some(&pairs), Column::Name, false, false);
        assert_eq!(names(&sorted), ["a", "b", "c", "Background"]);
        let sorted = order.arrange(some(&pairs), Column::Name, true, false);
        assert_eq!(names(&sorted), ["c", "b", "a", "Background"]);
    }

    #[test]
    fn one_wobble_does_not_move_a_row() {
        let mut order = Order::default();
        order.arrange(
            some(&[("a", 40.0), ("b", 20.0)]),
            Column::Processor,
            true,
            false,
        );
        // 0.8 of the old and 0.2 of the new: a is 34, b is 32.
        let sorted = order.arrange(
            some(&[("a", 10.0), ("b", 80.0)]),
            Column::Processor,
            true,
            false,
        );
        assert_eq!(names(&sorted)[..2], ["a", "b"]);
        let sorted = order.arrange(
            some(&[("a", 10.0), ("b", 80.0)]),
            Column::Processor,
            true,
            false,
        );
        assert_eq!(names(&sorted)[..2], ["b", "a"]);
    }

    #[test]
    fn the_order_holds_under_the_pointer() {
        let mut order = Order::default();
        order.arrange(
            some(&[("a", 30.0), ("b", 20.0), ("c", 10.0)]),
            Column::Processor,
            true,
            false,
        );
        let sorted = order.arrange(
            some(&[("b", 99.0), ("new", 98.0), ("c", 97.0)]),
            Column::Processor,
            true,
            true,
        );
        assert_eq!(names(&sorted), ["b", "c", "new", "Background"]);
        // A click on a heading is asked for, pointer or not.
        let sorted = order.arrange(
            some(&[("b", 99.0), ("new", 98.0), ("c", 97.0)]),
            Column::Processor,
            false,
            true,
        );
        assert_eq!(names(&sorted), ["c", "b", "new", "Background"]);
    }

    fn line(page: Page, snapshot: &Snapshot) -> Line {
        first_line(page, snapshot, None).expect("a line")
    }

    #[test]
    fn the_line_on_top_is_the_first_that_is_true() {
        let mut laptop = laptop();
        let top = line(Page::Processor, &laptop);
        assert_eq!(top.text, "Kiln is using most of the processor");
        assert_eq!(top.app, Some(Pick::App(scope("kiln"))));
        // Nothing takes over half of the processor.
        laptop.apps[0].cpu = 30.0 * 12.0;
        laptop.memory.pressure = Pressure::Low;
        let top = line(Page::Processor, &laptop);
        assert_eq!(top.text, "Memory is running low. Kiln is using the most.");
        assert_eq!(top.tone, Tone::Low);
        laptop.memory.pressure = Pressure::Tight;
        let top = line(Page::Processor, &laptop);
        assert_eq!(top.text, "Memory is tight. Kiln is using the most.");
        assert_eq!(top.tone, Tone::Tight);
        laptop.memory.pressure = Pressure::Normal;
        assert_eq!(
            line(Page::Processor, &laptop).text,
            "Kiln is using the most power. Quitting it saves about 24.0 W."
        );
        laptop.battery.as_mut().unwrap().status = "Charging".into();
        laptop.cpu.temperature = Some(93.0);
        assert_eq!(
            line(Page::Processor, &laptop).text,
            "The processor is running hot"
        );
        laptop.cpu.temperature = Some(60.0);
        let many = line(Page::Processor, &laptop);
        assert_eq!(many.text, "Several apps are keeping the processor busy");
        assert_eq!(many.app, None);
        laptop.cpu.total = 40.0;
        assert_eq!(
            line(Page::Processor, &laptop).text,
            "Nothing stands out right now"
        );
    }

    #[test]
    fn each_page_names_the_app_that_is_its_cause() {
        let mut laptop = laptop();
        let memory = line(Page::Memory, &laptop);
        assert_eq!(memory.text, "Memory is tight. Kiln is using the most.");
        assert_eq!(
            memory.note.as_deref(),
            Some("Apps are starting to wait for memory.")
        );
        laptop.memory.pressure = Pressure::Low;
        assert_eq!(
            line(Page::Memory, &laptop).note.as_deref(),
            Some("Apps are slowing down. Quit one to free memory.")
        );
        laptop.memory.pressure = Pressure::Normal;
        assert_eq!(line(Page::Memory, &laptop).text, "Memory: normal");
        laptop.apps[0].memory = 11 * GB;
        assert_eq!(
            line(Page::Memory, &laptop).text,
            "Kiln is using most of the memory"
        );

        assert_eq!(
            line(Page::Disk, &laptop).text,
            "Kiln is using most of the disk"
        );
        laptop.disk.read = 200 * MB;
        assert_eq!(
            line(Page::Disk, &laptop).text,
            "Nothing stands out right now"
        );

        assert_eq!(first_line(Page::Network, &laptop, None), None);
        assert_eq!(first_line(Page::Ports, &laptop, None), None);
    }

    #[test]
    fn the_energy_line_says_what_quitting_saves() {
        let mut laptop = laptop();
        let energy = line(Page::Energy, &laptop);
        assert_eq!(energy.text, "Kiln is using 67% of the power");
        assert_eq!(
            energy.note.as_deref(),
            Some("Quitting it saves about 24.0 W")
        );
        // The picked app's share, with no saving claimed for a small one.
        let lantern = Pick::App(scope("lantern"));
        let energy = first_line(Page::Energy, &laptop, Some(&lantern)).expect("a line");
        assert_eq!(energy.text, "Lantern is using 9% of the power");
        assert_eq!((energy.note, energy.app), (None, Some(lantern)));
        laptop.apps[0].watts = Some(2.0);
        assert_eq!(
            line(Page::Energy, &laptop).text,
            "Nothing is draining the battery"
        );
        laptop.battery.as_mut().unwrap().status = "Charging".into();
        assert_eq!(
            line(Page::Energy, &laptop).text,
            "Nothing is using much power"
        );
        laptop.power = None;
        assert_eq!(
            line(Page::Energy, &laptop).text,
            "Kiln is using 71% of the processor"
        );
    }
}
