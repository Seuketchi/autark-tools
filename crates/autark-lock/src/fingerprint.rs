//! Fingerprint unlock through fprintd, alongside the password: the sensor is watched for as long
//! as the screen is locked, if the user has fingers enrolled.
//!
//! fprintd cancels a scan when the laptop goes to sleep, and can't work the sensor until it has woken up, so the watch
//! waits that out. It tells fprintd nothing meanwhile: a release then fails and leaves the sensor open, and nobody can
//! claim it again.

use std::time::Duration;

use futures_util::{FutureExt, StreamExt};
use zbus::OwnedObjectPath;

use crate::daemon::{ManagerProxy as LogindProxy, PrepareForSleep};
use crate::nap::{self, Nap, Slept};

#[zbus::proxy(
    interface = "net.reactivated.Fprint.Manager",
    default_service = "net.reactivated.Fprint",
    default_path = "/net/reactivated/Fprint/Manager"
)]
trait Manager {
    fn get_default_device(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "net.reactivated.Fprint.Device",
    default_service = "net.reactivated.Fprint"
)]
trait Device {
    fn list_enrolled_fingers(&self, username: &str) -> zbus::Result<Vec<String>>;
    fn claim(&self, username: &str) -> zbus::Result<()>;
    fn release(&self) -> zbus::Result<()>;
    fn verify_start(&self, finger_name: &str) -> zbus::Result<()>;
    fn verify_stop(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    fn verify_status(&self, result: &str, done: bool) -> zbus::Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The sensor is waiting for a finger.
    Ready,
    Matched,
    /// It matched, but the laptop has slept since the sensor was set to wait: that finger may have been there before.
    Slept,
    NotRecognised,
    /// Too many failed scans; only the password works now.
    GaveUp,
    /// The bus went away, and the sensor with it: only the password works until the bus is back.
    Gone,
}

/// fprintd itself limits retries poorly, so the lock screen stops after this many misses.
const ATTEMPTS: u32 = 5;
/// How many failures are forgiven after a sleep, and how far apart the tries are: a sensor may take a moment to be back,
/// and some come back as a new one.
const AFTER_SLEEP: u32 = 5;
const AGAIN: Duration = Duration::from_secs(1);
/// How long logind may take to say whether the laptop is going to sleep.
const LOGIND_WAIT: Duration = Duration::from_secs(2);
/// How long a wake-up is waited for before logind is asked whether one is still to come: it may have been restarted, and
/// then never says.
const NO_WAKE: Duration = Duration::from_secs(30);

/// Watches the sensor until a finger matches or it gives up. Returns quietly when there's no
/// sensor or no enrolled finger. A bus that goes away, or isn't there yet, is waited for.
pub async fn watch(user: &str, on_event: impl Fn(Event)) -> zbus::Result<()> {
    watch_on(
        zbus::connection::Builder::system,
        nap::slept(),
        user,
        on_event,
        NO_WAKE,
    )
    .await
}

/// Sets the sensor to wait for a finger. The moment to look back to comes first, so that a sleep on the way counts.
async fn start(device: &DeviceProxy<'_>, slept: &Slept) -> zbus::Result<Nap> {
    let nap = Nap::since_now(slept.clone());
    device.verify_start("any").await?;
    Ok(nap)
}

/// Sets a scan that is over to wait for a finger again.
async fn restart(device: &DeviceProxy<'_>, slept: &Slept) -> zbus::Result<Nap> {
    device.verify_stop().await?;
    start(device, slept).await
}

/// Lets go of the sensor, which there is no more use for.
async fn finish(device: &DeviceProxy<'_>) -> zbus::Result<()> {
    let _ = device.verify_stop().await;
    let _ = device.release().await;
    Ok(())
}

/// How waiting for a finger ended.
enum End {
    /// The laptop is going to sleep.
    Sleep,
    /// It matched, it has missed too often, or the sensor has gone quiet for good.
    Done,
    /// The scan could not go on, and why.
    Failed(String),
}

/// A claimed sensor that waits for a finger, what it says, and since when it has waited.
type Armed = (DeviceProxy<'static>, VerifyStatusStream, Nap);

/// Has the sensor wait for a finger: the one `held` through a sleep if it still will, else one claimed now. `None`
/// without a sensor or an enrolled finger.
async fn arm(
    connection: &zbus::Connection,
    held: Option<DeviceProxy<'static>>,
    slept: &Slept,
    user: &str,
) -> zbus::Result<Option<Armed>> {
    if let Some(device) = held {
        // The scan from before is over or as old as the sleep. What it still says goes to the stream that was dropped.
        let _ = device.verify_stop().await;
        let statuses = device.receive_verify_status().await?;
        if let Ok(nap) = start(&device, slept).await {
            return Ok(Some((device, statuses, nap)));
        }
        let _ = device.release().await;
    }
    let Ok(path) = ManagerProxy::new(connection)
        .await?
        .get_default_device()
        .await
    else {
        return Ok(None);
    };
    let device = DeviceProxy::builder(connection).path(path).build().await?;
    if device
        .list_enrolled_fingers(user)
        .await
        .map_or(true, |fingers| fingers.is_empty())
    {
        return Ok(None);
    }
    device.claim(user).await?;
    let statuses = device.receive_verify_status().await?;
    match start(&device, slept).await {
        Ok(nap) => Ok(Some((device, statuses, nap))),
        Err(error) => {
            let _ = device.release().await;
            Err(error)
        }
    }
}

/// Whether logind says that a sleep is under way. `None` if it gives no answer.
async fn preparing(logind: &LogindProxy<'_>) -> Option<bool> {
    let asked = gtk::glib::future_with_timeout(LOGIND_WAIT, logind.preparing_for_sleep()).await;
    asked.ok()?.ok()
}

/// Whether logind's signal is for going to sleep, rather than for having woken up.
fn going(signal: &PrepareForSleep) -> zbus::Result<bool> {
    Ok(signal.args()?.start)
}

/// `watch` on one connection to the bus after another: while there is none, this waits for it.
async fn watch_on<'a>(
    bus: impl Fn() -> zbus::connection::Builder<'a>,
    slept: Slept,
    user: &str,
    on_event: impl Fn(Event),
    no_wake: Duration,
) -> zbus::Result<()> {
    let mut misses = 0;
    // As after a sleep: fprintd may take a moment to be back once the bus is.
    let mut forgiven = 0;
    let mut said = false;
    loop {
        match bus().build().await {
            Ok(connection) => {
                let ended = on_bus(
                    connection.clone(),
                    slept.clone(),
                    user,
                    &on_event,
                    &mut misses,
                    forgiven,
                    no_wake,
                )
                .await;
                // Done for good, unless it ended because the bus went away.
                if connected(&connection).await {
                    return ended;
                }
                // It has given up, and another bus would not change that.
                if misses >= ATTEMPTS {
                    return Ok(());
                }
                on_event(Event::Gone);
            }
            Err(error) => {
                if !std::mem::replace(&mut said, true) {
                    eprintln!("lock: fingerprint: waiting for the bus: {error}");
                }
            }
        }
        forgiven = AFTER_SLEEP;
        gtk::glib::timeout_future(AGAIN).await;
    }
}

/// Whether the bus still answers on `connection`.
async fn connected(connection: &zbus::Connection) -> bool {
    connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus.Peer"),
            "Ping",
            &(),
        )
        .await
        .is_ok()
}

