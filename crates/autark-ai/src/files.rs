//! The files Kith reads for an answer. In the conversation they are the files you picked in the launcher: the
//! launcher opened each as you picked it and handed it to the Gate, and Kith reads it by its grant, once ([`granted`];
//! K4 in `docs/research/kith-os-enforcement.md`, autark). A path is never read there. A task you approved reads the
//! paths its card showed you ([`read`]). Either way the rules are `autark_common::pick`'s: only in your home folder,
//! never a dotfile or anything in a dot-folder (keys, tokens and browser profiles live there). Each file read is
//! shown to you, and a long one is cut to its end, where a log's news is.

use std::os::unix::fs::FileExt;
use std::path::Path;

pub use autark_common::pick::{allowed, shown};

/// The most read from one file, and from all of them, so the question fits a small model's context.
const PER_FILE: usize = 8 * 1024;
const IN_ALL: usize = 16 * 1024;

/// What is said of a path where only a grant is taken.
pub const NOT_A_GRANT: &str = "Kith reads only files you pick in the launcher, by their grant; this is a path, and it wasn't read";

/// The paths written in `text`, as `~/…`: words starting with `~/` or `/`, or with a `/` inside, such as
/// `autark/log.md` for one in your home folder that's there. Kept in the order written, each once.
pub fn named(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for word in text.split_whitespace() {
        let word = word
            .trim_matches(|c: char| "\"'`“”‘’()[]{}<>,;:!?".contains(c))
            .trim_end_matches('.');
        if !word.contains('/') || word.contains("://") || word.len() < 3 {
            continue;
        }
        let Ok(path) = allowed(word) else { continue };
        // "and/or" isn't a path; a bare one counts only if it's there.
        if !word.starts_with(['~', '/']) && !path.exists() {
            continue;
        }
        let shown = shown(&path);
        if !found.contains(&shown) {
            found.push(shown);
        }
    }
    found
}

/// Takes each file handed for the answer under `grants` from `gate` for `who`, once, and reads it for the model's
/// context: what was read, and how each went (its name and an empty reason, or why not, by name once it was taken,
/// else by the grant). A path is not read, and neither is a file handed for Kith.
pub fn granted(
    gate: &crate::gate::Gate,
    grants: &[String],
    who: &str,
) -> (String, Vec<(String, String)>) {
    let mut context = String::new();
    let mut outcome = Vec::new();
    for grant in grants {
        let left = IN_ALL.saturating_sub(context.len());
        if !crate::gate::is_id(grant) {
            gate.record("refused", "", who, &format!("read {grant}: not a grant"));
            outcome.push((grant.clone(), NOT_A_GRANT.to_owned()));
            continue;
        }
        if left < 256 {
            // Left waiting rather than taken: nothing of it would be read.
            outcome.push((grant.clone(), NO_ROOM.to_owned()));
            continue;
        }
        let taken = match gate.take_grant(grant, crate::gate::Audience::Answer, who) {
            Ok(taken) => taken,
            Err(reason) => {
                outcome.push((grant.clone(), reason));
                continue;
            }
        };
        let name = taken.name().to_owned();
        match tail(taken.file(), left.min(PER_FILE)) {
            Ok((text, note)) => {
                context.push_str(&format!("File {name}{note}:\n{text}\n\n"));
                outcome.push((name, String::new()));
            }
            // Taken is taken: the grant is gone, so it is picked again to try again.
            Err(reason) => outcome.push((name, format!("{reason}; {LOST}"))),
        }
    }
    (context, outcome)
}

/// What is said of a file left waiting because the question is full.
const NO_ROOM: &str = "there's no room left for it in this question";

/// What is said of a file taken and then not read: its grant is used up.
pub const LOST: &str = "it was taken all the same, so pick it again to try again";

/// The text of the file under `grant`, taken over `kith-gate.sock` at `gate`, as [`granted`] reads it: its name,
/// and what was read with any note.
pub fn take_over(gate: &Path, grant: &str) -> Result<(String, String, String), String> {
    if !crate::gate::is_id(grant) {
        return Err(NOT_A_GRANT.to_owned());
    }
    let (name, file) = crate::sockets::take(gate, grant)?;
    let (text, note) = tail(&file, PER_FILE)?;
    Ok((name, text, note))
}

/// Reads each file Kith may read, in turn, for the model's context, and says how each went: an empty
/// reason for read, else why not.
pub fn read(paths: &[String]) -> (String, Vec<(String, String)>) {
    let mut context = String::new();
    let mut outcome = Vec::new();
    for path in paths {
        let left = IN_ALL.saturating_sub(context.len());
        let result = allowed(path).and_then(|resolved| {
            if left < 256 {
                return Err(NO_ROOM.to_owned());
            }
            one(&resolved, left.min(PER_FILE))
        });
        match result {
            Ok((text, note)) => {
                context.push_str(&format!("File {path}{note}:\n{text}\n\n"));
                outcome.push((path.clone(), String::new()));
            }
            Err(reason) => outcome.push((path.clone(), reason)),
        }
    }
    (context, outcome)
}

/// The text of the file at `path`, as [`tail`] reads it.
fn one(path: &Path, limit: usize) -> Result<(String, String), String> {
    let file = std::fs::File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "there's no such file".to_owned(),
        _ => error.to_string(),
    })?;
    tail(&file, limit)
}

/// The text of `file`, or its last `limit` bytes from the start of a line, with a note saying so. It is read where it
/// is (`pread`), so the file's offset doesn't move.
fn tail(file: &std::fs::File, limit: usize) -> Result<(String, String), String> {
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("it isn't a file".to_owned());
    }
    let size = metadata.len();
    let from = size.saturating_sub(limit as u64);
    let mut bytes = vec![0; (size - from) as usize];
    let mut got = 0;
    while got < bytes.len() {
        match file.read_at(&mut bytes[got..], from + got as u64) {
            Ok(0) => break,
            Ok(read) => got += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    bytes.truncate(got);
    if bytes.contains(&0) {
        return Err("it isn't text".to_owned());
    }
    if from == 0 {
        return Ok((String::from_utf8_lossy(&bytes).into_owned(), String::new()));
    }
    // From the next line, so the first line read is whole.
    let start = bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(0, |newline| newline + 1);
    let note = format!(
        " (its last {} KB of {} KB)",
        (bytes.len() - start).div_ceil(1024),
        size.div_ceil(1024)
    );
    Ok((String::from_utf8_lossy(&bytes[start..]).into_owned(), note))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_home_and_never_dot_paths() {
        let home = autark_common::pick::home();
        assert_eq!(
            allowed("~/autark/log.md").unwrap(),
            home.join("autark/log.md")
        );
        assert_eq!(
            allowed("notes/todo.md").unwrap(),
            home.join("notes/todo.md")
        );
        assert!(allowed("~/.ssh/id_ed25519").is_err());
        assert!(allowed("~/projects/.env").is_err());
        assert!(allowed("~/autark/../.config/x").is_err());
        assert!(allowed("/etc/shadow").is_err());
        assert!(allowed("~/").is_err());
    }

    #[test]
    fn paths_are_found_in_a_sentence() {
        let text = "why did ~/autark/log.md stop? see “~/notes/build.txt”, https://example.com/x, and/or ~/.ssh/config.";
        assert_eq!(named(text), vec!["~/autark/log.md", "~/notes/build.txt"]);
    }
}
