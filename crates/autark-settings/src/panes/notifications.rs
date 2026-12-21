//! Notifications: Focus (do not disturb) through `autark-notifyd` live, its `notifyd.toml` for how long banners stay,
//! how many show at once and Kith's suggestions in the widgets, and `alerts.toml` for when the processor is worth a notice.
//! The daemons follow their files, so every change applies as it is made. The chime is on the Sound pane, and the lock
//! screen's text on Fingerprint & Lock.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

use crate::{bus, config, ui};

#[zbus::proxy(
    interface = "org.autark.Notifications1",
    default_service = "org.autark.Notifications1",
    default_path = "/org/autark/Notifications"
)]
trait Notifications {
    fn set_focus(&self, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn focus(&self) -> zbus::Result<bool>;
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Notifications", None));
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

    let now = ui::group();
    let updating = Rc::new(Cell::new(true));
    let focus = ui::switch(false, {
        let (report, updating) = (report.clone(), updating.clone());
        move |on| {
            if updating.get() {
                return;
            }
            let report = report.clone();
            glib::spawn_future_local(async move {
                let result = async {
                    NotificationsProxy::new(&bus::session().await?)
                        .await?
                        .set_focus(on)
                        .await
                }
                .await;
                report(result.map_err(|error| {
                    bus::message(error, "The notification centre (autark-notifyd)")
                }));
            });
        }
    });
    glib::spawn_future_local({
        let (focus, updating, report) = (focus.clone(), updating.clone(), report.clone());
        async move {
            let on = async {
                NotificationsProxy::new(&bus::session().await?)
                    .await?
                    .focus()
                    .await
            }
            .await;
            match on {
                Ok(on) => focus.set_active(on),
                Err(error) => report(Err(bus::message(
                    error,
                    "The notification centre (autark-notifyd)",
                ))),
            }
            updating.set(false);
        }
    });
    now.append(&ui::row("Focus", Some("Keep banners and sounds quiet; everything waits in the notification centre (Super+Shift+N)"), &focus));
    column.append(&ui::section("Now", None, &now));

    let document = config::read("notifyd");
    let banners = ui::group();
    let set = {
        let report = report.clone();
        Rc::new(move |key: &'static str, value: toml_edit::Value| {
            report(config::edit("notifyd", |document| {
                config::set_in(document, key, value)
            }))
        })
    };
    let seconds = config::get_int(&document, "banner_seconds")
        .unwrap_or(5)
        .clamp(1, 30);
    let shown = gtk::Label::new(Some(&format!("{seconds} s")));
    shown.add_css_class("value");
    shown.set_width_chars(6);
    shown.set_xalign(1.0);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let debounce = ui::Debounce::default();
    line.append(&ui::slider(1.0, 30.0, 1.0, seconds as f64, "", "", {
        let (shown, set) = (shown.clone(), set.clone());
        move |seconds| {
            let seconds = seconds.round() as i64;
            shown.set_label(&format!("{seconds} s"));
            let set = set.clone();
            debounce.run(Duration::from_millis(250), move || {
                set("banner_seconds", seconds.into())
            });
        }
    }));
    line.append(&shown);
    banners.append(&ui::row(
        "Banners stay for",
        Some("When the app doesn't say"),
        &line,
    ));

    let max = config::get_int(&document, "max_banners")
        .unwrap_or(3)
        .clamp(1, 8);
    let counts: Vec<(String, String)> = (1..=6)
        .map(|count| (count.to_string(), count.to_string()))
        .collect();
    let counts: Vec<(&str, &str)> = counts
        .iter()
        .map(|(value, label)| (value.as_str(), label.as_str()))
        .collect();
    banners.append(&ui::row(
        "Banners at once",
        Some("Older ones go straight to the centre"),
        &ui::choice(&counts, &max.to_string(), {
            let set = set.clone();
            move |count| set("max_banners", count.parse::<i64>().unwrap_or(3).into())
        }),
    ));
    banners.append(&ui::row(
        "Kith's suggestions in widgets",
        None,
        &ui::switch(
            config::get_bool(&document, "suggestions").unwrap_or(true),
            {
                let set = set.clone();
                move |on| set("suggestions", on.into())
            },
        ),
    ));
    column.append(&ui::section("Banners", None, &banners));

