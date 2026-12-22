//! The Controls page, the Island's home: the levels (volume with its outputs, the screen's brightness, the keyboard's light), a
//! small card for the music that plays and a rail of tiles for the things one reaches for most.
//!
//! Nothing here polls. The sound comes from PipeWire's own events (see [`tiles::audio`]); the brightness and the keyboard light
//! are read when the page opens and after a change of its own, since sysfs says nothing when another program changes them.
//! The one timer is a 60 ms one-shot that spaces out the values of a drag, and it is gone when the page closes.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use autark_common::audio::{self, Snapshot};
use autark_common::backlight::Backlight;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use super::tiles::{self, Events, Rail, Shape, Throttle, TileDef};
use super::{ModulePage, PageEvent};
use crate::island::quick;
use crate::mpris::{self, Command, Summary};

/// The tiles Controls has, in their default order.
const TILES: [TileDef; 8] = [
    TileDef {
        id: "keep-awake",
        title: "Keep awake",
        icon: "lucide-coffee-symbolic",
    },
    TileDef {
        id: "mic",
        title: "Mic mute",
        icon: "lucide-mic-symbolic",
    },
    TileDef {
        id: "screenshot",
        title: "Screenshot",
        icon: "lucide-camera-symbolic",
    },
    TileDef {
        id: "record",
        title: "Record",
        icon: "lucide-circle-dot-symbolic",
    },
    TileDef {
        id: "night",
        title: "Night light",
        icon: "lucide-moon-star-symbolic",
    },
    TileDef {
        id: "mixer",
        title: "Mixer",
        icon: "lucide-sliders-vertical-symbolic",
    },
    TileDef {
        id: "scratchpad",
        title: "Scratchpad",
        icon: "lucide-pencil-symbolic",
    },
    TileDef {
        id: "timer",
        title: "Timer",
        icon: "lucide-alarm-clock-symbolic",
    },
];

/// Hidden until the person puts them on the rail: the mixer has its link beside the volume, and the other three open pages
/// that are not always there.
const HIDDEN: [&str; 3] = ["mixer", "scratchpad", "timer"];

const NAME: &str = "island-controls";

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    let page = Rc::new_cyclic(|me| Controls::new(me.clone()));
    page.wire();
    Some(page)
}

/// What the volume icon shows for a level.
fn volume_icon(volume: f32, muted: bool) -> &'static str {
    if muted || volume <= 0.0 {
        "lucide-volume-x-symbolic"
    } else if volume < 0.34 {
        "lucide-volume-symbolic"
    } else if volume < 0.67 {
        "lucide-volume-1-symbolic"
    } else {
        "lucide-volume-2-symbolic"
    }
}

/// A light the screen or the keyboard has: its place in sysfs, and how bright it can be.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Light {
    /// `backlight` or `leds`, as logind's `SetBrightness` wants it.
    subsystem: &'static str,
    name: String,
    max: u32,
}

impl Light {
    fn path(&self) -> PathBuf {
        PathBuf::from("/sys/class")
            .join(self.subsystem)
            .join(&self.name)
    }

    /// Its level now, from 0 to `max`.
    fn level(&self) -> u32 {
        std::fs::read_to_string(self.path().join("brightness"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0)
            .min(self.max)
    }

    /// Its level as a fraction of the most it can do.
    fn fraction(&self) -> f64 {
        f64::from(self.level()) / f64::from(self.max.max(1))
    }

    /// The raw value for a fraction. A screen is never put below 5 % (it looks off), a keyboard light may go to nothing.
    fn value(&self, fraction: f64) -> u32 {
        let fraction = fraction.clamp(0.0, 1.0);
        let raw = (f64::from(self.max) * fraction).round() as u32;
        if self.subsystem == "backlight" {
            raw.max((f64::from(self.max) * 0.05).ceil() as u32).max(1)
        } else {
            raw
        }
    }
}

/// The screens' backlights, the one `Backlight::find` prefers first.
fn screens() -> Vec<Light> {
    let first = Backlight::find().map(|b| b.name);
    let mut found: Vec<Light> = std::fs::read_dir("/sys/class/backlight")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let max: u32 = std::fs::read_to_string(entry.path().join("max_brightness"))
                .ok()?
                .trim()
                .parse()
                .ok()
                .filter(|max| *max > 0)?;
            Some(Light {
                subsystem: "backlight",
                name,
                max,
            })
        })
        .collect();
    found.sort_by_key(|light| (Some(&light.name) != first.as_ref(), light.name.clone()));
    found
}

