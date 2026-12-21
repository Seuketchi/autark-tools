//! Claude's plan limits, from the one place Claude Code hands them out: the JSON it gives a `statusLine` command on
//! stdin (`rate_limits.five_hour` and `rate_limits.seven_day`, each with `used_percentage` and `resets_at`). The logs do
//! not hold them, so without this the Island shows a dash for Claude's Session and Week.
//!
//! It is opt-in. `autark-agentd statusline` is the command to put in Claude Code's settings (see
//! `docs/island-agents-features.md`): it reads that JSON, keeps **only those numbers** in a private state file
//! (`$XDG_STATE_HOME/autark/claude-limits.json`, mode 0600), prints one short line for Claude Code's status bar and exits.
//! The daemon reads the file when it changes and shows the two windows like any other agent's.
//!
//! The helper never fails Claude Code: whatever it is given, it exits 0, and a line it cannot use costs nothing.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::tracker::Window;

/// The most of stdin that is read (the JSON is a few kilobytes).
const MAX_INPUT: u64 = 1024 * 1024;
/// The state file is not read if it is larger than this (it holds two windows).
const MAX_FILE: usize = 4096;

/// One window: share used in tenths of a percent (0–1000), and when it renews in seconds since the epoch (0 if not
/// said).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub used_tenths: u32,
    pub resets_at: u64,
}

/// What the status line command was told, reduced to numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    /// When it was told, milliseconds since the epoch.
    pub at: u64,
    pub five_hour: Option<Slot>,
    pub seven_day: Option<Slot>,
}

