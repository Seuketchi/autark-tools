//! Stand-in services for Settings on the fake laptop (`tests/look/settings.sh`), on its private system bus only:
//! `fake_settings_base --private-bus` serves a BlueZ with one adapter, a connected pair of headphones that tells its
//! battery, a paired mouse and a speaker nearby, all made up. Its switches and buttons answer and change what it shows;
//! nothing touches a radio. A page's own fake that claims `org.bluez` first is left to serve it.

use zbus::object_server::SignalEmitter;
use zbus::{ObjectPath, fdo};

const ADAPTER: &str = "/org/bluez/hci0";

/// Exits (status 2) unless `--private-bus` was passed and the system bus is one of the harness's: without its address
/// this would claim names on the real system bus. The pages' own fakes include this file for it.
pub fn private_bus_only(program: &str) {
    let private = std::env::args().any(|argument| argument == "--private-bus");
    let address = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap_or_default();
    if !private || !address.starts_with("unix:path=/tmp/") {
        eprintln!(
            "{program}: refusing to run: it stands in for system services. It runs on the private system bus of \
             tests/look/settings.sh, with --private-bus."
        );
        std::process::exit(2);
    }
}

struct Adapter {
    powered: bool,
    discoverable: bool,
    discovering: bool,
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
    fn discoverable(&self) -> bool {
        self.discoverable
    }

    #[zbus(property)]
    fn set_discoverable(&mut self, value: bool) {
        self.discoverable = value;
    }

    #[zbus(property)]
    fn discovering(&self) -> bool {
        self.discovering
    }

    async fn start_discovery(
        &mut self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.discovering = true;
        Ok(self.discovering_changed(&emitter).await?)
    }

    async fn stop_discovery(
        &mut self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.discovering = false;
        Ok(self.discovering_changed(&emitter).await?)
    }

    async fn remove_device(
        &self,
        device: ObjectPath<'_>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> fdo::Result<()> {
        let _ = server.remove::<Battery, _>(&device).await;
        server.remove::<Device, _>(&device).await?;
        Ok(())
    }
}

#[derive(Clone)]
struct Device {
    address: &'static str,
    alias: &'static str,
    icon: &'static str,
    paired: bool,
    connected: bool,
    trusted: bool,
    rssi: i16,
}

#[zbus::interface(name = "org.bluez.Device1")]
impl Device {
    #[zbus(property)]
    fn address(&self) -> &str {
        self.address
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

    #[zbus(property)]
    fn trusted(&self) -> bool {
        self.trusted
    }

    #[zbus(property)]
    fn set_trusted(&mut self, value: bool) {
        self.trusted = value;
    }

    #[zbus(property, name = "RSSI")]
    fn rssi(&self) -> i16 {
        self.rssi
    }

    async fn connect(
        &mut self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.connected = true;
        Ok(self.connected_changed(&emitter).await?)
    }

    async fn disconnect(
        &mut self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.connected = false;
        Ok(self.connected_changed(&emitter).await?)
    }

    /// Pairs without a code, as a speaker does.
    async fn pair(
        &mut self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.paired = true;
        Ok(self.paired_changed(&emitter).await?)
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

async fn serve() -> zbus::Result<()> {
    let connection = zbus::connection::Builder::system().build().await?;
    let server = connection.object_server();
    server.at("/", fdo::ObjectManager).await?;
    server.at("/org/bluez", Agents).await?;
    let adapter = Adapter {
        powered: true,
        discoverable: false,
        discovering: false,
    };
    server.at(ADAPTER, adapter).await?;
    let device = |address, alias, icon, paired, connected, rssi| Device {
        address,
        alias,
        icon,
        paired,
        connected,
        trusted: paired,
        rssi,
    };
    let devices = [
        device(
            "02:00:00:00:00:01",
            "Fernway Headphones",
            "audio-headphones",
            true,
            true,
            -48,
        ),
        device(
            "02:00:00:00:00:02",
            "Larkspur Mouse",
            "input-mouse",
            true,
            false,
            -61,
        ),
        device(
            "02:00:00:00:00:03",
            "Tideline Speaker",
            "audio-speakers",
            false,
            false,
            -72,
        ),
    ];
    for device in devices {
        let path = format!("{ADAPTER}/dev_{}", device.address.replace(':', "_"));
        if device.connected {
            server.at(path.as_str(), Battery(80)).await?;
        }
        server.at(path.as_str(), device).await?;
    }
    // Asked for last, when there is something to read; not waited for, so a page's own fake keeps the name.
    match connection
        .request_name_with_flags("org.bluez", fdo::RequestNameFlags::DO_NOT_QUEUE)
        .await
    {
        Ok(_) | Err(zbus::Error::NameTaken) => {}
        Err(error) => return Err(error),
    }
    std::future::pending().await
}

fn main() -> zbus::Result<()> {
    private_bus_only("fake_settings_base");
    zbus::block_on(serve())
}
