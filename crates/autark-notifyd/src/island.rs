//! Whether the Island is there to show a banner, and what notifyd does about it.
//!
//! With `org.autark.Island1` owned on the session bus, a banner is the Island's: notifyd says so with the `Banner` signal of
//! `org.autark.Notifications1` and draws nothing in the corner. With no owner (the bar is off, or its Island is) notifyd
//! draws its own banner as it always has. The owner is watched with `NameOwnerChanged`, so nothing polls.

use std::time::Duration;

use futures_util::StreamExt;
use zbus::object_server::SignalEmitter;

use crate::server::{self, Notification};

/// The bus name the Island serves (`autark-bar`, `island/bus.rs`).
pub const NAME: &str = "org.autark.Island1";

/// Where a banner is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// In the Island, by the `Banner` signal.
    Island,
    /// In the corner, by notifyd itself.
    Corner,
}

impl Delivery {
    pub fn of(island_present: bool) -> Delivery {
        if island_present {
            Delivery::Island
        } else {
            Delivery::Corner
        }
    }
}

/// How long a banner stays: `None` until it is dismissed (the sender asked for no expiry, or it is critical), else what the
/// sender asked for, else `default_seconds`.
pub fn banner_timeout(notification: &Notification, default_seconds: u32) -> Option<Duration> {
    if notification.timeout == 0 || notification.urgency == server::CRITICAL {
        return None;
    }
    Some(Duration::from_millis(if notification.timeout > 0 {
        notification.timeout as u64
    } else {
        u64::from(default_seconds) * 1000
    }))
}

/// Hands `notification`'s banner to the Island, to stay for `timeout` (`None`: until it is dismissed).
pub async fn send_banner(
    connection: &zbus::Connection,
    notification: &Notification,
    timeout: Option<Duration>,
) {
    let n = notification;
    if let Ok(emitter) = SignalEmitter::new(connection, server::CONTROL_PATH) {
        let _ = server::Control::banner(
            &emitter,
            n.id,
            &n.app_name,
            &n.icon,
            &n.summary,
            &n.body,
            n.actions.clone(),
            n.urgency,
            timeout.map_or(0, |t| t.as_millis().clamp(1, u128::from(u32::MAX)) as u32),
            n.transient,
        )
        .await;
    }
}

/// What `Toggle` does, the bar's button and the shortcut: the Island opens on its Notifications page, and closes it when
/// that page is showing. With no Island there is no page, and nothing happens.
pub async fn toggle(connection: &zbus::Connection, present: bool) -> zbus::Result<()> {
    if present {
        connection
            .call_method(
                Some(NAME),
                "/org/autark/Island",
                Some(NAME),
                "Open",
                &("notifications",),
            )
            .await?;
    }
    Ok(())
}

/// Reports whether the Island has an owner now and each time that changes, until the connection ends.
pub async fn watch(connection: zbus::Connection, changed: impl Fn(bool)) -> zbus::Result<()> {
    let bus = zbus::fdo::DBusProxy::new(&connection).await?;
    // Listen first and ask after, so a change in between is not lost.
    let mut changes = bus
        .receive_name_owner_changed_with_args(&[(0, NAME)])
        .await?;
    let name = zbus::names::BusName::try_from(NAME)?;
    changed(bus.name_has_owner(name).await?);
    while let Some(change) = changes.next().await {
        changed(change.args()?.new_owner().is_some());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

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

    /// The Island's `Open`, saying which pages were asked for.
    struct Island(async_channel::Sender<String>);

    #[zbus::interface(name = "org.autark.Island1")]
    impl Island {
        async fn open(&self, page: &str) {
            let _ = self.0.send(page.to_owned()).await;
        }
    }

    #[test]
    fn toggle_opens_the_islands_notifications_page_and_does_nothing_with_no_island() {
        let bus = private_bus();
        let (pages, opened) = async_channel::unbounded();
        zbus::block_on(async {
            let _island = zbus::connection::Builder::address(bus.1.as_str())
                .name(NAME)
                .serve_at("/org/autark/Island", Island(pages))
                .build()
                .await
                .unwrap();
            let daemon = zbus::connection::Builder::address(bus.1.as_str())
                .build()
                .await
                .unwrap();
            toggle(&daemon, false).await.unwrap();
            assert!(opened.is_empty(), "with no Island there is no page");
            toggle(&daemon, true).await.unwrap();
        });
        assert_eq!(opened.try_recv().as_deref(), Ok("notifications"));
        assert!(opened.is_empty());
    }

    fn note(timeout: i32, urgency: u8) -> Notification {
        Notification {
            id: 1,
            app_name: "Clock".into(),
            icon: String::new(),
            summary: "Timer".into(),
            body: String::new(),
            actions: Vec::new(),
            urgency,
            timeout,
            transient: false,
            silent: false,
            quiet: false,
            opens: Vec::new(),
            resident: false,
            received: SystemTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn the_banner_signal_says_when_a_notification_is_not_kept() {
        type Banner = (
            u32,
            String,
            String,
            String,
            String,
            Vec<(String, String)>,
            u8,
            u32,
            bool,
        );
        let bus = private_bus();
        zbus::block_on(async {
            let island = zbus::connection::Builder::address(bus.1.as_str())
                .build()
                .await
                .unwrap();
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .member("Banner")
                .build()
                .unwrap();
            let mut heard = zbus::MessageStream::for_match_rule(rule, &island, None)
                .await
                .unwrap();
            let daemon = zbus::connection::Builder::address(bus.1.as_str())
                .build()
                .await
                .unwrap();
            for transient in [false, true] {
                let notification = Notification {
                    transient,
                    ..note(-1, 1)
                };
                send_banner(&daemon, &notification, None).await;
                let signal = heard.next().await.unwrap().unwrap();
                let banner: Banner = signal.body().deserialize().expect("with the flag");
                assert_eq!(banner.8, transient);
            }
        });
    }

    #[test]
    fn a_banner_is_the_islands_while_it_has_an_owner_and_the_corners_when_it_has_none() {
        assert_eq!(Delivery::of(true), Delivery::Island);
        assert_eq!(Delivery::of(false), Delivery::Corner);
    }

    #[test]
    fn a_banner_stays_as_long_as_the_sender_said_else_the_default_and_a_critical_one_until_it_is_dismissed()
     {
        assert_eq!(
            banner_timeout(&note(-1, 1), 5),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            banner_timeout(&note(2500, 1), 5),
            Some(Duration::from_millis(2500))
        );
        assert_eq!(banner_timeout(&note(0, 1), 5), None);
        assert_eq!(banner_timeout(&note(2500, server::CRITICAL), 5), None);
        assert_eq!(banner_timeout(&note(-1, server::CRITICAL), 5), None);
    }
}
