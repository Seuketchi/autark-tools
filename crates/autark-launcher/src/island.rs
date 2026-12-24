//! Asking the bar's Island for quiet (`org.autark.Island1.Quiet`) while the launcher is open: its field takes the
//! Island's place, so no card, strip or banner may show round it. The bar lets go by itself when the caller leaves
//! the bus, so it is asked on the session connection the launcher keeps for as long as it runs.

use gtk::gio;
use gtk::prelude::*;

const NAME: &str = "org.autark.Island1";
const PATH: &str = "/org/autark/Island";

/// Calls `Quiet` on the Island on `bus`.
fn call_quiet(bus: &gio::DBusConnection, on: bool) {
    bus.call(
        Some(NAME),
        PATH,
        NAME,
        "Quiet",
        Some(&(on,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        // Failures are not logged: with no bar running, or its Island off, there is nothing to hush.
        |_| {},
    );
}

/// Asks the Island to show nothing (`on`), or lets it show things again.
pub fn quiet(on: bool) {
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        call_quiet(&bus, on);
    }
}

#[cfg(test)]
mod tests {
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::*;

    /// A bus daemon of the test's own, stopped when dropped.
    struct Daemon(Child);

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// An Island that keeps what it was asked.
    struct Island(Arc<Mutex<Vec<bool>>>);

    #[zbus::interface(name = "org.autark.Island1")]
    impl Island {
        fn quiet(&self, on: bool) {
            self.0.lock().unwrap().push(on);
        }
    }

    #[test]
    fn the_island_is_asked_for_quiet_and_told_when_it_is_over() {
        let mut daemon = Daemon(
            Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon"),
        );
        let mut address = String::new();
        std::io::BufReader::new(daemon.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let _island = zbus::block_on(async {
            zbus::connection::Builder::address(address)
                .name(NAME)
                .serve_at(PATH, Island(asked.clone()))
                .build()
                .await
                .unwrap()
        });
        let launcher = gio::DBusConnection::for_address_sync(
            address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap();
        call_quiet(&launcher, true);
        call_quiet(&launcher, false);
        launcher.flush_sync(gio::Cancellable::NONE).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while asked.lock().unwrap().len() < 2 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*asked.lock().unwrap(), [true, false]);
    }
}
