//! The Manor's cards (design D, `docs/design/manor-widgets.md`): what's coming up, chores, the fridge and its power,
//! tonight's meal and groceries, from `autark-manor`. Watched only while a card can be on screen. There is no money
//! or approval here: the summary has no field for either.

use std::f64::consts::{FRAC_PI_2, PI};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use autark_common::{hours, theme};
use autark_manor::client::ManorProxy;
use autark_manor::model::{Chores, Event, Power, Snapshot, State, Summary};
use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;

use super::settings::Settings;
use crate::shared::Shared;

/// A reading this many seconds old is no longer shown as current: the service reads every minute.
const CURRENT: i64 = 5 * 60;

/// The wait before asking a service that didn't answer again, doubling up to `LONGEST_RETRY`.
const RETRY: Duration = Duration::from_secs(30);
const LONGEST_RETRY: Duration = Duration::from_secs(15 * 60);

/// Whether trouble with the service has been said, so it isn't said again until it answers.
static SAID: AtomicBool = AtomicBool::new(false);

/// The last snapshot; none while the service hasn't been asked or doesn't answer.
pub type Feed = Shared<Option<Snapshot>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    ComingUp,
    Chores,
    Fridge,
    Power,
    Meal,
    Groceries,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::ComingUp,
        Kind::Chores,
        Kind::Fridge,
        Kind::Power,
        Kind::Meal,
        Kind::Groceries,
    ];

    /// What `widgets.toml` calls it.
    pub fn key(self) -> &'static str {
        match self {
            Kind::ComingUp => "manor-coming-up",
            Kind::Chores => "manor-chores",
            Kind::Fridge => "manor-fridge",
            Kind::Power => "manor-fridge-power",
            Kind::Meal => "manor-meal",
            Kind::Groceries => "manor-groceries",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::ComingUp => "Coming up",
            Kind::Chores => "Chores",
            Kind::Fridge => "Fridge",
            Kind::Power => "Fridge power",
            Kind::Meal => "Tonight’s meal",
            Kind::Groceries => "Groceries",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Kind::ComingUp => "calendar-days",
            Kind::Chores => "list-checks",
            Kind::Fridge => "refrigerator",
            Kind::Power => "zap",
            Kind::Meal => "utensils",
            Kind::Groceries => "shopping-basket",
        }
    }

    fn class(self) -> &'static str {
        match self {
            Kind::ComingUp => "coming",
            Kind::Chores => "chores",
            Kind::Fridge => "fridge",
            Kind::Power => "power",
            Kind::Meal => "meal",
            Kind::Groceries => "groceries",
        }
    }

    fn half(self) -> bool {
        matches!(self, Kind::Chores | Kind::Fridge)
    }
}

static ICONS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource"));

/// Adds the cards' Lucide icons (`icons/README.md`) to the icon theme. Called once the display is open.
pub fn install_icons() {
    match gtk::gio::Resource::from_data(&glib::Bytes::from_static(ICONS)) {
        Ok(resource) => gtk::gio::resources_register(&resource),
        Err(err) => {
            eprintln!("notifyd: icons: {err}");
            return;
        }
    }
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::IconTheme::for_display(&display).add_resource_path("/org/autark/notifyd/icons");
    }
}

/// Whether there is a manor to show at all.
pub fn has_account(snapshot: Option<&Snapshot>) -> bool {
    snapshot.is_some_and(|snapshot| snapshot.state != State::Unconfigured)
}

/// Watches the manor until `stop` fires. While this runs, `autark-manor` reads the wall.
pub async fn follow(feed: Feed, stop: async_channel::Receiver<()>) {
    let watching = async {
        let mut wait = RETRY;
        loop {
            if let Err(err) = watch(&feed).await {
                // Said for the first time since it last answered: the waits start over too.
                if say(&err) {
                    wait = RETRY;
                }
                feed.set(None);
            }
            glib::timeout_future(wait).await;
            wait = (wait * 2).min(LONGEST_RETRY);
        }
    };
    let stopped = stop.recv();
    futures_util::future::select(std::pin::pin!(watching), std::pin::pin!(stopped)).await;
}

