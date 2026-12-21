//! The D-Bus side: the `org.freedesktop.PolicyKit1.AuthenticationAgent` object polkitd calls, its registration with
//! polkitd for the session, and which session that is.
//!
//! polkitd calls `BeginAuthentication` when a program in the session asks for something its rules say needs a
//! password, and waits for the call to return: an empty reply once the helper has told polkitd the password was right,
//! `org.freedesktop.PolicyKit1.Error.Cancelled` when the person cancelled (polkitd then says the prompt was dismissed).
//! It calls `CancelAuthentication` when the program that asked went away. Each authentication becomes a [`Request`] on
//! a channel, for the front end to ask and answer one at a time.

use std::collections::HashMap;
use std::sync::Mutex;

use zbus::message::Header;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::auth::{Outcome, Ui};
use crate::helper::{Cancel, Helper};

/// Where the agent's object is, as polkit's own agents put it.
pub const PATH: &str = "/org/freedesktop/PolicyKit1/AuthenticationAgent";
/// polkitd's bus name.
pub const POLKIT: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY: &str = "org.freedesktop.PolicyKit1.Authority";

/// polkit's errors, by the names polkitd knows.
#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
    Cancelled(String),
    NotAuthorized(String),
}

/// One authentication polkitd asked for, for the front end.
pub struct Request {
    /// What it is for: polkit's action id, and the action's message in the person's language.
    pub action_id: String,
    pub message: String,
    /// The icon the action names, if any.
    pub icon_name: String,
    /// Which program is asking, from polkit's details, when it can be told; see [`asker`].
    pub asker: Option<String>,
    /// Whose password it takes.
    pub user: String,
    pub cookie: String,
    pub helper: Helper,
    /// Cancelled when polkitd withdraws it.
    pub cancel: Cancel,
    reply: async_channel::Sender<Outcome>,
}

impl Request {
    /// Runs it, asking through `ui`; blocks until it ends.
    pub fn authenticate(&self, ui: &mut dyn Ui) -> Outcome {
        crate::auth::authenticate(&self.helper, &self.user, &self.cookie, ui, &self.cancel)
    }

    /// Answers polkitd's call with how it ended.
    pub fn finish(self, outcome: Outcome) {
        let _ = self.reply.try_send(outcome);
    }
}

/// The agent object.
pub struct Agent {
    requests: async_channel::Sender<Request>,
    helper: Helper,
    own_uid: u32,
    /// Authentications under way, by cookie, so polkitd can withdraw one.
    pending: Mutex<HashMap<String, Cancel>>,
}

impl Agent {
    /// An agent that hands each authentication to `requests` and runs `helper` for it.
    pub fn new(requests: async_channel::Sender<Request>, helper: Helper) -> Agent {
        Agent {
            requests,
            helper,
            // SAFETY: getuid has no failure and touches no memory.
            own_uid: unsafe { libc::getuid() },
            pending: Mutex::default(),
        }
    }
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl Agent {
    #[allow(clippy::too_many_arguments)]
    async fn begin_authentication(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, OwnedVariant>)>,
    ) -> Result<(), Error> {
        from_polkit(connection, &header).await?;
        // polkitd has filled the action's message in already; the details still say who is asking.
        let asker = asker(&details, process_name);
        let uid = choose(&identities, self.own_uid)
            .ok_or_else(|| Error::Failed("no user to authenticate as".to_owned()))?;
        let user =
            user_name(uid).ok_or_else(|| Error::Failed(format!("user {uid} has no name")))?;
        let cancel = Cancel::default();
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if pending.contains_key(&cookie) {
                return Err(Error::Failed(
                    "that authentication is under way already".to_owned(),
                ));
            }
            pending.insert(cookie.clone(), cancel.clone());
        }
        let (reply, outcome) = async_channel::bounded(1);
        let request = Request {
            action_id,
            message,
            icon_name,
            asker,
            user,
            cookie: cookie.clone(),
            helper: self.helper.clone(),
            cancel,
            reply,
        };
        let outcome = match self.requests.send(request).await {
            Ok(()) => outcome.recv().await.ok(),
            Err(_) => None,
        };
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&cookie);
        match outcome {
            Some(Outcome::Authenticated) => Ok(()),
            Some(Outcome::Cancelled) => Err(Error::Cancelled("the person cancelled".to_owned())),
            Some(Outcome::Withdrawn) => Err(Error::Cancelled(
                "the authentication was withdrawn".to_owned(),
            )),
            Some(Outcome::Failed(why)) => {
                eprintln!("autark-polkit-agent: {why}");
                Err(Error::Failed(why))
            }
            None => Err(Error::Failed("the agent's window is gone".to_owned())),
        }
    }

    async fn cancel_authentication(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        cookie: String,
    ) -> Result<(), Error> {
        from_polkit(connection, &header).await?;
        let cancel = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&cookie)
            .cloned();
        match cancel {
            Some(cancel) => {
                cancel.cancel();
                Ok(())
            }
            None => Err(Error::Failed("no such authentication".to_owned())),
        }
    }
}

