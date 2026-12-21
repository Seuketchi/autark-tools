//! The reading side without the bus: finds the logs, reads what each gained and keeps the [`Tracker`] up to date.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::agent::Agent;
use crate::lines::{self, Position};
use crate::parse;
use crate::tracker::{Change, Tracker};

/// At start-up only logs written to within this long are replayed.
pub const RECENT: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Default)]
pub struct Stats {
    pub lines: u64,
    pub skipped: u64,
}

pub struct Engine {
    pub tracker: Tracker,
    pub stats: Stats,
    home: PathBuf,
    positions: HashMap<PathBuf, Position>,
}

fn files_below(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() {
            out.push(entry.path());
        } else if kind.is_dir() && depth > 0 {
            files_below(&entry.path(), depth - 1, out);
        }
    }
}

impl Engine {
    pub fn new(home: &Path) -> Engine {
        Engine {
            tracker: Tracker::default(),
            stats: Stats::default(),
            home: home.to_owned(),
            positions: HashMap::new(),
        }
    }

    /// Which agent and session a file is the log of.
    pub fn identify(&self, path: &Path) -> Option<(Agent, String)> {
        Agent::ALL.into_iter().find_map(|agent| {
            agent
                .session_of(&agent.root(&self.home), path)
                .map(|id| (agent, id))
        })
    }

