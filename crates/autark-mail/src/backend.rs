//! Talking to the mail servers: folders, message lists, reading, deleting and sending, for every account that
//! has mail. A call signs in (a password or an OAuth token from the accounts service) only when the account has
//! no signed-in session already: the session is kept for the next call, and replaced if the server dropped it.
//! Nothing here is a widget; its calls wait on the network, so callers run them off the main thread.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use autark_accounts::client::AccountsProxy;
use autark_accounts::model::{Account, host_port};
use autark_pim::imap::{self, Folder, Imap, Summary};
use autark_pim::mime::{self, Message, Outgoing};
use autark_pim::smtp::{self, Login};
use autark_pim::tls::{self, Io};
use zbus::export::ordered_stream::OrderedStreamExt;

use crate::logic;

/// What an account signs in with: the kind (`password` or `oauth`), the name, and the password or token.
struct Credentials {
    oauth: bool,
    user: String,
    secret: String,
}

fn credentials(account: &Account) -> Result<Credentials, String> {
    async_io::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| format!("the session bus: {err}"))?;
        let accounts = AccountsProxy::new(&connection)
            .await
            .map_err(|err| format!("the accounts service: {err}"))?;
        let (kind, user, secret) = accounts
            .credentials(&account.id)
            .await
            .map_err(|err| format!("{}: {err}", account.name))?;
        Ok(Credentials {
            oauth: kind == "oauth",
            user,
            secret,
        })
    })
}

/// The accounts that have mail.
pub fn accounts() -> Result<Vec<Account>, String> {
    async_io::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| format!("the session bus: {err}"))?;
        let accounts = AccountsProxy::new(&connection)
            .await
            .map_err(|err| format!("the accounts service: {err}"))?;
        let text = accounts
            .list()
            .await
            .map_err(|err| format!("the accounts service: {err}"))?;
        let all: Vec<Account> =
            serde_json::from_str(&text).map_err(|err| format!("the accounts list: {err}"))?;
        let mail: Vec<Account> = all.into_iter().filter(Account::has_mail).collect();
        // An account that was removed (or moved to another server) keeps no signed-in session.
        pool().keep_only(&mail.iter().map(key_of).collect::<Vec<_>>());
        Ok(mail)
    })
}

fn open(account: &Account) -> Result<Imap<tls::Stream>, String> {
    let (host, port) = host_port(&account.imap, 993)?;
    let creds = credentials(account)?;
    let failed = |why: String| format!("{}: {why}", account.name);
    // Told apart from what goes wrong later: a server that can't be connected to is being offline.
    let stream =
        tls::tcp(&host, port).map_err(|why| failed(format!("{}{why}", logic::CANT_REACH)))?;
    let mut session = tls::wrap(&host, stream)
        .and_then(Imap::new)
        .map_err(failed)?;
    let signed_in = if creds.oauth {
        session.login_oauth(&creds.user, &creds.secret)
    } else {
        session.login(&creds.user, &creds.secret)
    };
    signed_in.map_err(|why| failed(refusal(why)))?;
    Ok(session)
}

/// A server's no to signing in, said as that. Not when it says the trouble is its own (RFC 5530).
fn refusal(why: String) -> String {
    let upper = why.to_ascii_uppercase();
    let its_own = ["[UNAVAILABLE]", "[INUSE]", "[LIMIT]", "[SERVERBUG]"];
    if why.starts_with("the server refused: ") && !its_own.iter().any(|code| upper.contains(code)) {
        format!("sign-in refused: {why}")
    } else {
        why
    }
}

/// How long a signed-in session may sit unused before it is dropped instead of reused: servers close idle
/// connections (often after a few minutes), and a dead one would cost a read timeout to find out.
const IDLE_LIMIT: Duration = Duration::from_secs(4 * 60);

/// How many signed-in sessions are kept per account: a refresh beside a click (or the Island's own ask) each
/// have one, and neither signs in again for the other.
const SPARES: usize = 2;

/// What a call does, which decides what a dropped connection means for it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Only looks, or does what asking twice does no harm to: tried again on a new connection if the old one died.
    Read,
    /// Moves or files something: never tried again on its own, since the first try may have got through.
    Change,
}

/// Signed-in sessions kept for the next call, up to `SPARES` per account (and server): every click and every
/// refresh uses a sign-in that is already there instead of making a new one. A call takes a session out while it
/// works, so two calls at once each have their own; of those handed back, the oldest beyond the spares is signed out.
struct Pool<S: Io + Send + 'static> {
    idle: Mutex<Slots<S>>,
}

/// An account's kept sessions, oldest first, each with when it was last used.
type Slots<S> = HashMap<String, Vec<(Imap<S>, Instant)>>;

/// Signs a session out without making the caller wait on a connection that may be dead.
fn sign_out<S: Io + Send + 'static>(mut session: Imap<S>) {
    std::thread::spawn(move || session.logout());
}

