//! Date & Time: the time now, the time zone, automatic time from the network, and whether the clock is 24-hour
//! everywhere (see `autark_common::hours`).
//! The zone and automatic time are root's, so they go through the helper with your password (see `privileged.rs`). The bar's clock format is `bar.toml`, which the bar watches.

use std::process::Command;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::{config, privileged, ui};

const TWENTY_FOUR: &str = "%a %-d %b  %H:%M";
const TWELVE: &str = "%a %-d %b  %-I:%M %p";

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Date & Time", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let report = {
        let status = status.clone();
        Rc::new(move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        })
    };

    let now = gtk::Label::new(None);
    now.add_css_class("value");
    let tick = {
        let now = now.downgrade();
        move || {
            let Some(now) = now.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if let Ok(time) = glib::DateTime::now_local() {
                now.set_label(
                    &time
                        .format(if autark_common::hours::twelve() {
                            "%A %-d %B %Y, %-I:%M:%S %p"
                        } else {
                            "%A %-d %B %Y, %H:%M:%S"
                        })
                        .map(|text| text.to_string())
                        .unwrap_or_default(),
                );
            }
            glib::ControlFlow::Continue
        }
    };
    tick();
    glib::timeout_add_seconds_local(1, tick);

    let state = timedate();
    let group = ui::group();
    group.append(&ui::row("Now", None, &now));

    let ntp_slot = ui::Slot::default();
    let ntp = ui::switch(state.get("NTP").is_some_and(|value| value == "yes"), {
        let (status, slot) = (status.clone(), ntp_slot.clone());
        move |on| {
            let slot = slot.clone();
            privileged::apply_or(
                &status.clone(),
                "change automatic time",
                &["ntp", if on { "on" } else { "off" }],
                None,
                &status,
                |_| {},
                move || slot.put_back(|switch: &gtk::Switch| switch.set_active(!on)),
            )
        }
    });
    ntp_slot.set(&ntp);
    let synced = if state
        .get("NTPSynchronized")
        .is_some_and(|value| value == "yes")
    {
        "Synchronised with a time server"
    } else {
        "Not synchronised yet"
    };
    group.append(&ui::row("Set time automatically", Some(synced), &ntp));

    let zones = zones();
    let list = gtk::StringList::new(&zones.iter().map(String::as_str).collect::<Vec<_>>());
    let zone = gtk::DropDown::new(Some(list), gtk::Expression::NONE);
    zone.set_enable_search(true);
    zone.set_expression(Some(&gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        None::<gtk::Expression>,
        "string",
    )));
    zone.add_css_class("choice");
    let current = state.get("Timezone").cloned().unwrap_or_default();
    if let Some(index) = zones.iter().position(|zone| *zone == current) {
        zone.set_selected(index as u32);
    }
    zone.connect_selected_notify({
        let (status, zones, current) = (
            status.clone(),
            zones.clone(),
            Rc::new(std::cell::RefCell::new(current)),
        );
        move |zone| {
            let Some(chosen) = zones.get(zone.selected() as usize).cloned() else {
                return;
            };
            if *current.borrow() == chosen {
                return;
            }
            let (current, wanted, back) = (current.clone(), chosen.clone(), current.clone());
            let (zone_back, zones_back) = (zone.downgrade(), zones.clone());
            privileged::apply_or(
                zone,
                "change the time zone",
                &["timezone", &chosen],
                None,
                &status,
                move |_| *current.borrow_mut() = wanted,
                // Shows the zone that is still set; picking the same one again then asks again.
                move || {
                    if let Some(zone) = zone_back.upgrade()
                        && let Some(index) =
                            zones_back.iter().position(|zone| *zone == *back.borrow())
                    {
                        zone.set_selected(index as u32);
                    }
                },
            );
        }
    });
    group.append(&ui::row("Time zone", Some("Type to search"), &zone));
    column.append(&ui::section("Clock", None, &group));

    let bar = ui::group();
    let format = config::get_str(&config::read("bar"), "clock_format")
        .unwrap_or_else(|| TWENTY_FOUR.to_owned());
    let twelve = ui::switch(
        format.contains("%p") || format.contains("%I") || format.contains("%-I"),
        {
            let report = report.clone();
            move |on| {
                ui::kept(
                    config::edit("bar", |document| {
                        config::set_in(
                            document,
                            "clock_format",
                            if on { TWELVE } else { TWENTY_FOUR },
                        )
                    }),
                    &*report,
                )
            }
        },
    );
    bar.append(&ui::row(
        "12-hour clock",
        Some("Everywhere: the top bar, the lock screen and the apps. Otherwise 24-hour"),
        &twelve,
    ));
    column.append(&ui::section("Time format", None, &bar));
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// `timedatectl show` as key and value.
fn timedate() -> std::collections::HashMap<String, String> {
    let output = Command::new("timedatectl")
        .arg("show")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    output
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

fn zones() -> Vec<String> {
    let output = Command::new("timedatectl")
        .arg("list-timezones")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    output.lines().map(str::to_owned).collect()
}
