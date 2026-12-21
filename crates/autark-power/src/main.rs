//! Idle timers and the low-battery warning. After `power.toml`'s minutes with no one at the laptop the screens
//! go off (back on at a touch), and later it sleeps through logind; the battery's timers apply while UPower
//! says it's on battery, the plugged-in ones otherwise. An app holding an idle inhibitor (a playing video)
//! holds both off. Once the screens are off it locks, at once or after `lock_after`, and after `lock_idle` minutes idle it
//! locks whatever the screens do; every timer starts afresh after a wake-up. When the battery falls
//! to the warning level, a notification says so, once per discharge; at 5% it also sleeps, hibernates or shuts down
//! if `critical_action` says to. `power.toml` is watched, so Settings'
//! changes apply at once. It also sets the CPU policy (see `qos`): on a hybrid CPU, background work is kept to the
//! efficiency cores while on battery, power-profiles-daemon's profile follows the power source, and the focused
//! app's scope gets a higher CPU weight after two seconds. Start it with the session.

mod config;
mod focus;
mod idle;
mod qos;

use futures_util::StreamExt;
use futures_util::future::{Either, select};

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
        let mut acted = false;
        // When to lock, while the screens are off.
        let mut lock_at: Option<std::time::Instant> = None;
        arm(&mut idle, &power, supply.on_battery);
        loop {
            // What woke it, with the waits let go before it's handled.
            let woken = {
                let wayland = std::pin::pin!(idle.dispatch());
                let changed = std::pin::pin!(changes.next());
                let supplied = std::pin::pin!(supplied.recv());
                let locking = std::pin::pin!(async {
                    match lock_at {
                        Some(at) => async_io::Timer::at(at).await,
                        None => futures_util::future::pending().await,
                    };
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
                    Either::Left((Either::Left((Either::Right(_), _)), _)) => Woken::Lock,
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
                    power = loaded;
                    warned = warn(&power, supply, warned).await;
                    acted = run_down(&power, supply, acted).await;
                }
                Woken::Supply(Some(update)) => {
                    let _ = qos_in.try_send(QosEvent::Supply(update.on_battery));
                    reset = update.on_battery != supply.on_battery;
                    supply = update;
                    warned = warn(&power, supply, warned).await;
                    acted = run_down(&power, supply, acted).await;
                }
                Woken::Supply(None) => {}
                // A timer that fired before sleep does not fire again until someone touches the laptop, so a
                // laptop woken with no one at it would stay awake: every timer starts afresh.
                Woken::Resumed => reset = true,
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
        let battery = match device.is_present().await {
            Ok(true) => Some((
                device.percentage().await.unwrap_or(100.0),
                device.state().await.unwrap_or(0) == DISCHARGING,
            )),
            _ => None,
        };
        let supply = Supply {
            on_battery: upower.on_battery().await.unwrap_or(false),
            battery,
        };
        if supplies.send(supply).await.is_err() {
            return;
        }
        let any = select(on_battery.next(), select(percentage.next(), state.next()));
        if let Either::Left((None, _)) = any.await {
            return;
        }
    }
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
    if let Err(error) = sent.await {
        eprintln!("power: {}: {error}", summary.to_lowercase());
    }
}

/// Does what `critical_action` says, once, when the battery runs down to [`CRITICAL`]; plugging in starts it again.
/// Returns whether it has acted this time.
async fn run_down(power: &Power, supply: Supply, acted: bool) -> bool {
    let (now, acted) = critical(power, supply, acted);
    let Some((percentage, action)) = now else {
        return acted;
    };
    let (verb, said) = match action {
        CriticalAction::Nothing => return acted,
        CriticalAction::Sleep => ("Sleeping", "Going to sleep."),
        CriticalAction::Hibernate => ("Hibernating", "Hibernating."),
        CriticalAction::PowerOff => ("Shutting down", "Shutting down."),
    };
    notify(
        "Battery critical",
        &format!("{percentage:.0}% left. {said}"),
    )
    .await;
    let done = match action {
        CriticalAction::Sleep => suspend_result().await,
        CriticalAction::Hibernate => match hibernate().await {
            // Without swap set up for it, sleeping beats staying on until the battery is empty.
            Err(error) => {
                eprintln!("power: hibernating: {error}; sleeping instead");
                suspend_result().await
            }
            done => done,
        },
        CriticalAction::PowerOff => power_off().await,
        CriticalAction::Nothing => Ok(()),
    };
    if let Err(error) = done {
        eprintln!("power: {}: {error}", verb.to_lowercase());
    }
    acted
}

/// Whether to act now (with the charge and what to do), and whether it counts as acted afterwards.
fn critical(power: &Power, supply: Supply, acted: bool) -> (Option<(f64, CriticalAction)>, bool) {
    match supply.battery {
        Some((percentage, true))
            if power.critical_action != CriticalAction::Nothing
                && percentage <= f64::from(CRITICAL) =>
        {
            (
                (!acted).then_some((percentage, power.critical_action)),
                true,
            )
        }
        _ => (None, false),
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

    #[test]
    fn acts_once_per_discharge_at_the_critical_level() {
        let sleep = Power {
            critical_action: CriticalAction::Sleep,
            ..Power::default()
        };
        let at = |percentage, discharging| Supply {
            on_battery: discharging,
            battery: Some((percentage, discharging)),
        };
        assert_eq!(critical(&sleep, at(6.0, true), false), (None, false));
        assert_eq!(
            critical(&sleep, at(5.0, true), false),
            (Some((5.0, CriticalAction::Sleep)), true)
        );
        assert_eq!(critical(&sleep, at(4.0, true), true), (None, true));
        assert_eq!(
            critical(&sleep, at(4.0, false), true),
            (None, false),
            "plugging in starts it again"
        );
        assert_eq!(
            critical(&Power::default(), at(2.0, true), false),
            (None, false),
            "today's default is only the warning"
        );
        assert_eq!(critical(&sleep, Supply::default(), false), (None, false));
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
