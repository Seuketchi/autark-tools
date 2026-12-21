//! Out-of-memory kills: when the kernel kills an app because memory ran out, the user is told which app it was. Until
//! now it happened in silence (the journal had it, nothing on screen). It looks at the user's cgroups every few seconds:
//! one small file, and the whole tree only when that file says something was killed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The `oom_kill` count of a `memory.events` file.
pub fn kills(events: &str) -> u64 {
    events
        .lines()
        .find_map(|line| line.strip_prefix("oom_kill "))
        .and_then(|count| count.trim().parse().ok())
        .unwrap_or(0)
}

/// What has been seen of the kills under one cgroup.
#[derive(Default)]
pub struct Watch {
    total: u64,
    /// Each cgroup's own kills (`memory.events.local`), by its folder.
    each: HashMap<PathBuf, u64>,
}

impl Watch {
    /// Takes what has been killed so far as known, so only kills from now on are told.
    pub fn start(root: &Path) -> Self {
        let mut watch = Self::default();
        watch.look(root);
        watch
    }

    /// The cgroup folders (their last part, the unit) where something was killed since the last look. A kill in a
    /// cgroup that is already gone (the whole app was killed) is an empty name.
    pub fn look(&mut self, root: &Path) -> Vec<String> {
        let total = read(&root.join("memory.events")).map_or(0, |events| kills(&events));
        if total <= self.total {
            self.total = total;
            return Vec::new();
        }
        let grew = total - self.total;
        self.total = total;
        let mut found = Vec::new();
        let mut seen = HashMap::new();
        walk(root, &mut |dir| {
            let count = read(&dir.join("memory.events.local")).map_or(0, |events| kills(&events));
            if count > self.each.get(dir).copied().unwrap_or(0) {
                found.push(
                    dir.file_name()
                        .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
                );
            }
            seen.insert(dir.to_path_buf(), count);
        });
        self.each = seen;
        if found.is_empty() && grew > 0 {
            found.push(String::new());
        }
        found
    }
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn walk(dir: &Path, each: &mut impl FnMut(&Path)) {
    each(dir);
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(&entry.path(), each);
            }
        }
    }
}

/// The notice for a kill: the app's name when it is known.
pub fn notice(app: Option<&str>) -> (String, String) {
    let summary = match app {
        Some(app) => format!("{app} was closed: memory ran out"),
        None => "An app was closed: memory ran out".to_owned(),
    };
    let body = "The system stopped it to keep the laptop running. Unsaved work in it may be lost."
        .to_owned();
    (summary, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(kills: u64) -> String {
        format!("low 0\nhigh 0\nmax 3\noom 1\noom_kill {kills}\noom_group_kill 0\n")
    }

    #[test]
    fn reads_the_kill_count() {
        assert_eq!(kills(&events(4)), 4);
        assert_eq!(kills(""), 0);
    }

    #[test]
    fn a_kill_names_the_cgroup_it_was_in_or_none_when_it_is_gone() {
        let root = std::env::temp_dir().join(format!("stats-oom-{}", std::process::id()));
        let app = root.join("app.slice/app-autark-figma-1a2b3c4d.scope");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(root.join("memory.events"), events(1)).unwrap();
        std::fs::write(app.join("memory.events.local"), events(1)).unwrap();
        // A kill from before is not told.
        let mut watch = Watch::start(&root);
        assert!(watch.look(&root).is_empty());
        std::fs::write(root.join("memory.events"), events(2)).unwrap();
        std::fs::write(app.join("memory.events.local"), events(2)).unwrap();
        assert_eq!(watch.look(&root), ["app-autark-figma-1a2b3c4d.scope"]);
        // The app's cgroup went with it.
        std::fs::remove_file(app.join("memory.events.local")).unwrap();
        std::fs::write(root.join("memory.events"), events(3)).unwrap();
        assert_eq!(watch.look(&root), [String::new()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_notice_names_the_app_when_it_can() {
        assert_eq!(notice(Some("Figma")).0, "Figma was closed: memory ran out");
        assert_eq!(notice(None).0, "An app was closed: memory ran out");
    }
}
