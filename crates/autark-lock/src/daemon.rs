//! `autark-lock --daemon`: locks at the start of the session unless the login was authenticated, when it starts in place
//! of one that died while the screen was locked, when logind asks (`loginctl lock-session`, idle tools) and, holding a
//! sleep delay, before the laptop sleeps.

use std::time::Duration;

use futures_util::future::FusedFuture;
use futures_util::{FutureExt, StreamExt};
use zbus::OwnedFd;

use crate::screen::{Locking, Said, Screen};

/// How long the lock screen has to say "locked": before sleep logind waits only a few seconds; at the start of the
/// session a cold start may be slow.
const SLEEP_WAIT: Duration = Duration::from_secs(4);
const START_WAIT: Duration = Duration::from_secs(20);
/// How long sleep is held for an unlock that may be on its way from a lock screen that was up already.
const LATE_UNLOCK: Duration = Duration::from_millis(500);
/// How long logind may take to accept the locked hint; zbus itself would wait for ever.
const HINT_WAIT: Duration = Duration::from_secs(1);
/// How long logind may take over any other call.
const LOGIND_WAIT: Duration = Duration::from_secs(2);
/// How long after logind gave no answer it is asked again.
const ASK_AGAIN: Duration = Duration::from_secs(5);
/// How often it is said that logind still gives no answer.
const SAY_AGAIN: Duration = Duration::from_secs(60);
/// How long the notification service may take over a warning. Nothing waits for it; this only keeps them from piling up.
const WARN_WAIT: Duration = Duration::from_secs(60);
/// How long after a lock screen that did not come up at the start, or that crashed and could not be started again, the
/// next one is tried.
const RETRY: Duration = Duration::from_secs(30);
/// How long after a try at the start that another program's lock refused, or that failed after such a one, the next is.
const HELD_AGAIN: Duration = Duration::from_secs(1);
/// How many tries in a row may fail after a refused one before the start gives the lock screen up.
const HELD_FAILURES: u32 = 3;
/// How many tries are `RETRY` apart. One that keeps crashing fills the log and the disk with dumps, so after those the
/// wait doubles with each, up to `SLOWEST` times `RETRY`.
const QUICK_TRIES: u32 = 10;
const SLOWEST: u32 = 10;

/// How long the daemon waits between tries.
#[derive(Clone, Copy)]
struct Pace {
    /// For logind, asked behind a lock screen.
    ask: Duration,
    /// For a lock screen that would not come up.
    retry: Duration,
    /// Between tries at the start while another program holds the lock.
    held: Duration,
    /// How long a try at the start has.
    start: Duration,
}

const PACE: Pace = Pace {
    ask: ASK_AGAIN,
    retry: RETRY,
    held: HELD_AGAIN,
    start: START_WAIT,
};

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
pub(crate) trait Manager {
    fn get_session(&self, session_id: &str) -> zbus::Result<zbus::OwnedObjectPath>;
    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> zbus::Result<OwnedFd>;
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
    /// True from the signal above until the laptop has woken up.
    #[zbus(property)]
    fn preparing_for_sleep(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait Session {
    #[zbus(property)]
    fn service(&self) -> zbus::Result<String>;
    #[zbus(property, name = "Type")]
    fn kind(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn class(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn remote(&self) -> zbus::Result<bool>;
    #[zbus(property, name = "TTY")]
    fn tty(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
    fn terminate(&self) -> zbus::Result<()>;
    fn set_locked_hint(&self, locked: bool) -> zbus::Result<()>;
    #[zbus(signal)]
    fn lock(&self) -> zbus::Result<()>;
}

/// What logind says about the session, which root set when the session was made and the user cannot change, all but
/// `locked`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SessionFacts {
    /// The PAM service that opened the session (`login` for getty's login).
    pub service: String,
    /// `tty`, `wayland`, `x11`, `unspecified`…
    pub kind: String,
    /// `user`, `greeter`, `lock-screen`…
    pub class: String,
    pub remote: bool,
    /// Whether getty on the session's tty is set up so that `login` asks for a password (see `getty::authenticates`).
    pub getty_authenticates: bool,
    /// Whether the screen was locked when the daemon started (`Hint` says so). It then stands in for one that died, and
    /// whose lock screen systemd stopped with it: the compositor still has the screen locked, with nowhere to type.
    ///
    /// Any program of the user's can set it, so it may only add a lock. It says nothing about how the login went and has
    /// no place in `authenticated`.
    pub locked: bool,
}

/// Why the lock screen might be wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The daemon has just started, with the session or after one that died.
    SessionStart,
    /// `loginctl lock-session`, an idle tool or the lock key.
    LockRequest,
    /// The laptop is about to sleep.
    Sleep,
}

/// Whether the person has just proved who they are, so that locking the screen at once would only ask again.
///
/// logind has no "authenticated" property, and an environment variable is the user's own to set. What the user cannot
/// change is how root made the session: a local text-console session of the user class that a PAM `login` stack opened.
/// getty starts `login` without `-f` (see the getty drop-in), so that stack always ran its auth step: `pam_unix` checked the
/// password, or the PIN `pam_systemd_loadkey` brought from the boot splash. Anything else, and anything unknown, is not
/// taken as authenticated: a greeter's or remote or X session, or logind not answering.
///
/// logind reports `login` for `login -f` too, so the getty's own setup is checked as well: it must be one that cannot have
/// passed `-f` (`getty::authenticates`); a drop-in that is missing, untrusted or unclear counts against it.
pub fn authenticated(session: &SessionFacts) -> bool {
    session.service == "login"
        && session.kind == "tty"
        && session.class == "user"
        && !session.remote
        && session.getty_authenticates
}

/// Whether to put the lock screen up. Only the daemon's start depends on how the login went, and on whether the screen was
/// locked already; a lock request and sleep are always locked (sleep when the settings ask for it).
pub fn wants_lock(reason: Reason, session: &SessionFacts, lock_on_sleep: bool) -> bool {
    match reason {
        Reason::SessionStart => !authenticated(session) || session.locked,
        Reason::LockRequest => true,
        Reason::Sleep => lock_on_sleep,
    }
}

/// Whether a session whose lock screen does not come up at the start is ended. One the person logged in to with a
/// password is not: it is only being locked again after the daemon died, the compositor still has it locked, and ending
/// it would lose their work.
fn ends_unlocked(session: &SessionFacts) -> bool {
    !authenticated(session)
}

/// What a change of `lock_on_sleep` does to the sleep delay: it is held while the setting is on.
#[derive(Debug, PartialEq, Eq)]
enum Hold {
    Take,
    Release,
    Keep,
}

fn hold(lock_on_sleep: bool, holding: bool, asleep: bool) -> Hold {
    match (lock_on_sleep, holding) {
        (true, false) if !asleep => Hold::Take,
        (false, true) => Hold::Release,
        _ => Hold::Keep,
    }
}

async fn inhibit(manager: &ManagerProxy<'_>) -> zbus::Result<OwnedFd> {
    manager
        .inhibit(
            "sleep",
            "autark-lock",
            "Lock the screen before sleep",
            "delay",
        )
        .await
}

/// Rings once, and never while it is `terminated`.
type Timer = futures_util::future::Fuse<futures_util::future::LocalBoxFuture<'static, ()>>;

fn timer(wait: Duration) -> Timer {
    gtk::glib::timeout_future(wait).boxed_local().fuse()
}

/// Whether logind gave no answer within `LOGIND_WAIT`.
fn timed_out(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::InputOutput(error) if error.kind() == std::io::ErrorKind::TimedOut)
}

/// Whether logind never got to answer: it took too long, or it was restarted and is not back yet. Anything else is its
/// answer, such as a refusal, and asking again would bring the same.
fn unanswered(error: &zbus::Error) -> bool {
    use zbus::fdo::Error as Bus;
    match error {
        zbus::Error::InputOutput(_) => true,
        zbus::Error::FDO(error) => matches!(
            **error,
            Bus::NoReply(_)
                | Bus::ServiceUnknown(_)
                | Bus::NameHasNoOwner(_)
                | Bus::Timeout(_)
                | Bus::TimedOut(_)
                | Bus::Disconnected(_)
        ),
        _ => false,
    }
}

/// Takes the sleep delay again after a resume or a settings change. A failure (logind busy, a refused call) is logged and
/// leaves no delay, to be tried at the next resume or change; it is no reason to stop the daemon. If logind only didn't
/// answer, `again` rings when it's time to ask once more: until then the laptop could sleep before the screen is locked.
async fn hold_delay(manager: &ManagerProxy<'_>, again: &mut Timer) -> Option<OwnedFd> {
    match inhibit(manager).await {
        Ok(delay) => Some(delay),
        Err(error) => {
            eprintln!("lock: not holding the sleep delay: {error}");
            if unanswered(&error) {
                *again = timer(ASK_AGAIN);
            }
            None
        }
    }
}

/// Tells logind whether the screen is locked (the session's `LockedHint`), for programs that act on it.
///
/// Only what the lock screen itself says counts, as `Screen::locked` has it.
struct Hint<'a> {
    session: &'a SessionProxy<'a>,
    /// What logind last took, or `None` after a call that failed: it may have taken that one all the same. A new daemon
    /// starts from false and says nothing until a lock screen has, so a hint left true by one that died while locked
    /// stays: the compositor still keeps the screen locked.
    told: Option<bool>,
}

impl<'a> Hint<'a> {
    fn new(session: &'a SessionProxy<'a>) -> Self {
        Self {
            session,
            told: Some(false),
        }
    }

    /// Puts the lock screen up, as `Screen::lock`.
    async fn lock(&mut self, screen: &mut Screen, wait: Duration) -> Locking {
        let locking = screen.lock(wait).await;
        self.tell(screen.locked()).await;
        locking
    }

    /// Takes in what the lock screen said, as `Screen::heard`.
    async fn heard(&mut self, screen: &mut Screen, run: u64, word: Said) -> bool {
        let again = screen.heard(run, word);
        self.tell(screen.locked()).await;
        again
    }