    /// Every session log that exists, oldest first.
    pub fn logs(&self) -> Vec<(Agent, String, PathBuf, SystemTime)> {
        let mut found = Vec::new();
        for agent in Agent::ALL {
            let root = agent.root(&self.home);
            let mut files = Vec::new();
            // The session logs are `depth + 1` levels down (a project folder for Claude, the date folders for Codex).
            files_below(&root, agent.depth(), &mut files);
            for path in files {
                if let Some(id) = agent.session_of(&root, &path)
                    && let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified())
                {
                    found.push((agent, id, path, modified));
                }
            }
        }
        found.sort_by_key(|(_, _, _, modified)| *modified);
        found
    }

    /// Brings the state up to date from the logs written to lately, without raising any change. Reads the last part of each.
    pub fn replay(&mut self, now: u64) {
        let cutoff = SystemTime::now().checked_sub(RECENT);
        for (agent, id, path, modified) in self.logs() {
            if cutoff.is_some_and(|cutoff| modified < cutoff) {
                continue;
            }
            self.read(agent, &id, &path, now, true);
        }
    }

    /// A log was written to: reads what it gained and returns what changed.
    pub fn changed(&mut self, path: &Path, now: u64) -> Vec<Change> {
        let Some((agent, id)) = self.identify(path) else {
            return Vec::new();
        };
        self.read(agent, &id, path, now, false)
    }

    fn read(&mut self, agent: Agent, id: &str, path: &Path, now: u64, replay: bool) -> Vec<Change> {
        let mut events = Vec::new();
        if agent.whole_file() {
            // One document per file; read again each time it changes. Its ids keep a repeat from counting twice.
            if let Ok(Some(bytes)) = lines::read_whole(path, parse::MAX_FILE) {
                events = parse::file(agent, &bytes);
            }
        } else {
            let Ok(mut file) = lines::open(path) else {
                return Vec::new();
            };
            let known = self.positions.contains_key(path);
            let mut pos = self.positions.get(path).copied().unwrap_or_default();
            if !known {
                match file.metadata() {
                    Ok(meta) => pos = lines::replay_from(&mut file, meta.len()).unwrap_or_default(),
                    Err(_) => return Vec::new(),
                }
            }
            loop {
                let done = lines::read_lines(&mut file, &mut pos, parse::MAX_LINE, &mut |line| {
                    events.extend(parse::line(agent, line))
                });
                match done {
                    Ok(done) => {
                        self.stats.lines += done.lines as u64;
                        self.stats.skipped += done.skipped as u64;
                        if !done.more {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            self.positions.insert(path.to_owned(), pos);
        }
        self.tracker.apply(agent, id, events, now, replay)
    }

    /// Forgets the read position of files that are gone.
    pub fn forget_missing(&mut self) {
        self.positions.retain(|path, _| path.exists());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::{State, Tokens};
    use std::io::Write;

    const NOW: u64 = 1_793_519_500_000; // 2026-11-01T07:51:40Z

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "autark-agentd-engine-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn append(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    const PROMPT: &str = r#"{"type":"user","isSidechain":false,"uuid":"u1","timestamp":"2026-11-01T07:51:12.000Z","message":{"role":"user","content":"SECRET"}}"#;
    const WORK: &str = r#"{"type":"assistant","isSidechain":false,"timestamp":"2026-11-01T07:51:20.000Z","message":{"id":"m1","model":"claude-sonnet-5-5","stop_reason":"tool_use","content":[],"usage":{"input_tokens":5,"output_tokens":7,"cache_read_input_tokens":100}}}"#;
    const END: &str = r#"{"type":"assistant","isSidechain":false,"timestamp":"2026-11-01T07:51:30.000Z","message":{"id":"m2","model":"claude-sonnet-5-5","stop_reason":"end_turn","content":[],"usage":{"input_tokens":6,"output_tokens":8}}}"#;
    const DURATION: &str = r#"{"type":"system","subtype":"turn_duration","durationMs":18000,"isSidechain":false,"timestamp":"2026-11-01T07:51:30.100Z"}"#;

    #[test]
    fn a_log_followed_from_a_prompt_to_the_end_gives_one_start_and_one_finish() {
        let home = home("follow");
        let log = home.join(".claude/projects/p/s1.jsonl");
        let mut engine = Engine::new(&home);
        append(&log, &format!("{PROMPT}\n{{\"type\":\"attachment\"}}\n"));
        let started = engine.changed(&log, NOW);
        assert_eq!(
            started,
            [Change::Started {
                agent: Agent::Claude,
                session: "s1".into()
            }]
        );
        append(&log, &format!("{WORK}\n"));
        assert!(engine.changed(&log, NOW).is_empty());
        append(&log, &format!("{END}\n{DURATION}\n"));
        let finished = engine.changed(&log, NOW);
        assert_eq!(
            finished,
            [Change::Finished {
                agent: Agent::Claude,
                session: "s1".into(),
                model: "claude-sonnet-5-5".into(),
                duration_ms: 18_000,
                tokens: Tokens {
                    input: 11,
                    output: 15,
                    cache_read: 100,
                    cache_write: 0
                },
                kitchen: false
            }]
        );
        // Nothing new: nothing read twice.
        assert!(engine.changed(&log, NOW).is_empty());
        let info = &engine.tracker.sessions(NOW)[0];
        assert_eq!(
            (info.state, info.turns, info.model.as_str()),
            (State::Idle, 1, "claude-sonnet-5-5")
        );
    }

    #[test]
    fn replay_at_start_up_finds_a_turn_in_progress_and_raises_nothing() {
        let home = home("replay");
        let log = home.join(".claude/projects/p/s2.jsonl");
        let second = PROMPT.replace("\"u1\"", "\"u2\"");
        append(&log, &format!("{PROMPT}\n{WORK}\n{END}\n{second}\n"));
        let mut engine = Engine::new(&home);
        engine.replay(NOW);
        let info = &engine.tracker.sessions(NOW)[0];
        assert_eq!((info.state, info.turns), (State::Working, 2));
        // The open turn then ends for real.
        append(&log, &format!("{END}\n"));
        assert_eq!(engine.changed(&log, NOW).len(), 1);
    }

    #[test]
    fn a_log_nobody_watched_that_is_read_from_its_start_raises_nothing_old() {
        let home = home("old");
        let log = home.join(".claude/projects/p/s3.jsonl");
        append(&log, &format!("{PROMPT}\n{END}\n"));
        let mut engine = Engine::new(&home);
        // The clock is a day later than the log.
        assert!(engine.changed(&log, NOW + 24 * 3_600_000).is_empty());
        assert_eq!(engine.tracker.sessions(NOW + 24 * 3_600_000)[0].turns, 1);
    }

    #[test]
    fn sub_agent_logs_and_other_files_are_ignored_and_a_huge_line_is_skipped() {
        let home = home("ignore");
        let mut engine = Engine::new(&home);
        let sub = home.join(".claude/projects/p/s4/subagents/agent-1.jsonl");
        append(&sub, &format!("{PROMPT}\n"));
        assert!(engine.changed(&sub, NOW).is_empty() && engine.tracker.sessions(NOW).is_empty());
        let log = home.join(".claude/projects/p/s4.jsonl");
        append(
            &log,
            &format!(
                "{{\"type\":\"api-request-blob\",\"message\":\"{}\"}}\n{PROMPT}\n",
                "x".repeat(parse::MAX_LINE + 10)
            ),
        );
        assert_eq!(engine.changed(&log, NOW).len(), 1);
        assert_eq!(engine.stats.skipped, 1);
    }

    #[test]
    fn the_other_agents_are_followed_the_same_way() {
        let home = home("others");
        let mut engine = Engine::new(&home);
        let codex = home.join(".codex/sessions/2026/11/01/rollout-2026-11-01T07-51-00-abc.jsonl");
        append(
            &codex,
            "{\"timestamp\":\"2026-11-01T07:51:12.000Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
        );
        append(
            &codex,
            "{\"timestamp\":\"2026-11-01T07:51:20.000Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n",
        );
        assert_eq!(engine.changed(&codex, NOW).len(), 2);
        let message = |name: &str, body: &str| {
            let path = home
                .join(".local/share/opencode/storage/message/ses_1")
                .join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, body).unwrap();
            path
        };
        let user = message(
            "msg_1.json",
            r#"{"id":"msg_1","role":"user","time":{"created":1793519472000}}"#,
        );
        let assistant = message(
            "msg_2.json",
            r#"{"id":"msg_2","role":"assistant","modelID":"m","time":{"created":1793519473000,"completed":1793519480000},"finish":"stop","tokens":{"input":1,"output":2}}"#,
        );
        assert_eq!(engine.changed(&user, NOW).len(), 1);
        assert_eq!(engine.changed(&assistant, NOW).len(), 1);
        // The same file written again changes nothing.
        assert!(engine.changed(&assistant, NOW).is_empty());
        let copilot = home.join(".copilot/session-state/c1/events.jsonl");
        append(
            &copilot,
            "{\"type\":\"user.message\",\"timestamp\":\"2026-11-01T07:51:12.000Z\"}\n",
        );
        assert_eq!(engine.changed(&copilot, NOW).len(), 1);
        assert_eq!(
            engine.tracker.sessions(NOW).len(),
            3,
            "codex, opencode (two messages, one session) and copilot"
        );
    }

    #[test]
    fn logs_are_found_by_agent_and_nothing_is_written() {
        let home = home("find");
        append(&home.join(".claude/projects/p/a.jsonl"), "{}\n");
        append(&home.join(".claude/projects/p/a/subagents/x.jsonl"), "{}\n");
        append(
            &home.join(".codex/sessions/2026/11/01/rollout-9.jsonl"),
            "{}\n",
        );
        append(&home.join(".codex/sessions/2026/11/01/readme.txt"), "x");
        let before: Vec<_> = Engine::new(&home)
            .logs()
            .iter()
            .map(|(a, id, ..)| (*a, id.clone()))
            .collect();
        assert_eq!(before.len(), 2);
        assert!(
            before.contains(&(Agent::Claude, "a".into()))
                && before.contains(&(Agent::Codex, "rollout-9".into()))
        );
    }
}
