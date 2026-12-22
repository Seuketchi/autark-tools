//! The player's window: the picture, with a bar of controls over it that fades while a video plays and the
//! pointer is still. Space plays and pauses, ← and → skip 5 seconds, ↑ and ↓ change the volume, M mutes, F or a
//! double click goes full screen, Ctrl+O opens a file, and a file dropped on the window plays.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::media::{self, Event};
use crate::mpris::{Change, Deck};
use crate::scale::Scale;

/// How long the controls stay once the pointer stops, while a video plays.
const IDLE: Duration = Duration::from_millis(2500);
const SKIP_MS: i64 = 5000;
/// The empty window's picture: a play triangle. The generic "video" icon is a camera body with its lens at the back,
/// which reads as a camera facing the wrong way.
const EMPTY_ICON: &str = "media-playback-start-symbolic";

/// Told what changed, for MPRIS.
type Observer = Box<dyn Fn(Change)>;

pub struct Player {
    app: gtk::Application,
    pub window: gtk::ApplicationWindow,
    picture: gtk::Picture,
    /// What shows for sound alone: the cover (or a note), the title and the artist.
    music: gtk::Box,
    cover: gtk::Picture,
    song: gtk::Label,
    artist: gtk::Label,
    /// Files opened together wait here and play in turn, in this one window.
    queue: RefCell<VecDeque<String>>,
    /// A single click waits this long for a second, so a double click goes full screen without pausing.
    click_wait: RefCell<Option<glib::SourceId>>,
    empty: gtk::Box,
    problem: gtk::Label,
    top: gtk::WindowHandle,
    title: gtk::Label,
    controls: gtk::Box,
    play: gtk::Button,
    position: gtk::Label,
    length: gtk::Label,
    seek: Rc<Scale>,
    mute: gtk::Button,
    volume: Rc<Scale>,
    fullscreen: gtk::Button,
    media: RefCell<Option<media::Player>>,
    playing: Cell<bool>,
    ended: Cell<bool>,
    muted: Cell<bool>,
    /// Moves the seek bar while playing when no picture does; there only while playing.
    progress: RefCell<Option<glib::SourceId>>,
    /// When the seek bar last moved.
    progress_shown: Cell<Option<Instant>>,
    /// A picture was shown since the progress timer last ran.
    pictured: Cell<bool>,
    /// The player itself, for the callbacks to hold weakly.
    me: RefCell<std::rc::Weak<Self>>,
    /// Bumped each time the controls are shown, so a hide timer from before knows it's out of date.
    shown: Rc<Cell<u32>>,
    /// The cookie that keeps the screen on while a video plays.
    inhibit: Cell<u32>,
    /// The address that is open, for MPRIS.
    uri: RefCell<String>,
    /// Told when something changes that MPRIS clients see.
    observer: RefCell<Option<Observer>>,
}

/// How often playback moves the seek bar.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// Whether a new picture should take the seek bar along: once [`PROGRESS_EVERY`] has passed since it last moved. It
/// rides on a picture so the window commits once for both, at the video's own rate, instead of a timer's commit landing
/// between two pictures.
fn progress_due(shown: Option<Instant>, now: Instant) -> bool {
    shown.is_none_or(|shown| now.duration_since(shown) >= PROGRESS_EVERY)
}

/// The two lines of the music view: the song's title (the file's name when it has none) and who it is by, with the
/// album when there is one.
fn song_lines(
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    file_name: &str,
) -> (String, String) {
    let title = title.unwrap_or_else(|| file_name.to_owned());
    let by = match (artist, album) {
        (Some(artist), Some(album)) => format!("{artist} — {album}"),
        (Some(one), None) | (None, Some(one)) => one,
        (None, None) => String::new(),
    };
    (title, by)
}

/// `83000` as `1:23`, and an hour or more as `1:02:03`.
fn clock(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tooltip));
    button.add_css_class("control");
    button.set_valign(gtk::Align::Center);
    button
}

impl Player {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Player")
            .default_width(1100)
            .default_height(680)
            .build();
        window.add_css_class("player");
        autark_common::app::adopt(&window);
        // The window's controls are drawn over the picture, so the titlebar is empty.
        window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        picture.set_visible(false);

