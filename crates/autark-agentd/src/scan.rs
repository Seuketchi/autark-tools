//! Builds the usage history ([`crate::history`]) from the logs, and keeps it in a small state file so a restart does not
//! read gigabytes again.
//!
//! The first pass reads every log up to 90 days old (about a gigabyte for a heavy Claude user), newest first, with a
//! prefilter that parses only lines that can hold a token count, in a thread of the lowest priority and with short
//! pauses. Later passes read only what a log gained. The state file (`$XDG_STATE_HOME/autark/agent-usage.json`) holds
//! the tables and, per log, where reading goes on; it is written at most every five minutes and when a first pass ends,
//! with the mode of its owner only. It holds counts and names, as the tables do.
//!
//! A log is never counted twice: its position is only moved past what was counted. If the file of a log cannot be told
//! from one that was replaced (it became shorter), it is read again from its start as a new log.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::agent::Agent;
use crate::history::{DAYS_KEPT, DayRow, FileState, HourRow, SavedTables, Store, Zone};
use crate::lines::{self, Position};
use crate::parse;
use crate::time::now_ms;

/// Most logs remembered. Beyond it the oldest are forgotten and logs no newer than the newest forgotten are not read
/// again.
pub const MAX_FILES: usize = 20_000;
/// The state file is written at most this often.
const SAVE_EVERY: Duration = Duration::from_secs(300);
/// A pass is made without being asked this often, as a safety net: the folders are watched, and a write to a log asks
/// for a pass, so this is only for what the watch missed.
const REST: Duration = Duration::from_secs(15 * 60);
/// Passes are never closer than this, so a busy agent writing all the time does not have every log looked at each time.
const MIN_GAP: Duration = Duration::from_secs(5);
/// The tables are published to the bus at least this often during a long first pass.
const PUBLISH_EVERY: Duration = Duration::from_secs(2);

/// What the bus shows of the history.
#[derive(Clone, Debug, Default)]
pub struct Usage {
    /// Grows each time anything shown changed (a table or the flag).
    pub version: u64,
    /// Grow only when the day table, or the hour table, changed.
    pub days_version: u64,
    pub hours_version: u64,
    /// A first pass is still reading.
    pub scanning: bool,
    pub zone: Zone,
    pub days: Vec<DayRow>,
    pub hours: Vec<HourRow>,
}

