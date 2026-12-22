//! Now playing, through MPRIS. Players put `org.mpris.MediaPlayer2.*` on the session bus; this watches only those names
//! (a filtered `NameOwnerChanged`) and the signals at the one MPRIS object path, so it hears nothing else.
//!
//! The model is plain data: events in, one [`Summary`] out, with the clock passed in so that the position is tested
//! without waiting. The position is never polled. It is read once when a player appears, set again by `Seeked`, and in
//! between worked out from a local clock: where it was, when, and at what rate. Nothing here draws or wakes up while no
//! player is playing; the bar item and the island page redraw only when the [`Summary`] changes, and the page keeps a
//! one-second timer only while it is open on a playing track.
//!
//! The idea (which player to show: the one playing, else the one paused most recently) is how such widgets behave in
//! general; no code of Vorssaint (GPL-3.0) is used.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use zbus::OwnedVariant;

use crate::shared::Shared;

/// Every MPRIS player owns a name in this namespace.
pub const NAMESPACE: &str = "org.mpris.MediaPlayer2";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const ROOT: &str = "org.mpris.MediaPlayer2";
const TRACKLIST: &str = "org.mpris.MediaPlayer2.TrackList";
/// How many tracks of a player's list are asked for, so that a list of thousands is not read whole.
const QUEUE_READ: usize = 40;
/// How many of the tracks after the current one the page lists.
const UP_NEXT: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    Playing,
    Paused,
    #[default]
    Stopped,
}

impl Status {
    fn parse(text: &str) -> Status {
        match text {
            "Playing" => Status::Playing,
            "Paused" => Status::Paused,
            _ => Status::Stopped,
        }
    }

    /// Playing beats paused beats stopped when choosing which player to show.
    fn rank(self) -> u8 {
        match self {
            Status::Playing => 2,
            Status::Paused => 1,
            Status::Stopped => 0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub length_us: Option<i64>,
    /// `mpris:artUrl`: where the cover is, as a URL (`file://` is the one the island reads); empty when there is none.
    pub art_url: String,
    /// `xesam:asText`: the lyrics, when the player has them; empty when it has none.
    pub lyrics: String,
}

/// One track of a player's list (the `TrackList` interface), as far as the page shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueItem {
    pub id: String,
    pub title: String,
}

/// A player that is on the bus, for the picker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub bus: String,
    pub identity: String,
}

/// The properties of a player that changed (or all of them, from the first read).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Props {
    pub status: Option<Status>,
    pub track: Option<Track>,
    pub rate: Option<f64>,
    pub can_control: Option<bool>,
    pub can_next: Option<bool>,
    pub can_previous: Option<bool>,
    /// `Volume`, 0.0 to 1.0 (a few players go above 1.0).
    pub volume: Option<f64>,
    /// `Shuffle`: whether the player plays its list in a random order (a player that cannot says nothing).
    pub shuffle: Option<bool>,
    /// `CanSeek`: whether the position in the track can be moved.
    pub can_seek: Option<bool>,
}

fn text(value: &OwnedVariant) -> Option<String> {
    value.downcast_ref::<&str>().ok().map(str::to_owned)
}

fn number(value: &OwnedVariant) -> Option<i64> {
    value
        .downcast_ref::<i64>()
        .ok()
        .or_else(|| {
            value
                .downcast_ref::<u64>()
                .ok()
                .and_then(|n| i64::try_from(n).ok())
        })
        .or_else(|| value.downcast_ref::<i32>().ok().map(i64::from))
        .or_else(|| value.downcast_ref::<u32>().ok().map(i64::from))
}

fn flag(value: &OwnedVariant) -> Option<bool> {
    value.downcast_ref::<bool>().ok()
}

/// `Metadata`: `xesam:title`, `xesam:artist` (a list, though some players send one string), `xesam:album`,
/// `mpris:length` in microseconds, and `mpris:trackId` to tell one track from the next.
pub fn parse_metadata(map: &HashMap<String, OwnedVariant>) -> Track {
    let artist = map
        .get("xesam:artist")
        .and_then(|v| {
            v.try_clone()
                .ok()
                .and_then(|v| Vec::<String>::try_from(v).ok())
                .map(|names| names.join(", "))
                .or_else(|| text(v))
        })
        .unwrap_or_default();
    Track {
        id: map
            .get("mpris:trackid")
            .and_then(|v| {
                v.downcast_ref::<zbus::ObjectPath>()
                    .ok()
                    .map(|p| p.to_string())
                    .or_else(|| text(v))
            })
            .unwrap_or_default(),
        title: map.get("xesam:title").and_then(text).unwrap_or_default(),
        artist,
        album: map.get("xesam:album").and_then(text).unwrap_or_default(),
        length_us: map
            .get("mpris:length")
            .and_then(number)
            .filter(|us| *us > 0),
        art_url: map.get("mpris:artUrl").and_then(text).unwrap_or_default(),
        lyrics: map
            .get("xesam:asText")
            .and_then(text)
            .map(|lyrics| lyrics.trim().to_owned())
            .unwrap_or_default(),
    }
}

/// The tracks of a list, from the metadata the player gave for them: a track with no title has nothing to list.
pub fn parse_queue(items: &[HashMap<String, OwnedVariant>]) -> Vec<QueueItem> {
    items
        .iter()
        .map(parse_metadata)
        .filter_map(|track| {
            let title = [track.title, track.artist]
                .into_iter()
                .find(|part| !part.is_empty())?;
            Some(QueueItem {
                id: track.id,
                title,
            })
        })
        .collect()
}

/// What comes after the track `current` in the list: the tracks behind it, or all of them when it is not in the list
/// (a player that keeps its list apart from what plays). At most [`UP_NEXT`].
pub fn up_next(queue: &[QueueItem], current: &str) -> Vec<String> {
    let start = queue
        .iter()
        .position(|item| !current.is_empty() && item.id == current)
        .map_or(0, |at| at + 1);
    queue[start..]
        .iter()
        .take(UP_NEXT)
        .map(|item| item.title.clone())
        .collect()
}

/// What is left of a track, as the card shows it: `−3:09`. Nothing when the length is not known.
pub fn remaining(position_us: i64, length_us: Option<i64>) -> String {
    match length_us.filter(|length| *length > 0) {
        Some(length) => format!("\u{2212}{}", clock((length - position_us.max(0)).max(0))),
        None => String::new(),
    }
}

/// The `a{sv}` of `GetAll` or of `PropertiesChanged` on the Player interface.
pub fn parse_props(map: &HashMap<String, OwnedVariant>) -> Props {
    Props {
        status: map
            .get("PlaybackStatus")
            .and_then(text)
            .map(|s| Status::parse(&s)),
        track: map.get("Metadata").and_then(|v| {
            let inner: HashMap<String, OwnedVariant> = v.try_clone().ok()?.try_into().ok()?;
            Some(parse_metadata(&inner))
        }),
        rate: map.get("Rate").and_then(|v| v.downcast_ref::<f64>().ok()),
        can_control: map.get("CanControl").and_then(flag),
        can_next: map.get("CanGoNext").and_then(flag),
        can_previous: map.get("CanGoPrevious").and_then(flag),
        volume: map.get("Volume").and_then(|v| v.downcast_ref::<f64>().ok()),
        shuffle: map.get("Shuffle").and_then(flag),
        can_seek: map.get("CanSeek").and_then(flag),
    }
}

/// A player's volume as a percent for the slider: 0 to 100, whatever the player allows above 1.0.
pub fn volume_percent(volume: f64) -> u8 {
    (volume * 100.0).round().clamp(0.0, 100.0) as u8
}

/// How far, in percent, a player's `Volume` may be from what was asked and still count as taken: a player may round to
/// its own steps.
pub const VOLUME_TOLERANCE: u8 = 3;

/// Whether a player that was asked for `asked` percent and says `read` afterwards did not take the write: a browser's
/// player takes it without an error and keeps the volume it had.
pub fn ignores_volume(asked: u8, read: f64) -> bool {
    volume_percent(read).abs_diff(asked) > VOLUME_TOLERANCE
}

/// The `Volume` to send for a slider at `percent`.
pub fn volume_from_percent(percent: u8) -> f64 {
    f64::from(percent.min(100)) / 100.0
}

