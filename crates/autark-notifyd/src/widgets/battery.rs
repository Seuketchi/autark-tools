//! Batteries from UPower: the laptop's, then Bluetooth and other wireless devices (BlueZ hands
//! their levels to UPower). Read while the widget is on the desktop.

use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

use super::clock::{drawing, ink};
use super::grid::Size;
use super::pace::Pace;
use super::{Sources, frame};
use crate::shared::Shared;

#[zbus::proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower"
)]
trait UPower {
    fn enumerate_devices(&self) -> zbus::Result<Vec<zbus::OwnedObjectPath>>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower.Device",
    default_service = "org.freedesktop.UPower"
)]
trait Device {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn power_supply(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn is_present(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn percentage(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn model(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn time_to_empty(&self) -> zbus::Result<i64>;
}

const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
/// UPower's `Type` values we use.
const LINE_POWER: u32 = 1;
const BATTERY: u32 = 2;
/// UPower's `State` values.
const CHARGING: u32 = 1;
const DISCHARGING: u32 = 2;
const FULLY_CHARGED: u32 = 4;
/// Below this, in percent, a level shows as low.
const LOW: f64 = 20.0;

#[derive(Clone, PartialEq, Debug)]
pub struct Battery {
    pub name: String,
    pub percent: f64,
    /// UPower's `Type`.
    pub kind: u32,
    /// The laptop's own, as against a device's.
    pub laptop: bool,
    /// Of the laptop's: how long is left, or that it is charging or charged.
    pub status: Option<String>,
}

pub async fn read(connection: &zbus::Connection) -> zbus::Result<Vec<Battery>> {
    let mut found = Vec::new();
    let laptop = DeviceProxy::builder(connection)
        .path(DISPLAY_DEVICE)
        .build()
        .await?;
    if laptop.is_present().await? && laptop.kind().await? == BATTERY {
        let state = laptop.state().await?;
        let left = if state == DISCHARGING {
            laptop.time_to_empty().await?
        } else {
            0
        };
        found.push(Battery {
            name: "This laptop".to_owned(),
            percent: laptop.percentage().await?,
            kind: BATTERY,
            laptop: true,
            status: status(state, left),
        });
    }
    for path in UPowerProxy::new(connection)
        .await?
        .enumerate_devices()
        .await?
    {
        // One that goes away while it is read is left out alone.
        match wireless(connection, path).await {
            Ok(Some(battery)) => found.push(battery),
            Ok(None) => {}
            Err(err) => eprintln!("notifyd: reading a battery from UPower: {err}"),
        }
    }
    found.retain(|battery| battery.percent.is_finite());
    Ok(found)
}

/// The device at `path`, unless it powers the laptop or isn't there.
async fn wireless(
    connection: &zbus::Connection,
    path: zbus::OwnedObjectPath,
) -> zbus::Result<Option<Battery>> {
    let device = DeviceProxy::builder(connection).path(path).build().await?;
    let kind = device.kind().await?;
    // Devices that power the laptop are already in the display device.
    if device.power_supply().await?
        || kind == LINE_POWER
        || !device.is_present().await.unwrap_or(true)
    {
        return Ok(None);
    }
    let model = device.model().await.unwrap_or_default();
    let name = if model.trim().is_empty() {
        kind_name(kind).to_owned()
    } else {
        model.trim().to_owned()
    };
    Ok(Some(Battery {
        name,
        percent: device.percentage().await?,
        kind,
        laptop: false,
        status: None,
    }))
}

fn status(state: u32, seconds_left: i64) -> Option<String> {
    match state {
        CHARGING => Some("charging".to_owned()),
        FULLY_CHARGED => Some("Charged".to_owned()),
        DISCHARGING if seconds_left > 0 => Some(format!("{} left", duration(seconds_left))),
        _ => None,
    }
}

fn duration(seconds: i64) -> String {
    let minutes = seconds / 60;
    if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {} min", minutes / 60, minutes % 60)
    }
}

/// UPower's names for device types, for devices that don't give a model.
fn kind_name(kind: u32) -> &'static str {
    match kind {
        5 => "Mouse",
        6 => "Keyboard",
        8 => "Phone",
        10 => "Tablet",
        12 => "Game controller",
        13 => "Pen",
        14 => "Touchpad",
        17 => "Headset",
        18 => "Speakers",
        19 => "Headphones",
        26 => "Watch",
        _ => "Device",
    }
}

/// The sign in a battery's ring: what it is in, or that the laptop is charging.
fn icon(battery: &Battery) -> &'static str {
    if battery.laptop {
        return if battery.status.as_deref() == Some("charging") {
            "zap"
        } else {
            "laptop"
        };
    }
    match battery.kind {
        5 => "mouse",
        6 => "keyboard",
        8 | 10 => "smartphone",
        17 | 19 => "headphones",
        _ => "zap",
    }
}

fn low(percent: f64) -> bool {
    percent < LOW
}

fn level(percent: f64) -> String {
    if low(percent) {
        format!("{percent:.0}% · low")
    } else {
        format!("{percent:.0}%")
    }
}

/// What the card lists, or the line it says instead.
fn listed(read: &Read) -> Result<&[Battery], &'static str> {
    match read {
        None => Err("Reading…"),
        Some(Err(Unreadable)) => Err("Can’t read the battery"),
        // A desktop PC with nothing wireless. The card stays: a hidden one would leave its place a hole that
        // takes clicks.
        Some(Ok(found)) if found.is_empty() => Err("No battery"),
        Some(Ok(found)) => Ok(found),
    }
}

