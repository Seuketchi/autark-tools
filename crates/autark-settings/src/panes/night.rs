//! Display › Night light: edits `nightlight.toml`, then has the daemon reload it; "Turn on now" and the status
//! line go through `org.autark.NightLight1`.

use std::cell::{Cell, RefCell};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use autark_common::theme;
use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::ui::live;
use crate::{bus, config, ui};

#[zbus::proxy(
    interface = "org.autark.NightLight1",
    default_service = "org.autark.NightLight1",
    default_path = "/org/autark/NightLight1"
)]
trait NightLight {
    fn set_active(&self, on: bool) -> zbus::Result<()>;
    fn reload(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn active(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn schedule(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn manual(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn night(&self) -> zbus::Result<(i64, i64)>;
    #[zbus(property)]
    fn until(&self) -> zbus::Result<i64>;
}

const DAEMON: &str = "The night light daemon (autark-nightlight)";
const UNIT: &str = "autark-nightlight.service";

/// The chart as the design draws it: 620 wide and 152 tall, the day's line at 112 and the night's at 58.
const WIDE: f64 = 620.0;
const TALL: i32 = 152;
const DAY_Y: f64 = 112.0;
const NIGHT_Y: f64 = 58.0;
const SCHEDULES: [(&str, &str); 3] = [
    ("sun", "Sunset to sunrise"),
    ("custom", "Custom"),
    ("off", "Off"),
];

struct Night {
    proxy: RefCell<Option<NightLightProxy<'static>>>,
    group: gtk::Box,
    /// What the night light is doing now, written on the chart.
    status: gtk::Label,
    chart: Chart,
    /// Holds the notice that the daemon isn't running.
    gone: gtk::Box,
    error: gtk::Label,
    /// The location row's note, which gives tonight's sunset and sunrise.
    sun_note: RefCell<Option<gtk::Label>>,
    now: RefCell<Option<gtk::Switch>>,
    /// Set while the switch is moved to match the daemon, so that isn't sent back as a request.
    syncing: Cell<bool>,
    debounce: ui::Debounce,
}

pub fn build() -> gtk::Box {
    let group = ui::group();
    let status = gtk::Label::new(None);
    status.add_css_class("night-said");
    status.set_halign(gtk::Align::Start);
    status.set_valign(gtk::Align::Start);
    let chart = Chart::new();
    chart.frame.add_overlay(&status);
    let gone = gtk::Box::new(gtk::Orientation::Vertical, 0);
    gone.set_visible(false);
    let error = ui::note("");
    error.add_css_class("error");
    error.set_visible(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.append(&chart.frame);
    body.append(&gone);
    body.append(&error);
    body.append(&group);
    let section = ui::section("Night light", None, &body);
    let night = Rc::new(Night {
        proxy: RefCell::default(),
        group,
        status,
        chart,
        gone,
        error,
        sun_note: RefCell::default(),
        now: RefCell::default(),
        syncing: Cell::new(false),
        debounce: ui::Debounce::saving(),
    });
    night.rows();
    // The line for now moves along.
    let area = night.chart.area.downgrade();
    glib::timeout_add_seconds_local(60, move || {
        let Some(area) = area.upgrade() else {
            return glib::ControlFlow::Break;
        };
        area.queue_draw();
        glib::ControlFlow::Continue
    });
    glib::spawn_future_local(watch(night));
    section
}

/// Tonight on a line from one noon to the next: how warm the screen is at each hour, and now.
struct Chart {
    frame: gtk::Overlay,
    area: gtk::DrawingArea,
    /// The hours the night starts and ends.
    edges: Rc<Cell<Option<(f64, f64)>>>,
    /// Warm all along: turned on by hand with no schedule.
    full: Rc<Cell<bool>>,
    /// What is written under each end of the night.
    words: [gtk::Label; 2],
}

impl Chart {
    fn new() -> Chart {
        let frame = live::picture(TALL);
        let area = gtk::DrawingArea::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        theme::redraw_on_change(&area);
        frame.add_overlay(&area);
        let edges: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
        let full: Rc<Cell<bool>> = Rc::default();
        let under = gtk::Fixed::new();
        frame.add_overlay(&under);
        let words = [0, 1].map(|_| {
            let label = gtk::Label::new(None);
            label.add_css_class("night-edge");
            label.set_size_request(120, -1);
            under.put(&label, 0.0, DAY_Y + 7.0);
            label
        });
        area.set_draw_func({
            let (edges, full) = (edges.clone(), full.clone());
            move |_, cr, width, _| draw(cr, f64::from(width), edges.get(), full.get())
        });
        area.connect_resize({
            let (edges, words) = (edges.clone(), words.clone());
            move |_, width, _| place(&under, &words, edges.get(), f64::from(width))
        });
        Chart {
            frame,
            area,
            edges,
            full,
            words,
        }
    }

    /// Draws the night from `edges`, with `said` under its ends.
    fn show(&self, edges: Option<(f64, f64)>, full: bool, said: [String; 2]) {
        self.edges.set(edges);
        self.full.set(full);
        for (label, said) in self.words.iter().zip(&said) {
            label.set_label(said);
            label.set_visible(edges.is_some());
        }
        if let Some(under) = self.words[0].parent().and_downcast::<gtk::Fixed>() {
            place(&under, &self.words, edges, f64::from(self.area.width()));
        }
        self.area.queue_draw();
    }
}

fn place(under: &gtk::Fixed, words: &[gtk::Label; 2], edges: Option<(f64, f64)>, width: f64) {
    let Some((start, end)) = edges else {
        return;
    };
    let width = if width > 0.0 { width } else { WIDE };
    for (label, hour) in words.iter().zip([start, end]) {
        under.move_(label, chart_x(hour) * width / WIDE - 60.0, DAY_Y + 7.0);
    }
}

fn draw(cr: &gtk::cairo::Context, width: f64, edges: Option<(f64, f64)>, full: bool) {
    let look = theme::look();
    let across = width / WIDE;
    let paint = |colour: &str, alpha: f32| {
        if let Ok(rgba) = gtk::gdk::RGBA::parse(theme::now(colour)) {
            cr.set_source_rgba(
                rgba.red().into(),
                rgba.green().into(),
                rgba.blue().into(),
                alpha.into(),
            );
        }
    };
    let (from, to) = (23.0, 596.0);
    cr.set_line_width(1.0);
    cr.move_to(from * across, DAY_Y);
    cr.line_to(to * across, DAY_Y);
    paint(&look.palette.text, 0.3);
    let _ = cr.stroke();

    let warm = |hour: f64| match edges {
        _ if full => Some(1.0),
        Some((start, end)) => Some(warmth(hour, start, end)),
        None => None,
    };
    let height = |warm: f64| DAY_Y - warm * (DAY_Y - NIGHT_Y);
    if edges.is_some() || full {
        // Only where it is warm at all, so no line lies along the day.
        let points: Vec<(f64, f64)> = (0..=286)
            .map(|step| from + f64::from(step) * 2.0)
            .filter_map(|x| {
                let warm = warm(12.0 + (x - from) / (to - from) * 24.0)?;
                (warm > 0.0).then(|| (x * across, height(warm)))
            })
            .collect();
        let mut runs: Vec<&[(f64, f64)]> = Vec::new();
        let mut start = 0;
        for index in 1..=points.len() {
            if index == points.len() || points[index].0 - points[index - 1].0 > 3.0 * across {
                runs.push(&points[start..index]);
                start = index;
            }
        }
        for run in runs.into_iter().filter(|run| !run.is_empty()) {
            let trace = || {
                cr.new_path();
                cr.move_to(run[0].0, DAY_Y);
                for (x, y) in run {
                    cr.line_to(*x, *y);
                }
                cr.line_to(run[run.len() - 1].0, DAY_Y);
            };
            trace();
            paint(&look.palette.sys_orange, 0.22);
            let _ = cr.fill();
            trace();
            cr.set_line_width(2.0);
            paint(&look.palette.warning, 1.0);
            let _ = cr.stroke();
        }
    }

    let Ok(now) = glib::DateTime::now_local() else {
        return;
    };
    let now = f64::from(now.hour()) + f64::from(now.minute()) / 60.0;
    let Some(warm) = warm(now) else {
        return;
    };
    let x = chart_x(now) * across;
    cr.set_line_width(1.5);
    cr.move_to(x, NIGHT_Y - 14.0);
    cr.line_to(x, DAY_Y);
    paint(&look.palette.text, 1.0);
    let _ = cr.stroke();
    live::disc(cr, x, height(warm), 6.0, &look.palette.warning);
}

async fn watch(night: Rc<Night>) {
    let connected = async {
        let connection = bus::session().await?;
        // Read fresh each time: the daemon only signals Active, Manual and Temperature changing.
        let proxy = NightLightProxy::builder(&connection)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await?;
        // Fails here, rather than later, when the daemon isn't running.
        proxy.active().await?;
        Ok::<_, zbus::Error>(proxy)
    };
    let proxy = match connected.await {
        Ok(proxy) => proxy,
        Err(error) => {
            eprintln!("settings: night light: {error}");
            night.stopped();
            return;
        }
    };
    // An uncached proxy never sends property change streams, so the daemon's PropertiesChanged is followed
    // directly: the Island's toggle, a sunset and a reload all show here while the pane is open.
    let changes = async {
        zbus::fdo::PropertiesProxy::builder(proxy.inner().connection())
            .destination("org.autark.NightLight1")
            .path("/org/autark/NightLight1")
            .build()
            .await?
            .receive_properties_changed()
            .await
    };
    let changes = changes.await;
    *night.proxy.borrow_mut() = Some(proxy);
    night.refresh().await;
    let Ok(mut changes) = changes else {
        return;
    };
    while let Some(signal) = changes.next().await {
        // The temperature moves every few seconds while fading; nothing here shows it.
        let shown = signal.args().is_ok_and(|args| {
            args.changed_properties()
                .keys()
                .any(|name| *name != "Temperature")
        });
        if shown {
            night.refresh().await;
        }
    }
}

/// The local hour of the day at `unix`, with its minutes as a part.
fn hour_of(unix: i64) -> Option<f64> {
    let time = glib::DateTime::from_unix_local(unix).ok()?;
    Some(f64::from(time.hour()) + f64::from(time.minute()) / 60.0)
}

/// Starts a daemon through its unit, or by itself (`program` with `args`) where the unit isn't installed.
pub(super) fn start_service(unit: &str, program: &str, args: &[&str]) -> Result<(), String> {
    let restarted = Command::new("systemctl")
        .args(["--user", "restart", unit])
        .status();
    if restarted.is_ok_and(|status| status.success()) {
        return Ok(());
    }
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|error| error.to_string())
}

fn clock(unix: i64) -> String {
    glib::DateTime::from_unix_local(unix)
        .and_then(|time| time.format("%H:%M"))
        .map(|text| text.to_string())
        .unwrap_or_default()
}

impl Night {
    fn fail(&self, message: &str) {
        self.error.set_label(message);
        self.error.set_visible(true);
    }

    /// The daemon isn't running: says so, and offers to start it. What is set stays in reach.
    fn stopped(self: &Rc<Self>) {
        self.status.set_label("Off");
        self.chart.area.set_opacity(0.45);
        let night = Rc::downgrade(self);
        let restart = ui::button("Restart it", move |_| {
            if let Some(night) = night.upgrade() {
                night.restart();
            }
        });
        restart.add_css_class("suggested");
        ui::clear(&self.gone);
        self.gone.append(&ui::notice(
            "Night light isn’t running",
            Some("Your schedule is kept and starts again with it."),
            Some(&restart),
        ));
        self.gone.set_visible(true);
    }

    fn restart(self: &Rc<Self>) {
        let night = self.clone();
        self.gone.set_sensitive(false);
        glib::spawn_future_local(async move {
            let started =
                gio::spawn_blocking(|| start_service(UNIT, "autark-nightlight", &["daemon"]))
                    .await
                    .unwrap_or_else(|_| Err("it stopped unexpectedly".to_owned()));
            // Time to take its name on the bus.
            glib::timeout_future_seconds(1).await;
            night.gone.set_sensitive(true);
            match started {
                Ok(()) => {
                    night.gone.set_visible(false);
                    night.error.set_visible(false);
                    night.chart.area.set_opacity(1.0);
                    watch(night).await;
                }
                Err(error) => night.fail(&format!("Couldn't start the night light: {error}")),
            }
        });
    }

    /// Reads the daemon's state into the status line, the sun times and the switch.
    async fn refresh(self: &Rc<Self>) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let (Ok(active), Ok(schedule), Ok(until), Ok(night)) = (
            proxy.active().await,
            proxy.schedule().await,
            proxy.until().await,
            proxy.night().await,
        ) else {
            return;
        };
        let sun = schedule == "sun";
        let status = match (active, until) {
            (true, 0) => "On until you turn it off".to_owned(),
            (true, until) if sun && until == night.1 => {
                format!("On until sunrise, {}", clock(until))
            }
            (true, until) => format!("On until {}", clock(until)),
            (false, 0) => "Off".to_owned(),
            (false, until) if sun && until == night.0 => {
                format!("Comes on at sunset, {}", clock(until))
            }
            (false, until) => format!("Comes on at {}", clock(until)),
        };
        self.status.set_label(&status);
        let edges = (schedule != "off" && night != (0, 0))
            .then(|| Some((hour_of(night.0)?, hour_of(night.1)?)))
            .flatten();
        let ends = if sun {
            ["Sunset", "Sunrise"]
        } else {
            ["From", "To"]
        };
        self.chart.show(
            edges,
            schedule == "off" && active,
            [
                format!("{} {}", ends[0], clock(night.0)),
                format!("{} {}", ends[1], clock(night.1)),
            ],
        );
        if let Some(note) = self.sun_note.borrow().as_ref() {
            note.set_label(&if sun && night != (0, 0) {
                format!(
                    "Stays on this laptop. Sunset {}, sunrise {}",
                    clock(night.0),
                    clock(night.1)
                )
            } else {
                "Stays on this laptop. Until both are set, the custom times are used".to_owned()
            });
        }
        if let Some(switch) = self.now.borrow().as_ref() {
            switch.set_sensitive(true);
            if switch.is_active() != active {
                self.syncing.set(true);
                switch.set_active(active);
                self.syncing.set(false);
            }
        }
    }

    fn rows(self: &Rc<Self>) {
        ui::clear(&self.group);
        let document = config::read("nightlight");
        let schedule = config::get_str(&document, "schedule").unwrap_or_else(|| "sun".into());

        let night = self.clone();
        let segmented = ui::segmented(&SCHEDULES, &schedule, move |value| {
            let value = value.to_owned();
            night.write(move |document| config::set_in(document, "schedule", value));
            // Show the rows that go with it, after this button's own handler is done.
            let night = night.clone();
            glib::idle_add_local_once(move || night.rows());
        });
        self.group.append(&ui::row("Schedule", None, &segmented));

        *self.sun_note.borrow_mut() = None;
        match schedule.as_str() {
            "sun" => {
                let fields = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                for (key, limit) in [("latitude", 90.0), ("longitude", 180.0)] {
                    let text = config::get_float(&document, key)
                        .map(|value| value.to_string())
                        .unwrap_or_default();
                    let night = self.clone();
                    let entry = ui::field(&text, 7, move |text| {
                        let text = text.trim().replace(',', ".");
                        if text.is_empty() {
                            night.write(move |document| config::remove_in(document, key));
                            return true;
                        }
                        let Some(value) = text
                            .parse::<f64>()
                            .ok()
                            .filter(|value| value.abs() <= limit)
                        else {
                            return false;
                        };
                        night.write(move |document| config::set_in(document, key, value));
                        true
                    });
                    entry.set_placeholder_text(Some(if key == "latitude" {
                        "Latitude"
                    } else {
                        "Longitude"
                    }));
                    ui::name(
                        &entry,
                        if key == "latitude" {
                            "Latitude"
                        } else {
                            "Longitude"
                        },
                    );
                    fields.append(&entry);
                }
                let row = ui::row("Location", Some("Stays on this laptop"), &fields);
                // The note under "Location" gets the sun times once the daemon gives them.
                *self.sun_note.borrow_mut() = row
                    .first_child()
                    .and_then(|label| label.last_child())
                    .and_downcast::<gtk::Label>();
                self.group.append(&row);
            }
            "custom" => {
                let times = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                for (index, (key, fallback)) in
                    [("from", "22:00"), ("to", "07:00")].into_iter().enumerate()
                {
                    if index == 1 {
                        times.append(&ui::note("to"));
                    }
                    let text = config::get_str(&document, key).unwrap_or_else(|| fallback.into());
                    let night = self.clone();
                    let entry = ui::field(&text, 5, move |text| {
                        let Some(time) = parse_time(text) else {
                            return false;
                        };
                        night.write(move |document| config::set_in(document, key, time));
                        true
                    });
                    ui::name(&entry, if key == "from" { "From" } else { "To" });
                    times.append(&entry);
                }
                self.group.append(&ui::row("From", None, &times));
            }
            _ => {}
        }

        let temperature = config::get_int(&document, "temperature")
            .unwrap_or(4000)
            .clamp(2500, 6000);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let value = gtk::Label::new(Some(&format!("{temperature} K")));
        value.add_css_class("value");
        value.set_width_chars(6);
        value.set_xalign(1.0);
        let night = self.clone();
        let slider = ui::slider(2500.0, 6000.0, 100.0, temperature as f64, "More", "Less", {
            let value = value.clone();
            move |kelvin| {
                let kelvin = ((kelvin / 100.0).round() * 100.0) as i64;
                value.set_label(&format!("{kelvin} K"));
                let night = night.clone();
                night
                    .clone()
                    .debounce
                    .run(Duration::from_millis(300), move || {
                        night.write(move |document| config::set_in(document, "temperature", kelvin))
                    });
            }
        });
        line.append(&slider);
        line.append(&value);
        self.group.append(&ui::row("Warmth", None, &line));

        // The fade is between the day's colour and the night's, so with no schedule there is none.
        if schedule != "off" {
            let current = config::get_int(&document, "fade_minutes").unwrap_or(30);
            let options = fade_options(current);
            let options: Vec<(&str, &str)> = options
                .iter()
                .map(|(value, label)| (value.as_str(), label.as_str()))
                .collect();
            let night = self.clone();
            let fade = ui::choice(&options, &current.to_string(), move |value| {
                let minutes: i64 = value.parse().unwrap_or(30);
                night.write(move |document| config::set_in(document, "fade_minutes", minutes))
            });
            ui::name(&fade, "Fade in and out over");
            self.group.append(&ui::row(
                "Fade in and out over",
                Some("How long the colour takes to change at each end of the night"),
                &fade,
            ));
        }

        let note = if schedule == "off" {
            "Stays on until you turn it off"
        } else {
            "Until the schedule next changes"
        };
        let night = self.clone();
        let switch = ui::switch(false, move |on| {
            if night.syncing.get() {
                return;
            }
            let Some(proxy) = night.proxy.borrow().clone() else {
                return;
            };
            let night = night.clone();
            glib::spawn_future_local(async move {
                if let Err(error) = proxy.set_active(on).await {
                    night.fail(&bus::message(error, DAEMON));
                }
                night.refresh().await;
            });
        });
        switch.set_sensitive(self.proxy.borrow().is_some());
        self.group
            .append(&ui::row("Turn on now", Some(note), &switch));
        *self.now.borrow_mut() = Some(switch);
        let night = self.clone();
        glib::spawn_future_local(async move { night.refresh().await });
    }

    /// Changes `nightlight.toml` and has the daemon read it again, keeping a by-hand on or off as it was.
    fn write(self: &Rc<Self>, change: impl FnOnce(&mut toml_edit::DocumentMut)) {
        if let Err(error) = config::edit("nightlight", change) {
            self.fail(&error);
            return;
        }
        self.error.set_visible(false);
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let night = self.clone();
        glib::spawn_future_local(async move {
            let by_hand = match proxy.manual().await {
                Ok(true) => proxy.active().await.ok(),
                _ => None,
            };
            if let Err(error) = proxy.reload().await {
                night.fail(&bus::message(error, DAEMON));
                return;
            }
            if let Some(on) = by_hand {
                let _ = proxy.set_active(on).await;
            }
            night.refresh().await;
        });
    }
}

/// "7:30" or "07:30" as "07:30".
fn parse_time(text: &str) -> Option<String> {
    let (hours, minutes) = text.trim().split_once(':')?;
    let (hours, minutes): (u32, u32) = (hours.parse().ok()?, minutes.parse().ok()?);
    (hours < 24 && minutes < 60).then(|| format!("{hours:02}:{minutes:02}"))
}

/// The fade lengths to choose from (minutes), with the file's own length added where it falls when it isn't one.
fn fade_options(current: i64) -> Vec<(String, String)> {
    let mut minutes = vec![0, 15, 30, 60, 120];
    if !minutes.contains(&current) && current > 0 {
        minutes.push(current);
        minutes.sort_unstable();
    }
    minutes
        .into_iter()
        .map(|minutes| {
            let label = match minutes {
                0 => "No fade".to_owned(),
                60 => "1 hour".to_owned(),
                120 => "2 hours".to_owned(),
                minutes => format!("{minutes} minutes"),
            };
            (minutes.to_string(), label)
        })
        .collect()
}

/// How warm the screen is at `hour` of the day, from 0 (day) to 1 (night), easing over an hour each side of sunset and
/// sunrise.
fn warmth(hour: f64, sunset: f64, sunrise: f64) -> f64 {
    let length = (sunrise - sunset).rem_euclid(24.0);
    let past = (hour - sunset).rem_euclid(24.0);
    // Hours into the night from its nearer end; below nought by day.
    let inside = if past <= length {
        past.min(length - past)
    } else {
        -(past - length).min(24.0 - past)
    };
    let part = ((inside + 1.0) / 2.0).clamp(0.0, 1.0);
    part * part * (3.0 - 2.0 * part)
}

/// Where `hour` falls on the chart, which runs from one noon to the next.
fn chart_x(hour: f64) -> f64 {
    23.0 + (hour - 12.0).rem_euclid(24.0) / 24.0 * 573.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fade_choices_keep_a_value_the_file_has() {
        let values = |current| -> Vec<String> {
            fade_options(current)
                .into_iter()
                .map(|(value, _)| value)
                .collect()
        };
        assert_eq!(values(30), ["0", "15", "30", "60", "120"]);
        // A hand-edited length stays selectable, in order, and says what it is.
        assert_eq!(values(45), ["0", "15", "30", "45", "60", "120"]);
        assert!(fade_options(45).contains(&("45".into(), "45 minutes".into())));
        assert_eq!(fade_options(0)[0].1, "No fade");
    }

    #[test]
    fn times_are_tidied() {
        assert_eq!(parse_time("7:30").as_deref(), Some("07:30"));
        assert_eq!(parse_time(" 22:00 ").as_deref(), Some("22:00"));
        assert_eq!(parse_time("24:00"), None);
        assert_eq!(parse_time("noon"), None);
    }

    #[test]
    fn the_curve_is_warm_through_the_night_and_white_by_day() {
        let (sunset, sunrise) = (17.0 + 34.0 / 60.0, 5.0 + 58.0 / 60.0);
        for (hour, expected) in [
            (0.0, 1.0),
            (20.0, 1.0),
            (12.0, 0.0),
            (sunset - 1.5, 0.0),
            (sunset, 0.5),
            (sunrise, 0.5),
            (sunrise + 1.5, 0.0),
        ] {
            let warm = warmth(hour, sunset, sunrise);
            assert!((warm - expected).abs() < 0.001, "{hour}: {warm}");
        }
        // Where the design draws sunset and sunrise.
        assert!((chart_x(sunset) - 156.0).abs() < 1.0);
        assert!((chart_x(sunrise) - 452.0).abs() < 1.0);
        assert!((chart_x(12.0) - 23.0).abs() < 0.001);
    }

    fn labels(widget: &gtk::Widget) -> Vec<String> {
        let mut all = Vec::new();
        if let Some(label) = widget.downcast_ref::<gtk::Label>()
            && label.is_visible()
        {
            all.push(label.label().to_string());
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            if next.get_visible() {
                all.extend(labels(&next));
            }
            child = next.next_sibling();
        }
        all
    }

    #[test]
    #[ignore = "needs a display and a private bus"]
    fn with_no_daemon_the_page_says_so_and_offers_to_start_it() {
        gtk::init().expect("a display");
        let section = build();
        let until = std::time::Instant::now() + Duration::from_secs(5);
        let said = loop {
            gtk::glib::MainContext::default().iteration(false);
            let said = labels(section.upcast_ref());
            if said.iter().any(|text| text == "Night light isn’t running")
                || std::time::Instant::now() > until
            {
                break said;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        for text in [
            "Night light isn’t running",
            "Your schedule is kept and starts again with it.",
            "Restart it",
            // What is set stays in reach.
            "Schedule",
            "Warmth",
        ] {
            assert!(said.iter().any(|label| label == text), "{text}: {said:?}");
        }
    }
}
