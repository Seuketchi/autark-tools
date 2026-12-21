//! Power: the battery from UPower (charge, time left, health), and the timers, warning and CPU policy in
//! `power.toml`, which `autark-power` watches and applies as it changes. Showing the percentage in the top bar is `bar.toml`'s, which the bar watches.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use autark_common::theme;
use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;
use toml_edit::DocumentMut;

use crate::{bus, config, privileged, ui};

#[zbus::proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower"
)]
trait UPower {
    fn enumerate_devices(&self) -> zbus::Result<Vec<zbus::OwnedObjectPath>>;
    #[zbus(property)]
    fn on_battery(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower.Device",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower/devices/DisplayDevice"
)]
trait Device {
    #[zbus(property)]
    fn percentage(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn time_to_empty(&self) -> zbus::Result<i64>;
    #[zbus(property)]
    fn time_to_full(&self) -> zbus::Result<i64>;
    #[zbus(property)]
    fn is_present(&self) -> zbus::Result<bool>;
    #[zbus(property, name = "Type")]
    fn kind(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn power_supply(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn energy_full(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn energy_full_design(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn charge_cycles(&self) -> zbus::Result<i32>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Login {
    fn list_inhibitors(&self) -> zbus::Result<Vec<Inhibitor>>;
}

/// logind's inhibitor: what it holds back (`sleep:idle:handle-lid-switch`), who, why, `block` or `delay`, uid, pid.
type Inhibitor = (String, String, String, String, u32, u32);

const UPOWER: &str = "UPower";
/// UPower's device states and the battery type.
const CHARGING: u32 = 1;
const DISCHARGING: u32 = 2;
const FULL: u32 = 4;
const BATTERY: u32 = 2;

const BATTERY_SCREEN: [(&str, &str); 4] = [
    ("2", "2 minutes"),
    ("5", "5 minutes"),
    ("10", "10 minutes"),
    ("0", "Never"),
];
const BATTERY_SLEEP: [(&str, &str); 4] = [
    ("10", "10 minutes"),
    ("15", "15 minutes"),
    ("30", "30 minutes"),
    ("0", "Never"),
];
const PLUGGED_SCREEN: [(&str, &str); 4] = [
    ("5", "5 minutes"),
    ("10", "10 minutes"),
    ("30", "30 minutes"),
    ("0", "Never"),
];
const PLUGGED_SLEEP: [(&str, &str); 3] = [("30", "30 minutes"), ("60", "1 hour"), ("0", "Never")];
/// `efficient_cores` and the profiles: the words `power.toml` takes, with what the pane calls them.
const CORES: [(&str, &str); 3] = [
    ("battery", "On battery"),
    ("always", "Always"),
    ("never", "Never"),
];
const PROFILES: [(&str, &str); 3] = [
    ("power-saver", "Power saver"),
    ("balanced", "Balanced"),
    ("performance", "Performance"),
];
/// What closing the lid does: the words of the helper's `lid` verb. `default` is logind's own (it sleeps, except when a
/// display is connected) and is no drop-in at all.
const LID: [(&str, &str); 4] = [
    ("default", "Sleep, unless a display is connected"),
    ("sleep", "Sleep"),
    ("lock", "Lock the screen"),
    ("ignore", "Do nothing"),
];
/// Where the helper writes the choice; logind reads the folder.
const LID_DROPIN: &str = "/etc/systemd/logind.conf.d/zz-autark-lid.conf";
/// `critical_action`: the words `power.toml` takes, with what the pane calls them.
const CRITICAL: [(&str, &str); 4] = [
    ("nothing", "Only warn"),
    ("sleep", "Sleep"),
    ("hibernate", "Hibernate"),
    ("power-off", "Shut down"),
];
const LOW: [(&str, &str); 3] = [("10", "At 10%"), ("15", "At 15%"), ("20", "At 20%")];

struct Battery {
    group: gtk::Box,
    level: gtk::DrawingArea,
    shown: Rc<Cell<f64>>,
    percent: gtk::Label,
    status: gtk::Label,
    health: gtk::Label,
    on_battery: gtk::Box,
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Power", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let report = {
        let status = status.clone();
        move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        }
    };

    let shown = Rc::new(Cell::new(0.0));
    let level = gtk::DrawingArea::builder()
        .content_width(50)
        .content_height(24)
        .valign(gtk::Align::Center)
        .build();
    level.set_draw_func({
        let shown = shown.clone();
        move |_, cr, width, height| {
            draw_battery(cr, f64::from(width), f64::from(height), shown.get())
        }
    });
    theme::redraw_on_change(&level);
    let percent = gtk::Label::new(Some("—"));
    percent.add_css_class("battery-percent");
    percent.set_xalign(0.0);
    let charge = ui::note("");
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text.append(&percent);
    text.append(&charge);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 20);
    ui::mark_row(&top);
    top.add_css_class("battery");
    top.append(&level);
    top.append(&text);
    let group = ui::group();
    group.append(&top);
    let health = gtk::Label::new(Some("—"));
    health.add_css_class("value");
    group.append(&ui::row("Battery health", None, &health));
    column.append(&group);
    // A lock that blocks sleep (a "keep awake" for remote work, say) makes the timers and the lid do nothing: say so.
    let blocked = ui::note("");
    blocked.set_wrap(true);
    blocked.set_visible(false);
    column.append(&blocked);
    glib::spawn_future_local({
        let blocked = blocked.downgrade();
        async move {
            let Ok(connection) = bus::system().await else {
                return;
            };
            let Ok(login) = LoginProxy::new(&connection).await else {
                return;
            };
            let found = login.list_inhibitors().await.unwrap_or_default();
            if let (Some(blocked), Some(text)) = (blocked.upgrade(), blocking(&found)) {
                blocked.set_label(&text);
                blocked.set_visible(true);
            }
        }
    });

    let document = config::read("power");
    let timers = |section: &'static str,
                  screen: &[(&str, &str)],
                  sleep: &[(&str, &str)],
                  defaults: (i64, i64)| {
        let group = ui::group();
        for (key, label, options, fallback) in [
            (
                "screen_off",
                "Turn the screen off after",
                screen,
                defaults.0,
            ),
            ("sleep", "Sleep after", sleep, defaults.1),
        ] {
            let key = format!("{section}.{key}");
            let current = config::get_int(&document, &key).unwrap_or(fallback);
            let report = report.clone();
            let dropdown = minutes_choice(options, current, move |minutes| {
                report(config::edit("power", |document| {
                    config::set_in(document, &key, minutes)
                }))
            });
            let place = if section == "battery" {
                "on battery"
            } else {
                "plugged in"
            };
            dropdown.update_property(&[gtk::accessible::Property::Label(&format!(
                "{label}, {place}"
            ))]);
            group.append(&ui::row(label, None, &dropdown));
        }
        group
    };
    let on_battery = ui::section(
        "On battery",
        None,
        &timers("battery", &BATTERY_SCREEN, &BATTERY_SLEEP, (2, 10)),
    );
    column.append(&on_battery);
    column.append(&ui::section(
        "Plugged in",
        None,
        &timers("plugged_in", &PLUGGED_SCREEN, &PLUGGED_SLEEP, (5, 30)),
    ));

    column.append(&ui::section(
        "Processor",
        None,
        &processor(&document, &report),
    ));

    let more = ui::group();
    let bar = config::get_bool(&config::read("bar"), "battery_percent").unwrap_or(true);
    let switch = ui::switch(bar, {
        let report = report.clone();
        move |on| {
            ui::kept(
                config::edit("bar", |document| {
                    config::set_in(document, "battery_percent", on)
                }),
                &report,
            )
        }
    });
    switch.update_property(&[gtk::accessible::Property::Label(
        "Show the battery percentage in the top bar",
    )]);
    more.append(&ui::row(
        "Show the percentage in the top bar",
        None,
        &switch,
    ));
    let low = config::get_int(&document, "low_battery").unwrap_or(10);
    let warn = {
        let report = report.clone();
        let mut options: Vec<(String, String)> = LOW
            .iter()
            .map(|(value, label)| (value.to_string(), label.to_string()))
            .collect();
        if !options.iter().any(|(value, _)| *value == low.to_string()) {
            options.push((
                low.to_string(),
                if low == 0 {
                    "Never".into()
                } else {
                    format!("At {low}%")
                },
            ));
        }
        let options: Vec<(&str, &str)> = options
            .iter()
            .map(|(value, label)| (value.as_str(), label.as_str()))
            .collect();
        ui::choice(&options, &low.to_string(), move |value| {
            let percent: i64 = value.parse().unwrap_or(10);
            report(config::edit("power", |document| {
                config::set_in(document, "low_battery", percent)
            }));
        })
    };
    warn.update_property(&[gtk::accessible::Property::Label(
        "Warn when the battery is low",
    )]);
    more.append(&ui::row("Warn when the battery is low", None, &warn));
    let critical = words(
        &document,
        "critical_action",
        &CRITICAL,
        "nothing",
        "When the battery is critically low",
        &report,
    );
    more.append(&ui::row(
        "When the battery is almost empty",
        Some("At 5%, after a notice and a minute; plugging in cancels it. Hibernate needs swap set up for it; without it the laptop sleeps"),
        &critical,
    ));
    more.append(&ui::row(
        "Closing the lid",
        None,
        &lid(
            &std::fs::read_to_string(LID_DROPIN).unwrap_or_default(),
            report.clone(),
        ),
    ));
    column.append(&more);
    ui::status_at_top(&column, &status);

    let battery = Rc::new(Battery {
        group,
        level,
        shown,
        percent,
        status: charge,
        health,
        on_battery,
    });
    glib::spawn_future_local(watch(battery));
    page.upcast()
}

/// What the pane says when an inhibitor that blocks (not one that only delays) holds back sleep, idle or the lid:
/// "Sleep and the lid are blocked by always-on (Remote work over SSH)".
fn blocking(inhibitors: &[Inhibitor]) -> Option<String> {
    let mut sleep = false;
    let mut lid = false;
    let mut who: Vec<String> = Vec::new();
    for (what, name, why, mode, _, _) in inhibitors {
        if mode != "block" {
            continue;
        }
        let holds: Vec<&str> = what.split(':').collect();
        let (this_sleep, this_lid) = (
            holds.iter().any(|word| matches!(*word, "sleep" | "idle")),
            holds.contains(&"handle-lid-switch"),
        );
        if !this_sleep && !this_lid {
            continue;
        }
        sleep |= this_sleep;
        lid |= this_lid;
        let named = if why.is_empty() {
            name.clone()
        } else {
            format!("{name} ({why})")
        };
        if !who.contains(&named) {
            who.push(named);
        }
    }
    let held = match (sleep, lid) {
        (true, true) => "Sleep and the lid are",
        (true, false) => "Sleep is",
        (false, true) => "The lid is",
        (false, false) => return None,
    };
    Some(format!(
        "{held} blocked by {}, so the timers below may not take effect.",
        who.join(", ")
    ))
}

/// Which of `LID` a drop-in is: the one that sets all three lid keys to one action, else logind's own.
fn lid_word(dropin: &str) -> &'static str {
    let get = |key: &str| {
        dropin
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(name, _)| name.trim() == key)
            .map(|(_, value)| value.trim())
    };
    let all = [
        get("HandleLidSwitch"),
        get("HandleLidSwitchExternalPower"),
        get("HandleLidSwitchDocked"),
    ];
    [("sleep", "suspend"), ("lock", "lock"), ("ignore", "ignore")]
        .into_iter()
        .find(|(_, logind)| all.iter().all(|value| *value == Some(*logind)))
        .map_or("default", |(word, _)| word)
}

/// The lid drop-down. A change runs the root helper (asking for the password), which writes logind's drop-in and has it
/// read again; if that fails or is cancelled the drop-down goes back to what it was.
fn lid(dropin: &str, report: impl Fn(Result<(), String>) + Clone + 'static) -> gtk::DropDown {
    let shown = Rc::new(Cell::new(lid_word(dropin)));
    let this: Rc<OnceCell<glib::WeakRef<gtk::DropDown>>> = Rc::default();
    let dropdown = ui::choice(&LID, shown.get(), {
        let (shown, this) = (shown.clone(), this.clone());
        move |value| {
            let Some((word, _)) = LID.iter().find(|(word, _)| *word == value) else {
                return;
            };
            // Putting the old choice back re-enters here with the word already shown.
            if *word == shown.get() {
                return;
            }
            let dropdown = this.get().and_then(|weak| weak.upgrade());
            let window = dropdown
                .as_ref()
                .and_then(|d| d.root())
                .and_downcast::<gtk::Window>();
            let (shown, report) = (shown.clone(), report.clone());
            privileged::run(
                window.as_ref(),
                "change what closing the lid does",
                vec!["lid".to_owned(), (*word).to_owned()],
                None,
                move |result| match result {
                    Ok(_) => {
                        shown.set(word);
                        report(Ok(()));
                    }
                    Err(error) => {
                        report(Err(error));
                        if let Some(dropdown) = dropdown
                            && let Some(back) = LID.iter().position(|(w, _)| *w == shown.get())
                        {
                            dropdown.set_selected(back as u32);
                        }
                    }
                },
            );
        }
    });
    let _ = this.set(dropdown.downgrade());
    dropdown.update_property(&[gtk::accessible::Property::Label("Closing the lid")]);
    dropdown
}

/// The value `key` holds if it is one of `options`, else `fallback`: a word `autark-power` would not take shows as
/// the default, which is what it then runs with.
fn word(document: &DocumentMut, key: &str, options: &[(&str, &str)], fallback: &str) -> String {
    config::get_str(document, key)
        .filter(|value| options.iter().any(|(word, _)| word == value))
        .unwrap_or_else(|| fallback.to_owned())
}

/// A drop-down of words that writes `key` on a change.
fn words(
    document: &DocumentMut,
    key: &'static str,
    options: &[(&str, &str)],
    fallback: &str,
    label: &str,
    report: &(impl Fn(Result<(), String>) + Clone + 'static),
) -> gtk::DropDown {
    let report = report.clone();
    let dropdown = ui::choice(
        options,
        &word(document, key, options, fallback),
        move |value| {
            report(config::edit("power", |document| {
                config::set_in(document, key, value)
            }))
        },
    );
    dropdown.update_property(&[gtk::accessible::Property::Label(label)]);
    dropdown
}

/// The CPU policy `autark-power` applies when `power.toml` changes: the efficiency cores, the power profile for
/// each power source, and the focused app's CPU weight.
fn processor(
    document: &DocumentMut,
    report: &(impl Fn(Result<(), String>) + Clone + 'static),
) -> gtk::Box {
    let group = ui::group();
    let cores = words(
        document,
        "efficient_cores",
        &CORES,
        "battery",
        "Keep background work on the efficient cores",
        report,
    );
    group.append(&ui::row(
        "Background work on efficient cores",
        Some("Only on processors that have them"),
        &cores,
    ));

    let boost = ui::switch(config::get_bool(document, "focus_boost").unwrap_or(true), {
        let report = report.clone();
        move |on| {
            ui::kept(
                config::edit("power", |document| {
                    config::set_in(document, "focus_boost", on)
                }),
                &report,
            )
        }
    });
    boost.update_property(&[gtk::accessible::Property::Label(
        "Give the app you are using more processor time",
    )]);
    group.append(&ui::row(
        "Favour the app in front",
        Some("It gets more processor time than background apps"),
        &boost,
    ));

    let on_battery = words(
        document,
        "battery_profile",
        &PROFILES,
        "power-saver",
        "Power mode on battery",
        report,
    );
    let plugged_in = words(
        document,
        "plugged_in_profile",
        &PROFILES,
        "balanced",
        "Power mode when plugged in",
        report,
    );
    let profiles = ui::switch(
        config::get_bool(document, "power_profiles").unwrap_or(true),
        {
            let report = report.clone();
            let on_battery = on_battery.clone();
            let plugged_in = plugged_in.clone();
            move |on| {
                let kept = ui::kept(
                    config::edit("power", |document| {
                        config::set_in(document, "power_profiles", on)
                    }),
                    &report,
                );
                if kept {
                    on_battery.set_sensitive(on);
                    plugged_in.set_sensitive(on);
                }
                kept
            }
        },
    );
    profiles.update_property(&[gtk::accessible::Property::Label(
        "Change the power mode with the power source",
    )]);
    on_battery.set_sensitive(profiles.is_active());
    plugged_in.set_sensitive(profiles.is_active());
    let rows = [
        ui::row(
            "Change power mode with the power source",
            Some("Uses power-profiles-daemon"),
            &profiles,
        ),
        ui::row("Power mode on battery", None, &on_battery),
        ui::row("Power mode when plugged in", None, &plugged_in),
    ];
    for row in &rows {
        group.append(row);
    }
    // Without power-profiles-daemon these rows would save and change nothing, so they make way for a note.
    let missing = ui::row(
        "Power modes",
        Some(
            "Needs power-profiles-daemon, which isn't installed. This laptop's own modes are in Hardware.",
        ),
        &{
            let value = ui::value("Not available");
            value.set_wrap(false);
            value
        },
    );
    missing.set_visible(false);
    group.append(&missing);
    glib::spawn_future_local(async move {
        if !profiles_daemon().await {
            for row in &rows {
                row.set_visible(false);
            }
            missing.set_visible(true);
        }
    });
    group.append(&ui::row(
        "Charge limit, fans, performance mode and keyboard light",
        Some("In the Hardware app"),
        &ui::button("Open Hardware", |_| open_hardware()),
    ));
    group
}

/// Whether power-profiles-daemon runs or can be started on the system bus.
async fn profiles_daemon() -> bool {
    const NAME: &str = "net.hadess.PowerProfiles";
    let Ok(connection) = zbus::Connection::system().await else {
        return false;
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(&connection).await else {
        return false;
    };
    let Ok(name) = zbus::names::BusName::try_from(NAME) else {
        return false;
    };
    if dbus.name_has_owner(name).await.unwrap_or(false) {
        return true;
    }
    dbus.list_activatable_names()
        .await
        .is_ok_and(|names| names.iter().any(|name| name.as_str() == NAME))
}

/// Opens the Hardware app (`autark-hw`) in its own scope, as the launcher would.
fn open_hardware() {
    match std::process::Command::new("autark-launch")
        .arg("autark-hw.desktop")
        .spawn()
    {
        // Waited for on a thread so it leaves no zombie; it returns once the app runs.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(error) => eprintln!("settings: autark-launch: {error}"),
    }
}

/// A drop-down of minutes, with the file's own value added when it isn't one of the choices.
fn minutes_choice(
    options: &[(&str, &str)],
    current: i64,
    changed: impl Fn(i64) + 'static,
) -> gtk::DropDown {
    let mut owned: Vec<(String, String)> = options
        .iter()
        .map(|(value, label)| (value.to_string(), label.to_string()))
        .collect();
    if !owned.iter().any(|(value, _)| *value == current.to_string()) {
        owned.push((current.to_string(), duration(current * 60)));
    }
    let options: Vec<(&str, &str)> = owned
        .iter()
        .map(|(value, label)| (value.as_str(), label.as_str()))
        .collect();
    ui::choice(&options, &current.to_string(), move |value| {
        changed(value.parse().unwrap_or(0))
    })
}

async fn watch(battery: Rc<Battery>) {
    let connected = async {
        let connection = bus::system().await?;
        let upower = UPowerProxy::new(&connection).await?;
        let display = DeviceProxy::new(&connection).await?;
        // The laptop's own battery, for its health; the display device is the sum of every battery.
        let mut own = None;
        for path in upower.enumerate_devices().await? {
            let device = DeviceProxy::builder(&connection).path(path).build().await?;
            if device.kind().await? == BATTERY && device.power_supply().await.unwrap_or(false) {
                own = Some(device);
                break;
            }
        }
        Ok::<_, zbus::Error>((upower, display, own))
    };
    let (upower, display, own) = match connected.await {
        Ok(found) => found,
        Err(error) => {
            battery.unavailable(&bus::message(error, UPOWER));
            return;
        }
    };
    let mut changes = futures_util::stream::select_all([
        display
            .receive_percentage_changed()
            .await
            .map(|_| ())
            .boxed_local(),
        display
            .receive_state_changed()
            .await
            .map(|_| ())
            .boxed_local(),
        display
            .receive_time_to_empty_changed()
            .await
            .map(|_| ())
            .boxed_local(),
        display
            .receive_time_to_full_changed()
            .await
            .map(|_| ())
            .boxed_local(),
        upower
            .receive_on_battery_changed()
            .await
            .map(|_| ())
            .boxed_local(),
    ]);
    loop {
        battery.show(&display, own.as_ref()).await;
        if changes.next().await.is_none() {
            return;
        }
    }
}

impl Battery {
    async fn show(&self, display: &DeviceProxy<'_>, own: Option<&DeviceProxy<'_>>) {
        if !display.is_present().await.unwrap_or(false) {
            self.unavailable("This computer has no battery.");
            return;
        }
        let percentage = display.percentage().await.unwrap_or(0.0);
        self.shown.set(percentage / 100.0);
        self.level.queue_draw();
        self.percent.set_label(&format!("{percentage:.0}%"));
        let state = display.state().await.unwrap_or(0);
        let status = match state {
            DISCHARGING => match display.time_to_empty().await.unwrap_or(0) {
                0 => "On battery".to_owned(),
                seconds => format!("On battery · about {} left", duration(seconds)),
            },
            CHARGING => match display.time_to_full().await.unwrap_or(0) {
                0 => "Charging".to_owned(),
                seconds => format!("Charging · full in {}", duration(seconds)),
            },
            FULL => "Fully charged".to_owned(),
            _ => "Plugged in, not charging".to_owned(),
        };
        self.status.set_label(&status);
        let health = match own {
            Some(own) => {
                let (full, design) = (
                    own.energy_full().await.unwrap_or(0.0),
                    own.energy_full_design().await.unwrap_or(0.0),
                );
                let cycles = own.charge_cycles().await.unwrap_or(-1);
                match (design > 0.0, cycles > 0) {
                    (true, true) => format!(
                        "{:.0}% of its design capacity · {cycles} cycles",
                        (full / design * 100.0).min(100.0)
                    ),
                    (true, false) => format!(
                        "{:.0}% of its design capacity",
                        (full / design * 100.0).min(100.0)
                    ),
                    _ => "Not reported".to_owned(),
                }
            }
            None => "Not reported".to_owned(),
        };
        self.health.set_label(&health);
    }

    fn unavailable(&self, text: &str) {
        ui::clear(&self.group);
        let label = ui::note(text);
        label.add_css_class("unavailable");
        label.set_wrap(true);
        self.group.append(&label);
        self.on_battery.set_visible(false);
    }
}

/// "5 h 10 min", "45 min".
fn duration(seconds: i64) -> String {
    let minutes = (seconds + 30) / 60;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (1, 0) => "1 hour".to_owned(),
        (hours, 0) => format!("{hours} hours"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// The design's battery: an outline with a nub, filled in the accent to the charge.
fn draw_battery(cr: &gtk::cairo::Context, width: f64, height: f64, charge: f64) {
    let look = theme::look();
    let body = width - 4.0;
    theme::set_source(cr, &look.palette.text, 1.0);
    cr.set_line_width(2.0);
    rounded(cr, 1.0, 1.0, body - 2.0, height - 2.0, 5.0);
    cr.stroke().ok();
    rounded(cr, body, height / 2.0 - 4.0, 3.0, 8.0, 1.0);
    cr.fill().ok();
    theme::set_source(cr, &look.palette.accent, 1.0);
    let inner = body - 8.0;
    rounded(
        cr,
        4.0,
        4.0,
        (inner * charge.clamp(0.0, 1.0)).max(1.0),
        height - 8.0,
        2.5,
    );
    cr.fill().ok();
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let radius = radius.min(width / 2.0).min(height / 2.0);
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
    cr.arc(x + radius, y + radius, radius, PI, PI + FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the pane's drop-downs write, read back the way `autark-power` reads it.
    #[test]
    fn the_cpu_policy_words_round_trip_through_the_file() {
        let mut document = DocumentMut::new();
        assert_eq!(
            word(&document, "efficient_cores", &CORES, "battery"),
            "battery"
        );
        for (value, _) in CORES {
            config::set_in(&mut document, "efficient_cores", value);
            assert_eq!(word(&document, "efficient_cores", &CORES, "battery"), value);
        }
        assert_eq!(
            word(&document, "critical_action", &CRITICAL, "nothing"),
            "nothing"
        );
        for (value, _) in CRITICAL {
            config::set_in(&mut document, "critical_action", value);
            assert_eq!(
                word(&document, "critical_action", &CRITICAL, "nothing"),
                value
            );
        }
        for (value, _) in PROFILES {
            config::set_in(&mut document, "battery_profile", value);
            assert_eq!(
                word(&document, "battery_profile", &PROFILES, "power-saver"),
                value
            );
        }
        config::set_in(&mut document, "power_profiles", false);
        config::set_in(&mut document, "focus_boost", false);
        let text = document.to_string();
        assert!(text.contains("battery_profile = \"performance\""), "{text}");
        assert!(text.contains("power_profiles = false"), "{text}");
        assert!(text.contains("focus_boost = false"), "{text}");
        // A word autark-power would not take is shown as the default it then runs with.
        config::set_in(&mut document, "plugged_in_profile", "turbo");
        assert_eq!(
            word(&document, "plugged_in_profile", &PROFILES, "balanced"),
            "balanced"
        );
    }

    #[test]
    fn a_blocking_inhibitor_is_named_and_a_delaying_one_is_not() {
        let inhibitor = |what: &str, who: &str, why: &str, mode: &str| {
            (
                what.to_owned(),
                who.to_owned(),
                why.to_owned(),
                mode.to_owned(),
                1000,
                1,
            )
        };
        let found = [
            inhibitor("sleep", "UPower", "Pause device polling", "delay"),
            inhibitor(
                "sleep:idle:handle-power-key:handle-lid-switch",
                "always-on",
                "Remote work over SSH",
                "block",
            ),
            inhibitor(
                "sleep",
                "autark-lock",
                "Lock the screen before sleep",
                "delay",
            ),
        ];
        assert_eq!(
            blocking(&found).as_deref(),
            Some(
                "Sleep and the lid are blocked by always-on (Remote work over SSH), so the timers below may not take effect."
            )
        );
        assert_eq!(blocking(&found[..1]), None);
        assert_eq!(
            blocking(&[inhibitor("handle-lid-switch", "x", "", "block")]).as_deref(),
            Some("The lid is blocked by x, so the timers below may not take effect.")
        );
    }

    #[test]
    fn the_lid_choice_reads_back_from_the_drop_in() {
        assert_eq!(lid_word(""), "default");
        let dropin = |action: &str| {
            format!(
                "# Written by Settings\n[Login]\nHandleLidSwitch={action}\nHandleLidSwitchExternalPower={action}\nHandleLidSwitchDocked={action}\n"
            )
        };
        assert_eq!(lid_word(&dropin("suspend")), "sleep");
        assert_eq!(lid_word(&dropin("lock")), "lock");
        assert_eq!(lid_word(&dropin("ignore")), "ignore");
        // Anything else (hand-edited) shows as logind's own.
        assert_eq!(lid_word("[Login]\nHandleLidSwitch=poweroff\n"), "default");
        assert_eq!(
            lid_word(&dropin("suspend").replace("Docked=suspend", "Docked=ignore")),
            "default"
        );
    }

    #[test]
    fn the_cpu_policy_keys_land_at_the_top_of_a_file_that_has_tables() {
        let mut document: DocumentMut =
            "# mine\nlow_battery = 15\n\n[battery]\nscreen_off = 5 # min\n\n[plugged_in]\nsleep = 0\n"
                .parse()
                .unwrap();
        config::set_in(&mut document, "efficient_cores", "never");
        config::set_in(&mut document, "power_profiles", false);
        config::set_in(&mut document, "plugged_in_profile", "performance");
        let text = document.to_string();
        // Read back as the daemon reads it: the keys are the file's own, not inside a table, and the tables are kept.
        let read: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(read["efficient_cores"].as_str(), Some("never"), "{text}");
        assert_eq!(read["power_profiles"].as_bool(), Some(false), "{text}");
        assert_eq!(read["plugged_in_profile"].as_str(), Some("performance"));
        assert_eq!(read["low_battery"].as_integer(), Some(15));
        assert_eq!(read["battery"]["screen_off"].as_integer(), Some(5));
        assert_eq!(read["plugged_in"]["sleep"].as_integer(), Some(0));
        assert!(text.contains("screen_off = 5 # min"), "{text}");
    }

    /// The words are the ones `autark-power`'s `config.rs` takes (kebab-case enum variants).
    #[test]
    fn the_words_are_the_ones_the_daemon_names() {
        let source = include_str!("../../../autark-power/src/config.rs");
        for (value, _) in CORES.iter().chain(PROFILES.iter()) {
            let variant: String = value
                .split('-')
                .map(|part| format!("{}{}", part[..1].to_uppercase(), &part[1..]))
                .collect();
            assert!(source.contains(&format!("    {variant},")), "{variant}");
        }
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(18_600), "5 h 10 min");
        assert_eq!(duration(2_700), "45 min");
        assert_eq!(duration(3_600), "1 hour");
        assert_eq!(duration(7_200), "2 hours");
    }
}
