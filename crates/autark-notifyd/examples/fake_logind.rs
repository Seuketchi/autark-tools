//! A stand-in for logind's session, for the widgets' looks and power figures: `fake_logind --private-bus` on a private
//! system bus. Whatever session is asked for is the same one, at `/org/freedesktop/login1/session/auto`. It starts
//! unlocked; `SetLockedHint` changes `LockedHint` and says so, as the real one does when the lock screen calls it.

use zbus::OwnedObjectPath;
use zbus::object_server::SignalEmitter;

#[path = "fake/guard.rs"]
mod guard;

const ROOT: &str = "/org/freedesktop/login1";
const SESSION: &str = "/org/freedesktop/login1/session/auto";

struct Manager;

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    fn get_session(&self, _id: &str) -> zbus::fdo::Result<OwnedObjectPath> {
        session()
    }

    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, _pid: u32) -> zbus::fdo::Result<OwnedObjectPath> {
        session()
    }
}

fn session() -> zbus::fdo::Result<OwnedObjectPath> {
    OwnedObjectPath::try_from(SESSION).map_err(|error| zbus::fdo::Error::Failed(error.to_string()))
}

#[derive(Default)]
struct Session {
    locked: bool,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    #[zbus(property)]
    fn locked_hint(&self) -> bool {
        self.locked
    }

    #[zbus(property)]
    fn active(&self) -> bool {
        true
    }

    async fn set_locked_hint(
        &mut self,
        locked: bool,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        self.locked = locked;
        eprintln!("fake_logind: locked {locked}");
        self.locked_hint_changed(&emitter).await?;
        Ok(())
    }
}

fn main() {
    guard::private_bus_only(
        "fake_logind",
        "org.freedesktop.login1",
        "DBUS_SYSTEM_BUS_ADDRESS",
    );
    let served = gtk::glib::MainContext::default().block_on(async {
        let _bus = zbus::connection::Builder::system()
            .serve_at(ROOT, Manager)
            .serve_at(SESSION, Session::default())
            .name("org.freedesktop.login1")
            .build()
            .await?;
        std::future::pending::<zbus::Result<()>>().await
    });
    if let Err(error) = served {
        eprintln!("fake_logind: {error}");
        std::process::exit(1);
    }
}
