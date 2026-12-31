//! Reading the counters: `/proc` for the system, cgroups for your apps, sysfs for the battery
//! and the CPU's energy counter. Each sample turns the change since the last one into rates.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use autark_common::desktop;
use autark_common::launch::parse_scope_name;
use autark_common::stats::{
    App, Battery, CardUse, Cpu, Memory, Power, Pressure, Process, Rate, Snapshot,
    is_desktop_program, is_launched_app, part_name,
};

use crate::{alerts, card, nvml, psi};

/// `/proc` reports CPU time in these ticks on every architecture Autark runs on.
const TICKS_PER_SECOND: f64 = 100.0;
const PAGE_SIZE: u64 = 4096;

#[derive(Clone, Copy, Default)]
struct CpuTimes {
    busy: u64,
    total: u64,
}

/// What a process had done at the last reading.
#[derive(Clone, Copy)]
struct Counted {
    /// Tells it from a later process with its pid.
    start: u64,
    parent: u32,
    ticks: u64,
    io: Option<Rate>,
}

struct Previous {
    at: Instant,
    cpu: Vec<CpuTimes>,
    disk: Rate,
    network: Rate,
    energy_uj: Option<u64>,
    /// The CPU time of each cgroup that counts its own, in microseconds.
    usage: HashMap<String, u64>,
    processes: HashMap<u32, Counted>,
}

/// The name and desktop file id of the app with this id, when there is one.
type Lookup = fn(&str) -> (Option<String>, Option<String>);

/// How long a command with no desktop file is taken to have none, before it is looked up again.
const MISS_FOR: Duration = Duration::from_secs(60);

/// What a program of the login session is looked past for its name: it says little, what it runs says more.
const WRAPPERS: [&str; 6] = ["sh", "bash", "zsh", "fish", "env", "timeout"];

/// The id a desktop file is looked up by, for a program whose file is named otherwise.
fn desktop_name(id: &str) -> &str {
    if id == "autark-terminal" {
        "org.autark.Terminal"
    } else {
        id
    }
}

fn installed(id: &str) -> (Option<String>, Option<String>) {
    (desktop::app_name(id), desktop::desktop_id(id))
}

pub struct Sampler {
    /// Where `/proc` and `/sys` are: a test reads made-up copies.
    proc: PathBuf,
    sys: PathBuf,
    /// The memory pressure file `autark-stats` watches, and our own view of its level.
    pressure_file: Option<PathBuf>,
    pressure: psi::Machine,
    desktop: Lookup,
    uid: u32,
    previous: Option<Previous>,
    /// Names found for cgroups, since looking up desktop files reads the disk.
    names: HashMap<String, (String, Option<String>)>,
    /// The same for programs of the login session, by the command of one of their processes: what was found, or when
    /// nothing was.
    programs: HashMap<String, Result<(String, String), Instant>>,
    /// The graphics card.
    card: card::Watch,
}

impl Sampler {
    pub fn new() -> Self {
        let uid = std::fs::metadata("/proc/self")
            .map(|meta| std::os::unix::fs::MetadataExt::uid(&meta))
            .unwrap_or(0);
        let pressure_file = psi::Kernel::open().map(|kernel| kernel.path().to_owned());
        let card = card::Watch::new(Box::new(nvml::Nvml::default()), std::process::id());
        Self::reading(
            "/proc".into(),
            "/sys".into(),
            pressure_file,
            uid,
            installed,
            card,
        )
    }

    fn reading(
        proc: PathBuf,
        sys: PathBuf,
        pressure_file: Option<PathBuf>,
        uid: u32,
        desktop: Lookup,
        card: card::Watch,
    ) -> Self {
        Self {
            proc,
            sys,
            pressure_file,
            pressure: psi::Machine::default(),
            desktop,
            uid,
            previous: None,
            names: HashMap::new(),
            programs: HashMap::new(),
            card,
        }
    }

    /// Lets go of the graphics card, for when nobody is looking any more.
    pub fn let_go(&mut self) {
        self.card.let_go(&self.sys);
    }

    /// How long ago the last sample was taken.
    pub fn age(&self) -> Option<std::time::Duration> {
        self.previous.as_ref().map(|previous| previous.at.elapsed())
    }

    /// One reading. `helper_watts` is the root helper's answer, used when we can't read the
    /// RAPL counter ourselves.
    pub fn sample(&mut self, helper_watts: Option<f64>) -> Snapshot {
        self.sample_at(Instant::now(), helper_watts)
    }

