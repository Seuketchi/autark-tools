//! Codex CLI: `~/.codex/sessions/YYYY/MM/DD/rollout-<time>-<id>.jsonl`. (Format as remembered; see the module above.)
//!
//! Each line is `{"timestamp", "type", "payload"}`. Read: `turn_context` (the model), and `event_msg` whose payload `type`
//! is `task_started` / `turn_started` (a turn starts), `task_complete` / `turn_complete` (it ends), `turn_aborted`
//! (cut short) or `token_count` (`info.total_token_usage` is the session's running total).

use serde::Deserialize;

use super::count;
use crate::time::parse_rfc3339_ms;
use crate::tracker::{Event, Tokens, Window};

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<&'a str>,
    #[serde(borrow)]
    timestamp: Option<&'a str>,
    #[serde(borrow)]
    payload: Option<Payload<'a>>,
}

#[derive(Deserialize)]
struct Payload<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<&'a str>,
    #[serde(borrow)]
    model: Option<&'a str>,
    #[serde(borrow)]
    turn_id: Option<&'a str>,
    #[serde(default, deserialize_with = "super::lenient")]
    cwd: Option<String>,
    info: Option<Info>,
    #[serde(default, deserialize_with = "super::lenient")]
    rate_limits: Option<Limits>,
}

/// The account's limits as the CLI last heard them: two windows, told apart by their length and not by their slot.
#[derive(Deserialize)]
struct Limits {
    limit_id: Option<String>,
    plan_type: Option<String>,
    primary: Option<Slot>,
    secondary: Option<Slot>,
}

#[derive(Deserialize)]
struct Slot {
    used_percent: Option<f64>,
    window_minutes: Option<u64>,
    resets_at: Option<u64>,
}

