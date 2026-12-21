//! The player on the session bus as an MPRIS player, so that the bar, `playerctl` and the media keys can see and drive
//! it. The name `org.mpris.MediaPlayer2.autark_player.instance<pid>` is taken when the first thing is opened, not
//! before: a player with nothing open is not "now playing".
//!
//! The window tells this module when something changes (it never polls); this module keeps a copy of the state that the
//! bus thread can read, tells the bus what differs, and runs what the bus asks on the main thread through a channel.
//! The position is not announced as it moves: clients work it out from `Position` and `Seeked`.
//!
//! The idea of exporting the player this way is how MPRIS is meant to be used; no code of Vorssaint (GPL-3.0) is used.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use gtk::glib;
use zbus::object_server::SignalEmitter;
use zbus::{ObjectPath, OwnedVariant, Variant};

const PATH: &str = "/org/mpris/MediaPlayer2";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

/// What the exporter needs from a player window.
pub trait Deck {
    /// Whether anything is open.
    fn is_open(&self) -> bool;
    fn uri(&self) -> String;
    fn title(&self) -> String;
    fn playing(&self) -> bool;
    fn position_ms(&self) -> Option<i64>;
    fn duration_ms(&self) -> Option<i64>;
    fn set_play(&self, playing: bool);
    fn seek_to(&self, ms: i64);
    fn raise(&self);
    fn quit(&self);
}

/// What the window says happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Playing, paused, opened or closed.
    State,
    /// The position jumped to this many milliseconds. The target is what was asked of the pipeline: asking it for the
    /// position straight after would still give the old one.
    Seeked(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Playing,
    Paused,
    Stopped,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Status::Playing => "Playing",
            Status::Paused => "Paused",
            Status::Stopped => "Stopped",
        }
    }
}

/// The copy the bus thread reads.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub status: Status,
    pub uri: String,
    pub title: String,
    pub length_us: Option<i64>,
    /// Where the media was at `since`.
    position_us: i64,
    since: Instant,
    /// Which track this is, so that a `SetPosition` for an earlier one is ignored.
    pub track_no: u32,
}

impl State {
    fn empty(now: Instant) -> State {
        State {
            status: Status::Stopped,
            uri: String::new(),
            title: String::new(),
            length_us: None,
            position_us: 0,
            since: now,
            track_no: 0,
        }
    }

    /// Reads the deck at `now`. The track number is the previous one, or the next if the media is another.
    fn read(deck: &dyn Deck, previous: &State, now: Instant, seeked: Option<i64>) -> State {
        if !deck.is_open() {
            return State {
                track_no: previous.track_no,
                ..State::empty(now)
            };
        }
        let uri = deck.uri();
        State {
            status: if deck.playing() {
                Status::Playing
            } else {
                Status::Paused
            },
            track_no: previous.track_no + u32::from(uri != previous.uri),
            uri,
            title: deck.title(),
            length_us: deck.duration_ms().map(|ms| ms * 1000),
            position_us: seeked.or_else(|| deck.position_ms()).unwrap_or(0) * 1000,
            since: now,
        }
    }

    pub fn position_us(&self, now: Instant) -> i64 {
        let mut us = self.position_us;
        if self.status == Status::Playing {
            us += now.saturating_duration_since(self.since).as_micros() as i64;
        }
        match self.length_us {
            Some(length) => us.clamp(0, length),
            None => us.max(0),
        }
    }

    pub fn track_id(&self) -> String {
        if self.status == Status::Stopped {
            NO_TRACK.to_owned()
        } else {
            format!("/org/autark/Player/track/{}", self.track_no)
        }
    }

    fn open(&self) -> bool {
        self.status != Status::Stopped
    }

    /// `Metadata`: empty when nothing is open.
    pub fn metadata(&self) -> HashMap<String, OwnedVariant> {
        let mut map = HashMap::new();
        if !self.open() {
            return map;
        }
        let mut put = |key: &str, value: Variant<'_>| {
            if let Ok(value) = OwnedVariant::try_from(value) {
                map.insert(key.to_owned(), value);
            }
        };
        if let Ok(path) = ObjectPath::try_from(self.track_id()) {
            put("mpris:trackid", Variant::from(path));
        }
        put("xesam:title", Variant::from(self.title.clone()));
        put("xesam:url", Variant::from(self.uri.clone()));
        if let Some(length) = self.length_us {
            put("mpris:length", Variant::from(length));
        }
        map
    }
}