/// The keyboard's light, where there is one.
fn keyboard_light() -> Option<Light> {
    let mut found: Vec<Light> = std::fs::read_dir("/sys/class/leds")
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with("kbd_backlight") {
                return None;
            }
            let max: u32 = std::fs::read_to_string(entry.path().join("max_brightness"))
                .ok()?
                .trim()
                .parse()
                .ok()
                .filter(|max| *max > 0)?;
            Some(Light {
                subsystem: "leds",
                name,
                max,
            })
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.into_iter().next()
}

thread_local!(static SYSTEM: RefCell<Option<zbus::Connection>> = const { RefCell::new(None) });

/// Sets a light through logind, which lets the person at the keyboard do it without root.
async fn set_light(subsystem: &'static str, name: String, value: u32) -> Result<(), String> {
    let cached = SYSTEM.with(|c| c.borrow().clone());
    let connection = match cached {
        Some(connection) => connection,
        None => {
            let connection = zbus::Connection::system()
                .await
                .map_err(|e| format!("the system bus: {e}"))?;
            SYSTEM.with(|c| *c.borrow_mut() = Some(connection.clone()));
            connection
        }
    };
    connection
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1/session/auto",
            Some("org.freedesktop.login1.Session"),
            "SetBrightness",
            &(subsystem, name.as_str(), value),
        )
        .await
        .map(drop)
        .map_err(|e| format!("logind refused: {e}"))
}

#[zbus::proxy(
    interface = "org.autark.NightLight1",
    default_service = "org.autark.NightLight1",
    default_path = "/org/autark/NightLight1"
)]
trait NightLight {
    fn toggle(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn active(&self) -> zbus::Result<bool>;
}

/// A row of a level: an icon, a slider and the name of what it moves.
struct Level {
    row: gtk::Box,
    icon: gtk::Image,
    scale: gtk::Scale,
    /// Set while the slider is moved to match the machine, so that is not sent back as a change.
    syncing: Cell<bool>,
    /// When the person last moved the slider: the machine's own reports are not followed for a moment after.
    touched: Cell<Option<Instant>>,
    throttle: RefCell<Option<Rc<Throttle>>>,
}

impl Level {
    fn new(icon: &str, tip: &str) -> Level {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let icon = gtk::Image::from_icon_name(icon);
        icon.add_css_class("island-vol");
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        scale.set_tooltip_text(Some(tip));
        crate::island::speak::name(&scale, tip);
        Level {
            row,
            icon,
            scale,
            syncing: Cell::new(false),
            touched: Cell::new(None),
            throttle: RefCell::new(None),
        }
    }

    /// Follows the machine, unless the person is moving it.
    fn follow(&self, percent: f64) {
        let recent = self
            .touched
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_millis(500));
        if recent || (self.scale.value() - percent).abs() < 0.5 {
            return;
        }
        self.syncing.set(true);
        self.scale.set_value(percent);
        self.syncing.set(false);
    }

    /// The person moved the slider: `send` gets the value (0 to 1) at most every 60 ms.
    fn on_user(self: &Rc<Self>, send: impl Fn(f64) + 'static) {
        *self.throttle.borrow_mut() = Some(Throttle::new(send));
        let this = Rc::downgrade(self);
        self.scale.connect_value_changed(move |scale| {
            let Some(this) = this.upgrade() else { return };
            if this.syncing.get() {
                return;
            }
            this.touched.set(Some(Instant::now()));
            if let Some(throttle) = this.throttle.borrow().as_ref() {
                throttle.push(scale.value() / 100.0);
            }
        });
    }

