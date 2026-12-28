//! The automations: what they are, and what the page reads about them. Their switches and numbers are in [`config`], the
//! decisions in [`engine`]; neither touches the machine.

pub mod config;
pub mod engine;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One automation, as the page lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    /// Cooler Boost when hot.
    Boost,
    /// Keep the CPU cooler.
    Cooler,
    /// Keyboard light off when locked or idle.
    KeyboardIdle,
    /// Slow background work.
    Background,
    /// The memory warning, which `autark-stats` gives.
    Memory,
}

impl Rule {
    pub const ALL: [Rule; 5] = [
        Rule::Boost,
        Rule::Cooler,
        Rule::KeyboardIdle,
        Rule::Background,
        Rule::Memory,
    ];

    /// Its key, in the file that holds its switch and in the state file.
    pub fn key(self) -> &'static str {
        match self {
            Rule::Boost => "boost",
            Rule::Cooler => "cooler",
            Rule::KeyboardIdle => "keyboard_idle",
            Rule::Background => "background",
            Rule::Memory => "memory",
        }
    }

    /// The config file its switch is in, by the name `autark_common::config::paths` takes. The memory warning's is with
    /// the other alerts of the service that gives it.
    pub fn file(self) -> &'static str {
        match self {
            Rule::Memory => "alerts",
            _ => "automations",
        }
    }
}

/// How a rule stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Its switch is off.
    Off,
    /// On, with nothing to do at present.
    Waiting,
    /// Acting, since this many seconds after 1970.
    On { since: u64 },
    /// The person changed by hand what it had set, so it leaves it alone for now.
    Paused,
    /// It can't run here, and why, as the page says it.
    Unavailable(String),
}

/// How each rule stands: the daemon writes it to [`state_file`] and the page reads it. A rule the engine doesn't run
/// (the memory warning) isn't in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State(pub BTreeMap<Rule, Status>);

impl State {
    /// A line for each rule: `boost = on 1766934000`.
    pub fn to_text(&self) -> String {
        self.0
            .iter()
            .map(|(rule, status)| {
                let said = match status {
                    Status::Off => "off".to_owned(),
                    Status::Waiting => "waiting".to_owned(),
                    Status::On { since } => format!("on {since}"),
                    Status::Paused => "paused".to_owned(),
                    Status::Unavailable(why) => format!("unavailable {}", why.replace('\n', " ")),
                };
                format!("{} = {said}\n", rule.key())
            })
            .collect()
    }

    /// What [`State::to_text`] wrote. A line that says nothing known is left out.
    pub fn from_text(text: &str) -> Self {
        let line = |line: &str| {
            let (key, said) = line.split_once('=')?;
            let rule = Rule::ALL.into_iter().find(|rule| rule.key() == key.trim())?;
            let said = said.trim();
            let (word, rest) = said.split_once(' ').unwrap_or((said, ""));
            let status = match word {
                "off" => Status::Off,
                "waiting" => Status::Waiting,
                "on" => Status::On {
                    since: rest.parse().ok()?,
                },
                "paused" => Status::Paused,
                "unavailable" => Status::Unavailable(rest.to_owned()),
                _ => return None,
            };
            Some((rule, status))
        };
        Self(text.lines().filter_map(line).collect())
    }
}

/// Where the daemon keeps the state: `runtime` is `$XDG_RUNTIME_DIR`.
pub fn state_file(runtime: &Path) -> PathBuf {
    runtime.join("autark").join("automations")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_reads_back_as_the_daemon_wrote_it() {
        let state = State(BTreeMap::from([
            (Rule::Boost, Status::On { since: 1_766_934_000 }),
            (Rule::Cooler, Status::Waiting),
            (Rule::KeyboardIdle, Status::Paused),
            (
                Rule::Background,
                Status::Unavailable("No = here,\nat all.".into()),
            ),
        ]));
        let read = State::from_text(&state.to_text());
        // A reason is one line.
        assert_eq!(
            read.0[&Rule::Background],
            Status::Unavailable("No = here, at all.".into())
        );
        assert_eq!(read.0[&Rule::Boost], state.0[&Rule::Boost]);
        assert_eq!(read.0[&Rule::Cooler], Status::Waiting);
        assert_eq!(read.0[&Rule::KeyboardIdle], Status::Paused);
        assert_eq!(read.0.len(), 4);
        let off = State(BTreeMap::from([(Rule::Boost, Status::Off)]));
        assert_eq!(State::from_text(&off.to_text()), off);
    }

    #[test]
    fn lines_that_say_nothing_known_are_left_out() {
        let read = State::from_text("boost = on soon\nturbo = waiting\ncooler\nbackground = asleep\nmemory = off\n");
        assert_eq!(read, State(BTreeMap::from([(Rule::Memory, Status::Off)])));
    }
}