/// Which properties differ between two states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Differs {
    pub status: bool,
    pub metadata: bool,
    pub can: bool,
}

pub fn differs(old: &State, new: &State) -> Differs {
    Differs {
        status: old.status != new.status,
        metadata: old.track_no != new.track_no
            || old.uri != new.uri
            || old.title != new.title
            || old.length_us != new.length_us
            || old.open() != new.open(),
        can: old.open() != new.open() || (old.length_us.is_some() != new.length_us.is_some()),
    }
}

/// Where `Seek(offset)` goes, from `position`: inside the media (past the end is the end).
pub fn seek_target(position_us: i64, offset_us: i64, length_us: Option<i64>) -> i64 {
    let target = position_us.saturating_add(offset_us).max(0);
    length_us.map_or(target, |length| target.min(length))
}

/// Where `SetPosition(track, position)` goes: nowhere if it is for another track or outside the media.
pub fn set_position_target(track: &str, state: &State, position_us: i64) -> Option<i64> {
    let inside = position_us >= 0 && state.length_us.is_none_or(|length| position_us <= length);
    (state.open() && track == state.track_id() && inside).then_some(position_us)
}

/// What the bus asks of the window.
#[derive(Debug, PartialEq, Eq)]
enum Request {
    Play(bool),
    PlayPause,
    Stop,
    Seek(i64),
    SetPosition(String, i64),
    Raise,
    Quit,
}

type Shared = Arc<Mutex<State>>;

