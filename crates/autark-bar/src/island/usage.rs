//! What the agents page shows, worked out from what `autark-agentd` says (`org.autark.Agents1`): plain data in, plain data
//! out, so every figure and every word is tested without a window. The page (`pages/agents.rs`) only draws a [`View`].
//!
//! Money here is **API value**: the tokens of the period at the public list prices of their models, which is what the same
//! work would cost through the API, not what anyone was billed. A model with no known price is *unpriced*: it adds no
//! money, and every total that leaves it out says so with a `≥`. Prices are our own table (below), written from the
//! vendors' public price lists, and a file `~/.config/autark/agent-prices.toml` can add or change a model's.

use std::collections::BTreeMap;

use serde::Deserialize;

/// `Sessions`: agent, id, state, model, turns, input, output, cache read, cache write, turn started, last activity.
pub type SessionRow = super::agents::Row;

/// `Projects`: agent, session, project.
pub type ProjectRow = (String, String, String);
/// `Windows`: agent, plan, window minutes, used in tenths of a percent, renews at (s), read at (ms).
pub type WindowRow = (String, String, u32, u32, u64, u64);
/// `Limits`: agent, kind, renews at (s), seen at (ms): a limit that was hit.
pub type LimitRow = (String, String, u64, u64);
/// `Usage`: day, agent, model, project, requests, input, output, cache read, cache write.
pub type UsageRow = (u32, String, String, String, u64, u64, u64, u64, u64);
/// `Hours`: hour, agent, model, requests, input, output, cache read, cache write.
pub type HourRow = (u32, String, String, u64, u64, u64, u64, u64);

/// Everything the page reads, as the bus gave it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Data {
    pub sessions: Vec<SessionRow>,
    pub projects: Vec<ProjectRow>,
    pub windows: Vec<WindowRow>,
    pub limits: Vec<LimitRow>,
    pub usage: Vec<UsageRow>,
    pub hours: Vec<HourRow>,
    /// Seconds the local days are east of UTC.
    pub zone: i32,
    /// The first reading of the logs is still going on.
    pub scanning: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Today,
    Week,
    Month,
}

impl Period {
    pub const ALL: [Period; 3] = [Period::Today, Period::Week, Period::Month];

    pub fn days(self) -> u32 {
        match self {
            Period::Today => 1,
            Period::Week => 7,
            Period::Month => 30,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Period::Today => "Today",
            Period::Week => "7 days",
            Period::Month => "30 days",
        }
    }
}

/// The choices on the page itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub period: Period,
    /// Limits read as the share left (`true`) or the share used.
    pub left: bool,
}

// ---------------------------------------------------------------------------------------------------------------- prices

/// List prices in dollars per million tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

