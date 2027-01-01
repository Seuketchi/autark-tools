//! A stand-in for `autark-manor`, for the widgets' looks: `fake_manor --private-bus [state]` on a private session bus.
//! It tells the wall of `autark-manor/tests/fixtures`, moved to the day `AUTARK_WIDGETS_NOW` names (today without it).
//! `state` is `ok` (the default), `empty` (the wall says it has nothing), `stale` or `offline` (the last reading is two
//! hours old), `refused`, `locked`, `bad`, `waiting` or `unconfigured`. It counts the watchers by bus name, as the real
//! service does, and prints the count to stderr at each change.

use std::collections::HashSet;

use autark_manor::model::{Snapshot, State, Summary};
use gtk::glib::DateTime;
use serde_json::{Value, json};

#[path = "fake/guard.rs"]
mod guard;

const BOARD: &str = include_str!("../../autark-manor/tests/fixtures/alfred.json");
const PLAN: &str = include_str!("../../autark-manor/tests/fixtures/kitchen-plan.json");
const FRIDGE: &str = include_str!("../../autark-manor/tests/fixtures/fridge-summary.json");
const PLUG: &str = include_str!("../../autark-manor/tests/fixtures/plug-history.json");
/// The morning the fixtures are about.
const THEN: &str = "2026-12-22T09:00:00+08:00";

struct Manor {
    snapshot: String,
    watchers: HashSet<String>,
}

#[zbus::interface(name = "org.autark.Manor1")]
impl Manor {
    fn snapshot(&self) -> String {
        self.snapshot.clone()
    }

    fn watch(&mut self, #[zbus(header)] header: zbus::message::Header<'_>) {
        let who = header.sender().map(|s| s.to_string()).unwrap_or_default();
        self.watchers.insert(who);
        eprintln!("fake_manor: watch -> {} watching", self.watchers.len());
    }

    fn unwatch(&mut self, #[zbus(header)] header: zbus::message::Header<'_>) {
        let who = header.sender().map(|s| s.to_string()).unwrap_or_default();
        self.watchers.remove(&who);
        eprintln!("fake_manor: unwatch -> {} watching", self.watchers.len());
    }
}

/// `GET /manor/summary` as the wall would answer at `now`, from the fixtures.
fn wall(now: &DateTime, empty: bool) -> Result<Value, Box<dyn std::error::Error>> {
    let then = DateTime::from_iso8601(THEN, None)?;
    let date = |at: &DateTime| at.format("%Y-%m-%d").map(String::from);
    let today = date(now)?;
    let time = now.format("%H:%M")?;
    let day = now.format("%a")?;
    if empty {
        return Ok(json!({
            "at": now.to_unix(),
            "calendar": [],
            "chores": {"list": [], "done": 0, "total": 0},
            "groceries": [],
            "meal": {"day": day.as_str(), "dinner": null},
        }));
    }
    let board: Value = serde_json::from_str(BOARD)?;
    let plan: Value = serde_json::from_str(PLAN)?;
    let fridge: Value = serde_json::from_str(FRIDGE)?;
    let plug: Value = serde_json::from_str(PLUG)?;

    // Each event as many days from today as it was from the fixtures' day; what is over is left out.
    let midnight = |at: &str| DateTime::from_iso8601(&format!("{at}T00:00:00Z"), None);
    let days = (midnight(&today)?.to_unix() - midnight(&date(&then)?)?.to_unix()) / 86_400;
    let mut events = Vec::new();
    for event in board["cal"].as_array().into_iter().flatten() {
        let mut event = event.clone();
        let on = midnight(event["date"].as_str().unwrap_or_default())?.add_days(days as i32)?;
        let on = date(&on)?;
        let to_come =
            event["allday"] == true || event["time"].as_str().is_some_and(|at| at >= time.as_str());
        if on > today || (on == today && to_come) {
            event["date"] = json!(on);
            events.push(event);
        }
    }
    events.sort_by_key(|e| (e["date"].to_string(), e["time"].to_string()));

    // Done today, out of those and the ones still due.
    let start = then.to_unix() - 9 * 3600;
    let every = board["chores_all"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let done = |chore: &&Value| chore["since"].as_i64().is_some_and(|at| at >= start);
    let due = |chore: &&Value| chore["due"] == true && !done(chore);
    let finished = every.iter().filter(done).count();
    let total = finished + every.iter().filter(due).count();

    let dinner = plan["menu"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row[0] == day.as_str()))
        .map(|row| row[3].clone());

    // The plug's log, moved so that its last reading is as long before `now` as it was before the fixtures' morning.
    let shift = now.to_unix() - then.to_unix();
    let points: Vec<(i64, f64)> = plug["points"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p[0].as_i64()? + shift, p[1].as_f64()?)))
        .collect();
    let midnight_now =
        now.to_unix() - i64::from(now.hour() * 3600 + now.minute() * 60 + now.seconds() as i32);
    let todays: Vec<&(i64, f64)> = points
        .iter()
        .filter(|(at, _)| *at >= midnight_now)
        .collect();
    let hourly: Vec<Option<f64>> = (0..24)
        .map(|hour| {
            let of: Vec<f64> = todays
                .iter()
                .filter(|(at, _)| (at - midnight_now) / 3600 == hour)
                .map(|(_, watts)| *watts)
                .collect();
            (!of.is_empty())
                .then(|| (of.iter().sum::<f64>() / of.len() as f64 * 10.0).round() / 10.0)
        })
        .collect();
    let peak = todays.iter().max_by(|a, b| a.1.total_cmp(&b.1));
    let last = points.last();

    Ok(json!({
        "at": now.to_unix(),
        "calendar": events,
        "chores": {"list": board["chores"], "done": finished, "total": total},
        "groceries": board["groceries"],
        "meal": {"day": day.as_str(), "dinner": dinner},
        "fridge": {
            "running": last.map(|(_, watts)| *watts >= 20.0),
            "duty": fridge["duty"],
            "kwh_day": fridge["kwh_day"],
            "harder_pct": fridge["harder"]["pct"],
        },
        "power": {
            "watts": last.map(|(_, watts)| *watts),
            "at": last.map(|(at, _)| *at),
            "peak_w": peak.map(|(_, watts)| *watts),
            "peak_at": peak.map(|(at, _)| *at),
            "hourly_w": hourly,
        },
    }))
}

