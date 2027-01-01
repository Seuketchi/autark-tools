//! Drafts kept on this computer while you write, one file each in `$XDG_STATE_HOME/autark/mail-drafts`, so a
//! closed compose window, a closed Mail or a crash never loses the text. A draft's file goes when it is sent or
//! discarded. Also how a draft starts: new, a reply, or a forward with the message's attachments.

use std::collections::BTreeMap;
use std::io::Read;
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
    /// The name to show for an address in To or Cc. Never sent.
    pub names: BTreeMap<String, String>,
    /// It was handed to the server and no answer said whether it went.
    pub unsure: bool,
    /// The `Message-ID` it was last handed over with: sending again what may have gone keeps it, so that whoever
    /// gets both can tell.
    pub message_id: String,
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
        let names = (to.iter().chain(&cc))
            .filter(|a| !a.name.is_empty())
            .map(|a| (a.email.clone(), a.name.clone()))
            .collect();
        Self {
            account,
            to: join(&to),
            cc: join(&cc),
            names,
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
            to: everyone(&self.to),
            cc: everyone(&self.cc),
            subject: self.subject.trim().to_owned(),
            text: self.body.clone(),
            in_reply_to: self.in_reply_to.clone(),
            message_id,
            attachments: self.attachments.clone(),
            ..Outgoing::default()
        }
    }
}

/// The entries of a To or Cc line: what stands between the commas that are not inside quotes or angle brackets.
pub(crate) fn entries(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let (mut from, mut quoted, mut angle) = (0, false, false);
    for (at, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ',' if !quoted && !angle => {
                found.push(&line[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    found.push(&line[from..]);
    found.retain(|entry| !entry.trim().is_empty());
    found.iter().map(|entry| entry.trim()).collect()
}

/// `entry` as one address, `name@host` or `Name <name@host>`, if it is one and nothing else.
fn address(entry: &str) -> Option<Address> {
    let (name, email) = match entry.strip_suffix('>') {
        Some(rest) => rest.rsplit_once('<')?,
        None => ("", entry),
    };
    let (name, email) = (name.trim(), email.trim());
    let part_of_an_address =
        |c: char| !c.is_whitespace() && !c.is_control() && !"<>(),;:\"".contains(c);
    let (local, host) = email.split_once('@')?;
    let fine = !local.is_empty()
        && is_a_host(host)
        && email.chars().all(part_of_an_address)
        // A quote or a bracket left open would have swallowed the entries after it.
        && name.matches('"').count() % 2 == 0
        && !name.contains(['<', '>']);
    if !fine {
        return None;
    }
    let name = name.trim_matches('"').trim();
    // The header is written without quotes: a plain name with a comma and the like in it would read as more
    // people, so such a name stays behind. (Other letters are encoded, which hides it.)
    let split =
        name.is_ascii() && name.contains(['(', ')', ',', ';', ':', '@', '\\', '[', ']', '"']);
    Some(Address {
        name: if split {
            String::new()
        } else {
            name.to_owned()
        },
        email: email.to_owned(),
    })
}

/// A name of letters, digits, dots and hyphens, or an address in brackets: nothing else stands after the `@`,
/// so `?subject=` and the like never go along.
fn is_a_host(host: &str) -> bool {
    let named = |c: char| c.is_alphanumeric() || c == '.' || c == '-';
    let numbered = (host.strip_prefix('['))
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|inner| !inner.is_empty() && !inner.contains(['@', '[', ']']));
    !host.is_empty() && (numbered || host.chars().all(named))
}

/// Who a To or Cc line names, or the first entry of it that is not an address.
pub fn recipients(line: &str) -> Result<Vec<Address>, String> {
    (entries(line).into_iter())
        .map(|entry| address(entry).ok_or_else(|| entry.to_owned()))
        .collect()
}

/// Every entry of a line, so that none is left out of a message: one that is not an address goes as it stands,
/// for the server to refuse.
pub fn everyone(line: &str) -> Vec<Address> {
    (entries(line).into_iter())
        .map(|entry| {
            address(entry).unwrap_or_else(|| Address {
                name: String::new(),
                email: entry.to_owned(),
            })
        })
        .collect()
}

/// The most the attached files of one message may hold in all, before they are encoded (Base64 adds a third):
/// mail servers turn a message down above about 25 MB, so a bigger one is refused here, where it can be said.
pub const MAX_ATTACHED: usize = 18 * 1024 * 1024;

/// A file read to attach to a draft that already holds `attached` bytes of files. A folder, a file that cannot be
/// read, or one that would take the message past `MAX_ATTACHED` is refused in words for the compose window.
pub fn read_attachment(path: &Path, attached: usize) -> Result<Attachment, String> {
    let name: String = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "attachment".to_owned())
        .chars()
        .map(|c| if c.is_control() { '_' } else { c })
        .collect();
    let meta = std::fs::metadata(path).map_err(|err| format!("Couldn't read {name}: {err}"))?;
    if !meta.is_file() {
        return Err(format!("{name} isn't a file, so it can't be attached."));
    }
    let size = usize::try_from(meta.len()).unwrap_or(usize::MAX);
    let too_big = |total: usize| {
        format!(
            "{name} is too big to attach: a message can hold {} MB of files, and this would make {} MB.",
            MAX_ATTACHED >> 20,
            total.div_ceil(1 << 20)
        )
    };
    if attached.saturating_add(size) > MAX_ATTACHED {
        return Err(too_big(attached.saturating_add(size)));
    }
    // A file that has grown since it was measured (or a size that lied, as a pipe or a file in /proc does) is
    // stopped one byte past the room, not read to the end.
    let room = MAX_ATTACHED.saturating_sub(attached);
    let file = std::fs::File::open(path).map_err(|err| format!("Couldn't read {name}: {err}"))?;
    let Some(data) =
        read_up_to(file, room).map_err(|err| format!("Couldn't read {name}: {err}"))?
    else {
        return Err(too_big(attached.saturating_add(room).saturating_add(1)));
    };
    Ok(Attachment {
        content_type: autark_pim::mime::content_type_for(&name).to_owned(),
        name,
        data,
    })
}

/// All of `reader` if it holds `room` bytes or fewer; `None` as soon as it holds more, having read one byte past `room`
/// and no further.
fn read_up_to(reader: impl Read, room: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut data = Vec::new();
    reader.take(room as u64 + 1).read_to_end(&mut data)?;
    Ok((data.len() <= room).then_some(data))
}

/// The bytes of the files already attached.
pub fn attached_size(attachments: &[Attachment]) -> usize {
    attachments
        .iter()
        .map(|attachment| attachment.data.len())
        .sum()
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
            read(dir, name.strip_suffix(".json")?)
        })
        .collect();
    drafts.sort_by(|a, b| b.saved.cmp(&a.saved).then(a.id.cmp(&b.id)));
    drafts
}