    fn sample_at(&mut self, at: Instant, helper_watts: Option<f64>) -> Snapshot {
        let cpu = read(self.proc.join("stat"))
            .map(|text| parse_stat(&text))
            .unwrap_or_default();
        let memory = read(self.proc.join("meminfo"))
            .map(|text| parse_meminfo(&text))
            .unwrap_or_default();
        let disk = read(self.proc.join("diskstats"))
            .map(|text| parse_diskstats(&text))
            .unwrap_or_default();
        let network = read(self.proc.join("net/dev"))
            .map(|text| {
                parse_net_dev(&text, |name| {
                    self.sys
                        .join("class/net")
                        .join(name)
                        .join("device")
                        .exists()
                })
            })
            .unwrap_or_default();
        let rapl = self.sys.join("class/powercap/intel-rapl:0");
        let energy_uj = read(rapl.join("energy_uj")).and_then(|text| text.trim().parse().ok());
        let battery = battery(&self.sys);
        let temperature =
            alerts::hottest(&alerts::read_sensors(&self.sys)).map(|sensor| sensor.celsius);
        let pressure = self.pressure(at);
        let cgroups = self.cgroups(at);

        let previous = self.previous.take();
        let seconds = previous
            .as_ref()
            .map_or(0.0, |previous| at.duration_since(previous.at).as_secs_f64());
        let per_second = |now: u64, then: u64| {
            if seconds > 0.0 {
                (now.saturating_sub(then) as f64 / seconds) as u64
            } else {
                0
            }
        };
        let rate = |now: Rate, then: Option<Rate>| {
            then.map_or(Rate::default(), |then| Rate {
                read: per_second(now.read, then.read),
                write: per_second(now.write, then.write),
            })
        };

        let percent = |now: CpuTimes, then: CpuTimes| {
            let total = now.total.saturating_sub(then.total);
            if total == 0 {
                0.0
            } else {
                now.busy.saturating_sub(then.busy) as f64 * 100.0 / total as f64
            }
        };
        let cpu_percent: Vec<f64> = match &previous {
            Some(previous) => cpu
                .iter()
                .zip(&previous.cpu)
                .map(|(&now, &then)| percent(now, then))
                .collect(),
            None => vec![0.0; cpu.len()],
        };
        // All CPU time spent busy since the last sample, in microseconds, to share power out.
        let busy_usec = match (&previous, cpu.first()) {
            (Some(previous), Some(now)) => previous.cpu.first().map_or(0.0, |then| {
                now.busy.saturating_sub(then.busy) as f64 * 1e6 / TICKS_PER_SECOND
            }),
            _ => 0.0,
        };

        let power = match (
            energy_uj,
            previous.as_ref().and_then(|previous| previous.energy_uj),
        ) {
            (Some(now), Some(then)) if seconds > 0.0 => {
                let range = read(rapl.join("max_energy_range_uj"))
                    .and_then(|text| text.trim().parse::<u64>().ok())
                    .unwrap_or(u64::MAX);
                let used = if now >= then {
                    now - then
                } else {
                    range - then + now
                };
                Some(Power {
                    watts: used as f64 / 1e6 / seconds,
                    source: "rapl".to_owned(),
                })
            }
            _ => helper_watts
                .map(|watts| Power {
                    watts,
                    source: "rapl".to_owned(),
                })
                .or_else(|| {
                    battery
                        .as_ref()
                        .filter(|battery| battery.status == "Discharging")
                        .and_then(|battery| battery.watts)
                        .map(|watts| Power {
                            watts,
                            source: "battery".to_owned(),
                        })
                }),
        };

        let listed: Vec<(u32, u64)> = cgroups
            .iter()
            .flat_map(|cgroup| &cgroup.processes)
            .map(|process| (process.pid, process.start))
            .collect();
        let graphics = self.card.read(&self.proc, &self.sys, at, &listed);
        let card_watts = graphics
            .as_ref()
            .and_then(|graphics| graphics.card.watts)
            .unwrap_or(0.0);
        // The battery's draw has the card's in it; what is measured at the processor does not.
        let power = power.map(|mut power| {
            if power.source != "battery" {
                power.watts += card_watts;
            }
            power
        });

        // A process that ends and is waited for has all it ever did added to its parent's disk counts, most of
        // which was counted here as its own.
        let (reaped, mut counted) = match &previous {
            Some(previous) => ended(&self.proc, &previous.processes, &cgroups),
            None => Default::default(),
        };

        // A share of the power: the card's part by use of the card, the rest by CPU time.
        let watts_for = |usec: f64, of_card: f64| {
            power.as_ref().filter(|_| busy_usec > 0.0).map(|power| {
                let by_time = (power.watts - card_watts).max(0.0);
                by_time * (usec / busy_usec).min(1.0) + card_watts * of_card
            })
        };

        let mut apps: Vec<App> = Vec::new();
        let mut usages = HashMap::new();
        for cgroup in cgroups {
            // Added up process by process, from what each did since the last reading: one that is new, or has
            // another's old pid, has nothing to compare with, and one that left takes nothing with it.
            let mut ticks = 0;
            let mut disk: Option<Rate> = None;
            let mut processes = Vec::new();
            let mut used = None;
            // Its share of what keeps the card busy.
            let mut of_card = 0.0;
            for process in cgroup.processes {
                let on_card = graphics
                    .as_ref()
                    .and_then(|graphics| graphics.users.get(&process.pid).copied());
                used = together(used, on_card);
                let its_card = match &graphics {
                    Some(graphics) if graphics.busy_in_all > 0.0 => {
                        on_card.and_then(|used| used.busy).unwrap_or(0.0) / graphics.busy_in_all
                    }
                    _ => 0.0,
                };
                of_card += its_card;
                let then = previous
                    .as_ref()
                    .and_then(|previous| previous.processes.get(&process.pid))
                    .filter(|then| then.start == process.start);
                let done = then.map_or(0, |then| process.ticks.saturating_sub(then.ticks));
                ticks += done;
                if let Some(io) = process.io {
                    let sum = disk.get_or_insert_default();
                    if let Some(before) = then.and_then(|then| then.io) {
                        let children = reaped.get(&process.pid).copied().unwrap_or_default();
                        let read = io.read.saturating_sub(before.read);
                        let write = io.write.saturating_sub(before.write);
                        sum.read += read.saturating_sub(children.read);
                        sum.write += write.saturating_sub(children.write);
                    }
                }
                counted.insert(
                    process.pid,
                    Counted {
                        start: process.start,
                        parent: process.parent,
                        ticks: process.ticks,
                        io: process.io,
                    },
                );
                processes.push(Process {
                    pid: process.pid,
                    name: part_name(&process.name).map_or(process.name, str::to_owned),
                    cpu: if seconds > 0.0 {
                        done as f64 * 100.0 / TICKS_PER_SECOND / seconds
                    } else {
                        0.0
                    },
                    memory: process.rss,
                    start: process.start,
                    card: on_card,
                    watts: watts_for(done as f64 * 1e6 / TICKS_PER_SECOND, its_card),
                });
            }
            processes.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)));
            // The kernel counts a unit's CPU time, exited processes and all; a program sharing its cgroup is what
            // its processes did.
            let usage = match cgroup.usage_usec {
                Some(now) => {
                    usages.insert(cgroup.id.clone(), now);
                    previous
                        .as_ref()
                        .and_then(|previous| previous.usage.get(&cgroup.id))
                        .map_or(0, |then| now.saturating_sub(*then))
                }
                None => (ticks as f64 * 1e6 / TICKS_PER_SECOND) as u64,
            };
            let app = App {
                id: cgroup.id,
                cgroups: cgroup.cgroups,
                name: cgroup.name,
                desktop_id: cgroup.desktop_id,
                cpu: if seconds > 0.0 {
                    usage as f64 / 1e4 / seconds
                } else {
                    0.0
                },
                memory: cgroup.memory,
                disk: rate(disk.unwrap_or_default(), Some(Rate::default())),
                disk_unknown: disk.is_none(),
                watts: watts_for(usage as f64, of_card),
                processes,
                card: used,
            };
            add_app(&mut apps, app);
        }
        apps.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)));

        self.previous = Some(Previous {
            at,
            cpu: cpu.clone(),
            disk,
            network,
            energy_uj,
            usage: usages,
            processes: counted,
        });
        Snapshot {
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |time| time.as_millis() as u64),
            cpu: Cpu {
                total: cpu_percent.first().copied().unwrap_or(0.0),
                cores: cpu_percent.iter().skip(1).copied().collect(),
                temperature,
            },
            memory: Memory { pressure, ..memory },
            disk: rate(disk, previous.as_ref().map(|previous| previous.disk)),
            network: rate(network, previous.as_ref().map(|previous| previous.network)),
            power,
            battery,
            apps,
            card: graphics.map(|graphics| graphics.card),
        }
    }

    /// How short of memory we are, with the same hysteresis as the alert.
    fn pressure(&mut self, at: Instant) -> Pressure {
        let Some(reading) = self
            .pressure_file
            .as_ref()
            .and_then(read)
            .and_then(|text| psi::parse(&text))
        else {
            return Pressure::Normal;
        };
        self.pressure.update(at, reading);
        match self.pressure.level() {
            psi::Level::Normal => Pressure::Normal,
            psi::Level::Warning => Pressure::Tight,
            psi::Level::High => Pressure::Low,
        }
    }

    /// Every cgroup of yours with processes in it: apps and session services, and the programs that share the login
    /// session's cgroup, each on its own.
    fn cgroups(&mut self, at: Instant) -> Vec<Cgroup> {
        let base = self.sys.join("fs/cgroup");
        let root = base.join(format!("user.slice/user-{0}.slice", self.uid));
        let mut leaves = Vec::new();
        collect_leaves(&root, &mut leaves);
        // So that an app's cgroups are listed in the same order every time.
        leaves.sort();
        let mut found = Vec::new();
        for dir in leaves {
            let Some(procs) = read(dir.join("cgroup.procs")) else {
                continue;
            };
            let processes: Vec<Proc> = procs
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .filter_map(|pid| process(&self.proc, pid))
                .collect();
            if processes.is_empty() {
                continue;
            }
            let (Ok(id), Some(leaf)) = (dir.strip_prefix(&base), dir.file_name()) else {
                continue;
            };
            let id = id.to_string_lossy().into_owned();
            let leaf = leaf.to_string_lossy().into_owned();
            // Everything started outside systemd lives in the login session's scope: one row for it would be one
            // app made of every program in it.
            if leaf.starts_with("session-") && leaf.ends_with(".scope") {
                found.extend(self.session_programs(&id, processes, at));
                continue;
            }
            let (name, desktop_id) = self
                .names
                .entry(id.clone())
                .or_insert_with(|| name_with(&leaf, self.desktop))
                .clone();
            // Terminal tabs, one-off jobs and the like get random unit names; their processes say more.
            let name = match name.strip_suffix(GENERIC) {
                Some(unit) if is_run_unit(unit) => self.job_name(&processes),
                Some(_) => processes
                    .iter()
                    .min_by_key(|process| process.pid)
                    .map_or(name.clone(), |process| process.name.clone()),
                None => name,
            };
            found.push(Cgroup {
                cgroups: vec![id.clone()],
                id,
                name,
                desktop_id,
                usage_usec: Some(
                    read(dir.join("cpu.stat"))
                        .and_then(|text| parse_cpu_stat(&text))
                        .unwrap_or(0),
                ),
                memory: read(dir.join("memory.current"))
                    .and_then(|text| text.trim().parse().ok())
                    .unwrap_or(0),
                processes,
            });
        }
        found
    }

    /// The login session's processes as the programs they belong to, each without a cgroup of its own.
    fn session_programs(&mut self, id: &str, processes: Vec<Proc>, at: Instant) -> Vec<Cgroup> {
        let parents: Vec<(u32, u32, &str)> = processes
            .iter()
            .map(|process| (process.pid, process.parent, process.name.as_str()))
            .collect();
        split_trees(&parents)
            .into_iter()
            .map(|(head, pids)| {
                let mut members: Vec<Proc> = processes
                    .iter()
                    .filter(|process| pids.contains(&process.pid))
                    .cloned()
                    .collect();
                members.sort_by_key(|process| (process.pid != head, process.pid));
                // What holds the compositor is the session itself, whatever else it holds.
                let part = is_desktop_program(&members[0].name)
                    || members.iter().any(|process| process.name == "wayfire");
                let (name, desktop_id) = if part {
                    let comm = &members[0].name;
                    (part_name(comm).unwrap_or(comm).to_owned(), None)
                } else {
                    self.program_name(&members, at)
                };
                Cgroup {
                    id: format!("{id}#{head}"),
                    cgroups: Vec::new(),
                    name,
                    desktop_id,
                    usage_usec: None,
                    memory: members.iter().map(|process| process.rss).sum(),
                    processes: members,
                }
            })
            .collect()
    }

    /// A readable name for a program, whose head is the first of `members`: that of the head's desktop file, or
    /// when the head is a shell or a wrapper, of the first program it runs that has one. What a real program runs
    /// doesn't name it.
    fn program_name(&mut self, members: &[Proc], at: Instant) -> (String, Option<String>) {
        let mut queue = vec![&members[0]];
        let mut next = 0;
        while let Some(&member) = queue.get(next) {
            next += 1;
            let command = self.command_name(member.pid, &member.name);
            let wrapper = WRAPPERS.contains(&command.as_str());
            if let Some((name, desktop_id)) = self.desktop_file(command, at) {
                return (name, Some(desktop_id));
            }
            if wrapper {
                for child in members.iter().filter(|child| child.parent == member.pid) {
                    // A pid reused while we read could make a loop.
                    if !queue.iter().any(|seen| seen.pid == child.pid) {
                        queue.push(child);
                    }
                }
            }
        }
        (self.command_name(members[0].pid, &members[0].name), None)
    }

    /// The name and desktop file id of a command's desktop file.
    fn desktop_file(&mut self, command: String, at: Instant) -> Option<(String, String)> {
        match self.programs.get(&command) {
            Some(Ok(found)) => return Some(found.clone()),
            Some(Err(missed)) if at.saturating_duration_since(*missed) < MISS_FOR => return None,
            _ => {}
        }
        let (name, desktop_id) = (self.desktop)(desktop_name(&command));
        let found = name.zip(desktop_id);
        self.programs.insert(command, found.clone().ok_or(at));
        found
    }

    /// What to call a process: its name, from the command line when the kernel cut it short, and without a title such
    /// as the `: server` in `tmux: server`.
    fn command_name(&self, pid: u32, comm: &str) -> String {
        let comm = comm.split(':').next().unwrap_or(comm).trim();
        if comm.len() < 15 {
            return comm.to_owned();
        }
        self.words(pid)
            .first()
            .and_then(|path| Path::new(path).file_name())
            .map_or_else(
                || comm.to_owned(),
                |name| name.to_string_lossy().into_owned(),
            )
    }

    /// A job's name for a unit that has none of its own: its command and subcommand, as in `cargo test`.
    fn job_name(&self, processes: &[Proc]) -> String {
        let mut head = processes
            .iter()
            .filter(|process| !processes.iter().any(|other| other.pid == process.parent))
            .min_by_key(|process| process.pid)
            .unwrap_or(&processes[0]);
        // A wrapper says little; what it runs says more. A pid reused while we read could make a loop.
        for _ in 0..processes.len() {
            if !WRAPPERS.contains(&self.command_name(head.pid, &head.name).as_str()) {
                break;
            }
            let Some(child) = processes
                .iter()
                .filter(|child| child.parent == head.pid)
                .min_by_key(|child| child.pid)
            else {
                break;
            };
            head = child;
        }
        let name = self.command_name(head.pid, &head.name);
        let word = self.words(head.pid).into_iter().nth(1).filter(|word| {
            !word.starts_with('-') && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
        match word {
            Some(word) if !word.is_empty() => format!("{name} {word}"),
            _ => name,
        }
    }

    /// A process's command line.
    fn words(&self, pid: u32) -> Vec<String> {
        read(self.proc.join(pid.to_string()).join("cmdline"))
            .map(|line| line.split_terminator('\0').map(str::to_owned).collect())
            .unwrap_or_default()
    }
}

/// What the processes that ended since the last reading add to their parents' disk counts: by the pid of the
/// parent, or of the nearest ancestor still here, their totals at that reading. And the processes that are out of
/// every cgroup but still in `/proc`, such as one not yet waited for, kept with their totals as they are now, to be
/// taken off once they are gone.
fn ended(
    proc: &Path,
    before: &HashMap<u32, Counted>,
    cgroups: &[Cgroup],
) -> (HashMap<u32, Rate>, HashMap<u32, Counted>) {
    let here: HashMap<(u32, u64), Option<Rate>> = cgroups
        .iter()
        .flat_map(|cgroup| &cgroup.processes)
        .map(|process| ((process.pid, process.start), process.io))
        .collect();
    let mut waiting = HashMap::new();
    let mut gone = Vec::new();
    for (&pid, counted) in before {
        if here.contains_key(&(pid, counted.start)) {
            continue;
        }
        match process(proc, pid).filter(|now| now.start == counted.start) {
            // What it reaped is in its counts by now, and all of them are what its parent will be given.
            Some(now) => {
                let io = now.io.or(counted.io);
                waiting.insert(pid, Counted { io, ..*counted });
            }
            None => gone.push(counted),
        }
    }
    // The nearest ancestor still here. None when there is none, or when one in between still waits to be reaped:
    // nothing has got past it yet.
    let above = |counted: &Counted| {
        let mut parent = counted.parent;
        for _ in 0..before.len() {
            let next = before.get(&parent)?;
            if here.contains_key(&(parent, next.start)) {
                return Some(parent);
            }
            if waiting.contains_key(&parent) {
                return None;
            }
            parent = next.parent;
        }
        None
    };
    let mut reaped: HashMap<u32, Rate> = HashMap::new();
    let give = |reaped: &mut HashMap<u32, Rate>, from: &Counted, io: Rate| {
        if let Some(parent) = above(from) {
            let sum = reaped.entry(parent).or_default();
            sum.read += io.read;
            sum.write += io.write;
        }
    };
    for counted in gone {
        if let Some(io) = counted.io {
            give(&mut reaped, counted, io);
        }
    }
    if reaped.is_empty() {
        return (reaped, waiting);
    }
    // An ancestor whose counts grew by less than that did not reap them all: one that outlived its parent is reaped
    // further up. What is left over goes to the next one, so the deepest go first.
    let depth = |mut pid: u32| {
        let mut links = 0;
        while let Some(counted) = before.get(&pid).filter(|_| links < before.len()) {
            pid = counted.parent;
            links += 1;
        }
        links
    };
    let mut staying: Vec<(u32, &Counted, Option<Rate>)> = before
        .iter()
        .filter_map(|(&pid, counted)| {
            Some((pid, counted, *here.get(&(pid, counted.start))?))
        })
        .collect();
    staying.sort_by_cached_key(|&(pid, ..)| std::cmp::Reverse(depth(pid)));
    for (pid, counted, now) in staying {
        let (Some(taken), Some(now), Some(then)) = (reaped.get(&pid).copied(), now, counted.io)
        else {
            continue;
        };
        let over = Rate {
            read: taken.read.saturating_sub(now.read.saturating_sub(then.read)),
            write: taken
                .write
                .saturating_sub(now.write.saturating_sub(then.write)),
        };
        if over != Rate::default() {
            give(&mut reaped, counted, over);
        }
    }
    (reaped, waiting)
}

/// Adds one cgroup's readings to the list. One app can run in several cgroups (a browser and its helpers); it is
/// shown once, with all of them, under the id of the one that started first, which a later one doesn't change.
fn add_app(apps: &mut Vec<App>, app: App) {
    // Never a service into a launched app, or the other way round: Force quit and Quit apps go by the row's id, and
    // would end the service's processes with the app's.
    match apps.iter_mut().find(|other| {
        other.desktop_id.is_some()
            && other.desktop_id == app.desktop_id
            && is_launched_app(&other.id) == is_launched_app(&app.id)
            // A program of the login session can't be quit with a unit's.
            && other.cgroups.is_empty() == app.cgroups.is_empty()
    }) {
        Some(other) => {
            let started = |app: &App| app.processes.iter().map(|process| process.start).min();
            if started(&app) < started(other) {
                other.id = app.id.clone();
            }
            other.cgroups.extend(app.cgroups);
            other.disk_unknown &= app.disk_unknown;
            other.cpu += app.cpu;
            other.memory += app.memory;
            other.disk.read += app.disk.read;
            other.disk.write += app.disk.write;
            other.watts = match (other.watts, app.watts) {
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            };
            other.processes.extend(app.processes);
            other.card = together(other.card, app.card);
        }
        None => apps.push(app),
    }
}

/// Two uses of the card as one app's: no more of it than there is.
fn together(a: Option<CardUse>, b: Option<CardUse>) -> Option<CardUse> {
    fn sum<T: std::ops::Add<Output = T>>(a: Option<T>, b: Option<T>) -> Option<T> {
        match (a, b) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        }
    }
    match (a, b) {
        (Some(a), Some(b)) => Some(CardUse {
            busy: sum(a.busy, b.busy).map(|busy| busy.min(100.0)),
            memory: sum(a.memory, b.memory),
        }),
        (a, b) => a.or(b),
    }
}