impl<S: Io + Send + 'static> Pool<S> {
    fn new() -> Self {
        Pool {
            idle: Mutex::new(HashMap::new()),
        }
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, Slots<S>> {
        self.idle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The most recently used session of `key` that has not sat too long; those that have are signed out.
    fn take(&self, key: &str) -> Option<Imap<S>> {
        let mut found = None;
        let mut expired = Vec::new();
        {
            let mut slots = self.slots();
            let list = slots.get_mut(key)?;
            while let Some((session, since)) = list.pop() {
                if since.elapsed() < IDLE_LIMIT {
                    found = Some(session);
                    break;
                }
                expired.push(session);
            }
        }
        expired.into_iter().for_each(sign_out);
        found
    }

    fn give_back(&self, key: &str, session: Imap<S>) {
        let surplus = {
            let mut slots = self.slots();
            let list = slots.entry(key.to_owned()).or_default();
            list.push((session, Instant::now()));
            (list.len() > SPARES).then(|| list.remove(0).0)
        };
        surplus.into_iter().for_each(sign_out);
    }

    /// Signs out the sessions of every account not in `keep`: an account that was removed, or moved server.
    fn keep_only(&self, keep: &[String]) {
        let gone: Vec<Imap<S>> = {
            let mut slots = self.slots();
            let drop: Vec<String> = slots
                .keys()
                .filter(|key| !keep.contains(key))
                .cloned()
                .collect();
            drop.iter()
                .filter_map(|key| slots.remove(key))
                .flatten()
                .map(|(session, _)| session)
                .collect()
        };
        gone.into_iter().for_each(sign_out);
    }

    /// Signs out everything, waiting a moment (not on a dead server) for the goodbyes to be said.
    fn close(&self, wait: Duration) {
        let all: Vec<Imap<S>> = self
            .slots()
            .drain()
            .flat_map(|(_, list)| list)
            .map(|(session, _)| session)
            .collect();
        let (done, finished) = std::sync::mpsc::channel();
        let count = all.len();
        for mut session in all {
            let done = done.clone();
            std::thread::spawn(move || {
                session.logout();
                let _ = done.send(());
            });
        }
        let until = Instant::now() + wait;
        for _ in 0..count {
            if finished
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .is_err()
            {
                break;
            }
        }
    }

    /// Runs `op` on a kept session of the account, or on a new one made by `open`.
    ///
    /// A `Read` that finds its session dead (the server closed it while it sat) runs again on a new one. A
    /// `Change` first asks a kept session whether it is still there (`NOOP`), and gets a new one if not; if the
    /// connection then drops partway, that is reported and the call is not repeated, since the server may have
    /// done it. A refusal from the server is the answer for either, and the session stays.
    fn with<R>(
        &self,
        key: &str,
        open: impl Fn() -> Result<Imap<S>, String>,
        kind: Kind,
        op: impl Fn(&mut Imap<S>) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut kept = self.take(key);
        if kind == Kind::Change
            && let Some(session) = kept.as_mut()
            && session.noop().is_err()
        {
            kept = None;
        }
        let (mut session, reused) = match kept {
            Some(session) => (session, true),
            None => (open()?, false),
        };
        let mut outcome = op(&mut session);
        if kind == Kind::Read && reused && outcome.as_ref().is_err_and(|why| imap::is_lost(why)) {
            session = open()?;
            outcome = op(&mut session);
        }
        match outcome {
            Err(why) if imap::is_lost(&why) => Err(match kind {
                Kind::Read => why,
                Kind::Change => format!(
                    "{why}. The connection dropped partway, so it may or may not have gone through: look before you try again"
                ),
            }),
            outcome => {
                self.give_back(key, session);
                outcome
            }
        }
    }
}

fn pool() -> &'static Pool<tls::Stream> {
    static POOL: OnceLock<Pool<tls::Stream>> = OnceLock::new();
    POOL.get_or_init(Pool::new)
}

fn key_of(account: &Account) -> String {
    format!("{}|{}", account.id, account.imap)
}

/// Signs out of every account's server, for when the app quits.
pub fn sign_out_all() {
    pool().close(Duration::from_secs(2));
}

/// Runs `op` on `account`'s signed-in session.
fn with_session<R>(
    account: &Account,
    kind: Kind,
    op: impl Fn(&mut Imap<tls::Stream>) -> Result<R, String>,
) -> Result<R, String> {
    pool().with(&key_of(account), || open(account), kind, op)
}

/// The account's folders, in the order to list them.
pub fn folders(account: &Account) -> Result<Vec<Folder>, String> {
    with_session(account, Kind::Read, |session| session.folders()).map(logic::ordered)
}

/// The newest `count` messages in `folder`, newest first.
pub fn summaries(account: &Account, folder: &str, count: usize) -> Result<Vec<Summary>, String> {
    with_session(account, Kind::Read, |session| {
        newest(session, folder, count)
    })
}

fn newest<S: Io>(
    session: &mut Imap<S>,
    folder: &str,
    count: usize,
) -> Result<Vec<Summary>, String> {
    session.select(folder)?;
    let uids = listed(session, "")?;
    let newest: Vec<u32> = uids.iter().rev().take(count).rev().copied().collect();
    let mut list = session.summaries(&newest)?;
    list.reverse();
    Ok(list)
}

/// One page of `folder`, newest first: the newest `count` messages below message `below` (the first page when
/// `None`) of the folder, or of the ones holding `query` (all of them when it is empty). `more` says older ones remain.
pub fn page(
    account: &Account,
    folder: &str,
    query: &str,
    below: Option<u32>,
    count: usize,
) -> Result<logic::Page, String> {
    with_session(account, Kind::Read, |session| {
        page_in(session, folder, query, below, count)
    })
}

fn page_in<S: Io>(
    session: &mut Imap<S>,
    folder: &str,
    query: &str,
    below: Option<u32>,
    count: usize,
) -> Result<logic::Page, String> {
    session.select(folder)?;
    let uids = listed(session, query)?;
    let (chosen, more) = logic::page_of(&uids, below, count);
    let mut summaries = session.summaries(&chosen)?;
    summaries.sort_by_key(|summary| std::cmp::Reverse(summary.uid));
    Ok(logic::Page { summaries, more })
}

