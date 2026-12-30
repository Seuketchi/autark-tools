//! A stand-in iwd for Settings on the fake laptop (`tests/look/settings.sh`), on its private system bus only:
//! `fake_settings_wifi --private-bus` is on a made-up network with others around; `off`, `searching`, `fail` (a
//! join is refused) or `joining` (a join never ends) after it shows that state. No radio is touched.

use std::collections::HashMap;

use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant, fdo};

#[allow(dead_code)]
#[path = "fake_settings_base.rs"]
mod base;

const DEVICE: &str = "/net/connman/iwd/0/3";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "net.connman.iwd")]
enum Refused {
    Failed(String),
}

fn path(at: String) -> OwnedObjectPath {
    OwnedObjectPath::try_from(at).expect("a path")
}

fn at_network(id: &str) -> String {
    format!("{DEVICE}/{id}")
}

fn at_known(id: &str) -> String {
    format!("/net/connman/iwd/{id}")
}

struct Agents;

#[zbus::interface(name = "net.connman.iwd.AgentManager")]
impl Agents {
    fn register_agent(&self, _agent: ObjectPath<'_>) {}
}

struct Device(bool);

#[zbus::interface(name = "net.connman.iwd.Device")]
impl Device {
    #[zbus(property)]
    fn name(&self) -> &str {
        "wlan0"
    }

    #[zbus(property)]
    fn powered(&self) -> bool {
        self.0
    }

    #[zbus(property)]
    fn set_powered(&mut self, value: bool) {
        self.0 = value;
    }
}

/// Each with its signal, strongest first.
struct Ordered(Vec<(String, i16)>);

impl Ordered {
    fn list(&self) -> Vec<(OwnedObjectPath, i16)> {
        self.0
            .iter()
            .map(|(id, signal)| (path(at_network(id)), *signal))
            .collect()
    }
}

struct Connected(Ordered);

#[zbus::interface(name = "net.connman.iwd.Station")]
impl Connected {
    #[zbus(property)]
    fn state(&self) -> &str {
        "connected"
    }

    #[zbus(property)]
    fn connected_network(&self) -> OwnedObjectPath {
        path(at_network("home5g"))
    }

    #[zbus(property)]
    fn scanning(&self) -> bool {
        false
    }

    fn scan(&self) {}

    fn disconnect(&self) {}

    fn connect_hidden_network(&self, _name: &str) -> Result<(), Refused> {
        Err(Refused::Failed("no such network".into()))
    }

    fn get_ordered_networks(&self) -> Vec<(OwnedObjectPath, i16)> {
        self.0.list()
    }
}

struct Searching(Ordered);

#[zbus::interface(name = "net.connman.iwd.Station")]
impl Searching {
    #[zbus(property)]
    fn state(&self) -> &str {
        "disconnected"
    }

    #[zbus(property)]
    fn scanning(&self) -> bool {
        true
    }

    fn scan(&self) {}

    fn disconnect(&self) {}

    fn get_ordered_networks(&self) -> Vec<(OwnedObjectPath, i16)> {
        self.0.list()
    }
}

struct Diagnostic;

#[zbus::interface(name = "net.connman.iwd.StationDiagnostic")]
impl Diagnostic {
    fn get_diagnostics(&self) -> HashMap<&str, OwnedVariant> {
        let security = Variant::from("WPA3-Personal").try_into().expect("a value");
        HashMap::from([("Security", security)])
    }
}

#[derive(Clone, Copy)]
enum Join {
    Works,
    Refused,
    Hangs,
}

async fn join(how: Join) -> Result<(), Refused> {
    match how {
        Join::Works => Ok(()),
        Join::Refused => Err(Refused::Failed("Operation failed".into())),
        Join::Hangs => std::future::pending().await,
    }
}

/// A network it has joined before.
struct Familiar {
    name: &'static str,
    connected: bool,
    known: &'static str,
    how: Join,
}

#[zbus::interface(name = "net.connman.iwd.Network")]
impl Familiar {
    #[zbus(property)]
    fn name(&self) -> &str {
        self.name
    }

    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        "psk"
    }