/// UPower couldn't be asked.
#[derive(Clone, PartialEq, Debug)]
pub struct Unreadable;

/// What is known of the batteries: None until read.
pub type Read = Option<Result<Vec<Battery>, Unreadable>>;

/// One reading over `connection`, the system bus.
async fn ask(connection: zbus::Result<zbus::Connection>) -> Read {
    match async { read(&connection?).await }.await {
        Ok(found) => Some(Ok(found)),
        Err(err) => {
            eprintln!("notifyd: reading batteries from UPower: {err}");
            Some(Err(Unreadable))
        }
    }
}

/// Reads the batteries every half minute, or every minute when slow, until dropped.
pub async fn follow(batteries: Shared<Read>, pace: Pace) {
    let every = Duration::from_secs(if pace == Pace::Slow { 60 } else { 30 });
    loop {
        batteries.set(ask(zbus::Connection::system().await).await);
        glib::timeout_future(every).await;
    }
}

/// The colour of a battery's charge.
fn charge(percent: f64) -> &'static str {
    if low(percent) { "danger" } else { "accent" }
}

/// A ring `side` across and `thick`, as full as the battery, round its sign.
fn ring(battery: &Battery, side: i32, thick: f64, sign: i32) -> gtk::Overlay {
    let percent = battery.percent.clamp(0.0, 100.0);
    let circle = drawing(move |area, cr, width, height| {
        let (x, y) = (width / 2.0, height / 2.0);
        let radius = x.min(y) - thick / 2.0;
        cr.set_line_width(thick);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        ink(area, cr, "track", 1.0);
        cr.arc(x, y, radius, 0.0, TAU);
        let _ = cr.stroke();
        if percent > 0.0 {
            ink(area, cr, charge(percent), 1.0);
            let top = -FRAC_PI_2;
            cr.arc(x, y, radius, top, top + TAU * percent / 100.0);
            let _ = cr.stroke();
        }
    });
    circle.set_content_width(side);
    circle.set_content_height(side);
    let ring = gtk::Overlay::builder()
        .child(&circle)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    ring.add_overlay(&frame::sign(icon(battery), sign));
    ring
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(1)
        .hexpand(true)
        .build();
    label.add_css_class(class);
    label
}

/// A battery as a column: its ring, its level and, with room, whose it is.
fn column(battery: &Battery, named: bool) -> gtk::Box {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .width_request(64)
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    // The sign says whose it is only to those who see it.
    column.update_property(&[gtk::accessible::Property::Label(&battery.name)]);
    column.append(&ring(battery, 64, 7.0, 24));
    let said = label(
        &if named {
            level(battery.percent)
        } else {
            format!("{:.0}%", battery.percent)
        },
        "level",
    );
    if low(battery.percent) {
        said.add_css_class("low");
    }
    column.append(&said);
    if named {
        column.append(&label(&battery.name, "name"));
    }
    column
}

/// A device as a row of the large card.
fn row(battery: &Battery) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("device");
    row.append(&ring(battery, 34, 4.0, 16));
    let name = label(&battery.name, "name");
    name.set_xalign(0.0);
    row.append(&name);
    let said = gtk::Label::new(Some(&level(battery.percent)));
    said.add_css_class("level");
    if low(battery.percent) {
        said.add_css_class("low");
    }
    row.append(&said);
    row
}

