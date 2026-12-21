//! The agents whose logs are read, where the logs are and which of their files count.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Agent {
    Claude,
    Codex,
    OpenCode,
    Copilot,
}

impl Agent {
    pub const ALL: [Agent; 4] = [Agent::Claude, Agent::Codex, Agent::OpenCode, Agent::Copilot];

    /// The name on the bus.
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::OpenCode => "opencode",
            Agent::Copilot => "copilot",
        }
    }

    /// The name to show.
    pub fn title(self) -> &'static str {
        match self {
            Agent::Claude => "Claude",
            Agent::Codex => "Codex",
            Agent::OpenCode => "OpenCode",
            Agent::Copilot => "Copilot",
        }
    }

    /// The folder under `home` that holds the agent's logs.
    pub fn root(self, home: &Path) -> PathBuf {
        match self {
            Agent::Claude => home.join(".claude/projects"),
            Agent::Codex => home.join(".codex/sessions"),
            Agent::OpenCode => home.join(".local/share/opencode/storage/message"),
            Agent::Copilot => home.join(".copilot/session-state"),
        }
    }

    /// How many folders below the root the log files are (and so how deep to watch).
    pub fn depth(self) -> usize {
        match self {
            Agent::Codex => 3,
            _ => 1,
        }
    }

    /// Whether a file is one JSON document (OpenCode keeps a file per message) and not a log of lines.
    pub fn whole_file(self) -> bool {
        self == Agent::OpenCode
    }

    /// The session a log file belongs to, if `path` (under `root`) is one of the agent's session logs. Files of an
    /// agent's sub-agents (Claude's `<session>/subagents/…`) are not: their work is part of the turn that started them.
    pub fn session_of(self, root: &Path, path: &Path) -> Option<String> {
        let parts: Vec<&str> = path
            .strip_prefix(root)
            .ok()?
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect::<Option<_>>()?;
        let name = *parts.last()?;
        let stem = |ext: &str| name.strip_suffix(ext).filter(|s| !s.is_empty());
        let valid = |s: &str| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        let id = match (self, parts.len()) {
            (Agent::Claude, 2) => stem(".jsonl")?,
            (Agent::Codex, 4) => stem(".jsonl").filter(|s| s.starts_with("rollout-"))?,
            (Agent::OpenCode, 2) => {
                stem(".json")?;
                parts[0]
            }
            (Agent::Copilot, 2) if name == "events.jsonl" => parts[0],
            _ => return None,
        };
        valid(id).then(|| id.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(agent: Agent, path: &str) -> Option<String> {
        agent.session_of(&agent.root(Path::new("/home/u")), Path::new(path))
    }

    #[test]
    fn the_session_logs_of_each_agent_are_known_by_where_they_are() {
        assert_eq!(
            session(
                Agent::Claude,
                "/home/u/.claude/projects/-home-u-x/0a1b-2c.jsonl"
            )
            .as_deref(),
            Some("0a1b-2c")
        );
        assert_eq!(
            session(
                Agent::Codex,
                "/home/u/.codex/sessions/2026/11/01/rollout-2026-11-01T07-51-12-abc.jsonl"
            )
            .as_deref(),
            Some("rollout-2026-11-01T07-51-12-abc")
        );
        assert_eq!(
            session(
                Agent::OpenCode,
                "/home/u/.local/share/opencode/storage/message/ses_1/msg_9.json"
            )
            .as_deref(),
            Some("ses_1")
        );
        assert_eq!(
            session(
                Agent::Copilot,
                "/home/u/.copilot/session-state/5e5/events.jsonl"
            )
            .as_deref(),
            Some("5e5")
        );
    }

    #[test]
    fn sub_agent_logs_and_other_files_are_not_sessions() {
        for (agent, path) in [
            (
                Agent::Claude,
                "/home/u/.claude/projects/p/s/subagents/agent-1.jsonl",
            ),
            (Agent::Claude, "/home/u/.claude/projects/p/notes.txt"),
            (Agent::Claude, "/home/u/.claude/projects/s.jsonl"),
            (Agent::Claude, "/home/u/.claude/history.jsonl"),
            (
                Agent::Codex,
                "/home/u/.codex/sessions/2026/11/01/other.jsonl",
            ),
            (Agent::Codex, "/home/u/.codex/sessions/rollout-1.jsonl"),
            (
                Agent::OpenCode,
                "/home/u/.local/share/opencode/storage/message/ses_1/msg_9.jsonl",
            ),
            (
                Agent::Copilot,
                "/home/u/.copilot/session-state/5e5/workspace.yaml",
            ),
            (Agent::Claude, "/etc/passwd"),
            (Agent::Claude, "/home/u/.claude/projects/p/a b.jsonl"),
        ] {
            assert_eq!(session(agent, path), None, "{path}");
        }
    }
}