/// The numbers to list of the open folder: all of it, or what holds `query`. Without `MOVE` a deleted or moved
/// message can stay where it was, marked (no `UIDPLUS`, or an expunge refused): those are left out.
fn listed<S: Io>(session: &mut Imap<S>, query: &str) -> Result<Vec<u32>, String> {
    let kept = !session.has("MOVE");
    if query.trim().is_empty() {
        return session.search(if kept { "UNDELETED" } else { "ALL" });
    }
    let mut found = session.search_text(query)?;
    if kept {
        let there = session.search("UNDELETED")?;
        found.retain(|uid| there.binary_search(uid).is_ok());
    }
    Ok(found)
}

/// How many unread messages the Inbox holds.
pub fn unread(account: &Account) -> Result<usize, String> {
    with_session(account, Kind::Read, |session| unread_in(session, "INBOX"))
}

fn unread_in<S: Io>(session: &mut Imap<S>, folder: &str) -> Result<usize, String> {
    session.select(folder)?;
    Ok(session.search("UNSEEN UNDELETED")?.len())
}

/// Account (and server), folder, number and Message-ID: what tells one message's words from another's.
type WordsKey = (String, String, u32, String);

/// The first words already fetched.
#[derive(Default)]
struct Words(Mutex<HashMap<WordsKey, String>>);

impl Words {
    fn get(
        &self,
        key: WordsKey,
        fetch: impl FnOnce() -> Result<String, String>,
    ) -> Result<String, String> {
        let cache = || {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        };
        if let Some(words) = cache().get(&key) {
            return Ok(words.clone());
        }
        // Not held while it is fetched: that waits on the network.
        let words = fetch()?;
        cache().insert(key, words.clone());
        Ok(words)
    }
}

/// The first words of a listed message, fetched once and kept while the app runs. The message stays unread.
pub fn first_words(account: &Account, folder: &str, summary: &Summary) -> Result<String, String> {
    static WORDS: OnceLock<Words> = OnceLock::new();
    let key = (
        key_of(account),
        folder.to_owned(),
        summary.uid,
        summary.message_id.clone(),
    );
    WORDS.get_or_init(Words::default).get(key, || {
        peek(account, folder, summary.uid).map(|message| logic::first_words(&message))
    })
}

/// Calls `changed` each time the accounts service says its accounts changed: one added in Settings shows here.
pub async fn follow_accounts(mut changed: impl FnMut()) {
    let listen = async {
        let connection = zbus::Connection::session().await?;
        AccountsProxy::new(&connection)
            .await?
            .receive_accounts_changed()
            .await
    };
    match listen.await {
        Ok(mut changes) => {
            while changes.next().await.is_some() {
                changed();
            }
        }
        Err(err) => eprintln!("mail: not following the accounts: {err}"),
    }
}

/// Asks the accounts service to unlock the keyring (its own prompt asks for the password); waits for the person.
pub fn unlock() -> Result<(), String> {
    async_io::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| format!("the session bus: {err}"))?;
        AccountsProxy::new(&connection)
            .await
            .map_err(|err| format!("the accounts service: {err}"))?
            .unlock()
            .await
            .map_err(|err| format!("the accounts service: {err}"))
    })
}

/// Reads a message and marks it read.
pub fn read(account: &Account, folder: &str, uid: u32) -> Result<Message, String> {
    with_session(account, Kind::Read, |session| {
        session.select(folder)?;
        let raw = session.fetch(uid)?;
        session.flag(uid, &["\\Seen"], true)?;
        Ok(mime::parse(&raw))
    })
}

/// Reads a message and leaves it as it was: unread stays unread.
pub fn peek(account: &Account, folder: &str, uid: u32) -> Result<Message, String> {
    with_session(account, Kind::Read, |session| peek_in(session, folder, uid))
}

fn peek_in<S: Io>(session: &mut Imap<S>, folder: &str, uid: u32) -> Result<Message, String> {
    session.select(folder)?;
    session.fetch(uid).map(|raw| mime::parse(&raw))
}

/// The Trash a message in `folder` is deleted to.
fn trash_for<S: Io>(session: &mut Imap<S>, folder: &str) -> Result<String, String> {
    let folders = session.folders()?;
    let target = logic::trash_of(&folders)
        .ok_or("this account has no Trash folder")?
        .name
        .clone();
    if target == folder {
        return Err("it is already in the Trash".to_owned());
    }
    Ok(target)
}

/// What it takes to put a deleted message back.
#[derive(Clone, Debug)]
pub struct Undo {
    account: Account,
    moved: Moved,
}

#[derive(Clone, Debug)]
struct Moved {
    folder: String,
    trash: String,
    /// The Trash's `UIDVALIDITY` and the message's number there, when the server said.
    copy: Option<(u32, u32)>,
    message_id: String,
}

/// `trash`, keeping what `untrash` needs. `shown` is the `Message-ID` of the message the person asked about:
/// where `uid` now has another, nothing is moved.
pub fn trash_for_undo(
    account: &Account,
    folder: &str,
    uid: u32,
    shown: &str,
) -> Result<Undo, String> {
    let moved = with_session(account, Kind::Change, |session| {
        trash_for_undo_in(session, folder, uid, shown)
    })?;
    Ok(Undo {
        account: account.clone(),
        moved,
    })
}

fn trash_for_undo_in<S: Io>(
    session: &mut Imap<S>,
    folder: &str,
    uid: u32,
    shown: &str,
) -> Result<Moved, String> {
    let trash = trash_for(session, folder)?;
    session.select(folder)?;
    // Moving a number that is gone succeeds and does nothing, so look first.
    let message_id = session
        .summaries(&[uid])?
        .into_iter()
        .filter(|summary| summary.uid == uid)
        .max_by_key(|summary| summary.message_id.len())
        .ok_or("that message isn't there any more")?
        .message_id;
    // A folder the server has renumbered since it was read gives the number to another message.
    if message_id != shown {
        return Err("that message isn't there any more: refresh and try again".to_owned());
    }
    let copy = session.move_with_uid(uid, &trash)?;
    Ok(Moved {
        folder: folder.to_owned(),
        trash,
        copy,
        message_id,
    })
}

