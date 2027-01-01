//! The fridge's power: what it draws now, the day's peak and its hours.

use std::f64::consts::{FRAC_PI_2, PI};

use autark_common::{hours, theme};
use autark_manor::model::{Power, Summary};
use gtk::glib;
use gtk::prelude::*;

use super::coming_up::hour_label;
use super::{CURRENT, Content, clock, cut, label, read_at, speak};
use crate::widgets::clock::{drawing, ink};
use crate::widgets::grid::Size;

/// One hour of the power chart.
#[derive(Debug, PartialEq, Clone, Copy)]
struct Bar {
    /// Of the chart's height; none for an hour to come or not measured.
    share: Option<f64>,
    /// The hour now and the peak are drawn in full.
    strong: bool,
}

/// `hour` is the one the reading is from.
fn bars(power: &Power, hour: usize) -> Option<Vec<Bar>> {
    let hourly = power.hourly_w.as_deref()?;
    let (peak, most) = hourly
        .iter()
        .enumerate()
        .filter_map(|(hour, watts)| Some((hour, (*watts)?)))
        .fold((None, 0.0), |(peak, most), (hour, watts)| {
            if watts > most {
                (Some(hour), watts)
            } else {
                (peak, most)
            }
        });
    let top = power.peak_w.unwrap_or(0.0).max(most).max(1.0);
    Some(
        hourly
            .iter()
            .enumerate()
            .map(|(at, watts)| Bar {
                share: watts.map(|watts| (watts / top).clamp(0.0, 1.0)),
                strong: at == hour || Some(at) == peak,
            })
            .collect(),
    )
}

/// The hour now and the peak are drawn in full, unless the reading is old.
fn strength(bar: Bar, old: bool) -> f64 {
    if bar.strong && !old { 1.0 } else { 0.45 }
}

