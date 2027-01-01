//! `org.autark.Manor1`: who is watching, and asking the wall while somebody is.

use std::collections::HashSet;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_channel::{Receiver, Sender};
use async_io::Timer;
use autark_accounts::client::{AccountsChangedStream, AccountsProxy};
use autark_accounts::model::{Account, Auth, UNREADABLE, is_unreadable, manor, manor_token};
use autark_accounts::secrets::is_locked;
use futures_util::StreamExt;
use zbus::fdo::{DBusProxy, NameOwnerChangedStream};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

use crate::cache::{self, Cache};
use crate::model::{Snapshot, State, Summary};
use crate::old;
use crate::wall::{self, Failure};

pub const NAME: &str = "org.autark.Manor1";
pub const PATH: &str = "/org/autark/Manor1";

#[derive(Clone, Debug)]
pub struct Config {
    /// Between two reads of a wall that answers.
    pub interval: Duration,
    /// The longest one request may take; the summary and the board are given three times that.
    pub timeout: Duration,
    /// After a failure the wait starts here and doubles up to `longest_retry`.
    pub first_retry: Duration,
    pub longest_retry: Duration,
    /// How long a wall without `/manor/summary` is read from its old pages before it is asked for again.
    pub recheck: Duration,
    pub state_file: PathBuf,
    /// Off only in tests, whose wall is plain HTTP on this computer.
    pub https_only: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            interval: Duration::from_secs(60),
            timeout: Duration::from_secs(10),
            first_retry: Duration::from_secs(1),
            longest_retry: Duration::from_secs(15 * 60),
            recheck: Duration::from_secs(30 * 60),
            state_file: cache::path(),
            https_only: true,
        }
    }
}

/// The wait after `failures` failures in a row (the first is 0): `first`, doubling, at most `longest`.
fn backoff(first: Duration, longest: Duration, failures: u32) -> Duration {
    first.saturating_mul(1 << failures.min(31)).min(longest)
}

#[derive(Default)]
struct Inner {
    /// The bus names watching.
    watchers: HashSet<String>,
    /// Somebody started watching: don't sit out a long wait.
    woken: bool,
    /// The accounts changed: what was remembered of them is out of date.
    accounts_changed: bool,
    snapshot: Snapshot,
    /// The manor `snapshot.summary` came from.
    address: String,
}

