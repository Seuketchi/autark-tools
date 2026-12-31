//! The feed from `autark-stats`: one `Snapshot` a second while the window is open, and the
//! last ten minutes kept for the charts.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use autark_common::stats::Snapshot;
use futures_util::StreamExt;
use gtk::glib;

pub mod model;

#[zbus::proxy(
    interface = "org.autark.Stats1",
    default_service = "org.autark.Stats1",
    default_path = "/org/autark/Stats1"
)]
trait Stats {
    fn watch(&self, interval_ms: u32) -> zbus::Result<()>;
    #[zbus(signal)]
    fn updated(&self, snapshot: &str) -> zbus::Result<()>;
}

pub enum Event {
    Snapshot(Box<Snapshot>),
    /// The service isn't there; the text says why.
    Unavailable(String),
}

/// What the feed hears: an update, or `autark-stats` coming (a new owner of its name) or going (none).
enum Heard {
    Update(Updated),
    Owner(bool),
}

/// Calls `on_event` with every update for as long as the main loop runs. When `autark-stats` restarts, the new one is
/// asked to watch again: it starts with no watchers, and would otherwise send nothing.
pub fn follow(on_event: impl Fn(Event) + 'static) {
    glib::spawn_future_local(async move {
        loop {
            let result = async {
                let connection = zbus::Connection::session().await?;
                let proxy = StatsProxy::new(&connection).await?;
                let updates = proxy.receive_updated().await?.map(Heard::Update);
                let owners = proxy
                    .inner()
                    .receive_owner_changed()
                    .await?
                    .map(|owner| Heard::Owner(owner.is_some()));
                let mut heard = futures_util::stream::select(updates, owners);
                proxy.watch(1000).await?;
                while let Some(heard) = heard.next().await {
                    match heard {
                        Heard::Update(update) => {
                            match serde_json::from_str::<Snapshot>(update.args()?.snapshot) {
                                Ok(snapshot) => on_event(Event::Snapshot(Box::new(snapshot))),
                                Err(err) => eprintln!("monitor: an update didn't parse: {err}"),
                            }
                        }
                        Heard::Owner(true) => proxy.watch(1000).await?,
                        Heard::Owner(false) => on_event(Event::Unavailable(
                            "autark-stats stopped; waiting for it to start again".to_owned(),
                        )),
                    }
                }
                zbus::Result::Ok(())
            };
            if let Err(err) = result.await {
                on_event(Event::Unavailable(format!(
                    "autark-stats isn't running ({err})"
                )));
            }
            glib::timeout_future(Duration::from_secs(5)).await;
        }
    });
}

#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub cpu: f64,
    pub memory: f64,
    pub watts: Option<f64>,
    pub disk_read: f64,
    pub disk_write: f64,
    pub received: f64,
    pub sent: f64,
    /// Use of the graphics card, 0 to 100; 0 while it sleeps.
    pub card: Option<f64>,
}

/// One app's share of a reading.
#[derive(Clone, Copy, Default)]
pub struct AppSample {
    /// Share of the whole laptop's processor, 0 to 100.
    pub cpu: f64,
    pub memory: u64,
    pub watts: Option<f64>,
    /// Read and written, when it can be read.
    pub disk: Option<f64>,
    /// How busy it keeps the graphics card, when it has it open.
    pub card: Option<f64>,
}

impl Sample {
    /// Read and written together.
    pub fn disk(&self) -> f64 {
        self.disk_read + self.disk_write
    }

    /// Received and sent together.
    pub fn network(&self) -> f64 {
        self.received + self.sent
    }
}

/// Ten minutes of readings, of the laptop and of each app, and how long each app has been busy.
#[derive(Default)]
pub struct History {
    pub samples: VecDeque<Sample>,
    apps: HashMap<String, VecDeque<AppSample>>,
    /// For how many milliseconds each busy app has been so.
    busy: HashMap<String, u64>,
    /// When the last reading was taken.
    time: Option<u64>,
}

const KEPT: usize = 600;
/// An app above this, in percent of a core, counts as busy.
const BUSY: f64 = 80.0;
/// How long an app stays busy before it's flagged, in milliseconds.
const FLAG_AFTER: u64 = 120_000;
/// The most one reading adds to that: a longer gap is time the laptop slept, or nothing was read.
const GAP: u64 = 5_000;