    #[zbus(property)]
    fn connected(&self) -> bool {
        self.connected
    }

    #[zbus(property)]
    fn known_network(&self) -> OwnedObjectPath {
        path(at_known(self.known))
    }

    async fn connect(&self) -> Result<(), Refused> {
        join(self.how).await
    }
}

struct Stranger {
    name: &'static str,
    kind: &'static str,
    how: Join,
}

#[zbus::interface(name = "net.connman.iwd.Network")]
impl Stranger {
    #[zbus(property)]
    fn name(&self) -> &str {
        self.name
    }

    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        self.kind
    }

    #[zbus(property)]
    fn connected(&self) -> bool {
        false
    }

    async fn connect(&self) -> Result<(), Refused> {
        join(self.how).await
    }
}

struct Known {
    name: &'static str,
    last: &'static str,
    auto: bool,
}

#[zbus::interface(name = "net.connman.iwd.KnownNetwork")]
impl Known {
    #[zbus(property)]
    fn name(&self) -> &str {
        self.name
    }

    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        "psk"
    }

    #[zbus(property)]
    fn auto_connect(&self) -> bool {
        self.auto
    }

    #[zbus(property)]
    fn set_auto_connect(&mut self, value: bool) {
        self.auto = value;
    }

    #[zbus(property)]
    fn last_connected_time(&self) -> &str {
        self.last
    }

    fn forget(&self) {}
}

async fn serve(state: String) -> zbus::Result<()> {
    let connection = zbus::connection::Builder::system().build().await?;
    let server = connection.object_server();
    server.at("/", fdo::ObjectManager).await?;
    server.at("/net/connman/iwd", Agents).await?;
    for (id, name, last, auto) in [
        ("home5g", "Home 5G", "2026-12-28T20:00:00Z", true),
        ("home", "Home", "2026-12-20T08:00:00Z", true),
        ("office", "Office", "2026-12-11T09:00:00Z", false),
    ] {
        server.at(at_known(id), Known { name, last, auto }).await?;
    }
    let powered = state != "off";
    server.at(DEVICE, Device(powered)).await?;
    if powered {
        let how = match state.as_str() {
            "fail" => Join::Refused,
            "joining" => Join::Hangs,
            _ => Join::Works,
        };
        let searching = state == "searching";
        if !searching {
            for (id, name, connected) in [("home5g", "Home 5G", true), ("home", "Home", false)] {
                let network = Familiar {
                    name,
                    connected,
                    known: id,
                    how,
                };
                server.at(at_network(id), network).await?;
            }
        }
        for (id, name, kind) in [
            ("cafe", "Cafe Luna", "psk"),
            ("pldt", "PLDT_Neighbor", "psk"),
            ("air", "FreeAirport", "open"),
        ] {
            server
                .at(at_network(id), Stranger { name, kind, how })
                .await?;
        }
        let mut ordered = vec![("home5g", -4500), ("home", -5000), ("cafe", -6500)];
        ordered.extend([("pldt", -7500), ("air", -7800)]);
        let ordered = Ordered(
            ordered
                .into_iter()
                .map(|(id, signal)| (id.to_owned(), signal))
                .collect(),
        );
        if searching {
            server.at(DEVICE, Searching(ordered)).await?;
        } else {
            server.at(DEVICE, Connected(ordered)).await?;
            server.at(DEVICE, Diagnostic).await?;
        }
    }
    connection.request_name("net.connman.iwd").await?;
    std::future::pending().await
}

fn main() {
    base::private_bus_only("fake_settings_wifi");
    let state = std::env::args()
        .skip(1)
        .find(|argument| argument != "--private-bus")
        .unwrap_or_default();
    if let Err(error) = zbus::block_on(serve(state)) {
        eprintln!("fake_settings_wifi: {error}");
        std::process::exit(1);
    }
}
