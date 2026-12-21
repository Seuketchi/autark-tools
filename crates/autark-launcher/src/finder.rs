//! Files and folders by name, under the home folder. Nothing is indexed and nothing watches: a search walks the folders
//! breadth first (the near ones first) when a query is typed, on a thread of its own, and stops at a time limit, a count, a
//! depth, or when the next keystroke makes it moot. Hidden folders and the ones that only hold what a tool made
//! (`node_modules`, `target`, caches) are not entered.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// How deep under the root to look, how many entries to look at, how long to look, and how many to give back.
pub const DEPTH: usize = 7;
pub const VISIT: usize = 150_000;
pub const BUDGET: Duration = Duration::from_millis(400);
pub const MOST: usize = 6;

/// Folders whose insides are not what one looks for by name.
const SKIPPED: &[&str] = &[
    "node_modules",
    "target",
    "__pycache__",
    "venv",
    "site-packages",
    "build",
    "dist",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub folder: bool,
}

/// How well `name` matches the typed words (lower case): every word has to be in the name, and starting it, or one of its
/// words, counts for more. Nothing when a word is missing.
pub fn score(name: &str, words: &[&str]) -> Option<u32> {
    let name = name.to_lowercase();
    let mut total = 0;
    for word in words {
        let at = name.find(word)?;
        total += if at == 0 {
            4
        } else if name[..at].ends_with(|c: char| !c.is_alphanumeric()) {
            3
        } else {
            1
        };
    }
    // A name that is no more than what was typed is the one meant.
    let stem = name
        .rsplit_once('.')
        .map_or(name.as_str(), |(stem, _)| stem);
    if words.len() == 1 && (stem == words[0] || name == words[0]) {
        total += 4;
    }
    Some(total)
}

/// Looks under `root` for names matching `query`, best first. `cancel` is looked at as it goes.
pub fn find(root: &Path, query: &str, cancel: &AtomicBool) -> Vec<Found> {
    find_within(root, query, cancel, DEPTH, VISIT, BUDGET)
}

fn find_within(
    root: &Path,
    query: &str,
    cancel: &AtomicBool,
    depth: usize,
    visit: usize,
    budget: Duration,
) -> Vec<Found> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let started = Instant::now();
    let mut seen = 0;
    let mut hits: Vec<(u32, usize, Option<SystemTime>, Found)> = Vec::new();
    let mut level = vec![root.to_path_buf()];
    'levels: for at in 0..=depth {
        let mut next = Vec::new();
        for folder in level {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                seen += 1;
                if seen > visit
                    || cancel.load(Ordering::Relaxed)
                    || (seen % 256 == 0 && started.elapsed() > budget)
                {
                    break 'levels;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let folder_entry = kind.is_dir();
                if let Some(score) = score(&name, &words) {
                    let modified = entry.metadata().ok().and_then(|meta| meta.modified().ok());
                    hits.push((
                        score,
                        at,
                        modified,
                        Found {
                            path: entry.path(),
                            folder: folder_entry,
                        },
                    ));
                }
                // A link to a folder is not followed, so a loop cannot trap the walk.
                if folder_entry && at < depth && !SKIPPED.contains(&name.as_str()) {
                    next.push(entry.path());
                }
            }
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    // The best name first, then the nearer, then the newer.
    hits.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.cmp(&b.1))
            .then(b.2.cmp(&a.2))
            .then(a.3.path.cmp(&b.3.path))
    });
    hits.into_iter()
        .take(MOST)
        .map(|(_, _, _, found)| found)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A fresh folder under the temp dir, for one test.
    fn tree(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("autark-finder-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    fn names(found: &[Found]) -> Vec<String> {
        found
            .iter()
            .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_name_matches_by_start_by_word_and_by_inclusion_and_a_missing_word_fails() {
        assert!(score("Report.pdf", &["report"]) > score("my report.pdf", &["report"]));
        assert!(score("my report.pdf", &["report"]) > score("myreport.pdf", &["report"]));
        assert!(score("myreport.pdf", &["report"]).is_some());
        assert_eq!(score("notes.txt", &["report"]), None);
        assert!(score("tax report 2026.pdf", &["tax", "2026"]).is_some());
        assert_eq!(score("tax report.pdf", &["tax", "2026"]), None);
    }

    #[test]
    fn files_and_folders_are_found_by_name_anywhere_under_the_root() {
        let root = tree("find");
        touch(&root.join("docs/Budget 2026.ods"));
        touch(&root.join("a/b/c/budget-old.txt"));
        touch(&root.join("other.txt"));
        fs::create_dir_all(root.join("budget-folder")).unwrap();
        let cancel = AtomicBool::new(false);
        let found = find(&root, "budget", &cancel);
        let mut got = names(&found);
        got.sort();
        assert_eq!(got, ["Budget 2026.ods", "budget-folder", "budget-old.txt"]);
        assert!(found.iter().any(|f| f.folder));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hidden_and_tool_folders_are_not_entered_and_hidden_files_are_not_found() {
        let root = tree("skip");
        touch(&root.join(".cache/secret.txt"));
        touch(&root.join("node_modules/pkg/secret.js"));
        touch(&root.join("target/debug/secret.rs"));
        touch(&root.join(".secret-hidden.txt"));
        touch(&root.join("keep/secret-visible.txt"));
        let cancel = AtomicBool::new(false);
        assert_eq!(
            names(&find(&root, "secret", &cancel)),
            ["secret-visible.txt"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_nearer_and_the_better_named_come_first() {
        let root = tree("rank");
        touch(&root.join("a/b/c/report.txt"));
        touch(&root.join("report.txt"));
        touch(&root.join("a/old report.txt"));
        let cancel = AtomicBool::new(false);
        let found = find(&root, "report", &cancel);
        assert_eq!(found[0].path, root.join("report.txt"));
        assert_eq!(found[1].path, root.join("a/b/c/report.txt"));
        assert_eq!(found[2].path, root.join("a/old report.txt"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_walk_stops_at_its_depth_and_when_cancelled_and_gives_at_most_a_few() {
        let root = tree("limits");
        touch(&root.join("a/b/c/deep-file.txt"));
        touch(&root.join("shallow-file.txt"));
        let cancel = AtomicBool::new(false);
        let found = find_within(&root, "file", &cancel, 1, VISIT, BUDGET);
        assert_eq!(names(&found), ["shallow-file.txt"]);
        cancel.store(true, Ordering::Relaxed);
        assert!(find(&root, "file", &cancel).is_empty());
        let cancel = AtomicBool::new(false);
        for n in 0..20 {
            touch(&root.join(format!("many-{n}.txt")));
        }
        assert_eq!(find(&root, "many", &cancel).len(), MOST);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_link_to_a_folder_is_not_followed() {
        let root = tree("link");
        touch(&root.join("real/inside-file.txt"));
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(find(&root, "inside", &cancel).len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_query_finds_nothing() {
        let root = tree("empty");
        touch(&root.join("a.txt"));
        assert!(find(&root, "  ", &AtomicBool::new(false)).is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
