//! Stand-ins for the displays and night light daemons on the fake laptop (`tests/look/settings.sh`), on its private
//! session bus only: `fake_settings_display --private-bus` has a made-up laptop panel with a wide screen beside it,
//! and a night light that is on until sunrise; `one` after it leaves the laptop panel alone. No screen is touched.

use zbus::fdo;

#[allow(dead_code)]
#[path = "fake_settings_base.rs"]
mod base;

struct Displays(String);

#[zbus::interface(name = "org.autark.Displays1")]
impl Displays {
    fn list(&self) -> &str {
        &self.0
    }

    fn apply(&self, _outputs: &str) {}

    #[zbus(name = "Try")]
    fn try_outputs(&self, _outputs: &str) {}

    fn keep(&self) {}

    fn revert(&self) {}
}

struct NightLight {
    active: bool,
    /// Tonight's sunset and tomorrow's sunrise.
    night: (i64, i64),
}

#[zbus::interface(name = "org.autark.NightLight1")]
impl NightLight {
    fn set_active(&mut self, on: bool) {
        self.active = on;
    }

    fn reload(&self) -> fdo::Result<()> {
        Ok(())
    }

    #[zbus(property)]
    fn active(&self) -> bool {
        self.active
    }

    #[zbus(property)]
    fn schedule(&self) -> &str {
        "sun"
    }

    #[zbus(property)]
    fn manual(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn night(&self) -> (i64, i64) {
        self.night
    }

    #[zbus(property)]
    fn until(&self) -> i64 {
        if self.active {
            self.night.1
        } else {
            self.night.0
        }
    }
}

fn heads(one: bool) -> String {
    let mode = |width: i32, height: i32, refresh: i32, preferred: bool| {
        format!(
            r#"{{"width":{width},"height":{height},"refresh":{refresh},"preferred":{preferred}}}"#
        )
    };
    let head = |name: &str, make: &str, model: &str, inches: &str, modes: &[String], x: i32| {
        format!(
            r#"{{"name":"{name}","make":"{make}","model":"{model}",{inches}"modes":[{}],"enabled":true,"mode":{},"x":{x},"y":0,"scale":1.0,"transform":"normal"}}"#,
            modes.join(","),
            modes[0]
        )
    };
    let mut all = vec![head(
        "eDP-1",
        "BOE",
        "NE156FHM",
        r#""physical":[344,194],"#,
        &[
            mode(1920, 1080, 144_000, true),
            mode(1920, 1080, 60_000, false),
            mode(1280, 720, 60_000, false),
        ],
        0,
    )];
    if !one {
        all.push(head(
            "HDMI-A-1",
            "LG",
            "ULTRAWIDE",
            r#""physical":[800,335],"#,
            &[
                mode(3440, 1440, 60_000, true),
                mode(2560, 1080, 60_000, false),
            ],
            1920,
        ));
    }
    format!("[{}]", all.join(","))
}

/// Today's sunset and tomorrow's sunrise, at the hours the design shows.
fn night() -> (i64, i64) {
    let now = gtk::glib::DateTime::now_local().expect("a clock");
    let at = |day: &gtk::glib::DateTime, hour, minute| {
        gtk::glib::DateTime::from_local(
            day.year(),
            day.month(),
            day.day_of_month(),
            hour,
            minute,
            0.0,
        )
        .expect("a time")
        .to_unix()
    };
    let tomorrow = now.add_days(1).expect("tomorrow");
    (at(&now, 17, 34), at(&tomorrow, 5, 58))
}

async fn serve(one: bool) -> zbus::Result<()> {
    let night_light = NightLight {
        active: true,
        night: night(),
    };
    let _connection = zbus::connection::Builder::session()
        .serve_at("/org/autark/Displays1", Displays(heads(one)))
        .serve_at("/org/autark/NightLight1", night_light)
        .name("org.autark.Displays1")
        .name("org.autark.NightLight1")
        .build()
        .await?;
    std::future::pending().await
}

fn main() {
    base::private_bus_only("fake_settings_display");
    let session = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    if !session.starts_with("unix:path=/tmp/") {
        eprintln!("fake_settings_display: refusing to run: not on the harness's session bus");
        std::process::exit(2);
    }
    let one = std::env::args().any(|argument| argument == "one");
    if let Err(error) = zbus::block_on(serve(one)) {
        eprintln!("fake_settings_display: {error}");
        std::process::exit(1);
    }
}
