//! The `org.freedesktop.Notifications` service apps send to, and `org.autark.Notifications1`,
//! which the bar, the Island and the lock screen use: the kept notifications, and what to do with them.
//! Methods run on zbus's thread and hand events to GTK.

#![allow(clippy::too_many_arguments)] // the Banner signal carries the whole notification

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use async_channel::Sender;
use zbus::OwnedVariant;
use zbus::object_server::SignalEmitter;

pub const PATH: &str = "/org/freedesktop/Notifications";
pub const CONTROL_PATH: &str = "/org/autark/Notifications";

/// The spec's reasons for `NotificationClosed`.
pub const EXPIRED: u32 = 1;
pub const DISMISSED: u32 = 2;
pub const CLOSED_BY_APP: u32 = 3;

pub const LOW: u8 = 0;
pub const CRITICAL: u8 = 2;

#[derive(Clone)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    /// An icon name or a file path.
    pub icon: String,
    pub summary: String,
    pub body: String,
    /// Pairs of action key and label; the key "default" is invoked by clicking the notification.
    pub actions: Vec<(String, String)>,
    pub urgency: u8,
    /// In milliseconds: -1 leaves it to us, 0 never expires.
    pub timeout: i32,
    /// Shown as a banner only, never kept.
    pub transient: bool,
    /// The sender plays its own sound, or wants none.
    pub silent: bool,
    /// Kept without a banner or a chime: Autark's own `x-autark-quiet` hint, for results that
    /// aren't urgent.
    pub quiet: bool,
    /// What to open for an action key, as URIs: the `x-autark-open` hint (`a{ss}`), so the buttons work after
    /// the sender has gone.
    pub opens: Vec<(String, String)>,
    /// The spec's `resident` hint: pressing one of its buttons leaves it where it is. Without it a button dismisses it.
    pub resident: bool,
    pub received: SystemTime,
}

pub enum Event {
    Notify(Notification),
    Close(u32),
    Toggle,
    EditWidgets,
    Focus(bool),
    /// From `Control`: the user dismissed this kept notification (in the Island, say).
    Dismiss(u32),
    /// From `Control`: dismiss every kept notification.
    Clear,
    /// From `Control`: open this one, as clicking its card does.
    Open(u32),
    /// From `Control`: run this action of it, as its button does.
    Invoke(u32, String),
}

pub struct Server {
    next_id: AtomicU32,
    events: Sender<Event>,
}

impl Notification {
    /// The notification as `KeptItems` gives it: its id, the sender's name and icon, the words, and when it came.
    pub fn item(&self) -> KeptItem {
        let received = self
            .received
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64);
        (
            self.id,
            self.app_name.clone(),
            self.icon.clone(),
            self.summary.clone(),
            self.body.clone(),
            received,
        )
    }

    /// The action key that opening the notification runs: `default` when it has one (as an action or as an
    /// `x-autark-open` entry), else the first `x-autark-open` entry's key. `None` when there is nothing to run.
    pub fn open_key(&self) -> Option<&str> {
        let default = "default";
        if self.actions.iter().any(|(key, _)| key == default)
            || self.opens.iter().any(|(key, _)| key == default)
        {
            return Some(default);
        }
        self.opens.first().map(|(key, _)| key.as_str())
    }
}

/// The ids of `kept`, for clearing them.
pub fn ids(kept: &[Notification]) -> Vec<u32> {
    kept.iter().map(|kept| kept.id).collect()
}

/// How many notifications are kept; past it the oldest go.
pub const MAX_KEPT: usize = 100;

/// Drops the oldest of `kept` (newest first) past `max`, and returns their ids.
pub fn trim(kept: &mut Vec<Notification>, max: usize) -> Vec<u32> {
    if kept.len() <= max {
        return Vec::new();
    }
    ids(&kept.split_off(max))
}

/// Whether pressing a button of `notification` (not clicking the card) dismisses it: yes, unless it is `resident`.
pub fn dismissed_by_button(notification: &Notification) -> bool {
    !notification.resident
}

/// A picture sent as data (the spec's `image-data` hint, `(iiibiiay)`): width, height, bytes per row, whether there is
/// an alpha channel, bits per sample, channels, and the pixels.
pub type ImageData = (i32, i32, i32, bool, i32, i32, Vec<u8>);

