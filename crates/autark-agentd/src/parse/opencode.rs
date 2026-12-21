//! OpenCode: `~/.local/share/opencode/storage/message/<session>/<message>.json`, one JSON document per message.
//! (Format as remembered; see the module above. Newer OpenCode versions keep a SQLite database instead, which is not read.)
//!
//! A `user` message starts a turn. An `assistant` message gives `modelID`, `tokens` (`input`, `output`, `reasoning`,
//! `cache.read`, `cache.write`) and, once it is done, `time.completed` and `finish`; a `finish` other than `tool-calls`
//! ends the turn.

use serde::Deserialize;

use super::count;
use crate::tracker::{Event, Tokens};

#[derive(Deserialize)]
struct Doc<'a> {
    #[serde(borrow)]
    id: Option<&'a str>,
    #[serde(borrow)]
    role: Option<&'a str>,
    #[serde(rename = "modelID", borrow)]
    model: Option<&'a str>,
    #[serde(borrow)]
    finish: Option<&'a str>,
    time: Option<Time>,
    tokens: Option<Used>,
    path: Option<Folder>,
}

#[derive(Deserialize)]
struct Folder {
    cwd: Option<String>,
}

#[derive(Deserialize)]
struct Time {
    created: Option<u64>,
    completed: Option<u64>,
}

#[derive(Deserialize)]
struct Used {
    input: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
    cache: Option<Cache>,
}

#[derive(Deserialize)]
struct Cache {
    read: Option<u64>,
    write: Option<u64>,
}

pub fn file(bytes: &[u8]) -> Vec<Event> {
    let Ok(doc) = serde_json::from_slice::<Doc>(bytes) else {
        return Vec::new();
    };
    let Some(id) = doc.id else { return Vec::new() };
    let (created, completed) = doc.time.map_or((None, None), |t| (t.created, t.completed));
    match doc.role {
        Some("user") => vec![Event::TurnStarted {
            at: created,
            id: Some(id.to_owned()),
        }],
        Some("assistant") => {
            let mut events = Vec::new();
            if let Some(cwd) = doc.path.and_then(|p| p.cwd) {
                events.extend(super::folder(&cwd));
            }
            if let Some(used) = doc.tokens {
                let cache = used.cache.unwrap_or(Cache {
                    read: None,
                    write: None,
                });
                events.push(Event::Message {
                    id: id.to_owned(),
                    at: completed.or(created),
                    model: doc.model.map(str::to_owned),
                    tokens: Tokens {
                        input: count(used.input),
                        output: count(used.output).saturating_add(count(used.reasoning)),
                        cache_read: count(cache.read),
                        cache_write: count(cache.write),
                    },
                });
            }
            if let (Some(done), Some(finish)) = (completed, doc.finish)
                && finish != "tool-calls"
                && finish != "unknown"
            {
                events.push(Event::TurnFinished {
                    at: Some(done),
                    duration_ms: None,
                });
            }
            events
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_message_starts_a_turn_and_a_finished_assistant_message_ends_it() {
        assert_eq!(
            file(br#"{"id":"msg_1","sessionID":"ses_1","role":"user","time":{"created":1793516400000},"summary":{"title":"SECRET"}}"#),
            [Event::TurnStarted { at: Some(1_793_516_400_000), id: Some("msg_1".into()) }]
        );
        let done = file(br#"{"id":"msg_2","role":"assistant","modelID":"claude-sonnet-4-5","providerID":"anthropic","time":{"created":1793516401000,"completed":1793516409000},"finish":"stop","tokens":{"input":10,"output":20,"reasoning":5,"cache":{"read":300,"write":40}}}"#);
        assert_eq!(
            done,
            [
                Event::Message {
                    id: "msg_2".into(),
                    at: Some(1_793_516_409_000),
                    model: Some("claude-sonnet-4-5".into()),
                    tokens: Tokens {
                        input: 10,
                        output: 25,
                        cache_read: 300,
                        cache_write: 40
                    }
                },
                Event::TurnFinished {
                    at: Some(1_793_516_409_000),
                    duration_ms: None
                },
            ]
        );
    }

    #[test]
    fn the_project_is_the_folder_the_message_names() {
        let events = file(br#"{"id":"m","role":"assistant","path":{"cwd":"/home/u/code/web","root":"/home/u/code/web"},"tokens":{"input":1,"output":1}}"#);
        assert_eq!(events[0], Event::Project("web".into()));
        assert!(matches!(events[1], Event::Message { .. }));
    }

    #[test]
    fn a_message_that_ends_in_tool_calls_or_is_still_running_does_not_end_the_turn() {
        let calls = file(br#"{"id":"m","role":"assistant","time":{"created":1,"completed":2},"finish":"tool-calls","tokens":{"input":1,"output":1}}"#);
        assert_eq!(calls.len(), 1);
        let running = file(br#"{"id":"m","role":"assistant","time":{"created":1},"tokens":{"input":1,"output":1}}"#);
        assert_eq!(running.len(), 1);
    }

    #[test]
    fn other_documents_are_nothing() {
        for other in [
            &br#"{"role":"user"}"#[..],
            br#"{"id":"x","role":"system"}"#,
            b"[]",
            b"",
            b"{",
        ] {
            assert_eq!(file(other), []);
        }
    }
}