    fn flush(&self) {
        if let Some(throttle) = self.throttle.borrow().as_ref() {
            throttle.flush();
        }
    }
}

/// The visible name at the end of a level's row, the same width as the output's name in the group.
fn trailing_word(group: &gtk::SizeGroup, text: &str) -> gtk::Label {
    let word = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(14)
        .build();
    group.add_widget(&word);
    word
}

/// The card of the music that plays.
struct MusicCard {
    card: gtk::Box,
    title: gtk::Label,
    detail: gtk::Label,
    transport: gtk::Box,
    /// The middle button: Play, or Pause while the music plays (`play_icon`).
    play: gtk::Button,
    present: Cell<bool>,
}

/// The middle button of the music card: what a press does now, as on the Music page.
fn play_icon(playing: bool) -> (&'static str, &'static str) {
    if playing {
        ("lucide-pause-symbolic", "Pause")
    } else {
        ("lucide-play-symbolic", "Play")
    }
}

pub struct Controls {
    me: Weak<Controls>,
    widget: gtk::Box,
    events: RefCell<Option<Events>>,
    active: Cell<bool>,
    watching: Cell<bool>,
    snapshot: RefCell<Snapshot>,
    // The volume row, and the list of outputs under it.
    volume: Rc<Level>,
    mute: gtk::Button,
    output: gtk::Button,
    outputs: gtk::Box,
    listed: RefCell<Vec<(u32, bool)>>,
    // The screen and the keyboard, where there are any.
    screens: Vec<Light>,
    screen: Cell<usize>,
    brightness: Option<Rc<Level>>,
    display: gtk::Button,
    keys: Option<(Light, Rc<Level>)>,
    music: MusicCard,
    rail: Rc<Rail>,
    night: Cell<bool>,
}