/// Moves a deleted message back from the Trash, when it can be told which one it is; otherwise says where it is
/// and moves nothing.
pub fn untrash(undo: &Undo) -> Result<(), String> {
    with_session(&undo.account, Kind::Change, |session| {
        untrash_in(session, &undo.moved)
    })
}

fn untrash_in<S: Io>(session: &mut Imap<S>, moved: &Moved) -> Result<(), String> {
    let mailbox = session.select(&moved.trash)?;
    let there = match moved.copy {
        // The number only means this message while the Trash has not been renumbered.
        Some((validity, uid)) if validity == mailbox.uid_validity => vec![uid],
        _ => session.find_message_id(&moved.message_id)?,
    };
    let mut same: Vec<u32> = session
        .summaries(&there)?
        .into_iter()
        .filter(|summary| there.contains(&summary.uid) && summary.message_id == moved.message_id)
        .map(|summary| summary.uid)
        .collect();
    same.dedup();
    let [uid] = same[..] else {
        return Err("it is in the Trash: move it back from there".to_owned());
    };
    session.move_to(uid, &moved.folder)
}

/// Sends `message` from `account`, then files a copy in Sent (Gmail does that itself). Once the message has gone the
/// answer is `Ok`, even when the copy could not be filed: an `Err` would let you send it twice.
pub fn send(account: &Account, mut message: Outgoing) -> Result<logic::Sent, String> {
    if message.to.is_empty() && message.cc.is_empty() {
        return Err("add someone to send it to".to_owned());
    }
    let (host, port) = host_port(&account.smtp, 465)?;
    let creds = credentials(account)?;
    message.date = chrono::Local::now().to_rfc2822();
    let recipients: Vec<String> = message
        .to
        .iter()
        .chain(&message.cc)
        .map(|address| address.email.clone())
        .collect();
    let text = mime::build(&message);
    let login = if creds.oauth {
        Login::OAuth {
            user: creds.user.clone(),
            token: creds.secret.clone(),
        }
    } else {
        Login::Password {
            user: creds.user.clone(),
            password: creds.secret.clone(),
        }
    };
    smtp::send(&host, port, &login, &message.from.email, &recipients, &text).map_err(|why| {
        // As `tls::tcp` words a server that can't be connected to.
        let mark = if why.starts_with(&format!("{host}:{port}: ")) {
            logic::CANT_REACH
        } else {
            ""
        };
        format!("{}: {mark}{why}", account.name)
    })?;
    if account.provider != "google" {
        // The message has gone; a failure to file the copy is worth saying, not failing over.
        let filed = with_session(account, Kind::Change, |session| {
            let folders = session.folders()?;
            let sent = logic::sent_of(&folders)
                .ok_or("no Sent folder")?
                .name
                .clone();
            session.append(&sent, &text)
        });
        return Ok(logic::Sent::filed(filed));
    }
    Ok(logic::Sent::Done)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// One connection to a stand-in IMAP server that answers each command as it is written.
    struct Line {
        alive: bool,
        out: VecDeque<u8>,
        /// How many messages the folder holds, numbered 1 to this.
        messages: u32,
    }

    #[derive(Clone)]
    struct Fake {
        line: Arc<Mutex<Line>>,
        logins: Arc<AtomicUsize>,
    }

    impl Fake {
        fn connect(logins: &Arc<AtomicUsize>, messages: u32) -> Self {
            let greeting = "* OK ready\r\n";
            Fake {
                line: Arc::new(Mutex::new(Line {
                    alive: true,
                    out: greeting.bytes().collect(),
                    messages,
                })),
                logins: logins.clone(),
            }
        }

        /// The server hangs up, as it does on a connection that sat idle.
        fn hang_up(&self) {
            self.line.lock().unwrap().alive = false;
        }
    }

    impl Read for Fake {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let mut line = self.line.lock().unwrap();
            let mut count = 0;
            while count < buf.len() {
                let Some(byte) = line.out.pop_front() else {
                    break;
                };
                buf[count] = byte;
                count += 1;
            }
            Ok(count)
        }
    }

    impl Write for Fake {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let mut line = self.line.lock().unwrap();
            if !line.alive {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            let text = String::from_utf8_lossy(buf).into_owned();
            let (tag, command) = text.trim_end().split_once(' ').unwrap();
            let reply = match command.split(' ').next().unwrap() {
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n"),
                "LOGIN" => {
                    self.logins.fetch_add(1, Ordering::SeqCst);
                    format!("{tag} OK in\r\n")
                }
                "LIST" => {
                    format!("* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n{tag} OK listed\r\n")
                }
                "SELECT" if command.contains("Nope") => format!("{tag} NO no such folder\r\n"),
                "SELECT" => format!("* 0 EXISTS\r\n{tag} OK [READ-WRITE] selected\r\n"),
                "UID" if command.starts_with("UID SEARCH") => {
                    // A search for words finds every tenth message; the rest of the folder is all of them.
                    let step = if command.contains("TEXT") { 10 } else { 1 };
                    let found: String = (1..=line.messages)
                        .filter(|uid| uid % step == 0)
                        .map(|uid| format!(" {uid}"))
                        .collect();
                    format!("* SEARCH{found}\r\n{tag} OK searched\r\n")
                }
                "UID" if command.starts_with("UID FETCH") => {
                    let set = command.split(' ').nth(2).unwrap_or_default();
                    let mut reply = String::new();
                    for (n, uid) in set.split(',').enumerate() {
                        let head = format!("From: Ada\r\nSubject: Message {uid}\r\n\r\n");
                        reply.push_str(&format!(
                            "* {} FETCH (UID {uid} FLAGS () RFC822.SIZE 9 BODY[HEADER.FIELDS (FROM SUBJECT DATE MESSAGE-ID)] {{{}}}\r\n{head})\r\n",
                            n + 1,
                            head.len()
                        ));
                    }
                    format!("{reply}{tag} OK fetched\r\n")
                }
                "UID" => format!("{tag} OK\r\n"),
                _ => format!("{tag} OK\r\n"),
            };
            line.out.extend(reply.bytes());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A pool over the stand-in server, counting how often a new connection was made and signed in.
    struct Rig {
        pool: Pool<Fake>,
        messages: u32,
        opened: AtomicUsize,
        logins: Arc<AtomicUsize>,
        connections: Mutex<Vec<Fake>>,
    }

    impl Rig {
        fn new() -> Self {
            Rig::with_messages(0)
        }

        /// A folder holding `messages` messages, numbered from 1.
        fn with_messages(messages: u32) -> Self {
            Rig {
                pool: Pool::new(),
                messages,
                opened: AtomicUsize::new(0),
                logins: Arc::new(AtomicUsize::new(0)),
                connections: Mutex::new(Vec::new()),
            }
        }

        fn run<R>(&self, op: impl Fn(&mut Imap<Fake>) -> Result<R, String>) -> Result<R, String> {
            self.run_as(Kind::Read, op)
        }

        fn run_as<R>(
            &self,
            kind: Kind,
            op: impl Fn(&mut Imap<Fake>) -> Result<R, String>,
        ) -> Result<R, String> {
            self.pool.with(
                "ada",
                || {
                    self.opened.fetch_add(1, Ordering::SeqCst);
                    let fake = Fake::connect(&self.logins, self.messages);
                    self.connections.lock().unwrap().push(fake.clone());
                    let mut session = Imap::new(fake)?;
                    session.login("ada@example.com", "pw")?;
                    Ok(session)
                },
                kind,
                op,
            )
        }

        fn logins(&self) -> usize {
            self.logins.load(Ordering::SeqCst)
        }
    }

    fn uids(page: &logic::Page) -> Vec<u32> {
        page.summaries.iter().map(|summary| summary.uid).collect()
    }

    #[test]
    fn a_folder_of_250_is_read_100_at_a_time_newest_first() {
        let rig = Rig::with_messages(250);
        let first = rig
            .run(|session| page_in(session, "INBOX", "", None, 100))
            .unwrap();
        assert_eq!((first.summaries.len(), first.more), (100, true));
        assert_eq!(uids(&first).first(), Some(&250));
        assert_eq!(uids(&first).last(), Some(&151));
        let second = rig
            .run(|session| page_in(session, "INBOX", "", Some(151), 100))
            .unwrap();
        assert_eq!(
            (uids(&second).first(), uids(&second).last()),
            (Some(&150), Some(&51))
        );
        assert!(second.more);
        let third = rig
            .run(|session| page_in(session, "INBOX", "", Some(51), 100))
            .unwrap();
        assert_eq!((third.summaries.len(), third.more), (50, false));
        assert_eq!(uids(&third).last(), Some(&1));
        // Three pages, one sign-in.
        assert_eq!(rig.logins(), 1);
    }

    #[test]
    fn a_search_pages_through_what_it_found() {
        let rig = Rig::with_messages(250);
        // 25 of the 250 hold the words: all fit one page.
        let found = rig
            .run(|session| page_in(session, "INBOX", "invoice", None, 100))
            .unwrap();
        assert_eq!((found.summaries.len(), found.more), (25, false));
        assert_eq!(uids(&found).first(), Some(&250));
        // With a page of ten, the rest wait below the oldest shown.
        let small = rig
            .run(|session| page_in(session, "INBOX", "invoice", None, 10))
            .unwrap();
        assert_eq!((small.summaries.len(), small.more), (10, true));
        let oldest = *uids(&small).last().unwrap();
        let next = rig
            .run(|session| page_in(session, "INBOX", "invoice", Some(oldest), 10))
            .unwrap();
        assert_eq!(uids(&next).first(), Some(&(oldest - 10)));
        // Nothing found is an empty page, not an error.
        let none = Rig::with_messages(5)
            .run(|session| page_in(session, "INBOX", "invoice", None, 10))
            .unwrap();
        assert_eq!((none.summaries.len(), none.more), (0, false));
    }

    #[test]
    fn many_clicks_sign_in_once() {
        let rig = Rig::new();
        for _ in 0..6 {
            rig.run(|session| newest(session, "INBOX", 100)).unwrap();
            rig.run(|session| session.folders()).unwrap();
        }
        assert_eq!(rig.logins(), 1);
        assert_eq!(rig.opened.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_connection_the_server_dropped_is_replaced_and_the_call_still_succeeds() {
        let rig = Rig::new();
        rig.run(|session| session.folders()).unwrap();
        rig.connections.lock().unwrap()[0].hang_up();
        let folders = rig.run(|session| session.folders()).unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(rig.logins(), 2);
        // The new session is the one kept.
        rig.run(|session| session.folders()).unwrap();
        assert_eq!(rig.logins(), 2);
    }

    #[test]
    fn a_refusal_does_not_cost_the_session() {
        let rig = Rig::new();
        let refused = rig.run(|session| session.select("Nope")).unwrap_err();
        assert!(refused.contains("no such folder"), "{refused}");
        rig.run(|session| session.select("INBOX")).unwrap();
        assert_eq!(rig.logins(), 1);
    }

    #[test]
    fn a_session_left_idle_too_long_is_not_trusted() {
        let rig = Rig::new();
        rig.run(|session| session.folders()).unwrap();
        let long_ago = Instant::now()
            .checked_sub(IDLE_LIMIT + Duration::from_secs(1))
            .expect("the clock has run for a few minutes");
        for kept in rig.pool.slots().get_mut("ada").unwrap() {
            kept.1 = long_ago;
        }
        rig.run(|session| session.folders()).unwrap();
        assert_eq!(rig.logins(), 2);
    }

    #[test]
    fn calls_at_the_same_time_each_get_a_session_and_few_are_kept() {
        let rig = Rig::new();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..5 {
                        rig.run(|session| session.folders()).unwrap();
                    }
                });
            }
        });
        // Each of the 20 calls signed in at most once; and the kept sessions are the spares, no more.
        assert!((1..=20).contains(&rig.logins()), "{}", rig.logins());
        let kept = rig.pool.slots().get("ada").map_or(0, Vec::len);
        assert!((1..=SPARES).contains(&kept), "{kept}");
        // A call after them finds a session waiting.
        let before = rig.logins();
        rig.run(|session| session.folders()).unwrap();
        assert_eq!(rig.logins(), before);
    }

    #[test]
    fn a_refresh_beside_a_click_signs_in_once_more_and_then_neither_does() {
        let rig = Rig::new();
        rig.run(|session| session.folders()).unwrap();
        // One call holds the session while another comes: it signs in on its own, and both are kept after.
        rig.run(|_| {
            rig.run(|session| session.folders()).unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(rig.logins(), 2);
        for _ in 0..4 {
            rig.run(|session| session.folders()).unwrap();
            rig.run(|_| {
                rig.run(|session| session.folders()).unwrap();
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(rig.logins(), 2);
    }

    #[test]
    fn a_change_finds_a_dead_session_before_it_acts_and_acts_once() {
        let rig = Rig::new();
        rig.run(|session| session.folders()).unwrap();
        rig.connections.lock().unwrap()[0].hang_up();
        let tries = AtomicUsize::new(0);
        rig.run_as(Kind::Change, |session| {
            tries.fetch_add(1, Ordering::SeqCst);
            session.select("INBOX").map(drop)
        })
        .unwrap();
        assert_eq!(tries.load(Ordering::SeqCst), 1);
        assert_eq!(rig.logins(), 2);
    }

    #[test]
    fn a_change_cut_off_partway_is_reported_and_not_repeated() {
        let rig = Rig::new();
        rig.run(|session| session.folders()).unwrap();
        let tries = AtomicUsize::new(0);
        let failed = rig
            .run_as(Kind::Change, |session| {
                tries.fetch_add(1, Ordering::SeqCst);
                rig.connections.lock().unwrap()[0].hang_up();
                session.select("INBOX").map(drop)
            })
            .unwrap_err();
        assert_eq!(tries.load(Ordering::SeqCst), 1, "{failed}");
        assert!(failed.contains("may or may not"), "{failed}");
        // The dead session is not kept: the next call signs in anew.
        rig.run(|session| session.folders()).unwrap();
        assert_eq!(rig.logins(), 2);
    }

    #[test]
    fn a_read_cut_off_on_a_kept_session_is_tried_again_on_a_new_one() {
        let rig = Rig::new();
        rig.run(|session| session.folders()).unwrap();
        let tries = AtomicUsize::new(0);
        rig.run(|session| {
            if tries.fetch_add(1, Ordering::SeqCst) == 0 {
                rig.connections.lock().unwrap()[0].hang_up();
            }
            session.folders()
        })
        .unwrap();
        assert_eq!(tries.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn accounts_that_went_lose_their_sessions() {
        let rig = Rig::new();
        rig.run(|session| session.folders()).unwrap();
        rig.pool.keep_only(&["ada".to_owned()]);
        assert_eq!(rig.pool.slots().len(), 1);
        rig.pool.keep_only(&["grace".to_owned()]);
        assert!(rig.pool.slots().is_empty());
    }

    #[test]
    fn closing_signs_every_session_out() {
        let rig = Rig::new();
        rig.run(|session| session.folders()).unwrap();
        rig.pool.close(Duration::from_secs(2));
        assert!(rig.pool.slots().is_empty());
    }

    /// A server that answers each command by `answer` (`{t}` stands for the command's tag) and keeps what it was told.
    struct Told {
        out: VecDeque<u8>,
        commands: Arc<Mutex<Vec<String>>>,
        capabilities: &'static str,
        answer: Box<dyn Fn(&str) -> String>,
    }

    impl Read for Told {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let count = buf.len().min(self.out.len());
            for (slot, byte) in buf.iter_mut().zip(self.out.drain(..count)) {
                *slot = byte;
            }
            Ok(count)
        }
    }

    impl Write for Told {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let text = String::from_utf8_lossy(buf).into_owned();
            let (tag, command) = text.trim_end().split_once(' ').unwrap();
            let reply = if command == "CAPABILITY" {
                format!("* CAPABILITY {}\r\n{tag} OK done\r\n", self.capabilities)
            } else {
                self.commands.lock().unwrap().push(command.to_owned());
                (self.answer)(command).replace("{t}", tag)
            };
            self.out.extend(reply.bytes());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    type Commands = Arc<Mutex<Vec<String>>>;

    const NEW: &str = "IMAP4rev1 MOVE UIDPLUS";
    const OLD: &str = "IMAP4rev1";

    fn told(
        capabilities: &'static str,
        answer: impl Fn(&str) -> String + 'static,
    ) -> (Imap<Told>, Commands) {
        let commands = Commands::default();
        let server = Told {
            out: "* OK ready\r\n".bytes().collect(),
            commands: commands.clone(),
            capabilities,
            answer: Box::new(answer),
        };
        (Imap::new(server).unwrap(), commands)
    }

    fn sent(commands: &Commands) -> Vec<String> {
        commands.lock().unwrap().clone()
    }

    fn headers(uid: u32, id: &str) -> String {
        let head = format!("Message-ID: {id}\r\n\r\n");
        format!(
            "* 1 FETCH (UID {uid} BODY[HEADER.FIELDS (FROM SUBJECT DATE MESSAGE-ID)] {{{}}}\r\n{head})\r\n",
            head.len()
        )
    }

    /// A mailbox with a Trash of validity 77, where message 5 of the Inbox (`<m5@x>`) goes to 40 (said when `says`),
    /// and a search by ID finds `found`, all of them with that ID.
    fn bin(says: bool, found: &'static [u32]) -> (Imap<Told>, Commands) {
        told(NEW, move |command| {
            let words: Vec<&str> = command.split(' ').collect();
            match (words[0], words.get(1).copied().unwrap_or_default()) {
                ("LIST", _) => "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n* LIST (\\Trash) \"/\" \"Trash\"\r\n{t} OK\r\n".to_owned(),
                ("SELECT", _) => "* OK [UIDVALIDITY 77] ok\r\n{t} OK\r\n".to_owned(),
                ("UID", "SEARCH") => {
                    let found: String = found.iter().map(|uid| format!(" {uid}")).collect();
                    format!("* SEARCH{found}\r\n{{t}} OK\r\n")
                }
                ("UID", "FETCH") => {
                    let reply: String = words[2]
                        .split(',')
                        .map(|uid| headers(uid.parse().unwrap(), "<m5@x>"))
                        .collect();
                    // A server may tell of another message's flags while it answers.
                    format!("{reply}* 9 FETCH (UID 99 FLAGS (\\Seen))\r\n{{t}} OK\r\n")
                }
                ("UID", "MOVE") if says && words[2] == "5" => "* OK [COPYUID 77 5 40] moved\r\n{t} OK\r\n".to_owned(),
                _ => "{t} OK\r\n".to_owned(),
            }
        })
    }

    fn moves(commands: &Commands) -> Vec<String> {
        sent(commands)
            .into_iter()
            .filter(|command| command.starts_with("UID MOVE") || command.starts_with("UID COPY"))
            .collect()
    }

    #[test]
    fn undo_moves_back_the_message_the_server_says_it_put_in_the_trash() {
        let (mut session, commands) = bin(true, &[41, 42]);
        let moved = trash_for_undo_in(&mut session, "INBOX", 5, "<m5@x>").unwrap();
        untrash_in(&mut session, &moved).unwrap();
        assert_eq!(
            moves(&commands),
            vec!["UID MOVE 5 \"Trash\"", "UID MOVE 40 \"INBOX\""]
        );
        // The number was enough: nothing was searched for.
        assert!(!sent(&commands).iter().any(|c| c.starts_with("UID SEARCH")));
    }

    #[test]
    fn undo_without_a_number_takes_the_one_message_with_that_id() {
        let (mut session, commands) = bin(false, &[41]);
        let moved = trash_for_undo_in(&mut session, "INBOX", 5, "<m5@x>").unwrap();
        untrash_in(&mut session, &moved).unwrap();
        assert!(
            sent(&commands)
                .contains(&"UID SEARCH UNDELETED HEADER Message-ID \"<m5@x>\"".to_owned())
        );
        assert_eq!(moves(&commands)[1], "UID MOVE 41 \"INBOX\"");
    }

    #[test]
    fn undo_leaves_the_trash_alone_when_it_cannot_tell_which() {
        for found in [&[][..], &[41, 42][..]] {
            let (mut session, commands) = bin(false, found);
            let moved = trash_for_undo_in(&mut session, "INBOX", 5, "<m5@x>").unwrap();
            let why = untrash_in(&mut session, &moved).unwrap_err();
            assert!(why.contains("in the Trash"), "{why}");
            assert_eq!(moves(&commands).len(), 1, "{found:?}");
        }
        // No ID to go by, and a Trash that was renumbered since the number was given.
        let (mut session, commands) = bin(true, &[]);
        let mut moved = trash_for_undo_in(&mut session, "INBOX", 5, "<m5@x>").unwrap();
        moved.copy = Some((76, 40));
        moved.message_id.clear();
        assert!(untrash_in(&mut session, &moved).is_err());
        assert_eq!(moves(&commands).len(), 1);
    }

    #[test]
    fn a_refused_expunge_does_not_list_the_moved_message_again() {
        let marked = Arc::new(Mutex::new(false));
        let mark = marked.clone();
        let (mut session, commands) = told("IMAP4rev1 UIDPLUS", move |command| {
            let deleted = *mark.lock().unwrap();
            if command.starts_with("LIST") {
                "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n* LIST (\\Trash) \"/\" \"Trash\"\r\n{t} OK\r\n".to_owned()
            } else if command.starts_with("UID SEARCH") {
                let found = if command.contains("UNDELETED") && deleted {
                    ""
                } else {
                    " 5"
                };
                format!("* SEARCH{found}\r\n{{t}} OK\r\n")
            } else if command.starts_with("UID FETCH") {
                format!("{}{{t}} OK\r\n", headers(5, "<m5@x>"))
            } else if command.starts_with("UID STORE") {
                *mark.lock().unwrap() = true;
                "{t} OK\r\n".to_owned()
            } else if command.starts_with("UID EXPUNGE") {
                "{t} NO not now\r\n".to_owned()
            } else {
                "{t} OK\r\n".to_owned()
            }
        });
        trash_for_undo_in(&mut session, "INBOX", 5, "<m5@x>").unwrap();
        let page = page_in(&mut session, "INBOX", "", None, 100).unwrap();
        // Listed again, a second Delete would copy it to the Trash again.
        assert!(page.summaries.is_empty());
        assert_eq!(moves(&commands).len(), 1);
    }

    #[test]
    fn a_number_that_now_means_another_message_is_not_deleted() {
        // The folder was renumbered: the message on the page had another ID than what 5 is now.
        let (mut session, commands) = bin(true, &[]);
        let why = trash_for_undo_in(&mut session, "INBOX", 5, "<read@x>").unwrap_err();
        assert!(why.contains("isn't there"), "{why}");
        assert!(moves(&commands).is_empty());
    }

    #[test]
    fn deleting_is_refused_where_there_is_nothing_to_delete_to_or_from() {
        let (mut session, commands) = bin(true, &[]);
        let why = trash_for_undo_in(&mut session, "Trash", 5, "<m5@x>").unwrap_err();
        assert!(why.contains("already in the Trash"), "{why}");
        let (mut empty, gone) = told(NEW, |command| {
            if command.starts_with("LIST") {
                "* LIST (\\Trash) \"/\" \"Trash\"\r\n{t} OK\r\n".to_owned()
            } else {
                "{t} OK\r\n".to_owned()
            }
        });
        let why = trash_for_undo_in(&mut empty, "INBOX", 5, "<m5@x>").unwrap_err();
        assert!(why.contains("isn't there"), "{why}");
        assert!(moves(&commands).is_empty() && moves(&gone).is_empty());
    }

    #[test]
    fn peeking_leaves_a_message_unread() {
        let (mut session, commands) = told(NEW, |command| {
            if command.starts_with("UID FETCH") {
                "* 1 FETCH (UID 5 BODY[] {5}\r\nhello)\r\n{t} OK\r\n".to_owned()
            } else {
                "{t} OK\r\n".to_owned()
            }
        });
        peek_in(&mut session, "INBOX", 5).unwrap();
        assert_eq!(
            sent(&commands),
            vec!["SELECT \"INBOX\"", "UID FETCH 5 (BODY.PEEK[])"]
        );
    }

    #[test]
    fn first_words_are_fetched_once_for_each_message() {
        let words = Words::default();
        let fetched = AtomicUsize::new(0);
        let get = |uid: u32, id: &str| {
            words.get(("ada".into(), "INBOX".into(), uid, id.into()), || {
                fetched.fetch_add(1, Ordering::SeqCst);
                Ok(format!("words of {uid}"))
            })
        };
        assert_eq!(get(1, "<a>"), Ok("words of 1".to_owned()));
        assert_eq!(get(1, "<a>"), Ok("words of 1".to_owned()));
        assert_eq!(fetched.load(Ordering::SeqCst), 1);
        // The same number with another message's ID is another message.
        get(1, "<b>").unwrap();
        assert_eq!(fetched.load(Ordering::SeqCst), 2);
        // A failure is not remembered.
        let key = ("ada".to_owned(), "INBOX".to_owned(), 2, String::new());
        assert!(words.get(key.clone(), || Err("no".into())).is_err());
        assert_eq!(words.get(key, || Ok("yes".into())), Ok("yes".to_owned()));
    }

    #[test]
    fn unread_is_what_the_server_finds_unseen() {
        let (mut session, commands) = told(NEW, |command| {
            if command.starts_with("UID SEARCH") {
                "* SEARCH 2 7 9\r\n{t} OK\r\n".to_owned()
            } else {
                "{t} OK\r\n".to_owned()
            }
        });
        assert_eq!(unread_in(&mut session, "INBOX"), Ok(3));
        assert_eq!(sent(&commands)[1], "UID SEARCH UNSEEN UNDELETED");
    }

    #[test]
    fn a_server_that_keeps_deleted_messages_marked_does_not_list_them() {
        let answer = |command: &str| {
            if command.starts_with("UID SEARCH UNDELETED") {
                "* SEARCH 1 3\r\n{t} OK\r\n".to_owned()
            } else if command.starts_with("UID SEARCH") {
                "* SEARCH 1 2 3\r\n{t} OK\r\n".to_owned()
            } else {
                "{t} OK\r\n".to_owned()
            }
        };
        let (mut old, _) = told(OLD, answer);
        assert_eq!(listed(&mut old, ""), Ok(vec![1, 3]));
        assert_eq!(listed(&mut old, "tide"), Ok(vec![1, 3]));
        let (mut new, commands) = told(NEW, answer);
        assert_eq!(listed(&mut new, ""), Ok(vec![1, 2, 3]));
        assert_eq!(sent(&commands), vec!["UID SEARCH ALL"]);
    }

    #[test]
    fn a_refused_password_reads_as_a_sign_in_refusal() {
        let refused = "the server refused: NO [AUTHENTICATIONFAILED] Invalid credentials";
        assert_eq!(
            refusal(refused.to_owned()),
            format!("sign-in refused: {refused}")
        );
        for other in [
            "the server refused: NO [UNAVAILABLE] try later",
            "the server closed the connection",
            "sign-in refused: NO",
        ] {
            assert_eq!(refusal(other.to_owned()), other);
        }
    }
}
