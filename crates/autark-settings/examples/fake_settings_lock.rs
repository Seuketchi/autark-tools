//! A fingerprint service for Lock & Privacy's states, on the harness's private system bus only.
//! `fake_settings_lock[-state] --private-bus`, the state one of: none (a right index finger enrolled), `nosensor`,
//! `missed` (the last touch isn't read). A finger being added stops after three of eight touches. Every name is made up.

#[path = "fake_settings_base.rs"]
#[allow(dead_code)]
mod base;

use zbus::ObjectPath;
use zbus::object_server::SignalEmitter;

const DEVICE: &str = "/net/reactivated/Fprint/Device/0";

struct Manager {
    sensor: bool,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "net.reactivated.Fprint.Error")]
enum Refused {
    NoSuchDevice(String),
    #[zbus(error)]
    ZBus(zbus::Error),
}

#[zbus::interface(name = "net.reactivated.Fprint.Manager")]
impl Manager {
    fn get_default_device(&self) -> Result<ObjectPath<'static>, Refused> {
        if self.sensor {
            Ok(ObjectPath::from_static_str_unchecked(DEVICE))
        } else {
            Err(Refused::NoSuchDevice("No devices available".into()))
        }
    }
}

struct Device {
    missed: bool,
}

#[zbus::interface(name = "net.reactivated.Fprint.Device")]
impl Device {
    fn list_enrolled_fingers(&self, _username: &str) -> Vec<&str> {
        vec!["right-index-finger"]
    }

    fn claim(&self, _username: &str) {}

    fn release(&self) {}

    async fn enroll_start(
        &self,
        _finger_name: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        for _ in 0..3 {
            Self::enroll_status(&emitter, "enroll-stage-passed", false).await?;
        }
        if self.missed {
            Self::enroll_status(&emitter, "enroll-retry-scan", false).await?;
        }
        Ok(())
    }

    fn enroll_stop(&self) {}

    fn delete_enrolled_finger(&self, _finger_name: &str) {}

    #[zbus(signal)]
    async fn enroll_status(
        emitter: &SignalEmitter<'_>,
        result: &str,
        done: bool,
    ) -> zbus::Result<()>;

    #[zbus(property, name = "num-enroll-stages")]
    fn num_enroll_stages(&self) -> i32 {
        8
    }
}

fn main() -> zbus::Result<()> {
    base::private_bus_only("fake_settings_lock");
    let program = std::env::args().next().unwrap_or_default();
    let state = program
        .rsplit_once('-')
        .map_or("", |(_, state)| state)
        .to_owned();
    let state = std::env::args()
        .skip(1)
        .find(|argument| argument != "--private-bus")
        .unwrap_or(state);
    zbus::block_on(async {
        let connection = zbus::connection::Builder::system().build().await?;
        let server = connection.object_server();
        let manager = Manager {
            sensor: state != "nosensor",
        };
        server
            .at("/net/reactivated/Fprint/Manager", manager)
            .await?;
        let device = Device {
            missed: state == "missed",
        };
        server.at(DEVICE, device).await?;
        connection.request_name("net.reactivated.Fprint").await?;
        std::future::pending().await
    })
}
