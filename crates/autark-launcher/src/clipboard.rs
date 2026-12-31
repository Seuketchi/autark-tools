//! Clipboard history. A thread of its own watches the clipboard through wlr-data-control (GTK's clipboard needs a
//! focused window, which a background watcher doesn't have) and sends each copy to the launcher. The data-control
//! protocol is `zwlr_data_control_manager_v1` (wlr-data-control-unstable-v1, bound up to version 2), the one the
//! launcher has always used; the ext-data-control successor is not used because the `wayland-protocols-wlr` crate
//! already in the workspace carries only the wlr one.
//!
//! What is kept is [`History`], which needs no Wayland and is tested without it: text, images, copied files, pins and
//! search. It lives in `$XDG_STATE_HOME/autark/clipboard` (default `~/.local/state/autark/clipboard`): the index is
//! `history.json` at mode 0600 inside a 0700 folder, images are `images/<sha256>` at mode 0600. Every size is capped
//! (see the constants), and an image file is deleted as soon as no entry in the history refers to it.
//!
//! A copy that a password manager flags is never read, let alone stored; see [`flagged`] and [`hint_says_secret`]. Nor
//! is what is copied in a password manager's window (see [`PASSWORD_MANAGERS`]), text that looks like a password
//! ([`looks_like_password`]), or anything while the history is paused. What is kept goes after [`MAX_AGE`] unless it is
//! pinned, and a copy the clipboard is cleared of within [`CLEARED_WITHIN`] goes at once: that is what a password
//! manager that marks nothing (Bitwarden on Linux) does with what it copied.
//!
//! On Wayland a copy lives in the app it was made in, and goes when that app does. So the launcher puts the copy back
//! on the clipboard from the history when the app closes, and when the launcher itself was what offered it and has been
//! restarted (see [`Held`]). An app that closes and one that clears the clipboard look the same to the clipboard
//! protocol; what tells them apart is whether the window the copy was made in closed too. While that window is open, a
//! clipboard that empties was cleared, and stays empty.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autark_common::paste::{MAX_PASTES, STALLED, write_within};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_callback, wl_registry, wl_seat};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1, zwlr_data_control_manager_v1, zwlr_data_control_offer_v1,
    zwlr_data_control_source_v1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1, zwlr_foreign_toplevel_manager_v1,
};

/// How many unpinned copies are kept, and the most one text may hold; a longer text is left out rather than cut short.
pub const KEEP: usize = 50;
pub const MAX_BYTES: usize = 100_000;
/// How long an unpinned copy is kept, in seconds; after that it is deleted, from disk too.
pub const MAX_AGE: u64 = 60 * 60;
/// A copy the clipboard is cleared of within this many seconds is taken out of the history.
pub const CLEARED_WITHIN: u64 = 60;
/// How many copies may be pinned; a pin is never pushed out by newer copies.
pub const MAX_PINS: usize = 20;
/// The biggest image kept, and the most all images together may take, pins included.
pub const MAX_IMAGE_BYTES: usize = 8 << 20;
pub const MAX_IMAGES_TOTAL: u64 = 64 << 20;
/// The most `history.json` may grow to; the oldest unpinned copies go first.
pub const MAX_HISTORY_BYTES: usize = 4 << 20;
/// The most files one copy may name.
pub const MAX_FILES: usize = 200;
/// What `List` carries of an entry: this many characters of a text, and this many file paths.
pub const LIST_TEXT_CHARS: usize = 1000;
pub const LIST_FILES: usize = 20;

/// The text types, best first.
const TEXT: [&str; 4] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
];
/// The image types kept, best first.
const IMAGE: [&str; 5] = [
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
    "image/bmp",
];
/// The types a file manager copies files as.
const URI_LIST: &str = "text/uri-list";
const GNOME_FILES: &str = "x-special/gnome-copied-files";

/// Types that say "don't keep this", whatever their data:
///
/// - `org.nspasteboard.ConcealedType` and `org.nspasteboard.TransientType` are the convention at
///   <https://nspasteboard.org>, which 1Password and Bitwarden's macOS app follow, and which Linux clipboard managers
///   that bridge it honour too.
/// - `x-autark-secret` is Autark's own mark.
const SECRET_TYPES: [&str; 3] = [
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
    "x-autark-secret",
];
/// The KDE hint: a type named `x-kde-passwordManagerHint` whose data is `secret`. KeePassXC sets it on every password
/// it copies (keepassxreboot/keepassxc commit 08a36b4, "Prevent Klipper from storing secrets in clipboard history",
/// #1969), and Klipper, CopyQ and others leave such copies out. Bitwarden's desktop app does not set it on Linux yet
/// (a feature request is open on community.bitwarden.com), so only KeePassXC and the apps that follow KDE's
/// convention (arboard's `exclude_from_history`, for one) are covered on that side. The second name is what GTK-based
/// copiers get, since a type with no `/` is invalid MIME to them (keepassxreboot/keepassxc#12696).
const HINT_TYPES: [&str; 2] = [
    "x-kde-passwordManagerHint",
    "text/x-kde-passwordManagerHint",
];
/// Offered beside a copy that is put back on the clipboard after its app closed or the launcher restarted, so that
/// clipsend (`data/clipsend`) can tell it from a new copy and does not send it to the other machines again.
const KEPT_TYPE: &str = "application/x-autark-kept";
/// Offered beside everything the launcher itself puts on the clipboard, so that it knows its own (see [`Held`]).
const OWN_TYPE: &str = "application/x-autark-launcher";
/// An app takes its selection with it when it closes, but may go on for a while after its window has (saving, say):
/// this long after the window, a clipboard that empties is still the app closing.
const CLOSED_WITHIN: Duration = Duration::from_secs(5);
/// A password manager may hide its window as it copies, before the clipboard says so: one that was active this long
/// before a copy counts as active still.
const JUST_LEFT: Duration = Duration::from_secs(1);
/// How often, and how many times, to look again for the window of a copy that is gone: the two of an app that closes
/// can be a moment apart, an X11 app's above all.
const LOOK_AGAIN: Duration = Duration::from_millis(50);
const LOOKS: usize = 10;
/// How words begin in the app ids (in lower case) of password managers: `keeper` is not in `bookkeeper`. What is copied
/// while a window of one is active is private as if it were marked (see [`flagged`]), since not all of them mark what
/// they copy. A password manager that lives in the browser cannot be told from the browser: what it copies is private
/// only if it marks it or it looks like a password.
const PASSWORD_MANAGERS: [&str; 16] = [
    "bitwarden",
    "keepass",
    "1password",
    "protonpass",
    "proton.pass",
    "proton-pass",
    "proton pass",
    "enpass",
    "lastpass",
    "world.secrets",
    "nordpass",
    "dashlane",
    "keeper",
    "buttercup",
    "qtpass",
    "seahorse",
];

/// The hint's data is one word; more than this is not a hint.
const HINT_BYTES: usize = 64;

/// True when the types an offer announces already say the copy is private.
pub fn flagged(types: &[String]) -> bool {
    types
        .iter()
        .any(|offered| SECRET_TYPES.contains(&offered.as_str()))
}

/// The hint type the offer carries, if any. Its data has to be read (see [`hint_says_secret`]) before anything else is.
pub fn hint_type(types: &[String]) -> Option<&str> {
    HINT_TYPES
        .into_iter()
        .find(|hint| types.iter().any(|offered| offered == hint))
}

/// Whether the hint's data says "secret". A hint that is empty or could not be read counts as secret too: it is better
/// to miss a copy than to keep a password. (Another word, like "public", is not a mark.)
pub fn hint_says_secret(data: &Result<Vec<u8>, String>) -> bool {
    match data {
        Ok(bytes) => {
            let word = bytes.trim_ascii();
            word.is_empty() || word.eq_ignore_ascii_case(b"secret")
        }
        Err(_) => true,
    }
}

/// Whether a copied text looks like a password or a key, so it is not kept: one word of 8 to 256 characters with at
/// least three of lower case, upper case, digits and other signs (`-`, `_` and `.` don't count, so ids and names
/// don't look like one). Links, paths, e-mail addresses and file names are not. It is a guess: a passphrase with
/// spaces gets through, and is left to [`MAX_AGE`] and [`CLEARED_WITHIN`].
pub fn looks_like_password(text: &str) -> bool {
    let word = text.trim_end_matches(['\n', '\r']);
    let length = word.chars().count();
    if !(8..=256).contains(&length) || word.chars().any(char::is_whitespace) {
        return false;
    }
    if word.contains("://") || word.starts_with(['/', '~', '.', '$']) {
        return false;
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.+%".contains(c);
    let email = word.split_once('@').is_some_and(|(name, domain)| {
        !name.is_empty()
            && domain.contains('.')
            && name.chars().all(plain)
            && domain.chars().all(plain)
    });
    let file_name = word.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && (1..=4).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphabetic())
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    });
    if email || file_name {
        return false;
    }
    let kinds = [
        word.chars().any(|c| c.is_lowercase()),
        word.chars().any(|c| c.is_uppercase()),
        word.chars().any(|c| c.is_ascii_digit()),
        word.chars()
            .any(|c| !c.is_alphanumeric() && !"-_.".contains(c)),
    ];
    kinds.into_iter().filter(|&kind| kind).count() >= 3
}

/// What to try to read from an offer, best first; the first that yields something wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Files(&'static str),
    Text(&'static str),
    Image(&'static str),
}

/// Files first (a file manager also offers their paths as text), then text, and an image only when nothing else is
/// there (a spreadsheet cell comes with a picture of itself).
pub fn wants(types: &[String]) -> Vec<Want> {
    let has = |mime: &str| types.iter().any(|offered| offered == mime);
    let mut wants = Vec::new();
    for mime in [URI_LIST, GNOME_FILES] {
        if has(mime) {
            wants.push(Want::Files(mime));
        }
    }
    if let Some(mime) = TEXT.into_iter().find(|mime| has(mime)) {
        wants.push(Want::Text(mime));
    }
    if let Some(mime) = IMAGE.into_iter().find(|mime| has(mime)) {
        wants.push(Want::Image(mime));
    }
    wants
}

/// One copy, as it was read.
#[derive(Debug, PartialEq, Eq)]
pub enum Incoming {
    Text(String),
    Image {
        mime: String,
        data: Vec<u8>,
    },
    /// `file://` addresses.
    Files(Vec<String>),
}

/// What an entry holds. Images are kept on disk by hash; `bytes` is their size.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Content {
    Text { text: String },
    Image { mime: String, bytes: u64 },
    Files { uris: Vec<String> },
}

/// An entry of the history. `id` is the SHA-256 of what it holds, so the same copy is one entry however often it is
/// copied, and an image's file is named by it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clip {
    pub id: String,
    pub content: Content,
    #[serde(default)]
    pub pinned: bool,
    /// Seconds since the epoch of the latest copy.
    pub at: u64,
}

impl Clip {
    /// What the clipboard gets for a plain paste: text without formatting. Files become their paths, one per line.
    /// An image has no text.
    pub fn plain_text(&self) -> Option<String> {
        match &self.content {
            Content::Text { text } => Some(text.clone()),
            Content::Files { uris } => Some(
                uris.iter()
                    .map(|uri| uri_path(uri))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Content::Image { .. } => None,
        }
    }

    /// The row's title: the first line of a text, the names of files, the kind of image.
    pub fn title(&self, max: usize) -> String {
        match &self.content {
            Content::Text { text } => title(text, max),
            Content::Files { uris } => {
                let names: Vec<String> = uris
                    .iter()
                    .map(|uri| {
                        let path = uri_path(uri);
                        path.rsplit('/')
                            .find(|part| !part.is_empty())
                            .unwrap_or(&path)
                            .to_owned()
                    })
                    .collect();
                title(&names.join(", "), max)
            }
            Content::Image { mime, .. } => format!(
                "Image ({})",
                mime.strip_prefix("image/").unwrap_or(mime).to_uppercase()
            ),
        }
    }

    /// The row's second line, before the time.
    pub fn detail(&self) -> String {
        match &self.content {
            Content::Text { text } => format!("{} characters", text.chars().count()),
            Content::Files { uris } if uris.len() == 1 => "1 file".to_owned(),
            Content::Files { uris } => format!("{} files", uris.len()),
            Content::Image { bytes, .. } => format!("{} KB", bytes.div_ceil(1024)),
        }
    }

    /// Whether every word of `query` (already lowercase) is in the entry's text, file names or image type.
    fn matches(&self, words: &[String]) -> bool {
        let haystack = match &self.content {
            Content::Text { text } => text.to_lowercase(),
            Content::Files { uris } => uris
                .iter()
                .map(|uri| uri_path(uri))
                .collect::<Vec<_>>()
                .join("\n")
                .to_lowercase(),
            Content::Image { mime, .. } => format!("image {mime}"),
        };
        words.iter().all(|word| haystack.contains(word.as_str()))
    }
}

/// The files a `text/uri-list` (RFC 2483) or GNOME's `x-special/gnome-copied-files` ("copy" or "cut", then the
/// addresses) names. Only `file://` addresses count, and no more than [`MAX_FILES`].
pub fn parse_files(data: &str) -> Vec<String> {
    data.lines()
        .map(str::trim)
        .filter(|line| line.starts_with("file://"))
        .take(MAX_FILES)
        .map(str::to_owned)
        .collect()
}

/// The path a `file://` address names, percent-decoded.
pub fn uri_path(uri: &str) -> String {
    let rest = uri.strip_prefix("file://").unwrap_or(uri);
    // Skip the host: `file://host/path` and `file:///path`.
    let path = rest.find('/').map_or(rest, |slash| &rest[slash..]);
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let Some(hex) = path.get(at + 1..at + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether the bytes begin the way a file of that image type does; the type an app announces is not trusted.
fn image_matches(mime: &str, data: &[u8]) -> bool {
    match mime {
        "image/png" => data.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => data.starts_with(&[0xff, 0xd8, 0xff]),
        "image/gif" => data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"),
        "image/webp" => data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP",
        "image/bmp" => data.starts_with(b"BM"),
        _ => false,
    }
}

fn is_hash(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// SHA-256 as lowercase hex: an entry's id, and an image file's name.
pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `$XDG_STATE_HOME/autark/clipboard`, as the launcher's other state is kept.
pub fn default_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .unwrap_or_default()
        .join("autark/clipboard")
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    clips: Vec<Clip>,
}

/// The history: newest copy first. Every change that stays is written out before it returns.
pub struct History {
    dir: PathBuf,
    clips: Vec<Clip>,
    /// The ids of image files that a set-aside index (`history.json.bad*`) names; the sweep leaves them alone.
    protected: HashSet<String>,
    /// Set when that index could not even be moved aside: nothing is written over it.
    frozen: bool,
    /// Copies are not kept while this is set. It is the file `paused` in the folder, so it lasts past a restart.
    paused: bool,
}

/// `Ok(true)` for a folder that is ours alone: a real folder (not a link), owned by the effective user, mode 0700
/// (one of ours that is looser gets 0700);
/// `Ok(false)` when there is none; an error for anything else, which is never read from or written to.
fn check_dir(dir: &Path) -> io::Result<bool> {
    let info = match std::fs::symlink_metadata(dir) {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let denied = |why: &str| {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} {why}", dir.display()),
        ))
    };
    if !info.is_dir() {
        return denied("is not a plain folder");
    }
    if info.uid() != rustix::process::geteuid().as_raw() {
        return denied("belongs to someone else");
    }
    if info.mode() & 0o777 != 0o700 {
        // Ours but looser than 0700 (a copied folder, an odd umask): tightened, not given up on.
        tighten_dir(dir)?;
    }
    Ok(true)
}

/// Sets a folder of ours to 0700. It is opened without following a link and checked again through the open handle,
/// so a folder swapped for a link between the check and this cannot get the mode.
fn tighten_dir(dir: &Path) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let handle = rustix::fs::open(dir, flags, Mode::empty())?;
    let info = rustix::fs::fstat(&handle)?;
    if info.st_uid != rustix::process::geteuid().as_raw() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} belongs to someone else", dir.display()),
        ));
    }
    Ok(rustix::fs::fchmod(
        &handle,
        Mode::from_bits_truncate(0o700),
    )?)
}

