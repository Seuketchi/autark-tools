//! `org.autark.NetPolicy1` on the system bus: `Admit(s scope, u pid)`, the call that `autark_common::launch` makes
//! once an app's scope exists and the app is held (see `GATE_NAME` there). The reply means that the rules for the scope
//! are installed. Everything is decided in [`crate::engine::Engine::admit`]; this only finds out who is calling.

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use zbus::fdo;

use crate::engine::{AdmitError, Caller, Engine, Host, SetError};
use crate::host::SystemHost;
use crate::policy::{Policy, valid_app};

/// The polkit action that `SetPolicy` needs.
pub const SET_POLICY_ACTION: &str = "org.autark.netpolicy.set-policy";

/// The object's path.
pub const PATH: &str = "/org/autark/NetPolicy1";

/// The caller, from what the bus knows of its connection. A bus that does not say who is calling is no one to admit.
pub fn caller_from(uid: Option<u32>, pid: Option<u32>) -> Result<Caller, AdmitError> {
    match (uid, pid) {
        (Some(uid), Some(pid)) => Ok(Caller { uid, pid }),
        _ => Err(AdmitError::Denied(
            "the bus does not say who is calling".into(),
        )),
    }
}

/// The error the caller gets.
pub fn error_for(err: AdmitError) -> fdo::Error {
    match err {
        AdmitError::Denied(why) => fdo::Error::AccessDenied(why),
        AdmitError::Nft(why) => fdo::Error::Failed(why),
    }
}

/// What a check of the caller's right to do something comes back as.
pub type Check<'a> = Pin<Box<dyn Future<Output = Result<bool, String>> + Send + 'a>>;

/// Whoever decides if a caller may do an action: polkit, or a fake in the tests. `Ok(false)` is a refusal; an `Err`
/// is a check that could not be made, which refuses too.
pub trait Authority: Send + Sync {
    /// Whether the bus connection `sender` (a unique name, `:1.42`) may do `action`, asking its user to prove who they
    /// are if the action wants that.
    fn check<'a>(&'a self, sender: &'a str, action: &'a str) -> Check<'a>;
}

/// How many `SetPolicy` checks may wait on polkit at once, in all.
pub const MAX_CHECKS: usize = 4;

/// Who is waiting on polkit: at most one check per caller and [`MAX_CHECKS`] in all, so that a caller (anyone on the
/// bus may call `SetPolicy`) cannot fill the daemon with password prompts or sockets. A call past the cap is refused
/// at once, not queued.
pub struct Limiter {
    max: usize,
    waiting: Mutex<BTreeSet<String>>,
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new(MAX_CHECKS)
    }
}

impl Limiter {
    pub fn new(max: usize) -> Self {
        Self {
            max,
            waiting: Mutex::default(),
        }
    }

    /// A place for `sender`, kept until the guard is dropped; `None` when it has one already or none are left.
    pub fn enter(&self, sender: &str) -> Option<Place<'_>> {
        let mut waiting = self
            .waiting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if waiting.len() >= self.max || !waiting.insert(sender.to_owned()) {
            return None;
        }
        Some(Place {
            limiter: self,
            sender: sender.to_owned(),
        })
    }
}

pub struct Place<'a> {
    limiter: &'a Limiter,
    sender: String,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.limiter
            .waiting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.sender);
    }
}

/// polkit, on the system bus: `CheckAuthorization` with the caller as a `system-bus-name` subject, so that polkit finds
/// out who the connection is by itself, and with user interaction allowed, so that `auth_admin_keep` can ask in the
/// caller's session. It has a connection of its own, made on the first check and kept (a check waits for a person to
/// type a password, and must not hold up the gate's); one that failed is dropped and made again by the next check.
#[derive(Default)]
pub struct Polkit {
    connection: Mutex<Option<zbus::Connection>>,
}

impl Polkit {
    async fn connection(&self) -> Result<zbus::Connection, String> {
        let kept = self
            .connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(connection) = kept {
            return Ok(connection);
        }
        let made = zbus::Connection::system()
            .await
            .map_err(|err| err.to_string())?;
        // Two first checks at once may both make one; the first to finish keeps its own.
        let mut slot = self
            .connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(slot.get_or_insert(made).clone())
    }