struct Cgroup {
    id: String,
    cgroups: Vec<String>,
    name: String,
    desktop_id: Option<String>,
    /// The kernel's count of its CPU time; a program of the login session has none of its own.
    usage_usec: Option<u64>,
    memory: u64,
    processes: Vec<Proc>,
}

/// A process as `/proc` has it now.
#[derive(Clone)]
struct Proc {
    pid: u32,
    parent: u32,
    name: String,
    /// CPU time so far.
    ticks: u64,
    /// Resident memory in bytes.
    rss: u64,
    /// When it started, in ticks since boot.
    start: u64,
    /// What it has read from and written to disk so far, when that may be read.
    io: Option<Rate>,
}

const RAPL: &str = "/sys/class/powercap/intel-rapl:0/energy_uj";

/// Whether we can read the CPU's energy counter ourselves, without the root helper.
pub fn rapl_readable() -> bool {
    std::fs::File::open(RAPL).is_ok()
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn collect_leaves(dir: &Path, leaves: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let children: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    // A cgroup with processes of its own counts even if it has children, as systemd's
    // `user@.service` does for its manager.
    if children.is_empty()
        || read(dir.join("cgroup.procs")).is_some_and(|procs| !procs.trim().is_empty())
    {
        leaves.push(dir.to_owned());
    }
    for child in children {
        collect_leaves(&child, leaves);
    }
}

fn process(proc: &Path, pid: u32) -> Option<Proc> {
    let dir = proc.join(pid.to_string());
    let stat = read(dir.join("stat"))?;
    let name = stat[stat.find('(')? + 1..stat.rfind(')')?].to_owned();
    let fields: Vec<&str> = stat[stat.rfind(')')? + 1..].split_whitespace().collect();
    let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    Some(Proc {
        pid,
        parent: fields.get(1)?.parse().ok()?,
        name,
        ticks,
        rss: fields.get(21)?.parse::<u64>().ok()? * PAGE_SIZE,
        start: fields.get(19)?.parse().ok()?,
        io: read(dir.join("io")).and_then(|text| parse_io(&text)),
    })
}

/// The disk bytes of `/proc/<pid>/io`.
fn parse_io(text: &str) -> Option<Rate> {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.trim().parse::<u64>().ok())
    };
    Some(Rate {
        read: field("read_bytes:")?,
        write: field("write_bytes:")?,
    })
}