#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    /// The unique name: signals say who sent them with this.
    pub owner: String,
    /// The well-known name, which is what a command is sent to.
    pub bus: String,
    pub identity: String,
    /// `DesktopEntry` of the app, or empty when the player does not say.
    pub desktop: String,
    pub status: Status,
    pub track: Track,
    pub rate: f64,
    pub can_control: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub volume: Option<f64>,
    /// The player took a write of `Volume` without an error and kept the volume it had (see [`ignores_volume`]).
    pub volume_ignored: bool,
    /// Whether it shuffles; nothing when it has no such property.
    pub shuffle: Option<bool>,
    pub can_seek: bool,
    /// The player's own list of tracks, when it has one.
    pub queue: Vec<QueueItem>,
    /// Where the track was, in microseconds, at `anchor`.
    base_us: i64,
    anchor: Instant,
    /// Counts status changes, so that of two players paused the one paused last wins.
    activity: u64,
}

impl Player {
    /// Where the track is at `now`: the position at the anchor, plus the time since at the rate, while playing.
    pub fn position_us(&self, now: Instant) -> i64 {
        let mut us = self.base_us;
        if self.status == Status::Playing {
            let elapsed = now.saturating_duration_since(self.anchor).as_micros() as f64;
            // A float that is too big for an i64 stops at its top, and so does the sum: no overflow in a timer.
            us = us.saturating_add((elapsed * self.rate) as i64);
        }
        match self.track.length_us {
            Some(length) => us.clamp(0, length),
            None => us.max(0),
        }
    }

    fn reanchor(&mut self, base_us: i64, now: Instant) {
        self.base_us = base_us;
        self.anchor = now;
    }
}

/// What reaches the model.
#[derive(Debug)]
pub enum Event {
    Appeared {
        owner: String,
        bus: String,
    },
    Gone {
        owner: String,
    },
    Identity {
        owner: String,
        identity: String,
    },
    /// The root interface's `DesktopEntry`: the `.desktop` file (without the suffix) of the app, for its icon.
    Desktop {
        owner: String,
        entry: String,
    },
    Props {
        owner: String,
        props: Props,
    },
    /// What the player at `bus` says its volume is a moment after the listener asked for `asked` percent.
    VolumeChecked {
        bus: String,
        asked: u8,
        read: f64,
    },
    /// The player's list of tracks, read again.
    Queue {
        owner: String,
        queue: Vec<QueueItem>,
    },
    /// The position, read once (when the player appeared or changed track).
    Position {
        owner: String,
        us: i64,
    },
    /// The `Seeked` signal: the position jumped.
    Seeked {
        owner: String,
        us: i64,
    },
}

#[derive(Debug, Default)]
pub struct Model {
    players: Vec<Player>,
    activity: u64,
    /// The player the listener chose in the picker (its bus name); it is shown while it is on the bus, and the one
    /// playing is shown again when it goes.
    pinned: Option<String>,
}

impl Model {
    /// Applies an event at `now`. Returns whether anything a reader sees changed (the position does not count: it is
    /// worked out from the clock).
    pub fn apply(&mut self, event: Event, now: Instant) -> bool {
        let before = self.summary();
        match event {
            Event::Appeared { owner, bus } => {
                self.players.retain(|p| p.owner != owner);
                self.activity += 1;
                let identity = bus
                    .strip_prefix("org.mpris.MediaPlayer2.")
                    .unwrap_or(&bus)
                    .to_owned();
                self.players.push(Player {
                    owner,
                    bus,
                    identity,
                    desktop: String::new(),
                    status: Status::Stopped,
                    track: Track::default(),
                    rate: 1.0,
                    can_control: false,
                    can_next: false,
                    can_previous: false,
                    volume: None,
                    volume_ignored: false,
                    shuffle: None,
                    can_seek: false,
                    queue: Vec::new(),
                    base_us: 0,
                    anchor: now,
                    activity: self.activity,
                });
            }
            Event::Gone { owner } => self.players.retain(|p| p.owner != owner),
            Event::Identity { owner, identity } => {
                if let Some(p) = self.find(&owner)
                    && !identity.is_empty()
                {
                    p.identity = identity;
                }
            }
            Event::Desktop { owner, entry } => {
                if let Some(p) = self.find(&owner) {
                    p.desktop = entry;
                }
            }
            Event::Props { owner, props } => {
                self.activity += 1;
                let activity = self.activity;
                if let Some(p) = self.find(&owner) {
                    let here = p.position_us(now);
                    let mut base = here;
                    if let Some(rate) = props.rate
                        && rate.is_finite()
                        && rate > 0.0
                    {
                        p.rate = rate;
                    }
                    if let Some(status) = props.status
                        && status != p.status
                    {
                        p.status = status;
                        p.activity = activity;
                        if status == Status::Stopped {
                            base = 0;
                        }
                    }
                    if let Some(track) = props.track {
                        if track != p.track
                            && (track.id != p.track.id || track.title != p.track.title)
                        {
                            base = 0;
                        }
                        p.track = track;
                    }
                    p.can_control = props.can_control.unwrap_or(p.can_control);
                    p.can_next = props.can_next.unwrap_or(p.can_next);
                    p.can_previous = props.can_previous.unwrap_or(p.can_previous);
                    p.volume = props.volume.or(p.volume);
                    p.shuffle = props.shuffle.or(p.shuffle);
                    p.can_seek = props.can_seek.unwrap_or(p.can_seek);
                    p.reanchor(base, now);
                }
            }
            Event::VolumeChecked { bus, asked, read } => {
                if let Some(p) = self.players.iter_mut().find(|p| p.bus == bus) {
                    p.volume = Some(read);
                    p.volume_ignored = ignores_volume(asked, read);
                }
            }
            Event::Queue { owner, queue } => {
                if let Some(p) = self.find(&owner) {
                    p.queue = queue;
                }
            }
            Event::Position { owner, us } | Event::Seeked { owner, us } => {
                if let Some(p) = self.find(&owner) {
                    p.reanchor(us.max(0), now);
                }
            }
        }
        self.summary() != before
    }

    fn find(&mut self, owner: &str) -> Option<&mut Player> {
        self.players.iter_mut().find(|p| p.owner == owner)
    }

    /// The player to show: the one the listener chose while it is there, else the one playing, else the one paused (or
    /// stopped) most recently.
    pub fn current(&self) -> Option<&Player> {
        self.players
            .iter()
            .find(|p| self.pinned.as_deref() == Some(p.bus.as_str()))
            .or_else(|| {
                self.players
                    .iter()
                    .max_by_key(|p| (p.status.rank(), p.activity))
            })
    }

    /// Chooses the player to show (by its bus name), or goes back to the one playing. Returns whether what is shown
    /// changed.
    pub fn pin(&mut self, bus: Option<String>) -> bool {
        let before = self.summary();
        self.pinned = bus;
        self.summary() != before
    }

    pub fn summary(&self) -> Summary {
        match self.current() {
            None => Summary::default(),
            Some(p) => Summary {
                present: true,
                playing: p.status == Status::Playing,
                bus: p.bus.clone(),
                identity: p.identity.clone(),
                desktop: p.desktop.clone(),
                title: p.track.title.clone(),
                artist: p.track.artist.clone(),
                album: p.track.album.clone(),
                length_us: p.track.length_us,
                can_control: p.can_control,
                can_next: p.can_next,
                can_previous: p.can_previous,
                art_url: p.track.art_url.clone(),
                volume: p.volume.map(volume_percent),
                volume_ignored: p.volume_ignored,
                shuffle: p.shuffle,
                track_id: p.track.id.clone(),
                can_seek: p.can_seek,
                lyrics: p.track.lyrics.clone(),
                up_next: up_next(&p.queue, &p.track.id),
                players: self
                    .players
                    .iter()
                    .map(|p| Choice {
                        bus: p.bus.clone(),
                        identity: p.identity.clone(),
                    })
                    .collect(),
            },
        }
    }
}

