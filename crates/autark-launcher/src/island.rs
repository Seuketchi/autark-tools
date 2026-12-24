//! Asking the bar's Island to close its card (`org.autark.Island1`), so that no open card shows round the launcher's
//! field, which takes the Island's place.

use gtk::glib;

const NAME: &str = "org.autark.Island1";
const PATH: &str = "/org/autark/Island";

/// Calls `Close` on the Island on `connection`'s bus.
async fn close(connection: &zbus::Connection) -> zbus::Result<()> {
    connection
        .call_method(Some(NAME), PATH, Some(NAME), "Close", &())
        .await
        .map(drop)
}

/// Closes the Island's card, if one is open.
pub fn close_card() {
    glib::spawn_future_local(async {
        // Failures are not logged: with no bar running, or its Island off, there is no card to close.
        if let Ok(connection) = zbus::Connection::session().await {
            let _ = close(&connection).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A bus daemon of the test's own, stopped when dropped.
    struct Daemon(Child);

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Island(Arc<AtomicUsize>);

    #[zbus::interface(name = "org.autark.Island1")]
    impl Island {
        fn close(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn opening_asks_the_island_to_close_its_card() {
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
        let asked = Arc::new(AtomicUsize::new(0));
        zbus::block_on(async {
            let caller = zbus::connection::Builder::address(address)
                .build()
                .await
                .unwrap();
            // With no Island on the bus the call fails, which the launcher ignores.
            assert!(close(&caller).await.is_err());
            let _island = zbus::connection::Builder::address(address)
                .name(NAME)
                .serve_at(PATH, Island(asked.clone()))
                .build()
                .await
                .unwrap();
            close(&caller).await.unwrap();
        });
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }
}
