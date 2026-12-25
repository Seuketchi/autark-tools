//! Root helper for the VPN GUI, started by D-Bus on demand as `org.autark.Vpn1` on the system bus. It connects the
//! caller's own OpenVPN profiles (`~/.config/openvpn/<name>/<name>.ovpn`, as autark-vpn.sh keeps them) and WireGuard
//! ones (`~/.config/wireguard/<name>/<name>.conf`), after polkit agrees, and stays while a tunnel is up; it exits after
//! a minute with no tunnel and no calls, counting a call as busy until it has answered (Connect waits on polkit's
//! password prompt for as long as the person takes).
//!   List        the caller's profiles, their state, and whether a login is saved
//!   Connect     starts one; what the tunnel asks for comes back as the NeedsInput signal, to the caller alone
//!   Answer      gives the tunnel what NeedsInput asked for
//!   Disconnect  stops one
//! Only the user who connected a tunnel can answer for it or stop it. WireGuard tunnels live in networkd, not in this
//! process: what a helper that died left is removed when the next one starts, and by `--cleanup`, which the unit runs
//! as the helper stops.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autark_vpn_helper::client::{Error, NAME, PATH, polkit_verdict};
use autark_vpn_helper::manager::{Config, Event, Manager};
use zbus::message::Header;

const IDLE: Duration = Duration::from_secs(60);

#[zbus::proxy(
    interface = "org.freedesktop.PolicyKit1.Authority",
    default_service = "org.freedesktop.PolicyKit1",
    default_path = "/org/freedesktop/PolicyKit1/Authority"
)]
trait Authority {
    fn check_authorization(
        &self,
        subject: &(&str, HashMap<&str, zbus::Variant<'_>>),
        action_id: &str,
        details: HashMap<&str, &str>,
        flags: u32,
        cancellation_id: &str,
    ) -> zbus::Result<(bool, bool, HashMap<String, String>)>;
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Failed(error.to_string())
}

fn sender(header: &Header<'_>) -> Result<String, Error> {
    header
        .sender()
        .map(|sender| sender.to_string())
        .ok_or_else(|| Error::NotAuthorized("no sender".to_owned()))
}

/// Asks polkit whether whoever called is allowed `action`, letting it ask them (flag 1) if its rules say they may be asked.
async fn authorize(connection: &zbus::Connection, sender: &str, action: &str) -> Result<(), Error> {
    let authority = AuthorityProxy::new(connection)
        .await
        .map_err(|error| failed(format!("polkit: {error}")))?;
    let subject = (
        "system-bus-name",
        HashMap::from([("name", zbus::Variant::from(sender))]),
    );
    let (authorized, _challenge, details) = authority
        .check_authorization(&subject, action, HashMap::new(), 1, "")
        .await
        .map_err(|error| failed(format!("polkit: {error}")))?;
    polkit_verdict(authorized, &details, action)
}

/// The caller's uid, as the bus knows it: never what the caller says.
async fn caller(connection: &zbus::Connection, sender: &str) -> Result<u32, Error> {
    let bus = zbus::fdo::DBusProxy::new(connection)
        .await
        .map_err(failed)?;
    let name = zbus::names::BusName::try_from(sender).map_err(failed)?;
    bus.get_connection_unix_user(name).await.map_err(failed)
}

/// `uid`'s home folder, from a passwd file's text.
fn home_in(passwd: &str, uid: u32) -> Option<PathBuf> {
    passwd.lines().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        (fields.len() >= 7 && fields[2].parse() == Ok(uid) && fields[5].starts_with('/'))
            .then(|| PathBuf::from(fields[5]))
    })
}

fn home(uid: u32) -> Result<PathBuf, Error> {
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(failed)?;
    home_in(&passwd, uid).ok_or_else(|| failed(format!("user {uid} has no home folder")))
}

/// Who hears a user's StateChanged: the bus names that user has called from (the GUI calls List when it starts), and no
/// one else's. A name is forgotten once it has left the bus.
#[derive(Default)]
struct Listeners(Mutex<HashMap<u32, BTreeSet<String>>>);

impl Listeners {
    fn add(&self, uid: u32, name: &str) {
        self.0
            .lock()
            .unwrap()
            .entry(uid)
            .or_default()
            .insert(name.to_owned());
    }