    /// Gives logind the hint if it doesn't have it. A failure, or no answer within `HINT_WAIT`, is logged and tried again
    /// at the next word or lock; it is no reason to stop the daemon or to keep it from the lock screen.
    async fn tell(&mut self, locked: bool) {
        if self.told == Some(locked) {
            return;
        }
        self.told = None;
        let telling = self.session.set_locked_hint(locked);
        match gtk::glib::future_with_timeout(HINT_WAIT, telling).await {
            Ok(Ok(())) => self.told = Some(locked),
            Ok(Err(error)) => eprintln!("lock: telling logind locked={locked}: {error}"),
            Err(_) => eprintln!("lock: telling logind locked={locked}: no answer"),
        }
    }
}

/// `lock_on_sleep` as `lock.toml` says it now.
fn lock_on_sleep_now() -> bool {
    autark_common::config::load::<crate::config::Lock>("lock").lock_on_sleep
}

pub async fn run(lock_on_sleep: bool) -> zbus::Result<()> {
    // The setting is read again when `lock.toml` changes, so Settings' switch takes effect without a new login. The
    // watch is one stream made once: `Changes::next` settles for a moment before it answers, and a future built anew
    // on every pass of the loop below would lose a change that another signal interrupted during that moment.
    let changes = match autark_common::changes::Changes::config("lock") {
        Ok(changes) => futures_util::stream::unfold(changes, |mut changes| async move {
            changes.next().await.ok().map(|()| ((), changes))
        })
        .boxed_local(),
        Err(error) => {
            eprintln!("lock: not watching lock.toml: {error}");
            futures_util::stream::pending().boxed_local()
        }
    };
    run_on(
        zbus::connection::Builder::system,
        Screen::new(lock_screen()),
        changes,
        warn,
        lock_on_sleep,
        PACE,
    )
    .await
}

/// What the daemon needs of logind before it can go by it.
struct Logind {
    manager: ManagerProxy<'static>,
    session: SessionProxy<'static>,
    facts: SessionFacts,
    locks: LockStream,
    sleeps: PrepareForSleepStream,
}

impl Logind {
    async fn ask(connection: &zbus::Connection) -> zbus::Result<Logind> {
        let manager = ManagerProxy::new(connection).await?;
        let session = SessionProxy::builder(connection)
            .path(manager.get_session("auto").await?)
            // zbus fills its cache of properties with a call that the time limit doesn't cover.
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await?;
        Ok(Logind {
            facts: facts(&session).await?,
            locks: session.receive_lock().await?,
            sleeps: manager.receive_prepare_for_sleep().await?,
            manager,
            session,
        })
    }
}

/// When something that stays so was last said.
#[derive(Default)]
struct Seldom(Option<std::time::Instant>);

impl Seldom {
    /// Whether to say it now: the first time, and then once in `SAY_AGAIN` at most. Notes that it was said.
    fn due(&mut self, now: std::time::Instant) -> bool {
        let due = self
            .0
            .is_none_or(|last| now.duration_since(last) >= SAY_AGAIN);
        if due {
            self.0 = Some(now);
        }
        due
    }
}

/// Whether `error` says that the connection to the bus is gone, and not only that logind didn't answer.
fn closed(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::InputOutput(_)) && !timed_out(error)
}

/// A connection to the bus, within `LOGIND_WAIT` for it and for every call made on it.
async fn connect(bus: zbus::connection::Builder<'_>) -> zbus::Result<zbus::Connection> {
    let connecting = bus.method_timeout(LOGIND_WAIT).build();
    gtk::glib::future_with_timeout(LOGIND_WAIT, connecting)
        .await
        .unwrap_or_else(|_| Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into()))
}

/// Asks logind over `connection`, made first if there is none. One that has closed is dropped, for the next time to make
/// another.
async fn reach<'a>(
    bus: &impl Fn() -> zbus::connection::Builder<'a>,
    connection: &mut Option<zbus::Connection>,
) -> zbus::Result<Logind> {
    let open = match connection {
        Some(open) => open,
        None => connection.insert(connect(bus()).await?),
    };
    let asked = Logind::ask(open).await;
    if asked.as_ref().is_err_and(closed) {
        *connection = None;
    }
    asked
}

/// Locks a session while logind can't be asked about it, and tries until it can: the lock screen needs neither logind nor
/// the bus, and an open session can't wait for them. Also says whether a lock screen has locked by then; whoever got
/// past that one has given the password.
///
/// A lock screen that does not stay up is tried less and less often, as after the start: `pace.ask` apart at first.
async fn ask_behind_lock<'a>(
    bus: &impl Fn() -> zbus::connection::Builder<'a>,
    mut connection: Option<zbus::Connection>,
    screen: &mut Screen,
    said: &mut (impl futures_util::stream::FusedStream<Item = (u64, Said)> + Unpin),
    warn: &impl AsyncFn(&str),
    wait: Duration,
    pace: Pace,
) -> (Logind, bool) {
    let mut locked = screen.lock(wait).await == Locking::Locked;
    if !locked {
        warn("The screen could not be locked").await;
    }
    let mut retry = Retry::new(pace.ask).up_to(pace.retry * SLOWEST);
    let mut ask = timer(pace.ask);
    let mut said_nothing = Seldom::default();
    loop {
        retry.settle(screen);
        if !locked && retry.due.is_terminated() {
            retry.later();
        }
        futures_util::select! {
            () = &mut ask => {
                match reach(bus, &mut connection).await {
                    Ok(logind) => return (logind, locked),
                    Err(error) => {
                        if said_nothing.due(std::time::Instant::now()) {
                            eprintln!("lock: still nothing from logind: {error}");
                        }
                    }
                }
                ask = timer(pace.ask);
            }
            () = &mut retry.due => locked |= screen.lock(SLEEP_WAIT).await == Locking::Locked,
            heard = said.next() => {
                let Some((run, word)) = heard else { continue };
                locked |= word == Said::Locked;
                if screen.heard(run, word) {
                    if screen.lock(SLEEP_WAIT).await == Locking::Locked {
                        locked = true;
                    } else {
                        warn("The lock screen could not start again").await;
                    }
                }
            }
        }
    }
}

/// `run` with what a test stands in for: the bus logind is on, the lock screen, changes of `lock.toml`, the
/// notification and how long the waits are.
///
/// A bus that isn't there, or goes away, never ends it: the lock screen would be stopped with it, and another would come
/// up under the person's hands. It returns once it has ended a session that could not be locked.
async fn run_on<'a>(
    bus: impl Fn() -> zbus::connection::Builder<'a>,
    mut screen: Screen,
    changes: impl futures_util::Stream<Item = ()> + Unpin,
    warn: impl AsyncFn(&str),
    mut lock_on_sleep: bool,
    pace: Pace,
) -> zbus::Result<()> {
    let mut changes = changes.fuse();
    let mut said = screen.said().boxed_local().fuse();
    let mut connection = None;
    // Set once the bus has gone away: the session is well past its start by then, and is never ended.
    let mut lost = false;
    loop {
        // With the bus gone nobody can ask for a lock or say that the laptop is going to sleep: lock first.
        let asked = if lost {
            None
        } else {
            match reach(&bus, &mut connection).await {
                Ok(logind) => Some(logind),
                Err(error) => {
                    eprintln!(
                        "lock: logind doesn't say how this session began ({error}); locking it"
                    );
                    None
                }
            }
        };
        let (logind, locked) = match asked {
            Some(logind) => (logind, false),
            None => {
                let wait = if lost { SLEEP_WAIT } else { START_WAIT };
                let open = connection.take();
                ask_behind_lock(&bus, open, &mut screen, &mut said, &warn, wait, pace).await
            }
        };
        let Logind {
            manager,
            session,
            facts,
            locks,
            sleeps,
        } = logind;
        let (mut locks, mut sleeps) = (locks.fuse(), sleeps.fuse());
        let mut asleep = false;
        let mut again = Timer::terminated();
        let mut delay = if lock_on_sleep {
            hold_delay(&manager, &mut again).await
        } else {
            None
        };
        let mut hint = Hint::new(&session);
        let mut retry = Retry::new(pace.retry);
        let mut start = StartWait::new(pace);
        if lost {
            // logind may still have the hint from before.
            hint.told = None;
            hint.tell(screen.locked()).await;
            if !locked {
                retry.later();
            }
        } else if locked {
            // Whoever unlocked it, or will, has given the password: how the login went no longer matters.
            hint.tell(screen.locked()).await;
        } else if wants_lock(Reason::SessionStart, &facts, lock_on_sleep)
            && let Some(locking) = start.attempt(&mut hint, &mut screen).await
            && not_locked(&session, &facts, locking, &mut retry, &warn).await?
        {
            return Ok(());
        }

        // Until no signal can come any more.
        loop {
            retry.settle(&screen);
            if screen.holds() {
                start.over();
            }
            futures_util::select! {
                () = &mut retry.due => retry.now(&mut hint, &mut screen, SLEEP_WAIT).await,
                () = &mut start.due => if let Some(locking) = start.attempt(&mut hint, &mut screen).await
                    && not_locked(&session, &facts, locking, &mut retry, &warn).await?
                {
                    return Ok(());
                },
                // The setting may have changed since, or the laptop may be going to sleep again.
                () = &mut again => if hold(lock_on_sleep, delay.is_some(), asleep) == Hold::Take {
                    delay = hold_delay(&manager, &mut again).await;
                },
                changed = changes.next() => {
                    // The watch ending (an inotify error) leaves the setting as it is.
                    if changed.is_none() {
                        eprintln!("lock: stopped watching lock.toml");
                        continue;
                    }
                    lock_on_sleep = lock_on_sleep_now();
                    match hold(lock_on_sleep, delay.is_some(), asleep) {
                        Hold::Take => delay = hold_delay(&manager, &mut again).await,
                        Hold::Release => delay = None,
                        Hold::Keep => {}
                    }
                }
                heard = said.next() => {
                    let Some((run, word)) = heard else { continue };
                    if hint.heard(&mut screen, run, word).await
                        // While the start waits, its own tries do this.
                        && !start.waiting()
                        && hint.lock(&mut screen, SLEEP_WAIT).await != Locking::Locked
                    {
                        warn("The lock screen could not start again").await;
                    }
                }
                signal = locks.next() => {
                    if signal.is_none() {
                        break;
                    }
                    retry.afresh();
                    if wants_lock(Reason::LockRequest, &facts, lock_on_sleep) {
                        let locking = hint.lock(&mut screen, SLEEP_WAIT).await;
                        if warns(locking, start.waiting()) {
                            warn("The screen could not be locked").await;
                        }
                    }
                }
                signal = sleeps.next() => {
                    let Some(signal) = signal else {
                        break;
                    };
                    asleep = signal.args()?.start;
                    if !asleep {
                        retry.afresh();
                    }
                    if !wants_lock(Reason::Sleep, &facts, lock_on_sleep) {
                        if !asleep {
                            screen.sleeping(false);
                        }
                        continue;
                    }
                    if signal.args()?.start {
                        let waiting = start.waiting();
                        lock_for_sleep(&mut hint, &mut screen, &mut delay, SLEEP_WAIT, waiting, &warn)
                            .await;
                    } else {
                        wake(&mut screen, &mut delay, hold_delay(&manager, &mut again)).await;
                    }
                }
            }
        }
        eprintln!("lock: the system bus closed the connection; locking until it is back");
        (connection, lost) = (None, true);
        screen.sleeping(false);
    }
}

