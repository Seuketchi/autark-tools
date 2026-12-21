//! GitHub Copilot CLI: `~/.copilot/session-state/<session>/events.jsonl`. (Format as remembered; see the module above.)
//!
//! Each line is `{"type", "data", "timestamp"}`. Read: `user.message` / `assistant.turn_start` (a turn starts),
//! `assistant.turn_end` (it ends), `abort` (cut short), `assistant.message` (`data.messageId` and `data.outputTokens`) and
//! `session.start` / `session.model_change` (the model).

use serde::Deserialize;

use super::count;
use crate::time::parse_rfc3339_ms;
use crate::tracker::{Event, Tokens};

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<&'a str>,
    #[serde(borrow)]
    timestamp: Option<&'a str>,
    #[serde(borrow)]
    id: Option<&'a str>,
    #[serde(borrow)]
    data: Option<Data<'a>>,
}

#[derive(Deserialize)]
struct Data<'a> {
    #[serde(rename = "messageId", borrow)]
    message_id: Option<&'a str>,
    #[serde(rename = "outputTokens")]
    output_tokens: Option<u64>,
    #[serde(rename = "selectedModel", borrow)]
    selected_model: Option<&'a str>,
    #[serde(rename = "newModel", borrow)]
    new_model: Option<&'a str>,
    #[serde(borrow)]
    model: Option<&'a str>,
    #[serde(default, deserialize_with = "super::lenient")]
    context: Option<Context>,
}

#[derive(Deserialize)]
struct Context {
    #[serde(default, deserialize_with = "super::lenient")]
    cwd: Option<String>,
}

pub fn line(bytes: &[u8]) -> Vec<Event> {
    let Ok(line) = serde_json::from_slice::<Line>(bytes) else {
        return Vec::new();
    };
    let at = line.timestamp.and_then(parse_rfc3339_ms);
    match line.kind {
        Some("user.message" | "assistant.turn_start") => vec![Event::TurnStarted { at, id: None }],
        Some("assistant.turn_end") => vec![Event::TurnFinished {
            at,
            duration_ms: None,
        }],
        Some("abort") => vec![Event::TurnAborted { at }],
        Some("session.start" | "session.model_change") => {
            let Some(data) = line.data else {
                return Vec::new();
            };
            data.context
                .and_then(|c| c.cwd)
                .as_deref()
                .map(super::folder)
                .unwrap_or_default()
                .into_iter()
                .chain(
                    data.new_model
                        .or(data.selected_model)
                        .or(data.model)
                        .map(|m| Event::Model(m.to_owned())),
                )
                .collect()
        }
        Some("assistant.message") => {
            let Some(data) = line.data else {
                return Vec::new();
            };
            let Some(id) = data.message_id.or(line.id) else {
                return Vec::new();
            };
            vec![Event::Message {
                id: id.to_owned(),
                at,
                model: None,
                tokens: Tokens {
                    output: count(data.output_tokens),
                    ..Tokens::default()
                },
            }]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(text: &str) -> Vec<Event> {
        line(text.as_bytes())
    }

    #[test]
    fn turns_models_and_output_tokens_are_read() {
        assert_eq!(
            ev(
                r#"{"type":"user.message","data":{"content":"SECRET"},"id":"e1","timestamp":"2026-11-01T07:00:00.000Z"}"#
            ),
            [Event::TurnStarted {
                at: Some(1_793_516_400_000),
                id: None
            }]
        );
        assert_eq!(
            ev(
                r#"{"type":"assistant.message","data":{"messageId":"m1","content":"SECRET","outputTokens":42},"timestamp":"2026-11-01T07:00:02.000Z"}"#
            ),
            [Event::Message {
                id: "m1".into(),
                at: Some(1_793_516_402_000),
                model: None,
                tokens: Tokens {
                    output: 42,
                    ..Tokens::default()
                }
            }]
        );
        assert_eq!(
            ev(
                r#"{"type":"assistant.turn_end","data":{"turnId":"0"},"timestamp":"2026-11-01T07:00:03.000Z"}"#
            ),
            [Event::TurnFinished {
                at: Some(1_793_516_403_000),
                duration_ms: None
            }]
        );
        assert_eq!(
            ev(r#"{"type":"session.model_change","data":{"newModel":"claude-sonnet-4.5"}}"#),
            [Event::Model("claude-sonnet-4.5".into())]
        );
    }

    #[test]
    fn a_session_start_gives_its_folder_as_the_project() {
        assert_eq!(
            ev(
                r#"{"type":"session.start","data":{"sessionId":"s","selectedModel":"gpt-5","context":{"cwd":"/home/u/code/site","branch":"SECRET"}}}"#
            ),
            [Event::Project("site".into()), Event::Model("gpt-5".into())]
        );
    }

    #[test]
    fn a_malformed_context_costs_only_the_project() {
        for context in [r#""x""#, "5", r#"{"cwd":7}"#, "null"] {
            let line = format!(
                r#"{{"type":"session.start","data":{{"selectedModel":"gpt-5","context":{context}}}}}"#
            );
            assert_eq!(ev(&line), [Event::Model("gpt-5".into())], "{context}");
        }
    }

    #[test]
    fn unknown_lines_are_nothing() {
        for other in [
            r#"{"type":"tool.execution_start","data":{"x":"SECRET"}}"#,
            r#"{"type":"assistant.message","data":null}"#,
            "{",
            "",
        ] {
            assert_eq!(ev(other), [], "{other}");
        }
    }
}
