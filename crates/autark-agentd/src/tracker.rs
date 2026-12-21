//! Sessions and what changes in them, from events. No files and no clock: the time comes in as an argument, so the
//! rules (when a turn starts, when it ends, what is counted once) are tested with made-up events.
//!
//! An [`Event`] has no field for text. That is the privacy rule of the crate, held by the type.

use std::collections::HashMap;

use crate::agent::Agent;

/// Token counts. Cache reads and writes are kept apart from plain input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Tokens {
    pub fn plus(self, other: Tokens) -> Tokens {
        Tokens {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            cache_write: self.cache_write.saturating_add(other.cache_write),
        }
    }

    pub fn minus(self, other: Tokens) -> Tokens {
        Tokens {
            input: self.input.saturating_sub(other.input),
            output: self.output.saturating_sub(other.output),
            cache_read: self.cache_read.saturating_sub(other.cache_read),
            cache_write: self.cache_write.saturating_sub(other.cache_write),
        }
    }
}

/// What a log line says, reduced to what is kept. Times are milliseconds since the epoch. `id`s are the log's own
/// opaque ids (they tell one message from another), never text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The owner sent a prompt.
    TurnStarted {
        at: Option<u64>,
        id: Option<String>,
    },
    /// A message of the agent used these tokens. Seen again with the same `id` (a log that writes a message in several
    /// lines, or rewrites it as it grows), it replaces the earlier count and does not add to it.
    Message {
        id: String,
        at: Option<u64>,
        model: Option<String>,
        tokens: Tokens,
    },
    /// The session's running total, for logs that keep one.
    Cumulative {
        at: Option<u64>,
        model: Option<String>,
        tokens: Tokens,
    },
    Model(String),
    /// The agent finished its answer.
    TurnFinished {
        at: Option<u64>,
        duration_ms: Option<u64>,
    },
    /// The turn was cut short (interrupted, cancelled): it ends, with no notice.
    TurnAborted {
        at: Option<u64>,
    },
    /// The folder the session works in, as a project name (see [`crate::parse::project_of`]).
    Project(String),
    /// The session works in one of agent-kitchen's worktrees (see [`crate::parse::is_kitchen`]).
    Kitchen,
    /// What the agent's own log says of the account's usage limits: the plan and the windows seen with their share
    /// used. The newest reading replaces the older.
    Windows {
        at: Option<u64>,
        plan: Option<String>,
        windows: Vec<Window>,
    },
    /// The account hit a usage limit of this `kind` (`five_hour`), which resets at `resets_at` (seconds).
    Limit {
        kind: String,
        resets_at: Option<u64>,
        at: Option<u64>,
    },
}

/// One usage window of an account: how long it is, how much of it is spent (in tenths of a percent) and when it renews
/// (seconds since the epoch, 0 if unknown).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub minutes: u64,
    pub used_tenths: u32,
    pub resets_at: u64,
}

/// The newest limit windows an agent's log gave, with when they were read (milliseconds) and the plan's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsInfo {
    pub agent: Agent,
    pub plan: String,
    pub seen: u64,
    pub windows: Vec<Window>,
}

/// A turn that shows no sign of life for this long, in a session still marked working, is taken to have died with its
/// agent.
pub const STALE_MS: u64 = 30 * 60 * 1000;
/// Something that happened longer ago than this when it is read is the past, not news: it changes the state and raises
/// no signal or notice. (A log that was not being watched, or one that is read from its start.)
pub const LIVE_MS: u64 = 5 * 60 * 1000;
/// A session untouched for this long is forgotten.
pub const FORGET_MS: u64 = 48 * 60 * 60 * 1000;
/// The most sessions kept; the least recently active go first.
pub const MAX_SESSIONS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Working,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Working => "working",
        }
    }
}

#[derive(Clone, Debug)]
struct Session {
    state: State,
    model: Option<String>,
    turns: u32,
    /// Tokens of the turns before the current (or last) one.
    base: Tokens,
    /// Tokens of the current (or last) turn.
    turn: Tokens,
    messages: HashMap<String, Tokens>,
    /// The running total last seen, and what it was when the turn began.
    cumulative: Tokens,
    cumulative_at_start: Tokens,
    started: u64,
    last_activity: u64,
    last_start_id: Option<String>,
    project: String,
    /// Works in one of agent-kitchen's worktrees.
    kitchen: bool,
}

