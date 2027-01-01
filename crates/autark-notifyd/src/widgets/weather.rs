//! Weather from Open-Meteo (no account), off until you set a location and switch it on, since
//! every update sends that location. Fetched while its widget is on the desktop, at most every half hour.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gtk::prelude::*;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};

use super::clock::{PAD, drawing, ink};
use super::grid::Size;
use super::{Sources, frame};
use crate::config::Location;
use crate::shared::Shared;

const EVERY: Duration = Duration::from_secs(30 * 60);
/// The first wait after a failed fetch, doubling up to `EVERY`.
const RETRY: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Weather {
    pub place: Option<String>,
    pub temperature: f64,
    pub code: u32,
    pub high: f64,
    pub low: f64,
    /// The temperature of each hour of the day where the location is; none for one not sent.
    pub hours: Vec<Option<f64>>,
    /// The hour of the day of the reading, there: 16.25 at 16:15.
    pub at: Option<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sky {
    Sun,
    SunAndCloud,
    Cloud,
}

fn sky(code: u32) -> Sky {
    match code {
        0 => Sky::Sun,
        1 | 2 => Sky::SunAndCloud,
        _ => Sky::Cloud,
    }
}

/// The hour of the day in a time such as `2026-12-28T16:15`.
fn hour_of(time: &str) -> Option<f64> {
    let (hour, minute) = time.split_once('T')?.1.split_once(':')?;
    Some(f64::from(hour.parse::<u8>().ok()?) + f64::from(minute.parse::<u8>().ok()?) / 60.0)
}

/// The temperature at `at`, between the hours on either side of it.
fn on_curve(hours: &[Option<f64>], at: f64) -> Option<f64> {
    let at = at.clamp(0.0, hours.len().checked_sub(1)? as f64);
    let (before, after) = (hours[at.floor() as usize]?, hours[at.ceil() as usize]?);
    Some(before + (after - before) * at.fract())
}

/// Where `now` lies from the low (0) to the high (1); none when the day's range was not sent.
fn share(now: f64, low: f64, high: f64) -> Option<f64> {
    if !(low.is_finite() && high.is_finite()) {
        return None;
    }
    if high <= low {
        return Some(0.5);
    }
    Some(((now - low) / (high - low)).clamp(0.0, 1.0))
}

#[derive(Deserialize)]
struct Answer {
    current: Current,
    daily: Daily,
    hourly: Option<Hourly>,
}

#[derive(Deserialize)]
struct Current {
    time: Option<String>,
    temperature_2m: f64,
    weather_code: u32,
}

#[derive(Deserialize)]
struct Hourly {
    temperature_2m: Option<Vec<Option<f64>>>,
}

#[derive(Deserialize)]
struct Daily {
    temperature_2m_max: Vec<f64>,
    temperature_2m_min: Vec<f64>,
}

/// Blocks: run it off the main thread. `AUTARK_WEATHER_FILE` names a file holding an Open-Meteo reply to read
/// instead of asking, for a test or a picture.
fn fetch(location: &Location) -> Result<Weather, String> {
    let file = std::env::var_os("AUTARK_WEATHER_FILE").map(PathBuf::from);
    fetch_from(location, file.as_deref())
}

fn fetch_from(location: &Location, file: Option<&Path>) -> Result<Weather, String> {
    let reply = match file {
        Some(file) => std::fs::read_to_string(file).map_err(|err| err.to_string())?,
        None => request(location)?,
    };
    parse(location, &reply)
}

/// What a test gets in place of a reply.
#[cfg(test)]
const NOT_ASKED: &str = "not asked: a test";

/// A test never asks: that would send a location to a real service.
#[cfg(test)]
fn request(location: &Location) -> Result<String, String> {
    ASKED.lock().unwrap().push(location.latitude);
    // A place a test calls "answers" gets a reply.
    if location.place.as_deref() == Some("answers") {
        return Ok(
            r#"{"current":{"time":"2026-12-28T16:15","temperature_2m":29.0,"weather_code":2},
            "hourly":{"temperature_2m":[24.0,null]},
            "daily":{"temperature_2m_max":[31.0],"temperature_2m_min":[]}}"#
                .to_owned(),
        );
    }
    Err(NOT_ASKED.to_owned())
}

/// The latitude of each time a test would have asked.
#[cfg(test)]
static ASKED: std::sync::Mutex<Vec<f64>> = std::sync::Mutex::new(Vec::new());

#[cfg(not(test))]
fn request(location: &Location) -> Result<String, String> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&current=temperature_2m,weather_code&hourly=temperature_2m&daily=temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=1",
        location.latitude, location.longitude
    );
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .into();
    agent
        .get(&url)
        .call()
        .map_err(|err| err.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|err| err.to_string())
}

fn parse(location: &Location, reply: &str) -> Result<Weather, String> {
    let answer: Answer = serde_json::from_str(reply).map_err(|err| err.to_string())?;
    Ok(Weather {
        place: location.place.clone(),
        temperature: answer.current.temperature_2m,
        code: answer.current.weather_code,
        high: answer
            .daily
            .temperature_2m_max
            .first()
            .copied()
            .unwrap_or(f64::NAN),
        low: answer
            .daily
            .temperature_2m_min
            .first()
            .copied()
            .unwrap_or(f64::NAN),
        hours: answer
            .hourly
            .and_then(|hourly| hourly.temperature_2m)
            .unwrap_or_default(),
        at: answer.current.time.as_deref().and_then(hour_of),
    })
}

