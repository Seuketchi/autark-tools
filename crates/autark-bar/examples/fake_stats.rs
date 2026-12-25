//! A stand-in for `autark-stats`' `org.autark.Stats1` for the Island's System page: `fake_stats --private-bus` serves
//! `Watch`, `Unwatch`, `Snapshot` and the `Updated` signal, with readings that move. It counts the watchers by bus
//! name, as the real service does, prints the count to stderr at each change (so a run can see that `Unwatch` came when
//! the page went away) and emits `Updated` only while somebody watches. `fast` ticks every 200 ms instead of at the
//! watcher's interval, so a graph fills in a short run; `warm` makes the CPU, the battery and the disk run hot. It
//! refuses the live session's bus, where the real service owns the name.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autark_common::stats::{App, Battery, Cpu, Memory, Power, Process, Rate, Snapshot};
use zbus::object_server::SignalEmitter;

#[path = "fake/guard.rs"]
mod guard;

const GIB: u64 = 1 << 30;
const PATH: &str = "/org/autark/Stats1";

struct Shared {
    watchers: Mutex<HashSet<String>>,
    interval_ms: AtomicU64,
    warm: bool,
}

struct Control {
    shared: Arc<Shared>,
}

#[zbus::interface(name = "org.autark.Stats1")]
impl Control {
    fn watch(&self, interval_ms: u32, #[zbus(header)] header: zbus::message::Header<'_>) {
        let who = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let mut watchers = self.shared.watchers.lock().unwrap();
        watchers.insert(who);
        self.shared
            .interval_ms
            .store(u64::from(interval_ms.clamp(500, 60_000)), Ordering::Relaxed);
        eprintln!(
            "fake_stats: watch({interval_ms}) -> {} watching",
            watchers.len()
        );
    }

    fn unwatch(&self, #[zbus(header)] header: zbus::message::Header<'_>) {
        let who = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let mut watchers = self.shared.watchers.lock().unwrap();
        watchers.remove(&who);
        eprintln!("fake_stats: unwatch -> {} watching", watchers.len());
    }

    fn snapshot(&self) -> String {
        reading(now(), self.shared.warm)
    }

    #[zbus(signal)]
    async fn updated(emitter: &SignalEmitter<'_>, snapshot: &str) -> zbus::Result<()>;
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// One reading as JSON; it moves with `tick` (a second count) so the graphs have a shape.
fn reading(tick: u64, warm: bool) -> String {
    let t = tick as f64;
    let wave = |period: f64, low: f64, high: f64| {
        low + (high - low) * (0.5 + 0.5 * (t * std::f64::consts::TAU / period).sin())
    };
    let cpu = if warm {
        wave(40.0, 86.0, 98.0)
    } else {
        wave(30.0, 12.0, 68.0)
    };
    let used = (wave(90.0, 8.0, 9.5) * GIB as f64) as u64;
    let total = 16 * GIB;
    let process = |pid: u32, name: &str, cpu: f64, memory: u64| Process {
        pid,
        name: name.into(),
        cpu,
        memory,
        start: 0,
        card: None,
        watts: None,
    };
    let app = |id: &str, name: &str, cpu: f64, memory: u64, watts: f64| App {
        id: id.into(),
        name: name.into(),
        desktop_id: Some(format!("{id}.desktop")),
        cpu,
        memory,
        disk: Rate::default(),
        watts: Some(watts),
        processes: vec![process(1000 + (memory / GIB) as u32, name, cpu, memory)],
        ..App::default()
    };
    let snapshot = Snapshot {
        time: tick,
        cpu: Cpu {
            total: cpu,
            cores: (0..8)
                .map(|i| (cpu + f64::from(i) * 3.0 - 10.0).clamp(0.0, 100.0))
                .collect(),
            temperature: None,
        },
        memory: Memory {
            total,
            used,
            available: total - used,
            swap_total: 4 * GIB,
            swap_used: GIB / 4,
            pressure: Default::default(),
        },
        disk: Rate {
            read: wave(17.0, 0.0, 40.0e6) as u64,
            write: wave(23.0, 0.0, 12.0e6) as u64,
        },
        network: Rate {
            read: wave(20.0, 0.1e6, 6.0e6) as u64,
            write: wave(26.0, 0.05e6, 1.2e6) as u64,
        },
        power: Some(Power {
            watts: wave(30.0, 6.5, 21.0),
            source: "battery".into(),
        }),
        battery: Some(Battery {
            percent: if warm { 14.0 } else { 78.0 },
            status: if warm { "Discharging" } else { "Charging" }.into(),
            health: Some(91.0),
            cycles: Some(212),
            watts: Some(wave(30.0, 4.0, 18.0)),
            seconds_left: None,
        }),
        apps: vec![
            app("firefox", "Firefox", cpu * 0.45, 2 * GIB + GIB / 3, 4.2),
            app("code", "Code", cpu * 0.25, GIB + GIB / 2, 2.6),
            app("kitty", "kitty", cpu * 0.08, GIB / 8, 0.4),
            app("wayfire", "Wayfire", cpu * 0.06, GIB / 5, 0.9),
            app("telegram", "Telegram", cpu * 0.03, GIB / 3, 0.3),
            app("mpv", "mpv", cpu * 0.02, GIB / 6, 0.2),
        ],
        card: None,
    };
    serde_json::to_string(&snapshot).unwrap_or_default()
}

fn main() {
    let args = guard::private_bus_only("fake_stats", "org.autark.Stats1");
    let fast = args.iter().any(|a| a == "fast");
    let warm = args.iter().any(|a| a == "warm");
    let shared = Arc::new(Shared {
        watchers: Mutex::new(HashSet::new()),
        interval_ms: AtomicU64::new(2000),
        warm,
    });
    let served = gtk::glib::MainContext::default().block_on({
        let shared = shared.clone();
        async move {
            let connection = zbus::connection::Builder::session()
                .name("org.autark.Stats1")
                .serve_at(
                    PATH,
                    Control {
                        shared: shared.clone(),
                    },
                )
                .build()
                .await?;
            let emitter = SignalEmitter::new(&connection, PATH)?;
            let mut tick = now();
            loop {
                let wait = if fast {
                    200
                } else {
                    shared.interval_ms.load(Ordering::Relaxed)
                };
                gtk::glib::timeout_future(Duration::from_millis(wait)).await;
                tick += if fast { 5 } else { wait / 1000 };
                if shared.watchers.lock().unwrap().is_empty() {
                    continue;
                }
                let _ = Control::updated(&emitter, &reading(tick, shared.warm)).await;
            }
            #[allow(unreachable_code)]
            zbus::Result::Ok(())
        }
    });
    if let Err(error) = served {
        eprintln!("fake_stats: {error}");
        std::process::exit(1);
    }
}
