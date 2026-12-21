//! Reading what a log gained since last time, with a cap on how big a line may be. A log line can be megabytes (Claude
//! writes copies of its API requests), and a line that is too long is skipped without being kept in memory.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// How much is read from a file in one go before the rest is left for the next pass.
pub const PASS: u64 = 16 * 1024 * 1024;
/// At start-up only this much of the end of a file is replayed.
pub const REPLAY: u64 = 4 * 1024 * 1024;

/// Where in a file the next read starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Position {
    pub offset: u64,
    /// The next bytes are the rest of a line that was too long: dropped up to the next newline.
    pub skipping: bool,
}

/// Opens a regular file for reading, without following a link in the last place.
pub fn open(path: &Path) -> io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

/// What a read did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Read1 {
    pub lines: usize,
    pub skipped: usize,
    /// There is more to read than [`PASS`] allowed.
    pub more: bool,
}

/// Reads the complete lines of `file` from `pos`, giving each to `f` (without its newline), and moves `pos` past them. A
/// last line without its newline is left for later. A line over `max_line` bytes is counted in `skipped` and not given.
/// A file shorter than `pos` was cut or replaced: it is read from its start.
pub fn read_lines(
    file: &mut File,
    pos: &mut Position,
    max_line: usize,
    f: &mut dyn FnMut(&[u8]),
) -> io::Result<Read1> {
    let len = file.metadata()?.len();
    if len < pos.offset {
        *pos = Position::default();
    }
    file.seek(SeekFrom::Start(pos.offset))?;
    let mut done = Read1::default();
    let mut line: Vec<u8> = Vec::new();
    let mut too_long = pos.skipping;
    let mut buffer = vec![0u8; 64 * 1024];
    let (mut offset, start) = (pos.offset, pos.offset);
    // `committed` is the offset just after the last newline seen.
    let mut committed = pos.offset;
    loop {
        if offset - start >= PASS {
            done.more = offset < len;
            break;
        }
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        for piece in buffer[..n].split_inclusive(|b| *b == b'\n') {
            offset += piece.len() as u64;
            if piece.last() == Some(&b'\n') {
                if !too_long && line.len() + piece.len() - 1 <= max_line {
                    line.extend_from_slice(&piece[..piece.len() - 1]);
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    f(&line);
                    done.lines += 1;
                } else {
                    done.skipped += 1;
                }
                line.clear();
                too_long = false;
                committed = offset;
            } else if !too_long {
                if line.len() + piece.len() > max_line {
                    too_long = true;
                    line.clear();
                } else {
                    line.extend_from_slice(piece);
                }
            }
        }
    }
    // An unfinished line is read again next time, unless it is already too long to ever be kept.
    if too_long {
        pos.offset = offset;
        pos.skipping = true;
    } else {
        pos.offset = committed;
        pos.skipping = false;
    }
    Ok(done)
}

/// The position from which to replay a file of `len` bytes: its last [`REPLAY`] bytes, from the start of a line.
pub fn replay_from(file: &mut File, len: u64) -> io::Result<Position> {
    if len <= REPLAY {
        return Ok(Position::default());
    }
    let from = len - REPLAY;
    // Is the byte before `from` a newline? Then `from` begins a line. Otherwise the first partial line is dropped.
    file.seek(SeekFrom::Start(from - 1))?;
    let mut previous = [0u8; 1];
    file.read_exact(&mut previous)?;
    Ok(Position {
        offset: from,
        skipping: previous[0] != b'\n',
    })
}

