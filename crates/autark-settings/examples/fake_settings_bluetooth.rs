//! A BlueZ for the Bluetooth page's states, on the harness's private system bus only; claims `org.bluez` before the
//! base one. `fake_settings_bluetooth[-state] --private-bus`, the state one of: none (two connected, one paired, two
//! nearby), `found` (nothing connected, four nearby), `off`, `empty` (nothing at all), `refuses` (as `found`, and
//! pairing is not confirmed). Pairing asks the caller's agent to compare a passkey. Every name is made up.

#[path = "fake_settings_base.rs"]
#[allow(dead_code)]
mod base;

use zbus::message::Header;
use zbus::{ObjectPath, fdo};

const ADAPTER: &str = "/org/bluez/hci0";

struct Adapter {
    powered: bool,
}

#[zbus::interface(name = "org.bluez.Adapter1")]
impl Adapter {
    #[zbus(property)]
    fn alias(&self) -> &str {
        "fake-laptop"
    }

    #[zbus(property)]
    fn powered(&self) -> bool {
        self.powered
    }

    #[zbus(property)]
    fn set_powered(&mut self, value: bool) {
        self.powered = value;
    }

    #[zbus(property)]
    fn discovering(&self) -> bool {
        self.powered
    }

    #[zbus(property)]
    fn discoverable(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn set_discoverable(&mut self, _value: bool) {}

    fn start_discovery(&self) {}

    fn stop_discovery(&self) {}
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum Refused {
    AuthenticationTimeout(String),
    #[zbus(error)]
    ZBus(zbus::Error),
}

struct Device {
    alias: &'static str,
    icon: &'static str,
    paired: bool,
    connected: bool,
    rssi: i16,
    refuses: bool,
}

#[zbus::interface(name = "org.bluez.Device1")]
impl Device {
    #[zbus(property)]
    fn address(&self) -> &str {
        "02:00:00:00:00:00"
    }

    #[zbus(property)]
    fn alias(&self) -> &str {
        self.alias
    }

    #[zbus(property)]
    fn icon(&self) -> &str {
        self.icon
    }

    #[zbus(property)]
    fn paired(&self) -> bool {
        self.paired
    }

    #[zbus(property)]
    fn connected(&self) -> bool {
        self.connected
    }

    #[zbus(property, name = "RSSI")]
    fn rssi(&self) -> i16 {
        self.rssi
    }

    #[zbus(property)]
    fn trusted(&self) -> bool {
        self.paired
    }

    #[zbus(property)]
    fn set_trusted(&mut self, _value: bool) {}

    fn connect(&self) {}

    fn disconnect(&self) {}

    /// Asks the caller's agent to compare a passkey, and waits for the answer.
    async fn pair(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), Refused> {
        if self.refuses {
            return Err(Refused::AuthenticationTimeout("no answer".into()));
        }
        let Some(caller) = header.sender() else {
            return Ok(());
        };
        let device = header.path().cloned().ok_or(zbus::Error::MissingField)?;
        connection
            .call_method(
                Some(caller.as_str()),
                "/org/autark/Settings/Pairing",
                Some("org.bluez.Agent1"),
                "RequestConfirmation",
                &(device, 482_913_u32),
            )
            .await?;
        Ok(())
    }

    fn cancel_pairing(&self) {}
}

struct Battery(u8);

#[zbus::interface(name = "org.bluez.Battery1")]
impl Battery {
    #[zbus(property)]
    fn percentage(&self) -> u8 {
        self.0
    }
}

struct Agents;

#[zbus::interface(name = "org.bluez.AgentManager1")]
impl Agents {
    fn register_agent(&self, _agent: ObjectPath<'_>, _capability: &str) {}
}

async fn serve(state: &str) -> zbus::Result<()> {
    let connection = zbus::connection::Builder::system().build().await?;
    let server = connection.object_server();
    server.at("/", fdo::ObjectManager).await?;
    server.at("/org/bluez", Agents).await?;
    server
        .at(
            ADAPTER,
            Adapter {
                powered: state != "off",
            },
        )
        .await?;
    let found = state == "found" || state == "refuses";
    let device = |alias, icon, paired, connected, rssi| Device {
        alias,
        icon,
        paired,
        connected: connected && !found && state != "off",
        rssi,
        refuses: state == "refuses",
    };
    let mine = [
        (
            device("Fernway Headphones", "audio-headphones", true, true, 0),
            Some(72),
        ),
        (
            device("Larkspur Mouse", "input-mouse", true, true, 0),
            Some(85),
        ),
        (
            device("Quill Keyboard", "input-keyboard", true, false, 0),
            None,
        ),
    ];
    let around = [
        device("Tideline Speaker", "audio-speakers", false, false, -48),
        device("Marlow Phone", "phone", false, false, -62),
    ];
    let farther = [
        device("Orrery Buds", "audio-headset", false, false, -68),
        device("Wren Gamepad", "input-gaming", false, false, -84),
    ];
    let mut devices = Vec::new();
    if state != "empty" {
        devices.extend(mine);
        devices.extend(around.map(|one| (one, None)));
    }
    if found {
        devices.extend(farther.map(|one| (one, None)));
    }
    for (index, (device, battery)) in devices.into_iter().enumerate() {
        let path = format!("{ADAPTER}/dev_{index}");
        if let Some(battery) = battery
            && device.connected
        {
            server.at(path.as_str(), Battery(battery)).await?;
        }
        server.at(path.as_str(), device).await?;
    }
    connection.request_name("org.bluez").await?;
    std::future::pending().await
}

fn main() -> zbus::Result<()> {
    base::private_bus_only("fake_settings_bluetooth");
    let program = std::env::args().next().unwrap_or_default();
    let state = program
        .rsplit_once('-')
        .map_or("", |(_, state)| state)
        .to_owned();
    let state = std::env::args()
        .skip(1)
        .find(|argument| argument != "--private-bus")
        .unwrap_or(state);
    zbus::block_on(serve(&state))
}