/// Asks once for what was last read, to learn whether there is an account while nothing is watched: the
/// switches in Edit widgets need to know. The wall is asked nothing.
pub async fn peek(feed: Feed) {
    let asked = async {
        let connection = zbus::Connection::session().await?;
        ManorProxy::new(&connection).await?.snapshot().await
    };
    match asked.await {
        Ok(snapshot) => set(&feed, &snapshot),
        Err(err) => {
            say(&err);
        }
    }
}

/// Logs `err` if nothing has been said since the service last answered, and says whether it did.
fn say(err: &zbus::Error) -> bool {
    let first = !SAID.swap(true, Ordering::Relaxed);
    if first {
        eprintln!("notifyd: the manor: {err}");
    }
    first
}

async fn watch(feed: &Feed) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let manor = ManorProxy::new(&connection).await?;
    let changes = manor.receive_changed().await?.map(Some);
    let restarts = manor.inner().receive_owner_changed().await?.map(|_| None);
    let _unwatch = Unwatch(manor.clone());
    manor.watch().await?;
    set(feed, &manor.snapshot().await?);
    let mut events = std::pin::pin!(futures_util::stream::select(changes, restarts));
    while let Some(event) = events.next().await {
        match event {
            Some(change) => set(feed, change.args()?.snapshot),
            // The service went or came back, and a new one knows of no watcher.
            None => {
                glib::timeout_future(Duration::from_secs(2)).await;
                manor.watch().await?;
                set(feed, &manor.snapshot().await?);
            }
        }
    }
    Err(zbus::Error::Failure("the connection ended".to_owned()))
}

fn set(feed: &Feed, snapshot: &str) {
    SAID.store(false, Ordering::Relaxed);
    match serde_json::from_str::<Snapshot>(snapshot) {
        Ok(snapshot) => {
            if feed.with(|held| held.as_ref() != Some(&snapshot)) {
                feed.set(Some(snapshot));
            }
        }
        Err(err) => eprintln!("notifyd: a manor snapshot didn't parse: {err}"),
    }
}

/// Sends `Unwatch` when dropped. Leaving the bus would do too, but the connection may outlive this.
struct Unwatch(ManorProxy<'static>);

impl Drop for Unwatch {
    fn drop(&mut self) {
        let proxy = self.0.clone();
        glib::spawn_future_local(async move {
            let _ = proxy.unwatch().await;
        });
    }
}

/// What a card has to show, whichever card it is.
#[derive(Debug, PartialEq)]
enum Form<'a> {
    Hidden,
    Reading,
    /// Nothing old is shown, only why.
    Unread(String),
    Shown {
        summary: &'a Summary,
        /// Set when what is shown is old: `as of 14:05`.
        as_of: Option<String>,
    },
}

fn form<'a>(snapshot: Option<&'a Snapshot>, now: &glib::DateTime) -> Form<'a> {
    let Some(snapshot) = snapshot else {
        return Form::Hidden;
    };
    let read = snapshot.as_of.and_then(|at| read_at(at, now));
    let old = || read.as_ref().map(|at| format!("as of {at}"));
    let shown = |as_of| match &snapshot.summary {
        Some(summary) => Form::Shown { summary, as_of },
        None => Form::Reading,
    };
    match snapshot.state {
        State::Unconfigured => Form::Hidden,
        // Read before the service last started: old until the wall answers.
        State::Waiting | State::Stale => shown(old()),
        // Nobody watching leaves the last answer standing: it says its age until the next one comes.
        State::Ok => shown(old().filter(|_| {
            snapshot
                .as_of
                .is_some_and(|at| now.to_unix() - at > CURRENT)
        })),
        State::Offline => Form::Unread(match &read {
            Some(at) => format!("Offline since {at}"),
            None => "Offline".to_owned(),
        }),
        State::Refused => Form::Unread("Token refused".to_owned()),
        State::Locked => Form::Unread("Keyring locked".to_owned()),
        State::Bad => Form::Unread("Can’t read the manor".to_owned()),
    }
}

