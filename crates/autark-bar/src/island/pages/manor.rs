//! The Manor page: what the home wall says, in seven tiles (design D, `docs/design/manor-widgets.md`). The next events,
//! the fridge's power, chores, groceries, the fridge and tonight's meal; then Alfred's questions and the money left.
//!
//! The data is `autark-manor`'s, `org.autark.Manor1`: a `Snapshot` once and then `Changed`. `set_active(true)` calls
//! `watch()`, so the wall is asked only while the page is shown, and `set_active(false)` calls `unwatch()`. Without a
//! manor account the page is not there at all. A part the wall did not send is shown as missing, never as zero. Times
//! read 12- or 24-hour as Settings says (`autark_common::hours`). A service that died or did not answer is asked again.
//!
//! The wall's summary carries no money and no questions yet: [`private`] is the one place to fill them in, and until
//! then both tiles say they are not connected. Money is masked each time the page is shown, until it is clicked.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use autark_common::hours;
use autark_manor::client::ManorProxy;
use autark_manor::model::{Event, Snapshot, State, Summary};
use chrono::{DateTime, NaiveDate, NaiveTime, TimeZone, Timelike};
use futures_util::StreamExt;
use futures_util::future::{Either, select};
use gtk::glib;
use gtk::prelude::*;

use super::{ModulePage, PageEvent};
use crate::island::speak;

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    let page = Page::new();
    page.follow();
    Some(page)
}

// ---------------------------------------------------------------------------------------------------------------------
// The model: a snapshot and the time, and what the tiles say of them. No widgets.

/// What is left to spend this month.
#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)] // no source sends it yet (see `private`)
pub struct Money {
    pub left: f64,
    pub budget: Option<f64>,
}

/// Alfred's waiting questions: how many there are, and the first of them.
#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)] // no source sends it yet (see `private`)
pub struct Asks {
    pub count: u64,
    pub questions: Vec<String>,
}

/// What the Money and Alfred tiles are drawn from. `None` is "not connected yet".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Private {
    pub money: Option<Money>,
    pub asks: Option<Asks>,
}

/// The one place a source of money and questions is wired in. The wall's summary has neither.
fn private(_snapshot: &Snapshot) -> Private {
    Private::default()
}

/// How much to believe what is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Fresh,
    /// Old, but shown: "as of 14:05".
    Stale(String),
    /// Nothing is shown but these words: no old data.
    Gone(String),
}

/// An event after the first one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub when: String,
    pub title: String,
}