/// The WMO weather codes Open-Meteo reports, in words.
fn condition(code: u32) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mainly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 | 48 => "Fog",
        51..=57 => "Drizzle",
        61..=67 => "Rain",
        71..=77 => "Snow",
        80..=82 => "Showers",
        85 | 86 => "Snow showers",
        95..=99 => "Thunderstorm",
        _ => "",
    }
}

thread_local! {
    /// Failed attempts in a row. Kept, as the time of the last attempt is, outside the loop.
    static FAILED: Cell<u32> = const { Cell::new(0) };
    /// Where the card's weather is wanted for now, as latitude and longitude.
    static WANTED: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
}

/// How long after a failed attempt the next one may be made.
fn retry_after(failed: u32) -> Duration {
    (RETRY * (1 << failed.min(5))).min(EVERY)
}

/// The last good reply, as much of it as the card shows, and when it came.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Reply {
    read: u64,
    temperature: f64,
    code: u32,
    high: Option<f64>,
    low: Option<f64>,
    hours: Vec<Option<f64>>,
    at: Option<f64>,
}

/// What is kept for the next notifyd, beside the widgets' settings: when the last attempt was made and for which place,
/// how many had failed in a row, and the last good reply for that place.
#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Kept {
    latitude: f64,
    longitude: f64,
    asked: u64,
    failed: u32,
    reply: Option<Reply>,
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn since_epoch(seconds: u64) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

impl Reply {
    fn of(weather: &Weather, read: SystemTime) -> Self {
        Self {
            read: seconds(read),
            temperature: weather.temperature,
            code: weather.code,
            high: Some(weather.high).filter(|high| high.is_finite()),
            low: Some(weather.low).filter(|low| low.is_finite()),
            hours: weather.hours.clone(),
            at: weather.at,
        }
    }

    /// The card's weather, under the name the place has now. None once it is over half an hour old, or from a time
    /// still to come: it is not the weather now.
    fn weather(self, location: &Location, now: SystemTime) -> Option<Weather> {
        let age = now.duration_since(since_epoch(self.read)?).ok()?;
        (age < EVERY).then(|| Weather {
            place: location.place.clone(),
            temperature: self.temperature,
            code: self.code,
            high: self.high.unwrap_or(f64::NAN),
            low: self.low.unwrap_or(f64::NAN),
            hours: self.hours,
            at: self.at,
        })
    }
}

impl Kept {
    fn is_for(&self, location: &Location) -> bool {
        (self.latitude - location.latitude).abs() < 1e-9
            && (self.longitude - location.longitude).abs() < 1e-9
    }
}

fn kept_file() -> PathBuf {
    super::settings::file().with_file_name("weather-last.json")
}

/// Writes when the last attempt was made and, if it brought one, its reply. Without one, the reply already kept for the
/// place stays.
fn keep(file: &Path, location: &Location, asked: SystemTime, failed: u32, reply: Option<Reply>) {
    let kept = Kept {
        latitude: location.latitude,
        longitude: location.longitude,
        asked: seconds(asked),
        failed,
        reply: reply.or_else(|| {
            kept_in(file)
                .filter(|last| last.is_for(location))
                .and_then(|last| last.reply)
        }),
    };
    let written = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| Ok(serde_json::to_vec(&kept)?))
        .and_then(|bytes| autark_common::files::write_atomically(file, &bytes));
    if let Err(err) = written {
        eprintln!("notifyd: {}: {err}", file.display());
    }
}