struct Shared {
    connection: zbus::Connection,
    config: Config,
    inner: Mutex<Inner>,
    poke: Sender<()>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn json(&self) -> String {
        serde_json::to_string(&self.lock().snapshot).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Changes the snapshot, and signals `Changed` if that made a difference.
    async fn publish(&self, change: impl FnOnce(&mut Inner)) {
        let changed = {
            let mut inner = self.lock();
            let before = inner.snapshot.clone();
            change(&mut inner);
            inner.snapshot != before
        };
        if !changed {
            return;
        }
        let server = self.connection.object_server();
        if let Ok(manor) = server.interface::<_, Manor>(PATH).await
            && let Err(err) = Manor::changed(manor.signal_emitter(), &self.json()).await
        {
            eprintln!("manor: could not signal a change: {err}");
        }
    }

    async fn report(&self, state: State, problem: impl Into<String>) {
        let problem = problem.into();
        self.publish(|inner| {
            inner.snapshot.state = state;
            inner.snapshot.problem = problem;
        })
        .await;
    }

    /// The manor account, if there is one: the first.
    async fn account(&self) -> zbus::Result<Option<Account>> {
        let list = AccountsProxy::new(&self.connection).await?.list().await?;
        let list: Vec<Account> = serde_json::from_str(&list)
            .map_err(|err| zbus::Error::Failure(format!("the account list: {err}")))?;
        Ok(list.into_iter().find(Account::is_manor))
    }

    /// Drops what was read from any manor but `account`'s, from memory and from disk.
    async fn keep_only(&self, account: Option<&Account>) {
        self.publish(|inner| match account {
            None => {
                cache::forget(&self.config.state_file);
                inner.address.clear();
                inner.snapshot = Snapshot {
                    state: State::Unconfigured,
                    ..Snapshot::default()
                };
            }
            Some(account) if inner.address != account.url => {
                cache::forget(&self.config.state_file);
                inner.address.clone_from(&account.url);
                inner.snapshot = Snapshot::default();
            }
            Some(_) => {}
        })
        .await;
    }
}

/// What the poll loop remembers between reads. The token is only ever here, in memory.
#[derive(Default)]
struct Link {
    /// The account the token was asked for: its id, address and way of signing in.
    asked: Option<(String, String, Auth)>,
    token: Option<String>,
    failures: u32,
    /// When the wall was last found to have no `/manor/summary`.
    no_summary: Option<Instant>,
    /// Which old pages failed at the last read, so each is logged when it starts and not every minute.
    failing: [bool; 5],
}

/// Why the token wasn't given: what to show, and how long to wait.
enum Held {
    /// The keyring wants unlocking, or has nothing: asking again soon helps nobody.
    Waits(State, String),
    /// Somebody didn't answer.
    Retry(State, String),
}

/// Reads what the accounts service said when it gave no token.
fn held_back(why: &str) -> Held {
    const NONE: &str = "no token is saved for the manor: remove the account and add it again";
    if is_locked(why) || why.contains("the keyring was not unlocked") {
        let at = why.find("the keyring").unwrap_or(0);
        Held::Waits(State::Locked, why[at..].to_owned())
    } else if why.contains("no secret saved") {
        Held::Waits(State::Refused, NONE.to_owned())
    } else if why.contains("the keyring") && why.contains("ServiceUnknown") {
        Held::Retry(State::Offline, "the keyring isn't running".to_owned())
    } else if let Some(at) = why.find("the keyring") {
        Held::Retry(State::Offline, why[at..].to_owned())
    } else {
        Held::Retry(
            State::Offline,
            "the accounts service didn't give the token".to_owned(),
        )
    }
}

impl Link {
    fn retry(&mut self, config: &Config) -> Duration {
        let wait = backoff(config.first_retry, config.longest_retry, self.failures);
        self.failures = self.failures.saturating_add(1);
        wait
    }

    /// Forgets the token, and with it what was learnt of the wall it was for.
    fn forget_token(&mut self) {
        self.asked = None;
        self.token = None;
        self.no_summary = None;
    }

    /// Asks for `account`'s token. When none is given, says why in the snapshot and returns the wait.
    async fn ask(&mut self, shared: &Shared, account: &Account) -> Result<(), Duration> {
        self.forget_token();
        let credentials = async {
            AccountsProxy::new(&shared.connection)
                .await?
                .credentials(&account.id)
                .await
        };
        match credentials.await {
            Ok((kind, _, secret)) => {
                self.token = (kind == "token").then_some(secret);
                self.asked = Some((account.id.clone(), account.url.clone(), account.auth));
                Ok(())
            }
            Err(err) => {
                let why = err.to_string();
                eprintln!("manor: the token: {why}");
                match held_back(&why) {
                    // Asking again can bring the keyring's prompt back: wait the longest there is, unless
                    // the accounts change or someone new starts watching.
                    Held::Waits(state, problem) => {
                        shared.report(state, problem).await;
                        Err(shared.config.longest_retry)
                    }
                    Held::Retry(state, problem) => {
                        shared.report(state, problem).await;
                        Err(self.retry(&shared.config))
                    }
                }
            }
        }
    }

    /// One read of `address`. `last` is what was read from it before, if anything.
    async fn read(
        &mut self,
        config: &Config,
        address: &str,
        last: Option<Summary>,
    ) -> Result<Summary, Failure> {
        let (address, token) = (address.to_owned(), self.token.clone());
        let (timeout, https_only) = (config.timeout, config.https_only);
        // A wall that had no summary is asked for one again now and then, for when its server is updated.
        let ask_summary = self
            .no_summary
            .is_none_or(|found| found.elapsed() >= config.recheck);
        let reading = blocking::unblock(move || {
            let token = token.as_deref();
            wall::fetch(
                &address,
                token,
                timeout,
                https_only,
                ask_summary,
                last.as_ref(),
            )
        })
        .await?;
        if ask_summary {
            self.no_summary = reading.old.then(Instant::now);
        }
        for line in started_failing(&mut self.failing, &reading.failures) {
            eprintln!("manor: {line}");
        }
        Ok(reading.summary)
    }