impl Usage {
    /// Shows the store's tables, and moves the versions of what is different from what was shown.
    pub fn show(&mut self, store: &Store, scanning: bool) {
        let days = store.day_rows();
        let hours = store.hour_rows();
        let mut moved = scanning != self.scanning;
        if days != self.days {
            self.days = days;
            self.days_version += 1;
            moved = true;
        }
        if hours != self.hours {
            self.hours = hours;
            self.hours_version += 1;
            moved = true;
        }
        self.scanning = scanning;
        if moved {
            self.version += 1;
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    tables: SavedTables,
    floor: u64,
    files: Vec<(String, FileState)>,
}

struct Candidate {
    key: String,
    path: PathBuf,
    agent: Agent,
    sidechain: bool,
    len: u64,
    mtime: u64,
}

pub struct Scanner {
    home: PathBuf,
    state_file: Option<PathBuf>,
    zone: Zone,
    pub store: Store,
    files: BTreeMap<String, FileState>,
    /// Logs not newer than this (seconds) and not known are not read: their state was forgotten.
    floor: u64,
    dirty: bool,
    saved_at: Option<Instant>,
    /// Pause between files and between chunks (the first pass is meant to be gentle).
    pub pause: Duration,
    /// The tables are shown at least this often during a long pass.
    pub publish_every: Duration,
}

/// `$XDG_STATE_HOME`, or `~/.local/state`.
pub fn state_dir(home: &Path) -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"))
}

/// Where the state file is: `$XDG_STATE_HOME/autark/agent-usage.json`, or under `~/.local/state`.
pub fn state_file(home: &Path) -> PathBuf {
    state_dir(home).join("autark/agent-usage.json")
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    let mut at = 0;
    while let Some(i) = haystack[at..].iter().position(|b| *b == first) {
        let start = at + i + 1;
        if haystack[start..].starts_with(rest) {
            return true;
        }
        at = start;
    }
    false
}

/// Whether a line of this agent's log can hold anything the history counts.
fn worth_parsing(agent: Agent, line: &[u8]) -> bool {
    let any = |needles: &[&[u8]]| needles.iter().any(|n| contains(line, n));
    match agent {
        Agent::Claude => contains(line, b"\"usage\""),
        Agent::Codex => any(&[b"token_count", b"session_meta", b"turn_context"]),
        Agent::Copilot => any(&[
            b"assistant.message",
            b"session.start",
            b"session.model_change",
        ]),
        Agent::OpenCode => true,
    }
}

fn seconds(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Scanner {
    pub fn new(home: &Path, state_file: Option<PathBuf>, zone: Zone) -> Scanner {
        let mut scanner = Scanner {
            home: home.to_owned(),
            state_file,
            zone,
            store: Store::new(zone),
            files: BTreeMap::new(),
            floor: 0,
            dirty: false,
            saved_at: None,
            pause: Duration::ZERO,
            publish_every: PUBLISH_EVERY,
        };
        scanner.load();
        scanner
    }

    fn load(&mut self) {
        let Some(path) = &self.state_file else { return };
        let Ok(Some(bytes)) = lines::read_whole(path, 64 * 1024 * 1024) else {
            return;
        };
        let Ok(saved) = serde_json::from_slice::<Saved>(&bytes) else {
            return;
        };
        if saved.version != 1 {
            return;
        }
        // Saved in another time zone, the days would not line up: read everything again.
        if let Some(store) = Store::restore(saved.tables, self.zone) {
            self.store = store;
            self.floor = saved.floor;
            self.files = saved.files.into_iter().collect();
        }
    }

    /// Writes the state file if it is due (`force` for now), atomically.
    pub fn save(&mut self, force: bool) {
        let Some(path) = self.state_file.clone() else {
            return;
        };
        let due = self.saved_at.is_none_or(|at| at.elapsed() >= SAVE_EVERY);
        if !self.dirty || !(force || due) {
            return;
        }
        let saved = Saved {
            version: 1,
            tables: self.store.saved(),
            floor: self.floor,
            files: self
                .files
                .iter()
                .map(|(key, state)| {
                    let mut state = state.clone();
                    // Only the newest few messages can still be written again.
                    let keep = state.seen.len().saturating_sub(4);
                    state.seen.drain(..keep);
                    (key.clone(), state)
                })
                .collect(),
        };
        let Ok(bytes) = serde_json::to_vec(&saved) else {
            return;
        };
        if write_private(&path, &bytes).is_ok() {
            self.dirty = false;
            self.saved_at = Some(Instant::now());
        }
    }

    /// Every log there is, with its size and time.
    fn candidates(&self) -> Vec<Candidate> {
        let mut found = Vec::new();
        for agent in Agent::ALL {
            let root = agent.root(&self.home);
            let mut paths: Vec<(PathBuf, bool)> = Vec::new();
            list(&root, agent.depth(), &mut |p| paths.push((p, false)));
            if agent == Agent::Claude {
                // A sub-agent's log: `<project>/<session>/subagents/*.jsonl`.
                list_subagents(&root, &mut |p| paths.push((p, true)));
            }
            for (path, sidechain) in paths {
                if !sidechain && agent.session_of(&root, &path).is_none() {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                let Ok(modified) = meta.modified() else {
                    continue;
                };
                found.push(Candidate {
                    key: path.to_string_lossy().into_owned(),
                    path,
                    agent,
                    sidechain,
                    len: meta.len(),
                    mtime: seconds(modified),
                });
            }
        }
        found
    }

    /// One pass over the logs: reads what is new, newest logs first. `publish` is called now and then while it goes on,
    /// and returns when the tables should be shown. Returns whether anything was counted.
    pub fn scan(&mut self, now: u64, publish: &mut dyn FnMut(&Store)) -> bool {
        let mut found = self.candidates();
        found.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.key.cmp(&b.key)));
        let oldest = now / 1000 - u64::from(DAYS_KEPT) * 86_400;
        let mut counted = false;
        let mut last_publish = Instant::now();
        let present: BTreeSet<String> = found.iter().map(|c| c.key.clone()).collect();
        for c in found {
            let known = self.files.get(&c.key);
            let unchanged = known.is_some_and(|s| s.len == c.len && s.mtime == c.mtime);
            let unwanted = known.is_none() && (c.mtime < oldest || c.mtime <= self.floor);
            if unchanged || unwanted {
                continue;
            }
            let read = self.read(&c, now);
            counted |= read;
            self.dirty |= read;
            if last_publish.elapsed() >= self.publish_every {
                publish(&self.store);
                last_publish = Instant::now();
            }
            // A long first pass keeps what it has read, so a restart in the middle goes on from there. (Limited to
            // once in a while by the method itself.)
            self.save(false);
            if !self.pause.is_zero() {
                std::thread::sleep(self.pause);
            }
        }
        // Logs that are gone are forgotten; so are the oldest beyond the cap.
        let before = self.files.len();
        self.files.retain(|key, _| present.contains(key));
        self.forget_beyond(MAX_FILES);
        self.dirty |= counted || self.files.len() != before;
        self.store.tidy(now);
        counted
    }

    /// Keeps the `max` newest logs; for the others, the floor moves up so that they are not taken for new logs.
    fn forget_beyond(&mut self, max: usize) {
        if self.files.len() <= max {
            return;
        }
        let mut by_age: Vec<(u64, String)> = self
            .files
            .iter()
            .map(|(key, state)| (state.mtime, key.clone()))
            .collect();
        by_age.sort();
        for (mtime, key) in by_age.into_iter().take(self.files.len() - max) {
            self.floor = self.floor.max(mtime);
            self.files.remove(&key);
        }
    }

    /// Reads what a log gained.
    fn read(&mut self, c: &Candidate, now: u64) -> bool {
        let mut state = self.files.remove(&c.key).unwrap_or_default();
        let fallback = c.mtime * 1000;
        let mut moved = false;
        if c.agent.whole_file() {
            if let Ok(Some(bytes)) = lines::read_whole(&c.path, parse::MAX_FILE) {
                let events = parse::file(c.agent, &bytes);
                self.store
                    .ingest(c.agent, &mut state, events, true, fallback, now);
                moved = true;
            }
        } else if let Ok(mut file) = lines::open(&c.path) {
            if c.len < state.offset {
                // Shorter than before: another log with the same name.
                state = FileState::default();
            }
            let mut pos = Position {
                offset: state.offset,
                skipping: state.skipping,
            };
            loop {
                let mut events = Vec::new();
                let agent = c.agent;
                let sidechain = c.sidechain;
                let done = lines::read_lines(&mut file, &mut pos, parse::MAX_LINE, &mut |line| {
                    if worth_parsing(agent, line) {
                        events.extend(if sidechain {
                            parse::sidechain_usage(line)
                        } else {
                            parse::line(agent, line)
                        });
                    }
                });
                self.store
                    .ingest(c.agent, &mut state, events, false, fallback, now);
                moved = true;
                match done {
                    Ok(done) if done.more => {
                        if !self.pause.is_zero() {
                            std::thread::sleep(self.pause);
                        }
                    }
                    _ => break,
                }
            }
            state.offset = pos.offset;
            state.skipping = pos.skipping;
        }
        // The size and time seen before reading: a log written to meanwhile is read again next time.
        state.len = c.len;
        state.mtime = c.mtime;
        self.files.insert(c.key.clone(), state);
        moved
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_private_via(path, &path.with_extension("json.tmp"), bytes)
}

/// Writes `bytes` to `temporary` and moves it over `path`; owner only.
pub(crate) fn write_private_via(
    path: &Path,
    temporary: &Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Whatever is there is not ours to reuse: another mode, another owner, a link. It is made anew.
    let _ = std::fs::remove_file(temporary);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temporary)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    written
}

/// Writes `bytes` to `path` for its owner only, leaving nothing behind whatever happens to the process: the file is made
/// with no name (`O_TMPFILE`), so a process that is killed halfway takes it with it, and is given its name once it is whole.
/// A reader never sees half a file; it may, for the moment between the old name going and the new one coming, find none.
/// Where the filesystem has no such files, the temporary file and the rename of [`write_private_via`] are used, and
/// removed if they fail.
pub(crate) fn write_private_unnamed(
    path: &Path,
    fallback: &Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, CWD, Mode, OFlags};
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let Some(dir) = path.parent() else {
        return write_private_via(path, fallback, bytes);
    };
    std::fs::create_dir_all(dir)?;
    let attempt = || -> std::io::Result<()> {
        let dir = std::fs::File::open(dir)?;
        let fd = rustix::fs::openat(
            &dir,
            ".",
            OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?;
        let mut file = std::fs::File::from(fd);
        file.write_all(bytes)?;
        let source = format!("/proc/self/fd/{}", file.as_raw_fd());
        for _ in 0..3 {
            match rustix::fs::linkat(CWD, &source, CWD, path, AtFlags::SYMLINK_FOLLOW) {
                Ok(()) => return Ok(()),
                // The old file (or a link someone put there) goes, and the name is taken again.
                Err(rustix::io::Errno::EXIST) => match std::fs::remove_file(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err),
                },
                Err(err) => return Err(err.into()),
            }
        }
        Err(std::io::Error::other("the name keeps being taken"))
    };
    attempt().or_else(|_| {
        write_private_via(path, fallback, bytes).inspect_err(|_| {
            let _ = std::fs::remove_file(fallback);
        })
    })
}

