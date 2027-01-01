//! Clock and calendar: the time and date over a line for the day, with the sun where it stands now, and this month
//! with today marked.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::rc::Rc;
use std::time::Duration;

use autark_common::{hours, theme};
use autark_manor::model::{Snapshot, State};
use gtk::glib;
use gtk::prelude::*;

use super::grid::Size;
use super::{Sources, frame, manor};
use crate::shared::Shared;

/// The local time as it stands; [`read`] keeps it current.
pub fn source() -> Shared<glib::DateTime> {
    Shared::new(local_now())
}

pub fn local_now() -> glib::DateTime {
    std::env::var("AUTARK_WIDGETS_NOW")
        .ok()
        .and_then(|text| fixed(&text))
        .unwrap_or_else(|| glib::DateTime::now_local().expect("no local time"))
}

/// `AUTARK_WIDGETS_NOW`: an RFC 3339 time with its offset, so that a picture comes out the same every time.
fn fixed(text: &str) -> Option<glib::DateTime> {
    glib::DateTime::from_iso8601(text, None)
        .ok()?
        .to_local()
        .ok()
}

/// Says the time now and on every minute, until dropped.
pub async fn read(now: Shared<glib::DateTime>) {
    loop {
        let time = local_now();
        // Timed afresh each minute, so a late wake after sleep doesn't leave the clock behind.
        let into_minute = u64::try_from(time.second()).unwrap_or(0) * 1000
            + u64::try_from(time.microsecond()).unwrap_or(0) / 1000;
        now.set(time);
        glib::timeout_future(Duration::from_millis(60_050 - into_minute.min(60_000))).await;
    }
}

/// Where a size's picture of the day lies: the horizon, how far the line climbs from it and falls below, where the
/// picture ends, the sun's radius, and where the hours are written.
#[derive(Clone, Copy)]
struct Picture {
    horizon: f64,
    climb: f64,
    foot: i32,
    sun: f64,
    hours: Option<i32>,
}

impl Picture {
    /// With larger text (`text_scale` up to 1.3) the line lies lower and flatter, under the time and the date.
    fn of(size: Size, text_scale: f64) -> Self {
        let ((horizon, climb, foot, sun, hours), (lower, flatter)) = match size {
            Size::Small => ((128.0, 14.0, 168, 8.0, None), (18.0, 2.0)),
            Size::Medium => ((114.0, 20.0, 168, 9.0, Some(146)), (10.0, 5.0)),
            Size::Large => ((126.0, 20.0, 176, 9.0, Some(154)), (12.0, 6.0)),
        };
        let larger = ((text_scale - 1.0) / 0.3).clamp(0.0, 1.0);
        let (horizon, climb) = (horizon + lower * larger, climb - flatter * larger);
        let hours = hours.map(|top| top + (2.0 * larger).round() as i32);
        Self {
            horizon,
            climb,
            foot,
            sun,
            hours,
        }
    }
}

/// What the day's line shows, in hours of the day.
#[derive(Default)]
struct Day {
    now: f64,
    noon: f64,
    half: f64,
    events: Vec<(f64, f64)>,
}

/// Left and right of what a picture card says.
pub(super) const PAD: i32 = 14;

/// Sets `token` of the theme as cairo's colour, the one for a window in front while the widgets are behind one. A
/// drawing that uses it is a `.meter`, so that it is drawn again as they step back and come forward.
pub(super) fn ink(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, token: &str, alpha: f64) {
    let behind = area.root().is_some_and(|root| root.has_css_class("behind"));
    let name = if behind {
        format!("behind_{token}")
    } else {
        token.to_owned()
    };
    let look = theme::look();
    let tokens = look.palette.tokens();
    if let Some((_, colour)) = tokens.iter().find(|(token, _)| *token == name) {
        // A clear one has no colour to take.
        theme::set_source(
            cr,
            colour,
            if *colour == "transparent" { 0.0 } else { alpha },
        );
    }
}

/// A drawing that only repeats what the words say, filling what it is given.
pub(super) fn drawing(
    draw: impl Fn(&gtk::DrawingArea, &gtk::cairo::Context, f64, f64) + 'static,
) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.add_css_class("meter");
    area.set_draw_func(move |area, cr, width, height| {
        draw(area, cr, f64::from(width), f64::from(height));
    });
    theme::redraw_on_change(&area);
    area
}