    /// One read of the wall. Returns how long to wait before the next.
    async fn attempt(&mut self, shared: &Shared) -> Duration {
        let config = &shared.config;
        let account = match shared.account().await {
            Ok(Some(account)) => account,
            Ok(None) => {
                *self = Link::default();
                shared.keep_only(None).await;
                return config.interval;
            }
            Err(err) => {
                eprintln!("manor: the accounts service: {err}");
                let why = if is_unreadable(&err.to_string()) {
                    UNREADABLE
                } else {
                    "the accounts service didn't answer"
                };
                shared.report(State::Offline, why).await;
                return self.retry(config);
            }
        };
        shared.keep_only(Some(&account)).await;
        let asked = (account.id.clone(), account.url.clone(), account.auth);
        // A token from an earlier read, for the account as it still is.
        let held = self.asked.as_ref() == Some(&asked);
        if !held && self.asked.is_some() {
            self.failures = 0;
        }
        if config.https_only && !account.url.starts_with("https://") {
            shared
                .report(State::Bad, "the manor's address isn't https://")
                .await;
            return config.longest_retry;
        }
        if !held && let Err(wait) = self.ask(shared, &account).await {
            return wait;
        }
        let last = shared.lock().snapshot.summary.clone();
        let mut read = self.read(config, &account.url, last.clone()).await;
        // The account may have another token by now: ask once more before calling it refused.
        if held && matches!(read, Err(Failure::Refused)) {
            let old = self.token.take();
            if let Err(wait) = self.ask(shared, &account).await {
                return wait;
            }
            if self.token != old {
                read = self.read(config, &account.url, last).await;
            }
        }
        match read {
            Ok(summary) => {
                self.failures = 0;
                // The account may have gone while the wall was answering: then nothing of it is kept.
                if let Ok(now) = shared.account().await
                    && now.as_ref().map(|now| &now.url) != Some(&account.url)
                {
                    return Duration::ZERO;
                }
                let as_of = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs() as i64);
                let cache = Cache {
                    address: account.url,
                    as_of,
                    summary,
                };
                if let Err(err) = cache::save(&config.state_file, &cache) {
                    eprintln!("manor: {}: {err}", config.state_file.display());
                }
                shared
                    .publish(|inner| {
                        inner.snapshot = Snapshot {
                            state: if cache.summary.stale {
                                State::Stale
                            } else {
                                State::Ok
                            },
                            as_of: Some(as_of),
                            problem: String::new(),
                            summary: Some(cache.summary),
                        };
                    })
                    .await;
                config.interval
            }
            Err(Failure::Refused) => {
                self.forget_token();
                shared
                    .report(State::Refused, "the manor refused the token")
                    .await;
                config.longest_retry
            }
            Err(Failure::Offline(why)) => {
                shared.report(State::Offline, why).await;
                self.retry(config)
            }
            Err(Failure::Bad(why)) => {
                shared.report(State::Bad, why).await;
                self.retry(config)
            }
        }
    }
}

/// Reads the wall while somebody watches, and not otherwise.
async fn poll(shared: Arc<Shared>, poked: Receiver<()>) {
    let mut link = Link::default();
    let mut next = Instant::now();
    let mut last: Option<Instant> = None;
    loop {
        let (watched, woken, changed) = {
            let mut inner = shared.lock();
            (
                !inner.watchers.is_empty(),
                std::mem::take(&mut inner.woken),
                std::mem::take(&mut inner.accounts_changed),
            )
        };
        // Watched or not: the token of an account that is gone or changed is not held on to.
        if changed {
            link = Link::default();
            next = Instant::now();
        }
        if !watched {
            if poked.recv().await.is_err() {
                return;
            }
            continue;
        }
        if woken {
            // At once, but not faster than the first retry however often watching starts.
            let soonest = last.map_or_else(Instant::now, |at| at + shared.config.first_retry);
            next = next.min(soonest);
        }
        if Instant::now() < next {
            let poke = pin!(poked.recv());
            futures_util::future::select(poke, Timer::at(next)).await;
            continue;
        }
        let wait = link.attempt(&shared).await;
        // Whoever started watching meanwhile gets this answer.
        shared.lock().woken = false;
        last = Some(Instant::now());
        next = Instant::now() + wait;
    }
}