/// [`check_dir`], making the folder (0700) when there is none.
fn secure_dir(dir: &Path) -> io::Result<()> {
    if check_dir(dir)? {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    check_dir(dir).map(|_| ())
}

/// A regular file, not a link to one.
fn plain_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|info| info.is_file())
}

/// Every run of exactly 64 lowercase hex digits in `bytes`: the ids image files are named by.
fn hash_ids(bytes: &[u8]) -> HashSet<String> {
    let hex = |byte: &u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    let mut found = HashSet::new();
    let mut at = 0;
    while at < bytes.len() {
        if !hex(&bytes[at]) {
            at += 1;
            continue;
        }
        let run = bytes[at..].iter().take_while(|byte| hex(byte)).count();
        if run == 64 {
            found.insert(String::from_utf8_lossy(&bytes[at..at + run]).into_owned());
        }
        at += run;
    }
    found
}

/// Whether a file name like `history.1234.tmp` or `<id>.1234.tmp` is a temporary file nobody is writing: one of this
/// process's (left by an earlier run that had its number), or of a process that is gone. Another running process's
/// is left alone.
fn stale_tmp(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".tmp") else {
        return false;
    };
    let Some(pid) = stem
        .rsplit('.')
        .next()
        .and_then(|pid| pid.parse::<u32>().ok())
    else {
        return false;
    };
    pid == std::process::id() || !Path::new("/proc").join(pid.to_string()).exists()
}

const INDEX_START: &[u8] = br#"{"version":1,"clips":["#;
const INDEX_END: &[u8] = b"]}";

impl History {
    /// Reads the history in `dir`. A folder that is not ours alone (see `check_dir`) is not read from or written to:
    /// the history starts empty and does not persist. A missing history starts empty; one that cannot be read or
    /// parsed is moved to `history.json.bad*` (so a bug or a full disk does not cost the copies). The image files such
    /// a set-aside index names are never swept, now or at any later start, for as long as it is there: delete the
    /// file to let them go. An image entry whose file is gone (or whose id is not a hash) is dropped.
    pub fn open(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let mut history = Self {
            dir,
            clips: Vec::new(),
            protected: HashSet::new(),
            frozen: false,
            paused: false,
        };
        match check_dir(&history.dir) {
            Ok(true) => history.paused = plain_file(&history.dir.join("paused")),
            Ok(false) => return history,
            Err(error) => {
                eprintln!("launcher: clipboard history is not kept: {error}");
                history.frozen = true;
                return history;
            }
        }
        // Temporary files an interrupted write left (see `stale_tmp`).
        if let Ok(files) = std::fs::read_dir(&history.dir) {
            for file in files.flatten() {
                let name = file.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("history.") && stale_tmp(&name) {
                    let _ = std::fs::remove_file(file.path());
                }
            }
        }
        let index = history.dir.join("history.json");
        match std::fs::read(&index) {
            Ok(bytes) => match serde_json::from_slice::<Stored>(&bytes) {
                Ok(stored) => history.clips = stored.clips,
                Err(error) => history.set_aside(&index, &error.to_string()),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => history.set_aside(&index, &error.to_string()),
        }
        history.protect_named_by_bad_indexes();
        let images = history.dir.join("images");
        history.clips.retain(|clip| match clip.content {
            Content::Image { .. } => is_hash(&clip.id) && plain_file(&images.join(&clip.id)),
            _ => true,
        });
        history
    }

    /// Moves an index that cannot be used out of the way, to `history.json.bad` (or, when there already is one, to
    /// `history.json.bad.<time>`, so no earlier one is lost). When it cannot be moved, nothing is written over it.
    fn set_aside(&mut self, index: &Path, why: &str) {
        let mut target = self.dir.join("history.json.bad");
        if target.exists() {
            target = self.dir.join(format!("history.json.bad.{}", now()));
        }
        eprintln!(
            "launcher: the clipboard history is unreadable ({why}); kept as {}",
            target.display()
        );
        self.frozen = std::fs::rename(index, target).is_err();
    }

    /// Reads the ids of image files out of every `history.json.bad*` in the folder: any 64 hex digits in a row. They
    /// are found in the raw bytes, so a damaged index still gives them up.
    fn protect_named_by_bad_indexes(&mut self) {
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for file in files.flatten() {
            let named = file
                .file_name()
                .to_string_lossy()
                .starts_with("history.json.bad");
            if !named || !plain_file(&file.path()) {
                continue;
            }
            // An index is at most a few MB; a bigger file is not read past this.
            let mut bytes = Vec::new();
            if let Ok(opened) = std::fs::File::open(file.path()) {
                let _ = opened.take(64 << 20).read_to_end(&mut bytes);
            }
            self.protected.extend(hash_ids(&bytes));
        }
    }

    /// The entries to show: pinned ones first, then the rest, each newest first, narrowed to those that have every
    /// word of `query` (case does not matter).
    pub fn view(&self, query: &str) -> Vec<&Clip> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let kept = |clip: &&Clip| clip.matches(&words);
        let pinned = self.clips.iter().filter(|clip| clip.pinned).filter(kept);
        let rest = self.clips.iter().filter(|clip| !clip.pinned).filter(kept);
        pinned.chain(rest).collect()
    }

    pub fn get(&self, id: &str) -> Option<&Clip> {
        self.clips.iter().find(|clip| clip.id == id)
    }

    /// Keeps a copy at the front, once however often it is copied (it stays pinned if it was). Returns its id, or
    /// `None` when it is left out: the history is paused, or the copy is empty, too big, an image that is not the type
    /// it says, or no `file://` address.
    pub fn add(&mut self, incoming: Incoming, at: u64) -> io::Result<Option<String>> {
        if self.paused {
            return Ok(None);
        }
        let (id, content, image) = match incoming {
            Incoming::Text(text) => {
                if text.trim().is_empty() || text.len() > MAX_BYTES {
                    return Ok(None);
                }
                (
                    sha256_hex(&[b"text:", text.as_bytes()].concat()),
                    Content::Text { text },
                    None,
                )
            }
            Incoming::Files(uris) => {
                if uris.is_empty() || uris.len() > MAX_FILES {
                    return Ok(None);
                }
                (
                    sha256_hex(&[b"files:", uris.join("\n").as_bytes()].concat()),
                    Content::Files { uris },
                    None,
                )
            }
            Incoming::Image { mime, data } => {
                if data.is_empty() || data.len() > MAX_IMAGE_BYTES || !image_matches(&mime, &data) {
                    return Ok(None);
                }
                (
                    sha256_hex(&data),
                    Content::Image {
                        mime,
                        bytes: data.len() as u64,
                    },
                    Some(data),
                )
            }
        };
        if let Some(data) = image {
            self.write_image(&id, &data)?;
        }
        let pinned = self
            .clips
            .iter()
            .position(|clip| clip.id == id)
            .is_some_and(|at| self.clips.remove(at).pinned);
        self.clips.insert(
            0,
            Clip {
                id: id.clone(),
                content,
                pinned,
                at,
            },
        );
        self.settle()?;
        Ok(self.get(&id).map(|_| id))
    }

    /// Pins or unpins an entry. A pin stays until it is unpinned, and its image with it. Fails when there are
    /// [`MAX_PINS`] pins already. An entry that is unpinned counts as copied `at` that time and goes to the front,
    /// so it is not the first thing the next copies push out. (Pins can't crowd out the caps: images in all stay
    /// under [`MAX_IMAGES_TOTAL`], and when pins alone fill the index, newer copies are the ones left out.)
    pub fn set_pinned(&mut self, id: &str, pinned: bool, at: u64) -> Result<(), String> {
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else {
            return Err("that copy is no longer in the history".to_owned());
        };
        if pinned && !self.clips[index].pinned {
            if self.clips.iter().filter(|clip| clip.pinned).count() >= MAX_PINS {
                return Err(format!("only {MAX_PINS} copies can be pinned"));
            }
            self.clips[index].pinned = true;
        } else if !pinned && self.clips[index].pinned {
            let mut clip = self.clips.remove(index);
            clip.pinned = false;
            clip.at = at;
            self.clips.insert(0, clip);
        }
        self.settle().map_err(|error| error.to_string())
    }

    /// Deletes the unpinned copies made [`MAX_AGE`] or more before `now`. Returns whether there was any.
    pub fn expire(&mut self, now: u64) -> io::Result<bool> {
        let before = self.clips.len();
        self.clips
            .retain(|clip| clip.pinned || now.saturating_sub(clip.at) < MAX_AGE);
        if self.clips.len() == before {
            return Ok(false);
        }
        self.settle().map(|()| true)
    }

    /// When the oldest unpinned copy is due to go (see [`History::expire`]), in seconds since the epoch.
    pub fn next_expiry(&self) -> Option<u64> {
        self.clips
            .iter()
            .filter(|clip| !clip.pinned)
            .map(|clip| clip.at.saturating_add(MAX_AGE))
            .min()
    }

    /// The clipboard was cleared of `id` at `now`: it is taken out when it is unpinned and was copied within
    /// [`CLEARED_WITHIN`]. Returns whether it went.
    pub fn forget_cleared(&mut self, id: &str, now: u64) -> io::Result<bool> {
        let fresh = self
            .get(id)
            .is_some_and(|clip| !clip.pinned && now.saturating_sub(clip.at) <= CLEARED_WITHIN);
        if !fresh {
            return Ok(false);
        }
        self.remove(id).map(|()| true)
    }

