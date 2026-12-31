//! `org.autark.Stats1` on the session bus. Clients call `Watch` and get `Updated` signals for as
//! long as they're connected; with nobody watching, nothing is read.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autark_common::stats::Snapshot;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

use crate::power::Helper;
use crate::sample::Sampler;

pub const PATH: &str = "/org/autark/Stats1";

/// A reading asked for by itself. When nobody else is `watched`, the graphics card is not kept hold of.
pub fn one_reading(sampler: &mut Sampler, watts: Option<f64>, watched: bool) -> Snapshot {
    let snapshot = sampler.sample(watts);
    if !watched {
        sampler.let_go();
    }
    snapshot
}

/// Watchers by unique bus name, with the interval each asked for in milliseconds.
pub type Watchers = Arc<Mutex<HashMap<String, u32>>>;

pub struct Stats {
    pub watchers: Watchers,
    pub sampler: Arc<Mutex<Sampler>>,
    pub latest: Arc<Mutex<String>>,
    pub helper: Arc<Helper>,
    /// Wakes the polling loop when watchers change.
    pub wake: async_channel::Sender<()>,
}

#[zbus::interface(name = "org.autark.Stats1")]
impl Stats {
    /// Starts `Updated` signals every `interval_ms` (500 to 60000) until `Unwatch` or until the
    /// caller leaves the bus. With several watchers the shortest interval wins.
    async fn watch(
        &self,
        #[zbus(header)] header: Header<'_>,
        interval_ms: u32,
    ) -> zbus::fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| zbus::fdo::Error::Failed("no sender".to_owned()))?;
        self.watchers
            .lock()
            .unwrap()
            .insert(sender.to_string(), interval_ms.clamp(500, 60_000));
        let _ = self.wake.try_send(());
        Ok(())
    }

    async fn unwatch(&self, #[zbus(header)] header: Header<'_>) {
        if let Some(sender) = header.sender() {
            self.watchers.lock().unwrap().remove(sender.as_str());
            let _ = self.wake.try_send(());
        }
    }

    /// One reading now, as JSON (see `autark_common::stats::Snapshot`). Rates are averages
    /// since the previous reading, so calling this once a minute gives minute averages. Rates
    /// need two readings, so without one in the last five minutes this takes a third of a second.
    async fn snapshot(&self) -> String {
        let age = self.sampler.lock().unwrap().age();
        if age.is_some_and(|age| age < Duration::from_secs(2)) {
            return self.latest.lock().unwrap().clone();
        }
        if age.is_none_or(|age| age > Duration::from_secs(300)) {
            let sampler = self.sampler.clone();
            blocking::unblock(move || sampler.lock().unwrap().sample(None)).await;
            async_io::Timer::after(Duration::from_millis(330)).await;
        }
        let watts = self.helper.watts().await;
        let sampler = self.sampler.clone();
        let watched = !self.watchers.lock().unwrap().is_empty();
        let snapshot =
            blocking::unblock(move || one_reading(&mut sampler.lock().unwrap(), watts, watched))
                .await;
        let json = serde_json::to_string(&snapshot).unwrap_or_default();
        *self.latest.lock().unwrap() = json.clone();
        json
    }

    #[zbus(signal)]
    pub async fn updated(emitter: &SignalEmitter<'_>, snapshot: &str) -> zbus::Result<()>;

    /// The memory pressure level changed: `level` is `normal`, `warning` or `high`, and the two numbers are the
    /// share of the last ten seconds some, and all, tasks were stalled waiting for memory, in percent. Nothing is
    /// closed because of it; at `high` the user gets a notice offering Force Quit.
    #[zbus(signal)]
    pub async fn pressure(
        emitter: &SignalEmitter<'_>,
        level: &str,
        some_avg10: f64,
        full_avg10: f64,
    ) -> zbus::Result<()>;

    /// A filesystem's free space crossed a line: `tier` is `ok`, `low` (10 % free or less) or `critical` (5 % or
    /// less). `mount` is the first of `/`, `/home` and `/var` on that filesystem. Sent on each change, with hysteresis,
    /// so it does not flap; low and critical also get a notice.
    #[zbus(signal)]
    pub async fn space(emitter: &SignalEmitter<'_>, mount: &str, tier: &str) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
pub trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, zbus::Variant<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: &str) -> zbus::Result<()>;
}

/// What a notice's button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    ForceQuit,
    /// Free up space on this mount.
    FreeUp(String),
    /// Open Activity on the cause, for an alert about the processor.
    OpenMonitor,
}

