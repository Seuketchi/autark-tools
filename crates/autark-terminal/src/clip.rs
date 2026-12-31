//! What a paste takes from the clipboard. Another app's copy comes in whatever types it offers: copied files as a
//! `text/uri-list` (or GNOME's `x-special/gnome-copied-files`), text in any of the half-dozen names it goes by, or
//! only a picture. GTK's `read_text` takes text in the types it knows and nothing else, and waits for ever on an app
//! that never hands its copy over; here files paste as their paths, any text type pastes, and what can't be pasted
//! comes back with the reason, to be said in the window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// How long the app that copied has to hand its copy over.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(3);

/// The text types, best first. GTK knows only the first two by these names.
const TEXT: [&str; 7] = [
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
    "COMPOUND_TEXT",
];
const URI_LIST: &str = "text/uri-list";
const GNOME_FILES: &str = "x-special/gnome-copied-files";

/// Why nothing was pasted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unpastable {
    Empty,
    Picture,
    /// Something of these types, none of them text.
    Other(String),
    /// The app that copied never handed it over.
    NoAnswer,
    Failed(String),
}

impl Unpastable {
    /// What the window says.
    pub fn say(&self) -> String {
        match self {
            Self::Empty => "Nothing to paste: the clipboard is empty.".to_owned(),
            Self::Picture => {
                "Nothing to paste: the clipboard holds a picture, not text.".to_owned()
            }
            Self::Other(mime) => format!("Nothing to paste: the clipboard holds {mime}, not text."),
            Self::NoAnswer => {
                "Nothing to paste: the app that copied it didn't hand it over. Copy it again."
                    .to_owned()
            }
            Self::Failed(error) => format!("Couldn't read the clipboard: {error}"),
        }
    }
}

/// How a copy of these types is read.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Files, as the one type named, with the text types to fall back on when they aren't all local files.
    Files(&'static str, Vec<String>),
    /// Text, as the first of these types the app gives.
    Text(Vec<String>),
    Not(Unpastable),
}

/// What to read of a copy that is offered as `mimes`.
pub fn plan(mimes: &[&str]) -> Plan {
    let mut text: Vec<String> = TEXT
        .iter()
        .filter(|kind| mimes.contains(kind))
        .map(|kind| (*kind).to_owned())
        .collect();
    // Any other charset of plain text.
    text.extend(
        mimes
            .iter()
            .filter(|mime| mime.starts_with("text/plain;") && !TEXT.contains(mime))
            .map(|mime| (*mime).to_owned()),
    );
    for files in [URI_LIST, GNOME_FILES] {
        if mimes.contains(&files) {
            return Plan::Files(files, text);
        }
    }
    if !text.is_empty() {
        return Plan::Text(text);
    }
    // Last, text of a kind of its own (text/html, text/x-moz-url, ...): better than nothing.
    let other: Vec<String> = mimes
        .iter()
        .filter(|mime| mime.starts_with("text/"))
        .map(|mime| (*mime).to_owned())
        .collect();
    if !other.is_empty() {
        return Plan::Text(other);
    }
    let shown: Vec<&&str> = mimes
        .iter()
        .filter(|mime| mime.contains('/') && !mime.starts_with("application/x-"))
        .collect();
    Plan::Not(match shown.first() {
        None if mimes.is_empty() => Unpastable::Empty,
        _ if mimes.iter().any(|mime| mime.starts_with("image/")) => Unpastable::Picture,
        Some(mime) => Unpastable::Other((**mime).to_owned()),
        None => Unpastable::Other(mimes[0].to_owned()),
    })
}

/// The local paths in a `text/uri-list` (RFC 2483) or GNOME's list (its first line "copy" or "cut"); None when one
/// of them isn't a local file, which is then better pasted as the text that came with it.
pub fn paths(list: &str) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    for line in list.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line == "copy" || line == "cut" {
            continue;
        }
        let rest = line.strip_prefix("file://")?;
        // file:///path or file://localhost/path.
        let path = rest.strip_prefix("localhost").unwrap_or(rest);
        if !path.starts_with('/') {
            return None;
        }
        paths.push(unescape(path)?);
    }
    (!paths.is_empty()).then_some(paths)
}

