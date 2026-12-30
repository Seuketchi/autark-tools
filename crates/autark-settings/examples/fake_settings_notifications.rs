//! A stand-in for the notification daemon on the fake laptop (`tests/look/settings.sh`), on its private session bus
//! only: `fake_settings_notifications --private-bus` has Focus off and three made-up notices waiting in the centre;
//! `focus` after it starts with Focus on. No banner is shown and nothing is kept.

#[allow(dead_code)]
#[path = "fake_settings_base.rs"]
mod base;

struct Notifications {
    focus: bool,
}

#[zbus::interface(name = "org.autark.Notifications1")]
impl Notifications {
    fn set_focus(&mut self, on: bool) {
        self.focus = on;
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn focus(&self) -> bool {
        self.focus
    }

    fn kept(&self) -> Vec<(String, String, String, String, i64)> {
        ["Viber", "Files", "Notes"]
            .map(|app| {
                (
                    app.to_owned(),
                    String::new(),
                    "Made up".to_owned(),
                    String::new(),
                    0,
                )
            })
            .to_vec()
    }
}

async fn serve(focus: bool) -> zbus::Result<()> {
    let _connection = zbus::connection::Builder::session()
        .serve_at("/org/autark/Notifications", Notifications { focus })
        .name("org.autark.Notifications1")
        .build()
        .await?;
    std::future::pending().await
}

fn main() {
    base::private_bus_only("fake_settings_notifications");
    let session = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    if !session.starts_with("unix:path=/tmp/") {
        eprintln!("fake_settings_notifications: refusing to run: not on the harness's session bus");
        std::process::exit(2);
    }
    let focus = std::env::args().any(|argument| argument == "focus");
    if let Err(error) = zbus::block_on(serve(focus)) {
        eprintln!("fake_settings_notifications: {error}");
        std::process::exit(1);
    }
}
