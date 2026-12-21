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
        Ok(all.into_iter().filter(Account::has_mail).collect())
    })
}

fn open(account: &Account) -> Result<Imap<tls::Stream>, String> {
    let (host, port) = host_port(&account.imap, 993)?;
    let creds = credentials(account)?;
    let mut session =
        imap::connect(&host, port).map_err(|why| format!("{}: {why}", account.name))?;
    let signed_in = if creds.oauth {
        session.login_oauth(&creds.user, &creds.secret)
    } else {
        session.login(&creds.user, &creds.secret)
    };
    signed_in.map_err(|why| format!("{}: {why}", account.name))?;
    Ok(session)
}

/// How long a signed-in session may sit unused before it is dropped instead of reused: servers close idle
/// connections (often after a few minutes), and a dead one would cost a read timeout to find out.
const IDLE_LIMIT: Duration = Duration::from_secs(4 * 60);

/// Signed-in sessions kept for the next call, one per account (and server): every click and every refresh
/// uses the same sign-in instead of making a new one. A call takes the session out while it works, so two
/// calls at once each have their own; the one that finishes last is signed out.
struct Pool<S: Io> {
    idle: Mutex<HashMap<String, (Imap<S>, Instant)>>,
}

impl<S: Io> Pool<S> {
    fn new() -> Self {
        Pool {
            idle: Mutex::new(HashMap::new()),
        }
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Imap<S>, Instant)>> {
        self.idle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn take(&self, key: &str) -> Option<Imap<S>> {
        let (session, since) = self.slots().remove(key)?;
        (since.elapsed() < IDLE_LIMIT).then_some(session)
    }

    fn give_back(&self, key: &str, session: Imap<S>) {
        let spare = self
            .slots()
            .insert(key.to_owned(), (session, Instant::now()));
        if let Some((mut spare, _)) = spare {
            spare.logout();
        }
    }

    /// Runs `op` on the account's kept session, or on a new one made by `open`. A session that turns out to
    /// be dead (the server closed it while it sat) is replaced and the call is tried once more; a refusal
    /// from the server is the answer, and the session stays.
    fn with<R>(
        &self,
        key: &str,
        open: impl Fn() -> Result<Imap<S>, String>,
        op: impl Fn(&mut Imap<S>) -> Result<R, String>,
    ) -> Result<R, String> {
        let (mut session, reused) = match self.take(key) {
            Some(session) => (session, true),
            None => (open()?, false),
        };
        let mut outcome = op(&mut session);
        if reused && outcome.as_ref().is_err_and(|why| imap::is_lost(why)) {
            session = open()?;
            outcome = op(&mut session);
        }
        match &outcome {
            Err(why) if imap::is_lost(why) => {}
            _ => self.give_back(key, session),
        }
        outcome
    }
}

fn pool() -> &'static Pool<tls::Stream> {
    static POOL: OnceLock<Pool<tls::Stream>> = OnceLock::new();
    POOL.get_or_init(Pool::new)
}

/// Runs `op` on `account`'s signed-in session.
fn with_session<R>(
    account: &Account,
    op: impl Fn(&mut Imap<tls::Stream>) -> Result<R, String>,
) -> Result<R, String> {
    let key = format!("{}|{}", account.id, account.imap);
    pool().with(&key, || open(account), op)
}

/// The account's folders, in the order to list them.
pub fn folders(account: &Account) -> Result<Vec<Folder>, String> {
    with_session(account, |session| session.folders()).map(logic::ordered)
}

/// The newest `count` messages in `folder`, newest first.
pub fn summaries(account: &Account, folder: &str, count: usize) -> Result<Vec<Summary>, String> {
    with_session(account, |session| newest(session, folder, count))
}

fn newest<S: Io>(
    session: &mut Imap<S>,
    folder: &str,
    count: usize,
) -> Result<Vec<Summary>, String> {
    session.select(folder)?;
    let uids = session.search("ALL")?;
    let newest: Vec<u32> = uids.iter().rev().take(count).rev().copied().collect();
    let mut list = session.summaries(&newest)?;
    list.reverse();
    Ok(list)
}

/// Reads a message and marks it read.
pub fn read(account: &Account, folder: &str, uid: u32) -> Result<Message, String> {
    with_session(account, |session| {
        session.select(folder)?;
        let raw = session.fetch(uid)?;
        session.flag(uid, &["\\Seen"], true)?;
        Ok(mime::parse(&raw))
    })
}

/// Reads a message and leaves it as it was: unread stays unread.
pub fn peek(account: &Account, folder: &str, uid: u32) -> Result<Message, String> {
    with_session(account, |session| {
        session.select(folder)?;
        session.fetch(uid).map(|raw| mime::parse(&raw))
    })
}

/// Moves a message to the account's trash folder.
pub fn trash(account: &Account, folder: &str, uid: u32) -> Result<(), String> {
    with_session(account, |session| {
        let folders = session.folders()?;
        let target = logic::trash_of(&folders)
            .ok_or("this account has no Trash folder")?
            .name
            .clone();
        if target == folder {
            return Err("it is already in the Trash".to_owned());
        }
        session.select(folder)?;
        session.move_to(uid, &target)
    })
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
    smtp::send(&host, port, &login, &message.from.email, &recipients, &text)
        .map_err(|why| format!("{}: {why}", account.name))?;
    if account.provider != "google" {
        // The message has gone; a failure to file the copy is worth saying, not failing over.
        let filed = with_session(account, |session| {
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
    }

    #[derive(Clone)]
    struct Fake {
        line: Arc<Mutex<Line>>,
        logins: Arc<AtomicUsize>,
    }

    impl Fake {
        fn connect(logins: &Arc<AtomicUsize>) -> Self {
            let greeting = "* OK ready\r\n";
            Fake {
                line: Arc::new(Mutex::new(Line {
                    alive: true,
                    out: greeting.bytes().collect(),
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
                "UID" => format!("* SEARCH\r\n{tag} OK searched\r\n"),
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
        opened: AtomicUsize,
        logins: Arc<AtomicUsize>,
        connections: Mutex<Vec<Fake>>,
    }

    impl Rig {
        fn new() -> Self {
            Rig {
                pool: Pool::new(),
                opened: AtomicUsize::new(0),
                logins: Arc::new(AtomicUsize::new(0)),
                connections: Mutex::new(Vec::new()),
            }
        }

        fn run<R>(&self, op: impl Fn(&mut Imap<Fake>) -> Result<R, String>) -> Result<R, String> {
            self.pool.with(
                "ada",
                || {
                    self.opened.fetch_add(1, Ordering::SeqCst);
                    let fake = Fake::connect(&self.logins);
                    self.connections.lock().unwrap().push(fake.clone());
                    let mut session = Imap::new(fake)?;
                    session.login("ada@example.com", "pw")?;
                    Ok(session)
                },
                op,
            )
        }

        fn logins(&self) -> usize {
            self.logins.load(Ordering::SeqCst)
        }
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
        rig.pool.slots().get_mut("ada").unwrap().1 = long_ago;
        rig.run(|session| session.folders()).unwrap();
        assert_eq!(rig.logins(), 2);
    }

    #[test]
    fn calls_at_the_same_time_each_get_a_session_and_one_is_kept() {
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
        assert!(rig.logins() <= 4);
        assert_eq!(rig.pool.slots().len(), 1);
        let before = rig.logins();
        rig.run(|session| session.folders()).unwrap();
        assert_eq!(rig.logins(), before);
    }
}