impl Controls {
    fn new(me: Weak<Controls>) -> Controls {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.add_css_class("island-controls");

        // Volume: the mute button, the slider and the output's name, which opens the list of outputs.
        let volume = Rc::new(Level::new("lucide-volume-2-symbolic", "Volume"));
        let mute = gtk::Button::new();
        mute.set_child(Some(&volume.icon));
        mute.add_css_class("island-flat");
        mute.set_tooltip_text(Some("Mute"));
        crate::island::speak::name(&mute, "Mute");
        // The word at the end of each level's row (the output's name, the light's name) shares one width, so they line up.
        let trailing = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        let output = gtk::Button::with_label("Output");
        output.add_css_class("island-flat");
        output.set_tooltip_text(Some("Choose the output"));
        crate::island::speak::name(&output, "Choose the output");
        if let Some(label) = output.child().and_downcast::<gtk::Label>() {
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(14);
        }
        trailing.add_widget(&output);
        volume.row.append(&mute);
        volume.row.append(&volume.scale);
        volume.row.append(&output);
        let outputs = gtk::Box::new(gtk::Orientation::Vertical, 2);
        outputs.set_visible(false);

        // Brightness and the keyboard's light, only where the machine has them.
        let screens = screens();
        let display = gtk::Button::new();
        display.add_css_class("island-flat");
        crate::island::speak::name(&display, "Switch to the next display");
        display.set_visible(screens.len() > 1);
        let brightness = (!screens.is_empty()).then(|| {
            let level = Rc::new(Level::new("lucide-sun-symbolic", "Brightness"));
            level.row.append(&level.icon);
            level.row.append(&level.scale);
            level.row.append(&display);
            level.row.append(&trailing_word(&trailing, "Brightness"));
            level
        });
        let keys = keyboard_light().map(|light| {
            let level = Rc::new(Level::new("lucide-keyboard-symbolic", "Keyboard light"));
            level.row.append(&level.icon);
            level.row.append(&level.scale);
            level
                .row
                .append(&trailing_word(&trailing, "Keyboard light"));
            (light, level)
        });

        // The music card.
        let glyph = gtk::Image::from_icon_name("lucide-music-symbolic");
        glyph.set_pixel_size(18);
        // In the middle of its circle (I21).
        glyph.set_halign(gtk::Align::Center);
        glyph.set_valign(gtk::Align::Center);
        glyph.set_hexpand(true);
        let disc = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        disc.add_css_class("island-glyph");
        disc.set_halign(gtk::Align::Center);
        disc.set_valign(gtk::Align::Center);
        disc.append(&glyph);
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        title.add_css_class("island-level-name");
        let detail = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        detail.add_css_class("island-caption");
        let lines = gtk::Box::new(gtk::Orientation::Vertical, 1);
        lines.set_hexpand(true);
        lines.set_valign(gtk::Align::Center);
        lines.append(&title);
        lines.append(&detail);
        let transport = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let mut play = None;
        for (icon, tip, command) in [
            ("lucide-skip-back-symbolic", "Previous", Command::Previous),
            ("lucide-play-symbolic", "Play or pause", Command::PlayPause),
            ("lucide-skip-forward-symbolic", "Next", Command::Next),
        ] {
            let button = gtk::Button::from_icon_name(icon);
            button.add_css_class("island-flat");
            button.set_tooltip_text(Some(tip));
            crate::island::speak::name(&button, tip);
            button.connect_clicked(move |_| mpris::hub().command(command));
            if command == Command::PlayPause {
                play = Some(button.clone());
            }
            transport.append(&button);
        }
        // The card is on the right of the levels, so it is tall and narrow: the song on top, the buttons under it.
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("island-music-card");
        card.set_hexpand(true);
        card.set_valign(gtk::Align::Fill);
        crate::island::speak::group(&card, "Now playing");
        crate::island::speak::describe(&card, "Click to open Now Playing");
        let song = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        song.append(&disc);
        song.append(&lines);
        transport.set_halign(gtk::Align::Center);
        card.append(&song);
        card.append(&transport);

        // The rail. A tile for a program that is not installed is left off.
        let path = std::env::var("PATH").unwrap_or_default();
        let defs: Vec<TileDef> = TILES
            .iter()
            .filter(|d| {
                d.id != "keep-awake" || quick::find_in_path(quick::KEEP_AWAKE, &path).is_some()
            })
            .copied()
            .collect();
        let rail = Rail::new(defs, NAME, &HIDDEN, Shape::Round);

        // The levels on the left and the music card on the right, so that the page is wide and short; the rail runs under both.
        let levels = gtk::Box::new(gtk::Orientation::Vertical, 8);
        levels.set_hexpand(true);
        let rows: [&gtk::Widget; 2] = [volume.row.upcast_ref(), outputs.upcast_ref()];
        for row in rows {
            levels.append(row);
        }
        if let Some(level) = &brightness {
            levels.append(&level.row);
        }
        if let Some((_, level)) = &keys {
            levels.append(&level.row);
        }
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        top.set_homogeneous(true);
        top.append(&levels);
        top.append(&card);
        widget.append(&top);
        widget.append(&rail.widget);
        widget.set_visible(false);
        Controls {
            me,
            widget,
            events: RefCell::new(None),
            active: Cell::new(false),
            watching: Cell::new(false),
            snapshot: RefCell::default(),
            volume,
            mute,
            output,
            outputs,
            listed: RefCell::default(),
            screens,
            screen: Cell::new(0),
            brightness,
            display,
            keys,
            music: MusicCard {
                card,
                title,
                detail,
                transport,
                play: play.expect("the transport has a play button"),
                present: Cell::new(false),
            },
            rail,
            night: Cell::new(false),
        }
    }

    fn send(&self, event: PageEvent) {
        if let Some(f) = self.events.borrow().as_ref() {
            f(event);
        }
    }