    /// Whether copies are left out for now.
    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Pauses the history or takes it up again. It holds at once; the error is only that it could not be saved for
    /// the next start.
    pub fn set_paused(&mut self, paused: bool) -> io::Result<()> {
        self.paused = paused;
        let marker = self.dir.join("paused");
        if !paused {
            return match std::fs::remove_file(&marker) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        if self.frozen {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the clipboard history is not kept",
            ));
        }
        secure_dir(&self.dir)?;
        write_private(&marker, b"")
    }

    /// Takes one entry out, pinned or not.
    pub fn remove(&mut self, id: &str) -> io::Result<()> {
        self.clips.retain(|clip| clip.id != id);
        self.settle()
    }

    /// Takes out every entry that is not pinned. Returns whether there was any.
    pub fn clear_unpinned(&mut self) -> io::Result<bool> {
        let before = self.clips.len();
        self.clips.retain(|clip| clip.pinned);
        if self.clips.len() == before {
            return Ok(false);
        }
        self.settle().map(|()| true)
    }

    /// The history as `org.autark.Clipboard1.List` answers it: a JSON array, pinned entries first and then the rest,
    /// each newest first. An entry is `{id, kind, text, image, files, pinned, at}`:
    ///
    /// - `kind` is `text`, `image` or `files`;
    /// - `text` is the copied text, cut to [`LIST_TEXT_CHARS`] characters (empty for the other kinds);
    /// - `image` is the path of an image's file, which only its owner can read (otherwise `null`);
    /// - `files` is the paths of copied files, no more than [`LIST_FILES`] of them (and `file_count` says how many);
    /// - `at` is seconds since the epoch.
    ///
    /// Nothing secret is in it: a flagged copy was never stored.
    pub fn listing(&self) -> String {
        let entries: Vec<serde_json::Value> = self
            .view("")
            .into_iter()
            .map(|clip| {
                let (kind, text, files, file_count) = match &clip.content {
                    Content::Text { text } => (
                        "text",
                        text.chars().take(LIST_TEXT_CHARS).collect::<String>(),
                        Vec::new(),
                        0,
                    ),
                    Content::Image { .. } => ("image", String::new(), Vec::new(), 0),
                    Content::Files { uris } => (
                        "files",
                        String::new(),
                        uris.iter()
                            .take(LIST_FILES)
                            .map(|uri| uri_path(uri))
                            .collect(),
                        uris.len(),
                    ),
                };
                serde_json::json!({
                    "id": clip.id,
                    "kind": kind,
                    "text": text,
                    "image": self.image_path(&clip.id),
                    "files": files,
                    "file_count": file_count,
                    "pinned": clip.pinned,
                    "at": clip.at,
                })
            })
            .collect();
        serde_json::Value::Array(entries).to_string()
    }

    /// An image entry's bytes.
    pub fn image(&self, id: &str) -> io::Result<Vec<u8>> {
        match self.get(id) {
            Some(Clip {
                content: Content::Image { .. },
                ..
            }) if is_hash(id) => std::fs::read(self.dir.join("images").join(id)),
            _ => Err(io::Error::new(io::ErrorKind::NotFound, "not an image copy")),
        }
    }

    /// The path of an image entry's file, for a thumbnail. The file is not read, only looked for.
    pub fn image_path(&self, id: &str) -> Option<PathBuf> {
        let path = self.dir.join("images").join(id);
        (is_hash(id)
            && matches!(
                self.get(id),
                Some(Clip {
                    content: Content::Image { .. },
                    ..
                })
            )
            && plain_file(&path))
        .then_some(path)
    }

    /// What the clipboard is given to paste `id`: pairs of type and data. A plain paste is text only (a file becomes
    /// its path; an image has no text and stays an image); otherwise a file is offered the way file managers do,
    /// and an image as its own type.
    pub fn served(&self, id: &str, plain: bool) -> Result<Vec<(String, Vec<u8>)>, String> {
        let clip = self
            .get(id)
            .ok_or("that copy is no longer in the history")?;
        let text = |text: String| -> Vec<(String, Vec<u8>)> {
            TEXT.iter()
                .map(|mime| ((*mime).to_owned(), text.clone().into_bytes()))
                .collect()
        };
        // An image has no plain form: a plain paste of one is the image, as it was copied.
        if plain && let Some(plain_text) = clip.plain_text() {
            return Ok(text(plain_text));
        }
        match &clip.content {
            Content::Text { text: body } => Ok(text(body.clone())),
            Content::Files { uris } => {
                let mut served = vec![
                    (
                        URI_LIST.to_owned(),
                        format!("{}\r\n", uris.join("\r\n")).into_bytes(),
                    ),
                    (
                        GNOME_FILES.to_owned(),
                        format!("copy\n{}", uris.join("\n")).into_bytes(),
                    ),
                ];
                served.extend(text(clip.plain_text().unwrap_or_default()));
                Ok(served)
            }
            Content::Image { mime, .. } => Ok(vec![(
                mime.clone(),
                self.image(id).map_err(|error| error.to_string())?,
            )]),
        }
    }

    /// Applies the caps, writes the index, and deletes the image files nothing refers to any more. The index is
    /// encoded once, entry by entry, and cut down by those sizes.
    fn settle(&mut self) -> io::Result<()> {
        let mut unpinned = 0;
        self.clips.retain(|clip| {
            clip.pinned || {
                unpinned += 1;
                unpinned <= KEEP
            }
        });
        let mut parts: Vec<Vec<u8>> = self
            .clips
            .iter()
            .map(|clip| serde_json::to_vec(clip).unwrap_or_default())
            .collect();
        let mut images: u64 = self.clips.iter().map(Clip::image_bytes).sum();
        let size = |parts: &[Vec<u8>]| {
            INDEX_START.len()
                + INDEX_END.len()
                + parts.iter().map(Vec::len).sum::<usize>()
                + parts.len().saturating_sub(1)
        };
        // Over a cap: the oldest unpinned copy goes, until it fits. A pin is never the one to go: whatever was added
        // fit beside the pins, because the unpinned copy added last is the first thing this drops.
        while images > MAX_IMAGES_TOTAL || size(&parts) > MAX_HISTORY_BYTES {
            let Some(oldest) = self.clips.iter().rposition(|clip| !clip.pinned) else {
                break;
            };
            images -= self.clips.remove(oldest).image_bytes();
            parts.remove(oldest);
        }
        let mut index = INDEX_START.to_vec();
        index.extend(parts.join(&b','));
        index.extend_from_slice(INDEX_END);
        self.save(&index)?;
        self.sweep();
        Ok(())
    }

    fn save(&self, index: &[u8]) -> io::Result<()> {
        if self.frozen {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the clipboard history is not kept (see the first message about it)",
            ));
        }
        secure_dir(&self.dir)?;
        write_private(&self.dir.join("history.json"), index)
    }

    fn write_image(&self, id: &str, data: &[u8]) -> io::Result<()> {
        if self.frozen {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the clipboard history is not kept",
            ));
        }
        let images = self.dir.join("images");
        secure_dir(&self.dir)?;
        secure_dir(&images)?;
        let path = images.join(id);
        if plain_file(&path) {
            return Ok(());
        }
        write_private(&path, data)
    }

    /// Deletes the files in `images/` that no entry names and no set-aside index names. Only a file named like a
    /// hash is touched, and nothing is deleted when the folder is not ours alone.
    fn sweep(&self) {
        let images = self.dir.join("images");
        if !check_dir(&images).unwrap_or(false) {
            return;
        }
        let kept: HashSet<&str> = self
            .clips
            .iter()
            .filter(|clip| matches!(clip.content, Content::Image { .. }))
            .map(|clip| clip.id.as_str())
            .collect();
        let Ok(files) = std::fs::read_dir(images) else {
            return;
        };
        for file in files.flatten() {
            let name = file.file_name();
            let name = name.to_string_lossy();
            // `.tmp` leftovers of an interrupted write go too (see `stale_tmp`).
            let named = kept.contains(name.as_ref()) || self.protected.contains(name.as_ref());
            if (is_hash(&name) && !named) || stale_tmp(&name) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

impl Clip {
    fn image_bytes(&self) -> u64 {
        match self.content {
            Content::Image { bytes, .. } => bytes,
            _ => 0,
        }
    }
}

/// Writes `data` to `path` at mode 0600 from the start (a temporary file renamed over it, so a crash leaves the old
/// one whole and nobody reads it with wider rights in between). The temporary file is named for this process.
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&temporary);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let written = file.write_all(data).and_then(|()| file.sync_all());
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    std::fs::rename(&temporary, path)
}

/// What the offers say they hold: their types, as they're announced.
type Types = Mutex<Vec<String>>;
type Offer = zwlr_data_control_offer_v1::ZwlrDataControlOfferV1;
type Toplevel = zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1;

#[derive(Default)]
struct State {
    seat: Option<wl_seat::WlSeat>,
    manager: Option<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1>,
    sender: Option<Handoff>,
    /// What `serve` offers, type by type, and whether it's been replaced.
    served: Arc<Vec<(String, Vec<u8>)>>,
    /// Counts the selections seen; a read for an earlier one is dropped (see `ingest`).
    generation: Arc<AtomicU64>,
    /// Set while the history is paused: a copy is not read at all.
    paused: Arc<AtomicBool>,
    cancelled: bool,
    /// The open windows, to tell an app that closed from one that cleared the clipboard.
    windows: Windows,
    /// Whether the compositor has said yet what is on the clipboard.
    seen: bool,
    /// Whether the selection was made in a password manager's window.
    private: Private,
    /// The number of a selection that emptied, until the main loop is told (see `State::tell_emptied`).
    emptied: Option<u64>,
}

impl State {
    /// Tells the main loop that the clipboard emptied, and what is known of why.
    fn tell_emptied(&mut self) {
        let Some(selection) = self.emptied.take() else {
            return;
        };
        let change = if !std::mem::replace(&mut self.seen, true) {
            Change::Vacant(selection)
        } else if self.windows.copier_open() {
            Change::Cleared(selection)
        } else if self.windows.copier_closed() {
            Change::Closed(selection)
        } else {
            Change::Gone(selection)
        };
        if let Some(sender) = &self.sender {
            sender.send(change);
        }
    }
}

/// Whether the selection is private (see [`PASSWORD_MANAGERS`]). While it is, there is also an empty file that says so
/// (see [`private_file`]): a launcher that starts finds the copy still there, but not which window it was made in. It
/// takes what is on the clipboard then for the same copy. If something else was copied while no launcher ran, that one
/// is left out for nothing, which is better than keeping a password.
///
/// A limit: a copy made while no launcher ran is private only if a password manager's window is open when one starts. If
/// that has closed by then, and another program holds the copy, it looks like any other.
#[derive(Default)]
struct Private {
    file: Option<PathBuf>,
    now: bool,
}

impl Private {
    /// As the launcher before this one left it.
    fn open(file: Option<PathBuf>) -> Self {
        let now = file
            .as_deref()
            .is_some_and(|file| std::fs::symlink_metadata(file).is_ok());
        Self { file, now }
    }

    /// There is another selection, or none.
    fn set(&mut self, private: bool) {
        if std::mem::replace(&mut self.now, private) == private {
            return;
        }
        let Some(file) = &self.file else {
            return;
        };
        let done = if private {
            write_runtime(file, b"")
        } else {
            std::fs::remove_file(file)
        };
        if let Err(error) = done {
            eprintln!("launcher: {}: {error}", file.display());
        }
    }
}

/// The open windows (wlr-foreign-toplevel), and what became of the one the latest copy was made in. Without that
/// protocol there are none, and only how soon after a copy the clipboard empties says whether it was cleared.
struct WindowList<K> {
    open: HashMap<K, Window>,
    /// The window that was active when the latest copy was made.
    copier: Option<K>,
    /// When that window closed.
    closed: Option<Instant>,
    /// When a password manager's window was last active, if none is.
    manager_left: Option<Instant>,
}

type Windows = WindowList<ObjectId>;

#[derive(Default)]
struct Window {
    app_id: String,
    active: bool,
}

impl Window {
    /// Whether it is a password manager's.
    fn manager(&self) -> bool {
        let app_id = self.app_id.to_lowercase();
        PASSWORD_MANAGERS.iter().any(|name| {
            app_id
                .match_indices(name)
                .any(|(at, _)| !app_id[..at].ends_with(char::is_alphanumeric))
        })
    }
}

impl<K> Default for WindowList<K> {
    fn default() -> Self {
        Self {
            open: HashMap::new(),
            copier: None,
            closed: None,
            manager_left: None,
        }
    }
}

impl<K: Clone + Eq + Hash> WindowList<K> {
    /// Something was copied: most likely in the active window. Returns whether that is a password manager's, or one was
    /// active just before.
    fn copied(&mut self) -> bool {
        self.closed = None;
        let active = self.open.iter().find(|(_, window)| window.active);
        self.copier = active.map(|(id, _)| id.clone());
        active.is_some_and(|(_, window)| window.manager())
            || self.manager_left.is_some_and(|at| at.elapsed() <= JUST_LEFT)
    }

    /// Whether a password manager's window is open, active or not.
    fn any_manager(&self) -> bool {
        self.open.values().any(Window::manager)
    }

    fn set_active(&mut self, id: K, active: bool) {
        let window = self.open.entry(id).or_default();
        if std::mem::replace(&mut window.active, active) && !active && window.manager() {
            self.manager_left = Some(Instant::now());
        }
    }

    fn close(&mut self, id: &K) {
        let window = self.open.remove(id);
        if window.is_some_and(|window| window.active && window.manager()) {
            self.manager_left = Some(Instant::now());
        }
        if self.copier.as_ref() == Some(id) {
            self.copier = None;
            self.closed = Some(Instant::now());
        }
    }

    /// Whether the window of the latest copy is known and still open.
    fn copier_open(&self) -> bool {
        self.copier.is_some()
    }

    /// Whether the window of the latest copy has just closed.
    fn copier_closed(&self) -> bool {
        self.closed.is_some_and(|at| at.elapsed() <= CLOSED_WITHIN)
    }
}

/// What the clipboard thread tells the main loop, in order. Each carries the number of the selection it is about
/// (see [`Held`]).
pub enum Change {
    /// A new selection: what was on the clipboard before is no longer.
    Started(u64),
    /// The same, made by the launcher itself.
    Offered(u64),
    /// What the selection holds, to keep.
    Copied(u64, Incoming),
    /// The selection is empty text: the clipboard was cleared that way (Bitwarden does).
    Emptied(u64),
    /// There is no selection: an app cleared the clipboard, or the app that held it closed; it is not known which.
    Gone(u64),
    /// There is no selection, and the window it was copied in is still open: the clipboard was cleared.
    Cleared(u64),
    /// There is no selection, and the window it was copied in has just closed.
    Closed(u64),
    /// There was no selection when the launcher started.
    Vacant(u64),
}

/// What the main loop is to do about a [`Change`].
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Keep this copy, then tell [`Held::kept`] its id.
    Keep(Incoming),
    /// The clipboard was cleared of this entry: forget it if it is fresh (see [`History::forget_cleared`]).
    Cleared(String),
    /// The clipboard was emptied while it held this entry: forget it if it is fresh, or else offer it again, since
    /// most likely the app it came from has closed.
    Gone(String),
    /// Offer this entry again: its app closed, or the launcher that was offering it was restarted.
    Restore(String),
    Nothing,
}

/// Which history entry is on the clipboard now, and which was before, so that a clearing knows what it cleared. A
/// secret, or anything not kept, is no entry: what was copied before it is never offered again in its place.
///
/// The id of an entry that the launcher itself offers is also kept in a file (see [`held_file`]) for as long as it is
/// on the clipboard. It goes from there when the launcher stops; the next one finds the clipboard empty and the id in
/// the file, and offers the entry again. What an app offers does not go with the launcher: if it is gone when the next
/// one starts, it was cleared or its app has closed, and there is no telling which. The file holds only the id: what it
/// stands for is in the history, where no secret is.
#[derive(Default)]
pub struct Held {
    file: Option<PathBuf>,
    /// The latest selection's number; what comes for an older one is dropped.
    selection: u64,
    /// Whether the launcher made it.
    own: bool,
    current: Option<String>,
    before: Option<String>,
}

impl Held {
    pub fn open(file: Option<PathBuf>) -> Self {
        Self {
            file,
            ..Self::default()
        }
    }

