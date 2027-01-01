//! Coming up: the next event and how far off it is, the rest of today as a line, and what comes after. The large
//! card is an agenda of six hours.

use autark_common::hours;
use autark_manor::model::{Event, Summary};
use gtk::glib;
use gtk::prelude::*;

use super::{Content, clock, cut, label, minutes, pill_shape};
use crate::widgets::clock::{drawing, ink};
use crate::widgets::grid::Size;

/// The hours the agenda rules.
const AGENDA: u32 = 6;
/// The least a block of the agenda is high, in hours, so that its words fit.
const SHORTEST: f64 = 0.55;
/// The room under a large card's header: the place less the card's padding and edge.
const WIDE: f64 = 318.0;
const HIGH: f64 = 296.0;

/// An event that isn't over yet.
#[derive(Debug, PartialEq)]
struct Coming<'a> {
    event: &'a Event,
    /// Whole days from today.
    days: i64,
    /// Minutes after midnight; none for all day.
    start: Option<u32>,
    end: Option<u32>,
}

/// Days from today to `date` (`2026-12-22`), and its weekday or, a week away, its date.
fn day_of(date: &str, now: &glib::DateTime) -> Option<(i64, String)> {
    let mut parts = date.splitn(3, '-').map(|part| part.parse::<i32>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let noon = |year, month, day| glib::DateTime::from_utc(year, month, day, 12, 0, 0.0).ok();
    let at = noon(year, month, day)?;
    let days = at
        .difference(&noon(now.year(), now.month(), now.day_of_month())?)
        .as_days();
    let word = match days {
        0 => "Today".to_owned(),
        1 => "Tomorrow".to_owned(),
        2..7 => at.format("%a").ok()?.to_string(),
        _ => at.format("%-d %b").ok()?.to_string(),
    };
    Some((days, word))
}

fn now_minutes(now: &glib::DateTime) -> u32 {
    (now.hour() * 60 + now.minute()) as u32
}

fn coming<'a>(events: &'a [Event], now: &glib::DateTime) -> Vec<Coming<'a>> {
    let at = now_minutes(now);
    events
        .iter()
        .filter_map(|event| {
            let (days, _) = day_of(&event.date, now)?;
            let time = |time: &Option<String>| time.as_deref().and_then(minutes);
            let start = if event.allday {
                None
            } else {
                time(&event.time)
            };
            // Begun yesterday and running past midnight: today it lies from the first minute to its end.
            if days == -1
                && let (Some(start), Some(end)) = (start, time(&event.end))
                && end < start
                && end > at
            {
                return Some(Coming {
                    event,
                    days: 0,
                    start: Some(0),
                    end: Some(end),
                });
            }
            // An end at or before the start is past midnight: draw it to the day's end.
            let end = start.and_then(|start| {
                time(&event.end).map(|end| if end <= start { 24 * 60 } else { end })
            });
            let over = days < 0
                || (days == 0 && start.is_some_and(|start| end.unwrap_or(start + 60) <= at));
            (!over).then_some(Coming {
                event,
                days,
                start,
                end,
            })
        })
        .collect()
}

/// The time of day an event began, as it is written; none for all day.
fn began(coming: &Coming) -> Option<u32> {
    // Not `start`, which for one begun yesterday is today's first minute.
    coming
        .start
        .and(coming.event.time.as_deref())
        .and_then(minutes)
}

/// How far off the next event is.
fn countdown(next: &Coming, now: &glib::DateTime) -> String {
    let at = now_minutes(now);
    match (next.days, next.start) {
        (0, None) => "today".to_owned(),
        (0, Some(start)) if start > at => {
            let (hours, minutes) = ((start - at) / 60, (start - at) % 60);
            match (hours, minutes) {
                (0, minutes) => format!("in {minutes} min"),
                (hours, 0) => format!("in {hours} h"),
                (hours, minutes) => format!("in {hours} h {minutes} min"),
            }
        }
        (0, _) => "now".to_owned(),
        (1, _) => "tomorrow".to_owned(),
        (days, _) => format!("in {days} days"),
    }
}

