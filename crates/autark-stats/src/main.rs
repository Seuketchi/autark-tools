//! System metrics over D-Bus (`org.autark.Stats1`): CPU, memory, disk, network, battery health,
//! and each app's share of them from its cgroup, with an energy estimate. It reads only while
//! something is watching, so it costs nothing when no one looks.

mod alerts;
mod card;
mod nvml;
mod oom;
mod power;
mod psi;
mod reload;
mod sample;
mod server;
mod space;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use zbus::object_server::SignalEmitter;

use sample::Sampler;
use server::Stats;

fn main() {
    if let Err(err) = async_io::block_on(run()) {
        eprintln!("stats: {err}");
        std::process::exit(1);
    }
}

async fn run() -> zbus::Result<()> {
    let (wake, woken) = async_channel::unbounded();
    let rewake = wake.clone();
    let stats = Stats {
        watchers: Arc::default(),
        sampler: Arc::new(Mutex::new(Sampler::new())),
        latest: Arc::default(),
        helper: Arc::default(),
        wake,
    };
    let (watchers, sampler, latest, helper) = (
        stats.watchers.clone(),
        stats.sampler.clone(),
        stats.latest.clone(),
        stats.helper.clone(),
    );
    let connection = zbus::connection::Builder::session()
        .name("org.autark.Stats1")
        .serve_at(server::PATH, stats)
        .build()
        .await?;

    // A watcher that leaves the bus stops counting.
    let departures = {
        let (connection, watchers) = (connection.clone(), watchers.clone());
        async move {
            let mut changes = zbus::fdo::DBusProxy::new(&connection)
                .await?
                .receive_name_owner_changed()
                .await?;
            while let Some(change) = changes.next().await {
                let Ok(args) = change.args() else { continue };
                if args.new_owner().is_none()
                    && watchers
                        .lock()
                        .unwrap()
                        .remove(args.name().as_str())
                        .is_some()
                {
                    let _ = rewake.try_send(());
                }
            }
            zbus::Result::Ok(())
        }
    };

    let polling_connection = connection.clone();
    let polling = async move {
        let connection = polling_connection;
        let emitter = SignalEmitter::new(&connection, server::PATH)?;
        loop {
            let interval = watchers.lock().unwrap().values().min().copied();
            let Some(interval) = interval else {
                // Nobody is looking: let go of the graphics card, and sleep until someone calls Watch.
                let_go_of_card(sampler.clone()).await;
                let _ = woken.recv().await;
                continue;
            };
            let watts = helper.watts().await;
            let sampler = sampler.clone();
            let snapshot = blocking::unblock(move || sampler.lock().unwrap().sample(watts)).await;
            let json = serde_json::to_string(&snapshot).unwrap_or_default();
            *latest.lock().unwrap() = json.clone();
            if let Err(err) = Stats::updated(&emitter, &json).await {
                eprintln!("stats: sending an update: {err}");
            }
            // Until the next reading, or sooner if the watchers change.
            let tick = std::pin::pin!(async_io::Timer::after(Duration::from_millis(
                interval.into()
            )));
            let change = std::pin::pin!(woken.recv());
            futures_util::future::select(tick, change).await;
        }
        #[allow(unreachable_code)]
        zbus::Result::Ok(())
    };

    // A failure of a watch is reported and leaves the metrics, and the other watches, running.
    let actions = server::Actions::default();
    let pressure = async {
        if let Err(err) = watch_pressure(connection.clone(), actions.clone()).await {
            eprintln!("stats: not watching memory pressure: {err}");
        }
        zbus::Result::Ok(())
    };
    let space = async {
        if let Err(err) = watch_space(connection.clone(), actions.clone()).await {
            eprintln!("stats: not watching free space: {err}");
        }
        zbus::Result::Ok(())
    };
    // Alerts about the processor: overloaded for minutes (the kernel wakes us), and hot (a slow look).
    let alerts = async {
        let config = alerts::Config::load();
        let follower = match reload::Follower::new(autark_common::config::paths("alerts")) {
            Ok(follower) => Some(follower),
            Err(err) => {
                eprintln!("stats: not following alerts.toml, a change waits for a restart: {err}");
                None
            }
        };
        if let Err(err) = watch_alerts(connection.clone(), actions.clone(), config, follower).await
        {
            eprintln!("stats: not watching the processor: {err}");
        }
        zbus::Result::Ok(())
    };
    // Without the button handler the notices still come; the user opens the tool by hand.
    let buttons = async {
        if let Err(err) = watch_buttons(connection.clone(), actions.clone()).await {
            eprintln!("stats: the notices' buttons won't work: {err}");
        }
        zbus::Result::Ok(())
    };

    // Apps the kernel killed because memory ran out.
    let kills = async {
        watch_kills(connection.clone()).await;
        zbus::Result::Ok(())
    };

    futures_util::try_join!(departures, polling, pressure, space, alerts, buttons, kills)?;
    Ok(())
}

