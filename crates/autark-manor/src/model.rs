//! What the service tells its clients, and how the wall's reply is cut down to it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How fresh the snapshot is.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// There is no manor account.
    Unconfigured,
    /// The wall hasn't been asked since the service started; what is shown, if anything, is from before.
    #[default]
    Waiting,
    Ok,
    /// The wall answered, and says its own data is old.
    Stale,
    /// The wall, the accounts service or the keyring didn't answer.
    Offline,
    /// The wall refused the token, or none is saved: remove the account and add it again.
    Refused,
    /// The keyring didn't give up the token.
    Locked,
    /// The wall answered with something that isn't a summary.
    Bad,
}

/// `Snapshot()` and the `Changed` signal, as JSON.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Snapshot {
    pub state: State,
    /// When `summary` was read from the wall, in Unix seconds.
    pub as_of: Option<i64>,
    /// What went wrong, in words; empty when nothing did.
    pub problem: String,
    /// The last good reply, which may be from before `state`.
    pub summary: Option<Summary>,
}

/// The wall's tiles and nothing more. There is no field for money or approvals. A part the wall didn't send, sent
/// as `null` or sent in another shape is `None`: show it as missing. An empty list is the wall saying "none".
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Summary {
    /// The next events, at most three.
    pub calendar: Option<Vec<Event>>,
    pub chores: Option<Chores>,
    pub groceries: Option<Vec<Item>>,
    pub meal: Option<Meal>,
    pub fridge: Option<Fridge>,
    /// The smart plug the **fridge** is on: not the house's power.
    pub power: Option<Power>,
    /// The wall says what it has is old.
    pub stale: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Event {
    /// `2026-12-22`.
    pub date: String,
    /// `14:30`; none for an all-day event, as is `end`.
    pub time: Option<String>,
    pub end: Option<String>,
    pub title: String,
    pub allday: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Chores {
    pub list: Option<Vec<Item>>,
    /// The wall's own counts, which need not match what is listed.
    pub done: Option<u64>,
    pub total: Option<u64>,
}

/// A chore or a grocery. What the wall didn't say is empty.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Item {
    pub title: String,
    pub done: bool,
    pub who: String,
    pub due: String,
    pub qty: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Meal {
    pub day: String,
    pub dinner: Option<String>,
}

/// The wall also sends `use_soon`, always `null` so far; it gets a field when its shape is known.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Fridge {
    pub running: Option<bool>,
    pub duty: Option<f64>,
    pub kwh_day: Option<f64>,
    pub harder_pct: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Power {
    pub watts: Option<f64>,
    /// When it was measured, in Unix seconds.
    pub at: Option<i64>,
    pub peak_w: Option<f64>,
    /// When the peak was, in Unix seconds.
    pub peak_at: Option<i64>,
    /// Watts for each hour of the day, 24 of them; none for an hour not reached or not measured.
    pub hourly_w: Option<Vec<Option<f64>>>,
}

pub(crate) const EVENTS: usize = 3;
/// The most chores or groceries kept, and the longest text.
pub(crate) const ITEMS: usize = 100;
const LETTERS: usize = 200;

/// Words from the wall, or a number as words: short, on one line, with nothing that reorders the text around it.
pub(crate) fn words(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(LETTERS)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The first `most` entries of an array that `read` makes something of; none if it isn't an array.
pub(crate) fn list<T>(value: &Value, read: fn(&Value) -> Option<T>, most: usize) -> Option<Vec<T>> {
    Some(
        value
            .as_array()?
            .iter()
            .filter_map(read)
            .take(most)
            .collect(),
    )
}

pub(crate) fn yes(value: &Value) -> bool {
    value.as_bool().unwrap_or(false)
}

/// Unix seconds, whole or not.
pub(crate) fn seconds(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().map(|seconds| seconds as i64))
}

/// A chore or grocery from a bare string or an object; none without a title.
pub(crate) fn item(value: &Value) -> Option<Item> {
    let title = words(value).or_else(|| {
        ["title", "name", "text"]
            .iter()
            .find_map(|key| words(&value[*key]))
    })?;
    let field = |key: &str| words(&value[key]).unwrap_or_default();
    Some(Item {
        title,
        done: yes(&value["done"]) || yes(&value["checked"]),
        who: field("who"),
        due: field("due"),
        qty: field("qty"),
    })
}

pub(crate) fn event(value: &Value) -> Option<Event> {
    Some(Event {
        date: words(&value["date"])?,
        time: words(&value["time"]),
        end: words(&value["end"]),
        title: words(&value["title"])?,
        allday: yes(&value["allday"]),
    })
}

fn power(value: &Value) -> Option<Power> {
    value.is_object().then(|| Power {
        watts: value["watts"].as_f64(),
        at: seconds(&value["at"]),
        peak_w: value["peak_w"].as_f64(),
        peak_at: seconds(&value["peak_at"]),
        // Any other length would put a reading in the wrong hour.
        hourly_w: value["hourly_w"]
            .as_array()
            .filter(|hours| hours.len() == 24)
            .map(|hours| hours.iter().map(Value::as_f64).collect()),
    })
}

impl Summary {
    /// The reply to `GET /manor/summary`, kept field by field: anything not named here is dropped. A reply
    /// without `at` isn't a summary.
    pub fn from_wall(body: &str) -> Result<Summary, String> {
        let reply: Value = serde_json::from_str(body).map_err(|_| "the reply isn't JSON")?;
        if !reply["at"].is_number() {
            return Err("the reply isn't a manor summary".to_owned());
        }
        let chores = &reply["chores"];
        let meal = &reply["meal"];
        let fridge = &reply["fridge"];
        Ok(Summary {
            calendar: list(&reply["calendar"], event, EVENTS),
            chores: chores.is_object().then(|| Chores {
                list: list(&chores["list"], item, ITEMS),
                done: chores["done"].as_u64(),
                total: chores["total"].as_u64(),
            }),
            groceries: list(&reply["groceries"], item, ITEMS),
            meal: meal.is_object().then(|| Meal {
                day: words(&meal["day"]).unwrap_or_default(),
                dinner: words(&meal["dinner"]),
            }),
            fridge: fridge.is_object().then(|| Fridge {
                running: fridge["running"].as_bool(),
                duty: fridge["duty"].as_f64(),
                kwh_day: fridge["kwh_day"].as_f64(),
                harder_pct: fridge["harder_pct"].as_f64(),
            }),
            power: power(&reply["power"]),
            stale: yes(&reply["stale"]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_tiles_are_kept() {
        let hours = format!("[5.5,null,0{}]", ",null".repeat(21));
        let body = r#"{"at": 1766400000,
                "calendar": [{"date":"2026-12-22","time":"14:30","end":"15:00","title":"Dentist","allday":false},
                             {"date":"2026-12-23","time":null,"end":null,"title":"Holiday","allday":true},
                             {"date":"2026-12-24","title":"Three"}, {"date":"2026-12-25","title":"Four"}],
                "chores": {"list": [{"name":"Dishes","checked":true,"who":"Ada","due":"Friday","secret":"no"},
                                    {"text":"Bins\n\u202eout"}, {"done":true}, 7],
                           "done": 1, "total": 9},
                "groceries": ["Rice", {"title":"Eggs","qty":12}, null],
                "meal": {"day":"Mon","dinner":null},
                "fridge": {"running":true,"duty":null,"use_soon":null},
                "power": {"watts":143.0,"at":1766399990,"peak_w":310,"peak_at":1766370000.5,"hourly_w":HOURS},
                "money": {"balance": 1234.5}, "approvals": [1],
                "stale": false}"#
            .replace("HOURS", &hours);
        let summary = Summary::from_wall(&body).unwrap();
        let calendar = summary.calendar.as_ref().unwrap();
        assert_eq!(calendar.len(), 3);
        assert_eq!(
            (calendar[0].time.as_deref(), calendar[0].end.as_deref()),
            (Some("14:30"), Some("15:00"))
        );
        assert!(calendar[1].allday && calendar[1].time.is_none() && calendar[1].end.is_none());
        let chores = summary.chores.as_ref().unwrap();
        let listed = chores.list.as_ref().unwrap();
        assert_eq!((chores.done, chores.total), (Some(1), Some(9)));
        assert_eq!(
            listed[0],
            Item {
                title: "Dishes".into(),
                done: true,
                who: "Ada".into(),
                due: "Friday".into(),
                qty: String::new(),
            }
        );
        let titles = |items: &[Item]| items.iter().map(|i| i.title.clone()).collect::<Vec<_>>();
        assert_eq!(titles(listed), ["Dishes", "Bins out", "7"]);
        let groceries = summary.groceries.as_ref().unwrap();
        assert_eq!(titles(groceries), ["Rice", "Eggs"]);
        assert_eq!(groceries[1].qty, "12");
        assert_eq!(
            summary.meal,
            Some(Meal {
                day: "Mon".into(),
                dinner: None
            })
        );
        assert_eq!(
            summary.fridge,
            Some(Fridge {
                running: Some(true),
                ..Fridge::default()
            })
        );
        let power = summary.power.as_ref().unwrap();
        assert_eq!(
            (power.watts, power.at, power.peak_w, power.peak_at),
            (Some(143.0), Some(1766399990), Some(310.0), Some(1766370000))
        );
        let hourly = power.hourly_w.as_ref().unwrap();
        assert_eq!(hourly.len(), 24);
        assert_eq!(hourly[..4], [Some(5.5), None, Some(0.0), None]);
        let kept = serde_json::to_string(&summary).unwrap();
        for dropped in ["money", "1234", "approvals", "secret", "use_soon"] {
            assert!(!kept.contains(dropped), "{dropped} in {kept}");
        }
        assert_eq!(serde_json::from_str::<Summary>(&kept).unwrap(), summary);
    }

    #[test]
    fn what_is_not_a_summary_is_refused_and_missing_parts_stay_missing() {
        for body in [
            "",
            "<html>",
            "[]",
            "null",
            r#"{"error":"no"}"#,
            r#"{"at":"now"}"#,
        ] {
            assert!(Summary::from_wall(body).is_err(), "{body}");
        }
        // Absent, null and the wrong shape are all "missing", never a zero or an empty list.
        for body in [
            r#"{"at":1}"#,
            r#"{"at":1,"calendar":null,"chores":null,"groceries":null,"meal":null,"fridge":null,"power":null}"#,
            r#"{"at":1,"calendar":"soon","chores":[{"title":"old shape"}],"groceries":{},"meal":3,"power":7}"#,
        ] {
            assert_eq!(
                Summary::from_wall(body).unwrap(),
                Summary::default(),
                "{body}"
            );
        }
        let empty = Summary::from_wall(
            r#"{"at":1,"calendar":[],"chores":{},"fridge":{},"power":{"watts":"lots","hourly_w":[1,2]}}"#,
        )
        .unwrap();
        assert_eq!(
            empty,
            Summary {
                calendar: Some(Vec::new()),
                chores: Some(Chores::default()),
                fridge: Some(Fridge::default()),
                power: Some(Power::default()),
                ..Summary::default()
            }
        );
        let long = format!(r#"{{"at":1,"groceries":["{}"]}}"#, "é".repeat(5000));
        let groceries = Summary::from_wall(&long).unwrap().groceries.unwrap();
        assert_eq!(groceries[0].title.chars().count(), 200);
    }
}