/// The time of day of `unix`, with the day when it isn't today's.
fn read_at(unix: i64, now: &glib::DateTime) -> Option<String> {
    let at = glib::DateTime::from_unix_utc(unix)
        .ok()?
        .to_timezone(&now.timezone())
        .ok()?;
    let time = clock((at.hour() * 60 + at.minute()) as u32, hours::twelve());
    Some(if at.ymd() == now.ymd() {
        time
    } else {
        format!("{} {time}", at.format("%-d %b").ok()?)
    })
}

/// `14:30` as minutes after midnight.
fn minutes(time: &str) -> Option<u32> {
    let (hour, minute) = time.split_once(':')?;
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

fn clock(minutes: u32, twelve: bool) -> String {
    hours::hm(minutes / 60 % 24, minutes % 60, twelve)
}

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
fn hour_label(hour: u32, twelve: bool) -> String {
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

/// The chores as the card shows them.
#[derive(Debug, PartialEq)]
struct Tally {
    done: u64,
    total: u64,
    /// Up to two still to do.
    names: Vec<String>,
    /// How many more there are to do than are named.
    more: u64,
}

/// The wall's counts, or else the list's; none with neither.
fn tally(chores: &Chores) -> Option<Tally> {
    let listed = chores.list.as_deref();
    let total = chores
        .total
        .or_else(|| listed.map(|list| list.len() as u64))?;
    let done = chores
        .done
        .or_else(|| listed.map(|list| list.iter().filter(|chore| chore.done).count() as u64))?
        .min(total);
    let names: Vec<String> = listed
        .unwrap_or_default()
        .iter()
        .filter(|chore| !chore.done && total > done)
        .take(2)
        .map(|chore| chore.title.clone())
        .collect();
    let more = (total - done).saturating_sub(names.len() as u64);
    Some(Tally {
        done,
        total,
        names,
        more,
    })
}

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

/// The cards of `kinds`, one above the other, each shown while there is a manor and its switch is on. The two half
/// cards share a row when both are among them. The column and that row are hidden with their cards, or they would
/// still take the spacing around them.
pub fn column(
    kinds: &[Kind],
    feed: &Feed,
    now: &Shared<glib::DateTime>,
    settings: &Shared<Settings>,
) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let mut halves: Option<gtk::Box> = None;
    for &kind in kinds {
        let card = card(kind, feed, now, settings);
        if !kind.half() {
            column.append(&card);
            continue;
        }
        let row = halves.get_or_insert_with(|| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.set_homogeneous(true);
            column.append(&row);
            let halves = kinds.iter().copied().filter(|kind| kind.half()).collect();
            shown_with(&row, halves, feed, settings);
            row
        });
        row.append(&card);
    }
    shown_with(&column, kinds.to_vec(), feed, settings);
    column
}

/// Shows `holder` while there is a manor and one of `kinds` is switched on.
fn shown_with(holder: &gtk::Box, kinds: Vec<Kind>, feed: &Feed, settings: &Shared<Settings>) {
    super::show_while(holder, settings, feed, move |settings, snapshot| {
        has_account(snapshot.as_ref()) && kinds.iter().any(|kind| settings.shows(kind.key()))
    });
}

fn card(
    kind: Kind,
    feed: &Feed,
    now: &Shared<glib::DateTime>,
    settings: &Shared<Settings>,
) -> gtk::Box {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    card.add_css_class("manor-card");
    card.add_css_class(kind.class());
    speak(&card, kind.name());
    // A child that fills its card must not stretch the card over the page's spare height.
    card.set_vexpand(false);
    let draw = {
        let (feed, now, settings) = (feed.clone(), now.clone(), settings.clone());
        move |card: &gtk::Box| {
            let on = settings.with(|settings| settings.shows(kind.key()));
            feed.with(|snapshot| now.with(|now| render(card, kind, snapshot.as_ref(), now, on)));
        }
    };
    let draw = std::rc::Rc::new(draw);
    let again = draw.clone();
    feed.watch(&card, move |card, _| again(card));
    let again = draw.clone();
    now.watch(&card, move |card, _| again(card));
    settings.watch(&card, move |card, _| draw(card));
    card
}