/// The line of the day: from this hour on, for at least six hours.
#[derive(Clone, Debug, PartialEq)]
pub struct DayLine {
    /// Where now is, and the events of today, as shares of the line.
    pub now: f64,
    pub blocks: Vec<(f64, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Coming {
    /// "in 25 min", "now", "tomorrow".
    pub countdown: String,
    /// The big figure: the start time, or the day of an event that has none.
    pub hero: String,
    pub title: String,
    pub rows: Vec<Row>,
    pub line: DayLine,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    /// The height as a share of the peak; 0 for an hour with nothing to show.
    pub height: f64,
    /// The current hour and the peak's are drawn at full strength.
    pub strong: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Power {
    pub watts: String,
    pub peak: Option<String>,
    pub bars: Option<Vec<Bar>>,
    /// "as of 14:05" when the plug has not reported for a while, however fresh the wall's answer is.
    pub as_of: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chores {
    pub left: u64,
    /// The share done, 0 to 1.
    pub done: f64,
    pub spoken: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Groceries {
    pub count: usize,
    pub line: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meal {
    pub name: String,
    pub day: String,
}

/// A tile's content, or the line that says why there is none.
pub type Part<T> = Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub health: Health,
    pub coming: Part<Coming>,
    pub power: Part<Power>,
    pub chores: Part<Chores>,
    pub groceries: Part<Groceries>,
    pub meal: Part<Meal>,
}

const MISSING: &str = "No data";
/// Figures the service calls good are shown as old once they are this old: the page may not have been open for a while.
const OLD_SECS: i64 = 5 * 60;
/// The wait before the service is asked again after it died or did not answer, doubled each time up to the longest.
const RETRY: Duration = Duration::from_secs(30);
const LONGEST_RETRY: Duration = Duration::from_secs(15 * 60);

fn longer(wait: Duration) -> Duration {
    (wait * 2).min(LONGEST_RETRY)
}

/// Minutes from midnight as the clock setting shows them.
fn clock(minutes: u32, twelve: bool) -> String {
    hours::hm(minutes / 60 % 24, minutes % 60, twelve)
}

/// `14:05` or `2:05 PM` today, `21 Dec` before it.
fn when<Tz: TimeZone>(secs: i64, now: &DateTime<Tz>, twelve: bool) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    let then = now.timezone().timestamp_opt(secs, 0).single()?;
    Some(if then.date_naive() == now.date_naive() {
        clock(then.hour() * 60 + then.minute(), twelve)
    } else {
        then.format("%-d %b").to_string()
    })
}

pub fn health<Tz: TimeZone>(snapshot: &Snapshot, now: &DateTime<Tz>, twelve: bool) -> Health
where
    Tz::Offset: std::fmt::Display,
{
    let at = snapshot.as_of.and_then(|secs| when(secs, now, twelve));
    let old = snapshot
        .as_of
        .is_some_and(|secs| now.timestamp() - secs > OLD_SECS);
    let stale = || {
        Health::Stale(match &at {
            Some(at) => format!("as of {at}"),
            None => "old".to_owned(),
        })
    };
    let gone = |words: &str| Health::Gone(words.to_owned());
    match snapshot.state {
        State::Ok | State::Waiting | State::Stale if snapshot.summary.is_none() => gone("Reading…"),
        State::Ok if !old => Health::Fresh,
        State::Ok | State::Waiting | State::Stale => stale(),
        State::Offline => Health::Gone(match &at {
            Some(at) => format!("Offline since {at}"),
            None => "Offline".to_owned(),
        }),
        State::Refused => gone("Sign-in refused"),
        State::Locked => gone("Keyring locked"),
        State::Bad => gone("Bad reply"),
        State::Unconfigured => gone("No account"),
    }
}

/// An event with its day and minutes of the day read.
struct Timed<'a> {
    event: &'a Event,
    day: NaiveDate,
    /// Start and end, in minutes from midnight; none for an all-day event.
    span: Option<(u32, u32)>,
}

fn minutes(time: &str) -> Option<u32> {
    let time = NaiveTime::parse_from_str(time, "%H:%M").ok()?;
    Some(time.hour() * 60 + time.minute())
}

/// The events that are not over at `today`, `minute`, in the wall's order.
fn ahead(events: &[Event], today: NaiveDate, minute: u32) -> Vec<Timed<'_>> {
    events
        .iter()
        .filter_map(|event| {
            let day = NaiveDate::parse_from_str(&event.date, "%Y-%m-%d").ok()?;
            let start = event.time.as_deref().filter(|_| !event.allday);
            let span = start.and_then(minutes).map(|start| {
                // With no end an event is an hour long; one that ends after midnight ends the day.
                match event.end.as_deref().and_then(minutes) {
                    Some(end) if end >= start => (start, end),
                    Some(_) => (start, 24 * 60),
                    None => (start, start + 60),
                }
            });
            let over = day < today || (day == today && span.is_some_and(|(_, end)| end <= minute));
            (!over).then_some(Timed { event, day, span })
        })
        .collect()
}

fn day_words(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "today".to_owned(),
        1 => "tomorrow".to_owned(),
        _ => day.format("%a %-d").to_string(),
    }
}

fn countdown(next: &Timed<'_>, today: NaiveDate, minute: u32) -> String {
    match next.span {
        Some((start, _)) if next.day == today => match start.saturating_sub(minute) {
            0 => "now".to_owned(),
            m @ 1..60 => format!("in {m} min"),
            m => format!("in {} h", (m + 30) / 60),
        },
        _ => day_words(next.day, today),
    }
}

fn coming<Tz: TimeZone>(events: &[Event], now: &DateTime<Tz>, twelve: bool) -> Part<Coming> {
    let today = now.date_naive();
    let minute = now.hour() * 60 + now.minute();
    let ahead = ahead(events, today, minute);
    let Some(next) = ahead.first() else {
        return Err("Nothing coming up");
    };
    let hero = match next.span {
        Some((start, _)) => clock(start, twelve),
        None => "All day".to_owned(),
    };
    let rows = ahead
        .iter()
        .skip(1)
        .take(2)
        .map(|later| {
            let time = later.span.map(|(start, _)| clock(start, twelve));
            let when = match time {
                Some(time) if later.day == today => time,
                Some(time) => format!("{} {time}", later.day.format("%a")),
                None => day_words(later.day, today),
            };
            Row {
                when,
                title: later.event.title.clone(),
            }
        })
        .collect();
    let from = now.hour() * 60;
    let spans: Vec<(u32, u32)> = ahead
        .iter()
        .filter(|timed| timed.day == today)
        .filter_map(|timed| timed.span)
        .collect();
    let last = spans.iter().map(|(_, end)| *end).max().unwrap_or(0);
    let length = f64::from(last.div_ceil(60).saturating_mul(60).max(from + 6 * 60) - from);
    let share = |at: u32| f64::from(at.saturating_sub(from)) / length;
    Ok(Coming {
        countdown: countdown(next, today, minute),
        hero,
        title: next.event.title.clone(),
        rows,
        line: DayLine {
            now: share(minute),
            blocks: spans
                .iter()
                .map(|(start, end)| (share(*start), share(*end)))
                .collect(),
        },
    })
}

fn power<Tz: TimeZone>(
    power: &autark_manor::model::Power,
    now: &DateTime<Tz>,
    twelve: bool,
) -> Part<Power>
where
    Tz::Offset: std::fmt::Display,
{
    let Some(watts) = power.watts else {
        return Err("No reading yet");
    };
    let hours = power.hourly_w.as_deref();
    let peak = power
        .peak_w
        .or_else(|| hours?.iter().flatten().copied().reduce(f64::max));
    // The hour the reading is from, so that an old one does not claim the hours since.
    let measured = power
        .at
        .and_then(|secs| now.timezone().timestamp_opt(secs, 0).single())
        .unwrap_or_else(|| now.clone());
    let current = measured.hour() as usize;
    let bars = hours.map(|hours| {
        let top = peak
            .into_iter()
            .chain(hours.iter().flatten().copied())
            .fold(0.0_f64, f64::max);
        let highest = hours
            .iter()
            .enumerate()
            .filter_map(|(at, w)| Some((at, (*w)?)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(at, _)| at);
        hours
            .iter()
            .enumerate()
            .map(|(at, w)| Bar {
                height: match w {
                    Some(w) if at <= current && top > 0.0 => (w / top).clamp(0.0, 1.0),
                    _ => 0.0,
                },
                strong: at == current || Some(at) == highest,
            })
            .collect()
    });
    Ok(Power {
        watts: format!("{watts:.0}"),
        peak: peak.map(|peak| format!("peak {peak:.0} W")),
        bars,
        as_of: power
            .at
            .filter(|at| now.timestamp() - at > OLD_SECS)
            .and_then(|at| when(at, now, twelve))
            .map(|at| format!("as of {at}")),
    })
}

fn chores(chores: &autark_manor::model::Chores) -> Part<Chores> {
    let listed = chores.list.as_deref();
    let total = chores.total.or_else(|| Some(listed?.len() as u64));
    let done = chores
        .done
        .or_else(|| Some(listed?.iter().filter(|item| item.done).count() as u64));
    let (Some(total), Some(done)) = (total, done) else {
        return Err(MISSING);
    };
    if total == 0 {
        return Err("No chores today");
    }
    let left = total.saturating_sub(done);
    Ok(Chores {
        left,
        done: (done as f64 / total as f64).clamp(0.0, 1.0),
        spoken: if left == 0 {
            format!("All done, {total} of {total}")
        } else {
            format!("{left} left, {done} of {total} done")
        },
    })
}

fn groceries(items: &[autark_manor::model::Item]) -> Part<Groceries> {
    let wanted: Vec<&str> = items
        .iter()
        .filter(|item| !item.done)
        .map(|item| item.title.as_str())
        .collect();
    if wanted.is_empty() {
        return Err("Nothing to buy");
    }
    Ok(Groceries {
        count: wanted.len(),
        line: wanted.join(", "),
    })
}

fn meal(meal: &autark_manor::model::Meal) -> Part<Meal> {
    match &meal.dinner {
        Some(name) => Ok(Meal {
            name: name.clone(),
            day: meal.day.clone(),
        }),
        None => Err("No meal planned"),
    }
}

/// What the wall's tiles say at `now`, on a 12- or 24-hour clock.
pub fn view<Tz: TimeZone>(snapshot: &Snapshot, now: &DateTime<Tz>, twelve: bool) -> View
where
    Tz::Offset: std::fmt::Display,
{
    let none = Summary::default();
    let health = health(snapshot, now, twelve);
    let summary = match health {
        Health::Gone(_) => &none,
        _ => snapshot.summary.as_ref().unwrap_or(&none),
    };
    View {
        coming: summary
            .calendar
            .as_deref()
            .map_or(Err(MISSING), |events| coming(events, now, twelve)),
        power: summary
            .power
            .as_ref()
            .map_or(Err("No reading yet"), |p| power(p, now, twelve)),
        chores: summary.chores.as_ref().map_or(Err(MISSING), chores),
        groceries: summary.groceries.as_deref().map_or(Err(MISSING), groceries),
        meal: summary.meal.as_ref().map_or(Err(MISSING), meal),
        health,
    }
}

/// `1,234.00`, with no currency.
pub fn amount(value: f64) -> String {
    let text = format!("{:.2}", value.abs());
    let (whole, cents) = text.split_once('.').unwrap_or((&text, "00"));
    let mut grouped = String::new();
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let minus = if value < 0.0 && text != "0.00" {
        "-"
    } else {
        ""
    };
    format!("{minus}{grouped}.{cents}")
}

/// What stands for the figure while it is masked: always six, so that its length says nothing.
pub const MASK: &str = "••••••";

// ---------------------------------------------------------------------------------------------------------------------
// The widgets.

/// Tile widths and heights (design D): 304 + 200 over four of 122 over 304 + 200, 8 apart, 512 by 388 in all.
const GAP: i32 = 8;
const WIDE: i32 = 304;
const SIDE: i32 = 200;
const SMALL: i32 = 122;
const HEIGHTS: [i32; 3] = [156, 104, 112];
/// The page's title row.
const TITLE_ROW: i32 = 28;

/// A label that takes the room it is given and no more: what does not fit is cut with an ellipsis.
fn text(words: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(words));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(1);
    label.add_css_class(class);
    label
}

/// [`text`] on up to `lines` lines.
fn wrapped(words: &str, class: &str, lines: i32) -> gtk::Label {
    let label = text(words, class);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_lines(lines);
    label
}

/// A big figure and its small unit, on one baseline.
fn figure(value: &str, unit: &str) -> gtk::Box {
    let line = row(4);
    line.append(&whole(value, "manor-hero"));
    let unit = whole(unit, "manor-unit");
    unit.set_valign(gtk::Align::Baseline);
    line.append(&unit);
    line
}

/// A short label that is shown whole.
fn whole(words: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(words));
    label.set_xalign(0.0);
    label.set_halign(gtk::Align::Start);
    label.add_css_class(class);
    label
}

fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

fn icon(name: &str, class: &str) -> gtk::Image {
    let image = gtk::Image::from_icon_name(name);
    image.set_pixel_size(14);
    image.add_css_class(class);
    image
}

/// The top line of a tile: its icon and name, and `end` at the right. A tile with nothing to show is grey.
fn header(name: &str, icon_name: &str, grey: bool, end: Option<gtk::Widget>) -> gtk::Box {
    let line = row(6);
    line.add_css_class("manor-head");
    if grey {
        line.add_css_class("grey");
    }
    line.append(&icon(icon_name, "manor-icon"));
    let label = whole(name, "manor-label");
    label.set_halign(gtk::Align::Fill);
    label.set_hexpand(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    line.append(&label);
    if let Some(end) = end {
        line.append(&end);
    }
    line
}

/// "as of 14:05", with a clock where the tile has room for one.
fn as_of(words: &str, clock: bool) -> gtk::Widget {
    let pill = row(4);
    pill.add_css_class("manor-pill");
    if clock {
        let clock = icon("lucide-history-symbolic", "manor-pill-icon");
        clock.set_pixel_size(11);
        pill.append(&clock);
    }
    pill.append(&gtk::Label::new(Some(words)));
    pill.upcast()
}

/// A drawing in the colour its class gives it. It says nothing a label beside it does not.
fn drawing(
    class: &str,
    width: i32,
    height: i32,
    draw: impl Fn(&gtk::cairo::Context, f64, f64, gtk::gdk::RGBA) + 'static,
) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    if width > 0 {
        area.set_content_width(width);
    }
    area.set_content_height(height);
    area.add_css_class(class);
    area.set_draw_func(move |area, cr, w, h| draw(cr, f64::from(w), f64::from(h), area.color()));
    area
}

fn source(cr: &gtk::cairo::Context, colour: gtk::gdk::RGBA, alpha: f64) {
    cr.set_source_rgba(
        colour.red().into(),
        colour.green().into(),
        colour.blue().into(),
        alpha,
    );
}

/// A rectangle with fully round ends.
fn pill(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64) {
    let r = (h / 2.0).min(w / 2.0);
    let quarter = std::f64::consts::FRAC_PI_2;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -quarter, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, quarter);
    cr.arc(x + r, y + h - r, r, quarter, 2.0 * quarter);
    cr.arc(x + r, y + r, r, 2.0 * quarter, 3.0 * quarter);
    cr.close_path();
}

fn day_line(line: DayLine) -> gtk::DrawingArea {
    let area = drawing("manor-day", 0, 12, move |cr, w, h, colour| {
        source(cr, colour, 1.0);
        for (start, end) in &line.blocks {
            let x = start * w;
            pill(cr, x, 0.0, ((end - start) * w).max(4.0), h);
            let _ = cr.fill();
        }
        // Now.
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.rectangle((line.now * w).min(w - 2.0), 0.0, 2.0, h);
        let _ = cr.fill();
    });
    area.set_hexpand(true);
    area
}

fn power_bars(bars: Vec<Bar>) -> gtk::DrawingArea {
    let area = drawing("manor-bars", 0, 38, move |cr, w, h, colour| {
        let count = bars.len() as f64;
        let width = ((w - 2.0 * (count - 1.0)) / count).max(1.0);
        for (at, bar) in bars.iter().enumerate() {
            let height = (bar.height * h).max(3.0);
            source(cr, colour, if bar.strong { 1.0 } else { 0.45 });
            cr.rectangle(at as f64 * (width + 2.0), h - height, width, height);
            let _ = cr.fill();
        }
    });
    area.set_hexpand(true);
    area
}

/// The share done, clockwise from the top, with the number left inside.
fn ring(done: f64, left: u64) -> gtk::Overlay {
    let area = drawing("manor-ring", 56, 56, move |cr, w, h, colour| {
        let (x, y, r) = (w / 2.0, h / 2.0, w.min(h) / 2.0 - 3.0);
        let top = -std::f64::consts::FRAC_PI_2;
        cr.set_line_width(6.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
        cr.arc(x, y, r, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        if done > 0.0 {
            source(cr, colour, 1.0);
            cr.arc(x, y, r, top, top + done * std::f64::consts::TAU);
            let _ = cr.stroke();
        }
    });
    let number = gtk::Label::new(Some(&left.to_string()));
    number.add_css_class("manor-ring-number");
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&area));
    overlay.add_overlay(&number);
    overlay.set_halign(gtk::Align::Center);
    overlay
}

/// The bar under the money: how much of the budget is left; empty while the figure is masked.
fn money_bar(share: Rc<Cell<f64>>) -> gtk::DrawingArea {
    let area = drawing("manor-meter", 0, 6, move |cr, w, h, colour| {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
        pill(cr, 0.0, 0.0, w, h);
        let _ = cr.fill();
        if share.get() > 0.0 {
            source(cr, colour, 1.0);
            pill(cr, 0.0, 0.0, (share.get() * w).max(h), h);
            let _ = cr.fill();
        }
    });
    area.set_hexpand(true);
    area
}

/// A tile: a group a screen reader reads as one thing, whose content is made again on each change.
fn tile(name: &str, width: i32, height: i32, class: &str) -> gtk::Box {
    let tile = column(2);
    speak::group(&tile, name);
    tile.add_css_class("manor-tile");
    tile.add_css_class(class);
    tile.set_size_request(width, height);
    tile
}

fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// The money tile with a figure: the whole of it is the button.
struct MoneyTile {
    button: gtk::Button,
    head: gtk::Box,
    figure: gtk::Label,
    share: Rc<Cell<f64>>,
    bar: gtk::DrawingArea,
    hint: gtk::Label,
}

impl MoneyTile {
    fn new(width: i32, height: i32) -> MoneyTile {
        let content = column(4);
        let head = column(0);
        let figure = whole(MASK, "manor-money-figure");
        let share = Rc::new(Cell::new(0.0));
        let bar = money_bar(share.clone());
        let hint = text("Click to show", "manor-small");
        content.append(&head);
        content.append(&figure);
        content.append(&bar);
        content.append(&hint);
        let button = gtk::Button::new();
        button.set_child(Some(&content));
        button.add_css_class("manor-tile");
        button.add_css_class("manor-money");
        button.set_size_request(width, height);
        speak::name(&button, "Money, hidden");
        MoneyTile {
            button,
            head,
            figure,
            share,
            bar,
            hint,
        }
    }

    fn set(&self, money: &Money, shown: bool, stale: Option<&str>) {
        clear(&self.head);
        self.head.append(&header(
            "Money",
            "lucide-wallet-symbolic",
            false,
            stale.map(|words| as_of(words, false)),
        ));
        let budget = money.budget.filter(|budget| *budget > 0.0);
        if shown {
            let left = amount(money.left);
            let of = money
                .budget
                .map(|budget| format!("left of {}", amount(budget)));
            self.figure.set_text(&left);
            self.share
                .set(budget.map_or(0.0, |budget| (money.left / budget).clamp(0.0, 1.0)));
            self.bar.set_visible(budget.is_some());
            self.hint
                .set_text(of.as_deref().unwrap_or("left this month"));
            speak::name(
                &self.button,
                &format!(
                    "Money, {left} {}",
                    of.as_deref().unwrap_or("left this month")
                ),
            );
            speak::describe(&self.button, "Click to hide");
        } else {
            self.figure.set_text(MASK);
            self.share.set(0.0);
            self.bar.set_visible(true);
            self.hint.set_text("Click to show");
            speak::name(&self.button, "Money, hidden");
            speak::describe(&self.button, "Click to show");
        }
        self.bar.queue_draw();
    }
}

type Tell = Rc<dyn Fn(PageEvent)>;