    /// Takes the entry off the clipboard.
    fn release(&mut self) -> Option<String> {
        if let Some(file) = &self.file
            && let Err(error) = std::fs::remove_file(file)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("launcher: {}: {error}", file.display());
        }
        self.current.take()
    }

    pub fn step(&mut self, change: Change) -> Step {
        match change {
            Change::Started(selection) | Change::Offered(selection) => {
                self.selection = selection;
                self.own = matches!(change, Change::Offered(_));
                self.before = self.release();
                Step::Nothing
            }
            Change::Copied(selection, incoming) if selection == self.selection => {
                Step::Keep(incoming)
            }
            Change::Emptied(selection) if selection == self.selection => {
                self.before.take().map_or(Step::Nothing, Step::Cleared)
            }
            Change::Gone(selection) => {
                self.selection = selection;
                self.before = None;
                self.release().map_or(Step::Nothing, Step::Gone)
            }
            Change::Cleared(selection) => {
                self.selection = selection;
                self.before = None;
                self.release().map_or(Step::Nothing, Step::Cleared)
            }
            Change::Closed(selection) => {
                self.selection = selection;
                self.before = None;
                self.release().map_or(Step::Nothing, Step::Restore)
            }
            Change::Vacant(selection) => {
                self.selection = selection;
                // The launcher was offering this when it stopped. What happened until this one started is not known: if
                // another app copied something and cleared it again meanwhile, this comes back all the same.
                let left = self
                    .file
                    .as_ref()
                    .and_then(|file| std::fs::read_to_string(file).ok())
                    .filter(|id| is_hash(id));
                self.release();
                left.map_or(Step::Nothing, Step::Restore)
            }
            _ => Step::Nothing,
        }
    }

    /// The latest selection was kept as `id`.
    pub fn kept(&mut self, id: String) {
        if self.own
            && let Some(file) = &self.file
            && let Err(error) = write_runtime(file, id.as_bytes())
        {
            eprintln!("launcher: {}: {error}", file.display());
        }
        self.current = Some(id);
    }
}

/// A file in `$XDG_RUNTIME_DIR/autark`, in memory and gone after logout.
fn runtime_file(name: &str) -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("autark").join(name))
}

/// Writes a [`runtime_file`], at mode 0600.
fn write_runtime(file: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_private(file, data)
}

/// Where [`Held`] keeps the id.
pub fn held_file() -> Option<PathBuf> {
    runtime_file("clipboard-held")
}

/// The file that is there while the selection is [`Private`].
fn private_file() -> Option<PathBuf> {
    runtime_file("clipboard-private")
}

/// What a thread has to hand over to the main loop, with a wake-up that is sent only when the main loop is not
/// already going to look: copies that arrive together are one batch.
pub struct Inbox<T> {
    queue: Mutex<Vec<T>>,
}

impl<T> Default for Inbox<T> {
    fn default() -> Self {
        Self {
            queue: Mutex::new(Vec::new()),
        }
    }
}

impl<T> Inbox<T> {
    /// Adds `item`; true when the queue was empty, so the main loop must be woken to take it.
    pub fn push(&self, item: T) -> bool {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push(item);
        queue.len() == 1
    }

    /// Everything waiting, oldest first.
    pub fn take(&self) -> Vec<T> {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *queue)
    }
}

/// Where the clipboard thread puts a change, and how it tells the main loop.
#[derive(Clone)]
struct Handoff {
    inbox: Arc<Inbox<Change>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Handoff {
    fn send(&self, change: Change) {
        if self.inbox.push(change) {
            (self.wake)();
        }
    }
}

/// A question about the selection, answered with its number and whether it was made in a password manager's window.
type Question = Box<dyn FnOnce(u64, bool) + Send>;

/// Asks the clipboard thread about the selection.
#[derive(Clone, Default)]
pub struct Selection(Arc<Mutex<Option<Watched>>>);

/// The clipboard thread's connection, and the queue its events come by.
type Watched = (Connection, QueueHandle<State>);

impl Selection {
    /// Has `answer` called from the clipboard thread, once that has heard of every selection made before this call: the
    /// question goes by way of the compositor, which answers in order. It is dropped uncalled if the clipboard is not
    /// watched.
    pub fn ask(&self, answer: impl FnOnce(u64, bool) + Send + 'static) {
        let watched = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((connection, handle)) = &*watched {
            let question: Question = Box::new(answer);
            connection
                .display()
                .sync(handle, Mutex::new(Some(question)));
            let _ = connection.flush();
        }
    }

    fn set(&self, watched: Option<Watched>) {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = watched;
    }
}

impl Dispatch<wl_callback::WlCallback, Mutex<Option<Question>>> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        question: &Mutex<Option<Question>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(answer) = question.lock().ok().and_then(|mut question| question.take()) {
            answer(state.generation.load(Ordering::SeqCst), state.private.now);
        }
    }
}

/// Watches the clipboard until the process ends; each change is put in the returned inbox, and `selection` can be
/// asked. A copy a password manager flags is not even read, nor is any while `paused` is set. `wake` is called (from
/// the thread that saw the change) when the inbox has something to take after being empty: the main loop takes it then,
/// and has no timer looking meanwhile.
pub fn watch_clips(
    paused: Arc<AtomicBool>,
    selection: Selection,
    wake: impl Fn() + Send + Sync + 'static,
) -> Arc<Inbox<Change>> {
    let inbox = Arc::new(Inbox::default());
    let handoff = Handoff {
        inbox: inbox.clone(),
        wake: Arc::new(wake),
    };
    std::thread::spawn(move || {
        let ended = run(handoff, paused, &selection);
        selection.set(None);
        if let Err(error) = ended {
            eprintln!("launcher: clipboard history is off: {error}");
        }
    });
    inbox
}

fn run(sender: Handoff, paused: Arc<AtomicBool>, selection: &Selection) -> Result<(), String> {
    let connection =
        Connection::connect_to_env().map_err(|error| format!("no Wayland display: {error}"))?;
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let mut state = State {
        sender: Some(sender),
        paused,
        private: Private::open(private_file()),
        ..State::default()
    };
    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("Wayland: {error}"))?;
    let seat = state.seat.clone().ok_or("the compositor has no seat")?;
    let manager = state
        .manager
        .clone()
        .ok_or("the compositor doesn't offer wlr-data-control")?;
    let _device = manager.get_data_device(&seat, &handle, ());
    selection.set(Some((connection.clone(), handle)));
    loop {
        queue
            .blocking_dispatch(&mut state)
            .map_err(|error| format!("Wayland: {error}"))?;
        if state.emptied.is_some() {
            // An app that closes loses its selection and its windows together, in either order: once the compositor has
            // answered this, both have been heard of.
            queue
                .roundtrip(&mut state)
                .map_err(|error| format!("Wayland: {error}"))?;
            for _ in 0..LOOKS {
                if state.emptied.is_none() || !state.windows.copier_open() {
                    break;
                }
                std::thread::sleep(LOOK_AGAIN);
                queue
                    .roundtrip(&mut state)
                    .map_err(|error| format!("Wayland: {error}"))?;
            }
            state.tell_emptied();
        }
        if state.cancelled {
            return Ok(());
        }
    }
}

/// Puts the history entry `id` on the clipboard: as it was copied, or as plain text when `plain` is set.
pub fn copy_clip(history: &History, id: &str, plain: bool) -> Result<(), String> {
    serve(history.served(id, plain)?)
}

/// Puts the entry `id` back on the clipboard, which has lost it (see [`KEPT_TYPE`]).
pub fn offer_again(history: &History, id: &str) -> Result<(), String> {
    let mut served = history.served(id, false)?;
    served.push((KEPT_TYPE.to_owned(), Vec::new()));
    serve(served)
}

/// Puts `text` on the clipboard, as text of every kind a paste may ask for.
pub fn copy_text(text: &str) -> Result<(), String> {
    serve(
        TEXT.iter()
            .map(|mime| ((*mime).to_owned(), text.as_bytes().to_vec()))
            .collect(),
    )
}

fn serve(mut served: Vec<(String, Vec<u8>)>) -> Result<(), String> {
    served.push((OWN_TYPE.to_owned(), Vec::new()));
    let connection =
        Connection::connect_to_env().map_err(|error| format!("no Wayland display: {error}"))?;
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let mut state = State {
        served: Arc::new(served),
        ..State::default()
    };
    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("Wayland: {error}"))?;
    let seat = state.seat.clone().ok_or("the compositor has no seat")?;
    let manager = state
        .manager
        .clone()
        .ok_or("the compositor doesn't offer wlr-data-control, so nothing can be copied")?;
    let source = manager.create_data_source(&handle, ());
    for (mime, _) in state.served.iter() {
        source.offer(mime.clone());
    }
    let device = manager.get_data_device(&seat, &handle, ());
    device.set_selection(Some(&source));
    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("Wayland: {error}"))?;
    std::thread::spawn(move || {
        while !state.cancelled {
            if queue.blocking_dispatch(&mut state).is_err() {
                break;
            }
        }
        source.destroy();
        device.destroy();
        drop(connection);
    });
    Ok(())
}

/// Writes what is served as `mime` to `fd`, the pipe of an app that pastes. Each paste has a thread of its own: a pipe
/// holds 64 KB, so writing a picture waits for the app to read it, and one that never does must not keep the others
/// from pasting. With [`MAX_PASTES`] under way, `fd` is closed and the app gets nothing.
fn answer(served: &Arc<Vec<(String, Vec<u8>)>>, mime: &str, fd: OwnedFd) {
    let Some(index) = served.iter().position(|(offered, _)| offered == mime) else {
        return;
    };
    // Every thread holds one, and the caller has its own.
    if Arc::strong_count(served) > MAX_PASTES {
        eprintln!("launcher: {MAX_PASTES} apps are pasting already; one more gets nothing");
        return;
    }
    let served = served.clone();
    let spawned = std::thread::Builder::new().spawn(move || {
        // An error is the app having closed its end, or not reading: there is no one to tell.
        let _ = write_within(fd, &served[index].1, STALLED);
    });
    if let Err(error) = spawned {
        eprintln!("launcher: a paste could not be written: {error}");
    }
}

/// How long an owner may be silent before a read is given up, and the most one read may take.
const IDLE: Duration = Duration::from_secs(2);
const TOTAL: Duration = Duration::from_secs(10);

/// Reads `reader` to its end, up to `limit` bytes, giving up when it is silent for `idle` or the read takes longer than
/// `total`: an owner that never answers must not hold the pipe and the thread for ever.
fn read_within<R: Read + AsFd>(
    reader: &mut R,
    limit: usize,
    idle: Duration,
    total: Duration,
) -> Result<Vec<u8>, String> {
    let start = Instant::now();
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 16 << 10];
    loop {
        let wait = idle.min(total.checked_sub(start.elapsed()).ok_or("timed out")?);
        let timeout = rustix::event::Timespec {
            tv_sec: wait.as_secs() as _,
            tv_nsec: wait.subsec_nanos() as _,
        };
        let ready = {
            let mut fds = [rustix::event::PollFd::new(
                &*reader,
                rustix::event::PollFlags::IN,
            )];
            match rustix::event::poll(&mut fds, Some(&timeout)) {
                Ok(ready) => ready,
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.to_string()),
            }
        };
        if ready == 0 {
            return Err("timed out".to_owned());
        }
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(bytes),
            Ok(read) => {
                bytes.extend_from_slice(&chunk[..read]);
                if bytes.len() > limit {
                    return Err("too big".to_owned());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Asks the owner of the clipboard for one type and reads it, up to `limit` bytes.
fn fetch(
    offer: &Offer,
    connection: &Connection,
    mime: &str,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let (mut reader, writer) = std::io::pipe().map_err(|error| error.to_string())?;
    offer.receive(mime.to_owned(), writer.as_fd());
    // The request has to reach the app that owns the clipboard before it can answer.
    connection.flush().map_err(|error| error.to_string())?;
    drop(writer);
    read_within(&mut reader, limit, IDLE, TOTAL)
}

/// Fetches one type of an offer, up to a limit of bytes.
pub type Fetcher<'a> = dyn FnMut(&str, usize) -> Result<Vec<u8>, String> + 'a;

/// What an offer comes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Keep(Incoming),
    /// Its text is empty and nothing else is there: the clipboard was cleared.
    Empty,
    /// A secret, nothing readable, or replaced meanwhile.
    Skip,
}

/// What to keep of an offer with these `types`, given a way to `fetch` a type (up to a limit of bytes). Nothing but the
/// password-manager hint is fetched until the offer has passed the marks, and nothing at all once `live` says the
/// selection has been replaced. Text that looks like a password is not kept, and nothing after it is tried.
pub fn decide(types: &[String], live: &dyn Fn() -> bool, fetch: &mut Fetcher) -> Outcome {
    if flagged(types) {
        return Outcome::Skip;
    }
    if let Some(hint) = hint_type(types) {
        let data = fetch(hint, HINT_BYTES);
        if hint_says_secret(&data) {
            return Outcome::Skip;
        }
    }
    let mut empty = false;
    for want in wants(types) {
        if !live() {
            return Outcome::Skip;
        }
        let incoming = match want {
            Want::Files(mime) => fetch(mime, MAX_BYTES)
                .ok()
                .and_then(|data| String::from_utf8(data).ok())
                .map(|data| parse_files(&data))
                .filter(|uris| !uris.is_empty())
                .map(Incoming::Files),
            Want::Text(mime) => match fetch(mime, MAX_BYTES)
                .ok()
                .and_then(|data| String::from_utf8(data).ok())
            {
                Some(text) if looks_like_password(&text) => return Outcome::Skip,
                Some(text) if text.trim().is_empty() => {
                    empty = true;
                    None
                }
                text => text.map(Incoming::Text),
            },
            Want::Image(mime) => fetch(mime, MAX_IMAGE_BYTES)
                .ok()
                .map(|data| Incoming::Image {
                    mime: mime.to_owned(),
                    data,
                }),
        };
        if let Some(incoming) = incoming {
            return Outcome::Keep(incoming);
        }
    }
    if empty { Outcome::Empty } else { Outcome::Skip }
}

/// Reads what an offer holds, on a thread of its own: the owner may be slow, or be this very process. `mine` is the
/// selection's number; when a newer one has come, what was read is dropped, so a slow owner cannot put an old copy
/// after a newer one.
fn ingest(
    offer: Offer,
    connection: Connection,
    types: Vec<String>,
    sender: Handoff,
    generation: Arc<AtomicU64>,
    mine: u64,
) {
    let live = || generation.load(Ordering::SeqCst) == mine;
    let read = decide(&types, &live, &mut |mime, limit| {
        fetch(&offer, &connection, mime, limit)
    });
    if live() {
        match read {
            Outcome::Keep(incoming) => sender.send(Change::Copied(mine, incoming)),
            Outcome::Empty => sender.send(Change::Emptied(mine)),
            Outcome::Skip => {}
        }
    }
    offer.destroy();
    let _ = connection.flush();
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_seat" if state.seat.is_none() => {
                state.seat = Some(registry.bind(name, version.min(1), handle, ()))
            }
            "zwlr_data_control_manager_v1" => {
                state.manager = Some(registry.bind(name, version.min(2), handle, ()))
            }
            // Only the watcher needs the windows, not a connection that serves a copy.
            "zwlr_foreign_toplevel_manager_v1" if state.sender.is_some() => {
                registry.bind::<zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, _, _>(
                    name,
                    version.min(3),
                    handle,
                    (),
                );
            }
            _ => {}
        }
    }
}

