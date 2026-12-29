//! Stand-ins for the Keyboard page on the fake laptop (`tests/look/settings.sh`), on its private system bus only:
//! logind takes a LED's brightness and changes nothing, and the light's controller is an empty file in the sandbox's
//! own /dev, which takes no report.

#[allow(dead_code)]
#[path = "fake_settings_base.rs"]
mod base;

struct Session;

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    fn set_brightness(&self, subsystem: &str, name: &str, value: u32) {
        eprintln!("fake_settings_keyboard: not setting {subsystem} {name} to {value}");
    }
}

async fn serve() -> zbus::Result<()> {
    let _connection = zbus::connection::Builder::system()
        .serve_at("/org/freedesktop/login1/session/auto", Session)
        .name("org.freedesktop.login1")
        .build()
        .await?;
    std::future::pending().await
}

fn main() {
    base::private_bus_only("fake_settings_keyboard");
    // Only the sandbox's /dev can be written by this user.
    if let Err(error) = std::fs::write("/dev/hidraw0", "") {
        eprintln!("fake_settings_keyboard: {error}");
    }
    if let Err(error) = zbus::block_on(serve()) {
        eprintln!("fake_settings_keyboard: {error}");
        std::process::exit(1);
    }
}
