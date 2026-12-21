//! The lock screen as `--daemon` runs it: started, waited on until it says "locked", and started again if it ends
//! without a normal unlock (a crash), so a locked screen always has a place to type.

use std::ffi::OsString;
use std::io::BufRead;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use futures_util::FutureExt;

/// What a run of the lock screen said, on its stdout and by ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    Locked,
    Unlocked,
    Ended,
}

/// How a call to `lock` went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locking {
    /// The screen is locked (or a run that is already up holds it).
    Locked,
    /// Two starts ended, or could not start, without locking.
    Failed,
    /// It runs but did not say "locked" in time.
    Slow,
}

/// Starts after a crash allowed in `RESTART_WINDOW`; past that, the compositor keeps the screen locked and it is left so.
const RESTARTS: usize = 5;
const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// Whether a run that ended may be started again, given when the earlier restarts were.
pub fn may_restart(unlocked: bool, restarts: &[Instant], now: Instant) -> bool {
    !unlocked
        && restarts
            .iter()
            .filter(|at| now.duration_since(**at) < RESTART_WINDOW)
            .count()
            < RESTARTS
}

pub struct Screen {
    command: Vec<OsString>,
    run: u64,
    up: bool,
    unlocked: bool,
    restarts: Vec<Instant>,
    sender: async_channel::Sender<(u64, Said)>,
    receiver: async_channel::Receiver<(u64, Said)>,
}

impl Screen {
    /// `command` is the program and its arguments; `--daemon` passes its own binary.
    pub fn new(command: Vec<OsString>) -> Self {
        let (sender, receiver) = async_channel::unbounded();
        Self {
            command,
            run: 0,
            up: false,
            unlocked: false,
            restarts: Vec::new(),
            sender,
            receiver,
        }
    }

    /// What every run says, tagged with the run, for `heard`.
    pub fn said(&self) -> async_channel::Receiver<(u64, Said)> {
        self.receiver.clone()
    }

    /// Whether a run is up now.
    #[cfg(test)]
    pub fn up(&self) -> bool {
        self.up
    }

