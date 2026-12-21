//! The policy files in `/etc/autark/net.d/*.toml`.
//!
//! ```toml
//! # one line per app, the desktop id without `.desktop`; quote ids that contain dots
//! [apps]
//! firefox = "allow"
//! "org.gnome.Calculator" = "block"
//! syncthing = "lan"
//!
//! # what to do with an `app.slice` scope that is not named `app-autark-*` (Flatpak, D-Bus-activated apps): "allow"
//! # (the default) or "block"
//! [defaults]
//! foreign = "allow"
//! ```
//!
//! Files are read in name order and a later file wins over an earlier one. The answers given to the notice are kept
//! in [`ASKED_FILE`], which sorts first, so that a line the owner writes in any other file wins over an old answer. A file that does not parse is ignored as a whole and so is a line that is not
//! a known policy: an app with no valid line is an unknown app, and an unknown app is asked about.

use std::collections::BTreeMap;

/// Where the answers to the notice are saved.
pub const ASKED_FILE: &str = "00-asked.toml";

/// What an app may do on the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Policy {
    /// Everything.
    Allow,
    /// This machine and the local network only (the private ranges and link-local addresses).
    Lan,
    /// This machine and the tailnet interface only.
    Tailnet,
    /// This machine only.
    Block,
}

impl Policy {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "allow" => Some(Self::Allow),
            "lan" => Some(Self::Lan),
            "tailnet" => Some(Self::Tailnet),
            "block" => Some(Self::Block),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Lan => "lan",
            Self::Tailnet => "tailnet",
            Self::Block => "block",
        }
    }
}

/// Every policy file, merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicySet {
    apps: BTreeMap<String, Policy>,
    foreign_allowed: bool,
}

impl Default for PolicySet {
    fn default() -> Self {
        Self {
            apps: BTreeMap::new(),
            foreign_allowed: true,
        }
    }
}

impl PolicySet {
    /// The policy of an app (`firefox`, as [`autark_common::launch::ScopeName::app`] gives it), if it has one.
    pub fn get(&self, app: &str) -> Option<Policy> {
        self.apps.get(app).copied()
    }

    /// Whether scopes in `app.slice` that are not Autark's get network access (`[defaults] foreign`, `"allow"` unless the
    /// owner says `"block"`).
    pub fn foreign_allowed(&self) -> bool {
        self.foreign_allowed
    }

    /// Reads the files, `(file name, text)`, in the order given (name order). The second value says what was ignored.
    pub fn from_files(files: &[(String, String)]) -> (Self, Vec<String>) {
        let mut set = Self::default();
        let mut problems = Vec::new();
        for (name, text) in files {
            if !name.ends_with(".toml") {
                continue;
            }
            let table: toml::Table = match text.parse() {
                Ok(table) => table,
                Err(err) => {
                    problems.push(format!("{name}: ignored, {}", err.message()));
                    continue;
                }
            };
            if let Some(apps) = table.get("apps") {
                match apps.as_table() {
                    Some(apps) => {
                        for (app, value) in apps {
                            match (valid_app(app), value.as_str().and_then(Policy::parse)) {
                                (true, Some(policy)) => {
                                    set.apps.insert(app.clone(), policy);
                                }
                                _ => problems.push(format!("{name}: {app:?} is not an app with a policy (allow, lan, tailnet or block)")),
                            }
                        }
                    }
                    None => problems.push(format!("{name}: `apps` is not a table")),
                }
            }
            if let Some(foreign) = table.get("defaults").and_then(|d| d.get("foreign")) {
                match foreign.as_str() {
                    Some("allow") => set.foreign_allowed = true,
                    Some("block") => set.foreign_allowed = false,
                    _ => problems.push(format!("{name}: defaults.foreign is allow or block")),
                }
            }
        }
        (set, problems)
    }
}

