//! Idle timers and the low-battery warning. After `power.toml`'s minutes with no one at the laptop the screens
//! go off (back on at a touch), and later it sleeps through logind; the battery's timers apply while UPower
//! says it's on battery, the plugged-in ones otherwise. An app holding an idle inhibitor (a playing video)
//! holds both off. Once the screens are off it locks, at once or after `lock_after`, and after `lock_idle` minutes idle it
//! locks whatever the screens do; every timer starts afresh after a wake-up. When the battery falls
//! to the warning level, a notification says so, once per discharge; a fall to 5% also sleeps, hibernates or shuts
//! down if `critical_action` says to, a minute after a notice and not if it's plugged in by then. Starting, unplugging
//! or switching it on with the battery already that low only says so. `power.toml` is watched, so Settings'
//! changes apply at once. It also sets the CPU policy (see `qos`): on a hybrid CPU, background work is kept to the
//! efficiency cores while on battery, power-profiles-daemon's profile follows the power source, and the focused
//! app's scope gets a higher CPU weight after two seconds. Start it with the session.

mod config;
mod focus;
mod idle;
mod qos;

use futures_util::StreamExt;
use futures_util::future::{Either, select};
use std::time::Duration;

use config::{CRITICAL, CriticalAction, Power};
use idle::{Event, Idle, Timer};

