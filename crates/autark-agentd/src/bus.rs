//! `org.autark.Agents1` on the session bus: read-only. The Island (or anything) can read the properties and listen to the
//! signals; there is no method, so nothing on the bus can change what the daemon does.
//!
//! Properties:
//! - `Working` (`u`): how many sessions have a turn running.
//! - `Sessions` (`a(ssssutttttt)`): see [`SessionRow`].
//! - `Limits` (`a(sstt)`): see [`LimitRow`].
//!
//! More, added for the Island's agents page (the properties above are as they were):
//! - `Projects` (`a(sss)`): agent, session id, project name (a folder's last name, `""` if not known).
//! - `Windows` (`a(ssuutt)`): the limit windows an agent's own log gave (Codex): agent, plan, window length in minutes,
//!   share used in tenths of a percent, when it renews (seconds since the epoch, 0 if not known) and when it was read
//!   (milliseconds). Nothing for an agent whose log does not say.
//! - `Usage` (`a(usssttttt)`): tokens by local day: day (days since 1970-01-01), agent, model, project, requests, input,
//!   output, cache read, cache write. Ninety days at most, bounded in size.
//! - `Hours` (`a(ussttttt)`): the same by local hour for the last 72 hours: hour (hours since 1970-01-01 00:00 local),
//!   agent, model, requests, input, output, cache read, cache write.
//! - `ZoneOffset` (`i`): seconds the local days and hours are east of UTC. `Scanning` (`b`): the first reading of the logs
//!   is still going on, so the tables may be partial.
//!
//! Signals: `TurnStarted(agent, session)`, `TurnFinished(agent, session, model, duration_ms, output_tokens)` and
//! `LimitReached(agent, kind, resets_at)`. Agent names are `claude`, `codex`, `opencode`, `copilot`. Nothing sent here
//! is text from a log: ids are the logs' own session ids (a UUID, a file name).

use std::sync::{Arc, Mutex};

use zbus::object_server::SignalEmitter;

use crate::history::{DayRow, HourRow};
use crate::scan::Usage;
use crate::tracker::{Info, LimitInfo, State, WindowsInfo};

pub const NAME: &str = "org.autark.Agents1";
pub const PATH: &str = "/org/autark/Agents1";

/// One session: agent, session id, state (`working` or `idle`), model, turns so far, tokens (input, output, cache read,
/// cache write), when the current or last turn started and when anything was last seen (milliseconds since the epoch).
pub type SessionRow = (
    String,
    String,
    String,
    String,
    u32,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
);
/// One limit: agent, kind (`five_hour`), when it resets (seconds since the epoch), when it was seen (milliseconds).
pub type LimitRow = (String, String, u64, u64);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub working: u32,
    pub sessions: Vec<SessionRow>,
    pub limits: Vec<LimitRow>,
}

impl Snapshot {
    pub fn of(sessions: &[Info], limits: &[LimitInfo]) -> Snapshot {
        Snapshot {
            working: sessions
                .iter()
                .filter(|s| s.state == State::Working)
                .count() as u32,
            sessions: sessions
                .iter()
                .map(|s| {
                    (
                        s.agent.name().to_owned(),
                        s.id.clone(),
                        s.state.name().to_owned(),
                        s.model.clone(),
                        s.turns,
                        s.tokens.input,
                        s.tokens.output,
                        s.tokens.cache_read,
                        s.tokens.cache_write,
                        s.turn_started,
                        s.last_activity,
                    )
                })
                .collect(),
            limits: limits
                .iter()
                .map(|l| {
                    (
                        l.agent.name().to_owned(),
                        l.kind.clone(),
                        l.resets_at,
                        l.seen,
                    )
                })
                .collect(),
        }
    }
}

/// Agent, session, project.
pub type ProjectRow = (String, String, String);
/// Agent, plan, window minutes, used in tenths of a percent, renews at (seconds), read at (milliseconds).
pub type WindowRow = (String, String, u32, u32, u64, u64);
/// Day, agent, model, project, requests, input, output, cache read, cache write.
pub type UsageRow = (u32, String, String, String, u64, u64, u64, u64, u64);
/// Hour, agent, model, requests, input, output, cache read, cache write.
pub type HourRowT = (u32, String, String, u64, u64, u64, u64, u64);

/// What the agents page needs besides the sessions: from the tracker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    pub projects: Vec<ProjectRow>,
    pub windows: Vec<WindowRow>,
}

impl Extra {
    pub fn of(sessions: &[Info], windows: &[WindowsInfo]) -> Extra {
        Extra {
            projects: sessions
                .iter()
                .map(|s| (s.agent.name().to_owned(), s.id.clone(), s.project.clone()))
                .collect(),
            windows: windows
                .iter()
                .flat_map(|w| {
                    w.windows.iter().map(|x| {
                        (
                            w.agent.name().to_owned(),
                            w.plan.clone(),
                            u32::try_from(x.minutes).unwrap_or(u32::MAX),
                            x.used_tenths,
                            x.resets_at,
                            w.seen,
                        )
                    })
                })
                .collect(),
        }
    }
}

pub fn usage_rows(days: &[DayRow]) -> Vec<UsageRow> {
    days.iter()
        .map(|r| {
            let t = r.cell.tokens;
            (
                r.day,
                r.agent.name().to_owned(),
                r.model.clone(),
                r.project.clone(),
                r.cell.requests,
                t.input,
                t.output,
                t.cache_read,
                t.cache_write,
            )
        })
        .collect()
}