fn draw_day(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    width: f64,
    day: &Day,
    picture: Picture,
) {
    let Picture {
        horizon,
        climb,
        foot,
        sun,
        ..
    } = picture;
    let pad = f64::from(PAD);
    let x = |hour: f64| pad + (width - 2.0 * pad) * hour / 24.0;
    let y = |hour: f64| horizon - climb * height(hour, day.noon, day.half);
    let line = |from: f64, to: f64| {
        cr.new_path();
        for step in 0..=48 {
            let hour = from + (to - from) * f64::from(step) / 48.0;
            cr.line_to(x(hour), y(hour));
        }
        let _ = cr.stroke();
    };
    ink(area, cr, "surface", 0.25);
    cr.rectangle(0.0, horizon, width, f64::from(foot) - horizon);
    let _ = cr.fill();
    ink(area, cr, "text", 0.25);
    cr.rectangle(0.0, horizon, width, 1.0);
    let _ = cr.fill();

    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    ink(area, cr, "text", 0.45);
    cr.set_line_width(1.5);
    cr.set_dash(&[2.0, 5.0], 0.0);
    line(day.now, 24.0);
    cr.set_dash(&[], 0.0);
    ink(area, cr, "accent", 1.0);
    cr.set_line_width(2.5);
    line(0.0, day.now);
    ink(area, cr, "dot_blue", 1.0);
    cr.set_line_width(7.0);
    for (from, to) in &day.events {
        line(*from, *to);
    }

    let (sun_x, sun_y) = (x(day.now), y(day.now));
    let circle = |radius: f64| {
        cr.new_path();
        cr.arc(sun_x, sun_y, radius, 0.0, TAU);
    };
    for (times, alpha) in [(2.5, 0.12), (1.75, 0.2)] {
        ink(area, cr, "sun", alpha);
        circle(sun * times);
        let _ = cr.fill();
    }
    ink(area, cr, "sun", 1.0);
    circle(sun);
    let _ = cr.fill();
    ink(area, cr, "bubble_line", 1.0);
    cr.set_line_width(2.0);
    circle(sun - 1.0);
    let _ = cr.stroke();
}

/// What the day's line shows at `now`.
fn look(
    day: &mut Day,
    location: Option<(f64, f64)>,
    snapshot: Option<&Snapshot>,
    coming_up: bool,
    now: &glib::DateTime,
) {
    day.now = f64::from(now.hour()) + f64::from(now.minute()) / 60.0;
    (day.noon, day.half) = sun(location, now);
    day.events = events(snapshot, coming_up, now);
}

fn label(class: &str) -> gtk::Label {
    let label = gtk::Label::builder().xalign(0.0).build();
    label.add_css_class(class);
    label
}