    fn forget(&self) {
        *self
            .connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

impl Authority for Polkit {
    fn check<'a>(&'a self, sender: &'a str, action: &'a str) -> Check<'a> {
        Box::pin(async move {
            use std::collections::HashMap;
            use zbus::Variant as Value;

            /// `AllowUserInteraction`.
            const INTERACTIVE: u32 = 1;
            let connection = self.connection().await?;
            let authority = zbus::Proxy::new(
                &connection,
                "org.freedesktop.PolicyKit1",
                "/org/freedesktop/PolicyKit1/Authority",
                "org.freedesktop.PolicyKit1.Authority",
            )
            .await
            .map_err(|err| err.to_string())?;
            let subject = (
                "system-bus-name",
                HashMap::from([("name", Value::from(sender))]),
            );
            let details: HashMap<&str, &str> = HashMap::new();
            // (is_authorized, is_challenge, details)
            let reply: zbus::Result<(bool, bool, HashMap<String, String>)> = authority
                .call(
                    "CheckAuthorization",
                    &(subject, action, details, INTERACTIVE, ""),
                )
                .await;
            match reply {
                Ok((authorized, _, _)) => Ok(authorized),
                Err(err) => {
                    // An answer from polkit that says no is not the connection's fault; anything else may be.
                    if !matches!(err, zbus::Error::MethodError(..)) {
                        self.forget();
                    }
                    Err(err.to_string())
                }
            }
        })
    }
}

/// `SetPolicy`: the arguments are checked, then the caller is, and only then is anything saved.
pub async fn set_policy_checked<H: Host + Send + 'static>(
    engine: Arc<Mutex<Engine<H>>>,
    authority: &dyn Authority,
    limiter: &Limiter,
    sender: &str,
    app: &str,
    policy: &str,
) -> fdo::Result<()> {
    // Nothing in the arguments is believed, and they are looked at before anyone is bothered with a password prompt.
    let policy = Policy::parse(policy).ok_or_else(|| {
        fdo::Error::InvalidArgs("the policy is allow, lan, tailnet or block".into())
    })?;
    if !valid_app(app) {
        return Err(fdo::Error::InvalidArgs("that is not an app id".into()));
    }
    let _place = limiter
        .enter(sender)
        .ok_or_else(|| fdo::Error::Failed("busy".into()))?;
    match authority.check(sender, SET_POLICY_ACTION).await {
        Ok(true) => {}
        Ok(false) => {
            return Err(fdo::Error::AccessDenied(
                "changing which apps may use the network needs an administrator".into(),
            ));
        }
        // A check that could not be made is a refusal.
        Err(why) => return Err(fdo::Error::Failed(format!("polkit: {why}"))),
    }
    let app = app.to_owned();
    // Loading rules runs `nft` and waits for it: not on the bus's thread.
    blocking::unblock(move || {
        let mut engine = engine
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        engine.set_policy(&app, policy)
    })
    .await
    .map_err(|err| match err {
        SetError::Invalid(why) => fdo::Error::InvalidArgs(why),
        SetError::Overridden(why) | SetError::Failed(why) => fdo::Error::Failed(why),
    })
}

pub struct Gate {
    pub engine: Arc<Mutex<Engine<SystemHost>>>,
    pub authority: Arc<dyn Authority>,
    pub limiter: Limiter,
}

#[zbus::interface(name = "org.autark.NetPolicy1")]
impl Gate {
    /// `SetPolicy(s app, s policy)`: the owner's answer for an app, `policy` being `allow`, `lan`, `tailnet` or `block`.
    /// Polkit decides (`org.autark.netpolicy.set-policy`, asking an administrator).
    async fn set_policy(
        &self,
        app: String,
        policy: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::AccessDenied("no sender".into()))?
            .to_string();
        set_policy_checked(
            self.engine.clone(),
            self.authority.as_ref(),
            &self.limiter,
            &sender,
            &app,
            &policy,
        )
        .await
    }

    async fn admit(
        &self,
        scope: String,
        pid: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::AccessDenied("no sender".into()))?
            .to_owned();
        let credentials = fdo::DBusProxy::new(connection)
            .await?
            .get_connection_credentials(sender.into())
            .await?;
        let caller =
            caller_from(credentials.unix_user_id(), credentials.process_id()).map_err(error_for)?;
        let engine = self.engine.clone();
        // Loading rules runs `nft` and waits for it: not on the bus's thread.
        blocking::unblock(move || {
            let mut engine = engine
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            engine.admit(caller, &scope, pid)
        })
        .await
        .map_err(error_for)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_needs_a_uid_and_a_pid_from_the_bus() {
        assert_eq!(
            caller_from(Some(1000), Some(7)).unwrap(),
            Caller { uid: 1000, pid: 7 }
        );
        assert!(caller_from(None, Some(7)).is_err());
        assert!(caller_from(Some(1000), None).is_err());
        assert!(caller_from(None, None).is_err());
    }

    #[test]
    fn a_refusal_is_access_denied_and_a_failure_of_nft_is_failed() {
        assert!(matches!(
            error_for(AdmitError::Denied("x".into())),
            fdo::Error::AccessDenied(_)
        ));
        assert!(matches!(
            error_for(AdmitError::Nft("x".into())),
            fdo::Error::Failed(_)
        ));
    }
}
