//! Drafts kept on this computer while you write, one file each in `$XDG_STATE_HOME/autark/mail-drafts`, so a
//! closed compose window, a closed Mail or a crash never loses the text. A draft's file goes when it is sent or
//! discarded. Also how a draft starts: new, a reply, or a forward with the message's attachments.

use std::path::{Path, PathBuf};

use autark_pim::mime::{Address, Attachment, Message, Outgoing};
use serde::{Deserialize, Serialize};

use crate::logic;

/// What a compose window holds, and what is kept on disk for it.
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    /// The name its file is kept under; empty until the window gives it one.
    pub id: String,
    /// Which account to send from, as an index into the account list (not kept: the list can change).
    #[serde(skip)]
    pub account: usize,
    /// The address it is sent from, to find the account again when it reopens.
    pub from: String,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub body: String,
    pub in_reply_to: String,
    /// Files that go with it, such as the forwarded message's.
    #[serde(with = "files")]
    pub attachments: Vec<Attachment>,
    /// When it was last kept, in seconds since 1970.
    pub saved: u64,
}

impl Draft {
    /// Nothing written and nothing attached: not worth keeping.
    pub fn is_blank(&self) -> bool {
        [&self.to, &self.cc, &self.subject, &self.body]
            .iter()
            .all(|text| text.trim().is_empty())
            && self.attachments.is_empty()
    }

    /// The draft as a forward of `message`: its text below a header, and its attachments.
    pub fn forward(account: usize, message: &Message) -> Self {
        Self {
            account,
            subject: logic::forward_subject(&message.subject),
            body: format!(
                "\n\n---------- Forwarded message ----------\nFrom: {}\nDate: {}\nSubject: {}\n\n{}",
                message
                    .from
                    .first()
                    .map(|a| a.email.clone())
                    .unwrap_or_default(),
                logic::long_date(&message.date, autark_common::hours::twelve()),
                message.subject,
                logic::body_text(message)
            ),
            attachments: message.attachments.clone(),
            ..Self::default()
        }
    }

    /// The draft as a reply to `message` from `mine`: to the sender, and with `all` everyone else too.
    pub fn reply(account: usize, message: &Message, mine: &str, all: bool) -> Self {
        let (to, cc) = logic::reply_to(message, mine, all);
        let join = |list: &[Address]| {
            list.iter()
                .map(|a| a.email.clone())
                .collect::<Vec<_>>()
                .join(", ")
        };
        Self {
            account,
            to: join(&to),
            cc: join(&cc),
            subject: logic::reply_subject(&message.subject),
            body: logic::quote(message),
            in_reply_to: message.message_id.clone(),
            ..Self::default()
        }
    }

    /// The message to send from `email`, attachments and all.
    pub fn outgoing(&self, email: &str, message_id: String) -> Outgoing {
        Outgoing {
            from: Address {
                name: String::new(),
                email: email.to_owned(),
            },
            to: logic::addresses(&self.to),
            cc: logic::addresses(&self.cc),
            subject: self.subject.trim().to_owned(),
            text: self.body.clone(),
            in_reply_to: self.in_reply_to.clone(),
            message_id,
            attachments: self.attachments.clone(),
            ..Outgoing::default()
        }
    }
}

/// What closing a compose window does with its draft.
#[derive(Debug, PartialEq, Eq)]
pub enum OnClose {
    /// Opened and left as it was: nothing to keep.
    Nothing,
    /// Written to disk, to come back under Unsent drafts.
    Keep,
    /// Emptied: its file, if any, goes.
    Forget,
}

/// What to do with `draft` when its window closes: `changed` since it opened, `kept` on disk already.
pub fn on_close(draft: &Draft, changed: bool, kept: bool) -> OnClose {
    if draft.is_blank() {
        OnClose::Forget
    } else if changed || kept {
        OnClose::Keep
    } else {
        OnClose::Nothing
    }
}

/// Attachments in a draft's file: the bytes as Base64.
mod files {
    use autark_pim::mime::Attachment;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    struct File {
        name: String,
        content_type: String,
        data: String,
    }

    pub fn serialize<S: Serializer>(list: &[Attachment], out: S) -> Result<S::Ok, S::Error> {
        list.iter()
            .map(|a| File {
                name: a.name.clone(),
                content_type: a.content_type.clone(),
                data: STANDARD.encode(&a.data),
            })
            .collect::<Vec<_>>()
            .serialize(out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<Attachment>, D::Error> {
        Vec::<File>::deserialize(input)?
            .into_iter()
            .map(|file| {
                Ok(Attachment {
                    data: STANDARD
                        .decode(&file.data)
                        .map_err(serde::de::Error::custom)?,
                    name: file.name,
                    content_type: file.content_type,
                })
            })
            .collect()
    }
}

/// `$XDG_STATE_HOME/autark/mail-drafts` (`~/.local/state` when it is unset).
pub fn dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        })
        .join("autark")
        .join("mail-drafts")
}