/// The day's hours as bars, a stub for each with no reading.
fn chart(bars: Vec<Bar>, old: bool, height: i32) -> gtk::DrawingArea {
    let area = drawing(move |area, cr, width, height| {
        let slot = (width + 2.0) / bars.len().max(1) as f64;
        let bar_width = (slot - 2.0).max(1.0);
        for (hour, bar) in bars.iter().enumerate() {
            let tall = bar.share.map_or(3.0, |share| (share * height).max(3.0));
            match bar.share {
                Some(_) => ink(area, cr, "accent", strength(*bar, old)),
                None => ink(area, cr, "track", 1.0),
            }
            let radius = (bar_width / 2.0).min(tall / 2.0).min(2.0);
            let (x, y) = (hour as f64 * slot, height - tall);
            cr.new_sub_path();
            cr.arc(x + bar_width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
            cr.line_to(x + bar_width, height);
            cr.line_to(x, height);
            cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
            cr.close_path();
            let _ = cr.fill();
        }
    });
    area.set_content_height(height);
    area.set_hexpand(true);
    area.set_valign(gtk::Align::End);
    area
}

/// How tall the small card's chart is: larger text puts the peak on two lines, and they take from it.
fn small_chart(aged: bool, text_scale: f64) -> i32 {
    if aged {
        return 16;
    }
    (44.0 - 93.0 * (text_scale - 1.0)).clamp(16.0, 44.0).round() as i32
}

/// The hours of a day with no reading in any of them.
pub(super) fn blank() -> gtk::DrawingArea {
    let empty = Bar {
        share: None,
        strong: false,
    };
    chart(vec![empty; 24], false, 12)
}

/// What the fridge draws now, and the day's peak.
fn now_and_peak(power: &Power, watts: f64, two_lines: bool) -> gtk::Box {
    let now = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let number = label(&format!("{watts:.0} W"), "manor-figure");
    speak(&number, &format!("{watts:.0} watts"));
    now.append(&number);
    if let Some(peak) = power.peak_w {
        let at = power
            .peak_at
            .and_then(time_of_day)
            .map(|at| clock(at, hours::twelve()));
        now.append(&cut(
            &peak_line(peak, at.as_deref(), two_lines),
            "manor-detail",
        ));
    }
    now
}

/// The day's peak and when it was, the time on a line of its own for `two_lines`.
fn peak_line(peak: f64, at: Option<&str>, two_lines: bool) -> String {
    let gap = if two_lines { '\n' } else { ' ' };
    let at = at.map_or_else(String::new, |at| format!("{gap}at {at}"));
    format!("peak {peak:.0} W{at}")
}

/// Minutes after midnight, here, of `unix`.
fn time_of_day(unix: i64) -> Option<u32> {
    let at = glib::DateTime::from_unix_local(unix).ok()?;
    Some((at.hour() * 60 + at.minute()) as u32)
}

/// `aged`: the reading is old, and on a small card saying so takes from the chart.
pub(super) fn power(summary: &Summary, size: Size, aged: bool) -> Content {
    let Some((power, watts)) = summary
        .power
        .as_ref()
        .and_then(|power| Some((power, power.watts?)))
    else {
        return Content::empty("No reading yet");
    };
    let text_scale = theme::look().theme.text_scale();
    // A small or medium card's line does not hold a 12-hour time, or larger text.
    let two_lines = size != Size::Large && (hours::twelve() || text_scale > 1.0);
    let now = now_and_peak(power, watts, two_lines);
    let hour = power.at.and_then(time_of_day).map_or(24, |at| at / 60);
    let bars = bars(power, hour as usize);
    let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    let body: Vec<gtk::Widget> = match size {
        Size::Small => {
            let mut body = vec![now.upcast(), spacer.upcast()];
            let height = small_chart(aged, text_scale);
            body.extend(bars.map(|bars| chart(bars, aged, height).upcast()));
            body
        }
        Size::Medium => {
            // The peak's cut label would share the row with the chart.
            now.set_width_request(124);
            now.set_hexpand(false);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
            row.set_vexpand(true);
            row.append(&now);
            if let Some(bars) = bars {
                let chart = chart(bars, aged, 110);
                chart.set_valign(gtk::Align::Start);
                row.append(&chart);
            }
            vec![row.upcast()]
        }
        Size::Large => {
            let mut body = vec![now.upcast(), spacer.upcast()];
            if let Some(bars) = bars {
                body.push(chart(bars, aged, 190).upcast());
                let marks = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                marks.set_homogeneous(true);
                for hour in [0, 6, 12, 18] {
                    marks.append(&cut(&hour_label(hour, hours::twelve()), "manor-hour"));
                }
                body.push(marks.upcast());
            }
            body
        }
    };
    Content::filled(body)
}

/// The plug reports on its own schedule: an old reading says its own time, however fresh the wall's answer is.
pub(super) fn plug_age(summary: &Summary, now: &glib::DateTime) -> Option<String> {
    let power = summary.power.as_ref()?;
    power.watts?;
    let at = power.at.filter(|at| now.to_unix() - at > CURRENT)?;
    Some(format!("as of {}", read_at(at, now)?))
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::now;
    use super::*;

    #[test]
    fn the_small_cards_chart_leaves_room_for_larger_text() {
        assert_eq!(small_chart(false, 1.0), 44);
        assert!(small_chart(false, 1.15) < 44 && small_chart(false, 1.15) > 16);
        assert_eq!(small_chart(false, 1.3), 16);
        assert_eq!(small_chart(true, 1.0), 16);
    }

    #[test]
    fn a_narrow_card_gives_the_peaks_time_a_line_of_its_own() {
        let said = |at, two_lines| peak_line(300.0, at, two_lines);
        assert_eq!(said(Some("8:21 AM"), false), "peak 300 W at 8:21 AM");
        assert_eq!(said(Some("8:21 AM"), true), "peak 300 W\nat 8:21 AM");
        assert_eq!(said(None, true), "peak 300 W");
    }

    #[test]
    fn an_old_plug_reading_says_its_own_time() {
        let now = now(14, 30);
        let summary = |watts, at| Summary {
            power: Some(Power {
                watts,
                at,
                ..Power::default()
            }),
            ..Summary::default()
        };
        let old = now.to_unix() - 25 * 60;
        let said = plug_age(&summary(Some(143.0), Some(old)), &now).unwrap();
        assert!(said.starts_with("as of ") && said.contains(":05"), "{said}");
        let recent = now.to_unix() - CURRENT;
        assert_eq!(plug_age(&summary(Some(143.0), Some(recent)), &now), None);
        // Nothing to date: no time said, or no reading shown.
        assert_eq!(plug_age(&summary(Some(143.0), None), &now), None);
        assert_eq!(plug_age(&summary(None, Some(old)), &now), None);
        assert_eq!(plug_age(&Summary::default(), &now), None);
    }

    #[test]
    fn an_old_reading_draws_no_hour_in_full() {
        let bar = |strong| Bar {
            share: Some(0.5),
            strong,
        };
        assert_eq!(strength(bar(true), false), 1.0);
        assert_eq!(strength(bar(true), true), 0.45);
        assert_eq!(strength(bar(false), false), 0.45);
    }

    #[test]
    fn the_power_chart_has_stubs_for_what_is_to_come() {
        let mut hourly = vec![Some(40.0); 8];
        hourly[3] = Some(160.0);
        hourly.resize(24, None);
        let power = Power {
            hourly_w: Some(hourly),
            peak_w: Some(200.0),
            ..Power::default()
        };
        let bars = bars(&power, 7).unwrap();
        assert_eq!(bars.len(), 24);
        assert_eq!((bars[3].share, bars[3].strong), (Some(0.8), true));
        assert_eq!((bars[7].share, bars[7].strong), (Some(0.2), true));
        assert_eq!((bars[0].strong, bars[8].share), (false, None));
        assert_eq!(super::bars(&Power::default(), 7), None);
    }
}
