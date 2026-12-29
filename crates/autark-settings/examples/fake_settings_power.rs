//! Stand-ins for UPower, the hardware helper and logind on the fake laptop (`tests/look/settings.sh`), on its private
//! system bus only: `fake_settings_power --private-bus` has a battery at 64 % running the laptop. `charging`,
//! `limit` (held at its limit), `low` or `none` (no battery) after it change that, and `blocked` adds a lock that
//! holds off sleep. The helper takes every write and changes nothing.

#[allow(dead_code)]
#[path = "fake_settings_base.rs"]
mod base;

use zbus::OwnedObjectPath;

const UPOWER: &str = "/org/freedesktop/UPower";
const BATTERY: &str = "/org/freedesktop/UPower/devices/battery_BAT0";

#[derive(Clone, Copy)]
struct Device {
    present: bool,
    percentage: f64,
    state: u32,
    empty: i64,
    full: i64,
}

#[zbus::interface(name = "org.freedesktop.UPower.Device")]
impl Device {
    #[zbus(property)]
    fn percentage(&self) -> f64 {
        self.percentage
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.state
    }

    #[zbus(property)]
    fn time_to_empty(&self) -> i64 {
        self.empty
    }

    #[zbus(property)]
    fn time_to_full(&self) -> i64 {
        self.full
    }

    #[zbus(property)]
    fn is_present(&self) -> bool {
        self.present
    }

    #[zbus(property, name = "Type")]
    fn kind(&self) -> u32 {
        2
    }

    #[zbus(property)]
    fn power_supply(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn energy_full(&self) -> f64 {
        48.0
    }

    #[zbus(property)]
    fn energy_full_design(&self) -> f64 {
        60.0
    }

    #[zbus(property)]
    fn charge_cycles(&self) -> i32 {
        -1
    }
}

struct Upower(bool);

#[zbus::interface(name = "org.freedesktop.UPower")]
impl Upower {
    fn enumerate_devices(&self) -> Vec<OwnedObjectPath> {
        vec![OwnedObjectPath::try_from(BATTERY).expect("a path")]
    }

    #[zbus(property)]
    fn on_battery(&self) -> bool {
        self.0
    }
}

struct Hardware;

#[zbus::interface(name = "org.autark.Hardware1")]
impl Hardware {
    fn write_setting(&self, path: &str, value: &str) {
        eprintln!("fake_settings_power: not writing {value} to {path}");
    }
}

struct Login(bool);

type Inhibitor = (String, String, String, String, u32, u32);

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Login {
    fn list_inhibitors(&self) -> Vec<Inhibitor> {
        let blocking = (
            "sleep:idle:handle-lid-switch".to_owned(),
            "always-on".to_owned(),
            "Remote work over SSH".to_owned(),
            "block".to_owned(),
            1000,
            1,
        );
        self.0.then_some(blocking).into_iter().collect()
    }
}

async fn serve(word: &str, blocked: bool) -> zbus::Result<()> {
    // UPower's states: 1 charging, 2 discharging, 5 waiting to charge.
    let (percentage, state, empty, full) = match word {
        "charging" => (66.0, 1, 0, 2880),
        "limit" => (80.0, 5, 0, 0),
        "low" => (9.0, 2, 1320, 0),
        _ => (64.0, 2, 12000, 0),
    };
    let device = Device {
        present: word != "none",
        percentage,
        state,
        empty,
        full,
    };
    let _connection = zbus::connection::Builder::system()
        .serve_at(UPOWER, Upower(state == 2))
        .serve_at("/org/freedesktop/UPower/devices/DisplayDevice", device)
        .serve_at(BATTERY, device)
        .serve_at("/org/autark/Hardware1", Hardware)
        .serve_at("/org/freedesktop/login1", Login(blocked))
        .name("org.freedesktop.UPower")
        .name("org.autark.Hardware1")
        .name("org.freedesktop.login1")
        .build()
        .await?;
    std::future::pending().await
}

fn main() {
    base::private_bus_only("fake_settings_power");
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let has = |word: &str| arguments.iter().any(|argument| argument == word);
    let word = ["charging", "limit", "low", "none"]
        .into_iter()
        .find(|word| has(word))
        .unwrap_or_default();
    if let Err(error) = zbus::block_on(serve(word, has("blocked"))) {
        eprintln!("fake_settings_power: {error}");
        std::process::exit(1);
    }
}