/// Marks a name made from a random unit name, to be replaced by its first process's name.
const GENERIC: &str = "\u{0}";

/// A readable name for a cgroup: `app-gnome-google\x2dchrome-2219790.scope` is Google Chrome,
/// from its desktop file when there is one.
pub(crate) fn name_for(leaf: &str) -> (String, Option<String>) {
    name_with(leaf, installed)
}

fn name_with(leaf: &str, desktop: Lookup) -> (String, Option<String>) {
    let unit = unescape(leaf);
    if unit.starts_with("session-") && unit.ends_with(".scope") {
        return ("Login session".to_owned(), None);
    }
    if let Some(container) = container_id(&unit) {
        return (format!("Container {container}"), None);
    }
    // The launcher's own scopes end in a code of eight hex digits.
    let scope = parse_scope_name(leaf);
    let mut id = unit
        .trim_end_matches(".scope")
        .trim_end_matches(".service")
        .trim_end_matches(".slice");
    id = id.split('@').next().unwrap_or(id);
    if let Some(scope) = &scope {
        id = &scope.app;
    } else if let Some(app) = id.strip_prefix("app-") {
        id = app;
        for launcher in ["gnome-", "flatpak-", "autark-", "kde-"] {
            if let Some(rest) = id.strip_prefix(launcher) {
                id = rest;
                break;
            }
        }
        if is_uuid_suffixed(id) {
            return (format!("{id}{GENERIC}"), None);
        }
        // A trailing pid.
        if let Some((rest, suffix)) = id.rsplit_once('-')
            && suffix.chars().all(|c| c.is_ascii_digit())
            && !rest.is_empty()
        {
            id = rest;
        }
    }
    if is_uuid_suffixed(id) || is_run_unit(id) {
        return (format!("{id}{GENERIC}"), None);
    }
    if let Some(name) = part_name(id) {
        return (name.to_owned(), None);
    }
    // A part of the desktop is no app, so it has no desktop file here, whatever is installed.
    if is_desktop_program(id) {
        return (id.to_owned(), None);
    }
    let (name, desktop_id) = desktop(desktop_name(id));
    (name.unwrap_or_else(|| id.to_owned()), desktop_id)
}

/// The first six characters of the id in `docker-<64 hex digits>.scope`, or in Podman's `libpod-` and
/// `libpod-conmon-` scopes.
fn container_id(unit: &str) -> Option<&str> {
    let unit = unit.strip_suffix(".scope")?;
    let id = ["docker-", "libpod-conmon-", "libpod-"]
        .iter()
        .find_map(|prefix| unit.strip_prefix(prefix))?;
    (id.len() == 64 && id.chars().all(|c| c.is_ascii_hexdigit())).then(|| &id[..6])
}

/// `run-p674502-i673944`: a unit `systemd-run` made for a command.
fn is_run_unit(id: &str) -> bool {
    let number = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    id.strip_prefix("run-p")
        .and_then(|rest| rest.split_once("-i"))
        .is_some_and(|(pid, invocation)| number(pid) && number(invocation))
}

/// Splits a cgroup's processes, as (pid, parent, name), into programs: each group's head and members. A process
/// heads a program when its parent is not among them (init took it, or its launcher has gone), or when its parent is
/// a part of the desktop other than itself, so that what the compositor or the launcher holds is each its own.
fn split_trees(processes: &[(u32, u32, &str)]) -> Vec<(u32, Vec<u32>)> {
    let known: HashMap<u32, (u32, &str)> = processes
        .iter()
        .map(|&(pid, parent, name)| (pid, (parent, name)))
        .collect();
    let mut groups: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(pid, ..) in processes {
        let mut head = pid;
        // A pid reused while we read could make a loop; the limit ends it.
        for _ in 0..known.len() {
            let (parent, name) = known[&head];
            match known.get(&parent) {
                Some(&(_, above))
                    if parent != head && (above == name || !is_desktop_program(above)) =>
                {
                    head = parent;
                }
                _ => break,
            }
        }
        groups.entry(head).or_default().push(pid);
    }
    groups.into_iter().collect()
}

/// `ptyxis-spawn-d589f33c-b1a3-4a7e-9f1e-0c3f5b2a1d44`: ends in a UUID.
fn is_uuid_suffixed(id: &str) -> bool {
    let parts: Vec<&str> = id.rsplitn(6, '-').collect();
    parts.len() == 6
        && parts[..5]
            .iter()
            .rev()
            .map(|part| part.len())
            .eq([8, 4, 4, 4, 12])
        && parts[..5]
            .iter()
            .all(|part| part.chars().all(|c| c.is_ascii_hexdigit()))
}

/// systemd escapes unit names: `\x2d` is `-`.
fn unescape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(start) = rest.find("\\x") {
        out.push_str(&rest[..start]);
        match rest
            .get(start + 2..start + 4)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            Some(byte) => {
                out.push(byte as char);
                rest = &rest[start + 4..];
            }
            None => {
                out.push_str("\\x");
                rest = &rest[start + 2..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The `cpu` lines of `/proc/stat`: the whole system first, then each core.
fn parse_stat(text: &str) -> Vec<CpuTimes> {
    text.lines()
        .filter(|line| line.starts_with("cpu"))
        .map(|line| {
            let fields: Vec<u64> = line
                .split_whitespace()
                .skip(1)
                .filter_map(|field| field.parse().ok())
                .collect();
            // user nice system idle iowait irq softirq steal; guest time is already in user.
            let total: u64 = fields.iter().take(8).sum();
            let idle = fields.get(3).copied().unwrap_or(0) + fields.get(4).copied().unwrap_or(0);
            CpuTimes {
                busy: total.saturating_sub(idle),
                total,
            }
        })
        .collect()
}

fn parse_meminfo(text: &str) -> Memory {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|value| value.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
            * 1024
    };
    let (total, available) = (field("MemTotal"), field("MemAvailable"));
    let (swap_total, swap_free) = (field("SwapTotal"), field("SwapFree"));
    Memory {
        total,
        used: total.saturating_sub(available),
        available,
        swap_total,
        swap_used: swap_total.saturating_sub(swap_free),
        ..Memory::default()
    }
}

/// Whole disks only, so partitions aren't counted twice.
fn is_disk(name: &str) -> bool {
    let numbered = |prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && !rest.contains('p'))
    };
    let lettered = |prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase()))
    };
    numbered("nvme") || numbered("mmcblk") || lettered("sd") || lettered("vd") || lettered("xvd")
}

fn parse_diskstats(text: &str) -> Rate {
    let mut total = Rate::default();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 || !is_disk(fields[2]) {
            continue;
        }
        total.read += fields[5].parse::<u64>().unwrap_or(0) * 512;
        total.write += fields[9].parse::<u64>().unwrap_or(0) * 512;
    }
    total
}

/// Bytes received and sent on the interfaces `physical` accepts.
fn parse_net_dev(text: &str, physical: impl Fn(&str) -> bool) -> Rate {
    let mut total = Rate::default();
    for line in text.lines().skip(2) {
        let Some((name, counters)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name == "lo" || !physical(name) {
            continue;
        }
        let fields: Vec<u64> = counters
            .split_whitespace()
            .filter_map(|field| field.parse().ok())
            .collect();
        total.read += fields.first().copied().unwrap_or(0);
        total.write += fields.get(8).copied().unwrap_or(0);
    }
    total
}

fn parse_cpu_stat(text: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix("usage_usec ")?.trim().parse().ok())
}