fn render(
    card: &gtk::Box,
    kind: Kind,
    snapshot: Option<&Snapshot>,
    now: &glib::DateTime,
    on: bool,
) {
    while let Some(child) = card.first_child() {
        card.remove(&child);
    }
    for class in ["filled", "empty", "offline", "solid", "done"] {
        card.remove_css_class(class);
    }
    card.set_tooltip_text(None);
    let form = form(snapshot, now);
    card.set_visible(on && form != Form::Hidden);
    if !on {
        return;
    }
    match form {
        Form::Hidden => {}
        Form::Reading => {
            card.add_css_class("empty");
            card.append(&header(kind, None));
            card.append(&quiet("Reading…"));
        }
        Form::Unread(why) => {
            card.add_css_class("offline");
            card.append(&header(kind, None));
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            line.append(&icon("cloud-off", 16));
            let words = quiet(&why);
            words.set_wrap(true);
            line.append(&words);
            card.append(&line);
            if let Some(problem) = snapshot.map(|snapshot| snapshot.problem.as_str())
                && !problem.is_empty()
            {
                card.set_tooltip_text(Some(problem));
            }
        }
        Form::Shown { summary, as_of } => {
            let as_of = match kind {
                Kind::Power => plug_age(summary, now).or(as_of),
                _ => as_of,
            };
            let content = match kind {
                Kind::ComingUp => coming_up(summary, now),
                Kind::Chores => chores(summary),
                // The wall has no use-by dates yet, so there is nothing to list.
                Kind::Fridge => Content::empty("No dates yet"),
                Kind::Power => power(summary, as_of.is_none()),
                Kind::Meal => meal(summary),
                Kind::Groceries => groceries(summary),
            };
            card.add_css_class(if content.empty { "empty" } else { "filled" });
            if content.done {
                card.add_css_class("done");
            }
            // Solid means live.
            if kind == Kind::Power && !content.empty && as_of.is_none() {
                card.add_css_class("solid");
            }
            let pill = match &as_of {
                Some(as_of) if !kind.half() => Some(old(as_of)),
                _ => content.pill,
            };
            card.append(&header(kind, pill));
            for part in &content.body {
                card.append(part);
            }
            if let Some(as_of) = as_of.filter(|_| kind.half()) {
                let line = old(&as_of);
                line.set_vexpand(true);
                line.set_valign(gtk::Align::End);
                line.set_halign(gtk::Align::Start);
                card.append(&line);
            }
        }
    }
}

/// The plug reports on its own schedule: an old reading says its own time, however fresh the wall's answer is.
fn plug_age(summary: &Summary, now: &glib::DateTime) -> Option<String> {
    let power = summary.power.as_ref()?;
    power.watts?;
    let at = power.at.filter(|at| now.to_unix() - at > CURRENT)?;
    Some(format!("as of {}", read_at(at, now)?))
}

/// What a card holds under its header.
struct Content {
    pill: Option<gtk::Widget>,
    body: Vec<gtk::Widget>,
    empty: bool,
    /// Every chore is done: a shorter card.
    done: bool,
}

impl Content {
    fn empty(line: &str) -> Self {
        Self {
            pill: None,
            body: vec![quiet(line).upcast()],
            empty: true,
            done: false,
        }
    }

    /// The wall didn't send this part: nothing is made up for it.
    fn missing() -> Self {
        Self::empty("Not sent by the manor")
    }

    fn filled(body: Vec<gtk::Widget>) -> Self {
        Self {
            pill: None,
            body,
            empty: false,
            done: false,
        }
    }
}

/// Gives `widget` the name a screen reader speaks.
pub fn speak(widget: &impl IsA<gtk::Accessible>, name: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(name)]);
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class(class);
    label
}