/// Refuses a call that isn't polkitd's. The system bus's policy already lets only polkitd's user call an agent; this
/// holds on any bus, the tests' included.
async fn from_polkit(connection: &zbus::Connection, header: &Header<'_>) -> Result<(), Error> {
    let sender = header
        .sender()
        .ok_or_else(|| Error::NotAuthorized("a call with no sender".to_owned()))?;
    let bus = zbus::fdo::DBusProxy::new(connection).await?;
    let owner = bus
        .get_name_owner(zbus::names::BusName::try_from(POLKIT)?)
        .await
        .map_err(|_| Error::NotAuthorized("polkitd isn't running".to_owned()))?;
    if owner.as_str() == sender.as_str() {
        Ok(())
    } else {
        Err(Error::NotAuthorized(
            "only polkitd may call the agent".to_owned(),
        ))
    }
}

/// Which of polkitd's identities to authenticate as: the person's own user if it is one of them, else the first user.
/// polkitd has already expanded groups to their users.
pub fn choose(identities: &[(String, HashMap<String, OwnedVariant>)], own_uid: u32) -> Option<u32> {
    let users: Vec<u32> = identities
        .iter()
        .filter(|(kind, _)| kind == "unix-user")
        .filter_map(|(_, details)| u32::try_from(details.get("uid")?.clone()).ok())
        .collect();
    users
        .iter()
        .copied()
        .find(|uid| *uid == own_uid)
        .or_else(|| users.first().copied())
}

/// The longest program description the dialog shows, in characters.
const ASKER_LEN: usize = 120;

/// Which program is asking, for the dialog, from the details polkitd passes: pkexec's `command_line` (or
/// `program`), else the name of the subject's process (polkitd's `polkit.subject-pid`), else the caller's
/// (`polkit.caller-pid`), as `name` reads it. None when none of them says. It is a hint for the person, not a proof:
/// a process picks its own name. Control and direction-changing characters are taken out and it is cut to
/// [`ASKER_LEN`] characters, so a program cannot make the line say something else.
pub fn asker(
    details: &HashMap<String, String>,
    name: impl Fn(u32) -> Option<String>,
) -> Option<String> {
    let named = ["command_line", "program"]
        .iter()
        .filter_map(|key| details.get(*key))
        .map(|value| tame(value))
        .find(|value| !value.is_empty());
    let shown = named.or_else(|| {
        ["polkit.subject-pid", "polkit.caller-pid"]
            .iter()
            .filter_map(|key| details.get(*key)?.trim().parse::<u32>().ok())
            .find_map(|pid| {
                let name = tame(&name(pid)?);
                (!name.is_empty()).then(|| format!("{name} (process {pid})"))
            })
    })?;
    Some(cut(shown))
}