/// The lock screen did not come up at the start. A session that needed the lock and cannot have it is ended, never left
/// open: true then. One the person logged in to is warned of, and tried again later.
async fn not_locked(
    session: &SessionProxy<'_>,
    facts: &SessionFacts,
    locking: Locking,
    retry: &mut Retry,
    warn: &impl AsyncFn(&str),
) -> zbus::Result<bool> {
    if ends_unlocked(facts) {
        eprintln!("lock: the lock screen did not come up ({locking:?}); ending the session");
        session.terminate().await?;
        return Ok(true);
    }
    warn("The lock screen could not start again").await;
    retry.later();
    Ok(false)
}

/// The lock at the start of the session while another program holds it. The compositor then refuses ours: the session is
/// locked, and is not ended. It is tried again until our lock screen is up, or fails `HELD_FAILURES` times in a row for
/// anything but a held lock.
struct StartWait {
    pause: Duration,
    /// How long each try has.
    wait: Duration,
    /// Never ready while there is no wait.
    due: Timer,
    /// The tries that failed since the last refused one. None while there is no wait.
    failures: Option<u32>,
    /// Whether the last try was refused. The next one has nothing new to log.
    refused: bool,
}

impl StartWait {
    fn new(pace: Pace) -> Self {
        Self {
            pause: pace.held,
            wait: pace.start,
            due: Timer::terminated(),
            failures: None,
            refused: false,
        }
    }

    fn waiting(&self) -> bool {
        self.failures.is_some()
    }

    fn over(&mut self) {
        self.due = Timer::terminated();
        self.failures = None;
        self.refused = false;
    }

    /// One try, setting the next if the wait goes on. What it came to if the lock screen did not come up and nothing says
    /// that the lock is held.
    async fn attempt(&mut self, hint: &mut Hint<'_>, screen: &mut Screen) -> Option<Locking> {
        screen.hush(self.refused);
        let locking = hint.lock(screen, self.wait).await;
        screen.hush(false);
        self.refused = locking == Locking::Held;
        match (locking, self.failures) {
            (Locking::Locked, _) => {
                self.over();
                return None;
            }
            (Locking::Held, failures) => {
                if failures.is_none() {
                    eprintln!(
                        "lock: another lock screen holds the lock (an autostart line that runs autark-lock?); waiting for it"
                    );
                }
                self.failures = Some(0);
            }
            (_, Some(failures)) if failures + 1 < HELD_FAILURES => {
                self.failures = Some(failures + 1);
            }
            _ => {
                self.over();
                return Some(locking);
            }
        }
        self.due = timer(self.pause);
        None
    }
}

/// Another try, some time later, at a lock screen that did not come up at the start, or that crashed and could not be
/// started again: the compositor may have the screen locked with nowhere to type.
struct Retry {
    every: Duration,
    /// What the waits grow to.
    longest: Duration,
    /// How many tries were set since the last lock request, wake-up or lock screen that held.
    tries: u32,
    /// The run of the lock screen that holds the screen, and since when.
    holding: Option<(u64, std::time::Instant)>,
    /// Never ready while there is nothing to try.
    due: Timer,
}

impl Retry {
    fn new(every: Duration) -> Self {
        Self {
            every,
            longest: every * SLOWEST,
            tries: 0,
            holding: None,
            due: Timer::terminated(),
        }
    }

    fn up_to(self, longest: Duration) -> Self {
        Self { longest, ..self }
    }

    fn later(&mut self) {
        let doublings = self.tries.saturating_sub(QUICK_TRIES - 1).min(16);
        self.due = timer((self.every * (1 << doublings)).min(self.longest));
        self.tries = self.tries.saturating_add(1);
    }

    /// Back to the short wait, for a try that is set and for those to come: someone asked for a lock, or has woken the
    /// laptop and is there to see the screen.
    fn afresh(&mut self) {
        self.tries = 0;
        if !self.due.is_terminated() {
            self.later();
        }
    }

    /// Tries now, and again later if that fails.
    async fn now(&mut self, hint: &mut Hint<'_>, screen: &mut Screen, wait: Duration) {
        if hint.lock(screen, wait).await != Locking::Locked {
            eprintln!("lock: the lock screen still doesn't come up");
            self.later();
        }
    }

    /// Goes by how the screen is now; called after everything that may have changed it. Drops the try once a lock screen
    /// is up and has locked, whoever asked for it: after that the person may unlock. Sets one if the screen is locked
    /// with nowhere to type. One that held for twice the short wait had come up: the tries before it no longer count.
    fn settle(&mut self, screen: &Screen) {
        let up = screen.holds().then(|| screen.run());
        if let Some((run, since)) = self.holding
            && up != Some(run)
        {
            if since.elapsed() >= self.longest * 2 / SLOWEST {
                self.tries = 0;
            }
            self.holding = None;
        }
        if let Some(run) = up {
            self.holding.get_or_insert((run, std::time::Instant::now()));
            self.due = Timer::terminated();
        } else if screen.stranded() && self.due.is_terminated() {
            self.later();
        }
    }
}

/// Whether a lock that was asked for and came to `locking` is warned of. While the start waits for a lock another program
/// holds, finding it held is no news.
fn warns(locking: Locking, waiting: bool) -> bool {
    locking != Locking::Locked && !(waiting && locking == Locking::Held)
}

/// Locks the screen before sleep and lets go of the sleep `delay`.
async fn lock_for_sleep<D>(
    hint: &mut Hint<'_>,
    screen: &mut Screen,
    delay: &mut Option<D>,
    wait: Duration,
    waiting: bool,
    warn: impl AsyncFnOnce(&str),
) {
    screen.sleeping(true);
    let until = std::time::Instant::now() + wait;
    let was_up = screen.holds();
    let mut locking = hint.lock(screen, wait).await;
    // A password or finger may have been accepted just before: its "unlocked" is waited for, so that the laptop doesn't
    // sleep before the next lock screen is up. One that has only just come up can't have been unlocked yet.
    if was_up && locking == Locking::Locked && !screen.keeps(LATE_UNLOCK).await {
        let left = until.saturating_duration_since(std::time::Instant::now());
        locking = hint.lock(screen, left).await;
    }
    // Sleep may go ahead once the screen is locked, or once locking has failed: logind would not wait longer anyway.
    // Nothing else comes before this.
    *delay = None;
    if warns(locking, waiting) {
        warn("The screen could not be locked before sleep").await;
    }
}

/// Takes the sleep delay again after waking up. The daemon hears no lock screen while logind takes its time over that, so
/// the wake-up counts from its answer: an "unlocked" from before the sleep may have been waiting all along.
async fn wake<D>(
    screen: &mut Screen,
    delay: &mut Option<D>,
    hold_delay: impl Future<Output = Option<D>>,
) {
    *delay = hold_delay.await;
    screen.sleeping(false);
}

/// What logind says about this session. Whatever it can't say stays empty, which counts as not authenticated. No answer at
/// all is an error.
async fn facts(session: &SessionProxy<'_>) -> zbus::Result<SessionFacts> {
    fn or<T>(answer: zbus::Result<T>, unknown: T) -> zbus::Result<T> {
        match answer {
            Err(error) if timed_out(&error) => Err(error),
            answer => Ok(answer.unwrap_or(unknown)),
        }
    }
    let tty = or(session.tty().await.map(Some), None)?;
    Ok(SessionFacts {
        service: or(session.service().await, String::new())?,
        kind: or(session.kind().await, String::new())?,
        class: or(session.class().await, String::new())?,
        remote: or(session.remote().await, true)?,
        getty_authenticates: tty.is_some_and(|tty| crate::getty::tty_authenticates(&tty)),
        // Not knowing locks: asking for the password once more is better than a screen nobody can open.
        locked: or(session.locked_hint().await, true)?,
    })
}

/// This binary without `--daemon`, which is the lock screen.
fn lock_screen() -> Vec<std::ffi::OsString> {
    vec![
        std::env::current_exe()
            .map(Into::into)
            .unwrap_or_else(|_| "autark-lock".into()),
    ]
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: std::collections::HashMap<&str, zbus::Variant<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
}

/// Logs it and says it in a critical notification, which stays until dismissed. The daemon has the screen to look after and
/// doesn't wait for it; a notification service that is slow to start gets `WARN_WAIT`.
async fn warn(summary: &str) {
    warn_on(zbus::Connection::session(), summary);
}

/// `warn` on the bus that `connection` gives.
fn warn_on(
    connection: impl Future<Output = zbus::Result<zbus::Connection>> + 'static,
    summary: &str,
) {
    eprintln!("lock: {summary}");
    let summary = summary.to_owned();
    let sent = async move {
        let connection = connection.await?;
        let notifications = NotificationsProxy::new(&connection).await?;
        let hints = std::collections::HashMap::from([("urgency", zbus::Variant::from(2u8))]);
        notifications
            .notify(
                "Lock screen",
                0,
                "system-lock-screen-symbolic",
                &summary,
                "Lock the screen yourself before leaving the laptop.",
                &[],
                hints,
                0,
            )
            .await
    };
    gtk::glib::spawn_future_local(async {
        match gtk::glib::future_with_timeout(WARN_WAIT, sent).await {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => eprintln!("lock: notifying: {err}"),
            Err(_) => eprintln!("lock: notifying: no answer"),
        }
    });
}