pub fn card(sources: &Sources, size: Size) -> gtk::Box {
    let picture = Picture::of(size, theme::look().theme.text_scale());
    let (small, large) = (size == Size::Small, size == Size::Large);
    let frame = frame::frame(size, "alarm-clock", "sys_indigo", "Clock and calendar");
    frame.card.add_css_class("clock");
    // The time heads this card itself.
    if let Some(header) = frame.card.first_child() {
        header.set_visible(false);
    }
    frame.card.set_overflow(gtk::Overflow::Hidden);

    let under = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let sky = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sky.add_css_class("sky");
    if large {
        // The month lies on the plain card.
        sky.set_size_request(-1, picture.foot);
    } else {
        sky.set_vexpand(true);
    }
    under.append(&sky);
    let layers = gtk::Overlay::builder().child(&under).vexpand(true).build();
    frame.body.append(&layers);

    let day = Rc::new(RefCell::new(Day::default()));
    let line = drawing({
        let day = day.clone();
        move |area, cr, width, _| draw_day(area, cr, width, &day.borrow(), picture)
    });
    line.set_content_height(picture.foot);
    line.set_valign(gtk::Align::Start);
    layers.add_overlay(&line);
    if let Some(top) = picture.hours {
        // Six, noon and six in the evening stand a quarter of the line apart.
        let apart = (size.pixels().0 - 2 * PAD) / 4;
        let hours = gtk::Box::builder()
            .homogeneous(true)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .margin_top(top)
            .build();
        let names = if hours::twelve() {
            ["6 AM", "12 PM", "6 PM"]
        } else {
            ["06", "12", "18"]
        };
        for name in names {
            let hour = gtk::Label::new(Some(name));
            hour.add_css_class("hour");
            hour.set_size_request(apart, -1);
            hours.append(&hour);
        }
        layers.add_overlay(&hours);
    }

    let (weekday, time, half, date) = (
        label("weekday"),
        label("time"),
        label("ampm"),
        label("date"),
    );
    let clock = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    time.set_valign(gtk::Align::Baseline);
    half.set_valign(gtk::Align::Baseline);
    clock.append(&time);
    clock.append(&half);
    let now_said = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .margin_start(PAD)
        .margin_top(if small { 12 } else { 10 })
        .build();
    now_said.append(&weekday);
    now_said.append(&clock);
    layers.add_overlay(&now_said);
    let week = label("week");
    if small {
        now_said.append(&date);
    } else {
        let corner = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_end(PAD)
            .margin_top(if large { 12 } else { 14 })
            .build();
        for said in [&date, &week] {
            said.set_xalign(1.0);
            corner.append(said);
        }
        layers.add_overlay(&corner);
    }
    let calendar = large.then(|| {
        let calendar = gtk::Grid::builder()
            .column_homogeneous(true)
            .valign(gtk::Align::Start)
            .margin_top(picture.foot + 4)
            .margin_start(PAD)
            .margin_end(PAD)
            .build();
        calendar.add_css_class("calendar");
        layers.add_overlay(&calendar);
        calendar
    });

    let location = sources
        .location
        .as_ref()
        .map(|place| (place.latitude, place.longitude));
    // Coming up shows them itself, and a small card has no room for them.
    let coming_up = small
        || sources
            .settings
            .with(|settings| settings.on_desktop(manor::Kind::ComingUp.key()));
    let shown_day = Cell::new(0);
    sources.now.watch(&frame.card, {
        let (day, line, manor) = (day.clone(), line.clone(), sources.manor.clone());
        move |_, now| {
            let twelve = hours::twelve();
            let (told, after) = said(now, twelve);
            let formatted = |pattern: &str| now.format(pattern).unwrap_or_default();
            weekday.set_label(&formatted("%A"));
            time.set_label(&told);
            half.set_visible(after.is_some());
            half.set_label(after.as_deref().unwrap_or(""));
            date.set_label(&formatted("%-d %B"));
            week.set_label(&formatted("week %V"));
            // Every minute, so that midnight brings the new day's events with no word from the manor.
            manor.with(|snapshot| {
                look(
                    &mut day.borrow_mut(),
                    location,
                    snapshot.as_ref(),
                    coming_up,
                    now,
                );
            });
            line.queue_draw();
            let today = now.year() * 10_000 + now.month() * 100 + now.day_of_month();
            if shown_day.replace(today) != today
                && let Some(calendar) = &calendar
            {
                fill_month(calendar, now);
            }
        }
    });
    let clock = sources.now.clone();
    sources.manor.watch(&frame.card, move |_, snapshot| {
        clock.with(|now| {
            look(
                &mut day.borrow_mut(),
                location,
                snapshot.as_ref(),
                coming_up,
                now,
            );
        });
        line.queue_draw();
    });
    frame.card
}

fn fill_month(calendar: &gtk::Grid, now: &glib::DateTime) {
    while let Some(child) = calendar.first_child() {
        calendar.remove(&child);
    }
    let (empty, days) = month(now);
    // Six weeks have less room each than the four or five of most months.
    let row = if empty + days > 35 { 24 } else { 26 };
    for (column, name) in (0..).zip(["M", "T", "W", "T", "F", "S", "S"]) {
        let label = gtk::Label::new(Some(name));
        label.add_css_class("day-name");
        label.set_size_request(-1, 22);
        calendar.attach(&label, column, 0, 1, 1);
    }
    for day in 1..=days {
        let cell = empty + day - 1;
        let label = gtk::Label::new(Some(&day.to_string()));
        label.add_css_class("day");
        let room = gtk::CenterBox::new();
        room.set_size_request(-1, row);
        room.set_center_widget(Some(&label));
        if day == now.day_of_month() {
            label.add_css_class("today");
            label.set_valign(gtk::Align::Center);
        }
        calendar.attach(&room, cell % 7, 1 + cell / 7, 1, 1);
    }
}