/// The watch for as long as one connection to the bus lasts.
async fn on_bus(
    connection: zbus::Connection,
    slept: Slept,
    user: &str,
    on_event: &impl Fn(Event),
    misses: &mut u32,
    mut forgiven: u32,
    no_wake: Duration,
) -> zbus::Result<()> {
    let logind = LogindProxy::builder(&connection)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?;
    let mut sleeps = logind.receive_prepare_for_sleep().await?.fuse();
    // The lock screen that is started for a sleep comes up after logind has said so.
    let mut sleeping = preparing(&logind).await == Some(true);
    // The sensor, claimed and kept through a sleep.
    let mut held = None;
    let mut was_ready = false;
    loop {
        while sleeping {
            futures_util::select_biased! {
                signal = sleeps.next() => {
                    let Some(signal) = signal else {
                        return Ok(());
                    };
                    sleeping = going(&signal)?;
                }
                () = gtk::glib::timeout_future(no_wake).fuse() => {
                    sleeping = preparing(&logind).await != Some(false);
                }
            }
            forgiven = AFTER_SLEEP;
        }
        let (device, mut statuses, mut nap) =
            match arm(&connection, held.take(), &slept, user).await {
                Ok(Some((device, statuses, nap))) => (device, statuses.fuse(), nap),
                failed => {
                    // A sleep that began meanwhile is why.
                    if let Some(Some(signal)) = sleeps.next().now_or_never() {
                        sleeping = going(&signal)?;
                        continue;
                    }
                    if forgiven > 0 {
                        forgiven -= 1;
                        gtk::glib::timeout_future(AGAIN).await;
                        continue;
                    }
                    if !was_ready {
                        return failed.map(|_| ());
                    }
                    if let Err(error) = failed {
                        eprintln!("lock: fingerprint: {error}");
                    }
                    on_event(Event::GaveUp);
                    return Ok(());
                }
            };
        on_event(Event::Ready);
        was_ready = true;

        let end = loop {
            // logind first: what the sensor says after it was said counts for nothing.
            let status = futures_util::select_biased! {
                signal = sleeps.next() => {
                    if let Some(signal) = signal {
                        sleeping = going(&signal)?;
                    }
                    if sleeping {
                        break End::Sleep;
                    }
                    continue;
                }
                status = statuses.next() => status,
            };
            let Some(status) = status else {
                break End::Done;
            };
            let args = status.args()?;
            match (args.result, args.done) {
                ("verify-match", _) if nap.taken() => match restart(&device, &slept).await {
                    Ok(again) => {
                        nap = again;
                        on_event(Event::Slept);
                    }
                    Err(error) => break End::Failed(error.to_string()),
                },
                ("verify-match", _) => {
                    on_event(Event::Matched);
                    break End::Done;
                }
                ("verify-no-match", true) => {
                    *misses += 1;
                    if *misses >= ATTEMPTS {
                        on_event(Event::GaveUp);
                        break End::Done;
                    }
                    on_event(Event::NotRecognised);
                    match restart(&device, &slept).await {
                        Ok(again) => nap = again,
                        Err(error) => break End::Failed(error.to_string()),
                    }
                }
                // Short swipes and the like: the scan simply continues.
                (_, false) => {}
                (other, true) => break End::Failed(other.to_owned()),
            }
        };
        match end {
            End::Sleep => {}
            End::Done => return finish(&device).await,
            End::Failed(why) => {
                eprintln!("lock: fingerprint: {why}");
                // A sleep may be why, and logind's word of it still on the way.
                futures_util::select_biased! {
                    signal = sleeps.next() => {
                        if let Some(signal) = signal {
                            sleeping = going(&signal)?;
                        }
                    }
                    () = gtk::glib::timeout_future(AGAIN).fuse() => {}
                }
                if !sleeping {
                    // The bus may be why as well, and that is for `watch_on` to say.
                    if !connected(&connection).await {
                        return Ok(());
                    }
                    if forgiven == 0 {
                        on_event(Event::GaveUp);
                        return finish(&device).await;
                    }
                    forgiven -= 1;
                }
            }
        }
        held = Some(device);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::tests::{Daemon, private_bus};
    use crate::nap::tests::Laptop;
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    const DEVICE: &str = "/net/reactivated/Fprint/Device/0";

    struct FakeManager;

    #[zbus::interface(name = "net.reactivated.Fprint.Manager")]
    impl FakeManager {
        fn get_default_device(&self) -> OwnedObjectPath {
            OwnedObjectPath::try_from(DEVICE).unwrap()
        }
    }

    /// A sensor: what it was told, in order. The laptop sleeps as it's first set to wait.
    #[derive(Clone, Default)]
    struct FakeDevice(Arc<Mutex<Vec<&'static str>>>, Laptop);

    #[zbus::interface(name = "net.reactivated.Fprint.Device")]
    impl FakeDevice {
        fn list_enrolled_fingers(&self, _username: String) -> Vec<String> {
            vec!["right-index-finger".to_owned()]
        }
        fn claim(&self, _username: String) {}
        fn release(&self) {}
        fn verify_start(&self, _finger_name: String) {
            let mut told = self.0.lock().unwrap();
            if told.is_empty() {
                self.1.sleep(Duration::from_secs(60));
            }
            told.push("start");
        }
        fn verify_stop(&self) {
            self.0.lock().unwrap().push("stop");
        }
        #[zbus(signal)]
        async fn verify_status(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            result: &str,
            done: bool,
        ) -> zbus::Result<()>;
    }

    /// logind, as far as sleep goes.
    struct FakeLogind(Arc<Mutex<bool>>);

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl FakeLogind {
        #[zbus(property)]
        fn preparing_for_sleep(&self) -> bool {
            *self.0.lock().unwrap()
        }
    }

    /// A sensor that fprintd can't work while the laptop goes to sleep.
    #[derive(Clone, Default)]
    struct SleepySensor {
        /// What it was told, in order.
        told: Arc<Mutex<Vec<&'static str>>>,
        claimed: Arc<Mutex<bool>>,
        /// Whether logind has said the laptop is going to sleep, and not yet that it has woken up.
        asleep: Arc<Mutex<bool>>,
        /// The sleep begins just as the sensor is claimed.
        sleeps_on_claim: Arc<Mutex<bool>>,
        /// This many claims fail: it isn't back yet.
        away: Arc<Mutex<u32>>,
        /// This many starts of a scan fail.
        refuses: Arc<Mutex<u32>>,
    }

    impl SleepySensor {
        fn told(&self) -> Vec<&'static str> {
            std::mem::take(&mut *self.told.lock().unwrap())
        }
    }

    #[zbus::interface(name = "net.reactivated.Fprint.Device")]
    impl SleepySensor {
        fn list_enrolled_fingers(&self, _username: String) -> Vec<String> {
            vec!["right-index-finger".to_owned()]
        }

        async fn claim(
            &self,
            _username: String,
            #[zbus(connection)] connection: &zbus::Connection,
        ) -> zbus::fdo::Result<()> {
            if std::mem::take(&mut *self.sleeps_on_claim.lock().unwrap()) {
                *self.asleep.lock().unwrap() = true;
                prepare_for_sleep(connection, true).await;
            }
            if *self.asleep.lock().unwrap() {
                self.told.lock().unwrap().push("claim asleep");
                return Err(zbus::fdo::Error::Failed("suspended".to_owned()));
            }
            let mut away = self.away.lock().unwrap();
            if *away > 0 {
                *away -= 1;
                return Err(zbus::fdo::Error::Failed("not there".to_owned()));
            }
            if std::mem::replace(&mut *self.claimed.lock().unwrap(), true) {
                return Err(zbus::fdo::Error::Failed("already claimed".to_owned()));
            }
            self.told.lock().unwrap().push("claim");
            Ok(())
        }

        fn release(&self) {
            // fprintd can't close a suspended sensor, and no one can claim it after that.
            if !*self.asleep.lock().unwrap() {
                *self.claimed.lock().unwrap() = false;
            }
            self.told.lock().unwrap().push("release");
        }

        fn verify_start(&self, _finger_name: String) -> zbus::fdo::Result<()> {
            if !*self.claimed.lock().unwrap() {
                return Err(zbus::fdo::Error::Failed("not claimed".to_owned()));
            }
            let mut refuses = self.refuses.lock().unwrap();
            if *refuses > 0 {
                *refuses -= 1;
                self.told.lock().unwrap().push("start refused");
                return Err(zbus::fdo::Error::Failed("suspended".to_owned()));
            }
            self.told.lock().unwrap().push("start");
            Ok(())
        }

        fn verify_stop(&self) {
            self.told.lock().unwrap().push("stop");
        }
    }

    const LOGIND: &str = "/org/freedesktop/login1";

    async fn prepare_for_sleep(connection: &zbus::Connection, start: bool) {
        let logind = "org.freedesktop.login1.Manager";
        connection
            .emit_signal(None::<()>, LOGIND, logind, "PrepareForSleep", &start)
            .await
            .unwrap();
    }

    /// Where no bus is.
    const NO_BUS: &str = "unix:path=/nonexistent/autark-lock-no-bus";

    /// fprintd and logind with `sensor`, on the bus at `address`.
    async fn serve(sensor: &SleepySensor, address: &str) -> zbus::Connection {
        zbus::connection::Builder::address(address)
            .serve_at("/net/reactivated/Fprint/Manager", FakeManager)
            .serve_at(DEVICE, sensor.clone())
            .serve_at(LOGIND, FakeLogind(sensor.asleep.clone()))
            .name("net.reactivated.Fprint")
            .name("org.freedesktop.login1")
            .build()
            .await
            .unwrap()
    }

    /// The watch on a sensor, from the person's side.
    struct Person {
        sensor: SleepySensor,
        /// Where the watch looks for the bus.
        address: RefCell<String>,
        /// The bus, and fprintd and logind on it.
        bus: RefCell<Option<(Daemon, zbus::Connection)>>,
        heard: async_channel::Receiver<Event>,
    }

    impl Person {
        async fn hears(&self, event: Event) {
            assert_eq!(self.heard.recv().await, Ok(event));
        }

        fn fprintd(&self) -> zbus::Connection {
            self.bus.borrow().as_ref().unwrap().1.clone()
        }

        fn bus_goes(&self) {
            self.bus.take();
        }

        /// Another bus, with an fprintd that nothing has claimed.
        async fn bus_comes(&self) {
            let (daemon, address) = private_bus();
            *self.sensor.claimed.lock().unwrap() = false;
            let connection = serve(&self.sensor, &address).await;
            *self.address.borrow_mut() = address;
            *self.bus.borrow_mut() = Some((daemon, connection));
        }

        async fn sleeps(&self) {
            *self.sensor.asleep.lock().unwrap() = true;
            prepare_for_sleep(&self.fprintd(), true).await;
        }

        async fn wakes(&self) {
            *self.sensor.asleep.lock().unwrap() = false;
            prepare_for_sleep(&self.fprintd(), false).await;
        }

        async fn scan(&self, result: &str) {
            let device = "net.reactivated.Fprint.Device";
            self.fprintd()
                .emit_signal(None::<()>, DEVICE, device, "VerifyStatus", &(result, true))
                .await
                .unwrap();
        }

        /// Long enough for the watch to have done whatever it was going to.
        async fn waits(&self) {
            gtk::glib::timeout_future(Duration::from_millis(200)).await;
            assert!(self.heard.is_empty(), "{:?}", self.heard.try_recv());
        }
    }

    /// Runs the watch on `sensor` next to `test`, on a bus of its own; the laptop is going to sleep already if
    /// `sensor` is `asleep`. The test ends once the watch has.
    fn with_sensor(sensor: SleepySensor, test: impl AsyncFnOnce(&Person)) {
        with_sensor_and(true, NO_WAKE, sensor, test)
    }

    /// `with_sensor`, with no bus to begin with unless there is to be one.
    fn with_sensor_and(
        there: bool,
        no_wake: Duration,
        sensor: SleepySensor,
        test: impl AsyncFnOnce(&Person),
    ) {
        gtk::glib::MainContext::new().block_on(async {
            let (events, heard) = async_channel::unbounded();
            let person = Person {
                sensor,
                address: RefCell::new(NO_BUS.to_owned()),
                bus: RefCell::new(None),
                heard,
            };
            if there {
                person.bus_comes().await;
            }
            let bus = || {
                let address = person.address.borrow().clone();
                zbus::connection::Builder::address(address.as_str())
            };
            let told = |event| events.try_send(event).unwrap();
            let watch = watch_on(bus, Laptop::default().slept(), "someone", told, no_wake);
            let both = futures_util::future::join(watch, test(&person));
            gtk::glib::future_with_timeout(Duration::from_secs(10), both)
                .await
                .expect("the sensor's watch is stuck")
                .0
                .unwrap();
        });
    }

    #[test]
    fn the_fingerprint_goes_with_the_bus_and_comes_back_with_it() {
        with_sensor(SleepySensor::default(), async |person| {
            person.hears(Event::Ready).await;
            for _ in 1..ATTEMPTS {
                person.scan("verify-no-match").await;
                person.hears(Event::NotRecognised).await;
            }
            person.bus_goes();
            person.hears(Event::Gone).await;
            person.waits().await;
            person.bus_comes().await;
            person.hears(Event::Ready).await;
            person.scan("verify-match").await;
            person.hears(Event::Matched).await;
        });
    }

    #[test]
    fn misses_survive_a_bus_loss() {
        with_sensor(SleepySensor::default(), async |person| {
            person.hears(Event::Ready).await;
            for _ in 1..ATTEMPTS {
                person.scan("verify-no-match").await;
                person.hears(Event::NotRecognised).await;
            }
            person.bus_goes();
            person.hears(Event::Gone).await;
            person.bus_comes().await;
            person.hears(Event::Ready).await;
            person.scan("verify-no-match").await;
            person.hears(Event::GaveUp).await;
        });
    }

    #[test]
    fn a_bus_that_goes_as_the_last_miss_is_counted_is_not_waited_for() {
        with_sensor(SleepySensor::default(), async |person| {
            person.hears(Event::Ready).await;
            for _ in 1..ATTEMPTS {
                person.scan("verify-no-match").await;
                person.hears(Event::NotRecognised).await;
            }
            person.scan("verify-no-match").await;
            person.hears(Event::GaveUp).await;
            person.bus_goes();
            person.waits().await;
            person.sensor.told();
            person.bus_comes().await;
            gtk::glib::timeout_future(AGAIN * 2).await;
            assert_eq!(person.sensor.told(), [] as [&str; 0]);
            assert!(person.heard.is_empty());
        });
    }

    /// Waits for the sensor to have refused to start.
    async fn refused(sensor: &SleepySensor) {
        while !sensor.told.lock().unwrap().contains(&"start refused") {
            gtk::glib::timeout_future(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn a_scan_that_will_not_start_after_a_miss_as_the_laptop_goes_to_sleep_starts_on_waking() {
        with_sensor(SleepySensor::default(), async |person| {
            person.hears(Event::Ready).await;
            *person.sensor.refuses.lock().unwrap() = 1;
            person.scan("verify-no-match").await;
            person.hears(Event::NotRecognised).await;
            refused(&person.sensor).await;
            // logind's word comes after the sensor's error.
            person.sleeps().await;
            person.waits().await;
            person.sensor.told();
            person.wakes().await;
            person.hears(Event::Ready).await;
            assert_eq!(person.sensor.told(), ["stop", "start"]);
            person.scan("verify-match").await;
            person.hears(Event::Matched).await;
        });
    }

    #[test]
    fn a_scan_that_will_not_start_after_a_miss_is_said_to_be_unavailable() {
        with_sensor(SleepySensor::default(), async |person| {
            person.hears(Event::Ready).await;
            *person.sensor.refuses.lock().unwrap() = u32::MAX;
            person.scan("verify-no-match").await;
            person.hears(Event::NotRecognised).await;
            person.hears(Event::GaveUp).await;
        });
    }

    #[test]
    fn a_wake_up_that_logind_never_says_is_found_out_by_asking() {
        let often = Duration::from_millis(200);
        with_sensor_and(true, often, SleepySensor::default(), async |person| {
            person.hears(Event::Ready).await;
            person.sensor.told();
            person.sleeps().await;
            // Asked meanwhile, logind says the sleep is still to come.
            gtk::glib::timeout_future(often * 3).await;
            assert_eq!(person.sensor.told(), [] as [&str; 0]);
            // It was restarted: it knows of no sleep, and will not say that one is over.
            *person.sensor.asleep.lock().unwrap() = false;
            person.hears(Event::Ready).await;
            assert_eq!(person.sensor.told(), ["stop", "start"]);
            person.scan("verify-match").await;
            person.hears(Event::Matched).await;
        });
    }

    #[test]
    fn a_lock_screen_that_comes_up_with_no_bus_gets_the_sensor_once_there_is_one() {
        with_sensor_and(false, NO_WAKE, SleepySensor::default(), async |person| {
            person.waits().await;
            person.bus_comes().await;
            person.hears(Event::Ready).await;
            person.scan("verify-match").await;
            person.hears(Event::Matched).await;
        });
    }

    #[test]
    fn a_scan_cancelled_for_sleep_starts_again_on_waking_and_is_no_miss() {
        with_sensor(SleepySensor::default(), async |person| {
            person.hears(Event::Ready).await;
            assert_eq!(person.sensor.told(), ["claim", "start"]);
            // More sleeps than there are attempts. libfprint ends the scan with an error, older ones with no match.
            for cancelled in ["verify-unknown-error", "verify-no-match"].repeat(3) {
                person.sleeps().await;
                person.scan(cancelled).await;
                // fprintd is told nothing while it puts the sensor to sleep.
                person.waits().await;
                assert_eq!(person.sensor.told(), [] as [&str; 0]);
                person.wakes().await;
                person.hears(Event::Ready).await;
                assert_eq!(person.sensor.told(), ["stop", "start"]);
            }
            // The misses still count, and so does the right finger.
            person.scan("verify-no-match").await;
            person.hears(Event::NotRecognised).await;
            person.scan("verify-match").await;
            person.hears(Event::Matched).await;
        });
    }

    #[test]
    fn a_lock_screen_started_for_a_sleep_sets_the_sensor_on_waking() {
        let sensor = SleepySensor::default();
        *sensor.asleep.lock().unwrap() = true;
        with_sensor(sensor, async |person| {
            person.waits().await;
            assert_eq!(person.sensor.told(), [] as [&str; 0]);
            person.wakes().await;
            person.hears(Event::Ready).await;
            person.scan("verify-match").await;
            person.hears(Event::Matched).await;
        });
    }

    #[test]
    fn a_sensor_that_went_to_sleep_as_it_was_claimed_is_claimed_on_waking() {
        let sensor = SleepySensor::default();
        *sensor.sleeps_on_claim.lock().unwrap() = true;
        with_sensor(sensor, async |person| {
            person.waits().await;
            assert_eq!(person.sensor.told(), ["claim asleep"]);
            person.wakes().await;
            person.hears(Event::Ready).await;
            person.scan("verify-match").await;
            person.hears(Event::Matched).await;
        });
    }

    #[test]
    fn a_sensor_that_is_not_back_at_once_after_a_sleep_is_tried_again() {
        with_sensor(SleepySensor::default(), async |person| {
            person.hears(Event::Ready).await;
            person.sleeps().await;
            person.waits().await;
            // It comes back as a new one, that nothing has claimed, and not straight away.
            *person.sensor.claimed.lock().unwrap() = false;
            *person.sensor.away.lock().unwrap() = 2;
            person.wakes().await;
            person.hears(Event::Ready).await;
            // An error just after waking is forgiven as well.
            person.sensor.told();
            person.scan("verify-disconnected").await;
            person.hears(Event::Ready).await;
            assert_eq!(person.sensor.told(), ["stop", "start"]);
            person.scan("verify-match").await;
            person.hears(Event::Matched).await;
        });
    }

    #[test]
    fn a_sensor_that_stays_away_after_a_sleep_is_said_to_be_unavailable() {
        with_sensor(SleepySensor::default(), async |person| {
            person.hears(Event::Ready).await;
            person.sleeps().await;
            *person.sensor.claimed.lock().unwrap() = false;
            *person.sensor.away.lock().unwrap() = u32::MAX;
            person.wakes().await;
            person.hears(Event::GaveUp).await;
        });
    }

    #[test]
    fn a_finger_from_before_a_sleep_does_not_unlock() {
        let (_daemon, address) = crate::daemon::tests::private_bus();
        gtk::glib::MainContext::new().block_on(async {
            let device = FakeDevice::default();
            let fprintd = zbus::connection::Builder::address(address.as_str())
                .serve_at("/net/reactivated/Fprint/Manager", FakeManager)
                .serve_at(DEVICE, device.clone())
                .name("net.reactivated.Fprint")
                .build()
                .await
                .unwrap();
            let sensor = zbus::object_server::SignalEmitter::new(&fprintd, DEVICE).unwrap();
            let bus = || zbus::connection::Builder::address(address.as_str());
            let laptop = device.1.clone();
            let (events, heard) = async_channel::unbounded();
            let told = |event| events.try_send(event).unwrap();
            let watch = watch_on(bus, laptop.slept(), "someone", told, NO_WAKE);
            let person = async {
                assert_eq!(heard.recv().await, Ok(Event::Ready));
                FakeDevice::verify_status(&sensor, "verify-match", true)
                    .await
                    .unwrap();
                assert_eq!(heard.recv().await, Ok(Event::Slept));
                // The person is asked for a finger once the sensor waits for one again.
                assert_eq!(*device.0.lock().unwrap(), ["start", "stop", "start"]);
                // A finger that isn't known has it wait anew as well, and then the right one counts.
                laptop.sleep(Duration::from_secs(60));
                FakeDevice::verify_status(&sensor, "verify-no-match", true)
                    .await
                    .unwrap();
                assert_eq!(heard.recv().await, Ok(Event::NotRecognised));
                while device.0.lock().unwrap().len() < 5 {
                    gtk::glib::timeout_future(Duration::from_millis(10)).await;
                }
                FakeDevice::verify_status(&sensor, "verify-match", true)
                    .await
                    .unwrap();
                assert_eq!(heard.recv().await, Ok(Event::Matched));
            };
            let both = futures_util::future::join(watch, person);
            gtk::glib::future_with_timeout(Duration::from_secs(10), both)
                .await
                .expect("the sensor's watch is stuck")
                .0
                .unwrap();
        });
    }
}
