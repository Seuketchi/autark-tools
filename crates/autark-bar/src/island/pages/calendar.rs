//! The Calendar page: a month grid on the left with up to three colour dots on each day, and on the right the agenda from
//! the selected day on, grouped by day, each event with its calendar's colour bar, a "Now" or "Next" tag, the time and the
//! place. Previous, Today and next are in the top row; a click on an event opens `autark-calendar`.
//!
//! The events come from `org.autark.Calendar1`, which `autark-calendar --service` serves with no window and the session
//! bus starts when it is first called. The bar does no network and keeps no copy on disk: the service reads the accounts'
//! calendars (what the Calendar app does) and the page asks it, once when it opens, again when the month changes and when
//! the service says `EventsChanged` or `CalendarsChanged`. With the page closed it holds no proxy, no signal match and no
//! timer, unless the countdown is on.
//!
//! The countdown (`island-calendar.toml`, `countdown_minutes`, off at 0) is a sign in the closed Island: the event that
//! starts within the lead time, or the one that ends within the hour. Its text is fixed ("Standup · 10:30"), so nothing
//! ticks: one one-shot timer waits for the next edge (the lead time before a start, the start, an hour before the end,
//! the end, or midnight, when the day is read again), and none is armed while the countdown is off or there is no event.
//! Reading today and tomorrow is the one thing the page does while it is closed, and only with the countdown on.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, Weekday};
use futures_util::StreamExt;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use serde::Deserialize;

use super::{LiveSign, ModulePage, PageEvent};

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    let (week, lead) = settings();
    Some(Page::new(week, lead))
}

/// The first day of the week (`calendar.toml`) and the countdown's lead time in minutes (`island-calendar.toml`).
fn settings() -> (Weekday, u32) {
    let calendar: CalendarToml = autark_common::config::load("calendar");
    let island: IslandToml = autark_common::config::load("island-calendar");
    (week_start(&calendar.week_start), island.countdown_minutes)
}

/// What the countdown does when the settings are read again.
#[derive(Debug, PartialEq, Eq)]
enum Countdown {
    /// The lead time is the same.
    Same,
    /// It is 0 now: the timer and the events are let go.
    Off,
    /// It is another lead time, or on: the events are read and the timer armed for it.
    Rearm,
}

/// What reading the settings again does to the page.
#[derive(Debug, PartialEq, Eq)]
struct Reload {
    /// The grid is drawn again (another first day of the week).
    draw: bool,
    countdown: Countdown,
}

/// What changes from `(week start, lead minutes)` before to after.
fn reload_plan(before: (Weekday, u32), after: (Weekday, u32)) -> Reload {
    Reload {
        draw: before.0 != after.0,
        countdown: match (before.1 == after.1, after.1) {
            (true, _) => Countdown::Same,
            (false, 0) => Countdown::Off,
            (false, _) => Countdown::Rearm,
        },
    }
}

/// `calendar.toml` as the Calendar app keeps it: only the first day of the week matters here.
#[derive(Deserialize, Default)]
#[serde(default)]
struct CalendarToml {
    week_start: String,
}

/// `island-calendar.toml`: every field is optional.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct IslandToml {
    /// How many minutes before an event starts the closed Island counts down to it; 0 (the default) is no countdown.
    countdown_minutes: u32,
}

// ---------------------------------------------------------------------------------------------------------------------
// The model: what the service says, and what the grid and the agenda make of it. No widgets.

/// `monday` (the default), `sunday` or `saturday`, as the Calendar app reads it.
pub fn week_start(name: &str) -> Weekday {
    match name.to_ascii_lowercase().as_str() {
        "sunday" | "sun" => Weekday::Sun,
        "saturday" | "sat" => Weekday::Sat,
        _ => Weekday::Mon,
    }
}

/// The 42 days (six weeks) that fill a month's grid, starting on `week_start`.
pub fn month_cells(year: i32, month: u32, week_start: Weekday) -> Vec<NaiveDate> {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or_default();
    let back = (7 + first.weekday().num_days_from_monday() - week_start.num_days_from_monday()) % 7;
    let start = first - Duration::days(i64::from(back));
    (0..42).map(|n| start + Duration::days(n)).collect()
}

/// The month `delta` months from `(year, month)`.
pub fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = year * 12 + month as i32 - 1 + delta;
    (total.div_euclid(12), total.rem_euclid(12) as u32 + 1)
}

/// One event on one day, as `Agenda` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// The day it is listed under (an event of several days is listed under each).
    pub day: NaiveDate,
    pub title: String,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub all_day: bool,
    pub place: String,
    pub calendar: String,
    /// `#rrggbb`, or empty.
    pub color: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Raw {
    title: String,
    start: String,
    end: String,
    all_day: bool,
    place: String,
    calendar: String,
    color: String,
    day: String,
}

fn stamp(text: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M").ok()
}

/// The events of an `Agenda` answer, in the order given. An entry that cannot be read is left out.
pub fn parse(json: &str) -> Result<Vec<Event>, String> {
    let raw: Vec<Raw> = serde_json::from_str(json).map_err(|err| err.to_string())?;
    Ok(raw
        .into_iter()
        .filter_map(|raw| {
            let start = stamp(&raw.start)?;
            Some(Event {
                day: NaiveDate::parse_from_str(&raw.day, "%Y-%m-%d").unwrap_or(start.date()),
                end: stamp(&raw.end).filter(|end| *end >= start).unwrap_or(start),
                start,
                title: raw.title,
                all_day: raw.all_day,
                place: raw.place,
                calendar: raw.calendar,
                color: raw.color,
            })
        })
        .collect())
}

