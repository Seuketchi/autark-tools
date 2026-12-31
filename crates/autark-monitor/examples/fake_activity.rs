//! A stand-in for `autark-stats`' `org.autark.Stats1` for the look harness's shots of Activity: `fake_activity
//! --private-bus` serves the design's sample laptop (`words.md`, "Sample data for the frames"), all of it made up. The
//! processes have pids no machine has (above `pid_max`), so a Quit or a Stop in a shot, by hand or by a script, reaches
//! nothing real. It pairs with `tests/look/prep/activity.sh`, whose made-up `/proc` and cgroup trees hold the same pids.
//! It refuses the live session's bus, where the real service owns the name.
//!
//! Once watched, it sends fourteen minutes of past readings at once, so the graphs are full and Kiln has been busy
//! that long; then the sample reading comes once a second. With `stale` it gives the name up after a few of those, as a
//! service that stopped does; with `waiting` it never sends anything. The laptop has the design's graphics card;
//! with `card-asleep` the card sleeps, and with `no-card` there is none.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use autark_common::stats::{
    App, Battery, Card, CardUse, Cpu, Memory, Power, Pressure, Process, Rate, Snapshot,
};
use zbus::object_server::SignalEmitter;

const NAME: &str = "org.autark.Stats1";
const PATH: &str = "/org/autark/Stats1";
const CORES: u32 = 12;
const MB: u64 = 1_000_000;
const PAST: u64 = 841;
/// Kiln started at 2:06 PM, in ticks since a boot at midnight; `activity.sh` writes the same.
const STARTED: u64 = 5_076_000;

struct Control {
    watched: AtomicBool,
    graphics: Graphics,
}

#[zbus::interface(name = "org.autark.Stats1")]
impl Control {
    /// Only notes that someone watches: a client reads nothing until it has this answer, so readings sent before
    /// it would fill its queue and the answer would never be read.
    fn watch(&self, _interval_ms: u32) {
        self.watched.store(true, Ordering::SeqCst);
    }

    fn unwatch(&self) {}

    fn snapshot(&self) -> String {
        json(&sample(now(), None, self.graphics))
    }

