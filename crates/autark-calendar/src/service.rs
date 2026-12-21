//! `org.autark.Calendar1`: the calendar for Kith, the Island's Calendar page and scripts, while the app runs or, with
//! `--service`, with no window, started by the session bus and gone again after it has been idle for a while. Reading
//! is open to the session; changing asks nothing here because Kith asks you first, on a card, before it calls.
//!
//! `EventsChanged` is sent when a call here added or deleted an event, and `CalendarsChanged` when a fresh read found
//! a different set of calendars. Both say only that: the listener asks again with `Agenda` or `Calendars`.

use std::sync::{Arc, Mutex};
use std::time::{Duration as Span, Instant};

use chrono::{Duration, NaiveDate};
use serde_json::json;
use zbus::object_server::SignalEmitter;

use crate::backend::{Backend, Cal};
use crate::logic;

pub const PATH: &str = "/org/autark/Calendar1";

/// How long the windowless service waits with no call before it leaves; the bus starts it again at the next one.
pub const IDLE_LIMIT: Span = Span::from_secs(120);

/// When the service was last asked for something, for the windowless mode to know when to leave.
pub struct Idle(Mutex<Instant>);

impl Default for Idle {
    fn default() -> Self {
        Idle(Mutex::new(Instant::now()))
    }
}

impl Idle {
    pub fn touch(&self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now();
    }

    /// How much longer to wait before leaving, or `None` when `limit` has passed with no call.
    pub fn left(&self, limit: Span) -> Option<Span> {
        remaining(
            self.0.lock().unwrap_or_else(|p| p.into_inner()).elapsed(),
            limit,
        )
    }
}

/// What is left of `limit` after `idle` with no call; `None` once it is used up.
pub fn remaining(idle: Span, limit: Span) -> Option<Span> {
    limit.checked_sub(idle).filter(|left| !left.is_zero())
}

/// Which calendars there are, by account and address: what `CalendarsChanged` is about.
fn calendar_keys(calendars: &[Cal]) -> Vec<(String, String, String)> {
    let mut keys: Vec<_> = calendars
        .iter()
        .map(|cal| (cal.account.clone(), cal.url.clone(), cal.name.clone()))
        .collect();
    keys.sort();
    keys
}

pub struct Service {
    pub backend: Arc<Backend>,
    pub idle: Arc<Idle>,
}

fn failed(why: String) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(why)
}

fn day(text: &str) -> zbus::fdo::Result<NaiveDate> {
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
        .map_err(|_| failed(format!("“{text}” isn't a day like 2026-10-19")))
}

#[zbus::interface(name = "org.autark.Calendar1")]
impl Service {
    /// The calendars, as JSON: `[{"account","name","url","color"}]`.
    async fn calendars(&self) -> String {
        self.idle.touch();
        let list: Vec<_> = self.backend.snapshot().iter().map(|cal| json!({ "account": cal.account_name, "name": cal.name, "url": cal.url, "color": cal.color })).collect();
        json!(list).to_string()
    }