/// What was kept, if it can be read. Anything else is passed over: the next attempt writes it anew.
fn kept_in(file: &Path) -> Option<Kept> {
    // A pipe at its name would never end.
    if !std::fs::metadata(file).ok()?.is_file() {
        return None;
    }
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// How long is left before the next attempt may be made: `EVERY` after the last one, less after one that failed. None
/// once it is due, as it is when the last one is still to come: the clock has been set back.
fn left(asked: Option<SystemTime>, failed: u32, now: SystemTime) -> Option<Duration> {
    let since = now.duration_since(asked?).ok()?;
    let wait = failed.checked_sub(1).map_or(EVERY, retry_after);
    wait.checked_sub(since).filter(|left| !left.is_zero())
}

/// Sleeps until the next attempt is due, looking again every `look`: a failed attempt brings it forward, and the
/// timer does not count the time the laptop sleeps.
async fn until_due(asked: &Cell<Option<SystemTime>>, look: Duration) {
    while let Some(left) = left(asked.get(), FAILED.get(), SystemTime::now()) {
        glib::timeout_future(left.min(look)).await;
    }
}

/// Fetches every half hour until dropped. `asked`, the time of the last attempt, outlives the loop, which is started
/// anew each time the desktop is uncovered, and is kept on disk too: neither must send the location early. The last
/// reply is kept with it, for a new notifyd to show.
pub async fn read(
    weather: Shared<Option<Weather>>,
    location: Option<Location>,
    asked: Rc<Cell<Option<SystemTime>>>,
) {
    read_keeping(weather, location, asked, kept_file()).await;
}

async fn read_keeping(
    weather: Shared<Option<Weather>>,
    location: Option<Location>,
    asked: Rc<Cell<Option<SystemTime>>>,
    kept: PathBuf,
) {
    WANTED.set(location.as_ref().map(|at| (at.latitude, at.longitude)));
    let Some(location) = location else { return };
    match kept_in(&kept) {
        Some(last) if last.is_for(&location) => {
            if asked.get().is_none() {
                asked.set(since_epoch(last.asked));
                FAILED.set(last.failed);
            }
            let reply = last
                .reply
                .and_then(|reply| reply.weather(&location, SystemTime::now()));
            // What is on the card already is at least as new.
            if weather.with(Option::is_none) {
                weather.set(reply);
            }
        }
        // Nothing known of another place holds for this one: it is due now, with nothing to show yet.
        Some(_) => {
            asked.set(None);
            FAILED.set(0);
            weather.set(None);
        }
        None => {}
    }
    loop {
        // As long at a time as the first retry takes, so that a failure heard of meanwhile is retried on time.
        until_due(&asked, RETRY).await;
        // Counted before it is made: a loop dropped while asking must not ask again when started anew.
        let now = SystemTime::now();
        asked.set(Some(now));
        keep(&kept, &location, now, FAILED.get(), None);
        // It runs on when this loop is dropped, so an answer on its way is kept.
        let attempt = ask(
            location.clone(),
            weather.clone(),
            asked.clone(),
            kept.clone(),
        );
        let _ = glib::spawn_future_local(attempt).await;
    }
}

/// One attempt. A failed one brings the next forward, to a minute at first.
async fn ask(
    location: Location,
    weather: Shared<Option<Weather>>,
    asked: Rc<Cell<Option<SystemTime>>>,
    kept: PathBuf,
) {
    let place = location.clone();
    let fetched = gio::spawn_blocking(move || fetch(&place)).await;
    // The place was changed while it was on its way: it says nothing of the new one, nor of its next attempt.
    if WANTED.get() != Some((location.latitude, location.longitude)) {
        return;
    }
    match fetched {
        Ok(Ok(answer)) => {
            FAILED.set(0);
            let at = asked.get().unwrap_or_else(SystemTime::now);
            let reply = Reply::of(&answer, SystemTime::now());
            keep(&kept, &location, at, 0, Some(reply));
            weather.set(Some(answer));
            return;
        }
        Ok(Err(err)) => eprintln!("notifyd: weather from Open-Meteo: {err}"),
        Err(_) => eprintln!("notifyd: the weather fetch stopped"),
    }
    let failed = FAILED.get().saturating_add(1);
    FAILED.set(failed);
    let now = SystemTime::now();
    asked.set(Some(now));
    keep(&kept, &location, now, failed, None);
}

/// The sign for the sky, in a box `size` square, on a grid of 32.
fn draw_sky(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, size: f64, sky: Sky) {
    let scale = size / 32.0;
    cr.scale(scale, scale);
    let circle = |x: f64, y: f64, radius: f64, alpha: f64| {
        cr.new_path();
        cr.arc(x, y, radius, 0.0, TAU);
        ink(area, cr, "sun", alpha);
        let _ = cr.fill();
    };
    let cloud = |x: f64, y: f64| {
        cr.new_path();
        cr.arc(
            x + 9.0,
            y + 12.0,
            7.0,
            FRAC_PI_2,
            (-2.0_f64).atan2(6.71) + TAU,
        );
        cr.arc(x + 17.5, y + 14.5, 4.5, -FRAC_PI_2, FRAC_PI_2);
        cr.close_path();
    };
    let filled_cloud = |x: f64, y: f64| {
        // Its shadow first, a little lower.
        cloud(x, y + 0.6);
        ink(area, cr, "text", 0.08);
        let _ = cr.fill();
        cloud(x, y);
        ink(area, cr, "cloud", 1.0);
        let _ = cr.fill();
    };
    match sky {
        Sky::Sun => {
            circle(16.0, 16.0, 13.0, 0.22);
            circle(16.0, 16.0, 9.0, 1.0);
        }
        Sky::SunAndCloud => {
            circle(12.0, 12.0, 9.5, 0.22);
            circle(12.0, 12.0, 6.5, 1.0);
            filled_cloud(7.0, 8.0);
        }
        Sky::Cloud => filled_cloud(4.0, 4.0),
    }
}

/// The colour of the part of the day's range already passed.
fn so_far(behind: bool) -> &'static str {
    // Behind a window it takes the one ink, as the design has it; only its dot stays white.
    if behind { "accent" } else { "sun" }
}

/// From the day's low to its high, with now on it.
fn draw_range(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    width: f64,
    height: f64,
    share: f64,
) {
    let middle = height / 2.0;
    let behind = area.root().is_some_and(|root| root.has_css_class("behind"));
    // The dot stays whole at both ends.
    let at = 5.0 + share * (width - 10.0);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_width(6.0);
    for (end, token) in [(width - 3.0, "track"), (at, so_far(behind))] {
        ink(area, cr, token, 1.0);
        cr.move_to(3.0, middle);
        cr.line_to(end, middle);
        let _ = cr.stroke();
    }
    draw_now(area, cr, at, middle, 5.0);
}