/// An id is a file name we made (letters, digits and dots), never a path.
fn file_of(dir: &Path, id: &str) -> Option<PathBuf> {
    let fine = !id.is_empty()
        && !id.starts_with('.')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.');
    fine.then(|| dir.join(format!("{id}.json")))
}

/// Keeps `draft` under its id, readable only by you, written whole or not at all.
pub fn save(dir: &Path, draft: &Draft) -> Result<(), String> {
    let path = file_of(dir, &draft.id).ok_or("the draft has no name")?;
    std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let mut kept = draft.clone();
    kept.saved = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let json = serde_json::to_vec(&kept).map_err(|err| err.to_string())?;
    let temporary = dir.join(format!(".{}.tmp", draft.id));
    let written = (|| {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&json)?;
        file.sync_all()?;
        std::fs::rename(&temporary, &path)
    })();
    written.map_err(|err| format!("{}: {err}", path.display()))
}

/// The drafts kept, newest first. A file that can't be read is left alone and skipped.
pub fn load(dir: &Path) -> Vec<Draft> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut drafts: Vec<Draft> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".json")?.to_owned();
            file_of(dir, &id)?;
            let text = std::fs::read(entry.path()).ok()?;
            let draft: Draft = serde_json::from_slice(&text).ok()?;
            // The file's name is its id, whatever the file says.
            Some(Draft { id, ..draft })
        })
        .collect();
    drafts.sort_by(|a, b| b.saved.cmp(&a.saved).then(a.id.cmp(&b.id)));
    drafts
}

/// Forgets a draft: sent or discarded.
pub fn remove(dir: &Path, id: &str) {
    if let Some(path) = file_of(dir, id) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-mail-drafts-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn pdf() -> Attachment {
        Attachment {
            name: "plan.pdf".into(),
            content_type: "application/pdf".into(),
            data: vec![0, 159, 255, 10],
        }
    }

    #[test]
    fn a_closed_draft_is_kept_and_comes_back() {
        let dir = folder("kept");
        let draft = Draft {
            id: "abc.123".into(),
            from: "ada@x.org".into(),
            to: "sam@x.org".into(),
            subject: "Señor 🎉".into(),
            body: "Half written".into(),
            attachments: vec![pdf()],
            ..Draft::default()
        };
        save(&dir, &draft).unwrap();
        let back = load(&dir);
        assert_eq!(back.len(), 1);
        assert_eq!(
            Draft {
                saved: 0,
                ..back[0].clone()
            },
            draft
        );
        // Only you can read it.
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("abc.123.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        // Sent or discarded, it is gone.
        remove(&dir, "abc.123");
        assert!(load(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_draft_name_is_never_a_path() {
        let dir = folder("names");
        for id in ["", "../escape", ".hidden", "a/b"] {
            let draft = Draft {
                id: id.into(),
                body: "x".into(),
                ..Draft::default()
            };
            assert!(save(&dir, &draft).is_err(), "{id:?}");
        }
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("broken.json"), "not json").unwrap();
        assert!(load(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_keeps_what_you_wrote() {
        let reply = Draft {
            to: "sam@x.org".into(),
            body: "\n\nOn Monday, Sam wrote:\n> hi".into(),
            ..Draft::default()
        };
        // Before, every close threw the text away.
        assert_eq!(on_close(&reply, true, false), OnClose::Keep);
        // A reopened draft stays kept even when not touched again.
        assert_eq!(on_close(&reply, false, true), OnClose::Keep);
        // A reply opened and closed untouched leaves nothing behind.
        assert_eq!(on_close(&reply, false, false), OnClose::Nothing);
        // Emptied, it goes.
        assert_eq!(on_close(&Draft::default(), true, true), OnClose::Forget);
    }

    #[test]
    fn blank_drafts_are_not_worth_keeping() {
        assert!(Draft::default().is_blank());
        assert!(
            Draft {
                to: "  ".into(),
                ..Draft::default()
            }
            .is_blank()
        );
        assert!(
            !Draft {
                attachments: vec![pdf()],
                ..Draft::default()
            }
            .is_blank()
        );
    }

    #[test]
    fn a_forward_keeps_the_attachments() {
        let message = Message {
            from: vec![Address {
                name: "Ada".into(),
                email: "ada@x.org".into(),
            }],
            subject: "Plans".into(),
            text: "See the plan.".into(),
            attachments: vec![pdf()],
            ..Message::default()
        };
        let draft = Draft::forward(0, &message);
        assert_eq!(draft.subject, "Fwd: Plans");
        assert!(draft.body.contains("See the plan."));
        let sending = Draft {
            to: "sam@x.org".into(),
            ..draft
        }
        .outgoing("me@x.org", "<1@x.org>".into());
        assert_eq!(sending.attachments, vec![pdf()]);
        assert!(autark_pim::mime::build(&sending).contains("plan.pdf"));
        // A reply does not carry them.
        assert!(
            Draft::reply(0, &message, "me@x.org", false)
                .attachments
                .is_empty()
        );
    }
}