    /// The events on `days` days from `from` (`YYYY-MM-DD`), as JSON, soonest first, fetched fresh. Each has the `day`
    /// it is listed under (an event of several days is listed under each), so that a caller can group by it.
    async fn agenda(
        &self,
        from: String,
        days: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<String> {
        self.idle.touch();
        let (first, days) = (day(&from)?, i64::from(days.clamp(1, 62)));
        let before = calendar_keys(&self.backend.snapshot());
        let backend = self.backend.clone();
        let problems = blocking::unblock(move || {
            backend.refresh(first - Duration::days(1), first + Duration::days(days + 1))
        })
        .await;
        self.idle.touch();
        if before != calendar_keys(&self.backend.snapshot()) {
            let _ = Self::calendars_changed(&emitter).await;
        }
        if let Some(why) = problems
            .first()
            .filter(|_| self.backend.snapshot().is_empty())
        {
            return Err(failed(why.clone()));
        }
        let mut events = Vec::new();
        for offset in 0..days {
            let date = first + Duration::days(offset);
            for cal in self.backend.snapshot() {
                for stored in &cal.resources {
                    for showing in
                        logic::showings(&stored.parsed, &stored.url, &cal.name, &cal.color, date)
                    {
                        events.push(entry(&showing, date));
                    }
                }
            }
        }
        Ok(json!(events).to_string())
    }

    /// Adds an event to the calendar at `calendar` (its `url` from `Calendars`). With empty `start` and `end`
    /// it is all day. Returns the event's ID.
    // The arguments are the D-Bus method's signature, which other programs call, so they stay as they are.
    #[allow(clippy::too_many_arguments)]
    async fn create_event(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        title: String,
        date: String,
        start: String,
        end: String,
        place: String,
        notes: String,
    ) -> zbus::fdo::Result<String> {
        self.idle.touch();
        let date = day(&date)?;
        let times = if start.trim().is_empty() {
            None
        } else {
            Some((
                logic::parse_time(&start)
                    .ok_or_else(|| failed(format!("“{start}” isn't a time like 09:30")))?,
                logic::parse_time(&end)
                    .ok_or_else(|| failed(format!("“{end}” isn't a time like 10:30")))?,
            ))
        };
        let uid = crate::editor::new_uid();
        let mut event = logic::new_event(&uid, title.trim(), date, times, 1);
        event.location = place;
        event.description = notes;
        let cal = self
            .backend
            .snapshot()
            .into_iter()
            .find(|cal| cal.url == calendar)
            .ok_or_else(|| failed("no such calendar".to_owned()))?;
        let backend = self.backend.clone();
        blocking::unblock(move || backend.create(&cal.account, &cal.url, event))
            .await
            .map_err(failed)?;
        let _ = Self::events_changed(&emitter).await;
        Ok(uid)
    }

    /// Deletes the event whose `resource` an agenda entry gave.
    async fn delete_event(
        &self,
        resource: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        self.idle.touch();
        let backend = self.backend.clone();
        blocking::unblock(move || backend.delete(&resource))
            .await
            .map_err(failed)?;
        let _ = Self::events_changed(&emitter).await;
        Ok(())
    }

    /// An event was added or deleted through this service: ask `Agenda` again.
    #[zbus(signal)]
    async fn events_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// The set of calendars is not what it was: ask `Calendars` (and `Agenda`) again.
    #[zbus(signal)]
    async fn calendars_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// One event of `Agenda`, as JSON: the showing on `day`.
fn entry(showing: &logic::Showing, day: NaiveDate) -> serde_json::Value {
    json!({
        "title": showing.summary, "start": showing.start.format("%Y-%m-%dT%H:%M").to_string(), "end": showing.end.format("%Y-%m-%dT%H:%M").to_string(),
        "all_day": showing.all_day, "place": showing.location, "calendar": showing.calendar, "color": showing.color,
        "day": day.format("%Y-%m-%d").to_string(), "event": showing.uid, "resource": showing.resource,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: u32, m: u32) -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, 3)
            .unwrap()
            .and_hms_opt(h, m, 0)
            .unwrap()
    }

    #[test]
    fn the_idle_service_leaves_once_the_limit_is_used_up_and_not_before() {
        let limit = Span::from_secs(120);
        assert_eq!(remaining(Span::ZERO, limit), Some(limit));
        assert_eq!(
            remaining(Span::from_secs(90), limit),
            Some(Span::from_secs(30))
        );
        assert_eq!(remaining(limit, limit), None);
        assert_eq!(remaining(Span::from_secs(500), limit), None);
    }

    #[test]
    fn a_call_starts_the_wait_again() {
        let idle = Idle::default();
        assert!(idle.left(Span::from_secs(60)).is_some());
        assert!(idle.left(Span::ZERO).is_none());
        idle.touch();
        assert!(idle.left(Span::from_secs(60)).is_some());
    }

    #[test]
    fn an_agenda_entry_names_the_day_it_is_listed_under_and_its_colour() {
        let showing = logic::Showing {
            resource: "https://x/1.ics".into(),
            uid: "u1".into(),
            summary: "Standup".into(),
            location: "Room 4".into(),
            start: at(9, 30),
            end: at(10, 0),
            all_day: false,
            calendar: "Work".into(),
            color: "#3584e4".into(),
        };
        let day = NaiveDate::from_ymd_opt(2026, 11, 3).unwrap();
        let value = entry(&showing, day);
        assert_eq!(value["day"], "2026-11-03");
        assert_eq!(value["color"], "#3584e4");
        assert_eq!(value["start"], "2026-11-03T09:30");
        assert_eq!(value["place"], "Room 4");
        assert_eq!(value["all_day"], false);
    }

    #[test]
    fn calendars_are_the_same_set_in_any_order_and_differ_by_name_or_address() {
        let cal = |account: &str, url: &str, name: &str| Cal {
            account: account.into(),
            account_name: account.into(),
            url: url.into(),
            name: name.into(),
            color: String::new(),
            resources: Vec::new(),
        };
        let one = [
            cal("a", "https://a/1", "Work"),
            cal("b", "https://b/1", "Home"),
        ];
        let two = [
            cal("b", "https://b/1", "Home"),
            cal("a", "https://a/1", "Work"),
        ];
        assert_eq!(calendar_keys(&one), calendar_keys(&two));
        let renamed = [
            cal("a", "https://a/1", "Job"),
            cal("b", "https://b/1", "Home"),
        ];
        assert_ne!(calendar_keys(&one), calendar_keys(&renamed));
        assert_ne!(calendar_keys(&one), calendar_keys(&one[..1]));
    }
}
