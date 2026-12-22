//! The Volume mixer page: a desk of vertical faders. The master output and the microphone (when it has a level) stand at the
//! left, a divider, and then one column for each app that has a stream open, in a rail that scrolls sideways. A fader goes from
//! 0 to 200 % and turns warm above 100 %; the percentage under it can be clicked to type a value; each column has a mute button.
//! The "…" under an app opens its actions: pin, move left or right, play through another output, reset to 100 %, hide. The
//! Options button swaps the desk for the default output and input, the microphone's level and the apps that are hidden.
//!
//! The sound comes from PipeWire's own events ([`tiles::audio`]); nothing is polled. A drag sends its values at most every 60 ms
//! and the timer is gone once the page closes. Pins, order and hidden apps are kept by app name in
//! `$XDG_STATE_HOME/autark/island-mixer.toml`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use autark_common::audio::{self, Level, Snapshot, Stream};
use gtk::glib;
use gtk::prelude::*;

use super::tiles::{self, Events, Throttle};
use super::{ModulePage, PageEvent};

/// The most a fader can ask for, in percent.
pub const MAX_PERCENT: f64 = 200.0;

/// The fader's percent for the level PipeWire reports (1.0 is 100 %, on the scale `wpctl` uses).
pub fn percent_of(volume: f32) -> f64 {
    (f64::from(volume) * 100.0).round().clamp(0.0, MAX_PERCENT)
}

/// The level for a percent, kept to the fader's range.
pub fn volume_of(percent: f64) -> f32 {
    (percent.clamp(0.0, MAX_PERCENT) / 100.0) as f32
}

/// What was typed in a percentage: `75`, `75%`, ` 120 % `. Out of range is brought into it; text that is not a number is
/// nothing.
pub fn parse_percent(text: &str) -> Option<f64> {
    let value: f64 = text.trim().trim_end_matches('%').trim().parse().ok()?;
    value.is_finite().then(|| value.clamp(0.0, MAX_PERCENT))
}

/// The arguments of `pw-metadata` that send an app's stream to an output by its node name, or back to the default.
pub fn target_args(stream: u32, output: Option<&str>) -> Vec<String> {
    match output {
        Some(name) => vec![stream.to_string(), "target.object".into(), name.into()],
        None => vec!["-d".into(), stream.to_string(), "target.object".into()],
    }
}

/// Which apps are pinned, hidden, and in what order, by app name, and whether the ones that are not playing are left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub pinned: Vec<String>,
    pub hidden: Vec<String>,
    pub order: Vec<String>,
    /// Leave out the apps whose stream is not running (idle or paused).
    pub hide_inactive: bool,
}

impl State {
    /// The file's text: three lists of strings (a TOML subset that is also JSON once a line is in braces).
    pub fn to_toml(&self) -> String {
        let list = |names: &[String]| serde_json::to_string(names).unwrap_or_else(|_| "[]".into());
        format!(
            "pinned = {}\nhidden = {}\norder = {}\nhide_inactive = {}\n",
            list(&self.pinned),
            list(&self.hidden),
            list(&self.order),
            self.hide_inactive
        )
    }

    /// What a file says. A line that is not understood is skipped, so a bad file never stops the page.
    pub fn parse(text: &str) -> State {
        let mut state = State::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let list: Vec<String> = serde_json::from_str(value.trim()).unwrap_or_default();
            if key.trim() == "hide_inactive" {
                state.hide_inactive = value.trim() == "true";
                continue;
            }
            match key.trim() {
                "pinned" => state.pinned = list,
                "hidden" => state.hidden = list,
                "order" => state.order = list,
                _ => {}
            }
        }
        state
    }

    fn path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
            })?;
        Some(base.join("autark/island-mixer.toml"))
    }

    pub fn load() -> State {
        Self::path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| State::parse(&text))
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, self.to_toml()));
        if let Err(err) = written {
            eprintln!("island: {}: {err}", path.display());
        }
    }

    fn has(list: &[String], name: &str) -> bool {
        list.iter().any(|n| n == name)
    }

    pub fn is_pinned(&self, name: &str) -> bool {
        Self::has(&self.pinned, name)
    }

    /// The columns of `apps` (the names of the streams, in the order PipeWire lists them), in the order they are shown: the
    /// ones that are hidden left out, the pinned ones first, and in each group the order the person set, then the order
    /// of appearance. Returns the indexes into `apps`.
    pub fn arrange(&self, apps: &[&str]) -> Vec<usize> {
        let mut shown: Vec<usize> = (0..apps.len())
            .filter(|&i| !Self::has(&self.hidden, apps[i]))
            .collect();
        shown.sort_by_key(|&i| {
            (
                !self.is_pinned(apps[i]),
                self.order
                    .iter()
                    .position(|n| n == apps[i])
                    .unwrap_or(usize::MAX),
            )
        });
        shown
    }

    pub fn toggle_pin(&mut self, name: &str) {
        if self.is_pinned(name) {
            self.pinned.retain(|n| n != name);
        } else {
            self.pinned.push(name.to_owned());
        }
    }

    pub fn hide(&mut self, name: &str) {
        if !Self::has(&self.hidden, name) {
            self.hidden.push(name.to_owned());
        }
    }

    pub fn unhide(&mut self, name: &str) {
        self.hidden.retain(|n| n != name);
    }

    /// Moves an app one place left (`-1`) or right (`1`) among the apps shown (`shown`, in the order they are shown). A pinned
    /// app does not move past the unpinned ones, nor the other way round. Returns whether it moved.
    pub fn move_by(&mut self, name: &str, shown: &[&str], delta: isize) -> bool {
        let mut names: Vec<&str> = Vec::new();
        for n in shown {
            if !names.contains(n) {
                names.push(n);
            }
        }
        let Some(at) = names.iter().position(|n| *n == name) else {
            return false;
        };
        let Some(to) = at.checked_add_signed(delta).filter(|to| *to < names.len()) else {
            return false;
        };
        if self.is_pinned(names[at]) != self.is_pinned(names[to]) {
            return false;
        }
        names.swap(at, to);
        let mut order: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        order.extend(
            self.order
                .iter()
                .filter(|n| !names.contains(&n.as_str()))
                .cloned(),
        );
        self.order = order;
        true
    }
}