/// A whole small file, or `None` if it is larger than `max`.
pub fn read_whole(path: &Path, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut file = open(path)?;
    if file.metadata()?.len() > max as u64 {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.by_ref().take(max as u64 + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() <= max).then_some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-agentd-lines-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn collect(file: &mut File, pos: &mut Position, max: usize) -> (Vec<String>, Read1) {
        let mut got = Vec::new();
        let done = read_lines(file, pos, max, &mut |l| {
            got.push(String::from_utf8_lossy(l).into_owned())
        })
        .unwrap();
        (got, done)
    }

    #[test]
    fn complete_lines_are_given_once_and_a_partial_one_waits() {
        let dir = temp("partial");
        let path = dir.join("a.jsonl");
        std::fs::write(&path, "one\ntwo\nthr").unwrap();
        let mut file = open(&path).unwrap();
        let mut pos = Position::default();
        assert_eq!(collect(&mut file, &mut pos, 100).0, ["one", "two"]);
        assert_eq!(collect(&mut file, &mut pos, 100).0, Vec::<String>::new());
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"ee\r\nfour\n")
            .unwrap();
        assert_eq!(collect(&mut file, &mut pos, 100).0, ["three", "four"]);
    }

    #[test]
    fn a_line_over_the_cap_is_skipped_and_the_next_one_is_still_read() {
        let dir = temp("long");
        let path = dir.join("a.jsonl");
        let big = "x".repeat(300_000);
        std::fs::write(&path, format!("before\n{big}\nafter\n")).unwrap();
        let mut file = open(&path).unwrap();
        let mut pos = Position::default();
        let (got, done) = collect(&mut file, &mut pos, 1000);
        assert_eq!(got, ["before", "after"]);
        assert_eq!((done.lines, done.skipped), (2, 1));
    }

    #[test]
    fn a_long_line_still_being_written_is_not_kept_in_memory_or_read_twice() {
        let dir = temp("growing");
        let path = dir.join("a.jsonl");
        std::fs::write(&path, format!("ok\n{}", "y".repeat(200_000))).unwrap();
        let mut file = open(&path).unwrap();
        let mut pos = Position::default();
        assert_eq!(collect(&mut file, &mut pos, 1000).0, ["ok"]);
        assert!(pos.skipping && pos.offset > 200_000);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"zzz\nnext\n")
            .unwrap();
        assert_eq!(collect(&mut file, &mut pos, 1000).0, ["next"]);
        assert!(!pos.skipping);
    }

    #[test]
    fn a_file_that_was_cut_is_read_from_its_start() {
        let dir = temp("cut");
        let path = dir.join("a.jsonl");
        std::fs::write(&path, "aaaa\nbbbb\n").unwrap();
        let mut file = open(&path).unwrap();
        let mut pos = Position::default();
        collect(&mut file, &mut pos, 100);
        std::fs::write(&path, "c\n").unwrap();
        let mut file = open(&path).unwrap();
        assert_eq!(collect(&mut file, &mut pos, 100).0, ["c"]);
    }

    #[test]
    fn replay_starts_at_a_line_inside_the_last_window() {
        let dir = temp("replay");
        let path = dir.join("a.jsonl");
        let line = format!("{}\n", "w".repeat(999));
        let mut text = String::new();
        while (text.len() as u64) < REPLAY + 5000 {
            text.push_str(&line);
        }
        std::fs::write(&path, &text).unwrap();
        let mut file = open(&path).unwrap();
        let mut pos = replay_from(&mut file, text.len() as u64).unwrap();
        assert!(pos.offset > 0);
        let (got, _) = collect(&mut file, &mut pos, 5000);
        assert!(got.iter().all(|l| l.len() == 999), "no partial first line");
        assert!(got.len() as u64 * 1000 <= REPLAY + 1000);
        let mut small = open(&dir.join("a.jsonl")).unwrap();
        assert_eq!(replay_from(&mut small, 100).unwrap(), Position::default());
    }

    #[test]
    fn links_directories_and_big_files_are_not_read() {
        let dir = temp("links");
        std::fs::write(dir.join("real"), "x\n").unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        assert!(open(&dir.join("link")).is_err());
        assert!(open(&dir).is_err());
        assert_eq!(
            read_whole(&dir.join("real"), 100).unwrap().as_deref(),
            Some(&b"x\n"[..])
        );
        assert_eq!(read_whole(&dir.join("real"), 1).unwrap(), None);
    }
}
