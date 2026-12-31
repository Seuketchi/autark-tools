//! The music page: what plays, the player it comes from, a progress bar (a slider where the player can seek) with what is
//! left, previous / play-pause / next,
//! the volume with the output to use, and Lyrics and Up next where the player has them. The widgets are made once and a new
//! [`Summary`] only changes the labels that differ. The position comes from the local clock in [`crate::mpris`]; a
//! one-second timer runs only while the card is open on this page and the track is playing, so nothing wakes up at
//! idle.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;

use autark_common::audio::{self, Snapshot};

use super::PageEvent;
use super::mixer;
use super::tiles::{self, Events, Throttle};
use crate::mpris::{self, Command, Hub, Summary};

pub const PAGE: &str = "music";

pub struct Page {
    pub widget: gtk::Box,
    /// Every place the cover shows: the card, its face, and the closed capsule's sign (see [`Page::add_art`]).
    arts: RefCell<Vec<Art>>,
    /// The open face (see [`shows_face`]), and what changes on it.
    face_row: gtk::Box,
    face_open: gtk::Button,
    face_title: gtk::Label,
    face_play: gtk::Button,
    face_next: gtk::Button,
    /// The whole player was asked for, by the art on the face. Forgotten the next time the page opens.
    full: Cell<bool>,
    title: gtk::Label,
    detail: gtk::Label,
    /// The line of the track: `progress` (`bar`), or the slider that seeks (`seek`) where the player can.
    line: gtk::Stack,
    progress: gtk::ProgressBar,
    /// In seconds, 0 to the track's length.
    seek: gtk::Scale,
    /// Where the listener dragged the slider to, until the player has had time to get there.
    seeking: RefCell<Option<Seeking>>,
    /// The one timer of a drag, armed again by each move: it sends where the slider rests, then lets it go.
    seek_timer: RefCell<Option<glib::SourceId>>,
    /// The track the drag now going on began on, and whether the pointer is down on the slider.
    drag: RefCell<Option<DragStart>>,
    held: Cell<bool>,
    /// The player chosen in the menu, by its bus name; none is "Automatic". The same choice [`Hub::pick`] was told.
    chosen: RefCell<Option<String>>,
    position: gtk::Label,
    /// What is left of the track, `−3:09`.
    remaining: gtk::Label,
    shuffle: gtk::Button,
    previous: gtk::Button,
    play: gtk::Button,
    next: gtk::Button,
    volume: gtk::Scale,
    /// The player's name, and the menu of the players when there are two or more.
    source: gtk::MenuButton,
    source_name: gtk::Label,
    source_arrow: gtk::Image,
    source_list: gtk::Box,
    /// The menu of the outputs, when there are two or more.
    output: gtk::MenuButton,
    output_list: gtk::Box,
    outputs: RefCell<Vec<OutputChoice>>,
    /// The player's card, or its lyrics, or what is up next, in the same place.
    stack: gtk::Stack,
    /// The row under the stack: the volume, the output and the buttons; with no player it is not shown.
    level: gtk::Box,
    /// With no player on the bus: what to start, and the button for it (there only when an app is set for music).
    player_app: RefCell<Option<gtk::gio::AppInfo>>,
    none_button: gtk::Button,
    lyrics_text: gtk::Label,
    queue_list: gtk::Box,
    lyrics_button: gtk::Button,
    queue_button: gtk::Button,
    view: Cell<View>,
    watching: Cell<bool>,
    events: RefCell<Option<Events>>,
    /// When the listener last moved the slider, and how many times: the player's own reports of the volume are not
    /// followed while a drag goes on or for a moment after it, so that an echo of an older position does not pull the
    /// slider back under the pointer.
    touched: Cell<Option<Instant>>,
    touches: Cell<u64>,
    /// Where the slider's volume is kept now (see [`volume_source`]), and the apps' streams it is looked for in.
    route: Cell<VolumeSource>,
    streams: RefCell<Vec<audio::Stream>>,
    /// What the listener last asked of the player's own volume: when the player turns out to keep its own, that is what
    /// the app's stream is given, so that the move is not lost.
    asked: Cell<Option<u8>>,
    /// The stream the slider moves while [`Self::route`] is one (a drag does not start `wpctl` for every pixel).
    stream: Rc<Cell<Option<u32>>>,
    stream_level: Rc<Throttle>,
    hub: Rc<Hub>,
    shown: RefCell<Summary>,
    active: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
}

/// The track a drag of the seek slider began on, and its player.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DragStart {
    bus: String,
    track: String,
}

impl DragStart {
    fn of(shown: &Summary) -> DragStart {
        DragStart {
            bus: shown.bus.clone(),
            track: shown.track_id.clone(),
        }
    }
}

/// Where a move of the slider seeks: nowhere when the track shown is no longer the one the drag began on.
fn drag_target(start: &DragStart, shown: &Summary, seconds: f64) -> Option<Seeking> {
    if *start != DragStart::of(shown) {
        return None;
    }
    let to_us = mpris::seek_position(shown, &start.track, (seconds * 1e6) as i64)?;
    Some(Seeking {
        track: start.track.clone(),
        to_us,
    })
}

/// A move of the seek slider: in which track, and to where.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seeking {
    track: String,
    to_us: i64,
}

/// How long the slider rests before its position is sent to the player.
const SEEK_SEND_AFTER: Duration = Duration::from_millis(150);
/// How long after a move the slider stays where it was put, before it follows the clock again.
const SEEK_SETTLE_AFTER: Duration = Duration::from_millis(800);
/// What an arrow key and a page key move the slider by, in seconds.
const SEEK_STEP: (f64, f64) = (5.0, 30.0);

/// A line of the player menu: "Automatic" (no bus: the one playing is shown) or one player.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceChoice {
    bus: Option<String>,
    name: String,
    current: bool,
}

/// The player menu: none with fewer than two players. `chosen` marks a player only while it is on the bus, as it is shown
/// only then; else "Automatic" is marked.
fn source_choices(summary: &Summary, chosen: Option<&str>) -> Vec<SourceChoice> {
    if summary.players.len() < 2 {
        return Vec::new();
    }
    let chosen = chosen.filter(|bus| summary.players.iter().any(|p| p.bus == *bus));
    let automatic = SourceChoice {
        bus: None,
        name: "Automatic".into(),
        current: chosen.is_none(),
    };
    std::iter::once(automatic)
        .chain(summary.players.iter().map(|player| SourceChoice {
            bus: Some(player.bus.clone()),
            name: player.identity.clone(),
            current: chosen == Some(player.bus.as_str()),
        }))
        .collect()
}

/// A round button of the transport row: as tall as it is wide, also beside the bigger Play.
fn round_button(icon: &str, tip: &str, big: bool) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tip));
    crate::island::speak::name(&button, tip);
    button.set_valign(gtk::Align::Center);
    button.add_css_class("island-round");
    if big {
        button.add_css_class("big");
    }
    button
}

/// What the card's main place shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum View {
    #[default]
    Player,
    Lyrics,
    Queue,
}

/// The name of the card's place while no player is on the bus.
const NO_PLAYER: &str = "none";

impl View {
    fn name(self) -> &'static str {
        match self {
            View::Player => "player",
            View::Lyrics => "lyrics",
            View::Queue => "queue",
        }
    }
}

/// Whether the card shows its open face (the art, the title, pause and skip) and not the whole player: while there is a
/// player, until the whole one is asked for.
fn shows_face(present: bool, full: bool) -> bool {
    present && !full
}

