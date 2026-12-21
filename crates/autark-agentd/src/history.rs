//! What the agents spent over time: tokens by local day (agent, model, project) for the last 90 days and by local hour for
//! the last 72 hours. Pure: events in, buckets out, no files and no clock (the time comes in as an argument), so the
//! rules (a streamed message counts once, a running total counts by what it grew, the store stays small) are tested with
//! made-up events.
//!
//! **Bounded.** Days older than [`DAYS_KEPT`] are dropped, a day-table over [`MAX_DAY_ROWS`] drops its oldest days, hours
//! older than [`HOURS_KEPT`] are dropped and the hour table is capped likewise; names are cut short. The store never
//! grows without limit, however long the daemon runs or however many projects there are.
//!
//! Like the rest of the crate it holds numbers and names, never text: an [`Event`] has no field for it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::agent::Agent;
use crate::tracker::{Event, Tokens};

/// Days of history kept.
pub const DAYS_KEPT: u32 = 90;
/// Most rows in the day table.
pub const MAX_DAY_ROWS: usize = 20_000;
/// Hours of history kept.
pub const HOURS_KEPT: u32 = 72;
/// Most rows in the hour table.
pub const MAX_HOUR_ROWS: usize = 4_000;
/// Message ids remembered per log, to count a message that is written again as it streams once.
pub const SEEN_IDS: usize = 32;
/// Longest model name kept.
const MODEL_LEN: usize = 64;

/// The local time zone as an offset from UTC in seconds, which is how local days and hours are cut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Zone(pub i32);

impl Zone {
    /// From `date +%z` output: `+0100`, `-0530`. Anything else is UTC.
    pub fn parse(text: &str) -> Zone {
        let text = text.trim();
        let sign = match text.as_bytes().first() {
            Some(b'+') => 1,
            Some(b'-') => -1,
            _ => return Zone(0),
        };
        let digits = &text[1..];
        if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Zone(0);
        }
        let (h, m): (i32, i32) = (
            digits[..2].parse().unwrap_or(0),
            digits[2..].parse().unwrap_or(0),
        );
        Zone(sign * (h * 3600 + m * 60))
    }

    /// The offset now, asked of `date` once. UTC if it cannot be asked.
    pub fn local() -> Zone {
        std::process::Command::new("date")
            .arg("+%z")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map_or(Zone(0), |t| Zone::parse(&t))
    }

    fn seconds(self, at_ms: u64) -> i64 {
        (at_ms / 1000) as i64 + i64::from(self.0)
    }

    /// The local day of a time (days since 1970-01-01).
    pub fn day(self, at_ms: u64) -> u32 {
        self.seconds(at_ms).div_euclid(86_400).max(0) as u32
    }

    /// The local hour of a time (hours since 1970-01-01 00:00 local).
    pub fn hour(self, at_ms: u64) -> u32 {
        self.seconds(at_ms).div_euclid(3_600).max(0) as u32
    }
}

/// Tokens and number of requests in one bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    pub requests: u64,
    pub tokens: Tokens,
}

impl Cell {
    fn add(&mut self, requests: u64, tokens: Tokens) {
        self.requests = self.requests.saturating_add(requests);
        self.tokens = self.tokens.plus(tokens);
    }
}

/// One row of the day table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayRow {
    pub day: u32,
    pub agent: Agent,
    pub model: String,
    pub project: String,
    pub cell: Cell,
}

/// One row of the hour table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HourRow {
    pub hour: u32,
    pub agent: Agent,
    pub model: String,
    pub cell: Cell,
}

/// What is remembered of one log between reads: where reading goes on, and what is needed to read what follows as the
/// log's own continuation (the project and the model said earlier, the running total, the messages just seen).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileState {
    pub offset: u64,
    #[serde(default)]
    pub skipping: bool,
    /// Size and modification time (seconds) when last read: equal means nothing to read.
    pub len: u64,
    pub mtime: u64,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub model: String,
    /// The running total last seen (Codex), or the tokens of the one message a whole-file log holds (OpenCode).
    #[serde(default)]
    pub last: Tokens,
    /// The last messages seen and their counts, newest last.
    #[serde(default)]
    pub seen: Vec<(String, Tokens)>,
}

