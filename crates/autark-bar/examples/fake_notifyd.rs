//! A stand-in for `autark-notifyd`'s `org.autark.Notifications1` for the Island's Notifications page: it keeps a few
//! notifications (`fake_notifyd --private-bus`, or `... empty` for none, and `... focus` with Focus on) and serves `KeptItems`, `Dismiss`, `Clear` and
//! `Open`, with `KeptChanged` after a change. Open only prints what it was asked, and dismisses, as the daemon does. It
//! refuses the live session's bus, where the real daemon owns the name. `banner` makes it hand the Island one banner a
//! few seconds after it starts (with Reply and Archive buttons), and `banners` three of them close together (the
//! Island shows one with "+2"); Invoke prints the action it was asked for.

#![allow(clippy::too_many_arguments)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use zbus::object_server::SignalEmitter;

#[path = "fake/guard.rs"]
mod guard;

type Item = (u32, String, String, String, String, i64);

struct Control {
    kept: Mutex<Vec<Item>>,
    /// Focus (do not disturb), for the Control Center's tile.
    focus: AtomicBool,
}

#[zbus::interface(name = "org.autark.Notifications1")]
impl Control {
    /// Focus on or off, as the daemon's centre does.
    fn set_focus(&self, on: bool) {
        self.focus.store(on, Ordering::Relaxed);
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn focus(&self) -> bool {
        self.focus.load(Ordering::Relaxed)
    }

    fn kept_items(&self) -> Vec<Item> {
        self.kept.lock().unwrap().clone()
    }

    async fn dismiss(&self, id: u32, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.kept.lock().unwrap().retain(|item| item.0 != id);
        let _ = Self::kept_changed(&emitter).await;
    }

    async fn clear(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.kept.lock().unwrap().clear();
        let _ = Self::kept_changed(&emitter).await;
    }

    async fn open(&self, id: u32, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        eprintln!("fake_notifyd: open {id}");
        self.kept.lock().unwrap().retain(|item| item.0 != id);
        let _ = Self::kept_changed(&emitter).await;
    }

    fn invoke(&self, id: u32, action: String) {
        eprintln!("fake_notifyd: invoke {id} {action}");
    }

    #[zbus(signal)]
    async fn kept_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn banner(
        emitter: &SignalEmitter<'_>,
        id: u32,
        app: &str,
        icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<(String, String)>,
        urgency: u8,
        timeout_ms: u32,
        transient: bool,
    ) -> zbus::Result<()>;
}

fn main() {
    let args = guard::private_bus_only("fake_notifyd", "org.autark.Notifications1");
    let empty = args.iter().any(|a| a == "empty");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let item = |id: u32, app: &str, icon: &str, summary: &str, body: &str, ago: i64| -> Item {
        (
            id,
            app.into(),
            icon.into(),
            summary.into(),
            body.into(),
            now - ago,
        )
    };
    let kept = if empty {
        Vec::new()
    } else {
        vec![
            item(
                5,
                "Mail",
                "lucide-mail-symbolic",
                "Ada Lovelace",
                "Notes on the Analytical Engine: the <b>draft</b> is attached.",
                30,
            ),
            item(
                4,
                "Clock",
                "",
                "Timer finished",
                "The 25 minute focus session is over. Take a short break.",
                600,
            ),
            item(
                3,
                "Backups",
                "",
                "Backup finished",
                "The nightly backup copied 1,284 files to the external drive and checked each one against its copy, with nothing missing or changed.",
                5_400,
            ),
            item(
                2,
                "Files",
                "lucide-folder-symbolic",
                "Copy finished",
                "",
                90_000,
            ),
        ]
    };
    let banners = if args.iter().any(|a| a == "banners") {
        3
    } else {
        u32::from(args.iter().any(|a| a == "banner"))
    };
    let served = gtk::glib::MainContext::default().block_on(async move {
        let connection = zbus::connection::Builder::session()
            .name("org.autark.Notifications1")
            .serve_at(
                "/org/autark/Notifications",
                Control {
                    kept: Mutex::new(kept),
                    focus: AtomicBool::new(args.iter().any(|a| a == "focus")),
                },
            )
            .build()
            .await?;
        if banners > 0 {
            // The bar listens from the moment it is up; a banner sent before is lost.
            gtk::glib::timeout_future_seconds(5).await;
            let emitter = SignalEmitter::new(&connection, "/org/autark/Notifications")?;
            let actions = vec![
                ("reply".to_owned(), "Reply".to_owned()),
                ("archive".to_owned(), "Archive".to_owned()),
            ];
            for n in 0..banners {
                let (app, icon, summary, body, actions) = match n {
                    0 => (
                        "Mail",
                        "lucide-mail-symbolic",
                        "Ada Lovelace",
                        "Notes on the Analytical Engine: the draft is attached, with the table of Bernoulli numbers and my questions on page three.",
                        actions.clone(),
                    ),
                    1 => ("Clock", "lucide-clock-symbolic", "Timer finished", "The 25 minute focus session is over.", Vec::new()),
                    _ => ("Files", "lucide-folder-symbolic", "Copy finished", "", Vec::new()),
                };
                Control::banner(&emitter, 10 + n, app, icon, summary, body, actions, 1, 0, false).await?;
            }
        }
        std::future::pending::<()>().await;
        zbus::Result::Ok(())
    });
    if let Err(error) = served {
        eprintln!("fake_notifyd: {error}");
        std::process::exit(1);
    }
}