/// Whether a pressure change that would be asked about is: not with `memory` off in `alerts.toml` (the first of
/// `paths` that reads), which is looked at then, so the switch counts at once.
fn may_ask_about_memory(ask: bool, paths: &[std::path::PathBuf]) -> bool {
    ask && alerts::Config::load_from(paths).memory
}

/// Reads memory pressure on a thread of its own (it waits on the kernel), emits `Pressure` when the level changes,
/// and at a high level asks the user, with a notice whose button opens Force Quit. It closes nothing itself.
async fn watch_pressure(
    connection: zbus::Connection,
    actions: server::Actions,
) -> zbus::Result<()> {
    let (changes_in, changes) = async_channel::unbounded();
    let thread = std::thread::Builder::new()
        .name("pressure".to_owned())
        .spawn(move || {
            let mut machine = psi::Machine::default();
            psi::watch(
                || {
                    let kernel = psi::Kernel::open()?;
                    if !kernel.has_triggers() {
                        eprintln!("stats: no pressure triggers allowed; looking every few seconds");
                    }
                    Some(kernel)
                },
                &mut machine,
                std::time::Instant::now,
                |change| {
                    let _ = changes_in.send_blocking(change);
                },
                |wait| {
                    std::thread::sleep(wait);
                    true
                },
            );
        });
    if let Err(err) = thread {
        eprintln!("stats: starting the pressure thread: {err}");
        return Ok(());
    }

    let notice = Arc::new(AtomicU32::new(0));
    let signals = async move {
        let emitter = SignalEmitter::new(&connection, server::PATH)?;
        while let Ok(change) = changes.recv().await {
            let (some, full) = (change.reading.some.avg10, change.reading.full.avg10);
            if let Err(err) = Stats::pressure(&emitter, change.level.name(), some, full).await {
                eprintln!("stats: sending a pressure change: {err}");
            }
            let replaced = notice.load(Ordering::Relaxed);
            let ask = may_ask_about_memory(change.ask, &autark_common::config::paths("alerts"));
            match server::notice_step(change.level, ask, replaced) {
                server::NoticeStep::Ask => match server::ask(&connection, replaced).await {
                    Ok(id) => {
                        notice.store(id, Ordering::Relaxed);
                        let mut actions = actions.lock().unwrap();
                        actions.remove(&replaced);
                        actions.insert(id, server::Action::ForceQuit);
                    }
                    Err(err) => eprintln!("stats: asking about memory: {err}"),
                },
                // Memory is fine again: the notice no longer applies.
                server::NoticeStep::Close(shown) => {
                    notice.store(0, Ordering::Relaxed);
                    actions.lock().unwrap().remove(&shown);
                    let closed = async {
                        server::NotificationsProxy::new(&connection)
                            .await?
                            .close_notification(shown)
                            .await
                    };
                    if let Err(err) = closed.await {
                        eprintln!("stats: closing the memory notice: {err}");
                    }
                }
                server::NoticeStep::Leave => {}
            }
        }
        zbus::Result::Ok(())
    };
    signals.await
}

