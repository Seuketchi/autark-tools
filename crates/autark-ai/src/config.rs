//! `ai.toml`: every field is optional. AI stays off until `enabled = true`.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Ai {
    /// The master switch. While off, only `Check`'s built-in rules answer.
    pub enabled: bool,
    /// Everything goes to Ollama, Jev's features included.
    pub local_only: bool,
    pub ollama: Ollama,
    pub features: Features,
    pub jev: Jev,
    pub mcp: Mcp,
    pub gate: Gate,
    pub web: Web,
    pub tasks: crate::tasks::Limits,
    pub suggestions: crate::suggest::Limits,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ollama {
    pub url: String,
    /// No default: pick one after measuring it on your laptop.
    pub model: String,
    /// The model that writes Kith's answers, when a bigger and slower one is worth it there: routing, the lookup loop,
    /// ratings and tasks keep to `model`. Empty means `model` writes them too.
    pub answer_model: String,
    pub timeout_seconds: u64,
}

impl Default for Ollama {
    fn default() -> Self {
        Self {
            url: "http://localhost:11434".to_owned(),
            model: String::new(),
            answer_model: String::new(),
            timeout_seconds: 120,
        }
    }
}

/// One switch per feature, applied once `enabled` is on.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Features {
    pub route: bool,
    pub rank: bool,
    pub check: bool,
    pub ask: bool,
    /// Kith's suggestion cards.
    pub suggest: bool,
}

impl Default for Features {
    fn default() -> Self {
        Self {
            route: true,
            rank: true,
            check: true,
            ask: true,
            suggest: true,
        }
    }
}

/// Which features Jev answers, unless `local_only` is on. Off by default: text goes to the cloud only
/// when you choose. Ollama answers the rest, and whatever Jev can't.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Jev {
    /// Route: what's typed in the launcher, turned into actions.
    pub launcher: bool,
    /// Notification urgency, for Focus.
    pub notify: bool,
    /// Check: the terminal's safety check.
    pub terminal: bool,
    /// Rank, for Files' search.
    pub files: bool,
    /// Rank, for Settings' search.
    pub settings: bool,
}

/// `autark-ai mcp`. It only reads, unless a tier lets it act.
#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Mcp {
    /// The tier of each of the catalog's actions that `tiers` doesn't name. `true` and `false`, as `act` was
    /// before it had tiers, read as `"ask"` and `"never"`. Never, by default.
    #[serde(deserialize_with = "tier_or_switch")]
    pub act: Tier,
    /// One action's tier, by its name in the catalog: `sleep = "never"`, `mute = "auto"`.
    pub tiers: BTreeMap<String, Tier>,
}

impl Mcp {
    pub fn tier(&self, action: &str) -> Tier {
        self.tiers.get(action).copied().unwrap_or(self.act)
    }
}

/// What the MCP server may do with one of the catalog's actions (volume, brightness, Wi-Fi, Focus, night light,
/// lock, sleep, open an app or a website).
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Runs without asking you.
    Auto,
    /// Proposed at the Gate: a card on the laptop, and it runs once you approve it there, within a minute.
    Ask,
    /// Not offered.
    #[default]
    Never,
}

fn tier_or_switch<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Tier, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Switch(bool),
        Tier(Tier),
    }
    Ok(match Either::deserialize(deserializer)? {
        Either::Switch(true) => Tier::Ask,
        Either::Switch(false) => Tier::Never,
        Either::Tier(tier) => tier,
    })
}

/// The Gate, where actions wait for your approval.
#[derive(Deserialize, Default, Clone, Copy, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Gate {
    /// Lets the shell's UI in `~/.local/bin` (where `install.sh` puts it) approve, for development. Off by default:
    /// only root-owned programs in `/usr/bin` approve, since anything running as you can replace a file in your
    /// home folder. While on, every approval says so on standard error and in the ledger.
    pub dev_local_bin: bool,
}

/// Web search through Firecrawl (https://docs.firecrawl.dev), for `Search` and the MCP server's `web_search`.
/// The query goes to Firecrawl, so it is off by default, and `local_only` overrides it.
#[derive(Deserialize, Default, Clone, Copy)]
#[serde(default, deny_unknown_fields)]
pub struct Web {
    pub search: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mcp(text: &str) -> Mcp {
        toml::from_str::<Ai>(text).unwrap().mcp
    }

    #[test]
    fn mcp_tiers_read_the_old_switch_and_per_action_tiers() {
        assert_eq!(mcp("").act, Tier::Never);
        assert_eq!(mcp("[mcp]\nact = true").act, Tier::Ask);
        assert_eq!(mcp("[mcp]\nact = false").act, Tier::Never);
        let each = mcp("[mcp]\nact = \"ask\"\n[mcp.tiers]\nmute = \"auto\"\nsleep = \"never\"");
        assert_eq!(each.tier("mute"), Tier::Auto);
        assert_eq!(each.tier("sleep"), Tier::Never);
        assert_eq!(each.tier("wifi"), Tier::Ask);
        assert!(toml::from_str::<Ai>("[mcp]\nact = \"sometimes\"").is_err());
    }
}
