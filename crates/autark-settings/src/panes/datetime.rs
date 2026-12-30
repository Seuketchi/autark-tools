//! Date & Time: the time now, the time zone, automatic time from the network, and whether the clock is 24-hour
//! everywhere (see `autark_common::hours`).
//! The zone and automatic time are root's, so they go through the helper with your password (see `privileged.rs`). The bar's clock format is `bar.toml`, which the bar watches.

use std::process::Command;
use std::rc::Rc;

use autark_common::theme;
use gtk::glib;
use gtk::prelude::*;

use crate::ui::live;
use crate::{config, privileged, ui};

const TWENTY_FOUR: &str = "%a %-d %b  %H:%M";
const TWELVE: &str = "%a %-d %b  %-I:%M %p";

/// How high the picture is.
const HEIGHT: i32 = 200;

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

    let state = timedate();
    let synced = state
        .get("NTPSynchronized")
        .is_some_and(|value| value == "yes");
    column.append(&picture(synced));
    let group = ui::group();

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
    let note = if synced {
        "Synchronised with a time server"
    } else {
        "Not synchronised yet"
    };
    group.append(&ui::row("Set time automatically", Some(note), &ntp));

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

/// The clock, the time and date in words, and the day with its light hours and where it is now. The second hand is
/// drawn hot while the clock isn't synchronised.
fn picture(synced: bool) -> gtk::Overlay {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let face = drawing(213, live::LINE);
    face.set_draw_func(move |_, cr, _, _| {
        if let Ok(now) = glib::DateTime::now_local() {
            draw_face(cr, &now, synced);
        }
    });
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.add_css_class("datetime-words");
    words.set_valign(gtk::Align::Center);
    words.set_margin_bottom(14);
    let time = gtk::Label::new(None);
    time.add_css_class("datetime-time");
    let date = gtk::Label::new(None);
    date.add_css_class("datetime-date");
    date.set_margin_top(-6);
    for label in [&time, &date] {
        label.set_xalign(0.0);
        words.append(label);
    }
    let bar = drawing(346, 20);
    bar.set_margin_top(20);
    bar.set_draw_func(|_, cr, width, height| {
        if let Ok(now) = glib::DateTime::now_local() {
            draw_day(
                cr,
                width.into(),
                height.into(),
                day(now.hour(), now.minute()),
            );
        }
    });
    words.append(&bar);
    line.append(&face);
    line.append(&words);
    let frame = live::picture(HEIGHT);
    frame.add_overlay(&line);
    let tick = {
        let (face, bar, time, date) = (
            face.downgrade(),
            bar.downgrade(),
            time.downgrade(),
            date.downgrade(),
        );
        move || {
            let (Some(face), Some(bar), Some(time), Some(date)) = (
                face.upgrade(),
                bar.upgrade(),
                time.upgrade(),
                date.upgrade(),
            ) else {
                return glib::ControlFlow::Break;
            };
            if let Ok(now) = glib::DateTime::now_local() {
                time.set_label(&big(&now, autark_common::hours::twelve()));
                date.set_label(&formatted(&now, "%A %-d %B %Y"));
                face.queue_draw();
                bar.queue_draw();
            }
            glib::ControlFlow::Continue
        }
    };
    tick();
    glib::timeout_add_seconds_local(1, tick);
    frame
}

/// A drawing that a screen reader passes by: the words beside it say the same.
fn drawing(width: i32, height: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area
}