/// The windows in the shape the tracker keeps them: the five-hour one is 300 minutes, the weekly one 10080.
impl Reading {
    pub fn windows(&self) -> Vec<Window> {
        [(300, self.five_hour), (10_080, self.seven_day)]
            .into_iter()
            .filter_map(|(minutes, slot)| {
                let slot = slot?;
                Some(Window {
                    minutes,
                    used_tenths: slot.used_tenths.min(1000),
                    resets_at: slot.resets_at,
                })
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.five_hour.is_none() && self.seven_day.is_none()
    }
}

// What is read of the input: nothing but these fields, and a field of the wrong type is absent and costs the others
// nothing.
#[derive(Deserialize)]
struct Input {
    #[serde(default, deserialize_with = "crate::parse::lenient")]
    rate_limits: Option<Limits>,
}

#[derive(Deserialize)]
struct Limits {
    #[serde(default, deserialize_with = "crate::parse::lenient")]
    five_hour: Option<Raw>,
    #[serde(default, deserialize_with = "crate::parse::lenient")]
    seven_day: Option<Raw>,
}

#[derive(Deserialize)]
struct Raw {
    used_percentage: Option<f64>,
    resets_at: Option<f64>,
}

fn slot(raw: Raw) -> Option<Slot> {
    let used = raw.used_percentage.filter(|p| p.is_finite() && *p >= 0.0)?;
    let resets_at = raw
        .resets_at
        .filter(|t| t.is_finite() && *t >= 0.0 && *t < 1e12)
        .map_or(0, |t| t as u64);
    Some(Slot {
        used_tenths: (used * 10.0).round().min(1000.0) as u32,
        resets_at,
    })
}

/// What the input says of the limits; nothing for input that is not JSON or has no `rate_limits` (they are only there
/// for claude.ai subscribers, after the session's first answer, and each window can be missing).
pub fn parse(input: &[u8], now_ms: u64) -> Reading {
    let Ok(input) = serde_json::from_slice::<Input>(input) else {
        return Reading::default();
    };
    let Some(limits) = input.rate_limits else {
        return Reading::default();
    };
    Reading {
        at: now_ms,
        five_hour: limits.five_hour.and_then(slot),
        seven_day: limits.seven_day.and_then(slot),
    }
}

/// The line Claude Code shows: `5h 23% · 7d 41%`, with what is not known left out.
pub fn render(reading: &Reading) -> String {
    let part = |label: &str, slot: Option<Slot>| {
        slot.map(|s| format!("{label} {}%", (s.used_tenths + 5) / 10))
    };
    [part("5h", reading.five_hour), part("7d", reading.seven_day)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// `autark/claude-limits.json` in the state folder (`$XDG_STATE_HOME`, see [`crate::scan::state_dir`]).
pub fn file(state_dir: &Path) -> PathBuf {
    state_dir.join("autark/claude-limits.json")
}

/// The reading in the state file, if there is one that makes sense.
pub fn load(path: &Path) -> Option<Reading> {
    let bytes = crate::lines::read_whole(path, MAX_FILE).ok()??;
    let reading: Reading = serde_json::from_slice(&bytes).ok()?;
    (!reading.is_empty()).then_some(reading)
}

/// The reading in the file if the file is not the one `seen` stands for (its time and size), which it then becomes. A look
/// is one `stat`.
pub fn poll(path: &Path, seen: &mut Option<(std::time::SystemTime, u64)>) -> Option<Reading> {
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (meta.modified().ok()?, meta.len());
    if *seen == Some(stamp) {
        return None;
    }
    *seen = Some(stamp);
    load(path)
}

/// Saves a reading, atomically and for its owner only. The temporary file has the process's own name: several Claude
/// Code windows may run the command at once.
pub fn save(path: &Path, reading: &Reading) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(reading).map_err(std::io::Error::other)?;
    let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
    crate::scan::write_private_unnamed(path, &temporary, &bytes)
}

/// The command: stdin in, one line out, a state file written when the input had limits. Always succeeds.
pub fn run(state_dir: &Path, mut input: impl Read, now_ms: u64) -> String {
    let mut bytes = Vec::new();
    let _ = input.by_ref().take(MAX_INPUT).read_to_end(&mut bytes);
    let reading = parse(&bytes, now_ms);
    if reading.is_empty() {
        // Nothing to report: the file keeps the last reading, and the status line stays empty.
        return String::new();
    }
    let path = file(state_dir);
    let _ = save(&path, &reading);
    // A command that Claude Code cut short may have left a temporary file: they go once they are a minute old.
    if let Some(dir) = path.parent() {
        crate::scan::sweep_stale(dir, std::time::SystemTime::now());
    }
    render(&reading)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_793_534_400_000;

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "autark-agentd-statusline-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const FULL: &str = r#"{"session_id":"x","transcript_path":"/home/u/SECRET.jsonl","model":{"display_name":"SECRET"},"rate_limits":{"five_hour":{"used_percentage":23.5,"resets_at":1793545000},"seven_day":{"used_percentage":41.2,"resets_at":1794000000}}}"#;

    #[test]
    fn both_windows_become_tenths_and_the_line_says_them() {
        let reading = parse(FULL.as_bytes(), NOW);
        assert_eq!(
            reading,
            Reading {
                at: NOW,
                five_hour: Some(Slot {
                    used_tenths: 235,
                    resets_at: 1_793_545_000
                }),
                seven_day: Some(Slot {
                    used_tenths: 412,
                    resets_at: 1_794_000_000
                }),
            }
        );
        assert_eq!(render(&reading), "5h 24% · 7d 41%");
        assert_eq!(
            reading.windows(),
            [
                Window {
                    minutes: 300,
                    used_tenths: 235,
                    resets_at: 1_793_545_000
                },
                Window {
                    minutes: 10_080,
                    used_tenths: 412,
                    resets_at: 1_794_000_000
                },
            ]
        );
    }

    #[test]
    fn a_missing_wrong_or_impossible_part_is_left_out_and_never_an_error() {
        // Only the week; the five-hour one is not there (Claude Code drops a window once it renewed).
        let week = r#"{"rate_limits":{"seven_day":{"used_percentage":10,"resets_at":1794000000}}}"#;
        let reading = parse(week.as_bytes(), NOW);
        assert_eq!(reading.five_hour, None);
        assert_eq!(render(&reading), "7d 10%");
        // Not JSON, no limits (a non-subscriber), a block of the wrong type, a window of the wrong type.
        for input in [
            "",
            "garbage",
            "{}",
            r#"{"rate_limits":null}"#,
            r#"{"rate_limits":"x"}"#,
            r#"{"rate_limits":{"five_hour":"x","seven_day":5}}"#,
            r#"{"rate_limits":{"five_hour":{"used_percentage":"high"}}}"#,
            r#"{"rate_limits":{"five_hour":{"used_percentage":-4}}}"#,
        ] {
            let reading = parse(input.as_bytes(), NOW);
            assert!(reading.is_empty(), "{input}");
            assert_eq!(render(&reading), "");
        }
        // A percentage over a hundred stays a full window; a renewal time that is nonsense reads as not said.
        let over = r#"{"rate_limits":{"five_hour":{"used_percentage":180,"resets_at":-5}}}"#;
        assert_eq!(
            parse(over.as_bytes(), NOW).five_hour,
            Some(Slot {
                used_tenths: 1000,
                resets_at: 0
            })
        );
        // One window of the wrong type does not take the other with it.
        let mixed = r#"{"rate_limits":{"five_hour":{"used_percentage":"x"},"seven_day":{"used_percentage":20,"resets_at":1794000000}}}"#;
        let reading = parse(mixed.as_bytes(), NOW);
        assert_eq!(
            (reading.five_hour, reading.seven_day.is_some()),
            (None, true)
        );
    }

    #[test]
    fn the_command_keeps_only_the_numbers_in_a_private_file_and_prints_the_line() {
        use std::os::unix::fs::PermissionsExt;
        let home = home("run");
        let line = run(&home, FULL.as_bytes(), NOW);
        assert_eq!(line, "5h 24% · 7d 41%");
        let path = file(&home);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("SECRET") && !text.contains("session_id"),
            "{text}"
        );
        assert_eq!(load(&path), Some(parse(FULL.as_bytes(), NOW)));
        // Input without limits prints nothing and leaves the last reading alone.
        assert_eq!(run(&home, "{}".as_bytes(), NOW + 1), "");
        assert_eq!(load(&path).unwrap().at, NOW);
        // No temporary file is left behind.
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }

    #[test]
    fn the_file_is_read_again_only_when_it_changed() {
        let home = home("poll");
        let path = file(&home);
        let mut seen = None;
        assert_eq!(poll(&path, &mut seen), None);
        run(&home, FULL.as_bytes(), NOW);
        assert_eq!(poll(&path, &mut seen).unwrap().at, NOW);
        assert_eq!(poll(&path, &mut seen), None);
        // Written again with a later time (the size is the same, the time is not).
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        run(&home, FULL.as_bytes(), NOW + 1);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(poll(&path, &mut seen).unwrap().at, NOW + 1);
        assert_eq!(poll(&path, &mut seen), None);
    }

    #[test]
    fn a_damaged_or_empty_state_file_is_no_reading() {
        let home = home("damaged");
        let path = file(&home);
        assert_eq!(load(&path), None);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{ nonsense").unwrap();
        assert_eq!(load(&path), None);
        std::fs::write(&path, br#"{"at":5,"five_hour":null,"seven_day":null}"#).unwrap();
        assert_eq!(load(&path), None);
    }
}