impl Dispatch<Offer, Types> for State {
    fn event(
        _: &mut Self,
        _: &Offer,
        event: zwlr_data_control_offer_v1::Event,
        types: &Types,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Ok(mut types) = types.lock()
        {
            types.push(mime_type);
        }
    }
}

impl Dispatch<zwlr_data_control_device_v1::ZwlrDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &(),
        connection: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::Selection { id: Some(offer) } => {
                state.tell_emptied();
                let first = !std::mem::replace(&mut state.seen, true);
                let types = offer
                    .data::<Types>()
                    .and_then(|types| types.lock().ok().map(|types| types.clone()))
                    .unwrap_or_default();
                let own = types.iter().any(|offered| offered == OWN_TYPE);
                // What the launcher offers is from the history, whatever window is active.
                // Which window the one that is there at the start was made in, nobody saw: any password manager's that
                // is open will do.
                let unseen = first && (state.private.now || state.windows.any_manager());
                let private = (state.windows.copied() || unseen) && !own;
                state.private.set(private);
                let generation = state.generation.clone();
                let mine = generation.fetch_add(1, Ordering::SeqCst) + 1;
                let started = if own {
                    Change::Offered(mine)
                } else {
                    Change::Started(mine)
                };
                match state.sender.clone() {
                    Some(sender) if private || state.paused.load(Ordering::SeqCst) => {
                        sender.send(started);
                        offer.destroy();
                    }
                    Some(sender) => {
                        sender.send(started);
                        let connection = connection.clone();
                        std::thread::spawn(move || {
                            ingest(offer, connection, types, sender, generation, mine)
                        });
                    }
                    None => offer.destroy(),
                }
            }
            // The clipboard was emptied: reads of the copy before it are out of date.
            zwlr_data_control_device_v1::Event::Selection { id: None } => {
                state.tell_emptied();
                state.private.set(false);
                state.emptied = Some(state.generation.fetch_add(1, Ordering::SeqCst) + 1);
            }
            // A primary-selection offer (what's selected, not copied) isn't history.
            zwlr_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                offer.destroy()
            }
            zwlr_data_control_device_v1::Event::Finished => state.cancelled = true,
            _ => {}
        }
    }

    event_created_child!(State, zwlr_data_control_device_v1::ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (Offer, Mutex::new(Vec::new())),
    ]);
}

impl Dispatch<zwlr_data_control_source_v1::ZwlrDataControlSourceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { mime_type, fd } => {
                answer(&state.served, &mime_type, fd);
            }
            zwlr_data_control_source_v1::Event::Cancelled => state.cancelled = true,
            _ => {}
        }
    }
}

impl Dispatch<zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state.windows.open.insert(toplevel.id(), Window::default());
        }
    }

    event_created_child!(State, zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (Toplevel, ()),
    ]);
}

impl Dispatch<Toplevel, ()> for State {
    fn event(
        state: &mut Self,
        toplevel: &Toplevel,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::{Event, State as Is};
        let id = toplevel.id();
        match event {
            Event::AppId { app_id } => state.windows.open.entry(id).or_default().app_id = app_id,
            Event::State { state: states } => {
                let active = states
                    .as_chunks::<4>()
                    .0
                    .contains(&(Is::Activated as u32).to_ne_bytes());
                state.windows.set_active(id, active);
            }
            Event::Closed => {
                state.windows.close(&id);
                toplevel.destroy();
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: zwlr_data_control_manager_v1::ZwlrDataControlManagerV1);

/// The first line of `text`, shortened to `max` characters, for a row's title.
pub fn title(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() > max {
        format!("{}…", line.chars().take(max).collect::<String>().trim_end())
    } else if text.trim().lines().count() > 1 {
        format!("{line} …")
    } else {
        line.to_owned()
    }
}

/// "just now", "5 min ago", "2 h ago", "3 d ago".
pub fn ago(seconds: u64) -> String {
    match seconds {
        0..=44 => "just now".to_owned(),
        45..=3599 => format!("{} min ago", seconds.div_ceil(60).max(1)),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_that_arrive_together_wake_the_main_loop_once() {
        let inbox: Inbox<&str> = Inbox::default();
        assert!(inbox.push("a"), "the first needs a wake-up");
        assert!(!inbox.push("b"), "the main loop is already going to look");
        assert!(!inbox.push("c"));
        assert_eq!(
            inbox.take(),
            vec!["a", "b", "c"],
            "oldest first, as a batch"
        );
        assert!(inbox.take().is_empty());
        assert!(inbox.push("d"), "an emptied inbox wakes again");
        assert_eq!(inbox.take(), vec!["d"]);
    }
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A folder of its own under the temporary one, removed afterwards.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "autark-clip-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn text(history: &mut History, text: &str, at: u64) -> String {
        history
            .add(Incoming::Text(text.to_owned()), at)
            .unwrap()
            .unwrap()
    }

    /// A PNG-looking file; `seed` makes it differ.
    fn png(seed: u8, len: usize) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
        data.resize(len, seed);
        data
    }

    fn image(history: &mut History, data: Vec<u8>, at: u64) -> Option<String> {
        history
            .add(
                Incoming::Image {
                    mime: "image/png".to_owned(),
                    data,
                },
                at,
            )
            .unwrap()
    }

    fn types(list: &[&str]) -> Vec<String> {
        list.iter().map(|mime| (*mime).to_owned()).collect()
    }

    fn image_files(dir: &Path) -> usize {
        std::fs::read_dir(dir.join("images")).map_or(0, |files| files.count())
    }

    #[test]
    fn list_is_json_with_pinned_first_and_no_secrets_to_leak() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let old = text(&mut history, "old note", 10);
        text(&mut history, "new note", 20);
        let picture = image(&mut history, png(1, 40), 15).unwrap();
        history
            .add(
                Incoming::Files(vec!["file:///home/a/My%20doc.txt".to_owned()]),
                30,
            )
            .unwrap();
        history.set_pinned(&old, true, 40).unwrap();
        let list: serde_json::Value = serde_json::from_str(&history.listing()).unwrap();
        let list = list.as_array().unwrap();
        let kinds: Vec<_> = list.iter().map(|e| e["kind"].as_str().unwrap()).collect();
        // Pinned first; then newest copy first (the file copy, the picture, "new note").
        assert_eq!(kinds, ["text", "files", "image", "text"]);
        assert_eq!(list[0]["id"], old);
        assert_eq!(list[0]["text"], "old note");
        assert_eq!(list[0]["pinned"], true);
        assert_eq!(list[0]["at"], 10);
        assert_eq!(list[1]["files"][0], "/home/a/My doc.txt");
        assert_eq!(list[1]["file_count"], 1);
        assert_eq!(list[3]["pinned"], false);
        assert_eq!(list[3]["text"], "new note");
        assert_eq!(list[2]["id"], picture);
        assert_eq!(list[2]["text"], "");
        assert_eq!(
            list[2]["image"],
            dir.0.join("images").join(&picture).to_str().unwrap()
        );
        assert!(list[0]["image"].is_null());
    }

    #[test]
    fn list_cuts_long_text() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        text(&mut history, &"é".repeat(LIST_TEXT_CHARS + 50), 1);
        let list: serde_json::Value = serde_json::from_str(&history.listing()).unwrap();
        assert_eq!(
            list[0]["text"].as_str().unwrap().chars().count(),
            LIST_TEXT_CHARS
        );
    }

