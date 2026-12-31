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
    Held,
    Ended,
}

/// How a call to `lock` went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locking {
    /// The screen is locked: a run that is up has said so and hasn't said "unlocked".
    Locked,
    /// The compositor refused a run: another program's lock screen holds the lock.
    Held,
    /// Two starts ended, or could not start, without locking.
    Failed,
    /// It runs but did not say "locked" in time.
    Slow,
}

/// Starts after a crash allowed in `RESTART_WINDOW`; past that, the compositor keeps the screen locked and the daemon tries
/// again later.
const RESTARTS: usize = 5;
const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// How long a run that has said "unlocked" gets to end before the next one starts anyway. The compositor may refuse a
/// second lock until it has taken in the first one's unlock, which it surely has once that run is gone.
const CLOSING: Duration = Duration::from_secs(1);

/// An unlock this soon after a lock request is of a password or finger that was accepted before the request, or as it
/// came: the lock that was asked for would be gone at once.
const ACCEPTED: Duration = Duration::from_secs(1);
/// How long the laptop may take to go to sleep and to say that it has woken up. The clock stands still while it sleeps.
/// After this no wake-up is coming (logind was restarted, say), and an unlock is the person's own doing.
const SLEEPING: Duration = Duration::from_secs(30);
/// How long after waking up an "unlocked" from before the sleep may still be on its way. Short, as a finger on the sensor
/// unlocks soon after that.
const WAKING: Duration = Duration::from_millis(300);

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
    /// What the current run has said.
    said_locked: bool,
    said_held: bool,
    unlocked: bool,
    /// Whether the screen is locked. A run that ends without "unlocked" leaves it so: the compositor sees to that.
    locked: bool,
    /// Since when the laptop is going to sleep, or sleeps, and is to be locked when it wakes up.
    asleep: Option<Instant>,
    /// Until when an unlock came too late: someone had asked for a lock already.
    keep_until: Option<Instant>,
    restarts: Vec<Instant>,
    /// Whether the runs started now have their stderr thrown away.
    hushed: bool,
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
            said_locked: false,
            said_held: false,
            unlocked: false,
            locked: false,
            hushed: false,
            asleep: None,
            keep_until: None,
            restarts: Vec::new(),
            sender,
            receiver,
        }
    }

    /// What every run says, tagged with the run, for `heard`.
    pub fn said(&self) -> async_channel::Receiver<(u64, Said)> {
        self.receiver.clone()
    }

    /// Says that the laptop is going to sleep with the screen locked, or has woken up.
    pub fn sleeping(&mut self, asleep: bool) {
        let now = Instant::now();
        if self.asleep.is_some() && !asleep {
            self.keep_until = Some(now + WAKING);
        }
        self.asleep = asleep.then_some(now);
    }

    /// Whether the screen is locked, as far as the lock screens have said.
    pub fn locked(&self) -> bool {
        self.locked
    }

    /// The number of the run that is up, or was last.
    pub fn run(&self) -> u64 {
        self.run
    }

    /// Throws away the stderr of the runs started from now on, or no longer does.
    pub fn hush(&mut self, hushed: bool) {
        self.hushed = hushed;
    }

    /// Whether a run is up that has locked the screen and not unlocked it, so there is a place to type.
    pub fn holds(&self) -> bool {
        self.up && self.said_locked && !self.unlocked
    }

    /// Whether the screen is locked with nowhere to type: the lock screen is gone, or a new one hasn't locked yet.
    pub fn stranded(&self) -> bool {
        self.locked && !self.holds()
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
        let stderr = if self.hushed {
            Stdio::null()
        } else {
            Stdio::inherit()
        };
        let mut child = match Command::new(program)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(stderr)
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
        self.said_locked = false;
        self.said_held = false;
        self.unlocked = false;
        self.keep_until = None;
        let (run, sender, stdout) = (self.run, self.sender.clone(), child.stdout.take());
        std::thread::spawn(move || {
            if let Some(stdout) = stdout {
                for line in std::io::BufReader::new(stdout).lines() {
                    let said = match line.as_deref().map(str::trim) {
                        Ok("locked") => Said::Locked,
                        Ok("unlocked") => Said::Unlocked,
                        Ok("held") => Said::Held,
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

    /// Takes in what `run` said. False if that isn't the current run, whose words are the only ones that count.
    fn take(&mut self, run: u64, said: Said) -> bool {
        if run != self.run {
            return false;
        }
        match said {
            Said::Locked => {
                self.said_locked = true;
                self.locked = true;
            }
            Said::Unlocked => {
                self.unlocked = true;
                self.locked = false;
            }
            // Another program's lock, not ours: it says nothing about `locked`.
            Said::Held => self.said_held = true,
            Said::Ended => self.up = false,
        }
        true
    }

    /// Makes sure the screen is locked, and waits up to `wait` in all for a lock screen to say so. One that is up and
    /// locked is enough, one still starting is waited for, and one that has unlocked is followed by a new one. A run
    /// that ends before it has locked is started once more, unless it said that the lock is held.
    pub async fn lock(&mut self, wait: Duration) -> Locking {
        let until = Instant::now() + wait;
        // An "unlocked" or an end may still be waiting for `heard`.
        while let Ok((run, said)) = self.receiver.try_recv() {
            self.take(run, said);
        }
        if self.up && self.unlocked {
            let closed = until.min(Instant::now() + CLOSING);
            while self.up && self.hear(closed).await {}
            self.up = false;
        }
        if self.up && self.said_locked {
            self.keep_until = Some(Instant::now() + ACCEPTED);
        }
        let mut starts = 0;
        loop {
            if !self.up {
                if starts == 2 {
                    return Locking::Failed;
                }
                starts += 1;
                if !self.spawn() {
                    continue;
                }
            }
            while self.up && !self.said_locked {
                if !self.hear(until).await {
                    if !self.said_held {
                        return Locking::Slow;
                    }
                    // It is on its way out: nothing more it says counts.
                    self.run += 1;
                    self.up = false;
                }
            }
            if self.up {
                return Locking::Locked;
            }
            if self.said_held {
                return Locking::Held;
            }
        }
    }

    /// Whether the lock screen that is up still holds the screen `wait` from now. False as soon as it unlocks or ends.
    pub async fn keeps(&mut self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        while self.holds() && self.hear(until).await {}
        self.holds()
    }

    /// Takes in the current run's next word, or gives up `until` then and says false.
    async fn hear(&mut self, until: Instant) -> bool {
        let receiver = self.receiver.clone();
        let left = until.saturating_duration_since(Instant::now());
        let mut deadline = std::pin::pin!(gtk::glib::timeout_future(left).fuse());
        loop {
            let next = receiver.recv().fuse();
            let mut next = std::pin::pin!(next);
            futures_util::select! {
                // The channel never closes: `self` has a sender.
                said = next => if said.is_ok_and(|(run, said)| self.take(run, said)) {
                    return true;
                },
                () = deadline => return false,
            }
        }
    }

    /// Takes in what a run said outside `lock`. Returns true when the caller is to call `lock`: the current run ended
    /// without an unlock and may be started again (this counts that restart), or it unlocked just after someone had asked
    /// for a lock, or while the laptop goes to sleep.
    pub fn heard(&mut self, run: u64, said: Said) -> bool {
        if !self.take(run, said) {
            return false;
        }
        let now = Instant::now();
        if said == Said::Unlocked {
            let asleep = self
                .asleep
                .is_some_and(|since| now.duration_since(since) < SLEEPING);
            let keep = asleep || self.keep_until.is_some_and(|until| now < until);
            if keep {
                eprintln!("lock: unlocked just as a lock was asked for; locking again");
            }
            return keep;
        }
        if said != Said::Ended || self.unlocked {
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

    /// A lock screen that is `first` on its first run and `then` on every later one, and a file with a line for each run.
    fn first_then(name: &str, first: &str, then: &str) -> (Screen, Runs) {
        let runs = Runs(
            std::env::temp_dir().join(format!("autark-lock-runs-{name}-{}", std::process::id())),
        );
        std::fs::write(&runs.0, "").unwrap();
        let file = runs.0.display();
        let screen = sh(&format!(
            "echo run >> {file}; if [ $(wc -l < {file}) -eq 1 ]; then {first}; else {then}; fi"
        ));
        (screen, runs)
    }

    struct Runs(std::path::PathBuf);

    impl Runs {
        fn count(&self) -> usize {
            std::fs::read_to_string(&self.0).unwrap().lines().count()
        }
    }

    impl Drop for Runs {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    const WAIT: Duration = Duration::from_secs(4);

    /// Until `count` words of the lock screen are waiting to be heard.
    async fn unheard(screen: &Screen, count: usize) {
        let end = Instant::now() + WAIT;
        while screen.said().len() < count {
            assert!(Instant::now() < end, "the lock screen said too little");
            gtk::glib::timeout_future(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn a_lock_asked_for_while_the_last_one_closes_locks_again() {
        let (mut screen, runs) = first_then(
            "closing",
            "echo locked; echo unlocked; sleep 0.3",
            "echo locked; sleep 1",
        );
        let said = screen.said();
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            let (run, word) = said.recv().await.unwrap();
            assert_eq!(word, Said::Unlocked);
            assert!(!screen.heard(run, word));
            assert!(!screen.locked());
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert_eq!(runs.count(), 2);
            assert!(screen.locked());
        });
    }

    #[test]
    fn an_unlock_nobody_has_heard_yet_does_not_pass_for_locked() {
        // A lock request and the "unlocked" can be waiting for the daemon together, and it may take the request first.
        let (mut screen, runs) = first_then(
            "unheard",
            "echo locked; echo unlocked; sleep 0.3",
            "echo locked; sleep 1",
        );
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            unheard(&screen, 1).await;
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert_eq!(runs.count(), 2);
            assert!(screen.locked());
        });
    }

    /// Hears the lock screen's next word; says whether to lock again.
    async fn hear_next(screen: &mut Screen, expected: Said) -> bool {
        let (run, word) = screen.said().recv().await.unwrap();
        assert_eq!(word, expected);
        screen.heard(run, word)
    }

    #[test]
    fn an_unlock_just_after_a_lock_request_is_followed_by_another_lock() {
        // The password was accepted as the request came, so "Locked" was true for a moment only.
        let (mut screen, runs) = first_then(
            "accepted",
            "echo locked; sleep 0.3; echo unlocked",
            "echo locked; sleep 0.3; echo unlocked",
        );
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert_eq!(runs.count(), 1);
            assert!(hear_next(&mut screen, Said::Unlocked).await);
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert_eq!(runs.count(), 2);
            assert!(screen.locked());
            // The new lock screen has answered the request: unlocking that one is the person's own doing.
            assert!(!hear_next(&mut screen, Said::Unlocked).await);
        });
    }

    #[test]
    fn an_unlock_well_after_a_lock_request_stands() {
        let mut screen = sh("echo locked; sleep 1.4; echo unlocked");
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert!(!hear_next(&mut screen, Said::Unlocked).await);
            assert!(!screen.locked());
        });
    }

    #[test]
    fn an_unlock_while_the_laptop_goes_to_sleep_is_followed_by_another_lock() {
        let mut screen = sh("echo locked; sleep 1.4; echo unlocked");
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            screen.sleeping(true);
            assert!(hear_next(&mut screen, Said::Unlocked).await);
        });
    }

    #[test]
    fn an_unlock_from_before_sleep_that_is_heard_on_waking_is_followed_by_another_lock() {
        let mut screen = sh("echo locked; echo unlocked");
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            unheard(&screen, 1).await;
            screen.sleeping(true);
            screen.sleeping(false);
            assert!(hear_next(&mut screen, Said::Unlocked).await);
        });
    }

    #[test]
    fn an_unlock_stands_when_the_wake_up_never_came() {
        // logind was restarted in between, say. Every right password would bring up another lock screen.
        for (seconds, again) in [(20, true), (31, false)] {
            let mut screen = sh("echo locked; echo unlocked");
            block_on(async {
                assert_eq!(screen.lock(WAIT).await, Locking::Locked);
                screen.sleeping(true);
                screen.asleep = Some(Instant::now() - Duration::from_secs(seconds));
                assert_eq!(hear_next(&mut screen, Said::Unlocked).await, again);
            });
        }
    }

    #[test]
    fn an_unlock_after_waking_stands() {
        let mut screen = sh("echo locked; sleep 0.6; echo unlocked");
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            screen.sleeping(true);
            screen.sleeping(false);
            assert!(!hear_next(&mut screen, Said::Unlocked).await);
        });
        // A wake-up from a sleep the screen wasn't locked for changes nothing.
        let mut screen = sh("echo locked; echo unlocked");
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            screen.sleeping(false);
            assert!(!hear_next(&mut screen, Said::Unlocked).await);
        });
    }

    #[test]
    fn a_lock_screen_that_hangs_as_it_closes_does_not_hold_up_the_next_one() {
        let (mut screen, runs) = first_then(
            "hangs",
            "echo locked; echo unlocked; exec sleep 3",
            "echo locked; exec sleep 5",
        );
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            unheard(&screen, 1).await;
            let asked = Instant::now();
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert!(asked.elapsed() < Duration::from_secs(2));
            assert_eq!(runs.count(), 2);
            // The old one's end, when it comes, says nothing about the new one.
            unheard(&screen, 1).await;
            let (run, word) = screen.said().recv().await.unwrap();
            assert_eq!((run, word), (1, Said::Ended));
            assert!(!screen.heard(run, word));
            assert!(screen.up() && screen.locked());
        });
    }

    #[test]
    fn a_lock_screen_that_is_still_starting_does_not_pass_for_locked() {
        let (mut screen, runs) = first_then(
            "starting",
            "sleep 0.6; echo locked; sleep 1",
            "echo locked; sleep 1",
        );
        block_on(async {
            for _ in 0..2 {
                assert_eq!(screen.lock(Duration::from_millis(100)).await, Locking::Slow);
                assert!(!screen.locked());
            }
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert!(screen.locked());
            assert_eq!(runs.count(), 1);
        });
    }

    #[test]
    fn a_lock_screen_that_ends_as_it_starts_is_replaced_by_the_lock_that_waits_for_it() {
        let (mut screen, runs) = first_then("ends", "sleep 0.4; exit 1", "echo locked; sleep 1");
        block_on(async {
            assert_eq!(screen.lock(Duration::from_millis(100)).await, Locking::Slow);
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert_eq!(runs.count(), 2);
        });
    }

    #[test]
    fn a_crash_leaves_the_screen_locked_and_the_next_lock_starts_another() {
        let (mut screen, runs) = first_then("crash", "echo locked", "echo locked; sleep 1");
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            unheard(&screen, 1).await;
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            assert_eq!(runs.count(), 2);
            assert!(screen.locked());
        });
        let mut screen = sh("echo locked");
        let said = screen.said();
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            let (run, word) = said.recv().await.unwrap();
            assert!(screen.heard(run, word));
            assert!(screen.locked());
        });
    }

    #[test]
    fn a_lock_takes_no_longer_than_it_was_given() {
        // Before sleep logind waits 5 seconds and no more, whatever has to happen first.
        let (mut screen, _runs) = first_then(
            "deadline",
            "echo locked; echo unlocked; exec sleep 4",
            "exec sleep 4",
        );
        block_on(async {
            assert_eq!(screen.lock(WAIT).await, Locking::Locked);
            unheard(&screen, 1).await;
            let asked = Instant::now();
            assert_eq!(
                screen.lock(Duration::from_millis(1500)).await,
                Locking::Slow
            );
            assert!(asked.elapsed() < Duration::from_millis(2300));
            assert!(!screen.locked());
        });
    }

    #[test]
    fn a_refused_lock_screen_is_held_after_one_start() {
        let (mut screen, runs) = first_then("held", "echo held; exit 1", "echo held; exit 1");
        block_on(async {
            for starts in [1, 2] {
                assert_eq!(screen.lock(WAIT).await, Locking::Held);
                assert_eq!(runs.count(), starts);
                assert!(!screen.up() && !screen.locked());
            }
        });
    }

    #[test]
    fn a_refused_lock_screen_that_is_slow_to_end_leaves_no_word_behind() {
        let mut screen = sh("echo held; exec sleep 1");
        let said = screen.said();
        block_on(async {
            assert_eq!(screen.lock(Duration::from_millis(300)).await, Locking::Held);
            assert!(!screen.up() && !screen.locked());
            // Its end, when it comes, is no crash of a lock screen.
            let (run, word) = said.recv().await.unwrap();
            assert_eq!(word, Said::Ended);
            assert!(!screen.heard(run, word));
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