/// The laptop's own, drawn large.
fn panel(battery: &Battery) -> gtk::Overlay {
    let sky = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sky.add_css_class("panel");
    sky.set_size_request(-1, 132);
    let panel = gtk::Overlay::builder().child(&sky).build();
    let said = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Center)
        .margin_start(16)
        .build();
    for (text, class) in [
        (battery.name.as_str(), "whose"),
        (&format!("{:.0}%", battery.percent), "big"),
        (battery.status.as_deref().unwrap_or(""), "status"),
    ] {
        let label = gtk::Label::new(Some(text));
        label.set_xalign(0.0);
        label.add_css_class(class);
        said.append(&label);
    }
    panel.add_overlay(&said);
    let percent = battery.percent.clamp(0.0, 100.0);
    let case = drawing(move |area, cr, _, _| {
        ink(area, cr, "card", 1.0);
        rounded(cr, 1.0, 1.0, 154.0, 62.0, 12.0);
        let _ = cr.fill_preserve();
        ink(area, cr, "text", 1.0);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        rounded(cr, 159.0, 22.0, 6.0, 20.0, 3.0);
        let _ = cr.fill();
        if percent > 0.0 {
            ink(area, cr, charge(percent), 1.0);
            let wide = 142.0 * percent / 100.0;
            rounded(cr, 7.0, 7.0, wide, 50.0, 7.0_f64.min(wide / 2.0));
            let _ = cr.fill();
        }
    });
    case.set_content_width(168);
    case.set_content_height(64);
    case.set_halign(gtk::Align::End);
    case.set_valign(gtk::Align::Center);
    case.set_margin_end(16);
    panel.add_overlay(&case);
    panel
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

/// Fills `body` for a card of `size`.
fn fill(body: &gtk::Box, size: Size, found: &[Battery]) {
    match size {
        Size::Small | Size::Medium => {
            let small = size == Size::Small;
            let rings = gtk::Box::builder()
                // Two rings of 64 and this fill a small card's 138 exactly.
                .spacing(if small { 10 } else { 12 })
                .homogeneous(true)
                .vexpand(true)
                .valign(gtk::Align::Center)
                .build();
            if small {
                rings.set_halign(gtk::Align::Center);
            }
            for battery in found.iter().take(if small { 2 } else { 3 }) {
                rings.append(&column(battery, !small));
            }
            body.append(&rings);
        }
        Size::Large => {
            let (laptop, devices): (Vec<_>, Vec<_>) =
                found.iter().partition(|battery| battery.laptop);
            for battery in &laptop {
                body.append(&panel(battery));
            }
            let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
            // Without the laptop's there is room for twice as many.
            for battery in devices.iter().take(if laptop.is_empty() { 6 } else { 3 }) {
                if list.first_child().is_some() {
                    list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
                }
                list.append(&row(battery));
            }
            body.append(&list);
        }
    }
}

