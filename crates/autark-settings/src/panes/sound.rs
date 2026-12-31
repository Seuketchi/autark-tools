//! Sound: the default output's volume, mute and balance, which output and input to use, the input's volume and
//! live level, all from PipeWire through `autark_common::audio` and changed through `wpctl`, as the bar does. Sound
//! effects are `sound.toml`'s `effects`, which the tools read each time they'd play one.
//!
//! The pictures move only while the page is on screen, and the bars not at all under Reduce motion.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::audio::{self, Balance, Device, Level, Snapshot, wpctl};
use autark_common::{motion, theme};
use gtk::glib;
use gtk::prelude::*;

use crate::ui::live;
use crate::{config, ui};

mod picture;

/// What the test sound row says, and what it says instead when the chime would not be heard.
const TEST_NOTE: &str = "A short chime on the chosen output";
const TEST_MUTED: &str = "The output is muted, so you won’t hear it";

/// The input level's segments, and how many are lit before the warning colour.
const SEGMENTS: usize = 12;
const SAFE: usize = 9;

/// How often the bars take another step, in seconds.
const BEAT: f64 = 1.0 / 30.0;

/// What starts PipeWire again, with what plays through it.
const RESTART: [&str; 6] = [
    "systemctl",
    "--user",
    "restart",
    "pipewire.service",
    "pipewire-pulse.service",
    "wireplumber.service",
];

struct Sound {
    /// Everything there is to set; away while PipeWire isn't running.
    running: gtk::Box,
    /// The picture that says PipeWire isn't running.
    silent: gtk::Overlay,
    restart: gtk::Button,
    output: picture::Output,
    volume: gtk::Scale,
    mute: gtk::Switch,
    /// From -100, all left, to 100.
    balance: gtk::Scale,
    balance_row: gtk::Box,
    /// Each device's balance, `None` for one without a left and a right.
    balances: RefCell<HashMap<u32, Option<f32>>>,
    /// Plays a chime on the default output, one side at a time.
    test: gtk::Button,
    /// The note under "Test sound".
    test_note: RefCell<Option<gtk::Label>>,
    /// When the test sound began, while it plays.
    testing: Cell<Option<Instant>>,
    cards: gtk::Box,
    input: picture::Input,
    inputs: gtk::Box,
    /// The input rows, which go above the level row in the same group.
    input_rows: RefCell<Vec<gtk::Widget>>,
    mic: gtk::Scale,
    mic_mute: gtk::Switch,
    level: gtk::DrawingArea,
    /// The input level as drawn, from 0 to 1, falling back slowly.
    shown_level: Cell<f64>,
    snapshot: RefCell<Snapshot>,
    /// Set while the controls are moved to match PipeWire, so that isn't sent back as a change.
    syncing: Cell<bool>,
    /// Dragging sends a value every few milliseconds; only the latest is applied, at most every 60 ms.
    output_due: Cell<bool>,
    mic_due: Cell<bool>,
    meter: RefCell<Option<audio::Meter>>,
    /// What's playing, listened to while the bars move.
    capture: RefCell<Option<audio::Capture>>,
}

pub fn build() -> gtk::Widget {
    let (page, sound) = make();
    sound.follow();
    page
}

