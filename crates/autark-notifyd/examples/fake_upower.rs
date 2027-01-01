//! A stand-in for UPower's batteries, for the widgets' looks: `fake_upower --private-bus [state]` on a private system
//! bus. `state` is the laptop's: `discharging` (the default), `charging`, `full`, `low`, or `none` for a computer with
//! no battery and no wireless devices. The readings never change.

use zbus::OwnedObjectPath;

#[path = "fake/guard.rs"]
mod guard;

const ROOT: &str = "/org/freedesktop/UPower";
/// UPower's `Type` values.
const BATTERY: u32 = 2;
const MOUSE: u32 = 5;
const HEADPHONES: u32 = 19;

struct UPower {
    devices: Vec<OwnedObjectPath>,
}

#[zbus::interface(name = "org.freedesktop.UPower")]
impl UPower {
    fn enumerate_devices(&self) -> Vec<OwnedObjectPath> {
        self.devices.clone()
    }
}

#[derive(Clone, Default)]
struct Device {
    kind: u32,
    power_supply: bool,
    present: bool,
    percentage: f64,
    state: u32,
    model: String,
    time_to_empty: i64,
}

#[zbus::interface(name = "org.freedesktop.UPower.Device")]
impl Device {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> u32 {
        self.kind
    }

    #[zbus(property)]
    fn power_supply(&self) -> bool {
        self.power_supply
    }

    #[zbus(property)]
    fn is_present(&self) -> bool {
        self.present
    }

    #[zbus(property)]
    fn percentage(&self) -> f64 {
        self.percentage
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.state
    }

    #[zbus(property)]
    fn model(&self) -> String {
        self.model.clone()
    }

    #[zbus(property)]
    fn time_to_empty(&self) -> i64 {
        self.time_to_empty
    }
}

fn main() {
    let args = guard::private_bus_only(
        "fake_upower",
        "org.freedesktop.UPower",
        "DBUS_SYSTEM_BUS_ADDRESS",
    );
    let asked = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map_or("discharging", String::as_str);
    // UPower's `State`: 1 charging, 2 discharging, 4 full.
    let (percentage, state, seconds) = match asked {
        "discharging" => (80.0, 2, 12_000),
        "charging" => (62.0, 1, 0),
        "full" => (100.0, 4, 0),
        "low" => (9.0, 2, 1_500),
        "none" => (0.0, 0, 0),
        _ => {
            eprintln!("fake_upower: no state '{asked}'");
            std::process::exit(2);
        }
    };
    let present = asked != "none";
    let laptop = Device {
        kind: BATTERY,
        power_supply: true,
        present,
        percentage,
        state,
        time_to_empty: seconds,
        ..Device::default()
    };
    let wireless = |kind, percentage, model: &str| Device {
        kind,
        present: true,
        percentage,
        state: 2,
        model: model.to_owned(),
        ..Device::default()
    };
    let listed = if present {
        vec![
            ("battery_BAT0", laptop.clone()),
            ("headset_dev_1", wireless(HEADPHONES, 72.0, "WH-1000XM5")),
            ("mouse_dev_2", wireless(MOUSE, 15.0, "MX Master 3S")),
        ]
    } else {
        Vec::new()
    };
    let served = gtk::glib::MainContext::default().block_on(async move {
        let path = |name: &str| format!("{ROOT}/devices/{name}");
        let devices = listed
            .iter()
            .map(|(name, _)| OwnedObjectPath::try_from(path(name)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut bus = zbus::connection::Builder::system()
            .serve_at(ROOT, UPower { devices })
            .serve_at(path("DisplayDevice"), laptop);
        for (name, device) in listed {
            bus = bus.serve_at(path(name), device);
        }
        let _bus = bus.name("org.freedesktop.UPower").build().await?;
        std::future::pending::<zbus::Result<()>>().await
    });
    if let Err(error) = served {
        eprintln!("fake_upower: {error}");
        std::process::exit(1);
    }
}