/// An icon for an app: its name as the themes know it, else a plain speaker.
fn app_icon(app: &str) -> String {
    let name = app.trim().to_lowercase().replace(' ', "-");
    let known = gtk::gdk::Display::default()
        .map(|display| gtk::IconTheme::for_display(&display).has_icon(&name))
        .unwrap_or(false);
    if !name.is_empty() && known {
        name
    } else {
        "lucide-music-symbolic".to_owned()
    }
}

/// The streams that get a column: all of them, or the running ones when the person hides the inactive.
fn listed<'a>(snapshot: &'a Snapshot, state: &State) -> Vec<&'a Stream> {
    snapshot
        .streams
        .iter()
        .filter(|s| s.running || !state.hide_inactive)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Master,
    Mic,
    App,
}

/// One fader with what goes under it.
struct Column {
    /// The device or app, as the mute button's name says it.
    name: String,
    kind: Kind,
    id: u32,
    root: gtk::Box,
    /// The dot that says an app's stream is playing.
    dot: gtk::Box,
    scale: gtk::Scale,
    pct: gtk::Button,
    entry: gtk::Entry,
    mute: gtk::Button,
    menu: gtk::Button,
    /// Set while the fader is moved to match the machine, so that is not sent back as a change.
    syncing: Rc<Cell<bool>>,
    /// When the person last moved it: the machine's own reports are not followed for a moment after.
    touched: Rc<Cell<Option<Instant>>>,
    throttle: Rc<Throttle>,
}

impl Column {
    /// Follows the machine, unless the person is moving the fader.
    fn follow(&self, level: Level, running: Option<bool>) {
        if let Some(running) = running
            && self.dot.is_visible() != running
        {
            self.dot.set_visible(running);
        }
        let recent = self
            .touched
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_millis(500));
        if !recent {
            let percent = percent_of(level.volume);
            if (self.scale.value() - percent).abs() >= 0.5 {
                self.syncing.set(true);
                self.scale.set_value(percent);
                self.syncing.set(false);
            }
            show_percent(&self.pct, &self.scale);
        }
        let icon = if level.muted {
            "lucide-volume-x-symbolic"
        } else {
            "lucide-volume-2-symbolic"
        };
        if self.mute.icon_name().as_deref() != Some(icon) {
            self.mute.set_icon_name(icon);
            crate::island::speak::name(&self.mute, &mute_name(&self.name, level.muted));
        }
        set_class(&self.root, "muted", level.muted);
    }

    fn close_entry(&self) -> bool {
        let open = WidgetExt::is_visible(&self.entry);
        if open {
            self.entry.set_visible(false);
            self.pct.set_visible(true);
        }
        open
    }
}

fn mute_name(of: &str, muted: bool) -> String {
    format!("{} {of}", if muted { "Unmute" } else { "Mute" })
}

fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if widget.has_css_class(class) != on {
        if on {
            widget.add_css_class(class);
        } else {
            widget.remove_css_class(class);
        }
    }
}

/// The percentage under a fader, and the warm colour above 100 %.
fn show_percent(pct: &gtk::Button, scale: &gtk::Scale) {
    let text = format!("{:.0}%", scale.value());
    if pct.label().as_deref() != Some(text.as_str()) {
        pct.set_label(&text);
    }
    set_class(scale, "warm", scale.value() > 100.0);
}

/// What the desk says when it has no column at all: no output, no microphone and no app, which is how it is with no sound
/// service (PipeWire not running, or not reachable). The desk was blank then, with nothing to say why (I27).
fn blank_message(wanted: &[(Kind, u32)]) -> Option<&'static str> {
    wanted
        .is_empty()
        .then_some("No sound service. There is no output to set; the mixer is back when sound is.")
}

