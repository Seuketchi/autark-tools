//! Clean URL: a link copied from a page often carries what says where the click came from (`utm_source`, `fbclid`, `gclid`...),
//! which the page does not need and the person did not mean to share. The launcher's clipboard watcher takes those
//! parameters off a copied link: on its own (`auto`), after asking in a notification (`ask`), or not at all (`off`).
//!
//! Only a copy that is one `http` or `https` link and nothing else is looked at, and only parameters named in the list
//! (`data/tracking-params.txt`, plus the person's own `~/.config/autark/tracking-params.txt`) are removed; everything else of
//! the link is kept as it was, character for character.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use futures_util::StreamExt;
use gtk::glib;

/// What a copied link with trackers gets: `auto` cleans it at once, `ask` offers to in a notification, `off` leaves it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    Off,
    Ask,
    #[default]
    Auto,
}

/// `launcher.toml`: `clean_url = "auto" | "ask" | "off"`.
#[derive(Default)]
pub struct Settings {
    pub clean_url: Mode,
}

impl Settings {
    /// The settings in `text`; what it does not say is as by default, and a word that is not a mode is said.
    pub fn parse(text: &str) -> Result<Self, String> {
        let document: toml_edit::DocumentMut = text.parse().map_err(|why| format!("{why}"))?;
        let clean_url = match document.get("clean_url") {
            None => Mode::default(),
            Some(item) => match item.as_str() {
                Some("auto") => Mode::Auto,
                Some("ask") => Mode::Ask,
                Some("off") => Mode::Off,
                _ => return Err("clean_url should be \"auto\", \"ask\" or \"off\"".to_owned()),
            },
        };
        Ok(Self { clean_url })
    }

    /// Read as each copy arrives, so a change made in the file or in Settings applies at once. The user's file, then the
    /// system's; one that does not parse is said on stderr and skipped.
    pub fn load() -> Self {
        for path in autark_common::config::paths("launcher") {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            match Self::parse(&text) {
                Ok(settings) => return settings,
                Err(why) => eprintln!("launcher: {}: {why}", path.display()),
            }
        }
        Self::default()
    }
}

/// The parameter names to remove.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trackers {
    exact: HashSet<String>,
    prefixes: Vec<String>,
}

const BUILTIN: &str = include_str!("../data/tracking-params.txt");

impl Trackers {
    /// The names of a list in the file's format: one per line, a trailing `*` for a prefix, `#` for a comment.
    pub fn parse(text: &str) -> Self {
        let mut trackers = Self::default();
        trackers.add(text);
        trackers
    }

    fn add(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim().to_lowercase();
            if line.is_empty() || line == "*" {
                continue;
            }
            match line.strip_suffix('*') {
                Some(prefix) => self.prefixes.push(prefix.to_owned()),
                None => {
                    self.exact.insert(line);
                }
            }
        }
    }

    /// What ships with Autark, and then the person's own file.
    pub fn load() -> Self {
        let mut trackers = Self::parse(BUILTIN);
        let own = autark_common::config::paths("tracking-params")
            .first()
            .map(|path| path.with_extension("txt"))
            .and_then(|path| std::fs::read_to_string(path).ok());
        if let Some(own) = own {
            trackers.add(&own);
        }
        trackers
    }

    fn is_tracker(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.exact.contains(&name) || self.prefixes.iter().any(|prefix| name.starts_with(prefix))
    }
}

/// A link with its trackers taken off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cleaned {
    /// The text to put back: what was copied, less the trackers (spaces and newlines around the link stay).
    pub text: String,
    /// The names that were taken off, as they were written.
    pub removed: Vec<String>,
}

/// `text` without its tracking parameters, or nothing when it is not a lone `http(s)` link or has none.
pub fn clean(text: &str, trackers: &Trackers) -> Option<Cleaned> {
    let link = text.trim();
    let lower = link.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://"))
        || link.contains(char::is_whitespace)
    {
        return None;
    }
    let (before_fragment, fragment) = match link.split_once('#') {
        Some((before, fragment)) => (before, Some(fragment)),
        None => (link, None),
    };
    let (path, query) = before_fragment.split_once('?')?;
    let mut removed = Vec::new();
    let mut kept = Vec::new();
    for parameter in query.split('&').filter(|parameter| !parameter.is_empty()) {
        let name = parameter
            .split_once('=')
            .map_or(parameter, |(name, _)| name);
        if trackers.is_tracker(name) {
            removed.push(name.to_owned());
        } else {
            kept.push(parameter);
        }
    }
    if removed.is_empty() {
        return None;
    }
    let mut url = path.to_owned();
    if !kept.is_empty() {
        url.push('?');
        url.push_str(&kept.join("&"));
    }
    if let Some(fragment) = fragment {
        url.push('#');
        url.push_str(fragment);
    }
    let start = text.len() - text.trim_start().len();
    let end = text.trim_end().len();
    Some(Cleaned {
        text: format!("{}{}{}", &text[..start], url, &text[end..]),
        removed,
    })
}