/// What the bar item and the page show, without the position: this changes when the track or the state does, and only
/// then are the widgets touched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub present: bool,
    pub playing: bool,
    pub bus: String,
    pub identity: String,
    /// The player's `DesktopEntry` (the app's `.desktop` name without the suffix); empty when it does not say.
    pub desktop: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub length_us: Option<i64>,
    pub can_control: bool,
    pub can_next: bool,
    pub can_previous: bool,
    /// Where the cover is (see [`Track::art_url`]).
    pub art_url: String,
    /// The player's volume in percent; nothing when it has none.
    pub volume: Option<u8>,
    /// The player takes no volume from us: it kept its own after being asked (the slider then goes to the app's stream).
    pub volume_ignored: bool,
    /// Whether the player shuffles; nothing when it has no such setting (and the page shows no toggle).
    pub shuffle: Option<bool>,
    /// `mpris:trackid` of the track: a seek names the track it is meant for.
    pub track_id: String,
    /// The player says the position can be moved (`CanSeek`).
    pub can_seek: bool,
    /// The lyrics of the track, when the player gives them.
    pub lyrics: String,
    /// The titles that come after the track in the player's own list; none when it has no list.
    pub up_next: Vec<String>,
    /// Every player on the bus, in the order they appeared, for the picker.
    pub players: Vec<Choice>,
}

impl Summary {
    /// `Artist – Title`, or the title alone, or the player's name when it says nothing about the track.
    pub fn text(&self) -> String {
        match (self.artist.as_str(), self.title.as_str()) {
            ("", "") => self.identity.clone(),
            ("", title) => title.to_owned(),
            (artist, "") => artist.to_owned(),
            (artist, title) => format!("{artist} – {title}"),
        }
    }

    /// Whether the position in the track shown can be moved: the player takes it, the track has a length, and it has an
    /// id that `SetPosition` can name.
    pub fn seekable(&self) -> bool {
        self.present
            && self.can_control
            && self.can_seek
            && self.length_us.is_some_and(|length| length > 0)
            && self.track_id != NO_TRACK
            && zbus::ObjectPath::try_from(self.track_id.as_str()).is_ok()
    }

    /// What the island's strip says: only while something plays.
    pub fn glance(&self) -> Option<String> {
        (self.present && self.playing).then(|| self.text())
    }
}

/// The id a player gives when there is no track: not one to seek in.
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

/// How far short of the end a seek stops: many players go to the next track when told to be at the very end.
const SEEK_END_MARGIN_US: i64 = 1_000_000;

/// Where a seek in the track `track_id` to `to_us` goes, kept within the track and short of its end: nowhere when
/// another track is shown by now, or the one shown cannot be moved.
pub fn seek_position(summary: &Summary, track_id: &str, to_us: i64) -> Option<i64> {
    let length = summary.length_us?;
    (summary.seekable() && summary.track_id == track_id)
        .then(|| to_us.clamp(0, (length - SEEK_END_MARGIN_US).max(0)))
}

/// `1:23`, and `1:02:03` from an hour up.
pub fn clock(us: i64) -> String {
    let seconds = us.max(0) / 1_000_000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
    /// Sets the player's own volume, in percent.
    Volume(u8),
    /// Turns the player's shuffle on or off.
    Shuffle(bool),
    /// Moves to this position, in microseconds, in the track shown (see [`Hub::seek`]).
    Seek(i64),
}

#[zbus::proxy(
    interface = "org.mpris.MediaPlayer2.Player",
    default_path = "/org/mpris/MediaPlayer2"
)]
trait Remote {
    fn play_pause(&self) -> zbus::Result<()>;
    fn next(&self) -> zbus::Result<()>;
    fn previous(&self) -> zbus::Result<()>;
    fn set_position(&self, track_id: &zbus::ObjectPath<'_>, position: i64) -> zbus::Result<()>;
    #[zbus(property)]
    fn set_volume(&self, volume: f64) -> zbus::Result<()>;
    #[zbus(property)]
    fn set_shuffle(&self, shuffle: bool) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.DBus.Properties",
    default_path = "/org/mpris/MediaPlayer2"
)]
trait Props {
    fn get_all(&self, interface: &str) -> zbus::Result<HashMap<String, OwnedVariant>>;
    fn get(&self, interface: &str, name: &str) -> zbus::Result<OwnedVariant>;
}