/// The view to show: the one asked for while the player has what it needs (lyrics, a list to come), else the player.
fn view_for(wanted: View, summary: &Summary) -> View {
    match wanted {
        View::Lyrics if !summary.lyrics.is_empty() => View::Lyrics,
        View::Queue if !summary.up_next.is_empty() => View::Queue,
        _ => View::Player,
    }
}

/// An output the sound can go to, as the menu lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OutputChoice {
    id: u32,
    name: String,
    current: bool,
}

/// The outputs to choose between: none when there is one or none (nothing to choose, so no button).
fn output_choices(snapshot: &Snapshot) -> Vec<OutputChoice> {
    if snapshot.outputs.len() < 2 {
        return Vec::new();
    }
    snapshot
        .outputs
        .iter()
        .map(|device| OutputChoice {
            id: device.id,
            name: [&device.nick, &device.name]
                .into_iter()
                .find(|name| !name.is_empty())
                .cloned()
                .unwrap_or_default(),
            current: snapshot.default_output == Some(device.id),
        })
        .collect()
}

/// The default app for music files: what the button for no player opens. None when nothing is set (no button then).
pub fn player_app() -> Option<gtk::gio::AppInfo> {
    ["audio/mpeg", "audio/flac", "audio/ogg"]
        .into_iter()
        .find_map(|kind| gtk::gio::AppInfo::default_for_type(kind, false))
}

/// What the picker says: the player's name, or `Music` when it gave none.
fn source_text(summary: &Summary) -> &str {
    if summary.identity.is_empty() {
        "Music"
    } else {
        &summary.identity
    }
}

/// How far along, 0 to 1; nothing when the length is not known.
fn fraction(position_us: i64, length_us: Option<i64>) -> Option<f64> {
    length_us
        .filter(|length| *length > 0)
        .map(|length| (position_us as f64 / length as f64).clamp(0.0, 1.0))
}

/// The big line: the track, or the artist when the player gave no title, or the player's name when it says nothing.
pub(crate) fn heading(summary: &Summary) -> String {
    [&summary.title, &summary.artist, &summary.identity]
        .into_iter()
        .find(|part| !part.is_empty())
        .cloned()
        .unwrap_or_default()
}

/// The line under it: `Artist · Album`, leaving out what is missing. The artist is not said twice when it is the
/// heading, and with nothing to say the player's name stands in.
fn subline(summary: &Summary) -> String {
    let mut parts = Vec::new();
    if !summary.title.is_empty() && !summary.artist.is_empty() {
        parts.push(summary.artist.as_str());
    }
    if !summary.album.is_empty() {
        parts.push(summary.album.as_str());
    }
    if parts.is_empty() && !summary.title.is_empty() && !summary.identity.is_empty() {
        parts.push(summary.identity.as_str());
    }
    parts.join(" · ")
}

/// The file a cover URL names: only local files are read (the island does not go to the network for a picture), and
/// not a huge one.
pub(crate) fn cover_path(url: &str) -> Option<std::path::PathBuf> {
    const LIMIT: u64 = 16 << 20;
    if !url.starts_with("file://") {
        return None;
    }
    let path = gtk::gio::File::for_uri(url).path()?;
    let meta = std::fs::metadata(&path).ok()?;
    (meta.is_file() && meta.len() <= LIMIT).then_some(path)
}

/// Where the slider's volume is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeSource {
    /// The player's own `Volume`, in percent.
    Player(u8),
    /// The level of the player's app in PipeWire (the stream's id, and percent): for a player that takes a write of
    /// `Volume` and keeps its own, as a browser's does.
    Stream { id: u32, percent: u8 },
    /// Nothing to move: the slider is off.
    Off,
}

/// Where the slider for the player shown takes its value from and sends it to.
pub fn volume_source(summary: &Summary, streams: &[audio::Stream]) -> VolumeSource {
    if !summary.volume_ignored {
        return match summary.volume {
            Some(percent) if summary.can_control => VolumeSource::Player(percent),
            _ => VolumeSource::Off,
        };
    }
    // The player keeps its own volume whatever it is asked: the app's stream is what changes the sound. The one that
    // makes sound, else any of the app's.
    let own = || {
        streams
            .iter()
            .filter(|s| is_players_stream(summary, &s.app))
    };
    let Some(stream) = own().find(|s| s.running).or_else(|| own().next()) else {
        return VolumeSource::Off;
    };
    match stream.level {
        Some(level) => VolumeSource::Stream {
            id: stream.id,
            percent: mixer::percent_of(level.volume).min(100.0) as u8,
        },
        None => VolumeSource::Off,
    }
}