/// What the outside world is told about a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub agent: Agent,
    pub id: String,
    pub state: State,
    pub model: String,
    pub turns: u32,
    pub tokens: Tokens,
    pub turn_started: u64,
    pub last_activity: u64,
    /// The project's name, empty when the log did not say.
    pub project: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitInfo {
    pub agent: Agent,
    pub kind: String,
    pub resets_at: u64,
    pub seen: u64,
}

/// What happened, for signals and notices. Never produced while replaying a log's past.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Started {
        agent: Agent,
        session: String,
    },
    Finished {
        agent: Agent,
        session: String,
        model: String,
        duration_ms: u64,
        tokens: Tokens,
        /// The session works in one of agent-kitchen's worktrees.
        kitchen: bool,
    },
    Limit {
        agent: Agent,
        kind: String,
        resets_at: u64,
    },
}

#[derive(Debug, Default)]
pub struct Tracker {
    sessions: HashMap<(Agent, String), Session>,
    limits: HashMap<Agent, LimitInfo>,
    windows: HashMap<Agent, WindowsInfo>,
}

fn clean(text: &str) -> Option<String> {
    let ok = !text.is_empty()
        && text.len() <= 96
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'-' | b'_' | b'.' | b':' | b'/' | b'@' | b'[' | b']')
        });
    ok.then(|| text.to_owned())
}

impl Tracker {
    /// Applies the events of one session. `now` stands in for events without a time. With `replay`, the events are the
    /// log's past (read at start-up): the state is brought up to date and no [`Change`] is returned, so that an old
    /// finish does not raise a notice. Events that carry a time more than [`LIVE_MS`] old are treated the same way.
    pub fn apply(
        &mut self,
        agent: Agent,
        session: &str,
        events: Vec<Event>,
        now: u64,
        replay: bool,
    ) -> Vec<Change> {
        let mut changes = Vec::new();
        // The windows are the account's, not the session's: they are kept whether or not the session is.
        let mut events = events;
        events.retain(|event| {
            if let Event::Windows { at, plan, windows } = event {
                self.note_windows(agent, at.unwrap_or(now), plan.as_deref(), windows);
                return false;
            }
            true
        });
        // A folder or a limit reading alone is no reason to show a session that has done nothing yet.
        if events.is_empty()
            || (!self.sessions.contains_key(&(agent, session.to_owned()))
                && events
                    .iter()
                    .all(|e| matches!(e, Event::Project(_) | Event::Kitchen)))
        {
            return changes;
        }
        let s = self
            .sessions
            .entry((agent, session.to_owned()))
            .or_insert_with(|| Session {
                state: State::Idle,
                model: None,
                turns: 0,
                base: Tokens::default(),
                turn: Tokens::default(),
                messages: HashMap::new(),
                cumulative: Tokens::default(),
                cumulative_at_start: Tokens::default(),
                started: 0,
                last_activity: 0,
                last_start_id: None,
                project: String::new(),
                kitchen: false,
            });
        // Events without a time of their own count as happening now, unless they are the past being replayed.
        let live = (!replay).then_some(now);
        for event in events {
            match event {
                Event::TurnStarted { at, id } => {
                    let quiet = replay || at.is_some_and(|a| now.saturating_sub(a) > LIVE_MS);
                    let at = at.unwrap_or(now);
                    if id.is_some() && id == s.last_start_id {
                        continue;
                    }
                    // A prompt sent while the agent is busy joins the turn it is in; one sent to a dead turn starts anew.
                    if s.state == State::Working && at.saturating_sub(s.last_activity) < STALE_MS {
                        s.last_activity = s.last_activity.max(at);
                        continue;
                    }
                    s.base = s.base.plus(s.turn);
                    s.turn = Tokens::default();
                    s.messages.clear();
                    s.cumulative_at_start = s.cumulative;
                    s.state = State::Working;
                    s.turns = s.turns.saturating_add(1);
                    s.started = at;
                    s.last_activity = at;
                    s.last_start_id = id;
                    if !quiet {
                        changes.push(Change::Started {
                            agent,
                            session: session.to_owned(),
                        });
                    }
                }
                Event::Message {
                    id,
                    at,
                    model,
                    tokens,
                } => {
                    if let Some(model) = model.as_deref().and_then(clean) {
                        s.model = Some(model);
                    }
                    s.messages.insert(id, tokens);
                    s.turn = s
                        .messages
                        .values()
                        .fold(Tokens::default(), |sum, t| sum.plus(*t));
                    s.last_activity = s.last_activity.max(at.or(live).unwrap_or(0));
                }
                Event::Cumulative { at, model, tokens } => {
                    if let Some(model) = model.as_deref().and_then(clean) {
                        s.model = Some(model);
                    }
                    s.cumulative = tokens;
                    s.turn = tokens.minus(s.cumulative_at_start);
                    s.last_activity = s.last_activity.max(at.or(live).unwrap_or(0));
                }
                Event::Model(model) => {
                    if let Some(model) = clean(&model) {
                        s.model = Some(model);
                    }
                }
                Event::TurnFinished { at, duration_ms } => {
                    if s.state != State::Working {
                        continue;
                    }
                    let quiet = replay || at.is_some_and(|a| now.saturating_sub(a) > LIVE_MS);
                    let at = at.unwrap_or(now);
                    s.state = State::Idle;
                    s.last_activity = s.last_activity.max(at);
                    if !quiet {
                        changes.push(Change::Finished {
                            agent,
                            session: session.to_owned(),
                            model: s.model.clone().unwrap_or_default(),
                            duration_ms: duration_ms
                                .unwrap_or_else(|| at.saturating_sub(s.started)),
                            tokens: s.turn,
                            kitchen: s.kitchen,
                        });
                    }
                }
                Event::TurnAborted { at } => {
                    if s.state == State::Working {
                        s.state = State::Idle;
                        s.last_activity = s.last_activity.max(at.unwrap_or(now));
                    }
                }
                Event::Project(name) => s.project = name.chars().take(48).collect(),
                Event::Kitchen => s.kitchen = true,
                // Taken out above: the account's windows are not the session's.
                Event::Windows { .. } => {}
                Event::Limit {
                    kind,
                    resets_at,
                    at,
                } => {
                    let Some(kind) = clean(&kind) else { continue };
                    let info = LimitInfo {
                        agent,
                        kind: kind.clone(),
                        resets_at: resets_at.unwrap_or(0),
                        seen: at.unwrap_or(now),
                    };
                    let quiet = replay || at.is_some_and(|a| now.saturating_sub(a) > LIVE_MS);
                    let same = self
                        .limits
                        .get(&agent)
                        .is_some_and(|old| old.kind == kind && old.resets_at == info.resets_at);
                    if !same {
                        if !quiet {
                            changes.push(Change::Limit {
                                agent,
                                kind,
                                resets_at: info.resets_at,
                            });
                        }
                        self.limits.insert(agent, info);
                    }
                }
            }
        }
        changes
    }