#[derive(Debug, Default, Clone)]
pub struct Store {
    zone: Zone,
    days: BTreeMap<(u32, Agent, String, String), Cell>,
    hours: BTreeMap<(u32, Agent, String), Cell>,
}

fn name(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MODEL_LEN)
        .collect()
}

fn is_zero(t: Tokens) -> bool {
    t == Tokens::default()
}

/// What a running total gained, count by count: a count that grew is the difference, and one that fell began again from
/// zero (the log was replaced), so it is what it now says.
fn restarted_by_count(new: Tokens, old: Tokens) -> Tokens {
    let gained = |new: u64, old: u64| if new >= old { new - old } else { new };
    Tokens {
        input: gained(new.input, old.input),
        output: gained(new.output, old.output),
        cache_read: gained(new.cache_read, old.cache_read),
        cache_write: gained(new.cache_write, old.cache_write),
    }
}

impl Store {
    pub fn new(zone: Zone) -> Store {
        Store {
            zone,
            ..Store::default()
        }
    }

    pub fn zone(&self) -> Zone {
        self.zone
    }

    /// Counts the events of one log. `whole` is for a log that is one message per file. `fallback` is the time of events
    /// that have none (the file's own); `now` is the present, which keeps old things out.
    pub fn ingest(
        &mut self,
        agent: Agent,
        file: &mut FileState,
        events: Vec<Event>,
        whole: bool,
        fallback: u64,
        now: u64,
    ) {
        for event in events {
            match event {
                Event::Project(project) => file.project = name(&project),
                Event::Model(model) => file.model = name(&model),
                Event::Message {
                    id,
                    at,
                    model,
                    tokens,
                } => {
                    if let Some(model) = model {
                        file.model = name(&model);
                    }
                    let (before, first) = if whole {
                        let before = file.last;
                        file.last = tokens;
                        (before, is_zero(before))
                    } else if let Some(seen) = file.seen.iter_mut().find(|(seen, _)| *seen == id) {
                        let before = seen.1;
                        // A message written again with a smaller count (never expected) is not counted twice.
                        seen.1 = Tokens {
                            input: before.input.max(tokens.input),
                            output: before.output.max(tokens.output),
                            cache_read: before.cache_read.max(tokens.cache_read),
                            cache_write: before.cache_write.max(tokens.cache_write),
                        };
                        (before, false)
                    } else {
                        file.seen.push((id, tokens));
                        if file.seen.len() > SEEN_IDS {
                            file.seen.remove(0);
                        }
                        (Tokens::default(), true)
                    };
                    let delta = tokens.minus(before);
                    if is_zero(delta) {
                        continue;
                    }
                    self.add(
                        agent,
                        file,
                        at.unwrap_or(fallback),
                        u64::from(first),
                        delta,
                        now,
                    );
                }
                Event::Cumulative { at, model, tokens } => {
                    if let Some(model) = model {
                        file.model = name(&model);
                    }
                    // A total that fell is a new count from zero (the log was replaced); one that stood still is
                    // the same line written again.
                    let delta = restarted_by_count(tokens, file.last);
                    file.last = tokens;
                    if is_zero(delta) {
                        continue;
                    }
                    self.add(agent, file, at.unwrap_or(fallback), 1, delta, now);
                }
                _ => {}
            }
        }
    }

    fn add(
        &mut self,
        agent: Agent,
        file: &FileState,
        at: u64,
        requests: u64,
        tokens: Tokens,
        now: u64,
    ) {
        let (day, today) = (self.zone.day(at), self.zone.day(now));
        if day > today.saturating_add(1) || today.saturating_sub(day) >= DAYS_KEPT {
            return;
        }
        let model = if file.model.is_empty() {
            "unknown".to_owned()
        } else {
            file.model.clone()
        };
        let project = if file.project.is_empty() {
            "unknown".to_owned()
        } else {
            file.project.clone()
        };
        let hour = self.zone.hour(at);
        let this_hour = self.zone.hour(now);
        if this_hour.saturating_sub(hour) < HOURS_KEPT && hour <= this_hour + 1 {
            self.hours
                .entry((hour, agent, model.clone()))
                .or_default()
                .add(requests, tokens);
        }
        self.days
            .entry((day, agent, model, project))
            .or_default()
            .add(requests, tokens);
    }

