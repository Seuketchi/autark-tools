//! A stand-in for `autark-calendar`'s `org.autark.Calendar1` for the Island's Calendar page: `fake_calendar
//! --private-bus` serves `Calendars` and `Agenda` with events laid out around today (one running now, one next, a
//! few every week, all-day ones), and prints each `Agenda` call to stderr so a run can see when the page asks.
//! `empty` serves no events and `down` answers `Agenda` with an error. It refuses the live session's bus, where the real
//! service owns the name.

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, Weekday};
use serde_json::{Value, json};

#[path = "fake/guard.rs"]
mod guard;

struct Control {
    empty: bool,
    down: bool,
}

const WORK: (&str, &str) = ("Work", "#3584e4");
const HOME: (&str, &str) = ("Home", "#e66100");
const BIRTHDAYS: (&str, &str) = ("Birthdays", "#9141ac");

fn event(
    title: &str,
    day: NaiveDate,
    start: NaiveDateTime,
    end: NaiveDateTime,
    all_day: bool,
    place: &str,
    calendar: (&str, &str),
) -> Value {
    let stamp = |at: NaiveDateTime| at.format("%Y-%m-%dT%H:%M").to_string();
    json!({
        "title": title, "start": stamp(start), "end": stamp(end), "all_day": all_day, "place": place,
        "calendar": calendar.0, "color": calendar.1, "day": day.format("%Y-%m-%d").to_string(),
        "event": format!("{title}-{day}"), "resource": format!("https://fake/{title}-{day}.ics"),
    })
}

/// What is on `day`: the same pattern every week, and around the clock for today.
fn on_day(day: NaiveDate, now: NaiveDateTime) -> Vec<Value> {
    let at = |h: u32, m: u32| day.and_hms_opt(h, m, 0).unwrap();
    let mut events = Vec::new();
    if day.day().is_multiple_of(9) {
        events.push(event(
            "Birthday: Ada",
            day,
            at(0, 0),
            at(0, 0) + Duration::days(1),
            true,
            "",
            BIRTHDAYS,
        ));
    }
    if day.day() == 15 {
        events.push(event(
            "Rent due",
            day,
            at(0, 0),
            at(0, 0) + Duration::days(1),
            true,
            "",
            HOME,
        ));
    }
    if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
        events.push(event(
            "Standup",
            day,
            at(9, 30),
            at(9, 45),
            false,
            "Room 4",
            WORK,
        ));
    }
    if day.weekday() == Weekday::Wed {
        events.push(event(
            "Design review",
            day,
            at(14, 0),
            at(15, 0),
            false,
            "Studio",
            WORK,
        ));
    }
    if day.weekday() == Weekday::Fri {
        events.push(event(
            "Climbing",
            day,
            at(18, 30),
            at(20, 0),
            false,
            "Gym",
            HOME,
        ));
    }
    if day == now.date() {
        let minute = |t: NaiveDateTime| t.with_second_zero();
        events.push(event(
            "Budget sync",
            day,
            minute(now - Duration::minutes(20)),
            minute(now + Duration::minutes(40)),
            false,
            "Meet",
            WORK,
        ));
        events.push(event(
            "Lunch with Ada",
            day,
            minute(now + Duration::minutes(90)),
            minute(now + Duration::minutes(150)),
            false,
            "Café Nord",
            HOME,
        ));
    }
    events
}

trait SecondZero {
    fn with_second_zero(self) -> Self;
}

impl SecondZero for NaiveDateTime {
    fn with_second_zero(self) -> Self {
        use chrono::Timelike;
        self.with_second(0).unwrap_or(self)
    }
}

#[zbus::interface(name = "org.autark.Calendar1")]
impl Control {
    fn calendars(&self) -> String {
        json!([WORK, HOME, BIRTHDAYS].map(|(name, color)| json!({
            "account": "fake", "name": name, "url": format!("https://fake/{name}/"), "color": color,
        })))
        .to_string()
    }

    fn agenda(&self, from: String, days: u32) -> zbus::fdo::Result<String> {
        eprintln!("fake_calendar: agenda({from}, {days})");
        if self.down {
            return Err(zbus::fdo::Error::Failed(
                "the accounts service: not running".into(),
            ));
        }
        let first = NaiveDate::parse_from_str(&from, "%Y-%m-%d")
            .map_err(|_| zbus::fdo::Error::Failed(format!("“{from}” isn't a day")))?;
        let now = Local::now().naive_local();
        let mut events = Vec::new();
        if !self.empty {
            for offset in 0..i64::from(days.clamp(1, 62)) {
                events.extend(on_day(first + Duration::days(offset), now));
            }
        }
        Ok(json!(events).to_string())
    }

    #[zbus(signal)]
    async fn events_changed(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn calendars_changed(
        emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::Result<()>;
}

fn main() {
    let args = guard::private_bus_only("fake_calendar", "org.autark.Calendar1");
    let control = Control {
        empty: args.iter().any(|a| a == "empty"),
        down: args.iter().any(|a| a == "down"),
    };
    let served = gtk::glib::MainContext::default().block_on(async move {
        let _connection = zbus::connection::Builder::session()
            .name("org.autark.Calendar1")
            .serve_at("/org/autark/Calendar1", control)
            .build()
            .await?;
        std::future::pending::<()>().await;
        zbus::Result::Ok(())
    });
    if let Err(error) = served {
        eprintln!("fake_calendar: {error}");
        std::process::exit(1);
    }
}