/// The page, not yet told anything by PipeWire.
fn make() -> (gtk::Widget, Rc<Sound>) {
    let (page, column) = ui::page();
    column.append(&ui::title("Sound", None));

    let volume = scale();
    volume.set_hexpand(true);
    ui::name(&volume, "Output volume");
    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    pill.add_css_class("sound-pill");
    pill.append(&picture::drawn(18, picture::MUTE, |p| &p.text));
    pill.append(&volume);
    pill.append(&picture::drawn(18, picture::LOUD, |p| &p.text));
    let restart = ui::button("Restart it", |_| {});
    restart.add_css_class("suggested");
    let balance = gtk::Scale::with_range(gtk::Orientation::Horizontal, -100.0, 100.0, 1.0);
    balance.add_css_class("balance");
    balance.set_width_request(200);
    balance.set_draw_value(false);
    balance.set_has_origin(false);
    ui::wheel_needs_focus(&balance);
    ui::name(&balance, "Balance");
    let mic = scale();
    mic.set_width_request(160);
    ui::name(&mic, "Input volume");
    let level = gtk::DrawingArea::builder()
        .content_width((SEGMENTS * 11 - 3) as i32)
        .content_height(16)
        .valign(gtk::Align::Center)
        .build();
    ui::name(&level, "Input level");

    let line = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    let marked = gtk::Overlay::new();
    marked.set_child(Some(&balance));
    marked.add_overlay(&middle(&balance));
    line.append(&ui::note("Left"));
    line.append(&marked);
    line.append(&ui::note("Right"));
    let balance_row = ui::row("Balance", None, &line);
    balance_row.set_visible(false);

    let sound = Rc::new(Sound {
        running: gtk::Box::new(gtk::Orientation::Vertical, 20),
        silent: picture::silent(&restart),
        restart,
        output: picture::output(&pill),
        volume,
        mute: gtk::Switch::new(),
        balance,
        balance_row,
        balances: RefCell::default(),
        test: ui::button("Play", |_| {}),
        test_note: RefCell::default(),
        testing: Cell::new(None),
        cards: gtk::Box::new(gtk::Orientation::Vertical, 0),
        input: picture::input(),
        inputs: ui::group(),
        input_rows: RefCell::default(),
        mic,
        mic_mute: gtk::Switch::new(),
        level,
        shown_level: Cell::new(0.0),
        snapshot: RefCell::default(),
        syncing: Cell::new(false),
        output_due: Cell::new(false),
        mic_due: Cell::new(false),
        meter: RefCell::default(),
        capture: RefCell::default(),
    });

    let group = ui::group();
    sound.mute.set_valign(gtk::Align::Center);
    ui::name(&sound.mute, "Mute");
    group.append(&ui::row("Mute", None, &sound.mute));
    group.append(&sound.balance_row);
    ui::name(&sound.test, "Play a test sound");
    let test_row = ui::row("Test sound", Some(TEST_NOTE), &sound.test);
    *sound.test_note.borrow_mut() = test_row
        .first_child()
        .and_then(|text| text.last_child())
        .and_downcast::<gtk::Label>();
    group.append(&test_row);
    let effects = config::get_bool(&config::read("sound"), "effects").unwrap_or(true);
    let status = ui::note("");
    status.add_css_class("error");
    status.set_visible(false);
    let effects = ui::switch(effects, {
        let status = status.clone();
        move |on| {
            let written = config::edit("sound", |document| config::set_in(document, "effects", on));
            status.set_visible(written.is_err());
            let kept = written.is_ok();
            if let Err(error) = written {
                status.set_label(&error);
            }
            kept
        }
    });
    ui::name(&effects, "Play sound effects");
    group.append(&ui::row(
        "Play sound effects",
        Some("Alerts and the screenshot shutter"),
        &effects,
    ));

    let line = gtk::Box::new(gtk::Orientation::Horizontal, 32);
    line.append(&sound.level);
    line.append(&sound.mic);
    sound.inputs.append(&ui::row("Input level", None, &line));
    sound.mic_mute.set_valign(gtk::Align::Center);
    ui::name(&sound.mic_mute, "Mute microphone");
    sound
        .inputs
        .append(&ui::row("Mute microphone", None, &sound.mic_mute));
    let microphone = gtk::Box::new(gtk::Orientation::Vertical, 10);
    microphone.append(&sound.input.frame);
    microphone.append(&sound.inputs);

    sound.running.append(&sound.output.frame);
    sound
        .running
        .append(&ui::section("Output", None, &sound.cards));
    sound.running.append(&group);
    sound
        .running
        .append(&ui::section("Input", None, &microphone));
    sound.silent.set_visible(false);
    column.append(&sound.silent);
    column.append(&sound.running);
    ui::status_at_top(&column, &status);

    sound.connect();
    // Listens to the microphone and to what's playing only while the page is on screen.
    page.connect_map({
        let sound = Rc::downgrade(&sound);
        move |_| {
            if let Some(sound) = sound.upgrade() {
                sound.listen();
            }
        }
    });
    page.connect_unmap({
        let sound = Rc::downgrade(&sound);
        move |_| {
            if let Some(sound) = sound.upgrade() {
                sound.deafen();
            }
        }
    });
    (page.upcast(), sound)
}