    fn of(&self, uid: u32) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .get(&uid)
            .map(|names| names.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn forget(&self, uid: u32, name: &str) {
        let mut all = self.0.lock().unwrap();
        if let Some(names) = all.get_mut(&uid) {
            names.remove(name);
            if names.is_empty() {
                all.remove(&uid);
            }
        }
    }
}

/// The calls in flight, and when the last one ended. A call counts until it has answered, not only as it starts:
/// Connect waits on polkit's password prompt for as long as the person takes, and the helper mustn't leave under it.
struct Calls {
    open: usize,
    last: Instant,
}

impl Calls {
    fn new() -> Calls {
        Calls {
            open: 0,
            last: Instant::now(),
        }
    }

    /// Whether no call has been open for longer than `IDLE` at `now`.
    fn quiet(&self, now: Instant) -> bool {
        self.open == 0 && now.saturating_duration_since(self.last) > IDLE
    }
}

/// One call in flight; it counts until it's dropped.
struct Busy(Arc<Mutex<Calls>>);

impl Busy {
    fn new(calls: &Arc<Mutex<Calls>>) -> Busy {
        let mut open = calls.lock().unwrap();
        open.open += 1;
        open.last = Instant::now();
        drop(open);
        Busy(calls.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        let mut calls = self.0.lock().unwrap();
        calls.open -= 1;
        calls.last = Instant::now();
    }
}

struct Helper {
    manager: Arc<Manager>,
    listeners: Arc<Listeners>,
    calls: Arc<Mutex<Calls>>,
}

impl Helper {
    fn busy(&self) -> Busy {
        Busy::new(&self.calls)
    }