/// Solar noon and half the length of the day, in hours of the clock `now` is told by. Without a location the sun rises
/// at six and sets at six.
///
/// The usual short series for the equation of time and the declination (NOAA), good to a few minutes: enough for a
/// line, and worked out here so that nothing is sent anywhere.
fn sun(location: Option<(f64, f64)>, now: &glib::DateTime) -> (f64, f64) {
    let Some((latitude, longitude)) = location else {
        return (12.0, 6.0);
    };
    let year = TAU * f64::from(now.day_of_year() - 1) / 365.0;
    let minutes_ahead = 229.18
        * (0.000075 + 0.001868 * year.cos()
            - 0.032077 * year.sin()
            - 0.014615 * (2.0 * year).cos()
            - 0.040849 * (2.0 * year).sin());
    let declination = 0.006918 - 0.399912 * year.cos() + 0.070257 * year.sin()
        - 0.006758 * (2.0 * year).cos()
        + 0.000907 * (2.0 * year).sin()
        - 0.002697 * (3.0 * year).cos()
        + 0.00148 * (3.0 * year).sin();
    let offset = now.utc_offset().as_seconds() as f64 / 3600.0;
    let noon = (12.0 - longitude / 15.0 - minutes_ahead / 60.0 + offset).rem_euclid(24.0);
    let latitude = latitude.to_radians();
    // The sun's top edge on the horizon, bent up by the air: 90.833 degrees from overhead.
    let angle = 90.833_f64.to_radians().cos() / (latitude.cos() * declination.cos())
        - latitude.tan() * declination.tan();
    // Where it does not rise or set, the day is all of it or none.
    let half = angle.clamp(-1.0, 1.0).acos().to_degrees() / 15.0;
    (noon, half)
}

/// How high the sun stands at `hour`, from -1 at midnight to 1 at noon; 0 is the horizon, which it crosses `half` before
/// and after `noon`. With a `half` of 12 or 0 it crosses it at no time, and the line keeps above or below.
fn height(hour: f64, noon: f64, half: f64) -> f64 {
    let from_noon = (hour - noon + 12.0).rem_euclid(24.0) - 12.0;
    let off = from_noon.abs();
    // From 1 at noon to 0 at midnight.
    let swing = f64::midpoint(1.0, (off / 12.0 * PI).cos());
    if half >= 12.0 {
        return 0.2 + 0.8 * swing;
    }
    if half <= 0.0 {
        return -1.0 + 0.8 * swing;
    }
    let quarter = if off <= half {
        off / half
    } else {
        1.0 + (off - half) / (12.0 - half)
    };
    (quarter * FRAC_PI_2).cos()
}

/// Today's timed events as hours from and to, for while Coming up isn't on the desktop to show them.
fn events(snapshot: Option<&Snapshot>, coming_up: bool, now: &glib::DateTime) -> Vec<(f64, f64)> {
    let Some(snapshot) = snapshot.filter(|_| !coming_up) else {
        return Vec::new();
    };
    // As the Manor's cards: nothing old is shown when it can't be read.
    if !matches!(snapshot.state, State::Ok | State::Stale | State::Waiting) {
        return Vec::new();
    }
    let today = now.format("%Y-%m-%d").unwrap_or_default();
    let hour = |time: &Option<String>| {
        let (hour, minute) = time.as_deref()?.split_once(':')?;
        Some(f64::from(hour.parse::<u8>().ok()?) + f64::from(minute.parse::<u8>().ok()?) / 60.0)
    };
    snapshot
        .summary
        .iter()
        .flat_map(|summary| summary.calendar.iter().flatten())
        .filter(|event| !event.allday && event.date == today.as_str())
        .filter_map(|event| {
            let from = hour(&event.time)?;
            let to = match hour(&event.end) {
                // An end at or before the start is past midnight: draw it to the day's end.
                Some(to) if to <= from => 24.0,
                Some(to) => to,
                None => from + 1.0,
            };
            Some((from, to.min(24.0)))
        })
        .collect()
}