fn scale() -> gtk::Scale {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    scale.set_draw_value(false);
    scale.set_valign(gtk::Align::Center);
    ui::wheel_needs_focus(&scale);
    scale
}

/// The mark at the middle of the balance slider, and the line from it to the knob.
fn middle(balance: &gtk::Scale) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_can_target(false);
    let scale = balance.downgrade();
    area.set_draw_func(move |_, cr, _, height| {
        let Some(scale) = scale.upgrade() else { return };
        let trough = scale.range_rect();
        let (start, end) = scale.slider_range();
        let middle = f64::from(trough.x()) + f64::from(trough.width()) / 2.0;
        let knob = f64::from(start + end) / 2.0;
        let y = f64::from(height) / 2.0;
        live::source(cr, &theme::look().palette.accent);
        let reach = (knob - middle).abs() - f64::from(end - start) / 2.0;
        if reach > 0.0 {
            let from = if knob < middle {
                middle - reach
            } else {
                middle
            };
            cr.rectangle(from, y - 2.0, reach, 4.0);
        }
        // Under the knob while it is at the middle.
        if scale.value() != 0.0 {
            cr.rectangle(middle - 1.0, y - 7.0, 2.0, 14.0);
        }
        let _ = cr.fill();
    });
    theme::redraw_on_change(&area);
    balance.connect_value_changed({
        let area = area.clone();
        move |_| area.queue_draw()
    });
    area
}