fn battery(sys: &Path) -> Option<Battery> {
    let entries = std::fs::read_dir(sys.join("class/power_supply")).ok()?;
    let dir = entries.flatten().map(|entry| entry.path()).find(|dir| {
        read(dir.join("type")).is_some_and(|kind| kind.trim() == "Battery")
            && read(dir.join("scope")).is_none_or(|scope| scope.trim() != "Device")
    })?;
    let number = |name: &str| read(dir.join(name)).and_then(|text| text.trim().parse::<f64>().ok());
    let full = number("energy_full").or_else(|| number("charge_full"));
    let design = number("energy_full_design").or_else(|| number("charge_full_design"));
    let watts = number("power_now")
        .map(|micro| micro / 1e6)
        .or_else(|| Some(number("current_now")? * number("voltage_now")? / 1e12))
        .filter(|&watts| watts > 0.0);
    let status = read(dir.join("status"))
        .map(|text| text.trim().to_owned())
        .unwrap_or_default();
    // What is left over the rate it goes at: energy over power, or for the other kind of battery charge over current.
    let lasts = |left: &str, rate: &str| {
        let (left, rate) = (number(left)?, number(rate)?);
        (rate > 0.0).then(|| (left / rate * 3600.0) as u64)
    };
    let seconds_left = (status == "Discharging")
        .then(|| lasts("energy_now", "power_now").or_else(|| lasts("charge_now", "current_now")))
        .flatten();
    Some(Battery {
        percent: number("capacity")?,
        seconds_left,
        status,
        health: full
            .zip(design)
            .filter(|&(_, design)| design > 0.0)
            .map(|(full, design)| (full / design * 100.0).min(100.0)),
        cycles: number("cycle_count")
            .map(|cycles| cycles as u64)
            .filter(|&cycles| cycles > 0),
        watts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::fake::{self, FakeDriver};

    #[test]
    fn stat() {
        let times =
            parse_stat("cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 60 0 20 400 20 0 0 0 0 0\nintr 1 2");
        assert_eq!(times.len(), 2);
        assert_eq!((times[0].busy, times[0].total), (150, 1000));
    }

    #[test]
    fn meminfo() {
        let memory = parse_meminfo(
            "MemTotal:       16000 kB\nMemFree: 1000 kB\nMemAvailable:    6000 kB\nSwapTotal: 2000 kB\nSwapFree: 1500 kB\n",
        );
        assert_eq!(memory.used, 10000 * 1024);
        assert_eq!(memory.swap_used, 500 * 1024);
    }

    #[test]
    fn disks_skip_partitions() {
        assert!(is_disk("nvme0n1") && is_disk("sda") && is_disk("mmcblk0"));
        assert!(
            !is_disk("nvme0n1p2")
                && !is_disk("sda1")
                && !is_disk("loop0")
                && !is_disk("dm-0")
                && !is_disk("mmcblk0p1")
        );
        let rate = parse_diskstats(
            " 259 0 nvme0n1 10 0 100 0 5 0 40 0 0 0 0\n 259 1 nvme0n1p1 10 0 100 0 5 0 40 0 0 0 0",
        );
        assert_eq!(
            rate,
            Rate {
                read: 51200,
                write: 20480
            }
        );
    }

    #[test]
    fn net_dev() {
        let text = "Inter-|   Receive\n face |bytes\n    lo: 500 1 0 0 0 0 0 0 500 1 0 0 0 0 0 0\n wlan0: 1000 10 0 0 0 0 0 0 300 3 0 0 0 0 0 0\ntailscale0: 70 1 0 0 0 0 0 0 70 1 0 0 0 0 0 0";
        assert_eq!(
            parse_net_dev(text, |name| name == "wlan0"),
            Rate {
                read: 1000,
                write: 300
            }
        );
    }

    #[test]
    fn cgroup_files() {
        assert_eq!(
            parse_cpu_stat("usage_usec 123456\nuser_usec 1\n"),
            Some(123456)
        );
    }

    #[test]
    fn a_service_is_not_folded_into_the_launched_app_of_the_same_name() {
        let app = |unit: &str, pid| App {
            id: format!("/user.slice/user-1000.slice/user@1000.service/app.slice/{unit}"),
            desktop_id: Some("emacs.desktop".into()),
            processes: vec![Process {
                pid,
                ..Process::default()
            }],
            ..App::default()
        };
        // Force quit and Quit apps go by the row's unit, so the row must not carry a service's processes.
        for units in [
            ["emacs.service", "app-gnome-emacs-42.scope"],
            ["app-gnome-emacs-42.scope", "emacs.service"],
            ["app-emacs@autostart.service", "app-gnome-emacs-42.scope"],
            ["app-emacs-autostart.service", "app-gnome-emacs-42.scope"],
            [
                "app-emacs.slice/app-emacs@autostart.service",
                "app-gnome-emacs-42.scope",
            ],
        ] {
            let mut apps = Vec::new();
            add_app(&mut apps, app(units[0], 1));
            add_app(&mut apps, app(units[1], 2));
            assert_eq!(apps.len(), 2, "{units:?}");
        }
        // Two cgroups of a launched app are still one row.
        let mut apps = Vec::new();
        add_app(&mut apps, app("app-gnome-emacs-42.scope", 1));
        add_app(&mut apps, app("app-autark-emacs-0a1b2c3d.scope", 2));
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].processes.len(), 2);
    }

    #[test]
    fn unit_names() {
        assert_eq!(
            unescape("app-gnome-google\\x2dchrome-2219790.scope"),
            "app-gnome-google-chrome-2219790.scope"
        );
        assert_eq!(name_for("session-3.scope").0, "Login session");
        assert_eq!(
            name_for("app-gnome-not\\x2dinstalled\\x2dapp-42.scope").0,
            "not-installed-app"
        );
        assert_eq!(name_for("pipewire.service").0, "pipewire");
        assert!(
            name_for("app-ptyxis-spawn-d589f33c-b1a3-4a7e-9f1e-0c3f5b2a1d44.scope")
                .0
                .ends_with(GENERIC)
        );
    }

    // A made-up `/proc` and `/sys`, for whole readings.

    struct Tree {
        root: PathBuf,
    }

    const UID: u32 = 1000;
    const APPS: &str = "user@1000.service/app.slice";
    const PREFIX: &str = "user.slice/user-1000.slice";

    impl Tree {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("stats-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn put(&self, path: &str, text: &str) {
            let path = self.root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// The cgroup `unit` of the user, holding these processes.
        fn cgroup(&self, unit: &str, pids: &[u32]) {
            let pids: String = pids.iter().map(|pid| format!("{pid}\n")).collect();
            self.put(
                &format!("sys/fs/cgroup/{PREFIX}/{unit}/cgroup.procs"),
                &pids,
            );
        }

        /// `/proc/<pid>/stat`, started `pid + 1000` ticks after boot.
        fn process(&self, pid: u32, parent: u32, name: &str, ticks: u64) {
            self.started(pid, parent, name, ticks, u64::from(pid) + 1000);
        }

        fn started(&self, pid: u32, parent: u32, name: &str, ticks: u64, start: u64) {
            let stat = format!(
                "{pid} ({name}) S {parent} 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 {start} 0 100 0\n"
            );
            self.put(&format!("proc/{pid}/stat"), &stat);
        }

        fn io(&self, pid: u32, read: u64, written: u64) {
            self.put(
                &format!("proc/{pid}/io"),
                &format!("rchar: 9\nwchar: 9\nread_bytes: {read}\nwrite_bytes: {written}\n"),
            );
        }

        /// Ended and waited for.
        fn gone(&self, pid: u32) {
            std::fs::remove_dir_all(self.root.join(format!("proc/{pid}"))).unwrap();
        }

        fn command(&self, pid: u32, words: &[&str]) {
            self.put(&format!("proc/{pid}/cmdline"), &(words.join("\0") + "\0"));
        }

        fn sampler(&self) -> Sampler {
            self.sampler_asking(FakeDriver::default())
        }

        fn sampler_asking(&self, driver: FakeDriver) -> Sampler {
            Sampler::reading(
                self.root.join("proc"),
                self.root.join("sys"),
                Some(self.root.join("proc/pressure/memory")),
                UID,
                made_up,
                card::Watch::new(Box::new(driver), u32::MAX),
            )
        }

        /// The graphics card, with this runtime power state.
        fn card(&self, status: &str) {
            fake::card(&self.root.join("sys"), status);
        }

        fn opens_card(&self, pid: u32) {
            fake::opens(&self.root.join("proc"), pid, "/dev/nvidia0");
        }

        /// The CPU time all cores have been busy, in ticks.
        fn busy(&self, ticks: u64) {
            self.put("proc/stat", &format!("cpu  {ticks} 0 0 1000 0 0 0 0 0 0\n"));
        }

        /// The CPU time of the cgroup `unit`, in microseconds.
        fn usage(&self, unit: &str, micros: u64) {
            self.put(
                &format!("sys/fs/cgroup/{PREFIX}/{unit}/cpu.stat"),
                &format!("usage_usec {micros}\n"),
            );
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const SECOND: std::time::Duration = std::time::Duration::from_secs(1);

    #[test]
    fn a_child_that_left_is_not_counted_again_in_its_parent() {
        let tree = Tree::new("reaped");
        let unit = &format!("{APPS}/app-autark-kiln-0a1b2c3d.scope");
        tree.cgroup(unit, &[10, 11]);
        tree.process(10, 1, "kiln", 0);
        tree.io(10, 1_000, 500);
        tree.process(11, 10, "kiln-worker", 0);
        tree.io(11, 5_000_000, 4_000_000);
        let mut sampler = tree.sampler();
        let start = Instant::now();
        sampler.sample_at(start, None);
        // The child reads 100 more and ends. Reaping it adds all it ever did to its parent's counts.
        tree.gone(11);
        tree.cgroup(unit, &[10]);
        tree.io(10, 1_000 + 5_000_100 + 30, 500 + 4_000_000);
        let snapshot = sampler.sample_at(start + SECOND, None);
        let kiln = row(&snapshot, "Kiln");
        assert_eq!((kiln.disk.read, kiln.disk.write), (130, 0));
        // Only at the reading after it left.
        tree.io(10, 1_000 + 5_000_130 + 40, 500 + 4_000_000);
        let snapshot = sampler.sample_at(start + 2 * SECOND, None);
        assert_eq!(row(&snapshot, "Kiln").disk.read, 40);
    }

    #[test]
    fn a_child_that_left_is_taken_from_the_nearest_ancestor_still_there() {
        let tree = Tree::new("ancestor");
        let manager = "user@1000.service/init.scope";
        let unit = &format!("{APPS}/app-autark-kiln-0a1b2c3d.scope");
        tree.cgroup(manager, &[5]);
        tree.process(5, 1, "systemd", 0);
        tree.io(5, 100, 0);
        tree.cgroup(unit, &[10, 11, 12, 20]);
        tree.process(10, 5, "kiln", 0);
        tree.io(10, 1_000, 0);
        tree.process(11, 10, "sh", 0);
        tree.io(11, 200, 0);
        tree.process(12, 11, "kiln-worker", 0);
        tree.io(12, 3_000, 0);
        // Orphaned before: the user's manager took it, and reaps it.
        tree.process(20, 5, "kiln-helper", 0);
        tree.io(20, 70_000, 0);
        let mut sampler = tree.sampler();
        let start = Instant::now();
        sampler.sample_at(start, None);
        for pid in [11, 12, 20] {
            tree.gone(pid);
        }
        tree.cgroup(unit, &[10]);
        tree.io(10, 1_000 + 200 + 3_000 + 8, 0);
        tree.io(5, 100 + 70_000 + 9, 0);
        let snapshot = sampler.sample_at(start + SECOND, None);
        assert_eq!(row(&snapshot, "Kiln").disk.read, 8);
        assert_eq!(row(&snapshot, "init").disk.read, 9);
    }

    #[test]
    fn taking_a_child_from_its_parent_stops_at_nothing() {
        let tree = Tree::new("floor");
        let unit = &format!("{APPS}/app-autark-kiln-0a1b2c3d.scope");
        tree.cgroup(unit, &[10, 11]);
        tree.process(10, 1, "kiln", 0);
        tree.io(10, 1_000, 500);
        tree.process(11, 10, "kiln-worker", 0);
        tree.io(11, 5_000, 5_000);
        let mut sampler = tree.sampler();
        let start = Instant::now();
        sampler.sample_at(start, None);
        // A parent that ignores its children's end gets none of their counts.
        tree.gone(11);
        tree.cgroup(unit, &[10]);
        tree.io(10, 1_010, 500);
        let snapshot = sampler.sample_at(start + SECOND, None);
        assert_eq!(row(&snapshot, "Kiln").disk, Rate::default());
    }

    #[test]
    fn a_process_that_is_not_reaped_yet_is_taken_from_its_parent_when_it_is() {
        let tree = Tree::new("zombie");
        let unit = &format!("{APPS}/app-autark-kiln-0a1b2c3d.scope");
        tree.cgroup(unit, &[10, 11]);
        tree.process(10, 1, "kiln", 0);
        tree.io(10, 1_000, 500);
        tree.process(11, 10, "kiln-worker", 0);
        tree.io(11, 5_000, 4_000);
        let mut sampler = tree.sampler();
        let start = Instant::now();
        sampler.sample_at(start, None);
        // Ended but not waited for: out of the cgroup's list, still in /proc, and not yet in its parent's counts.
        tree.cgroup(unit, &[10]);
        tree.io(10, 1_070, 500);
        let snapshot = sampler.sample_at(start + SECOND, None);
        assert_eq!(row(&snapshot, "Kiln").disk.read, 70);
        tree.gone(11);
        tree.io(10, 1_070 + 5_000, 500 + 4_000);
        let snapshot = sampler.sample_at(start + 2 * SECOND, None);
        assert_eq!(row(&snapshot, "Kiln").disk, Rate::default());
    }

    #[test]
    fn a_zombie_is_held_with_all_it_reaped_and_its_children_are_not_taken_from_above_it() {
        let tree = Tree::new("zombie-parent");
        let unit = &format!("{APPS}/app-autark-kiln-0a1b2c3d.scope");
        tree.cgroup(unit, &[10, 11, 12]);
        tree.process(10, 1, "kiln", 0);
        tree.io(10, 1_000, 0);
        tree.process(11, 10, "sh", 0);
        tree.io(11, 5_000, 0);
        tree.process(12, 11, "kiln-worker", 0);
        tree.io(12, 300_000, 0);
        let mut sampler = tree.sampler();
        let start = Instant::now();
        sampler.sample_at(start, None);
        // 12 ends and 11 reaps it; then 11 ends and waits to be reaped. 10 has had none of it yet.
        tree.gone(12);
        tree.io(11, 5_000 + 300_000 + 20, 0);
        tree.cgroup(unit, &[10]);
        tree.io(10, 1_007, 0);
        let snapshot = sampler.sample_at(start + SECOND, None);
        assert_eq!(row(&snapshot, "Kiln").disk.read, 7);
        // 10 reaps 11, and gets all 11 had with it.
        tree.gone(11);
        tree.io(10, 1_007 + 305_020 + 9, 0);
        let snapshot = sampler.sample_at(start + 2 * SECOND, None);
        assert_eq!(row(&snapshot, "Kiln").disk.read, 9);
    }

    #[test]
    fn what_an_ancestor_did_not_get_is_taken_from_the_next_one_up() {
        let tree = Tree::new("passed-on");
        let manager = "user@1000.service/init.scope";
        let unit = &format!("{APPS}/app-autark-kiln-0a1b2c3d.scope");
        tree.cgroup(manager, &[5]);
        tree.process(5, 1, "systemd", 0);
        tree.io(5, 100, 0);
        tree.cgroup(unit, &[10, 11, 12]);
        tree.process(10, 5, "kiln", 0);
        tree.io(10, 1_000, 0);
        tree.process(11, 10, "sh", 0);
        tree.io(11, 200, 0);
        tree.process(12, 11, "kiln-worker", 0);
        tree.io(12, 70_000, 0);
        let mut sampler = tree.sampler();
        let start = Instant::now();
        sampler.sample_at(start, None);
        // 11 ends first, so the manager takes 12 and it is the manager that reaps it: 10 only ever gets 11.
        tree.gone(11);
        tree.gone(12);
        tree.cgroup(unit, &[10]);
        tree.io(10, 1_000 + 200 + 8, 0);
        tree.io(5, 100 + 70_000 + 9, 0);
        let snapshot = sampler.sample_at(start + SECOND, None);
        // 17 bytes were read in all; none of 12's 70 000 is counted again.
        let total: u64 = snapshot.apps.iter().map(|app| app.disk.read).sum();
        assert_eq!(total, 17);
    }

    #[test]
    fn a_later_launch_does_not_take_the_rows_id() {
        let tree = Tree::new("later");
        let first = format!("{APPS}/app-gnome-emacs-42.scope");
        // Sorts before the first.
        let later = format!("{APPS}/app-autark-emacs-0a1b2c3d.scope");
        tree.cgroup(&first, &[10]);
        tree.process(10, 1, "emacs", 0);
        let mut sampler = tree.sampler();
        sampler.sample(None);
        tree.cgroup(&later, &[11]);
        tree.process(11, 1, "emacs", 0);
        let snapshot = sampler.sample(None);
        let emacs = row(&snapshot, "Emacs");
        assert_eq!(emacs.id, format!("{PREFIX}/{first}"));
        assert_eq!(emacs.cgroups.len(), 2);
    }

    #[test]
    fn a_program_is_not_named_for_what_it_runs() {
        let tree = Tree::new("tmux");
        tree.cgroup("session-1.scope", &[50, 51, 52, 60, 61, 62]);
        tree.process(50, 1, "tmux: server", 0);
        tree.process(51, 50, "zsh", 0);
        tree.process(52, 51, "emacs", 0);
        // Shells and wrappers are looked past.
        tree.process(60, 1, "bash", 0);
        tree.process(61, 60, "env", 0);
        tree.process(62, 61, "kiln", 0);
        let snapshot = tree.sampler().sample(None);
        assert_eq!(row(&snapshot, "tmux").desktop_id, None);
        assert_eq!(row(&snapshot, "tmux").processes.len(), 3);
        assert_eq!(row(&snapshot, "Kiln").processes.len(), 3);
    }

    thread_local! {
        static INSTALLED_SINCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn a_desktop_file_installed_later_is_found() {
        let tree = Tree::new("install");
        tree.cgroup("session-1.scope", &[70]);
        tree.process(70, 1, "kiln", 0);
        let mut sampler = tree.sampler();
        sampler.desktop = |id| {
            if INSTALLED_SINCE.get() {
                made_up(id)
            } else {
                (None, None)
            }
        };
        let start = Instant::now();
        assert_eq!(sampler.sample_at(start, None).apps[0].name, "kiln");
        INSTALLED_SINCE.set(true);
        // Not looked up again at once: that reads the disk.
        assert_eq!(sampler.sample_at(start + SECOND, None).apps[0].name, "kiln");
        let later = sampler.sample_at(start + 61 * SECOND, None);
        assert_eq!(later.apps[0].name, "Kiln");
    }

    /// The desktop files these tests have.
    fn made_up(id: &str) -> (Option<String>, Option<String>) {
        let name = match id {
            "firefox" => "Firefox",
            "autark-files" => "Files",
            "org.autark.Terminal" => "Terminal",
            "kiln" => "Kiln",
            "emacs" => "Emacs",
            "foo-2" => "Foo Two",
            // A part of the desktop with a desktop file of its own.
            "autark-launcher" => "Launch",
            _ => return (None, None),
        };
        (Some(name.to_owned()), Some(format!("{id}.desktop")))
    }

    fn row<'a>(snapshot: &'a Snapshot, name: &str) -> &'a App {
        snapshot
            .apps
            .iter()
            .find(|app| app.name == name)
            .unwrap_or_else(|| {
                let names: Vec<&str> = snapshot.apps.iter().map(|app| app.name.as_str()).collect();
                panic!("no {name} in {names:?}")
            })
    }

    #[test]
    fn units_have_their_real_names() {
        let named = |leaf: &str| name_with(leaf, made_up);
        let app = |name: &str, id: &str| (name.to_owned(), Some(format!("{id}.desktop")));
        let part = |name: &str| (name.to_owned(), None);
        assert_eq!(
            named("app-autark-firefox-e220ffcf.scope"),
            app("Firefox", "firefox")
        );
        assert_eq!(
            named("app-autark-autark\\x2dfiles-0a1b2c3d.scope"),
            app("Files", "autark-files")
        );
        // Launched by its program's name; its desktop file is named otherwise.
        assert_eq!(
            named("app-autark-autark\\x2dterminal-0a1b2c3d.scope"),
            app("Terminal", "org.autark.Terminal")
        );
        // Only the launch's own code is cut off, not a number that belongs to the id.
        assert_eq!(
            named("app-autark-foo\\x2d2-12345678.scope"),
            app("Foo Two", "foo-2")
        );
        let container = format!("docker-4f2a9c{}.scope", "0".repeat(58));
        assert_eq!(named(&container), part("Container 4f2a9c"));
        for unit in ["libpod", "libpod-conmon"] {
            let container = format!("{unit}-4f2a9c{}.scope", "0".repeat(58));
            assert_eq!(named(&container), part("Container 4f2a9c"), "{unit}");
        }
        assert_eq!(named("autark-bar.service"), part("Menu bar"));
        assert_eq!(named("autark-stats.service"), part("System readings"));
        assert_eq!(named("oo7-daemon.service"), part("Keyring"));
        assert_eq!(named("ssh-agent.service"), part("SSH keys"));
        // Parts of the desktop are never apps, whatever desktop file they have.
        assert_eq!(
            named("app-autark-autark\\x2dlauncher-0a1b2c3d.scope"),
            part("Launcher")
        );
        assert_eq!(named("autark-portal.service"), part("autark-portal"));
        assert!(named("run-p674502-i673944.scope").0.ends_with(GENERIC));
        assert!(!named("run-parser.service").0.ends_with(GENERIC));
    }

    #[test]
    fn a_run_unit_is_named_for_its_command() {
        let tree = Tree::new("run");
        tree.cgroup("user@1000.service/app.slice/run-p40-i41.scope", &[40, 41]);
        tree.process(40, 1, "cargo", 0);
        tree.command(40, &["/usr/bin/cargo", "test", "-p"]);
        tree.process(41, 40, "rustc", 0);
        let snapshot = tree.sampler().sample(None);
        assert_eq!(snapshot.apps[0].name, "cargo test");
    }

    #[test]
    fn disk_is_counted_process_by_process() {
        let tree = Tree::new("disk");
        let unit = &format!("{APPS}/app-autark-kiln-0a1b2c3d.scope");
        tree.cgroup(unit, &[10, 11]);
        tree.process(10, 1, "kiln", 0);
        tree.io(10, 1_000, 500);
        tree.process(11, 10, "kiln-worker", 0);
        tree.io(11, 5_000_000, 5_000_000);
        let mut sampler = tree.sampler();
        let start = Instant::now();
        let first = sampler.sample_at(start, None);
        assert_eq!(row(&first, "Kiln").disk, Rate::default());
        // One process leaves and another arrives that has already read a lot.
        tree.cgroup(unit, &[10, 12]);
        tree.io(10, 3_000, 800);
        tree.process(12, 10, "kiln-worker", 0);
        tree.io(12, 9_000_000, 9_000_000);
        let second = sampler.sample_at(start + std::time::Duration::from_secs(1), None);
        let kiln = row(&second, "Kiln");
        assert_eq!((kiln.disk.read, kiln.disk.write), (2_000, 300));
        assert!(!kiln.disk_unknown);
        // The same number, but a new process: what it has done is not this interval's.
        tree.started(10, 1, "kiln", 0, 99_999);
        tree.io(10, 8_000_000, 8_000_000);
        let third = sampler.sample_at(start + std::time::Duration::from_secs(2), None);
        assert_eq!(row(&third, "Kiln").disk, Rate::default());
    }

    #[test]
    fn disk_that_cannot_be_read_is_not_zero() {
        let tree = Tree::new("unread");
        tree.cgroup(&format!("{APPS}/app-autark-kiln-0a1b2c3d.scope"), &[10]);
        tree.process(10, 1, "kiln", 0);
        let snapshot = tree.sampler().sample(None);
        assert!(row(&snapshot, "Kiln").disk_unknown);
    }

    #[test]
    fn the_login_session_is_one_row_for_each_program() {
        let tree = Tree::new("session");
        let pids = [1, 2, 3, 4, 5, 20, 21, 30, 31, 40];
        tree.cgroup("session-1.scope", &pids);
        tree.process(1, 0, "login", 0);
        tree.process(2, 1, "sh", 0);
        tree.process(3, 2, "wayfire", 100);
        // What the compositor holds is each its own program, and the desktop's parts are not apps.
        tree.process(4, 3, "autark-bar", 0);
        tree.process(5, 3, "autark-launcher", 0);
        tree.process(20, 5, "kiln", 1_000);
        tree.process(21, 20, "kiln-worker", 2_000);
        // Reparented once its launcher had gone.
        tree.process(30, 999, "autark-files", 0);
        tree.process(31, 30, "sh", 0);
        tree.process(40, 3, "autark-wallpape", 0);
        let mut sampler = tree.sampler();
        let start = Instant::now();
        sampler.sample_at(start, None);
        tree.process(20, 5, "kiln", 1_010);
        tree.process(21, 20, "kiln-worker", 2_040);
        let snapshot = sampler.sample_at(start + std::time::Duration::from_secs(1), None);

        for app in &snapshot.apps {
            assert_eq!(app.cgroups, Vec::<String>::new(), "{}", app.name);
            assert!(!is_launched_app(&app.id), "{}", app.id);
        }
        let kiln = row(&snapshot, "Kiln");
        assert_eq!(kiln.id, format!("{PREFIX}/session-1.scope#20"));
        assert_eq!(kiln.desktop_id.as_deref(), Some("kiln.desktop"));
        assert_eq!(kiln.processes.len(), 2);
        assert_eq!(kiln.cpu.round(), 50.0);
        assert_eq!(row(&snapshot, "Files").processes.len(), 2);
        for part in ["Menu bar", "Launcher", "Wallpaper"] {
            assert_eq!(row(&snapshot, part).desktop_id, None, "{part}");
            assert_eq!(row(&snapshot, part).processes.len(), 1, "{part}");
        }
        // Its processes read by the same name.
        assert_eq!(row(&snapshot, "Menu bar").processes[0].name, "Menu bar");
        assert_eq!(kiln.processes[0].start, 1_021);
    }

    #[test]
    fn processes_that_name_each_other_as_parent_still_land_somewhere() {
        // Pids can be reused while we read.
        let groups = split_trees(&[(5, 6, "a"), (6, 5, "b"), (7, 7, "c")]);
        assert_eq!(groups.iter().map(|(_, pids)| pids.len()).sum::<usize>(), 3);
    }

    /// Kiln and Files with the card open, one at work three times as hard as the other; and Emacs without it.
    fn with_a_card(tree: &Tree) -> FakeDriver {
        let driver = FakeDriver::default();
        for (app, pids) in [
            ("kiln", &[10, 11][..]),
            ("autark-files", &[20]),
            ("emacs", &[30]),
        ] {
            let unit = format!("{APPS}/app-autark-{}-0a1b2c3d.scope", app.replace('-', "\\x2d"));
            tree.cgroup(&unit, pids);
            tree.usage(&unit, 0);
            for &pid in pids {
                tree.process(pid, 1, app, 0);
            }
        }
        tree.busy(0);
        tree.opens_card(10);
        tree.opens_card(20);
        tree.card("active");
        driver.answers(72.0, 12.0, &[(10, 30.0, 2_100), (20, 10.0, 300)]);
        driver
    }

    #[test]
    fn an_app_says_what_it_does_with_the_card() {
        let tree = Tree::new("card");
        let snapshot = tree.sampler_asking(with_a_card(&tree)).sample(None);
        let card = snapshot.card.as_ref().expect("a card");
        assert_eq!((card.awake, card.busy, card.watts), (true, Some(72.0), Some(12.0)));
        let used = |busy, memory| {
            Some(CardUse {
                busy: Some(busy),
                memory: Some(memory),
            })
        };
        let kiln = row(&snapshot, "Kiln");
        assert_eq!(kiln.card, used(30.0, 2_100));
        let process = |pid| kiln.processes.iter().find(|p| p.pid == pid).unwrap().card;
        assert_eq!((process(10), process(11)), (used(30.0, 2_100), None));
        assert_eq!(row(&snapshot, "Files").card, used(10.0, 300));
        assert_eq!(row(&snapshot, "Emacs").card, None);
    }

    #[test]
    fn the_cards_power_goes_by_use_of_the_card_and_the_rest_by_processor_time() {
        // Measured at the processor, which leaves the card out; and at the battery, which has it in.
        for (helper, battery) in [(Some(24.0), None), (None, Some("36000000"))] {
            let tree = Tree::new("watts");
            let mut sampler = tree.sampler_asking(with_a_card(&tree));
            if let Some(draw) = battery {
                let supply = "sys/class/power_supply/BAT0";
                tree.put(&format!("{supply}/type"), "Battery\n");
                tree.put(&format!("{supply}/status"), "Discharging\n");
                tree.put(&format!("{supply}/capacity"), "58\n");
                tree.put(&format!("{supply}/power_now"), draw);
            }
            let start = Instant::now();
            sampler.sample_at(start, helper);
            tree.busy(200);
            for (unit, micros) in [("kiln", 500_000), ("emacs", 1_500_000)] {
                tree.usage(&format!("{APPS}/app-autark-{unit}-0a1b2c3d.scope"), micros);
            }
            let snapshot = sampler.sample_at(start + SECOND, helper);
            assert_eq!(snapshot.power.as_ref().unwrap().watts, 36.0, "{helper:?}");
            // A quarter of the processor's 24 W and three quarters of the card's 12; then the other way round.
            assert_eq!(row(&snapshot, "Kiln").watts, Some(6.0 + 9.0), "{helper:?}");
            assert_eq!(row(&snapshot, "Emacs").watts, Some(18.0), "{helper:?}");
            assert_eq!(row(&snapshot, "Files").watts, Some(3.0), "{helper:?}");
        }
    }

    #[test]
    fn a_process_takes_its_watts_by_what_it_does_as_its_app_does() {
        let tree = Tree::new("process-watts");
        let unit = &format!("{APPS}/app-autark-kiln-0a1b2c3d.scope");
        tree.cgroup(unit, &[10, 11]);
        tree.usage(unit, 0);
        tree.process(10, 1, "kiln", 0);
        tree.process(11, 10, "kiln-worker", 0);
        tree.busy(0);
        tree.opens_card(10);
        tree.card("active");
        let driver = FakeDriver::default();
        driver.answers(50.0, 12.0, &[(10, 30.0, 100)]);
        let mut sampler = tree.sampler_asking(driver);
        let start = Instant::now();
        sampler.sample_at(start, Some(24.0));
        // The one on the card does a tenth of the processor's work, the other all the rest.
        tree.busy(200);
        tree.usage(unit, 2_000_000);
        tree.process(10, 1, "kiln", 20);
        tree.process(11, 10, "kiln-worker", 180);
        let snapshot = sampler.sample_at(start + SECOND, Some(24.0));
        let kiln = row(&snapshot, "Kiln");
        let watts = |pid| {
            let process = kiln.processes.iter().find(|p| p.pid == pid).unwrap();
            (process.watts.unwrap() * 10.0).round() / 10.0
        };
        assert_eq!((watts(10), watts(11)), (14.4, 21.6));
        assert_eq!(kiln.watts, Some(36.0));
    }

    #[test]
    fn a_job_is_named_for_what_its_wrapper_runs() {
        let tree = Tree::new("wrapped-job");
        tree.cgroup("user@1000.service/app.slice/run-p40-i41.scope", &[40, 41]);
        tree.process(40, 1, "timeout", 0);
        tree.command(40, &["/usr/bin/timeout", "600", "blender", "-b"]);
        tree.process(41, 40, "blender", 0);
        tree.command(41, &["/opt/blender/blender", "-b"]);
        let snapshot = tree.sampler().sample(None);
        assert_eq!(snapshot.apps[0].name, "blender");
    }

    #[test]
    fn a_program_of_the_login_session_is_looked_for_past_timeout() {
        let tree = Tree::new("timed");
        tree.cgroup("session-1.scope", &[80, 81]);
        tree.process(80, 1, "timeout", 0);
        tree.command(80, &["timeout", "600", "kiln"]);
        tree.process(81, 80, "kiln", 0);
        let snapshot = tree.sampler().sample(None);
        assert_eq!(row(&snapshot, "Kiln").processes.len(), 2);
    }

    #[test]
    fn the_card_is_let_go_of_once_nobody_is_looking() {
        let tree = Tree::new("let-go");
        let driver = with_a_card(&tree);
        let mut sampler = tree.sampler_asking(driver.clone());
        // A reading asked for by itself keeps hold while someone else is watching, and not otherwise.
        crate::server::one_reading(&mut sampler, None, true);
        assert_eq!(driver.calls(), (1, 0));
        crate::server::one_reading(&mut sampler, None, false);
        assert_eq!(driver.calls().1, 1);
        // And when the last watcher leaves.
        sampler.sample(None);
        let sampler = std::sync::Arc::new(std::sync::Mutex::new(sampler));
        async_io::block_on(crate::let_go_of_card(sampler));
        assert_eq!(driver.calls().1, 2);
    }

    #[test]
    fn a_sleeping_card_adds_no_power() {
        let tree = Tree::new("card-asleep");
        let driver = with_a_card(&tree);
        tree.card("suspended");
        let mut sampler = tree.sampler_asking(driver.clone());
        let start = Instant::now();
        sampler.sample_at(start, Some(24.0));
        tree.busy(200);
        let snapshot = sampler.sample_at(start + SECOND, Some(24.0));
        assert_eq!(snapshot.power.as_ref().unwrap().watts, 24.0);
        assert!(!snapshot.card.as_ref().unwrap().awake);
        let idle = Some(CardUse {
            busy: Some(0.0),
            memory: None,
        });
        assert_eq!(row(&snapshot, "Kiln").card, idle);
        assert_eq!(driver.calls(), (0, 0));
    }

    #[test]
    fn an_app_in_two_cgroups_uses_the_card_in_both() {
        let tree = Tree::new("card-merged");
        let one = format!("{APPS}/app-gnome-emacs-42.scope");
        let two = format!("{APPS}/app-autark-emacs-0a1b2c3d.scope");
        tree.cgroup(&one, &[10]);
        tree.process(10, 1, "emacs", 0);
        tree.cgroup(&two, &[11, 12]);
        tree.process(11, 1, "emacs", 0);
        tree.process(12, 1, "emacs", 0);
        for pid in [10, 11, 12] {
            tree.opens_card(pid);
        }
        tree.card("active");
        let driver = FakeDriver::default();
        driver.answers(100.0, 20.0, &[(10, 60.0, 100), (11, 70.0, 200)]);
        let snapshot = tree.sampler_asking(driver).sample(None);
        // No more than the whole card.
        assert_eq!(
            row(&snapshot, "Emacs").card,
            Some(CardUse {
                busy: Some(100.0),
                memory: Some(300),
            })
        );
    }

    #[test]
    fn a_merged_app_keeps_every_cgroup() {
        let tree = Tree::new("merged");
        let one = format!("{APPS}/app-gnome-emacs-42.scope");
        let two = format!("{APPS}/app-autark-emacs-0a1b2c3d.scope");
        tree.cgroup(&one, &[10]);
        tree.process(10, 1, "emacs", 0);
        tree.cgroup(&two, &[11]);
        tree.process(11, 1, "emacs", 0);
        // One started bare in the login session is another row: it can't be quit with these.
        tree.cgroup("session-1.scope", &[12]);
        tree.process(12, 1, "emacs", 0);
        let snapshot = tree.sampler().sample(None);
        let mut cgroups: Vec<Vec<String>> = snapshot
            .apps
            .iter()
            .filter(|app| app.name == "Emacs")
            .map(|app| {
                let mut cgroups = app.cgroups.clone();
                cgroups.sort();
                cgroups
            })
            .collect();
        cgroups.sort();
        assert_eq!(
            cgroups,
            [
                vec![],
                vec![format!("{PREFIX}/{two}"), format!("{PREFIX}/{one}")]
            ]
        );
    }

    #[test]
    fn temperature_pressure_and_time_left_are_read() {
        let tree = Tree::new("laptop");
        tree.put("sys/class/hwmon/hwmon0/name", "coretemp\n");
        tree.put("sys/class/hwmon/hwmon0/temp1_input", "61000\n");
        tree.put("sys/class/hwmon/hwmon0/temp2_input", "88000\n");
        let battery = "sys/class/power_supply/BAT0";
        tree.put(&format!("{battery}/type"), "Battery\n");
        tree.put(&format!("{battery}/capacity"), "58\n");
        tree.put(&format!("{battery}/status"), "Discharging\n");
        tree.put(&format!("{battery}/energy_now"), "28800000\n");
        tree.put(&format!("{battery}/power_now"), "36000000\n");
        let pressure = |some: f64| {
            tree.put(
                "proc/pressure/memory",
                &format!(
                    "some avg10={some} avg60=0 avg300=0 total=1\nfull avg10=0 avg60=0 avg300=0 total=1\n"
                ),
            );
        };
        pressure(25.0);
        let mut sampler = tree.sampler();
        let snapshot = sampler.sample(None);
        assert_eq!(snapshot.cpu.temperature, Some(88.0));
        assert_eq!(snapshot.memory.pressure, Pressure::Tight);
        assert_eq!(snapshot.battery.unwrap().seconds_left, Some(2880));
        // The same hysteresis as the pressure alert: still tight a little below where it began.
        pressure(15.0);
        assert_eq!(sampler.sample(None).memory.pressure, Pressure::Tight);
        pressure(1.0);
        assert_eq!(sampler.sample(None).memory.pressure, Pressure::Normal);
        // Nothing to say while charging, and an older kind of battery counts charge instead.
        tree.put(&format!("{battery}/status"), "Charging\n");
        assert_eq!(sampler.sample(None).battery.unwrap().seconds_left, None);
        tree.put(&format!("{battery}/status"), "Discharging\n");
        std::fs::remove_file(tree.root.join(format!("{battery}/energy_now"))).unwrap();
        std::fs::remove_file(tree.root.join(format!("{battery}/power_now"))).unwrap();
        tree.put(&format!("{battery}/charge_now"), "3000000\n");
        tree.put(&format!("{battery}/current_now"), "1500000\n");
        tree.put(&format!("{battery}/voltage_now"), "12000000\n");
        assert_eq!(
            sampler.sample(None).battery.unwrap().seconds_left,
            Some(7200)
        );
    }
}
