//! `autark-lock --daemon`: locks at the start of the session unless the login was authenticated, when logind asks
//! (`loginctl lock-session`, idle tools) and, holding a sleep delay, before the laptop sleeps.

use std::io::BufRead;
use std::process::{Child, Command, Stdio};

use futures_util::StreamExt;
use zbus::OwnedFd;

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn get_session(&self, session_id: &str) -> zbus::Result<zbus::OwnedObjectPath>;
    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> zbus::Result<OwnedFd>;
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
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
    #[zbus(signal)]
    fn lock(&self) -> zbus::Result<()>;
}

/// What logind says about the session, which root set when the session was made and the user cannot change.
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
}

/// Why the lock screen might be wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The daemon has just started, with the session.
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

/// Whether to put the lock screen up. Only the start of the session depends on how the login went; a lock request and
/// sleep are always locked (sleep when the settings ask for it).
pub fn wants_lock(reason: Reason, session: &SessionFacts, lock_on_sleep: bool) -> bool {
    match reason {
        Reason::SessionStart => !authenticated(session),
        Reason::LockRequest => true,
        Reason::Sleep => lock_on_sleep,
    }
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

/// Takes the sleep delay again after a resume or a settings change. A failure (logind busy, a refused call) is logged and
/// leaves no delay, to be tried at the next resume or change; it is no reason to stop the daemon.
async fn hold_delay(manager: &ManagerProxy<'_>) -> Option<OwnedFd> {
    match inhibit(manager).await {
        Ok(delay) => Some(delay),
        Err(error) => {
            eprintln!("lock: not holding the sleep delay: {error}");
            None
        }
    }
}

/// `lock_on_sleep` as `lock.toml` says it now.
fn lock_on_sleep_now() -> bool {
    autark_common::config::load::<crate::config::Lock>("lock").lock_on_sleep
}

pub async fn run(mut lock_on_sleep: bool) -> zbus::Result<()> {
    // The setting is read again when `lock.toml` changes, so Settings' switch takes effect without a new login. The
    // watch is one stream made once: `Changes::next` settles for a moment before it answers, and a future built anew
    // on every pass of the loop below would lose a change that another signal interrupted during that moment.
    let mut changes = match autark_common::changes::Changes::config("lock") {
        Ok(changes) => futures_util::stream::unfold(changes, |mut changes| async move {
            changes.next().await.ok().map(|()| ((), changes))
        })
        .boxed_local(),
        Err(error) => {
            eprintln!("lock: not watching lock.toml: {error}");
            futures_util::stream::pending().boxed_local()
        }
    }
    .fuse();
    let mut asleep = false;
    let connection = zbus::Connection::system().await?;
    let manager = ManagerProxy::new(&connection).await?;
    let session = SessionProxy::builder(&connection)
        .path(manager.get_session("auto").await?)
        .build()
        .await?;
    let facts = facts(&session).await;
    let mut locks = session.receive_lock().await?.fuse();
    let mut sleeps = manager.receive_prepare_for_sleep().await?.fuse();
    let mut delay = if lock_on_sleep {
        Some(inhibit(&manager).await?)
    } else {
        None
    };
    let mut child: Option<Child> = None;
    if wants_lock(Reason::SessionStart, &facts, lock_on_sleep) {
        lock(&mut child);
    }

    loop {
        futures_util::select! {
            changed = changes.next() => {
                // The watch ending (an inotify error) leaves the setting as it is.
                if changed.is_none() {
                    eprintln!("lock: stopped watching lock.toml");
                    continue;
                }
                lock_on_sleep = lock_on_sleep_now();
                match hold(lock_on_sleep, delay.is_some(), asleep) {
                    Hold::Take => delay = hold_delay(&manager).await,
                    Hold::Release => delay = None,
                    Hold::Keep => {}
                }
            }
            signal = locks.next() => {
                if signal.is_none() {
                    break;
                }
                if wants_lock(Reason::LockRequest, &facts, lock_on_sleep) {
                    lock(&mut child);
                }
            }
            signal = sleeps.next() => {
                let Some(signal) = signal else {
                    break;
                };
                asleep = signal.args()?.start;
                if !wants_lock(Reason::Sleep, &facts, lock_on_sleep) {
                    continue;
                }
                if signal.args()?.start {
                    lock(&mut child);
                    // Sleep may go ahead once the screen is locked.
                    delay = None;
                } else {
                    delay = hold_delay(&manager).await;
                }
            }
        }
    }
    drop(delay);
    Ok(())
}

/// What logind says about this session. Whatever it can't say stays empty, which counts as not authenticated.
async fn facts(session: &SessionProxy<'_>) -> SessionFacts {
    SessionFacts {
        service: session.service().await.unwrap_or_default(),
        kind: session.kind().await.unwrap_or_default(),
        class: session.class().await.unwrap_or_default(),
        remote: session.remote().await.unwrap_or(true),
        getty_authenticates: match session.tty().await {
            Ok(tty) => crate::getty::tty_authenticates(&tty),
            Err(_) => false,
        },
    }
}

/// Starts the lock screen unless it's already up, and waits until it reports the screen locked.
fn lock(child: &mut Option<Child>) {
    if child
        .as_mut()
        .is_some_and(|child| child.try_wait().ok().flatten().is_none())
    {
        return;
    }
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    match Command::new(program).stdout(Stdio::piped()).spawn() {
        Ok(mut spawned) => {
            if let Some(stdout) = spawned.stdout.take() {
                let mut line = String::new();
                let _ = std::io::BufReader::new(stdout).read_line(&mut line);
            }
            *child = Some(spawned);
        }
        Err(err) => eprintln!("lock: starting the lock screen: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
