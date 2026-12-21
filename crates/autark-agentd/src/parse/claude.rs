//! Claude Code: `~/.claude/projects/<project>/<session>.jsonl`, one JSON object per line.
//!
//! What is read, by `type`:
//! - `user` that is a human's prompt (not a sidechain, not `isMeta`, and with no `toolUseResult` or
//!   `sourceToolAssistantUUID`, which tool results have): a turn starts.
//! - `assistant`, not a sidechain: `message.id`, `message.model` and `message.usage` give the tokens (a message is written
//!   once per content block, each with the usage so far, so the id keeps it from being counted twice);
//!   `stop_reason: "end_turn"` ends the turn. `quotaLimits` is a usage limit that was hit.
//! - `system` with `subtype: "turn_duration"`: the turn ended, and took `durationMs`.
//!
//! Everything else (the dozens of other line types, and every field not named here) is ignored.

use serde::Deserialize;
use serde::de::IgnoredAny;

use super::count;
use crate::time::parse_rfc3339_ms;
use crate::tracker::{Event, Tokens};

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<&'a str>,
    #[serde(borrow)]
    subtype: Option<&'a str>,
    #[serde(borrow)]
    timestamp: Option<&'a str>,
    #[serde(borrow)]
    uuid: Option<&'a str>,
    #[serde(default, deserialize_with = "super::lenient")]
    cwd: Option<String>,
    #[serde(rename = "isSidechain")]
    sidechain: Option<bool>,
    #[serde(rename = "isMeta")]
    meta: Option<bool>,
    #[serde(rename = "toolUseResult")]
    tool_result: Option<IgnoredAny>,
    #[serde(rename = "sourceToolAssistantUUID")]
    tool_source: Option<IgnoredAny>,
    #[serde(rename = "durationMs")]
    duration_ms: Option<u64>,
    #[serde(borrow)]
    message: Option<Message<'a>>,
    #[serde(rename = "quotaLimits", borrow)]
    quota: Option<Quota<'a>>,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    id: Option<&'a str>,
    #[serde(borrow)]
    model: Option<&'a str>,
    #[serde(borrow)]
    stop_reason: Option<&'a str>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct Quota<'a> {
    #[serde(borrow)]
    status: Option<&'a str>,
    #[serde(rename = "resetsAt")]
    resets_at: Option<u64>,
    #[serde(rename = "rateLimitType", borrow)]
    kind: Option<&'a str>,
}

pub fn line(bytes: &[u8]) -> Vec<Event> {
    events(bytes, false)
}

/// A line of a sub-agent's log (`isSidechain`), for the usage history only: its messages count for the tokens spent and
/// its project, never for a turn.
pub fn sidechain_usage(bytes: &[u8]) -> Vec<Event> {
    events(bytes, true)
}