    fn spawn(&mut self) -> bool {
        let Some((program, args)) = self.command.split_first() else {
            return false;
        };
        let mut child = match Command::new(program)
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                eprintln!("lock: starting the lock screen: {err}");
                return false;
            }
        };
        self.run += 1;
        self.up = true;
        self.unlocked = false;
        let (run, sender, stdout) = (self.run, self.sender.clone(), child.stdout.take());
        std::thread::spawn(move || {
            if let Some(stdout) = stdout {
                for line in std::io::BufReader::new(stdout).lines() {
                    let said = match line.as_deref().map(str::trim) {
                        Ok("locked") => Said::Locked,
                        Ok("unlocked") => Said::Unlocked,
                        Ok(_) => continue,
                        Err(_) => break,
                    };
                    let _ = sender.send_blocking((run, said));
                }
            }
            let _ = child.wait();
            let _ = sender.send_blocking((run, Said::Ended));
        });
        true
    }

    /// Puts the lock screen up unless a run is already up, and waits up to `wait` for it to say "locked". A run that
    /// ends first is started once more.
    pub async fn lock(&mut self, wait: Duration) -> Locking {
        if self.up {
            return Locking::Locked;
        }
        for _ in 0..2 {
            if !self.spawn() {
                continue;
            }
            match self.wait_locked(wait).await {
                Some(Said::Locked) => return Locking::Locked,
                Some(_) => {}
                None => return Locking::Slow,
            }
        }
        Locking::Failed
    }

    /// The current run's first word: `Locked`, `Ended` (an unlock before "locked" counts as ended), or none in time.
    async fn wait_locked(&mut self, wait: Duration) -> Option<Said> {
        let receiver = self.receiver.clone();
        let mut deadline = std::pin::pin!(gtk::glib::timeout_future(wait).fuse());
        loop {
            let next = receiver.recv().fuse();
            let mut next = std::pin::pin!(next);
            futures_util::select! {
                said = next => match said {
                    Ok((run, Said::Locked)) if run == self.run => return Some(Said::Locked),
                    Ok((run, Said::Unlocked)) if run == self.run => self.unlocked = true,
                    Ok((run, Said::Ended)) if run == self.run => {
                        self.up = false;
                        return Some(Said::Ended);
                    }
                    Ok(_) => {}
                    Err(_) => return Some(Said::Ended),
                },
                () = deadline => return None,
            }
        }
    }

    /// Takes in what a run said outside `lock`. Returns true when the current run ended without an unlock and may be
    /// started again (the caller then calls `lock`), counting that restart.
    pub fn heard(&mut self, run: u64, said: Said) -> bool {
        if run != self.run {
            return false;
        }
        match said {
            Said::Locked => false,
            Said::Unlocked => {
                self.unlocked = true;
                false
            }
            Said::Ended => {
                self.up = false;
                let now = Instant::now();
                if self.unlocked {
                    return false;
                }
                if !may_restart(self.unlocked, &self.restarts, now) {
                    eprintln!("lock: the lock screen keeps ending; not starting it again");
                    return false;
                }
                eprintln!("lock: the lock screen ended while locked; starting it again");
                self.restarts
                    .retain(|at| now.duration_since(*at) < RESTART_WINDOW);
                self.restarts.push(now);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Screen {
        Screen::new(vec!["/bin/sh".into(), "-c".into(), script.into()])
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        gtk::glib::MainContext::new().block_on(future)
    }

    #[test]
    fn a_lock_screen_that_crashes_while_locked_is_started_again() {
        // Says "locked", then dies as a crash would, with no "unlocked".
        let mut screen = sh("echo locked; kill -9 $$");
        let said = screen.said();
        block_on(async {
            assert_eq!(screen.lock(Duration::from_secs(4)).await, Locking::Locked);
            let (run, word) = said.recv().await.unwrap();
            assert_eq!(word, Said::Ended);
            assert!(
                screen.heard(run, word),
                "a crash while locked must start it again"
            );
            assert!(!screen.up());
            assert_eq!(screen.lock(Duration::from_secs(4)).await, Locking::Locked);
        });
    }

    #[test]
    fn a_normal_unlock_is_not_started_again() {
        let mut screen = sh("echo locked; echo unlocked");
        let said = screen.said();
        block_on(async {
            assert_eq!(screen.lock(Duration::from_secs(4)).await, Locking::Locked);
            loop {
                let (run, word) = said.recv().await.unwrap();
                let again = screen.heard(run, word);
                if word == Said::Ended {
                    assert!(!again);
                    break;
                }
            }
        });
    }

    #[test]
    fn a_lock_screen_that_cannot_start_fails_after_one_retry() {
        let mut screen = sh("exit 1");
        block_on(async {
            assert_eq!(screen.lock(Duration::from_secs(4)).await, Locking::Failed);
        });
        let mut missing = Screen::new(vec!["/nonexistent/autark-lock".into()]);
        block_on(async {
            assert_eq!(missing.lock(Duration::from_secs(4)).await, Locking::Failed);
        });
    }

    #[test]
    fn a_lock_screen_that_hangs_is_told_apart_from_one_that_locked() {
        let mut screen = sh("sleep 5");
        block_on(async {
            assert_eq!(screen.lock(Duration::from_millis(300)).await, Locking::Slow);
        });
    }

    #[test]
    fn restarts_are_limited() {
        let now = Instant::now();
        assert!(may_restart(false, &[], now));
        assert!(!may_restart(true, &[], now));
        assert!(!may_restart(false, &[now; RESTARTS], now));
        let old = now - RESTART_WINDOW - Duration::from_secs(1);
        assert!(may_restart(false, &[old; RESTARTS], now));
    }
}
