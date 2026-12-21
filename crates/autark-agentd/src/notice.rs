//! The finish notice: quiet, once per turn end, and made only of counts, the model's name and a duration.

use std::collections::HashMap;

use crate::agent::Agent;
use crate::tracker::Tokens;

/// A turn shorter than this raises no notice (the signal is still sent): someone watching a short answer needs no banner.
pub const MIN_NOTICE_MS: u64 = 60_000;

/// Finishes this close to the one before them (milliseconds) are one burst: they change the same notice.
pub const BURST_MS: u64 = 20_000;

/// What the person chose, from `agentd.toml` in the config folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    /// A turn shorter than this many seconds raises no notice.
    pub min_seconds: u64,
    /// Also say when the sessions of agent-kitchen's cooks finish (they are left out otherwise).
    pub include_kitchen: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            min_seconds: MIN_NOTICE_MS / 1000,
            include_kitchen: false,
        }
    }
}

/// Whether a finished turn of this length raises a notice. A turn of agent-kitchen's is left out unless asked for.
pub fn should_notify(duration_ms: u64, kitchen: bool, settings: Settings) -> bool {
    duration_ms >= settings.min_seconds.saturating_mul(1000)
        && (settings.include_kitchen || !kitchen)
}

/// The notices that came close together: the first is shown as it is, the ones after it change that same notice to say
/// how many finished.
#[derive(Debug, Default)]
pub struct Burst {
    id: u32,
    count: u32,
    last_ms: u64,
}

impl Burst {
    /// A notice is due at `now_ms`: the id it replaces (0 for a new one) and how many have finished in this burst.
    pub fn join(&mut self, now_ms: u64) -> (u32, u32) {
        if self.id != 0 && now_ms.saturating_sub(self.last_ms) <= BURST_MS {
            self.count += 1;
        } else {
            self.id = 0;
            self.count = 1;
        }
        self.last_ms = now_ms;
        (self.id, self.count)
    }

    /// The id the notification service gave the notice that was sent.
    pub fn sent(&mut self, id: u32) {
        self.id = id;
    }
}

/// `950`, `1.2k`, `34k`, `2.1M`.
pub fn tokens_text(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => format!("{:.1}k", n as f64 / 1000.0),
        10_000..=999_999 => format!("{}k", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// `45 s`, `2 min 5 s`, `1 h 3 min`.
pub fn duration_text(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..=59 => format!("{s} s"),
        60..=3599 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

/// Summary and body. For `count` above one the summary counts the turns and the body is about the last.
pub fn text(
    agent: Agent,
    model: &str,
    duration_ms: u64,
    tokens: Tokens,
    count: u32,
) -> (String, String) {
    let mut parts = Vec::new();
    if !model.is_empty() {
        parts.push(model.to_owned());
    }
    parts.push(format!("{} tokens out", tokens_text(tokens.output)));
    parts.push(duration_text(duration_ms));
    if count > 1 {
        return (
            format!("{count} agents finished"),
            format!("Latest: {} · {}", agent.title(), parts.join(" · ")),
        );
    }
    (format!("{} finished", agent.title()), parts.join(" · "))
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, zbus::Variant<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
}

/// Sends the notice (`replaces` is the id of the one it changes, 0 for a new one): low urgency, no sound, gone after a
/// few seconds.
pub async fn send(
    connection: &zbus::Connection,
    agent: Agent,
    model: &str,
    duration_ms: u64,
    tokens: Tokens,
    (replaces, count): (u32, u32),
) -> zbus::Result<u32> {
    let (summary, body) = text(agent, model, duration_ms, tokens, count);
    let mut hints = HashMap::new();
    hints.insert("urgency", zbus::Variant::from(0u8));
    hints.insert("suppress-sound", zbus::Variant::from(true));
    hints.insert("transient", zbus::Variant::from(true));
    NotificationsProxy::new(connection)
        .await?
        .notify(
            "Autark",
            replaces,
            "dialog-information",
            &summary,
            &body,
            &[],
            hints,
            6000,
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_times_are_short() {
        assert_eq!(
            [0, 950, 1200, 34_000, 2_100_000].map(tokens_text),
            ["0", "950", "1.2k", "34k", "2.1M"]
        );
        assert_eq!(
            [45_000, 125_000, 3_780_000].map(duration_text),
            ["45 s", "2 min 5 s", "1 h 3 min"]
        );
    }

    #[test]
    fn the_notice_names_the_agent_the_model_the_tokens_and_the_time_only() {
        let (summary, body) = text(
            Agent::Claude,
            "claude-sonnet-5-5",
            125_000,
            Tokens {
                input: 5,
                output: 1234,
                cache_read: 9,
                cache_write: 9,
            },
            1,
        );
        assert_eq!(summary, "Claude finished");
        assert_eq!(body, "claude-sonnet-5-5 · 1.2k tokens out · 2 min 5 s");
        assert_eq!(
            text(Agent::Codex, "", 70_000, Tokens::default(), 1).1,
            "0 tokens out · 1 min 10 s"
        );
    }

    #[test]
    fn a_turn_under_a_minute_is_quiet() {
        let s = Settings::default();
        assert!(!should_notify(59_999, false, s) && should_notify(60_000, false, s));
        let short = Settings {
            min_seconds: 10,
            ..s
        };
        assert!(should_notify(10_000, false, short) && !should_notify(9_999, false, short));
    }

    #[test]
    fn the_cooks_of_agent_kitchen_are_quiet_unless_asked_for() {
        let s = Settings::default();
        assert!(!should_notify(120_000, true, s) && should_notify(120_000, false, s));
        let all = Settings {
            include_kitchen: true,
            ..s
        };
        assert!(should_notify(120_000, true, all));
        // A short turn is still quiet.
        assert!(!should_notify(1_000, true, all));
    }

    #[test]
    fn the_settings_default_to_a_quiet_desktop_and_a_file_may_name_only_what_it_changes() {
        assert_eq!(Settings::default().min_seconds, 60);
        assert!(!Settings::default().include_kitchen);
        let named: Settings = serde_json::from_str(r#"{"include_kitchen":true}"#).unwrap();
        assert_eq!(
            named,
            Settings {
                min_seconds: 60,
                include_kitchen: true
            }
        );
    }

    #[test]
    fn finishes_close_together_are_one_notice_that_counts() {
        let mut burst = Burst::default();
        assert_eq!(burst.join(100_000), (0, 1));
        burst.sent(7);
        // Each finish within the window changes the notice already shown.
        assert_eq!(burst.join(110_000), (7, 2));
        burst.sent(7);
        assert_eq!(burst.join(125_000), (7, 3));
        burst.sent(7);
        // A quiet spell ends the burst: the next is a notice of its own.
        assert_eq!(burst.join(125_000 + BURST_MS + 1), (0, 1));
        let (summary, body) = text(Agent::Codex, "gpt-5", 90_000, Tokens::default(), 3);
        assert_eq!(summary, "3 agents finished");
        assert_eq!(body, "Latest: Codex · gpt-5 · 0 tokens out · 1 min 30 s");
    }
}