/// Tells the user when the kernel kills one of their apps because memory ran out: looks every few seconds.
async fn watch_kills(connection: zbus::Connection) {
    let uid = std::fs::metadata("/proc/self")
        .map_or(0, |meta| std::os::unix::fs::MetadataExt::uid(&meta));
    let root = std::path::PathBuf::from(format!("/sys/fs/cgroup/user.slice/user-{uid}.slice"));
    let start = root.clone();
    let Some(mut watch) = apart(move || oom::Watch::start(&start)).await else {
        return;
    };
    loop {
        async_io::Timer::after(Duration::from_secs(5)).await;
        let root = root.clone();
        let Some((back, found)) = apart(move || {
            let found = watch.look(&root);
            (watch, found)
        })
        .await
        else {
            return;
        };
        watch = back;
        for unit in found {
            let app = (!unit.is_empty()).then(|| {
                let (name, _) = sample::name_for(&unit);
                name.split('\u{0}').next().unwrap_or_default().to_owned()
            });
            let (summary, body) = oom::notice(app.as_deref().filter(|name| !name.is_empty()));
            let mut hints = std::collections::HashMap::new();
            hints.insert("urgency", zbus::Variant::from(1u8));
            hints.insert("desktop-entry", zbus::Variant::from("autark-monitor"));
            let sent = async {
                server::NotificationsProxy::new(&connection)
                    .await?
                    .notify(
                        "Autark",
                        0,
                        "dialog-warning",
                        &summary,
                        &body,
                        &[],
                        hints,
                        -1,
                    )
                    .await
            };
            if let Err(err) = sent.await {
                eprintln!("stats: telling about an app killed for memory: {err}");
            }
        }
    }
}

/// Runs `work` on a thread of its own and waits for the answer, `None` if it panicked. For the looks that happen every
/// few minutes: the thread is gone when the work is, where a thread of `blocking`'s pool stays and wakes twice a second
/// for good, which is a cost while nobody is looking.
async fn apart<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, answer) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("look".to_owned())
        .spawn(move || {
            let _ = done.send_blocking(work());
        })
        .ok()?;
    answer.recv().await.ok()
}

/// Lets go of the graphics card, for when nobody is looking.
async fn let_go_of_card(sampler: Arc<Mutex<Sampler>>) {
    // Not on a thread of `blocking`'s pool, which would stay while nobody is looking.
    let _ = apart(move || sampler.lock().unwrap().let_go()).await;
}

/// What the processor alerts say, for the notices.
enum Alert {
    Cpu(alerts::CpuChange),
    Temperature(alerts::TempChange),
}