/// A label that takes the width it is given and cuts its text there.
fn cut(text: &str, class: &str) -> gtk::Label {
    let label = label(text, class);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(1);
    label.set_hexpand(true);
    label
}

fn quiet(text: &str) -> gtk::Label {
    let label = label(text, "manor-empty");
    label.set_hexpand(true);
    label.set_max_width_chars(1);
    label.set_wrap(true);
    label
}

/// An icon beside words that say the same, so a screen reader passes it by.
fn icon(name: &str, size: i32) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(format!("lucide-{name}-symbolic"))
        .pixel_size(size)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

fn header(kind: Kind, pill: Option<gtk::Widget>) -> gtk::Box {
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.add_css_class("manor-header");
    let mark = icon(kind.icon(), 16);
    mark.add_css_class("manor-mark");
    header.append(&mark);
    header.append(&cut(kind.name(), "manor-label"));
    if let Some(pill) = pill {
        header.append(&pill);
    }
    header
}

/// `as of 14:05`, on a pill.
fn old(as_of: &str) -> gtk::Widget {
    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    pill.add_css_class("manor-pill");
    pill.append(&icon("history", 12));
    pill.append(&gtk::Label::new(Some(as_of)));
    pill.upcast()
}

/// A drawing that only repeats what the words beside it say.
fn drawing(
    width: i32,
    height: i32,
    draw: impl Fn(&gtk::cairo::Context, f64, f64) + 'static,
) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |_, cr, width, height| draw(cr, f64::from(width), f64::from(height)));
    theme::redraw_on_change(&area);
    area
}

/// Sets the theme's `token` as cairo's colour.
fn paint(cr: &gtk::cairo::Context, token: &str, alpha: f64) {
    let look = theme::look();
    if let Some((_, hex)) = look
        .palette
        .tokens()
        .iter()
        .find(|(name, _)| *name == token)
    {
        theme::set_source(cr, hex, alpha);
    }
}