#[zbus::proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower"
)]
trait UPower {
    #[zbus(property)]
    fn on_battery(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower.Device",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower/devices/DisplayDevice"
)]
trait Device {
    #[zbus(property)]
    fn percentage(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn is_present(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
    fn hibernate(&self, interactive: bool) -> zbus::Result<()>;
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
    fn get_session(&self, session_id: &str) -> zbus::Result<zbus::OwnedObjectPath>;
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait Session {
    fn lock(&self) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: std::collections::HashMap<&str, zbus::Variant<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
}

/// The user's systemd, on the session bus.
#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1"
)]
trait Systemd {
    fn set_unit_properties(
        &self,
        name: &str,
        runtime: bool,
        properties: &[(&str, zbus::Variant<'_>)],
    ) -> zbus::Result<()>;

    #[allow(clippy::type_complexity)]
    fn list_units_by_patterns(
        &self,
        states: &[&str],
        patterns: &[&str],
    ) -> zbus::Result<
        Vec<(
            String,
            String,
            String,
            String,
            String,
            String,
            zbus::OwnedObjectPath,
            u32,
            String,
            zbus::OwnedObjectPath,
        )>,
    >;
}

#[zbus::proxy(
    interface = "net.hadess.PowerProfiles",
    default_service = "net.hadess.PowerProfiles",
    default_path = "/net/hadess/PowerProfiles"
)]
trait PowerProfiles {
    #[zbus(property)]
    fn active_profile(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_active_profile(&self, profile: &str) -> zbus::Result<()>;
}

enum Woken {
    Idle(Vec<Event>),
    /// Long enough with the screens off to lock.
    Lock,
    Config,
    Supply(Option<Supply>),
    /// The grace before the critical-battery action has ended.
    Critical,
    /// The laptop woke from sleep.
    Resumed,
    /// Asked to stop (SIGTERM, SIGINT, SIGHUP).
    Stop,
}

/// UPower's `State` while the battery runs down.
const DISCHARGING: u32 = 2;

/// What UPower says: whether it's on battery, and the battery's charge if there is one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Supply {
    on_battery: bool,
    battery: Option<(f64, bool)>,
}

fn main() {
    if let Err(error) = async_io::block_on(daemon()) {
        eprintln!("power: {error}");
        std::process::exit(1);
    }
}

async fn daemon() -> Result<(), String> {
    let mut idle = Idle::connect()?;
    let mut power = Power::load();
    let mut changes = autark_common::changes::Changes::config("power")
        .map_err(|error| format!("watching power.toml: {error}"))?;
    // Stopping returns normally, so the screens come back on as `idle` is dropped.
    let mut signals = async_signal::Signals::new([
        async_signal::Signal::Term,
        async_signal::Signal::Int,
        async_signal::Signal::Hup,
    ])
    .map_err(|error| format!("signals: {error}"))?;
    let (qos_in, qos_events) = async_channel::unbounded();
    let qos_in_stop = qos_in.clone();
    let (supplies, supplied) = async_channel::unbounded();
    let watcher = supplies.clone();
    let (wakes, woke) = async_channel::unbounded();
    let upower = async move {
        futures_util::future::join(watch(watcher), watch_resume(wakes)).await;
        futures_util::future::pending::<()>().await;
    };

    let main = async move {
        let _keep = supplies;
        let mut supply = Supply::default();
        let mut warned = false;
        let mut critical = Critical::Unseen;
        // When the announced critical action happens.
        let mut critical_at: Option<std::time::Instant> = None;
        // When to lock, while the screens are off.
        let mut lock_at: Option<std::time::Instant> = None;
        arm(&mut idle, &power, supply.on_battery);
        loop {
            // What woke it, with the waits let go before it's handled.
            let woken = {
                let wayland = std::pin::pin!(idle.dispatch());
                let changed = std::pin::pin!(changes.next());
                let supplied = std::pin::pin!(supplied.recv());
                // Whichever of the lock and the critical action is due first; true for the action.
                let locking = std::pin::pin!(async {
                    let next = match (lock_at, critical_at) {
                        (Some(lock), Some(action)) => Some((lock.min(action), action <= lock)),
                        (Some(lock), None) => Some((lock, false)),
                        (None, Some(action)) => Some((action, true)),
                        (None, None) => None,
                    };
                    match next {
                        Some((at, action)) => {
                            async_io::Timer::at(at).await;
                            action
                        }
                        None => futures_util::future::pending().await,
                    }
                });
                let stop = std::pin::pin!(signals.next());
                let resumed = std::pin::pin!(woke.recv());
                match select(
                    select(select(wayland, locking), select(changed, supplied)),
                    select(stop, resumed),
                )
                .await
                {
                    Either::Left((Either::Left((Either::Left((events, _)), _)), _)) => {
                        Woken::Idle(events?)
                    }
                    Either::Left((Either::Left((Either::Right((action, _)), _)), _)) => {
                        if action {
                            Woken::Critical
                        } else {
                            Woken::Lock
                        }
                    }
                    Either::Left((Either::Right((Either::Left((changed, _)), _)), _)) => {
                        changed.map_err(|error| format!("watching power.toml: {error}"))?;
                        Woken::Config
                    }
                    Either::Left((Either::Right((Either::Right((update, _)), _)), _)) => {
                        Woken::Supply(update.ok())
                    }
                    Either::Right((Either::Left(_), _)) => Woken::Stop,
                    Either::Right((Either::Right(_), _)) => Woken::Resumed,
                }
            };
            let mut reset = false;
            match woken {
                Woken::Idle(events) => {
                    for event in events {
                        match event {
                            Event::Idle(Timer::ScreenOff) => {
                                idle.screens(true);
                                // A timer started afresh while the screens were off goes idle again
                                // later; the lock keeps the time from when they first went off.
                                if lock_at.is_none() {
                                    lock_at = power
                                        .lock_delay()
                                        .map(|delay| std::time::Instant::now() + delay);
                                }
                            }
                            Event::Back(Timer::ScreenOff) => {
                                idle.screens(false);
                                lock_at = None;
                            }
                            Event::Idle(Timer::Sleep) => suspend().await,
                            Event::Idle(Timer::Lock) => lock().await,
                            Event::Back(Timer::Sleep | Timer::Lock) => {}
                        }
                    }
                }
                Woken::Lock => {
                    lock_at = None;
                    lock().await;
                }
                Woken::Config => {
                    let loaded = Power::load();
                    let _ = qos_in.try_send(QosEvent::Config(loaded));
                    reset = loaded.timeouts(supply.on_battery) != power.timeouts(supply.on_battery)
                        || loaded.lock_idle != power.lock_idle;
                    let was = power.critical_action;
                    power = loaded;
                    warned = warn(&power, supply, warned).await;
                    let step = critical.observe(&power, supply, was);
                    settle(step, &mut critical_at).await;
                }
                Woken::Supply(Some(update)) => {
                    let _ = qos_in.try_send(QosEvent::Supply(update.on_battery));
                    reset = update.on_battery != supply.on_battery;
                    supply = update;
                    warned = warn(&power, supply, warned).await;
                    let step = critical.observe(&power, supply, power.critical_action);
                    settle(step, &mut critical_at).await;
                }
                Woken::Supply(None) => {}
                // A timer that fired before sleep does not fire again until someone touches the laptop, so a
                // laptop woken with no one at it would stay awake: every timer starts afresh.
                Woken::Resumed => {
                    reset = true;
                    let step = critical.resumed(&power, supply);
                    settle(step, &mut critical_at).await;
                }
                Woken::Critical => run_down(&mut critical, supply, &mut critical_at).await,
                Woken::Stop => return Ok(()),
            }
            if reset {
                arm(&mut idle, &power, supply.on_battery);
            }
        }
    };
    let initial = Power::load();
    let qos = run_qos(initial, qos_events);
    let rest = async {
        let result = match select(std::pin::pin!(upower), std::pin::pin!(main)).await {
            Either::Left(_) => Ok(()),
            Either::Right((result, _)) => result,
        };
        // Whatever ended it, the CPU policy is put back as it was.
        let _ = qos_in_stop.send(QosEvent::Stop).await;
        result
    };
    futures_util::future::join(rest, qos).await.0
}

/// Starts the screen-off, sleep and lock timers afresh for the power source.
fn arm(idle: &mut Idle, power: &Power, on_battery: bool) {
    let (screen_off, sleep) = power.timeouts(on_battery);
    idle.set(screen_off, sleep, power.lock_idle());
}

/// Sends on `wakes` each time logind says the laptop has woken. Gives up quietly without logind.
async fn watch_resume(wakes: async_channel::Sender<()>) {
    let watched = async {
        let connection = zbus::Connection::system().await?;
        let manager = ManagerProxy::new(&connection).await?;
        let mut sleeps = manager.receive_prepare_for_sleep().await?;
        while let Some(signal) = sleeps.next().await {
            if !signal.args()?.start {
                let _ = wakes.send(()).await;
            }
        }
        zbus::Result::Ok(())
    };
    if let Err(error) = watched.await {
        eprintln!("power: not watching for wake-ups: {error}");
    }
}

/// What the CPU policy hears from the rest of the daemon.
enum QosEvent {
    /// Whether it is on battery now, from UPower.
    Supply(bool),
    Config(Power),
    Stop,
}

/// `CPUWeight` back to the default: systemd's "unset" is the largest number.
const WEIGHT_UNSET: u64 = u64::MAX;

enum QosWoken {
    Event(Option<QosEvent>),
    Focus(Result<Option<String>, String>),
    Due,
}

/// Applies the CPU policy that `qos` decides: the cores `background.slice` may use and the power profile when the
/// power source changes, and the focused app's weight. Failures are reported and tried again at the next change.
async fn run_qos(mut power: Power, events: async_channel::Receiver<QosEvent>) {
    let topology = qos::Topology::detect(std::path::Path::new("/sys"));
    let systemd = async {
        let connection = zbus::Connection::session().await?;
        SystemdProxy::new(&connection).await
    }
    .await;
    let systemd = match systemd {
        Ok(systemd) => Some(systemd),
        Err(error) => {
            eprintln!("power: no user systemd, so no CPU policy: {error}");
            None
        }
    };
    let profiles = async {
        let connection = zbus::Connection::system().await?;
        PowerProfilesProxy::new(&connection).await
    }
    .await
    .ok();
    let mut focus = match focus::Focus::connect() {
        Ok(focus) => Some(focus),
        Err(error) => {
            eprintln!("power: no focus boost: {error}");
            None
        }
    };

    let mut on_battery: Option<bool> = None;
    // What was last applied, so only a change is sent. `None` for the cores means never set.
    let mut applied: (Option<Option<qos::CpuSet>>, Option<config::Profile>) = (None, None);
    let mut boost = qos::Boost::default();
    let mut due: Option<std::time::Instant> = None;
    if let Some(focus) = &focus
        && power.focus_boost
    {
        due = boost.focus(std::time::Instant::now(), focus.current());
    }
    loop {
        let woken = {
            let event = std::pin::pin!(events.recv());
            let moved = std::pin::pin!(async {
                match focus.as_mut() {
                    Some(focus) => focus.changed().await,
                    None => futures_util::future::pending().await,
                }
            });
            let timer = std::pin::pin!(async {
                match due {
                    Some(at) => async_io::Timer::at(at).await,
                    None => futures_util::future::pending().await,
                };
            });
            match select(select(event, moved), timer).await {
                Either::Left((Either::Left((event, _)), _)) => QosWoken::Event(event.ok()),
                Either::Left((Either::Right((moved, _)), _)) => QosWoken::Focus(moved),
                Either::Right(_) => QosWoken::Due,
            }
        };
        let mut replan = false;
        match woken {
            QosWoken::Event(Some(QosEvent::Supply(battery))) => {
                replan = on_battery != Some(battery);
                on_battery = Some(battery);
            }
            QosWoken::Event(Some(QosEvent::Config(loaded))) => {
                let was = power;
                power = loaded;
                replan = true;
                if was.focus_boost && !power.focus_boost {
                    due = None;
                    let changes = boost.restore();
                    set_weights(systemd.as_ref(), changes).await;
                } else if !was.focus_boost
                    && power.focus_boost
                    && let Some(focus) = &focus
                {
                    due = boost.focus(std::time::Instant::now(), focus.current());
                }
                // A setting that was off is looked at again from scratch.
                if was.efficient_cores != power.efficient_cores {
                    applied.0 = None;
                }
                if was.power_profiles != power.power_profiles
                    || was.battery_profile != power.battery_profile
                    || was.plugged_in_profile != power.plugged_in_profile
                {
                    applied.1 = None;
                }
            }
            QosWoken::Event(Some(QosEvent::Stop)) | QosWoken::Event(None) => {
                let changes = boost.restore();
                set_weights(systemd.as_ref(), changes).await;
                if let (Some(systemd), Some(Some(_))) = (&systemd, &applied.0) {
                    set_background_cpus(systemd, None).await;
                }
                return;
            }
            QosWoken::Focus(Ok(app)) => {
                if power.focus_boost {
                    due = boost.focus(std::time::Instant::now(), app);
                }
            }
            QosWoken::Focus(Err(error)) => {
                eprintln!("power: no focus boost: {error}");
                focus = None;
                due = None;
            }
            QosWoken::Due => {
                due = None;
                let units = match &systemd {
                    Some(systemd) => app_scopes(systemd).await,
                    None => Vec::new(),
                };
                let changes = boost.tick(std::time::Instant::now(), |app| {
                    qos::scopes_for(app, &units)
                });
                set_weights(systemd.as_ref(), changes).await;
            }
        }
        if let (true, Some(battery)) = (replan, on_battery) {
            let plan = qos::plan(&power, &topology, battery);
            if applied.0.as_ref() != Some(&plan.background_cpus) {
                // Not when the cores were never pinned and are not now: there is nothing to reset.
                let nothing = applied.0.is_none() && plan.background_cpus.is_none();
                let done = match &systemd {
                    Some(_) if nothing => true,
                    Some(systemd) => {
                        set_background_cpus(systemd, plan.background_cpus.as_ref()).await
                    }
                    None => false,
                };
                if done {
                    applied.0 = Some(plan.background_cpus.clone());
                }
            }
            if let (Some(profiles), Some(profile)) = (&profiles, plan.profile)
                && applied.1 != plan.profile
            {
                match profiles.set_active_profile(profile.name()).await {
                    Ok(()) => applied.1 = plan.profile,
                    Err(error) => {
                        eprintln!("power: setting the {} profile: {error}", profile.name())
                    }
                }
            }
        }
    }
}

/// Lets `background.slice` use only `cpus`, or all cores for `None`, until the session ends.
async fn set_background_cpus(systemd: &SystemdProxy<'_>, cpus: Option<&qos::CpuSet>) -> bool {
    let mask = cpus.map(qos::CpuSet::mask).unwrap_or_default();
    match systemd
        .set_unit_properties(
            "background.slice",
            true,
            &[("AllowedCPUs", zbus::Variant::from(mask))],
        )
        .await
    {
        Ok(()) => {
            match cpus {
                Some(cpus) => eprintln!("power: background.slice on CPUs {}", cpus.list()),
                None => eprintln!("power: background.slice on all CPUs"),
            }
            true
        }
        Err(error) => {
            eprintln!("power: AllowedCPUs on background.slice: {error}");
            false
        }
    }
}

/// The names of Autark's app scopes that are running.
async fn app_scopes(systemd: &SystemdProxy<'_>) -> Vec<String> {
    match systemd
        .list_units_by_patterns(&["active"], &["app-autark-*.scope"])
        .await
    {
        Ok(units) => units.into_iter().map(|unit| unit.0).collect(),
        Err(error) => {
            eprintln!("power: listing app scopes: {error}");
            Vec::new()
        }
    }
}

/// Raises or restores scopes' `CPUWeight`. A scope that has ended is not an error worth a message.
async fn set_weights(systemd: Option<&SystemdProxy<'_>>, changes: Vec<qos::Weight>) {
    let Some(systemd) = systemd else {
        return;
    };
    for change in changes {
        let (unit, weight) = match &change {
            qos::Weight::Boost(unit) => (unit, qos::BOOST_WEIGHT),
            qos::Weight::Restore(unit) => (unit, WEIGHT_UNSET),
        };
        let result = systemd
            .set_unit_properties(unit, true, &[("CPUWeight", zbus::Variant::from(weight))])
            .await;
        if let (Err(error), qos::Weight::Boost(_)) = (result, &change) {
            eprintln!("power: boosting {unit}: {error}");
        }
    }
}

/// Sends what UPower says, now and whenever it changes. Without UPower it's plugged in, with no battery.
async fn watch(supplies: async_channel::Sender<Supply>) {
    let Ok(connection) = zbus::Connection::system().await else {
        return;
    };
    let (Ok(upower), Ok(device)) = (
        UPowerProxy::new(&connection).await,
        DeviceProxy::new(&connection).await,
    ) else {
        return;
    };
    let mut on_battery = upower.receive_on_battery_changed().await;
    let mut percentage = device.receive_percentage_changed().await;
    let mut state = device.receive_state_changed().await;
    loop {
        let supply = read_supply(&upower, &device).await;
        if supplies.send(supply).await.is_err() {
            return;
        }
        let any = select(on_battery.next(), select(percentage.next(), state.next()));
        if let Either::Left((None, _)) = any.await {
            return;
        }
    }
}

/// What UPower says now.
async fn read_supply(upower: &UPowerProxy<'_>, device: &DeviceProxy<'_>) -> Supply {
    let battery = match device.is_present().await {
        Ok(true) => Some((
            device.percentage().await.unwrap_or(100.0),
            device.state().await.unwrap_or(0) == DISCHARGING,
        )),
        _ => None,
    };
    Supply {
        on_battery: upower.on_battery().await.unwrap_or(false),
        battery,
    }
}

/// [`read_supply`] on a connection of its own, for a look that doesn't wait for a change.
async fn read_now() -> Option<Supply> {
    let connection = zbus::Connection::system().await.ok()?;
    let upower = UPowerProxy::new(&connection).await.ok()?;
    let device = DeviceProxy::new(&connection).await.ok()?;
    Some(read_supply(&upower, &device).await)
}

/// Warns once when the battery reaches `low_battery` while running down; plugging in starts it again.
/// Returns whether it has warned this time.
async fn warn(power: &Power, supply: Supply, warned: bool) -> bool {
    let (now, warned) = low(power, supply, warned);
    if let Some(percentage) = now {
        notify(
            "Battery low",
            &format!("{percentage:.0}% left. Plug in soon."),
        )
        .await;
    }
    warned
}

/// An urgent notification from Power; failing to send one is only logged.
async fn notify(summary: &str, body: &str) {
    let sent = async {
        let connection = zbus::Connection::session().await?;
        let notifications = NotificationsProxy::new(&connection).await?;
        let hints = std::collections::HashMap::from([("urgency", zbus::Variant::U8(2))]);
        notifications
            .notify("Power", 0, "autark-power", summary, body, &[], hints, -1)
            .await
    };
    // A notification daemon that doesn't answer must not hold back what follows.
    match within(SLOW, sent).await {
        Some(Err(error)) => eprintln!("power: {}: {error}", summary.to_lowercase()),
        None => eprintln!("power: {}: no answer", summary.to_lowercase()),
        Some(Ok(_)) => {}
    }
}

/// Whether to warn now (with the charge), and whether it counts as warned afterwards.
fn low(power: &Power, supply: Supply, warned: bool) -> (Option<f64>, bool) {
    match supply.battery {
        Some((percentage, true))
            if power.low_battery > 0 && percentage <= f64::from(power.low_battery) =>
        {
            ((!warned).then_some(percentage), true)
        }
        _ => (None, false),
    }
}

/// How long between saying the battery is almost empty and doing something about it.
const GRACE: Duration = Duration::from_secs(60);
/// After the action was spent, the charge must be seen above this to arm it again.
const REARM: f64 = 7.0;
/// The most a notification or reading UPower may take: nothing waits on it longer.
const SLOW: Duration = Duration::from_secs(3);

/// Where the critical-battery action is. It only ever starts from a fall to [`CRITICAL`] that this run of the daemon
/// saw while discharging: starting, unplugging or switching the setting on with the battery already that low only
/// says so, so a laptop that boots at 3% cannot shut itself down again and again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Critical {
    /// Not seen yet since starting or plugging in.
    Unseen,
    /// Seen above the critical level, discharging: falling to it starts the countdown.
    Armed,
    /// Announced, and done when the grace ends unless plugging in or the setting says otherwise.
    Counting(CriticalAction),
    /// Done, or not to be done: it takes the charge above [`REARM`] or plugging in to arm it again.
    Spent,
    /// This action failed at this charge; the next change of charge announces it again, if the setting still says so.
    Failed(f64, CriticalAction),
}

