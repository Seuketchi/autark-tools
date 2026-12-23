//! The VPN helper as the GUIs see it, for their tests and shots: `org.autark.Vpn1` on a private session bus, with the
//! real manager behind it driving examples/fake_openvpn, and the caller's profiles read from `$HOME`. WireGuard ones
//! are built by tests/fake_networkctl.sh in a folder of its own: no interface is made and nothing is sent. Settings
//! and the bar look for it there when `AUTARK_VPN_BUS=session`.
//!
//!   fake_vpn --private-bus [connected] [locked] [refuses] [keyless] [remote]
//!
//! It also stands in for the keyring (tests/common/secrets.rs), with keys filed for each WireGuard profile: `locked`
//! has it locked until it's asked to unlock, `refuses` has that prompt dismissed, `keyless` files nothing. `remote`
//! has someone connected over SSH, so a tunnel that takes all traffic is on trial.
//!
//! `connected` connects the first profile at the start, answering its code itself, so a shot can begin with a tunnel
//! up (the look harness passes it for `FAKES=vpn-connected`).
//! `FAKE_VPN_POLKIT=dismiss` makes every Connect look as if the password prompt was closed, `deny` as if polkit said no.
//! It refuses the live session bus: it claims the helper's name, and it would start fake tunnels the real bar shows.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autark_vpn_helper::client::{self, Error, NAME, PATH, polkit_verdict};
use autark_vpn_helper::manager::{Config, Event, Manager};
use autark_vpn_helper::wg_net::Host;
use autark_vpn_helper::wg_profile::{self, Key, Preshared};
use autark_vpn_helper::wg_keys;
use zbus::message::Header;

#[allow(dead_code)] // the crate's tests use more of it
#[path = "../tests/common/secrets.rs"]
mod secrets;

/// Whether the session bus is the live one: no address, or the user's own `$XDG_RUNTIME_DIR/bus`.
fn is_live_bus(address: Option<&str>, runtime_dir: Option<&str>) -> bool {
    let Some(address) = address else { return true };
    let Some(runtime_dir) = runtime_dir else {
        return false;
    };
    address.split(';').any(|part| {
        part.trim_end_matches('/')
            .contains(&format!("unix:path={runtime_dir}/bus"))
    })
}

/// The fake is the test's own, so it can't be root's: trusted here, and here only.
fn any_openvpn(path: &Path) -> Result<PathBuf, String> {
    Ok(path.to_owned())
}

/// What polkit would say, as `FAKE_VPN_POLKIT` asks.
fn polkit(action: &str) -> Result<(), Error> {
    match std::env::var("FAKE_VPN_POLKIT").as_deref() {
        Ok("dismiss") => polkit_verdict(
            false,
            &HashMap::from([("polkit.dismissed".to_owned(), "true".to_owned())]),
            action,
        ),
        Ok("deny") => polkit_verdict(false, &HashMap::new(), action),
        _ => polkit_verdict(true, &HashMap::new(), action),
    }
}

/// The answer `--connected` gives its own tunnel's prompt.
const PRECONNECT: &str = "fake-vpn:preconnect";

/// What `--connected` answers a WireGuard tunnel with: a key's shape, and nothing's key.
const FAKE_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

/// Files a key's shape for every key of each WireGuard profile in `home`, with the keyring on `bus`.
async fn file_keys(bus: &zbus::Connection, home: &Path) -> Result<(), String> {
    for name in client::wireguard_profiles(home) {
        let file = wg_profile::profiles_dir(home).join(&name).join(format!("{name}.conf"));
        let text = std::fs::read_to_string(file).map_err(|error| error.to_string())?;
        let mut conf = wg_profile::parse_stored(&text)?;
        conf.private_key = Key::parse(FAKE_KEY);
        for peer in &mut conf.peers {
            if peer.preshared_key == Preshared::InKeyring {
                peer.preshared_key = Preshared::Given(Key::parse(FAKE_KEY).ok_or("a key")?);
            }
        }
        wg_keys::store(bus, &name, &conf).await?;
    }
    Ok(())
}