/// Whether a stream of the app called `app` ("Firefox") is the player's: the player's name ("Mozilla Firefox"), its
/// desktop file ("org.mozilla.firefox") or the name it took on the bus ("org.mpris.MediaPlayer2.firefox.instance_1_42")
/// holds the app's name, or the other way round.
fn is_players_stream(summary: &Summary, app: &str) -> bool {
    let plain = |text: &str| {
        text.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let app = plain(app);
    if app.len() < 3 {
        return false;
    }
    let on_bus = summary
        .bus
        .strip_prefix("org.mpris.MediaPlayer2.")
        .and_then(|name| name.split('.').next())
        .unwrap_or_default();
    [summary.identity.as_str(), summary.desktop.as_str(), on_bus]
        .into_iter()
        .map(plain)
        .any(|name| name.len() >= 3 && (name.contains(&app) || app.contains(&name)))
}

/// How long the player's reports of the volume are set aside after the listener last moved the slider.
const VOLUME_QUIET: Duration = Duration::from_millis(600);

/// The side of the cover as it is kept, in px: twice what is shown, so that it is sharp on a scaled screen.
const COVER_PX: i32 = 144;
/// How big the cover shows on the card, and on its face.
const ART_PX: i32 = 112;
const FACE_ART_PX: i32 = 56;

/// The cover of the song, or a note where there is none, at one of the sizes it shows at.
#[derive(Clone)]
pub(crate) struct Art {
    pub(crate) stack: gtk::Stack,
    cover: gtk::Image,
    /// What shows with no cover.
    pub(crate) none: gtk::Image,
}

impl Art {
    /// `side` px square, with a note of `note` px where there is no cover.
    pub(crate) fn new(side: i32, note: i32, class: &str) -> Art {
        let cover = gtk::Image::new();
        cover.set_pixel_size(side);
        let stack = gtk::Stack::new();
        stack.add_css_class(class);
        stack.set_overflow(gtk::Overflow::Hidden);
        stack.set_halign(gtk::Align::Center);
        stack.set_valign(gtk::Align::Center);
        stack.set_size_request(side, side);
        stack.add_named(&cover, Some("cover"));
        let none = gtk::Image::from_icon_name("lucide-music-symbolic");
        none.set_pixel_size(note);
        stack.add_named(&none, Some("none"));
        stack.set_visible_child_name("none");
        Art { stack, cover, none }
    }

    fn show(&self, cover: Option<&gtk::gdk::MemoryTexture>) {
        if let Some(cover) = cover {
            self.cover.set_paintable(Some(cover));
        }
        self.stack
            .set_visible_child_name(if cover.is_some() { "cover" } else { "none" });
    }
}

/// A cover as pixels, square and no bigger than [`COVER_PX`]: made on a thread of its own, and a texture on the main one.
pub(crate) struct Cover {
    bytes: glib::Bytes,
    side: i32,
    stride: usize,
    alpha: bool,
}

impl Cover {
    pub(crate) fn texture(&self) -> gtk::gdk::MemoryTexture {
        let format = if self.alpha {
            gtk::gdk::MemoryFormat::R8g8b8a8
        } else {
            gtk::gdk::MemoryFormat::R8g8b8
        };
        gtk::gdk::MemoryTexture::new(self.side, self.side, format, &self.bytes, self.stride)
    }
}

/// Reads the picture at `path` scaled down to fit [`COVER_PX`] (as the file is read, so a big one is never held whole),
/// and cuts its middle square.
pub(crate) fn load_cover(path: &std::path::Path) -> Option<Cover> {
    let pixbuf =
        gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(path, COVER_PX, COVER_PX, true).ok()?;
    let (width, height) = (pixbuf.width(), pixbuf.height());
    let side = width.min(height);
    if side <= 0 {
        return None;
    }
    let square = pixbuf
        .new_subpixbuf((width - side) / 2, (height - side) / 2, side, side)
        .copy()?;
    Some(Cover {
        bytes: square.read_pixel_bytes(),
        side,
        stride: usize::try_from(square.rowstride()).ok()?,
        alpha: square.has_alpha(),
    })
}

/// Whether the one-second clock is needed.
fn needs_clock(active: bool, summary: &Summary) -> bool {
    active && summary.present && summary.playing
}

/// A menu on black like the card's other menus; it is a surface of its own, with no arrow.
fn menu_popover() -> gtk::Popover {
    let popover = gtk::Popover::new();
    popover.add_css_class("island-menu");
    popover.set_has_arrow(false);
    popover
}

fn set_label(label: &gtk::Label, text: &str) {
    if label.label() != text {
        label.set_label(text);
    }
}

impl Page {
    pub fn new(hub: Rc<Hub>) -> Rc<Page> {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 10);
        widget.add_css_class("island-nowplaying");

        // The cover is a texture of [`COVER_PX`] square at most, shown at 112 px on the left of the card: its size is the
        // image's own, so what the file's size is can not make the card taller.
        let art = Art::new(ART_PX, 40, "island-art");

        // The open face: the art, which opens the whole player, the title, pause and skip.
        let face_art = Art::new(FACE_ART_PX, 24, "island-face-art");
        let face_open = super::face_open(&face_art.stack, "Open the player");
        let face_title = gtk::Label::new(None);
        face_title.add_css_class("island-track");
        let face_icon = |icon: &str| {
            let image = gtk::Image::from_icon_name(icon);
            image.set_pixel_size(20);
            image
        };
        let face_play = super::face_button(&face_icon("lucide-play-symbolic"), "Play");
        let face_next = super::face_button(&face_icon("lucide-skip-forward-symbolic"), "Next");
        let face_row = super::face_row(&face_open, &face_title, [&face_play, &face_next]);

        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        title.add_css_class("island-track");
        let detail = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        detail.add_css_class("island-caption");
        // The track's name, with the player it comes from at the end of the line.
        let source_popover = menu_popover();
        let source_list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        source_popover.set_child(Some(&source_list));
        let source = gtk::MenuButton::new();
        source.set_popover(Some(&source_popover));
        // The name and, when there is more than one player, an arrow: a label child shows no arrow of its own.
        let source_name = gtk::Label::new(None);
        let source_arrow = gtk::Image::from_icon_name("lucide-chevron-down-symbolic");
        source_arrow.set_visible(false);
        let source_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        source_row.append(&source_name);
        source_row.append(&source_arrow);
        source.set_child(Some(&source_row));
        source.set_focusable(false);
        source.set_valign(gtk::Align::Center);
        source.set_sensitive(false);
        source.add_css_class("island-source");
        crate::island::speak::name(&source, "Choose the player");
        title.set_hexpand(true);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&title);
        head.append(&source);
        let lines = gtk::Box::new(gtk::Orientation::Vertical, 2);
        lines.set_hexpand(true);
        lines.set_valign(gtk::Align::Center);
        lines.append(&head);
        lines.append(&detail);

        let progress = gtk::ProgressBar::new();
        crate::island::speak::name(&progress, "Track position");
        progress.set_valign(gtk::Align::Center);
        let seek = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, SEEK_STEP.0);
        seek.set_draw_value(false);
        seek.set_increments(SEEK_STEP.0, SEEK_STEP.1);
        seek.set_tooltip_text(Some("Seek"));
        crate::island::speak::name(&seek, "Seek");
        seek.add_css_class("island-seek");
        // Both are as tall as the slider, so the card does not jump between a player that seeks and one that does not.
        let line = gtk::Stack::new();
        line.add_named(&progress, Some("bar"));
        line.add_named(&seek, Some("seek"));
        let times = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let position = gtk::Label::new(None);
        let remaining = gtk::Label::builder().hexpand(true).xalign(1.0).build();
        for label in [&position, &remaining] {
            label.add_css_class("island-caption");
        }
        times.append(&position);
        times.append(&remaining);
        let bar = gtk::Box::new(gtk::Orientation::Vertical, 4);
        bar.append(&line);
        bar.append(&times);

        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        controls.set_halign(gtk::Align::Center);
        let shuffle = round_button("lucide-shuffle-symbolic", "Shuffle", false);
        shuffle.set_visible(false);
        let previous = round_button("lucide-skip-back-symbolic", "Previous", false);
        let play = round_button("lucide-play-symbolic", "Play", true);
        let next = round_button("lucide-skip-forward-symbolic", "Next", false);
        for b in [&shuffle, &previous, &play, &next] {
            controls.append(b);
        }

        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        volume.set_draw_value(false);
        volume.set_hexpand(true);
        volume.set_tooltip_text(Some("Volume"));
        crate::island::speak::name(&volume, "Player volume");
        let low = gtk::Image::from_icon_name("lucide-volume-symbolic");
        low.add_css_class("island-vol");
        // The output to play on, next to the volume; there only when there is more than one to choose from.
        let output_popover = menu_popover();
        // The menu opens upward (`set_direction` below): under the button it would cover the music satellite that floats
        // under the card.
        let output_list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        output_popover.set_child(Some(&output_list));
        let output = gtk::MenuButton::new();
        output.set_popover(Some(&output_popover));
        output.set_direction(gtk::ArrowType::Up);
        output.set_icon_name("lucide-speaker-symbolic");
        output.set_always_show_arrow(true);
        output.set_focusable(false);
        output.set_tooltip_text(Some("Output"));
        crate::island::speak::name(&output, "Choose the output");
        output.add_css_class("island-source");
        output.set_visible(false);
        // Lyrics and what is up next: there when the player has them.
        let chip = |icon: &str, text: &str| {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
            content.append(&gtk::Image::from_icon_name(icon));
            content.append(&gtk::Label::new(Some(text)));
            let button = gtk::Button::builder().child(&content).build();
            button.add_css_class("island-chip");
            button.set_focusable(false);
            button.set_visible(false);
            button
        };
        let lyrics_button = chip("lucide-align-left-symbolic", "Lyrics");
        let queue_button = chip("lucide-list-symbolic", "Up next");
        let level = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        level.append(&low);
        level.append(&volume);
        level.append(&output);
        level.append(&lyrics_button);
        level.append(&queue_button);

        // Wide and short, as the reference's card: the cover on the left, and on the right the song, the progress and the
        // buttons; the volume runs under both.
        let side = gtk::Box::new(gtk::Orientation::Vertical, 6);
        side.set_hexpand(true);
        side.set_valign(gtk::Align::Center);
        for child in [
            lines.upcast_ref::<gtk::Widget>(),
            bar.upcast_ref(),
            controls.upcast_ref(),
        ] {
            side.append(child);
        }
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        top.append(&art.stack);
        top.append(&side);
        // The lyrics and the list to come take the place of the cover and the controls, at the same height.
        let lyrics_text = gtk::Label::builder()
            .xalign(0.0)
            .yalign(0.0)
            .wrap(true)
            .build();
        lyrics_text.add_css_class("island-lyrics");
        let queue_list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let scrolled = |child: &gtk::Widget| {
            gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .min_content_height(ART_PX)
                .propagate_natural_height(false)
                .child(child)
                .build()
        };
        let stack = gtk::Stack::new();
        stack.set_vhomogeneous(true);
        stack.add_named(&top, Some(View::Player.name()));
        stack.add_named(
            &scrolled(lyrics_text.upcast_ref()),
            Some(View::Lyrics.name()),
        );
        stack.add_named(&scrolled(queue_list.upcast_ref()), Some(View::Queue.name()));
        // With no player: a line, and a button to start the app set for music when there is one.
        let nothing = gtk::Label::new(Some("Nothing is playing"));
        nothing.add_css_class("island-track");
        let none_button = gtk::Button::with_label("Open a player");
        none_button.add_css_class("island-quick");
        none_button.set_halign(gtk::Align::Center);
        none_button.set_visible(false);
        let none = gtk::Box::new(gtk::Orientation::Vertical, 10);
        none.set_halign(gtk::Align::Center);
        none.set_valign(gtk::Align::Center);
        none.append(&nothing);
        none.append(&none_button);
        stack.add_named(&none, Some(NO_PLAYER));
        widget.append(&face_row);
        widget.append(&stack);
        widget.append(&level);
        widget.set_visible(false);

        for (b, command) in [
            (&previous, Command::Previous),
            (&play, Command::PlayPause),
            (&next, Command::Next),
            (&face_play, Command::PlayPause),
            (&face_next, Command::Next),
        ] {
            let hub = hub.clone();
            b.connect_clicked(move |_| hub.command(command));
        }
        let stream = Rc::new(Cell::new(None::<u32>));
        let page = Rc::new(Page {
            widget,
            arts: RefCell::new(vec![art, face_art]),
            face_row,
            face_open: face_open.clone(),
            face_title,
            face_play,
            face_next,
            full: Cell::new(false),
            title,
            detail,
            line,
            progress,
            seek,
            seeking: RefCell::default(),
            seek_timer: RefCell::default(),
            drag: RefCell::default(),
            held: Cell::new(false),
            chosen: RefCell::default(),
            position,
            remaining,
            shuffle,
            previous,
            play,
            next,
            volume,
            source,
            source_name,
            source_arrow,
            source_list,
            output,
            output_list,
            outputs: RefCell::default(),
            stack,
            level,
            player_app: RefCell::default(),
            none_button,
            lyrics_text,
            queue_list,
            lyrics_button,
            queue_button,
            view: Cell::new(View::Player),
            watching: Cell::new(false),
            events: RefCell::default(),
            touched: Cell::new(None),
            touches: Cell::new(0),
            route: Cell::new(VolumeSource::Off),
            streams: RefCell::default(),
            asked: Cell::new(None),
            stream: stream.clone(),
            stream_level: Throttle::new(move |fraction| {
                if let Some(id) = stream.get() {
                    audio::set_volume(id, fraction as f32);
                }
            }),
            hub,
            shown: RefCell::default(),
            active: Cell::new(false),
            timer: RefCell::default(),
        });
        // `change-value` is the listener's own move (pointer, keys, wheel) and never the page's, so no echo is sent back.
        page.volume.connect_change_value({
            let page = Rc::downgrade(&page);
            move |_, _, value| {
                if let Some(page) = page.upgrade() {
                    let percent = value.clamp(0.0, 100.0).round() as u8;
                    match page.route.get() {
                        VolumeSource::Player(_) => {
                            page.touch_volume();
                            page.asked.set(Some(percent));
                            page.hub.command(Command::Volume(percent));
                        }
                        VolumeSource::Stream { id, .. } => {
                            page.touch_volume();
                            page.stream.set(Some(id));
                            page.stream_level.push(f64::from(percent) / 100.0);
                        }
                        VolumeSource::Off => {}
                    }
                }
                glib::Propagation::Proceed
            }
        });
        // As for the volume: `change-value` is only ever the listener's move. A move that seeks nothing does not move
        // the slider either.
        page.seek.connect_change_value({
            let page = Rc::downgrade(&page);
            move |_, scroll, seconds| {
                if page
                    .upgrade()
                    .is_some_and(|page| page.drag_seek(scroll, seconds))
                {
                    glib::Propagation::Proceed
                } else {
                    glib::Propagation::Stop
                }
            }
        });
        // The press and the release, as they come: the slider's own gestures claim the pointer, so a gesture beside
        // them would not hear the release.
        let pointer = gtk::EventControllerLegacy::new();
        pointer.set_propagation_phase(gtk::PropagationPhase::Capture);
        pointer.connect_event({
            let page = Rc::downgrade(&page);
            move |_, event| {
                use gtk::gdk::EventType;
                if let Some(page) = page.upgrade() {
                    match event.event_type() {
                        EventType::ButtonPress | EventType::TouchBegin => page.press_seek(),
                        EventType::ButtonRelease
                        | EventType::TouchEnd
                        | EventType::TouchCancel
                        | EventType::GrabBroken => page.release_seek(),
                        _ => {}
                    }
                }
                glib::Propagation::Proceed
            }
        });
        page.seek.add_controller(pointer);
        page.seek.connect_unmap({
            let page = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.release_seek();
                }
            }
        });
        face_open.connect_clicked({
            let weak = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.full.set(true);
                    let present = page.shown.borrow().present;
                    page.apply_view(present);
                    super::hand_keys_to(&page.stack);
                    page.send(PageEvent::Changed);
                }
            }
        });
        page.none_button.connect_clicked({
            let weak = Rc::downgrade(&page);
            move |_| {
                let app = weak
                    .upgrade()
                    .and_then(|page| page.player_app.borrow().clone());
                if let Some(app) = app {
                    autark_common::launch::launch_app_later(
                        "island",
                        &app,
                        &gtk::gio::AppLaunchContext::new(),
                    );
                }
            }
        });
        page.shuffle.connect_clicked({
            let weak = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = weak.upgrade() {
                    let on = page.shown.borrow().shuffle.unwrap_or(false);
                    page.hub.command(Command::Shuffle(!on));
                }
            }
        });
        for (button, view) in [
            (&page.lyrics_button, View::Lyrics),
            (&page.queue_button, View::Queue),
        ] {
            let weak = Rc::downgrade(&page);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    // The same button again goes back to the player.
                    let wanted = if page.view.get() == view {
                        View::Player
                    } else {
                        view
                    };
                    page.view.set(view_for(wanted, &page.shown.borrow()));
                    let present = page.shown.borrow().present;
                    page.apply_view(present);
                }
            });
        }
        // No player is known yet: the card says so until the first summary says otherwise.
        page.apply_view(false);
        // A menu is a surface of its own: while one is open the Island is held, so that it does not close itself because
        // the pointer is over the menu and not over the card.
        for menu in [&page.source, &page.output] {
            if let Some(popover) = menu.popover() {
                let weak = Rc::downgrade(&page);
                popover.connect_show({
                    let weak = weak.clone();
                    move |_| {
                        if let Some(page) = weak.upgrade() {
                            page.send(PageEvent::Hold(true));
                        }
                    }
                });
                popover.connect_closed(move |_| {
                    if let Some(page) = weak.upgrade() {
                        page.send(PageEvent::Hold(false));
                    }
                });
            }
        }
        page
    }

    /// Where the page tells the Island what it needs (see [`PageEvent::Hold`]).
    pub fn set_events(&self, events: Events) {
        *self.events.borrow_mut() = Some(events);
    }

    fn send(&self, event: PageEvent) {
        let events = self.events.borrow().clone();
        if let Some(events) = events {
            events(event);
        }
    }

    /// Shows the face, or the view that is chosen (or the line for no player), and lights its button.
    fn apply_view(&self, present: bool) {
        let view = self.view.get();
        let face = shows_face(present, self.full.get());
        self.face_row.set_visible(face);
        self.stack.set_visible(!face);
        self.stack
            .set_visible_child_name(if present { view.name() } else { NO_PLAYER });
        self.level.set_visible(present && !face);
        for (button, mine) in [
            (&self.lyrics_button, View::Lyrics),
            (&self.queue_button, View::Queue),
        ] {
            if view == mine {
                button.add_css_class("on");
            } else {
                button.remove_css_class("on");
            }
        }
    }

    /// Whether the page shows its face now.
    pub fn face(&self) -> bool {
        shows_face(self.shown.borrow().present, self.full.get())
    }

    /// Back from the whole player to the face; false when the face shows already.
    pub fn escape(&self) -> bool {
        let present = self.shown.borrow().present;
        if !present || !self.full.replace(false) {
            return false;
        }
        self.apply_view(present);
        self.face_open.grab_focus();
        true
    }

    /// Another place the cover shows (the closed capsule's sign): it is kept up to date with the card's own.
    pub(crate) fn add_art(&self, art: Art) {
        self.arts.borrow_mut().push(art);
    }

    fn show_cover(&self, cover: Option<&gtk::gdk::MemoryTexture>) {
        for art in self.arts.borrow().iter() {
            art.show(cover);
        }
    }

    /// The pointer went down on the seek slider: the drag is of the track shown now.
    fn press_seek(&self) {
        self.held.set(true);
        *self.drag.borrow_mut() = Some(DragStart::of(&self.shown.borrow()));
    }

    /// The pointer let go. The drag is forgotten after this event, which the slider still has to see.
    fn release_seek(self: &Rc<Self>) {
        if !self.held.replace(false) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(page) = weak.upgrade()
                && !page.held.get()
            {
                page.drag.take();
            }
        });
    }

    /// The listener moved the seek slider: the times follow at once, and the player is told when the slider rests. False
    /// when the move seeks nothing.
    fn drag_seek(self: &Rc<Self>, scroll: gtk::ScrollType, seconds: f64) -> bool {
        let seeking = {
            let shown = self.shown.borrow();
            // A pointer's drag stays with the track it began on (seen at the press, or else at its first move); a key or
            // a step is for the track shown.
            let start = if self.held.get() || scroll == gtk::ScrollType::Jump {
                self.drag
                    .borrow_mut()
                    .get_or_insert_with(|| DragStart::of(&shown))
                    .clone()
            } else {
                DragStart::of(&shown)
            };
            drag_target(&start, &shown, seconds)
        };
        if seeking.is_none() {
            return false;
        }
        *self.seeking.borrow_mut() = seeking;
        self.tick();
        self.arm_seek_send();
        true
    }

    /// Sends the slider's position once it has rested; a move before then starts the wait again.
    fn arm_seek_send(self: &Rc<Self>) {
        if let Some(timer) = self.seek_timer.take() {
            timer.remove();
        }
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(SEEK_SEND_AFTER, move || {
            let Some(page) = weak.upgrade() else { return };
            // This timer is over: its id must not be removed again.
            page.seek_timer.take();
            let seeking = page.seeking.borrow().clone();
            if let Some(seeking) = seeking {
                page.hub.seek(&seeking.track, seeking.to_us);
            }
            page.arm_seek_settle();
        });
        self.seek_timer.replace(Some(timer));
    }

    /// After a seek was sent: the slider follows the clock again, and a drag that was let go of is over.
    fn arm_seek_settle(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(SEEK_SETTLE_AFTER - SEEK_SEND_AFTER, move || {
            let Some(page) = weak.upgrade() else { return };
            page.seek_timer.take();
            page.seeking.take();
            if !page.held.get() {
                page.drag.take();
            }
            page.tick();
        });
        self.seek_timer.replace(Some(timer));
    }

    /// The slider where the track can be moved, else the plain bar. A move meant for another track is dropped.
    fn show_line(&self, before: &Summary, summary: &Summary) {
        let seekable = summary.seekable();
        if !seekable || before.bus != summary.bus || before.track_id != summary.track_id {
            self.seeking.take();
        }
        if seekable && let Some(length) = summary.length_us {
            self.seek.set_range(0.0, length as f64 / 1e6);
        }
        self.line
            .set_visible_child_name(if seekable { "seek" } else { "bar" });
    }

    /// Shows the player at `bus`, or with none the one playing ("Automatic").
    fn pick(self: &Rc<Self>, bus: Option<String>) {
        *self.chosen.borrow_mut() = bus.clone();
        self.hub.pick(bus);
        // Nothing else changes when the choice is the player already shown; the mark in the menu moves all the same.
        let shown = self.shown.borrow().clone();
        self.show_source(&shown);
    }

    /// The list of the players, and the name of the one shown.
    fn show_source(self: &Rc<Self>, summary: &Summary) {
        set_label(&self.source_name, source_text(summary));
        crate::island::speak::name(
            &self.source,
            &format!("Player: {}, choose another", source_text(summary)),
        );
        let choices = source_choices(summary, self.chosen.borrow().as_deref());
        let several = !choices.is_empty();
        self.source.set_sensitive(several);
        self.source_arrow.set_visible(several);
        while let Some(child) = self.source_list.first_child() {
            self.source_list.remove(&child);
        }
        for choice in choices {
            let button = gtk::Button::with_label(&choice.name);
            button.add_css_class("island-choice");
            if choice.current {
                button.add_css_class("on");
            }
            let (weak, bus) = (Rc::downgrade(self), choice.bus);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    if let Some(popover) = page.source.popover() {
                        popover.popdown();
                    }
                    page.pick(bus.clone());
                }
            });
            self.source_list.append(&button);
        }
    }

    /// The lyrics and the list to come: the buttons are there only when the player has them.
    fn show_extras(&self, before: &Summary, summary: &Summary) {
        self.lyrics_button.set_visible(!summary.lyrics.is_empty());
        self.queue_button.set_visible(!summary.up_next.is_empty());
        if before.lyrics != summary.lyrics {
            self.lyrics_text.set_label(&summary.lyrics);
        }
        if before.up_next != summary.up_next {
            while let Some(child) = self.queue_list.first_child() {
                self.queue_list.remove(&child);
            }
            for (at, title) in summary.up_next.iter().enumerate() {
                let line = gtk::Label::builder()
                    .label(format!("{}  {title}", at + 1))
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                line.add_css_class("island-caption");
                self.queue_list.append(&line);
            }
        }
        self.view.set(view_for(self.view.get(), summary));
        self.apply_view(summary.present);
    }

    /// The app set for music, when there is one, for the button shown while no player runs. Read when the page opens, so
    /// that a change of the default is seen without watching for it.
    fn read_player_app(&self) {
        let app = player_app();
        if let Some(app) = &app {
            self.none_button
                .set_label(&format!("Open {}", app.display_name()));
        }
        self.none_button.set_visible(app.is_some());
        *self.player_app.borrow_mut() = app;
    }

    /// The outputs to choose between, from PipeWire: watched from the first time the page is shown.
    fn watch_audio(self: &Rc<Self>) {
        if self.watching.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        tiles::audio().watch(&self.widget, move |_, snapshot| {
            if let Some(page) = weak.upgrade() {
                page.show_outputs(&output_choices(snapshot));
                *page.streams.borrow_mut() = snapshot.streams.clone();
                page.refresh_volume(false);
            }
        });
    }

    fn show_outputs(self: &Rc<Self>, choices: &[OutputChoice]) {
        if *self.outputs.borrow() == choices {
            return;
        }
        self.output.set_visible(!choices.is_empty());
        while let Some(child) = self.output_list.first_child() {
            self.output_list.remove(&child);
        }
        for choice in choices {
            let button = gtk::Button::with_label(&choice.name);
            button.add_css_class("island-choice");
            if choice.current {
                button.add_css_class("on");
            }
            let (weak, id) = (Rc::downgrade(self), choice.id);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade()
                    && let Some(popover) = page.output.popover()
                {
                    popover.popdown();
                }
                audio::set_default(id);
            });
            self.output_list.append(&button);
        }
        *self.outputs.borrow_mut() = choices.to_vec();
    }

    /// Draws a new summary: only the labels and buttons that differ are touched.
    pub fn show(self: &Rc<Self>, summary: &Summary) {
        let before = self.shown.borrow().clone();
        if before != *summary {
            set_label(&self.title, &heading(summary));
            set_label(&self.face_title, &heading(summary));
            let (icon, tip) = if summary.playing {
                ("lucide-pause-symbolic", "Pause")
            } else {
                ("lucide-play-symbolic", "Play")
            };
            if let Some(image) = self.face_play.child().and_downcast::<gtk::Image>() {
                image.set_icon_name(Some(icon));
            }
            super::name_button(&self.face_play, tip);
            self.face_play.set_sensitive(summary.can_control);
            self.face_next
                .set_sensitive(summary.can_control && summary.can_next);
            set_label(&self.detail, &subline(summary));
            self.show_source(summary);
            self.show_extras(&before, summary);
            self.show_line(&before, summary);
            // Shuffle is a setting of the player's: no toggle for a player that has none, or that takes no commands.
            self.shuffle
                .set_visible(summary.can_control && summary.shuffle.is_some());
            if summary.shuffle == Some(true) {
                self.shuffle.add_css_class("on");
            } else {
                self.shuffle.remove_css_class("on");
            }
            self.previous
                .set_sensitive(summary.can_control && summary.can_previous);
            self.next
                .set_sensitive(summary.can_control && summary.can_next);
            self.play.set_sensitive(summary.can_control);
            self.play.set_icon_name(icon);
            self.play.set_tooltip_text(Some(tip));
            crate::island::speak::name(&self.play, tip);
            if before.art_url != summary.art_url {
                self.set_cover(&summary.art_url);
            }
            if before.bus != summary.bus {
                // Another player: what was asked of the one before is not for it.
                self.asked.set(None);
            }
            *self.shown.borrow_mut() = summary.clone();
            self.refresh_volume(false);
        }
        self.reconcile();
    }

    /// Works out where the slider's volume is kept (the player's, or its app's stream when the player keeps its own, or
    /// nowhere: the slider is off, as the player takes no volume and has no stream to move) and shows it, unless the
    /// listener is moving the slider (`force` does not wait for that to end).
    fn refresh_volume(&self, force: bool) {
        let source = volume_source(&self.shown.borrow(), &self.streams.borrow());
        let before = self.route.replace(source);
        self.volume.set_sensitive(source != VolumeSource::Off);
        let summary = self.shown.borrow();
        self.volume.set_tooltip_text(Some(
            if source == VolumeSource::Off && summary.present && summary.volume_ignored {
                "This player does not take a volume"
            } else {
                "Volume"
            },
        ));
        // An off slider shows what the player says, so that it does not stay where a drag took it.
        let percent = match (source, summary.volume) {
            (VolumeSource::Player(percent) | VolumeSource::Stream { percent, .. }, _) => percent,
            (VolumeSource::Off, Some(percent)) => percent,
            (VolumeSource::Off, None) => return,
        };
        if let VolumeSource::Stream { id, .. } = source
            && !matches!(before, VolumeSource::Stream { .. })
            && let Some(asked) = self.asked.take()
        {
            // The player has just shown that it keeps its volume: what the listener asked of it goes to the stream.
            audio::set_volume(id, f32::from(asked) / 100.0);
            return;
        }
        if (force || !self.volume_busy()) && self.volume.value().round() as u8 != percent {
            self.volume.set_value(f64::from(percent));
        }
    }

    /// The listener moved the slider: the player's reports are set aside until a moment after the last move, and then the
    /// slider takes what the player says (a player may keep another volume than the one asked for).
    fn touch_volume(self: &Rc<Self>) {
        self.touched.set(Some(Instant::now()));
        let touches = self.touches.get() + 1;
        self.touches.set(touches);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(VOLUME_QUIET + Duration::from_millis(50), move || {
            let Some(page) = weak.upgrade() else { return };
            if page.touches.get() == touches {
                page.refresh_volume(true);
            }
        });
    }

    fn volume_busy(&self) -> bool {
        self.touched
            .get()
            .is_some_and(|at| at.elapsed() < VOLUME_QUIET)
    }

    /// Reads the cover once, when the track changes, and not when the card opens: off the main thread, and scaled down
    /// there, so that a big file neither holds the bar up nor goes to the GPU whole.
    fn set_cover(self: &Rc<Self>, url: &str) {
        self.show_cover(None);
        let Some(path) = cover_path(url) else { return };
        let (url, weak) = (url.to_owned(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let cover = gtk::gio::spawn_blocking(move || load_cover(&path))
                .await
                .ok()
                .flatten();
            let Some(page) = weak.upgrade() else { return };
            // Another track began while the file was read.
            if page.shown.borrow().art_url != url {
                return;
            }
            if let Some(cover) = cover {
                page.show_cover(Some(&cover.texture()));
            }
        });
    }

    /// Whether the card is open on this page: the clock runs only then.
    pub fn set_active(self: &Rc<Self>, active: bool) {
        if active {
            self.watch_audio();
            self.read_player_app();
            // Opening the page shows its face, whatever was asked of it last time.
            if !self.active.get() && self.full.replace(false) {
                let present = self.shown.borrow().present;
                self.apply_view(present);
            }
        }
        self.active.set(active);
        self.reconcile();
    }

    fn reconcile(self: &Rc<Self>) {
        let wanted = needs_clock(self.active.get(), &self.shown.borrow());
        let running = self.timer.borrow().is_some();
        if wanted && !running {
            let weak = Rc::downgrade(self);
            *self.timer.borrow_mut() = Some(glib::timeout_add_local(
                Duration::from_secs(1),
                move || match weak.upgrade() {
                    Some(page) => {
                        page.tick();
                        glib::ControlFlow::Continue
                    }
                    None => glib::ControlFlow::Break,
                },
            ));
        } else if !wanted && let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
        if self.active.get() {
            self.tick();
        }
    }

    /// Reads the clock, not the player. While the slider was just moved, the times are of where it was put, and it is left
    /// where the listener has it.
    fn tick(&self) {
        let dragged = self.seeking.borrow().as_ref().map(|seeking| seeking.to_us);
        let position = dragged.unwrap_or_else(|| self.hub.position_us().unwrap_or(0));
        if dragged.is_none() {
            self.seek.set_value(position as f64 / 1e6);
        }
        set_label(&self.position, &mpris::clock(position));
        set_label(
            &self.remaining,
            &mpris::remaining(position, self.shown.borrow().length_us),
        );
        self.progress
            .set_fraction(fraction(position, self.shown.borrow().length_us).unwrap_or(0.0));
    }
}