impl Sound {
    /// Follows PipeWire until it can't be reached, then says so.
    fn follow(self: &Rc<Self>) {
        let (snapshots, balances) = audio::spawn_balanced();
        let sound = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(balance) = balances.recv().await {
                let Some(sound) = sound.upgrade() else { return };
                sound.balance(balance);
            }
        });
        let sound = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(snapshot) = snapshots.recv().await {
                sound.show(snapshot);
            }
            sound.stopped();
        });
    }

    fn connect(self: &Rc<Self>) {
        for (scale, output) in [
            (&self.volume, true),
            (&self.balance, true),
            (&self.mic, false),
        ] {
            let sound = Rc::downgrade(self);
            scale.connect_value_changed(move |_| {
                let Some(sound) = sound.upgrade() else { return };
                if output {
                    sound.draw_output();
                }
                if !sound.syncing.get() {
                    sound.apply_soon(output);
                }
            });
        }
        let sound = Rc::downgrade(self);
        self.mute.connect_state_set(move |_, on| {
            if let Some(sound) = sound.upgrade()
                && !sound.syncing.get()
                && let Some(id) = sound.snapshot.borrow().default_output
            {
                wpctl(&["set-mute", &id.to_string(), if on { "1" } else { "0" }]);
            }
            glib::Propagation::Proceed
        });
        let sound = Rc::downgrade(self);
        self.mic_mute.connect_state_set(move |_, on| {
            if let Some(sound) = sound.upgrade()
                && !sound.syncing.get()
                && let Some(id) = sound.snapshot.borrow().default_input
            {
                wpctl(&["set-mute", &id.to_string(), if on { "1" } else { "0" }]);
            }
            glib::Propagation::Proceed
        });
        let sound = Rc::downgrade(self);
        self.test.connect_clicked(move |_| {
            if let Some(sound) = sound.upgrade() {
                sound.test_sides();
            }
        });
        let sound = Rc::downgrade(self);
        self.restart.connect_clicked(move |_| {
            if let Some(sound) = sound.upgrade() {
                sound.start_again();
            }
        });
        let sound = Rc::downgrade(self);
        self.level.set_draw_func(move |_, cr, _, height| {
            let Some(sound) = sound.upgrade() else { return };
            let look = theme::look();
            let lit = (sound.shown_level.get() * SEGMENTS as f64).round() as usize;
            for index in 0..SEGMENTS {
                let (colour, alpha) = match index {
                    index if index >= lit => (&look.palette.text, 0.12),
                    index if index < SAFE => (&look.palette.accent, 1.0),
                    _ => (&look.palette.warning, 1.0),
                };
                theme::set_source(cr, colour, alpha);
                rounded(cr, index as f64 * 11.0, 0.0, 6.0, f64::from(height), 3.0);
                cr.fill().ok();
            }
        });
        theme::redraw_on_change(&self.level);
        let sound = Rc::downgrade(self);
        let last = Cell::new(0.0);
        let peak = Cell::new(0.0_f32);
        live::animate(&self.output.area, move |seconds| {
            let Some(sound) = sound.upgrade() else {
                return false;
            };
            if let Some(capture) = sound.capture.borrow().as_ref() {
                while let Ok(chunk) = capture.samples.try_recv() {
                    peak.set(chunk.iter().fold(peak.get(), |peak, s| peak.max(s.abs())));
                }
            }
            // A new map starts the seconds from nought again.
            if seconds < last.get() || seconds - last.get() >= BEAT {
                last.set(seconds);
                picture::pushed(&mut sound.output.shown.borrow_mut().bars, peak.replace(0.0));
            }
            true
        });
    }

    /// Sends the slider's value once the drag has paused for a moment.
    fn apply_soon(self: &Rc<Self>, output: bool) {
        let due = if output {
            &self.output_due
        } else {
            &self.mic_due
        };
        if due.replace(true) {
            return;
        }
        let sound = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(60), move || {
            let Some(sound) = sound.upgrade() else { return };
            let snapshot = sound.snapshot.borrow();
            if output {
                sound.output_due.set(false);
                if let Some(device) = snapshot.output() {
                    audio::set_balanced(
                        device.id,
                        &device.name,
                        sound.volume.value() as f32 / 100.0,
                        sound.lean(),
                    );
                }
            } else {
                sound.mic_due.set(false);
                if let Some(id) = snapshot.default_input {
                    audio::set_volume(id, sound.mic.value() as f32 / 100.0);
                }
            }
        });
    }

    /// The balance of the output in use, as the slider has it; even for one without sides.
    fn lean(&self) -> f32 {
        if self.balance_row.is_visible() {
            self.balance.value() as f32 / 100.0
        } else {
            0.0
        }
    }

    /// The output's picture, as the controls now stand.
    fn draw_output(&self) {
        let snapshot = self.snapshot.borrow();
        let device = snapshot.output();
        let level = device.and_then(|device| device.level);
        let muted = level.is_some_and(|level| level.muted);
        let volume = self.volume.value() as f32 / 100.0;
        self.output
            .name
            .set_label(device.map_or("No output", |device| device.nick.as_str()));
        self.output.said.set_label(&if muted {
            "Muted".to_owned()
        } else {
            format!("Output volume {:.0}%", volume * 100.0)
        });
        set_class(&self.output.frame, "off", muted);
        let mut shown = self.output.shown.borrow_mut();
        shown.sign = sign(device.map_or("", |device| device.kind));
        shown.volume = audio::balanced(volume, self.lean()).map(f64::from);
        shown.muted = muted;
        drop(shown);
        self.output.area.queue_draw();
    }

    fn balance(&self, (id, balance): Balance) {
        self.balances.borrow_mut().insert(id, balance);
        self.show_balance();
    }

    fn show_balance(&self) {
        let balance = self
            .snapshot
            .borrow()
            .default_output
            .and_then(|id| self.balances.borrow().get(&id).copied().flatten());
        self.balance_row.set_visible(balance.is_some());
        if let Some(balance) = balance
            && !self.output_due.get()
        {
            let before = self.syncing.replace(true);
            self.balance.set_value((f64::from(balance) * 100.0).round());
            self.syncing.set(before);
        }
        self.draw_output();
    }

    fn show(self: &Rc<Self>, snapshot: Snapshot) {
        self.silent.set_visible(false);
        self.running.set_visible(true);
        self.restart.set_sensitive(true);
        let before = self.snapshot.replace(snapshot.clone());
        self.syncing.set(true);
        let output = snapshot.output().and_then(|device| device.level);
        self.volume.set_sensitive(output.is_some());
        self.balance.set_sensitive(output.is_some());
        self.mute.set_sensitive(output.is_some());
        self.test.set_sensitive(snapshot.default_output.is_some());
        if let Some(note) = self.test_note.borrow().as_ref() {
            note.set_label(if silent(output) {
                TEST_MUTED
            } else {
                TEST_NOTE
            });
        }
        if let Some(level) = output
            && !self.output_due.get()
        {
            self.volume.set_value(f64::from(level.volume) * 100.0);
            self.mute.set_active(level.muted);
        }
        let input = snapshot.input().and_then(|device| device.level);
        self.mic.set_sensitive(input.is_some());
        if let Some(level) = input
            && !self.mic_due.get()
        {
            self.mic.set_value(f64::from(level.volume) * 100.0);
            self.mic_mute.set_active(level.muted);
        }
        self.mic_mute.set_sensitive(input.is_some());
        self.syncing.set(false);
        let muted = input.is_some_and(|level| level.muted);
        self.input.shown.borrow_mut().muted = muted;
        set_class(&self.input.frame, "off", muted);
        self.input.area.queue_draw();
        self.show_balance();

        let names = |devices: &[Device]| {
            devices
                .iter()
                .map(|device| (device.id, device.nick.clone(), device.kind))
                .collect::<Vec<_>>()
        };
        if (names(&snapshot.outputs), snapshot.default_output)
            != (names(&before.outputs), before.default_output)
            || before == Snapshot::default()
        {
            ui::rebuild_keeping_focus(&[&self.cards], || {
                ui::clear(&self.cards);
                self.cards
                    .append(&cards(&snapshot.outputs, snapshot.default_output));
            });
        }
        if (names(&snapshot.inputs), snapshot.default_input)
            != (names(&before.inputs), before.default_input)
            || before == Snapshot::default()
        {
            for row in self.input_rows.take() {
                self.inputs.remove(&row);
            }
            let rows = inputs(&snapshot.inputs, snapshot.default_input);
            for row in rows.iter().rev() {
                self.inputs.prepend(row);
            }
            *self.input_rows.borrow_mut() = rows;
            // A different microphone: listen to that one instead.
            if before.default_input != snapshot.default_input {
                self.meter.borrow_mut().take();
            }
        }
        if self.level.is_mapped() {
            self.listen();
        }
    }

    /// Starts showing the default input's level, and what's playing.
    fn listen(self: &Rc<Self>) {
        if motion::enabled() && self.capture.borrow().is_none() {
            *self.capture.borrow_mut() = Some(audio::capture_output_as("Settings"));
        }
        if self.meter.borrow().is_some() || self.snapshot.borrow().default_input.is_none() {
            return;
        }
        let meter = audio::meter();
        let peaks = meter.peaks.clone();
        *self.meter.borrow_mut() = Some(meter);
        let sound = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // Peaks come about every 20 ms; the picture's line takes one in two.
            let mut held: Option<f32> = None;
            while let Ok(peak) = peaks.recv().await {
                let Some(sound) = sound.upgrade() else { return };
                // Shown in decibels, the bottom of the scale 60 dB down, as level meters are.
                let level =
                    ((20.0 * f64::from(peak.max(1e-6)).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
                sound
                    .shown_level
                    .set(level.max(sound.shown_level.get() * 0.85));
                sound.level.queue_draw();
                match held.take() {
                    None => held = Some(peak),
                    Some(first) if motion::enabled() => {
                        picture::pushed(&mut sound.input.shown.borrow_mut().bars, first.max(peak));
                        sound.input.area.queue_draw();
                    }
                    Some(_) => {}
                }
            }
        });
    }

    /// Stops listening to the microphone and to what's playing.
    fn deafen(&self) {
        self.meter.borrow_mut().take();
        self.capture.borrow_mut().take();
        self.shown_level.set(0.0);
        self.level.queue_draw();
    }

    /// Plays the chime left, right and both, the picture following it.
    fn test_sides(self: &Rc<Self>) {
        audio::play_sides();
        // A second press follows the newest chime, with the one timer.
        if self.testing.replace(Some(Instant::now())).is_some() {
            return;
        }
        let sound = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(30), move || {
            let Some(sound) = sound.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let test = sound
                .testing
                .get()
                .and_then(|began| picture::sounding(began.elapsed().as_millis() as u64));
            sound.output.shown.borrow_mut().test = test;
            sound.output.area.queue_draw();
            if test.is_some() {
                glib::ControlFlow::Continue
            } else {
                sound.testing.set(None);
                glib::ControlFlow::Break
            }
        });
    }

    fn stopped(&self) {
        self.deafen();
        self.snapshot.take();
        self.balances.borrow_mut().clear();
        self.running.set_visible(false);
        self.silent.set_visible(true);
        self.restart.set_sensitive(true);
    }

    /// Restarts PipeWire and listens for it again.
    fn start_again(self: &Rc<Self>) {
        self.restart.set_sensitive(false);
        let sound = self.clone();
        glib::spawn_future_local(async move {
            let ran = gtk::gio::spawn_blocking(|| {
                std::process::Command::new(RESTART[0])
                    .args(&RESTART[1..])
                    .status()
            })
            .await;
            match ran {
                Ok(Ok(status)) if status.success() => {}
                other => eprintln!("sound: {}: {other:?}", RESTART.join(" ")),
            }
            sound.follow();
        });
    }
}