/// The system a WireGuard tunnel is built on, all of it in `folder`: a peer that answers at once.
fn fake_network(folder: &Path, remote: bool) -> std::io::Result<Host> {
    for part in ["units", "net", "proc"] {
        std::fs::create_dir(folder.join(part))?;
    }
    std::fs::write(folder.join("answers"), "")?;
    // Nobody is connected from elsewhere, unless asked: no table at all would read as someone.
    let ssh = if remote { "   0: 0B01A8C0:0016 0C01A8C0:C350 01\n" } else { "" };
    std::fs::write(folder.join("proc/tcp"), format!("  sl  local_address rem_address   st\n{ssh}"))?;
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_networkctl.sh");
    std::os::unix::fs::symlink(script, folder.join("networkctl"))?;
    Ok(Host {
        networkctl: folder.join("networkctl"),
        trust: any_openvpn,
        units: folder.join("units"),
        group: Some(rustix::process::getgid().as_raw()),
        sys_net: folder.join("net"),
        proc_net: folder.join("proc"),
        resolve: |_| Ok(([192, 0, 2, 1], 51820).into()),
        probe: Arc::new(|_, _| {}),
        trial: Duration::from_secs(120),
        appear: Duration::from_secs(10),
    })
}

struct Fake {
    manager: Arc<Manager>,
    uid: u32,
    home: PathBuf,
    listeners: Arc<Mutex<BTreeSet<String>>>,
}

impl Fake {
    fn caller(&self, header: &Header<'_>) -> Result<String, Error> {
        let sender = header
            .sender()
            .map(|sender| sender.to_string())
            .ok_or_else(|| Error::NotAuthorized("no sender".to_owned()))?;
        self.listeners.lock().unwrap().insert(sender.clone());
        Ok(sender)
    }
}

