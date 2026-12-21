//! Do Not Disturb is the notification daemon's Focus: `org.autark.Notifications1` has it as a property and a setter.
//! Read when the panel opens; the daemon says nothing when it changes, so it is not watched.

#[zbus::proxy(
    interface = "org.autark.Notifications1",
    default_service = "org.autark.Notifications1",
    default_path = "/org/autark/Notifications"
)]
trait Notifications {
    fn set_focus(&self, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn focus(&self) -> zbus::Result<bool>;
}

/// Whether Focus is on; off when the daemon isn't there.
pub async fn read(connection: &zbus::Connection) -> bool {
    match NotificationsProxy::new(connection).await {
        Ok(proxy) => proxy.focus().await.unwrap_or(false),
        Err(_) => false,
    }
}

pub async fn set(connection: &zbus::Connection, on: bool) -> zbus::Result<()> {
    NotificationsProxy::new(connection)
        .await?
        .set_focus(on)
        .await
}