/// The draft kept as `id`, as it is on disk now, if there is one that can be read.
pub fn read(dir: &Path, id: &str) -> Option<Draft> {
    let text = std::fs::read(file_of(dir, id)?).ok()?;
    let draft: Draft = serde_json::from_slice(&text).ok()?;
    // The file's name is its id, whatever the file says.
    Some(Draft {
        id: id.to_owned(),
        ..draft
    })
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
    fn a_file_is_read_to_attach_under_its_own_name_and_type() {
        let dir = folder("attach");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Plan 2027.PDF"), [0u8, 159, 255, 10]).unwrap();
        let read = read_attachment(&dir.join("Plan 2027.PDF"), 0).unwrap();
        assert_eq!(
            (
                read.name.as_str(),
                read.content_type.as_str(),
                read.data.as_slice()
            ),
            ("Plan 2027.PDF", "application/pdf", &[0u8, 159, 255, 10][..])
        );
        // The draft keeps it and sends it: it survives the file on disk and the message.
        let mut draft = Draft {
            id: "att.1".into(),
            to: "sam@x.org".into(),
            attachments: vec![read.clone()],
            ..Draft::default()
        };
        assert!(!draft.is_blank());
        save(&dir, &draft).unwrap();
        assert_eq!(load(&dir)[0].attachments, vec![read.clone()]);
        draft.from = "ada@x.org".into();
        let sending = draft.outgoing("ada@x.org", "<1@x>".into());
        assert_eq!(sending.attachments, vec![read]);
        assert_eq!(attached_size(&sending.attachments), 4);
        // A name with a line break in it is made into one line.
        std::fs::write(dir.join("a\nb.txt"), "x").unwrap();
        assert_eq!(
            read_attachment(&dir.join("a\nb.txt"), 0).unwrap().name,
            "a_b.txt"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_a_missing_file_and_too_much_are_refused_in_words() {
        let dir = folder("refuse");
        std::fs::create_dir_all(&dir).unwrap();
        let why = read_attachment(&dir, 0).unwrap_err();
        assert!(why.contains("isn't a file"), "{why}");
        let why = read_attachment(&dir.join("gone.txt"), 0).unwrap_err();
        assert!(why.starts_with("Couldn't read gone.txt"), "{why}");
        // The files already attached count against the same limit.
        std::fs::write(dir.join("two.bin"), vec![0u8; 2 << 20]).unwrap();
        assert!(read_attachment(&dir.join("two.bin"), MAX_ATTACHED - (2 << 20)).is_ok());
        let why = read_attachment(&dir.join("two.bin"), MAX_ATTACHED - (2 << 20) + 1).unwrap_err();
        assert!(why.contains("too big") && why.contains("18 MB"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reading_stops_one_byte_past_the_room() {
        // A reader with no end is stopped at once; one that fits is read whole.
        assert_eq!(read_up_to(std::io::repeat(7), 1000).unwrap(), None);
        assert_eq!(
            read_up_to(&b"abc"[..], 3).unwrap().as_deref(),
            Some(&b"abc"[..])
        );
        assert_eq!(read_up_to(&b"abcd"[..], 3).unwrap(), None);
        assert_eq!(read_up_to(&b""[..], 0).unwrap().as_deref(), Some(&b""[..]));
        // A file with no size to go by (here /dev/zero) is refused before it is read at all.
        let why = read_attachment(Path::new("/dev/zero"), 0).unwrap_err();
        assert!(why.contains("isn't a file"), "{why}");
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
    fn an_entry_that_is_not_an_address_is_named_never_dropped() {
        for (line, bad) in [
            ("bob", "bob"),
            ("a@x.org, bob, c@y.org", "bob"),
            ("a@x.org; b@y.org", "a@x.org; b@y.org"),
            ("Sam <sam>", "Sam <sam>"),
            ("<a@x.org> b@y.org", "<a@x.org> b@y.org"),
            ("Sam <a@x.org> <b@y.org>", "Sam <a@x.org> <b@y.org>"),
            ("a@x.org b@y.org", "a@x.org b@y.org"),
            ("@x.org", "@x.org"),
            ("sam@", "sam@"),
            ("a@b@c", "a@b@c"),
            ("\"Sam@x.org", "\"Sam@x.org"),
        ] {
            assert_eq!(recipients(line), Err(bad.to_owned()), "{line:?}");
        }
        assert_eq!(recipients(" , ,, ").map(|list| list.len()), Ok(0));
        let list = recipients("a@x.org,, \"Doe, John\" <j@x.org> , Zoë <z@x.org>,").unwrap();
        // A name with a comma can't be written into the header as it is (it would read as two people): the address
        // goes without it.
        let said: Vec<(&str, &str)> = (list.iter())
            .map(|a| (a.name.as_str(), a.email.as_str()))
            .collect();
        assert_eq!(said, [("", "a@x.org"), ("", "j@x.org"), ("Zoë", "z@x.org")]);
        // Nothing is left out of the message either, whatever was not checked.
        let draft = Draft {
            to: "a@x.org, bob".into(),
            ..Draft::default()
        };
        let emails: Vec<String> = (draft.outgoing("me@x.org", "<1@x>".into()).to.iter())
            .map(|a| a.email.clone())
            .collect();
        assert_eq!(emails, ["a@x.org", "bob"]);
    }

    #[test]
    fn every_field_of_a_draft_reaches_the_wire() {
        let draft = Draft {
            from: "ada@x.org".into(),
            to: "\"Doe, John\" <j@x.org>, sam@x.org".into(),
            cc: "Bea <bea@x.org>".into(),
            subject: " Plans ".into(),
            body: "See the plan.".into(),
            in_reply_to: "<7@y.org>".into(),
            attachments: vec![pdf()],
            names: [("sam@x.org".to_owned(), "Sam Never-Sent".to_owned())].into(),
            ..Draft::default()
        };
        let message = draft.outgoing("ada@x.org", "<1@x.org>".into());
        let wire = autark_pim::mime::build(&message);
        let header = |name: &str| {
            wire.lines()
                .find_map(|line| line.strip_prefix(&format!("{name}: ")))
                .unwrap_or_else(|| panic!("no {name} in {wire}"))
        };
        assert_eq!(header("From"), "ada@x.org");
        // A name with a comma in it must not read as two people.
        let to: Vec<String> = (Address::parse_list(header("To")).into_iter())
            .map(|a| a.email)
            .collect();
        assert_eq!(to, ["j@x.org", "sam@x.org"]);
        assert_eq!(header("Cc"), "Bea <bea@x.org>");
        assert_eq!(header("Subject"), "Plans");
        assert_eq!(header("In-Reply-To"), "<7@y.org>");
        assert_eq!(header("Message-ID"), "<1@x.org>");
        assert!(wire.contains("See the plan.") && wire.contains("filename=\"plan.pdf\""));
        assert!(!wire.contains("Never-Sent"), "shown names stay here");
    }

    #[test]
    fn an_old_draft_file_loads_and_a_send_of_unknown_outcome_is_remembered() {
        let dir = folder("old");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("old.json"),
            r#"{"id":"old","from":"ada@x.org","to":"sam@x.org","body":"hi","saved":5}"#,
        )
        .unwrap();
        let old = load(&dir).remove(0);
        assert!(!old.unsure && old.names.is_empty());
        save(
            &dir,
            &Draft {
                unsure: true,
                ..old
            },
        )
        .unwrap();
        assert!(load(&dir)[0].unsure);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reply_keeps_the_names_to_show() {
        let message = Message {
            from: vec![Address {
                name: "Luca Bianchi".into(),
                email: "luca@x.org".into(),
            }],
            cc: vec![Address {
                name: String::new(),
                email: "bare@x.org".into(),
            }],
            ..Message::default()
        };
        let draft = Draft::reply(0, &message, "me@x.org", true);
        assert_eq!(
            draft.names,
            [("luca@x.org".to_owned(), "Luca Bianchi".to_owned())].into()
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