    #[test]
    fn pin_delete_and_clear_change_the_history_file() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let a = text(&mut history, "a", 1);
        let b = text(&mut history, "b", 2);
        let c = text(&mut history, "c", 3);
        history.set_pinned(&a, true, 4).unwrap();
        history.remove(&b).unwrap();
        let reopened = History::open(&dir.0);
        assert!(reopened.get(&a).unwrap().pinned);
        assert!(reopened.get(&b).is_none());
        assert!(reopened.get(&c).is_some());
        assert!(history.clear_unpinned().unwrap());
        assert!(!history.clear_unpinned().unwrap());
        let reopened = History::open(&dir.0);
        assert!(reopened.get(&a).is_some());
        assert!(reopened.get(&c).is_none());
    }

    #[test]
    fn titles_are_one_short_line() {
        assert_eq!(title("hello", 20), "hello");
        assert_eq!(title("  first line\nsecond", 20), "first line …");
        assert_eq!(title("\n\n  real start\n", 20), "real start");
        assert_eq!(title("abcdefghij", 4), "abcd…");
    }

    #[test]
    fn times_read_plainly() {
        assert_eq!(ago(3), "just now");
        assert_eq!(ago(120), "2 min ago");
        assert_eq!(ago(7200), "2 h ago");
        assert_eq!(ago(200_000), "2 d ago");
    }

    #[test]
    fn sha256_matches_the_published_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn password_manager_copies_are_flagged() {
        // KeePassXC: the KDE hint type, and the data says "secret".
        let keepassxc = types(&["text/plain", "x-kde-passwordManagerHint"]);
        assert_eq!(hint_type(&keepassxc), Some("x-kde-passwordManagerHint"));
        assert!(hint_says_secret(&Ok(b"secret".to_vec())));
        assert!(hint_says_secret(&Ok(b"secret\n".to_vec())));
        // The name GTK-based copiers can announce.
        let gtk = types(&["text/plain", "text/x-kde-passwordManagerHint"]);
        assert_eq!(hint_type(&gtk), Some("text/x-kde-passwordManagerHint"));
        // Empty or not readable: kept out. Another value: not a secret mark.
        assert!(hint_says_secret(&Err("closed".to_owned())));
        assert!(!hint_says_secret(&Ok(b"public".to_vec())));
        assert!(hint_says_secret(&Ok(Vec::new())));
        // The nspasteboard marks (1Password, Bitwarden for macOS) and Autark's own.
        for mark in [
            "org.nspasteboard.ConcealedType",
            "org.nspasteboard.TransientType",
            "x-autark-secret",
        ] {
            assert!(flagged(&types(&["text/plain", mark])), "{mark}");
        }
        assert!(!flagged(&types(&["text/plain", "text/html"])));
        assert_eq!(hint_type(&types(&["text/plain"])), None);
    }

    #[test]
    fn files_then_text_then_images_are_tried() {
        let copied_files = types(&["text/plain", "text/uri-list"]);
        assert_eq!(
            wants(&copied_files),
            vec![Want::Files("text/uri-list"), Want::Text("text/plain")]
        );
        let cell = types(&["image/png", "text/plain;charset=utf-8", "UTF8_STRING"]);
        assert_eq!(
            wants(&cell),
            vec![
                Want::Text("text/plain;charset=utf-8"),
                Want::Image("image/png")
            ]
        );
        let picture = types(&["text/html", "image/jpeg", "image/png"]);
        assert_eq!(wants(&picture), vec![Want::Image("image/png")]);
        assert!(wants(&types(&["application/x-thing"])).is_empty());
    }

    #[test]
    fn file_addresses_are_read_from_both_list_formats() {
        let list = "# a comment\r\nfile:///home/a/one.txt\r\nhttps://example.org/x\r\nfile:///home/a/two%20b.txt\r\n";
        assert_eq!(
            parse_files(list),
            ["file:///home/a/one.txt", "file:///home/a/two%20b.txt"]
        );
        assert_eq!(
            parse_files("copy\nfile:///a\nfile:///b"),
            ["file:///a", "file:///b"]
        );
        assert!(parse_files("https://example.org").is_empty());
        let many: String = (0..MAX_FILES + 5)
            .map(|n| format!("file:///{n}\n"))
            .collect();
        assert_eq!(parse_files(&many).len(), MAX_FILES);
        assert_eq!(uri_path("file:///home/a/two%20b.txt"), "/home/a/two b.txt");
        assert_eq!(uri_path("file://host/x/y"), "/x/y");
    }

    #[test]
    fn text_is_kept_once_newest_first_and_survives_a_restart() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        text(&mut history, "one", 1);
        text(&mut history, "two", 2);
        let one = text(&mut history, "one", 3);
        let shown: Vec<_> = history
            .view("")
            .iter()
            .map(|clip| clip.id.clone())
            .collect();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0], one);
        assert_eq!(history.get(&one).unwrap().at, 3);

        let reopened = History::open(&dir.0);
        assert_eq!(reopened.view("").len(), 2);
        assert_eq!(
            reopened.view("")[0].content,
            Content::Text {
                text: "one".to_owned()
            }
        );
    }

    #[test]
    fn empty_and_oversized_text_is_left_out() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        for text in ["", "  \n\t", &"x".repeat(MAX_BYTES + 1)] {
            assert_eq!(
                history.add(Incoming::Text(text.to_owned()), 1).unwrap(),
                None
            );
        }
        assert!(history.view("").is_empty());
        assert!(!dir.0.join("history.json").exists());
    }

    #[test]
    fn only_the_newest_unpinned_copies_are_kept() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let first = text(&mut history, "first", 0);
        history.set_pinned(&first, true, 100).unwrap();
        for n in 1..=KEEP + 5 {
            text(&mut history, &format!("copy {n}"), n as u64);
        }
        let shown = history.view("");
        assert_eq!(shown.len(), KEEP + 1);
        // The pin stays, at the top, though it is the oldest.
        assert_eq!(shown[0].id, first);
        assert!(shown[0].pinned);
        assert!(history.get(&first).is_some());
        // The oldest unpinned copies are the ones gone.
        let has = |wanted: &str| {
            history
                .view("")
                .iter()
                .any(|clip| matches!(&clip.content, Content::Text { text } if text == wanted))
        };
        assert!(!has("copy 5") && has("copy 6") && has("copy 55"));
    }

    #[test]
    fn pins_come_first_and_can_be_undone() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let old = text(&mut history, "old", 1);
        let new = text(&mut history, "new", 2);
        assert_eq!(history.view("")[0].id, new);
        history.set_pinned(&old, true, 100).unwrap();
        assert_eq!(history.view("")[0].id, old);
        // Copying it again keeps the pin.
        text(&mut history, "old", 3);
        assert!(history.get(&old).unwrap().pinned);
        history.set_pinned(&old, false, 100).unwrap();
        assert_eq!(history.view("")[0].id, old);
        assert!(history.set_pinned("missing", true, 100).is_err());
        // A pin is written out too.
        history.set_pinned(&new, true, 100).unwrap();
        assert!(History::open(&dir.0).get(&new).unwrap().pinned);
    }

    #[test]
    fn only_so_many_copies_can_be_pinned() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        for n in 0..=MAX_PINS {
            let id = text(&mut history, &format!("pin {n}"), n as u64);
            let result = history.set_pinned(&id, true, 100);
            assert_eq!(result.is_err(), n == MAX_PINS, "{n}");
        }
    }

    #[test]
    fn search_wants_every_word_and_ignores_case() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        text(&mut history, "Meeting notes for Tuesday", 1);
        text(&mut history, "grocery list: milk", 2);
        history
            .add(
                Incoming::Files(vec!["file:///home/a/Tax%20Return.pdf".to_owned()]),
                3,
            )
            .unwrap();
        image(&mut history, png(1, 50), 4);
        assert_eq!(history.view("").len(), 4);
        assert_eq!(history.view("meeting TUESDAY").len(), 1);
        assert_eq!(history.view("meeting milk").len(), 0);
        assert_eq!(history.view("tax return").len(), 1);
        assert_eq!(history.view("image png").len(), 1);
        assert_eq!(history.view("nothing like it").len(), 0);
    }

    #[test]
    fn plain_paste_is_text_only() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let words = text(&mut history, "just words", 1);
        let files = history
            .add(
                Incoming::Files(vec![
                    "file:///home/a/one.txt".to_owned(),
                    "file:///home/a/two%20b.txt".to_owned(),
                ]),
                2,
            )
            .unwrap()
            .unwrap();
        let picture = image(&mut history, png(2, 40), 3).unwrap();

        let served = history.served(&words, true).unwrap();
        assert!(
            served
                .iter()
                .all(|(mime, data)| TEXT.contains(&mime.as_str()) && data == b"just words")
        );

        // Plain: paths as text and nothing else. As copied: the way a file manager offers them.
        let plain = history.served(&files, true).unwrap();
        assert!(plain.iter().all(|(mime, _)| TEXT.contains(&mime.as_str())));
        assert_eq!(plain[0].1, b"/home/a/one.txt\n/home/a/two b.txt");
        let full = history.served(&files, false).unwrap();
        let mimes: Vec<&str> = full.iter().map(|(mime, _)| mime.as_str()).collect();
        assert!(
            mimes.contains(&"text/uri-list") && mimes.contains(&"x-special/gnome-copied-files")
        );
        let list = &full
            .iter()
            .find(|(mime, _)| mime == "text/uri-list")
            .unwrap()
            .1;
        assert_eq!(
            list,
            b"file:///home/a/one.txt\r\nfile:///home/a/two%20b.txt\r\n"
        );

        // An image comes back as itself, and has no plain form: a plain paste of it is the image.
        let back = history.served(&picture, false).unwrap();
        assert_eq!(back, vec![("image/png".to_owned(), png(2, 40))]);
        assert_eq!(history.served(&picture, true).unwrap(), back);
        assert!(history.served("missing", false).is_err());
    }

    #[test]
    fn the_files_are_private() {
        let dir = Dir::new();
        let mut history = History::open(dir.0.join("autark/clipboard"));
        let id = image(&mut history, png(3, 64), 1).unwrap();
        text(&mut history, "secret-ish", 2);
        let base = dir.0.join("autark/clipboard");
        assert_eq!(mode(&base), 0o700);
        assert_eq!(mode(&base.join("images")), 0o700);
        assert_eq!(mode(&base.join("history.json")), 0o600);
        assert_eq!(mode(&base.join("images").join(&id)), 0o600);
        // No leftover temporary file.
        assert_eq!(image_files(&base), 1);
        let leftovers = |dir: &Path| {
            std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .filter(|file| file.file_name().to_string_lossy().ends_with(".tmp"))
                .count()
        };
        assert_eq!(leftovers(&base) + leftovers(&base.join("images")), 0);
    }

    #[test]
    fn a_loose_folder_of_ours_is_tightened_and_kept_in_use() {
        let dir = Dir::new();
        {
            let mut history = History::open(&dir.0);
            text(&mut history, "private", 1);
        }
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut history = History::open(&dir.0);
        assert_eq!(mode(&dir.0), 0o700);
        assert_eq!(history.view("").len(), 1);
        text(&mut history, "more", 2);
        assert_eq!(History::open(&dir.0).view("").len(), 2);
    }

    #[test]
    fn a_link_in_place_of_the_folder_is_refused() {
        let dir = Dir::new();
        let real = Dir::new();
        std::fs::create_dir_all(&real.0).unwrap();
        std::fs::set_permissions(&real.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir_all(dir.0.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&real.0, &dir.0).unwrap();
        let mut history = History::open(&dir.0);
        assert!(history.add(Incoming::Text("x".to_owned()), 1).is_err());
        assert!(!real.0.join("history.json").exists());
        let _ = std::fs::remove_file(&dir.0);
    }

    #[test]
    fn a_loose_images_folder_is_tightened_too() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        image(&mut history, png(1, 64), 1).unwrap();
        std::fs::set_permissions(dir.0.join("images"), std::fs::Permissions::from_mode(0o777))
            .unwrap();
        let second = image(&mut history, png(2, 64), 2).unwrap();
        assert_eq!(mode(&dir.0.join("images")), 0o700);
        assert!(dir.0.join("images").join(second).exists());
    }

    #[test]
    fn ids_are_found_in_raw_bytes() {
        let id = sha256_hex(b"x");
        let other = sha256_hex(b"y");
        let raw = format!("{{\"id\":\"{id}\" garbage {other}0 {} ", "a".repeat(63));
        // Runs of 65 and 63 are not ids.
        assert_eq!(hash_ids(raw.as_bytes()), HashSet::from([id]));
    }

    #[test]
    fn only_dead_or_own_temporary_files_are_stale() {
        assert!(stale_tmp(&format!("history.{}.tmp", std::process::id())));
        // The init process is alive and is not us.
        assert!(!stale_tmp("history.1.tmp"));
        // A process number that cannot exist.
        assert!(stale_tmp("history.4294967295.tmp"));
        assert!(!stale_tmp("history.json"));
        assert!(!stale_tmp("notes.tmp"));
    }

    #[test]
    fn images_named_by_a_set_aside_index_survive_every_later_start() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let pinned = image(&mut history, png(1, 60), 1).unwrap();
        history.set_pinned(&pinned, true, 1).unwrap();
        let plain = image(&mut history, png(2, 60), 2).unwrap();
        let on_disk = |id: &str| dir.0.join("images").join(id).exists();
        // Damage the index: it can no longer be parsed.
        let index = std::fs::read_to_string(dir.0.join("history.json")).unwrap();
        std::fs::write(
            dir.0.join("history.json"),
            index.replace("\"pinned\":", "\"pinned\"::"),
        )
        .unwrap();
        // Start 1: the index is set aside and a copy is made.
        let mut history = History::open(&dir.0);
        assert!(history.view("").is_empty());
        text(&mut history, "new", 3);
        assert!(on_disk(&pinned) && on_disk(&plain));
        // Start 2, with nothing wrong now: writes must not sweep them, pinned or not.
        let mut history = History::open(&dir.0);
        text(&mut history, "newer", 4);
        text(&mut history, "newest", 5);
        let mut history = History::open(&dir.0);
        let front = history.view("")[0].id.clone();
        history.remove(&front).unwrap();
        assert!(on_disk(&pinned) && on_disk(&plain));
        // A stray that no index names does go.
        let stray = dir.0.join("images").join(sha256_hex(b"stray"));
        std::fs::write(&stray, b"x").unwrap();
        text(&mut history, "once more", 6);
        assert!(!stray.exists());
        // A second damaged index does not cost the first one's names.
        let other = image(&mut history, png(3, 60), 7).unwrap();
        let index = std::fs::read_to_string(dir.0.join("history.json")).unwrap();
        std::fs::write(dir.0.join("history.json"), format!("{index} trailing junk")).unwrap();
        let mut history = History::open(&dir.0);
        text(&mut history, "again", 8);
        let mut history = History::open(&dir.0);
        text(&mut history, "and again", 9);
        assert!(on_disk(&pinned) && on_disk(&plain) && on_disk(&other));
        // Deleting the set-aside files lets them go.
        for file in std::fs::read_dir(&dir.0).unwrap().flatten() {
            if file
                .file_name()
                .to_string_lossy()
                .starts_with("history.json.bad")
            {
                std::fs::remove_file(file.path()).unwrap();
            }
        }
        let mut history = History::open(&dir.0);
        text(&mut history, "last", 10);
        assert!(!on_disk(&pinned) && !on_disk(&plain) && !on_disk(&other));
    }

    #[test]
    fn images_are_stored_by_hash_and_checked() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let data = png(4, 100);
        let id = image(&mut history, data.clone(), 1).unwrap();
        assert_eq!(id, sha256_hex(&data));
        assert_eq!(std::fs::read(dir.0.join("images").join(&id)).unwrap(), data);
        assert_eq!(history.image(&id).unwrap(), data);
        assert!(history.image_path(&id).is_some());
        // The same picture is one entry and one file.
        assert_eq!(image(&mut history, data, 2).unwrap(), id);
        assert_eq!(history.view("").len(), 1);
        assert_eq!(image_files(&dir.0), 1);
        // Not what it says it is, empty, or too big: left out, and no file written.
        let lie = Incoming::Image {
            mime: "image/png".to_owned(),
            data: b"MZ not a png".to_vec(),
        };
        assert_eq!(history.add(lie, 3).unwrap(), None);
        assert_eq!(image(&mut history, Vec::new(), 3), None);
        assert_eq!(image(&mut history, png(5, MAX_IMAGE_BYTES + 1), 3), None);
        let odd = Incoming::Image {
            mime: "image/tiff".to_owned(),
            data: png(5, 20),
        };
        assert_eq!(history.add(odd, 3).unwrap(), None);
        assert_eq!(image_files(&dir.0), 1);
        assert!(image(&mut history, png(6, MAX_IMAGE_BYTES), 4).is_some());
    }

    #[test]
    fn an_image_file_goes_when_its_entry_does() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let first = image(&mut history, png(1, 80), 1).unwrap();
        assert_eq!(image_files(&dir.0), 1);
        // Pushed out by newer copies.
        for n in 0..KEEP {
            text(&mut history, &format!("t{n}"), 2 + n as u64);
        }
        assert!(history.get(&first).is_none());
        assert_eq!(image_files(&dir.0), 0);
        // Removed by hand.
        let second = image(&mut history, png(2, 80), 100).unwrap();
        assert_eq!(image_files(&dir.0), 1);
        history.remove(&second).unwrap();
        assert_eq!(image_files(&dir.0), 0);
        assert!(history.image(&second).is_err());
    }

    #[test]
    fn a_pinned_image_stays_and_strays_are_swept() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let keep = image(&mut history, png(1, 80), 1).unwrap();
        history.set_pinned(&keep, true, 100).unwrap();
        for n in 0..KEEP + 2 {
            text(&mut history, &format!("t{n}"), 2 + n as u64);
        }
        assert!(history.image(&keep).is_ok());
        // A file nothing names goes at the next change; something not named like a hash is left alone.
        let stray = dir.0.join("images").join(sha256_hex(b"stray"));
        std::fs::write(&stray, b"x").unwrap();
        std::fs::write(dir.0.join("images/notes.txt"), b"x").unwrap();
        text(&mut history, "next", 999);
        assert!(!stray.exists());
        assert!(dir.0.join("images/notes.txt").exists());
        assert!(history.image(&keep).is_ok());
    }

    #[test]
    fn images_stay_under_their_total_cap() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let each = MAX_IMAGE_BYTES;
        let count = (MAX_IMAGES_TOTAL as usize / each) + 3;
        let ids: Vec<String> = (0..count)
            .map(|n| image(&mut history, png(n as u8 + 1, each), n as u64).unwrap())
            .collect();
        let total: u64 = history.view("").iter().map(|clip| clip.image_bytes()).sum();
        assert!(total <= MAX_IMAGES_TOTAL);
        // The oldest went, the newest stayed.
        assert!(history.get(&ids[0]).is_none());
        assert!(history.get(ids.last().unwrap()).is_some());
        assert_eq!(image_files(&dir.0), history.view("").len());
    }

    #[test]
    fn pinned_images_cannot_pass_the_cap_either() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let fits = MAX_IMAGES_TOTAL as usize / MAX_IMAGE_BYTES;
        for n in 0..fits {
            let id = image(&mut history, png(n as u8 + 1, MAX_IMAGE_BYTES), n as u64).unwrap();
            history.set_pinned(&id, true, 100).unwrap();
        }
        // Room for no more: a new picture is left out rather than a pin dropped.
        assert_eq!(image(&mut history, png(99, MAX_IMAGE_BYTES), 100), None);
        assert_eq!(history.view("").len(), fits);
        assert_eq!(image_files(&dir.0), fits);
        // Text still goes in.
        assert!(
            history
                .add(Incoming::Text("hi".to_owned()), 101)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn the_index_stays_under_its_size_cap() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        // 50 long texts are ~5 MB: more than the index may be.
        for n in 0..KEEP {
            text(
                &mut history,
                &format!("{n:02}{}", "y".repeat(MAX_BYTES - 2)),
                n as u64,
            );
        }
        let size = std::fs::metadata(dir.0.join("history.json")).unwrap().len() as usize;
        assert!(size <= MAX_HISTORY_BYTES, "{size}");
        assert!(history.view("").len() < KEEP);
        // The newest survive.
        assert_eq!(history.view("")[0].at, (KEEP - 1) as u64);
    }

    #[test]
    fn pins_fill_the_index_before_they_are_dropped() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        // Control characters take six bytes each in JSON, so only a few such texts fit the index.
        let mut pinned = 0;
        for n in 0..MAX_PINS {
            let body = format!("{n}{}", "\u{1}".repeat(MAX_BYTES - 2));
            match history.add(Incoming::Text(body), n as u64).unwrap() {
                Some(id) => {
                    history.set_pinned(&id, true, 100).unwrap();
                    pinned += 1;
                }
                None => break,
            }
        }
        // The one that did not fit is the one left out; no pin was lost, and the file is under its cap.
        assert!(pinned > 0 && pinned < MAX_PINS);
        assert_eq!(history.view("").len(), pinned);
        let size = std::fs::metadata(dir.0.join("history.json")).unwrap().len() as usize;
        assert!(size <= MAX_HISTORY_BYTES, "{size}");
    }

    #[test]
    fn a_lost_image_is_dropped_and_an_id_that_is_not_a_hash_never_becomes_a_path() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let id = image(&mut history, png(1, 60), 1).unwrap();
        text(&mut history, "kept", 2);
        std::fs::remove_file(dir.0.join("images").join(&id)).unwrap();
        assert_eq!(History::open(&dir.0).view("").len(), 1);
        let bad = r#"{"version":1,"clips":[{"id":"../../etc/passwd","content":{"kind":"image","mime":"image/png","bytes":1},"pinned":false,"at":1}]}"#;
        std::fs::write(dir.0.join("history.json"), bad).unwrap();
        assert!(History::open(&dir.0).view("").is_empty());
    }

    #[test]
    fn an_index_that_cannot_be_parsed_is_set_aside_and_its_images_are_kept() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let picture = image(&mut history, png(1, 60), 1).unwrap();
        // The real index, cut short: no longer JSON, but it still names the image.
        let index = std::fs::read(dir.0.join("history.json")).unwrap();
        let cut = &index[..index.len() - 3];
        std::fs::write(dir.0.join("history.json"), cut).unwrap();
        let mut history = History::open(&dir.0);
        assert!(history.view("").is_empty());
        assert_eq!(std::fs::read(dir.0.join("history.json.bad")).unwrap(), cut);
        assert!(!dir.0.join("history.json").exists());
        // New copies work, and the image the lost index named is not swept.
        text(&mut history, "new", 2);
        assert!(dir.0.join("images").join(&picture).exists());
        assert!(dir.0.join("history.json.bad").exists());
    }

    #[test]
    fn an_index_that_cannot_be_read_is_set_aside_too_but_a_missing_one_is_just_empty() {
        let dir = Dir::new();
        assert!(History::open(&dir.0).view("").is_empty());
        assert!(!dir.0.join("history.json.bad").exists());
        // A folder where the file should be: reading it fails with something other than NotFound.
        std::fs::create_dir_all(dir.0.join("history.json")).unwrap();
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let history = History::open(&dir.0);
        assert!(history.view("").is_empty());
        assert!(dir.0.join("history.json.bad").is_dir());
    }

    #[test]
    fn unpinning_an_old_pin_keeps_it_and_puts_it_in_front() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let old = text(&mut history, "old pin", 1);
        history.set_pinned(&old, true, 1).unwrap();
        // A full history of newer copies behind it.
        for n in 0..KEEP {
            text(&mut history, &format!("t{n}"), 10 + n as u64);
        }
        assert_eq!(history.view("").len(), KEEP + 1);
        history.set_pinned(&old, false, 500).unwrap();
        let shown = history.view("");
        assert_eq!(shown[0].id, old);
        assert!(!shown[0].pinned);
        assert_eq!(shown[0].at, 500);
        // It is the newest unpinned copy now, so the oldest of the others made room for it.
        assert_eq!(shown.len(), KEEP);
        assert!(history.get(&old).is_some());
        // And it survives a restart.
        assert!(History::open(&dir.0).get(&old).is_some());
    }

    #[test]
    fn a_thumbnail_path_does_not_read_the_file() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let id = image(&mut history, png(1, 60), 1).unwrap();
        let file = dir.0.join("images").join(&id);
        // Not readable at all, yet it is there.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(history.image_path(&id), Some(file.clone()));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        // A link in its place is not a file; a text entry or an unknown id has no image path.
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", &file).unwrap();
        assert_eq!(history.image_path(&id), None);
        let words = text(&mut history, "words", 2);
        assert_eq!(history.image_path(&words), None);
        assert_eq!(history.image_path("../x"), None);
    }

    fn live() -> bool {
        true
    }

    /// Runs `decide` over a fake owner holding `held`, and says which types were asked for.
    fn ask(offered: &[&str], held: &[(&str, &[u8])]) -> (Option<Incoming>, Vec<String>) {
        let asked = std::cell::RefCell::new(Vec::new());
        let read = decide(&types(offered), &live, &mut |mime, _limit| {
            asked.borrow_mut().push(mime.to_owned());
            held.iter()
                .find(|(held, _)| *held == mime)
                .map(|(_, data)| data.to_vec())
                .ok_or_else(|| "gone".to_owned())
        });
        (kept(read), asked.into_inner())
    }

    fn kept(read: Outcome) -> Option<Incoming> {
        match read {
            Outcome::Keep(incoming) => Some(incoming),
            _ => None,
        }
    }

    fn text_of(incoming: Option<Incoming>) -> Option<String> {
        match incoming {
            Some(Incoming::Text(text)) => Some(text),
            _ => None,
        }
    }

    #[test]
    fn a_marked_copy_is_never_fetched() {
        let held: &[(&str, &[u8])] = &[
            ("text/plain", b"hunter2"),
            ("org.nspasteboard.ConcealedType", b"x"),
        ];
        let (incoming, asked) = ask(&["text/plain", "org.nspasteboard.ConcealedType"], held);
        assert!(incoming.is_none());
        assert!(asked.is_empty(), "{asked:?}");
    }

    #[test]
    fn a_hinted_copy_has_only_its_hint_fetched() {
        for (hint, held) in [
            (&b"secret"[..], true),
            (&b""[..], true),
            (&b"SECRET\n"[..], true),
            (&b"public"[..], false),
        ] {
            let all: &[(&str, &[u8])] = &[
                ("text/plain", b"hunter2"),
                ("x-kde-passwordManagerHint", hint),
            ];
            let (incoming, asked) = ask(&["text/plain", "x-kde-passwordManagerHint"], all);
            if held {
                assert!(incoming.is_none());
                assert_eq!(asked, ["x-kde-passwordManagerHint"], "{hint:?}");
            } else {
                assert_eq!(text_of(incoming).as_deref(), Some("hunter2"));
                assert_eq!(asked, ["x-kde-passwordManagerHint", "text/plain"]);
            }
        }
        // A hint that cannot be fetched at all.
        let (incoming, asked) = ask(
            &["text/plain", "x-kde-passwordManagerHint"],
            &[("text/plain", b"hunter2")],
        );
        assert!(incoming.is_none());
        assert_eq!(asked, ["x-kde-passwordManagerHint"]);
    }

    #[test]
    fn an_unmarked_copy_is_read_in_order_and_failures_fall_through() {
        // Files that are not file:// addresses fall back to the text.
        let (incoming, asked) = ask(
            &["text/uri-list", "text/plain"],
            &[
                ("text/uri-list", b"https://example.org\r\n"),
                ("text/plain", b"https://example.org"),
            ],
        );
        assert_eq!(text_of(incoming).as_deref(), Some("https://example.org"));
        assert_eq!(asked, ["text/uri-list", "text/plain"]);
        let (incoming, _) = ask(&["text/uri-list"], &[("text/uri-list", b"file:///a/b\r\n")]);
        assert!(matches!(incoming, Some(Incoming::Files(files)) if files == ["file:///a/b"]));
        // A text too big to fetch (the fetch fails) leaves the picture offered with it.
        let (incoming, asked) = ask(&["text/plain", "image/png"], &[("image/png", &png(1, 30))]);
        assert!(matches!(incoming, Some(Incoming::Image { .. })));
        assert_eq!(asked, ["text/plain", "image/png"]);
        assert!(ask(&["application/x-thing"], &[]).0.is_none());
    }

    fn on_disk(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("history.json")).unwrap_or_default()
    }

    #[test]
    fn unpinned_copies_older_than_the_age_limit_are_deleted_from_disk() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let old = text(&mut history, "old note", 100);
        let picture = image(&mut history, png(3, 40), 100).unwrap();
        let pin = text(&mut history, "kept for good", 100);
        history.set_pinned(&pin, true, 100).unwrap();
        let fresh = text(&mut history, "fresh note", 3000);
        assert_eq!(history.next_expiry(), Some(100 + MAX_AGE));
        assert!(!history.expire(100 + MAX_AGE - 1).unwrap(), "not yet");
        assert!(history.expire(100 + MAX_AGE).unwrap());
        assert!(history.get(&old).is_none());
        assert!(history.get(&picture).is_none());
        assert!(history.get(&pin).is_some(), "a pin has no age limit");
        assert!(history.get(&fresh).is_some());
        assert!(!on_disk(&dir.0).contains("old note"));
        assert_eq!(image_files(&dir.0), 0, "the picture's file went too");
        assert_eq!(History::open(&dir.0).view("").len(), 2);
        assert_eq!(history.next_expiry(), Some(3000 + MAX_AGE));
    }

    /// Feeds `changes` to a `Held` as the launcher does, keeping copies at `at`; returns the steps left to act on.
    fn follow(held: &mut Held, history: &mut History, changes: Vec<Change>, at: u64) -> Vec<Step> {
        let mut steps = Vec::new();
        for change in changes {
            match held.step(change) {
                Step::Keep(copy) => {
                    if let Some(id) = history.add(copy, at).unwrap() {
                        held.kept(id);
                    }
                }
                Step::Nothing => {}
                step => steps.push(step),
            }
        }
        steps
    }

    #[test]
    fn a_password_manager_copy_is_gone_from_disk_soon_after_it_clears_the_clipboard() {
        // Bitwarden on Linux marks nothing and clears by copying empty text; a passphrase passes the password rule.
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let mut held = Held::default();
        let secret = "correct horse battery staple";
        let changes = vec![
            Change::Started(1),
            Change::Copied(1, Incoming::Text(secret.to_owned())),
        ];
        assert!(follow(&mut held, &mut history, changes, 1000).is_empty());
        assert!(on_disk(&dir.0).contains(secret));
        let steps = follow(
            &mut held,
            &mut history,
            vec![Change::Started(2), Change::Emptied(2)],
            1030,
        );
        let [Step::Cleared(id)] = &steps[..] else {
            panic!("{steps:?}")
        };
        assert!(history.forget_cleared(id, 1030).unwrap());
        assert!(!on_disk(&dir.0).contains(secret));

        // KeePassXC on Wayland leaves no selection at all: the copy held then goes the same way.
        let note = text(&mut history, "a note", 2000);
        held.kept(note.clone());
        assert_eq!(
            follow(&mut held, &mut history, vec![Change::Gone(3)], 2000),
            [Step::Gone(note.clone())]
        );
        assert!(
            history
                .forget_cleared(&note, 2000 + CLEARED_WITHIN)
                .unwrap()
        );

        // Cleared later, or pinned, it stays.
        let late = text(&mut history, "late", 3000);
        assert!(
            !history
                .forget_cleared(&late, 3000 + CLEARED_WITHIN + 1)
                .unwrap()
        );
        let pinned = text(&mut history, "pinned", 3000);
        history.set_pinned(&pinned, true, 3000).unwrap();
        assert!(!history.forget_cleared(&pinned, 3000).unwrap());
        // Never cleared: the age limit takes it.
        history.expire(3000 + MAX_AGE).unwrap();
        assert!(!on_disk(&dir.0).contains("late"));
    }

    #[test]
    fn when_the_clipboard_empties_only_the_copy_it_held_is_offered_again() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let mut held = Held::default();
        let changes = vec![
            Change::Started(1),
            Change::Copied(1, Incoming::Text("from an app".to_owned())),
            Change::Gone(2),
        ];
        let steps = follow(&mut held, &mut history, changes, 10);
        let id = history.view("")[0].id.clone();
        assert_eq!(steps, [Step::Gone(id)]);
        // A secret was copied after it (so nothing was kept): the app closing offers nothing, least of all the copy
        // before the secret.
        let changes = vec![
            Change::Started(3),
            Change::Copied(3, Incoming::Text("kept".to_owned())),
            Change::Started(4),
            Change::Gone(5),
        ];
        assert!(follow(&mut held, &mut history, changes, 20).is_empty());
        // A read that comes after its selection was replaced is dropped.
        let changes = vec![
            Change::Started(6),
            Change::Started(7),
            Change::Copied(6, Incoming::Text("stale".to_owned())),
            Change::Emptied(6),
            Change::Gone(8),
        ];
        assert!(follow(&mut held, &mut history, changes, 30).is_empty());
        assert!(history.view("stale").is_empty());
    }

    #[test]
    fn a_copy_whose_app_closed_is_offered_again_however_fresh() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let mut held = Held::default();
        let changes = vec![
            Change::Started(1),
            Change::Copied(1, Incoming::Text("from an app".to_owned())),
            Change::Closed(2),
        ];
        let steps = follow(&mut held, &mut history, changes, 10);
        assert_eq!(steps, [Step::Restore(history.view("")[0].id.clone())]);
        // Nothing kept of the latest copy (a secret, say): nothing to offer.
        let changes = vec![Change::Started(3), Change::Closed(4)];
        assert!(follow(&mut held, &mut history, changes, 20).is_empty());
    }

    #[test]
    fn a_restarted_launcher_offers_what_was_on_the_clipboard_and_nothing_else() {
        let dir = Dir::new();
        let mut history = History::open(dir.0.join("history"));
        let file = dir.0.join("run/clipboard-held");
        let copied = |held: &mut Held, history: &mut History, selection, text: &str| {
            let changes = vec![
                Change::Offered(selection),
                Change::Copied(selection, Incoming::Text(text.to_owned())),
            ];
            assert!(follow(held, history, changes, 10).is_empty());
        };
        let restarted = |history: &mut History| {
            let mut held = Held::open(Some(file.clone()));
            follow(&mut held, history, vec![Change::Vacant(1)], 20)
        };

        let mut held = Held::open(Some(file.clone()));
        copied(&mut held, &mut history, 1, "a note");
        assert_eq!(mode(&file), 0o600);
        let id = history.view("")[0].id.clone();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), id, "only the id");
        assert_eq!(restarted(&mut history), [Step::Restore(id)]);
        assert!(restarted(&mut history).is_empty(), "it is offered once");

        // A secret came after it: the copy before it is not brought back.
        copied(&mut held, &mut history, 2, "a note");
        follow(&mut held, &mut history, vec![Change::Started(3)], 10);
        assert!(restarted(&mut history).is_empty());
        // The clipboard was cleared.
        copied(&mut held, &mut history, 4, "a note");
        follow(&mut held, &mut history, vec![Change::Gone(5)], 10);
        assert!(restarted(&mut history).is_empty());
        // An app's copy does not go with the launcher: gone at the next start, it was cleared or its app closed.
        let changes = vec![
            Change::Started(6),
            Change::Copied(6, Incoming::Text("a note".to_owned())),
        ];
        follow(&mut held, &mut history, changes, 10);
        assert!(restarted(&mut history).is_empty());
        // Something else in the file is no id.
        std::fs::write(&file, "../../secret").unwrap();
        assert!(restarted(&mut history).is_empty());
    }

    #[test]
    fn an_app_that_closed_is_told_from_one_that_cleared_the_clipboard() {
        let window = |app_id: &str, active| Window {
            app_id: app_id.to_owned(),
            active,
        };
        let with = |app_id: &str| {
            let mut windows = WindowList::default();
            windows.open.insert(1, window("foot", false));
            windows.open.insert(2, window(app_id, true));
            windows.copied();
            windows
        };
        let mut windows = with("org.gnome.TextEditor");
        assert!(windows.copier_open() && !windows.copier_closed());
        windows.close(&1);
        assert!(!windows.copier_closed(), "another window closed");
        windows.close(&2);
        assert!(windows.copier_closed());
        assert!(!windows.copier_open());
        windows.copied();
        assert!(!windows.copier_closed(), "that was the copy before");
        assert!(!windows.copier_open(), "no window was active");

        let mut windows = with("org.gnome.TextEditor");
        windows.close(&2);
        *windows.closed.as_mut().unwrap() -= CLOSED_WITHIN;
        assert!(!windows.copier_closed(), "long before the clipboard emptied");
    }

    #[test]
    fn a_copy_made_in_a_password_managers_window_is_private() {
        let copied_in = |app_id: &str| {
            let mut windows = WindowList::default();
            for (id, app_id, active) in [(1, "Bitwarden", false), (2, app_id, true)] {
                let app_id = app_id.to_owned();
                windows.open.insert(id, Window { app_id, active });
            }
            windows.copied()
        };
        assert!(!WindowList::<u32>::default().any_manager());
        for other in ["foot", "org.gnome.Bookkeeper", "timekeeper"] {
            assert!(!copied_in(other), "{other}, with one open but not active");
        }
        for manager in [
            "Bitwarden",
            "org.keepassxc.KeePassXC",
            "1Password",
            "org.gnome.seahorse.Application",
            "Keeper Password Manager",
            "me.proton.Pass",
            "keepersecurity",
        ] {
            assert!(copied_in(manager), "{manager}");
        }
    }

    #[test]
    fn a_restarted_launcher_knows_that_the_selection_is_private() {
        let dir = Dir::new();
        let file = dir.0.join("run/clipboard-private");
        let left = || Private::open(Some(file.clone())).now;
        let mut private = Private::open(Some(file.clone()));
        assert!(!private.now, "nothing was left behind");
        private.set(true);
        assert!(left());
        assert_eq!(mode(&file), 0o600);
        assert_eq!(std::fs::read(&file).unwrap(), b"", "it says no more than that");
        private.set(true);
        assert!(left(), "another one");
        // Taken up by the next launcher, and gone with the copy.
        let mut next = Private::open(Some(file.clone()));
        next.set(true);
        assert!(left());
        next.set(false);
        assert!(!left());
        assert!(!file.exists());
    }

    #[test]
    fn a_password_manager_that_was_active_a_moment_ago_counts() {
        let windows = || {
            let mut windows = WindowList::default();
            for (id, app_id) in [(1, "foot"), (2, "Bitwarden")] {
                let app_id = app_id.to_owned();
                windows.open.insert(id, Window { app_id, active: false });
            }
            windows
        };
        // Another window takes over, or it closes, just before the clipboard says what it copied.
        let mut switched = windows();
        switched.set_active(2, true);
        switched.set_active(2, false);
        switched.set_active(1, true);
        assert!(switched.copied());
        *switched.manager_left.as_mut().unwrap() -= JUST_LEFT;
        assert!(!switched.copied(), "a while ago");
        let mut closed = windows();
        closed.set_active(2, true);
        closed.close(&2);
        assert!(closed.copied());

        // Another app's, or one that was open but not active, does not.
        let mut other = windows();
        other.set_active(1, true);
        other.set_active(1, false);
        other.set_active(2, false);
        other.close(&2);
        assert!(!other.copied());
    }

    #[test]
    fn a_copy_cleared_while_its_app_is_open_is_never_offered_again() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let mut held = Held::default();
        let changes = vec![
            Change::Started(1),
            Change::Copied(1, Incoming::Text("a note".to_owned())),
            Change::Cleared(2),
        ];
        let steps = follow(&mut held, &mut history, changes, 10);
        let id = history.view("")[0].id.clone();
        assert_eq!(steps, [Step::Cleared(id.clone())]);
        // However old: then it only stays in the history.
        assert!(
            !history
                .forget_cleared(&id, 10 + CLEARED_WITHIN + 1)
                .unwrap()
        );
    }

    #[test]
    fn text_that_looks_like_a_password_is_not_kept() {
        for secret in [
            "Xk9#mP2qLw",
            "hunter2Hunter",
            "p@ssw0rd!",
            "ghp_A1b2C3d4E5f6G7h8I9j0",
            "sk-proj-Ab12Cd34Ef56Gh78\n",
        ] {
            assert!(looks_like_password(secret), "{secret}");
        }
        for plain in [
            "hello world",
            "https://example.org/a?b=C1",
            "/home/ada/Notes2024/A.txt",
            "Ada.Lovelace1@example.org",
            "Report_2024.pdf",
            "550e8400-e29b-41d4-a716-446655440000",
            "e3b0c44298fc1c149afbf4c8",
            "Hello, World 2",
            "snake_case_name",
        ] {
            assert!(!looks_like_password(plain), "{plain}");
        }
        // Read, found to be one, and nothing else of the offer is fetched.
        let (incoming, asked) = ask(
            &["text/plain", "image/png"],
            &[("text/plain", b"Xk9#mP2qLw"), ("image/png", &png(1, 30))],
        );
        assert!(incoming.is_none());
        assert_eq!(asked, ["text/plain"]);
    }

    #[test]
    fn empty_text_is_the_clipboard_cleared() {
        let read = decide(&types(&["text/plain"]), &live, &mut |_, _| Ok(Vec::new()));
        assert_eq!(read, Outcome::Empty);
        let read = decide(&types(&["text/plain"]), &live, &mut |_, _| {
            Err("gone".to_owned())
        });
        assert_eq!(read, Outcome::Skip);
    }

    #[test]
    fn nothing_is_kept_while_paused_and_the_pause_lasts() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        history.set_paused(true).unwrap();
        assert_eq!(
            history
                .add(Incoming::Text("private".to_owned()), 1)
                .unwrap(),
            None
        );
        assert!(!on_disk(&dir.0).contains("private"));
        assert_eq!(mode(&dir.0.join("paused")), 0o600);
        let mut reopened = History::open(&dir.0);
        assert!(reopened.paused());
        reopened.set_paused(false).unwrap();
        assert!(!dir.0.join("paused").exists());
        assert!(!History::open(&dir.0).paused());
        assert!(
            reopened
                .add(Incoming::Text("public".to_owned()), 2)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_superseded_selection_is_not_read_or_kept() {
        let calls = std::cell::Cell::new(0);
        let replaced = std::cell::Cell::new(false);
        let incoming = decide(&types(&["text/plain"]), &|| !replaced.get(), &mut |_, _| {
            calls.set(calls.get() + 1);
            Ok(b"x".to_vec())
        });
        assert!(kept(incoming).is_some());
        replaced.set(true);
        let incoming = decide(&types(&["text/plain"]), &|| !replaced.get(), &mut |_, _| {
            calls.set(calls.get() + 1);
            Ok(b"x".to_vec())
        });
        assert_eq!(incoming, Outcome::Skip);
        assert_eq!(calls.get(), 1);
    }

    fn pipe() -> (std::io::PipeReader, std::io::PipeWriter) {
        std::io::pipe().unwrap()
    }

    const FAST: Duration = Duration::from_millis(100);

    #[test]
    fn a_read_ends_at_the_end_of_the_data() {
        let (mut reader, mut writer) = pipe();
        writer.write_all(b"hello").unwrap();
        drop(writer);
        assert_eq!(
            read_within(&mut reader, 100, FAST, Duration::from_secs(5)).unwrap(),
            b"hello"
        );
        let (mut reader, writer) = pipe();
        drop(writer);
        assert_eq!(
            read_within(&mut reader, 100, FAST, Duration::from_secs(5)).unwrap(),
            b""
        );
    }

    #[test]
    fn a_read_over_the_limit_is_too_big() {
        let (mut reader, mut writer) = pipe();
        std::thread::spawn(move || {
            let _ = writer.write_all(&vec![1u8; 50_000]);
        });
        assert_eq!(
            read_within(&mut reader, 1000, FAST, Duration::from_secs(5)),
            Err("too big".to_owned())
        );
        // Exactly the limit is fine.
        let (mut reader, mut writer) = pipe();
        writer.write_all(&[2u8; 1000]).unwrap();
        drop(writer);
        assert_eq!(
            read_within(&mut reader, 1000, FAST, Duration::from_secs(5))
                .unwrap()
                .len(),
            1000
        );
    }

    #[test]
    fn an_app_that_never_reads_its_paste_does_not_hold_up_the_next_one() {
        // More than a pipe holds (64 KB), so a write to a pipe nobody reads blocks.
        let picture = png(7, 300_000);
        let served = Arc::new(vec![("image/png".to_owned(), picture.clone())]);
        let (stuck, writer) = pipe();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            answer(&served, "image/png", writer.into());
            let (mut reader, writer) = pipe();
            answer(&served, "image/png", writer.into());
            let _ = done.send(read_within(&mut reader, MAX_IMAGE_BYTES, IDLE, TOTAL));
        });
        let second = finished.recv_timeout(Duration::from_secs(5));
        assert!(second == Ok(Ok(picture)), "the second paste waits for the first");
        drop(stuck);
    }

    #[test]
    fn only_so_many_pastes_are_written_at_once() {
        let served = Arc::new(vec![("image/png".to_owned(), png(7, 300_000))]);
        let ask = || {
            let (reader, writer) = pipe();
            answer(&served, "image/png", writer.into());
            reader
        };
        let read = |mut reader| read_within(&mut reader, MAX_IMAGE_BYTES, IDLE, TOTAL).unwrap();
        let mut stuck: Vec<_> = (0..MAX_PASTES).map(|_| ask()).collect();
        assert!(read(ask()).is_empty(), "one too many gets nothing, at once");
        // One of them closes: there is room again.
        drop(stuck.pop());
        let start = Instant::now();
        while Arc::strong_count(&served) > MAX_PASTES && start.elapsed() < TOTAL {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(read(ask()).len(), 300_000);
    }

    #[test]
    fn a_silent_owner_does_not_hold_the_read() {
        // The writer stays open and says nothing.
        let (mut reader, _writer) = pipe();
        let start = Instant::now();
        assert_eq!(
            read_within(&mut reader, 100, FAST, Duration::from_secs(5)),
            Err("timed out".to_owned())
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        // One that starts and then stalls.
        let (mut reader, mut writer) = pipe();
        writer.write_all(b"part").unwrap();
        assert_eq!(
            read_within(&mut reader, 100, FAST, Duration::from_secs(5)),
            Err("timed out".to_owned())
        );
        // One that trickles for ever is cut off by the total.
        let (mut reader, mut writer) = pipe();
        std::thread::spawn(move || {
            for _ in 0..100 {
                if writer.write_all(b"x").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        });
        let start = Instant::now();
        let result = read_within(&mut reader, 1000, FAST, Duration::from_millis(300));
        assert_eq!(result, Err("timed out".to_owned()));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn rows_say_what_they_hold() {
        let dir = Dir::new();
        let mut history = History::open(&dir.0);
        let words = text(&mut history, "line one\nline two", 1);
        let files = history
            .add(
                Incoming::Files(vec![
                    "file:///a/b/report%201.pdf".to_owned(),
                    "file:///a/c/".to_owned(),
                ]),
                2,
            )
            .unwrap()
            .unwrap();
        let picture = image(&mut history, png(1, 2048), 3).unwrap();
        assert_eq!(history.get(&words).unwrap().title(40), "line one …");
        assert_eq!(history.get(&words).unwrap().detail(), "17 characters");
        assert_eq!(history.get(&files).unwrap().title(40), "report 1.pdf, c");
        assert_eq!(history.get(&files).unwrap().detail(), "2 files");
        assert_eq!(history.get(&picture).unwrap().title(40), "Image (PNG)");
        assert_eq!(history.get(&picture).unwrap().detail(), "2 KB");
    }
}