/// What a reading of the battery asks the daemon to do about the critical level.
#[derive(Debug, PartialEq)]
enum Step {
    Nothing,
    /// Only say so: the battery is that low already, and the action is not for this.
    Notice(f64),
    /// Announce the action and start the grace.
    Start(f64, CriticalAction),
    /// The announced action is off.
    Cancel,
}

impl Critical {
    /// A new reading of the supply or the settings; `was` is the action before this reading.
    fn observe(&mut self, power: &Power, supply: Supply, was: CriticalAction) -> Step {
        let action = power.critical_action;
        let Some((percentage, true)) = supply.battery else {
            // Plugged in, or no battery: whatever was announced is off, and the next fall is a new one.
            let was_counting = matches!(self, Critical::Counting(_));
            *self = Critical::Unseen;
            return if was_counting {
                Step::Cancel
            } else {
                Step::Nothing
            };
        };
        let low = percentage <= f64::from(CRITICAL);
        match *self {
            Critical::Unseen if low => {
                *self = Critical::Spent;
                if action == CriticalAction::Nothing {
                    Step::Nothing
                } else {
                    Step::Notice(percentage)
                }
            }
            Critical::Unseen => {
                *self = Critical::Armed;
                Step::Nothing
            }
            Critical::Armed if !low => Step::Nothing,
            Critical::Armed if action == CriticalAction::Nothing => {
                *self = Critical::Spent;
                Step::Nothing
            }
            Critical::Armed => {
                *self = Critical::Counting(action);
                Step::Start(percentage, action)
            }
            Critical::Counting(announced) if action != announced => {
                *self = Critical::Spent;
                Step::Cancel
            }
            Critical::Counting(_) if !low => {
                *self = Critical::Armed;
                Step::Cancel
            }
            Critical::Counting(_) => Step::Nothing,
            Critical::Spent if percentage > REARM => {
                *self = Critical::Armed;
                Step::Nothing
            }
            // Switched on with the battery already low.
            Critical::Spent
                if low && was == CriticalAction::Nothing && action != CriticalAction::Nothing =>
            {
                Step::Notice(percentage)
            }
            Critical::Spent => Step::Nothing,
            Critical::Failed(..) if !low => {
                *self = Critical::Armed;
                Step::Nothing
            }
            // Not the action that failed any more: it was changed, and the change is not a fall.
            Critical::Failed(_, failed) if action != failed => {
                *self = Critical::Spent;
                Step::Nothing
            }
            // Again with the notice and the grace, as the first time.
            Critical::Failed(last, _) if percentage != last => {
                *self = Critical::Counting(action);
                Step::Start(percentage, action)
            }
            Critical::Failed(..) => Step::Nothing,
        }
    }