#[zbus::interface(name = "org.autark.Vpn1")]
impl Fake {
    async fn list(
        &self,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Vec<(String, String, bool)>, Error> {
        self.caller(&header)?;
        Ok(self.manager.list(self.uid, &self.home))
    }

    async fn connect(&self, #[zbus(header)] header: Header<'_>, name: String) -> Result<(), Error> {
        autark_vpn_helper::name::check(&name).map_err(Error::InvalidArgs)?;
        let sender = self.caller(&header)?;
        polkit("org.autark.vpn.connect")?;
        let (manager, uid, home) = (self.manager.clone(), self.uid, self.home.clone());
        blocking::unblock(move || manager.connect(uid, &home, &name, &sender))
            .await
            .map_err(Error::Failed)
    }

    async fn disconnect(
        &self,
        #[zbus(header)] header: Header<'_>,
        name: String,
    ) -> Result<(), Error> {
        self.caller(&header)?;
        self.manager
            .disconnect(self.uid, &name)
            .map_err(Error::Failed)
    }

    async fn answer(
        &self,
        #[zbus(header)] header: Header<'_>,
        name: String,
        values: Vec<String>,
    ) -> Result<(), Error> {
        self.caller(&header)?;
        self.manager
            .answer(self.uid, &name, &values)
            .map_err(Error::Failed)
    }
}

/// Sends the manager's events as the helper does: NeedsInput to the one who connected, StateChanged to each caller.
fn signals(
    connection: zbus::Connection,
    manager: Arc<Manager>,
    uid: u32,
    listeners: Arc<Mutex<BTreeSet<String>>>,
    events: std::sync::mpsc::Receiver<Event>,
) {
    for event in events {
        let sent = async_io::block_on(async {
            match event {
                Event::NeedsInput {
                    listener,
                    name,
                    request,
                } if listener == PRECONNECT => {
                    let value = if request.kind == "private-key" { FAKE_KEY } else { "000000" };
                    let values = vec![value.to_owned(); request.fields.len()];
                    if let Err(error) = manager.answer(uid, &name, &values) {
                        eprintln!("fake_vpn: {name} wasn't answered: {error}");
                    }
                    Ok(())
                }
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
                    name,
                    state,
                    detail,
                    ..
                } => {
                    let names: Vec<String> = listeners.lock().unwrap().iter().cloned().collect();
                    for listener in names {
                        // One that has left the bus is skipped: the signal goes nowhere.
                        let _ = connection
                            .emit_signal(
                                Some(listener.as_str()),
                                PATH,
                                NAME,
                                "StateChanged",
                                &(&name, state.as_str(), &detail),
                            )
                            .await;
                    }
                    Ok(())
                }
            }
        });
        if let Err(error) = sent {
            eprintln!("fake_vpn: a signal wasn't sent: {error}");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    if !args.iter().any(|arg| arg == "--private-bus")
        || is_live_bus(address.as_deref(), runtime_dir.as_deref())
    {
        eprintln!(
            "fake_vpn: refusing to run. It claims {NAME}, so on the live session the real bar would show tunnels that \
             are not there. Start it inside `dbus-run-session` and pass --private-bus."
        );
        std::process::exit(2);
    }
    let uid = rustix::process::getuid().as_raw();
    if uid == 0 {
        eprintln!("fake_vpn: refusing to run as root.");
        std::process::exit(2);
    }
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let asked = |word: &str| args.iter().any(|arg| arg == word);
    let preconnect = asked("connected")
        .then(|| {
            let openvpn = client::profiles(&home).into_iter().next().map(|profile| profile.name);
            openvpn.or_else(|| client::wireguard_profiles(&home).into_iter().next())
        })
        .flatten();
    let openvpn = std::env::current_exe()
        .expect("own path")
        .with_file_name("fake_openvpn");
    // Short, for the management socket's path: a unix socket's is at most 107 bytes.
    let run = tempfile::Builder::new()
        .prefix("fv")
        .tempdir()
        .expect("a run folder");
    let network = fake_network(run.path(), asked("remote")).expect("a fake network");

    let result = async_io::block_on(async {
        let (send, receive) = std::sync::mpsc::channel();
        let send = Mutex::new(send);
        let manager = Manager::new(
            Config {
                openvpn,
                run_dir: run.path().to_owned(),
                dns_updown: PathBuf::from("/bin/sh"),
                trust_openvpn: any_openvpn,
                wireguard: network,
            },
            move |event| {
                let _ = send.lock().unwrap().send(event);
            },
        );
        let listeners = Arc::new(Mutex::new(BTreeSet::new()));
        let fake = Fake {
            manager: manager.clone(),
            uid,
            home: home.clone(),
            listeners: listeners.clone(),
        };
        let ring = secrets::Shared::default();
        let connection = secrets::serve(zbus::connection::Builder::session(), &ring)
            .serve_at(PATH, fake)
            .build()
            .await?;
        // The keys are there before the helper is: a GUI may connect as soon as it sees it.
        if !asked("keyless")
            && let Err(error) = file_keys(&zbus::Connection::session().await?, &home).await
        {
            eprintln!("fake_vpn: the keys weren't filed: {error}");
        }
        {
            let mut ring = ring.lock().unwrap();
            ring.locked = asked("locked");
            ring.refuses = asked("refuses");
        }
        connection.request_name(NAME).await?;
        let signalling = connection.clone();
        let signalled = manager.clone();
        std::thread::spawn(move || signals(signalling, signalled, uid, listeners, receive));
        if let Some(name) = preconnect
            && let Err(error) = manager.connect(uid, &home, &name, PRECONNECT)
        {
            eprintln!("fake_vpn: {name} didn't connect: {error}");
        }
        std::future::pending::<zbus::Result<()>>().await
    });
    if let Err(error) = result {
        eprintln!("fake_vpn: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::is_live_bus;

    #[test]
    fn only_a_private_bus_will_do() {
        assert!(is_live_bus(None, Some("/run/user/1000")));
        assert!(is_live_bus(
            Some("unix:path=/run/user/1000/bus"),
            Some("/run/user/1000")
        ));
        assert!(!is_live_bus(
            Some("unix:path=/tmp/dbus-x,guid=1"),
            Some("/run/user/1000")
        ));
    }
}