/// Forgets watchers that leave the bus without saying so.
async fn forget_the_gone(shared: Arc<Shared>, mut changes: NameOwnerChangedStream) {
    while let Some(change) = changes.next().await {
        let Ok(change) = change.args() else {
            continue;
        };
        if change.new_owner().is_none() && shared.lock().watchers.remove(change.name().as_str()) {
            let _ = shared.poke.try_send(());
        }
    }
}

/// `address` as an account would keep it, or why it can't be one. Plain HTTP only where the config allows it.
fn tested_address(address: &str, https_only: bool) -> Result<String, String> {
    match address.trim().strip_prefix("http://") {
        Some(rest) if !https_only => Ok(manor(&format!("https://{rest}"), false)?
            .url
            .replacen("https://", "http://", 1)),
        _ => Ok(manor(address, false)?.url),
    }
}

/// Takes up what changed in the accounts at once, whether or not anyone is watching.
async fn follow_the_accounts(shared: Arc<Shared>, mut changes: AccountsChangedStream) {
    while changes.next().await.is_some() {
        shared.lock().accounts_changed = true;
        if let Ok(account) = shared.account().await {
            shared.keep_only(account.as_ref()).await;
        }
        let _ = shared.poke.try_send(());
    }
}

struct Manor {
    shared: Arc<Shared>,
}

#[zbus::interface(name = "org.autark.Manor1")]
impl Manor {
    async fn snapshot(&self) -> String {
        // A removed account's data is not handed out, watched or not.
        if let Ok(account) = self.shared.account().await {
            self.shared.keep_only(account.as_ref()).await;
        }
        self.shared.json()
    }

    async fn watch(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| zbus::fdo::Error::Failed("no sender".to_owned()))?
            .to_owned();
        {
            let mut inner = self.shared.lock();
            if inner.watchers.insert(sender.to_string()) {
                inner.woken = true;
            }
        }
        // It may have left before it was on the list, and then nothing would take it off.
        let bus = DBusProxy::new(&self.shared.connection).await?;
        if !bus.name_has_owner(sender.clone().into()).await? {
            self.shared.lock().watchers.remove(sender.as_str());
        }
        let _ = self.shared.poke.try_send(());
        Ok(())
    }

    async fn unwatch(&self, #[zbus(header)] header: Header<'_>) {
        if let Some(sender) = header.sender() {
            self.shared.lock().watchers.remove(sender.as_str());
        }
        let _ = self.shared.poke.try_send(());
    }

    /// One read of `address` with `token` (empty for none), to try them before an account is made of them:
    /// `reachable`, `refused` (the token) or `offline` (anything else). Nothing of the reply is kept, and the
    /// stored account and its token play no part. What can't be a manor account is `InvalidArgs`.
    async fn test(&self, address: String, token: String) -> zbus::fdo::Result<String> {
        let config = &self.shared.config;
        let invalid = zbus::fdo::Error::InvalidArgs;
        let address = tested_address(&address, config.https_only).map_err(invalid)?;
        let token = manor_token(&token).map_err(invalid)?.map(str::to_owned);
        let (timeout, https_only) = (config.timeout, config.https_only);
        let read = blocking::unblock(move || {
            let token = token.as_deref();
            wall::fetch(&address, token, timeout, https_only, true, None)
        })
        .await;
        Ok(match read {
            Ok(_) => "reachable",
            Err(Failure::Refused) => "refused",
            Err(Failure::Offline(_) | Failure::Bad(_)) => "offline",
        }
        .to_owned())
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, snapshot: &str) -> zbus::Result<()>;
}