    /// The laptop woke: with the battery still at the critical level, it counts down again.
    fn resumed(&mut self, power: &Power, supply: Supply) -> Step {
        let action = power.critical_action;
        match supply.battery {
            Some((percentage, true))
                if percentage <= f64::from(CRITICAL) && action != CriticalAction::Nothing =>
            {
                *self = Critical::Counting(action);
                Step::Start(percentage, action)
            }
            Some((percentage, true)) => {
                *self = if percentage > f64::from(CRITICAL) {
                    Critical::Armed
                } else {
                    Critical::Spent
                };
                Step::Nothing
            }
            _ => {
                *self = Critical::Unseen;
                Step::Nothing
            }
        }
    }

    /// The grace has ended, and `supply` and `power` were just read again: what to do now, if anything still stands.
    fn due(&mut self, power: &Power, supply: Supply) -> Option<CriticalAction> {
        let Critical::Counting(announced) = *self else {
            return None;
        };
        match supply.battery {
            Some((percentage, true))
                if percentage <= f64::from(CRITICAL) && power.critical_action == announced =>
            {
                *self = Critical::Spent;
                Some(announced)
            }
            _ => {
                self.observe(power, supply, power.critical_action);
                None
            }
        }
    }
}

impl CriticalAction {
    /// "Sleeping in 60 s", "Could not shut down".
    fn doing(self) -> &'static str {
        match self {
            CriticalAction::Nothing => "Doing nothing",
            CriticalAction::Sleep => "Sleeping",
            CriticalAction::Hibernate => "Hibernating",
            CriticalAction::PowerOff => "Shutting down",
        }
    }

    fn to_do(self) -> &'static str {
        match self {
            CriticalAction::Nothing => "do nothing",
            CriticalAction::Sleep => "sleep",
            CriticalAction::Hibernate => "hibernate",
            CriticalAction::PowerOff => "shut down",
        }
    }
}