/// A running CPU alert: its thread, ended by firing the stop.
struct CpuAlert {
    stop: std::sync::Arc<alerts::Stop>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CpuAlert {
    /// Starts the thread, if the alert is on.
    fn start(config: &alerts::Config, tell: &async_channel::Sender<Alert>) -> Option<Self> {
        if !config.cpu {
            return None;
        }
        let stop = alerts::Stop::new()
            .inspect_err(|err| eprintln!("stats: starting the processor thread: {err}"))
            .ok()?;
        let (for_thread, tell, thread_stop) = (config.clone(), tell.clone(), stop.clone());
        let started = std::thread::Builder::new()
            .name("cpu-alert".to_owned())
            .spawn(move || watch_cpu(&for_thread, &tell, &thread_stop));
        match started {
            Ok(thread) => Some(Self {
                stop,
                thread: Some(thread),
            }),
            Err(err) => {
                eprintln!("stats: starting the processor thread: {err}");
                None
            }
        }
    }

    /// Ends the thread and waits until it has, so nothing it was about to say can come after what is said next. It
    /// returns at once: the stop wakes its `poll`. Blocks, so call it off the executor (see [`apart`]).
    fn end(mut self) {
        self.stop.fire();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for CpuAlert {
    fn drop(&mut self) {
        self.stop.fire();
    }
}

/// The temperature alert: looks every minute or so, when there is a sensor to look at. It never ends; a config that
/// turns it off, or a machine with no sensor, leaves it waiting for ever, to be dropped when the config changes.
async fn watch_temperature(config: alerts::Config, tell: async_channel::Sender<Alert>) {
    if config.temperature {
        let sensors = apart(|| alerts::read_sensors(std::path::Path::new("/sys")))
            .await
            .unwrap_or_default();
        if sensors.is_empty() {
            eprintln!("stats: no processor temperature sensor; not watching the temperature");
        } else {
            let mut machine = alerts::TempMachine::new(config.temperature_celsius);
            loop {
                let sensors = apart(|| alerts::read_sensors(std::path::Path::new("/sys")))
                    .await
                    .unwrap_or_default();
                if let Some(change) = machine.update(alerts::hottest(&sensors)) {
                    let _ = tell.send(Alert::Temperature(change)).await;
                }
                async_io::Timer::after(config.check_every()).await;
            }
        }
    }
    std::future::pending::<()>().await;
}

/// The processor alerts. The CPU one is on a thread of its own that sleeps in `poll` until the kernel says tasks have been
/// waiting for a processor, and does nothing otherwise; the temperature one looks every minute or so, when there is a
/// sensor to look at. Both send a notice once per episode, replacing the last of its kind, and take it down when over.
///
/// While `follower` sees `alerts.toml` change, the alert whose settings changed is started again with the new ones (the
/// other keeps its episode), and the notice it had up is taken down, since it was about the old limit.
async fn watch_alerts(
    connection: zbus::Connection,
    actions: server::Actions,
    mut config: alerts::Config,
    follower: Option<reload::Follower>,
) -> zbus::Result<()> {
    let (tell, told) = async_channel::unbounded();
    let follow = async {
        let mut follower = follower;
        let mut cpu = CpuAlert::start(&config, &tell);
        let mut temperature = Box::pin(watch_temperature(config.clone(), tell.clone()));
        loop {
            // The temperature alert runs while this waits for the file to change; it never finishes by itself.
            let waited = {
                let changed = async {
                    match &follower {
                        Some(follower) => follower.changed().await,
                        None => std::future::pending().await,
                    }
                };
                let mut changed = std::pin::pin!(changed);
                match futures_util::future::select(temperature.as_mut(), changed.as_mut()).await {
                    futures_util::future::Either::Right((waited, _)) => waited,
                    futures_util::future::Either::Left(_) => return,
                }
            };
            if let Err(err) = waited {
                eprintln!(
                    "stats: lost the watch on alerts.toml; a change waits for a restart: {err}"
                );
                follower = None;
                continue;
            }
            let new = alerts::Config::load();
            if new == config {
                continue;
            }
            if config.cpu_differs(&new) {
                // Ends the old thread before anything is said about it, so it cannot report after the notice is taken
                // down; the notice it had up was about the old limit.
                if let Some(old) = cpu.take() {
                    let _ = apart(move || old.end()).await;
                }
                let _ = tell.send(Alert::Cpu(alerts::CpuChange::Over)).await;
                cpu = CpuAlert::start(&new, &tell);
            }
            if config.temperature_differs(&new) {
                let _ = tell
                    .send(Alert::Temperature(alerts::TempChange::Cooled))
                    .await;
                temperature = Box::pin(watch_temperature(new.clone(), tell.clone()));
            }
            config = new;
        }
    };
    let notices = async {
        // The notice up for each kind (0 cpu, 1 temperature), to replace and to take down.
        let mut up = [0u32; 2];
        while let Ok(alert) = told.recv().await {
            let (kind, text) = match &alert {
                Alert::Cpu(alerts::CpuChange::Overloaded { minutes }) => {
                    (0, Some(alerts::cpu_text(*minutes)))
                }
                Alert::Temperature(alerts::TempChange::Hot { label, celsius }) => {
                    (1, Some(alerts::temperature_text(label, *celsius)))
                }
                Alert::Cpu(alerts::CpuChange::Over) => (0, None),
                Alert::Temperature(alerts::TempChange::Cooled) => (1, None),
            };
            let replaced = up[kind];
            match text {
                Some(text) => match server::notify_alert(&connection, &text, replaced).await {
                    Ok(id) => {
                        up[kind] = id;
                        let mut actions = actions.lock().unwrap();
                        actions.remove(&replaced);
                        actions.insert(id, server::Action::OpenMonitor);
                    }
                    Err(err) => eprintln!("stats: telling about the processor: {err}"),
                },
                None if replaced != 0 => {
                    up[kind] = 0;
                    actions.lock().unwrap().remove(&replaced);
                    let closed = async {
                        server::NotificationsProxy::new(&connection)
                            .await?
                            .close_notification(replaced)
                            .await
                    };
                    if let Err(err) = closed.await {
                        eprintln!("stats: closing a processor notice: {err}");
                    }
                }
                None => {}
            }
        }
    };
    futures_util::future::join(follow, notices).await;
    Ok(())
}

/// The CPU thread: sets the trigger and follows it, until `stop` is fired. Without a trigger it says so and ends; it never
/// polls.
fn watch_cpu(
    config: &alerts::Config,
    tell: &async_channel::Sender<Alert>,
    stop: &std::sync::Arc<alerts::Stop>,
) {
    let mut machine = alerts::CpuMachine::new(config.cpu_minutes);
    loop {
        match alerts::Trigger::open(&config.cpu_trigger(), stop.clone()) {
            Some(mut trigger) => {
                while alerts::cpu_step(
                    &mut trigger,
                    &mut machine,
                    std::time::Instant::now,
                    |change| {
                        let _ = tell.send_blocking(Alert::Cpu(change));
                    },
                ) {}
                if stop.is_set() {
                    return;
                }
                eprintln!("stats: lost the processor pressure source; looking for one again");
            }
            None => {
                eprintln!(
                    "stats: no processor pressure trigger allowed; not watching for overload"
                );
                return;
            }
        }
        if stop.wait(Some(psi::REOPEN)) {
            return;
        }
        machine = alerts::CpuMachine::new(config.cpu_minutes);
    }
}

/// Runs the program of a notice's button when it is pressed: one of ours, by id, and only its own button.
async fn watch_buttons(connection: zbus::Connection, actions: server::Actions) -> zbus::Result<()> {
    let mut invoked = server::NotificationsProxy::new(&connection)
        .await?
        .receive_action_invoked()
        .await?;
    while let Some(signal) = invoked.next().await {
        let Ok(args) = signal.args() else { continue };
        let Some(action) = server::pressed(&actions, *args.id(), args.action_key()) else {
            continue;
        };
        let command = action.command();
        // `autark-launch` returns once the app runs; waiting for it leaves no zombie.
        let ran = blocking::unblock(move || {
            std::process::Command::new(&command[0])
                .args(&command[1..])
                .status()
        })
        .await;
        if let Err(err) = ran {
            eprintln!("stats: running {:?}: {err}", action.command());
        }
    }
    Ok(())
}

/// Looks at free space on a slow timer, emits `Space` when a filesystem crosses a line, and sends a notice offering
/// to free up space when it gets worse. It deletes nothing.
async fn watch_space(connection: zbus::Connection, actions: server::Actions) -> zbus::Result<()> {
    let emitter = SignalEmitter::new(&connection, server::PATH)?;
    let mut machine = space::Machine::default();
    // The notice up for each filesystem, by its first mount, to replace and to take down.
    let mut notices: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    loop {
        let looked = apart({
            let mut machine = std::mem::take(&mut machine);
            move || {
                let changes = space::check(
                    &mut machine,
                    &space::MOUNTS,
                    space::statvfs,
                    |mount, err| eprintln!("stats: free space on {mount}: {err}"),
                );
                (machine, changes)
            }
        })
        .await;
        // A look that panicked gives nothing, and the next one starts afresh.
        let (looked_machine, changes) = looked.unwrap_or_default();
        machine = looked_machine;
        for change in changes {
            if let Err(err) = Stats::space(&emitter, &change.mount, change.tier.name()).await {
                eprintln!("stats: sending a space change: {err}");
            }
            let replaced = notices.get(&change.mount).copied().unwrap_or(0);
            if change.notice {
                let urgent = change.tier == space::Tier::Critical;
                match server::notify_space(
                    &connection,
                    &change.mount,
                    change.free_percent,
                    urgent,
                    replaced,
                )
                .await
                {
                    Ok(id) => {
                        notices.insert(change.mount.clone(), id);
                        let mut actions = actions.lock().unwrap();
                        actions.remove(&replaced);
                        actions.insert(id, server::Action::FreeUp(change.mount.clone()));
                    }
                    Err(err) => {
                        eprintln!("stats: telling about free space on {}: {err}", change.mount)
                    }
                }
            } else if change.recovered && replaced != 0 {
                // Space is back: the notice about it has done its work.
                notices.remove(&change.mount);
                actions.lock().unwrap().remove(&replaced);
                let closed = async {
                    server::NotificationsProxy::new(&connection)
                        .await?
                        .close_notification(replaced)
                        .await
                };
                if let Err(err) = closed.await {
                    eprintln!("stats: closing a free-space notice: {err}");
                }
            }
        }
        async_io::Timer::after(machine.next_check()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_asked_about_only_while_its_switch_is_on() {
        let file = std::env::temp_dir().join(format!("autark-stats-memory-{}.toml", std::process::id()));
        let paths = [file.clone()];
        // No file at all: on.
        assert!(may_ask_about_memory(true, &paths));
        assert!(!may_ask_about_memory(false, &paths));
        std::fs::write(&file, "memory = false\n").unwrap();
        assert!(!may_ask_about_memory(true, &paths));
        std::fs::remove_file(&file).unwrap();
    }
}