/// A column that sends its level to `id` with `send` (a percent as a fraction).
fn column(kind: Kind, id: u32, name: &str, tip: &str, icon: &str) -> Column {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
    root.add_css_class("island-column");
    root.set_size_request(60, -1);
    let glyph = gtk::Image::from_icon_name(icon);
    glyph.set_pixel_size(20);
    glyph.add_css_class("island-vol");
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("island-rail-dot");
    dot.set_halign(gtk::Align::End);
    dot.set_valign(gtk::Align::Start);
    dot.set_visible(false);
    let face = gtk::Overlay::new();
    face.set_child(Some(&glyph));
    face.add_overlay(&dot);
    face.set_halign(gtk::Align::Center);
    let scale = gtk::Scale::with_range(gtk::Orientation::Vertical, 0.0, MAX_PERCENT, 1.0);
    scale.set_inverted(true);
    scale.set_draw_value(false);
    scale.set_height_request(60);
    scale.set_halign(gtk::Align::Center);
    scale.add_css_class("island-fader");
    scale.add_mark(100.0, gtk::PositionType::Right, None);
    scale.set_tooltip_text(Some(tip));
    crate::island::speak::name(&scale, &format!("{name} volume"));
    let pct = gtk::Button::with_label("0%");
    pct.add_css_class("island-flat");
    pct.set_tooltip_text(Some("Click to type a value"));
    crate::island::speak::name(&pct, &format!("Type the {name} volume"));
    let entry = gtk::Entry::new();
    entry.set_width_chars(4);
    entry.set_max_length(5);
    entry.set_input_purpose(gtk::InputPurpose::Digits);
    entry.set_visible(false);
    entry.add_css_class("island-percent");
    crate::island::speak::name(&entry, &format!("{name} volume in percent"));
    let mute = gtk::Button::from_icon_name("lucide-volume-2-symbolic");
    mute.add_css_class("island-flat");
    mute.set_tooltip_text(Some("Mute"));
    crate::island::speak::name(&mute, &mute_name(name, false));
    let label = gtk::Label::builder()
        .label(name)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(8)
        .build();
    label.add_css_class("island-rail-name");
    label.set_tooltip_text(Some(tip));
    let menu = gtk::Button::from_icon_name("lucide-ellipsis-symbolic");
    menu.add_css_class("island-flat");
    menu.set_tooltip_text(Some("Actions"));
    crate::island::speak::name(&menu, &format!("Actions for {name}"));
    menu.set_visible(kind == Kind::App);
    for child in [
        face.upcast_ref::<gtk::Widget>(),
        scale.upcast_ref(),
        pct.upcast_ref(),
        entry.upcast_ref(),
        mute.upcast_ref(),
        label.upcast_ref(),
        menu.upcast_ref(),
    ] {
        root.append(child);
    }
    let throttle = Throttle::new(move |fraction| {
        audio::set_volume(id, volume_of(fraction * 100.0));
    });
    let syncing = Rc::new(Cell::new(false));
    let touched = Rc::new(Cell::new(None::<Instant>));
    scale.connect_value_changed({
        let (syncing, touched, throttle, pct) = (
            syncing.clone(),
            touched.clone(),
            throttle.clone(),
            pct.clone(),
        );
        move |scale| {
            show_percent(&pct, scale);
            if syncing.get() {
                return;
            }
            touched.set(Some(Instant::now()));
            throttle.push(scale.value() / 100.0);
        }
    });
    mute.connect_clicked(move |_| audio::toggle_mute(id));
    // The percentage opens a field to type one; Return sets it, Escape or leaving the field puts the number back.
    pct.connect_clicked({
        let (entry, scale) = (entry.clone(), scale.clone());
        move |pct| {
            entry.set_text(&format!("{:.0}", scale.value()));
            pct.set_visible(false);
            entry.set_visible(true);
            entry.grab_focus();
            entry.select_region(0, -1);
        }
    });
    entry.connect_activate({
        let (pct, scale) = (pct.clone(), scale.clone());
        move |entry| {
            if let Some(value) = parse_percent(&entry.text()) {
                scale.set_value(value);
            }
            entry.set_visible(false);
            pct.set_visible(true);
        }
    });
    let focus = gtk::EventControllerFocus::new();
    focus.connect_leave({
        let pct = pct.clone();
        let entry = entry.clone();
        move |_| {
            entry.set_visible(false);
            pct.set_visible(true);
        }
    });
    entry.add_controller(focus);
    Column {
        name: name.to_owned(),
        kind,
        id,
        root,
        dot,
        scale,
        pct,
        entry,
        mute,
        menu,
        syncing,
        touched,
        throttle,
    }
}

pub fn page() -> Option<Rc<dyn ModulePage>> {
    let page = Rc::new_cyclic(|me| Mixer::new(me.clone()));
    page.wire();
    Some(page)
}

pub struct Mixer {
    me: Weak<Mixer>,
    widget: gtk::Box,
    desk: gtk::Box,
    /// What the desk says when there is nothing to show (see [`blank_message`]).
    blank: gtk::Label,
    /// The columns' row, hidden while the desk is blank.
    row: gtk::Box,
    fixed: gtk::Box,
    apps: gtk::Box,
    panel: gtk::Box,
    options: gtk::Box,
    option_lists: gtk::Box,
    mic_level: gtk::Scale,
    mic_syncing: Cell<bool>,
    mic_throttle: RefCell<Option<Rc<Throttle>>>,
    toggle: gtk::Button,
    events: RefCell<Option<Events>>,
    active: Cell<bool>,
    watching: Cell<bool>,
    snapshot: RefCell<Snapshot>,
    state: RefCell<State>,
    columns: RefCell<Vec<Column>>,
    /// The app whose actions are open (its stream), if any.
    selected: Cell<Option<u32>>,
    /// Where each stream was sent from here (the output's node name), for marking it in the actions.
    routes: RefCell<Vec<(u32, String)>>,
    /// What the lists last showed, so they are made again only when it changed.
    panel_seen: RefCell<String>,
    options_seen: RefCell<String>,
}