/// Carries out what a reading asked for. `due_at` is when the grace ends, set by a start and cleared by a cancel.
async fn settle(step: Step, due_at: &mut Option<std::time::Instant>) {
    match step {
        Step::Nothing => {}
        Step::Notice(charge) => {
            notify(
                "Battery almost empty",
                &format!("{charge:.0}% left. Plug in now."),
            )
            .await;
        }
        Step::Start(charge, action) => {
            *due_at = Some(std::time::Instant::now() + GRACE);
            notify(
                "Battery almost empty",
                &format!(
                    "{charge:.0}% left. {} in {} s. Plug in to cancel.",
                    action.doing(),
                    GRACE.as_secs()
                ),
            )
            .await;
        }
        Step::Cancel => *due_at = None,
    }
}

/// The grace has ended: the supply and the settings are read again, and the action is done if it still stands.
async fn run_down(state: &mut Critical, supply: Supply, due_at: &mut Option<std::time::Instant>) {
    *due_at = None;
    let fresh = within(SLOW, read_now()).await.flatten().unwrap_or(supply);
    let power = Power::load();
    let Some(action) = state.due(&power, fresh) else {
        return;
    };
    if let Err(error) = perform(action).await {
        let percentage = fresh.battery.map_or(0.0, |(percentage, _)| percentage);
        *state = Critical::Failed(percentage, action);
        notify(
            "Battery almost empty",
            &format!("Could not {}: {error}. Plug in now.", action.to_do()),
        )
        .await;
    }
}