/// The dot that says where now is.
fn draw_now(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, x: f64, y: f64, radius: f64) {
    cr.new_path();
    cr.arc(x, y, radius, 0.0, TAU);
    ink(area, cr, "sun", 1.0);
    let _ = cr.fill_preserve();
    ink(area, cr, "bubble_line", 1.0);
    cr.set_line_width(2.0);
    let _ = cr.stroke();
}

/// The temperature over the day, from midnight to 23:00, with now on it. A missing hour breaks the line.
fn draw_hours(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    width: f64,
    height: f64,
    weather: &Weather,
) {
    let known = || weather.hours.iter().flatten().copied();
    let low = known().fold(f64::INFINITY, f64::min);
    let span = (known().fold(f64::NEG_INFINITY, f64::max) - low).max(1.0);
    // Room for the dot at both ends.
    let x = |hour: f64| 6.0 + hour / 23.0 * (width - 12.0);
    let y = |temperature: f64| height - 6.0 - (temperature - low) / span * (height - 16.0);
    let mut runs = vec![Vec::new()];
    for (hour, temperature) in (0..24_u8).zip(&weather.hours) {
        match (temperature, runs.last_mut()) {
            (Some(temperature), Some(run)) => run.push((x(f64::from(hour)), y(*temperature))),
            _ => runs.push(Vec::new()),
        }
    }
    for run in runs {
        let (Some(&(first, _)), Some(&(last, _))) = (run.first(), run.last()) else {
            continue;
        };
        let trace = || {
            cr.new_path();
            for &(x, y) in &run {
                cr.line_to(x, y);
            }
        };
        trace();
        ink(area, cr, "dot_orange", 1.0);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        trace();
        cr.line_to(last, height);
        cr.line_to(first, height);
        ink(area, cr, "sun", 0.28);
        let _ = cr.fill();
    }
    if let Some((at, temperature)) = weather
        .at
        .and_then(|at| Some((at.min(23.0), on_curve(&weather.hours, at)?)))
    {
        draw_now(area, cr, x(at), y(temperature), 5.0);
    }
}

/// Where Settings has the switch and the location.
const SET_LOCATION: [&str; 2] = ["autark-settings", "dock"];

fn label(class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    label.add_css_class(class);
    label
}

/// Puts `widget` on the picture, `left` and `top` of it.
fn place(picture: &gtk::Overlay, widget: &impl IsA<gtk::Widget>, left: i32, top: i32) {
    widget.set_halign(gtk::Align::Start);
    widget.set_valign(gtk::Align::Start);
    widget.set_margin_start(left);
    widget.set_margin_top(top);
    picture.add_overlay(widget);
}

/// Weather off, or nowhere set: what that means and the way to change it.
fn off(size: Size) -> gtk::Box {
    let frame = frame::frame(size, "sun", "sys_gray", "Weather");
    frame.card.add_css_class("weather");
    let said = gtk::Box::new(gtk::Orientation::Vertical, 6);
    said.set_valign(gtk::Align::End);
    said.set_vexpand(true);
    let title = label("off-title");
    title.set_label("Weather is off");
    said.append(&title);
    said.append(&frame::quiet("It sends your location"));
    let set = gtk::Button::with_label("Set location…");
    set.add_css_class("weather-set");
    set.set_halign(gtk::Align::Start);
    set.connect_clicked(|_| autark_common::launch::run_later("notifyd", &SET_LOCATION));
    said.append(&set);
    if size == Size::Medium {
        let faint = drawing(|area, cr, width, _| draw_sky(area, cr, width, Sky::SunAndCloud));
        faint.set_content_width(92);
        faint.set_content_height(92);
        faint.set_halign(gtk::Align::End);
        faint.set_valign(gtk::Align::Start);
        faint.set_can_target(false);
        faint.set_opacity(0.4);
        let layers = gtk::Overlay::builder().child(&said).vexpand(true).build();
        layers.add_overlay(&faint);
        frame.body.append(&layers);
    } else {
        frame.body.append(&said);
    }
    frame.card
}