    /// The caller's uid, and the caller noted as one of that user's listeners.
    async fn caller(&self, connection: &zbus::Connection, sender: &str) -> Result<u32, Error> {
        let uid = caller(connection, sender).await?;
        self.listeners.add(uid, sender);
        Ok(uid)
    }
}

#[zbus::interface(name = "org.autark.Vpn1")]
impl Helper {
    async fn list(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<Vec<(String, String, bool)>, Error> {
        let _busy = self.busy();
        let uid = self.caller(connection, &sender(&header)?).await?;
        let home = home(uid)?;
        let manager = self.manager.clone();
        Ok(blocking::unblock(move || manager.list(uid, &home)).await)
    }

    async fn connect(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
    ) -> Result<(), Error> {
        let _busy = self.busy();
        autark_vpn_helper::name::check(&name).map_err(Error::InvalidArgs)?;
        let sender = sender(&header)?;
        let uid = self.caller(connection, &sender).await?;
        authorize(connection, &sender, "org.autark.vpn.connect").await?;
        let home = home(uid)?;
        let manager = self.manager.clone();
        blocking::unblock(move || manager.connect(uid, &home, &name, &sender))
            .await
            .map_err(Error::Failed)
    }

    async fn disconnect(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
    ) -> Result<(), Error> {
        let _busy = self.busy();
        let uid = self.caller(connection, &sender(&header)?).await?;
        let manager = self.manager.clone();
        blocking::unblock(move || manager.disconnect(uid, &name))
            .await
            .map_err(Error::Failed)
    }

    async fn answer(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
        values: Vec<String>,
    ) -> Result<(), Error> {
        let _busy = self.busy();
        let uid = self.caller(connection, &sender(&header)?).await?;
        let manager = self.manager.clone();
        // A WireGuard tunnel is built as its keys come: not on the bus's own thread.
        blocking::unblock(move || manager.answer(uid, &name, &values))
            .await
            .map_err(Error::Failed)
    }
}

/// Sends the manager's events on the bus, in order, from a thread of their own (the manager calls from its own). Each
/// goes to its user's bus names alone, never to everyone: another user mustn't learn what's connected.
fn signals(
    connection: zbus::Connection,
    listeners: Arc<Listeners>,
    events: std::sync::mpsc::Receiver<Event>,
) {
    for event in events {
        let sent = async_io::block_on(async {
            match event {
                Event::NeedsInput {
                    listener,
                    name,
                    request,
                } => {
                    connection
                        .emit_signal(
                            Some(listener.as_str()),
                            PATH,
                            NAME,
                            "NeedsInput",
                            &(
                                name,
                                request.kind,
                                request.prompt,
                                request.fields,
                                request.echo,
                            ),
                        )
                        .await
                }
                Event::State {
                    owner,
                    name,
                    state,
                    detail,
                } => {
                    let bus = zbus::fdo::DBusProxy::new(&connection).await?;
                    for listener in listeners.of(owner) {
                        let Ok(bus_name) = zbus::names::BusName::try_from(listener.as_str()) else {
                            listeners.forget(owner, &listener);
                            continue;
                        };
                        if !bus.name_has_owner(bus_name).await.unwrap_or(false) {
                            listeners.forget(owner, &listener);
                            continue;
                        }
                        connection
                            .emit_signal(
                                Some(listener.as_str()),
                                PATH,
                                NAME,
                                "StateChanged",
                                &(&name, state.as_str(), &detail),
                            )
                            .await?;
                    }
                    Ok(())
                }
            }
        });
        if let Err(error) = sent {
            eprintln!("vpn helper: a signal wasn't sent: {error}");
        }
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--cleanup") {
        Manager::new(Config::system(), |_| {}).sweep();
        return;
    }
    let result = async_io::block_on(async {
        let (send, receive) = std::sync::mpsc::channel();
        let send = Mutex::new(send);
        let manager = Manager::new(Config::system(), move |event| {
            let _ = send.lock().unwrap().send(event);
        });
        let calls = Arc::new(Mutex::new(Calls::new()));
        let listeners = Arc::new(Listeners::default());
        let helper = Helper {
            manager: manager.clone(),
            listeners: listeners.clone(),
            calls: calls.clone(),
        };
        let connection = zbus::connection::Builder::system()
            .name(NAME)
            .serve_at(PATH, helper)
            .build()
            .await?;
        let signalling = connection.clone();
        std::thread::spawn(move || signals(signalling, listeners, receive));
        // Only now that the name is this helper's: another's tunnels are never taken for left behind.
        let sweeping = manager.clone();
        blocking::unblock(move || sweeping.sweep()).await;
        loop {
            async_io::Timer::after(Duration::from_secs(10)).await;
            if calls.lock().unwrap().quiet(Instant::now()) && manager.idle() {
                return zbus::Result::Ok(());
            }
        }
    });
    if let Err(error) = result {
        eprintln!("vpn helper: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_home_by_uid() {
        let passwd = "root:x:0:0:root:/root:/bin/sh\ntan:x:1000:1000::/home/ada:/bin/sh\nbad:x:1001:1001::relative:/bin/sh\n";
        assert_eq!(home_in(passwd, 1000), Some(PathBuf::from("/home/ada")));
        assert_eq!(home_in(passwd, 0), Some(PathBuf::from("/root")));
        assert_eq!(home_in(passwd, 1001), None);
        assert_eq!(home_in(passwd, 7), None);
    }

    #[test]
    fn a_call_still_waiting_keeps_the_helper() {
        let calls = Arc::new(Mutex::new(Calls::new()));
        let later = Instant::now() + IDLE * 2;
        // Connect waiting on a password typed slowly: long past a minute, and still open.
        let connect = Busy::new(&calls);
        assert!(!calls.lock().unwrap().quiet(later));
        let list = Busy::new(&calls);
        drop(list);
        assert!(!calls.lock().unwrap().quiet(later));
        drop(connect);
        let ended = Instant::now();
        assert!(!calls.lock().unwrap().quiet(ended));
        assert!(calls.lock().unwrap().quiet(ended + IDLE * 2));
    }

    #[test]
    fn a_users_listeners_are_theirs_alone() {
        let listeners = Listeners::default();
        listeners.add(1000, ":1.5");
        listeners.add(1000, ":1.7");
        listeners.add(1000, ":1.5");
        listeners.add(1001, ":1.9");
        assert_eq!(listeners.of(1000), [":1.5", ":1.7"]);
        assert_eq!(listeners.of(1001), [":1.9"]);
        assert!(listeners.of(1002).is_empty());
        listeners.forget(1000, ":1.5");
        listeners.forget(1001, ":1.9");
        assert_eq!(listeners.of(1000), [":1.7"]);
        assert!(listeners.of(1001).is_empty());
    }
}