/// Does `action` through logind.
async fn perform(action: CriticalAction) -> Result<(), String> {
    let done = match action {
        CriticalAction::Nothing => Ok(()),
        CriticalAction::Sleep => suspend_result().await,
        CriticalAction::Hibernate => match hibernate().await {
            // Without swap set up for it, sleeping beats staying on until the battery is empty.
            Err(error) => {
                eprintln!("power: hibernating: {error}; sleeping instead");
                notify(
                    "Battery almost empty",
                    &format!("Could not hibernate: {error}. Sleeping instead."),
                )
                .await;
                suspend_result().await
            }
            done => done,
        },
        CriticalAction::PowerOff => power_off().await,
    };
    done.map_err(|error| {
        eprintln!("power: {}: {error}", action.to_do());
        match error {
            zbus::Error::MethodError(_, Some(message), _) => message,
            error => error.to_string(),
        }
    })
}

/// `work`, or nothing if it takes longer than `limit`.
async fn within<T>(limit: Duration, work: impl std::future::Future<Output = T>) -> Option<T> {
    match select(
        std::pin::pin!(work),
        std::pin::pin!(async_io::Timer::after(limit)),
    )
    .await
    {
        Either::Left((done, _)) => Some(done),
        Either::Right(_) => None,
    }
}