fn events(bytes: &[u8], sidechain_usage: bool) -> Vec<Event> {
    let Ok(line) = serde_json::from_slice::<Line>(bytes) else {
        return Vec::new();
    };
    let at = line.timestamp.and_then(parse_rfc3339_ms);
    let side = line.sidechain == Some(true);
    if side && !sidechain_usage {
        return Vec::new();
    }
    let mut events = Vec::new();
    if matches!(line.kind, Some("user" | "assistant"))
        && let Some(cwd) = line.cwd.as_deref()
    {
        events.extend(super::folder(cwd));
    }
    if side {
        // Only what was spent: the tokens of the sub-agent's messages.
        if line.kind == Some("assistant")
            && let Some(message) = line.message
            && let (Some(id), Some(usage)) = (message.id, message.usage)
        {
            events.push(Event::Message {
                id: id.to_owned(),
                at,
                model: message
                    .model
                    .filter(|m| !m.starts_with('<'))
                    .map(str::to_owned),
                tokens: Tokens {
                    input: count(usage.input_tokens),
                    output: count(usage.output_tokens),
                    cache_read: count(usage.cache_read_input_tokens),
                    cache_write: count(usage.cache_creation_input_tokens),
                },
            });
        }
        return events;
    }
    match line.kind {
        Some("user") => {
            let human =
                line.meta != Some(true) && line.tool_result.is_none() && line.tool_source.is_none();
            if human {
                events.push(Event::TurnStarted {
                    at,
                    id: line.uuid.map(str::to_owned),
                });
            }
        }
        Some("assistant") => {
            if let Some(message) = line.message {
                // Messages the client makes up for an API error say `<synthetic>`; they name no model.
                let model = message
                    .model
                    .filter(|m| !m.starts_with('<'))
                    .map(str::to_owned);
                if let (Some(id), Some(usage)) = (message.id, message.usage) {
                    events.push(Event::Message {
                        id: id.to_owned(),
                        at,
                        model,
                        tokens: Tokens {
                            input: count(usage.input_tokens),
                            output: count(usage.output_tokens),
                            cache_read: count(usage.cache_read_input_tokens),
                            cache_write: count(usage.cache_creation_input_tokens),
                        },
                    });
                }
                if message.stop_reason == Some("end_turn") {
                    events.push(Event::TurnFinished {
                        at,
                        duration_ms: None,
                    });
                }
            }
            if let Some(quota) = line.quota
                && quota.status == Some("rejected")
            {
                events.push(Event::Limit {
                    kind: quota.kind.unwrap_or("limit").to_owned(),
                    resets_at: quota.resets_at,
                    at,
                });
            }
        }
        Some("system") if line.subtype == Some("turn_duration") => {
            events.push(Event::TurnFinished {
                at,
                duration_ms: line.duration_ms,
            });
        }
        _ => {}
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(text: &str) -> Vec<Event> {
        line(text.as_bytes())
    }

    /// Lines in the shape of a real log, with every text field replaced by `SECRET` so a test can check nothing leaks.
    const PROMPT: &str = r#"{"parentUuid":null,"isSidechain":false,"promptId":"p1","type":"user","message":{"role":"user","content":"SECRET prompt"},"uuid":"u-1","timestamp":"2026-11-01T07:51:12.000Z","userType":"external","cwd":"/home/u/proj","sessionId":"s1","version":"1","gitBranch":"main"}"#;
    const TOOL_RESULT: &str = r#"{"parentUuid":"a","isSidechain":false,"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"SECRET"}]},"uuid":"u-2","timestamp":"2026-11-01T07:51:14.000Z","toolUseResult":{"stdout":"SECRET"},"sourceToolAssistantUUID":"a"}"#;
    const THINKING: &str = r#"{"type":"assistant","isSidechain":false,"uuid":"a-1","timestamp":"2026-11-01T07:51:13.000Z","requestId":"req_1","message":{"id":"msg_1","type":"message","role":"assistant","model":"claude-sonnet-5-5","content":[{"type":"thinking","thinking":"SECRET"}],"stop_reason":"tool_use","usage":{"input_tokens":3,"cache_creation_input_tokens":100,"cache_read_input_tokens":2000,"output_tokens":50,"service_tier":"standard","iterations":[{"x":1}]}}}"#;
    const END: &str = r#"{"type":"assistant","isSidechain":false,"uuid":"a-2","timestamp":"2026-11-01T07:51:20.000Z","message":{"id":"msg_2","role":"assistant","model":"claude-sonnet-5-5","content":[{"type":"text","text":"SECRET"}],"stop_reason":"end_turn","usage":{"input_tokens":4,"output_tokens":60}}}"#;
    const DURATION: &str = r#"{"type":"system","subtype":"turn_duration","durationMs":8000,"isSidechain":false,"timestamp":"2026-11-01T07:51:20.500Z","messageCount":7}"#;

    #[test]
    fn a_malformed_cwd_costs_only_the_project_not_the_tokens() {
        for cwd in ["5", "null", r#"["x"]"#, r#"{"a":1}"#] {
            let line = END.replacen(
                r#""isSidechain":false,"#,
                &format!(r#""isSidechain":false,"cwd":{cwd},"#),
                1,
            );
            let events = ev(&line);
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, Event::Message { id, .. } if id == "msg_2")),
                "{cwd}: {events:?}"
            );
            assert!(events.iter().all(|e| !matches!(e, Event::Project(_))));
        }
    }

    #[test]
    fn a_humans_prompt_starts_a_turn_and_a_tool_result_does_not() {
        assert_eq!(
            ev(PROMPT),
            [
                Event::Project("proj".into()),
                Event::TurnStarted {
                    at: Some(1_793_519_472_000),
                    id: Some("u-1".into())
                }
            ]
        );
        assert_eq!(ev(TOOL_RESULT), []);
        let meta = PROMPT.replace(
            r#""isSidechain":false"#,
            r#""isSidechain":false,"isMeta":true"#,
        );
        // The folder is still known from it.
        assert_eq!(ev(&meta), [Event::Project("proj".into())]);
    }

    #[test]
    fn an_assistant_line_gives_the_model_and_the_tokens_by_kind() {
        assert_eq!(
            ev(THINKING),
            [Event::Message {
                id: "msg_1".into(),
                at: Some(1_793_519_473_000),
                model: Some("claude-sonnet-5-5".into()),
                tokens: Tokens {
                    input: 3,
                    output: 50,
                    cache_read: 2000,
                    cache_write: 100
                },
            }]
        );
    }

    #[test]
    fn the_project_comes_from_the_folder_of_a_line_and_a_worktree_is_its_repository() {
        let with = THINKING.replace(
            r#""uuid":"a-1""#,
            r#""uuid":"a-1","cwd":"/home/u/code/autark/.claude/worktrees/x""#,
        );
        let events = ev(&with);
        assert_eq!(events[0], Event::Project("autark".into()));
        assert!(matches!(events[1], Event::Message { .. }));
    }

    #[test]
    fn a_line_from_a_kitchen_worktree_says_so() {
        let with = THINKING.replace(
            r#""uuid":"a-1""#,
            r#""uuid":"a-1","cwd":"/home/u/.local/share/agent-kitchen/worktrees/r/1/cook""#,
        );
        let events = ev(&with);
        assert_eq!(events[..2], [Event::Project("cook".into()), Event::Kitchen]);
    }

    #[test]
    fn a_subagents_messages_count_for_usage_only() {
        let side = THINKING
            .replace(r#""isSidechain":false"#, r#""isSidechain":true"#)
            .replace(r#""uuid":"a-1""#, r#""uuid":"a-1","cwd":"/home/u/proj""#);
        assert_eq!(ev(&side), []);
        let events = sidechain_usage(side.as_bytes());
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0], Event::Project("proj".into()));
        assert!(matches!(events[1], Event::Message { .. }));
        // A sub-agent's prompt or end of answer is no turn of the session.
        let user = PROMPT.replace(r#""isSidechain":false"#, r#""isSidechain":true"#);
        assert!(
            sidechain_usage(user.as_bytes())
                .iter()
                .all(|e| matches!(e, Event::Project(_)))
        );
    }

    #[test]
    fn end_turn_and_turn_duration_both_end_the_turn() {
        let end = ev(END);
        assert_eq!(end.len(), 2);
        assert_eq!(
            end[1],
            Event::TurnFinished {
                at: Some(1_793_519_480_000),
                duration_ms: None
            }
        );
        assert_eq!(
            ev(DURATION),
            [Event::TurnFinished {
                at: Some(1_793_519_480_500),
                duration_ms: Some(8000)
            }]
        );
    }

    #[test]
    fn sidechains_and_every_other_line_type_are_nothing() {
        assert_eq!(
            ev(&THINKING.replace(r#""isSidechain":false"#, r#""isSidechain":true"#)),
            []
        );
        for other in [
            r#"{"type":"attachment","attachment":{"x":1}}"#,
            r#"{"type":"mode","mode":"x","sessionId":"s"}"#,
            r#"{"type":"api-request","params":{"a":1}}"#,
            r#"{"type":"system","subtype":"stop_hook_summary"}"#,
            r#"{"type":"cost-state","totalCostUSD":1.5}"#,
            r#"{"type":"some-future-type","message":"not an object"}"#,
        ] {
            assert_eq!(ev(other), [], "{other}");
        }
    }

    #[test]
    fn a_rejected_quota_is_a_limit() {
        let line = r#"{"type":"assistant","isSidechain":false,"timestamp":"2026-11-01T07:51:20.000Z","message":{"id":"m","model":"<synthetic>","stop_reason":"stop_sequence","usage":{"input_tokens":0,"output_tokens":0}},"quotaLimits":{"status":"rejected","resetsAt":1792407000,"rateLimitType":"five_hour","overageStatus":"rejected"},"apiErrorStatus":429}"#;
        let events = ev(line);
        assert!(
            events.contains(&Event::Limit {
                kind: "five_hour".into(),
                resets_at: Some(1_792_407_000),
                at: Some(1_793_519_480_000)
            }),
            "{events:?}"
        );
        // The made-up message names no model.
        assert!(matches!(&events[0], Event::Message { model: None, .. }));
        assert!(
            !ev(&line.replace("rejected\",\"resetsAt", "allowed\",\"resetsAt"))
                .iter()
                .any(|e| matches!(e, Event::Limit { .. }))
        );
    }

    #[test]
    fn broken_and_odd_lines_are_nothing_and_never_a_panic() {
        for bad in [
            "",
            "not json",
            "{",
            "[]",
            "null",
            r#"{"type":5}"#,
            r#"{"type":"assistant","message":"x"}"#,
            r#"{"type":"assistant","message":{"usage":{"output_tokens":-3}}}"#,
            r#"{"type":"assistant","message":{"id":"m","usage":{"output_tokens":1.5}}}"#,
        ] {
            let _ = ev(bad);
        }
        assert_eq!(
            ev(r#"{"type":"assistant","message":{"id":"m","usage":{"output_tokens":"many"}}}"#),
            []
        );
    }

    #[test]
    fn no_text_of_the_log_is_in_any_event() {
        for text in [PROMPT, TOOL_RESULT, THINKING, END, DURATION] {
            assert!(!format!("{:?}", ev(text)).contains("SECRET"), "{text}");
        }
    }
}