#[zbus::proxy(
    interface = "org.mpris.MediaPlayer2.TrackList",
    default_path = "/org/mpris/MediaPlayer2"
)]
trait TrackList {
    fn get_tracks_metadata(
        &self,
        tracks: &[zbus::ObjectPath<'_>],
    ) -> zbus::Result<Vec<HashMap<String, OwnedVariant>>>;
}

/// A player's list of tracks, when it has the interface (few do: the others answer with an error, and have no list).
async fn read_queue(connection: &zbus::Connection, owner: &str) -> Option<Vec<QueueItem>> {
    let props = PropsProxy::builder(connection)
        .destination(owner.to_owned())
        .build()
        .await
        .ok()?;
    let tracks = props.get(TRACKLIST, "Tracks").await.ok()?;
    let ids = Vec::<zbus::OwnedObjectPath>::try_from(tracks).ok()?;
    if ids.is_empty() {
        return Some(Vec::new());
    }
    let ids: Vec<zbus::ObjectPath<'_>> =
        ids.iter().take(QUEUE_READ).map(|id| id.as_ref()).collect();
    let list = TrackListProxy::builder(connection)
        .destination(owner.to_owned())
        .build()
        .await
        .ok()?;
    Some(parse_queue(&list.get_tracks_metadata(&ids).await.ok()?))
}

/// Reads a player's properties, its name and its position, and tells the model. Once more shortly after if the player
/// has just taken its name and is not answering yet.
async fn read(
    connection: &zbus::Connection,
    owner: &str,
    events: &async_channel::Sender<Event>,
) -> zbus::Result<()> {
    let proxy = PropsProxy::builder(connection)
        .destination(owner.to_owned())
        .build()
        .await?;
    let all = match proxy.get_all(PLAYER).await {
        Ok(all) => all,
        Err(_) => {
            gtk::glib::timeout_future(std::time::Duration::from_millis(300)).await;
            proxy.get_all(PLAYER).await?
        }
    };
    let _ = events
        .send(Event::Props {
            owner: owner.to_owned(),
            props: parse_props(&all),
        })
        .await;
    if let Ok(identity) = proxy.get(ROOT, "Identity").await
        && let Some(identity) = text(&identity)
    {
        let _ = events
            .send(Event::Identity {
                owner: owner.to_owned(),
                identity,
            })
            .await;
    }
    if let Ok(entry) = proxy.get(ROOT, "DesktopEntry").await
        && let Some(entry) = text(&entry)
    {
        let _ = events
            .send(Event::Desktop {
                owner: owner.to_owned(),
                entry,
            })
            .await;
    }
    if let Ok(position) = proxy.get(PLAYER, "Position").await
        && let Some(us) = number(&position)
    {
        let _ = events
            .send(Event::Position {
                owner: owner.to_owned(),
                us,
            })
            .await;
    }
    if let Some(queue) = read_queue(connection, owner).await {
        let _ = events
            .send(Event::Queue {
                owner: owner.to_owned(),
                queue,
            })
            .await;
    }
    Ok(())
}

fn spawn_read(connection: &zbus::Connection, owner: String, events: &async_channel::Sender<Event>) {
    let (connection, events) = (connection.clone(), events.clone());
    gtk::glib::spawn_future_local(async move {
        if let Err(err) = read(&connection, &owner, &events).await {
            eprintln!("mpris: reading {owner}: {err}");
        }
    });
}

/// What a `NameOwnerChanged` means: the events for the model, and the owner to read from. Names outside the MPRIS
/// namespace mean nothing (the bus is asked not to send them, and this is checked again).
fn owner_change(name: &str, old: &str, new: &str) -> (Vec<Event>, Option<String>) {
    if !name.starts_with("org.mpris.MediaPlayer2.") {
        return (Vec::new(), None);
    }
    let mut events = Vec::new();
    if !old.is_empty() {
        events.push(Event::Gone {
            owner: old.to_owned(),
        });
    }
    let read = (!new.is_empty()).then(|| new.to_owned());
    if let Some(owner) = &read {
        events.push(Event::Appeared {
            owner: owner.clone(),
            bus: name.to_owned(),
        });
    }
    (events, read)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Signal {
    PropertiesChanged,
    Seeked,
    /// The player's list of tracks changed: it is read again.
    Queue,
}

/// Which of the signals at the MPRIS path matter.
fn signal_kind(interface: &str, member: &str) -> Option<Signal> {
    match (interface, member) {
        ("org.freedesktop.DBus.Properties", "PropertiesChanged") => Some(Signal::PropertiesChanged),
        (PLAYER, "Seeked") => Some(Signal::Seeked),
        (TRACKLIST, "TrackAdded" | "TrackRemoved" | "TrackListReplaced") => Some(Signal::Queue),
        _ => None,
    }
}

/// What a `PropertiesChanged` means: the events for the model, and whether to read the player afterwards (it did not
/// say the new values, or it began another track, which few players send `Seeked` for).
fn properties_changed(
    owner: &str,
    interface: &str,
    changed: &HashMap<String, OwnedVariant>,
    invalidated: &[String],
) -> (Vec<Event>, bool) {
    if interface == TRACKLIST {
        return (
            Vec::new(),
            invalidated.iter().any(|name| name == "Tracks") || changed.contains_key("Tracks"),
        );
    }
    if interface != PLAYER {
        return (Vec::new(), false);
    }
    let props = parse_props(changed);
    let read = !invalidated.is_empty() || props.track.is_some();
    (
        vec![Event::Props {
            owner: owner.to_owned(),
            props,
        }],
        read,
    )
}

/// Watches the players until the channel closes: their coming and going, their property changes and `Seeked`.
pub async fn watch(
    connection: zbus::Connection,
    events: async_channel::Sender<Event>,
) -> zbus::Result<()> {
    use futures_util::StreamExt;
    let bus = zbus::fdo::DBusProxy::new(&connection).await?;

    // Only names in the MPRIS namespace: the bus filters, so other services coming and going wake nothing here.
    let owner_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg0ns(NAMESPACE)
        .build()?;
    let mut owners = zbus::MessageStream::for_match_rule(
        owner_rule,
        &connection,
        std::num::NonZeroUsize::new(32),
    )
    .await?
    .fuse();
    // Every signal at the MPRIS object path: property changes and `Seeked`.
    let signal_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path(PATH)
        .build()?;
    let mut signals = zbus::MessageStream::for_match_rule(
        signal_rule,
        &connection,
        std::num::NonZeroUsize::new(64),
    )
    .await?
    .fuse();

    // Players that were here first.
    for name in bus.list_names().await? {
        let name = name.as_str();
        if name.starts_with("org.mpris.MediaPlayer2.")
            && let Ok(owner) = bus.get_name_owner(name.try_into()?).await
        {
            let owner = owner.to_string();
            let _ = events
                .send(Event::Appeared {
                    owner: owner.clone(),
                    bus: name.to_owned(),
                })
                .await;
            spawn_read(&connection, owner, &events);
        }
    }

    loop {
        futures_util::select_biased! {
            message = owners.next() => {
                let Some(Ok(message)) = message else { break };
                let Ok((name, old, new)) = message.body().deserialize::<(String, String, String)>() else { continue };
                let (told, read) = owner_change(&name, &old, &new);
                let mut closed = false;
                for event in told {
                    closed |= events.send(event).await.is_err();
                }
                if closed { break }
                if let Some(owner) = read { spawn_read(&connection, owner, &events) }
            }
            message = signals.next() => {
                let Some(Ok(message)) = message else { break };
                let header = message.header();
                let (Some(sender), Some(interface), Some(member)) = (header.sender(), header.interface(), header.member()) else { continue };
                let owner = sender.to_string();
                let (told, read) = match signal_kind(interface.as_str(), member.as_str()) {
                    Some(Signal::PropertiesChanged) => {
                        let Ok((on, changed, invalidated)) = message
                            .body()
                            .deserialize::<(String, HashMap<String, OwnedVariant>, Vec<String>)>() else { continue };
                        properties_changed(&owner, &on, &changed, &invalidated)
                    }
                    Some(Signal::Seeked) => {
                        let Ok(us) = message.body().deserialize::<i64>() else { continue };
                        (vec![Event::Seeked { owner: owner.clone(), us }], false)
                    }
                    Some(Signal::Queue) => (Vec::new(), true),
                    None => continue,
                };
                let mut closed = false;
                for event in told {
                    closed |= events.send(event).await.is_err();
                }
                if closed { break }
                if read { spawn_read(&connection, owner, &events) }
            }
        }
    }
    Ok(())
}

/// What the main thread shares: the model, and the summary that widgets watch.
pub struct Hub {
    model: RefCell<Model>,
    /// The watcher's connection, which commands go through too.
    connection: RefCell<Option<zbus::Connection>>,
    summary: Shared<Summary>,
    /// Where the model hears of what a command found out (see [`Event::VolumeChecked`]).
    events: async_channel::Sender<Event>,
    /// Counts the writes of `Volume`: a drag sends many, and only the last is looked at afterwards.
    volume_asks: Rc<Cell<u64>>,
}

/// How long after the last write of `Volume` the player is asked what its volume is: a player that took the write
/// has said so by then.
const VOLUME_CHECK_AFTER: std::time::Duration = std::time::Duration::from_millis(300);

impl Hub {
    pub fn summary(&self) -> &Shared<Summary> {
        &self.summary
    }

    /// The position of the player shown, now, from the local clock.
    pub fn position_us(&self) -> Option<i64> {
        self.model
            .borrow()
            .current()
            .map(|p| p.position_us(Instant::now()))
    }

    /// Shows the player at `bus` (what the picker chose), or goes back to the one playing with `None`.
    pub fn pick(&self, bus: Option<String>) {
        let summary = {
            let mut model = self.model.borrow_mut();
            model.pin(bus).then(|| model.summary())
        };
        if let Some(summary) = summary {
            self.summary.set(summary);
        }
    }

    /// Seeks in the track `track_id`, if it is still the one shown (see [`seek_position`]).
    pub fn seek(&self, track_id: &str, to_us: i64) {
        if let Some(to_us) = seek_position(&self.summary.get(), track_id, to_us) {
            self.command(Command::Seek(to_us));
        }
    }

    /// Sends a command to the player shown.
    pub fn command(&self, command: Command) {
        let summary = self.summary.get();
        let owner = self
            .model
            .borrow()
            .current()
            .map(|p| p.owner.clone())
            .unwrap_or_default();
        let bus = summary.bus.clone();
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        if bus.is_empty() {
            return;
        }
        let (events, asks) = (self.events.clone(), self.volume_asks.clone());
        let ask = asks.get() + u64::from(matches!(command, Command::Volume(_)));
        asks.set(ask);
        gtk::glib::spawn_future_local(async move {
            let send = async {
                let proxy = RemoteProxy::builder(&connection)
                    .destination(bus.clone())
                    .build()
                    .await?;
                match command {
                    Command::PlayPause => proxy.play_pause().await,
                    Command::Next => proxy.next().await,
                    Command::Previous => proxy.previous().await,
                    Command::Volume(percent) => {
                        proxy.set_volume(volume_from_percent(percent)).await?;
                        check_volume(&connection, &bus, percent, &events, &asks, ask).await;
                        Ok(())
                    }
                    Command::Shuffle(on) => proxy.set_shuffle(on).await,
                    Command::Seek(to_us) => {
                        let Some(to_us) = seek_position(&summary, &summary.track_id, to_us) else {
                            return Ok(());
                        };
                        let track = zbus::ObjectPath::try_from(summary.track_id.as_str())?;
                        let sent = proxy.set_position(&track, to_us).await;
                        // Not every player says `Seeked`, and one may refuse: the clock is set from what it says.
                        read_position_later(&connection, &bus, owner, &events).await;
                        sent
                    }
                }
            };
            if let Err(err) = send.await {
                eprintln!("mpris: {command:?}: {err}");
            }
        });
    }
}

/// How long after a seek the player is asked where it is.
const POSITION_READ_AFTER: std::time::Duration = std::time::Duration::from_millis(300);

/// Reads the position again a moment after a seek and tells the model, for the player of `owner` at `bus`.
async fn read_position_later(
    connection: &zbus::Connection,
    bus: &str,
    owner: String,
    events: &async_channel::Sender<Event>,
) {
    gtk::glib::timeout_future(POSITION_READ_AFTER).await;
    let read = async {
        let proxy = PropsProxy::builder(connection)
            .destination(bus.to_owned())
            .build()
            .await?;
        proxy.get(PLAYER, "Position").await
    };
    if let Ok(read) = read.await
        && let Some(us) = number(&read)
    {
        let _ = events.send(Event::Position { owner, us }).await;
    }
}

/// A moment after the listener asked a player for `asked` percent (the `ask`th write, and only the last of a drag is
/// looked at), reads what its volume is and tells the model: a browser's player takes the write and keeps its volume.
async fn check_volume(
    connection: &zbus::Connection,
    bus: &str,
    asked: u8,
    events: &async_channel::Sender<Event>,
    asks: &Cell<u64>,
    ask: u64,
) {
    gtk::glib::timeout_future(VOLUME_CHECK_AFTER).await;
    if asks.get() != ask {
        return;
    }
    let read = async {
        let proxy = PropsProxy::builder(connection)
            .destination(bus.to_owned())
            .build()
            .await?;
        proxy.get(PLAYER, "Volume").await
    };
    if let Ok(read) = read.await
        && let Ok(read) = read.downcast_ref::<f64>()
    {
        let _ = events
            .send(Event::VolumeChecked {
                bus: bus.to_owned(),
                asked,
                read,
            })
            .await;
    }
}

/// The bar item: the track, with a play or pause icon; a click plays or pauses. It is hidden while no player is on the bus.
pub fn view(hub: &Rc<Hub>) -> gtk::Button {
    use gtk::prelude::*;
    let icon = gtk::Image::new();
    let label = gtk::Label::new(None);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(28);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&icon);
    content.append(&label);
    let button = gtk::Button::builder().child(&content).build();
    button.add_css_class("item");
    button.add_css_class("mpris");
    button.connect_clicked({
        let hub = hub.clone();
        move |_| hub.command(Command::PlayPause)
    });
    hub.summary().watch(&button, move |button, summary| {
        button.set_visible(summary.present);
        // The icon says what a click does, as the page's button does.
        icon.set_icon_name(Some(if summary.playing {
            "lucide-pause-symbolic"
        } else {
            "lucide-play-symbolic"
        }));
        label.set_label(&summary.text());
        let click = if summary.playing { "Pause" } else { "Play" };
        button.set_tooltip_text(Some(&format!("{} · {click}", summary.identity)));
        // The words shown are the track's, not what a click does.
        crate::speak::name(button, &format!("{click} {}", summary.text()));
    });
    button
}

thread_local!(static HUB: Rc<Hub> = start());

/// The one watcher of this process, started by whoever asks first (the bar item, or the island).
pub fn hub() -> Rc<Hub> {
    HUB.with(Rc::clone)
}

fn start() -> Rc<Hub> {
    let (sender, receiver) = async_channel::unbounded();
    let hub = Rc::new(Hub {
        model: RefCell::default(),
        connection: RefCell::default(),
        summary: Shared::new(Summary::default()),
        events: sender.clone(),
        volume_asks: Rc::default(),
    });
    let weak = Rc::downgrade(&hub);
    gtk::glib::spawn_future_local({
        let weak = weak.clone();
        async move {
            let run = async {
                let connection = zbus::Connection::session().await?;
                if let Some(hub) = weak.upgrade() {
                    *hub.connection.borrow_mut() = Some(connection.clone());
                }
                watch(connection, sender).await
            };
            if let Err(err) = run.await {
                eprintln!("mpris: {err}");
            }
        }
    });
    gtk::glib::spawn_future_local(async move {
        while let Ok(event) = receiver.recv().await {
            let Some(hub) = weak.upgrade() else { break };
            let summary = {
                let mut model = hub.model.borrow_mut();
                model.apply(event, Instant::now()).then(|| model.summary())
            };
            if let Some(summary) = summary {
                hub.summary.set(summary);
            }
        }
    });
    hub
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use zbus::Variant;

    use super::*;

    fn at(t0: Instant, seconds: u64) -> Instant {
        t0 + Duration::from_secs(seconds)
    }

    fn appear(model: &mut Model, owner: &str, now: Instant) {
        model.apply(
            Event::Appeared {
                owner: owner.into(),
                bus: format!("org.mpris.MediaPlayer2.{owner}"),
            },
            now,
        );
    }

    fn props(owner: &str, status: Status, title: &str) -> Event {
        Event::Props {
            owner: owner.into(),
            props: Props {
                status: Some(status),
                track: Some(Track {
                    id: format!("/t/{title}"),
                    title: title.into(),
                    artist: "Band".into(),
                    length_us: Some(200_000_000),
                    ..Track::default()
                }),
                ..Props::default()
            },
        }
    }

    fn value<'a>(v: impl Into<Variant<'a>>) -> OwnedVariant {
        OwnedVariant::try_from(v.into()).unwrap()
    }