/// Removes the `*.tmp` files in `dir` that no one has written to for a minute: what a process killed halfway left.
pub fn sweep_stale(dir: &Path, now: std::time::SystemTime) -> usize {
    let mut removed = 0;
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let stale = path.extension().is_some_and(|e| e == "tmp")
            && entry.file_type().is_ok_and(|t| t.is_file())
            && entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(60));
        if stale && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn list(dir: &Path, depth: usize, found: &mut dyn FnMut(PathBuf)) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() {
            found(entry.path());
        } else if kind.is_dir() && depth > 0 {
            list(&entry.path(), depth - 1, found);
        }
    }
}

fn list_subagents(root: &Path, found: &mut dyn FnMut(PathBuf)) {
    for project in std::fs::read_dir(root).into_iter().flatten().flatten() {
        for session in std::fs::read_dir(project.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let dir = session.path().join("subagents");
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "jsonl")
                    && entry.file_type().is_ok_and(|k| k.is_file())
                {
                    found(path);
                }
            }
        }
    }
}

/// The scan thread reads with the disk's idle priority: it gets the disk only when nobody else wants it.
fn idle_io() {
    const IOPRIO_WHO_PROCESS: libc::c_long = 1;
    const IOPRIO_CLASS_IDLE: libc::c_long = 3;
    const IOPRIO_CLASS_SHIFT: u32 = 13;
    // SAFETY: a plain system call that takes three integers and touches no memory; `who` 0 is the calling thread. A
    // failure (an old kernel, a sandbox) only means the priority stays as it was.
    unsafe {
        libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            0 as libc::c_long,
            IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT,
        );
    }
}