/// Checks a picture sent as data: 8-bit RGB or RGBA, at most 1024 pixels a side, with enough bytes for every row.
pub fn valid_image(image: &ImageData) -> bool {
    let (width, height, stride, alpha, bits, channels, data) = image;
    let (width, height, stride) = (*width as i64, *height as i64, *stride as i64);
    let channels_ok = (*channels == 4 && *alpha) || (*channels == 3 && !*alpha);
    channels_ok
        && *bits == 8
        && (1..=1024).contains(&width)
        && (1..=1024).contains(&height)
        && stride >= width * i64::from(*channels)
        && (stride * (height - 1) + width * i64::from(*channels)) <= data.len() as i64
}

/// The folder the pictures sent as data are written to, as PNG files named by notification id.
pub fn image_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|dir| std::path::PathBuf::from(dir).join("autark/notifyd"))
}

/// Writes a picture sent as data to `dir/<id>.png` and returns the path; `None` when it is not a picture we take or
/// the file cannot be written.
pub fn save_image(dir: &std::path::Path, id: u32, image: ImageData) -> Option<std::path::PathBuf> {
    use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
    if !valid_image(&image) {
        return None;
    }
    let (width, height, stride, alpha, bits, _, data) = image;
    let pixbuf = Pixbuf::from_bytes(
        &gtk::glib::Bytes::from_owned(data),
        Colorspace::Rgb,
        alpha,
        bits,
        width,
        height,
        stride,
    );
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(format!("{id}.png"));
    pixbuf.savev(&path, "png", &[]).ok()?;
    Some(path)
}

impl Server {
    pub fn new(events: Sender<Event>) -> Self {
        Self {
            next_id: AtomicU32::new(1),
            events,
        }
    }