    /// Connects everything, once the page is in its `Rc`.
    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        // Volume and mute act on the default output.
        self.volume.on_user({
            let weak = weak.clone();
            move |fraction| {
                if let Some(id) = weak
                    .upgrade()
                    .and_then(|p| p.snapshot.borrow().default_output)
                {
                    audio::set_volume(id, fraction as f32);
                }
            }
        });
        self.mute.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(id) = weak
                    .upgrade()
                    .and_then(|p| p.snapshot.borrow().default_output)
                {
                    audio::toggle_mute(id);
                }
            }
        });
        self.output.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.outputs.set_visible(!page.outputs.is_visible());
                    page.show_outputs();
                    page.changed();
                }
            }
        });
        if let Some(level) = &self.brightness {
            level.on_user({
                let weak = weak.clone();
                move |fraction| {
                    if let Some(page) = weak.upgrade()
                        && let Some(light) = page.screens.get(page.screen.get())
                    {
                        let value = light.value(fraction);
                        spawn_set(light.subsystem, light.name.clone(), value);
                    }
                }
            });
        }
        self.display.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.screen
                        .set((page.screen.get() + 1) % page.screens.len().max(1));
                    page.show_lights();
                }
            }
        });
        if let Some((light, level)) = &self.keys {
            let light = light.clone();
            level.on_user(move |fraction| {
                spawn_set(light.subsystem, light.name.clone(), light.value(fraction));
            });
        }
        // The music card opens Now Playing; its buttons keep their own clicks.
        let click = gtk::GestureClick::new();
        click.connect_released({
            let weak = weak.clone();
            move |_, _, _, _| {
                if let Some(page) = weak.upgrade()
                    && page.music.present.get()
                {
                    page.send(PageEvent::Show("music"));
                }
            }
        });
        self.music.card.add_controller(click);
        mpris::hub().summary().watch(&self.music.card, {
            let weak = weak.clone();
            move |_, summary| {
                if let Some(page) = weak.upgrade() {
                    page.show_music(summary);
                }
            }
        });
        // The rail.
        self.rail.set_on_resize({
            let weak = weak.clone();
            move || {
                if let Some(page) = weak.upgrade() {
                    page.changed();
                }
            }
        });
        self.rail.set_on_activate({
            let weak = weak.clone();
            move |id| {
                if let Some(page) = weak.upgrade() {
                    page.tile(id);
                }
            }
        });
    }

    /// The card is sized again.
    fn changed(&self) {
        if self.active.get() {
            self.send(PageEvent::Changed);
        }
    }

    /// What a tile does.
    fn tile(&self, id: &'static str) {
        match id {
            "keep-awake" => self.send(PageEvent::KeepAwake),
            "mic" => tiles::toggle_mic(),
            "screenshot" => {
                tiles::run_after_hide(&self.events.borrow(), &["autark-shot", "screen"])
            }
            "record" => tiles::run_after_hide(&self.events.borrow(), &["autark-shot", "record"]),
            "night" => {
                self.night.set(!self.night.get());
                self.rail.set_on("night", self.night.get());
                glib::spawn_future_local(async {
                    let toggled = async {
                        NightLightProxy::new(&zbus::Connection::session().await?)
                            .await?
                            .toggle()
                            .await
                    };
                    if let Err(err) = toggled.await {
                        eprintln!("island: night light: {err}");
                    }
                });
            }
            "mixer" | "scratchpad" | "timer" => {
                if let Some(page) = TILES.iter().find(|d| d.id == id) {
                    self.send(PageEvent::Show(page.id));
                }
            }
            _ => {}
        }
    }

    /// Starts watching the sound, once, from the first time the page is shown.
    fn watch_audio(&self) {
        if self.watching.replace(true) {
            return;
        }
        let weak = self.me.clone();
        tiles::audio().watch(&self.widget, move |_, snapshot| {
            if let Some(page) = weak.upgrade() {
                *page.snapshot.borrow_mut() = snapshot.clone();
                if page.active.get() {
                    page.show_audio();
                }
            }
        });
    }

    fn show_audio(&self) {
        let snapshot = self.snapshot.borrow();
        let output = snapshot.output();
        self.volume.row.set_visible(output.is_some());
        let level = output.and_then(|d| d.level).unwrap_or_default();
        self.volume
            .icon
            .set_icon_name(Some(volume_icon(level.volume, level.muted)));
        crate::island::speak::name(&self.mute, if level.muted { "Unmute" } else { "Mute" });
        self.volume.follow(f64::from(level.volume * 100.0));
        let name = output.map_or("Output".to_owned(), |d| d.nick.clone());
        if let Some(label) = self.output.child().and_downcast::<gtk::Label>()
            && label.label() != name
        {
            label.set_label(&name);
            crate::island::speak::name(&self.output, &format!("Output: {name}, choose another"));
        }
        drop(snapshot);
        self.show_outputs();
        let muted = tiles::mic_muted(&self.snapshot.borrow());
        self.rail.set_on("mic", muted);
    }

    /// The list of outputs under the volume row, made again only when what it lists changed.
    fn show_outputs(&self) {
        if !self.outputs.is_visible() {
            return;
        }
        let snapshot = self.snapshot.borrow();
        let now: Vec<(u32, bool)> = snapshot
            .outputs
            .iter()
            .map(|d| (d.id, Some(d.id) == snapshot.default_output))
            .collect();
        if *self.listed.borrow() == now && self.outputs.first_child().is_some() {
            return;
        }
        while let Some(child) = self.outputs.first_child() {
            self.outputs.remove(&child);
        }
        for device in &snapshot.outputs {
            let text = if device.kind.is_empty() {
                device.nick.clone()
            } else {
                format!("{} · {}", device.nick, device.kind)
            };
            let button = gtk::Button::with_label(&text);
            button.add_css_class("island-flat");
            if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                label.set_xalign(0.0);
            }
            if Some(device.id) == snapshot.default_output {
                button.add_css_class("on");
            }
            let id = device.id;
            button.connect_clicked(move |_| audio::set_default(id));
            self.outputs.append(&button);
        }
        let mixer = gtk::Button::with_label("Open the mixer");
        mixer.add_css_class("island-flat");
        if let Some(label) = mixer.child().and_downcast::<gtk::Label>() {
            label.set_xalign(0.0);
        }
        let weak = self.me.clone();
        mixer.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.send(PageEvent::Show("mixer"));
            }
        });
        self.outputs.append(&mixer);
        drop(snapshot);
        *self.listed.borrow_mut() = now;
        self.changed();
    }

    /// The sliders of the screen and the keyboard, read from sysfs.
    fn show_lights(&self) {
        if let Some(level) = &self.brightness
            && let Some(light) = self.screens.get(self.screen.get())
        {
            level.follow((light.fraction() * 100.0).clamp(5.0, 100.0));
            if self.screens.len() > 1 {
                let shown = self.screen.get() + 1;
                self.display.set_label(&format!("Display {shown}"));
                crate::island::speak::name(
                    &self.display,
                    &format!("Display {shown}, switch to the next"),
                );
            }
        }
        if let Some((light, level)) = &self.keys {
            level.follow(light.fraction() * 100.0);
        }
    }

    fn show_music(&self, summary: &Summary) {
        let present = summary.present;
        self.music.present.set(present);
        let (title, detail) = if present {
            let title = if summary.title.is_empty() {
                summary.identity.clone()
            } else {
                summary.title.clone()
            };
            (title, summary.artist.clone())
        } else {
            ("Nothing playing".to_owned(), String::new())
        };
        if self.music.title.label() != title {
            self.music.title.set_label(&title);
        }
        if self.music.detail.label() != detail {
            self.music.detail.set_label(&detail);
        }
        self.music.detail.set_visible(!detail.is_empty());
        self.music.transport.set_visible(present);
        let (icon, tip) = play_icon(summary.present && summary.playing);
        if self.music.play.icon_name().as_deref() != Some(icon) {
            self.music.play.set_icon_name(icon);
            self.music.play.set_tooltip_text(Some(tip));
            crate::island::speak::name(&self.music.play, tip);
        }
    }
}

