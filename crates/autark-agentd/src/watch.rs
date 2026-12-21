//! inotify on the agents' folders: a wake-up when a log is written, and nothing in between. (rustix has inotify; no other
//! crate is needed.)
//!
//! A folder that does not exist yet (`~/.codex` before Codex is first run) is waited for: its nearest existing ancestor is
//! watched for the next name down to appear, and the watches are made again when it does.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

use crate::agent::Agent;

/// The most folders watched. The kernel's own limit (`fs.inotify.max_user_watches`) can be lower.
pub const MAX_WATCHES: usize = 4096;

/// What a read of the inotify descriptor found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Batch {
    /// Files written or put in place, each once.
    pub files: Vec<PathBuf>,
    /// A folder appeared (or events were lost): look again at what exists and watch it.
    pub rescan: bool,
}

enum Kind {
    /// A folder with logs in it, or on the way to one at the given depth below its root.
    Logs,
    /// An ancestor of a root that does not exist yet: only these names appearing matter.
    Waiting(HashSet<OsString>),
}

pub struct Watcher {
    fd: OwnedFd,
    home: PathBuf,
    dirs: HashMap<i32, (PathBuf, Kind)>,
    by_path: HashMap<PathBuf, i32>,
    /// Folders the kernel would not watch (limit reached): said once.
    pub refused: usize,
}