/// Today from the current hour to the last event's end, `hours` long, with a label every `step` hours, and where each
/// timed event lies, from 0 to 1.
#[derive(Debug, PartialEq)]
struct DayLine {
    first: u32,
    hours: u32,
    step: u32,
    blocks: Vec<(f64, f64)>,
    now: f64,
}

fn day_line(coming: &[Coming], at: u32) -> DayLine {
    // Late in the evening it still shows six hours.
    let first = (at / 60).min(18);
    let today = || {
        coming
            .iter()
            .filter(|coming| coming.days == 0)
            .filter_map(|coming| {
                let start = coming.start?;
                Some((start, coming.end.unwrap_or(start + 60)))
            })
    };
    let last = today().map(|(_, end)| end.div_ceil(60)).max().unwrap_or(0);
    let hours = last.saturating_sub(first).max(6);
    let span = f64::from(hours * 60);
    let place = |minutes: u32| (f64::from(minutes) - f64::from(first * 60)) / span;
    DayLine {
        first,
        hours,
        step: hours.div_ceil(6),
        blocks: today()
            .map(|(start, end)| (place(start).clamp(0.0, 1.0), place(end).clamp(0.0, 1.0)))
            .filter(|(start, end)| end > start)
            .collect(),
        now: place(at).clamp(0.0, 1.0),
    }
}

/// An hour of the day as the day line labels it.
pub(super) fn hour_label(hour: u32, twelve: bool) -> String {
    let hour = hour % 24;
    if !twelve {
        return format!("{hour:02}");
    }
    let shown = if hour.is_multiple_of(12) {
        12
    } else {
        hour % 12
    };
    format!("{shown} {}", if hour < 12 { "AM" } else { "PM" })
}

/// The day line: what is timed today as blocks, and now if `marked`.
fn day_drawing(line: DayLine, marked: bool) -> gtk::DrawingArea {
    let area = drawing(move |area, cr, width, _| {
        ink(area, cr, "track", 1.0);
        pill_shape(cr, 0.0, 6.0, width, 4.0);
        let _ = cr.fill();
        ink(area, cr, "dot_blue", 1.0);
        for (start, end) in &line.blocks {
            pill_shape(
                cr,
                start * width,
                3.0,
                ((end - start) * width).max(6.0),
                10.0,
            );
            let _ = cr.fill();
        }
        if marked {
            ink(area, cr, "text", 1.0);
            pill_shape(cr, (line.now * width).min(width - 2.0), 0.0, 2.0, 16.0);
            let _ = cr.fill();
        }
    });
    area.set_content_height(16);
    area.set_hexpand(true);
    area
}

/// The day line with nothing on it.
pub(super) fn blank() -> gtk::DrawingArea {
    day_drawing(day_line(&[], 0), false)
}

/// When a later event is: its time today, else its day and time.
fn when(later: &Coming, now: &glib::DateTime, twelve: bool) -> String {
    let time = began(later).map(|start| clock(start, twelve));
    if later.days == 0 {
        return time.unwrap_or_else(|| "All day".to_owned());
    }
    let word = day_of(&later.event.date, now).map_or_else(String::new, |(_, word)| word);
    time.map_or_else(|| word.clone(), |time| format!("{word} {time}"))
}

/// Events after the next as rows of one grid, so the titles line up however wide the longest time is.
fn rows(later: &[&Coming], now: &glib::DateTime, twelve: bool) -> gtk::Grid {
    let rows = gtk::Grid::builder()
        .row_spacing(2)
        .column_spacing(8)
        .build();
    for (row, later) in (0..).zip(later) {
        rows.attach(
            &label(&when(later, now, twelve), "manor-time"),
            0,
            row,
            1,
            1,
        );
        let title = cut(&later.event.title, "manor-row");
        title.add_css_class("later");
        rows.attach(&title, 1, row, 1, 1);
    }
    rows
}

/// The next event: when, and what.
fn next_up(next: &Coming, twelve: bool) -> gtk::Box {
    let hero = began(next).map_or_else(|| "All day".to_owned(), |start| clock(start, twelve));
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&label(&hero, "manor-figure"));
    column.append(&cut(&next.event.title, "manor-strong"));
    column
}