impl History {
    pub fn add(&mut self, snapshot: &Snapshot) {
        let memory = if snapshot.memory.total > 0 {
            snapshot.memory.used as f64 * 100.0 / snapshot.memory.total as f64
        } else {
            0.0
        };
        self.samples.push_back(Sample {
            cpu: snapshot.cpu.total,
            memory,
            watts: snapshot.power.as_ref().map(|power| power.watts),
            disk_read: snapshot.disk.read as f64,
            disk_write: snapshot.disk.write as f64,
            received: snapshot.network.read as f64,
            sent: snapshot.network.write as f64,
            // A sleeping card is not asked how busy it is: it is doing nothing.
            card: snapshot.card.as_ref().and_then(
                |card| {
                    if card.awake { card.busy } else { Some(0.0) }
                },
            ),
        });
        while self.samples.len() > KEPT {
            self.samples.pop_front();
        }
        let passed = self
            .time
            .map_or(0, |then| snapshot.time.saturating_sub(then).min(GAP));
        self.time = Some(snapshot.time);
        self.busy.retain(|id, _| {
            snapshot
                .apps
                .iter()
                .any(|app| &app.id == id && app.cpu >= BUSY)
        });
        for app in snapshot.apps.iter().filter(|app| app.cpu >= BUSY) {
            self.busy
                .entry(app.id.clone())
                .and_modify(|busy| *busy += passed)
                .or_insert(0);
        }
        self.apps
            .retain(|id, _| snapshot.apps.iter().any(|app| &app.id == id));
        let cores = snapshot.cpu.cores.len().max(1) as f64;
        for app in &snapshot.apps {
            let series = self.apps.entry(app.id.clone()).or_default();
            series.push_back(AppSample {
                cpu: app.cpu / cores,
                memory: app.memory,
                watts: app.watts,
                disk: (!app.disk_unknown).then(|| (app.disk.read + app.disk.write) as f64),
                card: app.card.and_then(|card| card.busy),
            });
            while series.len() > KEPT {
                series.pop_front();
            }
        }
    }

    /// The last ten minutes of one app that is still there, oldest first.
    pub fn app(&self, id: &str) -> Option<&VecDeque<AppSample>> {
        self.apps.get(id)
    }

