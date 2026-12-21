//! Whether the Island is there to show a banner, and what notifyd does about it.
//!
//! With `org.autark.Island1` owned on the session bus, a banner is the Island's: notifyd says so with the `Banner` signal of
//! `org.autark.Notifications1` and draws nothing in the corner. With no owner (the bar is off, or its Island is) notifyd
//! draws its own banner as it always has. The owner is watched with `NameOwnerChanged`, so nothing polls.

use std::time::Duration;

use futures_util::StreamExt;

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