fn draw_face(cr: &gtk::cairo::Context, now: &glib::DateTime, synced: bool) {
    let look = theme::look();
    let (x, y) = (110.0, f64::from(live::LINE) / 2.0);
    live::disc(cr, x, y + 1.0, 65.0, &look.palette.bubble_line);
    live::disc(cr, x, y, 64.0, &look.palette.knob);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    let hand = |turns: f64, from: f64, to: f64, width: f64, colour: &str| {
        let angle = turns * std::f64::consts::TAU;
        let (dx, dy) = (angle.sin(), -angle.cos());
        cr.move_to(x + dx * from, y + dy * from);
        cr.line_to(x + dx * to, y + dy * to);
        cr.set_line_width(width);
        // The face is white in every look, so what is on it is dark.
        live::source(cr, colour);
        let _ = cr.stroke();
    };
    for hour in 0..12 {
        let from = if hour % 3 == 0 { 46.0 } else { 50.0 };
        hand(f64::from(hour) / 12.0, from, 56.0, 2.0, "#4A5450");
    }
    let (hours, minutes, seconds) = hands(now.hour(), now.minute(), now.second());
    hand(hours, 0.0, 34.0, 5.0, "#17201C");
    hand(minutes, 0.0, 49.0, 3.0, "#17201C");
    let second = if synced {
        &look.palette.accent
    } else {
        &look.palette.heat
    };
    hand(seconds, 0.0, 52.0, 1.5, second);
    live::disc(cr, x, y, 4.0, second);
}

/// The day from midnight to midnight, light from six to six, with a mark at `now`'s share of it.
fn draw_day(cr: &gtk::cairo::Context, width: f64, height: f64, now: f64) {
    let look = theme::look();
    let y = height / 2.0;
    cr.set_line_width(8.0);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.move_to(4.0, y);
    cr.line_to(width - 4.0, y);
    live::source(cr, "#34425E");
    let _ = cr.stroke();
    cr.set_line_cap(gtk::cairo::LineCap::Butt);
    cr.move_to(width * 0.25, y);
    cr.line_to(width * 0.75, y);
    live::source(cr, &look.palette.sys_yellow);
    let _ = cr.stroke();
    let at = (width * now).clamp(10.0, width - 10.0);
    live::disc(cr, at, y, 9.0, &look.palette.accent);
    live::disc(cr, at, y, 6.0, "#FFFFFF");
}

fn formatted(now: &glib::DateTime, format: &str) -> String {
    now.format(format)
        .map(|text| text.to_string())
        .unwrap_or_default()
}

/// The time in the picture's big figures.
fn big(now: &glib::DateTime, twelve: bool) -> String {
    formatted(now, if twelve { "%-I:%M %P" } else { "%H:%M" })
}

/// The day and time, as the System page's door says them.
pub(super) fn said(now: &glib::DateTime, twelve: bool) -> String {
    format!("{}, {}", formatted(now, "%a %-d %b"), big(now, twelve))
}

/// Where the hour, minute and second hands point, in turns clockwise from twelve.
fn hands(hour: i32, minute: i32, second: i32) -> (f64, f64, f64) {
    let minutes = f64::from(minute) / 60.0;
    (
        (f64::from(hour % 12) + minutes) / 12.0,
        minutes,
        f64::from(second) / 60.0,
    )
}

/// How much of the day has gone at this time.
fn day(hour: i32, minute: i32) -> f64 {
    f64::from(hour * 60 + minute) / 1440.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evening() -> glib::DateTime {
        glib::DateTime::from_utc(2026, 12, 28, 19, 20, 45.0).unwrap()
    }

    #[test]
    fn the_time_is_written_in_the_clock_you_chose() {
        assert_eq!(big(&evening(), false), "19:20");
        assert_eq!(big(&evening(), true), "7:20 pm");
        assert_eq!(said(&evening(), false), "Mon 28 Dec, 19:20");
        assert_eq!(said(&evening(), true), "Mon 28 Dec, 7:20 pm");
    }

    /// In turns, clockwise from twelve.
    #[test]
    fn the_hands_point_at_the_time() {
        assert_eq!(hands(3, 0, 0), (0.25, 0.0, 0.0));
        assert_eq!(hands(15, 30, 0), (0.25 + 1.0 / 24.0, 0.5, 0.0));
        assert_eq!(hands(12, 0, 45), (0.0, 0.0, 0.75));
        assert_eq!(day(18, 0), 0.75);
    }
}