    #[test]
    fn mpris_nothing_is_shown_while_no_player_is_on_the_bus() {
        let t0 = Instant::now();
        let mut model = Model::default();
        assert_eq!(model.summary(), Summary::default());
        assert!(!model.summary().present);
        appear(&mut model, ":1.5", t0);
        assert!(model.summary().present);
        assert!(model.apply(
            Event::Gone {
                owner: ":1.5".into()
            },
            t0
        ));
        assert!(!model.summary().present);
        assert_eq!(model.summary().glance(), None);
    }

    #[test]
    fn mpris_the_position_runs_on_a_local_clock_while_playing_and_stops_when_paused() {
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.5", t0);
        model.apply(props(":1.5", Status::Playing, "Song"), t0);
        model.apply(
            Event::Position {
                owner: ":1.5".into(),
                us: 10_000_000,
            },
            t0,
        );
        let pos = |model: &Model, s| model.current().unwrap().position_us(at(t0, s));
        assert_eq!(pos(&model, 5), 15_000_000);
        // Pausing freezes it where it was.
        model.apply(props(":1.5", Status::Paused, "Song"), at(t0, 5));
        assert_eq!(pos(&model, 5), 15_000_000);
        assert_eq!(pos(&model, 60), 15_000_000);
        // Playing again carries on from there.
        model.apply(props(":1.5", Status::Playing, "Song"), at(t0, 60));
        assert_eq!(pos(&model, 62), 17_000_000);
    }

    #[test]
    fn mpris_a_rate_no_player_should_send_does_not_stop_the_bar() {
        // `us += (elapsed * rate) as i64` overflowed on an endless or absurd Rate: a panic in a timer, which aborts.
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.5", t0);
        model.apply(props(":1.5", Status::Playing, "Song"), t0);
        model.apply(
            Event::Position {
                owner: ":1.5".into(),
                us: 10_000_000,
            },
            t0,
        );
        let rate = |rate| Event::Props {
            owner: ":1.5".into(),
            props: Props {
                rate: Some(rate),
                ..Props::default()
            },
        };
        let pos = |model: &Model, s| model.current().unwrap().position_us(at(t0, s));
        for odd in [f64::INFINITY, f64::NAN, -1.0, 0.0] {
            model.apply(rate(odd), t0);
            assert_eq!(pos(&model, 5), 15_000_000, "a rate of {odd} counts as 1");
        }
        // Absurdly fast but finite: the position stops at the end of the track (200 s here).
        model.apply(rate(1e300), t0);
        assert_eq!(pos(&model, 5), 200_000_000);
    }

    #[test]
    fn mpris_a_seek_moves_the_clock_and_the_rate_scales_it() {
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.5", t0);
        model.apply(props(":1.5", Status::Playing, "Song"), t0);
        model.apply(
            Event::Seeked {
                owner: ":1.5".into(),
                us: 100_000_000,
            },
            at(t0, 3),
        );
        assert_eq!(model.current().unwrap().position_us(at(t0, 4)), 101_000_000);
        model.apply(
            Event::Props {
                owner: ":1.5".into(),
                props: Props {
                    rate: Some(2.0),
                    ..Props::default()
                },
            },
            at(t0, 4),
        );
        assert_eq!(model.current().unwrap().position_us(at(t0, 6)), 105_000_000);
        // Never past the end of the track.
        assert_eq!(
            model.current().unwrap().position_us(at(t0, 1000)),
            200_000_000
        );
    }