pub struct Page {
    widget: gtk::Box,
    title_row: gtk::Box,
    coming: gtk::Box,
    power: gtk::Box,
    chores: gtk::Box,
    groceries: gtk::Box,
    fridge: gtk::Box,
    meal: gtk::Box,
    asks: gtk::Box,
    /// The money tile while there is no figure.
    no_money: gtk::Box,
    money: MoneyTile,
    money_shown: Cell<bool>,
    snapshot: RefCell<Option<Snapshot>>,
    private: RefCell<Private>,
    proxy: RefCell<Option<ManorProxy<'static>>>,
    /// Tells the follower what happened to a call of the page's own.
    poke: RefCell<Option<async_channel::Sender<Heard>>>,
    follower: RefCell<Option<glib::JoinHandle<()>>>,
    on_event: RefCell<Option<Tell>>,
    active: Cell<bool>,
    me: std::rc::Weak<Page>,
}

enum Heard {
    Snapshot(Box<Snapshot>),
    Owner(bool),
    /// `watch()` failed: the page is shown and nothing may be reading the wall.
    Unwatched,
}

impl Page {
    fn new() -> Rc<Page> {
        autark_common::theme::install(include_str!("manor.css"));
        let widget = column(GAP);
        widget.add_css_class("island-manor");
        widget.set_halign(gtk::Align::Center);
        let title_row = row(0);
        title_row.set_size_request(-1, TITLE_ROW);
        let coming = tile("Coming up", WIDE, HEIGHTS[0], "manor-coming");
        let power = tile("Fridge power", SIDE, HEIGHTS[0], "manor-power");
        let chores = tile("Chores", SMALL, HEIGHTS[1], "manor-chores");
        let groceries = tile("Groceries", SMALL, HEIGHTS[1], "manor-groceries");
        let fridge = tile("Fridge", SMALL, HEIGHTS[1], "manor-fridge");
        let meal = tile("Tonight", SMALL, HEIGHTS[1], "manor-meal");
        let asks = tile("Alfred asks", WIDE, HEIGHTS[2], "manor-asks");
        let no_money = tile("Money", SIDE, HEIGHTS[2], "manor-money");
        let money = MoneyTile::new(SIDE, HEIGHTS[2]);
        money.button.set_visible(false);
        for tiles in [
            vec![coming.upcast_ref::<gtk::Widget>(), power.upcast_ref()],
            vec![
                chores.upcast_ref(),
                groceries.upcast_ref(),
                fridge.upcast_ref(),
                meal.upcast_ref(),
            ],
            vec![
                asks.upcast_ref(),
                no_money.upcast_ref(),
                money.button.upcast_ref(),
            ],
        ] {
            let line = row(GAP);
            for tile in tiles {
                line.append(tile);
            }
            widget.append(&line);
        }
        let page = Rc::new_cyclic(|me| Page {
            widget,
            title_row,
            coming,
            power,
            chores,
            groceries,
            fridge,
            meal,
            asks,
            no_money,
            money,
            money_shown: Cell::new(false),
            snapshot: RefCell::default(),
            private: RefCell::default(),
            proxy: RefCell::default(),
            poke: RefCell::default(),
            follower: RefCell::default(),
            on_event: RefCell::default(),
            active: Cell::new(false),
            me: me.clone(),
        });
        page.money.button.connect_clicked({
            let page = page.me.clone();
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.money_shown.set(!page.money_shown.get());
                    page.draw_money();
                }
            }
        });
        page.draw();
        page
    }

    fn tell(&self, event: PageEvent) {
        let f = self.on_event.borrow().clone();
        if let Some(f) = f {
            f(event);
        }
    }

    /// Takes a snapshot in, or `None` when the service cannot be asked at all.
    fn take(&self, snapshot: Option<Snapshot>) {
        let available = self.available();
        *self.private.borrow_mut() = snapshot.as_ref().map(private).unwrap_or_default();
        *self.snapshot.borrow_mut() = snapshot;
        // A hidden page is drawn when it is next shown; the Island hears of it only if it comes or goes.
        if self.active.get() {
            self.draw();
            self.tell(PageEvent::Changed);
        } else if self.available() != available {
            self.tell(PageEvent::Changed);
        }
    }

    /// The service left the bus: what was read is from before.
    fn lost(&self) {
        let held = self.snapshot.borrow().clone();
        if let Some(mut snapshot) = held.filter(|held| held.state != State::Unconfigured) {
            snapshot.state = State::Offline;
            self.take(Some(snapshot));
        }
    }

    /// Follows the service for as long as the page lives: the account coming or going shows or hides the page, shown
    /// or not. Asking for the snapshot asks the wall nothing. A service that died or did not answer is asked again,
    /// less and less often.
    fn follow(&self) {
        let weak = self.me.clone();
        let (poke, poked) = async_channel::unbounded();
        *self.poke.borrow_mut() = Some(poke);
        let task = glib::spawn_future_local(async move {
            let proxy = match zbus::Connection::session().await {
                Ok(connection) => ManorProxy::new(&connection).await,
                Err(err) => Err(err),
            };
            let proxy = match proxy {
                Ok(proxy) => proxy,
                Err(err) => {
                    eprintln!("island: manor page: {err}");
                    return;
                }
            };
            let changes = proxy.receive_changed().await.map(|stream| {
                stream.filter_map(|change| async move {
                    let args = change.args().ok()?;
                    let snapshot = serde_json::from_str(args.snapshot).ok()?;
                    Some(Heard::Snapshot(Box::new(snapshot)))
                })
            });
            let owner = proxy
                .inner()
                .receive_owner_changed()
                .await
                .map(|stream| stream.map(|name| Heard::Owner(name.is_some())));
            let (Ok(changes), Ok(owner)) = (changes, owner) else {
                eprintln!("island: manor page: could not listen to the service");
                return;
            };
            let mut heard = Box::pin(futures_util::stream::select(
                changes,
                futures_util::stream::select(owner, poked),
            ));
            if let Some(page) = weak.upgrade() {
                *page.proxy.borrow_mut() = Some(proxy.clone());
            }
            let mut answered = ask(&proxy, &weak).await;
            let mut wait = RETRY;
            loop {
                let event = if answered {
                    wait = RETRY;
                    heard.next().await
                } else {
                    match select(heard.next(), glib::timeout_future(wait)).await {
                        Either::Left((event, _)) => event,
                        Either::Right(_) => {
                            wait = longer(wait);
                            answered = ask(&proxy, &weak).await;
                            continue;
                        }
                    }
                };
                let (Some(event), Some(page)) = (event, weak.upgrade()) else {
                    return;
                };
                match event {
                    Heard::Snapshot(snapshot) => {
                        answered = true;
                        page.take(Some(*snapshot));
                    }
                    Heard::Owner(true) => answered = ask(&proxy, &weak).await,
                    Heard::Owner(false) => {
                        answered = false;
                        page.lost();
                    }
                    Heard::Unwatched => answered = false,
                }
            }
        });
        *self.follower.borrow_mut() = Some(task);
    }

    /// `watch()` or `unwatch()`.
    fn call(&self, watch: bool) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let poke = self.poke.borrow().clone();
        glib::spawn_future_local(async move {
            let called = if watch {
                proxy.watch().await
            } else {
                proxy.unwatch().await
            };
            if let Err(err) = called {
                eprintln!("island: manor page: watch({watch}): {err}");
                if let Some(poke) = poke.filter(|_| watch) {
                    let _ = poke.try_send(Heard::Unwatched);
                }
            }
        });
    }

    fn draw(&self) {
        let snapshot = self.snapshot.borrow().clone().unwrap_or_default();
        let view = view(&snapshot, &chrono::Local::now(), hours::twelve());
        self.draw_view(&view);
    }

    fn draw_view(&self, view: &View) {
        self.draw_coming(view);
        self.draw_power(view);
        self.draw_chores(view);
        self.draw_groceries(view);
        self.draw_fridge(view);
        self.draw_meal(view);
        self.draw_asks(view);
        self.draw_money_in(&view.health);
    }

    /// Clears `tile`, puts its header on, and says the words of a tile with nothing to show. Whether there is
    /// something to show is returned.
    fn start<'a, T>(
        &self,
        tile: &gtk::Box,
        (name, icon_name): (&str, &str),
        health: &Health,
        part: &'a Part<T>,
        end: Option<gtk::Widget>,
    ) -> Option<&'a T> {
        clear(tile);
        let wide = tile.width_request() > SMALL;
        let gone = matches!(health, Health::Gone(_));
        let stale = match health {
            Health::Stale(words) => Some(words.as_str()),
            _ => None,
        };
        if gone {
            tile.add_css_class("gone");
        } else {
            tile.remove_css_class("gone");
        }
        // An offline tile says only why: no count beside it.
        let end = end.filter(|_| !gone);
        let end = match stale {
            Some(words) if wide => Some(as_of(words, tile.width_request() > SIDE)),
            _ => end,
        };
        tile.append(&header(name, icon_name, gone, end));
        let line = match (health, part) {
            (Health::Gone(words), _) => words.as_str(),
            (_, Err(words)) => words,
            (_, Ok(content)) => return Some(content),
        };
        let says = row(6);
        says.set_vexpand(true);
        if gone && wide {
            says.append(&icon("lucide-cloud-off-symbolic", "manor-grey"));
        }
        says.append(&wrapped(line, "manor-empty", 3));
        tile.append(&says);
        let mut spoken = format!("{name}, {line}");
        if let Some(words) = stale {
            spoken = format!("{spoken}, {words}");
            if !wide {
                tile.append(&text(words, "manor-small"));
            }
        }
        speak::name(tile, &spoken);
        None
    }

    /// Names a tile that has content, with how old it is.
    fn say(&self, tile: &gtk::Box, health: &Health, words: String) {
        match health {
            Health::Stale(at) => speak::name(tile, &format!("{words}, {at}")),
            _ => speak::name(tile, &words),
        }
    }

    /// The small line under a narrow tile: "as of 14:05" takes its place when the figures are old.
    fn small_line(&self, tile: &gtk::Box, health: &Health, words: &str) {
        let words = match health {
            Health::Stale(at) => at,
            _ => words,
        };
        if !words.is_empty() {
            tile.append(&text(words, "manor-small"));
        }
    }

    fn draw_coming(&self, view: &View) {
        let pill = view
            .coming
            .as_ref()
            .ok()
            .map(|c| whole(&c.countdown, "manor-countdown").upcast());
        let tile = &self.coming;
        let name = ("Coming up", "lucide-calendar-days-symbolic");
        let Some(coming) = self.start(tile, name, &view.health, &view.coming, pill) else {
            return;
        };
        let across = row(10);
        across.set_vexpand(true);
        let first = column(0);
        first.set_size_request(150, -1);
        // Its labels take what they are given: the column does not grow at the later events' cost.
        first.set_hexpand(false);
        // "12:30 PM" and "All day" are longer than "14:05": AM and PM are set as a unit is, and the figure a size
        // down, so that the later events keep their room.
        let hero = match coming.hero.rsplit_once(' ') {
            Some((time, half @ ("AM" | "PM"))) => figure(time, half).upcast::<gtk::Widget>(),
            _ => whole(&coming.hero, "manor-hero").upcast(),
        };
        if coming.hero.contains(' ') {
            hero.add_css_class("long");
        }
        first.append(&hero);
        first.append(&text(&coming.title, "manor-title"));
        across.append(&first);
        let later = column(4);
        later.set_hexpand(true);
        later.set_valign(gtk::Align::Center);
        let mut spoken = format!(
            "Coming up, {}, {}, {}",
            coming.title, coming.hero, coming.countdown
        );
        for row in &coming.rows {
            let lines = column(0);
            lines.append(&text(&row.when, "manor-time"));
            lines.append(&text(&row.title, "manor-row"));
            later.append(&lines);
            spoken.push_str(&format!(". Then {}, {}", row.title, row.when));
        }
        across.append(&later);
        tile.append(&across);
        tile.append(&day_line(coming.line.clone()));
        self.say(tile, &view.health, spoken);
    }

    fn draw_power(&self, view: &View) {
        let tile = &self.power;
        let name = ("Fridge power", "lucide-zap-symbolic");
        // This tile's "as of" goes in the small line: beside "Fridge power" there is no room for a 12-hour time. The plug
        // reports on its own schedule, so an old reading says its own time, which stands in for the wall's.
        let as_of = match (&view.health, &view.power) {
            (
                _,
                Ok(Power {
                    as_of: Some(own), ..
                }),
            ) => Some(own),
            (Health::Stale(words), Ok(_)) => Some(words),
            _ => None,
        };
        let health = match as_of {
            Some(_) => Health::Fresh,
            None => view.health.clone(),
        };
        let Some(power) = self.start(tile, name, &health, &view.power, None) else {
            return;
        };
        let figure = figure(&power.watts, "W");
        figure.set_vexpand(true);
        tile.append(&figure);
        let mut spoken = format!("Fridge power, {} watts", power.watts);
        // The time first: a cut takes the peak.
        let small: Vec<&str> = [as_of, power.peak.as_ref()]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        if !small.is_empty() {
            tile.append(&text(&small.join(" · "), "manor-small"));
        }
        if let Some(peak) = &power.peak {
            spoken.push_str(&format!(", {}", peak.replace(" W", " watts")));
        }
        if let Some(as_of) = as_of {
            spoken = format!("{spoken}, {as_of}");
        }
        if let Some(bars) = &power.bars {
            tile.append(&power_bars(bars.clone()));
        }
        self.say(tile, &health, spoken);
    }

    fn draw_chores(&self, view: &View) {
        let tile = &self.chores;
        let name = ("Chores", "lucide-list-checks-symbolic");
        let Some(chores) = self.start(tile, name, &view.health, &view.chores, None) else {
            return;
        };
        let ring = ring(chores.done, chores.left);
        ring.set_vexpand(true);
        ring.set_valign(gtk::Align::Center);
        tile.append(&ring);
        let done = if chores.left == 0 { "All done" } else { "" };
        self.small_line(tile, &view.health, done);
        self.say(tile, &view.health, format!("Chores, {}", chores.spoken));
    }

    fn draw_groceries(&self, view: &View) {
        let tile = &self.groceries;
        let name = ("Groceries", "lucide-shopping-basket-symbolic");
        let Some(groceries) = self.start(tile, name, &view.health, &view.groceries, None) else {
            return;
        };
        let count = whole(&groceries.count.to_string(), "manor-figure");
        count.set_vexpand(true);
        tile.append(&count);
        self.small_line(tile, &view.health, &groceries.line);
        let spoken = format!(
            "Groceries, {} to buy: {}",
            groceries.count,
            speak::short(&groceries.line)
        );
        self.say(tile, &view.health, spoken);
    }

    /// The wall has no use-by dates yet, so there is nothing to count.
    fn draw_fridge(&self, view: &View) {
        let name = ("Fridge", "lucide-refrigerator-symbolic");
        let none: Part<()> = Err("No dates yet");
        self.start(&self.fridge, name, &view.health, &none, None);
    }

    fn draw_meal(&self, view: &View) {
        let tile = &self.meal;
        let name = ("Tonight", "lucide-utensils-symbolic");
        let Some(meal) = self.start(tile, name, &view.health, &view.meal, None) else {
            return;
        };
        let dish = wrapped(&meal.name, "manor-title", 3);
        dish.set_vexpand(true);
        tile.append(&dish);
        self.small_line(tile, &view.health, &meal.day);
        let spoken = format!("Tonight, {}", speak::short(&meal.name));
        self.say(tile, &view.health, spoken);
    }

    fn draw_asks(&self, view: &View) {
        let private = self.private.borrow();
        let health = match private.asks {
            Some(_) => view.health.clone(),
            // Not being connected is not the wall being offline or old.
            None => Health::Fresh,
        };
        let part: Part<&Asks> = match &private.asks {
            None => Err("Not connected yet"),
            Some(asks) if asks.count == 0 => Err("No questions"),
            Some(asks) => Ok(asks),
        };
        let badge = part
            .as_ref()
            .ok()
            .map(|asks| whole(&asks.count.to_string(), "manor-badge").upcast());
        let tile = &self.asks;
        // Solid means live.
        if part.is_ok() && health == Health::Fresh {
            tile.add_css_class("live");
        } else {
            tile.remove_css_class("live");
        }
        let name = (
            "Alfred asks",
            "lucide-message-circle-question-mark-symbolic",
        );
        let Some(asks) = self.start(tile, name, &health, &part, badge) else {
            return;
        };
        let mut spoken = format!("Alfred asks, {} waiting", asks.count);
        for question in asks.questions.iter().take(3) {
            tile.append(&text(question, "manor-row"));
            spoken.push_str(&format!(". {}", speak::short(question)));
        }
        self.say(tile, &health, spoken);
    }

    fn draw_money(&self) {
        let snapshot = self.snapshot.borrow().clone().unwrap_or_default();
        self.draw_money_in(&health(&snapshot, &chrono::Local::now(), hours::twelve()));
    }

    fn draw_money_in(&self, health: &Health) {
        let private = self.private.borrow();
        let money = private
            .money
            .as_ref()
            .filter(|_| !matches!(health, Health::Gone(_)));
        self.money.button.set_visible(money.is_some());
        self.no_money.set_visible(money.is_none());
        let Some(money) = money else {
            self.money_shown.set(false);
            // Nothing is left in the hidden button to be read.
            self.money.figure.set_text(MASK);
            let health = match private.money {
                Some(_) => health.clone(),
                None => Health::Fresh,
            };
            let part: Part<()> = Err("Not connected yet");
            let name = ("Money", "lucide-wallet-symbolic");
            self.start(&self.no_money, name, &health, &part, None);
            return;
        };
        let stale = match health {
            Health::Stale(words) => Some(words.as_str()),
            _ => None,
        };
        self.money.set(money, self.money_shown.get(), stale);
    }
}