    /// The id for a `Notify`: the one it replaces, or the next new one. A new id is never one handed out before, so it
    /// stays the same notification for as long as that is kept, whatever is dismissed meanwhile.
    fn assign_id(&self, replaces_id: u32) -> u32 {
        match replaces_id {
            0 => self.next_id.fetch_add(1, Ordering::Relaxed),
            id => id,
        }
    }
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    fn get_capabilities(&self) -> Vec<&'static str> {
        vec![
            "actions",
            "body",
            "body-markup",
            "body-hyperlinks",
            "icon-static",
            "persistence",
        ]
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire_timeout: i32,
    ) -> u32 {
        let id = self.assign_id(replaces_id);
        let hint = |name: &str| hints.get(name).and_then(|value| value.try_clone().ok());
        // The spec's order: a picture sent as data (older names too), then a picture's path, then the app's icon.
        let data = ["image-data", "image_data", "icon_data"]
            .into_iter()
            .find_map(|name| hint(name).and_then(|value| ImageData::try_from(value).ok()))
            .and_then(|image| save_image(&image_dir()?, id, image))
            .map(|path| path.to_string_lossy().into_owned());
        let image =
            data.or_else(|| hint("image-path").and_then(|value| String::try_from(value).ok()));
        let notification = Notification {
            id,
            app_name,
            icon: image.filter(|path| !path.is_empty()).unwrap_or(app_icon),
            summary,
            body,
            actions: actions
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[key, label]| (key.clone(), label.clone()))
                .collect(),
            urgency: hint("urgency")
                .and_then(|value| u8::try_from(value).ok())
                .unwrap_or(1),
            timeout: expire_timeout,
            transient: hint("transient")
                .and_then(|value| bool::try_from(value).ok())
                .unwrap_or(false),
            silent: hint("suppress-sound")
                .and_then(|value| bool::try_from(value).ok())
                .unwrap_or(false)
                || hint("sound-file").is_some()
                || hint("sound-name").is_some(),
            quiet: hint("x-autark-quiet")
                .and_then(|value| bool::try_from(value).ok())
                .unwrap_or(false),
            opens: hint("x-autark-open")
                .and_then(|value| HashMap::<String, String>::try_from(value).ok())
                .map(|opens| opens.into_iter().collect())
                .unwrap_or_default(),
            resident: hint("resident")
                .and_then(|value| bool::try_from(value).ok())
                .unwrap_or(false),
            received: SystemTime::now(),
        };
        let _ = self.events.send(Event::Notify(notification)).await;
        id
    }

    async fn close_notification(&self, id: u32) {
        let _ = self.events.send(Event::Close(id)).await;
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("Autark", "Autark", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[zbus(signal)]
    pub async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    /// Sent just before `ActionInvoked` (spec 1.2): an XDG activation token the sender passes to its window, so the
    /// compositor lets that window come to the front.
    #[zbus(signal)]
    pub async fn activation_token(
        emitter: &SignalEmitter<'_>,
        id: u32,
        activation_token: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// A kept notification as the lock screen sees it: app name, icon, summary, body, and when it came
/// (Unix seconds).
pub type Kept = (String, String, String, String, i64);

/// A kept notification with its id, as `KeptItems` gives it (`(ussssx)`): id, app name, icon, summary, body, and when
/// it came (Unix seconds).
pub type KeptItem = (u32, String, String, String, String, i64);

pub struct Control {
    pub events: Sender<Event>,
    /// The kept notifications, newest first, copied over whenever they change.
    pub kept: Arc<Mutex<Vec<KeptItem>>>,
    /// Whether Focus is on.
    pub focus: Arc<AtomicBool>,
}

#[zbus::interface(name = "org.autark.Notifications1")]
impl Control {
    /// Opens the Island's Notifications page, or closes it if it is showing. Nothing happens with the Island off.
    async fn toggle(&self) {
        let _ = self.events.send(Event::Toggle).await;
    }

    /// Edit mode for the desktop's widgets, which turns them on if they are off.
    async fn edit_widgets(&self) {
        let _ = self.events.send(Event::EditWidgets).await;
    }

    /// Focus (do not disturb) on or off.
    async fn set_focus(&self, on: bool) {
        let _ = self.events.send(Event::Focus(on)).await;
    }

    /// Whether Focus (do not disturb) is on, for the bar's Focus.
    #[zbus(property(emits_changed_signal = "false"))]
    fn focus(&self) -> bool {
        self.focus.load(Ordering::Relaxed)
    }

    /// The kept notifications, newest first.
    fn kept(&self) -> Vec<Kept> {
        self.kept
            .lock()
            .map(|kept| {
                kept.iter()
                    .map(|(_, app, icon, summary, body, at)| {
                        (
                            app.clone(),
                            icon.clone(),
                            summary.clone(),
                            body.clone(),
                            *at,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The same, each with its id, which stays that notification's for as long as it is kept: `Dismiss` and `Open` take
    /// it.
    fn kept_items(&self) -> Vec<KeptItem> {
        self.kept
            .lock()
            .map(|kept| kept.clone())
            .unwrap_or_default()
    }

    /// Dismisses one kept notification, as its × does. An id that is not kept is ignored.
    async fn dismiss(&self, id: u32) {
        let _ = self.events.send(Event::Dismiss(id)).await;
    }

    /// Dismisses every kept notification, as the Island's Clear all does.
    async fn clear(&self) {
        let _ = self.events.send(Event::Clear).await;
    }

    /// Opens a kept notification as clicking its card does: its default action runs (or the page named by its
    /// `x-autark-open` hint opens), and it is dismissed.
    async fn open(&self, id: u32) {
        let _ = self.events.send(Event::Open(id)).await;
    }

    /// Runs an action of a notification, as its button in a banner does: the sender hears `ActionInvoked`, or the page of its
    /// `x-autark-open` hint opens. The notification is dismissed then, unless it has the `resident` hint.
    async fn invoke(&self, id: u32, action: String) {
        let _ = self.events.send(Event::Invoke(id, action)).await;
    }

    /// A banner for the Island to show, sent instead of drawing one in the corner while the Island is on the bus: the id, the
    /// app's name, the icon (a name or a path; the notification's own picture when it came with one), the words, the actions
    /// as pairs of key and label, the urgency (0 low, 1 normal, 2 critical) and how long it stays in milliseconds (0: until
    /// it is dismissed), and whether it is transient: then it is not kept, so no list has it. A banner with an id the Island
    /// shows already replaces it.
    #[zbus(signal)]
    pub async fn banner(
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

    /// The notification of a banner is gone (dismissed, closed by its app, or cleared): the Island takes its banner down.
    #[zbus(signal)]
    pub async fn banner_closed(emitter: &SignalEmitter<'_>, id: u32) -> zbus::Result<()>;

    /// The kept notifications changed; call `Kept` again.
    #[zbus(signal)]
    pub async fn kept_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u32) -> Notification {
        Notification {
            id,
            app_name: "Clock".into(),
            icon: "clock".into(),
            summary: "Timer".into(),
            body: "Done".into(),
            actions: Vec::new(),
            urgency: 1,
            timeout: -1,
            transient: false,
            silent: false,
            quiet: false,
            opens: Vec::new(),
            resident: false,
            received: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000),
        }
    }

    #[test]
    fn the_newest_hundred_are_kept_and_it_says_which_went() {
        let mut kept: Vec<Notification> = (1..=105).rev().map(note).collect();
        assert_eq!(trim(&mut kept, MAX_KEPT), [5, 4, 3, 2, 1]);
        assert_eq!(kept.len(), MAX_KEPT);
        assert_eq!(kept[0].id, 105);
        assert!(trim(&mut kept, MAX_KEPT).is_empty());
    }

    #[test]
    fn a_button_dismisses_unless_the_notification_is_resident() {
        let mut n = note(1);
        assert!(dismissed_by_button(&n));
        n.resident = true;
        assert!(!dismissed_by_button(&n));
    }

    #[test]
    fn a_picture_sent_as_data_is_written_as_a_png() {
        let dir = std::env::temp_dir().join(format!("notifyd-image-{}", std::process::id()));
        let rgba = (2, 2, 8, true, 8, 4, vec![255u8; 16]);
        let path = save_image(&dir, 9, rgba).expect("written");
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        // Too few bytes, odd channels or a huge picture are not taken.
        assert!(save_image(&dir, 10, (2, 2, 8, true, 8, 4, vec![0u8; 15])).is_none());
        assert!(save_image(&dir, 11, (2, 2, 6, true, 8, 3, vec![0u8; 12])).is_none());
        assert!(!valid_image(&(
            5000,
            1,
            20000,
            true,
            8,
            4,
            vec![0u8; 20000]
        )));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clicks_hand_the_sender_an_activation_token_so_its_window_can_come_forward() {
        use zbus::object_server::Interface;
        let (events, _received) = async_channel::unbounded();
        let mut xml = String::new();
        Server::new(events).introspect_to_writer(&mut xml, 0);
        assert!(xml.contains(r#"<signal name="ActivationToken">"#), "{xml}");
    }

    #[test]
    fn a_kept_item_has_the_id_the_words_and_the_time() {
        let item = note(7).item();
        assert_eq!(
            item,
            (
                7,
                "Clock".to_owned(),
                "clock".to_owned(),
                "Timer".to_owned(),
                "Done".to_owned(),
                1_000
            )
        );
    }

    #[test]
    fn ids_are_new_each_time_a_replacement_keeps_its_own_and_a_dismiss_frees_none() {
        let (events, _received) = async_channel::unbounded();
        let server = Server::new(events);
        let (a, b, c) = (
            server.assign_id(0),
            server.assign_id(0),
            server.assign_id(0),
        );
        assert_eq!((a, b, c), (1, 2, 3));
        // Replacing one keeps its id and does not use a new one.
        assert_eq!(server.assign_id(b), b);
        // Dismissing is the daemon's list losing a notification; the next new id is still new.
        let mut kept = vec![note(c), note(b), note(a)];
        kept.retain(|kept| kept.id != b);
        assert_eq!(ids(&kept), [3, 1]);
        assert_eq!(server.assign_id(0), 4);
        // The ones that stay still have the ids they had.
        assert_eq!(kept.iter().map(|k| k.item().0).collect::<Vec<_>>(), [3, 1]);
    }

    #[test]
    fn clearing_goes_through_every_id() {
        let kept = vec![note(5), note(4), note(2)];
        assert_eq!(ids(&kept), [5, 4, 2]);
        assert!(ids(&[]).is_empty());
    }

    #[test]
    fn open_runs_the_default_action_else_the_first_open_hint_else_nothing() {
        let mut n = note(1);
        assert_eq!(n.open_key(), None);
        n.actions = vec![("reply".into(), "Reply".into())];
        assert_eq!(n.open_key(), None);
        n.opens = vec![("view".into(), "file:///a".into())];
        assert_eq!(n.open_key(), Some("view"));
        n.opens.push(("default".into(), "file:///b".into()));
        assert_eq!(n.open_key(), Some("default"));
        n.opens.clear();
        n.actions.push(("default".into(), "Open".into()));
        assert_eq!(n.open_key(), Some("default"));
    }
}