/// Locks this session through logind, which `autark-lock --daemon` answers.
async fn lock() {
    let locked = async {
        let connection = zbus::Connection::system().await?;
        let path = ManagerProxy::new(&connection)
            .await?
            .get_session("auto")
            .await?;
        SessionProxy::builder(&connection)
            .path(path)
            .build()
            .await?
            .lock()
            .await
    };
    if let Err(error) = locked.await {
        eprintln!("power: locking: {error}");
    }
}

async fn suspend() {
    if let Err(error) = suspend_result().await {
        eprintln!("power: sleeping: {error}");
    }
}

async fn suspend_result() -> zbus::Result<()> {
    ManagerProxy::new(&zbus::Connection::system().await?)
        .await?
        .suspend(false)
        .await
}

async fn hibernate() -> zbus::Result<()> {
    ManagerProxy::new(&zbus::Connection::system().await?)
        .await?
        .hibernate(false)
        .await
}

async fn power_off() -> zbus::Result<()> {
    ManagerProxy::new(&zbus::Connection::system().await?)
        .await?
        .power_off(false)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(percentage: f64, discharging: bool) -> Supply {
        Supply {
            on_battery: discharging,
            battery: Some((percentage, discharging)),
        }
    }

    fn with(action: CriticalAction) -> Power {
        Power {
            critical_action: action,
            ..Power::default()
        }
    }

    const SLEEP: CriticalAction = CriticalAction::Sleep;

    #[test]
    fn a_fall_to_the_critical_level_announces_and_acts_only_after_the_grace() {
        let power = with(SLEEP);
        let mut state = Critical::Unseen;
        assert_eq!(state.observe(&power, at(30.0, true), SLEEP), Step::Nothing);
        assert_eq!(state.observe(&power, at(6.0, true), SLEEP), Step::Nothing);
        assert_eq!(
            state.observe(&power, at(5.0, true), SLEEP),
            Step::Start(5.0, SLEEP)
        );
        assert_eq!(state.observe(&power, at(4.0, true), SLEEP), Step::Nothing);
        assert_eq!(state.due(&power, at(4.0, true)), Some(SLEEP));
        assert_eq!(state.due(&power, at(4.0, true)), None, "once");
        assert_eq!(state.observe(&power, at(3.0, true), SLEEP), Step::Nothing);
    }

    #[test]
    fn starting_at_three_percent_does_not_act() {
        let power = with(CriticalAction::PowerOff);
        let mut state = Critical::Unseen;
        assert_eq!(
            state.observe(&power, at(3.0, true), CriticalAction::PowerOff),
            Step::Notice(3.0)
        );
        assert_eq!(
            state.observe(&power, at(2.0, true), CriticalAction::PowerOff),
            Step::Nothing
        );
        assert_eq!(state.due(&power, at(2.0, true)), None);
    }

    #[test]
    fn unplugging_at_the_critical_level_only_says_so() {
        let power = with(SLEEP);
        let mut state = Critical::Unseen;
        assert_eq!(state.observe(&power, at(4.0, false), SLEEP), Step::Nothing);
        assert_eq!(
            state.observe(&power, at(4.0, true), SLEEP),
            Step::Notice(4.0)
        );
        assert_eq!(state.observe(&power, at(3.0, true), SLEEP), Step::Nothing);
    }

    #[test]
    fn switching_it_on_at_four_percent_does_not_act() {
        let off = with(CriticalAction::Nothing);
        let on = with(SLEEP);
        let mut state = Critical::Unseen;
        state.observe(&off, at(8.0, true), CriticalAction::Nothing);
        assert_eq!(
            state.observe(&off, at(4.0, true), CriticalAction::Nothing),
            Step::Nothing
        );
        assert_eq!(
            state.observe(&on, at(4.0, true), CriticalAction::Nothing),
            Step::Notice(4.0)
        );
        assert_eq!(state.due(&on, at(4.0, true)), None);
        assert_eq!(state.observe(&on, at(3.0, true), SLEEP), Step::Nothing);
    }

    #[test]
    fn plugging_in_during_the_grace_cancels_it() {
        let power = with(SLEEP);
        let mut state = Critical::Armed;
        assert_eq!(
            state.observe(&power, at(5.0, true), SLEEP),
            Step::Start(5.0, SLEEP)
        );
        assert_eq!(state.observe(&power, at(5.0, false), SLEEP), Step::Cancel);
        assert_eq!(state.due(&power, at(5.0, false)), None);
        // And if the timer fires with the plug in before the event is heard, the fresh reading stops it.
        let mut state = Critical::Armed;
        state.observe(&power, at(5.0, true), SLEEP);
        assert_eq!(state.due(&power, at(5.0, false)), None);
        assert_eq!(state, Critical::Unseen);
    }

    #[test]
    fn changing_the_setting_during_the_grace_drops_it() {
        let mut state = Critical::Armed;
        state.observe(&with(SLEEP), at(5.0, true), SLEEP);
        assert_eq!(
            state.due(&with(CriticalAction::PowerOff), at(5.0, true)),
            None
        );
        let mut state = Critical::Armed;
        state.observe(&with(SLEEP), at(5.0, true), SLEEP);
        assert_eq!(
            state.observe(&with(CriticalAction::Nothing), at(5.0, true), SLEEP),
            Step::Cancel
        );
    }

    #[test]
    fn waking_at_the_critical_level_counts_down_again() {
        let power = with(SLEEP);
        let mut state = Critical::Spent;
        assert_eq!(
            state.resumed(&power, at(4.0, true)),
            Step::Start(4.0, SLEEP)
        );
        assert_eq!(state.due(&power, at(4.0, true)), Some(SLEEP));
        let mut state = Critical::Spent;
        assert_eq!(
            state.resumed(&with(CriticalAction::Nothing), at(4.0, true)),
            Step::Nothing
        );
        assert_eq!(state.resumed(&power, at(4.0, false)), Step::Nothing);
        assert_eq!(state, Critical::Unseen);
    }

    #[test]
    fn it_arms_again_only_above_seven_percent() {
        let power = with(SLEEP);
        let mut state = Critical::Armed;
        state.observe(&power, at(5.0, true), SLEEP);
        state.due(&power, at(5.0, true));
        // The charge wobbling around the level does not start it again.
        for percentage in [6.0, 5.0, 7.0, 5.0] {
            assert_eq!(
                state.observe(&power, at(percentage, true), SLEEP),
                Step::Nothing
            );
        }
        assert_eq!(state.observe(&power, at(8.0, true), SLEEP), Step::Nothing);
        assert_eq!(
            state.observe(&power, at(5.0, true), SLEEP),
            Step::Start(5.0, SLEEP)
        );
    }

    #[test]
    fn a_failed_action_is_announced_again_when_the_charge_changes() {
        let off = CriticalAction::PowerOff;
        let power = with(off);
        let mut state = Critical::Armed;
        state.observe(&power, at(5.0, true), off);
        assert_eq!(state.due(&power, at(5.0, true)), Some(off));
        state = Critical::Failed(5.0, off);
        assert_eq!(state.observe(&power, at(5.0, true), off), Step::Nothing);
        assert_eq!(
            state.observe(&power, at(4.0, true), off),
            Step::Start(4.0, off),
            "with the notice and the grace, not at once"
        );
        assert_eq!(state, Critical::Counting(off));
        let mut state = Critical::Failed(4.0, off);
        assert_eq!(state.observe(&power, at(4.0, false), off), Step::Nothing);
        assert_eq!(state, Critical::Unseen);
    }

    #[test]
    fn a_failed_action_is_not_swapped_for_another_one_without_a_fall() {
        let mut state = Critical::Failed(5.0, SLEEP);
        // Switched to Shut down at 4%: not retried, and no countdown for it either.
        assert_eq!(
            state.observe(&with(CriticalAction::PowerOff), at(4.0, true), SLEEP),
            Step::Nothing
        );
        assert_eq!(state, Critical::Spent);
        let mut state = Critical::Failed(5.0, SLEEP);
        assert_eq!(
            state.observe(&with(CriticalAction::Nothing), at(4.0, true), SLEEP),
            Step::Nothing
        );
        assert_eq!(state, Critical::Spent);
    }

    #[test]
    fn a_notification_that_never_answers_does_not_hold_things_up() {
        let waited = async_io::block_on(within(
            Duration::from_millis(50),
            futures_util::future::pending::<()>(),
        ));
        assert_eq!(waited, None);
    }

    #[test]
    fn warns_once_per_discharge() {
        let power = Power::default();
        let at = |percentage, discharging| Supply {
            on_battery: discharging,
            battery: Some((percentage, discharging)),
        };
        assert_eq!(low(&power, at(30.0, true), false), (None, false));
        assert_eq!(low(&power, at(10.0, true), false), (Some(10.0), true));
        assert_eq!(low(&power, at(8.0, true), true), (None, true));
        assert_eq!(
            low(&power, at(8.0, false), true),
            (None, false),
            "plugging in starts it again"
        );
        assert_eq!(
            low(
                &Power {
                    low_battery: 0,
                    ..power
                },
                at(3.0, true),
                false
            ),
            (None, false)
        );
        assert_eq!(
            low(&power, Supply::default(), false),
            (None, false),
            "no battery"
        );
    }
}