/// Watches again if the page is shown, then takes the snapshot in. `false` when the service did not answer.
async fn ask(proxy: &ManorProxy<'static>, weak: &std::rc::Weak<Page>) -> bool {
    if weak.upgrade().is_some_and(|page| page.active.get())
        && let Err(err) = proxy.watch().await
    {
        eprintln!("island: manor page: Watch: {err}");
        return false;
    }
    match proxy.snapshot().await {
        Ok(json) => {
            match serde_json::from_str(&json) {
                Ok(snapshot) => {
                    if let Some(page) = weak.upgrade() {
                        page.take(Some(snapshot));
                    }
                }
                // Asking again would get the same.
                Err(err) => eprintln!("island: manor page: Snapshot: {err}"),
            }
            true
        }
        Err(err) => {
            eprintln!("island: manor page: Snapshot: {err}");
            false
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        if let Some(follower) = self.follower.borrow_mut().take() {
            follower.abort();
        }
    }
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        // Masked every time the page is shown, and as soon as it is not.
        self.money_shown.set(false);
        // The countdown and "as of" are told by the clock as it is now.
        self.draw();
        self.call(active);
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.on_event.borrow_mut() = Some(f);
    }

    /// With no manor account there is no Manor.
    fn available(&self) -> bool {
        self.snapshot
            .borrow()
            .as_ref()
            .is_some_and(|snapshot| snapshot.state != State::Unconfigured)
    }

    fn title_extra(&self) -> Option<gtk::Widget> {
        Some(self.title_row.clone().upcast())
    }
}