/// The events by day; on a day the all-day ones come first, then by start time, then by title.
pub fn by_day(events: Vec<Event>) -> BTreeMap<NaiveDate, Vec<Event>> {
    let mut days: BTreeMap<NaiveDate, Vec<Event>> = BTreeMap::new();
    for event in events {
        days.entry(event.day).or_default().push(event);
    }
    for list in days.values_mut() {
        list.sort_by(|a, b| {
            b.all_day
                .cmp(&a.all_day)
                .then(a.start.cmp(&b.start))
                .then(a.title.cmp(&b.title))
        });
    }
    days
}

/// How many dots a day shows.
pub const DOTS: usize = 3;

/// The colours of a day's dots: each calendar's once, in the order of the day, at most [`DOTS`].
pub fn dots(events: &[Event]) -> Vec<String> {
    let mut colours: Vec<String> = Vec::new();
    for event in events {
        let colour = if event.color.is_empty() {
            "#9a9996"
        } else {
            &event.color
        };
        if colours.len() < DOTS && !colours.iter().any(|seen| seen == colour) {
            colours.push(colour.to_owned());
        }
    }
    colours
}

/// What an event is, next to the clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    Now,
    Next,
}

impl Tag {
    pub fn text(self) -> &'static str {
        match self {
            Tag::Now => "Now",
            Tag::Next => "Next",
        }
    }
}

/// Where the next event is, by day and place in it: the first timed event that has not started. An all-day event is
/// neither now nor next.
pub fn next_of(
    days: &BTreeMap<NaiveDate, Vec<Event>>,
    now: NaiveDateTime,
) -> Option<(NaiveDate, usize)> {
    days.iter().find_map(|(day, list)| {
        list.iter()
            .position(|event| !event.all_day && event.start > now)
            .map(|place| (*day, place))
    })
}

/// "Now" while a timed event runs, "Next" for the one `next_of` found.
pub fn tag(event: &Event, is_next: bool, now: NaiveDateTime) -> Option<Tag> {
    if event.all_day {
        None
    } else if event.start <= now && now < event.end {
        Some(Tag::Now)
    } else if is_next {
        Some(Tag::Next)
    } else {
        None
    }
}

/// When an event is, as the card says it, on `day`.
pub fn when(event: &Event, day: NaiveDate) -> String {
    let clock = |at: NaiveDateTime| at.format("%H:%M").to_string();
    if event.all_day {
        return "All day".to_owned();
    }
    let (starts, ends) = (event.start.date() == day, event.end.date() == day);
    match (starts, ends) {
        (true, true) => format!("{} – {}", clock(event.start), clock(event.end)),
        (true, false) => format!("from {}", clock(event.start)),
        (false, true) => format!("until {}", clock(event.end)),
        (false, false) => "All day".to_owned(),
    }
}

/// The heading of a day in the agenda.
pub fn day_title(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "Today".to_owned(),
        1 => "Tomorrow".to_owned(),
        _ => day.format("%a %-d %b").to_string(),
    }
}

/// The month and year over the grid.
pub fn month_title(year: i32, month: u32) -> String {
    NaiveDate::from_ymd_opt(year, month, 1)
        .unwrap_or_default()
        .format("%B %Y")
        .to_string()
}

/// How long before its end a running event is counted down to.
const LAST: Duration = Duration::hours(1);

/// What the closed Island says: the event that starts within `lead_minutes`, else the one that ends within the last hour.
/// `events` are in any order and may list an event under several days. `None` with the countdown off (0 minutes).
pub fn countdown(events: &[Event], now: NaiveDateTime, lead_minutes: u32) -> Option<String> {
    if lead_minutes == 0 {
        return None;
    }
    let lead = Duration::minutes(i64::from(lead_minutes));
    let timed = || events.iter().filter(|event| !event.all_day);
    let soonest = timed()
        .filter(|event| event.start > now && event.start - lead <= now)
        .min_by_key(|event| event.start);
    if let Some(event) = soonest {
        return Some(format!("{} · {}", event.title, event.start.format("%H:%M")));
    }
    let ending = timed()
        .filter(|event| event.start <= now && now < event.end && event.end - LAST <= now)
        .min_by_key(|event| event.end);
    ending.map(|event| format!("{} · ends {}", event.title, event.end.format("%H:%M")))
}

/// The first moment after `now` when what `countdown` says can change: the lead time before a start, the start, an hour
/// before the end, the end, or the next midnight (when the day is read again). Always there, so the timer is one at a time.
pub fn next_edge(events: &[Event], now: NaiveDateTime, lead_minutes: u32) -> NaiveDateTime {
    let lead = Duration::minutes(i64::from(lead_minutes));
    let midnight = (now.date() + Duration::days(1)).and_time(chrono::NaiveTime::MIN);
    events
        .iter()
        .filter(|event| !event.all_day)
        .flat_map(|event| [event.start - lead, event.start, event.end - LAST, event.end])
        .filter(|edge| *edge > now)
        .fold(midnight, NaiveDateTime::min)
}

// ---------------------------------------------------------------------------------------------------------------------
// The bus.

