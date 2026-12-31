//! A wall that has no `/manor/summary` yet: the same tiles, made from pages it does have. Each is a pure read on
//! that server, as its own summary reads the same board and logs.

use chrono::{DateTime, FixedOffset, Timelike};
use serde_json::Value;

use crate::model::{
    Chores, EVENTS, Event, Fridge, ITEMS, Meal, Power, Summary, event, item, list, seconds, words,
    yes,
};

/// The compressor is running from this many watts, as the wall has it.
const RUNNING_W: f64 = 20.0;
/// A reading this old says nothing of whether it runs now.
const FRESH: i64 = 180;

/// The board the wall's own page draws its calendar, chores and groceries from. Making it anew takes the wall a
/// while.
pub(crate) const BOARD: &str = "/alfred";

/// The pages asked for, in the order `summary` takes their replies.
pub(crate) const PAGES: [&str; 5] = [
    BOARD,
    // The week's menu.
    "/kitchen/plan",
    // How hard the fridge works, from the plug's log.
    "/fridge/summary",
    // The plug's log: the last hour is fine enough for the reading now, the day for its hours.
    "/plug/history?h=1",
    "/plug/history?h=24",
];

/// The tiles from the replies, one for each of `PAGES`, none where a page failed. `now` is in the wall's time zone,
/// taken to be this computer's. Only what a tile shows is taken from a page.
pub(crate) fn summary(pages: [Option<Value>; 5], now: DateTime<FixedOffset>) -> Summary {
    let [board, plan, fridge, hour, day] = pages;
    let midnight = midnight(now);
    let power = power(hour.as_ref(), day.as_ref(), now.timestamp(), midnight);
    let board = board.as_ref();
    Summary {
        calendar: board.and_then(|board| calendar(board, now)),
        chores: board.and_then(|board| chores(board, midnight)),
        groceries: board.and_then(|board| list(&board["groceries"], item, ITEMS)),
        meal: plan.and_then(|plan| meal(&plan, now)),
        fridge: fridge.and_then(|page| fridge_tile(&page, power.as_ref(), now.timestamp())),
        power,
        // The board says it is old.
        stale: board.is_some_and(|board| yes(&board["stale"])),
    }
}

/// A page that failed (`failed`, in the order of `PAGES`) leaves what it gave last time, and the summary says that is
/// old.
pub(crate) fn keep(
    read: &mut Summary,
    last: &Summary,
    failed: [bool; 5],
    now: DateTime<FixedOffset>,
) {
    let [board, plan, fridge, hour, day] = failed;
    let before = read.clone();
    if board {
        read.calendar = last.calendar.as_ref().and_then(|kept| {
            let mut events = kept.clone();
            drop_past(&mut events, now);
            // None left of some: what comes next isn't known, which is not the same as nothing.
            (!events.is_empty() || kept.is_empty()).then_some(events)
        });
        read.chores.clone_from(&last.chores);
        read.groceries.clone_from(&last.groceries);
    }
    if plan {
        let today = now.format("%a").to_string();
        read.meal = last.meal.clone().filter(|meal| meal.day == today);
    }
    if fridge {
        read.fridge.clone_from(&last.fridge);
    }
    if (hour || day)
        && let Some(kept) = &last.power
    {
        let mut power = read.power.clone().unwrap_or_default();
        // The day's log may have given a reading as new as the one kept, or newer.
        if hour && kept.at > power.at {
            (power.watts, power.at) = (kept.watts, kept.at);
            // Whether it ran goes with the reading.
            if let (Some(fridge), Some(kept)) = (&mut read.fridge, &last.fridge) {
                fridge.running = kept.running;
            }
        }
        if day && kept.peak_at.is_some_and(|at| at >= midnight(now)) {
            (power.peak_w, power.peak_at) = (kept.peak_w, kept.peak_at);
            power.hourly_w.clone_from(&kept.hourly_w);
        }
        if power != Power::default() {
            read.power = Some(power);
        }
    }
    read.stale |= *read != before;
}