/// Starts the thread that keeps the history up to date. Send on the returned channel to ask for a pass now (a log
/// changed); a pass is also made every quarter of an hour in case a change was missed, and never closer than a few
/// seconds to the last.
pub fn spawn(home: &Path, zone: Zone) -> (Sender<()>, Arc<Mutex<Usage>>) {
    let (wake, woken): (Sender<()>, Receiver<()>) = channel();
    let usage = Arc::new(Mutex::new(Usage {
        scanning: true,
        zone,
        ..Usage::default()
    }));
    let shared = usage.clone();
    let home = home.to_owned();
    let _ = std::thread::Builder::new()
        .name("agent-usage".into())
        .spawn(move || {
            // The lowest priority: this is bookkeeping, never worth a frame of anyone's.
            let _ = rustix::process::nice(19);
            idle_io();
            let mut scanner = Scanner::new(&home, Some(state_file(&home)), zone);
            scanner.pause = Duration::from_millis(2);
            let publish = |store: &Store, scanning: bool| {
                if let Ok(mut usage) = shared.lock() {
                    usage.show(store, scanning);
                }
            };
            // What the state file held is shown at once.
            publish(&scanner.store, true);
            scanner.scan(now_ms(), &mut |store| publish(store, true));
            scanner.save(true);
            publish(&scanner.store, false);
            scanner.pause = Duration::ZERO;
            loop {
                match woken.recv_timeout(REST) {
                    Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                // Writes that come close together are one pass.
                std::thread::sleep(MIN_GAP);
                while woken.try_recv().is_ok() {}
                if scanner.scan(now_ms(), &mut |store| publish(store, false)) {
                    publish(&scanner.store, false);
                }
                scanner.save(false);
            }
        });
    (wake, usage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::Tokens;
    use std::io::Write;

    /// 2026-11-01 12:00 UTC.
    const NOW: u64 = 1_793_534_400_000;

    fn home(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-agentd-scan-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn append(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    fn set_time(path: &Path, at: std::time::SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn at(secs: u64) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn claude_line(id: &str, ts: &str, cwd: &str, input: u64, output: u64) -> String {
        format!(
            r#"{{"type":"assistant","isSidechain":false,"timestamp":"{ts}","cwd":"{cwd}","message":{{"id":"{id}","model":"claude-sonnet-5-5","content":[{{"text":"SECRET"}}],"usage":{{"input_tokens":{input},"output_tokens":{output},"cache_read_input_tokens":50}}}}}}"#
        ) + "\n"
    }

    fn scan(scanner: &mut Scanner) -> bool {
        scanner.scan(NOW, &mut |_| {})
    }

    fn total(scanner: &Scanner) -> Tokens {
        scanner
            .store
            .day_rows()
            .iter()
            .fold(Tokens::default(), |sum, r| sum.plus(r.cell.tokens))
    }

    #[test]
    fn a_log_is_counted_once_and_then_only_for_what_it_gained() {
        let home = home("once");
        let log = home.join(".claude/projects/-p/s1.jsonl");
        append(
            &log,
            &claude_line("m1", "2026-11-01T07:00:00Z", "/home/u/code/api", 10, 5),
        );
        append(
            &log,
            &claude_line("m1", "2026-11-01T07:00:01Z", "/home/u/code/api", 10, 25),
        );
        append(&log, "{\"type\":\"user\"}\nnot json\n");
        set_time(&log, at(NOW / 1000));
        let mut scanner = Scanner::new(&home, None, Zone(0));
        assert!(scan(&mut scanner));
        assert_eq!(
            total(&scanner),
            Tokens {
                input: 10,
                output: 25,
                cache_read: 50,
                cache_write: 0
            }
        );
        assert_eq!(scanner.store.day_rows()[0].project, "api");
        // Nothing changed: nothing is read again.
        assert!(!scan(&mut scanner));
        // A line is added, and one that is only half written is left for later.
        append(
            &log,
            &claude_line("m2", "2026-11-01T08:00:00Z", "/home/u/code/api", 1, 1),
        );
        let half = claude_line("m3", "2026-11-01T08:00:01Z", "/home/u/code/api", 100, 100);
        append(&log, &half[..half.len() / 2]);
        set_time(&log, at(NOW / 1000));
        assert!(scan(&mut scanner));
        assert_eq!(total(&scanner).input, 11);
        append(&log, &half[half.len() / 2..]);
        set_time(&log, at(NOW / 1000));
        assert!(scan(&mut scanner));
        assert_eq!(total(&scanner).input, 111);
    }

    #[test]
    fn a_subagents_log_counts_and_so_does_each_other_agent() {
        let home = home("agents");
        let side = home.join(".claude/projects/-p/s1/subagents/agent-a.jsonl");
        append(
            &side,
            &claude_line("m1", "2026-11-01T07:00:00Z", "/home/u/code/api", 3, 4)
                .replace(r#""isSidechain":false"#, r#""isSidechain":true"#),
        );
        let codex = home.join(".codex/sessions/2026/11/01/rollout-2026-11-01T07-00-00-abc.jsonl");
        append(
            &codex,
            concat!(
                r#"{"timestamp":"2026-11-01T07:00:00.000Z","type":"session_meta","payload":{"id":"x","cwd":"/home/u/code/web"}}"#,
                "\n",
                r#"{"timestamp":"2026-11-01T07:00:00.500Z","type":"turn_context","payload":{"model":"gpt-5-codex"}}"#,
                "\n",
                r#"{"timestamp":"2026-11-01T07:00:05.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":50}}}}"#,
                "\n",
                r#"{"timestamp":"2026-11-01T07:00:06.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":50}}}}"#,
                "\n",
                r#"{"timestamp":"2026-11-01T07:00:09.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1500,"cached_input_tokens":900,"output_tokens":80}}}}"#,
                "\n",
            ),
        );
        let opencode = home.join(".local/share/opencode/storage/message/ses_1/msg_1.json");
        append(
            &opencode,
            r#"{"id":"msg_1","role":"assistant","modelID":"claude-sonnet-4-5","time":{"created":1793516401000,"completed":1793516409000},"path":{"cwd":"/home/u/code/cli"},"tokens":{"input":10,"output":20,"reasoning":5,"cache":{"read":300,"write":40}}}"#,
        );
        let copilot = home.join(".copilot/session-state/sess-1/events.jsonl");
        append(
            &copilot,
            concat!(
                r#"{"type":"session.start","timestamp":"2026-11-01T07:00:00.000Z","data":{"selectedModel":"gpt-5","context":{"cwd":"/home/u/code/site"}}}"#,
                "\n",
                r#"{"type":"assistant.message","timestamp":"2026-11-01T07:00:02.000Z","data":{"messageId":"m1","outputTokens":42}}"#,
                "\n",
            ),
        );
        for path in [&side, &codex, &opencode, &copilot] {
            set_time(path, at(NOW / 1000));
        }
        let mut scanner = Scanner::new(&home, None, Zone(0));
        assert!(scan(&mut scanner));
        let by_agent = |agent: Agent| {
            scanner
                .store
                .day_rows()
                .into_iter()
                .filter(|r| r.agent == agent)
                .collect::<Vec<_>>()
        };
        let claude = by_agent(Agent::Claude);
        assert_eq!(
            (claude[0].project.as_str(), claude[0].cell.tokens.input),
            ("api", 3)
        );
        let codex = by_agent(Agent::Codex);
        assert_eq!(codex.len(), 1);
        assert_eq!(
            (codex[0].project.as_str(), codex[0].model.as_str()),
            ("web", "gpt-5-codex")
        );
        // 1500 in with 900 of it cached: 600 fresh; the repeated total counts nothing; two requests.
        assert_eq!(
            (codex[0].cell.requests, codex[0].cell.tokens),
            (
                2,
                Tokens {
                    input: 600,
                    output: 80,
                    cache_read: 900,
                    cache_write: 0
                }
            )
        );
        let open = by_agent(Agent::OpenCode);
        assert_eq!(
            (
                open[0].project.as_str(),
                open[0].model.as_str(),
                open[0].cell.tokens.output
            ),
            ("cli", "claude-sonnet-4-5", 25)
        );
        let copilot = by_agent(Agent::Copilot);
        assert_eq!(
            (
                copilot[0].project.as_str(),
                copilot[0].model.as_str(),
                copilot[0].cell.tokens.output
            ),
            ("site", "gpt-5", 42)
        );
    }

    #[test]
    fn prefiltered_lines_never_reach_the_parser_and_the_search_is_exact() {
        assert!(contains(b"abc\"usage\"def", b"\"usage\""));
        assert!(contains(b"uuusage", b"usage"));
        assert!(!contains(b"usag", b"usage"));
        assert!(!contains(b"", b"x"));
        assert!(worth_parsing(Agent::Claude, br#"{"usage":{}}"#));
        assert!(!worth_parsing(Agent::Claude, br#"{"type":"attachment"}"#));
        assert!(worth_parsing(
            Agent::Codex,
            br#"{"payload":{"type":"token_count"}}"#
        ));
        assert!(!worth_parsing(
            Agent::Codex,
            br#"{"payload":{"type":"agent_message"}}"#
        ));
    }

    #[test]
    fn old_logs_are_not_read_and_a_replaced_log_is_read_again() {
        let home = home("old");
        let old = home.join(".claude/projects/-p/old.jsonl");
        append(
            &old,
            &claude_line("m1", "2026-06-01T07:00:00Z", "/home/u/x", 9, 9),
        );
        set_time(&old, at(NOW / 1000 - 100 * 86_400));
        let log = home.join(".claude/projects/-p/s1.jsonl");
        append(
            &log,
            &claude_line("m1", "2026-11-01T07:00:00Z", "/home/u/x", 10, 5),
        );
        set_time(&log, at(NOW / 1000));
        let mut scanner = Scanner::new(&home, None, Zone(0));
        scan(&mut scanner);
        assert_eq!(total(&scanner).input, 10);
        // The log is replaced by a shorter one: what it holds is new.
        std::fs::write(
            &log,
            claude_line("m9", "2026-11-01T09:00:00Z", "/home/u/x", 3, 1),
        )
        .unwrap();
        set_time(&log, at(NOW / 1000 + 5));
        assert!(scan(&mut scanner));
        assert_eq!(total(&scanner).input, 13);
    }

    #[test]
    fn the_state_file_keeps_the_counts_across_a_restart_and_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let home = home("state");
        let log = home.join(".claude/projects/-p/s1.jsonl");
        append(
            &log,
            &claude_line("m1", "2026-11-01T07:00:00Z", "/home/u/x", 10, 5),
        );
        set_time(&log, at(NOW / 1000));
        let state = home.join("state/autark/agent-usage.json");
        let mut first = Scanner::new(&home, Some(state.clone()), Zone(0));
        assert!(scan(&mut first));
        first.save(true);
        let mode = std::fs::metadata(&state).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let text = std::fs::read_to_string(&state).unwrap();
        assert!(!text.contains("SECRET"), "{text}");
        // A restart: the same log, not read again; and what it gains afterwards is added.
        let mut second = Scanner::new(&home, Some(state.clone()), Zone(0));
        assert_eq!(total(&second).input, 10);
        assert!(!scan(&mut second));
        assert_eq!(total(&second).input, 10);
        append(
            &log,
            &claude_line("m2", "2026-11-01T08:00:00Z", "/home/u/x", 1, 1),
        );
        set_time(&log, at(NOW / 1000));
        assert!(scan(&mut second));
        assert_eq!(total(&second).input, 11);
        // In another time zone the saved days do not line up: everything is read again from the logs.
        let third = Scanner::new(&home, Some(state.clone()), Zone(3600));
        assert_eq!(total(&third).input, 0);
        // A damaged or foreign state file is ignored.
        std::fs::write(&state, b"{ nonsense").unwrap();
        assert_eq!(total(&Scanner::new(&home, Some(state), Zone(0))).input, 0);
    }

    #[test]
    fn the_state_is_saved_during_a_long_first_pass_so_a_restart_does_not_start_over() {
        let home = home("midway");
        let state = home.join("state/autark/agent-usage.json");
        for i in 0..4 {
            let log = home.join(format!(".claude/projects/-p/s{i}.jsonl"));
            append(
                &log,
                &claude_line(&format!("m{i}"), "2026-11-01T07:00:00Z", "/home/u/x", 1, 1),
            );
            set_time(&log, at(NOW / 1000 - i));
        }
        let mut scanner = Scanner::new(&home, Some(state.clone()), Zone(0));
        scanner.publish_every = Duration::ZERO;
        let mut saved_during = 0;
        let mut calls = 0;
        scanner.scan(NOW, &mut |_| {
            calls += 1;
            saved_during += usize::from(state.exists());
        });
        // The first publish comes before anything is saved; the later ones find the file, and it holds what was read.
        assert!(calls >= 3, "{calls}");
        assert_eq!(saved_during, calls - 1);
        // The file written after the first log is what a restart cut off there finds: that log is counted, and the pass
        // that follows reads the other three and nothing twice.
        let mut resumed = Scanner::new(&home, Some(state), Zone(0));
        assert_eq!(total(&resumed).input, 1);
        assert!(scan(&mut resumed));
        assert_eq!(total(&resumed).input, 4);
    }

    #[test]
    fn a_stale_temporary_file_is_not_reused_and_the_state_stays_private() {
        use std::os::unix::fs::PermissionsExt;
        let home = home("tmp");
        let dir = home.join("state/autark");
        std::fs::create_dir_all(&dir).unwrap();
        let temporary = dir.join("agent-usage.json.tmp");
        std::fs::write(&temporary, b"left over").unwrap();
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&dir.join("agent-usage.json"), b"{}").unwrap();
        let mode = std::fs::metadata(dir.join("agent-usage.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(
            std::fs::read(dir.join("agent-usage.json")).unwrap(),
            b"{}".to_vec()
        );
        assert!(!temporary.exists());
    }

    #[test]
    fn a_file_written_with_no_name_leaves_nothing_beside_it_and_stays_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = home("unnamed").join("state/autark");
        let path = dir.join("claude-limits.json");
        for round in 0..5u8 {
            write_private_unnamed(
                &path,
                &dir.join("claude-limits.json.1.tmp"),
                &[b'0' + round],
            )
            .unwrap();
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"4".to_vec());
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["claude-limits.json"]);
    }

    #[test]
    fn a_failed_write_removes_its_temporary_file() {
        let dir = home("failed").join("state/autark");
        std::fs::create_dir_all(&dir).unwrap();
        // The name is a folder: the rename cannot succeed, and the temporary file must not stay.
        let path = dir.join("taken");
        std::fs::create_dir_all(path.join("inside")).unwrap();
        let temporary = dir.join("taken.1.tmp");
        assert!(write_private_via(&path, &temporary, b"x").is_err());
        assert!(!temporary.exists());
    }

    #[test]
    fn stale_temporary_files_are_swept_and_fresh_ones_and_other_files_stay() {
        use std::time::{Duration, SystemTime};
        let dir = home("sweep").join("state/autark");
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "claude-limits.json.1.tmp",
            "claude-limits.json.2.tmp",
            "claude-limits.json",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        // Now is two minutes later than the files: all are old enough.
        let later = SystemTime::now() + Duration::from_secs(120);
        assert_eq!(sweep_stale(&dir, later), 2);
        assert!(dir.join("claude-limits.json").exists());
        assert!(!dir.join("claude-limits.json.1.tmp").exists());
        // Fresh files are a writer at work.
        std::fs::write(dir.join("claude-limits.json.3.tmp"), b"x").unwrap();
        assert_eq!(sweep_stale(&dir, SystemTime::now()), 0);
        assert!(dir.join("claude-limits.json.3.tmp").exists());
    }

    #[test]
    fn the_bus_versions_move_only_for_the_table_that_changed() {
        let mut usage = Usage::default();
        let mut store = Store::new(Zone(0));
        let mut file = crate::history::FileState::default();
        usage.show(&store, true);
        let (v, d, h) = (usage.version, usage.days_version, usage.hours_version);
        // Nothing changed: nothing moves, not even for a second look.
        usage.show(&store, true);
        assert_eq!(
            (usage.version, usage.days_version, usage.hours_version),
            (v, d, h)
        );
        // Only the flag changed.
        usage.show(&store, false);
        assert_eq!((usage.days_version, usage.hours_version), (d, h));
        assert!(usage.version > v);
        // A message from now is on both tables; one from three days ago is on the days only.
        let message = |id: &str, at: u64| crate::tracker::Event::Message {
            id: id.into(),
            at: Some(at),
            model: Some("claude-sonnet-5-5".into()),
            tokens: Tokens {
                input: 1,
                ..Tokens::default()
            },
        };
        store.ingest(
            Agent::Claude,
            &mut file,
            vec![message("a", NOW)],
            false,
            NOW,
            NOW,
        );
        let (v, d, h) = (usage.version, usage.days_version, usage.hours_version);
        usage.show(&store, false);
        assert!(usage.days_version > d && usage.hours_version > h && usage.version > v);
        store.ingest(
            Agent::Claude,
            &mut file,
            vec![message("b", NOW - 3 * 86_400_000)],
            false,
            NOW,
            NOW,
        );
        let (d, h) = (usage.days_version, usage.hours_version);
        usage.show(&store, false);
        assert!(usage.days_version > d);
        assert_eq!(usage.hours_version, h);
    }

    #[test]
    fn the_logs_remembered_are_capped_and_the_forgotten_are_never_read_again() {
        let home = home("cap");
        let mut scanner = Scanner::new(&home, None, Zone(0));
        for i in 0..3 {
            let log = home.join(format!(".claude/projects/-p/s{i}.jsonl"));
            append(
                &log,
                &claude_line(&format!("m{i}"), "2026-11-01T07:00:00Z", "/home/u/x", 1, 1),
            );
            set_time(&log, at(NOW / 1000 - 10 + i));
        }
        scan(&mut scanner);
        assert_eq!((scanner.files.len(), total(&scanner).input), (3, 3));
        // Room for two: the oldest log is forgotten, and a scan does not take it for a new log and count it again.
        scanner.forget_beyond(2);
        assert_eq!(scanner.files.len(), 2);
        scan(&mut scanner);
        assert_eq!((scanner.files.len(), total(&scanner).input), (2, 3));
        // A log that is gone is forgotten too.
        std::fs::remove_file(home.join(".claude/projects/-p/s2.jsonl")).unwrap();
        scan(&mut scanner);
        assert_eq!(scanner.files.len(), 1);
    }
}