#[derive(Deserialize)]
struct Info {
    total_token_usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Usage {
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

pub fn line(bytes: &[u8]) -> Vec<Event> {
    let Ok(line) = serde_json::from_slice::<Line>(bytes) else {
        return Vec::new();
    };
    let at = line.timestamp.and_then(parse_rfc3339_ms);
    let Some(payload) = line.payload else {
        return Vec::new();
    };
    let project = payload
        .cwd
        .as_deref()
        .map(super::folder)
        .unwrap_or_default();
    match (line.kind, payload.kind) {
        (Some("session_meta"), _) => project.into_iter().collect(),
        (Some("turn_context"), _) => project
            .into_iter()
            .chain(payload.model.map(|m| Event::Model(m.to_owned())))
            .collect(),
        (Some("event_msg"), Some("task_started" | "turn_started")) => {
            vec![Event::TurnStarted {
                at,
                id: payload.turn_id.map(str::to_owned),
            }]
        }
        (Some("event_msg"), Some("task_complete" | "turn_complete")) => vec![Event::TurnFinished {
            at,
            duration_ms: None,
        }],
        (Some("event_msg"), Some("turn_aborted")) => vec![Event::TurnAborted { at }],
        (Some("event_msg"), Some("token_count")) => {
            let mut events = Vec::new();
            if let Some(usage) = payload.info.and_then(|info| info.total_token_usage) {
                let cached = count(usage.cached_input_tokens);
                events.push(Event::Cumulative {
                    at,
                    model: None,
                    tokens: Tokens {
                        input: count(usage.input_tokens).saturating_sub(cached),
                        output: count(usage.output_tokens),
                        cache_read: cached,
                        cache_write: 0,
                    },
                });
            }
            // Only the account's main limit counts (a per-model one has its own id).
            if let Some(limits) = payload
                .rate_limits
                .filter(|l| matches!(l.limit_id.as_deref(), None | Some("codex")))
            {
                let windows: Vec<Window> = [limits.primary, limits.secondary]
                    .into_iter()
                    .flatten()
                    .filter_map(|slot| {
                        Some(Window {
                            minutes: slot.window_minutes.filter(|m| *m > 0)?,
                            used_tenths: (slot.used_percent? * 10.0).round().clamp(0.0, 1000.0)
                                as u32,
                            resets_at: slot.resets_at.unwrap_or(0),
                        })
                    })
                    .collect();
                if !windows.is_empty() {
                    events.push(Event::Windows {
                        at,
                        plan: limits.plan_type,
                        windows,
                    });
                }
            }
            events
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
    fn turns_models_and_the_running_total_are_read() {
        assert_eq!(
            ev(
                r#"{"timestamp":"2026-11-01T07:00:00.000Z","type":"turn_context","payload":{"model":"gpt-5-codex","cwd":"/home/u/code/api"}}"#
            ),
            [
                Event::Project("api".into()),
                Event::Model("gpt-5-codex".into())
            ]
        );
        assert_eq!(
            ev(
                r#"{"timestamp":"2026-11-01T07:00:01.000Z","type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}"#
            ),
            [Event::TurnStarted {
                at: Some(1_793_516_401_000),
                id: Some("t1".into())
            }]
        );
        assert_eq!(
            ev(
                r#"{"timestamp":"2026-11-01T07:00:05.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":50,"reasoning_output_tokens":10,"total_tokens":1050},"last_token_usage":{"input_tokens":1}},"rate_limits":null}}"#
            ),
            [Event::Cumulative {
                at: Some(1_793_516_405_000),
                model: None,
                tokens: Tokens {
                    input: 600,
                    output: 50,
                    cache_read: 400,
                    cache_write: 0
                }
            }]
        );
        assert_eq!(
            ev(
                r#"{"timestamp":"2026-11-01T07:00:09.000Z","type":"event_msg","payload":{"type":"task_complete","last_agent_message":"SECRET"}}"#
            ),
            [Event::TurnFinished {
                at: Some(1_793_516_409_000),
                duration_ms: None
            }]
        );
        assert_eq!(
            ev(r#"{"type":"event_msg","payload":{"type":"turn_aborted"}}"#),
            [Event::TurnAborted { at: None }]
        );
    }

    #[test]
    fn the_session_meta_gives_the_project_and_rate_limits_give_the_windows() {
        assert_eq!(
            ev(
                r#"{"timestamp":"2026-11-01T07:00:00.000Z","type":"session_meta","payload":{"id":"x","cwd":"/home/u/code/api","instructions":"SECRET"}}"#
            ),
            [Event::Project("api".into())]
        );
        let line = r#"{"timestamp":"2026-11-01T07:00:05.000Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"codex","primary":{"used_percent":12.34,"window_minutes":300,"resets_at":1793530000},"secondary":{"used_percent":40.0,"window_minutes":10080,"resets_at":1794000000},"plan_type":"plus"}}}"#;
        assert_eq!(
            ev(line),
            [Event::Windows {
                at: Some(1_793_516_405_000),
                plan: Some("plus".into()),
                windows: vec![
                    Window {
                        minutes: 300,
                        used_tenths: 123,
                        resets_at: 1_793_530_000
                    },
                    Window {
                        minutes: 10080,
                        used_tenths: 400,
                        resets_at: 1_794_000_000
                    },
                ]
            }]
        );
        // Another limit id (a per-model limit), an empty window and a null block say nothing about the account.
        assert_eq!(ev(&line.replace(r#""codex""#, r#""codex_other""#)), []);
        assert_eq!(
            ev(
                r#"{"type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"primary":{"window_minutes":0,"used_percent":5}}}}"#
            ),
            []
        );
        assert_eq!(
            ev(r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":null}}"#),
            []
        );
    }

    #[test]
    fn a_malformed_cwd_or_rate_limits_costs_only_itself_not_the_line() {
        // The tokens of the line are still counted when the limits block is not what it should be.
        for limits in [
            r#""oops""#,
            "5",
            r#"{"primary":"x"}"#,
            r#"{"primary":{"used_percent":"high"}}"#,
        ] {
            let line = format!(
                r#"{{"timestamp":"2026-11-01T07:00:05.000Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":10,"output_tokens":5}}}},"rate_limits":{limits}}}}}"#
            );
            assert_eq!(
                ev(&line),
                [Event::Cumulative {
                    at: Some(1_793_516_405_000),
                    model: None,
                    tokens: Tokens {
                        input: 10,
                        output: 5,
                        cache_read: 0,
                        cache_write: 0
                    }
                }],
                "{limits}"
            );
        }
        // A folder that is not a string leaves the model alone.
        assert_eq!(
            ev(r#"{"type":"turn_context","payload":{"model":"gpt-5-codex","cwd":5}}"#),
            [Event::Model("gpt-5-codex".into())]
        );
    }

    #[test]
    fn messages_and_unknown_things_are_nothing() {
        for other in [
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"SECRET"}]}}"#,
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"SECRET"}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":null}}"#,
            r#"{"type":"session_meta","payload":{"id":"x"}}"#,
            r#"{"record_type":"state"}"#,
            "garbage",
        ] {
            assert_eq!(ev(other), [], "{other}");
        }
    }
}
