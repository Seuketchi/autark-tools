//! AI-agent tracking: turns, tokens, limits and the finish notice (`org.autark.Agents1`).
//!
//! The logs that coding agents write (Claude Code, Codex, OpenCode, Copilot) say when a turn starts and ends, which model
//! ran and how many tokens it used. They also hold the owner's prompts, their code and the agent's answers. This crate
//! reads them read-only and keeps **counts, model names, timestamps and states** and nothing else: the parsers in
//! [`parse`] return [`Event`]s that have no field for text, and nothing in the crate logs or sends a line of a log.
//!
//! - [`parse`]: one parser per agent, each tolerant of unknown fields and lines.
//! - [`tracker`]: the sessions and what changed, from events. No files, no clock.
//! - [`engine`]: finds the logs and keeps the tracker up to date from them.
//! - [`history`]: tokens by local day and hour (agent, model, project), bounded.
//! - [`scan`]: the usage history built from the logs, kept in a state file.
//! - [`statusline`]: Claude's plan limits, from the JSON Claude Code gives its status line command (opt-in).
//! - [`lines`]: reading a file's new lines with a cap on a line's size.
//! - [`watch`]: inotify on the agents' folders.
//! - [`bus`] and [`notice`]: what is shown to others.
//!
//! The ideas (a turn is a prompt to a final answer; a quiet notice at its end) come from watching how such tools behave;
//! none of Vorssaint's code (GPL-3.0) is used.

pub mod agent;
pub mod bus;
pub mod engine;
pub mod history;
pub mod lines;
pub mod notice;
pub mod parse;
pub mod scan;
pub mod statusline;
pub mod time;
pub mod tracker;
pub mod watch;

pub use agent::Agent;
pub use tracker::{Change, Event, Tokens, Tracker};