    /// Drops what is too old or beyond the caps, oldest first.
    pub fn tidy(&mut self, now: u64) {
        let (today, this_hour) = (self.zone.day(now), self.zone.hour(now));
        self.days
            .retain(|(day, ..), _| today.saturating_sub(*day) < DAYS_KEPT);
        self.hours
            .retain(|(hour, ..), _| this_hour.saturating_sub(*hour) < HOURS_KEPT);
        while self.days.len() > MAX_DAY_ROWS {
            let Some(oldest) = self.days.keys().next().map(|k| k.0) else {
                break;
            };
            self.days.retain(|(day, ..), _| *day != oldest);
        }
        while self.hours.len() > MAX_HOUR_ROWS {
            let Some(oldest) = self.hours.keys().next().map(|k| k.0) else {
                break;
            };
            self.hours.retain(|(hour, ..), _| *hour != oldest);
        }
    }

    pub fn day_rows(&self) -> Vec<DayRow> {
        self.days
            .iter()
            .map(|((day, agent, model, project), cell)| DayRow {
                day: *day,
                agent: *agent,
                model: model.clone(),
                project: project.clone(),
                cell: *cell,
            })
            .collect()
    }

    pub fn hour_rows(&self) -> Vec<HourRow> {
        self.hours
            .iter()
            .map(|((hour, agent, model), cell)| HourRow {
                hour: *hour,
                agent: *agent,
                model: model.clone(),
                cell: *cell,
            })
            .collect()
    }

    /// The tables as they are kept in the state file.
    pub fn saved(&self) -> SavedTables {
        SavedTables {
            zone: self.zone,
            days: self
                .days
                .iter()
                .map(|((d, a, m, p), c)| (*d, a.name().to_owned(), m.clone(), p.clone(), *c))
                .collect(),
            hours: self
                .hours
                .iter()
                .map(|((h, a, m), c)| (*h, a.name().to_owned(), m.clone(), *c))
                .collect(),
        }
    }

    /// A store from what was saved, if it was saved in the same time zone (the days would not line up otherwise).
    pub fn restore(saved: SavedTables, zone: Zone) -> Option<Store> {
        if saved.zone != zone {
            return None;
        }
        let agent = |n: &str| Agent::ALL.into_iter().find(|a| a.name() == n);
        let mut store = Store::new(zone);
        for (d, a, m, p, c) in saved.days {
            store.days.insert((d, agent(&a)?, name(&m), name(&p)), c);
        }
        for (h, a, m, c) in saved.hours {
            store.hours.insert((h, agent(&a)?, name(&m)), c);
        }
        Some(store)
    }
}