    #[test]
    fn mpris_a_new_track_starts_at_the_beginning_and_a_stop_goes_back_to_it() {
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.5", t0);
        model.apply(props(":1.5", Status::Playing, "One"), t0);
        model.apply(props(":1.5", Status::Playing, "Two"), at(t0, 30));
        assert_eq!(model.current().unwrap().position_us(at(t0, 31)), 1_000_000);
        model.apply(props(":1.5", Status::Stopped, "Two"), at(t0, 40));
        assert_eq!(model.current().unwrap().position_us(at(t0, 50)), 0);
    }

    #[test]
    fn mpris_the_playing_player_wins_and_of_two_paused_the_latest_does() {
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.1", t0);
        appear(&mut model, ":1.2", t0);
        model.apply(props(":1.1", Status::Playing, "A"), at(t0, 1));
        model.apply(props(":1.2", Status::Paused, "B"), at(t0, 2));
        assert_eq!(model.current().unwrap().owner, ":1.1");
        model.apply(props(":1.1", Status::Paused, "A"), at(t0, 3));
        assert_eq!(model.current().unwrap().owner, ":1.1", "paused last");
        model.apply(props(":1.2", Status::Playing, "B"), at(t0, 4));
        assert_eq!(model.current().unwrap().owner, ":1.2");
        model.apply(
            Event::Gone {
                owner: ":1.2".into(),
            },
            at(t0, 5),
        );
        assert_eq!(model.current().unwrap().owner, ":1.1");
    }

    #[test]
    fn mpris_widgets_hear_of_changes_to_what_they_show_and_not_of_the_clock() {
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.5", t0);
        assert!(model.apply(props(":1.5", Status::Playing, "Song"), t0));
        assert!(
            !model.apply(props(":1.5", Status::Playing, "Song"), at(t0, 1)),
            "the same again changes nothing"
        );
        assert!(
            !model.apply(
                Event::Seeked {
                    owner: ":1.5".into(),
                    us: 5
                },
                at(t0, 2)
            ),
            "a seek moves the clock, which the page reads itself"
        );
        assert!(!model.apply(Event::Gone { owner: ":9".into() }, t0));
    }

    #[test]
    fn mpris_the_strip_says_the_track_only_while_playing() {
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.5", t0);
        model.apply(props(":1.5", Status::Playing, "Song"), t0);
        assert_eq!(model.summary().glance().as_deref(), Some("Band – Song"));
        model.apply(props(":1.5", Status::Paused, "Song"), at(t0, 1));
        assert_eq!(model.summary().glance(), None);
        assert_eq!(model.summary().text(), "Band – Song");
    }

    #[test]
    fn mpris_the_summary_carries_the_players_desktop_entry() {
        let (mut model, t0) = (Model::default(), Instant::now());
        appear(&mut model, ":1.5", t0);
        assert_eq!(model.summary().desktop, "");
        let changed = model.apply(
            Event::Desktop {
                owner: ":1.5".into(),
                entry: "spotify".into(),
            },
            t0,
        );
        assert!(changed, "a new entry is a change the island must draw");
        assert_eq!(model.summary().desktop, "spotify");
        assert!(
            !model.apply(
                Event::Desktop {
                    owner: ":1.5".into(),
                    entry: "spotify".into(),
                },
                t0
            ),
            "the same entry again changes nothing"
        );
    }

    #[test]
    fn mpris_text_falls_back_to_the_title_then_the_player_name() {
        let mut s = Summary {
            identity: "Spot".into(),
            ..Summary::default()
        };
        assert_eq!(s.text(), "Spot");
        s.title = "Song".into();
        assert_eq!(s.text(), "Song");
        s.artist = "Band".into();
        assert_eq!(s.text(), "Band – Song");
    }

    /// A model with one player at `bus` playing the track `id`, 200 s long, that says it can seek.
    fn seekable_model(bus: &str, id: &str) -> Model {
        let now = Instant::now();
        let mut model = Model::default();
        model.apply(
            Event::Appeared {
                owner: ":1.1".into(),
                bus: bus.into(),
            },
            now,
        );
        model.apply(
            Event::Props {
                owner: ":1.1".into(),
                props: Props {
                    can_control: Some(true),
                    can_seek: Some(true),
                    track: Some(Track {
                        id: id.into(),
                        length_us: Some(200_000_000),
                        ..Track::default()
                    }),
                    ..Props::default()
                },
            },
            now,
        );
        model
    }

    #[test]
    fn mpris_a_seek_is_only_for_the_track_shown_and_stays_within_it() {
        let mut map = HashMap::new();
        map.insert("CanSeek".to_owned(), value(true));
        assert_eq!(parse_props(&map).can_seek, Some(true));

        let s = seekable_model("org.mpris.MediaPlayer2.a", "/t/1").summary();
        assert!(s.seekable());
        assert_eq!((s.track_id.as_str(), s.can_seek), ("/t/1", true));
        assert_eq!(seek_position(&s, "/t/1", 50_000_000), Some(50_000_000));
        assert_eq!(seek_position(&s, "/t/1", -5), Some(0));
        assert_eq!(
            seek_position(&s, "/t/1", i64::MAX),
            Some(199_000_000),
            "not the very end"
        );
        let mut short = s.clone();
        short.length_us = Some(500_000);
        assert_eq!(seek_position(&short, "/t/1", 400_000), Some(0));
        assert_eq!(seek_position(&s, "/t/2", 5), None, "another track by now");

        let not = |change: fn(&mut Summary)| {
            let mut s = s.clone();
            change(&mut s);
            assert!(!s.seekable(), "{s:?}");
            assert_eq!(seek_position(&s, &s.track_id, 5), None, "{s:?}");
        };
        not(|s| s.can_seek = false);
        not(|s| s.can_control = false);
        not(|s| s.length_us = None);
        not(|s| s.track_id = String::new());
        not(|s| s.track_id = "spotify:track:1".into());
        not(|s| s.track_id = NO_TRACK.into());
    }

    /// A bus daemon of the test's own, stopped when dropped.
    struct Daemon(std::process::Child);

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A player that notes what it was asked to seek to, and then says it is one microsecond short of it.
    struct Fake {
        asked: async_channel::Sender<(String, i64)>,
        position: i64,
    }

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl Fake {
        fn set_position(&mut self, track_id: zbus::ObjectPath<'_>, position: i64) {
            self.position = position - 1;
            let _ = self.asked.try_send((track_id.to_string(), position));
        }

        #[zbus(property)]
        fn position(&self) -> i64 {
            self.position
        }
    }