    #[zbus(signal)]
    async fn updated(emitter: &SignalEmitter<'_>, snapshot: &str) -> zbus::Result<()>;
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

fn json(snapshot: &Snapshot) -> String {
    serde_json::to_string(snapshot).unwrap_or_default()
}

/// What one row of the sample uses in all; `share` is of the whole laptop, in percent.
struct Uses {
    share: f64,
    memory: u64,
    watts: f64,
    disk: Rate,
}

fn uses(share: f64, memory: u64, watts: f64) -> Uses {
    Uses {
        share,
        memory: memory * MB,
        watts,
        disk: Rate::default(),
    }
}

fn process(pid: u32, name: &str, share: f64, memory: u64) -> Process {
    Process {
        pid,
        name: name.to_owned(),
        cpu: share * f64::from(CORES),
        memory,
        start: STARTED + u64::from(pid % 1000),
        card: None,
        watts: None,
    }
}

/// `count` processes from `first` on, the first named `name` and the rest `helper`, sharing what the app uses.
fn evenly(first: u32, count: u32, name: &str, helper: &str, uses: &Uses) -> Vec<Process> {
    (0..count)
        .map(|n| {
            process(
                first + n,
                if n == 0 { name } else { helper },
                uses.share / f64::from(count),
                uses.memory / u64::from(count),
            )
        })
        .collect()
}

fn unit(below: &str) -> String {
    format!("user.slice/user-1000.slice/user@1000.service/{below}")
}

fn launched(name: &str, id: &str, uses: Uses, processes: Vec<Process>) -> App {
    let cgroup = unit(&format!("app.slice/app-autark-{id}-1a2b3c4d.scope"));
    App {
        cgroups: vec![cgroup.clone()],
        desktop_id: Some(format!("{}.desktop", id.replace("\\x2d", "-"))),
        ..app(cgroup, name, uses, processes)
    }
}

fn service(name: &str, cgroup: String, uses: Uses, processes: Vec<Process>) -> App {
    App {
        cgroups: vec![cgroup.clone()],
        ..app(cgroup, name, uses, processes)
    }
}

fn app(id: String, name: &str, uses: Uses, processes: Vec<Process>) -> App {
    App {
        id,
        name: name.to_owned(),
        cpu: uses.share * f64::from(CORES),
        memory: uses.memory,
        disk: uses.disk,
        watts: Some(uses.watts),
        processes,
        ..App::default()
    }
}

/// The seven apps, then what is folded into Background: 214 processes in all.
fn apps() -> Vec<App> {
    let mut kiln = uses(71.0, 9_600, 24.0);
    kiln.disk = Rate {
        read: 42 * MB,
        write: 8 * MB,
    };
    let mut workers = vec![process(9_004_101, "kiln", 3.0, 600 * MB)];
    for (pid, share) in (9_004_117..).zip([14.0, 14.0, 14.0, 13.0, 13.0]) {
        workers.push(process(pid, "kiln-worker", share, 1_800 * MB));
    }
    let mut apps = vec![launched("Kiln", "kiln", kiln, workers)];
    for (name, id, first, count, comm, helper, figures) in [
        (
            "Lantern",
            "lantern",
            9_005_201,
            22,
            "lantern",
            "lantern-tab",
            uses(8.0, 5_400, 3.1),
        ),
        (
            "Terminal",
            "autark\\x2dterminal",
            9_006_301,
            14,
            "autark-terminal",
            "zsh",
            uses(6.0, 2_100, 2.0),
        ),
        (
            "Chorus",
            "chorus",
            9_007_401,
            9,
            "chorus",
            "chorus-helper",
            uses(2.0, 1_200, 0.7),
        ),
        (
            "Tideline",
            "tideline",
            9_008_501,
            3,
            "tideline",
            "tideline-io",
            uses(1.0, 400, 0.3),
        ),
        (
            "Files",
            "autark\\x2dfiles",
            9_009_601,
            1,
            "autark-files",
            "",
            uses(1.0, 300, 0.3),
        ),
        (
            "Notes",
            "autark\\x2dnotes",
            9_010_701,
            1,
            "autark-notes",
            "",
            uses(0.0, 200, 0.1),
        ),
    ] {
        let processes = evenly(first, count, comm, helper, &figures);
        apps.push(launched(name, id, figures, processes));
    }

    // Background: 158 processes, 3% of the processor, 2.2 GB, 1.1 W, 2 MB/s read and 1 MB/s written.
    let mut container = uses(1.0, 600, 0.4);
    container.disk = Rate {
        read: 2 * MB,
        write: MB,
    };
    let processes = evenly(9_011_001, 12, "postgres", "postgres", &container);
    let id = format!("user.slice/docker-4f2a9c{}.scope", "0".repeat(58));
    apps.push(service("Container 4f2a9c", unit(&id), container, processes));
    let parts = [
        ("Menu bar", "autark-bar"),
        ("Dock", "autark-dock"),
        ("Launcher", "autark-launcher"),
        ("Notifications", "autark-notifyd"),
        ("Lock screen", "autark-lock"),
        ("Wallpaper", "autark-wallpaper"),
        ("Night light", "autark-nightlight"),
        ("Displays", "autark-displays"),
        ("Power", "autark-power"),
        ("System readings", "autark-stats"),
        ("Keyring", "oo7-daemon"),
        ("SSH keys", "ssh-agent"),
    ];
    for (pid, (name, id)) in (9_012_001..).zip(parts) {
        let figures = uses(0.0, 50, 0.025);
        let processes = vec![process(pid, name, 0.0, figures.memory)];
        apps.push(service(
            name,
            unit(&format!("app.slice/{id}.service")),
            figures,
            processes,
        ));
    }
    let figures = uses(2.0, 1_000, 0.4);
    let processes = evenly(9_013_001, 134, "tmux", "zsh", &figures);
    apps.push(app(
        "user.slice/user-1000.slice/session-1.scope#9013001".to_owned(),
        "tmux",
        figures,
        processes,
    ));
    // Each process's share of its app's watts, as the service works it out.
    for app in &mut apps {
        for process in &mut app.processes {
            process.watts = app
                .watts
                .map(|watts| watts * process.cpu / app.cpu.max(f64::MIN_POSITIVE));
        }
    }
    apps
}

/// What the apps do with the graphics card: use, and card memory in MB. Notes and the background are not on it.
const ON_CARD: [(&str, f64, u64); 6] = [
    ("Kiln", 64.0, 2_100),
    ("Lantern", 6.0, 300),
    ("Terminal", 0.0, 50),
    ("Chorus", 0.0, 80),
    ("Tideline", 2.0, 40),
    ("Files", 0.0, 30),
];

/// Puts the apps of [`ON_CARD`] on the card, by their first process.
fn put_on_card(apps: &mut [App], graphics: Graphics) {
    for app in apps {
        if let Some(&(_, busy, memory)) = ON_CARD.iter().find(|on| on.0 == app.name) {
            let card = Some(match graphics {
                Graphics::Asleep => CardUse {
                    busy: Some(0.0),
                    memory: None,
                },
                _ => CardUse {
                    busy: Some(busy),
                    memory: Some(memory * MB),
                },
            });
            app.card = card;
            app.processes[0].card = card;
        }
    }
}

/// The graphics card the sample laptop has.
#[derive(Clone, Copy)]
enum Graphics {
    Awake,
    Asleep,
    None,
}

/// The sample reading, or past reading number `past`: the same laptop with its figures moving, so the graphs have a
/// shape. A past reading carries no processes, which the history does not keep.
fn sample(time: u64, past: Option<u64>, graphics: Graphics) -> Snapshot {
    let card = !matches!(graphics, Graphics::None);
    let at = past.map_or(0.0, |reading| reading as f64);
    let wave = |phase: f64| match past {
        Some(_) => 1.0 + 0.05 * (at / 7.0 + phase).sin() + 0.03 * (at / 2.3 + phase).sin(),
        None => 1.0,
    };
    // Now and then a burst, for disk and network.
    let burst = |every: f64, high: f64| match past {
        Some(_) => wave(every) * (0.4 + high * (at / every).sin().max(0.0).powi(4)),
        None => 1.0,
    };
    let filling = past.map_or(1.0, |reading| 0.9 + 0.1 * reading as f64 / PAST as f64);
    let scale = |figure: u64, by: f64| (figure as f64 * by) as u64;

    let mut apps = apps();
    if card {
        put_on_card(&mut apps, graphics);
    }
    if past.is_some() {
        for (n, app) in apps.iter_mut().enumerate() {
            let wave = wave(n as f64);
            // Only Kiln has been busy (80% of a core or more) all along.
            app.cpu = if app.name == "Kiln" {
                app.cpu * wave
            } else {
                (app.cpu * wave).min(60.0)
            };
            app.memory = scale(app.memory, filling);
            app.watts = app.watts.map(|watts| watts * wave * 0.95);
            let burst = burst(45.0, 1.2);
            app.disk = Rate {
                read: scale(app.disk.read, burst),
                write: scale(app.disk.write, burst),
            };
            if let Some(busy) = app.card.as_mut().and_then(|card| card.busy.as_mut()) {
                *busy *= wave;
            }
            app.processes.clear();
        }
    }
    let mut cores = vec![91.0; CORES as usize];
    cores[0] = 100.0;
    let disk = burst(45.0, 1.2);
    let network = burst(70.0, 2.5);
    let watts = if past.is_some() {
        34.4 * wave(0.5)
    } else {
        36.0
    };
    Snapshot {
        time,
        cpu: Cpu {
            total: (92.0 * wave(1.0)).min(100.0),
            cores,
            temperature: Some(88.0),
        },
        memory: Memory {
            total: 25_000 * MB,
            used: scale(21_400 * MB, filling),
            available: 25_000 * MB - scale(21_400 * MB, filling),
            swap_total: 12_400 * MB,
            swap_used: 9_800 * MB,
            pressure: Pressure::Tight,
        },
        disk: Rate {
            read: scale(44 * MB, disk),
            write: scale(9 * MB, disk),
        },
        network: Rate {
            read: scale(1_200_000, network),
            write: scale(80_000, burst(110.0, 6.0)),
        },
        power: Some(Power {
            watts,
            source: "battery".into(),
        }),
        battery: Some(Battery {
            percent: 58.0,
            status: "Discharging".into(),
            health: Some(77.0),
            cycles: Some(212),
            watts: Some(watts),
            seconds_left: Some(48 * 60),
        }),
        apps,
        card: match graphics {
            Graphics::Awake => Some(Card {
                awake: true,
                busy: Some(72.0 * wave(3.0)),
                memory_used: Some(2_600 * MB),
                memory_total: Some(4_000 * MB),
                watts: Some(14.0),
            }),
            Graphics::Asleep => Some(Card::default()),
            Graphics::None => None,
        },
    }
}

/// Past reading number `reading` of `PAST`, the last a second before `now`.
fn past(now: u64, reading: u64, graphics: Graphics) -> Snapshot {
    // A card asleep now was in use before, and went to sleep six tenths of the way along.
    let graphics = match graphics {
        Graphics::Asleep if reading < PAST * 6 / 10 => Graphics::Awake,
        other => other,
    };
    let time = now.saturating_sub((PAST - reading) * 1000);
    sample(time, Some(reading), graphics)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let private = args.iter().any(|arg| arg == "--private-bus")
        && std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok_and(|address| {
            std::env::var("XDG_RUNTIME_DIR")
                .map_or(true, |runtime| !address.contains(&format!("{runtime}/bus")))
        });
    if !private {
        eprintln!(
            "fake_activity: refusing to run. It claims org.autark.Stats1, which the real service owns; start it inside the look harness and pass --private-bus."
        );
        std::process::exit(2);
    }
    let stale = args.iter().any(|arg| arg == "stale");
    let waiting = args.iter().any(|arg| arg == "waiting");
    let graphics = if args.iter().any(|arg| arg == "no-card") {
        Graphics::None
    } else if args.iter().any(|arg| arg == "card-asleep") {
        Graphics::Asleep
    } else {
        Graphics::Awake
    };
    let served = gtk::glib::MainContext::default().block_on(async {
        let control = Control {
            watched: AtomicBool::new(false),
            graphics,
        };
        let connection = zbus::connection::Builder::session()
            .name(NAME)
            .serve_at(PATH, control)
            .build()
            .await?;
        let emitter = SignalEmitter::new(&connection, PATH)?;
        let control = connection
            .object_server()
            .interface::<_, Control>(PATH)
            .await?;
        // Seconds with a watcher.
        let mut watched = 0;
        loop {
            gtk::glib::timeout_future(Duration::from_secs(1)).await;
            if waiting || !control.get().await.watched.load(Ordering::SeqCst) {
                continue;
            }
            watched += 1;
            match watched {
                // The first second is left for the answer to Watch.
                1 => {}
                2 => {
                    let now = now();
                    for reading in 0..PAST {
                        let mut past = past(now, reading, graphics);
                        // The history is kept by app: without their processes the readings are taken in sooner.
                        for app in &mut past.apps {
                            app.processes.clear();
                        }
                        let _ = Control::updated(&emitter, &json(&past)).await;
                    }
                }
                6.. if stale => {
                    if watched == 6 {
                        connection.release_name(NAME).await?;
                    }
                }
                _ => {
                    let _ = Control::updated(&emitter, &json(&sample(now(), None, graphics))).await;
                }
            }
        }
        #[allow(unreachable_code)]
        zbus::Result::Ok(())
    });
    if let Err(error) = served {
        eprintln!("fake_activity: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_has_the_designs_card_or_none() {
        let with = sample(0, None, Graphics::Awake);
        let card = with.card.expect("a card");
        assert!(card.awake);
        assert_eq!(
            (card.busy, card.memory_used, card.memory_total),
            (Some(72.0), Some(2_600 * MB), Some(4_000 * MB))
        );
        let used: Vec<(&str, f64, u64)> = with
            .apps
            .iter()
            .filter_map(|app| {
                let card = app.card?;
                assert_eq!(app.processes[0].card, Some(card), "{}", app.name);
                Some((app.name.as_str(), card.busy?, card.memory? / MB))
            })
            .collect();
        assert_eq!(
            used,
            [
                ("Kiln", 64.0, 2_100),
                ("Lantern", 6.0, 300),
                ("Terminal", 0.0, 50),
                ("Chorus", 0.0, 80),
                ("Tideline", 2.0, 40),
                ("Files", 0.0, 30),
            ]
        );
        let asleep = sample(0, None, Graphics::Asleep);
        let card = asleep.card.expect("a card");
        assert_eq!(
            card,
            Card {
                awake: false,
                ..Card::default()
            }
        );
        let kiln = &asleep.apps[0];
        let idle = Some(CardUse {
            busy: Some(0.0),
            memory: None,
        });
        assert_eq!((kiln.card, kiln.processes[0].card), (idle, idle));
        let without = sample(0, None, Graphics::None);
        assert_eq!(without.card, None);
        for app in &without.apps {
            assert_eq!(app.card, None, "{}", app.name);
            assert!(app.processes.iter().all(|process| process.card.is_none()));
        }
    }

    /// The design's asleep page: the graph shows the card in use, then flat.
    #[test]
    fn a_sleeping_cards_past_shows_it_awake_before() {
        let awake = |reading, graphics| past(0, reading, graphics).card.map(|card| card.awake);
        assert_eq!(awake(0, Graphics::Asleep), Some(true));
        assert_eq!(awake(PAST - 1, Graphics::Asleep), Some(false));
        assert_eq!(awake(PAST - 1, Graphics::Awake), Some(true));
        assert_eq!(awake(0, Graphics::None), None);
    }
}
