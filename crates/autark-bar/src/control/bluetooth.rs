//! Bluetooth for the tile: BlueZ on the system bus, read when the panel opens and watched only while it is open.

use std::collections::{BTreeMap, HashMap};

use futures_util::StreamExt;
use zbus::{OwnedObjectPath, OwnedVariant};

const SERVICE: &str = "org.bluez";

#[zbus::proxy(interface = "org.bluez.Adapter1", default_service = "org.bluez")]
trait Adapter {
    #[zbus(property)]
    fn set_powered(&self, value: bool) -> zbus::Result<()>;
}

/// What the tile needs to know of the radio.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Bluetooth {
    /// No adapter, or no BlueZ: the tile is left out.
    #[default]
    Absent,
    Off,
    On {
        /// The names of the devices that are connected, by name.
        connected: Vec<String>,
    },
}

/// The state, and the adapter to switch.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub state: Bluetooth,
    pub adapter: Option<OwnedObjectPath>,
}

impl Bluetooth {
    /// From the adapter's `Powered` (none without an adapter) and the names of the connected devices.
    pub fn from_parts(powered: Option<bool>, mut connected: Vec<String>) -> Self {
        match powered {
            None => Self::Absent,
            Some(false) => Self::Off,
            Some(true) => {
                connected.sort_by_key(|name| name.to_lowercase());
                Self::On { connected }
            }
        }
    }
}

type Properties = HashMap<String, OwnedVariant>;

fn flag(properties: &Properties, key: &str) -> bool {
    properties
        .get(key)
        .and_then(|value| bool::try_from(value).ok())
        .unwrap_or(false)
}

fn text(properties: &Properties, key: &str) -> String {
    properties
        .get(key)
        .and_then(|value| String::try_from(value.try_clone().ok()?).ok())
        .unwrap_or_default()
}

/// One `GetManagedObjects` gives the adapter and the devices.
pub async fn read(connection: &zbus::Connection) -> zbus::Result<Reading> {
    let objects = zbus::fdo::ObjectManagerProxy::builder(connection)
        .destination(SERVICE)
        .path("/")
        .build()
        .await?
        .get_managed_objects()
        .await?;
    let find = |interfaces: &BTreeMap<zbus::names::OwnedInterfaceName, Properties>, name: &str| {
        interfaces
            .iter()
            .find(|(key, _)| key.as_str() == name)
            .map(|(_, properties)| properties.clone())
    };
    let mut adapter = None;
    let mut powered = None;
    let mut connected = Vec::new();
    for (object, interfaces) in &objects {
        if let Some(radio) = find(interfaces, "org.bluez.Adapter1")
            && adapter.is_none()
        {
            adapter = Some(object.clone());
            powered = Some(flag(&radio, "Powered"));
        }
        if let Some(device) = find(interfaces, "org.bluez.Device1")
            && flag(&device, "Connected")
        {
            let alias = text(&device, "Alias");
            let name = if alias.is_empty() {
                text(&device, "Address")
            } else {
                alias
            };
            connected.push(name);
        }
    }
    Ok(Reading {
        state: Bluetooth::from_parts(powered, connected),
        adapter,
    })
}

/// Calls `changed` whenever anything of BlueZ's changes, BlueZ starting or stopping included.
pub async fn watch(connection: &zbus::Connection, changed: impl Fn()) -> zbus::Result<()> {
    let owners = zbus::fdo::DBusProxy::new(connection)
        .await?
        .receive_name_owner_changed_with_args(&[(0, SERVICE)])
        .await?
        .map(|_| ());
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path_namespace("/org/bluez")
        .build()?;
    let signals =
        zbus::MessageStream::for_match_rule(rule, connection, std::num::NonZeroUsize::new(64))
            .await?
            .map(|_| ());
    let mut all = futures_util::stream::select(signals, owners);
    while all.next().await.is_some() {
        changed();
    }
    Ok(())
}

/// Switches the adapter on or off.
pub async fn set_powered(
    connection: &zbus::Connection,
    adapter: &OwnedObjectPath,
    on: bool,
) -> zbus::Result<()> {
    AdapterProxy::builder(connection)
        .path(adapter)
        .build()
        .await?
        .set_powered(on)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_adapter_is_absent_and_a_powered_one_lists_its_connected_devices_by_name() {
        assert_eq!(
            Bluetooth::from_parts(None, vec!["x".into()]),
            Bluetooth::Absent
        );
        assert_eq!(Bluetooth::from_parts(Some(false), vec![]), Bluetooth::Off);
        assert_eq!(
            Bluetooth::from_parts(Some(true), vec!["mouse".into(), "Buds".into()]),
            Bluetooth::On {
                connected: vec!["Buds".into(), "mouse".into()]
            }
        );
    }
}