#[zbus::proxy(
    interface = "org.autark.Calendar1",
    default_service = "org.autark.Calendar1",
    default_path = "/org/autark/Calendar1"
)]
trait Calendar1 {
    fn agenda(&self, from: &str, days: u32) -> zbus::Result<String>;

    #[zbus(signal)]
    fn events_changed();

    #[zbus(signal)]
    fn calendars_changed();
}

/// Reads `days` days from `from` from the service (which the bus starts if it is not running).
async fn read(
    proxy: &Calendar1Proxy<'static>,
    from: NaiveDate,
    days: u32,
) -> Result<Vec<Event>, String> {
    let json = proxy
        .agenda(&from.format("%Y-%m-%d").to_string(), days)
        .await
        .map_err(|err| match err {
            zbus::Error::MethodError(_, Some(why), _) => why,
            other => other.to_string(),
        })?;
    parse(&json)
}

async fn connect() -> Result<Calendar1Proxy<'static>, String> {
    let connection = zbus::Connection::session()
        .await
        .map_err(|err| err.to_string())?;
    Calendar1Proxy::new(&connection)
        .await
        .map_err(|err| err.to_string())
}

// ---------------------------------------------------------------------------------------------------------------------
// The widgets.

type Tell = Rc<dyn Fn(PageEvent)>;

/// One day of the grid.
struct Day {
    button: gtk::Button,
    number: gtk::Label,
    dots: Rc<RefCell<Vec<gdk::RGBA>>>,
    area: gtk::DrawingArea,
    date: Cell<NaiveDate>,
}

fn colour(text: &str) -> gdk::RGBA {
    gdk::RGBA::parse(text).unwrap_or_else(|_| gdk::RGBA::new(0.6, 0.6, 0.6, 1.0))
}

/// A bar of one colour.
fn bar(rgba: gdk::RGBA, width: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(width);
    area.set_vexpand(true);
    area.set_draw_func(move |_, cr, w, h| {
        cr.set_source_rgba(
            f64::from(rgba.red()),
            f64::from(rgba.green()),
            f64::from(rgba.blue()),
            1.0,
        );
        cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
        let _ = cr.fill();
    });
    area
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for class in classes {
        l.add_css_class(class);
    }
    l
}

struct Page {
    widget: gtk::Box,
    /// The top row's widgets: the month, and previous, Today and next.
    top: gtk::Box,
    month_label: gtk::Label,
    weekdays: Vec<gtk::Label>,
    days: Vec<Rc<Day>>,
    agenda: gtk::Box,
    status: gtk::Label,
    scroller: gtk::ScrolledWindow,
    week_start: Cell<Weekday>,
    /// The countdown's lead time in minutes; 0 is off.
    lead: Cell<u32>,
    month: Cell<(i32, u32)>,
    selected: Cell<NaiveDate>,
    /// The events of the grid's 42 days.
    shown: RefCell<BTreeMap<NaiveDate, Vec<Event>>>,
    /// What the countdown looks at: the events of today and tomorrow, when it is on.
    soon: RefCell<Vec<Event>>,
    /// The day `soon` was read for.
    soon_day: Cell<Option<NaiveDate>>,
    /// Counts the reads the grid starts, so that an old answer arriving late is dropped.
    generation: Cell<u64>,
    proxy: RefCell<Option<Calendar1Proxy<'static>>>,
    follower: RefCell<Option<glib::JoinHandle<()>>>,
    /// The countdown's timer: one at a time, one-shot.
    timer: RefCell<Option<glib::SourceId>>,
    on_event: RefCell<Option<Tell>>,
    active: Cell<bool>,
    me: std::rc::Weak<Page>,
}