/// Serves `org.autark.Manor1` on `connection` until the connection closes, and then returns.
pub async fn run(connection: zbus::Connection, config: Config) -> Result<(), String> {
    let said = |err: zbus::Error| err.to_string();
    let (poke, poked) = async_channel::bounded(1);
    let mut inner = Inner::default();
    if let Some(cache) = cache::load(&config.state_file) {
        inner.address = cache.address;
        inner.snapshot.as_of = Some(cache.as_of);
        inner.snapshot.summary = Some(cache.summary);
    }
    let shared = Arc::new(Shared {
        connection: connection.clone(),
        config,
        inner: Mutex::new(inner),
        poke,
    });
    let bus = DBusProxy::new(&connection).await.map_err(said)?;
    let changes = bus.receive_name_owner_changed().await.map_err(said)?;
    let accounts = async {
        AccountsProxy::new(&connection)
            .await?
            .receive_accounts_changed()
            .await
    };
    let accounts = accounts.await.map_err(said)?;
    connection
        .object_server()
        .at(
            PATH,
            Manor {
                shared: shared.clone(),
            },
        )
        .await
        .map_err(said)?;
    // Before the first call is answered, so a cache left by a removed account is already gone.
    if let Ok(account) = shared.account().await {
        shared.keep_only(account.as_ref()).await;
    }
    connection.request_name(NAME).await.map_err(said)?;
    // The signals end when the bus does, and then there is nobody to read for.
    let reading = pin!(poll(shared.clone(), poked));
    let listening = pin!(forget_the_gone(shared.clone(), changes));
    let following = pin!(follow_the_accounts(shared, accounts));
    let signals = futures_util::future::select(listening, following);
    futures_util::future::select(reading, signals).await;
    Ok(())
}

/// The lines to log: one for each page that has started to fail since the read before.
fn started_failing(failing: &mut [bool; 5], failures: &[Option<Failure>; 5]) -> Vec<String> {
    let lines = old::PAGES
        .iter()
        .zip(failures)
        .zip(failing.iter())
        .filter_map(|((path, failure), was)| {
            // The kind of failure and our own words for it: nothing the wall sent.
            let why = failure.as_ref().filter(|_| !was)?;
            Some(format!("{path}: {why:?}"))
        })
        .collect();
    *failing = failures.each_ref().map(Option::is_some);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failing_page_is_logged_once_each_time_it_starts() {
        let failures = |pages: &[usize]| {
            std::array::from_fn(|page| {
                pages
                    .contains(&page)
                    .then(|| Failure::Offline("timeout".to_owned()))
            })
        };
        let mut failing = [false; 5];
        assert_eq!(
            started_failing(&mut failing, &failures(&[1])),
            [r#"/kitchen/plan: Offline("timeout")"#]
        );
        // Still failing: no more of it. Another one starting is said.
        assert_eq!(
            started_failing(&mut failing, &failures(&[0, 1])),
            [r#"/alfred: Offline("timeout")"#]
        );
        assert!(started_failing(&mut failing, &failures(&[])).is_empty());
        // Back and gone again: said again.
        assert_eq!(started_failing(&mut failing, &failures(&[1])).len(), 1);
    }

    #[test]
    fn what_the_keyring_says_is_told_apart() {
        let told = |why: &str| {
            let why = format!("org.freedesktop.DBus.Error.Failed: {why}");
            match held_back(&why) {
                Held::Waits(state, problem) => (true, state, problem),
                Held::Retry(state, problem) => (false, state, problem),
            }
        };
        for why in [
            "the keyring: the keyring is locked",
            "the keyring: the keyring was not unlocked",
        ] {
            assert_eq!(told(why), (true, State::Locked, why.to_owned()));
        }
        let (waits, state, problem) = told("the keyring: no secret saved for this account");
        assert_eq!((waits, state), (true, State::Refused));
        assert!(problem.starts_with("no token is saved"), "{problem}");
        assert_eq!(
            told("the keyring: org.freedesktop.DBus.Error.ServiceUnknown: no such name"),
            (
                false,
                State::Offline,
                "the keyring isn't running".to_owned()
            )
        );
        assert_eq!(
            told("the keyring: it broke"),
            (false, State::Offline, "the keyring: it broke".to_owned())
        );
        let (waits, state, problem) = told("only Autark's own programs may ask");
        assert_eq!((waits, state), (false, State::Offline));
        assert!(problem.contains("accounts service"), "{problem}");
    }

    #[test]
    fn the_wait_doubles_from_a_second_to_a_quarter_hour() {
        let config = Config::default();
        let waits: Vec<u64> = (0..12)
            .map(|n| backoff(config.first_retry, config.longest_retry, n).as_secs())
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 900, 900]);
        assert_eq!(
            backoff(config.first_retry, config.longest_retry, u32::MAX),
            config.longest_retry
        );
        assert_eq!(config.timeout, Duration::from_secs(10));
        assert!(config.https_only);
    }
}