    /// "Busy for 14 min" for an app that has stayed busy.
    pub fn flag(&self, id: &str) -> Option<String> {
        let busy = *self.busy.get(id)?;
        (busy >= FLAG_AFTER).then(|| format!("Busy for {} min", busy / 60_000))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Instant;

    use autark_common::stats::{App, Card, CardUse, Cpu, Rate};

    use super::*;

    fn reading(time: u64, apps: &[(&str, f64)]) -> Snapshot {
        Snapshot {
            time,
            cpu: Cpu {
                total: 50.0,
                cores: vec![50.0; 4],
                temperature: None,
            },
            disk: Rate { read: 3, write: 4 },
            network: Rate { read: 5, write: 6 },
            apps: apps
                .iter()
                .map(|&(id, cpu)| App {
                    id: id.into(),
                    cpu,
                    memory: 10,
                    disk: Rate { read: 1, write: 2 },
                    disk_unknown: id == "b",
                    ..App::default()
                })
                .collect(),
            ..Snapshot::default()
        }
    }

    #[test]
    fn each_app_has_its_own_history_until_it_leaves() {
        let mut history = History::default();
        history.add(&reading(1_000, &[("a", 200.0), ("b", 0.0)]));
        history.add(&reading(2_000, &[("a", 100.0), ("b", 0.0)]));
        let a = history.app("a").expect("a's history");
        // A share of the laptop: 200% of a core on four cores.
        assert_eq!(a.iter().map(|s| s.cpu).collect::<Vec<_>>(), [50.0, 25.0]);
        assert_eq!((a[0].memory, a[0].disk), (10, Some(3.0)));
        assert_eq!(history.app("b").expect("b's history")[0].disk, None);
        assert_eq!(history.samples[0].disk(), 7.0);
        assert_eq!(history.samples[0].network(), 11.0);
        history.add(&reading(3_000, &[("b", 0.0)]));
        assert!(history.app("a").is_none());
        assert_eq!(history.app("b").map(VecDeque::len), Some(3));
        // Ten minutes are kept.
        for second in 4..700 {
            history.add(&reading(second * 1_000, &[("b", 0.0)]));
        }
        assert_eq!(history.app("b").map(VecDeque::len), Some(KEPT));
        assert_eq!(history.samples.len(), KEPT);
    }

    #[test]
    fn the_cards_use_is_kept_with_nothing_while_it_sleeps() {
        let mut history = History::default();
        let on = |busy| {
            Some(CardUse {
                busy: Some(busy),
                memory: None,
            })
        };
        let mut awake = reading(1_000, &[("a", 0.0), ("b", 0.0)]);
        awake.card = Some(Card {
            awake: true,
            busy: Some(72.0),
            ..Card::default()
        });
        awake.apps[0].card = on(64.0);
        history.add(&awake);
        let mut asleep = reading(2_000, &[("a", 0.0), ("b", 0.0)]);
        asleep.card = Some(Card::default());
        asleep.apps[0].card = on(0.0);
        history.add(&asleep);
        // Awake without saying how busy, and then no card at all.
        let mut mute = reading(3_000, &[("a", 0.0), ("b", 0.0)]);
        mute.card = Some(Card {
            awake: true,
            ..Card::default()
        });
        history.add(&mute);
        history.add(&reading(4_000, &[("a", 0.0), ("b", 0.0)]));
        let whole: Vec<_> = history.samples.iter().map(|s| s.card).collect();
        assert_eq!(whole, [Some(72.0), Some(0.0), None, None]);
        let app = |id| -> Vec<_> {
            let series = history.app(id).expect("its history");
            series.iter().map(|s| s.card).collect()
        };
        assert_eq!(app("a"), [Some(64.0), Some(0.0), None, None]);
        assert_eq!(app("b"), [None; 4]);
    }

    #[test]
    fn an_app_busy_for_two_minutes_is_flagged() {
        let mut history = History::default();
        for second in 0..=120 {
            assert_eq!(history.flag("a"), None, "{second}");
            history.add(&reading(second * 1_000, &[("a", 90.0)]));
        }
        assert_eq!(history.flag("a").as_deref(), Some("Busy for 2 min"));
        // Time the laptop slept is not time it was busy.
        history.add(&reading(3_600_000, &[("a", 90.0)]));
        assert_eq!(history.flag("a").as_deref(), Some("Busy for 2 min"));
        history.add(&reading(3_601_000, &[("a", 10.0)]));
        history.add(&reading(3_602_000, &[("a", 90.0)]));
        assert_eq!(history.flag("a"), None);
    }

    /// A stand-in for autark-stats that counts its watchers.
    struct Fake(Arc<AtomicU32>);

    #[zbus::interface(name = "org.autark.Stats1")]
    impl Fake {
        fn watch(&self, _interval_ms: u32) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    async fn serve(watches: Arc<AtomicU32>) -> zbus::Connection {
        zbus::connection::Builder::session()
            .name("org.autark.Stats1")
            .serve_at("/org/autark/Stats1", Fake(watches))
            .build()
            .await
            .expect("a session bus")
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
    #[ignore = "needs a session bus of its own: dbus-run-session -- cargo test -- --ignored"]
    fn a_restarted_service_is_asked_to_watch_again() {
        let context = glib::MainContext::default();
        let _owner = context.acquire().expect("the main context");
        let snapshots = Rc::new(Cell::new(0));
        let first = Arc::new(AtomicU32::new(0));
        let service = context.block_on(serve(first.clone()));
        follow({
            let snapshots = snapshots.clone();
            move |event| {
                if let Event::Snapshot(_) = event {
                    snapshots.set(snapshots.get() + 1);
                }
            }
        });
        until(&context, "the first service is watched", || {
            first.load(Ordering::SeqCst) == 1
        });

        // autark-stats restarts: the old one leaves the bus, a new one takes the name.
        drop(service);
        let second = Arc::new(AtomicU32::new(0));
        let service = context.block_on(serve(second.clone()));
        until(&context, "the restarted service is watched", || {
            second.load(Ordering::SeqCst) >= 1
        });
        let json = serde_json::to_string(&Snapshot::default()).expect("json");
        context
            .block_on(service.emit_signal(
                None::<()>,
                "/org/autark/Stats1",
                "org.autark.Stats1",
                "Updated",
                &(json.as_str(),),
            ))
            .expect("an update");
        until(&context, "its update arrives", || snapshots.get() == 1);
    }
}