fn pill_shape(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64) {
    let radius = (height / 2.0).min(width / 2.0);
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

fn day_drawing(line: DayLine) -> gtk::DrawingArea {
    let area = drawing(0, 18, move |cr, width, height| {
        let middle = height / 2.0;
        paint(cr, "manor_rule", 1.0);
        pill_shape(cr, 0.0, middle - 2.0, width, 4.0);
        let _ = cr.fill();
        paint(cr, "cat_calendar", 1.0);
        for (start, end) in &line.blocks {
            pill_shape(
                cr,
                start * width,
                middle - 6.0,
                ((end - start) * width).max(4.0),
                12.0,
            );
            let _ = cr.fill();
        }
        paint(cr, "manor_text", 1.0);
        pill_shape(cr, (line.now * width).min(width - 2.0), 0.0, 2.0, height);
        let _ = cr.fill();
    });
    area.set_hexpand(true);
    area
}

fn coming_up(summary: &Summary, now: &glib::DateTime) -> Content {
    let Some(events) = &summary.calendar else {
        return Content::missing();
    };
    let coming = coming(events, now);
    let Some(next) = coming.first() else {
        return Content::empty("Nothing coming up");
    };
    let twelve = hours::twelve();
    let hero = next
        .start
        .map_or_else(|| "All day".to_owned(), |start| clock(start, twelve));
    let line = day_line(&coming, now_minutes(now));
    // A column an hour, so that each label starts under its own.
    let hours_row = gtk::Grid::builder().column_homogeneous(true).build();
    for at in (0..line.hours).step_by(line.step as usize) {
        hours_row.attach(
            &cut(&hour_label(line.first + at, twelve), "manor-hour"),
            at as i32,
            0,
            line.step.min(line.hours - at) as i32,
            1,
        );
    }
    let day = gtk::Box::new(gtk::Orientation::Vertical, 2);
    day.append(&day_drawing(line));
    day.append(&hours_row);
    let mut body: Vec<gtk::Widget> = vec![
        label(&hero, "manor-next").upcast(),
        cut(&next.event.title, "manor-title").upcast(),
        day.upcast(),
    ];
    // One grid, so the titles line up however wide the longest time is.
    let rows = gtk::Grid::builder()
        .row_spacing(2)
        .column_spacing(10)
        .build();
    for (row, later) in (0..).zip(coming.iter().skip(1).take(2)) {
        let time = later.start.map(|start| clock(start, twelve));
        let when = match (later.days, time) {
            (0, time) => time.unwrap_or_else(|| "All day".to_owned()),
            (_, time) => {
                let word =
                    day_of(&later.event.date, now).map_or_else(String::new, |(_, word)| word);
                time.map_or_else(|| word.clone(), |time| format!("{word} {time}"))
            }
        };
        rows.attach(&label(&when, "manor-time"), 0, row, 1, 1);
        rows.attach(&cut(&later.event.title, "manor-row"), 1, row, 1, 1);
    }
    if rows.first_child().is_some() {
        body.push(rows.upcast());
    }
    let pill = label(&countdown(next, now), "manor-countdown");
    Content {
        pill: Some(pill.upcast()),
        ..Content::filled(body)
    }
}

fn ring(done: u64, total: u64) -> gtk::Overlay {
    let share = done as f64 / total.max(1) as f64;
    let area = drawing(72, 72, move |cr, width, height| {
        let (x, y) = (width / 2.0, height / 2.0);
        let radius = x.min(y) - 3.5;
        cr.set_line_width(6.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        paint(cr, "manor_text", 0.10);
        cr.arc(x, y, radius, 0.0, 2.0 * PI);
        let _ = cr.stroke();
        if share > 0.0 {
            paint(cr, "cat_chores", 1.0);
            cr.arc(x, y, radius, -FRAC_PI_2, -FRAC_PI_2 + 2.0 * PI * share);
            let _ = cr.stroke();
        }
    });
    let left = total - done.min(total);
    let number = gtk::Label::new(Some(&left.to_string()));
    number.add_css_class("manor-ring");
    speak(&number, &format!("{left} left"));
    let ring = gtk::Overlay::builder()
        .child(&area)
        .halign(gtk::Align::Center)
        .build();
    ring.add_overlay(&number);
    ring
}

fn chores(summary: &Summary) -> Content {
    let Some(chores) = &summary.chores else {
        return Content::missing();
    };
    let centred = |text: &str, class: &str| {
        let label = cut(text, class);
        label.set_xalign(0.5);
        label.upcast::<gtk::Widget>()
    };
    let Some(tally) = tally(chores) else {
        return Content::missing();
    };
    if tally.total == 0 {
        return Content::empty("No chores today");
    }
    let ring = ring(tally.done, tally.total);
    if tally.done == tally.total {
        let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
        words.set_valign(gtk::Align::Center);
        words.append(&label("All done", "manor-row"));
        words.append(&label(
            &format!("{} of {}", tally.done, tally.total),
            "manor-detail",
        ));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_halign(gtk::Align::Center);
        row.append(&ring);
        row.append(&words);
        return Content {
            done: true,
            ..Content::filled(vec![row.upcast()])
        };
    }
    let mut body = vec![
        ring.upcast::<gtk::Widget>(),
        centred(
            &format!("{} of {} done", tally.done, tally.total),
            "manor-detail",
        ),
    ];
    let names = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for name in &tally.names {
        names.append(&cut(name, "manor-row"));
    }
    body.push(names.upcast());
    if tally.more > 0 && !tally.names.is_empty() {
        body.push(label(&format!("and {} more", tally.more), "manor-detail").upcast());
    }
    Content::filled(body)
}

fn power_drawing(bars: Vec<Bar>, solid: bool) -> gtk::DrawingArea {
    let area = drawing(120, 46, move |cr, width, height| {
        let slot = (width + 2.0) / bars.len().max(1) as f64;
        let bar_width = (slot - 2.0).max(1.0);
        let (colour, faint) = if solid {
            ("cat_solid_ink", 0.5)
        } else {
            ("cat_power", 0.45)
        };
        for (hour, bar) in bars.iter().enumerate() {
            let tall = bar.share.map_or(3.0, |share| (share * height).max(3.0));
            let full = bar.strong && bar.share.is_some();
            paint(cr, colour, if full { 1.0 } else { faint });
            let radius = (bar_width / 2.0).min(2.0);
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
    area.set_hexpand(true);
    area.set_valign(gtk::Align::End);
    area
}

/// `live` draws the chart for the solid card.
fn power(summary: &Summary, live: bool) -> Content {
    let Some((power, watts)) = summary
        .power
        .as_ref()
        .and_then(|power| Some((power, power.watts?)))
    else {
        return Content::empty("No reading yet");
    };
    let hero = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let number = label(&format!("{watts:.0}"), "manor-hero");
    speak(&number, &format!("{watts:.0} watts"));
    let unit = gtk::Label::builder()
        .label("W")
        .accessible_role(gtk::AccessibleRole::Presentation)
        .valign(gtk::Align::Baseline)
        .build();
    unit.add_css_class("manor-unit");
    number.set_valign(gtk::Align::Baseline);
    hero.append(&number);
    hero.append(&unit);
    let left = gtk::Box::new(gtk::Orientation::Vertical, 0);
    left.append(&hero);
    let twelve = hours::twelve();
    let time = |unix: i64| {
        let at = glib::DateTime::from_unix_local(unix).ok()?;
        Some((at.hour() * 60 + at.minute()) as u32)
    };
    if let Some(peak) = power.peak_w {
        let at = power
            .peak_at
            .and_then(time)
            .map_or_else(String::new, |at| format!(" at {}", clock(at, twelve)));
        left.append(&label(&format!("peak {peak:.0} W{at}"), "manor-detail"));
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(&left);
    let hour = power.at.and_then(time).map_or(24, |at| at / 60);
    if let Some(bars) = bars(power, hour as usize) {
        row.append(&power_drawing(bars, live));
    }
    Content::filled(vec![row.upcast()])
}

fn meal(summary: &Summary) -> Content {
    let Some(meal) = &summary.meal else {
        return Content::missing();
    };
    let Some(dinner) = &meal.dinner else {
        return Content::empty("No meal planned");
    };
    let picture = gtk::Box::new(gtk::Orientation::Vertical, 0);
    picture.add_css_class("manor-picture");
    picture.set_valign(gtk::Align::Center);
    let mark = icon("utensils", 28);
    mark.set_vexpand(true);
    mark.set_hexpand(true);
    picture.append(&mark);
    picture.set_hexpand(false);

    let name = cut(dinner, "manor-meal-name");
    name.set_wrap(true);
    name.set_lines(2);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    text.append(&name);
    if !meal.day.is_empty() {
        text.append(&label(&meal.day, "manor-detail"));
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(&picture);
    row.append(&text);
    Content::filled(vec![row.upcast()])
}

fn groceries(summary: &Summary) -> Content {
    let Some(items) = &summary.groceries else {
        return Content::missing();
    };
    let to_buy: Vec<_> = items.iter().filter(|item| !item.done).collect();
    if to_buy.is_empty() {
        return Content::empty("Nothing to buy");
    }
    let hero = label(&to_buy.len().to_string(), "manor-hero");
    speak(&hero, &format!("{} to buy", to_buy.len()));
    let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for item in to_buy.iter().take(3) {
        let words = if item.qty.is_empty() {
            item.title.clone()
        } else {
            format!("{} {}", item.title, item.qty)
        };
        let chip = label(&words, "manor-chip");
        chip.set_ellipsize(gtk::pango::EllipsizeMode::End);
        chip.set_max_width_chars(12);
        chips.append(&chip);
    }
    let more = to_buy.len().saturating_sub(3);
    if more > 0 {
        let chip = label(&format!("+{more}"), "manor-chip");
        chip.add_css_class("more");
        speak(&chip, &format!("{more} more"));
        chips.append(&chip);
    }
    Content::filled(vec![hero.upcast(), chips.upcast()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use autark_manor::model::Item;

    /// Tuesday 22 December 2026, at `hour:minute` UTC.
    fn now(hour: i32, minute: i32) -> glib::DateTime {
        glib::DateTime::from_utc(2026, 12, 22, hour, minute, 0.0).unwrap()
    }

    fn event(date: &str, time: Option<&str>, end: Option<&str>) -> Event {
        Event {
            date: date.to_owned(),
            time: time.map(str::to_owned),
            end: end.map(str::to_owned),
            title: "Event".to_owned(),
            allday: time.is_none(),
        }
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
    fn a_card_says_how_old_what_it_shows_is_and_shows_nothing_old_when_unread() {
        let at = now(14, 30);
        let mut snapshot = Snapshot {
            state: State::Ok,
            as_of: Some(at.to_unix() - 60),
            problem: String::new(),
            summary: Some(Summary::default()),
        };
        let as_of = |snapshot: &Snapshot| match form(Some(snapshot), &at) {
            Form::Shown { as_of, .. } => as_of,
            other => panic!("{other:?}"),
        };
        assert_eq!(as_of(&snapshot), None);
        snapshot.as_of = Some(at.to_unix() - 25 * 60);
        assert!(as_of(&snapshot).unwrap().contains(":05"));
        for state in [State::Stale, State::Waiting] {
            snapshot.state = state;
            let said = as_of(&snapshot).unwrap();
            assert!(said.starts_with("as of ") && said.contains(":05"), "{said}");
        }
        for (state, start) in [
            (State::Offline, "Offline since "),
            (State::Refused, "Token refused"),
            (State::Locked, "Keyring locked"),
            (State::Bad, "Can’t read"),
        ] {
            snapshot.state = state;
            match form(Some(&snapshot), &at) {
                Form::Unread(why) => assert!(why.starts_with(start), "{why}"),
                other => panic!("{other:?}"),
            }
        }
        // Yesterday's reading says so.
        snapshot.state = State::Stale;
        snapshot.as_of = Some(at.to_unix() - 24 * 60 * 60);
        assert!(as_of(&snapshot).unwrap().contains("21 Dec"));

        snapshot.state = State::Unconfigured;
        assert_eq!(form(Some(&snapshot), &at), Form::Hidden);
        assert_eq!(form(None, &at), Form::Hidden);
        assert!(!has_account(Some(&snapshot)) && !has_account(None));
        snapshot.state = State::Waiting;
        snapshot.summary = None;
        assert_eq!(form(Some(&snapshot), &at), Form::Reading);
        assert!(has_account(Some(&snapshot)));
    }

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
    fn chores_count_what_the_wall_counts_and_invent_nothing() {
        let chore = |title: &str, done| Item {
            title: title.to_owned(),
            done,
            ..Item::default()
        };
        let mut chores = Chores {
            list: Some(vec![
                chore("Done", true),
                chore("Dishes", false),
                chore("Laundry", false),
                chore("Plants", false),
            ]),
            done: Some(1),
            total: Some(5),
        };
        let shown = tally(&chores).unwrap();
        assert_eq!((shown.done, shown.total, shown.more), (1, 5, 2));
        assert_eq!(shown.names, ["Dishes", "Laundry"]);
        chores.done = Some(5);
        let shown = tally(&chores).unwrap();
        assert_eq!((shown.done, shown.more, shown.names.len()), (5, 0, 0));
        // No counts: the list's own.
        (chores.done, chores.total) = (None, None);
        let shown = tally(&chores).unwrap();
        assert_eq!((shown.done, shown.total, shown.more), (1, 4, 1));
        // No list: the counts, and no names.
        let shown = tally(&Chores {
            list: None,
            done: Some(2),
            total: Some(3),
        })
        .unwrap();
        assert_eq!((shown.names.len(), shown.more), (0, 1));
        assert_eq!(tally(&Chores::default()), None);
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