/// The page with an output to choose, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let page = Page::new(crate::mpris::hub());
    page.show_outputs(&[OutputChoice {
        id: 1,
        name: "Speaker".into(),
        current: true,
    }]);
    page.widget.clone().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(playing: bool) -> Summary {
        Summary {
            present: true,
            playing,
            title: "Song".into(),
            artist: "Band".into(),
            album: "Album".into(),
            identity: "Player".into(),
            ..Summary::default()
        }
    }

    #[test]
    fn mpris_progress_is_a_fraction_of_a_known_length() {
        assert_eq!(fraction(50, Some(200)), Some(0.25));
        assert_eq!(fraction(500, Some(200)), Some(1.0));
        assert_eq!(fraction(-5, Some(200)), Some(0.0));
        assert_eq!(fraction(50, None), None);
        assert_eq!(fraction(50, Some(0)), None);
    }

    #[test]
    fn mpris_the_heading_is_the_track_and_the_subline_the_artist_and_album() {
        assert_eq!(heading(&summary(true)), "Song");
        assert_eq!(subline(&summary(true)), "Band · Album");
        let mut s = summary(true);
        s.album.clear();
        assert_eq!(subline(&s), "Band");
        s.artist.clear();
        assert_eq!(
            subline(&s),
            "Player",
            "the player's name stands in for nothing"
        );
        // Without a title the artist is the heading and is not said twice.
        let mut s = summary(true);
        s.title.clear();
        assert_eq!(
            (heading(&s).as_str(), subline(&s).as_str()),
            ("Band", "Album")
        );
        s.artist.clear();
        s.album.clear();
        assert_eq!((heading(&s).as_str(), subline(&s).as_str()), ("Player", ""));
        assert_eq!(heading(&Summary::default()), "");
    }

    #[test]
    fn mpris_a_big_cover_is_scaled_down_to_a_square_before_it_reaches_the_card() {
        use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
        let dir = std::env::temp_dir().join(format!("island-big-cover-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("big.png");
        // 1000 x 800: bigger than any card, and not square.
        let big = Pixbuf::new(Colorspace::Rgb, false, 8, 1000, 800).unwrap();
        big.fill(0x336699ff);
        big.savev(&file, "png", &[]).unwrap();
        let cover = load_cover(&file).expect("a cover");
        assert!(
            cover.side <= COVER_PX && cover.side >= COVER_PX * 4 / 5,
            "{}",
            cover.side
        );
        assert!(!cover.alpha);
        assert!(cover.bytes.len() >= cover.side as usize * cover.side as usize * 3);
        assert!(load_cover(&dir.join("missing.png")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mpris_only_a_local_cover_file_of_a_sane_size_is_read() {
        let dir = std::env::temp_dir().join(format!("island-cover-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a b.png");
        std::fs::write(&file, b"x").unwrap();
        let url = gtk::gio::File::for_path(&file).uri();
        assert_eq!(cover_path(&url), Some(file.clone()));
        assert_eq!(cover_path(""), None);
        assert_eq!(cover_path("https://example.org/a.png"), None);
        assert_eq!(cover_path("file:///nonexistent/cover.png"), None);
        assert_eq!(
            cover_path(&gtk::gio::File::for_path(&dir).uri()),
            None,
            "a folder"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mpris_lyrics_and_up_next_show_only_while_the_player_has_them() {
        let mut s = summary(true);
        assert_eq!(view_for(View::Lyrics, &s), View::Player, "no lyrics");
        assert_eq!(view_for(View::Queue, &s), View::Player, "no list");
        assert_eq!(view_for(View::Player, &s), View::Player);
        s.lyrics = "la la".into();
        s.up_next = vec!["Next".into()];
        assert_eq!(view_for(View::Lyrics, &s), View::Lyrics);
        assert_eq!(view_for(View::Queue, &s), View::Queue);
        // The track changes to one without lyrics: back to the player.
        s.lyrics.clear();
        assert_eq!(view_for(View::Lyrics, &s), View::Player);
        assert_eq!(view_for(View::Queue, &s), View::Queue);
    }

    fn stream(id: u32, app: &str, volume: Option<f32>, running: bool) -> audio::Stream {
        audio::Stream {
            id,
            app: app.into(),
            title: String::new(),
            level: volume.map(|volume| audio::Level {
                volume,
                muted: false,
            }),
            running,
        }
    }

    #[test]
    fn mpris_the_slider_moves_the_players_volume_when_the_player_takes_it() {
        let mut s = summary(true);
        s.can_control = true;
        s.volume = Some(40);
        assert_eq!(volume_source(&s, &[]), VolumeSource::Player(40));
        // Without CanControl a player takes no commands; without a Volume it has none to move.
        s.can_control = false;
        assert_eq!(volume_source(&s, &[]), VolumeSource::Off);
        s.can_control = true;
        s.volume = None;
        let firefox = [stream(7, "Firefox", Some(0.5), true)];
        s.identity = "Mozilla Firefox".into();
        assert_eq!(volume_source(&s, &firefox), VolumeSource::Off);
    }

    #[test]
    fn mpris_a_player_that_keeps_its_volume_gets_the_slider_on_its_apps_stream() {
        let mut s = summary(true);
        s.can_control = true;
        s.volume = Some(100);
        s.volume_ignored = true;
        s.identity = "Mozilla Firefox".into();
        // No stream of the app yet (nothing plays sound): nothing to move, and not the player's volume that is ignored.
        assert_eq!(volume_source(&s, &[]), VolumeSource::Off);
        let other = stream(3, "Spotify", Some(0.9), true);
        assert_eq!(
            volume_source(&s, std::slice::from_ref(&other)),
            VolumeSource::Off,
            "another app's stream is not the player's"
        );
        let idle = stream(5, "Firefox", Some(0.8), false);
        let playing = stream(7, "Firefox", Some(0.35), true);
        assert_eq!(
            volume_source(&s, &[other.clone(), idle.clone(), playing.clone()]),
            VolumeSource::Stream { id: 7, percent: 35 },
            "the one that makes sound, in PipeWire's own scale"
        );
        assert_eq!(
            volume_source(&s, std::slice::from_ref(&idle)),
            VolumeSource::Stream { id: 5, percent: 80 }
        );
        assert_eq!(
            volume_source(&s, &[stream(9, "Firefox", None, true)]),
            VolumeSource::Off,
            "a stream that says no level"
        );
        // The app is found by the name of its desktop file or of its bus name too.
        s.identity = "Web".into();
        s.desktop = "org.mozilla.firefox".into();
        assert_eq!(
            volume_source(&s, std::slice::from_ref(&playing)),
            VolumeSource::Stream { id: 7, percent: 35 }
        );
        s.desktop.clear();
        s.bus = "org.mpris.MediaPlayer2.firefox.instance_1_42".into();
        assert_eq!(
            volume_source(&s, &[playing]),
            VolumeSource::Stream { id: 7, percent: 35 }
        );
    }

    fn device(id: u32, nick: &str) -> audio::Device {
        audio::Device {
            id,
            name: format!("node.{id}"),
            nick: nick.into(),
            kind: "speaker",
            level: None,
        }
    }

    #[test]
    fn mpris_the_output_menu_needs_two_outputs_and_marks_the_default() {
        let mut snapshot = Snapshot::default();
        assert!(output_choices(&snapshot).is_empty(), "none");
        snapshot.outputs = vec![device(5, "Speakers")];
        snapshot.default_output = Some(5);
        assert!(
            output_choices(&snapshot).is_empty(),
            "one: nothing to choose"
        );
        snapshot.outputs.push(device(9, ""));
        let choices = output_choices(&snapshot);
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].name, "Speakers");
        assert!(choices[0].current && !choices[1].current);
        assert_eq!(choices[1].name, "node.9", "no nick: the node's name");
    }

    #[test]
    fn mpris_the_picker_says_the_players_name_or_music() {
        let mut s = summary(true);
        assert_eq!(source_text(&s), "Player");
        s.identity.clear();
        assert_eq!(source_text(&s), "Music");
    }

    #[test]
    fn mpris_a_drag_that_began_on_one_track_does_not_seek_the_next() {
        let track = |bus: &str, id: &str| Summary {
            bus: bus.into(),
            track_id: id.into(),
            length_us: Some(200_000_000),
            can_control: true,
            can_seek: true,
            ..summary(true)
        };
        let a = track("a", "/t/a");
        let start = DragStart::of(&a);
        assert_eq!(
            drag_target(&start, &a, 50.0),
            Some(Seeking {
                track: "/t/a".into(),
                to_us: 50_000_000
            })
        );
        // The song ends under the pointer: the rest of the drag is for nothing.
        let b = track("a", "/t/b");
        assert_eq!(drag_target(&start, &b, 190.0), None);
        // Another player with a track of the same id is another track too.
        assert_eq!(drag_target(&start, &track("b", "/t/a"), 50.0), None);
        // A new drag, or a key, starts from what is shown.
        assert!(drag_target(&DragStart::of(&b), &b, 5.0).is_some());
    }

    #[test]
    fn mpris_automatic_in_the_player_menu_goes_back_to_the_one_playing() {
        use crate::mpris::{Event, Model, Props, Status};
        let now = Instant::now();
        let mut model = Model::default();
        for (owner, name, status) in [
            (":1.1", "a", Status::Playing),
            (":1.2", "b", Status::Paused),
        ] {
            model.apply(
                Event::Appeared {
                    owner: owner.into(),
                    bus: name.into(),
                },
                now,
            );
            model.apply(
                Event::Props {
                    owner: owner.into(),
                    props: Props {
                        status: Some(status),
                        ..Props::default()
                    },
                },
                now,
            );
        }
        let marked = |choices: &[SourceChoice]| {
            choices
                .iter()
                .filter(|c| c.current)
                .map(|c| c.name.clone())
                .collect::<Vec<_>>()
        };

        let choices = source_choices(&model.summary(), None);
        assert_eq!(
            choices.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["Automatic", "a", "b"]
        );
        assert_eq!(marked(&choices), ["Automatic"]);
        assert_eq!(model.summary().bus, "a", "the one playing");

        // The paused one is picked: it is shown and marked, and "Automatic" is how to leave it.
        let b = choices[2].bus.clone();
        model.pin(b.clone());
        assert_eq!(model.summary().bus, "b");
        assert_eq!(
            marked(&source_choices(&model.summary(), b.as_deref())),
            ["b"]
        );
        model.pin(choices[0].bus.clone());
        assert_eq!(model.summary().bus, "a");

        // A chosen player that left is not marked: the one playing is shown.
        assert_eq!(
            marked(&source_choices(&model.summary(), Some("gone"))),
            ["Automatic"]
        );
        model.apply(
            Event::Gone {
                owner: ":1.2".into(),
            },
            now,
        );
        assert!(
            source_choices(&model.summary(), None).is_empty(),
            "one player: nothing to choose"
        );
    }

    /// Needs GTK, so a Wayland display, but maps no window: `cargo test -p autark-bar -- --ignored music_the_buttons`.
    #[test]
    #[ignore = "needs a Wayland display"]
    fn music_the_buttons_are_round_and_the_seek_slider_is_thin() {
        gtk::init().expect("a display");
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("../island.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let stage = gtk::Box::new(gtk::Orientation::Vertical, 0);
        stage.add_css_class("island-stage");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        row.set_halign(gtk::Align::Center);
        stage.append(&row);
        let buttons = [false, true, false].map(|big| {
            let button = round_button("lucide-play-symbolic", "Play", big);
            row.append(&button);
            button
        });
        let (_, width, ..) = stage.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, ..) = stage.measure(gtk::Orientation::Vertical, width);
        stage.allocate(width, height, -1, None);
        for button in &buttons {
            assert_eq!(button.width(), button.height());
        }
        // The theme's own padding made the slider 34 px, and the card that much taller.
        let slider = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.1);
        slider.set_draw_value(false);
        slider.add_css_class("island-seek");
        stage.append(&slider);
        let (_, height, ..) = slider.measure(gtk::Orientation::Vertical, 300);
        assert!(height <= 16, "{height}");
    }

    /// Needs a Wayland display (run it inside tests/look/session.sh).
    #[test]
    #[ignore = "needs a Wayland display"]
    fn music_the_keys_follow_the_face_to_the_player_and_back() {
        gtk::init().expect("a display");
        let page = Page::new(crate::mpris::hub());
        let window = gtk::Window::new();
        window.set_child(Some(&page.widget));
        page.widget.set_visible(true);
        page.show(&Summary {
            can_control: true,
            can_previous: true,
            can_next: true,
            ..summary(true)
        });
        window.present();
        let focus = || gtk::prelude::GtkWindowExt::focus(&window);
        page.face_open.grab_focus();
        page.face_open.emit_clicked();
        let held = focus().expect("the keys are on the card");
        assert!(
            held.is_ancestor(&page.stack),
            "on a control of the player: {held:?}"
        );
        assert!(page.escape());
        assert_eq!(
            focus(),
            Some(page.face_open.clone().upcast()),
            "back on the art"
        );
    }

    #[test]
    fn mpris_the_card_opens_on_its_face_until_the_whole_player_is_asked_for() {
        assert!(shows_face(true, false));
        assert!(!shows_face(true, true), "asked for: the whole player");
        assert!(
            !shows_face(false, false),
            "no player: the card says so and offers one"
        );
    }

    #[test]
    fn mpris_the_clock_runs_only_for_an_open_page_on_a_playing_track() {
        assert!(needs_clock(true, &summary(true)));
        assert!(!needs_clock(false, &summary(true)), "card closed");
        assert!(!needs_clock(true, &summary(false)), "paused");
        assert!(!needs_clock(true, &Summary::default()), "no player");
    }
}
