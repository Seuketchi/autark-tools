//! The notifications button: `Toggle` on autark-notifyd, which opens the Island's Notifications page, or closes it. Hidden
//! while notifyd isn't running or the Island is off: then there is no page.

use futures_util::StreamExt;
use gtk::cairo::LineCap;
use gtk::glib;
use gtk::prelude::*;

use crate::shared::Shared;
use crate::speak;

const SERVICE: &str = "org.autark.Notifications1";

#[zbus::proxy(
    interface = "org.autark.Notifications1",
    default_service = "org.autark.Notifications1",
    default_path = "/org/autark/Notifications"
)]
trait Control {
    fn toggle(&self) -> zbus::Result<()>;
}

/// Whether the button has somewhere to go, watched once for every bar.
pub fn source() -> Shared<bool> {
    let shared = Shared::new(false);
    glib::spawn_future_local({
        let shared = shared.clone();
        async move {
            let watched = async {
                let connection = zbus::Connection::session().await?;
                watch(&connection, |on| shared.set(on)).await
            };
            if let Err(err) = watched.await {
                eprintln!("notifications: {err}");
            }
            shared.set(false);
        }
    });
    shared
}

const ISLAND: &str = crate::island::bus::NAME;

/// Says whether there is a Notifications page to open, now and each time that changes: notifyd runs and the Island is
/// on.
async fn watch(connection: &zbus::Connection, changed: impl Fn(bool)) -> zbus::Result<()> {
    let bus = zbus::fdo::DBusProxy::new(connection).await?;
    // Listen first and ask after, so a change in between is not lost.
    let mut changes = bus.receive_name_owner_changed().await?;
    let names = [SERVICE, ISLAND];
    let mut owned = [false; 2];
    for (owned, name) in owned.iter_mut().zip(names) {
        *owned = bus.name_has_owner(name.try_into()?).await?;
    }
    changed(owned == [true; 2]);
    while let Some(change) = changes.next().await {
        let args = change.args()?;
        if let Some(at) = names.iter().position(|name| args.name.as_str() == *name) {
            owned[at] = args.new_owner.is_some();
            changed(owned == [true; 2]);
        }
    }
    Ok(())
}

pub fn view(source: &Shared<bool>) -> gtk::Button {
    let icon = gtk::DrawingArea::builder()
        .content_width(16)
        .content_height(16)
        .valign(gtk::Align::Center)
        .build();
    // The design's icon: a rounded panel with its right-hand column marked off.
    icon.set_draw_func(|area, cr, width, height| {
        let scale = f64::from(width.min(height)) / 24.0;
        cr.scale(scale, scale);
        cr.set_source_color(&area.color());
        cr.set_line_width(2.0);
        cr.set_line_cap(LineCap::Round);
        rounded_rect(cr, 3.0, 4.0, 18.0, 16.0, 3.0);
        cr.move_to(14.0, 4.0);
        cr.line_to(14.0, 20.0);
        let _ = cr.stroke();
    });
    let button = gtk::Button::builder()
        .child(&icon)
        .tooltip_text("Notifications")
        .build();
    button.add_css_class("item");
    button.add_css_class("icon");
    speak::name(&button, "Notifications");
    button.connect_clicked(|_| {
        glib::spawn_future_local(async {
            let toggle = async {
                ControlProxy::new(&zbus::Connection::session().await?)
                    .await?
                    .toggle()
                    .await
            };
            if let Err(err) = toggle.await {
                eprintln!("notifications: opening the page: {err}");
            }
        });
    });
    source.watch(&button, |button, on| button.set_visible(*on));
    button
}

fn rounded_rect(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bus daemon of the test's own, stopped when dropped, and its address.
    struct Bus(std::process::Child, String);

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn private_bus() -> Bus {
        use std::io::BufRead;

        let mut child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Bus(child, address.trim().to_owned())
    }

    /// What is said next, or a failure if nothing is.
    fn next(heard: &async_channel::Receiver<bool>) -> bool {
        for _ in 0..500 {
            if let Ok(said) = heard.try_recv() {
                return said;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("nothing said in ten seconds");
    }

    #[test]
    fn the_button_is_there_only_while_notifyd_runs_and_the_island_is_on() {
        let bus = private_bus();
        let (said, heard) = async_channel::unbounded();
        let address = bus.1.clone();
        std::thread::spawn(move || {
            zbus::block_on(async {
                let connection = zbus::connection::Builder::address(address.as_str())
                    .build()
                    .await?;
                watch(&connection, move |on| {
                    let _ = said.send_blocking(on);
                })
                .await
            })
        });
        let owner =
            || zbus::block_on(zbus::connection::Builder::address(bus.1.as_str()).build()).unwrap();
        let (notifyd, island) = (owner(), owner());
        assert!(!next(&heard), "neither is there");
        zbus::block_on(notifyd.request_name(SERVICE)).unwrap();
        assert!(!next(&heard), "the Island is off");
        zbus::block_on(island.request_name(ISLAND)).unwrap();
        assert!(next(&heard));
        zbus::block_on(island.release_name(ISLAND)).unwrap();
        assert!(!next(&heard), "the Island was turned off");
        zbus::block_on(island.request_name(ISLAND)).unwrap();
        assert!(next(&heard));
        zbus::block_on(notifyd.release_name(SERVICE)).unwrap();
        assert!(!next(&heard), "notifyd has gone");
    }
}