/// Sets a light without waiting for it, and says what went wrong.
fn spawn_set(subsystem: &'static str, name: String, value: u32) {
    glib::spawn_future_local(async move {
        if let Err(err) = set_light(subsystem, name, value).await {
            eprintln!("island: controls: {err}");
        }
    });
}

impl ModulePage for Controls {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if active {
            self.watch_audio();
            self.show_audio();
            self.show_lights();
            self.show_music(&mpris::hub().summary().get());
            // Night light's state, once, as the page opens.
            let weak = self.me.clone();
            glib::spawn_future_local(async move {
                let read = async {
                    NightLightProxy::new(&zbus::Connection::session().await?)
                        .await?
                        .active()
                        .await
                };
                if let (Ok(on), Some(page)) = (read.await, weak.upgrade()) {
                    page.night.set(on);
                    page.rail.set_on("night", on);
                }
            });
        } else {
            // A value that is waiting goes out now, and no timer is left behind.
            self.volume.flush();
            if let Some(level) = &self.brightness {
                level.flush();
            }
            if let Some((_, level)) = &self.keys {
                level.flush();
            }
            self.outputs.set_visible(false);
        }
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.events.borrow_mut() = Some(f);
    }

    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        if mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
            return false;
        }
        self.rail.key(key)
    }

    /// Escape closes the list of outputs first.
    fn escape(&self) -> bool {
        if self.outputs.is_visible() {
            self.outputs.set_visible(false);
            self.changed();
            return true;
        }
        false
    }

    fn keep_awake_changed(&self, on: bool) {
        self.rail.set_on("keep-awake", on);
    }
}

