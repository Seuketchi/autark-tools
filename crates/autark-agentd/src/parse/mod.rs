//! One parser per agent. Each reads a line (or, for OpenCode, a whole file) and returns the [`Event`]s in it: nothing
//! for a line it does not understand. Unknown fields are skipped without being read into memory, a line that is not
//! JSON is nothing, and none of them has a place to put text.
//!
//! The Claude parser follows the real files on this machine (`~/.claude/projects/<project>/<session>.jsonl`). The
//! Codex, OpenCode and Copilot parsers follow those tools' formats as remembered, because none of them is installed
//! here to read: their fixtures in the tests are written from that memory, and a field that is not there is simply
//! not counted.

mod claude;
mod codex;
mod copilot;
mod opencode;

use crate::agent::Agent;
use crate::tracker::Event;

/// A log line longer than this is skipped unread (Claude writes lines of several megabytes for API request copies).
pub const MAX_LINE: usize = 2 * 1024 * 1024;
/// An OpenCode message file larger than this is skipped.
pub const MAX_FILE: usize = 1024 * 1024;

/// The events in one line of `agent`'s log.
pub fn line(agent: Agent, bytes: &[u8]) -> Vec<Event> {
    if bytes.len() > MAX_LINE {
        return Vec::new();
    }
    match agent {
        Agent::Claude => claude::line(bytes),
        Agent::Codex => codex::line(bytes),
        Agent::Copilot => copilot::line(bytes),
        Agent::OpenCode => opencode::file(bytes),
    }
}

/// The events in one line of a Claude sub-agent's log, for usage only (nothing for other agents).
pub fn sidechain_usage(bytes: &[u8]) -> Vec<Event> {
    if bytes.len() > MAX_LINE {
        return Vec::new();
    }
    claude::sidechain_usage(bytes)
}

/// The events in one whole file (for the agents that keep one document per file).
pub fn file(agent: Agent, bytes: &[u8]) -> Vec<Event> {
    if bytes.len() > MAX_FILE {
        return Vec::new();
    }
    line(agent, bytes)
}

/// For a field that costs only itself when it is not what it should be: a wrong type or shape reads as absent, and the
/// rest of the line is still read. (The value is read whole, so a failure leaves the line's reader where it was.)
pub(crate) fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    use serde::Deserialize;
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(T::deserialize(value).ok())
}

/// A number from a log: tokens are never negative, and a float or a string is not one.
fn count(value: Option<u64>) -> u64 {
    value.unwrap_or(0)
}

/// The project a working folder stands for: its last name, with a git worktree of Claude Code (`…/.claude/worktrees/…`)
/// counting for the repository it was made from. A name, never a path. Nothing for a folder with no usable name.
pub fn project_of(cwd: &str) -> Option<String> {
    let base = cwd
        .split_once("/.claude/worktrees/")
        .map_or(cwd, |(repository, _)| repository);
    let name = base.trim_end_matches('/').rsplit('/').next()?;
    let name: String = name.chars().filter(|c| !c.is_control()).take(48).collect();
    let name = name.trim();
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_owned())
}

/// A folder where agent-kitchen's cooks work: a git worktree under `~/.local/share/agent-kitchen/worktrees/`. The sessions
/// there are the kitchen's, not the person's own.
pub fn is_kitchen(cwd: &str) -> bool {
    cwd.contains("/agent-kitchen/worktrees/")
}

/// What a session's working folder tells: its project, and whether it is one of agent-kitchen's worktrees.
pub fn folder(cwd: &str) -> Vec<Event> {
    project_of(cwd)
        .map(Event::Project)
        .into_iter()
        .chain(is_kitchen(cwd).then_some(Event::Kitchen))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_of_agent_kitchen_is_marked_and_no_other_folder_is() {
        let cook = "/home/u/.local/share/agent-kitchen/worktrees/autark/run-1/impl-a";
        assert!(is_kitchen(cook));
        assert_eq!(
            folder(cook),
            [Event::Project("impl-a".into()), Event::Kitchen]
        );
        for own in [
            "/home/u/work/autark",
            "/home/u/work/autark/.claude/worktrees/x",
            "/home/u/agent-kitchen",
        ] {
            assert!(!is_kitchen(own), "{own}");
            assert!(!folder(own).contains(&Event::Kitchen), "{own}");
        }
    }

    #[test]
    fn a_project_is_the_last_name_of_the_folder_and_a_worktree_is_its_repository() {
        assert_eq!(project_of("/home/u/work/autark").as_deref(), Some("autark"));
        assert_eq!(
            project_of("/home/u/work/autark/").as_deref(),
            Some("autark")
        );
        assert_eq!(
            project_of("/home/u/work/autark/.claude/worktrees/feat-x").as_deref(),
            Some("autark")
        );
        assert_eq!(
            project_of("/home/u/my project").as_deref(),
            Some("my project")
        );
        assert_eq!(project_of("/"), None);
        assert_eq!(project_of(""), None);
        assert_eq!(
            project_of(&format!("/x/{}", "é".repeat(100)))
                .unwrap()
                .chars()
                .count(),
            48
        );
    }
}