impl Page {
    fn new(week_start: Weekday, lead: u32) -> Rc<Page> {
        autark_common::theme::install(include_str!("calendar.css"));
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        widget.add_css_class("island-calendar");

        // The top row: the month, previous, Today, next.
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let month_label = label("", &["island-title"]);
        month_label.set_margin_end(6);
        let nav = |text: &str| {
            let b = gtk::Button::with_label(text);
            b.add_css_class("island-quick");
            b.add_css_class("island-cal-nav");
            b.set_focusable(false);
            b
        };
        let (previous, today, next) = (nav("‹"), nav("Today"), nav("›"));
        previous.set_tooltip_text(Some("Previous month"));
        next.set_tooltip_text(Some("Next month"));
        for w in [
            month_label.upcast_ref::<gtk::Widget>(),
            previous.upcast_ref(),
            today.upcast_ref(),
            next.upcast_ref(),
        ] {
            top.append(w);
        }

        // The month: the weekdays, then six weeks.
        let grid = gtk::Grid::new();
        grid.set_column_homogeneous(true);
        grid.set_row_spacing(1);
        grid.set_column_spacing(1);
        let weekdays: Vec<gtk::Label> = (0..7)
            .map(|column| {
                let l = label("", &["island-cal-weekday"]);
                l.set_xalign(0.5);
                grid.attach(&l, column, 0, 1, 1);
                l
            })
            .collect();
        let days: Vec<Rc<Day>> = (0..42)
            .map(|n| {
                let button = gtk::Button::new();
                button.add_css_class("island-cal-day");
                button.set_focusable(false);
                let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
                let number = label("", &["island-cal-number"]);
                number.set_xalign(0.5);
                let dots: Rc<RefCell<Vec<gdk::RGBA>>> = Rc::default();
                let area = gtk::DrawingArea::new();
                area.set_content_height(6);
                area.set_content_width(26);
                area.set_draw_func({
                    let dots = dots.clone();
                    move |_, cr, w, h| {
                        let dots = dots.borrow();
                        let width = dots.len() as f64 * 6.0 - 2.0;
                        let mut x = (f64::from(w) - width) / 2.0 + 2.0;
                        for rgba in dots.iter() {
                            cr.set_source_rgba(
                                f64::from(rgba.red()),
                                f64::from(rgba.green()),
                                f64::from(rgba.blue()),
                                1.0,
                            );
                            cr.arc(x, f64::from(h) / 2.0, 2.0, 0.0, std::f64::consts::TAU);
                            let _ = cr.fill();
                            x += 6.0;
                        }
                    }
                });
                inside.append(&number);
                inside.append(&area);
                button.set_child(Some(&inside));
                grid.attach(&button, n % 7, 1 + n / 7, 1, 1);
                Rc::new(Day {
                    button,
                    number,
                    dots,
                    area,
                    date: Cell::new(NaiveDate::default()),
                })
            })
            .collect();
        let left = gtk::Box::new(gtk::Orientation::Vertical, 2);
        left.set_size_request(238, -1);
        left.append(&grid);

        // The agenda: a column that scrolls, so that the page is as tall as the month.
        let agenda = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let status = label("", &["island-caption"]);
        status.set_wrap(true);
        status.set_visible(false);
        let right = gtk::Box::new(gtk::Orientation::Vertical, 4);
        right.append(&status);
        right.append(&agenda);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_propagate_natural_height(false);
        scroller.set_min_content_height(AGENDA_HEIGHT);
        scroller.set_max_content_height(AGENDA_HEIGHT);
        scroller.set_hexpand(true);
        scroller.set_child(Some(&right));
        widget.append(&left);
        widget.append(&scroller);

        let today_date = Local::now().date_naive();
        let page = Rc::new_cyclic(|me| Page {
            me: me.clone(),
            widget,
            top,
            month_label,
            weekdays,
            days,
            agenda,
            status,
            scroller,
            week_start: Cell::new(week_start),
            lead: Cell::new(lead),
            month: Cell::new((today_date.year(), today_date.month())),
            selected: Cell::new(today_date),
            shown: RefCell::default(),
            soon: RefCell::default(),
            soon_day: Cell::new(None),
            generation: Cell::new(0),
            proxy: RefCell::default(),
            follower: RefCell::default(),
            timer: RefCell::default(),
            on_event: RefCell::default(),
            active: Cell::new(false),
        });

        for (button, go) in [(&previous, -1), (&next, 1)] {
            button.connect_clicked({
                let page = Rc::downgrade(&page);
                move |_| {
                    if let Some(page) = page.upgrade() {
                        page.shift(go);
                    }
                }
            });
        }
        today.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.go_today();
                }
            }
        });
        for day in &page.days {
            day.button.connect_clicked({
                let page = Rc::downgrade(&page);
                let day = day.clone();
                move |_| {
                    if let Some(page) = page.upgrade() {
                        page.select(day.date.get());
                    }
                }
            });
        }
        page.render();
        // With the countdown on, today and tomorrow are read now, so that the sign is there with the page closed.
        if lead > 0 {
            page.read_soon();
        }
        page
    }

    fn tell(&self, event: PageEvent) {
        let f = self.on_event.borrow().clone();
        if let Some(f) = f {
            f(event);
        }
    }

    // ---- what is shown ------------------------------------------------------------------------------------------

    fn cells(&self) -> Vec<NaiveDate> {
        let (year, month) = self.month.get();
        month_cells(year, month, self.week_start.get())
    }

    /// Sets the title, the weekdays, the day cells and the agenda from what is known.
    fn render(&self) {
        let (year, month) = self.month.get();
        self.month_label.set_text(&month_title(year, month));
        for (i, l) in self.weekdays.iter().enumerate() {
            let day = Weekday::try_from(
                ((self.week_start.get().num_days_from_monday() as usize + i) % 7) as u8,
            )
            .unwrap_or(Weekday::Mon);
            let name = day.to_string();
            l.set_text(&name[..2]);
        }
        let today = Local::now().date_naive();
        let selected = self.selected.get();
        let shown = self.shown.borrow();
        for (day, date) in self.days.iter().zip(self.cells()) {
            day.date.set(date);
            day.number.set_text(&date.day().to_string());
            for (class, on) in [
                ("today", date == today),
                ("selected", date == selected),
                ("other", date.month() != month),
            ] {
                if on {
                    day.button.add_css_class(class);
                } else {
                    day.button.remove_css_class(class);
                }
            }
            *day.dots.borrow_mut() = shown
                .get(&date)
                .map(|events| dots(events).iter().map(|c| colour(c)).collect())
                .unwrap_or_default();
            day.area.queue_draw();
        }
        drop(shown);
        self.render_agenda();
    }

    /// The agenda: the days from the selected one on that have events.
    fn render_agenda(&self) {
        while let Some(child) = self.agenda.first_child() {
            self.agenda.remove(&child);
        }
        let now = Local::now().naive_local();
        let today = now.date();
        let shown = self.shown.borrow();
        let next = next_of(&shown, now);
        let mut count = 0;
        for (date, events) in shown.range(self.selected.get()..) {
            if count >= AGENDA_MAX {
                break;
            }
            let heading = label(&day_title(*date, today), &["island-card-title"]);
            if count > 0 {
                heading.set_margin_top(4);
            }
            self.agenda.append(&heading);
            for (place, event) in events.iter().enumerate() {
                let is_next = next == Some((*date, place));
                self.agenda
                    .append(&self.card(event, *date, tag(event, is_next, now)));
                count += 1;
            }
        }
        if count == 0 && !self.status.is_visible() {
            self.agenda
                .append(&label("Nothing planned", &["island-caption"]));
        }
    }

    /// An event's card: the calendar's colour bar, the title and its tag, the time and the place.
    fn card(&self, event: &Event, day: NaiveDate, tag: Option<Tag>) -> gtk::Button {
        let button = gtk::Button::new();
        button.add_css_class("island-cal-event");
        button.set_focusable(false);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&bar(colour(&event.color), 4));
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_hexpand(true);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let title = label(&event.title, &["island-cal-title"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_hexpand(true);
        head.append(&title);
        if let Some(tag) = tag {
            let t = label(tag.text(), &["island-cal-tag"]);
            if tag == Tag::Now {
                t.add_css_class("now");
            }
            head.append(&t);
        }
        text.append(&head);
        let mut line = when(event, day);
        for part in [&event.place, &event.calendar] {
            if !part.is_empty() {
                line.push_str(" · ");
                line.push_str(part);
                break;
            }
        }
        let detail = label(&line, &["island-caption", "island-small"]);
        detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&detail);
        row.append(&text);
        button.set_child(Some(&row));
        button.connect_clicked({
            let page = self.me.clone();
            move |_| {
                // The Calendar app takes no day to open on yet, so it just opens.
                autark_common::launch::run_later("island", &["autark-calendar"]);
                if let Some(page) = page.upgrade() {
                    page.tell(PageEvent::Close);
                }
            }
        });
        button
    }

    fn say(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
        self.render_agenda();
        self.tell(PageEvent::Changed);
    }

    // ---- moving about -------------------------------------------------------------------------------------------

    fn select(&self, date: NaiveDate) {
        self.selected.set(date);
        let (year, month) = self.month.get();
        if (date.year(), date.month()) != (year, month) {
            self.month.set((date.year(), date.month()));
            self.load();
        }
        self.render();
        self.scroller.vadjustment().set_value(0.0);
    }

    /// A month on: the selected day is today if the month has it, else the first.
    fn shift(&self, delta: i32) {
        let (year, month) = self.month.get();
        let (year, month) = shift_month(year, month, delta);
        self.month.set((year, month));
        let today = Local::now().date_naive();
        self.selected
            .set(if (today.year(), today.month()) == (year, month) {
                today
            } else {
                NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(today)
            });
        self.load();
        self.render();
    }

    fn go_today(&self) {
        let today = Local::now().date_naive();
        let moved = self.month.get() != (today.year(), today.month());
        self.month.set((today.year(), today.month()));
        self.selected.set(today);
        if moved {
            self.load();
        }
        self.render();
        self.scroller.vadjustment().set_value(0.0);
    }

    // ---- reading ------------------------------------------------------------------------------------------------

    /// Reads the grid's 42 days again, and puts them up when they arrive (if the grid has not moved on since).
    fn load(&self) {
        if !self.active.get() {
            return;
        }
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.shown.borrow_mut().clear();
        self.say("Loading…");
        let weak = self.me.clone();
        glib::spawn_future_local(async move {
            let Some(page) = weak.upgrade() else { return };
            page.load_now(generation).await;
        });
    }

    async fn load_now(&self, generation: u64) {
        let proxy = match self.proxy().await {
            Ok(proxy) => proxy,
            Err(why) => return self.failed(generation, &why),
        };
        let cells = self.cells();
        let from = cells[0];
        match read(&proxy, from, cells.len() as u32).await {
            Ok(events) => {
                if generation != self.generation.get() || !self.active.get() {
                    return;
                }
                self.keep_soon(&events, from);
                *self.shown.borrow_mut() = by_day(events);
                self.say("");
                self.render();
            }
            Err(why) => self.failed(generation, &why),
        }
    }

    fn failed(&self, generation: u64, why: &str) {
        if generation != self.generation.get() || !self.active.get() {
            return;
        }
        eprintln!("island: calendar page: {why}");
        self.shown.borrow_mut().clear();
        self.say("The calendar is not available");
        self.render();
    }

    async fn proxy(&self) -> Result<Calendar1Proxy<'static>, String> {
        let known = self.proxy.borrow().clone();
        if let Some(proxy) = known {
            return Ok(proxy);
        }
        let proxy = connect().await?;
        *self.proxy.borrow_mut() = Some(proxy.clone());
        Ok(proxy)
    }

    // ---- the countdown ------------------------------------------------------------------------------------------

    /// Takes today and tomorrow from a read that began at `from`, if it covered them, for the countdown.
    fn keep_soon(&self, events: &[Event], from: NaiveDate) {
        if self.lead.get() == 0 {
            return;
        }
        let today = Local::now().date_naive();
        if from > today || today >= from + Duration::days(42) {
            return;
        }
        let last = today + Duration::days(1);
        *self.soon.borrow_mut() = events
            .iter()
            .filter(|event| event.day >= today && event.day <= last)
            .cloned()
            .collect();
        self.soon_day.set(Some(today));
        self.arm();
        self.tell(PageEvent::Changed);
    }

    /// Reads today and tomorrow for the countdown, with the page closed.
    fn read_soon(&self) {
        let weak = self.me.clone();
        glib::spawn_future_local(async move {
            let Some(page) = weak.upgrade() else { return };
            let today = Local::now().date_naive();
            let events = match page.proxy().await {
                Ok(proxy) => read(&proxy, today, 2).await,
                Err(why) => Err(why),
            };
            // A page that is closed again lets go of the proxy it made for this.
            if !page.active.get() {
                page.proxy.borrow_mut().take();
            }
            match events {
                Ok(events) => page.keep_soon(&events, today),
                Err(why) => eprintln!("island: calendar page: countdown: {why}"),
            }
        });
    }

    /// Arms the one timer for the next edge, in place of any that is waiting.
    fn arm(&self) {
        if let Some(old) = self.timer.borrow_mut().take() {
            old.remove();
        }
        if self.lead.get() == 0 {
            return;
        }
        let now = Local::now().naive_local();
        let edge = next_edge(&self.soon.borrow(), now, self.lead.get());
        let secs = (edge - now).num_seconds().clamp(1, 24 * 3600) as u32;
        let weak = self.me.clone();
        let id = glib::timeout_add_seconds_local_once(secs, move || {
            let Some(page) = weak.upgrade() else { return };
            // It has fired, so it is not there to remove.
            page.timer.borrow_mut().take();
            page.edge();
        });
        *self.timer.borrow_mut() = Some(id);
    }

    /// An edge came: the sign may be different, and at midnight the day is read again.
    fn edge(&self) {
        self.tell(PageEvent::Changed);
        if self.soon_day.get() != Some(Local::now().date_naive()) {
            self.read_soon();
        } else {
            self.arm();
        }
    }
}