/// The page with its list of outputs open, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let page = Rc::new_cyclic(|me| Controls::new(me.clone()));
    page.outputs.set_visible(true);
    page.show_outputs();
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&page.widget);
    root.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_music_card_shows_pause_while_the_music_plays() {
        // I18: the middle button always said Play.
        assert_eq!(play_icon(true), ("lucide-pause-symbolic", "Pause"));
        assert_eq!(play_icon(false), ("lucide-play-symbolic", "Play"));
    }

    #[test]
    fn the_volume_icon_follows_the_level_and_the_mute() {
        assert_eq!(volume_icon(0.5, true), "lucide-volume-x-symbolic");
        assert_eq!(volume_icon(0.0, false), "lucide-volume-x-symbolic");
        assert_eq!(volume_icon(0.2, false), "lucide-volume-symbolic");
        assert_eq!(volume_icon(0.5, false), "lucide-volume-1-symbolic");
        assert_eq!(volume_icon(0.9, false), "lucide-volume-2-symbolic");
    }

    #[test]
    fn a_screen_is_never_put_below_five_percent_and_a_keyboard_light_may_go_dark() {
        let screen = Light {
            subsystem: "backlight",
            name: "intel_backlight".into(),
            max: 1000,
        };
        assert_eq!(screen.value(0.0), 50);
        assert_eq!(screen.value(0.5), 500);
        assert_eq!(screen.value(2.0), 1000);
        let keys = Light {
            subsystem: "leds",
            name: "platform::kbd_backlight".into(),
            max: 3,
        };
        assert_eq!(keys.value(0.0), 0);
        assert_eq!(keys.value(0.5), 2);
        assert_eq!(keys.value(1.0), 3);
    }

    #[test]
    fn the_default_tiles_leave_out_the_ones_that_open_pages_that_may_not_be_there() {
        let layout = tiles::Layout::default();
        let shown: Vec<&str> = layout.shown(&TILES, &HIDDEN).iter().map(|d| d.id).collect();
        assert_eq!(
            shown,
            ["keep-awake", "mic", "screenshot", "record", "night"]
        );
    }
}