impl Action {
    /// The action key the notice was sent with.
    pub fn key(&self) -> &'static str {
        match self {
            Action::ForceQuit => FORCE_QUIT,
            Action::FreeUp(_) => FREE_UP,
            Action::OpenMonitor => OPEN_MONITOR,
        }
    }

    /// The program to run, in a scope of its own like any app.
    pub fn command(&self) -> Vec<String> {
        match self {
            Action::ForceQuit => FORCE_QUIT_COMMAND.map(String::from).to_vec(),
            // The picker window of autark-reclaim (M4-10): AUTO ticked, ASK never deleted without a confirm.
            Action::FreeUp(mount) => ["autark-launch", "--", "autark-reclaim", "--pick", mount]
                .map(String::from)
                .to_vec(),
            Action::OpenMonitor => ["autark-launch", "--", "autark-monitor", "--cause"]
                .map(String::from)
                .to_vec(),
        }
    }
}

/// The notices that have a button, by id.
pub type Actions = std::sync::Arc<std::sync::Mutex<HashMap<u32, Action>>>;

/// The action to run for a button press: the one the notice with this id was sent with, if `key` is its button.
pub fn pressed(actions: &Actions, id: u32, key: &str) -> Option<Action> {
    actions
        .lock()
        .unwrap()
        .get(&id)
        .filter(|action| action.key() == key)
        .cloned()
}

/// The action key of the notice's one button.
pub const FORCE_QUIT: &str = "force-quit";
/// The action key of the free-space notice's button.
pub const FREE_UP: &str = "free-up";
/// The action key of an alert's button that opens the monitor.
pub const OPEN_MONITOR: &str = "open-monitor";
/// The one button of an alert: its action key and its words.
const ALERT_ACTIONS: [&str; 2] = [OPEN_MONITOR, "Open Activity"];
/// What the button runs: Force Quit, in a scope of its own like any app.
pub const FORCE_QUIT_COMMAND: [&str; 4] = ["autark-launch", "--", "autark-monitor", "--force-quit"];

