//! The laptop's lid and whether it runs on battery, from UPower on the system bus (logind doesn't announce
//! changes to `LidClosed`). Without UPower it counts as open and plugged in; without a lid, as open.

use futures_util::StreamExt;

#[zbus::proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower"
)]
trait UPower {
    #[zbus(property)]
    fn lid_is_closed(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn lid_is_present(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn on_battery(&self) -> zbus::Result<bool>;
}

pub enum Change {
    Lid(bool),
    OnBattery(bool),
}

/// Whether the laptop runs on battery now; not, without UPower.
pub async fn on_battery() -> bool {
    let read = async {
        let connection = zbus::Connection::system().await?;
        UPowerProxy::new(&connection).await?.on_battery().await
    };
    read.await.unwrap_or(false)
}

/// Sends whether the lid is shut and whether the laptop runs on battery, now and whenever either changes. Ends
/// quietly without UPower.
pub async fn watch(changes: async_channel::Sender<Change>) {
    let Ok(connection) = zbus::Connection::system().await else {
        return;
    };
    let Ok(upower) = UPowerProxy::new(&connection).await else {
        return;
    };
    let lid = async {
        if !upower.lid_is_present().await.unwrap_or(false) {
            return;
        }
        let mut stream = upower.receive_lid_is_closed_changed().await;
        if let Ok(closed) = upower.lid_is_closed().await {
            let _ = changes.send(Change::Lid(closed)).await;
        }
        while let Some(change) = stream.next().await {
            if let Ok(closed) = change.get().await
                && changes.send(Change::Lid(closed)).await.is_err()
            {
                return;
            }
        }
    };
    let power = async {
        let mut stream = upower.receive_on_battery_changed().await;
        if let Ok(on) = upower.on_battery().await {
            let _ = changes.send(Change::OnBattery(on)).await;
        }
        while let Some(change) = stream.next().await {
            if let Ok(on) = change.get().await
                && changes.send(Change::OnBattery(on)).await.is_err()
            {
                return;
            }
        }
    };
    futures_util::future::join(lid, power).await;
}