    /// The sessions as they are at `now`, newest activity first. A session still marked working that has been silent
    /// for [`STALE_MS`] is shown idle.
    pub fn sessions(&self, now: u64) -> Vec<Info> {
        let mut all: Vec<Info> = self
            .sessions
            .iter()
            .map(|((agent, id), s)| Info {
                agent: *agent,
                id: id.clone(),
                state: if s.state == State::Working
                    && now.saturating_sub(s.last_activity) < STALE_MS
                {
                    State::Working
                } else {
                    State::Idle
                },
                model: s.model.clone().unwrap_or_default(),
                turns: s.turns,
                tokens: s.base.plus(s.turn),
                turn_started: s.started,
                last_activity: s.last_activity,
                project: s.project.clone(),
            })
            .collect();
        all.sort_by(|a, b| {
            b.last_activity
                .cmp(&a.last_activity)
                .then_with(|| a.id.cmp(&b.id))
        });
        all
    }

    pub fn limits(&self) -> Vec<LimitInfo> {
        let mut all: Vec<LimitInfo> = self.limits.values().cloned().collect();
        all.sort_by_key(|l| l.agent);
        all
    }

    /// Keeps the windows `agent` gave if they are the newest seen and there are any.
    pub fn note_windows(
        &mut self,
        agent: Agent,
        seen: u64,
        plan: Option<&str>,
        windows: &[Window],
    ) {
        let newer = self.windows.get(&agent).is_none_or(|old| seen >= old.seen);
        if newer && !windows.is_empty() {
            self.windows.insert(
                agent,
                WindowsInfo {
                    agent,
                    plan: plan.and_then(clean).unwrap_or_default(),
                    seen,
                    windows: windows.to_vec(),
                },
            );
        }
    }