/// The page with made-up figures, money and questions, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let page = Page::new();
    tests::fill(&page);
    page.widget()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    /// 2026-12-22 14:05 UTC, a Tuesday.
    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 22, 14, 5, 0).unwrap()
    }

    fn summary() -> Summary {
        Summary::from_wall(
            r#"{"at":1,
                "calendar":[{"date":"2026-12-22","time":"14:30","end":"15:00","title":"Dentist appointment for the twins"},
                            {"date":"2026-12-22","time":"18:00","title":"Choir"},
                            {"date":"2026-12-23","title":"Bin day","allday":true}],
                "chores":{"list":[{"title":"Dishes"}],"done":1,"total":5},
                "groceries":["Eggs","Milk",{"title":"Rice","done":true},"Coffee beans from the market"],
                "meal":{"day":"Tue","dinner":"Chicken adobo with garlic rice"},
                "fridge":{"running":true},
                "power":{"watts":90.4,"peak_w":180,"hourly_w":[40,40,40,40,40,40,60,180,90,80,70,60,50,70,90,null,null,null,null,null,null,null,null,null]}}"#,
        )
        .unwrap()
    }

    fn snapshot(state: State) -> Snapshot {
        Snapshot {
            state,
            as_of: Some(now().timestamp() - 30),
            problem: String::new(),
            summary: Some(summary()),
        }
    }

    pub(super) fn fill(page: &Page) {
        *page.private.borrow_mut() = Private {
            money: Some(Money {
                left: 1234.5,
                budget: Some(2000.0),
            }),
            asks: Some(Asks {
                count: 4,
                questions: vec![
                    "Send the school form back today?".to_owned(),
                    "Is the plumber still coming on Friday at nine in the morning?".to_owned(),
                    "Order more coffee?".to_owned(),
                ],
            }),
        };
        page.draw_view(&view(&snapshot(State::Ok), &now(), false));
    }

    #[test]
    fn the_next_event_is_counted_down_to_and_the_day_drawn_from_this_hour() {
        let view = view(&snapshot(State::Ok), &now(), false);
        assert_eq!(view.health, Health::Fresh);
        let coming = view.coming.unwrap();
        assert_eq!(
            (coming.hero.as_str(), coming.countdown.as_str()),
            ("14:30", "in 25 min")
        );
        assert_eq!(
            coming
                .rows
                .iter()
                .map(|r| r.when.as_str())
                .collect::<Vec<_>>(),
            ["18:00", "tomorrow"]
        );
        // 14:00 to 20:00: now is 5 minutes in, the dentist half an hour, the choir has no end and takes an hour.
        assert_eq!(coming.line.now, 5.0 / 360.0);
        assert_eq!(
            coming.line.blocks,
            [(30.0 / 360.0, 60.0 / 360.0), (240.0 / 360.0, 300.0 / 360.0)]
        );
    }

    #[test]
    fn an_event_that_is_over_is_not_coming_up() {
        let events = summary().calendar.unwrap();
        let later = Utc.with_ymd_and_hms(2026, 12, 22, 19, 0, 0).unwrap();
        let coming = coming(&events, &later, false).unwrap();
        assert_eq!(
            (coming.hero.as_str(), coming.countdown.as_str()),
            ("All day", "tomorrow")
        );
        assert!(coming.rows.is_empty());
        let after = Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();
        assert_eq!(
            super::coming(&events, &after, false),
            Err("Nothing coming up")
        );
    }

    #[test]
    fn the_figures_are_the_walls() {
        let view = view(&snapshot(State::Ok), &now(), false);
        let power = view.power.unwrap();
        assert_eq!(
            (power.watts.as_str(), power.peak.as_deref()),
            ("90", Some("peak 180 W"))
        );
        let bars = power.bars.unwrap();
        assert_eq!(bars.len(), 24);
        assert_eq!(
            bars[7],
            Bar {
                height: 1.0,
                strong: true
            },
            "the peak"
        );
        assert_eq!(
            bars[14],
            Bar {
                height: 0.5,
                strong: true
            },
            "now"
        );
        assert_eq!(
            bars[20],
            Bar {
                height: 0.0,
                strong: false
            },
            "to come"
        );
        assert_eq!(view.chores.unwrap().spoken, "4 left, 1 of 5 done");
        let groceries = view.groceries.unwrap();
        assert_eq!(groceries.count, 3, "what is ticked off is not bought again");
        assert_eq!(groceries.line, "Eggs, Milk, Coffee beans from the market");
        assert_eq!(view.meal.unwrap().name, "Chicken adobo with garlic rice");
    }

    #[test]
    fn a_missing_part_is_missing_and_an_empty_one_is_none() {
        let mut held = snapshot(State::Ok);
        held.summary = Some(Summary::default());
        let missing = view(&held, &now(), false);
        assert_eq!(missing.coming, Err(MISSING));
        assert_eq!(missing.power, Err("No reading yet"));
        assert_eq!(missing.chores, Err(MISSING));
        assert_eq!(missing.groceries, Err(MISSING));
        assert_eq!(missing.meal, Err(MISSING));
        held.summary = Some(Summary::from_wall(
            r#"{"at":1,"calendar":[],"chores":{"done":0,"total":0},"groceries":[],"meal":{"day":"Tue"},"power":{}}"#,
        )
        .unwrap());
        let empty = view(&held, &now(), false);
        assert_eq!(empty.coming, Err("Nothing coming up"));
        assert_eq!(empty.power, Err("No reading yet"));
        assert_eq!(empty.chores, Err("No chores today"));
        assert_eq!(empty.groceries, Err("Nothing to buy"));
        assert_eq!(empty.meal, Err("No meal planned"));
    }

    #[test]
    fn old_figures_say_how_old_and_a_wall_that_cannot_be_read_shows_none() {
        let at = |state, ago: i64| {
            let mut held = snapshot(state);
            held.as_of = Some(now().timestamp() - ago);
            health(&held, &now(), false)
        };
        assert_eq!(at(State::Stale, 0), Health::Stale("as of 14:05".into()));
        assert_eq!(
            at(State::Waiting, 3600),
            Health::Stale("as of 13:05".into())
        );
        assert_eq!(
            at(State::Ok, 3600),
            Health::Stale("as of 13:05".into()),
            "not watched for a while"
        );
        assert_eq!(
            at(State::Offline, 86400),
            Health::Gone("Offline since 21 Dec".into())
        );
        assert_eq!(
            at(State::Refused, 0),
            Health::Gone("Sign-in refused".into())
        );
        let offline = view(&snapshot(State::Offline), &now(), false);
        assert!(
            offline.coming.is_err() && offline.chores.is_err(),
            "no old data"
        );
        let mut never = snapshot(State::Waiting);
        never.summary = None;
        assert_eq!(
            health(&never, &now(), false),
            Health::Gone("Reading…".into())
        );
    }

    /// [`snapshot`] with a plug reading `ago` seconds old.
    fn plug_read(state: State, ago: i64) -> Snapshot {
        let mut held = snapshot(state);
        let summary = held.summary.as_mut().unwrap();
        summary.power.as_mut().unwrap().at = Some(now().timestamp() - ago);
        held
    }

    #[test]
    fn an_old_plug_reading_says_its_own_time_under_a_fresh_wall() {
        let as_of = |ago, twelve| {
            let view = view(&plug_read(State::Ok, ago), &now(), twelve);
            assert_eq!(view.health, Health::Fresh);
            view.power.unwrap().as_of
        };
        assert_eq!(as_of(5 * 60, false), None);
        assert_eq!(as_of(3600, false).as_deref(), Some("as of 13:05"));
        assert_eq!(as_of(3600, true).as_deref(), Some("as of 1:05 PM"));
        assert_eq!(as_of(86400, true).as_deref(), Some("as of 21 Dec"));
        // A reading with no time of its own goes by the wall's.
        assert_eq!(
            view(&snapshot(State::Ok), &now(), false)
                .power
                .unwrap()
                .as_of,
            None
        );
    }

    #[test]
    fn times_read_as_the_clock_setting_says() {
        let view = view(&snapshot(State::Ok), &now(), true);
        let coming = view.coming.unwrap();
        assert_eq!(coming.hero, "2:30 PM");
        assert_eq!(coming.rows[0].when, "6:00 PM");
        let mut old = snapshot(State::Stale);
        old.as_of = Some(now().timestamp() - 3600);
        assert_eq!(
            health(&old, &now(), true),
            Health::Stale("as of 1:05 PM".into())
        );
        old.state = State::Offline;
        assert_eq!(
            health(&old, &now(), true),
            Health::Gone("Offline since 1:05 PM".into())
        );
        let events = summary().calendar.unwrap();
        let before = Utc.with_ymd_and_hms(2026, 12, 21, 9, 0, 0).unwrap();
        let coming = super::coming(&events, &before, true).unwrap();
        assert_eq!(coming.rows[0].when, "Tue 6:00 PM");
    }

    #[test]
    fn a_service_that_does_not_answer_is_asked_less_and_less_often() {
        assert_eq!(longer(RETRY), 2 * RETRY);
        assert_eq!(longer(LONGEST_RETRY), LONGEST_RETRY);
    }

    #[test]
    fn nothing_private_comes_from_the_wall() {
        assert_eq!(private(&snapshot(State::Ok)), Private::default());
    }

    #[test]
    fn an_amount_is_grouped_and_has_no_currency() {
        assert_eq!(amount(1234.5), "1,234.50");
        assert_eq!(amount(2_000_000.0), "2,000,000.00");
        assert_eq!(amount(-12.0), "-12.00");
        assert_eq!(amount(-0.001), "0.00");
        assert_eq!(MASK.chars().count(), 6);
    }

    /// `over` at `alpha` on `under`.
    fn mixed(over: &str, under: &str, alpha: f64) -> String {
        let channel = |hex: &str, at: usize| {
            f64::from(u8::from_str_radix(&hex[1 + 2 * at..3 + 2 * at], 16).unwrap())
        };
        let mix: Vec<String> = (0..3)
            .map(|at| channel(over, at) * alpha + channel(under, at) * (1.0 - alpha))
            .map(|value| format!("{:02X}", value.round() as u8))
            .collect();
        format!("#{}", mix.concat())
    }

    /// The theme's own test holds the Island's colours on a tile; these are the grounds only this page has.
    #[test]
    fn text_reads_on_a_hovered_tile_and_under_the_glow() {
        use autark_common::theme::{Palette, contrast_ratio};

        let looks = [
            Palette::linen(false, "sage", false),
            Palette::frost(false, "blue", false, true),
        ];
        for palette in looks {
            let tokens = palette.tokens();
            let token = |name: &str| {
                tokens
                    .iter()
                    .find(|(token, _)| *token == name)
                    .unwrap_or_else(|| panic!("no {name}"))
                    .1
            };
            let tile = token("island_manor_tile");
            // Hovered (the money tile), and under the middle of the calendar's glow.
            for ground in [
                mixed("#FFFFFF", tile, 0.16),
                mixed(token("island_cat_calendar"), tile, 0.20),
            ] {
                for text in [
                    "island_manor_text",
                    "island_manor_text2",
                    "island_manor_time",
                ] {
                    let ratio = contrast_ratio(token(text), &ground);
                    assert!(ratio >= 4.5, "{text} on {ground}: {ratio:.2}");
                }
            }
        }
    }

    /// Every colour the stylesheet names is one of the Island's: the theme's light values are unreadable on black.
    #[test]
    fn the_stylesheet_names_only_the_islands_colours() {
        let css = include_str!("manor.css");
        for (selector, body) in crate::frost::rules(css) {
            for (at, _) in body.match_indices('@') {
                assert!(
                    body[at + 1..].starts_with("island_"),
                    "`{selector}`: {body}"
                );
            }
            assert!(
                !body.contains("animation") && !body.contains("transition"),
                "`{selector}` moves"
            );
        }
    }

    /// What every label under `tile` says.
    fn labels_of(tile: &gtk::Box) -> Vec<String> {
        fn walk(widget: &gtk::Widget, found: &mut Vec<String>) {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                found.push(label.text().to_string());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                walk(&widget, found);
                child = widget.next_sibling();
            }
        }
        let mut found = Vec::new();
        walk(tile.upcast_ref(), &mut found);
        found
    }

    /// The labels under `widget` with the class `class`.
    fn labels(widget: &gtk::Widget, class: &str) -> Vec<gtk::Label> {
        let mut found = Vec::new();
        if let Some(label) = widget.downcast_ref::<gtk::Label>()
            && label.has_css_class(class)
        {
            found.push(label.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            found.extend(labels(&widget, class));
            child = widget.next_sibling();
        }
        found
    }

    /// The tiles fit the card at the design's size, whatever their words are, and the money is masked again each time
    /// the page is shown. It makes widgets: run it on a private Broadway display, as the Island's `speak` test says.
    #[test]
    #[ignore = "needs GDK_BACKEND=broadway"]
    fn the_page_fits_its_card_and_money_is_masked_at_every_open() {
        assert_eq!(
            std::env::var("GDK_BACKEND").as_deref(),
            Ok("broadway"),
            "this test makes widgets: run it on a private Broadway display"
        );
        gtk::init().expect("a Broadway display (gtk4-broadwayd, BROADWAY_DISPLAY)");
        let page = Page::new();
        assert!(!page.available(), "nothing without an account");
        assert!(page.no_money.is_visible() && !page.money.button.is_visible());
        fill(&page);
        let size = |page: &Page| {
            let width = page.widget.measure(gtk::Orientation::Horizontal, -1).1;
            let height = page.widget.measure(gtk::Orientation::Vertical, width).1;
            (width, height)
        };
        assert_eq!(size(&page), (512, 388), "with every figure");
        for state in [State::Stale, State::Offline, State::Locked] {
            page.draw_view(&view(&snapshot(state), &now(), false));
            assert_eq!(size(&page), (512, 388), "{state:?}");
        }
        // A plug that has not reported for an hour, under a fresh wall.
        page.draw_view(&view(&plug_read(State::Ok, 3600), &now(), true));
        assert_eq!(size(&page), (512, 388), "an old plug reading");
        let said = labels_of(&page.power);
        assert!(
            said.contains(&"as of 1:05 PM · peak 180 W".to_owned()),
            "{said:?}"
        );
        let spoken = speak::tree::name_of(&page.power).unwrap();
        assert_eq!(
            spoken,
            "Fridge power, 90 watts, peak 180 watts, as of 1:05 PM"
        );

        // A wall that is old: the same line, and its words.
        page.draw_view(&view(&snapshot(State::Stale), &now(), true));
        let said = labels_of(&page.power);
        assert!(
            said.contains(&"as of 2:04 PM · peak 180 W".to_owned()),
            "{said:?}"
        );
        let spoken = speak::tree::name_of(&page.power).unwrap();
        assert_eq!(
            spoken,
            "Fridge power, 90 watts, peak 180 watts, as of 2:04 PM"
        );

        // An offline Alfred tile has no count beside it.
        page.draw_view(&view(&snapshot(State::Offline), &now(), false));
        assert!(labels(page.asks.upcast_ref(), "manor-badge").is_empty());

        // A hidden page keeps what it is told and draws none of it; the Island hears only of it coming or going.
        let heard = Rc::new(Cell::new(0));
        page.on_event(Rc::new({
            let heard = heard.clone();
            move |_| heard.set(heard.get() + 1)
        }));
        page.take(Some(snapshot(State::Ok)));
        assert!(page.available());
        assert_eq!(heard.get(), 1, "it came");
        page.take(Some(snapshot(State::Offline)));
        assert_eq!(heard.get(), 1);
        page.take(None);
        assert_eq!(heard.get(), 2, "it went");
        page.take(Some(snapshot(State::Ok)));
        assert_eq!(heard.get(), 3);
        // Made-up money again: a snapshot taken in has none.
        fill(&page);
        assert_eq!(page.money.figure.text(), MASK);
        for _ in 0..2 {
            page.set_active(true);
            assert_eq!(page.money.figure.text(), MASK, "masked at every open");
            assert_eq!(
                speak::tree::name_of(&page.money.button).as_deref(),
                Some("Money, hidden")
            );
            page.money.button.emit_clicked();
            assert_eq!(page.money.figure.text(), "1,234.50");
            assert_eq!(
                speak::tree::name_of(&page.money.button).as_deref(),
                Some("Money, 1,234.50 left of 2,000.00")
            );
            page.set_active(false);
            assert_eq!(page.money.figure.text(), MASK);
        }
        let mut gone = snapshot(State::Unconfigured);
        gone.summary = None;
        *page.snapshot.borrow_mut() = Some(gone);
        assert!(!page.available(), "nothing without an account");

        // The 12-hour clock at 130% text: the next event's time and the later ones' are shown whole.
        let big = autark_common::theme::Theme {
            text_size: 130,
            ..Default::default()
        };
        let css = gtk::CssProvider::new();
        css.load_from_string(&autark_common::theme::adjust(
            include_str!("manor.css"),
            &big,
        ));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
        // Noon, and the widest digits there are: tomorrow's event, then two on a Wednesday.
        let events = |first: &str, second: &str, third: &str| {
            let mut held = snapshot(State::Ok);
            held.summary = Some(
                Summary::from_wall(&format!(
                    r#"{{"at":1,"calendar":[{{"date":"2026-12-23","time":"{first}","title":"Lunch"}},
                        {{"date":"2026-12-30","time":"{second}","title":"Dentist"}},
                        {{"date":"2026-12-30","time":"{third}","title":"Flight"}}]}}"#
                ))
                .unwrap(),
            );
            view(&held, &now(), true)
        };
        // Drawn before the window is shown: with no browser on the display no later frame lays it out.
        page.draw_view(&events("12:30", "12:30", "22:45"));
        let window = gtk::Window::new();
        window.set_child(Some(&page.widget));
        window.present();
        let context = glib::MainContext::default();
        for (first, second, third) in [("12:30", "12:30", "22:45"), ("10:00", "10:00", "23:00")] {
            page.draw_view(&events(first, second, third));
            window.set_visible(false);
            window.present();
            let until = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < until {
                context.iteration(false);
            }
            let shown = size(&page);
            eprintln!("at 130%: {shown:?}");
            assert_eq!(shown.0, 512, "no wider");
            for class in ["manor-hero", "manor-unit", "manor-time"] {
                for label in labels(page.coming.upcast_ref(), class) {
                    let need = label
                        .create_pango_layout(Some(&label.text()))
                        .pixel_size()
                        .0;
                    eprintln!("{class} {:?}: {} of {}", label.text(), label.width(), need);
                    assert!(label.width() > 0, "laid out");
                    assert!(!label.layout().is_ellipsized(), "{:?}", label.text());
                }
            }
        }
        page.draw_view(&view(&plug_read(State::Ok, 3600), &now(), true));
        assert_eq!(size(&page).0, 512, "no wider with an old plug reading");
    }
}