/// The notice for high memory pressure. It only offers Force Quit; closing anything is the user's call.
pub struct Notice {
    pub summary: &'static str,
    pub body: &'static str,
    pub actions: [&'static str; 2],
}

pub const NOTICE: Notice = Notice {
    summary: "Memory is running low",
    body: "Apps are slowing down. Autark won't close anything by itself; you can choose an app to force quit.",
    actions: [FORCE_QUIT, "Force quit…"],
};

/// What a change of memory pressure does to [`NOTICE`]: ask (again), close the one shown now that the level is normal,
/// or leave it as it is.
#[derive(Debug, PartialEq, Eq)]
pub enum NoticeStep {
    Ask,
    Close(u32),
    Leave,
}

/// The step for a change to `level` that `ask`s or not, with the notice `shown` (0: none).
pub fn notice_step(level: crate::psi::Level, ask: bool, shown: u32) -> NoticeStep {
    if ask {
        NoticeStep::Ask
    } else if level == crate::psi::Level::Normal && shown != 0 {
        NoticeStep::Close(shown)
    } else {
        NoticeStep::Leave
    }
}

/// Sends [`NOTICE`], replacing the one before it, and returns its id.
pub async fn ask(connection: &zbus::Connection, replaces: u32) -> zbus::Result<u32> {
    let mut hints = HashMap::new();
    hints.insert("urgency", zbus::Variant::from(2u8));
    hints.insert("desktop-entry", zbus::Variant::from("autark-monitor"));
    NotificationsProxy::new(connection)
        .await?
        .notify(
            "Autark",
            replaces,
            "autark-monitor",
            NOTICE.summary,
            NOTICE.body,
            &NOTICE.actions,
            hints,
            -1,
        )
        .await
}

/// The words of a free-space notice for `mount` with `free_percent` left: summary, body.
pub fn space_text(mount: &str, free_percent: f64, urgent: bool) -> (String, String) {
    let place = if mount == "/" {
        "The disk".to_owned()
    } else {
        format!("The disk with {mount}")
    };
    let summary = if urgent {
        format!("{place} is almost full")
    } else {
        format!("{place} is running low on space")
    };
    let body = format!(
        "{free_percent:.0}% is free. Nothing is deleted for you; you choose what to remove."
    );
    (summary, body)
}

/// Sends the free-space notice, replacing the one before it for this filesystem (`replaces`, 0 for none), with a "Free
/// up space" button. Urgent for a critical tier. Returns its id.
pub async fn notify_space(
    connection: &zbus::Connection,
    mount: &str,
    free_percent: f64,
    urgent: bool,
    replaces: u32,
) -> zbus::Result<u32> {
    let (summary, body) = space_text(mount, free_percent, urgent);
    let mut hints = HashMap::new();
    hints.insert(
        "urgency",
        zbus::Variant::from(if urgent { 2u8 } else { 1u8 }),
    );
    hints.insert("desktop-entry", zbus::Variant::from("autark-reclaim"));
    NotificationsProxy::new(connection)
        .await?
        .notify(
            "Autark",
            replaces,
            "drive-harddisk",
            &summary,
            &body,
            &[FREE_UP, "Free up space"],
            hints,
            -1,
        )
        .await
}

/// Sends an alert from [`crate::alerts`] (`replaces` is the notice of the same kind still up, or 0) and returns its id.
/// The button opens the monitor.
pub async fn notify_alert(
    connection: &zbus::Connection,
    alert: &crate::alerts::Text,
    replaces: u32,
) -> zbus::Result<u32> {
    let mut hints = HashMap::new();
    hints.insert("urgency", zbus::Variant::from(alert.urgency));
    hints.insert("desktop-entry", zbus::Variant::from("autark-monitor"));
    NotificationsProxy::new(connection)
        .await?
        .notify(
            "Autark",
            replaces,
            alert.icon,
            &alert.summary,
            &alert.body,
            &ALERT_ACTIONS,
            hints,
            -1,
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_notice_closes_when_the_level_is_normal_again() {
        use crate::psi::Level;
        assert_eq!(notice_step(Level::High, true, 0), NoticeStep::Ask);
        assert_eq!(notice_step(Level::Warning, false, 7), NoticeStep::Leave);
        assert_eq!(notice_step(Level::Normal, false, 7), NoticeStep::Close(7));
        assert_eq!(notice_step(Level::Normal, false, 0), NoticeStep::Leave);
    }

    #[test]
    fn free_up_space_opens_the_reclaim_picker_on_the_mount() {
        assert_eq!(
            Action::FreeUp("/home".into()).command(),
            ["autark-launch", "--", "autark-reclaim", "--pick", "/home"]
        );
        assert_eq!(
            Action::ForceQuit.command()[2..],
            ["autark-monitor", "--force-quit"]
        );
    }

    #[test]
    fn a_button_runs_only_the_action_of_its_own_notice() {
        let actions = Actions::default();
        actions
            .lock()
            .unwrap()
            .insert(7, Action::FreeUp("/".into()));
        actions.lock().unwrap().insert(8, Action::ForceQuit);
        assert_eq!(
            pressed(&actions, 7, FREE_UP),
            Some(Action::FreeUp("/".into()))
        );
        assert_eq!(pressed(&actions, 7, FORCE_QUIT), None);
        assert_eq!(pressed(&actions, 8, FORCE_QUIT), Some(Action::ForceQuit));
        assert_eq!(pressed(&actions, 9, FREE_UP), None);
    }

    #[test]
    fn the_space_notice_says_how_much_and_that_nothing_is_deleted() {
        let (summary, body) = space_text("/", 9.4, false);
        assert_eq!(summary, "The disk is running low on space");
        assert!(body.starts_with("9% is free."));
        let (summary, _) = space_text("/home", 3.0, true);
        assert_eq!(summary, "The disk with /home is almost full");
    }

    #[test]
    fn an_alert_button_opens_the_monitor_and_only_for_its_own_notice() {
        assert_eq!(Action::OpenMonitor.key(), OPEN_MONITOR);
        assert_eq!(
            Action::OpenMonitor.command(),
            ["autark-launch", "--", "autark-monitor", "--cause"]
        );
        assert_eq!(ALERT_ACTIONS, [OPEN_MONITOR, "Open Activity"]);
        let actions = Actions::default();
        actions.lock().unwrap().insert(3, Action::OpenMonitor);
        assert_eq!(
            pressed(&actions, 3, OPEN_MONITOR),
            Some(Action::OpenMonitor)
        );
        assert_eq!(pressed(&actions, 3, FORCE_QUIT), None);
    }

    #[test]
    fn the_notice_offers_force_quit_and_nothing_else() {
        assert_eq!(NOTICE.actions[0], FORCE_QUIT);
        assert_eq!(NOTICE.actions[1], "Force quit…");
        assert_eq!(FORCE_QUIT_COMMAND[2..], ["autark-monitor", "--force-quit"]);
    }
}