/// `text` with its %XX escapes undone, if they make UTF-8.
fn unescape(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = text.get(at + 1..at + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `paths` as a shell takes them: each quoted when it needs to be, one space between.
pub fn quoted(paths: &[String]) -> String {
    paths
        .iter()
        .map(|path| quote(path))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+,:@%=".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// Text as it came in `mime`: UTF-8 for most; X11's STRING is Latin-1.
fn decode(bytes: &[u8], mime: &str) -> String {
    let text = if mime == "STRING" {
        bytes.iter().map(|&byte| char::from(byte)).collect()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    text.replace('\0', "")
}

/// Reads all of the first of `mimes` the clipboard gives, or why not. Stops waiting after `ANSWER_WITHIN`.
fn read_bytes(
    clipboard: &gdk::Clipboard,
    mimes: &[String],
    done: impl FnOnce(Result<(Vec<u8>, String), Unpastable>) + 'static,
) {
    let cancel = gio::Cancellable::new();
    let late = Rc::new(Cell::new(false));
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    *timer.borrow_mut() = Some(glib::timeout_add_local_once(ANSWER_WITHIN, {
        let (cancel, late, timer) = (cancel.clone(), late.clone(), timer.clone());
        move || {
            // It has fired: nothing is left to remove.
            timer.borrow_mut().take();
            late.set(true);
            cancel.cancel();
        }
    }));
    let finish = {
        let timer = timer.clone();
        move |result: Result<(Vec<u8>, String), Unpastable>| {
            if let Some(timer) = timer.borrow_mut().take() {
                timer.remove();
            }
            done(result)
        }
    };
    let names: Vec<&str> = mimes.iter().map(String::as_str).collect();
    let wanted = cancel.clone();
    clipboard.read_async(
        &names,
        glib::Priority::DEFAULT,
        Some(&cancel),
        move |result| {
            let (stream, mime) = match result {
                Ok(got) => got,
                Err(_) if late.get() => return finish(Err(Unpastable::NoAnswer)),
                Err(error) => return finish(Err(Unpastable::Failed(error.message().to_owned()))),
            };
            let sink = gio::MemoryOutputStream::new_resizable();
            sink.clone().splice_async(
                &stream,
                gio::OutputStreamSpliceFlags::CLOSE_SOURCE
                    | gio::OutputStreamSpliceFlags::CLOSE_TARGET,
                glib::Priority::DEFAULT,
                Some(&wanted),
                move |spliced| match spliced {
                    Ok(_) => finish(Ok((sink.steal_as_bytes().to_vec(), mime.to_string()))),
                    Err(_) if late.get() => finish(Err(Unpastable::NoAnswer)),
                    Err(error) => finish(Err(Unpastable::Failed(error.message().to_owned()))),
                },
            );
        },
    );
}

/// What `clipboard` holds as text to paste, or why there is none.
pub fn read(clipboard: &gdk::Clipboard, done: impl FnOnce(Result<String, Unpastable>) + 'static) {
    let formats = clipboard.formats();
    let mimes: Vec<String> = formats
        .mime_types()
        .iter()
        .map(|mime| mime.to_string())
        .collect();
    let mut names: Vec<&str> = mimes.iter().map(String::as_str).collect();
    // Our own copy, held as a value: GTK serializes a string as text.
    if names.is_empty() && formats.contains_type(glib::Type::STRING) {
        names.push(TEXT[0]);
    }
    let nonempty = |text: String| {
        if text.is_empty() {
            Err(Unpastable::Empty)
        } else {
            Ok(text)
        }
    };
    match plan(&names) {
        Plan::Not(why) => done(Err(why)),
        Plan::Text(kinds) => read_bytes(clipboard, &kinds, move |got| {
            done(got.and_then(|(bytes, mime)| nonempty(decode(&bytes, &mime))))
        }),
        Plan::Files(kind, text) => {
            let clipboard = clipboard.clone();
            read_bytes(&clipboard.clone(), &[kind.to_owned()], move |got| {
                let listed = got
                    .as_ref()
                    .ok()
                    .and_then(|(bytes, _)| paths(&String::from_utf8_lossy(bytes)));
                match (listed, got) {
                    (Some(paths), _) => done(Ok(quoted(&paths))),
                    (None, _) if !text.is_empty() => read_bytes(&clipboard, &text, move |got| {
                        done(got.and_then(|(bytes, mime)| nonempty(decode(&bytes, &mime))))
                    }),
                    (None, Err(why)) => done(Err(why)),
                    (None, Ok((bytes, mime))) => done(nonempty(decode(&bytes, &mime))),
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_win_over_the_text_that_comes_with_them() {
        assert_eq!(
            plan(&["text/plain", "text/uri-list"]),
            Plan::Files(URI_LIST, vec!["text/plain".to_owned()])
        );
        assert_eq!(
            plan(&["x-special/gnome-copied-files"]),
            Plan::Files(GNOME_FILES, vec![])
        );
    }

    #[test]
    fn text_by_any_of_its_names_is_text() {
        for mime in [
            "UTF8_STRING",
            "STRING",
            "TEXT",
            "text/plain;charset=UTF-8",
            "text/plain;charset=iso-8859-1",
        ] {
            assert_eq!(plan(&[mime]), Plan::Text(vec![mime.to_owned()]), "{mime}");
        }
        assert_eq!(
            plan(&["TEXT", "UTF8_STRING", "text/plain;charset=utf-8"]),
            Plan::Text(vec![
                "text/plain;charset=utf-8".to_owned(),
                "UTF8_STRING".to_owned(),
                "TEXT".to_owned()
            ])
        );
        assert_eq!(
            plan(&["text/html"]),
            Plan::Text(vec!["text/html".to_owned()])
        );
    }

    #[test]
    fn what_cannot_paste_says_why() {
        assert_eq!(plan(&[]), Plan::Not(Unpastable::Empty));
        assert_eq!(
            plan(&["image/png", "application/x-autark-kept"]),
            Plan::Not(Unpastable::Picture)
        );
        assert_eq!(
            plan(&["application/pdf"]),
            Plan::Not(Unpastable::Other("application/pdf".to_owned()))
        );
    }

    #[test]
    fn a_uri_list_is_its_local_paths() {
        assert_eq!(
            paths("# a comment\r\nfile:///tmp/a%20b\r\nfile://localhost/tmp/%C3%A9\r\n"),
            Some(vec!["/tmp/a b".to_owned(), "/tmp/é".to_owned()])
        );
        assert_eq!(
            paths("copy\nfile:///home/x"),
            Some(vec!["/home/x".to_owned()])
        );
        assert_eq!(paths("https://example.org\r\n"), None);
        assert_eq!(paths("file:///a\r\nhttps://example.org\r\n"), None);
        assert_eq!(paths("file:///bad%zz"), None);
        assert_eq!(paths(""), None);
    }

    #[test]
    fn paths_are_quoted_for_the_shell() {
        let paths = ["/tmp/plain", "/tmp/a b", "/tmp/it's", "/tmp/$(rm)"].map(str::to_owned);
        assert_eq!(
            quoted(&paths),
            r#"/tmp/plain '/tmp/a b' '/tmp/it'\''s' '/tmp/$(rm)'"#
        );
    }

    #[test]
    fn latin_1_and_nuls() {
        assert_eq!(decode(b"caf\xe9", "STRING"), "café");
        assert_eq!(decode("café\0".as_bytes(), "UTF8_STRING"), "café");
    }
}