impl Mixer {
    fn new(me: Weak<Mixer>) -> Mixer {
        static CSS: &str = include_str!("mixer.css");
        thread_local!(static INSTALLED: Cell<bool> = const { Cell::new(false) });
        if !INSTALLED.replace(true) {
            autark_common::theme::install(CSS);
        }
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.add_css_class("island-mixer");
        let desk = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let fixed = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let divider = gtk::Separator::new(gtk::Orientation::Vertical);
        let apps = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .min_content_width(120)
            .propagate_natural_height(true)
            .child(&apps)
            .build();
        row.append(&fixed);
        row.append(&divider);
        row.append(&scroll);
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 4);
        panel.add_css_class("island-card");
        panel.set_visible(false);
        let blank = gtk::Label::new(None);
        blank.add_css_class("island-caption");
        blank.set_wrap(true);
        blank.set_xalign(0.0);
        blank.set_visible(false);
        desk.append(&blank);
        desk.append(&row);
        desk.append(&panel);
        let options = gtk::Box::new(gtk::Orientation::Vertical, 8);
        options.set_visible(false);
        let option_lists = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let mic_level = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        mic_level.set_draw_value(false);
        mic_level.set_hexpand(true);
        mic_level.set_tooltip_text(Some("Microphone level"));
        crate::island::speak::name(&mic_level, "Microphone level");
        let mic_icon = gtk::Image::from_icon_name("lucide-mic-symbolic");
        mic_icon.add_css_class("island-vol");
        let mic_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        mic_row.append(&mic_icon);
        mic_row.append(&mic_level);
        options.append(&option_lists);
        options.append(&mic_row);
        widget.append(&desk);
        widget.append(&options);
        widget.set_visible(false);
        let toggle = gtk::Button::with_label("Options");
        toggle.add_css_class("island-step");
        toggle.set_visible(false);
        Mixer {
            me,
            widget,
            desk,
            blank,
            row,
            fixed,
            apps,
            panel,
            options,
            option_lists,
            mic_level,
            mic_syncing: Cell::new(false),
            mic_throttle: RefCell::new(None),
            toggle,
            events: RefCell::new(None),
            active: Cell::new(false),
            watching: Cell::new(false),
            snapshot: RefCell::default(),
            state: RefCell::new(State::load()),
            columns: RefCell::default(),
            selected: Cell::new(None),
            routes: RefCell::default(),
            panel_seen: RefCell::default(),
            options_seen: RefCell::default(),
        }
    }

    fn send(&self, event: PageEvent) {
        if let Some(f) = self.events.borrow().as_ref() {
            f(event);
        }
    }

    fn changed(&self) {
        if self.active.get() {
            self.send(PageEvent::Changed);
        }
    }

    fn in_options(&self) -> bool {
        self.options.is_visible()
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.toggle.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.set_options(!page.in_options());
                }
            }
        });
        // The microphone's level in the options.
        let throttle = Throttle::new({
            let weak = weak.clone();
            move |fraction| {
                if let Some(id) = weak
                    .upgrade()
                    .and_then(|p| p.snapshot.borrow().default_input)
                {
                    audio::set_volume(id, fraction as f32);
                }
            }
        });
        *self.mic_throttle.borrow_mut() = Some(throttle.clone());
        self.mic_level.connect_value_changed({
            let weak = weak.clone();
            move |scale| {
                let Some(page) = weak.upgrade() else { return };
                if !page.mic_syncing.get() {
                    throttle.push(scale.value() / 100.0);
                }
            }
        });
    }

    /// The desk or the options.
    fn set_options(&self, on: bool) {
        self.options.set_visible(on);
        self.desk.set_visible(!on);
        self.toggle.set_label(if on { "Desk" } else { "Options" });
        self.close_entries();
        self.refresh();
        self.changed();
    }

    fn close_entries(&self) -> bool {
        self.columns
            .borrow()
            .iter()
            .fold(false, |any, column| column.close_entry() | any)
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
                    page.refresh();
                }
            }
        });
    }

    /// Brings what is shown up to date with the sound: the columns are made again only when the set of them changed.
    fn refresh(&self) {
        let snapshot = self.snapshot.borrow().clone();
        if self.in_options() {
            self.show_options(&snapshot);
            return;
        }
        let state = self.state.borrow().clone();
        let streams = listed(&snapshot, &state);
        let names: Vec<&str> = streams.iter().map(|s| s.app.as_str()).collect();
        let shown = state.arrange(&names);
        let mut wanted: Vec<(Kind, u32)> = Vec::new();
        if let Some(output) = snapshot.output() {
            wanted.push((Kind::Master, output.id));
        }
        if let Some(input) = snapshot.input().filter(|d| d.level.is_some()) {
            wanted.push((Kind::Mic, input.id));
        }
        wanted.extend(shown.iter().map(|&i| (Kind::App, streams[i].id)));
        let message = blank_message(&wanted);
        if let Some(text) = message {
            self.blank.set_label(text);
        }
        if self.blank.is_visible() != message.is_some() {
            self.blank.set_visible(message.is_some());
            self.row.set_visible(message.is_none());
            self.changed();
        }
        let current: Vec<(Kind, u32)> = self
            .columns
            .borrow()
            .iter()
            .map(|c| (c.kind, c.id))
            .collect();
        if current != wanted {
            self.build_columns(&snapshot, &wanted);
        }
        for column in self.columns.borrow().iter() {
            let stream = snapshot.streams.iter().find(|s| s.id == column.id);
            let running = (column.kind == Kind::App).then(|| stream.is_some_and(|s| s.running));
            let level = match column.kind {
                Kind::Master => snapshot.output().and_then(|d| d.level),
                Kind::Mic => snapshot.input().and_then(|d| d.level),
                Kind::App => stream.and_then(|s| s.level),
            };
            column.follow(
                level.unwrap_or(Level {
                    volume: 1.0,
                    muted: false,
                }),
                running,
            );
        }
        self.show_panel(&snapshot);
    }

    fn build_columns(&self, snapshot: &Snapshot, wanted: &[(Kind, u32)]) {
        for b in [&self.fixed, &self.apps] {
            while let Some(child) = b.first_child() {
                b.remove(&child);
            }
        }
        let mut columns = Vec::new();
        for &(kind, id) in wanted {
            let (name, tip, icon) = match kind {
                Kind::Master => {
                    let nick = snapshot
                        .output()
                        .map_or("Output".to_owned(), |d| d.nick.clone());
                    (
                        nick.clone(),
                        format!("Master · {nick}"),
                        "lucide-speaker-symbolic".to_owned(),
                    )
                }
                Kind::Mic => {
                    let nick = snapshot
                        .input()
                        .map_or("Mic".to_owned(), |d| d.nick.clone());
                    (
                        nick.clone(),
                        format!("Microphone · {nick}"),
                        "lucide-mic-symbolic".to_owned(),
                    )
                }
                Kind::App => {
                    let stream = snapshot.streams.iter().find(|s| s.id == id);
                    let app = stream.map_or(String::new(), |s| s.app.clone());
                    let tip = stream
                        .filter(|s| !s.title.is_empty())
                        .map_or(app.clone(), |s| format!("{app} · {}", s.title));
                    let icon = app_icon(&app);
                    (app, tip, icon)
                }
            };
            let column = column(kind, id, &name, &tip, &icon);
            if kind == Kind::App {
                let weak = self.me.clone();
                column.menu.connect_clicked(move |_| {
                    if let Some(page) = weak.upgrade() {
                        let now = page.selected.get();
                        page.selected
                            .set(if now == Some(id) { None } else { Some(id) });
                        page.show_panel_now();
                    }
                });
                self.apps.append(&column.root);
            } else {
                self.fixed.append(&column.root);
            }
            columns.push(column);
        }
        if !columns.iter().any(|c| c.kind == Kind::App) {
            let none = gtk::Label::new(Some("No app is playing"));
            none.add_css_class("island-caption");
            none.set_valign(gtk::Align::Center);
            none.set_margin_start(8);
            self.apps.append(&none);
        }
        *self.columns.borrow_mut() = columns;
        self.panel_seen.borrow_mut().clear();
        self.changed();
    }

    fn show_panel_now(&self) {
        self.panel_seen.borrow_mut().clear();
        let snapshot = self.snapshot.borrow().clone();
        self.show_panel(&snapshot);
    }

    /// The actions of the app that is selected, under the desk; made again only when they would read differently.
    fn show_panel(&self, snapshot: &Snapshot) {
        let stream = self
            .selected
            .get()
            .and_then(|id| snapshot.streams.iter().find(|s| s.id == id));
        let Some(stream) = stream else {
            if self.panel.is_visible() {
                self.panel.set_visible(false);
                self.selected.set(None);
                self.panel_seen.borrow_mut().clear();
                self.changed();
            }
            return;
        };
        let state = self.state.borrow().clone();
        let route = self
            .routes
            .borrow()
            .iter()
            .find(|(id, _)| *id == stream.id)
            .map(|(_, name)| name.clone());
        let signature = format!(
            "{}|{}|{}|{:?}|{:?}",
            stream.id,
            stream.app,
            state.is_pinned(&stream.app),
            route,
            snapshot.outputs.iter().map(|d| d.id).collect::<Vec<_>>()
        );
        if *self.panel_seen.borrow() == signature {
            return;
        }
        *self.panel_seen.borrow_mut() = signature;
        while let Some(child) = self.panel.first_child() {
            self.panel.remove(&child);
        }
        let title = gtk::Label::builder()
            .label(&stream.app)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        title.add_css_class("island-card-title");
        self.panel.append(&title);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let app = stream.app.clone();
        let id = stream.id;
        let button = |label: &str, icon: Option<&str>, tip: &str| {
            let button = match icon {
                Some(icon) => gtk::Button::from_icon_name(icon),
                None => gtk::Button::with_label(label),
            };
            button.add_css_class("island-flat");
            button.set_tooltip_text(Some(tip));
            button
        };
        let pin = button(
            if state.is_pinned(&app) {
                "Unpin"
            } else {
                "Pin"
            },
            None,
            "Keep this app at the front",
        );
        let left = button("", Some("lucide-chevron-left-symbolic"), "Move left");
        let right = button("", Some("lucide-chevron-right-symbolic"), "Move right");
        let reset = button("Reset", None, "Back to 100 %");
        let hide = button("Hide", None, "Leave this app out of the desk");
        let verb = if state.is_pinned(&app) {
            "Unpin"
        } else {
            "Pin"
        };
        for (b, label) in [
            (&pin, format!("{verb} {app}")),
            (&left, format!("Move {app} left")),
            (&right, format!("Move {app} right")),
            (&reset, format!("Set {app} back to 100 %")),
            (&hide, format!("Leave {app} out of the desk")),
        ] {
            crate::island::speak::name(b, &label);
            actions.append(b);
        }
        self.panel.append(&actions);
        let act = |b: &gtk::Button, f: fn(&Mixer, u32, &str)| {
            let (weak, app) = (self.me.clone(), app.clone());
            b.connect_clicked(move |_| {
                let (weak, app) = (weak.clone(), app.clone());
                // The buttons are about to be replaced: that is done once the click is over.
                glib::idle_add_local_once(move || {
                    if let Some(page) = weak.upgrade() {
                        f(&page, id, &app);
                    }
                });
            });
        };
        act(&pin, |page, _, app| {
            page.state.borrow_mut().toggle_pin(app);
            page.state_changed();
        });
        act(&left, |page, _, app| page.move_app(app, -1));
        act(&right, |page, _, app| page.move_app(app, 1));
        act(&reset, |_, id, _| audio::set_volume(id, 1.0));
        act(&hide, |page, _, app| {
            page.state.borrow_mut().hide(app);
            page.selected.set(None);
            page.state_changed();
        });
        // Where it plays: the default output, or one of them.
        let caption = gtk::Label::builder()
            .label("Play through")
            .xalign(0.0)
            .build();
        caption.add_css_class("island-caption");
        self.panel.append(&caption);
        let outputs = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let mut choices: Vec<(String, Option<String>)> = vec![("Default output".into(), None)];
        choices.extend(
            snapshot
                .outputs
                .iter()
                .map(|d| (d.nick.clone(), Some(d.name.clone()))),
        );
        for (label, target) in choices {
            let b = gtk::Button::with_label(&label);
            b.add_css_class("island-flat");
            if let Some(l) = b.child().and_downcast::<gtk::Label>() {
                l.set_xalign(0.0);
            }
            if target == route {
                b.add_css_class("on");
            }
            let weak = self.me.clone();
            b.connect_clicked(move |_| {
                let (weak, target) = (weak.clone(), target.clone());
                glib::idle_add_local_once(move || {
                    if let Some(page) = weak.upgrade() {
                        page.route(id, target.as_deref());
                    }
                });
            });
            outputs.append(&b);
        }
        self.panel.append(&outputs);
        self.panel.set_visible(true);
        self.changed();
    }

    /// Sends a stream to an output with `pw-metadata`, and remembers it to mark it.
    fn route(&self, stream: u32, output: Option<&str>) {
        let args = target_args(stream, output);
        std::thread::spawn(move || {
            match std::process::Command::new("pw-metadata")
                .args(&args)
                .status()
            {
                Ok(status) if !status.success() => {
                    eprintln!("island: mixer: pw-metadata {}: {status}", args.join(" "))
                }
                Err(err) => eprintln!("island: mixer: pw-metadata: {err}"),
                Ok(_) => {}
            }
        });
        let mut routes = self.routes.borrow_mut();
        routes.retain(|(id, _)| *id != stream);
        if let Some(name) = output {
            routes.push((stream, name.to_owned()));
        }
        drop(routes);
        self.show_panel_now();
    }

    /// The apps' names in the order they are shown now, for moving one.
    fn shown_names(&self) -> Vec<String> {
        let snapshot = self.snapshot.borrow();
        let state = self.state.borrow();
        let streams = listed(&snapshot, &state);
        let names: Vec<&str> = streams.iter().map(|s| s.app.as_str()).collect();
        state
            .arrange(&names)
            .into_iter()
            .map(|i| names[i].to_owned())
            .collect()
    }

    fn move_app(&self, app: &str, delta: isize) {
        let shown = self.shown_names();
        let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
        if self.state.borrow_mut().move_by(app, &shown, delta) {
            self.state_changed();
        }
    }

    /// The pins, order or hidden apps changed: they are kept, and the desk is made again.
    fn state_changed(&self) {
        self.state.borrow().save();
        self.panel_seen.borrow_mut().clear();
        self.columns.borrow_mut().clear();
        self.options_seen.borrow_mut().clear();
        self.refresh();
    }

    /// The options: the default output and input, the microphone's level and the apps that are hidden.
    fn show_options(&self, snapshot: &Snapshot) {
        let hidden = self.state.borrow().hidden.clone();
        let signature = format!(
            "{:?}|{:?}|{:?}|{:?}|{:?}",
            snapshot
                .outputs
                .iter()
                .map(|d| (d.id, &d.nick))
                .collect::<Vec<_>>(),
            snapshot.default_output,
            snapshot
                .inputs
                .iter()
                .map(|d| (d.id, &d.nick))
                .collect::<Vec<_>>(),
            snapshot.default_input,
            (&hidden, self.state.borrow().hide_inactive)
        );
        let level = snapshot.input().and_then(|d| d.level);
        self.mic_level.set_sensitive(level.is_some());
        if let Some(level) = level {
            let percent = percent_of(level.volume).min(100.0);
            if (self.mic_level.value() - percent).abs() >= 0.5 {
                self.mic_syncing.set(true);
                self.mic_level.set_value(percent);
                self.mic_syncing.set(false);
            }
        }
        if *self.options_seen.borrow() == signature {
            return;
        }
        *self.options_seen.borrow_mut() = signature;
        while let Some(child) = self.option_lists.first_child() {
            self.option_lists.remove(&child);
        }
        let heading = |text: &str| {
            let label = gtk::Label::builder().label(text).xalign(0.0).build();
            label.add_css_class("island-card-title");
            label
        };
        let list = |title: &str, devices: Vec<(u32, String)>, current: Option<u32>| {
            let section = gtk::Box::new(gtk::Orientation::Vertical, 2);
            section.append(&heading(title));
            for (id, nick) in devices {
                let b = gtk::Button::with_label(&nick);
                b.add_css_class("island-flat");
                if let Some(l) = b.child().and_downcast::<gtk::Label>() {
                    l.set_xalign(0.0);
                }
                set_class(&b, "on", Some(id) == current);
                b.connect_clicked(move |_| audio::set_default(id));
                section.append(&b);
            }
            section
        };
        self.option_lists.append(&list(
            "Output",
            snapshot
                .outputs
                .iter()
                .map(|d| (d.id, d.nick.clone()))
                .collect(),
            snapshot.default_output,
        ));
        self.option_lists.append(&list(
            "Input",
            snapshot
                .inputs
                .iter()
                .map(|d| (d.id, d.nick.clone()))
                .collect(),
            snapshot.default_input,
        ));
        let inactive = gtk::Button::with_label("Hide apps that are not playing");
        inactive.add_css_class("island-flat");
        if let Some(l) = inactive.child().and_downcast::<gtk::Label>() {
            l.set_xalign(0.0);
        }
        set_class(&inactive, "on", self.state.borrow().hide_inactive);
        let weak = self.me.clone();
        inactive.connect_clicked(move |_| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(page) = weak.upgrade() {
                    let on = page.state.borrow().hide_inactive;
                    page.state.borrow_mut().hide_inactive = !on;
                    page.state_changed();
                }
            });
        });
        self.option_lists.append(&inactive);
        if !hidden.is_empty() {
            let section = gtk::Box::new(gtk::Orientation::Vertical, 2);
            section.append(&heading("Hidden apps"));
            for name in hidden {
                let b = gtk::Button::with_label(&format!("Show {name}"));
                b.add_css_class("island-flat");
                if let Some(l) = b.child().and_downcast::<gtk::Label>() {
                    l.set_xalign(0.0);
                }
                let weak = self.me.clone();
                b.connect_clicked(move |_| {
                    let (weak, name) = (weak.clone(), name.clone());
                    glib::idle_add_local_once(move || {
                        if let Some(page) = weak.upgrade() {
                            page.state.borrow_mut().unhide(&name);
                            page.state_changed();
                        }
                    });
                });
                section.append(&b);
            }
            self.option_lists.append(&section);
        }
        self.changed();
    }
}