fn snapshot(asked: &str, now: &DateTime) -> Result<Snapshot, Box<dyn std::error::Error>> {
    // How old the reading is in seconds, or none for a state that has none to show; and what went wrong.
    let (state, age, problem) = match asked {
        "ok" | "empty" => (State::Ok, Some(60), ""),
        "stale" => (State::Stale, Some(7200), ""),
        "offline" => (State::Offline, Some(7200), "The wall didn't answer."),
        "refused" => (State::Refused, None, "The wall refused the token."),
        "locked" => (State::Locked, None, "The keyring is locked."),
        "bad" => (State::Bad, None, "The reply isn't a manor summary."),
        "waiting" => (State::Waiting, None, ""),
        "unconfigured" => (State::Unconfigured, None, ""),
        _ => return Err(format!("no state '{asked}'").into()),
    };
    let summary = match age {
        Some(_) => {
            let mut summary = Summary::from_wall(&wall(now, asked == "empty")?.to_string())?;
            summary.stale = state == State::Stale;
            Some(summary)
        }
        None => None,
    };
    Ok(Snapshot {
        state,
        as_of: age.map(|age| now.to_unix() - age),
        problem: problem.to_owned(),
        summary,
    })
}

fn main() {
    let args = guard::private_bus_only(
        "fake_manor",
        "org.autark.Manor1",
        "DBUS_SESSION_BUS_ADDRESS",
    );
    let asked = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map_or("ok", String::as_str);
    let now = match std::env::var("AUTARK_WIDGETS_NOW") {
        Ok(at) if !at.is_empty() => DateTime::from_iso8601(&at, None),
        _ => DateTime::now_local(),
    };
    let served = gtk::glib::MainContext::default().block_on(async move {
        let manor = Manor {
            snapshot: serde_json::to_string(&snapshot(asked, &now?)?)?,
            watchers: HashSet::new(),
        };
        let _bus = zbus::connection::Builder::session()
            .serve_at("/org/autark/Manor1", manor)
            .name("org.autark.Manor1")
            .build()
            .await?;
        std::future::pending::<Result<(), Box<dyn std::error::Error>>>().await
    });
    if let Err(error) = served {
        eprintln!("fake_manor: {error}");
        std::process::exit(1);
    }
}