pub fn card(sources: &Sources, size: Size) -> gtk::Box {
    let on = sources.settings.with(|settings| settings.weather) && sources.location.is_some();
    if !on {
        return off(size);
    }
    let (small, large) = (size == Size::Small, size == Size::Large);
    let frame = frame::frame(size, "sun", "sys_blue", "Weather");
    frame.card.add_css_class("weather");
    frame.card.set_overflow(gtk::Overflow::Hidden);
    let header = frame.card.first_child();
    let reading = frame::quiet("Reading…");
    reading.set_valign(gtk::Align::End);
    reading.set_vexpand(true);
    frame.body.append(&reading);

    let sky_under = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sky_under.add_css_class("sky");
    let layers = gtk::Overlay::builder()
        .child(&sky_under)
        .vexpand(true)
        .build();
    frame.body.append(&layers);
    let shown = Rc::new(RefCell::new(None::<Weather>));

    let (town, temperature, condition_label) =
        (label("place"), label("temperature"), label("condition"));
    let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
    words.append(&town);
    words.append(&temperature);
    words.append(&condition_label);
    place(&layers, &words, PAD, 12);

    let (side, left, top) = match size {
        Size::Small => (60, 98, 28),
        Size::Medium => (92, 246, 14),
        Size::Large => (116, 222, 14),
    };
    let sign = drawing({
        let shown = shown.clone();
        move |area, cr, width, _| {
            if let Some(weather) = shown.borrow().as_ref() {
                draw_sky(area, cr, width, sky(weather.code));
            }
        }
    });
    sign.set_content_width(side);
    sign.set_content_height(side);
    place(&layers, &sign, left, top);

    // Small says the range in words; the others draw it.
    let (low, high) = (label("low"), label("high"));
    let range = (!small).then(|| {
        drawing({
            let shown = shown.clone();
            move |area, cr, width, height| {
                if let Some(at) = shown
                    .borrow()
                    .as_ref()
                    .and_then(|now| share(now.temperature, now.low, now.high))
                {
                    draw_range(area, cr, width, height, at);
                }
            }
        })
    });
    let range_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    range_row.append(&low);
    if let Some(range) = &range {
        range.set_hexpand(true);
        range.set_content_height(12);
        range.set_valign(gtk::Align::Center);
        range_row.append(range);
        range_row.append(&high);
        place(&layers, &range_row, PAD, if large { 158 } else { 126 });
        range_row.set_halign(gtk::Align::Fill);
        range_row.set_margin_end(PAD);
    } else {
        place(&layers, &range_row, PAD, 124);
    }

    let curve = large.then(|| {
        let curve = drawing({
            let shown = shown.clone();
            move |area, cr, width, height| {
                if let Some(weather) = shown.borrow().as_ref() {
                    draw_hours(area, cr, width, height, weather);
                }
            }
        });
        curve.set_content_width(size.pixels().0 - 2 * PAD);
        curve.set_content_height(88);
        place(&layers, &curve, PAD, 206);
        let hours = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let names = if autark_common::hours::twelve() {
            ["12 AM", "6 AM", "12 PM", "6 PM", "11 PM"]
        } else {
            ["00", "06", "12", "18", "23"]
        };
        for (at, name) in names.into_iter().enumerate() {
            let hour = gtk::Label::new(Some(name));
            hour.add_css_class("hour");
            // Spread from one end of the line to the other.
            if at > 0 {
                hour.set_hexpand(true);
                hour.set_halign(gtk::Align::End);
            }
            hours.append(&hour);
        }
        place(&layers, &hours, PAD, 304);
        hours.set_halign(gtk::Align::Fill);
        hours.set_margin_end(PAD);
        curve
    });

    // Open-Meteo asks to be named where its forecast is shown.
    let credit = if large {
        "Weather from Open-Meteo"
    } else {
        "Open-Meteo"
    };
    let source = gtk::LinkButton::with_label("https://open-meteo.com/", credit);
    source.add_css_class("weather-source");
    let top = if large { 324 } else { 144 };
    place(&layers, &source, PAD, top);

    sources.weather.watch(&frame.card, move |card, weather| {
        let read = weather.is_some();
        reading.set_visible(!read);
        layers.set_visible(read);
        // Once read, the picture heads the card and runs to its edges.
        if let Some(header) = &header {
            header.set_visible(!read);
        }
        if read {
            card.add_css_class("read");
        } else {
            card.remove_css_class("read");
        }
        shown.borrow_mut().clone_from(weather);
        let Some(weather) = weather else { return };
        town.set_label(weather.place.as_deref().unwrap_or(""));
        temperature.set_label(&format!("{:.0}°", weather.temperature));
        condition_label.set_label(condition(weather.code));
        let known = share(weather.temperature, weather.low, weather.high).is_some();
        range_row.set_visible(known);
        if small {
            low.set_label(&format!("H {:.0}°  L {:.0}°", weather.high, weather.low));
        } else {
            low.set_label(&format!("L {:.0}°", weather.low));
            high.set_label(&format!("H {:.0}°", weather.high));
        }
        sign.queue_draw();
        for drawing in range.iter().chain(&curve) {
            drawing.queue_draw();
        }
    });
    frame.card
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn a_saved_reply_is_read_by_the_real_parser_instead_of_asking() {
        let path = std::env::temp_dir().join(format!("notifyd-weather-{}", std::process::id()));
        std::fs::write(
            &path,
            r#"{"current":{"temperature_2m":27.4,"weather_code":2},"daily":{"temperature_2m_max":[31.0],"temperature_2m_min":[24.2]}}"#,
        )
        .unwrap();
        let location = Location {
            latitude: 0.0,
            longitude: 0.0,
            place: Some("Manila".to_owned()),
        };
        let read = fetch_from(&location, Some(&path)).unwrap();
        assert_eq!(read.place.as_deref(), Some("Manila"));
        assert_eq!((read.temperature, read.code), (27.4, 2));
        assert_eq!((read.high, read.low), (31.0, 24.2));
        std::fs::remove_file(&path).unwrap();
        // A file that isn't there is the file's error, not a request's.
        let missing = std::fs::read_to_string(&path).unwrap_err().to_string();
        assert_eq!(fetch_from(&location, Some(&path)).err(), Some(missing));
    }

    /// Runs the loop for a moment, then drops it, as the desktop being covered does.
    fn run_a_moment(
        context: &glib::MainContext,
        location: &Location,
        asked: &Rc<Cell<Option<SystemTime>>>,
        kept: &Path,
        weather: &Shared<Option<Weather>>,
    ) {
        let reading = glib::spawn_future_local(read_keeping(
            weather.clone(),
            Some(location.clone()),
            asked.clone(),
            kept.to_owned(),
        ));
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        reading.abort();
    }

    fn times_asked(latitude: f64) -> usize {
        let asked = ASKED.lock().unwrap();
        asked.iter().filter(|at| **at == latitude).count()
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("notifyd-weather-{name}-{}", std::process::id()))
    }

    /// Neither a loop started again as the desktop is uncovered nor a notifyd started again asks before its time.
    #[test]
    fn a_new_loop_and_a_new_notifyd_wait_as_the_last_one_would_have() {
        let location = Location {
            latitude: 12.5,
            longitude: 0.0,
            place: None,
        };
        let kept = scratch("asked").join("autark/weather-last.json");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let asked = Rc::default();
                for _ in 0..3 {
                    run_a_moment(&context, &location, &asked, &kept, &Shared::new(None));
                }
                assert_eq!(times_asked(12.5), 1);
                // It failed, and that is kept too, so that the next one comes early.
                assert_eq!(kept_in(&kept).map(|last| last.failed), Some(1));
                // A notifyd started again knows nothing but what was kept.
                run_a_moment(
                    &context,
                    &location,
                    &Rc::default(),
                    &kept,
                    &Shared::new(None),
                );
                assert_eq!(times_asked(12.5), 1);
                // Half an hour on, it asks.
                let long_ago = SystemTime::now() - EVERY - Duration::from_secs(1);
                keep(&kept, &location, long_ago, 0, None);
                run_a_moment(
                    &context,
                    &location,
                    &Rc::default(),
                    &kept,
                    &Shared::new(None),
                );
                assert_eq!(times_asked(12.5), 2);
            })
            .unwrap();
        std::fs::remove_dir_all(scratch("asked")).unwrap();
    }

    #[test]
    fn the_next_attempt_is_timed_from_the_last_one_by_the_wall_clock() {
        let now = SystemTime::now();
        let ago = |seconds| Some(now - Duration::from_secs(seconds));
        let minutes = |minutes: u64| Some(Duration::from_secs(minutes * 60));
        assert_eq!(left(None, 0, now), None);
        assert_eq!(left(ago(600), 0, now), minutes(20));
        // A failed one brings the next forward: a minute, then two.
        assert_eq!(left(ago(0), 1, now), minutes(1));
        assert_eq!(left(ago(0), 2, now), minutes(2));
        // After a night's sleep it is long due.
        assert_eq!(left(ago(8 * 3600), 0, now), None);
        // A clock set back must not stop the weather: a time still to come is due.
        assert_eq!(left(Some(now + Duration::from_secs(3600)), 0, now), None);
    }

    /// A loop asleep for half an hour hears of an attempt that failed since, and of a clock that has moved on.
    #[test]
    fn a_waiting_loop_looks_again_at_the_time() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let asked = Rc::new(Cell::new(Some(SystemTime::now())));
                let due = glib::spawn_future_local({
                    let asked = asked.clone();
                    async move { until_due(&asked, Duration::from_millis(10)).await }
                });
                let run = || {
                    let until = Instant::now() + Duration::from_millis(100);
                    while Instant::now() < until {
                        context.iteration(false);
                        std::thread::sleep(Duration::from_millis(5));
                    }
                };
                run();
                assert!(!due.source().is_destroyed(), "due at once");
                asked.set(Some(SystemTime::now() - EVERY));
                run();
                assert!(due.source().is_destroyed(), "still asleep");
            })
            .unwrap();
    }

    fn answering(latitude: f64) -> Location {
        Location {
            latitude,
            longitude: 0.0,
            place: Some("answers".to_owned()),
        }
    }

    fn temperature(weather: &Shared<Option<Weather>>) -> Option<f64> {
        weather.with(|weather| weather.as_ref().map(|weather| weather.temperature))
    }

    #[test]
    fn a_new_notifyd_shows_the_last_reply_at_once() {
        let location = answering(14.5);
        let kept = scratch("reply").join("autark/weather-last.json");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let first = Shared::new(None);
                run_a_moment(&context, &location, &Rc::default(), &kept, &first);
                assert_eq!(temperature(&first), Some(29.0));
                let next = Shared::new(None);
                run_a_moment(&context, &location, &Rc::default(), &kept, &next);
                assert_eq!(times_asked(14.5), 1);
                let shown = next.get().expect("nothing shown");
                assert_eq!(shown.place.as_deref(), Some("answers"));
                assert_eq!((shown.temperature, shown.code), (29.0, 2));
                assert_eq!(shown.high, 31.0);
                assert!(shown.low.is_nan(), "the low was never sent");
                assert_eq!(shown.hours, [Some(24.0), None]);
                assert_eq!(shown.at, Some(16.25));
            })
            .unwrap();
        std::fs::remove_dir_all(scratch("reply")).unwrap();
    }

    /// Offline, the card keeps the weather it has, however old: covering and uncovering must not empty it.
    #[test]
    fn an_old_kept_reply_does_not_replace_what_the_card_shows() {
        let location = answering(13.5);
        let kept = scratch("shown").join("autark/weather-last.json");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let shown = Shared::new(None);
                run_a_moment(&context, &location, &Rc::default(), &kept, &shown);
                let long_ago = SystemTime::now() - EVERY - EVERY;
                keep(
                    &kept,
                    &location,
                    SystemTime::now(),
                    0,
                    Some(reply_read(long_ago)),
                );
                run_a_moment(&context, &location, &Rc::default(), &kept, &shown);
                assert_eq!(temperature(&shown), Some(29.0));
            })
            .unwrap();
        std::fs::remove_dir_all(scratch("shown")).unwrap();
    }

    #[test]
    fn another_place_after_a_restart_is_asked_about_at_once() {
        let (old, new) = (
            answering(15.5),
            Location {
                latitude: 16.5,
                longitude: 0.0,
                place: None,
            },
        );
        let kept = scratch("moved").join("autark/weather-last.json");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                run_a_moment(&context, &old, &Rc::default(), &kept, &Shared::new(None));
                let shown = Shared::new(None);
                run_a_moment(&context, &new, &Rc::default(), &kept, &shown);
                assert_eq!(times_asked(16.5), 1);
                assert_eq!(temperature(&shown), None);
                // Its request failed: the old place's reply is gone, and the retry is waited for.
                run_a_moment(&context, &new, &Rc::default(), &kept, &shown);
                assert_eq!(times_asked(16.5), 1);
                assert_eq!(temperature(&shown), None);
            })
            .unwrap();
        std::fs::remove_dir_all(scratch("moved")).unwrap();
    }

    #[test]
    fn another_place_in_the_same_notifyd_drops_the_old_ones_weather() {
        let (old, new) = (
            answering(17.5),
            Location {
                latitude: 18.5,
                longitude: 0.0,
                place: None,
            },
        );
        let kept = scratch("changed").join("autark/weather-last.json");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let (asked, shown) = (Rc::default(), Shared::new(None));
                run_a_moment(&context, &old, &asked, &kept, &shown);
                assert_eq!(temperature(&shown), Some(29.0));
                run_a_moment(&context, &new, &asked, &kept, &shown);
                assert_eq!(times_asked(18.5), 1);
                assert_eq!(temperature(&shown), None);
            })
            .unwrap();
        std::fs::remove_dir_all(scratch("changed")).unwrap();
    }

    fn reply_read(at: SystemTime) -> Reply {
        Reply {
            read: seconds(at),
            temperature: 29.0,
            code: 2,
            high: Some(31.0),
            low: None,
            hours: vec![Some(24.0)],
            at: None,
        }
    }

    #[test]
    fn what_was_kept_is_read_back() {
        let kept = scratch("kept").join("weather-last.json");
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_444_800);
        let here = answering(1.25);
        keep(&kept, &here, at, 0, Some(reply_read(at)));
        keep(&kept, &here, at, 3, None);
        let last = kept_in(&kept).unwrap();
        assert_eq!((last.asked, last.failed), (seconds(at), 3));
        assert_eq!(
            last.reply,
            Some(reply_read(at)),
            "a failure loses the reply"
        );
        keep(&kept, &answering(2.25), at, 1, None);
        assert_eq!(kept_in(&kept).unwrap().reply, None);
        std::fs::remove_dir_all(scratch("kept")).unwrap();
    }

    #[test]
    fn a_reply_over_half_an_hour_old_is_not_shown() {
        let now = SystemTime::now();
        let here = answering(0.0);
        let minutes = |minutes: u64| Duration::from_secs(minutes * 60);
        let shown = |at| reply_read(at).weather(&here, now).is_some();
        assert!(shown(now - minutes(29)));
        assert!(!shown(now - minutes(31)));
        // A clock set back leaves a reply from a time still to come.
        assert!(!shown(now + minutes(60)));
    }

    #[test]
    fn a_file_that_cannot_be_read_as_kept_is_ignored() {
        let dir = scratch("broken");
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("words"), "not a time").unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(dir.join("pipe"))
            .status();
        assert!(made.unwrap().success());
        for name in ["missing", "folder", "words", "pipe"] {
            let (done, finished) = std::sync::mpsc::channel();
            let file = dir.join(name);
            std::thread::spawn(move || done.send(kept_in(&file).is_none()));
            let got = finished.recv_timeout(Duration::from_secs(5));
            assert_eq!(got, Ok(true), "{name}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_hours_of_the_day_and_the_time_of_the_reading_are_read() {
        let location = Location {
            latitude: 0.0,
            longitude: 0.0,
            place: None,
        };
        let read = parse(
            &location,
            r#"{"current":{"time":"2026-12-28T16:15","temperature_2m":29.0,"weather_code":2},
                "hourly":{"temperature_2m":[24.0,null,26.5]},
                "daily":{"temperature_2m_max":[31.0],"temperature_2m_min":[24.0]}}"#,
        )
        .unwrap();
        assert_eq!(read.hours, [Some(24.0), None, Some(26.5)]);
        assert_eq!(read.at, Some(16.25));
        // A reply without them is still the weather now.
        let read = parse(
            &location,
            r#"{"current":{"temperature_2m":29.0,"weather_code":2},"daily":{"temperature_2m_max":[],"temperature_2m_min":[]}}"#,
        )
        .unwrap();
        assert_eq!((read.hours.len(), read.at), (0, None));
    }

    #[test]
    fn a_reply_without_its_hours_is_still_the_weather() {
        let location = Location {
            latitude: 0.0,
            longitude: 0.0,
            place: None,
        };
        for hourly in [
            r#""hourly":null,"#,
            r#""hourly":{},"#,
            r#""hourly":{"temperature_2m":null},"#,
        ] {
            let reply = format!(
                r#"{{"current":{{"temperature_2m":29.0,"weather_code":2}},{hourly}"daily":{{"temperature_2m_max":[31.0],"temperature_2m_min":[24.0]}}}}"#
            );
            let read = parse(&location, &reply).unwrap_or_else(|err| panic!("{hourly} {err}"));
            assert!(read.hours.is_empty());
        }
    }

    #[test]
    fn now_is_placed_between_the_days_low_and_high() {
        assert_eq!(share(29.0, 24.0, 31.0), Some(5.0 / 7.0));
        assert_eq!(share(33.0, 24.0, 31.0), Some(1.0));
        assert_eq!(share(20.0, 24.0, 31.0), Some(0.0));
        assert_eq!(share(24.0, 24.0, 24.0), Some(0.5));
        assert_eq!(share(24.0, f64::NAN, 31.0), None);
    }

    #[test]
    fn the_sky_is_drawn_as_the_words_say_it() {
        assert_eq!(sky(0), Sky::Sun);
        assert_eq!(sky(2), Sky::SunAndCloud);
        for code in [3, 45, 63, 95] {
            assert_eq!(sky(code), Sky::Cloud, "{code}");
        }
    }

    #[test]
    fn now_is_on_the_curve_between_its_two_hours() {
        let hours = [Some(24.0), Some(26.0), None, Some(20.0)];
        assert_eq!(on_curve(&hours, 0.25), Some(24.5));
        assert_eq!(on_curve(&hours, 1.0), Some(26.0));
        // Past the last hour of the day it stays there; beside a missing one there is nothing to draw on.
        assert_eq!(on_curve(&hours, 3.75), Some(20.0));
        assert_eq!(on_curve(&hours, 1.5), None);
        assert_eq!(on_curve(&[], 1.0), None);
    }

    #[test]
    fn a_test_never_asks_open_meteo() {
        let location = Location {
            latitude: 0.0,
            longitude: 0.0,
            place: None,
        };
        assert_eq!(
            fetch_from(&location, None).err().as_deref(),
            Some(NOT_ASKED)
        );
    }

    /// The place was changed while an answer was on its way: that answer is for nowhere now.
    #[test]
    fn an_answer_for_a_place_no_longer_wanted_is_dropped() {
        let (old, new) = (
            answering(31.5),
            Location {
                latitude: 32.5,
                longitude: 0.0,
                place: None,
            },
        );
        let kept = scratch("late").join("autark/weather-last.json");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let asked = Rc::new(Cell::new(None));
                let weather = Shared::new(None);
                run_a_moment(&context, &new, &asked, &kept, &weather);
                // Its own attempt fails, however long that takes on a busy machine.
                let start = Instant::now();
                while FAILED.get() == 0 {
                    assert!(start.elapsed() < Duration::from_secs(5), "never asked");
                    context.iteration(false);
                }
                let before = (asked.get(), FAILED.get());
                context.block_on(ask(old, weather.clone(), asked.clone(), kept.clone()));
                assert_eq!(temperature(&weather), None);
                assert!(kept_in(&kept).unwrap().is_for(&new));
                assert_eq!((asked.get(), FAILED.get()), before);
            })
            .unwrap();
        std::fs::remove_dir_all(scratch("late")).unwrap();
    }

    /// The count of failures is read from a file, which may say anything.
    #[test]
    fn a_count_of_failures_at_its_end_stays_there() {
        let here = Location {
            latitude: 33.5,
            longitude: 0.0,
            place: None,
        };
        let kept = scratch("count").join("autark/weather-last.json");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let (asked, weather) = (Rc::new(Cell::new(None)), Shared::new(None));
                run_a_moment(&context, &here, &asked, &kept, &weather);
                FAILED.set(u32::MAX);
                context.block_on(ask(here.clone(), weather, asked, kept.clone()));
                assert_eq!(FAILED.get(), u32::MAX);
            })
            .unwrap();
        std::fs::remove_dir_all(scratch("count")).unwrap();
    }

    #[test]
    fn behind_a_window_the_range_passed_is_in_the_one_ink() {
        assert_eq!(so_far(false), "sun");
        assert_eq!(so_far(true), "accent");
    }
}