pub fn hour_rows(hours: &[HourRow]) -> Vec<HourRowT> {
    hours
        .iter()
        .map(|r| {
            let t = r.cell.tokens;
            (
                r.hour,
                r.agent.name().to_owned(),
                r.model.clone(),
                r.cell.requests,
                t.input,
                t.output,
                t.cache_read,
                t.cache_write,
            )
        })
        .collect()
}

pub struct Agents {
    pub snapshot: Arc<Mutex<Snapshot>>,
    pub extra: Arc<Mutex<Extra>>,
    pub usage: Arc<Mutex<Usage>>,
}

#[zbus::interface(name = "org.autark.Agents1")]
impl Agents {
    #[zbus(property)]
    fn working(&self) -> u32 {
        self.snapshot.lock().map_or(0, |s| s.working)
    }

    #[zbus(property)]
    fn sessions(&self) -> Vec<SessionRow> {
        self.snapshot
            .lock()
            .map(|s| s.sessions.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn limits(&self) -> Vec<LimitRow> {
        self.snapshot
            .lock()
            .map(|s| s.limits.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn projects(&self) -> Vec<ProjectRow> {
        self.extra
            .lock()
            .map(|e| e.projects.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn windows(&self) -> Vec<WindowRow> {
        self.extra
            .lock()
            .map(|e| e.windows.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn usage(&self) -> Vec<UsageRow> {
        self.usage
            .lock()
            .map(|u| usage_rows(&u.days))
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn hours(&self) -> Vec<HourRowT> {
        self.usage
            .lock()
            .map(|u| hour_rows(&u.hours))
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn zone_offset(&self) -> i32 {
        self.usage.lock().map_or(0, |u| u.zone.0)
    }

    #[zbus(property)]
    fn scanning(&self) -> bool {
        self.usage.lock().is_ok_and(|u| u.scanning)
    }

    #[zbus(signal)]
    pub async fn turn_started(
        emitter: &SignalEmitter<'_>,
        agent: &str,
        session: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn turn_finished(
        emitter: &SignalEmitter<'_>,
        agent: &str,
        session: &str,
        model: &str,
        duration_ms: u64,
        output_tokens: u64,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn limit_reached(
        emitter: &SignalEmitter<'_>,
        agent: &str,
        kind: &str,
        resets_at: u64,
    ) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Agent;
    use crate::tracker::Tokens;

    #[test]
    fn the_snapshot_counts_working_sessions_and_carries_numbers_and_names_only() {
        let info = |id: &str, state| Info {
            agent: Agent::Codex,
            id: id.into(),
            state,
            model: "gpt-5-codex".into(),
            turns: 3,
            tokens: Tokens {
                input: 1,
                output: 2,
                cache_read: 3,
                cache_write: 4,
            },
            turn_started: 10,
            last_activity: 20,
            project: "autark".into(),
        };
        let snapshot = Snapshot::of(
            &[info("a", State::Working), info("b", State::Idle)],
            &[LimitInfo {
                agent: Agent::Claude,
                kind: "five_hour".into(),
                resets_at: 99,
                seen: 5,
            }],
        );
        assert_eq!(snapshot.working, 1);
        assert_eq!(
            snapshot.sessions[0],
            (
                "codex".into(),
                "a".into(),
                "working".into(),
                "gpt-5-codex".into(),
                3,
                1,
                2,
                3,
                4,
                10,
                20
            )
        );
        assert_eq!(
            snapshot.limits,
            [("claude".into(), "five_hour".into(), 99, 5)]
        );
    }

    #[test]
    fn the_extra_properties_are_numbers_and_names_in_the_documented_shape() {
        use crate::history::Cell;
        use crate::tracker::Window;
        let sessions = [Info {
            agent: Agent::Codex,
            id: "a".into(),
            state: State::Idle,
            model: String::new(),
            turns: 0,
            tokens: Tokens::default(),
            turn_started: 0,
            last_activity: 0,
            project: "autark".into(),
        }];
        let extra = Extra::of(
            &sessions,
            &[WindowsInfo {
                agent: Agent::Codex,
                plan: "plus".into(),
                seen: 7,
                windows: vec![Window {
                    minutes: 300,
                    used_tenths: 125,
                    resets_at: 99,
                }],
            }],
        );
        assert_eq!(
            extra.projects,
            [("codex".into(), "a".into(), "autark".into())]
        );
        assert_eq!(
            extra.windows,
            [("codex".into(), "plus".into(), 300, 125, 99, 7)]
        );
        let cell = Cell {
            requests: 2,
            tokens: Tokens {
                input: 1,
                output: 2,
                cache_read: 3,
                cache_write: 4,
            },
        };
        let day = DayRow {
            day: 20_000,
            agent: Agent::Claude,
            model: "m".into(),
            project: "p".into(),
            cell,
        };
        assert_eq!(
            usage_rows(&[day]),
            [(
                20_000,
                "claude".into(),
                "m".into(),
                "p".into(),
                2,
                1,
                2,
                3,
                4
            )]
        );
        let hour = HourRow {
            hour: 5,
            agent: Agent::OpenCode,
            model: "m".into(),
            cell,
        };
        assert_eq!(
            hour_rows(&[hour]),
            [(5, "opencode".into(), "m".into(), 2, 1, 2, 3, 4)]
        );
    }
}