/// How tall the agenda is, to fit the month beside it.
const AGENDA_HEIGHT: i32 = 196;

/// How many events the agenda lists.
const AGENDA_MAX: usize = 24;

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if !active {
            if let Some(follower) = self.follower.borrow_mut().take() {
                follower.abort();
            }
            self.generation.set(self.generation.get() + 1);
            self.proxy.borrow_mut().take();
            self.shown.borrow_mut().clear();
            return;
        }
        let today = Local::now().date_naive();
        self.month.set((today.year(), today.month()));
        self.selected.set(today);
        self.render();
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.say("Loading…");
        let weak = self.me.clone();
        *self.follower.borrow_mut() = Some(glib::spawn_future_local(async move {
            let Some(page) = weak.upgrade() else { return };
            // The first read starts the service if the bus has to; the signals are heard after it.
            page.load_now(generation).await;
            let Ok(proxy) = page.proxy().await else {
                return;
            };
            drop(page);
            let (Ok(events), Ok(calendars)) = (
                proxy.receive_events_changed().await,
                proxy.receive_calendars_changed().await,
            ) else {
                return;
            };
            let mut heard = Box::pin(futures_util::stream::select(
                events.map(|_| ()),
                calendars.map(|_| ()),
            ));
            while heard.next().await.is_some() {
                let Some(page) = weak.upgrade() else { return };
                page.load();
            }
        }));
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.on_event.borrow_mut() = Some(f);
    }

    fn title_extra(&self) -> Option<gtk::Widget> {
        Some(self.top.clone().upcast())
    }

    /// The arrows move the selected day, Page Up and Page Down the month.
    fn key(&self, key: gdk::Key, _mods: gdk::ModifierType) -> bool {
        let days = |n: i64| self.select(self.selected.get() + Duration::days(n));
        match key {
            gdk::Key::Left => days(-1),
            gdk::Key::Right => days(1),
            gdk::Key::Up => days(-7),
            gdk::Key::Down => days(7),
            gdk::Key::Page_Up => self.shift(-1),
            gdk::Key::Page_Down => self.shift(1),
            _ => return false,
        }
        true
    }

    fn reload(&self) {
        let (week, lead) = settings();
        let plan = reload_plan((self.week_start.get(), self.lead.get()), (week, lead));
        self.week_start.set(week);
        self.lead.set(lead);
        if plan.draw {
            self.render();
        }
        match plan.countdown {
            Countdown::Same => {}
            Countdown::Off => {
                // The countdown is off: nothing is armed and the sign goes.
                self.soon.borrow_mut().clear();
                self.soon_day.set(None);
                if let Some(old) = self.timer.borrow_mut().take() {
                    old.remove();
                }
                self.tell(PageEvent::Changed);
            }
            // On, or another lead time: the events are read again, which arms the timer and tells the Island.
            Countdown::Rearm => self.read_soon(),
        }
    }

    fn live(&self) -> Option<LiveSign> {
        let text = countdown(
            &self.soon.borrow(),
            Local::now().naive_local(),
            self.lead.get(),
        )?;
        Some(LiveSign {
            icon: "lucide-calendar-symbolic",
            text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn at(d: u32, h: u32, m: u32) -> NaiveDateTime {
        date(2026, 11, d).and_hms_opt(h, m, 0).unwrap()
    }

    fn event(title: &str, start: NaiveDateTime, end: NaiveDateTime, colour: &str) -> Event {
        Event {
            day: start.date(),
            title: title.into(),
            start,
            end,
            all_day: false,
            place: String::new(),
            calendar: "Work".into(),
            color: colour.into(),
        }
    }

    #[test]
    fn reading_the_settings_again_draws_for_a_new_week_start_and_rearms_or_clears_the_countdown() {
        use Weekday::{Mon, Sun};
        let same = reload_plan((Mon, 15), (Mon, 15));
        assert_eq!((same.draw, same.countdown), (false, Countdown::Same));
        // The first day of the week changes the grid and nothing of the countdown.
        let week = reload_plan((Mon, 15), (Sun, 15));
        assert_eq!((week.draw, week.countdown), (true, Countdown::Same));
        // 0 clears the timer, whatever it was; any other lead time (from off too) arms again.
        assert_eq!(reload_plan((Mon, 15), (Mon, 0)).countdown, Countdown::Off);
        assert_eq!(reload_plan((Mon, 0), (Mon, 30)).countdown, Countdown::Rearm);
        assert_eq!(
            reload_plan((Mon, 15), (Mon, 30)).countdown,
            Countdown::Rearm
        );
        assert_eq!(reload_plan((Mon, 0), (Mon, 0)).countdown, Countdown::Same);
    }

    #[test]
    fn the_grid_is_42_days_from_the_week_start() {
        // 1 November 2026 is a Sunday.
        for (start, first) in [
            (Weekday::Mon, date(2026, 10, 26)),
            (Weekday::Sun, date(2026, 11, 1)),
            (Weekday::Sat, date(2026, 10, 31)),
        ] {
            let cells = month_cells(2026, 11, start);
            assert_eq!(cells.len(), 42);
            assert_eq!(cells[0], first);
            assert_eq!(cells[0].weekday(), start);
            assert_eq!(cells[41], first + Duration::days(41));
            assert!(cells.contains(&date(2026, 11, 30)));
        }
    }

    #[test]
    fn the_week_starts_as_the_calendar_app_reads_it() {
        assert_eq!(week_start(""), Weekday::Mon);
        assert_eq!(week_start("Monday"), Weekday::Mon);
        assert_eq!(week_start("SUNDAY"), Weekday::Sun);
        assert_eq!(week_start("sat"), Weekday::Sat);
        assert_eq!(week_start("friday"), Weekday::Mon);
    }

    #[test]
    fn months_shift_across_the_year() {
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
        assert_eq!(shift_month(2026, 11, 0), (2026, 11));
        assert_eq!(shift_month(2026, 3, -15), (2024, 12));
    }

    #[test]
    fn an_agenda_answer_is_read_and_what_cannot_be_is_left_out() {
        let json = r##"[
            {"title":"Standup","start":"2026-11-03T09:30","end":"2026-11-03T09:45","all_day":false,"place":"Room 4",
             "calendar":"Work","color":"#3584e4","day":"2026-11-03","event":"u1","resource":"r1"},
            {"title":"Broken","start":"soon","end":"later","day":"2026-11-03"},
            {"title":"Holiday","start":"2026-11-04T00:00","end":"2026-11-05T00:00","all_day":true,"day":"2026-11-04"}
        ]"##;
        let events = parse(json).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].title, "Standup");
        assert_eq!(events[0].day, date(2026, 11, 3));
        assert_eq!(events[0].start, at(3, 9, 30));
        assert_eq!(events[0].place, "Room 4");
        assert_eq!(events[0].color, "#3584e4");
        assert!(events[1].all_day);
        assert_eq!(events[1].color, "");
        assert!(parse("not json").is_err());
        assert_eq!(parse("[]").unwrap(), Vec::new());
    }

    #[test]
    fn events_group_by_day_with_all_day_first_then_by_time() {
        let mut holiday = event("Holiday", at(3, 0, 0), at(4, 0, 0), "");
        holiday.all_day = true;
        let late = event("Late", at(3, 18, 0), at(3, 19, 0), "");
        let early = event("Early", at(3, 8, 0), at(3, 9, 0), "");
        let other = event("Other day", at(5, 12, 0), at(5, 13, 0), "");
        let days = by_day(vec![late, other, early, holiday]);
        assert_eq!(
            days.keys().copied().collect::<Vec<_>>(),
            [date(2026, 11, 3), date(2026, 11, 5)]
        );
        let titles: Vec<&str> = days[&date(2026, 11, 3)]
            .iter()
            .map(|e| e.title.as_str())
            .collect();
        assert_eq!(titles, ["Holiday", "Early", "Late"]);
    }

    #[test]
    fn a_day_shows_each_calendars_colour_once_and_at_most_three() {
        let colours = |list: &[&str]| -> Vec<Event> {
            list.iter()
                .map(|c| event("e", at(3, 9, 0), at(3, 10, 0), c))
                .collect()
        };
        assert_eq!(
            dots(&colours(&["#111111", "#111111", "#222222"])),
            ["#111111", "#222222"]
        );
        assert_eq!(
            dots(&colours(&["#1", "#2", "#3", "#4", "#5"])),
            ["#1", "#2", "#3"]
        );
        assert_eq!(dots(&colours(&[""])), ["#9a9996"]);
        assert!(dots(&[]).is_empty());
    }

    #[test]
    fn the_running_event_is_now_and_the_first_one_to_come_is_next() {
        let running = event("Running", at(3, 9, 0), at(3, 10, 0), "");
        let soon = event("Soon", at(3, 11, 0), at(3, 12, 0), "");
        let later = event("Later", at(4, 9, 0), at(4, 10, 0), "");
        let mut holiday = event("Holiday", at(3, 0, 0), at(4, 0, 0), "");
        holiday.all_day = true;
        let now = at(3, 9, 30);
        let days = by_day(vec![
            running.clone(),
            soon.clone(),
            later.clone(),
            holiday.clone(),
        ]);
        // The holiday is first on the day, then the running event, then Soon.
        assert_eq!(next_of(&days, now), Some((date(2026, 11, 3), 2)));
        assert_eq!(tag(&running, false, now), Some(Tag::Now));
        assert_eq!(tag(&soon, true, now), Some(Tag::Next));
        assert_eq!(tag(&later, false, now), None);
        assert_eq!(tag(&holiday, false, now), None);
        assert_eq!(tag(&holiday, true, now), None);
        // The end of an event is outside it.
        assert_eq!(tag(&running, false, at(3, 10, 0)), None);
        // After the last event there is no next.
        assert_eq!(next_of(&days, at(4, 23, 0)), None);
    }

    #[test]
    fn the_time_reads_as_the_card_says_it() {
        let one = event("One", at(3, 9, 30), at(3, 10, 15), "");
        assert_eq!(when(&one, date(2026, 11, 3)), "09:30 – 10:15");
        let two = event("Two", at(3, 22, 0), at(4, 1, 0), "");
        assert_eq!(when(&two, date(2026, 11, 3)), "from 22:00");
        assert_eq!(when(&two, date(2026, 11, 4)), "until 01:00");
        assert_eq!(when(&two, date(2026, 11, 5)), "All day");
        let mut all = event("All", at(3, 0, 0), at(4, 0, 0), "");
        all.all_day = true;
        assert_eq!(when(&all, date(2026, 11, 3)), "All day");
    }

    #[test]
    fn days_are_named_for_the_agenda() {
        let today = date(2026, 11, 3);
        assert_eq!(day_title(today, today), "Today");
        assert_eq!(day_title(date(2026, 11, 4), today), "Tomorrow");
        assert_eq!(day_title(date(2026, 11, 7), today), "Sat 7 Nov");
        assert_eq!(day_title(date(2026, 11, 2), today), "Mon 2 Nov");
        assert_eq!(month_title(2026, 11), "November 2026");
    }

    #[test]
    fn the_countdown_is_off_at_zero_and_counts_to_the_event_within_the_lead_time() {
        let meeting = event("Review", at(3, 10, 30), at(3, 11, 30), "");
        let list = [meeting];
        assert_eq!(countdown(&list, at(3, 10, 0), 0), None);
        // 31 minutes before, with a 30 minute lead: not yet.
        assert_eq!(countdown(&list, at(3, 9, 59), 30), None);
        assert_eq!(
            countdown(&list, at(3, 10, 0), 30).as_deref(),
            Some("Review · 10:30")
        );
        assert_eq!(
            countdown(&list, at(3, 10, 29), 30).as_deref(),
            Some("Review · 10:30")
        );
    }

    #[test]
    fn a_running_event_is_counted_to_in_its_last_hour_only() {
        let long = event("Workshop", at(3, 9, 0), at(3, 13, 0), "");
        let list = [long];
        // Running, but more than an hour left.
        assert_eq!(countdown(&list, at(3, 10, 0), 15), None);
        assert_eq!(
            countdown(&list, at(3, 12, 0), 15).as_deref(),
            Some("Workshop · ends 13:00")
        );
        assert_eq!(countdown(&list, at(3, 13, 0), 15), None);
        // An all-day event is not counted to.
        let mut holiday = event("Holiday", at(3, 0, 0), at(4, 0, 0), "");
        holiday.all_day = true;
        assert_eq!(countdown(&[holiday], at(3, 23, 30), 60), None);
    }

    #[test]
    fn what_starts_first_is_counted_to_first() {
        let list = [
            event("Later", at(3, 10, 45), at(3, 11, 0), ""),
            event("Sooner", at(3, 10, 30), at(3, 10, 40), ""),
        ];
        assert_eq!(
            countdown(&list, at(3, 10, 20), 30).as_deref(),
            Some("Sooner · 10:30")
        );
    }

    #[test]
    fn the_timer_waits_for_the_next_edge_and_midnight_at_the_latest() {
        let list = [event("Review", at(3, 10, 30), at(3, 11, 30), "")];
        // 30 minute lead: the edges are 10:00, 10:30, 10:30 (an hour before the end is the start), 11:30.
        assert_eq!(next_edge(&list, at(3, 8, 0), 30), at(3, 10, 0));
        assert_eq!(next_edge(&list, at(3, 10, 0), 30), at(3, 10, 30));
        assert_eq!(next_edge(&list, at(3, 10, 30), 30), at(3, 11, 30));
        // After the end, and with no events, the next thing is midnight, when the day is read again.
        assert_eq!(next_edge(&list, at(3, 11, 30), 30), at(4, 0, 0));
        assert_eq!(next_edge(&[], at(3, 8, 0), 30), at(4, 0, 0));
        // Edges a day away are after midnight, so midnight wins.
        let tomorrow = [event("Far", at(4, 10, 0), at(4, 11, 0), "")];
        assert_eq!(next_edge(&tomorrow, at(3, 8, 0), 30), at(4, 0, 0));
        // An all-day event has no edges.
        let mut holiday = event("Holiday", at(3, 0, 0), at(4, 0, 0), "");
        holiday.all_day = true;
        assert_eq!(next_edge(&[holiday], at(3, 8, 0), 30), at(4, 0, 0));
    }
}