fn subdirs(path: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

impl Watcher {
    pub fn new(home: &Path) -> io::Result<Watcher> {
        Ok(Watcher {
            fd: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?,
            home: home.to_owned(),
            dirs: HashMap::new(),
            by_path: HashMap::new(),
            refused: 0,
        })
    }

    pub fn fd(&self) -> &OwnedFd {
        &self.fd
    }

    fn add(&mut self, path: &Path, flags: WatchFlags, kind: Kind) {
        if self.by_path.contains_key(path) {
            // Already watched; a waiting ancestor may now wait for other names.
            return;
        }
        if self.dirs.len() >= MAX_WATCHES {
            self.refused += 1;
            return;
        }
        match inotify::add_watch(&self.fd, path, flags | WatchFlags::ONLYDIR) {
            Ok(wd) => {
                self.dirs.insert(wd, (path.to_owned(), kind));
                self.by_path.insert(path.to_owned(), wd);
            }
            Err(_) => self.refused += 1,
        }
    }

    /// Watches everything that exists now: each agent's folders, and for those that are missing their nearest existing
    /// ancestor. Safe to call again; what is watched already is kept. Returns the log folders newly watched.
    pub fn rescan(&mut self) -> Vec<PathBuf> {
        let before: HashSet<PathBuf> = self.by_path.keys().cloned().collect();
        let logs = WatchFlags::CREATE
            | WatchFlags::MODIFY
            | WatchFlags::CLOSE_WRITE
            | WatchFlags::MOVED_TO;
        let waiting = WatchFlags::CREATE | WatchFlags::MOVED_TO;
        for agent in Agent::ALL {
            let root = agent.root(&self.home);
            if root.is_dir() {
                let mut level = vec![root];
                for depth in 0..=agent.depth() {
                    let mut next = Vec::new();
                    for dir in level {
                        self.add(&dir, logs, Kind::Logs);
                        if depth < agent.depth() {
                            next.extend(subdirs(&dir));
                        }
                    }
                    level = next;
                }
            } else {
                // The nearest ancestor that exists, and the name below it that is awaited.
                let mut missing = root.clone();
                while let Some(parent) = missing.parent().map(Path::to_owned) {
                    if parent.is_dir() {
                        let name = missing.file_name().map(OsString::from);
                        if let Some(name) = name
                            && !self.by_path.contains_key(&parent)
                        {
                            self.add(&parent, waiting, Kind::Waiting(HashSet::from([name])));
                        } else if let Some(name) = missing.file_name().map(OsString::from)
                            && let Some(wd) = self.by_path.get(&parent)
                            && let Some((_, Kind::Waiting(names))) = self.dirs.get_mut(wd)
                        {
                            names.insert(name);
                        }
                        break;
                    }
                    missing = parent;
                }
            }
        }
        let mut added: Vec<PathBuf> = self
            .by_path
            .keys()
            .filter(|p| !before.contains(*p))
            .cloned()
            .collect();
        added.sort();
        added
    }

    /// Reads the events that are waiting. Does not block.
    pub fn read(&mut self) -> io::Result<Batch> {
        let mut batch = Batch::default();
        let mut seen = HashSet::new();
        let mut buffer = [std::mem::MaybeUninit::<u8>::uninit(); 8192];
        let mut gone = Vec::new();
        {
            let mut reader = inotify::Reader::new(self.fd.as_fd(), &mut buffer);
            loop {
                let event = match reader.next() {
                    Ok(event) => event,
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(err) => return Err(err.into()),
                };
                let flags = event.events();
                if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                    batch.rescan = true;
                    continue;
                }
                let Some((dir, kind)) = self.dirs.get(&event.wd()) else {
                    continue;
                };
                if flags
                    .intersects(ReadFlags::IGNORED | ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF)
                {
                    gone.push(event.wd());
                    batch.rescan = true;
                    continue;
                }
                let Some(name) = event.file_name().map(|n| {
                    <OsString as std::os::unix::ffi::OsStringExt>::from_vec(n.to_bytes().to_vec())
                }) else {
                    continue;
                };
                match kind {
                    Kind::Waiting(names) => batch.rescan |= names.contains(&name),
                    Kind::Logs => {
                        let path = dir.join(&name);
                        let is_dir = flags.contains(ReadFlags::ISDIR);
                        if is_dir {
                            // A new project or day folder.
                            batch.rescan = true;
                        } else if seen.insert(path.clone()) {
                            batch.files.push(path);
                        }
                    }
                }
            }
        }
        for wd in gone {
            if let Some((path, _)) = self.dirs.remove(&wd) {
                self.by_path.remove(&path);
            }
        }
        Ok(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn home(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-agentd-watch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Reads until `done` says the batch has what is wanted (events can arrive in pieces), for up to two seconds.
    fn until(watcher: &mut Watcher, done: impl Fn(&Batch) -> bool) -> Batch {
        let mut all = Batch::default();
        for _ in 0..100 {
            let part = watcher.read().unwrap();
            all.files.extend(part.files);
            all.rescan |= part.rescan;
            if done(&all) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        all
    }

    #[test]
    fn a_write_to_a_log_wakes_the_watcher_with_its_path() {
        let home = home("write");
        let project = home.join(".claude/projects/p1");
        std::fs::create_dir_all(&project).unwrap();
        let mut watcher = Watcher::new(&home).unwrap();
        watcher.rescan();
        std::fs::File::create(project.join("s1.jsonl"))
            .unwrap()
            .write_all(b"{}\n")
            .unwrap();
        let batch = until(&mut watcher, |b| !b.files.is_empty());
        assert_eq!(batch.files, [project.join("s1.jsonl")]);
        assert!(!batch.rescan);
        assert_eq!(
            watcher.read().unwrap(),
            Batch::default(),
            "nothing more waiting"
        );
    }

    #[test]
    fn a_new_project_folder_asks_for_a_rescan_and_is_then_watched() {
        let home = home("project");
        std::fs::create_dir_all(home.join(".claude/projects")).unwrap();
        let mut watcher = Watcher::new(&home).unwrap();
        watcher.rescan();
        let new = home.join(".claude/projects/p2");
        std::fs::create_dir(&new).unwrap();
        assert!(until(&mut watcher, |b| b.rescan).rescan);
        assert_eq!(watcher.rescan(), std::slice::from_ref(&new));
        std::fs::write(new.join("s.jsonl"), "{}\n").unwrap();
        assert_eq!(
            until(&mut watcher, |b| !b.files.is_empty()).files,
            [new.join("s.jsonl")]
        );
    }

    #[test]
    fn a_folder_that_does_not_exist_yet_is_waited_for_and_then_watched() {
        let home = home("late");
        let mut watcher = Watcher::new(&home).unwrap();
        assert!(
            watcher.rescan().contains(&home),
            "the home folder is watched for .claude, .codex and the others"
        );
        // An unrelated name appearing in the home folder is not a reason to look.
        std::fs::write(home.join("unrelated"), "").unwrap();
        assert!(!until(&mut watcher, |b| b.rescan).rescan);
        std::fs::create_dir_all(home.join(".codex/sessions/2026/11/01")).unwrap();
        // Only the top of the new tree is seen as created; the rest is found by the rescan.
        assert!(until(&mut watcher, |b| b.rescan).rescan);
        let added = watcher.rescan();
        assert!(
            added.contains(&home.join(".codex/sessions/2026/11/01")),
            "{added:?}"
        );
        let log = home.join(".codex/sessions/2026/11/01/rollout-1.jsonl");
        std::fs::write(&log, "{}\n").unwrap();
        assert_eq!(until(&mut watcher, |b| !b.files.is_empty()).files, [log]);
    }

    #[test]
    fn many_writes_to_one_file_are_one_path() {
        let home = home("coalesce");
        let project = home.join(".claude/projects/p");
        std::fs::create_dir_all(&project).unwrap();
        let mut watcher = Watcher::new(&home).unwrap();
        watcher.rescan();
        let mut file = std::fs::File::create(project.join("s.jsonl")).unwrap();
        for _ in 0..20 {
            file.write_all(b"{}\n").unwrap();
        }
        let batch = until(&mut watcher, |b| !b.files.is_empty());
        std::thread::sleep(std::time::Duration::from_millis(50));
        let more = watcher.read().unwrap();
        assert_eq!(
            batch.files.len() + more.files.len(),
            1 + usize::from(!more.files.is_empty())
        );
        assert!(batch.files.iter().all(|f| f.ends_with("s.jsonl")));
    }
}