    /// The newest limit windows each agent's log gave, by agent.
    pub fn windows(&self) -> Vec<WindowsInfo> {
        let mut all: Vec<WindowsInfo> = self.windows.values().cloned().collect();
        all.sort_by_key(|w| w.agent);
        all
    }

    /// Forgets sessions silent for [`FORGET_MS`], and the oldest beyond [`MAX_SESSIONS`].
    pub fn tidy(&mut self, now: u64) {
        self.sessions
            .retain(|_, s| now.saturating_sub(s.last_activity) < FORGET_MS);
        if self.sessions.len() > MAX_SESSIONS {
            let mut ages: Vec<u64> = self.sessions.values().map(|s| s.last_activity).collect();
            ages.sort_unstable();
            let cutoff = ages[self.sessions.len() - MAX_SESSIONS];
            self.sessions.retain(|_, s| s.last_activity >= cutoff);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Agent = Agent::Claude;

    fn tokens(input: u64, output: u64) -> Tokens {
        Tokens {
            input,
            output,
            ..Tokens::default()
        }
    }

    fn start(at: u64, id: &str) -> Event {
        Event::TurnStarted {
            at: Some(at),
            id: Some(id.into()),
        }
    }

    fn message(id: &str, at: u64, t: Tokens) -> Event {
        Event::Message {
            id: id.into(),
            at: Some(at),
            model: Some("claude-sonnet-5-5".into()),
            tokens: t,
        }
    }

    #[test]
    fn a_finished_turn_says_whether_the_session_is_a_kitchen_cooks() {
        let mut t = Tracker::default();
        t.apply(
            A,
            "cook",
            vec![Event::Kitchen, start(1_000, "u1")],
            0,
            false,
        );
        t.apply(A, "mine", vec![start(1_000, "u1")], 0, false);
        let kitchen = |changes: Vec<Change>| match changes.as_slice() {
            [Change::Finished { kitchen, .. }] => *kitchen,
            other => panic!("{other:?}"),
        };
        assert!(kitchen(t.apply(A, "cook", vec![finish(5_000)], 0, false)));
        assert!(!kitchen(t.apply(A, "mine", vec![finish(5_000)], 0, false)));
    }

    fn finish(at: u64) -> Event {
        Event::TurnFinished {
            at: Some(at),
            duration_ms: None,
        }
    }

    #[test]
    fn a_turn_starts_works_and_finishes_once() {
        let mut t = Tracker::default();
        assert_eq!(
            t.apply(A, "s", vec![start(1_000, "u1")], 0, false),
            [Change::Started {
                agent: A,
                session: "s".into()
            }]
        );
        assert!(
            t.apply(A, "s", vec![message("m1", 2_000, tokens(10, 5))], 0, false)
                .is_empty()
        );
        let done = t.apply(A, "s", vec![finish(5_000), finish(5_001)], 0, false);
        // The second finish (the log says it twice) changes nothing.
        assert_eq!(
            done,
            [Change::Finished {
                agent: A,
                session: "s".into(),
                model: "claude-sonnet-5-5".into(),
                duration_ms: 4_000,
                tokens: tokens(10, 5),
                kitchen: false
            }]
        );
        let info = &t.sessions(6_000)[0];
        assert_eq!(
            (info.state, info.turns, info.tokens),
            (State::Idle, 1, tokens(10, 5))
        );
    }

    #[test]
    fn the_project_and_the_newest_limit_windows_are_kept() {
        let w = |minutes, used_tenths| Window {
            minutes,
            used_tenths,
            resets_at: 5,
        };
        let mut t = Tracker::default();
        t.apply(
            A,
            "s",
            vec![
                start(1, "u1"),
                Event::Project("autark".into()),
                Event::Windows {
                    at: Some(100),
                    plan: Some("plus".into()),
                    windows: vec![w(300, 120), w(10080, 40)],
                },
                // An older reading arriving late does not replace the newer one.
                Event::Windows {
                    at: Some(50),
                    plan: None,
                    windows: vec![w(300, 999)],
                },
                // A reading with no window changes nothing.
                Event::Windows {
                    at: Some(200),
                    plan: None,
                    windows: vec![],
                },
            ],
            0,
            true,
        );
        assert_eq!(t.sessions(10)[0].project, "autark");
        let seen = t.windows();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            (seen[0].plan.as_str(), seen[0].seen, seen[0].windows.clone()),
            ("plus", 100, vec![w(300, 120), w(10080, 40)])
        );
    }

    #[test]
    fn a_batch_of_only_a_project_or_only_windows_makes_no_session() {
        let w = Window {
            minutes: 300,
            used_tenths: 10,
            resets_at: 5,
        };
        let mut t = Tracker::default();
        t.apply(
            A,
            "ghost",
            vec![
                Event::Project("autark".into()),
                Event::Windows {
                    at: Some(100),
                    plan: None,
                    windows: vec![w],
                },
            ],
            100,
            false,
        );
        // The account's windows are kept; there is no session to show for them.
        assert!(t.sessions(100).is_empty());
        assert_eq!(t.windows().len(), 1);
        // A project on a session that exists is kept, and one that comes with a turn makes the session.
        t.apply(A, "s", vec![start(1, "u1")], 100, false);
        t.apply(A, "s", vec![Event::Project("api".into())], 100, false);
        assert_eq!(t.sessions(100)[0].project, "api");
        t.apply(
            A,
            "s2",
            vec![Event::Project("web".into()), start(2, "u2")],
            100,
            false,
        );
        assert_eq!(t.sessions(100).len(), 2);
    }

    #[test]
    fn a_message_seen_again_replaces_its_count() {
        let mut t = Tracker::default();
        t.apply(
            A,
            "s",
            vec![
                start(1, "u1"),
                message("m1", 2, tokens(10, 1)),
                message("m1", 3, tokens(10, 40)),
                message("m2", 4, tokens(7, 2)),
            ],
            0,
            false,
        );
        assert_eq!(t.sessions(10)[0].tokens, tokens(17, 42));
    }

    #[test]
    fn tokens_add_up_across_turns_and_late_lines_still_count_to_the_turn_they_belong_to() {
        let mut t = Tracker::default();
        t.apply(
            A,
            "s",
            vec![start(1, "u1"), message("m1", 2, tokens(1, 1)), finish(3)],
            0,
            false,
        );
        // The last line of the finished message arrives after the finish.
        t.apply(A, "s", vec![message("m1", 3, tokens(1, 9))], 0, false);
        t.apply(
            A,
            "s",
            vec![start(10, "u2"), message("m2", 11, tokens(5, 5))],
            0,
            false,
        );
        let info = &t.sessions(20)[0];
        assert_eq!(
            (info.turns, info.tokens, info.state),
            (2, tokens(6, 14), State::Working)
        );
    }

    #[test]
    fn the_same_prompt_twice_is_one_turn_and_a_prompt_while_busy_joins_the_turn() {
        let mut t = Tracker::default();
        assert_eq!(
            t.apply(A, "s", vec![start(1, "u1"), start(1, "u1")], 0, false)
                .len(),
            1
        );
        assert!(t.apply(A, "s", vec![start(50, "u2")], 0, false).is_empty());
        assert_eq!(t.sessions(60)[0].turns, 1);
        assert_eq!(t.apply(A, "s", vec![finish(100)], 0, false).len(), 1);
    }

    #[test]
    fn a_turn_that_died_is_started_over_by_the_next_prompt_and_shown_idle() {
        let mut t = Tracker::default();
        t.apply(A, "s", vec![start(1_000, "u1")], 0, false);
        assert_eq!(t.sessions(1_000 + STALE_MS - 1)[0].state, State::Working);
        assert_eq!(t.sessions(1_000 + STALE_MS)[0].state, State::Idle);
        let changes = t.apply(A, "s", vec![start(1_000 + STALE_MS + 5, "u2")], 0, false);
        assert_eq!(
            changes,
            [Change::Started {
                agent: A,
                session: "s".into()
            }]
        );
        assert_eq!(t.sessions(1_000 + STALE_MS + 6)[0].turns, 2);
    }

    #[test]
    fn an_aborted_turn_ends_without_a_finish() {
        let mut t = Tracker::default();
        t.apply(A, "s", vec![start(1, "u1")], 0, false);
        assert!(
            t.apply(
                A,
                "s",
                vec![Event::TurnAborted { at: Some(2) }, finish(3)],
                0,
                false
            )
            .is_empty()
        );
        assert_eq!(t.sessions(4)[0].state, State::Idle);
    }

    #[test]
    fn replaying_the_past_brings_the_state_up_to_date_and_says_nothing() {
        let mut t = Tracker::default();
        let past = vec![
            start(1, "u1"),
            message("m1", 2, tokens(3, 4)),
            finish(5),
            start(10, "u2"),
            message("m2", 11, tokens(1, 1)),
        ];
        assert!(t.apply(A, "s", past, 99_999, true).is_empty());
        let info = &t.sessions(12)[0];
        assert_eq!(
            (info.state, info.turns, info.tokens),
            (State::Working, 2, tokens(4, 5))
        );
        // The turn it found open finishes with a notice, because that happens now.
        assert_eq!(t.apply(A, "s", vec![finish(20)], 30, false).len(), 1);
    }

    #[test]
    fn events_that_are_old_when_read_are_the_past_even_when_not_replayed() {
        let mut t = Tracker::default();
        let now = 10 * LIVE_MS;
        // A log nobody was watching, read from its start: nothing is news.
        assert!(
            t.apply(A, "s", vec![start(1_000, "u1"), finish(2_000)], now, false)
                .is_empty()
        );
        // Something that just happened is.
        assert_eq!(
            t.apply(
                A,
                "s",
                vec![start(now - 1_000, "u2"), finish(now - 500)],
                now,
                false
            )
            .len(),
            2
        );
    }

    #[test]
    fn a_running_total_gives_the_turns_tokens_by_difference() {
        let mut t = Tracker::default();
        let total = |input, output| Event::Cumulative {
            at: Some(2),
            model: Some("gpt-5-codex".into()),
            tokens: tokens(input, output),
        };
        t.apply(
            Agent::Codex,
            "s",
            vec![
                start(1, "t1"),
                total(100, 10),
                total(100, 10),
                total(150, 30),
            ],
            0,
            false,
        );
        let done = t.apply(Agent::Codex, "s", vec![finish(3)], 0, false);
        assert!(
            matches!(&done[0], Change::Finished { tokens: t, model, .. } if *t == tokens(150, 30) && model == "gpt-5-codex")
        );
        t.apply(
            Agent::Codex,
            "s",
            vec![start(10, "t2"), total(160, 35)],
            0,
            false,
        );
        let info = &t.sessions(11)[0];
        assert_eq!(info.tokens, tokens(160, 35), "the total is the log's total");
    }

    #[test]
    fn a_limit_is_reported_once_per_reset() {
        let mut t = Tracker::default();
        let limit = |resets| Event::Limit {
            kind: "five_hour".into(),
            resets_at: Some(resets),
            at: Some(1),
        };
        assert_eq!(
            t.apply(A, "s", vec![limit(900), limit(900)], 0, false),
            [Change::Limit {
                agent: A,
                kind: "five_hour".into(),
                resets_at: 900
            }]
        );
        assert_eq!(t.apply(A, "s", vec![limit(1800)], 0, false).len(), 1);
        assert_eq!(t.limits()[0].resets_at, 1800);
    }

    #[test]
    fn odd_text_from_a_log_is_not_passed_on() {
        let mut t = Tracker::default();
        t.apply(
            A,
            "s",
            vec![
                start(1, "u1"),
                Event::Model("a model with spaces\nand a newline".into()),
                Event::Limit {
                    kind: "<script>".into(),
                    resets_at: None,
                    at: None,
                },
            ],
            0,
            false,
        );
        assert_eq!(t.sessions(2)[0].model, "");
        assert!(t.limits().is_empty());
    }

    #[test]
    fn old_and_too_many_sessions_are_forgotten() {
        let mut t = Tracker::default();
        t.apply(A, "old", vec![start(1, "u")], 0, false);
        t.apply(A, "new", vec![start(FORGET_MS, "u")], 0, false);
        t.tidy(FORGET_MS + 10);
        assert_eq!(t.sessions(FORGET_MS + 10).len(), 1);
        for n in 0..MAX_SESSIONS + 20 {
            t.apply(
                A,
                &format!("s{n}"),
                vec![start(FORGET_MS + n as u64, "u")],
                0,
                false,
            );
        }
        t.tidy(FORGET_MS + 10_000);
        let kept = t.sessions(FORGET_MS + 10_000);
        assert!(kept.len() <= MAX_SESSIONS);
        assert!(
            kept.iter()
                .any(|s| s.id == format!("s{}", MAX_SESSIONS + 19)),
            "the newest stays"
        );
    }
}