pub fn card(sources: &Sources, size: Size) -> gtk::Box {
    let frame = frame::frame(size, "zap", "sys_green", "Battery");
    frame.card.add_css_class("battery");
    let left = gtk::Label::new(None);
    left.add_css_class("widget-quiet");
    // The large card says it under the level.
    if size == Size::Medium {
        frame.accessory(&left);
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
    body.set_vexpand(true);
    frame.body.append(&body);
    sources.batteries.watch(&frame.card, move |_, batteries| {
        while let Some(child) = body.first_child() {
            body.remove(&child);
        }
        let status = batteries
            .iter()
            .flatten()
            .flatten()
            .find_map(|battery| battery.status.as_deref());
        left.set_label(status.unwrap_or(""));
        match listed(batteries) {
            Ok(found) => fill(&body, size, found),
            Err(line) => body.append(&frame::quiet(line)),
        }
    });
    frame.card
}

/// A bus of a test's own, stopped when this drops.
#[cfg(test)]
pub(super) mod bus {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};

    pub struct Bus(Child, String);

    impl Bus {
        /// None where there is no dbus-daemon to run one.
        pub fn start() -> Option<Self> {
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()
                .ok()?;
            let mut address = String::new();
            BufReader::new(child.stdout.take()?)
                .read_line(&mut address)
                .ok()?;
            Some(Self(child, address.trim().to_owned()))
        }

        pub fn builder(&self) -> zbus::connection::Builder<'_> {
            zbus::connection::Builder::address(self.1.as_str())
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(kind: u32) -> Battery {
        Battery {
            name: "Device".to_owned(),
            percent: 80.0,
            kind,
            laptop: false,
            status: None,
        }
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn no_battery_card_asks_for_more_width_than_its_place() {
        autark_common::theme::install(include_str!("../notifyd.css"));
        autark_common::theme::install(crate::widgets::CSS);
        let laptop = Battery {
            laptop: true,
            ..device(2)
        };
        let named = Battery {
            name: "W".repeat(200),
            ..device(5)
        };
        let found = [laptop, named.clone(), named];
        for size in [Size::Small, Size::Medium, Size::Large] {
            let frame = frame::frame(size, "zap", "sys_green", "Battery");
            frame.card.add_css_class("battery");
            let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
            frame.body.append(&body);
            fill(&body, size, &found);
            let least = frame.card.measure(gtk::Orientation::Horizontal, -1).0;
            assert!(least <= size.pixels().0, "{size:?}: {least}");
        }
    }

    #[test]
    fn not_read_yet_and_no_battery_are_said_in_words() {
        assert_eq!(listed(&None).err(), Some("Reading…"));
        assert_eq!(listed(&Some(Ok(Vec::new()))).err(), Some("No battery"));
        assert_eq!(listed(&Some(Ok(vec![device(5)]))).map(<[_]>::len), Ok(1));
    }

    #[test]
    fn the_laptops_battery_says_charging_charged_or_how_long_is_left() {
        assert_eq!(status(CHARGING, 0).as_deref(), Some("charging"));
        assert_eq!(status(FULLY_CHARGED, 0).as_deref(), Some("Charged"));
        assert_eq!(
            status(DISCHARGING, 12_000).as_deref(),
            Some("3 h 20 min left")
        );
        assert_eq!(status(DISCHARGING, 1_500).as_deref(), Some("25 min left"));
        // UPower says 0 while it does not know yet.
        assert_eq!(status(DISCHARGING, 0), None);
    }

    #[test]
    fn each_kind_of_device_has_its_sign_and_a_charging_laptop_says_so() {
        let signs: Vec<&str> = [5, 6, 8, 10, 17, 19, 12]
            .into_iter()
            .map(|kind| icon(&device(kind)))
            .collect();
        assert_eq!(
            signs,
            [
                "mouse",
                "keyboard",
                "smartphone",
                "smartphone",
                "headphones",
                "headphones",
                "zap"
            ]
        );
        let mut laptop = device(BATTERY);
        laptop.laptop = true;
        assert_eq!(icon(&laptop), "laptop");
        laptop.status = status(CHARGING, 0);
        assert_eq!(icon(&laptop), "zap");
    }

    #[test]
    fn a_level_under_twenty_says_it_is_low() {
        assert_eq!(level(80.0), "80%");
        assert_eq!(level(20.0), "20%");
        assert_eq!(level(15.0), "15% · low");
    }

    /// UPower as far as the card reads it, listing a device it no longer has.
    struct Listing(Vec<&'static str>);

    #[zbus::interface(name = "org.freedesktop.UPower")]
    impl Listing {
        fn enumerate_devices(&self) -> Vec<zbus::OwnedObjectPath> {
            let path = |name: &&str| format!("/org/freedesktop/UPower/devices/{name}");
            self.0
                .iter()
                .map(|name| path(name).try_into().expect("a path"))
                .collect()
        }
    }

    struct Level {
        kind: u32,
        percentage: f64,
    }

    #[zbus::interface(name = "org.freedesktop.UPower.Device")]
    impl Level {
        #[zbus(property, name = "Type")]
        fn kind(&self) -> u32 {
            self.kind
        }
        #[zbus(property)]
        fn power_supply(&self) -> bool {
            self.kind == BATTERY
        }
        #[zbus(property)]
        fn is_present(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn percentage(&self) -> f64 {
            self.percentage
        }
        #[zbus(property)]
        fn state(&self) -> u32 {
            FULLY_CHARGED
        }
        #[zbus(property)]
        fn model(&self) -> String {
            String::new()
        }
    }

    #[test]
    fn a_device_that_went_away_or_has_no_level_is_left_out_alone() {
        let Some(bus) = bus::Bus::start() else {
            eprintln!("skipped: no dbus-daemon to run a private bus with");
            return;
        };
        let device = |name: &str| format!("/org/freedesktop/UPower/devices/{name}");
        let level = |kind, percentage| Level { kind, percentage };
        zbus::block_on(async {
            let _upower = bus
                .builder()
                .name("org.freedesktop.UPower")
                .serve_at(
                    "/org/freedesktop/UPower",
                    Listing(vec!["gone", "unsaid", "mouse"]),
                )
                .serve_at(device("DisplayDevice"), level(BATTERY, 80.0))
                .serve_at(device("unsaid"), level(6, f64::NAN))
                .serve_at(device("mouse"), level(5, 60.0))
                .build()
                .await?;
            let found = read(&bus.builder().build().await?).await?;
            let found: Vec<(&str, f64)> = found
                .iter()
                .map(|battery| (battery.name.as_str(), battery.percent))
                .collect();
            assert_eq!(found, [("This laptop", 80.0), ("Mouse", 60.0)]);
            zbus::Result::Ok(())
        })
        .expect("a private bus");
    }

    #[test]
    fn with_no_upower_the_card_says_it_cannot_be_read() {
        let Some(bus) = bus::Bus::start() else {
            eprintln!("skipped: no dbus-daemon to run a private bus with");
            return;
        };
        let read = zbus::block_on(async { ask(bus.builder().build().await).await });
        assert_eq!(listed(&read).err(), Some("Can’t read the battery"));
    }
}