/// `existing` (the text of [`ASKED_FILE`], or empty) with the answer for `app` added or changed. Other keys of the
/// file are kept. An `existing` that does not parse is an error and is never overwritten.
pub fn with_answer(existing: &str, app: &str, policy: Policy) -> Result<String, String> {
    if !valid_app(app) {
        return Err(format!("{app:?} cannot be a key"));
    }
    let mut table: toml::Table = existing
        .parse()
        .map_err(|err: toml::de::Error| err.message().to_string())?;
    let apps = table
        .entry("apps")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or("`apps` is not a table")?;
    apps.insert(
        app.to_string(),
        toml::Value::String(policy.as_str().to_string()),
    );
    toml::to_string(&table).map_err(|err| err.to_string())
}

/// An app key: a desktop id, which has no control characters and is not absurdly long.
pub fn valid_app(app: &str) -> bool {
    !app.is_empty() && app.len() <= 255 && !app.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, text)| (name.to_string(), text.to_string()))
            .collect()
    }

    #[test]
    fn parses_the_four_policies() {
        let (set, problems) = PolicySet::from_files(&files(&[(
            "10-owner.toml",
            "[apps]\nfirefox = \"allow\"\nsyncthing = \"lan\"\ntailscale-ui = \"tailnet\"\n\"org.gnome.Calculator\" = \"block\"\n",
        )]));
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(set.get("firefox"), Some(Policy::Allow));
        assert_eq!(set.get("syncthing"), Some(Policy::Lan));
        assert_eq!(set.get("tailscale-ui"), Some(Policy::Tailnet));
        assert_eq!(set.get("org.gnome.Calculator"), Some(Policy::Block));
        assert_eq!(set.get("unknown"), None);
    }

    #[test]
    fn a_later_file_wins_over_an_earlier_one() {
        let (set, _) = PolicySet::from_files(&files(&[
            ("10-a.toml", "[apps]\nfirefox = \"allow\"\n"),
            ("20-b.toml", "[apps]\nfirefox = \"block\"\n"),
        ]));
        assert_eq!(set.get("firefox"), Some(Policy::Block));
    }

    #[test]
    fn a_line_that_is_not_a_policy_is_ignored_and_the_app_stays_unknown() {
        let (set, problems) = PolicySet::from_files(&files(&[(
            "a.toml",
            "[apps]\nfirefox = \"alow\"\nvlc = 3\nmpv = \"allow\"\n",
        )]));
        assert_eq!(set.get("firefox"), None);
        assert_eq!(set.get("vlc"), None);
        assert_eq!(set.get("mpv"), Some(Policy::Allow));
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn a_dotted_key_that_was_not_quoted_is_a_nested_table_and_is_ignored() {
        let (set, problems) = PolicySet::from_files(&files(&[(
            "a.toml",
            "[apps]\norg.gnome.Calculator = \"allow\"\n",
        )]));
        assert_eq!(set.get("org.gnome.Calculator"), None);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn a_file_that_does_not_parse_is_ignored_whole() {
        let (set, problems) = PolicySet::from_files(&files(&[
            ("10-a.toml", "[apps]\nfirefox = \"allow\"\n"),
            ("20-b.toml", "[apps\nvlc = \"allow\""),
        ]));
        assert_eq!(set.get("firefox"), Some(Policy::Allow));
        assert_eq!(set.get("vlc"), None);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("20-b.toml"), "{problems:?}");
    }

    #[test]
    fn files_that_are_not_toml_are_skipped() {
        let (set, problems) =
            PolicySet::from_files(&files(&[("notes.txt", "[apps]\nfirefox = \"allow\"\n")]));
        assert_eq!(set.get("firefox"), None);
        assert!(problems.is_empty());
    }

    #[test]
    fn foreign_scopes_are_let_through_unless_the_owner_says_otherwise() {
        let (set, _) = PolicySet::from_files(&[]);
        assert!(set.foreign_allowed());
        let (set, _) =
            PolicySet::from_files(&files(&[("a.toml", "[defaults]\nforeign = \"block\"\n")]));
        assert!(!set.foreign_allowed());
        let (set, _) =
            PolicySet::from_files(&files(&[("a.toml", "[defaults]\nforeign = \"allow\"\n")]));
        assert!(set.foreign_allowed());
        let (set, problems) =
            PolicySet::from_files(&files(&[("a.toml", "[defaults]\nforeign = \"lan\"\n")]));
        assert!(
            set.foreign_allowed() && problems.len() == 1,
            "only allow and block are meant for foreign; anything else changes nothing"
        );
    }

    #[test]
    fn an_answer_is_added_to_an_empty_file_and_read_back() {
        let text = with_answer("", "firefox", Policy::Lan).unwrap();
        let (set, problems) = PolicySet::from_files(&files(&[(ASKED_FILE, &text)]));
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(set.get("firefox"), Some(Policy::Lan));
    }

    #[test]
    fn an_answer_keeps_the_other_answers_and_keys_and_can_change_one() {
        let first = with_answer("", "org.gnome.Calculator", Policy::Block).unwrap();
        let both = with_answer(&first, "firefox", Policy::Allow).unwrap();
        let changed = with_answer(&both, "firefox", Policy::Block).unwrap();
        let (set, _) = PolicySet::from_files(&files(&[(ASKED_FILE, &changed)]));
        assert_eq!(set.get("org.gnome.Calculator"), Some(Policy::Block));
        assert_eq!(set.get("firefox"), Some(Policy::Block));
        let with_default =
            with_answer("[defaults]\nforeign = \"block\"\n", "x", Policy::Allow).unwrap();
        let (set, _) = PolicySet::from_files(&files(&[(ASKED_FILE, &with_default)]));
        assert!(!set.foreign_allowed());
    }

    #[test]
    fn an_asked_file_that_does_not_parse_is_not_overwritten() {
        assert!(with_answer("[apps\n", "firefox", Policy::Allow).is_err());
        assert!(with_answer("apps = 3\n", "firefox", Policy::Allow).is_err());
    }

    #[test]
    fn hostile_but_valid_app_ids_read_back_as_exactly_one_key() {
        let ids = [
            "a\"b",
            "a]b",
            "[apps]",
            "a=b",
            "a = \"allow\"\n[defaults]",
            "a\\b",
            "a'b",
            "# not a comment",
            "a.b.c",
            "a b",
            "é日本語🙂",
            "\"",
            "'",
            "]",
            "=",
        ];
        for id in ids {
            assert!(valid_app(id) || id.contains('\n'), "{id:?}");
            if !valid_app(id) {
                // A newline is a control character and never gets as far as a file.
                assert!(with_answer("", id, Policy::Lan).is_err());
                continue;
            }
            let text = with_answer("", id, Policy::Lan).unwrap();
            let (set, problems) = PolicySet::from_files(&files(&[(ASKED_FILE, &text)]));
            assert!(problems.is_empty(), "{id:?}: {problems:?} in {text}");
            assert_eq!(set.apps.len(), 1, "{id:?} in {text}");
            assert_eq!(set.get(id), Some(Policy::Lan), "{id:?} in {text}");
            assert!(set.foreign_allowed(), "{id:?} must not reach [defaults]");
        }
        // All of them together, each kept and none changing another.
        let mut text = String::new();
        for id in ids.iter().filter(|id| valid_app(id)) {
            text = with_answer(&text, id, Policy::Block).unwrap();
        }
        let (set, problems) = PolicySet::from_files(&files(&[(ASKED_FILE, &text)]));
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            set.apps.len(),
            ids.iter().filter(|id| valid_app(id)).count()
        );
        assert!(set.apps.values().all(|policy| *policy == Policy::Block));
    }

    #[test]
    fn an_app_name_that_cannot_be_a_key_is_refused() {
        assert!(with_answer("", "", Policy::Allow).is_err());
        assert!(with_answer("", "a\nb", Policy::Allow).is_err());
    }
}
