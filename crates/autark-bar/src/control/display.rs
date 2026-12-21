//! The screen's brightness: read from sysfs when the panel opens, set through logind's `Session.SetBrightness`, which
//! lets the person at the keyboard change it without root (the same call `autark-brightness` and Settings make).

use std::cell::RefCell;

use autark_common::backlight::Backlight;
use gtk::glib;

thread_local!(static SYSTEM: RefCell<Option<zbus::Connection>> = const { RefCell::new(None) });

/// The system bus, connected once.
pub async fn system() -> zbus::Result<zbus::Connection> {
    if let Some(connection) = SYSTEM.with(|cached| cached.borrow().clone()) {
        return Ok(connection);
    }
    let connection = zbus::Connection::system().await?;
    SYSTEM.with(|cached| *cached.borrow_mut() = Some(connection.clone()));
    Ok(connection)
}

/// Sets the backlight to `percent` without waiting, and says on stderr what went wrong.
pub fn set(backlight: &Backlight, percent: f64) {
    let name = backlight.name.clone();
    let value = backlight.value(percent);
    glib::spawn_future_local(async move {
        let call = async {
            system()
                .await?
                .call_method(
                    Some("org.freedesktop.login1"),
                    "/org/freedesktop/login1/session/auto",
                    Some("org.freedesktop.login1.Session"),
                    "SetBrightness",
                    &("backlight", name.as_str(), value),
                )
                .await
                .map(drop)
        };
        if let Err(err) = call.await {
            eprintln!("control: brightness: {err}");
        }
    });
}