/// The empty days before the first of the month in a week that starts on Monday, and how many days it has.
fn month(now: &glib::DateTime) -> (i32, i32) {
    let Ok(first) = glib::DateTime::from_utc(now.year(), now.month(), 1, 0, 0, 0.0) else {
        return (0, 0);
    };
    let days = first
        .add_months(1)
        .and_then(|next| next.add_days(-1))
        .map_or(30, |last| last.day_of_month());
    // Monday is day 1 of `day_of_week`.
    (first.day_of_week() - 1, days)
}

/// The time of day, and apart from it AM or PM on a 12-hour clock: together they would not fit at this size.
fn said(now: &glib::DateTime, twelve: bool) -> (String, Option<String>) {
    let pattern = hours::pattern(twelve);
    let told = now.format(pattern).unwrap_or_default().to_string();
    match told.split_once(' ') {
        Some((time, half)) => (time.to_owned(), Some(half.to_owned())),
        None => (told, None),
    }
}

#[cfg(test)]
mod tests {
    use autark_manor::model::{Event, Summary};

    use super::*;

    /// `hour:minute` at UTC+8.
    fn at(month: i32, day: i32, hour: i32, minute: i32) -> glib::DateTime {
        let zone = glib::TimeZone::from_offset(8 * 3600);
        glib::DateTime::new(&zone, 2026, month, day, hour, minute, 0.0).unwrap()
    }

    #[test]
    fn the_days_line_steps_down_out_of_the_way_of_larger_text() {
        for size in [Size::Small, Size::Medium, Size::Large] {
            let (usual, larger) = (Picture::of(size, 1.0), Picture::of(size, 1.3));
            let top = |picture: Picture| picture.horizon - picture.climb;
            assert!(
                top(larger) >= top(usual) + 14.0,
                "{size:?}: the line's top stays at {}",
                top(larger)
            );
            // The night's side of the line and the sun stay inside the picture.
            let night = larger.horizon + larger.climb + larger.sun;
            assert!(night <= f64::from(larger.foot), "{size:?}: {night}");
            // The hours, as tall as their text, stay inside the card.
            if let Some(hours) = larger.hours {
                assert!(hours + 19 <= size.pixels().1, "{size:?}: {hours}");
            }
        }
    }

    #[test]
    fn without_a_location_the_sun_is_up_from_six_to_six() {
        let (noon, half) = sun(None, &at(12, 28, 16, 20));
        assert_eq!((noon, half), (12.0, 6.0));
        for (hour, want) in [
            (0.0, -1.0),
            (6.0, 0.0),
            (12.0, 1.0),
            (18.0, 0.0),
            (24.0, -1.0),
        ] {
            let got = height(hour, noon, half);
            assert!((got - want).abs() < 1e-9, "{hour}: {got}");
        }
    }

    #[test]
    fn with_a_location_it_rises_and_sets_when_it_does_there() {
        // Camiguin on 28 December, where Open-Meteo says 05:52 and 17:31.
        let (noon, half) = sun(Some((9.17, 124.73)), &at(12, 28, 16, 20));
        let close =
            |got: f64, hour: f64, minute: f64| (got - hour - minute / 60.0).abs() < 3.0 / 60.0;
        assert!(close(noon - half, 5.0, 52.0), "rises at {}", noon - half);
        assert!(close(noon + half, 17.0, 31.0), "sets at {}", noon + half);
        assert!(height(noon - half, noon, half).abs() < 1e-9);
        assert!(height(noon + half, noon, half).abs() < 1e-9);
        // A place whose day runs over the laptop's midnight is still up at its own noon.
        let (noon, half) = sun(Some((0.0, -60.0)), &at(12, 28, 1, 0));
        assert!((height(noon, noon, half) - 1.0).abs() < 1e-9);
        assert!(height((noon + 12.0) % 24.0, noon, half) < -0.99);
    }