/// Whether the wall takes `value` as something said: its server tests an error by its truth, not its presence.
pub(crate) fn said(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(yes) => *yes,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(list) => !list.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

/// When the day of `now` began, in Unix seconds.
fn midnight(now: DateTime<FixedOffset>) -> i64 {
    now.timestamp() - i64::from(now.num_seconds_from_midnight())
}

/// Leaves today's events that are still to come or last all day, and later ones.
fn drop_past(events: &mut Vec<Event>, now: DateTime<FixedOffset>) {
    let today = now.format("%Y-%m-%d").to_string();
    let time = now.format("%H:%M").to_string();
    events.retain(|event| {
        let to_come = event.allday || event.time.as_ref().is_some_and(|at| *at >= time);
        event.date > today || (event.date == today && to_come)
    });
}

/// The next events: the first of those not yet over.
fn calendar(board: &Value, now: DateTime<FixedOffset>) -> Option<Vec<Event>> {
    if said(&board["cal_error"]) {
        return None;
    }
    let mut events = list(&board["cal"], event, usize::MAX)?;
    drop_past(&mut events, now);
    events.sort_by(|a, b| (&a.date, &a.time).cmp(&(&b.date, &b.time)));
    events.truncate(EVENTS);
    Some(events)
}

/// The names due, and of today's chores how many are done: done today, out of those and the ones still due.
fn chores(board: &Value, midnight: i64) -> Option<Chores> {
    let names = list(&board["chores"], item, ITEMS);
    let counts = board["chores_all"].as_array().map(|every| {
        let today = |chore: &Value| seconds(&chore["since"]).is_some_and(|at| at >= midnight);
        let done = every.iter().filter(|chore| today(chore)).count() as u64;
        let due = every
            .iter()
            .filter(|chore| yes(&chore["due"]) && !today(chore))
            .count() as u64;
        (done, done + due)
    });
    (names.is_some() || counts.is_some()).then(|| Chores {
        list: names,
        done: counts.map(|(done, _)| done),
        total: counts.map(|(_, total)| total),
    })
}

/// Today's dinner off the menu: rows of day, breakfast, lunch and dinner.
fn meal(plan: &Value, now: DateTime<FixedOffset>) -> Option<Meal> {
    let day = now.format("%a").to_string();
    let rows = plan["menu"].as_array()?;
    let dinner = rows
        .iter()
        .find(|row| row[0] == day.as_str())
        .and_then(|row| words(&row[3]));
    Some(Meal { day, dinner })
}

fn fridge_tile(page: &Value, power: Option<&Power>, now: i64) -> Option<Fridge> {
    // With too little logged the page says `days: 0` and nothing else.
    page["days"].as_f64().filter(|days| *days > 0.0)?;
    let watts = power.and_then(|power| power.at.filter(|at| *at >= now - FRESH).and(power.watts));
    Some(Fridge {
        running: watts.map(|watts| watts >= RUNNING_W),
        duty: page["duty"].as_f64(),
        kwh_day: page["kwh_day"].as_f64(),
        harder_pct: page["harder"]["pct"].as_f64(),
    })
}

/// The last reading from the last hour of the log, or from the day of it when that hour has none, and today's peak
/// and hours from the day. The wall only gives its log averaged, so `peak_w` is the highest of those averages (each
/// of up to about 7 minutes) and can be lower than the highest reading.
fn power(hour: Option<&Value>, day: Option<&Value>, now: i64, midnight: i64) -> Option<Power> {
    // (when, watts). A point stands for a span and is stamped at its middle, which may be yet to come.
    let points = |page: Option<&Value>| -> Vec<(i64, f64)> {
        page.and_then(|page| page["points"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|point| Some((seconds(&point[0])?.min(now), point[1].as_f64()?)))
            .collect()
    };
    let logged = points(day);
    // Neither has one: there is no log to speak of.
    let (last_at, last_watts) = points(hour).pop().or_else(|| logged.last().copied())?;
    let mut hours = [(0.0, 0u32); 24];
    let mut peak: Option<(i64, f64)> = None;
    for &(at, watts) in logged.iter().filter(|(at, _)| *at >= midnight) {
        let hour = &mut hours[((at - midnight) / 3600) as usize];
        hour.0 += watts;
        hour.1 += 1;
        if peak.is_none_or(|(_, most)| watts > most) {
            peak = Some((at, watts));
        }
    }
    let average =
        |&(sum, n): &(f64, u32)| (n > 0).then(|| (sum / f64::from(n) * 10.0).round() / 10.0);
    Some(Power {
        watts: Some(last_watts),
        at: Some(last_at),
        peak_w: peak.map(|(_, watts)| watts),
        peak_at: peak.map(|(at, _)| at),
        hourly_w: (!logged.is_empty()).then(|| hours.iter().map(average).collect()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Chores, Fridge, Meal};
    use serde_json::json;

    /// 2026-12-22 00:00 +08:00, a Tuesday.
    const MIDNIGHT: i64 = 1_797_868_800;

    /// 09:00 on the day the fixtures are about.
    fn nine() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-12-22T09:00:00+08:00").unwrap()
    }

    fn page(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn pages() -> [Option<Value>; 5] {
        [
            include_str!("../tests/fixtures/alfred.json"),
            include_str!("../tests/fixtures/kitchen-plan.json"),
            include_str!("../tests/fixtures/fridge-summary.json"),
            include_str!("../tests/fixtures/plug-history.json"),
            include_str!("../tests/fixtures/plug-history.json"),
        ]
        .map(|text| Some(page(text)))
    }

    #[test]
    fn the_board_gives_calendar_chores_and_groceries_and_nothing_else() {
        let summary = summary(pages(), nine());
        let calendar = summary.calendar.as_ref().unwrap();
        // What is over is left out, the rest is in order, and there are three at most.
        let shown: Vec<_> = calendar
            .iter()
            .map(|e| (e.date.as_str(), e.time.as_deref(), e.title.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("2026-12-22", None, "Holiday"),
                ("2026-12-22", Some("14:30"), "Dentist"),
                ("2026-12-23", Some("08:00"), "Standup"),
            ]
        );
        assert!(calendar[0].allday && calendar[0].end.is_none());
        assert_eq!(calendar[1].end.as_deref(), Some("15:00"));
        let chores = summary.chores.as_ref().unwrap();
        let names: Vec<_> = chores.list.iter().flatten().map(|c| &c.title).collect();
        assert_eq!(names, ["Dishes", "Laundry"]);
        // Floors was done today; Dishes and Laundry are still due.
        assert_eq!((chores.done, chores.total), (Some(1), Some(3)));
        let groceries: Vec<_> = summary
            .groceries
            .iter()
            .flatten()
            .map(|g| &g.title)
            .collect();
        assert_eq!(groceries, ["Rice", "Eggs"]);
        assert!(!summary.stale);
        let kept = serde_json::to_string(&summary).unwrap();
        for dropped in ["private", "987654", "peso", "ledger", "budget"] {
            assert!(!kept.contains(dropped), "{dropped} in {kept}");
        }
    }

    #[test]
    fn the_menu_gives_tonights_dinner() {
        assert_eq!(
            summary(pages(), nine()).meal,
            Some(Meal {
                day: "Tue".into(),
                dinner: Some("Soup Tue".into())
            })
        );
        let mut odd = pages();
        odd[1] = Some(json!({"menu": [["Mon", "a", "b", "c"]]}));
        assert_eq!(
            summary(odd.clone(), nine()).meal,
            Some(Meal {
                day: "Tue".into(),
                dinner: None
            })
        );
        odd[1] = Some(json!({"error": "no"}));
        assert_eq!(summary(odd, nine()).meal, None);
    }

    #[test]
    fn the_fridge_log_gives_fridge_and_power() {
        let now = MIDNIGHT + 32_400;
        let read = summary(pages(), nine());
        assert_eq!(
            read.fridge,
            Some(Fridge {
                running: Some(true),
                duty: Some(40.0),
                kwh_day: Some(1.1),
                harder_pct: Some(35.0),
            })
        );
        let power = read.power.unwrap();
        assert_eq!((power.watts, power.at), (Some(61.5), Some(now - 30)));
        // Yesterday's reading is neither the peak nor in an hour of today.
        assert_eq!(
            (power.peak_w, power.peak_at),
            (Some(300.0), Some(MIDNIGHT + 3700))
        );
        let hours = power.hourly_w.unwrap();
        assert_eq!(hours.len(), 24);
        assert_eq!(hours[..3], [Some(40.5), Some(300.0), None]);
        assert_eq!(hours[8], Some(55.8));

        // A reading stamped after now is of now; an idle one is not running; an old one says nothing of that.
        let with = |points: Value| {
            let mut pages = pages();
            pages[3] = Some(json!({ "points": points }));
            summary(pages, nine())
        };
        let later = with(json!([[now + 200, 0.4]]));
        assert_eq!(later.power.as_ref().unwrap().at, Some(now));
        assert_eq!(later.fridge.unwrap().running, Some(false));
        let old = with(json!([[now - 181, 61.5]]));
        assert_eq!(old.fridge.unwrap().running, None);
        // A stamp no clock could give is only an old one.
        assert_eq!(with(json!([[-1e19, 61.5]])).fridge.unwrap().running, None);
        // With none in the last hour, the day's log has the last one, whatever its age.
        let mut quiet = pages();
        quiet[3] = Some(json!({"points": []}));
        quiet[4] = Some(json!({"points": [[now - 7200, 48.0]]}));
        let power = summary(quiet, nine()).power.unwrap();
        assert_eq!((power.watts, power.at), (Some(48.0), Some(now - 7200)));
    }

    /// What is read when the pages in `failed` are gone at `now`, with `last` to fall back on.
    fn without(failed: [bool; 5], last: &Summary, now: DateTime<FixedOffset>) -> Summary {
        let mut pages = pages();
        for (page, failed) in pages.iter_mut().zip(failed) {
            if failed {
                *page = None;
            }
        }
        let mut read = summary(pages, now);
        keep(&mut read, last, failed, now);
        read
    }

    #[test]
    fn a_failed_page_keeps_what_it_gave_last() {
        let last = summary(pages(), nine());
        let stale = Summary {
            stale: true,
            ..last.clone()
        };
        for page in [0, 1, 2, 4] {
            let mut failed = [false; 5];
            failed[page] = true;
            assert_eq!(without(failed, &last, nine()), stale, "{}", PAGES[page]);
        }
        // The day's log has the same reading as the last hour's, so nothing old is shown.
        assert_eq!(
            without([false, false, false, true, false], &last, nine()),
            last
        );
        assert_eq!(
            without([false, false, false, true, true], &last, nine()),
            stale
        );
        assert_eq!(without([false; 5], &last, nine()), last);
        // A newer reading than the day's log gives is kept, and whether it ran with it.
        let mut newer = last.clone();
        newer.power.as_mut().unwrap().at = Some(MIDNIGHT + 32_399);
        newer.power.as_mut().unwrap().watts = Some(0.4);
        newer.fridge.as_mut().unwrap().running = Some(false);
        let read = without([false, false, false, true, false], &newer, nine());
        assert!(read.stale);
        assert_eq!(read.power.unwrap().watts, Some(0.4));
        assert_eq!(read.fridge.unwrap().running, Some(false));
        // With nothing from before, the tiles are missing and nothing is called old.
        let none = without(
            [true, true, true, false, false],
            &Summary::default(),
            nine(),
        );
        assert!(!none.stale && none.calendar.is_none() && none.meal.is_none());
        assert_eq!(none.fridge, None);
    }

    #[test]
    fn what_is_over_is_not_kept() {
        let last = summary(pages(), nine());
        let gone = [true, true, false, false, false];
        let at = |time: &str| DateTime::parse_from_rfc3339(time).unwrap();
        // Later that day: the dentist is over, and it is still Tuesday's dinner.
        let read = without(gone, &last, at("2026-12-22T15:00:00+08:00"));
        let titles: Vec<_> = read.calendar.iter().flatten().map(|e| &e.title).collect();
        assert_eq!(titles, ["Holiday", "Standup"]);
        assert_eq!(read.meal, last.meal);
        // Days later every event kept is over, which is not the same as there being none; nor is that dinner today's.
        let read = without(gone, &last, at("2026-12-25T09:00:00+08:00"));
        assert_eq!((read.calendar, read.meal), (None, None));
        let empty = Summary {
            calendar: Some(Vec::new()),
            ..last.clone()
        };
        let read = without(gone, &empty, at("2026-12-25T09:00:00+08:00"));
        assert_eq!(read.calendar, Some(Vec::new()));
        // Nor is yesterday's peak today's.
        let read = without(
            [false, false, false, true, true],
            &last,
            at("2026-12-23T00:05:00+08:00"),
        );
        let power = read.power.unwrap();
        assert_eq!(
            (power.watts, power.peak_w, power.hourly_w),
            (Some(61.5), None, None)
        );
    }

    #[test]
    fn an_error_is_one_only_when_something_is_said() {
        for (error, read) in [
            (json!(null), true),
            (json!(""), true),
            (json!(false), true),
            (json!(0), true),
            (json!("timed out"), false),
            (json!(true), false),
        ] {
            let mut pages = pages();
            pages[0].as_mut().unwrap()["cal_error"] = error.clone();
            assert_eq!(summary(pages, nine()).calendar.is_some(), read, "{error}");
        }
    }

    #[test]
    fn what_a_page_does_not_say_is_missing() {
        assert_eq!(summary(Default::default(), nine()), Summary::default());
        // An old board with nothing in it: stale, and nothing is made up.
        let mut bare = pages();
        bare[0] = Some(json!({"db_error": "locked", "stale": true}));
        bare[2] = Some(json!({"days": 0}));
        bare[3] = Some(json!({"points": []}));
        bare[4] = Some(json!({"points": []}));
        let read = summary(bare, nine());
        assert!(read.stale);
        assert_eq!(
            (
                read.calendar,
                read.chores,
                read.groceries,
                read.fridge,
                read.power
            ),
            (None, None, None, None, None)
        );
        // Google didn't answer, or the database: only what came from there is missing.
        let mut partial = pages();
        partial[0] =
            Some(json!({"cal": [], "cal_error": "timed out", "chores": ["Dishes"], "stale": true}));
        partial[4] = None;
        let read = summary(partial, nine());
        assert!(read.stale && read.calendar.is_none() && read.groceries.is_none());
        let chores = read.chores.unwrap();
        assert_eq!((chores.done, chores.total), (None, None));
        assert_eq!(chores.list.unwrap().len(), 1);
        let power = read.power.unwrap();
        assert_eq!(
            (power.watts, power.peak_w, power.hourly_w),
            (Some(61.5), None, None)
        );
        let mut counted = pages();
        counted[0] = Some(json!({"chores_all": []}));
        assert_eq!(
            summary(counted, nine()).chores,
            Some(Chores {
                list: None,
                done: Some(0),
                total: Some(0)
            })
        );
    }
}