        // Sound alone: the cover, or a note when there is none, with the title and the artist under it.
        let cover = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .width_request(220)
            .height_request(220)
            .halign(gtk::Align::Center)
            .overflow(gtk::Overflow::Hidden)
            .build();
        cover.add_css_class("cover");
        let song = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(40)
            .build();
        song.add_css_class("song");
        let artist = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(48)
            .build();
        artist.add_css_class("artist");
        let music = gtk::Box::new(gtk::Orientation::Vertical, 6);
        music.add_css_class("music");
        music.set_halign(gtk::Align::Center);
        music.set_valign(gtk::Align::Center);
        music.append(&cover);
        music.append(&song);
        music.append(&artist);
        music.set_visible(false);
        music.set_can_target(false);

        let open = gtk::Button::with_label("Open a file");
        open.add_css_class("open");
        open.add_css_class("primary");
        open.set_action_name(Some("win.open"));
        let hint = gtk::Label::new(Some("Video or audio. You can also drop a file here."));
        hint.add_css_class("hint");
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 14);
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        empty.append(
            &gtk::Image::builder()
                .icon_name(EMPTY_ICON)
                .pixel_size(56)
                .css_classes(["glyph"])
                .build(),
        );
        empty.append(&open);
        empty.append(&hint);

        let problem = gtk::Label::builder()
            .wrap(true)
            .max_width_chars(60)
            .justify(gtk::Justification::Center)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        problem.add_css_class("problem");

        // The header over the picture: the window buttons and the title, on a fade from black.
        let header = autark_common::app::Header::new("").class("top").build();
        let title = header.title;
        title.set_ellipsize(pango::EllipsizeMode::Middle);
        title.add_css_class("title");
        let top = header.handle;
        top.set_valign(gtk::Align::Start);

        let play = icon_button("media-playback-start-symbolic", "Play (Space)");
        play.add_css_class("primary");
        let position = gtk::Label::new(Some("0:00"));
        position.add_css_class("time");
        let length = gtk::Label::new(Some("0:00"));
        length.add_css_class("time");
        let seek = Scale::new(0.0);
        seek.widget.set_hexpand(true);
        let mute = icon_button("audio-volume-high-symbolic", "Mute (M)");
        let volume = Scale::new(1.0);
        volume.widget.set_size_request(84, 20);
        let fullscreen = icon_button("view-fullscreen-symbolic", "Full screen (F)");
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        controls.add_css_class("controls");
        controls.add_css_class("app-hud");
        controls.set_valign(gtk::Align::End);
        for widget in [
            play.upcast_ref::<gtk::Widget>(),
            position.upcast_ref(),
            seek.widget.upcast_ref(),
            length.upcast_ref(),
            mute.upcast_ref(),
            volume.widget.upcast_ref(),
            fullscreen.upcast_ref(),
        ] {
            controls.append(widget);
        }

        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&picture));
        overlay.add_overlay(&music);
        overlay.add_overlay(&empty);
        overlay.add_overlay(&problem);
        overlay.add_overlay(&top);
        overlay.add_overlay(&controls);
        window.set_child(Some(&overlay));

        let player = Rc::new(Self {
            app: app.clone(),
            window,
            picture,
            music,
            cover,
            song,
            artist,
            queue: RefCell::default(),
            click_wait: RefCell::default(),
            empty,
            problem,
            top,
            title,
            controls,
            play,
            position,
            length,
            seek,
            mute,
            volume,
            fullscreen,
            media: RefCell::default(),
            playing: Cell::new(false),
            ended: Cell::new(false),
            muted: Cell::new(false),
            progress: RefCell::new(None),
            progress_shown: Cell::new(None),
            pictured: Cell::new(false),
            me: RefCell::default(),
            shown: Rc::default(),
            inhibit: Cell::new(0),
            uri: RefCell::default(),
            observer: RefCell::default(),
        });
        player.connect();
        player
    }

    fn connect(self: &Rc<Self>) {
        *self.me.borrow_mut() = Rc::downgrade(self);
        let me = Rc::downgrade(self);
        self.play.connect_clicked({
            let me = me.clone();
            move |_| {
                if let Some(me) = me.upgrade() {
                    me.toggle();
                }
            }
        });
        self.mute.connect_clicked({
            let me = me.clone();
            move |_| {
                if let Some(me) = me.upgrade() {
                    me.toggle_mute();
                }
            }
        });
        self.fullscreen.connect_clicked({
            let me = me.clone();
            move |_| {
                if let Some(me) = me.upgrade() {
                    me.toggle_fullscreen();
                }
            }
        });
        self.volume.connect_changed({
            let me = me.clone();
            move |value| {
                if let Some(me) = me.upgrade() {
                    me.muted.set(false);
                    me.apply_volume(value);
                }
            }
        });
        self.seek.connect_changed({
            let me = me.clone();
            move |value| {
                if let Some(me) = me.upgrade() {
                    me.seek_to_fraction(value);
                }
            }
        });

        // Ctrl+O, and the window's other actions.
        let open = gio::SimpleAction::new("open", None);
        open.connect_activate({
            let me = me.clone();
            move |_, _| {
                if let Some(me) = me.upgrade() {
                    me.choose_file();
                }
            }
        });
        self.window.add_action(&open);
        self.app.set_accels_for_action("win.open", &["<Control>o"]);

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let me = me.clone();
            move |_, key, _, _| {
                let Some(me) = me.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                me.show_controls();
                match key {
                    gdk::Key::space | gdk::Key::k => me.toggle(),
                    gdk::Key::Left => me.skip(-SKIP_MS),
                    gdk::Key::Right => me.skip(SKIP_MS),
                    gdk::Key::Up => me.nudge_volume(0.05),
                    gdk::Key::Down => me.nudge_volume(-0.05),
                    gdk::Key::m => me.toggle_mute(),
                    gdk::Key::f | gdk::Key::F11 => me.toggle_fullscreen(),
                    gdk::Key::Escape if me.window.is_fullscreen() => me.toggle_fullscreen(),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        });
        self.window.add_controller(keys);

        // A click on the picture plays or pauses; a double click goes full screen and leaves playing alone, so the
        // single click waits to see whether a second comes.
        let click = gtk::GestureClick::new();
        click.connect_released({
            let me = me.clone();
            move |gesture, presses, _, _| {
                let Some(me) = me.upgrade() else { return };
                if let Some(waiting) = me.click_wait.borrow_mut().take() {
                    waiting.remove();
                }
                if presses == 2 {
                    me.toggle_fullscreen();
                } else if presses == 1 {
                    let wait = gtk::Settings::default()
                        .map_or(400, |settings| settings.gtk_double_click_time())
                        .clamp(100, 1000);
                    let later = Rc::downgrade(&me);
                    let source = glib::timeout_add_local_once(
                        Duration::from_millis(wait as u64),
                        move || {
                            if let Some(me) = later.upgrade() {
                                // It has run: there is nothing to remove any more.
                                me.click_wait.borrow_mut().take();
                                me.toggle();
                            }
                        },
                    );
                    me.click_wait.replace(Some(source));
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        self.picture.add_controller(click);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion({
            let me = me.clone();
            move |_, _, _| {
                if let Some(me) = me.upgrade() {
                    me.show_controls();
                }
            }
        });
        self.window.add_controller(motion);

        let drop = gtk::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
        drop.connect_drop({
            let me = me.clone();
            move |_, value, _, _| match (me.upgrade(), value.get::<gio::File>()) {
                (Some(me), Ok(file)) => {
                    me.open(&file.uri());
                    true
                }
                _ => false,
            }
        });
        self.window.add_controller(drop);

        // The window keeps the player alive until it closes.
        let keep = self.clone();
        self.window.connect_close_request(move |_| {
            keep.close();
            glib::Propagation::Proceed
        });
    }

    /// Calls `observer` whenever the state or the position jumps change, which is how MPRIS hears of them.
    pub fn observe(&self, observer: impl Fn(Change) + 'static) {
        *self.observer.borrow_mut() = Some(Box::new(observer));
    }

    fn notify(&self, change: Change) {
        if let Some(observer) = self.observer.borrow().as_ref() {
            observer(change);
        }
    }

    /// Plays `uris` one after another in this window: the first now, the rest as each ends.
    pub fn open_all(self: &Rc<Self>, uris: &[String]) {
        let Some((first, rest)) = uris.split_first() else {
            return;
        };
        self.queue.replace(rest.iter().cloned().collect());
        self.open(first);
    }

    /// Plays `uri` from the start.
    pub fn open(self: &Rc<Self>, uri: &str) {
        self.close();
        self.problem.set_visible(false);
        let me = Rc::downgrade(self);
        let woken = move || {
            if let Some(me) = me.upgrade() {
                me.tick();
            }
        };
        match media::Player::open(uri, woken) {
            Ok(mut player) => {
                player.set_volume(self.volume.value(), self.muted.get());
                self.media.replace(Some(player));
                self.empty.set_visible(false);
                let name = gio::File::for_uri(uri)
                    .basename()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| uri.to_owned());
                self.title.set_text(&name);
                self.window.set_title(Some(&name));
                self.uri.replace(uri.to_owned());
                self.music.set_visible(false);
                self.seek.set_value(0.0);
                self.position.set_text("0:00");
                self.length.set_text("0:00");
                self.play(true);
            }
            Err(error) => self.fail(&error),
        }
    }

    fn fail(&self, error: &str) {
        self.empty.set_visible(self.media.borrow().is_none());
        self.problem
            .set_text(&format!("Couldn’t play this: {error}"));
        self.problem.set_visible(true);
        self.show_controls();
    }

    /// Stops and lets go of what's open.
    fn close(&self) {
        self.media.replace(None);
        self.set_playing(false);
        self.picture.set_visible(false);
        self.picture.set_paintable(None::<&gdk::Paintable>);
        self.music.set_visible(false);
        self.ended.set(false);
    }

    /// The music view's title, artist and cover, from what the file says about itself.
    fn show_song(&self) {
        let (title, artist, album, cover) = {
            let media = self.media.borrow();
            let Some(media) = media.as_ref() else { return };
            if media.has_video() {
                self.music.set_visible(false);
                return;
            }
            (
                media.tag("title"),
                media.tag("artist"),
                media.tag("album"),
                media.cover(),
            )
        };
        let name = gio::File::for_uri(&self.uri.borrow())
            .basename()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (song, by) = song_lines(title, artist, album, &name);
        self.song.set_text(&song);
        self.artist.set_text(&by);
        self.artist.set_visible(!by.is_empty());
        let texture =
            cover.and_then(|bytes| gdk::Texture::from_bytes(&glib::Bytes::from(&bytes)).ok());
        match texture {
            Some(texture) => {
                self.cover.set_paintable(Some(&texture));
                self.cover.remove_css_class("none");
            }
            None => {
                let note = gtk::IconTheme::for_display(&WidgetExt::display(&self.window))
                    .lookup_icon(
                        "audio-x-generic-symbolic",
                        &[],
                        96,
                        1,
                        gtk::TextDirection::None,
                        gtk::IconLookupFlags::empty(),
                    );
                self.cover.set_paintable(Some(&note));
                self.cover.add_css_class("none");
            }
        }
        self.music.set_visible(true);
    }

    fn choose_file(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder()
            .title("Open a video or audio file")
            .build();
        let me = Rc::downgrade(self);
        dialog.open(
            Some(&self.window),
            None::<&gio::Cancellable>,
            move |result| {
                if let (Some(me), Ok(file)) = (me.upgrade(), result) {
                    me.open(&file.uri());
                }
            },
        );
    }

    fn toggle(self: &Rc<Self>) {
        if self.media.borrow().is_some() {
            self.play(!self.playing.get());
        } else {
            self.choose_file();
        }
    }

    /// Plays, or pauses; from the end it starts again.
    fn play(&self, playing: bool) {
        if playing
            && self.ended.replace(false)
            && let Some(media) = self.media.borrow_mut().as_mut()
        {
            media.seek_ms(0);
        }
        if let Some(media) = self.media.borrow_mut().as_mut() {
            media.play(playing);
        }
        self.set_playing(playing && self.media.borrow().is_some());
    }

    fn set_playing(&self, playing: bool) {
        self.playing.set(playing);
        // Paused, the picture fits below the header, which stays; playing, the header fades and it has the window.
        let header = if playing {
            0
        } else {
            self.top
                .first_child()
                .and_then(|bar| bar.compute_bounds(&self.top))
                .map_or(0, |bounds| (bounds.y() + bounds.height()).ceil() as i32)
        };
        self.picture.set_margin_top(header);
        if playing {
            self.start_progress();
        }
        self.play.set_icon_name(if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        self.play.set_tooltip_text(Some(if playing {
            "Pause (Space)"
        } else {
            "Play (Space)"
        }));
        // The screen stays on while a video plays, which `autark-power` reads as an idle inhibitor.
        match (playing, self.inhibit.get()) {
            (true, 0) => self.inhibit.set(self.app.inhibit(
                Some(&self.window),
                gtk::ApplicationInhibitFlags::IDLE,
                Some("Playing a video"),
            )),
            (false, cookie) if cookie != 0 => {
                self.app.uninhibit(cookie);
                self.inhibit.set(0);
            }
            _ => {}
        }
        self.show_controls();
        self.notify(Change::State);
    }

    fn skip(&self, by_ms: i64) {
        let target = {
            let mut media = self.media.borrow_mut();
            let Some(media) = media.as_mut() else { return };
            let now = media.position_ms().unwrap_or(0);
            let target = media
                .duration_ms()
                .map_or(now + by_ms, |length| (now + by_ms).min(length))
                .max(0);
            media.seek_ms(target);
            self.ended.set(false);
            target
        };
        self.notify(Change::Seeked(target));
    }

    fn seek_to_fraction(&self, fraction: f64) {
        let target = {
            let mut media = self.media.borrow_mut();
            let Some(media) = media.as_mut() else { return };
            let Some(length) = media.duration_ms() else {
                return;
            };
            let target = (length as f64 * fraction.clamp(0.0, 1.0)) as i64;
            media.seek_ms(target);
            self.ended.set(false);
            target
        };
        self.notify(Change::Seeked(target));
    }

    fn nudge_volume(&self, by: f64) {
        let volume = (self.volume.value() + by).clamp(0.0, 1.0);
        self.volume.set_value(volume);
        self.muted.set(false);
        self.apply_volume(volume);
    }

    fn toggle_mute(&self) {
        self.muted.set(!self.muted.get());
        self.apply_volume(self.volume.value());
    }

    fn apply_volume(&self, volume: f64) {
        let muted = self.muted.get();
        if let Some(media) = self.media.borrow_mut().as_mut() {
            media.set_volume(volume, muted);
        }
        let icon = if muted || volume == 0.0 {
            "audio-volume-muted-symbolic"
        } else if volume < 0.34 {
            "audio-volume-low-symbolic"
        } else if volume < 0.67 {
            "audio-volume-medium-symbolic"
        } else {
            "audio-volume-high-symbolic"
        };
        self.mute.set_icon_name(icon);
    }

    fn toggle_fullscreen(&self) {
        if self.window.is_fullscreen() {
            self.window.unfullscreen();
            self.fullscreen.set_icon_name("view-fullscreen-symbolic");
        } else {
            self.window.fullscreen();
            self.fullscreen.set_icon_name("view-restore-symbolic");
        }
    }

    /// Shows the controls, and while a video plays hides them again once the pointer has been still.
    fn show_controls(&self) {
        for widget in [
            self.top.upcast_ref::<gtk::Widget>(),
            self.controls.upcast_ref(),
        ] {
            widget.remove_css_class("faded");
            widget.set_can_target(true);
        }
        self.picture.set_cursor(None);
        let generation = self.shown.get().wrapping_add(1);
        self.shown.set(generation);
        if !self.playing.get() {
            return;
        }
        let (top, controls, picture, shown) = (
            self.top.downgrade(),
            self.controls.downgrade(),
            self.picture.downgrade(),
            self.shown.clone(),
        );
        glib::timeout_add_local_once(IDLE, move || {
            let (Some(top), Some(controls), Some(picture)) =
                (top.upgrade(), controls.upgrade(), picture.upgrade())
            else {
                return;
            };
            if shown.get() != generation {
                return;
            }
            for widget in [top.upcast_ref::<gtk::Widget>(), controls.upcast_ref()] {
                widget.add_css_class("faded");
                widget.set_can_target(false);
            }
            picture.set_cursor_from_name(Some("none"));
        });
    }

    /// Moves the seek bar every [`PROGRESS_EVERY`] while playing, when no picture came to take it along (sound only,
    /// or a stall); the timer goes once playback stops.
    fn start_progress(&self) {
        if self.progress.borrow().is_some() {
            return;
        }
        let me = self.me.borrow().clone();
        let source = glib::timeout_add_local(PROGRESS_EVERY, move || {
            let Some(me) = me.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !me.playing.get() {
                me.progress.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            if !me.pictured.replace(false) {
                me.show_progress();
            }
            glib::ControlFlow::Continue
        });
        *self.progress.borrow_mut() = Some(source);
    }

    /// The position and the length, on the labels and the seek bar (unless it is being dragged).
    fn show_progress(&self) {
        self.progress_shown.set(Some(Instant::now()));
        let (position, length) = {
            let media = self.media.borrow();
            let Some(media) = media.as_ref() else { return };
            (media.position_ms(), media.duration_ms())
        };
        self.length
            .set_text(&length.map_or_else(|| "–".to_owned(), clock));
        if let Some(position) = position.filter(|_| !self.seek.dragging()) {
            self.position.set_text(&clock(position));
            if let Some(length) = length {
                self.seek.set_value(position as f64 / length as f64);
            }
        }
    }

    /// What woke it: the pipeline's events, and the newest picture. The video sink hands over a picture only once its
    /// time has come and wakes the main loop then, so it is shown at once and painted at the next refresh.
    fn tick(self: &Rc<Self>) {
        let mut events = Vec::new();
        let mut texture = None;
        {
            let mut media = self.media.borrow_mut();
            let Some(media) = media.as_mut() else { return };
            while let Some(event) = media.poll() {
                events.push(event);
            }
            if let Some((width, height)) = media.frame() {
                texture = Some(gdk::MemoryTexture::new(
                    width as i32,
                    height as i32,
                    gdk::MemoryFormat::B8g8r8x8,
                    &glib::Bytes::from(media.pixels()),
                    width as usize * 4,
                ));
            }
        }
        let mut progress = events.contains(&Event::Ready);
        if let Some(texture) = texture {
            self.picture.set_paintable(Some(&texture));
            self.picture.set_visible(true);
            self.pictured.set(true);
            progress |=
                self.playing.get() && progress_due(self.progress_shown.get(), Instant::now());
        }
        if progress {
            self.show_progress();
        }
        for event in events {
            match event {
                Event::Ended => {
                    let next = self.queue.borrow_mut().pop_front();
                    if let Some(next) = next {
                        self.open(&next);
                        return;
                    }
                    self.ended.set(true);
                    self.set_playing(false);
                    self.seek.set_value(1.0);
                }
                Event::Failed(error) => {
                    self.close();
                    self.fail(&error);
                }
                // The length is known now, and whether there is a picture.
                Event::Ready => {
                    self.show_song();
                    self.notify(Change::State);
                }
                Event::Tags => {
                    if self.music.is_visible() {
                        self.show_song();
                    }
                }
            }
        }
    }
}

impl Deck for Player {
    fn is_open(&self) -> bool {
        self.media.borrow().is_some()
    }

    fn uri(&self) -> String {
        self.uri.borrow().clone()
    }

    fn title(&self) -> String {
        self.window.title().map(Into::into).unwrap_or_default()
    }

    fn playing(&self) -> bool {
        self.playing.get()
    }

    fn position_ms(&self) -> Option<i64> {
        self.media
            .borrow()
            .as_ref()
            .and_then(media::Player::position_ms)
    }

    fn duration_ms(&self) -> Option<i64> {
        self.media
            .borrow()
            .as_ref()
            .and_then(media::Player::duration_ms)
    }

    fn set_play(&self, playing: bool) {
        Player::play(self, playing);
    }

    fn seek_to(&self, ms: i64) {
        let target = ms.max(0);
        {
            let mut media = self.media.borrow_mut();
            let Some(media) = media.as_mut() else { return };
            media.seek_ms(target);
            self.ended.set(false);
        }
        self.notify(Change::Seeked(target));
    }

    fn raise(&self) {
        self.window.present();
    }

    fn quit(&self) {
        self.app.quit();
    }
}

#[cfg(test)]
mod tests {
    use super::{PROGRESS_EVERY, clock, progress_due, song_lines};
    use std::time::{Duration, Instant};

    #[test]
    fn the_seek_bar_rides_on_a_picture_only_once_it_is_due() {
        let start = Instant::now();
        // Never shown: the first picture shows it.
        assert!(progress_due(None, start));
        assert!(!progress_due(
            Some(start),
            start + Duration::from_millis(33)
        ));
        assert!(!progress_due(
            Some(start),
            start + PROGRESS_EVERY - Duration::from_millis(1)
        ));
        assert!(progress_due(Some(start), start + PROGRESS_EVERY));
    }

    #[test]
    fn a_song_shows_its_title_and_who_it_is_by() {
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            song_lines(some("Blue"), some("Joni"), some("Blue (1971)"), "01.flac"),
            ("Blue".to_owned(), "Joni — Blue (1971)".to_owned())
        );
        assert_eq!(
            song_lines(None, some("Joni"), None, "01.flac"),
            ("01.flac".to_owned(), "Joni".to_owned())
        );
        assert_eq!(
            song_lines(None, None, None, "memo.wav"),
            ("memo.wav".to_owned(), String::new())
        );
    }

    #[test]
    fn times_read_as_a_player_shows_them() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(-5), "0:00");
        assert_eq!(clock(83_000), "1:23");
        assert_eq!(clock(3_723_000), "1:02:03");
    }
}