/// What the notification that asks says: a title, and what would be taken off.
pub fn question(cleaned: &Cleaned) -> (String, String) {
    let mut names: Vec<&str> = Vec::new();
    for name in &cleaned.removed {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    (
        "This link has tracking in it".to_owned(),
        format!("Clean link takes off {}.", names.join(", ")),
    )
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

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

const CLEAN: &str = "clean";

/// How long the question waits for an answer before it is forgotten.
const WAIT: Duration = Duration::from_secs(30);

enum Heard {
    Pressed(u32, String),
    Closed(u32),
}

/// Asks in a notification, with a "Clean link" button, and says whether the button was pressed. A notification that is closed
/// or ignored for [`WAIT`] is a no.
pub async fn ask(summary: &str, body: &str) -> zbus::Result<bool> {
    let connection = zbus::Connection::session().await?;
    let proxy = NotificationsProxy::new(&connection).await?;
    // Listening starts before the question is sent, so a quick answer is not missed.
    let pressed = proxy
        .receive_action_invoked()
        .await?
        .filter_map(|signal| async move {
            let args = signal.args().ok()?;
            Some(Heard::Pressed(*args.id(), args.action_key().to_string()))
        });
    let closed = proxy
        .receive_notification_closed()
        .await?
        .filter_map(|signal| async move { Some(Heard::Closed(*signal.args().ok()?.id())) });
    let mut heard = futures_util::stream::select(pressed.boxed(), closed.boxed());
    let id = proxy
        .notify(
            "Clipboard",
            0,
            "edit-paste-symbolic",
            summary,
            body,
            &[CLEAN, "Clean link"],
            HashMap::new(),
            10_000,
        )
        .await?;
    let answer = async {
        while let Some(event) = heard.next().await {
            match event {
                Heard::Pressed(of, key) if of == id && key == CLEAN => return true,
                Heard::Closed(of) if of == id => return false,
                _ => {}
            }
        }
        false
    };
    let timeout = glib::timeout_future(WAIT);
    futures_util::pin_mut!(answer, timeout);
    Ok(match futures_util::future::select(answer, timeout).await {
        futures_util::future::Either::Left((yes, _)) => yes,
        futures_util::future::Either::Right(_) => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtin() -> Trackers {
        Trackers::parse(BUILTIN)
    }

    /// `(copied, what it becomes or None, what was removed)`.
    #[allow(clippy::type_complexity)]
    const CASES: &[(&str, Option<&str>, &[&str])] = &[
        // The obvious ones.
        (
            "https://example.com/a?utm_source=x&utm_medium=y&id=7",
            Some("https://example.com/a?id=7"),
            &["utm_source", "utm_medium"],
        ),
        (
            "https://example.com/p?fbclid=abc",
            Some("https://example.com/p"),
            &["fbclid"],
        ),
        (
            "https://example.com/p?id=1&gclid=2",
            Some("https://example.com/p?id=1"),
            &["gclid"],
        ),
        // The order and the spelling of what stays are kept.
        (
            "https://example.com/s?q=a%20b&utm_x=1&b=2&c",
            Some("https://example.com/s?q=a%20b&b=2&c"),
            &["utm_x"],
        ),
        // A fragment stays, with or without a query left.
        (
            "https://example.com/p?gclid=1#top",
            Some("https://example.com/p#top"),
            &["gclid"],
        ),
        (
            "https://example.com/p?id=1&gclid=2#top",
            Some("https://example.com/p?id=1#top"),
            &["gclid"],
        ),
        // Names are matched in any case, and are returned as they were written.
        (
            "https://example.com/?FbClid=1&UTM_Source=2",
            Some("https://example.com/"),
            &["FbClid", "UTM_Source"],
        ),
        // A parameter with no value, and empty ones.
        (
            "https://example.com/?fbclid&id=2",
            Some("https://example.com/?id=2"),
            &["fbclid"],
        ),
        (
            "https://example.com/?&&utm_source=x&&id=1",
            Some("https://example.com/?id=1"),
            &["utm_source"],
        ),
        // Spaces and newlines around the link stay.
        (
            "\nhttps://example.com/?fbclid=1\n",
            Some("\nhttps://example.com/\n"),
            &["fbclid"],
        ),
        // http, and a scheme in capitals.
        (
            "HTTP://example.com/?gclid=1",
            Some("HTTP://example.com/"),
            &["gclid"],
        ),
        // A name that only looks like a tracker, or has one inside its value, is not one.
        ("https://example.com/?utm=1&gclidx=2", None, &[]),
        (
            "https://example.com/?next=https://other.example/?id=1&a=2",
            None,
            &[],
        ),
        // Nothing to take off.
        ("https://example.com/?id=1", None, &[]),
        ("https://example.com/", None, &[]),
        ("https://example.com/#utm_source=x", None, &[]),
        // Not one link and nothing else.
        ("see https://example.com/?utm_source=x", None, &[]),
        ("https://example.com/?utm_source=x and more", None, &[]),
        (
            "https://example.com/?utm_source=x\nhttps://example.com/",
            None,
            &[],
        ),
        ("mailto:a@example.com?utm_source=x", None, &[]),
        ("ftp://example.com/?utm_source=x", None, &[]),
        ("example.com/?utm_source=x", None, &[]),
        ("utm_source=x", None, &[]),
        ("", None, &[]),
    ];

    #[test]
    fn links_lose_their_trackers_and_nothing_else_is_touched() {
        let trackers = builtin();
        for (copied, becomes, removed) in CASES {
            let got = clean(copied, &trackers);
            assert_eq!(
                got.as_ref().map(|cleaned| cleaned.text.as_str()),
                *becomes,
                "{copied:?}"
            );
            if let Some(got) = got {
                assert_eq!(got.removed, *removed, "{copied:?}");
            }
        }
    }

    #[test]
    fn every_name_of_the_shipped_list_is_cleaned() {
        let trackers = builtin();
        let names = [
            "utm_source",
            "utm_campaign",
            "utm_whatever",
            "fbclid",
            "gclid",
            "gclsrc",
            "dclid",
            "msclkid",
            "igshid",
            "mc_eid",
            "_hsenc",
            "hsa_acc",
            "twclid",
            "ttclid",
            "yclid",
            "pk_campaign",
            "mtm_source",
            "wbraid",
        ];
        for name in names {
            let link = format!("https://example.com/p?{name}=1&keep=2");
            let cleaned = clean(&link, &trackers).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(cleaned.text, "https://example.com/p?keep=2", "{name}");
        }
    }

    #[test]
    fn the_list_file_reads_names_prefixes_comments_and_blank_lines() {
        let trackers = Trackers::parse("# a note\n\nFoo\nbar_*  # trailing\n  baz  \n*\n");
        assert!(trackers.is_tracker("foo") && trackers.is_tracker("FOO"));
        assert!(trackers.is_tracker("bar_") && trackers.is_tracker("bar_anything"));
        assert!(trackers.is_tracker("baz"));
        assert!(!trackers.is_tracker("bar") && !trackers.is_tracker("other"));
        // A lone star would take every parameter off, so it is not a rule.
        assert!(!trackers.is_tracker("id"));
    }

    #[test]
    fn the_persons_own_names_add_to_the_shipped_ones() {
        let mut trackers = builtin();
        trackers.add("my_tracker\nlab_*\n");
        let cleaned = clean(
            "https://e.org/?my_tracker=1&lab_x=2&utm_source=3&id=4",
            &trackers,
        )
        .unwrap();
        assert_eq!(cleaned.text, "https://e.org/?id=4");
        assert_eq!(cleaned.removed, ["my_tracker", "lab_x", "utm_source"]);
    }

    #[test]
    fn the_setting_is_off_ask_or_auto_and_auto_when_not_said() {
        let mode = |text: &str| Settings::parse(text).map(|s| s.clean_url);
        assert_eq!(mode("").unwrap(), Mode::Auto);
        assert_eq!(mode("other = 1").unwrap(), Mode::Auto);
        assert_eq!(mode("clean_url = \"auto\"").unwrap(), Mode::Auto);
        assert_eq!(mode("clean_url = \"ask\"").unwrap(), Mode::Ask);
        assert_eq!(mode("clean_url = \"off\"").unwrap(), Mode::Off);
        assert!(mode("clean_url = \"sometimes\"").is_err());
        assert!(mode("clean_url = true").is_err());
        assert!(mode("clean_url = ").is_err());
    }

    #[test]
    fn the_question_names_each_tracker_once() {
        let cleaned = clean(
            "https://e.org/?utm_source=a&utm_source=b&fbclid=c",
            &builtin(),
        )
        .unwrap();
        let (title, body) = question(&cleaned);
        assert_eq!(title, "This link has tracking in it");
        assert_eq!(body, "Clean link takes off utm_source, fbclid.");
    }
}