    let document = config::read("alerts");
    let alerts = ui::group();
    let set = {
        let report = report.clone();
        Rc::new(move |key: &'static str, value: toml_edit::Value| {
            report(config::edit("alerts", |document| {
                config::set_in(document, key, value)
            }))
        })
    };
    let number = |key: &str, default: i64, low: i64, high: i64| {
        config::get_int(&document, key)
            .unwrap_or(default)
            .clamp(low, high)
    };
    // A number from the file that is not one of the usual steps is offered too, so the box shows what is in effect.
    let numbers = |key: &'static str, current: i64, steps: &[i64], label: fn(i64) -> String| {
        let options: Vec<(String, String)> = steps_with(steps, current)
            .into_iter()
            .map(|step| (step.to_string(), label(step)))
            .collect();
        let options: Vec<(&str, &str)> = options
            .iter()
            .map(|(value, label)| (value.as_str(), label.as_str()))
            .collect();
        let set = set.clone();
        ui::choice(&options, &current.to_string(), move |value| {
            if let Ok(value) = value.parse::<i64>() {
                set(key, value.into());
            }
        })
    };
    alerts.append(&ui::row(
        "Overloaded processor",
        Some("Tell me when apps have been waiting for the processor for a while"),
        &ui::switch(config::get_bool(&document, "cpu").unwrap_or(true), {
            let set = set.clone();
            move |on| set("cpu", on.into())
        }),
    ));
    alerts.append(&ui::row(
        "Overloaded when apps wait",
        Some("Share of ten seconds that apps spent waiting for a processor"),
        &numbers(
            "cpu_pressure",
            number("cpu_pressure", 50, 10, 100),
            &[20, 30, 40, 50, 60, 70, 80, 90, 100],
            |percent| format!("{percent}%"),
        ),
    ));
    alerts.append(&ui::row(
        "For at least",
        Some("Without a break, before it counts"),
        &numbers(
            "cpu_minutes",
            number("cpu_minutes", 2, 1, 60),
            &[1, 2, 3, 5, 10, 15, 30],
            minutes,
        ),
    ));
    alerts.append(&ui::row(
        "Hot processor",
        Some("Tell me when the processor runs hot"),
        &ui::switch(
            config::get_bool(&document, "temperature").unwrap_or(true),
            {
                let set = set.clone();
                move |on| set("temperature", on.into())
            },
        ),
    ));
    alerts.append(&ui::row(
        "Hot at",
        Some("The hottest processor sensor"),
        &numbers(
            "temperature_celsius",
            number("temperature_celsius", 90, 50, 120),
            &[70, 75, 80, 85, 90, 95, 100, 105, 110],
            |degrees| format!("{degrees} °C"),
        ),
    ));
    alerts.append(&ui::row(
        "Check the temperature every",
        Some("A longer wait costs less power"),
        &numbers(
            "temperature_check",
            number("temperature_check", 60, 60, 3600),
            &[60, 120, 300, 600, 900, 1800, 3600],
            wait_label,
        ),
    ));
    column.append(&ui::section("System alerts", None, &alerts));
    column.append(&status);
    page.upcast()
}

/// `steps`, with `current` among them, in order.
fn steps_with(steps: &[i64], current: i64) -> Vec<i64> {
    let mut all = steps.to_vec();
    if !all.contains(&current) {
        all.push(current);
        all.sort_unstable();
    }
    all
}

/// A wait in seconds, in minutes when it is whole ones.
fn wait_label(count: i64) -> String {
    if count % 60 == 0 {
        minutes(count / 60)
    } else {
        format!("{count} seconds")
    }
}

fn minutes(count: i64) -> String {
    if count == 1 {
        "1 minute".to_owned()
    } else {
        format!("{count} minutes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_from_the_file_between_the_steps_is_offered_in_its_place() {
        assert_eq!(steps_with(&[1, 2, 5], 2), [1, 2, 5]);
        assert_eq!(steps_with(&[1, 2, 5], 3), [1, 2, 3, 5]);
        assert_eq!(steps_with(&[1, 2, 5], 90), [1, 2, 5, 90]);
    }

    #[test]
    fn minutes_are_said_in_the_singular_once() {
        assert_eq!(minutes(1), "1 minute");
        assert_eq!(minutes(15), "15 minutes");
        assert_eq!(wait_label(60), "1 minute");
        assert_eq!(wait_label(300), "5 minutes");
        assert_eq!(wait_label(90), "90 seconds");
    }
}