    /// Polar day and night: the line does not cross the horizon, and holds clear of it.
    #[test]
    fn the_line_keeps_to_its_side_where_the_sun_does_not_cross_the_horizon() {
        for (latitude, month, up) in [
            (80.0, 6, true),
            (80.0, 12, false),
            (-80.0, 12, true),
            (-80.0, 6, false),
        ] {
            let (noon, half) = sun(Some((latitude, 0.0)), &at(month, 21, 12, 0));
            for step in 0..96 {
                let hour = f64::from(step) / 4.0;
                let got = height(hour, noon, half);
                let clear = if up { got > 0.15 } else { got < -0.15 };
                assert!(clear, "{latitude} in month {month} at {hour}: {got}");
            }
            assert!(height(noon, noon, half) > height(noon + 12.0, noon, half));
        }
    }

    fn snapshot(state: State, events: &[(&str, Option<&str>, Option<&str>)]) -> Snapshot {
        let calendar = events
            .iter()
            .map(|(date, time, end)| Event {
                date: (*date).to_owned(),
                time: time.map(str::to_owned),
                end: end.map(str::to_owned),
                title: "Event".to_owned(),
                allday: time.is_none(),
            })
            .collect();
        Snapshot {
            state,
            summary: Some(Summary {
                calendar: Some(calendar),
                ..Summary::default()
            }),
            ..Snapshot::default()
        }
    }

    #[test]
    fn the_line_has_todays_events_only_while_coming_up_is_not_there_to_show_them() {
        let now = at(12, 28, 16, 20);
        let read = [
            ("2026-12-28", Some("17:30"), Some("18:30")),
            ("2026-12-28", Some("20:00"), None),
            ("2026-12-28", None, None),
            ("2026-12-28", Some("23:30"), Some("00:30")),
            ("2026-12-29", Some("09:00"), None),
        ];
        let line = events(Some(&snapshot(State::Ok, &read)), false, &now);
        assert_eq!(line, [(17.5, 18.5), (20.0, 21.0), (23.5, 24.0)]);
        assert!(events(Some(&snapshot(State::Ok, &read)), true, &now).is_empty());
        // Nothing old is shown when the manor can't be read, nor anything without an account.
        for state in [State::Offline, State::Refused, State::Unconfigured] {
            assert!(events(Some(&snapshot(state, &read)), false, &now).is_empty());
        }
        assert!(events(None, false, &now).is_empty());
    }

    #[test]
    fn the_days_events_are_worked_out_again_at_midnight() {
        let read = [
            ("2026-12-28", Some("17:30"), Some("18:30")),
            ("2026-12-29", Some("09:00"), Some("10:00")),
        ];
        let read = snapshot(State::Ok, &read);
        let mut day = Day::default();
        look(&mut day, None, Some(&read), false, &at(12, 28, 23, 59));
        assert_eq!(day.events, [(17.5, 18.5)]);
        // The manor has said nothing new since.
        look(&mut day, None, Some(&read), false, &at(12, 29, 0, 0));
        assert_eq!(day.events, [(9.0, 10.0)]);
    }

    #[test]
    fn a_month_is_as_many_weeks_as_it_needs() {
        // December 2026 starts on a Tuesday, August on a Saturday.
        assert_eq!(month(&at(12, 28, 0, 0)), (1, 31));
        assert_eq!(month(&at(8, 1, 0, 0)), (5, 31));
        assert_eq!(month(&at(2, 9, 0, 0)), (6, 28));
    }

    #[test]
    fn the_time_is_told_as_the_setting_says() {
        let now = at(12, 28, 16, 5);
        assert_eq!(said(&now, false), ("16:05".to_owned(), None));
        assert_eq!(said(&now, true), ("4:05".to_owned(), Some("PM".to_owned())));
    }

    #[test]
    fn a_fixed_time_is_read_with_its_offset() {
        let at = fixed("2026-12-28T09:41:00+08:00").unwrap();
        // 01:41 UTC, whatever the zone it is shown in.
        assert_eq!(at.to_unix(), 1_798_422_060);
        let here = glib::DateTime::now_local().unwrap();
        assert_eq!(
            at.utc_offset(),
            at.to_timezone(&here.timezone()).unwrap().utc_offset()
        );
        // Without an offset it would mean another instant on each laptop.
        assert!(fixed("2026-12-28T09:41:00").is_none() && fixed("today").is_none());
    }
}