    #[test]
    fn mpris_a_seek_sends_set_position_and_reads_where_the_player_went() {
        use std::io::BufRead;

        use futures_util::future::{Either, select};

        const NAME: &str = "org.mpris.MediaPlayer2.fake";
        let child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("skipped: no dbus-daemon to run a private bus with");
                return;
            }
            Err(err) => panic!("dbus-daemon: {err}"),
        };
        let mut address = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let _daemon = Daemon(child);
        let address = address.trim();

        let context = gtk::glib::MainContext::new();
        let run = async {
            let (asked, heard) = async_channel::unbounded();
            let _player = zbus::connection::Builder::address(address)
                .name(NAME)
                .serve_at("/org/mpris/MediaPlayer2", Fake { asked, position: 0 })
                .build()
                .await
                .unwrap();
            let connection = zbus::connection::Builder::address(address)
                .build()
                .await
                .unwrap();
            let (events, told) = async_channel::unbounded();
            let model = seekable_model(NAME, "/t/1");
            let hub = Hub {
                summary: Shared::new(model.summary()),
                model: RefCell::new(model),
                connection: RefCell::new(Some(connection)),
                events,
                volume_asks: Rc::default(),
            };
            // A drag begun on a track that is gone sends nothing; past the end stops short of it.
            hub.seek("/t/0", 1_000_000);
            hub.seek("/t/1", 999_000_000);
            assert_eq!(
                heard.recv().await.unwrap(),
                ("/t/1".to_owned(), 199_000_000)
            );
            let Event::Position { owner, us } = told.recv().await.unwrap() else {
                panic!("the position was not read again");
            };
            assert_eq!((owner.as_str(), us), (":1.1", 198_999_999));
            assert!(heard.is_empty(), "one seek only");
        };
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let limit = gtk::glib::timeout_future_seconds(10);
                    let done = select(Box::pin(run), limit).await;
                    assert!(matches!(done, Either::Left(_)), "no answer in ten seconds");
                })
            })
            .unwrap();
    }

    #[test]
    fn mpris_the_clock_reads_as_a_player_shows_it() {
        assert_eq!(clock(-5), "0:00");
        assert_eq!(clock(83_000_000), "1:23");
        assert_eq!(clock(3_723_000_000), "1:02:03");
    }

    #[test]
    fn mpris_metadata_is_read_whatever_the_integer_type_and_artist_shape() {
        let mut map = HashMap::new();
        map.insert("xesam:title".to_owned(), value("Song"));
        map.insert(
            "xesam:artist".to_owned(),
            value(vec!["A".to_owned(), "B".to_owned()]),
        );
        map.insert("xesam:album".to_owned(), value("Album"));
        map.insert("mpris:length".to_owned(), value(215_000_000_i64));
        map.insert(
            "mpris:trackid".to_owned(),
            value(zbus::ObjectPath::try_from("/track/1").unwrap()),
        );
        let track = parse_metadata(&map);
        assert_eq!(track.title, "Song");
        assert_eq!(track.artist, "A, B");
        assert_eq!(track.album, "Album");
        assert_eq!(track.length_us, Some(215_000_000));
        assert_eq!(track.id, "/track/1");
        // A single string for the artist, an unsigned length, a string id.
        map.insert("xesam:artist".to_owned(), value("Solo"));
        map.insert("mpris:length".to_owned(), value(7_u64));
        map.insert("mpris:trackid".to_owned(), value("x"));
        let track = parse_metadata(&map);
        assert_eq!(
            (track.artist.as_str(), track.length_us, track.id.as_str()),
            ("Solo", Some(7), "x")
        );
        assert_eq!(parse_metadata(&HashMap::new()), Track::default());
    }

    #[test]
    fn mpris_properties_are_read_from_getall_and_from_changes() {
        let mut meta = HashMap::new();
        meta.insert("xesam:title".to_owned(), value("Song"));
        let mut map = HashMap::new();
        map.insert("PlaybackStatus".to_owned(), value("Playing"));
        map.insert("Rate".to_owned(), value(1.5_f64));
        map.insert("CanGoNext".to_owned(), value(true));
        map.insert(
            "Metadata".to_owned(),
            value(Variant::from(zbus::Dict::from(meta))),
        );
        let got = parse_props(&map);
        assert_eq!(got.status, Some(Status::Playing));
        assert_eq!(got.rate, Some(1.5));
        assert_eq!(got.can_next, Some(true));
        assert_eq!(got.can_previous, None);
        assert_eq!(got.track.unwrap().title, "Song");
        assert_eq!(parse_props(&HashMap::new()), Props::default());
    }

    fn kinds(events: &[Event]) -> Vec<String> {
        events
            .iter()
            .map(|e| match e {
                Event::Appeared { owner, bus } => format!("appeared {owner} {bus}"),
                Event::Gone { owner } => format!("gone {owner}"),
                Event::Props { owner, .. } => format!("props {owner}"),
                Event::Seeked { owner, us } => format!("seeked {owner} {us}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn mpris_only_names_in_the_namespace_mean_anything_when_their_owner_changes() {
        let (told, read) = owner_change("org.freedesktop.Notifications", "", ":1.9");
        assert!(told.is_empty() && read.is_none());
        let (told, read) = owner_change("org.mpris.MediaPlayer2.mpv", "", ":1.5");
        assert_eq!(kinds(&told), ["appeared :1.5 org.mpris.MediaPlayer2.mpv"]);
        assert_eq!(read.as_deref(), Some(":1.5"));
        let (told, read) = owner_change("org.mpris.MediaPlayer2.mpv", ":1.5", "");
        assert_eq!(kinds(&told), ["gone :1.5"]);
        assert_eq!(read, None, "nothing to read from a player that left");
        let (told, read) = owner_change("org.mpris.MediaPlayer2.mpv", ":1.5", ":1.6");
        assert_eq!(
            kinds(&told),
            ["gone :1.5", "appeared :1.6 org.mpris.MediaPlayer2.mpv"]
        );
        assert_eq!(read.as_deref(), Some(":1.6"));
    }

    #[test]
    fn mpris_only_two_signals_at_the_path_are_heard() {
        assert_eq!(
            signal_kind("org.freedesktop.DBus.Properties", "PropertiesChanged"),
            Some(Signal::PropertiesChanged)
        );
        assert_eq!(signal_kind(PLAYER, "Seeked"), Some(Signal::Seeked));
        assert_eq!(signal_kind(PLAYER, "TrackListReplaced"), None);
        assert_eq!(
            signal_kind("org.freedesktop.DBus.Properties", "Other"),
            None
        );
    }

    #[test]
    fn mpris_a_property_change_is_read_again_only_for_a_new_track_or_when_the_player_did_not_say() {
        let status = HashMap::from([("PlaybackStatus".to_owned(), value("Paused"))]);
        let (told, read) = properties_changed(":1.5", PLAYER, &status, &[]);
        assert_eq!(kinds(&told), ["props :1.5"]);
        assert!(!read, "a pause is clock enough");
        let meta = HashMap::from([(
            "Metadata".to_owned(),
            value(Variant::from(zbus::Dict::from(HashMap::<
                String,
                OwnedVariant,
            >::new()))),
        )]);
        assert!(
            properties_changed(":1.5", PLAYER, &meta, &[]).1,
            "a new track"
        );
        let (_, read) = properties_changed(":1.5", PLAYER, &status, &["Metadata".to_owned()]);
        assert!(read, "invalidated: ask");
        let (told, read) = properties_changed(":1.5", ROOT, &status, &[]);
        assert!(told.is_empty() && !read, "another interface of the player");
    }

    #[test]
    fn mpris_a_player_that_keeps_its_volume_after_being_asked_is_marked() {
        // A browser's player takes a write of `Volume` without an error and keeps 1.0: the slider must not go back to
        // that, and must not pretend.
        assert!(ignores_volume(40, 1.0));
        assert!(!ignores_volume(40, 0.4));
        assert!(!ignores_volume(40, 0.42), "a player may round to its steps");
        assert!(!ignores_volume(100, 1.0), "asked for what it already had");
        assert!(ignores_volume(0, 1.0));

        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.5", t0);
        let told = |volume| Event::Props {
            owner: ":1.5".into(),
            props: Props {
                can_control: Some(true),
                volume: Some(volume),
                ..Props::default()
            },
        };
        model.apply(told(1.0), t0);
        assert!(!model.summary().volume_ignored);
        let checked = |asked, read| Event::VolumeChecked {
            bus: "org.mpris.MediaPlayer2.:1.5".into(),
            asked,
            read,
        };
        // Asked for 40, still 1.0: marked, and the summary says so (a change the page must hear of).
        assert!(model.apply(checked(40, 1.0), t0));
        assert!(model.summary().volume_ignored);
        assert_eq!(model.summary().volume, Some(100));
        // A player that took it is not marked (and a mark does not stay when a later check shows it took one).
        assert!(model.apply(checked(40, 0.4), t0));
        assert!(!model.summary().volume_ignored);
        assert_eq!(model.summary().volume, Some(40));
        // An answer from a player that is gone is nothing.
        let gone = Event::VolumeChecked {
            bus: "org.mpris.MediaPlayer2.other".into(),
            asked: 10,
            read: 1.0,
        };
        assert!(!model.apply(gone, t0));
    }

    #[test]
    fn mpris_the_cover_url_and_the_volume_are_read_and_reach_the_summary() {
        let mut meta = HashMap::new();
        meta.insert("mpris:artUrl".to_owned(), value("file:///tmp/cover.png"));
        assert_eq!(parse_metadata(&meta).art_url, "file:///tmp/cover.png");
        assert_eq!(parse_metadata(&HashMap::new()).art_url, "");

        let map = HashMap::from([("Volume".to_owned(), value(0.4_f64))]);
        assert_eq!(parse_props(&map).volume, Some(0.4));
        assert_eq!(parse_props(&HashMap::new()).volume, None);

        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.2", t0);
        assert_eq!(model.summary().volume, None);
        let changed = model.apply(
            Event::Props {
                owner: ":1.2".into(),
                props: Props {
                    volume: Some(0.4),
                    track: Some(Track {
                        art_url: "file:///a.png".into(),
                        ..Track::default()
                    }),
                    ..Props::default()
                },
            },
            t0,
        );
        assert!(changed);
        let summary = model.summary();
        assert_eq!(summary.volume, Some(40));
        assert_eq!(summary.art_url, "file:///a.png");
        // A change that does not say the volume keeps it.
        model.apply(
            Event::Props {
                owner: ":1.2".into(),
                props: Props::default(),
            },
            t0,
        );
        assert_eq!(model.summary().volume, Some(40));
    }

    #[test]
    fn mpris_the_slider_is_a_percent_clamped_to_the_range() {
        assert_eq!(volume_percent(0.0), 0);
        assert_eq!(volume_percent(0.555), 56);
        assert_eq!(volume_percent(1.4), 100);
        assert_eq!(volume_percent(-0.2), 0);
        assert_eq!(volume_from_percent(25), 0.25);
        assert_eq!(volume_from_percent(250), 1.0);
    }

    #[test]
    fn mpris_the_remaining_time_counts_down_to_the_end_and_is_nothing_without_a_length() {
        assert_eq!(remaining(0, Some(189_000_000)), "\u{2212}3:09");
        assert_eq!(remaining(60_000_000, Some(189_000_000)), "\u{2212}2:09");
        assert_eq!(remaining(189_000_000, Some(189_000_000)), "\u{2212}0:00");
        // A position past the end, or before the start, stays inside the track.
        assert_eq!(remaining(500_000_000, Some(189_000_000)), "\u{2212}0:00");
        assert_eq!(remaining(-5, Some(60_000_000)), "\u{2212}1:00");
        assert_eq!(remaining(0, Some(3_725_000_000)), "\u{2212}1:02:05");
        assert_eq!(remaining(5, None), "");
        assert_eq!(remaining(5, Some(0)), "");
    }

    #[test]
    fn mpris_lyrics_are_the_astext_of_the_metadata_and_empty_when_there_are_none() {
        let mut map = HashMap::new();
        assert_eq!(parse_metadata(&map).lyrics, "");
        map.insert("xesam:asText".to_owned(), value("  Line one\nLine two\n\n"));
        assert_eq!(parse_metadata(&map).lyrics, "Line one\nLine two");
    }

    fn item(id: &str, title: &str) -> HashMap<String, OwnedVariant> {
        HashMap::from([
            (
                "mpris:trackid".to_owned(),
                value(zbus::ObjectPath::try_from(id.to_owned()).unwrap()),
            ),
            ("xesam:title".to_owned(), value(title)),
        ])
    }

    #[test]
    fn mpris_a_list_of_tracks_keeps_the_ones_that_have_a_name_and_up_next_is_what_follows_the_current()
     {
        let mut nameless = item("/t/9", "");
        nameless.remove("xesam:title");
        let queue = parse_queue(&[
            item("/t/1", "One"),
            item("/t/2", "Two"),
            nameless,
            item("/t/3", "Three"),
        ]);
        assert_eq!(
            queue.iter().map(|q| q.title.as_str()).collect::<Vec<_>>(),
            ["One", "Two", "Three"]
        );
        assert_eq!(up_next(&queue, "/t/1"), ["Two", "Three"]);
        assert_eq!(up_next(&queue, "/t/3"), Vec::<String>::new());
        // A track that is not in the list (or no id): the whole list is what is to come.
        assert_eq!(up_next(&queue, "/t/x"), ["One", "Two", "Three"]);
        assert_eq!(up_next(&queue, ""), ["One", "Two", "Three"]);
        assert_eq!(up_next(&[], "/t/1"), Vec::<String>::new());
        let long: Vec<QueueItem> = (0..30)
            .map(|n| QueueItem {
                id: format!("/t/{n}"),
                title: n.to_string(),
            })
            .collect();
        assert_eq!(up_next(&long, "/t/0").len(), UP_NEXT);
    }

    #[test]
    fn mpris_the_summary_lists_the_players_the_lyrics_and_what_is_up_next() {
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.5", t0);
        model.apply(props(":1.5", Status::Playing, "One"), t0);
        assert_eq!(model.summary().up_next, Vec::<String>::new());
        let queue = vec![
            QueueItem {
                id: "/t/One".into(),
                title: "One".into(),
            },
            QueueItem {
                id: "/t/Two".into(),
                title: "Two".into(),
            },
        ];
        assert!(model.apply(
            Event::Queue {
                owner: ":1.5".into(),
                queue
            },
            t0
        ));
        let summary = model.summary();
        assert_eq!(summary.up_next, ["Two"]);
        assert_eq!(summary.players.len(), 1);
        assert_eq!(summary.players[0].bus, "org.mpris.MediaPlayer2.:1.5");
    }

    #[test]
    fn mpris_a_chosen_player_is_shown_while_it_is_there_and_the_playing_one_after() {
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, "a", t0);
        appear(&mut model, "b", t0);
        model.apply(props("a", Status::Playing, "Alpha"), t0);
        model.apply(props("b", Status::Paused, "Beta"), t0);
        assert_eq!(model.summary().title, "Alpha");
        assert_eq!(model.summary().players.len(), 2);
        assert!(model.pin(Some("org.mpris.MediaPlayer2.b".into())));
        assert_eq!(model.summary().title, "Beta");
        // Choosing what is shown again changes nothing.
        assert!(!model.pin(Some("org.mpris.MediaPlayer2.b".into())));
        // The chosen player leaves: the one playing is shown.
        model.apply(Event::Gone { owner: "b".into() }, t0);
        assert_eq!(model.summary().title, "Alpha");
        // A name that is not on the bus chooses nothing.
        assert!(!model.pin(Some("org.mpris.MediaPlayer2.zzz".into())));
        model.pin(None);
        assert_eq!(model.summary().title, "Alpha");
    }

    #[test]
    fn mpris_the_lists_signals_and_property_changes_read_the_player_again() {
        for member in ["TrackAdded", "TrackRemoved", "TrackListReplaced"] {
            assert_eq!(signal_kind(TRACKLIST, member), Some(Signal::Queue));
        }
        assert_eq!(signal_kind(TRACKLIST, "TrackMetadataChanged"), None);
        let changed = HashMap::from([("Tracks".to_owned(), value(Vec::<String>::new()))]);
        let (events, read) = properties_changed(":1.5", TRACKLIST, &changed, &[]);
        assert!(events.is_empty() && read);
        let (events, read) = properties_changed(
            ":1.5",
            TRACKLIST,
            &HashMap::new(),
            &["CanEditTracks".to_owned()],
        );
        assert!(events.is_empty() && !read);
    }

    #[test]
    fn mpris_shuffle_is_read_from_properties_and_is_nothing_for_a_player_without_it() {
        let mut map = HashMap::new();
        assert_eq!(parse_props(&map).shuffle, None);
        map.insert("Shuffle".to_owned(), value(true));
        assert_eq!(parse_props(&map).shuffle, Some(true));
        let t0 = Instant::now();
        let mut model = Model::default();
        appear(&mut model, ":1.5", t0);
        model.apply(props(":1.5", Status::Playing, "One"), t0);
        assert_eq!(model.summary().shuffle, None, "the player has not said");
        let on = |shuffle| Event::Props {
            owner: ":1.5".into(),
            props: Props {
                shuffle: Some(shuffle),
                ..Props::default()
            },
        };
        assert!(model.apply(on(true), t0));
        assert_eq!(model.summary().shuffle, Some(true));
        assert!(model.apply(on(false), t0));
        assert_eq!(model.summary().shuffle, Some(false));
        // A change of something else does not forget it.
        model.apply(props(":1.5", Status::Paused, "One"), t0);
        assert_eq!(model.summary().shuffle, Some(false));
    }
}