/// The two tables in the form of the state file.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SavedTables {
    pub zone: Zone,
    pub days: Vec<(u32, String, String, String, Cell)>,
    pub hours: Vec<(u32, String, String, Cell)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY_MS: u64 = 86_400_000;
    /// 2026-11-01 12:00 UTC.
    const NOW: u64 = 1_793_534_400_000;

    fn t(input: u64, output: u64) -> Tokens {
        Tokens {
            input,
            output,
            ..Tokens::default()
        }
    }

    fn message(id: &str, at: u64, tokens: Tokens) -> Event {
        Event::Message {
            id: id.into(),
            at: Some(at),
            model: Some("claude-sonnet-5-5".into()),
            tokens,
        }
    }

    fn feed(store: &mut Store, file: &mut FileState, events: Vec<Event>) {
        store.ingest(Agent::Claude, file, events, false, NOW, NOW);
    }

    #[test]
    fn the_zone_is_read_from_date_and_cuts_local_days_and_hours() {
        assert_eq!(Zone::parse("+0100\n"), Zone(3600));
        assert_eq!(Zone::parse("-0530"), Zone(-19_800));
        assert_eq!(Zone::parse("+0000"), Zone(0));
        for bad in ["", "Z", "+01", "+01:00", "+ab00", "0100"] {
            assert_eq!(Zone::parse(bad), Zone(0), "{bad}");
        }
        // 23:30 UTC on day N is half past midnight on day N+1 an hour east of Greenwich.
        let late = NOW + 11 * 3_600_000 + 1_800_000;
        assert_eq!(Zone(0).day(late) + 1, Zone(3600).day(late));
        assert_eq!(Zone(0).hour(late) + 1, Zone(3600).hour(late));
        assert_eq!(Zone(0).day(0), 0);
        assert_eq!(Zone(-3600).day(0), 0, "never before the epoch");
    }

    #[test]
    fn a_message_written_again_as_it_streams_counts_once_with_its_largest_count() {
        let mut store = Store::new(Zone(0));
        let mut file = FileState::default();
        feed(
            &mut store,
            &mut file,
            vec![
                Event::Project("autark".into()),
                message("m1", NOW, t(10, 1)),
                message("m1", NOW + 1, t(10, 40)),
                message("m1", NOW + 2, t(10, 40)),
                message("m2", NOW + 3, t(7, 2)),
            ],
        );
        let rows = store.day_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].project, "autark");
        assert_eq!(rows[0].model, "claude-sonnet-5-5");
        assert_eq!(
            rows[0].cell,
            Cell {
                requests: 2,
                tokens: t(17, 42)
            }
        );
        // The same again on the hour table.
        assert_eq!(store.hour_rows()[0].cell, rows[0].cell);
    }

    #[test]
    fn a_running_total_counts_by_what_it_grew_and_a_repeat_or_a_restart_is_handled() {
        let mut store = Store::new(Zone(0));
        let mut file = FileState {
            model: "gpt-5-codex".into(),
            ..FileState::default()
        };
        let total = |input, output| Event::Cumulative {
            at: Some(NOW),
            model: None,
            tokens: t(input, output),
        };
        store.ingest(
            Agent::Codex,
            &mut file,
            vec![total(100, 10), total(100, 10), total(180, 30)],
            false,
            NOW,
            NOW,
        );
        let rows = store.day_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].cell,
            Cell {
                requests: 2,
                tokens: t(180, 30)
            }
        );
        // The log was replaced and counts from zero again: what it says now is new.
        store.ingest(Agent::Codex, &mut file, vec![total(5, 1)], false, NOW, NOW);
        assert_eq!(store.day_rows()[0].cell.tokens, t(185, 31));
    }

    #[test]
    fn a_running_total_that_fell_in_one_count_restarts_only_that_count() {
        let mut store = Store::new(Zone(0));
        let mut file = FileState {
            model: "gpt-5-codex".into(),
            ..FileState::default()
        };
        let total = |input, output| Event::Cumulative {
            at: Some(NOW),
            model: None,
            tokens: t(input, output),
        };
        // Input grew by 50 while the output count fell from 10 to 4: the input is the 50 it grew by, the output starts
        // again from zero and is the 4 it now says, and nothing else is counted twice.
        store.ingest(
            Agent::Codex,
            &mut file,
            vec![total(100, 10), total(150, 4)],
            false,
            NOW,
            NOW,
        );
        assert_eq!(store.day_rows()[0].cell.tokens, t(150, 14));
    }

    #[test]
    fn a_whole_file_log_counts_the_growth_of_its_one_message() {
        let mut store = Store::new(Zone(0));
        let mut file = FileState::default();
        let event = |output| message("m", NOW, t(5, output));
        store.ingest(Agent::OpenCode, &mut file, vec![event(1)], true, NOW, NOW);
        store.ingest(Agent::OpenCode, &mut file, vec![event(9)], true, NOW, NOW);
        store.ingest(Agent::OpenCode, &mut file, vec![event(9)], true, NOW, NOW);
        assert_eq!(
            store.day_rows()[0].cell,
            Cell {
                requests: 1,
                tokens: t(5, 9)
            }
        );
    }

    #[test]
    fn time_decides_the_day_and_the_hour_and_old_things_stay_out() {
        let mut store = Store::new(Zone(0));
        let mut file = FileState::default();
        feed(
            &mut store,
            &mut file,
            vec![
                message("a", NOW, t(1, 0)),
                message("b", NOW - DAY_MS, t(2, 0)),
                message("c", NOW - 89 * DAY_MS, t(4, 0)),
                // Too old, and in the future by days: neither is kept.
                message("d", NOW - 91 * DAY_MS, t(8, 0)),
                message("e", NOW + 5 * DAY_MS, t(16, 0)),
            ],
        );
        let days: Vec<(u32, u64)> = store
            .day_rows()
            .iter()
            .map(|r| (r.day, r.cell.tokens.input))
            .collect();
        let today = Zone(0).day(NOW);
        assert_eq!(days, [(today - 89, 4), (today - 1, 2), (today, 1)]);
        // Only today and yesterday are recent enough for the hour table.
        let hours: Vec<u64> = store
            .hour_rows()
            .iter()
            .map(|r| r.cell.tokens.input)
            .collect();
        assert_eq!(hours, [2, 1]);
    }

    #[test]
    fn an_event_without_a_time_takes_the_files_and_unnamed_things_are_unknown() {
        let mut store = Store::new(Zone(0));
        let mut file = FileState::default();
        store.ingest(
            Agent::Copilot,
            &mut file,
            vec![Event::Message {
                id: "x".into(),
                at: None,
                model: None,
                tokens: t(0, 3),
            }],
            false,
            NOW - DAY_MS,
            NOW,
        );
        let rows = store.day_rows();
        assert_eq!(rows[0].day, Zone(0).day(NOW) - 1);
        assert_eq!(
            (rows[0].model.as_str(), rows[0].project.as_str()),
            ("unknown", "unknown")
        );
        // A message with nothing in it is no request.
        feed(
            &mut store,
            &mut file,
            vec![message("z", NOW, Tokens::default())],
        );
        assert_eq!(store.day_rows().len(), 1);
    }

    #[test]
    fn the_message_ids_remembered_per_log_are_capped() {
        let mut store = Store::new(Zone(0));
        let mut file = FileState::default();
        feed(
            &mut store,
            &mut file,
            (0..200)
                .map(|i| message(&format!("m{i}"), NOW, t(1, 0)))
                .collect(),
        );
        assert_eq!(file.seen.len(), SEEN_IDS);
        assert_eq!(store.day_rows()[0].cell.tokens.input, 200);
    }

    #[test]
    fn the_tables_stay_inside_their_caps_dropping_the_oldest_first() {
        let mut store = Store::new(Zone(0));
        let today = Zone(0).day(NOW);
        for i in 0..(MAX_DAY_ROWS as u32 + 500) {
            store.days.insert(
                (today - (i % 60), Agent::Claude, format!("m{i}"), "p".into()),
                Cell::default(),
            );
        }
        for i in 0..(MAX_HOUR_ROWS as u32 + 500) {
            store.hours.insert(
                (Zone(0).hour(NOW) - (i % 70), Agent::Claude, format!("m{i}")),
                Cell::default(),
            );
        }
        store.tidy(NOW);
        assert!(store.days.len() <= MAX_DAY_ROWS);
        assert!(store.hours.len() <= MAX_HOUR_ROWS);
        // The newest day survived the cut.
        assert!(store.day_rows().iter().any(|r| r.day == today));
        // And time alone drops old rows.
        store.tidy(NOW + 100 * DAY_MS);
        assert!(store.day_rows().is_empty() && store.hour_rows().is_empty());
    }

    #[test]
    fn names_are_cut_short_and_the_saved_tables_come_back_only_in_the_same_zone() {
        let mut store = Store::new(Zone(3600));
        let mut file = FileState::default();
        let long = "x".repeat(500);
        feed(
            &mut store,
            &mut file,
            vec![
                Event::Project(long.clone()),
                Event::Message {
                    id: "m".into(),
                    at: Some(NOW),
                    model: Some(long),
                    tokens: t(1, 1),
                },
            ],
        );
        let row = &store.day_rows()[0];
        assert_eq!((row.model.len(), row.project.len()), (MODEL_LEN, MODEL_LEN));
        let saved = serde_json::to_string(&store.saved()).unwrap();
        let back: SavedTables = serde_json::from_str(&saved).unwrap();
        let again = Store::restore(back, Zone(3600)).unwrap();
        assert_eq!(again.day_rows(), store.day_rows());
        assert_eq!(again.hour_rows(), store.hour_rows());
        let back: SavedTables = serde_json::from_str(&saved).unwrap();
        assert!(Store::restore(back, Zone(0)).is_none());
    }
}