/// The six hours from this one, and what of the coming events lies in them.
struct Agenda<'c, 'a> {
    first: u32,
    /// Today's events within the hours, each with where it starts and ends, in hours after `first`.
    blocks: Vec<(&'c Coming<'a>, f64, f64)>,
    later: Vec<&'c Coming<'a>>,
}

fn agenda<'c, 'a>(coming: &'c [Coming<'a>], at: u32) -> Agenda<'c, 'a> {
    let first = (at / 60).min(24 - AGENDA);
    let (from, to) = (f64::from(first), f64::from(first + AGENDA));
    let mut blocks: Vec<(&Coming, f64, f64)> = Vec::new();
    let mut later = Vec::new();
    for event in coming {
        let block = event.start.filter(|_| event.days == 0).and_then(|start| {
            let hour = |minutes: u32| f64::from(minutes) / 60.0;
            let inside = |minutes: u32| hour(minutes).clamp(from, to) - from;
            let top = inside(start).min(f64::from(AGENDA) - SHORTEST);
            let bottom = inside(event.end.unwrap_or(start + 60)).max(top + SHORTEST);
            // One that would lie over another is listed instead.
            let free = blocks
                .iter()
                .all(|&(_, above, below)| bottom <= above || top >= below);
            (hour(start) < to && free).then_some((event, top, bottom))
        });
        match block {
            Some(block) => blocks.push(block),
            None => later.push(event),
        }
    }
    Agenda {
        first,
        blocks,
        later,
    }
}

/// The large card's hours ruled off, now across them, today's events on them and the rest below.
fn large(coming: &[Coming], now: &glib::DateTime, twelve: bool) -> gtk::Fixed {
    let at = now_minutes(now);
    let Agenda {
        first,
        blocks,
        later,
    } = agenda(coming, at);
    // A rule and a row for each listed one; the hours stand closer to make room.
    let listed = match later.len() {
        0 => 0.0,
        rows => 1.0 + 27.0 * rows as f64,
    };
    let pitch = ((HIGH - listed - 24.0) / f64::from(AGENDA))
        .floor()
        .min(40.0);
    let y = move |hours: f64| 8.0 + hours * pitch;
    let past = f64::from(at) / 60.0 - f64::from(first);
    let ruled = drawing(move |area, cr, width, _| {
        ink(area, cr, "border", 1.0);
        cr.set_line_width(1.0);
        for hour in 0..=AGENDA {
            cr.move_to(30.0, y(f64::from(hour)) + 0.5);
            cr.line_to(width, y(f64::from(hour)) + 0.5);
        }
        let _ = cr.stroke();
    });
    let high = (y(f64::from(AGENDA)) + 8.0) as i32;
    ruled.set_content_width(WIDE as i32);
    ruled.set_content_height(high);
    let agenda = gtk::Fixed::new();
    agenda.put(&ruled, 0.0, 0.0);
    for hour in 0..=AGENDA {
        let text = hour_label(first + hour, twelve);
        agenda.put(&label(&text, "manor-hour"), 0.0, y(f64::from(hour)) - 7.0);
    }
    for (coming, top, bottom) in blocks {
        let block = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        block.add_css_class("manor-event");
        block.set_size_request(WIDE as i32 - 30, ((bottom - top) * pitch) as i32);
        block.append(&cut(&coming.event.title, "manor-event-title"));
        let start = began(coming).map_or_else(String::new, |start| clock(start, twelve));
        block.append(&label(&start, "manor-event-time"));
        agenda.put(&block, 30.0, y(top));
    }
    // Put after the events, so that now is seen across them.
    if past < f64::from(AGENDA) {
        let line = drawing(move |area, cr, width, _| {
            ink(area, cr, "accent", 1.0);
            cr.set_line_width(2.0);
            cr.move_to(30.0, y(past));
            cr.line_to(width, y(past));
            let _ = cr.stroke();
            cr.arc(30.0, y(past), 5.0, 0.0, std::f64::consts::TAU);
            ink(area, cr, "sun", 1.0);
            let _ = cr.fill_preserve();
            ink(area, cr, "bubble_line", 1.0);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        });
        line.add_css_class("manor-now");
        line.set_content_width(WIDE as i32);
        line.set_content_height(high);
        // The pointer goes through to the event under it.
        line.set_can_target(false);
        agenda.put(&line, 0.0, 0.0);
    }
    if !later.is_empty() {
        let below = gtk::Box::new(gtk::Orientation::Vertical, 10);
        below.set_width_request(WIDE as i32);
        below.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        below.append(&rows(&later, now, twelve));
        agenda.put(&below, 0.0, y(f64::from(AGENDA)) + 16.0);
    }
    agenda
}