/// `text` with control characters as spaces, direction and invisible format characters dropped, and runs of
/// whitespace made one space.
fn tame(text: &str) -> String {
    let invisible = |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    text.chars()
        .filter(|c| !invisible(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` cut to [`ASKER_LEN`] characters, with an ellipsis when it was longer.
fn cut(text: String) -> String {
    if text.chars().count() <= ASKER_LEN {
        return text;
    }
    let mut short: String = text.chars().take(ASKER_LEN).collect();
    short.push('…');
    short
}

/// A process's program name: the file name of `/proc/<pid>/exe` when it can be read (it can't for another user's
/// process), else `/proc/<pid>/comm`.
fn process_name(pid: u32) -> Option<String> {
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    if let Some(file) = exe.as_deref().and_then(std::path::Path::file_name) {
        let file = file.to_string_lossy();
        return Some(file.trim_end_matches(" (deleted)").to_owned());
    }
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(comm.trim().to_owned())
}

/// A user's name, from the system's user database.
pub fn user_name(uid: u32) -> Option<String> {
    let mut buffer = vec![0 as libc::c_char; 4096];
    loop {
        // SAFETY: an all-zero passwd is a valid value for getpwuid_r to fill in.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: entry, buffer and found are ours and live across the call; buffer's length is passed with it.
        let error = unsafe {
            libc::getpwuid_r(
                uid,
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if error == libc::ERANGE && buffer.len() < 1 << 20 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if error != 0 || found.is_null() || entry.pw_name.is_null() {
            return None;
        }
        // SAFETY: pw_name points into buffer, NUL-terminated, as getpwuid_r succeeded.
        let name = unsafe { std::ffi::CStr::from_ptr(entry.pw_name) };
        return name.to_str().ok().map(str::to_owned);
    }
}

/// The locale polkitd should put the action's message in.
pub fn locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| "C".to_owned())
}

/// Puts the agent on `connection` at [`PATH`].
pub async fn serve(connection: &zbus::Connection, agent: Agent) -> zbus::Result<()> {
    connection.object_server().at(PATH, agent).await.map(|_| ())
}

/// Registers the agent with polkitd for logind session `session_id`.
pub async fn register(connection: &zbus::Connection, session_id: &str) -> zbus::Result<()> {
    let subject = (
        "unix-session",
        HashMap::from([("session-id", Variant::from(session_id))]),
    );
    connection
        .call_method(
            Some(POLKIT),
            AUTHORITY_PATH,
            Some(AUTHORITY),
            "RegisterAuthenticationAgent",
            &(subject, locale(), PATH),
        )
        .await
        .map(|_| ())
}

/// Whether `error`, from [`register`], says another agent holds the session already: nothing a restart would change.
pub fn already_registered(error: &zbus::Error) -> bool {
    // polkitd says it as POLKIT_ERROR_FAILED, "An authentication agent already exists for the given subject".
    matches!(
        error,
        zbus::Error::MethodError(name, Some(message), _)
            if name.as_str() == "org.freedesktop.PolicyKit1.Error.Failed"
                && message.contains("already exists")
    )
}

/// Registers the agent again each time polkitd comes back (a restart forgets every agent). Runs until the connection
/// ends.
pub async fn keep_registered(connection: zbus::Connection, session_id: String) {
    use futures_util::StreamExt;

    let Ok(bus) = zbus::fdo::DBusProxy::new(&connection).await else {
        return;
    };
    let Ok(mut changes) = bus
        .receive_name_owner_changed_with_args(&[(0, POLKIT)])
        .await
    else {
        return;
    };
    while let Some(change) = changes.next().await {
        let Ok(args) = change.args() else { continue };
        if args.new_owner().is_none() {
            continue;
        }
        match register(&connection, &session_id).await {
            Ok(()) => eprintln!(
                "autark-polkit-agent: polkitd is back; registered again for session {session_id}"
            ),
            Err(error) => eprintln!("autark-polkit-agent: registering again with polkitd: {error}"),
        }
    }
}

const LOGIN1: &str = "org.freedesktop.login1";

/// The logind session to register for: the one process `pid` is in, or, for a process outside any session (a
/// systemd user service), the user's display session, which is the one polkitd takes such a process to be in.
pub async fn session_id(system: &zbus::Connection, pid: u32, uid: u32) -> Result<String, String> {
    let manager = zbus::Proxy::new(
        system,
        LOGIN1,
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    .map_err(|error| format!("logind: {error}"))?;
    let own: zbus::Result<OwnedObjectPath> = manager.call("GetSessionByPID", &(pid,)).await;
    if let Ok(path) = own {
        let session = zbus::Proxy::new(system, LOGIN1, path, "org.freedesktop.login1.Session")
            .await
            .map_err(|error| format!("logind: {error}"))?;
        return session
            .get_property::<String>("Id")
            .await
            .map_err(|error| format!("logind: the session's id: {error}"));
    }
    let user: OwnedObjectPath = manager
        .call("GetUser", &(uid,))
        .await
        .map_err(|error| format!("logind doesn't know user {uid}: {error}"))?;
    let user = zbus::Proxy::new(system, LOGIN1, user, "org.freedesktop.login1.User")
        .await
        .map_err(|error| format!("logind: {error}"))?;
    let (id, _): (String, OwnedObjectPath) = user
        .get_property("Display")
        .await
        .map_err(|error| format!("logind: the user's display session: {error}"))?;
    if id.is_empty() {
        return Err(format!("user {uid} has no graphical session"));
    }
    Ok(id)
}