fn read(state: &Shared) -> State {
    state
        .lock()
        .map(|s| s.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

struct Root {
    requests: async_channel::Sender<Request>,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    async fn raise(&self) {
        let _ = self.requests.send(Request::Raise).await;
    }

    async fn quit(&self) {
        let _ = self.requests.send(Request::Quit).await;
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> &str {
        "Player"
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<&str> {
        vec!["file", "http", "https"]
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<&str> {
        Vec::new()
    }
}

struct Remote {
    state: Shared,
    requests: async_channel::Sender<Request>,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Remote {
    async fn next(&self) {}

    async fn previous(&self) {}

    async fn pause(&self) {
        let _ = self.requests.send(Request::Play(false)).await;
    }

    async fn play_pause(&self) {
        let _ = self.requests.send(Request::PlayPause).await;
    }

    async fn stop(&self) {
        let _ = self.requests.send(Request::Stop).await;
    }

    async fn play(&self) {
        let _ = self.requests.send(Request::Play(true)).await;
    }

    async fn seek(&self, offset: i64) {
        let _ = self.requests.send(Request::Seek(offset)).await;
    }

    async fn set_position(&self, track: ObjectPath<'_>, position: i64) {
        let _ = self
            .requests
            .send(Request::SetPosition(track.to_string(), position))
            .await;
    }

    async fn open_uri(&self, _uri: &str) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::NotSupported(
            "open it from the window".into(),
        ))
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> &'static str {
        read(&self.state).status.name()
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedVariant> {
        read(&self.state).metadata()
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        1.0
    }

    /// Worked out from the clock when asked; it is not announced as it moves.
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        read(&self.state).position_us(Instant::now())
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        read(&self.state).open()
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        read(&self.state).open()
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        read(&self.state).open()
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

enum Link {
    Down,
    Connecting,
    Up(zbus::Connection),
}

struct Exporter {
    state: Shared,
    /// The window the bus drives: the one that last played, or the only one.
    deck: RefCell<Option<Weak<dyn Deck>>>,
    link: RefCell<Link>,
}

thread_local!(static EXPORT: Rc<Exporter> = Exporter::new(Link::Down));

/// The window says something changed. It becomes the one the bus drives if it plays, or if the one before is gone or
/// not playing.
pub fn changed(deck: &Weak<dyn Deck>, change: Change) {
    EXPORT.with(Rc::clone).changed(deck, change);
}

impl Exporter {
    fn new(link: Link) -> Rc<Exporter> {
        Rc::new(Exporter {
            state: Arc::new(Mutex::new(State::empty(Instant::now()))),
            deck: RefCell::new(None),
            link: RefCell::new(link),
        })
    }

    fn changed(self: &Rc<Self>, deck: &Weak<dyn Deck>, change: Change) {
        let Some(strong) = deck.upgrade() else { return };
        let current = self.deck.borrow().as_ref().and_then(Weak::upgrade);
        let same = current
            .as_ref()
            .is_some_and(|c| std::ptr::addr_eq(Rc::as_ptr(c), Rc::as_ptr(&strong)));
        let takes = same || strong.playing() || current.is_none_or(|c| !c.playing());
        if !takes {
            return;
        }
        *self.deck.borrow_mut() = Some(deck.clone());
        self.refresh(&*strong, change);
    }

    fn refresh(self: &Rc<Self>, deck: &dyn Deck, change: Change) {
        let now = Instant::now();
        let old = read(&self.state);
        let seeked = match change {
            Change::Seeked(ms) => Some(ms),
            Change::State => None,
        };
        let new = State::read(deck, &old, now, seeked);
        let differs = differs(&old, &new);
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = new.clone();
        let link = self.link.borrow();
        match &*link {
            Link::Down if new.open() => {
                drop(link);
                *self.link.borrow_mut() = Link::Connecting;
                self.connect();
            }
            Link::Up(connection) => {
                let seeked = seeked.map(|_| new.position_us(now));
                let connection = connection.clone();
                glib::spawn_future_local(async move {
                    if let Err(err) = announce(&connection, differs, seeked).await {
                        eprintln!("mpris: {err}");
                    }
                });
            }
            _ => {}
        }
    }

    /// Takes the name and serves the two interfaces, then answers what the bus asks.
    fn connect(self: &Rc<Self>) {
        let (requests, received) = async_channel::unbounded();
        let me = self.clone();
        glib::spawn_future_local(async move {
            let name = format!(
                "org.mpris.MediaPlayer2.autark_player.instance{}",
                std::process::id()
            );
            let connection = zbus::connection::Builder::session()
                .name(name)
                .serve_at(
                    PATH,
                    Root {
                        requests: requests.clone(),
                    },
                )
                .serve_at(
                    PATH,
                    Remote {
                        state: me.state.clone(),
                        requests,
                    },
                )
                .build()
                .await;
            let connection = match connection {
                Ok(connection) => connection,
                Err(err) => {
                    eprintln!("player: not on the bus as an MPRIS player: {err}");
                    *me.link.borrow_mut() = Link::Down;
                    return;
                }
            };
            *me.link.borrow_mut() = Link::Up(connection);
            while let Ok(request) = received.recv().await {
                me.run(request);
            }
        });
    }

    fn run(&self, request: Request) {
        let Some(deck) = self.deck.borrow().as_ref().and_then(Weak::upgrade) else {
            return;
        };
        let state = read(&self.state);
        // The clock of the state, which a seek has just set: the pipeline would still give the position before it.
        let now = state.position_us(Instant::now());
        match request {
            Request::Play(playing) => deck.set_play(playing),
            Request::PlayPause => deck.set_play(!deck.playing()),
            Request::Stop => {
                deck.set_play(false);
                deck.seek_to(0);
            }
            Request::Seek(offset) => {
                deck.seek_to(seek_target(now, offset, state.length_us) / 1000);
            }
            Request::SetPosition(track, us) => {
                if let Some(us) = set_position_target(&track, &state, us) {
                    deck.seek_to(us / 1000);
                }
            }
            Request::Raise => deck.raise(),
            Request::Quit => deck.quit(),
        }
    }
}

async fn announce(
    connection: &zbus::Connection,
    differs: Differs,
    seeked: Option<i64>,
) -> zbus::Result<()> {
    let object = connection
        .object_server()
        .interface::<_, Remote>(PATH)
        .await?;
    let emitter = object.signal_emitter();
    let remote = object.get().await;
    if differs.status {
        remote.playback_status_changed(emitter).await?;
    }
    if differs.metadata {
        remote.metadata_changed(emitter).await?;
    }
    if differs.can {
        remote.can_play_changed(emitter).await?;
        remote.can_pause_changed(emitter).await?;
        remote.can_seek_changed(emitter).await?;
    }
    if let Some(us) = seeked {
        Remote::seeked(emitter, us).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use super::*;

    fn state(status: Status, length_us: Option<i64>, position_us: i64, since: Instant) -> State {
        State {
            status,
            uri: "file:///a.mp3".into(),
            title: "a.mp3".into(),
            length_us,
            position_us,
            since,
            track_no: 3,
        }
    }

    #[test]
    fn mpris_the_exported_position_runs_while_playing_and_holds_when_paused() {
        let t0 = Instant::now();
        let later = t0 + Duration::from_secs(4);
        let playing = state(Status::Playing, Some(60_000_000), 10_000_000, t0);
        assert_eq!(playing.position_us(later), 14_000_000);
        let paused = State {
            status: Status::Paused,
            ..playing.clone()
        };
        assert_eq!(paused.position_us(later), 10_000_000);
        assert_eq!(
            playing.position_us(t0 + Duration::from_secs(900)),
            60_000_000
        );
    }

    #[test]
    fn mpris_a_seek_stays_inside_the_media() {
        assert_eq!(
            seek_target(10_000_000, 5_000_000, Some(60_000_000)),
            15_000_000
        );
        assert_eq!(seek_target(10_000_000, -30_000_000, Some(60_000_000)), 0);
        assert_eq!(
            seek_target(50_000_000, 30_000_000, Some(60_000_000)),
            60_000_000
        );
        assert_eq!(seek_target(1, 2, None), 3);
        assert_eq!(seek_target(i64::MAX, 5, None), i64::MAX);
    }

    #[test]
    fn mpris_set_position_is_for_this_track_and_inside_it() {
        let s = state(Status::Paused, Some(60_000_000), 0, Instant::now());
        let id = s.track_id();
        assert_eq!(set_position_target(&id, &s, 5_000_000), Some(5_000_000));
        assert_eq!(
            set_position_target("/org/autark/Player/track/2", &s, 5),
            None
        );
        assert_eq!(set_position_target(&id, &s, 61_000_000), None);
        assert_eq!(set_position_target(&id, &s, -1), None);
        let closed = state(Status::Stopped, None, 0, Instant::now());
        assert_eq!(set_position_target(&closed.track_id(), &closed, 0), None);
    }

    #[test]
    fn mpris_nothing_is_said_about_a_track_when_nothing_is_open() {
        let t0 = Instant::now();
        let closed = State::empty(t0);
        assert!(closed.metadata().is_empty());
        assert_eq!(closed.track_id(), NO_TRACK);
        let open = state(Status::Playing, Some(5_000_000), 0, t0).metadata();
        for key in ["mpris:trackid", "xesam:title", "xesam:url", "mpris:length"] {
            assert!(open.contains_key(key), "{key}");
        }
    }

    #[test]
    fn mpris_only_what_differs_is_announced() {
        let t0 = Instant::now();
        let playing = state(Status::Playing, Some(5_000_000), 0, t0);
        let paused = State {
            status: Status::Paused,
            ..playing.clone()
        };
        assert_eq!(
            differs(&playing, &paused),
            Differs {
                status: true,
                ..Differs::default()
            }
        );
        assert_eq!(differs(&playing, &playing.clone()), Differs::default());
        let next = State {
            track_no: 4,
            title: "b.mp3".into(),
            ..playing.clone()
        };
        assert!(differs(&playing, &next).metadata);
        let closed = State::empty(t0);
        let d = differs(&playing, &closed);
        assert!(d.status && d.metadata && d.can);
    }

    /// A window that can be asked what it plays and told what to do, and remembers what it was told.
    struct Fake {
        open: Cell<bool>,
        playing: Cell<bool>,
        uri: &'static str,
        position_ms: Cell<i64>,
        calls: RefCell<Vec<String>>,
    }

    impl Deck for Fake {
        fn is_open(&self) -> bool {
            self.open.get()
        }
        fn uri(&self) -> String {
            self.uri.into()
        }
        fn title(&self) -> String {
            "t".into()
        }
        fn playing(&self) -> bool {
            self.playing.get()
        }
        fn position_ms(&self) -> Option<i64> {
            Some(self.position_ms.get())
        }
        fn duration_ms(&self) -> Option<i64> {
            Some(9000)
        }
        fn set_play(&self, playing: bool) {
            self.playing.set(playing);
            self.calls.borrow_mut().push(format!("play {playing}"));
        }
        fn seek_to(&self, ms: i64) {
            self.calls.borrow_mut().push(format!("seek {ms}"));
        }
        fn raise(&self) {
            self.calls.borrow_mut().push("raise".into());
        }
        fn quit(&self) {
            self.calls.borrow_mut().push("quit".into());
        }
    }

    fn fake(open: bool, playing: bool, uri: &'static str) -> Rc<Fake> {
        Rc::new(Fake {
            open: Cell::new(open),
            playing: Cell::new(playing),
            uri,
            position_ms: Cell::new(2000),
            calls: RefCell::default(),
        })
    }

    fn weak(deck: &Rc<Fake>) -> Weak<dyn Deck> {
        let deck: Rc<dyn Deck> = deck.clone();
        Rc::downgrade(&deck)
    }

    /// An exporter that is not on a bus: what it would tell the bus is the state it keeps.
    fn exporter() -> Rc<Exporter> {
        Exporter::new(Link::Connecting)
    }

    #[test]
    fn mpris_the_state_follows_the_window_and_counts_tracks_by_address() {
        let t0 = Instant::now();
        let a = fake(true, true, "file:///a");
        let first = State::read(&*a, &State::empty(t0), t0, None);
        assert_eq!(first.status, Status::Playing);
        assert_eq!(
            (first.position_us, first.length_us, first.track_no),
            (2_000_000, Some(9_000_000), 1)
        );
        let paused = State::read(&*fake(true, false, "file:///a"), &first, t0, None);
        assert_eq!((paused.status, paused.track_no), (Status::Paused, 1));
        let other = State::read(&*fake(true, true, "file:///b"), &paused, t0, None);
        assert_eq!(other.track_no, 2);
        let closed = State::read(&*fake(false, false, ""), &other, t0, None);
        assert_eq!((closed.status, closed.track_no), (Status::Stopped, 2));
    }

    #[test]
    fn mpris_stop_pauses_and_goes_back_to_the_start() {
        let exporter = exporter();
        let deck = fake(true, true, "file:///a");
        exporter.changed(&weak(&deck), Change::State);
        exporter.run(Request::Stop);
        assert_eq!(*deck.calls.borrow(), ["play false", "seek 0"]);
    }

    #[test]
    fn mpris_set_position_for_a_stale_track_is_ignored() {
        let exporter = exporter();
        let deck = fake(true, false, "file:///a");
        exporter.changed(&weak(&deck), Change::State);
        let id = read(&exporter.state).track_id();
        exporter.run(Request::SetPosition(
            "/org/autark/Player/track/99".into(),
            1_000_000,
        ));
        exporter.run(Request::SetPosition(id.clone(), 99_000_000));
        assert!(deck.calls.borrow().is_empty(), "stale or outside: nothing");
        exporter.run(Request::SetPosition(id, 4_000_000));
        assert_eq!(*deck.calls.borrow(), ["seek 4000"]);
    }

    #[test]
    fn mpris_a_seek_goes_from_where_the_state_is_and_stays_inside() {
        let exporter = exporter();
        let deck = fake(true, false, "file:///a");
        exporter.changed(&weak(&deck), Change::State);
        exporter.run(Request::Seek(3_000_000));
        exporter.run(Request::Seek(-10_000_000));
        exporter.run(Request::Seek(60_000_000));
        assert_eq!(*deck.calls.borrow(), ["seek 5000", "seek 0", "seek 9000"]);
    }

    #[test]
    fn mpris_a_seek_is_anchored_on_its_target_not_on_the_pipeline() {
        let exporter = exporter();
        // The pipeline still says 2 s straight after the seek to 7 s.
        let deck = fake(true, false, "file:///a");
        exporter.changed(&weak(&deck), Change::State);
        exporter.changed(&weak(&deck), Change::Seeked(7000));
        assert_eq!(read(&exporter.state).position_us(Instant::now()), 7_000_000);
        exporter.run(Request::Seek(1_000_000));
        assert_eq!(*deck.calls.borrow(), ["seek 8000"]);
    }

    #[test]
    fn mpris_the_bus_drives_the_window_that_plays() {
        let exporter = exporter();
        let first = fake(true, true, "file:///a");
        let second = fake(true, false, "file:///b");
        exporter.changed(&weak(&first), Change::State);
        exporter.changed(&weak(&second), Change::State);
        assert_eq!(
            read(&exporter.state).uri,
            "file:///a",
            "one that plays is kept"
        );
        exporter.run(Request::Raise);
        assert_eq!(*first.calls.borrow(), ["raise"]);
        // The other starts playing: it is the one now.
        second.playing.set(true);
        exporter.changed(&weak(&second), Change::State);
        assert_eq!(read(&exporter.state).uri, "file:///b");
        exporter.run(Request::PlayPause);
        assert_eq!(*second.calls.borrow(), ["play false"]);
        // A window that is gone leaves the next to speak in its place.
        drop(second);
        let third = fake(true, false, "file:///c");
        exporter.changed(&weak(&third), Change::State);
        assert_eq!(read(&exporter.state).uri, "file:///c");
        exporter.run(Request::Quit);
        assert_eq!(*third.calls.borrow(), ["quit"]);
    }
}
