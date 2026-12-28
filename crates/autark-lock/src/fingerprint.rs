//! Fingerprint unlock through fprintd, alongside the password: the sensor is watched for as long
//! as the screen is locked, if the user has fingers enrolled.

use futures_util::StreamExt;
use zbus::OwnedObjectPath;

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
}

/// fprintd itself limits retries poorly, so the lock screen stops after this many misses.
const ATTEMPTS: u32 = 5;

/// Watches the sensor until a finger matches or it gives up. Returns quietly when there's no
/// sensor or no enrolled finger.
pub async fn watch(user: &str, on_event: impl Fn(Event)) -> zbus::Result<()> {
    watch_on(
        zbus::Connection::system().await?,
        nap::slept(),
        user,
        on_event,
    )
    .await
}

/// Sets the sensor to wait for a finger. The moment to look back to comes first, so that a sleep on the way counts.
async fn start(device: &DeviceProxy<'_>, slept: &Slept) -> zbus::Result<Nap> {
    let nap = Nap::since_now(slept.clone());
    device.verify_start("any").await?;
    Ok(nap)
}

async fn watch_on(
    connection: zbus::Connection,
    slept: Slept,
    user: &str,
    on_event: impl Fn(Event),
) -> zbus::Result<()> {
    let Ok(path) = ManagerProxy::new(&connection)
        .await?
        .get_default_device()
        .await
    else {
        return Ok(());
    };
    let device = DeviceProxy::builder(&connection).path(path).build().await?;
    if device
        .list_enrolled_fingers(user)
        .await
        .map_or(true, |fingers| fingers.is_empty())
    {
        return Ok(());
    }
    device.claim(user).await?;
    let mut statuses = device.receive_verify_status().await?;
    let mut nap = start(&device, &slept).await?;
    on_event(Event::Ready);

    let mut misses = 0;
    while let Some(status) = statuses.next().await {
        let args = status.args()?;
        match (args.result, args.done) {
            ("verify-match", _) if nap.taken() => {
                device.verify_stop().await?;
                nap = start(&device, &slept).await?;
                on_event(Event::Slept);
            }
            ("verify-match", _) => {
                on_event(Event::Matched);
                break;
            }
            ("verify-no-match", true) => {
                misses += 1;
                device.verify_stop().await?;
                if misses >= ATTEMPTS {
                    on_event(Event::GaveUp);
                    break;
                }
                on_event(Event::NotRecognised);
                nap = start(&device, &slept).await?;
            }
            // Short swipes and the like: the scan simply continues.
            (_, false) => {}
            (other, true) => {
                eprintln!("lock: fingerprint: {other}");
                on_event(Event::GaveUp);
                break;
            }
        }
    }
    let _ = device.verify_stop().await;
    let _ = device.release().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nap::tests::Laptop;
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
            let connection = zbus::connection::Builder::address(address.as_str())
                .build()
                .await
                .unwrap();
            let laptop = device.1.clone();
            let (events, heard) = async_channel::unbounded();
            let watch = watch_on(connection, laptop.slept(), "someone", |event| {
                events.try_send(event).unwrap();
            });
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
