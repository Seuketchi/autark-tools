//! Following `alerts.toml` while the service runs, so a change in Settings applies without a restart.
//!
//! An inotify watch, read through the async reactor: the service sleeps in `poll` until a file really changes, and nothing
//! here runs on a timer. The watch is on the *directory* of each file, since Settings (and editors) save by renaming a
//! new file over the old one, which a watch on the file itself would not follow. A directory that is not there yet (no
//! `~/.config/autark` on a fresh account) is waited for through the directory above it.

use std::ffi::{OsStr, OsString};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_io::{Async, Timer};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;

/// Writes come as a burst (a create, a write, a rename): one reload a moment after the last.
const SETTLE: Duration = Duration::from_millis(120);

pub struct Follower {
    inotify: Async<OwnedFd>,
    paths: Vec<PathBuf>,
    /// The names that matter in a watched directory: the files themselves, and the directories that hold them.
    names: Vec<OsString>,
}

impl Follower {
    pub fn new(paths: Vec<PathBuf>) -> io::Result<Self> {
        let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
        let names = paths
            .iter()
            .flat_map(|path| [Some(path.as_path()), path.parent()])
            .flatten()
            .filter_map(Path::file_name)
            .map(OsStr::to_os_string)
            .collect();
        let follower = Self {
            inotify: Async::new(fd)?,
            paths,
            names,
        };
        follower.arm();
        Ok(follower)
    }

    /// Watches what exists now: each file's directory, or where that will appear. Watching a place twice is the same
    /// watch, so this is safe to repeat as directories come and go.
    fn arm(&self) {
        let changes = WatchFlags::CREATE
            | WatchFlags::CLOSE_WRITE
            | WatchFlags::MOVED_TO
            | WatchFlags::MOVED_FROM
            | WatchFlags::DELETE
            | WatchFlags::DELETE_SELF;
        for dir in self.paths.iter().filter_map(|path| path.parent()) {
            if inotify::add_watch(self.inotify.get_ref(), dir, changes).is_err()
                && let Some(above) = dir.parent()
            {
                let _ = inotify::add_watch(
                    self.inotify.get_ref(),
                    above,
                    WatchFlags::CREATE | WatchFlags::MOVED_TO,
                );
            }
        }
    }

    /// Reads what is waiting. `Ok(true)` if any of it is about our files; `WouldBlock` if there was nothing to read.
    fn drain(&self) -> io::Result<bool> {
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut reader = inotify::Reader::new(self.inotify.get_ref(), &mut buffer);
        let (mut any, mut ours) = (false, false);
        loop {
            match reader.next() {
                Ok(event) => {
                    any = true;
                    ours |= event
                        .events()
                        .intersects(ReadFlags::QUEUE_OVERFLOW | ReadFlags::IGNORED)
                        || event.file_name().is_some_and(|name| {
                            self.names.iter().any(|n| n.as_bytes() == name.to_bytes())
                        });
                }
                // A signal in the middle of a read is not the end of the watch: read again.
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => break,
                Err(error) => return Err(error.into()),
            }
        }
        if any {
            Ok(ours)
        } else {
            Err(io::ErrorKind::WouldBlock.into())
        }
    }

    /// Waits until one of the files has changed (or appeared, or gone) and the writing has settled.
    pub async fn changed(&self) -> io::Result<()> {
        loop {
            if self.inotify.read_with(|_| self.drain()).await? {
                break;
            }
        }
        self.arm();
        Timer::after(SETTLE).await;
        // What came during the wait is the same save.
        let _ = self.drain();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::future::{Either, select};
    use std::pin::pin;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autark-stats-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// True if `follower` reports a change within a few seconds.
    fn changes(follower: &Follower) -> bool {
        async_io::block_on(async {
            let timeout = pin!(Timer::after(Duration::from_secs(5)));
            matches!(
                select(pin!(follower.changed()), timeout).await,
                Either::Left((Ok(()), _))
            )
        })
    }

    /// Settings' way of saving: a temporary file renamed over the real one.
    fn save(path: &Path, text: &str) {
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, text).unwrap();
        std::fs::rename(&temporary, path).unwrap();
    }

    #[test]
    fn a_saved_file_is_reported_after_a_rename_over_it_and_again_for_the_next() {
        let dir = dir("saved");
        let path = dir.join("alerts.toml");
        let follower = Follower::new(vec![path.clone()]).unwrap();
        save(&path, "cpu_minutes = 3\n");
        assert!(changes(&follower));
        save(&path, "cpu_minutes = 4\n");
        assert!(changes(&follower));
        std::fs::remove_file(&path).unwrap();
        assert!(changes(&follower));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_that_is_not_there_yet_is_waited_for() {
        let dir = dir("missing");
        let config = dir.join("autark");
        let path = config.join("alerts.toml");
        let follower = Follower::new(vec![path.clone()]).unwrap();
        std::fs::create_dir(&config).unwrap();
        assert!(changes(&follower));
        // The directory is watched now.
        std::fs::write(config.join("notifyd.toml"), "").unwrap();
        save(&path, "temperature = false\n");
        assert!(changes(&follower));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