const fn price(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Price {
    Price {
        input,
        output,
        cache_read,
        cache_write,
    }
}

/// Our price table, by the start of a model's name (the longest start that fits wins; dots read as dashes). Anthropic's
/// and OpenAI's public list prices; a cache write is the five-minute write for Anthropic and the plain input price for
/// OpenAI, which charges nothing more. Copilot bills by request, and a model of any other maker is unpriced.
const TABLE: &[(&str, Price)] = &[
    ("claude-fable-5", price(10.0, 50.0, 0.25, 12.5)),
    ("claude-mythos-5", price(10.0, 50.0, 0.25, 12.5)),
    ("claude-opus-5-5", price(4.0, 20.0, 0.2, 5.0)),
    ("claude-opus-5", price(5.0, 25.0, 0.5, 6.25)),
    ("claude-opus-4-8", price(5.0, 25.0, 0.5, 6.25)),
    ("claude-opus-4-7", price(5.0, 25.0, 0.5, 6.25)),
    ("claude-opus-4-6", price(5.0, 25.0, 0.5, 6.25)),
    ("claude-opus-4-5", price(5.0, 25.0, 0.5, 6.25)),
    ("claude-opus-4-1", price(15.0, 75.0, 1.5, 18.75)),
    ("claude-opus-4", price(15.0, 75.0, 1.5, 18.75)),
    ("claude-3-opus", price(15.0, 75.0, 1.5, 18.75)),
    ("claude-sonnet-5", price(2.0, 10.0, 0.2, 2.5)),
    ("claude-sonnet-4", price(3.0, 15.0, 0.3, 3.75)),
    ("claude-3-7-sonnet", price(3.0, 15.0, 0.3, 3.75)),
    ("claude-3-5-sonnet", price(3.0, 15.0, 0.3, 3.75)),
    ("claude-haiku-5-5", price(0.1, 0.5, 0.01, 0.125)),
    ("claude-haiku-4-5", price(1.0, 5.0, 0.1, 1.25)),
    ("claude-3-5-haiku", price(0.8, 4.0, 0.08, 1.0)),
    ("claude-3-haiku", price(0.25, 1.25, 0.03, 0.3)),
    ("gpt-5-nano", price(0.05, 0.4, 0.005, 0.05)),
    ("gpt-5-mini", price(0.25, 2.0, 0.025, 0.25)),
    ("gpt-5", price(1.25, 10.0, 0.125, 1.25)),
    ("gpt-4-1", price(2.0, 8.0, 0.5, 2.0)),
    ("gpt-4o", price(2.5, 10.0, 1.25, 2.5)),
    ("o4-mini", price(1.1, 4.4, 0.275, 1.1)),
    ("o3", price(2.0, 8.0, 0.5, 2.0)),
];

/// The user's file: `[models."name"]` with `input`, `output`, `cache_read` and `cache_write` in dollars per million.
#[derive(Debug, Default, Deserialize)]
pub struct PriceFile {
    #[serde(default)]
    models: BTreeMap<String, PriceEntry>,
}

#[derive(Debug, Deserialize)]
struct PriceEntry {
    input: f64,
    output: f64,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
}

/// A model's name as the table spells it: lower case, no maker in front (`anthropic/…`), dots as dashes.
fn plain(model: &str) -> String {
    model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase()
        .replace('.', "-")
}

#[derive(Clone, Debug, Default)]
pub struct Prices {
    own: Vec<(String, Price)>,
}

impl Prices {
    /// The table with the user's file on top (`~/.config/autark/agent-prices.toml`).
    pub fn load() -> Prices {
        Prices::with(autark_common::config::load("agent-prices"))
    }

    pub fn with(file: PriceFile) -> Prices {
        // An entry needs a name (an empty one would match every model) and prices that are finite numbers.
        let usable = |v: f64| v.is_finite() && v >= 0.0;
        let mut own: Vec<(String, Price)> = file
            .models
            .into_iter()
            .filter(|(_, e)| {
                usable(e.input)
                    && usable(e.output)
                    && e.cache_read.is_none_or(usable)
                    && e.cache_write.is_none_or(usable)
            })
            .filter_map(|(name, e)| {
                let name = plain(name.trim());
                (!name.is_empty()).then(|| {
                    (
                        name,
                        price(
                            e.input,
                            e.output,
                            e.cache_read.unwrap_or(e.input * 0.1),
                            e.cache_write.unwrap_or(e.input),
                        ),
                    )
                })
            })
            .collect();
        own.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        Prices { own }
    }

    /// The price of `model`, if it has one.
    pub fn of(&self, model: &str) -> Option<Price> {
        let name = plain(model);
        // The longest start that fits wins; on a tie the user's file.
        TABLE
            .iter()
            .map(|(n, p)| (*n, *p))
            .chain(self.own.iter().map(|(n, p)| (n.as_str(), *p)))
            .filter(|(start, _)| name.starts_with(start))
            .max_by_key(|(start, _)| start.len())
            .map(|(_, p)| p)
    }

    /// What `tokens` of `model` come to at list prices, if the model has a price.
    pub fn value(&self, model: &str, t: Tokens) -> Option<f64> {
        let p = self.of(model)?;
        Some(
            (t.input as f64 * p.input
                + t.output as f64 * p.output
                + t.cache_read as f64 * p.cache_read
                + t.cache_write as f64 * p.cache_write)
                / 1_000_000.0,
        )
    }

    /// What the cache reads saved against reading the same tokens as plain input.
    pub fn saved(&self, model: &str, t: Tokens) -> Option<f64> {
        let p = self.of(model)?;
        Some(t.cache_read as f64 * (p.input - p.cache_read).max(0.0) / 1_000_000.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Tokens {
    fn add(&mut self, o: Tokens) {
        self.input = self.input.saturating_add(o.input);
        self.output = self.output.saturating_add(o.output);
        self.cache_read = self.cache_read.saturating_add(o.cache_read);
        self.cache_write = self.cache_write.saturating_add(o.cache_write);
    }

    pub fn total(self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }
}

// ----------------------------------------------------------------------------------------------------------------- words

/// `950`, `1.2k`, `34k`, `2.1M`, `1.3G`.
pub fn count(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => format!("{:.1}k", n as f64 / 1e3),
        10_000..=999_999 => format!("{}k", n / 1000),
        1_000_000..=999_999_999 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.1}G", n as f64 / 1e9),
    }
}

/// `$0.42`, `$12.40`, `$340`, `$1.2k`.
pub fn money(v: f64) -> String {
    // An empty sum of floats is -0.0, which would read `$-0.00`.
    let v = if v <= 0.0 { 0.0 } else { v };
    if v < 100.0 {
        format!("${v:.2}")
    } else if v < 1000.0 {
        format!("${v:.0}")
    } else {
        format!("${:.1}k", v / 1000.0)
    }
}

/// A time to wait: `< 1 min`, `12 min`, `2 h 10 min`, `3 d 4 h`.
pub fn countdown(seconds: u64) -> String {
    match seconds {
        0..=59 => "< 1 min".to_owned(),
        60..=3599 => format!("{} min", seconds / 60),
        3600..=86_399 if seconds % 3600 < 60 => format!("{} h", seconds / 3600),
        3600..=86_399 => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
        _ if seconds % 86_400 < 3600 => format!("{} d", seconds / 86_400),
        _ => format!("{} d {} h", seconds / 86_400, seconds % 86_400 / 3600),
    }
}

/// How long ago, roughly: `just now`, `5 min ago`, `3 h ago`, `2 d ago`.
pub fn ago(seconds: u64) -> String {
    match seconds {
        0..=59 => "just now".to_owned(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

/// A running clock: `0:42`, `12:03`, `1:02:03`.
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn agent_title(agent: &str) -> String {
    match agent {
        "claude" => "Claude".to_owned(),
        "codex" => "Codex".to_owned(),
        "opencode" => "OpenCode".to_owned(),
        "copilot" => "Copilot".to_owned(),
        other => other.to_owned(),
    }
}

/// The plan's name for a chip: `plus` → `Plus`, nothing if it says nothing.
fn plan_title(plan: &str) -> String {
    let mut chars = plan.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A model's name for a small place: the maker's `claude-` and a date at the end are left off.
pub fn short_model(model: &str) -> String {
    let m = model.rsplit('/').next().unwrap_or(model);
    let m = m.strip_prefix("claude-").unwrap_or(m);
    let digits_at_end = m
        .rsplit('-')
        .next()
        .is_some_and(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()));
    if digits_at_end {
        m.rsplit_once('-').map_or(m, |(a, _)| a).to_owned()
    } else {
        m.to_owned()
    }
}

/// Year, month, day of a count of days since 1970-01-01.
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// `Nov 3`.
pub fn date(day: u32) -> String {
    let (_, month, d) = civil(i64::from(day));
    format!("{} {d}", MONTHS[month as usize - 1])
}

/// Monday is 0 (1970-01-01 was a Thursday).
fn weekday(day: u32) -> usize {
    (day as usize + 3) % 7
}

// ----------------------------------------------------------------------------------------------------------------- view

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heat {
    Cool,
    Warm,
    Hot,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Meter {
    pub label: String,
    /// `37% left`, `63% used`, `—`, `Limit reached`.
    pub value: String,
    /// How much of the bar is filled (the share used), nothing when the reading is not known.
    pub fill: Option<f64>,
    /// Time until the window renews.
    pub countdown: String,
    /// How far through the window time is: the tick on the bar.
    pub pace: Option<f64>,
    /// `12 min ago` for a reading older than ten minutes.
    pub stale: Option<String>,
    pub heat: Heat,
    pub tip: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LimitsCard {
    pub agent: String,
    pub title: String,
    pub plan: String,
    pub working: bool,
    pub meters: Vec<Meter>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spend {
    /// `$12.40`, `≥ $12.40` when some model has no price, `—` with nothing used.
    pub value: String,
    /// Per agent: title, share of the bar, value.
    pub split: Vec<(String, f64, String)>,
    pub tokens: String,
    pub cache: String,
    pub saved: String,
    pub multiples: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NowRow {
    pub title: String,
    pub detail: String,
    pub working: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Now {
    pub rows: Vec<NowRow>,
    pub more: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub amount: f64,
    pub tip: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Share {
    pub name: String,
    pub fraction: f64,
    pub percent: String,
    pub figure: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// 0 for a day with nothing, 1 to 4 by how much.
    pub level: u8,
    pub tip: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Activity {
    /// Columns are weeks, oldest first; each has seven days, Monday to Sunday, `None` where there is no such day yet.
    pub weeks: Vec<[Option<Cell>; 7]>,
    pub streak: u32,
    pub active: u32,
    pub busiest: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The first reading of the logs is going on and nothing is known yet.
    Reading,
    /// No agent has left anything on this machine.
    Empty,
    Ready,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub status: Status,
    /// The tables may be partial: the first reading is still going on.
    pub partial: bool,
    pub limits: Vec<LimitsCard>,
    pub spend: Spend,
    pub now: Now,
    pub trend: Vec<Bar>,
    pub trend_axis: [String; 3],
    /// `API value` or `Tokens`: what the trend, the models and the projects measure.
    pub measure: &'static str,
    pub models: Vec<Share>,
    pub projects: Vec<Share>,
    pub activity: Activity,
}

const AGENTS: [&str; 4] = ["claude", "codex", "opencode", "copilot"];
/// A reading older than this is drawn quieter.
const STALE_S: u64 = 600;
/// Most live sessions shown.
const NOW_ROWS: usize = 2;
/// The Claude session window.
const BLOCK_HOURS: u32 = 5;

fn tokens_of(i: u64, o: u64, cr: u64, cw: u64) -> Tokens {
    Tokens {
        input: i,
        output: o,
        cache_read: cr,
        cache_write: cw,
    }
}

fn heat(used_tenths: u32) -> Heat {
    match used_tenths {
        0..=699 => Heat::Cool,
        700..=899 => Heat::Warm,
        _ => Heat::Hot,
    }
}

/// The session window of an agent is the one up to twelve hours long, the weekly one is six to eight days (the longest
/// of any other).
fn pick_windows(list: &[&WindowRow]) -> (Option<usize>, Option<usize>) {
    let session = list
        .iter()
        .enumerate()
        .filter(|(_, w)| w.2 <= 720)
        .min_by_key(|(_, w)| w.2)
        .map(|(i, _)| i);
    let week = list
        .iter()
        .enumerate()
        .filter(|(i, w)| Some(*i) != session && w.2 > 720)
        .max_by_key(|(_, w)| w.2)
        .map(|(i, _)| i);
    (session, week)
}

fn meter_of(label: &str, w: &WindowRow, now_ms: u64, left: bool) -> Meter {
    let now_s = now_ms / 1000;
    let used = w.3.min(1000);
    let remaining = w.4.saturating_sub(now_s);
    // A window that has already renewed since it was read: the reading is of the one before.
    let renewed = w.4 > 0 && w.4 <= now_s;
    let length = u64::from(w.2) * 60;
    let pace = (w.4 > 0 && length > 0 && !renewed)
        .then(|| (1.0 - remaining as f64 / length as f64).clamp(0.0, 1.0));
    let age = now_ms.saturating_sub(w.5) / 1000;
    let stale = (age > STALE_S).then(|| ago(age));
    let (value, fill) = if renewed {
        ("Renewed".to_owned(), None)
    } else if left {
        (
            format!("{}% left", (1000 - used + 5) / 10),
            Some(f64::from(used) / 1000.0),
        )
    } else {
        (
            format!("{}% used", (used + 5) / 10),
            Some(f64::from(used) / 1000.0),
        )
    };
    let renews = if w.4 > 0 {
        format!(", renews {}", date((w.4 / 86_400) as u32))
    } else {
        String::new()
    };
    Meter {
        label: label.to_owned(),
        value,
        fill,
        countdown: if w.4 > 0 && !renewed {
            countdown(remaining)
        } else {
            String::new()
        },
        pace,
        stale,
        heat: heat(used),
        tip: format!(
            "{label}: {}% used, {}% left{renews}",
            (used + 5) / 10,
            (1000 - used + 5) / 10
        ),
    }
}

fn unknown(label: &str, tip: &str) -> Meter {
    Meter {
        label: label.to_owned(),
        value: "—".to_owned(),
        fill: None,
        countdown: String::new(),
        pace: None,
        stale: None,
        heat: Heat::Cool,
        tip: tip.to_owned(),
    }
}

/// The end of the Claude session window that is going on, worked out from the hours in which Claude made requests: a
/// window opens with a request that comes after the last one ended and lasts five hours. Hour by hour is all the history
/// keeps, so the end is good to within the hour. Returns (end in ms, length in ms).
fn claude_block(data: &Data, now_ms: u64) -> Option<(u64, u64)> {
    let mut hours: Vec<u32> = data
        .hours
        .iter()
        .filter(|h| h.1 == "claude" && h.4 + h.5 + h.6 + h.7 > 0)
        .map(|h| h.0)
        .collect();
    hours.sort_unstable();
    hours.dedup();
    let mut end = *hours.first()? + BLOCK_HOURS;
    for h in hours {
        if h >= end {
            end = h + BLOCK_HOURS;
        }
    }
    let to_ms = |hour: u32| ((i64::from(hour) * 3600 - i64::from(data.zone)) * 1000).max(0) as u64;
    (to_ms(end) > now_ms).then(|| (to_ms(end), u64::from(BLOCK_HOURS) * 3_600_000))
}

fn limits_cards(data: &Data, opts: Options, now_ms: u64) -> Vec<LimitsCard> {
    let mut cards = Vec::new();
    for agent in AGENTS {
        let seen = data.usage.iter().any(|u| u.1 == agent)
            || data.sessions.iter().any(|s| s.0 == agent)
            || data.windows.iter().any(|w| w.0 == agent);
        if !seen {
            continue;
        }
        let list: Vec<&WindowRow> = data.windows.iter().filter(|w| w.0 == agent).collect();
        let (session, week) = pick_windows(&list);
        let plan = list
            .iter()
            .map(|w| plan_title(&w.1))
            .find(|p| !p.is_empty())
            .unwrap_or_default();
        let mut meters = Vec::new();
        let mut session_meter = session.map(|i| meter_of("Session", list[i], now_ms, opts.left));
        // A limit that was hit (from the log) is a full session window until it renews.
        let hit = data
            .limits
            .iter()
            .find(|l| l.0 == agent && l.2 * 1000 > now_ms);
        if let Some(l) = hit {
            let (label, week_kind) = (
                if l.1.contains("seven") || l.1.contains("week") {
                    "Week"
                } else {
                    "Session"
                },
                l.1.contains("seven") || l.1.contains("week"),
            );
            let m = Meter {
                label: label.to_owned(),
                value: "Limit reached".to_owned(),
                fill: Some(1.0),
                countdown: countdown(l.2.saturating_sub(now_ms / 1000)),
                pace: None,
                stale: None,
                heat: Heat::Hot,
                tip: format!(
                    "{label}: the limit was reached; it renews {}",
                    date((l.2 / 86_400) as u32)
                ),
            };
            if week_kind {
                meters.push(m);
            } else {
                session_meter = Some(m);
            }
        }
        if session_meter.is_none() && agent == "claude" {
            session_meter = Some(match claude_block(data, now_ms) {
                Some((end, length)) => {
                    let remaining = end.saturating_sub(now_ms);
                    Meter {
                        label: "Session".to_owned(),
                        value: "—".to_owned(),
                        fill: None,
                        countdown: countdown(remaining / 1000),
                        pace: Some((1.0 - remaining as f64 / length as f64).clamp(0.0, 1.0)),
                        stale: None,
                        heat: Heat::Cool,
                        tip: "No reading of the plan's limit is kept on this machine. The five-hour session window is \
                              worked out from the first request, to the hour."
                            .to_owned(),
                    }
                }
                None => unknown("Session", "No session window is open."),
            });
        }
        let first = session_meter.unwrap_or_else(|| {
            unknown(
                "Session",
                "This agent keeps no reading of its limits on this machine.",
            )
        });
        let mut ordered = vec![first];
        if let Some(i) = week {
            ordered.push(meter_of("Week", list[i], now_ms, opts.left));
        }
        ordered.extend(meters);
        if ordered.len() < 2 {
            ordered.push(unknown(
                "Week",
                "This agent keeps no reading of its limits on this machine.",
            ));
        }
        cards.push(LimitsCard {
            agent: agent.to_owned(),
            title: agent_title(agent),
            plan,
            working: data
                .sessions
                .iter()
                .any(|s| s.0 == agent && s.2 == "working"),
            meters: ordered,
        });
    }
    cards
}

/// The first and last local day of the period.
fn span(today: u32, period: Period) -> (u32, u32) {
    (today.saturating_sub(period.days() - 1), today)
}

struct Sum {
    tokens: Tokens,
    value: f64,
    unpriced: bool,
    saved: f64,
}

impl Sum {
    fn new() -> Sum {
        Sum {
            tokens: Tokens::default(),
            value: 0.0,
            unpriced: false,
            saved: 0.0,
        }
    }

    fn add(&mut self, prices: &Prices, model: &str, t: Tokens) {
        self.tokens.add(t);
        match prices.value(model, t) {
            Some(v) => {
                self.value += v;
                self.saved += prices.saved(model, t).unwrap_or(0.0);
            }
            None => self.unpriced |= t.total() > 0,
        }
    }

    fn money(&self) -> String {
        if self.tokens.total() == 0 {
            "—".to_owned()
        } else if self.unpriced {
            format!("≥ {}", money(self.value))
        } else {
            money(self.value)
        }
    }
}

fn cache_rate(t: Tokens) -> Option<u64> {
    let read = t.input + t.cache_read + t.cache_write;
    (read > 0).then(|| (t.cache_read as f64 / read as f64 * 100.0).round() as u64)
}

fn top_shares(items: BTreeMap<String, Sum>, priced: bool) -> Vec<Share> {
    let weight = |s: &Sum| {
        if priced {
            s.value
        } else {
            s.tokens.total() as f64
        }
    };
    let total: f64 = items.values().map(weight).sum();
    let mut list: Vec<(String, Sum)> = items.into_iter().collect();
    list.sort_by(|a, b| {
        weight(&b.1)
            .partial_cmp(&weight(&a.1))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    list.into_iter()
        .filter(|(_, s)| weight(s) > 0.0)
        .take(3)
        .map(|(name, s)| {
            let fraction = if total > 0.0 { weight(&s) / total } else { 0.0 };
            Share {
                name,
                fraction,
                percent: format!("{}%", (fraction * 100.0).round() as u64),
                figure: if priced {
                    money(s.value)
                } else {
                    count(s.tokens.total())
                },
            }
        })
        .collect()
}

fn now_card(data: &Data, prices: &Prices, now_ms: u64) -> Now {
    let project_of = |agent: &str, id: &str| {
        data.projects
            .iter()
            .find(|p| p.0 == agent && p.1 == id)
            .map(|p| p.2.clone())
            .filter(|p| !p.is_empty())
    };
    let mut rows = Vec::new();
    let mut working: Vec<&SessionRow> = data.sessions.iter().filter(|s| s.2 == "working").collect();
    working.sort_by_key(|s| std::cmp::Reverse(s.9));
    let total = working.len();
    for s in working.iter().take(NOW_ROWS) {
        let t = tokens_of(s.5, s.6, s.7, s.8);
        let mut title = agent_title(&s.0);
        if let Some(p) = project_of(&s.0, &s.1) {
            title = format!("{title} · {p}");
        }
        let mut parts = vec![clock(now_ms.saturating_sub(s.9))];
        if !s.3.is_empty() {
            parts.push(short_model(&s.3));
        }
        parts.push(format!("{} out", count(t.output)));
        if let Some(v) = prices.value(&s.3, t) {
            parts.push(money(v));
        }
        rows.push(NowRow {
            title,
            detail: parts.join(" · "),
            working: true,
        });
    }
    if total == 0 {
        // Nothing runs: each agent says when it was last active.
        for agent in AGENTS {
            let last = data
                .sessions
                .iter()
                .filter(|s| s.0 == agent)
                .max_by_key(|s| s.10);
            if let Some(s) = last {
                let mut title = agent_title(agent);
                if let Some(p) = project_of(&s.0, &s.1) {
                    title = format!("{title} · {p}");
                }
                rows.push(NowRow {
                    title,
                    detail: format!("idle · {}", ago(now_ms.saturating_sub(s.10) / 1000)),
                    working: false,
                });
            }
        }
        let extra = rows.len().saturating_sub(NOW_ROWS);
        rows.truncate(NOW_ROWS);
        return Now { rows, more: extra };
    }
    Now {
        rows,
        more: total.saturating_sub(NOW_ROWS),
    }
}

fn trend_bars(
    data: &Data,
    prices: &Prices,
    today: u32,
    period: Period,
    by_value: bool,
) -> Vec<Bar> {
    let measure = |model: &str, t: Tokens| {
        if by_value {
            prices.value(model, t).unwrap_or(0.0)
        } else {
            t.total() as f64
        }
    };
    let show = |x: f64| if by_value { money(x) } else { count(x as u64) };
    match period {
        Period::Today => {
            let mut hours = [0.0f64; 24];
            for h in &data.hours {
                if h.0 / 24 == today {
                    hours[(h.0 % 24) as usize] += measure(&h.2, tokens_of(h.4, h.5, h.6, h.7));
                }
            }
            hours
                .iter()
                .enumerate()
                .map(|(i, x)| Bar {
                    amount: *x,
                    tip: format!("{i:02}:00 · {}", show(*x)),
                })
                .collect()
        }
        Period::Week | Period::Month => {
            let (first, last) = span(today, period);
            (first..=last)
                .map(|day| {
                    let x: f64 = data
                        .usage
                        .iter()
                        .filter(|u| u.0 == day)
                        .map(|u| measure(&u.2, tokens_of(u.5, u.6, u.7, u.8)))
                        .sum();
                    Bar {
                        amount: x,
                        tip: format!("{} · {}", date(day), show(x)),
                    }
                })
                .collect()
        }
    }
}

/// The three marks under the trend: its start, its middle and its end.
fn trend_axis(today: u32, period: Period) -> [String; 3] {
    match period {
        Period::Today => ["00:00".into(), "12:00".into(), "24:00".into()],
        _ => {
            let (first, last) = span(today, period);
            [date(first), date(first + (last - first) / 2), date(last)]
        }
    }
}

fn activity(data: &Data, today: u32) -> Activity {
    const WEEKS: u32 = 13;
    let mut per_day: BTreeMap<u32, u64> = BTreeMap::new();
    for u in &data.usage {
        *per_day.entry(u.0).or_default() += u.5 + u.6 + u.7 + u.8;
    }
    // The grid ends with the week of today and covers thirteen weeks.
    let monday = today - weekday(today) as u32;
    let first = monday.saturating_sub((WEEKS - 1) * 7);
    let mut sorted: Vec<u64> = per_day.values().copied().filter(|v| *v > 0).collect();
    sorted.sort_unstable();
    let level = |v: u64| -> u8 {
        if v == 0 || sorted.is_empty() {
            return 0;
        }
        let rank = sorted.partition_point(|x| *x <= v) as f64 / sorted.len() as f64;
        match rank {
            r if r <= 0.25 => 1,
            r if r <= 0.5 => 2,
            r if r <= 0.75 => 3,
            _ => 4,
        }
    };
    let mut weeks = Vec::new();
    for w in 0..WEEKS {
        let mut column: [Option<Cell>; 7] = Default::default();
        for (d, slot) in column.iter_mut().enumerate() {
            let day = first + w * 7 + d as u32;
            if day > today {
                continue;
            }
            let v = per_day.get(&day).copied().unwrap_or(0);
            *slot = Some(Cell {
                level: level(v),
                tip: if v > 0 {
                    format!("{} {} · {} tokens", WEEKDAYS[d], date(day), count(v))
                } else {
                    format!("{} {} · nothing", WEEKDAYS[d], date(day))
                },
            });
        }
        weeks.push(column);
    }
    let used = |day: u32| per_day.get(&day).is_some_and(|v| *v > 0);
    // The run of days with use up to today; a quiet today does not break a run that reaches yesterday.
    let mut end = today;
    if !used(end) {
        end = end.saturating_sub(1);
    }
    let mut streak = 0;
    while end >= first && used(end) && streak < WEEKS * 7 {
        streak += 1;
        if end == 0 {
            break;
        }
        end -= 1;
    }
    let active = per_day
        .iter()
        .filter(|(d, v)| **d >= first && **d <= today && **v > 0)
        .count() as u32;
    let busiest = per_day
        .iter()
        .filter(|(d, _)| **d >= first && **d <= today)
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
        .filter(|(_, v)| **v > 0)
        .map_or_else(
            || "—".to_owned(),
            |(d, v)| format!("{} · {}", date(*d), count(*v)),
        );
    Activity {
        weeks,
        streak,
        active,
        busiest,
    }
}

/// Everything the page shows, for `data` at `now_ms`.
pub fn compute(data: &Data, opts: Options, prices: &Prices, now_ms: u64) -> View {
    let today = ((now_ms / 1000) as i64 + i64::from(data.zone))
        .div_euclid(86_400)
        .max(0) as u32;
    let (first, last) = span(today, opts.period);
    let in_period = |day: u32| day >= first && day <= last;

    let mut total = Sum::new();
    let mut by_agent: BTreeMap<String, Sum> = BTreeMap::new();
    let mut by_model: BTreeMap<String, Sum> = BTreeMap::new();
    let mut by_project: BTreeMap<String, Sum> = BTreeMap::new();
    for u in data.usage.iter().filter(|u| in_period(u.0)) {
        let t = tokens_of(u.5, u.6, u.7, u.8);
        total.add(prices, &u.2, t);
        by_agent
            .entry(u.1.clone())
            .or_insert_with(Sum::new)
            .add(prices, &u.2, t);
        by_model
            .entry(short_model(&u.2))
            .or_insert_with(Sum::new)
            .add(prices, &u.2, t);
        by_project
            .entry(u.3.clone())
            .or_insert_with(Sum::new)
            .add(prices, &u.2, t);
    }
    let priced = !total.unpriced;

    let share_total: f64 = by_agent.values().map(|s| s.value).sum();
    let mut split: Vec<(String, f64, String)> = AGENTS
        .iter()
        .filter_map(|a| by_agent.get(*a).map(|s| (*a, s)))
        .filter(|(_, s)| s.tokens.total() > 0)
        .map(|(a, s)| {
            let weight = if priced {
                s.value
            } else {
                s.tokens.total() as f64
            };
            let all = if priced {
                share_total
            } else {
                by_agent.values().map(|s| s.tokens.total() as f64).sum()
            };
            (
                agent_title(a),
                if all > 0.0 { weight / all } else { 0.0 },
                s.money(),
            )
        })
        .collect();
    split.retain(|(_, f, _)| *f > 0.0);

    // Monthly plan prices of the plans a log names, for "how many times over".
    let mut multiples = Vec::new();
    if opts.period == Period::Month && priced && total.value > 0.0 {
        for w in data.windows.iter().filter(|w| w.0 == "codex") {
            let monthly = match w.1.as_str() {
                "plus" => Some(20.0),
                "pro" => Some(200.0),
                _ => None,
            };
            if let Some(monthly) = monthly {
                let codex = by_agent.get("codex").map_or(0.0, |s| s.value);
                if codex > 0.0 {
                    multiples.push(format!(
                        "Codex {}× {}",
                        (codex / monthly).round().max(1.0),
                        plan_title(&w.1)
                    ));
                    break;
                }
            }
        }
    }
    let spend = Spend {
        value: total.money(),
        split,
        tokens: if total.tokens.total() == 0 {
            "—".to_owned()
        } else {
            format!("{} tokens", count(total.tokens.total()))
        },
        cache: cache_rate(total.tokens).map_or_else(|| "—".to_owned(), |p| format!("{p}% cached")),
        saved: if total.saved > 0.0 {
            format!("Caching saved about {}", money(total.saved))
        } else {
            String::new()
        },
        multiples,
    };

    let any = !data.usage.is_empty() || !data.sessions.is_empty() || !data.windows.is_empty();
    View {
        status: match (any, data.scanning) {
            (true, _) => Status::Ready,
            (false, true) => Status::Reading,
            (false, false) => Status::Empty,
        },
        partial: data.scanning,
        limits: limits_cards(data, opts, now_ms),
        spend,
        now: now_card(data, prices, now_ms),
        trend: trend_bars(data, prices, today, opts.period, priced),
        trend_axis: trend_axis(today, opts.period),
        measure: if priced { "API value" } else { "Tokens" },
        models: top_shares(by_model, priced),
        projects: top_shares(by_project, priced),
        activity: activity(data, today),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-03 12:00:00 UTC (a Tuesday).
    const NOW: u64 = 1_793_707_200_000;
    const TODAY: u32 = 20_760;

    fn opts(period: Period) -> Options {
        Options { period, left: true }
    }

    fn usage(day: u32, agent: &str, model: &str, project: &str, out: u64) -> UsageRow {
        (
            day,
            agent.into(),
            model.into(),
            project.into(),
            1,
            0,
            out,
            0,
            0,
        )
    }

    fn view(data: &Data, period: Period) -> View {
        compute(data, opts(period), &Prices::default(), NOW)
    }

    #[test]
    fn today_is_the_day_the_clock_gives_in_the_zone_of_the_data() {
        // 12:00 UTC is already the next day 13 hours east, and still the same day 11 hours west.
        let mut data = Data::default();
        data.usage
            .push(usage(TODAY, "claude", "claude-sonnet-5-5", "p", 10));
        assert_eq!(view(&data, Period::Today).spend.tokens, "10 tokens");
        data.zone = 13 * 3600;
        assert_eq!(view(&data, Period::Today).spend.tokens, "—");
        data.zone = -11 * 3600;
        assert_eq!(view(&data, Period::Today).spend.tokens, "10 tokens");
        assert_eq!(date(TODAY), "Nov 3");
        assert_eq!(weekday(TODAY), 1, "a Tuesday");
    }

    #[test]
    fn prices_match_by_the_longest_start_of_the_name_and_the_users_file_wins() {
        let p = Prices::default();
        assert_eq!(p.of("claude-opus-5-5").unwrap().input, 4.0);
        assert_eq!(p.of("claude-opus-5").unwrap().input, 5.0);
        assert_eq!(p.of("claude-opus-4-1-20250805").unwrap().input, 15.0);
        assert_eq!(p.of("claude-sonnet-4.5").unwrap().input, 3.0);
        assert_eq!(
            p.of("anthropic/claude-haiku-4-5-20251001").unwrap().input,
            1.0
        );
        assert_eq!(p.of("gpt-5-codex").unwrap().input, 1.25);
        assert_eq!(p.of("GPT-5.1-Codex").unwrap().input, 1.25);
        assert_eq!(p.of("gpt-5-mini").unwrap().input, 0.25);
        assert!(p.of("some-local-model").is_none());
        assert!(p.of("unknown").is_none());
        assert!(p.of("").is_none());
        // 1M plain input and 1M output of a $3 / $15 model.
        let t = Tokens {
            input: 1_000_000,
            output: 1_000_000,
            ..Tokens::default()
        };
        assert_eq!(p.value("claude-sonnet-4-5", t), Some(18.0));
        // The cache saves the difference between input and cache read price.
        let c = Tokens {
            cache_read: 1_000_000,
            ..Tokens::default()
        };
        assert!((p.saved("claude-sonnet-4-5", c).unwrap() - 2.7).abs() < 1e-9);
        let file: PriceFile = serde_json::from_str(
            r#"{"models":{"Some-Local-Model":{"input":1.0,"output":2.0},"claude-opus-5":{"input":9.0,"output":9.0,"cache_read":1.0,"cache_write":2.0},"bad":{"input":-1.0,"output":1.0}}}"#,
        )
        .unwrap();
        let mine = Prices::with(file);
        assert_eq!(mine.of("some-local-model-q4").unwrap().output, 2.0);
        assert_eq!(mine.of("some-local-model").unwrap().cache_read, 0.1);
        assert_eq!(mine.of("claude-opus-5").unwrap().input, 9.0);
        // A longer name in the table is more exact than a shorter one in the file.
        assert_eq!(mine.of("claude-opus-5-5").unwrap().input, 4.0);
        assert!(mine.of("bad").is_none());
    }

    #[test]
    fn a_price_file_cannot_make_a_model_infinite_nameless_or_everything() {
        // TOML can say `inf` and `nan`; an empty name would start every model's name.
        let entry = |input: f64, output: f64, cache_read: Option<f64>, cache_write: Option<f64>| {
            PriceEntry {
                input,
                output,
                cache_read,
                cache_write,
            }
        };
        let mut models = BTreeMap::new();
        models.insert(
            "inf-input".to_owned(),
            entry(f64::INFINITY, 1.0, None, None),
        );
        models.insert("nan-output".to_owned(), entry(1.0, f64::NAN, None, None));
        models.insert(
            "inf-read".to_owned(),
            entry(1.0, 1.0, Some(f64::INFINITY), None),
        );
        models.insert(
            "inf-write".to_owned(),
            entry(1.0, 1.0, None, Some(f64::INFINITY)),
        );
        models.insert(String::new(), entry(1.0, 1.0, None, None));
        models.insert("vendor/".to_owned(), entry(1.0, 1.0, None, None));
        models.insert("  ".to_owned(), entry(1.0, 1.0, None, None));
        models.insert(
            "fine-model".to_owned(),
            entry(1.0, 2.0, Some(0.5), Some(1.5)),
        );
        let prices = Prices::with(PriceFile { models });
        for name in ["inf-input", "nan-output", "inf-read", "inf-write"] {
            assert!(prices.of(name).is_none(), "{name}");
        }
        // A nameless entry did not become the price of a model the table does not know.
        assert!(prices.of("some-unlisted-model").is_none());
        assert!(prices.of("").is_none());
        assert_eq!(prices.of("fine-model").unwrap().cache_write, 1.5);
        assert_eq!(prices.own.len(), 1);
    }

    #[test]
    fn the_period_adds_up_value_tokens_and_the_cache_and_says_when_a_model_has_no_price() {
        let mut data = Data::default();
        let sonnet = "claude-sonnet-4-5";
        data.usage.push((
            TODAY,
            "claude".into(),
            sonnet.into(),
            "api".into(),
            3,
            1_000_000,
            0,
            1_000_000,
            0,
        ));
        data.usage
            .push(usage(TODAY - 3, "codex", "gpt-5-codex", "web", 1_000_000));
        data.usage
            .push(usage(TODAY - 40, "claude", sonnet, "old", 5_000_000));
        let day = view(&data, Period::Today);
        // $3 of input and $0.30 of cache read.
        assert_eq!(day.spend.value, "$3.30");
        assert_eq!(day.spend.cache, "50% cached");
        assert_eq!(day.spend.tokens, "2.0M tokens");
        assert_eq!(day.spend.saved, "Caching saved about $2.70");
        let week = view(&data, Period::Week);
        assert_eq!(week.spend.value, "$13.30");
        assert_eq!(week.spend.split.len(), 2);
        assert_eq!(week.spend.split[0].0, "Claude");
        assert!((week.spend.split[0].1 - 3.3 / 13.3).abs() < 1e-9);
        // The month leaves out what is 40 days old.
        assert_eq!(view(&data, Period::Month).spend.value, "$13.30");
        // A model with no price: the figure is a lower bound.
        data.usage
            .push(usage(TODAY, "opencode", "mystery-9", "api", 1000));
        let v = view(&data, Period::Today);
        assert_eq!(v.spend.value, "≥ $3.30");
        assert_eq!(v.measure, "Tokens");
        assert_eq!(view(&Data::default(), Period::Today).spend.value, "—");
    }

    #[test]
    fn the_top_three_models_and_projects_by_share() {
        let mut data = Data::default();
        for (m, p, out) in [
            ("claude-sonnet-4-5", "a", 4_000_000),
            ("claude-opus-4-5", "b", 1_000_000),
            ("claude-haiku-4-5", "a", 1_000_000),
            ("gpt-5-codex", "c", 1_000_000),
            ("gpt-5-mini", "d", 1_000),
        ] {
            data.usage.push(usage(TODAY, "claude", m, p, out));
        }
        let v = view(&data, Period::Today);
        let names: Vec<&str> = v.models.iter().map(|m| m.name.as_str()).collect();
        // $60, $25, $10 (gpt-5-codex), $5 (haiku): the top three, by value.
        assert_eq!(names, ["sonnet-4-5", "opus-4-5", "gpt-5-codex"]);
        assert_eq!(v.models[0].percent, "60%");
        assert_eq!(v.models[0].figure, "$60.00");
        let projects: Vec<&str> = v.projects.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(projects, ["a", "b", "c"]);
    }

    #[test]
    fn the_trend_is_by_hour_today_and_by_day_for_a_week_and_a_month() {
        let mut data = Data::default();
        data.hours.push((
            TODAY * 24 + 9,
            "claude".into(),
            "claude-sonnet-4-5".into(),
            1,
            0,
            1_000_000,
            0,
            0,
        ));
        data.hours.push((
            (TODAY - 1) * 24 + 9,
            "claude".into(),
            "claude-sonnet-4-5".into(),
            1,
            0,
            9_000_000,
            0,
            0,
        ));
        data.usage
            .push(usage(TODAY, "claude", "claude-sonnet-4-5", "p", 1_000_000));
        data.usage.push(usage(
            TODAY - 2,
            "claude",
            "claude-sonnet-4-5",
            "p",
            2_000_000,
        ));
        let today = view(&data, Period::Today).trend;
        assert_eq!(today.len(), 24);
        assert_eq!(today[9].amount, 15.0);
        assert_eq!(today.iter().filter(|b| b.amount > 0.0).count(), 1);
        assert_eq!(
            view(&data, Period::Today).trend_axis,
            ["00:00", "12:00", "24:00"]
        );
        let week = view(&data, Period::Week).trend;
        assert_eq!(week.len(), 7);
        assert_eq!((week[6].amount, week[4].amount), (15.0, 30.0));
        assert_eq!(week[5].tip, "Nov 2 · $0.00");
        let month = view(&data, Period::Month).trend;
        assert_eq!(month.len(), 30);
        assert_eq!(
            view(&data, Period::Month).trend_axis,
            ["Oct 5", "Oct 19", "Nov 3"]
        );
        assert_eq!(
            view(&data, Period::Week).trend_axis,
            ["Oct 28", "Oct 31", "Nov 3"]
        );
        assert_eq!(month[22].tip, "Oct 27 · $0.00");
    }

    #[test]
    fn the_activity_grid_has_thirteen_weeks_a_streak_and_the_busiest_day() {
        let mut data = Data::default();
        for d in [TODAY - 2, TODAY - 1, TODAY] {
            data.usage
                .push(usage(d, "claude", "claude-sonnet-4-5", "p", 100));
        }
        data.usage
            .push(usage(TODAY - 10, "claude", "claude-sonnet-4-5", "p", 5000));
        data.usage
            .push(usage(TODAY - 12, "claude", "claude-sonnet-4-5", "p", 1));
        let a = view(&data, Period::Today).activity;
        assert_eq!(a.weeks.len(), 13);
        assert_eq!((a.streak, a.active), (3, 5));
        assert_eq!(a.busiest, "Oct 24 · 5.0k");
        // Today is a Tuesday: the last column has Monday and Tuesday, then nothing yet.
        let last = a.weeks.last().unwrap();
        assert!(last[0].is_some() && last[1].is_some() && last[2].is_none());
        assert_eq!(last[1].as_ref().unwrap().tip, "Tue Nov 3 · 100 tokens");
        assert_eq!(last[1].as_ref().unwrap().level, 4);
        assert_eq!(a.weeks[12][0].as_ref().unwrap().level, 4);
        assert_eq!(a.weeks[10][5].as_ref().unwrap().level, 4, "the busiest day");
        assert_eq!(a.weeks[0][0].as_ref().unwrap().level, 0);
        assert!(a.weeks[0][0].as_ref().unwrap().tip.ends_with("nothing"));
        // A quiet today does not break a run that reaches yesterday.
        data.usage.retain(|u| u.0 != TODAY);
        assert_eq!(view(&data, Period::Today).activity.streak, 2);
        data.usage.clear();
        let none = view(&data, Period::Today).activity;
        assert_eq!(
            (none.streak, none.active, none.busiest.as_str()),
            (0, 0, "—")
        );
    }

    fn window(
        agent: &str,
        plan: &str,
        minutes: u32,
        used: u32,
        resets: u64,
        seen_ms: u64,
    ) -> WindowRow {
        (agent.into(), plan.into(), minutes, used, resets, seen_ms)
    }

    #[test]
    fn limits_show_the_session_and_the_week_left_or_used_with_pace_and_age() {
        let mut data = Data::default();
        data.usage
            .push(usage(TODAY, "codex", "gpt-5-codex", "p", 10));
        let now_s = NOW / 1000;
        data.windows.push(window(
            "codex",
            "plus",
            300,
            123,
            now_s + 2 * 3600 + 600,
            NOW - 60_000,
        ));
        data.windows.push(window(
            "codex",
            "plus",
            10080,
            400,
            now_s + 3 * 86_400 + 4 * 3600,
            NOW - 20 * 60_000,
        ));
        let left = view(&data, Period::Today).limits;
        assert_eq!(left.len(), 1);
        let card = &left[0];
        assert_eq!((card.title.as_str(), card.plan.as_str()), ("Codex", "Plus"));
        let (s, w) = (&card.meters[0], &card.meters[1]);
        assert_eq!(
            (s.label.as_str(), s.value.as_str(), s.countdown.as_str()),
            ("Session", "88% left", "2 h 10 min")
        );
        assert_eq!(s.fill, Some(0.123));
        assert!((s.pace.unwrap() - (1.0 - 7800.0 / 18000.0)).abs() < 1e-9);
        assert_eq!(s.stale, None, "read a minute ago");
        assert_eq!(
            (w.label.as_str(), w.value.as_str(), w.countdown.as_str()),
            ("Week", "60% left", "3 d 4 h")
        );
        assert_eq!(w.stale.as_deref(), Some("20 min ago"));
        let used = compute(
            &data,
            Options {
                period: Period::Today,
                left: false,
            },
            &Prices::default(),
            NOW,
        )
        .limits;
        assert_eq!(used[0].meters[0].value, "12% used");
        // The colour turns warm as the window fills.
        data.windows[0].3 = 750;
        data.windows[1].3 = 950;
        let warm = view(&data, Period::Today).limits;
        assert_eq!(
            (warm[0].meters[0].heat, warm[0].meters[1].heat),
            (Heat::Warm, Heat::Hot)
        );
        // A window whose renewal has passed since it was read is not shown as if it still counted.
        data.windows[0].4 = now_s - 5;
        let renewed = &view(&data, Period::Today).limits[0].meters[0];
        assert_eq!(
            (renewed.value.as_str(), renewed.fill, renewed.pace),
            ("Renewed", None, None)
        );
    }

    #[test]
    fn an_agent_with_no_reading_shows_a_dash_and_claude_works_out_its_five_hour_window() {
        let mut data = Data::default();
        data.usage
            .push(usage(TODAY, "claude", "claude-sonnet-4-5", "p", 10));
        data.usage.push(usage(TODAY, "opencode", "x", "p", 10));
        // Claude made requests at 09:00 and 11:00 UTC: the window opened at 09:00 and ends at 14:00, 2 h from 12:00.
        for h in [9, 11] {
            data.hours
                .push((TODAY * 24 + h, "claude".into(), "m".into(), 1, 1, 1, 0, 0));
        }
        let cards = view(&data, Period::Today).limits;
        let claude = &cards[0].meters[0];
        assert_eq!(
            (claude.value.as_str(), claude.countdown.as_str()),
            ("—", "2 h")
        );
        assert!((claude.pace.unwrap() - 0.6).abs() < 1e-9);
        assert_eq!(cards[0].meters[1].value, "—");
        let other = &cards[1];
        assert_eq!(other.title, "OpenCode");
        assert!(
            other
                .meters
                .iter()
                .all(|m| m.value == "—" && m.fill.is_none())
        );
        // A window that ended is not shown as going on, and a later request opens a new one.
        data.hours.clear();
        data.hours
            .push((TODAY * 24 + 3, "claude".into(), "m".into(), 1, 1, 1, 0, 0));
        assert_eq!(view(&data, Period::Today).limits[0].meters[0].countdown, "");
        data.hours
            .push((TODAY * 24 + 11, "claude".into(), "m".into(), 1, 1, 1, 0, 0));
        assert_eq!(
            view(&data, Period::Today).limits[0].meters[0].countdown,
            "4 h"
        );
        // A limit that was hit, from the log, until it renews.
        data.limits.push((
            "claude".into(),
            "five_hour".into(),
            NOW / 1000 + 5400,
            NOW - 1000,
        ));
        let hit = &view(&data, Period::Today).limits[0].meters[0];
        assert_eq!(
            (hit.value.as_str(), hit.countdown.as_str(), hit.heat),
            ("Limit reached", "1 h 30 min", Heat::Hot)
        );
        data.limits[0].2 = NOW / 1000 - 1;
        assert_ne!(
            view(&data, Period::Today).limits[0].meters[0].value,
            "Limit reached"
        );
    }

    fn session(
        agent: &str,
        id: &str,
        state: &str,
        model: &str,
        out: u64,
        started: u64,
        last: u64,
    ) -> SessionRow {
        (
            agent.into(),
            id.into(),
            state.into(),
            model.into(),
            2,
            1_000_000,
            out,
            0,
            0,
            started,
            last,
        )
    }

    #[test]
    fn work_in_progress_has_the_project_the_clock_the_model_and_the_cost_and_idle_agents_say_when()
    {
        let mut data = Data::default();
        data.sessions.push(session(
            "claude",
            "s1",
            "working",
            "claude-sonnet-4-5",
            12_345,
            NOW - 125_000,
            NOW - 1000,
        ));
        data.sessions.push(session(
            "codex",
            "s2",
            "working",
            "gpt-5-codex",
            50,
            NOW - 5000,
            NOW,
        ));
        data.sessions
            .push(session("opencode", "s3", "working", "", 1, NOW - 9000, NOW));
        data.sessions
            .push(session("copilot", "s4", "idle", "", 1, 0, NOW - 7 * 60_000));
        data.projects
            .push(("claude".into(), "s1".into(), "autark".into()));
        let now = view(&data, Period::Today).now;
        assert_eq!(now.rows.len(), 2);
        assert_eq!(now.more, 1);
        // The newest turn first.
        assert_eq!(now.rows[0].title, "Codex");
        assert_eq!(now.rows[0].detail, "0:05 · gpt-5-codex · 50 out · $1.25");
        assert_eq!(now.rows[1].title, "OpenCode");
        data.sessions
            .retain(|s| s.0 == "claude" || s.0 == "copilot");
        let two = view(&data, Period::Today).now;
        assert_eq!(two.rows[0].title, "Claude · autark");
        assert_eq!(two.rows[0].detail, "2:05 · sonnet-4-5 · 12k out · $3.19");
        data.sessions[0].2 = "idle".into();
        let idle = view(&data, Period::Today).now;
        assert_eq!(idle.rows[0].title, "Claude · autark");
        assert_eq!(idle.rows[0].detail, "idle · just now");
        assert_eq!(idle.rows[1].detail, "idle · 7 min ago");
        assert!(idle.rows.iter().all(|r| !r.working));
    }

    #[test]
    fn the_status_says_reading_empty_or_ready() {
        let mut data = Data {
            scanning: true,
            ..Data::default()
        };
        assert_eq!(view(&data, Period::Today).status, Status::Reading);
        data.scanning = false;
        assert_eq!(view(&data, Period::Today).status, Status::Empty);
        data.usage.push(usage(TODAY, "claude", "m", "p", 1));
        data.scanning = true;
        let v = view(&data, Period::Today);
        assert_eq!((v.status, v.partial), (Status::Ready, true));
    }

    #[test]
    fn plan_multiples_are_for_the_month_and_only_for_a_plan_a_log_names() {
        let mut data = Data::default();
        data.usage
            .push(usage(TODAY, "codex", "gpt-5-codex", "p", 20_000_000));
        data.windows
            .push(window("codex", "plus", 300, 10, NOW / 1000 + 100, NOW));
        assert!(view(&data, Period::Week).spend.multiples.is_empty());
        // 20M output at $10 per million is $200: ten times a $20 plan.
        assert_eq!(
            view(&data, Period::Month).spend.multiples,
            ["Codex 10× Plus"]
        );
        data.windows[0].1 = "enterprise".into();
        assert!(view(&data, Period::Month).spend.multiples.is_empty());
    }

    #[test]
    fn words_for_numbers_times_and_names() {
        assert_eq!(
            [
                count(950),
                count(1234),
                count(34_000),
                count(2_100_000),
                count(3_000_000_000)
            ],
            ["950", "1.2k", "34k", "2.1M", "3.0G"]
        );
        assert_eq!(
            [money(0.4), money(12.4), money(340.0), money(1234.0)],
            ["$0.40", "$12.40", "$340", "$1.2k"]
        );
        assert_eq!(
            [
                countdown(30),
                countdown(720),
                countdown(7800),
                countdown(3 * 86_400 + 4 * 3600)
            ],
            ["< 1 min", "12 min", "2 h 10 min", "3 d 4 h"]
        );
        assert_eq!(
            [ago(10), ago(300), ago(7200), ago(3 * 86_400)],
            ["just now", "5 min ago", "2 h ago", "3 d ago"]
        );
        assert_eq!(
            [clock(42_000), clock(723_000), clock(3_723_000)],
            ["0:42", "12:03", "1:02:03"]
        );
        assert_eq!(short_model("claude-opus-4-5-20251101"), "opus-4-5");
        assert_eq!(short_model("gpt-5-codex"), "gpt-5-codex");
        assert_eq!(short_model("anthropic/claude-haiku-4-5"), "haiku-4-5");
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_723), (2024, 1, 1));
        assert_eq!(date(19_782), "Feb 29");
        assert_eq!(plan_title("plus"), "Plus");
        assert_eq!(plan_title(""), "");
    }
}