/// Whether a chime on an output at `level` would not be heard.
fn silent(level: Option<Level>) -> bool {
    level.is_some_and(|level| level.muted || level.volume <= 0.0)
}

fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

/// The sign of a device's kind.
fn sign(kind: &str) -> &'static str {
    match kind {
        "Bluetooth" => picture::HEADPHONES,
        "HDMI" => picture::MONITOR,
        _ => picture::SPEAKER,
    }
}

fn kind_words(kind: &'static str) -> &'static str {
    if kind == "Internal" { "Built-in" } else { kind }
}

/// A button that makes `device` the default, saying whether it is.
fn pick(device: &Device, chosen: bool, child: &impl IsA<gtk::Widget>) -> gtk::Button {
    let button = gtk::Button::builder().child(child).build();
    ui::name(&button, &device.nick);
    button.update_state(&[gtk::accessible::State::Checked(if chosen {
        gtk::AccessibleTristate::True
    } else {
        gtk::AccessibleTristate::False
    })]);
    let id = device.id;
    button.connect_clicked(move |_| audio::set_default(id));
    button
}

/// A device's name over its kind.
fn named(device: &Device, class: &str, kind: &str) -> gtk::Box {
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_valign(gtk::Align::Center);
    words.set_hexpand(true);
    let name = gtk::Label::new(Some(&device.nick));
    name.add_css_class(class);
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    words.append(&name);
    words.append(&ui::note(kind));
    words
}

fn mark(chosen: bool) -> gtk::Label {
    let mark = gtk::Label::new(Some(if chosen { "✓" } else { "" }));
    mark.add_css_class("mark");
    mark.set_width_chars(1);
    mark
}

/// A card per output, three to a line, the one in use marked.
fn cards(devices: &[Device], default: Option<u32>) -> gtk::Widget {
    if devices.is_empty() {
        return ui::note("No outputs").upcast();
    }
    let grid = gtk::Grid::new();
    grid.set_column_homogeneous(true);
    grid.set_column_spacing(12);
    grid.set_row_spacing(12);
    for (index, device) in devices.iter().enumerate() {
        let chosen = Some(device.id) == default;
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        line.append(&picture::drawn(22, sign(device.kind), |p| &p.text));
        line.append(&named(device, "sound-card-name", kind_words(device.kind)));
        // Only the one in use keeps room for it, so the others' names get the whole card.
        if chosen {
            line.append(&mark(chosen));
        }
        let card = pick(device, chosen, &line);
        card.add_css_class("sound-card");
        set_class(&card, "chosen", chosen);
        grid.attach(&card, (index % 3) as i32, (index / 3) as i32, 1, 1);
    }
    grid.upcast()
}

/// A row per input, the one in use ticked.
fn inputs(devices: &[Device], default: Option<u32>) -> Vec<gtk::Widget> {
    if devices.is_empty() {
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        return vec![ui::row("No inputs", None, &end).upcast()];
    }
    devices
        .iter()
        .map(|device| {
            let chosen = Some(device.id) == default;
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
            line.append(&mark(chosen));
            let kind = if device.kind == "Bluetooth" {
                "Bluetooth headset"
            } else {
                kind_words(device.kind)
            };
            line.append(&named(device, "sound-input-name", kind));
            let button = pick(device, chosen, &line);
            for class in ["row", "app-row", "pick"] {
                button.add_css_class(class);
            }
            button.upcast()
        })
        .collect()
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, PI + FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use autark_common::audio::Level;

    use super::*;
    use crate::ui::tests::settle;

    fn under(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![widget.clone()];
        let mut child = widget.first_child();
        while let Some(next) = child {
            found.extend(under(&next));
            child = next.next_sibling();
        }
        found
    }

    /// The label on screen that says `text`.
    fn label(page: &gtk::Widget, text: &str) -> Option<gtk::Label> {
        under(page)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .find(|label| label.text() == text && label.is_mapped())
    }

    fn classed(page: &gtk::Widget, class: &str) -> Vec<gtk::Widget> {
        under(page)
            .into_iter()
            .filter(|widget| widget.has_css_class(class) && widget.is_mapped())
            .collect()
    }

    fn output(id: u32, nick: &str, kind: &'static str, muted: bool) -> Device {
        Device {
            id,
            name: format!("alsa_output.made-up-{id}"),
            nick: nick.to_owned(),
            kind,
            level: Some(Level {
                volume: 0.64,
                muted,
            }),
        }
    }

    /// Speakers in use beside headphones and a monitor, and a microphone.
    fn made_up(muted: bool) -> Snapshot {
        Snapshot {
            outputs: vec![
                output(1, "Built-in Speakers", "Internal", muted),
                output(2, "Made-up Headphones", "Bluetooth", false),
                output(3, "Made-up Monitor", "HDMI", false),
            ],
            inputs: vec![output(4, "Built-in Microphone", "Internal", false)],
            default_output: Some(1),
            default_input: Some(4),
            ..Snapshot::default()
        }
    }

    /// The page in a window, as tall as all of it.
    fn open() -> (gtk::Window, gtk::Widget, Rc<Sound>) {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        gtk::init().expect("a display");
        crate::load_css();
        let (page, sound) = make();
        let window = gtk::Window::new();
        window.set_default_size(700, 1400);
        window.set_child(Some(&page));
        window.present();
        (window, page, sound)
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_picture_names_the_output_in_use_and_cards_offer_the_others() {
        let (window, page, sound) = open();
        sound.show(made_up(false));
        settle(300);
        assert!(
            label(&page, "Output volume 64%").is_some(),
            "the volume in words"
        );
        for side in ["Left", "Right"] {
            assert!(label(&page, side).is_some(), "{side}");
        }
        let cards = classed(&page, "sound-card");
        assert_eq!(cards.len(), 3);
        let chosen: Vec<bool> = cards
            .iter()
            .map(|card| card.has_css_class("chosen"))
            .collect();
        assert_eq!(chosen, [true, false, false]);
        window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_muted_output_says_so_on_a_grey_picture() {
        let (window, page, sound) = open();
        sound.show(made_up(true));
        settle(300);
        assert!(label(&page, "Muted").is_some());
        assert!(
            classed(&page, "picture")
                .first()
                .is_some_and(|p| p.has_css_class("off"))
        );
        window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn balance_is_offered_for_an_output_with_two_sides() {
        let (window, page, sound) = open();
        sound.show(made_up(false));
        settle(200);
        assert!(label(&page, "Balance").is_none(), "nothing is known yet");
        sound.balance((1, Some(-0.5)));
        settle(200);
        assert!(label(&page, "Balance").is_some());
        let scale = under(&page)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Scale>().ok())
            .find(|scale| scale.has_css_class("balance"))
            .expect("the balance slider");
        assert_eq!(scale.value(), -50.0);
        sound.balance((1, None));
        settle(200);
        assert!(
            label(&page, "Balance").is_none(),
            "one channel has no sides"
        );
        window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn without_pipewire_the_page_only_says_so_and_offers_to_restart_it() {
        let (window, page, sound) = open();
        sound.stopped();
        settle(300);
        assert!(label(&page, "Sound isn’t running").is_some());
        assert!(label(&page, "There’s nothing to set until it starts again.").is_some());
        assert!(label(&page, "Restart it").is_some());
        for gone in ["Mute", "Play sound effects", "Input level"] {
            assert!(label(&page, gone).is_none(), "{gone}");
        }
        window.close();
    }
}