/// `aged`: the card also says how old this is, and a small one has no room for that and its day line.
pub(super) fn coming_up(
    summary: &Summary,
    now: &glib::DateTime,
    size: Size,
    aged: bool,
) -> Content {
    let Some(events) = &summary.calendar else {
        return Content::missing();
    };
    let coming = coming(events, now);
    let Some(next) = coming.first() else {
        return Content::empty("Nothing coming up");
    };
    let twelve = hours::twelve();
    let far = label(&countdown(next, now), "manor-in");
    let line = day_line(&coming, now_minutes(now));
    let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    let body: Vec<gtk::Widget> = match size {
        Size::Small => {
            let what = next_up(next, twelve);
            what.append(&far);
            let mut body = vec![what.upcast(), spacer.upcast()];
            if !aged {
                body.push(day_drawing(line, true).upcast());
            }
            body
        }
        Size::Medium => {
            let what = next_up(next, twelve);
            what.set_width_request(124);
            // Its cut labels would share the row with the events after it.
            what.set_hexpand(false);
            what.set_valign(gtk::Align::End);
            let after: Vec<&Coming> = coming.iter().skip(1).take(2).collect();
            let after = rows(&after, now, twelve);
            after.set_valign(gtk::Align::End);
            after.set_hexpand(true);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
            row.append(&what);
            row.append(&after);
            // A column an hour, so that each label starts under its own.
            let marks = gtk::Grid::builder().column_homogeneous(true).build();
            for at in (0..line.hours).step_by(line.step as usize) {
                marks.attach(
                    &cut(&hour_label(line.first + at, twelve), "manor-hour"),
                    at as i32,
                    0,
                    line.step.min(line.hours - at) as i32,
                    1,
                );
            }
            let day = gtk::Box::new(gtk::Orientation::Vertical, 2);
            day.append(&day_drawing(line, true));
            day.append(&marks);
            vec![row.upcast(), spacer.upcast(), day.upcast()]
        }
        Size::Large => vec![large(&coming, now, twelve).upcast()],
    };
    Content {
        // A small card says it under the event.
        pill: (size != Size::Small).then(|| far.upcast()),
        ..Content::filled(body)
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{event, now};
    use super::*;

    #[test]
    fn events_that_are_over_are_left_out_and_the_next_one_is_counted_down() {
        let events = [
            event("2026-12-21", Some("09:00"), None),
            event("2026-12-22", Some("12:00"), Some("13:00")),
            event("2026-12-22", Some("14:00"), Some("15:00")),
            event("2026-12-22", Some("16:40"), None),
            event("2026-12-23", None, None),
            event("2026-12-25", Some("08:00"), None),
        ];
        let at = now(14, 30);
        let coming = coming(&events, &at);
        let starts: Vec<_> = coming.iter().map(|c| (c.days, c.start)).collect();
        assert_eq!(
            starts,
            [(0, Some(840)), (0, Some(1000)), (1, None), (3, Some(480))]
        );
        let said: Vec<_> = coming.iter().map(|c| countdown(c, &at)).collect();
        assert_eq!(said, ["now", "in 2 h 10 min", "tomorrow", "in 3 days"]);
        assert_eq!(day_of("2026-12-25", &at), Some((3, "Fri".to_owned())));
        assert_eq!(day_of("2026-12-31", &at), Some((9, "31 Dec".to_owned())));
        assert_eq!(day_of("soon", &at), None);
    }

    #[test]
    fn the_day_line_starts_at_this_hour_and_is_six_hours_or_more() {
        let events = [event("2026-12-22", Some("15:00"), Some("16:00"))];
        let at = now(14, 30);
        let line = day_line(&coming(&events, &at), now_minutes(&at));
        assert_eq!((line.first, line.hours, line.step), (14, 6, 1));
        assert_eq!(line.blocks, [(60.0 / 360.0, 120.0 / 360.0)]);
        assert_eq!(line.now, 30.0 / 360.0);
        // A later one stretches it to the hour that one ends in, and no further.
        let events = [event("2026-12-22", Some("20:00"), Some("20:30"))];
        let line = day_line(&coming(&events, &at), now_minutes(&at));
        assert_eq!((line.first, line.hours, line.step), (14, 7, 2));
        assert_eq!(line.blocks, [(360.0 / 420.0, 390.0 / 420.0)]);
        // Late at night it still has six hours, and an empty day still has a line.
        let line = day_line(&[], 23 * 60);
        assert_eq!((line.first, line.hours, line.blocks.len()), (18, 6, 0));
        assert_eq!(hour_label(24, false), "00");
        assert_eq!(hour_label(12, true), "12 PM");
    }

    #[test]
    fn an_event_past_midnight_stays_until_it_ends() {
        let events = [event("2026-12-21", Some("23:00"), Some("01:00"))];
        let at = now(0, 30);
        let shown = coming(&events, &at);
        let placed: Vec<_> = shown.iter().map(|c| (c.days, c.start, c.end)).collect();
        // From today's first minute to its end.
        assert_eq!(placed, [(0, Some(0), Some(60))]);
        assert_eq!(countdown(&shown[0], &at), "now");
        assert_eq!(began(&shown[0]), Some(23 * 60));
        assert!(coming(&events, &now(1, 0)).is_empty());
        // One that ended before midnight went with its day.
        let over = [event("2026-12-21", Some("22:00"), Some("23:00"))];
        assert!(coming(&over, &at).is_empty());
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_line_for_now_lies_over_the_events() {
        let events = [event("2026-12-22", Some("16:00"), Some("17:00"))];
        let at = now(16, 20);
        let agenda = large(&coming(&events, &at), &at, false);
        let parts: Vec<_> =
            std::iter::successors(agenda.first_child(), WidgetExt::next_sibling).collect();
        let block = parts.iter().position(|p| p.has_css_class("manor-event"));
        let line = parts.iter().position(|p| p.has_css_class("manor-now"));
        assert!(block.is_some() && line > block, "{block:?} {line:?}");
        // The pointer reaches the event under it.
        assert!(!parts[line.unwrap()].can_target());
    }

    /// The large card's six hours hold today's events as blocks; the rest are listed under them.
    #[test]
    fn the_agenda_draws_todays_hours_and_lists_the_rest() {
        let titled = |title: &str, mut made: Event| {
            made.title = title.to_owned();
            made
        };
        let events = [
            titled("all day", event("2026-12-22", None, None)),
            titled("walk", event("2026-12-22", Some("17:30"), Some("18:30"))),
            titled("over it", event("2026-12-22", Some("18:00"), Some("19:00"))),
            titled("call", event("2026-12-22", Some("20:00"), Some("20:05"))),
            titled("late", event("2026-12-22", Some("22:00"), None)),
            // Tomorrow, at an hour that is free today.
            titled("dentist", event("2026-12-23", Some("19:00"), None)),
        ];
        let at = now(16, 20);
        let coming = coming(&events, &at);
        let agenda = agenda(&coming, now_minutes(&at));
        let blocks: Vec<(&str, f64, f64)> = agenda
            .blocks
            .iter()
            .map(|(coming, top, bottom)| (coming.event.title.as_str(), *top, *bottom))
            .collect();
        // A short one is as high as its words.
        assert_eq!(blocks, [("walk", 1.5, 2.5), ("call", 4.0, 4.0 + SHORTEST)]);
        let later: Vec<&str> = agenda
            .later
            .iter()
            .map(|coming| coming.event.title.as_str())
            .collect();
        assert_eq!(later, ["all day", "over it", "late", "dentist"]);
        assert_eq!(agenda.first, 16);
    }
}