impl ModulePage for Mixer {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if active {
            self.watch_audio();
            self.columns.borrow_mut().clear();
            self.refresh();
        } else {
            // What is waiting goes out now, and no timer is left behind.
            for column in self.columns.borrow().iter() {
                column.throttle.flush();
            }
            if let Some(throttle) = self.mic_throttle.borrow().as_ref() {
                throttle.flush();
            }
            self.close_entries();
            self.selected.set(None);
            self.panel.set_visible(false);
            self.options.set_visible(false);
            self.desk.set_visible(true);
            self.toggle.set_label("Options");
        }
    }

    fn on_event(&self, f: Events) {
        *self.events.borrow_mut() = Some(f);
    }

    fn title_extra(&self) -> Option<gtk::Widget> {
        Some(self.toggle.clone().upcast())
    }

    /// Escape closes, in turn: a percentage being typed, the actions of an app, the options.
    fn escape(&self) -> bool {
        if self.close_entries() {
            return true;
        }
        if self.panel.is_visible() {
            self.selected.set(None);
            self.panel_seen.borrow_mut().clear();
            self.panel.set_visible(false);
            self.changed();
            return true;
        }
        if self.in_options() {
            self.set_options(false);
            return true;
        }
        false
    }
}

/// The desk with an output, a microphone and an app whose actions are open, and the options, for the screen-reader
/// name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    use autark_common::audio::Device;

    let device = |id, nick: &str| Device {
        id,
        name: nick.to_owned(),
        nick: nick.to_owned(),
        kind: "",
        level: Some(Level {
            volume: 1.0,
            muted: false,
        }),
    };
    let page = Rc::new_cyclic(|me| Mixer::new(me.clone()));
    page.wire();
    *page.snapshot.borrow_mut() = Snapshot {
        outputs: vec![device(1, "Speaker")],
        inputs: vec![device(2, "Mic")],
        streams: vec![Stream {
            id: 3,
            app: "Player".into(),
            title: String::new(),
            level: None,
            running: true,
        }],
        default_output: Some(1),
        default_input: Some(2),
    };
    page.selected.set(Some(3));
    page.refresh();
    let snapshot = page.snapshot.borrow().clone();
    page.show_options(&snapshot);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&page.widget);
    root.append(&page.toggle);
    root.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desk_without_any_column_says_why() {
        assert!(blank_message(&[]).is_some_and(|text| text.starts_with("No sound")));
        assert_eq!(blank_message(&[(Kind::Master, 3)]), None);
        assert_eq!(blank_message(&[(Kind::App, 9)]), None);
    }

    fn names(state: &State, apps: &[&str]) -> Vec<String> {
        state
            .arrange(apps)
            .into_iter()
            .map(|i| apps[i].to_owned())
            .collect()
    }

    #[test]
    fn a_fader_goes_to_200_percent_and_the_level_is_the_cube_root_scale_of_wpctl() {
        assert_eq!(percent_of(1.0), 100.0);
        assert_eq!(percent_of(0.5), 50.0);
        assert_eq!(percent_of(2.0), 200.0);
        assert_eq!(percent_of(3.5), 200.0);
        assert_eq!(percent_of(-1.0), 0.0);
        assert_eq!(volume_of(100.0), 1.0);
        assert_eq!(volume_of(150.0), 1.5);
        assert_eq!(volume_of(999.0), 2.0);
        for p in [0.0, 1.0, 37.0, 100.0, 183.0, 200.0] {
            assert_eq!(percent_of(volume_of(p)), p);
        }
    }

    #[test]
    fn a_typed_percentage_is_a_number_kept_in_range() {
        assert_eq!(parse_percent("75"), Some(75.0));
        assert_eq!(parse_percent(" 120 % "), Some(120.0));
        assert_eq!(parse_percent("999"), Some(200.0));
        assert_eq!(parse_percent("-5"), Some(0.0));
        assert_eq!(parse_percent(""), None);
        assert_eq!(parse_percent("loud"), None);
        assert_eq!(parse_percent("nan"), None);
    }

    #[test]
    fn a_stream_is_sent_to_an_output_by_node_name_or_back_to_the_default() {
        assert_eq!(
            target_args(42, Some("alsa_output.usb")),
            ["42", "target.object", "alsa_output.usb"]
        );
        assert_eq!(target_args(42, None), ["-d", "42", "target.object"]);
    }

    #[test]
    fn pinned_apps_come_first_hidden_ones_are_left_out_and_the_set_order_holds() {
        let apps = ["Firefox", "Spotify", "Game", "Chat"];
        let mut state = State::default();
        // Nothing set: the order PipeWire lists them.
        assert_eq!(names(&state, &apps), ["Firefox", "Spotify", "Game", "Chat"]);
        state.toggle_pin("Game");
        assert_eq!(names(&state, &apps), ["Game", "Firefox", "Spotify", "Chat"]);
        state.hide("Spotify");
        assert_eq!(names(&state, &apps), ["Game", "Firefox", "Chat"]);
        state.unhide("Spotify");
        state.toggle_pin("Game");
        assert_eq!(names(&state, &apps), ["Firefox", "Spotify", "Game", "Chat"]);
        // Two streams of one app stay together and in their order.
        let two = ["Firefox", "Chat", "Firefox"];
        state.order = vec!["Chat".into(), "Firefox".into()];
        assert_eq!(state.arrange(&two), [1, 0, 2]);
    }

    #[test]
    fn an_app_moves_one_place_within_its_group_and_not_past_the_edge_or_across_the_pins() {
        let mut state = State::default();
        state.toggle_pin("A");
        let shown = ["A", "B", "C"];
        assert!(!state.move_by("A", &shown, -1), "nothing before the first");
        assert!(
            !state.move_by("A", &shown, 1),
            "a pinned app does not pass an unpinned one"
        );
        assert!(!state.move_by("B", &shown, -1), "nor the other way round");
        assert!(state.move_by("B", &shown, 1));
        assert_eq!(names(&state, &["A", "B", "C"]), ["A", "C", "B"]);
        assert!(!state.move_by("C", &["A", "C", "B"], 2));
        assert!(!state.move_by("Z", &shown, 1), "an app that is not there");
    }

    #[test]
    fn pins_order_and_hidden_apps_survive_the_state_file() {
        let mut state = State::default();
        state.toggle_pin("Firefox");
        state.hide("Spotify \"Free\"");
        state.order = vec!["Chat".into(), "Firefox".into()];
        state.hide_inactive = true;
        let text = state.to_toml();
        assert_eq!(
            text,
            "pinned = [\"Firefox\"]\nhidden = [\"Spotify \\\"Free\\\"\"]\norder = [\"Chat\",\"Firefox\"]\nhide_inactive = true\n"
        );
        assert_eq!(State::parse(&text), state);
        // A broken file is not a failure.
        assert_eq!(State::parse("garbage\npinned = nope\n"), State::default());
    }

    #[test]
    fn apps_that_are_not_playing_are_left_out_only_when_the_person_says_so() {
        let stream = |id, app: &str, running| Stream {
            id,
            app: app.to_owned(),
            title: String::new(),
            level: None,
            running,
        };
        let snapshot = Snapshot {
            streams: vec![stream(1, "Firefox", true), stream(2, "Spotify", false)],
            ..Snapshot::default()
        };
        let mut state = State::default();
        let ids =
            |state: &State| -> Vec<u32> { listed(&snapshot, state).iter().map(|s| s.id).collect() };
        assert_eq!(ids(&state), [1, 2]);
        state.hide_inactive = true;
        assert_eq!(ids(&state), [1]);
    }
}