/// Holds a lock on a file in the runtime folder for as long as the daemon runs, so a second daemon (a user unit and an
/// autostart line both) steps aside instead of fighting over the lock screen. None when another daemon holds it.
pub fn only_daemon() -> Option<std::fs::File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    let path = std::path::Path::new(&dir).join("autark-lock-daemon.lock");
    let file = match std::fs::File::create(&path) {
        Ok(file) => file,
        // No runtime folder to share: run, as before.
        Err(_) => return std::fs::File::open("/dev/null").ok(),
    };
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(std::fs::TryLockError::WouldBlock) => None,
        Err(std::fs::TryLockError::Error(_)) => Some(file),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};

    /// logind's session, as far as the hint goes: what it was told, and whether it refuses or never answers.
    #[derive(Clone, Default)]
    struct FakeSession {
        told: Arc<Mutex<Vec<bool>>>,
        refuses: Arc<Mutex<bool>>,
        silent: Arc<Mutex<bool>>,
        hint: Arc<Mutex<bool>>,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl FakeSession {
        async fn set_locked_hint(&self, locked: bool) -> zbus::fdo::Result<()> {
            self.told.lock().unwrap().push(locked);
            if *self.silent.lock().unwrap() {
                std::future::pending::<()>().await;
            }
            if *self.refuses.lock().unwrap() {
                return Err(zbus::fdo::Error::AccessDenied("no".to_owned()));
            }
            *self.hint.lock().unwrap() = locked;
            Ok(())
        }

        #[zbus(property)]
        fn locked_hint(&self) -> bool {
            *self.hint.lock().unwrap()
        }
    }

    const BUS: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

    /// Its process is stopped when the test ends, however it ends.
    pub struct Daemon(Child);

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Runs `test` with a lock screen that is `script`, on a bus of its own with a stand-in for logind's session. The
    /// system's bus and logind are never touched.
    fn with_logind(script: &str, test: impl AsyncFnOnce(&FakeSession, &mut Screen, &mut Hint<'_>)) {
        let (_daemon, address) = private_bus();
        let logind = FakeSession::default();
        gtk::glib::MainContext::new().block_on(async {
            let _logind = zbus::connection::Builder::address(address.as_str())
                .serve_at(SESSION, logind.clone())
                .name("org.freedesktop.login1")
                .build()
                .await
                .unwrap();
            let connection = zbus::connection::Builder::address(address.as_str())
                .build()
                .await
                .unwrap();
            let session = SessionProxy::builder(&connection)
                .path(SESSION)
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await
                .unwrap();
            let mut screen = Screen::new(vec![
                "/bin/sh".into(),
                "-c".into(),
                script.to_owned().into(),
            ]);
            let mut hint = Hint::new(&session);
            gtk::glib::future_with_timeout(WAIT * 2, test(&logind, &mut screen, &mut hint))
                .await
                .expect("the daemon is stuck");
        });
    }

    const MANAGER: &str = "/org/freedesktop/login1";
    const SESSION: &str = "/org/freedesktop/login1/session/s1";

    /// A bus of the test's own, and its address.
    pub fn private_bus() -> (Daemon, String) {
        let dir = std::env::temp_dir().join(format!(
            "autark-lock-hint-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("bus.conf");
        std::fs::write(&config, BUS).unwrap();
        let mut daemon = Daemon(
            Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon"),
        );
        let mut address = String::new();
        std::io::BufReader::new(daemon.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        (daemon, address.trim().to_owned())
    }

    /// What of logind never answers.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Silent {
        Nothing,
        /// Not even the bus is there for the daemon.
        Bus,
        GetSession,
        Properties,
        Inhibit,
    }

    /// Where no bus is.
    const NO_BUS: &str = "unix:path=/nonexistent/autark-lock-no-bus";

    /// logind as the whole daemon sees it: the manager, and at `SESSION` the session.
    #[derive(Clone)]
    struct FakeLogind {
        /// The bus it's on. `with_daemon` owns it: copies of this outlive the test in zbus's connections.
        bus: std::sync::Weak<Mutex<Daemon>>,
        address: Arc<Mutex<String>>,
        silent: Arc<Mutex<Silent>>,
        /// logind's end of every sleep delay it was asked for.
        delays: Arc<Mutex<Vec<std::os::unix::net::UnixStream>>>,
        /// The hints it was given.
        told: Arc<Mutex<Vec<bool>>>,
        /// What the daemon warned the person of.
        warnings: Arc<Mutex<Vec<String>>>,
        /// How often the daemon ended the session.
        terminated: Arc<Mutex<usize>>,
    }

    impl FakeLogind {
        /// Takes logind's place on the bus.
        async fn serve(&self) -> zbus::Connection {
            zbus::connection::Builder::address(self.address().as_str())
                .serve_at(MANAGER, self.clone())
                .serve_at(SESSION, FakeProperties(self.clone()))
                .name("org.freedesktop.login1")
                .build()
                .await
                .unwrap()
        }

        fn address(&self) -> String {
            self.address.lock().unwrap().clone()
        }

        fn stop_bus(&self) {
            let bus = self.bus.upgrade().unwrap();
            bus.lock().unwrap().0.kill().unwrap();
        }

        /// Another bus in the place of the one that stopped, with logind on it.
        async fn restart_bus(&self) -> zbus::Connection {
            let (daemon, address) = private_bus();
            *self.bus.upgrade().unwrap().lock().unwrap() = daemon;
            *self.address.lock().unwrap() = address;
            self.serve().await
        }

        /// The warnings since the last time; a test that expects any has to ask for them.
        fn warned(&self) -> Vec<String> {
            std::mem::take(&mut *self.warnings.lock().unwrap())
        }

        async fn answer(&self, what: Silent) {
            if *self.silent.lock().unwrap() == what {
                std::future::pending::<()>().await;
            }
        }

        /// How many sleep delays were asked for, and whether the last one is held now.
        fn delays(&self) -> (usize, bool) {
            use std::io::Read;
            let delays = self.delays.lock().unwrap();
            let held = delays.last().is_some_and(|mut last| {
                last.set_nonblocking(true).unwrap();
                last.read(&mut [0])
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
            });
            (delays.len(), held)
        }

        async fn until(&self, delays: (usize, bool)) {
            let end = std::time::Instant::now() + WAIT;
            while self.delays() != delays {
                assert!(
                    std::time::Instant::now() < end,
                    "{:?}, not {delays:?}",
                    self.delays()
                );
                gtk::glib::timeout_future(Duration::from_millis(20)).await;
            }
        }
    }

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl FakeLogind {
        async fn get_session(&self, _session_id: String) -> zbus::OwnedObjectPath {
            self.answer(Silent::GetSession).await;
            zbus::OwnedObjectPath::try_from(SESSION).unwrap()
        }

        async fn inhibit(
            &self,
            _what: String,
            _who: String,
            _why: String,
            _mode: String,
        ) -> OwnedFd {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            self.delays.lock().unwrap().push(ours);
            self.answer(Silent::Inhibit).await;
            std::os::fd::OwnedFd::from(theirs).into()
        }

        #[zbus(signal)]
        async fn prepare_for_sleep(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            start: bool,
        ) -> zbus::Result<()>;
    }

    struct FakeProperties(FakeLogind);

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl FakeProperties {
        #[zbus(property)]
        async fn service(&self) -> String {
            self.0.answer(Silent::Properties).await;
            "greetd".to_owned()
        }

        #[zbus(property)]
        async fn locked_hint(&self) -> bool {
            self.0.answer(Silent::Properties).await;
            false
        }

        fn set_locked_hint(&self, locked: bool) {
            self.0.told.lock().unwrap().push(locked);
        }

        fn terminate(&self) {
            *self.0.terminated.lock().unwrap() += 1;
        }

        #[zbus(signal)]
        async fn lock(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;
    }

    /// Runs the whole daemon with a lock screen that is `script` and a logind that is `silent`, next to `test`, until
    /// either ends. What the daemon ended with, if it was the first.
    fn with_daemon(
        script: &str,
        silent: Silent,
        test: impl AsyncFnOnce(&FakeLogind, &zbus::object_server::SignalEmitter<'_>),
    ) -> Option<zbus::Result<()>> {
        with_daemon_at(PACE, script, silent, test)
    }

    /// `with_daemon` with other waits.
    fn with_daemon_at(
        pace: Pace,
        script: &str,
        silent: Silent,
        test: impl AsyncFnOnce(&FakeLogind, &zbus::object_server::SignalEmitter<'_>),
    ) -> Option<zbus::Result<()>> {
        let (daemon, address) = private_bus();
        let process = std::path::PathBuf::from(format!("/proc/{}", daemon.0.id()));
        let daemon = Arc::new(Mutex::new(daemon));
        let logind = FakeLogind {
            bus: Arc::downgrade(&daemon),
            address: Arc::new(Mutex::new(address)),
            silent: Arc::new(Mutex::new(silent)),
            delays: Arc::default(),
            told: Arc::default(),
            warnings: Arc::default(),
            terminated: Arc::default(),
        };
        let ended = gtk::glib::MainContext::new().block_on(async {
            let connection = logind.serve().await;
            let emitter = zbus::object_server::SignalEmitter::new(&connection, MANAGER).unwrap();
            let daemons = logind.clone();
            let bus = move || {
                let address = match *daemons.silent.lock().unwrap() {
                    Silent::Bus => NO_BUS.to_owned(),
                    _ => daemons.address(),
                };
                zbus::connection::Builder::address(address.as_str())
            };
            let screen = Screen::new(vec![
                "/bin/sh".into(),
                "-c".into(),
                script.to_owned().into(),
            ]);
            let warn =
                async |summary: &str| logind.warnings.lock().unwrap().push(summary.to_owned());
            let run = std::pin::pin!(run_on(
                bus,
                screen,
                futures_util::stream::pending(),
                warn,
                true,
                pace
            ));
            let test = std::pin::pin!(test(&logind, &emitter));
            let both = futures_util::future::select(run, test);
            let ended = match gtk::glib::future_with_timeout(WAIT * 2, both)
                .await
                .expect("the daemon is stuck")
            {
                futures_util::future::Either::Left((ended, _)) => Some(ended),
                futures_util::future::Either::Right(_) => None,
            };
            assert_eq!(logind.warned(), [] as [&str; 0]);
            ended
        });
        // Left behind, the bus would keep running, and the test run's output open.
        drop(daemon);
        assert!(!process.exists(), "the bus outlived the test");
        ended
    }

    /// A lock screen that is `first` on its first `times` runs and `then` afterwards, and the file that counts the runs.
    fn first_then(
        name: &str,
        times: usize,
        first: &str,
        then: &str,
    ) -> (String, std::path::PathBuf) {
        let runs =
            std::env::temp_dir().join(format!("autark-lock-daemon-{name}-{}", std::process::id()));
        std::fs::write(&runs, "").unwrap();
        let script = format!(
            "echo run >> {0}; if [ $(wc -l < {0}) -le {times} ]; then {first}; else {then}; fi",
            runs.display()
        );
        (script, runs)
    }

    fn count(runs: &std::path::Path) -> usize {
        std::fs::read_to_string(runs).unwrap().lines().count()
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = std::time::Instant::now() + WAIT;
        while !done() {
            assert!(std::time::Instant::now() < end, "never: {what}");
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
    }

    /// Waits until no lock screen has been started for a while.
    async fn slows_down(runs: &std::path::Path) {
        let end = std::time::Instant::now() + WAIT;
        let (mut seen, mut since) = (count(runs), std::time::Instant::now());
        while since.elapsed() < Duration::from_millis(700) {
            assert!(std::time::Instant::now() < end, "the tries never slow down");
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
            if count(runs) != seen {
                (seen, since) = (count(runs), std::time::Instant::now());
            }
        }
    }

    /// Whether four tries, of two starts each, come soon.
    async fn tries_often_again(runs: &std::path::Path) {
        let (seen, since) = (count(runs), std::time::Instant::now());
        until("four more tries", || count(runs) >= seen + 8).await;
        assert!(since.elapsed() < Duration::from_millis(1500));
    }

    #[test]
    fn a_lock_screen_that_never_comes_back_is_tried_less_often_until_a_lock_request_or_a_wake_up() {
        let (script, runs) = first_then("backs-off", 1, "echo locked", "exit 1");
        let pace = Pace {
            retry: Duration::from_millis(100),
            ..PACE
        };
        let ended = with_daemon_at(pace, &script, Silent::Nothing, async |logind, emitter| {
            logind.until((1, true)).await;
            slows_down(&runs).await;
            let session =
                zbus::object_server::SignalEmitter::new(emitter.connection(), SESSION).unwrap();
            FakeProperties::lock(&session).await.unwrap();
            tries_often_again(&runs).await;

            slows_down(&runs).await;
            FakeLogind::prepare_for_sleep(emitter, true).await.unwrap();
            logind.until((1, false)).await;
            FakeLogind::prepare_for_sleep(emitter, false).await.unwrap();
            logind.until((2, true)).await;
            tries_often_again(&runs).await;
            logind.warned();
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_logind_that_is_silent_at_the_start_is_asked_again_behind_a_lock_screen() {
        for silent in [Silent::GetSession, Silent::Properties] {
            // The first lock screen crashes while logind is still silent.
            let (script, runs) =
                first_then("silent", 1, "echo locked", "echo locked; exec sleep 15");
            let ended = with_daemon(&script, silent, async |logind, emitter| {
                until("a second lock screen", || count(&runs) == 2).await;
                assert_eq!(logind.delays().0, 0);
                *logind.silent.lock().unwrap() = Silent::Nothing;
                // From here on it's the daemon it would have been.
                logind.until((1, true)).await;
                until("the hint", || *logind.told.lock().unwrap() == [true]).await;
                FakeLogind::prepare_for_sleep(emitter, true).await.unwrap();
                logind.until((1, false)).await;
                assert_eq!(count(&runs), 2);
            });
            assert!(ended.is_none(), "{silent:?}: {ended:?}");
            std::fs::remove_file(&runs).unwrap();
        }
    }

    #[test]
    fn a_password_given_while_logind_was_silent_is_not_asked_for_again() {
        // logind then says the login asked for none, but the lock screen has.
        let (script, runs) = first_then("given", 9, "echo locked; echo unlocked", "exit 1");
        let ended = with_daemon(&script, Silent::GetSession, async |logind, _| {
            until("a lock screen", || count(&runs) == 1).await;
            *logind.silent.lock().unwrap() = Silent::Nothing;
            logind.until((1, true)).await;
            gtk::glib::timeout_future(Duration::from_millis(300)).await;
            assert_eq!(count(&runs), 1);
            assert_eq!(*logind.told.lock().unwrap(), [] as [bool; 0]);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_lock_screen_that_fails_while_logind_is_silent_is_tried_again() {
        let (script, runs) = first_then("fails", 2, "exit 1", "echo locked; exec sleep 15");
        let ended = with_daemon(&script, Silent::GetSession, async |logind, _| {
            until("a third try", || count(&runs) == 3).await;
            assert_eq!(logind.delays().0, 0);
            assert_eq!(logind.warned().len(), 1);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_lock_screen_that_replaces_a_slow_one_counts_as_having_locked() {
        let (script, runs) = first_then(
            "replaces",
            1,
            "sleep 0.4; exit 1",
            "echo locked; echo unlocked",
        );
        // Next to a daemon that has nothing to do here: only its logind is of use.
        let idle = "echo locked; exec sleep 9";
        let ended = with_daemon(idle, Silent::Nothing, async |logind, _| {
            let address = logind.address();
            let bus = || zbus::connection::Builder::address(address.as_str());
            let mut screen =
                Screen::new(vec!["/bin/sh".into(), "-c".into(), script.clone().into()]);
            let mut said = screen.said().boxed_local().fuse();
            let (_, locked) = ask_behind_lock(
                &bus,
                None,
                &mut screen,
                &mut said,
                &async |_: &str| {},
                Duration::from_millis(100),
                PACE,
            )
            .await;
            // The person has unlocked it by now, and so isn't asked again.
            assert!(locked && !screen.locked());
        });
        assert!(ended.is_none(), "{ended:?}");
        assert_eq!(count(&runs), 2);
        std::fs::remove_file(&runs).unwrap();
    }

    /// Long enough for a daemon that was going to end, or to start a lock screen, to have done it.
    async fn a_while() {
        gtk::glib::timeout_future(Duration::from_millis(500)).await;
    }

    /// Waits that are over soon.
    const SOON: Pace = Pace {
        ask: Duration::from_millis(100),
        retry: Duration::from_millis(100),
        held: Duration::from_millis(100),
        start: START_WAIT,
    };

    #[test]
    fn with_no_bus_at_all_the_screen_is_locked_and_the_bus_is_tried_until_it_is_there() {
        let (script, runs) = first_then("no-bus", 9, "echo locked; exec sleep 15", "exit 1");
        let ended = with_daemon_at(SOON, &script, Silent::Bus, async |logind, _| {
            until("a lock screen", || count(&runs) == 1).await;
            a_while().await;
            *logind.silent.lock().unwrap() = Silent::Nothing;
            logind.until((1, true)).await;
            until("the hint", || *logind.told.lock().unwrap() == [true]).await;
            assert_eq!(count(&runs), 1);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_bus_that_closes_while_logind_is_silent_is_waited_for() {
        let (script, runs) = first_then("closes", 9, "echo locked; exec sleep 15", "exit 1");
        let ended = with_daemon_at(SOON, &script, Silent::GetSession, async |logind, _| {
            until("a lock screen", || count(&runs) == 1).await;
            logind.stop_bus();
            a_while().await;
            *logind.silent.lock().unwrap() = Silent::Nothing;
            let _logind = logind.restart_bus().await;
            logind.until((1, true)).await;
            assert_eq!(count(&runs), 1);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_lock_screen_that_cannot_start_is_tried_less_often_while_there_is_no_bus() {
        let (script, runs) = first_then("no-bus-fails", 0, "exit 1", "exit 1");
        let ended = with_daemon_at(SOON, &script, Silent::Bus, async |logind, _| {
            // Past the quick tries, of two starts each.
            until("the quick tries", || count(&runs) >= 20).await;
            slows_down(&runs).await;
            assert_eq!(logind.warned().len(), 1);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_logind_that_gives_no_sleep_delay_at_the_start_is_asked_again() {
        let ended = with_daemon(
            "echo locked; exec sleep 15",
            Silent::Inhibit,
            async |logind, _| {
                until("the first time", || logind.delays().0 == 1).await;
                *logind.silent.lock().unwrap() = Silent::Nothing;
                logind.until((2, true)).await;
            },
        );
        assert!(ended.is_none(), "{ended:?}");
    }

    #[test]
    fn a_bus_that_goes_away_while_locked_is_waited_for_and_the_lock_screen_stays() {
        // systemd would stop the lock screen with the daemon, and another would come up under the person's hands.
        let (script, runs) = first_then("gone", 9, "echo locked; exec sleep 15", "exit 1");
        let ended = with_daemon_at(SOON, &script, Silent::Nothing, async |logind, _| {
            until("the hint", || *logind.told.lock().unwrap() == [true]).await;
            logind.until((1, true)).await;
            logind.stop_bus();
            a_while().await;
            let logind_again = logind.restart_bus().await;
            // It's the daemon it was: it holds the sleep delay and hears a lock request and a sleep.
            logind.until((2, true)).await;
            until("the hint", || *logind.told.lock().unwrap() == [true, true]).await;
            let session = zbus::object_server::SignalEmitter::new(&logind_again, SESSION).unwrap();
            FakeProperties::lock(&session).await.unwrap();
            let manager = zbus::object_server::SignalEmitter::new(&logind_again, MANAGER).unwrap();
            FakeLogind::prepare_for_sleep(&manager, true).await.unwrap();
            logind.until((2, false)).await;
            assert_eq!(count(&runs), 1);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_bus_that_goes_away_while_unlocked_locks_the_screen() {
        // Nobody could ask for a lock without it, nor say that the laptop is going to sleep.
        let (script, runs) = first_then(
            "gone-open",
            1,
            "echo locked; echo unlocked",
            "echo locked; exec sleep 15",
        );
        let ended = with_daemon_at(SOON, &script, Silent::Nothing, async |logind, _| {
            logind.until((1, true)).await;
            until("the unlock", || {
                *logind.told.lock().unwrap() == [true, false]
            })
            .await;
            logind.stop_bus();
            until("another lock screen", || count(&runs) == 2).await;
            a_while().await;
            let _logind = logind.restart_bus().await;
            logind.until((2, true)).await;
            until("the hint", || {
                *logind.told.lock().unwrap() == [true, false, true]
            })
            .await;
            assert_eq!(count(&runs), 2);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn an_unlock_while_the_bus_is_away_stands_and_logind_hears_of_it() {
        let (script, runs) = first_then("away", 9, "echo locked; sleep 2; echo unlocked", "exit 1");
        let ended = with_daemon_at(SOON, &script, Silent::Nothing, async |logind, _| {
            until("the hint", || *logind.told.lock().unwrap() == [true]).await;
            logind.stop_bus();
            gtk::glib::timeout_future(Duration::from_millis(2500)).await;
            // logind kept the hint through it.
            let _logind = logind.restart_bus().await;
            until("the unlock", || {
                *logind.told.lock().unwrap() == [true, false]
            })
            .await;
            a_while().await;
            assert_eq!(count(&runs), 1);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    /// A lock screen that runs `script`, in which `$n` is the number of this run and `$err` is where each run writes where
    /// its stderr goes; and the files of runs and of those.
    fn numbered(name: &str, script: &str) -> (String, std::path::PathBuf, std::path::PathBuf) {
        let file = |kind| {
            let path = std::env::temp_dir().join(format!(
                "autark-lock-{kind}-{name}-{}",
                std::process::id()
            ));
            std::fs::write(&path, "").unwrap();
            path
        };
        let (runs, err) = (file("runs"), file("err"));
        let script = format!(
            "echo run >> {0}; n=$(wc -l < {0}); err={1}; readlink /proc/$$/fd/2 >> $err; {script}",
            runs.display(),
            err.display()
        );
        (script, runs, err)
    }

    /// For each run so far, whether its stderr was thrown away.
    fn hushed(err: &std::path::Path) -> Vec<bool> {
        let targets = std::fs::read_to_string(err).unwrap();
        targets.lines().map(|line| line == "/dev/null").collect()
    }

    fn terminated(logind: &FakeLogind) -> usize {
        *logind.terminated.lock().unwrap()
    }

    #[test]
    fn a_lock_held_by_another_program_is_waited_for_and_taken_when_it_goes() {
        let (script, runs, err) = numbered(
            "goes",
            "[ $n -le 3 ] && { echo held; exit 1; }; sleep 0.5; echo locked; exec sleep 3",
        );
        let ended = with_daemon_at(SOON, &script, Silent::Nothing, async |logind, _| {
            until("three refused tries", || count(&runs) >= 3).await;
            assert_eq!(*logind.told.lock().unwrap(), [] as [bool; 0]);
            until("the hint", || *logind.told.lock().unwrap() == [true]).await;
            a_while().await;
            assert_eq!(count(&runs), 4);
            assert_eq!(terminated(logind), 0);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
        std::fs::remove_file(&err).unwrap();
    }

    #[test]
    fn a_lock_that_stays_held_is_tried_at_a_set_pace_and_the_session_is_never_ended() {
        let (script, runs, err) = numbered("stays", "echo held; exit 1");
        let ended = with_daemon_at(SOON, &script, Silent::Nothing, async |logind, _| {
            until("a first try", || count(&runs) >= 1).await;
            let since = std::time::Instant::now();
            until("eight more", || count(&runs) >= 9).await;
            assert!(since.elapsed() >= Duration::from_millis(600), "too fast");
            assert!(since.elapsed() < Duration::from_millis(3000), "too slow");
            assert_eq!(terminated(logind), 0);
            // Only the first of them may fill the log.
            assert_eq!(hushed(&err)[..4], [false, true, true, true]);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
        std::fs::remove_file(&err).unwrap();
    }

    #[test]
    fn a_session_nothing_has_locked_is_ended_after_two_starts() {
        let (script, runs, err) = numbered("none", "exit 1");
        let ended = with_daemon_at(SOON, &script, Silent::Nothing, async |logind, _| {
            until("the end of the session", || terminated(logind) == 1).await;
            std::future::pending::<()>().await;
        });
        assert!(matches!(ended, Some(Ok(()))), "{ended:?}");
        assert_eq!(count(&runs), 2);
        std::fs::remove_file(&runs).unwrap();
        std::fs::remove_file(&err).unwrap();
    }

    #[test]
    fn the_third_failure_in_a_row_after_held_ends_the_session() {
        let (script, runs, err) = numbered("third", "[ $n -eq 1 ] && echo held; exit 1");
        let ended = with_daemon_at(SOON, &script, Silent::Nothing, async |logind, _| {
            until("the end of the session", || terminated(logind) == 1).await;
            std::future::pending::<()>().await;
        });
        assert!(matches!(ended, Some(Ok(()))), "{ended:?}");
        // The refused one, then three tries of two starts each.
        assert_eq!(count(&runs), 7);
        std::fs::remove_file(&runs).unwrap();
        std::fs::remove_file(&err).unwrap();
    }

    #[test]
    fn held_again_starts_the_count_of_failures_over() {
        let (script, runs, err) = numbered(
            "over",
            "{ [ $n -eq 1 ] || [ $n -eq 6 ] || [ $n -ge 11 ]; } && echo held; exit 1",
        );
        let ended = with_daemon_at(SOON, &script, Silent::Nothing, async |logind, _| {
            until("held a third time", || count(&runs) >= 13).await;
            assert_eq!(terminated(logind), 0);
            // Thrown away only on the try that follows a refused one.
            let (no, yes) = (false, true);
            assert_eq!(
                hushed(&err)[..11],
                [no, yes, yes, no, no, no, yes, yes, no, no, no]
            );
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
        std::fs::remove_file(&err).unwrap();
    }

    #[test]
    fn a_slow_try_that_ends_while_waiting_leaves_the_next_to_the_wait() {
        let (script, runs, err) = numbered(
            "slow",
            "[ $n -eq 2 ] && { sleep 0.5; exit 1; }; echo held; exit 1",
        );
        // The second try has long given up on its lock screen when that ends.
        let pace = Pace {
            start: Duration::from_millis(200),
            held: Duration::from_secs(2),
            ..SOON
        };
        let ended = with_daemon_at(pace, &script, Silent::Nothing, async |logind, _| {
            until("the second try", || count(&runs) == 2).await;
            // It has ended by now, and the next try is not due.
            gtk::glib::timeout_future(Duration::from_millis(1300)).await;
            assert_eq!(count(&runs), 2);
            until("the next try", || count(&runs) == 3).await;
            assert_eq!(terminated(logind), 0);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
        std::fs::remove_file(&err).unwrap();
    }

    #[test]
    fn a_lock_request_and_sleep_while_waiting_warn_of_nothing() {
        let (script, runs, err) = numbered("asked", "echo held; exit 1");
        // Nothing but what is asked for starts a lock screen.
        let pace = Pace {
            held: WAIT,
            ..SOON
        };
        let ended = with_daemon_at(pace, &script, Silent::Nothing, async |logind, emitter| {
            logind.until((1, true)).await;
            until("the first try", || count(&runs) == 1).await;
            let session =
                zbus::object_server::SignalEmitter::new(emitter.connection(), SESSION).unwrap();
            FakeProperties::lock(&session).await.unwrap();
            until("the asked-for try", || count(&runs) == 2).await;
            FakeLogind::prepare_for_sleep(emitter, true).await.unwrap();
            logind.until((1, false)).await;
            a_while().await;
            assert_eq!(count(&runs), 3);
            assert_eq!(terminated(logind), 0);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
        std::fs::remove_file(&err).unwrap();
    }

    #[test]
    fn the_wait_is_over_once_an_asked_for_lock_screen_holds() {
        let (script, runs, err) = numbered(
            "asked-up",
            "[ $n -eq 1 ] && { echo held; exit 1; }; echo locked; sleep 0.3; echo unlocked",
        );
        let pace = Pace {
            held: Duration::from_secs(1),
            ..SOON
        };
        let ended = with_daemon_at(pace, &script, Silent::Nothing, async |logind, emitter| {
            logind.until((1, true)).await;
            until("the first try", || count(&runs) == 1).await;
            let session =
                zbus::object_server::SignalEmitter::new(emitter.connection(), SESSION).unwrap();
            FakeProperties::lock(&session).await.unwrap();
            until("the unlock", || *logind.told.lock().unwrap() == [true, false]).await;
            // Past the time the wait would have tried again.
            gtk::glib::timeout_future(Duration::from_millis(1500)).await;
            assert_eq!(count(&runs), 2);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
        std::fs::remove_file(&err).unwrap();
    }

    #[test]
    fn a_session_is_not_ended_when_the_lock_screen_does_not_come_up_after_the_bus_went_away() {
        let (script, runs) = first_then("gone-fails", 1, "echo locked; echo unlocked", "exit 1");
        let ended = with_daemon_at(SOON, &script, Silent::Nothing, async |logind, _| {
            logind.until((1, true)).await;
            until("the unlock", || {
                *logind.told.lock().unwrap() == [true, false]
            })
            .await;
            logind.stop_bus();
            until("a try", || count(&runs) >= 3).await;
            let _logind = logind.restart_bus().await;
            logind.until((2, true)).await;
            let seen = count(&runs);
            until("more tries", || count(&runs) >= seen + 4).await;
            logind.warned();
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_logind_that_restarts_on_waking_is_asked_for_the_delay_again() {
        let ended = with_daemon(
            "echo locked; exec sleep 15",
            Silent::Nothing,
            async |logind, emitter| {
                logind.until((1, true)).await;
                FakeLogind::prepare_for_sleep(emitter, true).await.unwrap();
                logind.until((1, false)).await;
                *logind.silent.lock().unwrap() = Silent::Inhibit;
                FakeLogind::prepare_for_sleep(emitter, false).await.unwrap();
                while logind.delays().0 < 2 {
                    gtk::glib::timeout_future(Duration::from_millis(20)).await;
                }
                // It goes with the call unanswered, and the bus says so before the time is up.
                emitter.connection().clone().close().await.unwrap();
                *logind.silent.lock().unwrap() = Silent::Nothing;
                let _logind = logind.serve().await;
                logind.until((3, true)).await;
            },
        );
        assert!(ended.is_none(), "{ended:?}");
    }

    #[test]
    fn a_logind_that_does_not_answer_on_waking_is_asked_for_the_delay_again() {
        let ended = with_daemon(
            "echo locked; exec sleep 15",
            Silent::Nothing,
            async |logind, emitter| {
                logind.until((1, true)).await;
                // The screen locks at the start, as greetd's login isn't taken for one. Then sleep lets the delay go.
                FakeLogind::prepare_for_sleep(emitter, true).await.unwrap();
                logind.until((1, false)).await;
                *logind.silent.lock().unwrap() = Silent::Inhibit;
                FakeLogind::prepare_for_sleep(emitter, false).await.unwrap();
                while logind.delays().0 < 2 {
                    gtk::glib::timeout_future(Duration::from_millis(20)).await;
                }
                *logind.silent.lock().unwrap() = Silent::Nothing;
                logind.until((3, true)).await;
            },
        );
        assert!(ended.is_none(), "{ended:?}");
    }

    const WAIT: Duration = Duration::from_secs(10);

    impl FakeSession {
        fn told(&self) -> Vec<bool> {
            self.told.lock().unwrap().clone()
        }
    }

    /// Hears the lock screen out until it ends; says whether it should be started again.
    async fn hear_out(screen: &mut Screen, hint: &mut Hint<'_>) -> bool {
        let said = screen.said();
        loop {
            let (run, word) = said.recv().await.unwrap();
            let again = hint.heard(screen, run, word).await;
            if word == Said::Ended {
                return again;
            }
        }
    }

    #[test]
    fn logind_hears_of_the_lock_and_of_the_unlock() {
        with_logind(
            "echo locked; echo unlocked",
            async |logind, screen, hint| {
                for _ in 0..2 {
                    assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                    assert_eq!(logind.told().last(), Some(&true));
                    assert!(!hear_out(screen, hint).await);
                    assert_eq!(logind.told().last(), Some(&false));
                }
                assert_eq!(logind.told(), [true, false, true, false]);
            },
        );
    }

    #[test]
    fn a_lock_screen_that_crashes_leaves_the_screen_locked_until_the_next_one_unlocks() {
        let mark = std::env::temp_dir().join(format!("autark-lock-crash-{}", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        let script = format!(
            "echo locked; [ -e {0} ] && echo unlocked; : > {0}",
            mark.display()
        );
        with_logind(&script, async |logind, screen, hint| {
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
            assert!(hear_out(screen, hint).await);
            assert_eq!(logind.told(), [true]);
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
            assert_eq!(logind.told(), [true]);
            assert!(!hear_out(screen, hint).await);
            assert_eq!(logind.told(), [true, false]);
        });
        std::fs::remove_file(&mark).unwrap();
    }

    #[test]
    fn a_crashed_lock_screen_that_cannot_start_again_still_counts_as_locked() {
        let mark = std::env::temp_dir().join(format!("autark-lock-stuck-{}", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        let script = format!("[ -e {0} ] && exit 1; : > {0}; echo locked", mark.display());
        with_logind(&script, async |logind, screen, hint| {
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
            assert!(hear_out(screen, hint).await);
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Failed);
            assert_eq!(logind.told(), [true]);
        });
        std::fs::remove_file(&mark).unwrap();
    }

    #[test]
    fn a_lock_screen_that_never_locked_is_not_a_locked_screen() {
        with_logind("exit 1", async |logind, screen, hint| {
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Failed);
            assert_eq!(logind.told(), [] as [bool; 0]);
        });
    }

    #[test]
    fn a_slow_lock_screen_counts_from_when_it_says_locked() {
        with_logind(
            "sleep 1; echo locked; echo unlocked",
            async |logind, screen, hint| {
                assert_eq!(
                    hint.lock(screen, Duration::from_millis(100)).await,
                    Locking::Slow
                );
                assert_eq!(logind.told(), [] as [bool; 0]);
                // Asked again, the same one is waited for.
                assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                assert_eq!(logind.told(), [true]);
                hear_out(screen, hint).await;
                assert_eq!(logind.told(), [true, false]);
            },
        );
    }

    #[test]
    fn a_lock_asked_for_while_the_lock_screen_closes_is_told_too() {
        with_logind(
            "echo locked; echo unlocked; sleep 0.3",
            async |logind, screen, hint| {
                assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                let (run, word) = screen.said().recv().await.unwrap();
                assert_eq!(word, Said::Unlocked);
                assert!(!hint.heard(screen, run, word).await);
                assert_eq!(logind.told(), [true, false]);
                assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                assert_eq!(logind.told(), [true, false, true]);
            },
        );
    }

    #[test]
    fn sleep_is_let_go_before_the_person_is_told_the_screen_did_not_lock() {
        for (script, locks) in [("echo locked", true), ("exit 1", false), ("sleep 1", false)] {
            with_logind(script, async |_, screen, hint| {
                let mut delay = Some(std::rc::Rc::new(()));
                let held = std::rc::Rc::downgrade(delay.as_ref().unwrap());
                let mut told = None;
                let warn = async |summary: &str| {
                    assert_eq!(held.strong_count(), 0, "sleep was still held: {script}");
                    told = Some(summary.to_owned());
                };
                let wait = Duration::from_millis(500);
                lock_for_sleep(hint, screen, &mut delay, wait, false, warn).await;
                assert!(delay.is_none());
                assert_eq!(told.is_none(), locks, "{script}");
            });
        }
    }

    #[test]
    fn a_lock_screen_that_did_not_come_up_at_the_start_is_tried_again_until_it_does() {
        let runs = std::env::temp_dir().join(format!("autark-lock-retry-{}", std::process::id()));
        std::fs::write(&runs, "").unwrap();
        // Two runs a try: the first two tries fail, the third locks.
        let script = format!(
            "echo run >> {0}; [ $(wc -l < {0}) -gt 4 ] || exit 1; echo locked; echo unlocked",
            runs.display()
        );
        with_logind(&script, async |logind, screen, hint| {
            let mut retry = Retry::new(Duration::from_millis(50));
            assert!(retry.due.is_terminated());
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Failed);
            retry.later();
            for left in [true, false] {
                assert!(!retry.due.is_terminated());
                (&mut retry.due).await;
                retry.now(hint, screen, WAIT).await;
                assert_eq!(retry.due.is_terminated(), !left);
            }
            assert_eq!(logind.told(), [true]);
        });
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_lock_screen_that_came_up_after_all_is_not_tried_again() {
        with_logind(
            "sleep 0.3; echo locked; echo unlocked",
            async |_, screen, hint| {
                let mut retry = Retry::new(WAIT);
                assert_eq!(
                    hint.lock(screen, Duration::from_millis(50)).await,
                    Locking::Slow
                );
                retry.later();
                retry.settle(screen);
                assert!(!retry.due.is_terminated());
                let (run, word) = screen.said().recv().await.unwrap();
                assert_eq!(word, Said::Locked);
                hint.heard(screen, run, word).await;
                retry.settle(screen);
                assert!(retry.due.is_terminated());
            },
        );
    }

    #[test]
    fn a_password_accepted_as_the_laptop_goes_to_sleep_does_not_leave_it_open() {
        with_logind(
            // Later than sleep is held for it.
            "echo locked; sleep 0.8; echo unlocked",
            async |logind, screen, hint| {
                assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                let mut delay = Some(());
                lock_for_sleep(hint, screen, &mut delay, WAIT, false, async |_: &str| {}).await;
                assert!(delay.is_none());
                for _ in 0..2 {
                    let (run, word) = screen.said().recv().await.unwrap();
                    assert_eq!(word, Said::Unlocked);
                    assert!(hint.heard(screen, run, word).await);
                    assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                }
                assert_eq!(logind.told(), [true, false, true, false, true]);
            },
        );
    }

    #[test]
    fn sleep_waits_for_an_unlock_that_is_on_its_way() {
        // The first lock screen unlocks, or crashes, just as the laptop goes to sleep. The next one stays.
        for end in ["echo unlocked", "exit 1"] {
            let runs =
                std::env::temp_dir().join(format!("autark-lock-late-{}", std::process::id()));
            std::fs::write(&runs, "").unwrap();
            let script = format!(
                "echo run >> {0}; echo locked; [ $(wc -l < {0}) -eq 1 ] || exec sleep 2; sleep 0.2; {end}",
                runs.display()
            );
            with_logind(&script, async |_, screen, hint| {
                assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                let mut delay = Some(());
                lock_for_sleep(hint, screen, &mut delay, WAIT, false, async |_: &str| {}).await;
                assert!(delay.is_none());
                let started = std::fs::read_to_string(&runs).unwrap().lines().count();
                assert_eq!(started, 2, "{end}");
                assert!(screen.holds(), "{end}");
            });
            std::fs::remove_file(&runs).unwrap();
        }
    }

    #[test]
    fn sleep_does_not_wait_long_for_a_lock_screen_that_stays() {
        with_logind("echo locked; exec sleep 2", async |_, screen, hint| {
            let mut delay = Some(());
            let asked = std::time::Instant::now();
            lock_for_sleep(hint, screen, &mut delay, WAIT, false, async |_: &str| {}).await;
            // It has only just come up, so nobody can have typed a password.
            assert!(asked.elapsed() < Duration::from_millis(400));
            let mut delay = Some(());
            let asked = std::time::Instant::now();
            lock_for_sleep(hint, screen, &mut delay, WAIT, false, async |_: &str| {}).await;
            assert!(asked.elapsed() < Duration::from_millis(900));
            assert!(delay.is_none() && screen.holds());
        });
    }

    #[test]
    fn an_unlock_from_before_sleep_does_not_stand_however_slow_logind_is_on_waking() {
        with_logind("echo locked; echo unlocked", async |_, screen, hint| {
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
            let mut delay = None;
            screen.sleeping(true);
            // The daemon hears nothing while it waits for logind.
            let slow = async {
                gtk::glib::timeout_future(Duration::from_millis(600)).await;
                Some(())
            };
            wake(screen, &mut delay, slow).await;
            assert!(delay.is_some());
            let (run, word) = screen.said().recv().await.unwrap();
            assert_eq!(word, Said::Unlocked);
            assert!(hint.heard(screen, run, word).await);
        });
    }

    /// The notification service: what it was told, and whether it never answers.
    #[derive(Clone, Default)]
    struct FakeNotifications {
        told: Arc<Mutex<Vec<String>>>,
        /// For each one answered, whether whoever sent it was still on the bus.
        answered: Arc<Mutex<Vec<bool>>>,
        silent: bool,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl FakeNotifications {
        #[allow(clippy::too_many_arguments)]
        async fn notify(
            &self,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(connection)] connection: &zbus::Connection,
            _app_name: String,
            _replaces_id: u32,
            _app_icon: String,
            summary: String,
            _body: String,
            _actions: Vec<String>,
            _hints: std::collections::HashMap<String, zbus::OwnedVariant>,
            _expire_timeout: i32,
        ) -> u32 {
            self.told.lock().unwrap().push(summary);
            if self.silent {
                std::future::pending::<()>().await;
            }
            // Not on this thread: every connection of the tests is served from it.
            let (later, wait) = async_channel::bounded(1);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(1500));
                let _ = later.send_blocking(());
            });
            wait.recv().await.unwrap();
            let bus = zbus::fdo::DBusProxy::new(connection).await.unwrap();
            let sender = header.sender().unwrap().to_owned();
            let there = bus.name_has_owner(sender.into()).await.unwrap();
            self.answered.lock().unwrap().push(there);
            1
        }
    }

    #[test]
    fn a_notification_is_given_its_time_and_the_daemon_does_not_wait_for_it() {
        for answers in [true, false] {
            let (_daemon, address) = private_bus();
            gtk::glib::MainContext::new().block_on(async {
                let service = FakeNotifications {
                    silent: !answers,
                    ..Default::default()
                };
                let _service = zbus::connection::Builder::address(address.as_str())
                    .serve_at("/org/freedesktop/Notifications", service.clone())
                    .name("org.freedesktop.Notifications")
                    .build()
                    .await
                    .unwrap();
                let asked = std::time::Instant::now();
                let address = address.clone();
                let bus = async move {
                    zbus::connection::Builder::address(address.as_str())
                        .build()
                        .await
                };
                warn_on(bus, "It did not lock");
                assert!(asked.elapsed() < Duration::from_millis(100));
                until("the notification", || {
                    *service.told.lock().unwrap() == ["It did not lock"]
                })
                .await;
                if answers {
                    // The service takes longer over it than a second, and the daemon is still there to hear it.
                    until("its answer", || {
                        !service.answered.lock().unwrap().is_empty()
                    })
                    .await;
                    assert_eq!(*service.answered.lock().unwrap(), [true]);
                }
            });
        }
    }

    #[test]
    fn a_lock_screen_that_keeps_crashing_is_tried_again_later() {
        // One run and the five restarts, and then a try that holds.
        let (script, runs) = first_then("crashing", 6, "echo locked", "echo locked; exec sleep 5");
        with_logind(&script, async |logind, screen, hint| {
            let mut retry = Retry::new(Duration::from_millis(100));
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
            retry.settle(screen);
            assert!(retry.due.is_terminated());
            while hear_out(screen, hint).await {
                assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                retry.settle(screen);
            }
            assert_eq!(count(&runs), 6);
            assert!(screen.locked() && screen.stranded());
            retry.settle(screen);
            assert!(!retry.due.is_terminated());
            // Other things happen meanwhile, and don't put it off.
            assert!(futures_util::poll!(&mut retry.due).is_pending());
            gtk::glib::timeout_future(Duration::from_millis(60)).await;
            retry.settle(screen);
            let asked = std::time::Instant::now();
            (&mut retry.due).await;
            assert!(asked.elapsed() < Duration::from_millis(90));
            retry.now(hint, screen, WAIT).await;
            assert_eq!(count(&runs), 7);
            retry.settle(screen);
            assert!(screen.holds() && retry.due.is_terminated());
            assert_eq!(logind.told(), [true]);
        });
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_crashed_lock_screen_that_cannot_start_is_tried_again_later() {
        let (script, runs) = first_then("cannot", 1, "echo locked", "exit 1");
        with_logind(&script, async |_, screen, hint| {
            let mut retry = Retry::new(Duration::from_millis(50));
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
            assert!(hear_out(screen, hint).await);
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Failed);
            for _ in 0..2 {
                retry.settle(screen);
                assert!(!retry.due.is_terminated());
                (&mut retry.due).await;
                retry.now(hint, screen, WAIT).await;
            }
            // Two starts a try.
            assert_eq!(count(&runs), 7);
        });
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_screen_that_was_unlocked_or_never_locked_is_not_locked_later() {
        for script in ["echo locked; echo unlocked", "exit 1"] {
            with_logind(script, async |_, screen, hint| {
                let mut retry = Retry::new(WAIT);
                if hint.lock(screen, WAIT).await == Locking::Locked {
                    hear_out(screen, hint).await;
                }
                retry.settle(screen);
                assert!(retry.due.is_terminated(), "{script}");
            });
        }
    }

    #[test]
    fn a_lock_screen_that_keeps_crashing_while_logind_is_silent_is_tried_again() {
        let (script, runs) = first_then(
            "silent-crash",
            6,
            "echo locked",
            "echo locked; exec sleep 9",
        );
        let ended = with_daemon(&script, Silent::GetSession, async |logind, _| {
            until("six crashes", || count(&runs) == 6).await;
            until("a seventh try", || count(&runs) == 7).await;
            assert_eq!(logind.delays().0, 0);
        });
        assert!(ended.is_none(), "{ended:?}");
        std::fs::remove_file(&runs).unwrap();
    }

    #[test]
    fn a_daemon_started_while_the_screen_is_locked_puts_the_lock_screen_up() {
        with_logind("echo locked", async |logind, screen, hint| {
            assert!(!facts(hint.session).await.unwrap().locked);
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
            // That daemon dies here, and systemd stops its lock screen with it; nobody has unlocked. The next one
            // knows only what logind does.
            let found = SessionFacts {
                locked: facts(hint.session).await.unwrap().locked,
                ..console_login()
            };
            assert!(wants_lock(Reason::SessionStart, &found, true));
            let mut screen = Screen::new(vec![
                "/bin/sh".into(),
                "-c".into(),
                "echo locked; echo unlocked".into(),
            ]);
            let mut hint = Hint::new(hint.session);
            assert_eq!(hint.lock(&mut screen, WAIT).await, Locking::Locked);
            assert!(!hear_out(&mut screen, &mut hint).await);
            assert_eq!(logind.told(), [true, true, false]);
            // Once it's unlocked, a daemon that starts has nothing to put back.
            assert!(!facts(hint.session).await.unwrap().locked);
        });
    }

    #[test]
    fn a_hint_that_cannot_be_read_counts_as_locked() {
        with_logind("exit 1", async |_, _, hint| {
            let nobody = SessionProxy::builder(hint.session.inner().connection())
                .path("/org/freedesktop/login1/session/none")
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await
                .unwrap();
            assert!(facts(&nobody).await.unwrap().locked);
        });
    }

    #[test]
    fn a_new_lock_screen_that_does_not_come_up_leaves_logind_its_hint() {
        with_logind("exit 1", async |logind, screen, hint| {
            *logind.hint.lock().unwrap() = true;
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Failed);
            assert!(facts(hint.session).await.unwrap().locked);
        });
    }

    #[test]
    fn only_a_session_whose_login_asked_for_no_password_is_ended_without_its_lock_screen() {
        // The other one's screen is still locked by the compositor, and the person's work is behind it.
        let found = SessionFacts {
            locked: true,
            ..console_login()
        };
        assert!(!ends_unlocked(&found));
        assert!(ends_unlocked(&SessionFacts::default()));
        assert!(ends_unlocked(&SessionFacts {
            locked: true,
            ..SessionFacts::default()
        }));
    }

    #[test]
    fn a_logind_that_never_answers_does_not_keep_a_crashed_lock_screen_down() {
        let mark = std::env::temp_dir().join(format!("autark-lock-silent-{}", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        let script = format!(
            "echo locked; [ -e {0} ] && echo unlocked; : > {0}",
            mark.display()
        );
        with_logind(&script, async |logind, screen, hint| {
            *logind.silent.lock().unwrap() = true;
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
            assert!(hear_out(screen, hint).await);
            assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
            // It may have taken the hint without saying so, so the unlock is told whatever came of the lock.
            *logind.silent.lock().unwrap() = false;
            assert!(!hear_out(screen, hint).await);
            assert_eq!(logind.told().last(), Some(&false));
        });
        std::fs::remove_file(&mark).unwrap();
    }

    #[test]
    fn a_hint_that_logind_refused_is_given_again_and_never_stops_the_lock() {
        with_logind(
            "echo locked; echo unlocked",
            async |logind, screen, hint| {
                *logind.refuses.lock().unwrap() = true;
                assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                *logind.refuses.lock().unwrap() = false;
                assert!(!hear_out(screen, hint).await);
                assert_eq!(logind.told(), [true, false]);
                assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                // The unlock is refused; the lock screen's end is the next chance to say it.
                *logind.refuses.lock().unwrap() = true;
                let said = screen.said();
                let (run, word) = said.recv().await.unwrap();
                hint.heard(screen, run, word).await;
                *logind.refuses.lock().unwrap() = false;
                assert!(!hear_out(screen, hint).await);
                assert_eq!(logind.told(), [true, false, true, false, false]);
            },
        );
    }

    #[test]
    fn nothing_from_logind_is_said_once_and_then_at_most_once_a_minute() {
        let start = std::time::Instant::now();
        let mut said = Seldom::default();
        let told: Vec<u64> = (0..200)
            .step_by(5)
            .filter(|at| said.due(start + Duration::from_secs(*at)))
            .collect();
        assert_eq!(told, [0, 60, 120, 180]);
    }

    #[test]
    fn a_lock_screen_that_held_for_a_while_is_tried_soon_again_and_one_that_did_not_is_not() {
        let every = Duration::from_millis(100);
        // How long it holds, whether the next one is up before anyone looks, and whether it counts as having come up.
        for (held, at_once, counts) in [
            ("sleep 0.5", false, true),
            ("sleep 0.5", true, true),
            ("true", false, false),
        ] {
            let name = format!("held-{at_once}-{counts}");
            let (script, runs) = first_then(
                &name,
                1,
                &format!("echo locked; {held}"),
                "echo locked; sleep 0.05",
            );
            with_logind(&script, async |_, screen, hint| {
                let mut retry = Retry::new(every);
                // A crash loop behind it: the wait is as long as it gets.
                for _ in 0..20 {
                    retry.later();
                }
                assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                retry.settle(screen);
                assert!(hear_out(screen, hint).await);
                if at_once {
                    assert_eq!(hint.lock(screen, WAIT).await, Locking::Locked);
                    retry.settle(screen);
                    assert!(hear_out(screen, hint).await);
                }
                retry.settle(screen);
                let set = std::time::Instant::now();
                (&mut retry.due).await;
                assert_eq!(set.elapsed() < every * 5, counts, "{held} {at_once}");
            });
            std::fs::remove_file(&runs).unwrap();
        }
    }

    #[test]
    fn the_sleep_delay_follows_the_setting() {
        assert_eq!(hold(true, false, false), Hold::Take);
        assert_eq!(hold(false, true, false), Hold::Release);
        assert_eq!(hold(true, true, false), Hold::Keep);
        assert_eq!(hold(false, false, false), Hold::Keep);
        // Going to sleep releases the delay on purpose; the wake-up takes it again.
        assert_eq!(hold(true, false, true), Hold::Keep);
    }

    fn console_login() -> SessionFacts {
        SessionFacts {
            service: "login".into(),
            kind: "tty".into(),
            class: "user".into(),
            remote: false,
            getty_authenticates: true,
            locked: false,
        }
    }

    #[test]
    fn a_console_login_whose_getty_may_skip_the_password_locks_at_start() {
        // logind says `login` too for `login -f`, which is what an autologin getty without `-p` runs.
        let session = SessionFacts {
            getty_authenticates: false,
            ..console_login()
        };
        assert!(!authenticated(&session));
        assert!(wants_lock(Reason::SessionStart, &session, true));
        assert!(wants_lock(Reason::LockRequest, &session, true));
    }

    #[test]
    fn a_console_login_through_the_login_stack_is_authenticated_and_does_not_lock_at_start() {
        assert!(authenticated(&console_login()));
        assert!(!wants_lock(Reason::SessionStart, &console_login(), true));
    }

    #[test]
    fn a_session_that_did_not_come_from_logins_pam_stack_locks_at_start() {
        for service in ["greetd", "sshd", "systemd-user", "su", ""] {
            let session = SessionFacts {
                service: service.into(),
                ..console_login()
            };
            assert!(!authenticated(&session), "{service:?}");
            assert!(
                wants_lock(Reason::SessionStart, &session, true),
                "{service:?}"
            );
        }
    }

    #[test]
    fn a_session_that_is_not_a_local_text_console_one_of_the_user_class_locks_at_start() {
        for (kind, class, remote) in [
            ("wayland", "user", false),
            ("x11", "user", false),
            ("tty", "greeter", false),
            ("tty", "background", false),
            ("tty", "user", true),
        ] {
            let session = SessionFacts {
                kind: kind.into(),
                class: class.into(),
                remote,
                ..console_login()
            };
            assert!(
                wants_lock(Reason::SessionStart, &session, true),
                "{kind} {class} {remote}"
            );
        }
    }

    #[test]
    fn when_logind_says_nothing_the_start_is_locked() {
        assert!(!authenticated(&SessionFacts::default()));
        assert!(wants_lock(
            Reason::SessionStart,
            &SessionFacts::default(),
            true
        ));
    }

    #[test]
    fn a_lock_request_always_locks_even_in_an_authenticated_session() {
        assert!(wants_lock(Reason::LockRequest, &console_login(), true));
        assert!(wants_lock(Reason::LockRequest, &console_login(), false));
        assert!(wants_lock(
            Reason::LockRequest,
            &SessionFacts::default(),
            false
        ));
    }

    #[test]
    fn sleep_locks_in_an_authenticated_session_when_the_settings_say_so() {
        assert!(wants_lock(Reason::Sleep, &console_login(), true));
        assert!(!wants_lock(Reason::Sleep, &console_login(), false));
        assert!(wants_lock(Reason::Sleep, &SessionFacts::default(), true));
    }
}
