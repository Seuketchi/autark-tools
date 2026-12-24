//! The Timer page: a timer, a Pomodoro and a stopwatch, with the clock's own state behind them.
//!
//! Nothing here counts for real. The page asks `autark-clock` to (`autark-clock timer start 300`, `pomodoro next`,
//! `stopwatch stop`, ...), and that program keeps the state in `$XDG_STATE_HOME/autark/clock.toml` and leaves the ringing to
//! systemd's timers, so a timer rings with the bar not running. The page watches that file (a `FileMonitor`: events, no
//! polling) and draws what it says; the clock's window reads the same file.
//!
//! There is a tick only while there is something to tick for: once a second while the page is open and a timer or the
//! stopwatch runs, and, with the Island closed, once a minute (each second under one minute) for the sign it shows. With
//! nothing running there is no timer at all.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::tiles::Events;
use super::{LiveSign, ModulePage, PageEvent};
use crate::island::live::Act;
use crate::island::quick;

pub const PAGE: &str = "timer";
const PROGRAM: &str = "autark-clock";

// ---------------------------------------------------------------------------------------------------------------------
// What the clock's state says.

/// The timer's part of `clock.toml` (a Pomodoro's phase is a timer too).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimerView {
    /// When it rings, in seconds since the epoch.
    pub end: u64,
    pub label: String,
    /// The seconds that were left, while it is paused.
    pub paused_left: Option<u64>,
}

/// A Pomodoro run: the lengths in minutes, and where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PomodoroView {
    pub total: u32,
    pub session: u32,
    pub phase: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchView {
    pub running: bool,
    /// When the run in progress began, in milliseconds since the epoch.
    pub started: u64,
    /// What had been counted before it, in milliseconds.
    pub before: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub timer: Option<TimerView>,
    pub pomodoro: Option<PomodoroView>,
    pub stopwatch: Option<WatchView>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Other,
    Timer,
    Pomodoro,
    Stopwatch,
}

/// A TOML value as the clock writes them: a string in either kind of quotes, a number, or a boolean.
enum Value {
    Text(String),
    Number(u64),
    Flag(bool),
}

fn value(text: &str) -> Option<Value> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix('\'') {
        return rest
            .split_once('\'')
            .map(|(s, _)| Value::Text(s.to_owned()));
    }
    if let Some(rest) = text.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(Value::Text(out)),
                '\\' => match chars.next()? {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        out.push(
                            u32::from_str_radix(&hex, 16)
                                .ok()
                                .and_then(char::from_u32)?,
                        );
                    }
                    other => out.push(other),
                },
                other => out.push(other),
            }
        }
        return None;
    }
    match text {
        "true" => Some(Value::Flag(true)),
        "false" => Some(Value::Flag(false)),
        _ => text.replace('_', "").parse().ok().map(Value::Number),
    }
}

/// Reads the parts of `clock.toml` that the page shows. A file from an older clock (a timer with only its three fields,
/// no Pomodoro, no stopwatch) reads as what it has, and anything that is not understood is left out.
pub fn parse_state(text: &str) -> Status {
    let mut status = Status::default();
    let mut section = Section::Other;
    let mut timer = TimerView::default();
    let mut pomodoro = (0u32, 0u32, String::new());
    let mut watch = WatchView::default();
    let (mut has_timer, mut has_pomodoro, mut has_watch) = (false, false, false);
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[') {
            section = match name.trim_end_matches(']') {
                "timer" => {
                    has_timer = true;
                    Section::Timer
                }
                "pomodoro" => {
                    has_pomodoro = true;
                    Section::Pomodoro
                }
                "stopwatch" => {
                    has_watch = true;
                    Section::Stopwatch
                }
                _ => Section::Other,
            };
            continue;
        }
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        let (key, Some(parsed)) = (key.trim(), value(raw)) else {
            continue;
        };
        match (section, key, parsed) {
            (Section::Timer, "end", Value::Number(n)) => timer.end = n,
            (Section::Timer, "label", Value::Text(t)) => timer.label = t,
            (Section::Timer, "paused_left", Value::Number(n)) => timer.paused_left = Some(n),
            (Section::Pomodoro, "total", Value::Number(n)) => pomodoro.0 = n as u32,
            (Section::Pomodoro, "session", Value::Number(n)) => pomodoro.1 = n as u32,
            (Section::Pomodoro, "phase", Value::Text(t)) => pomodoro.2 = t,
            (Section::Stopwatch, "running", Value::Flag(b)) => watch.running = b,
            (Section::Stopwatch, "started", Value::Number(n)) => watch.started = n,
            (Section::Stopwatch, "before", Value::Number(n)) => watch.before = n,
            _ => {}
        }
    }
    if has_timer {
        status.timer = Some(timer);
    }
    if has_pomodoro {
        status.pomodoro = Some(PomodoroView {
            total: pomodoro.0.max(1),
            session: pomodoro.1.max(1),
            phase: pomodoro.2,
        });
    }
    if has_watch {
        status.stopwatch = Some(watch);
    }
    status
}

impl TimerView {
    /// Milliseconds left at `now_ms`.
    fn left_ms(&self, now_ms: u64) -> u64 {
        match self.paused_left {
            Some(seconds) => seconds * 1000,
            None => (self.end * 1000).saturating_sub(now_ms),
        }
    }

    pub fn paused(&self) -> bool {
        self.paused_left.is_some()
    }

    /// It was counting and has run out (the clock clears it a little after, or the next phase replaces it).
    pub fn finished(&self, now: u64) -> bool {
        !self.paused() && self.end <= now
    }
}

impl WatchView {
    pub fn elapsed(&self, now_ms: u64) -> u64 {
        if self.running {
            self.before + now_ms.saturating_sub(self.started)
        } else {
            self.before
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The closed Island's sign, and when it next changes.

/// `45s`, `12m`, `1h 05m`: how long, for the strip.
pub fn sign_text(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else {
        format!("{}h {:02}m", seconds / 3600, seconds % 3600 / 60)
    }
}

/// What the sign says while the Island is closed, with its icon: a timer (running or paused) first, else a stopwatch that
/// runs. A timer that has run out says nothing. The line is "what · how long": the notch shows how long, and the strip
/// the whole line, which names a stopwatch that runs beside a timer.
pub fn sign(status: &Status, now_ms: u64) -> Option<(&'static str, String)> {
    let now = now_ms / 1000;
    let watch = status
        .stopwatch
        .as_ref()
        .filter(|watch| watch.running)
        .map(|watch| sign_text(watch.elapsed(now_ms) / 1000));
    if let Some(timer) = &status.timer
        && !timer.finished(now)
    {
        let seconds = timer.left_ms(now_ms).div_ceil(1000);
        let mut what = if timer.label.is_empty() {
            "Timer".to_owned()
        } else {
            timer.label.clone()
        };
        let icon = if timer.paused() {
            what.push_str(" paused");
            "lucide-pause-symbolic"
        } else {
            "lucide-alarm-clock-symbolic"
        };
        if let Some(watch) = watch {
            what.push_str(&format!(" · stopwatch {watch}"));
        }
        return Some((icon, format!("{what} · {}", sign_text(seconds))));
    }
    Some((
        "lucide-alarm-clock-symbolic",
        format!("Stopwatch · {}", watch?),
    ))
}

/// What the strip's button does to what the sign says: pauses or resumes the timer, else stops the stopwatch.
pub fn act(status: &Status, now_ms: u64) -> Option<Act> {
    match &status.timer {
        Some(timer) if !timer.finished(now_ms / 1000) => Some(if timer.paused() {
            Act::ResumeTimer
        } else {
            Act::PauseTimer
        }),
        _ => status
            .stopwatch
            .as_ref()
            .filter(|watch| watch.running)
            .map(|_| Act::StopStopwatch),
    }
}

/// The words after `autark-clock` that do it; none for an action that is not the clock's.
pub fn act_args(act: Act) -> Option<[&'static str; 2]> {
    match act {
        Act::PauseTimer => Some(["timer", "pause"]),
        Act::ResumeTimer => Some(["timer", "resume"]),
        Act::StopStopwatch => Some(["stopwatch", "stop"]),
        Act::StopRecording | Act::Skip => None,
    }
}

thread_local! {
    /// [`act`] as the page last read the clock's state: the strip asks on every render, which reads no file.
    static STRIP_ACT: Cell<Option<Act>> = const { Cell::new(None) };
}

/// What the strip's button does now.
pub fn strip_act() -> Option<Act> {
    STRIP_ACT.get()
}

/// Asks the clock to do what a button of the strip says.
pub fn perform(act: Act) {
    if let Some(args) = act_args(act) {
        clock(args.map(str::to_owned).to_vec());
    }
}

/// How long until the sign of a countdown with `left_ms` left says something else: each second under one minute, else when
/// the whole minutes change. Never zero.
pub fn next_tick_down(left_ms: u64) -> Duration {
    let reading = left_ms.div_ceil(1000);
    let next = if reading <= 60 {
        reading.saturating_sub(1)
    } else {
        reading / 60 * 60 - 1
    };
    Duration::from_millis(left_ms.saturating_sub(next * 1000).max(1))
}

/// The same for a count-up (the stopwatch) with `elapsed_ms` counted.
pub fn next_tick_up(elapsed_ms: u64) -> Duration {
    let seconds = elapsed_ms / 1000;
    let next = if seconds < 60 {
        seconds + 1
    } else {
        (seconds / 60 + 1) * 60
    };
    Duration::from_millis((next * 1000).saturating_sub(elapsed_ms).max(1))
}

/// How long until the closed Island's sign changes, or `None` when nothing runs.
pub fn sign_wait(status: &Status, now_ms: u64) -> Option<Duration> {
    let now = now_ms / 1000;
    let timer = status
        .timer
        .as_ref()
        .filter(|timer| !timer.paused() && !timer.finished(now))
        .map(|timer| next_tick_down(timer.left_ms(now_ms)));
    let watch = status
        .stopwatch
        .as_ref()
        .filter(|watch| watch.running)
        .map(|watch| next_tick_up(watch.elapsed(now_ms)));
    match (timer, watch) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// How long to the next whole second, with a little over so that the reading has turned.
pub fn to_next_second(now_ms: u64) -> Duration {
    Duration::from_millis(1000 - now_ms % 1000 + 5)
}

/// `01:05`, `1:01:05`.
pub fn clock_text(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The ruler.

const RULER_MIN: u32 = 1;
const RULER_MAX: u32 = 180;

/// The minutes at `x` on a ruler `width` wide: 1 at the left edge, 180 at the right.
pub fn ruler_value(x: f64, width: f64) -> u32 {
    if width <= 0.0 {
        return RULER_MIN;
    }
    let at = (x / width).clamp(0.0, 1.0);
    (f64::from(RULER_MIN) + at * f64::from(RULER_MAX - RULER_MIN)).round() as u32
}

/// Where `minutes` is on a ruler `width` wide.
pub fn ruler_x(minutes: u32, width: f64) -> f64 {
    f64::from(minutes.clamp(RULER_MIN, RULER_MAX) - RULER_MIN) / f64::from(RULER_MAX - RULER_MIN)
        * width
}

/// `30`, `1h`, `1h 30`: the names of the marks.
pub fn ruler_label(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => m.to_string(),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}"),
    }
}

/// The marks that carry a name: every half hour.
pub fn ruler_marks() -> Vec<(u32, String)> {
    (1..=6).map(|n| (n * 30, ruler_label(n * 30))).collect()
}

/// A key's change to the minutes, or the value it jumps to.
pub fn ruler_key(key: gdk::Key, minutes: u32) -> Option<u32> {
    let value = match key {
        gdk::Key::Left | gdk::Key::minus => minutes.saturating_sub(1),
        gdk::Key::Right | gdk::Key::plus => minutes + 1,
        gdk::Key::Down => minutes.saturating_sub(5),
        gdk::Key::Up => minutes + 5,
        gdk::Key::Page_Down => minutes.saturating_sub(10),
        gdk::Key::Page_Up => minutes + 10,
        gdk::Key::Home => RULER_MIN,
        gdk::Key::End => RULER_MAX,
        _ => return None,
    };
    Some(value.clamp(RULER_MIN, RULER_MAX))
}

/// `25 min`, `1 h 05`, `2 h`.
pub fn minutes_text(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m:02}"),
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// What the page asks the clock to do.

/// The words after `autark-clock` that start a timer of `minutes`.
pub fn timer_args(minutes: u32) -> Vec<String> {
    vec![
        "timer".to_owned(),
        "start".to_owned(),
        (u64::from(minutes) * 60).to_string(),
    ]
}

/// The words that start a Pomodoro run with these lengths (minutes, minutes, minutes, sessions per long break, sessions).
pub fn pomodoro_args(values: [u32; 5]) -> Vec<String> {
    ["pomodoro", "start"]
        .iter()
        .map(|s| (*s).to_owned())
        .chain(values.iter().map(u32::to_string))
        .collect()
}

/// The choices of the Pomodoro's menus, and where each starts.
const FOCUS: [u32; 8] = [15, 20, 25, 30, 45, 50, 60, 90];
const SHORT: [u32; 5] = [3, 5, 10, 15, 20];
const LONG: [u32; 5] = [10, 15, 20, 30, 45];
const EVERY: [u32; 5] = [2, 3, 4, 5, 6];
const SESSIONS: [u32; 7] = [1, 2, 3, 4, 5, 6, 8];
const DEFAULTS: [u32; 5] = [25, 5, 15, 4, 4];

fn state_file() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        });
    state.join("autark/clock.toml")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

/// Runs `autark-clock` with these words, off the main thread. What it did comes back through the file's monitor.
fn clock(args: Vec<String>) {
    std::thread::spawn(move || {
        match std::process::Command::new(PROGRAM)
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .status()
        {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("island: {PROGRAM} {}: {status}", args.join(" ")),
            Err(error) => eprintln!("island: {PROGRAM}: {error}"),
        }
    });
}

/// Whether the card shows the open face (the time left, pause and stop): for a plain timer that runs, is paused or has
/// just rung, until the whole page is asked for. The setups, a Pomodoro and the stopwatch keep the page.
fn shows_face(view: &str, pomodoro: bool, full: bool) -> bool {
    view == "run" && !pomodoro && !full
}

// ---------------------------------------------------------------------------------------------------------------------
// The page.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Timer,
    Pomodoro,
    Stopwatch,
}

const MODES: [(Mode, &str); 3] = [
    (Mode::Timer, "Timer"),
    (Mode::Pomodoro, "Pomodoro"),
    (Mode::Stopwatch, "Stopwatch"),
];

/// The page, or `None` while there is no `autark-clock` to do the counting.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    let path = std::env::var("PATH").unwrap_or_default();
    quick::find_in_path(PROGRAM, &path)?;
    let page = Rc::new_cyclic(|me| Page::new(me.clone()));
    page.wire();
    Some(page)
}

struct Ruler {
    area: gtk::DrawingArea,
    minutes: Cell<u32>,
}

/// One of the Pomodoro's menus: a button with the value, and a pop-up of the choices.
struct Picker {
    title: &'static str,
    button: gtk::MenuButton,
    popover: gtk::Popover,
    values: &'static [u32],
    unit: &'static str,
    selected: Cell<usize>,
}

fn choice_text(value: u32, unit: &str) -> String {
    if unit.is_empty() {
        value.to_string()
    } else {
        format!("{value} {unit}")
    }
}

impl Picker {
    fn new(
        title: &'static str,
        values: &'static [u32],
        unit: &'static str,
        default: u32,
    ) -> Rc<Picker> {
        let selected = values.iter().position(|v| *v == default).unwrap_or(0);
        let popover = gtk::Popover::new();
        popover.add_css_class("island-menu");
        popover.set_has_arrow(false);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let button = gtk::MenuButton::new();
        button.set_popover(Some(&popover));
        button.set_hexpand(true);
        button.set_focusable(false);
        button.set_always_show_arrow(true);
        button.add_css_class("island-menu-drop");
        let picker = Rc::new(Picker {
            title,
            button,
            popover: popover.clone(),
            values,
            unit,
            selected: Cell::new(selected),
        });
        for (at, value) in values.iter().enumerate() {
            let choice = choice_button(&choice_text(*value, unit));
            crate::island::speak::name(&choice, &picker.spoken(*value));
            let weak = Rc::downgrade(&picker);
            choice.connect_clicked(move |_| {
                if let Some(picker) = weak.upgrade() {
                    picker.selected.set(at);
                    picker.show();
                    picker.popover.popdown();
                }
            });
            list.append(&choice);
        }
        popover.set_child(Some(&list));
        picker.show();
        picker
    }

    /// A value with the menu's title: "4" alone says nothing.
    fn spoken(&self, value: u32) -> String {
        format!("{}: {}", self.title, choice_text(value, self.unit))
    }

    fn value(&self) -> u32 {
        self.values[self.selected.get().min(self.values.len() - 1)]
    }

    fn show(&self) {
        self.button.set_label(&choice_text(self.value(), self.unit));
        crate::island::speak::name(&self.button, &self.spoken(self.value()));
    }
}

struct Page {
    me: Weak<Page>,
    widget: gtk::Box,
    events: RefCell<Option<Events>>,
    active: Cell<bool>,
    status: RefCell<Status>,
    mode: Cell<Mode>,
    tabs_row: gtk::Box,
    tabs: Vec<(Mode, gtk::Button)>,
    stack: gtk::Stack,
    /// The open face (see [`shows_face`]) and what changes on it.
    face_row: gtk::Box,
    face_open: gtk::Button,
    face_time: gtk::Label,
    face_pause: gtk::Button,
    face_stop: gtk::Button,
    /// The whole page was asked for, by the clock on the face. Forgotten the next time the page opens.
    full: Cell<bool>,
    // The timer's setup.
    ruler: Rc<Ruler>,
    amount: gtk::Label,
    start: gtk::Button,
    // The Pomodoro's setup: its five menus and the start button.
    menus: Vec<Rc<Picker>>,
    pomodoro_start: gtk::Button,
    // What runs: a timer or a Pomodoro phase.
    run_big: gtk::Label,
    run_caption: gtk::Label,
    pause: gtk::Button,
    next: gtk::Button,
    cancel: gtk::Button,
    // The stopwatch.
    watch_big: gtk::Label,
    watch_main: gtk::Button,
    watch_reset: gtk::Button,
    // The tick, and the monitor of the state file.
    tick: RefCell<Option<glib::SourceId>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    /// The sign last told to the Island, and the timer (by its end) last announced as done.
    told: RefCell<Option<(&'static str, String)>>,
    announced: Cell<Option<u64>>,
}

fn choice_button(label: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("island-choice");
    button
}

fn caption(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("island-caption");
    label.set_xalign(0.0);
    label
}

impl Page {
    fn new(me: Weak<Page>) -> Page {
        autark_common::theme::install(include_str!("timer.css"));
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.add_css_class("island-timer");
        widget.set_visible(false);

        // The modes as tabs.
        let tabs_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        tabs_row.set_homogeneous(true);
        let tabs: Vec<(Mode, gtk::Button)> = MODES
            .iter()
            .map(|(mode, name)| (*mode, choice_button(name)))
            .collect();
        for (_, button) in &tabs {
            tabs_row.append(button);
        }
        widget.append(&tabs_row);

        let stack = gtk::Stack::new();
        stack.set_vhomogeneous(false);
        stack.set_hhomogeneous(false);

        // The timer's setup: the amount and Start, and the ruler under them.
        let amount = gtk::Label::new(None);
        amount.add_css_class("island-timer-amount");
        amount.set_xalign(0.0);
        amount.set_hexpand(true);
        let start = choice_button("Start");
        start.add_css_class("on");
        start.add_css_class("island-start");
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        top.append(&amount);
        top.append(&start);
        let area = gtk::DrawingArea::new();
        area.set_content_height(52);
        area.set_hexpand(true);
        area.set_focusable(true);
        area.add_css_class("island-ruler");
        area.set_tooltip_text(Some("Drag, scroll or use the arrow keys"));
        area.set_accessible_role(gtk::AccessibleRole::Slider);
        area.update_property(&[
            gtk::accessible::Property::ValueMin(f64::from(RULER_MIN)),
            gtk::accessible::Property::ValueMax(f64::from(RULER_MAX)),
            gtk::accessible::Property::ValueNow(f64::from(DEFAULTS[0])),
            gtk::accessible::Property::ValueText(&minutes_text(DEFAULTS[0])),
        ]);
        crate::island::speak::name(&area, "Timer length");
        let ruler = Rc::new(Ruler {
            area,
            minutes: Cell::new(DEFAULTS[0]),
        });
        let setup = gtk::Box::new(gtk::Orientation::Vertical, 6);
        setup.append(&top);
        setup.append(&ruler.area);
        stack.add_named(&setup, Some("setup-timer"));

        // The Pomodoro's setup: five menus.
        let menus_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        menus_row.set_homogeneous(true);
        let specs: [(&str, &[u32], &str, u32); 5] = [
            ("Focus", &FOCUS, "min", DEFAULTS[0]),
            ("Short", &SHORT, "min", DEFAULTS[1]),
            ("Long", &LONG, "min", DEFAULTS[2]),
            ("Long every", &EVERY, "", DEFAULTS[3]),
            ("Sessions", &SESSIONS, "", DEFAULTS[4]),
        ];
        let mut menus = Vec::new();
        for (title, values, unit, default) in specs {
            let picker = Picker::new(title, values, unit, default);
            let column = gtk::Box::new(gtk::Orientation::Vertical, 3);
            column.append(&caption(title));
            column.append(&picker.button);
            menus_row.append(&column);
            menus.push(picker);
        }
        let pomodoro_start = choice_button("Start");
        pomodoro_start.add_css_class("on");
        pomodoro_start.add_css_class("island-start");
        pomodoro_start.set_halign(gtk::Align::End);
        let pomodoro_setup = gtk::Box::new(gtk::Orientation::Vertical, 10);
        pomodoro_setup.append(&menus_row);
        pomodoro_setup.append(&pomodoro_start);
        stack.add_named(&pomodoro_setup, Some("setup-pomodoro"));

        // What runs.
        let run_big = gtk::Label::new(None);
        run_big.add_css_class("island-timer-big");
        let run_caption = gtk::Label::new(None);
        run_caption.add_css_class("island-caption");
        let pause = choice_button("Pause");
        let next = choice_button("Next phase");
        let cancel = choice_button("Cancel");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::Center);
        for button in [&pause, &next, &cancel] {
            buttons.append(button);
        }
        let run = gtk::Box::new(gtk::Orientation::Vertical, 4);
        run.set_halign(gtk::Align::Center);
        run.append(&run_big);
        run.append(&run_caption);
        run.append(&buttons);
        stack.add_named(&run, Some("run"));

        // The stopwatch.
        let watch_big = gtk::Label::new(None);
        watch_big.add_css_class("island-timer-big");
        let watch_main = choice_button("Start");
        let watch_reset = choice_button("Reset");
        let watch_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        watch_buttons.set_halign(gtk::Align::Center);
        watch_buttons.append(&watch_main);
        watch_buttons.append(&watch_reset);
        let watch = gtk::Box::new(gtk::Orientation::Vertical, 8);
        watch.set_halign(gtk::Align::Center);
        watch.append(&watch_big);
        watch.append(&watch_buttons);
        stack.add_named(&watch, Some("stopwatch"));

        // The open face: the clock, which opens the whole page, the time left, pause and stop.
        let icon = |name: &str, size: i32| {
            let image = gtk::Image::from_icon_name(name);
            image.set_pixel_size(size);
            image
        };
        let face_open =
            super::face_open(&icon("lucide-alarm-clock-symbolic", 28), "Open the timer");
        let face_time = gtk::Label::new(None);
        face_time.add_css_class("island-face-time");
        let face_pause = super::face_button(&icon("lucide-pause-symbolic", 20), "Pause timer");
        // The icon set has no square: the stylesheet draws one.
        let square = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        square.add_css_class("island-stop-glyph");
        square.set_halign(gtk::Align::Center);
        square.set_valign(gtk::Align::Center);
        let face_stop = super::face_button(&square, "Stop timer");
        let face_row = super::face_row(&face_open, &face_time, [&face_pause, &face_stop]);
        face_row.set_visible(false);
        widget.append(&face_row);

        widget.append(&stack);
        Page {
            me,
            widget,
            events: RefCell::new(None),
            active: Cell::new(false),
            status: RefCell::default(),
            mode: Cell::new(Mode::Timer),
            tabs_row,
            tabs,
            stack,
            face_row,
            face_open,
            face_time,
            face_pause,
            face_stop,
            full: Cell::new(false),
            ruler,
            amount,
            start,
            menus,
            pomodoro_start,
            run_big,
            run_caption,
            pause,
            next,
            cancel,
            watch_big,
            watch_main,
            watch_reset,
            tick: RefCell::new(None),
            monitor: RefCell::new(None),
            told: RefCell::new(None),
            announced: Cell::new(None),
        }
    }

    fn send(&self, event: PageEvent) {
        let f = self.events.borrow().clone();
        if let Some(f) = f {
            f(event);
        }
    }

    fn wire(self: &Rc<Self>) {
        for (mode, button) in &self.tabs {
            let (weak, mode) = (self.me.clone(), *mode);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.mode.set(mode);
                    page.render();
                }
            });
        }
        self.wire_ruler();
        // A menu that is open holds the card open: it is a pop-up, and the pointer is on it and not on the Island.
        for menu in &self.menus {
            let weak = self.me.clone();
            menu.popover.connect_show({
                let weak = weak.clone();
                move |_| {
                    if let Some(page) = weak.upgrade() {
                        page.send(PageEvent::Hold(true));
                    }
                }
            });
            menu.popover.connect_closed(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.send(PageEvent::Hold(false));
                }
            });
        }
        let weak = self.me.clone();
        self.start.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.start_timer();
                }
            }
        });
        self.pomodoro_start.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.start_pomodoro();
                }
            }
        });
        for button in [&self.pause, &self.face_pause] {
            let weak = weak.clone();
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.toggle_pause();
                }
            });
        }
        self.face_open.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.full.set(true);
                    page.render();
                    super::hand_keys_to(&page.tabs_row);
                }
            }
        });
        self.next
            .connect_clicked(|_| clock(vec!["pomodoro".to_owned(), "next".to_owned()]));
        for button in [&self.cancel, &self.face_stop] {
            let weak = weak.clone();
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.cancel_run();
                }
            });
        }
        self.watch_main.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    let running = page
                        .status
                        .borrow()
                        .stopwatch
                        .as_ref()
                        .is_some_and(|w| w.running);
                    clock(vec![
                        "stopwatch".to_owned(),
                        if running { "stop" } else { "start" }.to_owned(),
                    ]);
                }
            }
        });
        self.watch_reset
            .connect_clicked(|_| clock(vec!["stopwatch".to_owned(), "reset".to_owned()]));
        self.watch_the_file();
        self.read();
    }

    /// Drag, scroll and the keys on the ruler.
    fn wire_ruler(self: &Rc<Self>) {
        let ruler = self.ruler.clone();
        ruler.area.set_draw_func({
            let ruler = ruler.clone();
            move |_, cr, width, height| draw_ruler(&ruler, cr, f64::from(width), f64::from(height))
        });
        let weak = self.me.clone();
        let drag = gtk::GestureDrag::new();
        let set_from = {
            let weak = weak.clone();
            move |x: f64, width: f64| {
                if let Some(page) = weak.upgrade() {
                    page.set_minutes(ruler_value(x, width));
                }
            }
        };
        drag.connect_drag_begin({
            let area = ruler.area.clone();
            let set_from = set_from.clone();
            move |_, x, _| {
                area.grab_focus();
                set_from(x, f64::from(area.width()));
            }
        });
        drag.connect_drag_update({
            let area = ruler.area.clone();
            move |gesture, dx, _| {
                if let Some((x, _)) = gesture.start_point() {
                    set_from(x + dx, f64::from(area.width()));
                }
            }
        });
        ruler.area.add_controller(drag);
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        scroll.connect_scroll({
            let weak = weak.clone();
            move |_, _, dy| {
                if let Some(page) = weak.upgrade() {
                    let now = page.ruler.minutes.get();
                    let key = if dy < 0.0 {
                        gdk::Key::Right
                    } else {
                        gdk::Key::Left
                    };
                    page.set_minutes(ruler_key(key, now).unwrap_or(now));
                }
                glib::Propagation::Stop
            }
        });
        ruler.area.add_controller(scroll);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let weak = weak.clone();
            move |_, key, _, _| {
                if let Some(page) = weak.upgrade() {
                    let now = page.ruler.minutes.get();
                    if let Some(value) = ruler_key(key, now) {
                        page.set_minutes(value);
                        return glib::Propagation::Stop;
                    }
                    if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
                        page.start_timer();
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            }
        });
        ruler.area.add_controller(keys);
    }

    fn set_minutes(&self, minutes: u32) {
        self.ruler.minutes.set(minutes.clamp(RULER_MIN, RULER_MAX));
        self.amount
            .set_text(&minutes_text(self.ruler.minutes.get()));
        self.ruler.area.queue_draw();
        let now = self.ruler.minutes.get();
        self.ruler.area.update_property(&[
            gtk::accessible::Property::ValueNow(f64::from(now)),
            gtk::accessible::Property::ValueText(&minutes_text(now)),
        ]);
    }

    fn start_timer(&self) {
        clock(timer_args(self.ruler.minutes.get()));
    }

    fn toggle_pause(&self) {
        let paused = self
            .status
            .borrow()
            .timer
            .as_ref()
            .is_some_and(|t| t.paused());
        clock(vec![
            "timer".to_owned(),
            if paused { "resume" } else { "pause" }.to_owned(),
        ]);
    }

    /// Stops what runs: the timer, or the Pomodoro.
    fn cancel_run(&self) {
        let pomodoro = self.status.borrow().pomodoro.is_some();
        clock(vec![
            if pomodoro { "pomodoro" } else { "timer" }.to_owned(),
            "cancel".to_owned(),
        ]);
    }

    fn start_pomodoro(&self) {
        let mut values = DEFAULTS;
        for (at, menu) in self.menus.iter().enumerate() {
            values[at] = menu.value();
        }
        clock(pomodoro_args(values));
    }

    /// Watches the state file, which the clock writes whenever a timer is started, paused or ended, a Pomodoro goes on or the
    /// stopwatch is used: events only, with nothing polled.
    fn watch_the_file(self: &Rc<Self>) {
        let path = state_file();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(monitor) = gio::File::for_path(&path)
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        else {
            return;
        };
        let weak = self.me.clone();
        monitor.connect_changed(move |_, _, _, _| {
            if let Some(page) = weak.upgrade() {
                page.read();
            }
        });
        *self.monitor.borrow_mut() = Some(monitor);
    }

    /// Reads the file and draws what it says.
    fn read(&self) {
        let text = std::fs::read_to_string(state_file()).unwrap_or_default();
        *self.status.borrow_mut() = parse_state(&text);
        self.render();
    }

    /// Which view the mode shows now.
    fn view(&self) -> &'static str {
        let status = self.status.borrow();
        match self.mode.get() {
            Mode::Timer if status.timer.is_some() && status.pomodoro.is_none() => "run",
            Mode::Timer => "setup-timer",
            Mode::Pomodoro if status.timer.is_some() && status.pomodoro.is_some() => "run",
            Mode::Pomodoro => "setup-pomodoro",
            Mode::Stopwatch => "stopwatch",
        }
    }

    /// Draws the numbers, and keeps the tick and the sign up to date.
    fn render(&self) {
        let now_ms = now_ms();
        let now = now_ms / 1000;
        let view = self.view();
        let face = shows_face(
            view,
            self.status.borrow().pomodoro.is_some(),
            self.full.get(),
        );
        let resized = self.stack.visible_child_name().as_deref() != Some(view)
            || self.face_row.is_visible() != face;
        if resized {
            self.stack.set_visible_child_name(view);
            self.face_row.set_visible(face);
            self.tabs_row.set_visible(!face);
            self.stack.set_visible(!face);
        }
        for (mode, button) in &self.tabs {
            set_class(button, "on", *mode == self.mode.get());
        }
        self.amount
            .set_text(&minutes_text(self.ruler.minutes.get()));
        let status = self.status.borrow().clone();
        match view {
            "run" => {
                if let Some(timer) = &status.timer {
                    let finished = timer.finished(now);
                    let left = if finished {
                        "Time’s up".to_owned()
                    } else {
                        clock_text(timer.left_ms(now_ms).div_ceil(1000))
                    };
                    set_label(&self.run_big, &left);
                    set_label(&self.face_time, &left);
                    let (icon, name) = if timer.paused() {
                        ("lucide-play-symbolic", "Resume timer")
                    } else {
                        ("lucide-pause-symbolic", "Pause timer")
                    };
                    if let Some(image) = self.face_pause.child().and_downcast::<gtk::Image>()
                        && image.icon_name().as_deref() != Some(icon)
                    {
                        image.set_icon_name(Some(icon));
                        super::name_button(&self.face_pause, name);
                    }
                    self.face_pause.set_visible(!finished);
                    let line = match &status.pomodoro {
                        Some(run) => format!(
                            "{} · session {} of {}",
                            if run.phase == "focus" {
                                "Focus"
                            } else {
                                "Break"
                            },
                            run.session,
                            run.total
                        ),
                        None => timer.label.clone(),
                    };
                    set_label(&self.run_caption, &line);
                    set_label_button(&self.pause, if timer.paused() { "Resume" } else { "Pause" });
                    self.pause.set_visible(!finished);
                }
                self.next.set_visible(status.pomodoro.is_some());
            }
            "stopwatch" => {
                let watch = status.stopwatch.clone().unwrap_or_default();
                let elapsed = watch.elapsed(now_ms);
                set_label(&self.watch_big, &clock_text(elapsed / 1000));
                set_label_button(
                    &self.watch_main,
                    if watch.running { "Stop" } else { "Start" },
                );
                self.watch_reset
                    .set_sensitive(!watch.running && elapsed > 0);
            }
            _ => {}
        }
        // A timer that has run out is told once.
        if let Some(timer) = &status.timer
            && timer.finished(now)
            && now.saturating_sub(timer.end) <= 15
            && self.announced.replace(Some(timer.end)) != Some(timer.end)
            && status.pomodoro.is_none()
        {
            let label = if timer.label.is_empty() {
                "Timer"
            } else {
                &timer.label
            };
            self.send(PageEvent::Notice(format!("{label}: time’s up")));
        }
        self.arm();
        STRIP_ACT.set(act(&status, now_ms));
        let sign = sign(&status, now_ms);
        let changed = *self.told.borrow() != sign;
        if changed {
            *self.told.borrow_mut() = sign;
        }
        if changed || (resized && self.active.get()) {
            self.send(PageEvent::Changed);
        }
    }

    /// Sets the one tick that is wanted, and none when nothing runs: each second while the page is open and something counts,
    /// and the sign's next change while it is closed.
    fn arm(&self) {
        if let Some(id) = self.tick.borrow_mut().take() {
            id.remove();
        }
        let status = self.status.borrow();
        let now_ms = now_ms();
        let wait = if self.active.get() {
            let counting = status
                .timer
                .as_ref()
                .is_some_and(|t| !t.paused() && !t.finished(now_ms / 1000))
                || status.stopwatch.as_ref().is_some_and(|w| w.running);
            counting.then(|| to_next_second(now_ms))
        } else {
            sign_wait(&status, now_ms)
        };
        let Some(wait) = wait else { return };
        let weak = self.me.clone();
        let id = glib::timeout_add_local_once(wait, move || {
            if let Some(page) = weak.upgrade() {
                // The source is finished: its id is let go, not removed.
                page.tick.borrow_mut().take();
                page.render();
            }
        });
        *self.tick.borrow_mut() = Some(id);
    }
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

fn set_label(label: &gtk::Label, text: &str) {
    if label.text() != text {
        label.set_text(text);
    }
}

fn set_label_button(button: &gtk::Button, text: &str) {
    if button.label().as_deref() != Some(text) {
        button.set_label(text);
    }
}

fn draw_ruler(ruler: &Ruler, cr: &gtk::cairo::Context, width: f64, height: f64) {
    let minutes = ruler.minutes.get();
    let knob = ruler_x(minutes, width - 2.0) + 1.0;
    let base = height - 16.0;
    for m in RULER_MIN..=RULER_MAX {
        let x = ruler_x(m, width - 2.0) + 1.0;
        let tall = if m % 30 == 0 {
            18.0
        } else if m % 10 == 0 {
            12.0
        } else if m % 5 == 0 {
            8.0
        } else {
            4.0
        };
        let on = m <= minutes;
        cr.set_source_rgba(1.0, 1.0, 1.0, if on { 0.95 } else { 0.28 });
        cr.set_line_width(1.0);
        cr.move_to(x, base);
        cr.line_to(x, base - tall);
        let _ = cr.stroke();
    }
    // The value's marker.
    cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
    cr.set_line_width(2.5);
    cr.move_to(knob, base + 3.0);
    cr.line_to(knob, base - 24.0);
    let _ = cr.stroke();
    cr.select_font_face(
        "sans-serif",
        gtk::cairo::FontSlant::Normal,
        gtk::cairo::FontWeight::Normal,
    );
    cr.set_font_size(10.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.6);
    for (m, name) in ruler_marks() {
        let x = ruler_x(m, width - 2.0) + 1.0;
        let extent = cr.text_extents(&name).map_or(0.0, |e| e.width());
        let at = (x - extent / 2.0).clamp(0.0, (width - extent).max(0.0));
        cr.move_to(at, height - 2.0);
        let _ = cr.show_text(&name);
    }
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if active {
            // Opening the page shows its face, whatever was asked of it last time.
            self.full.set(false);
            // Opens on what runs, else where it was left.
            {
                let status = self.status.borrow();
                if status.pomodoro.is_some() && status.timer.is_some() {
                    self.mode.set(Mode::Pomodoro);
                } else if status.timer.is_some() {
                    self.mode.set(Mode::Timer);
                } else if status.stopwatch.as_ref().is_some_and(|w| w.running) {
                    self.mode.set(Mode::Stopwatch);
                }
            }
            self.read();
        } else {
            // Closed: the tick of the sign, or none.
            self.arm();
        }
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.events.borrow_mut() = Some(f);
    }

    fn live(&self) -> Option<LiveSign> {
        let (icon, text) = sign(&self.status.borrow(), now_ms())?;
        Some(LiveSign { icon, text })
    }

    fn face(&self) -> bool {
        shows_face(
            self.view(),
            self.status.borrow().pomodoro.is_some(),
            self.full.get(),
        )
    }

    /// Back from the whole page to the face.
    fn escape(&self) -> bool {
        let pomodoro = self.status.borrow().pomodoro.is_some();
        if !shows_face(self.view(), pomodoro, false) || !self.full.replace(false) {
            return false;
        }
        self.render();
        self.face_open.grab_focus();
        true
    }

    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        if mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
            return false;
        }
        // The ruler's keys work wherever the focus is, while the timer's setup shows.
        if self.view() == "setup-timer"
            && let Some(value) = ruler_key(key, self.ruler.minutes.get())
        {
            self.set_minutes(value);
            return true;
        }
        // Return on a tab is the tab's own, not the setup's Start.
        let on_tab = self.tabs.iter().any(|(_, tab)| tab.is_focus());
        if self.view() == "setup-timer"
            && !on_tab
            && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
        {
            self.start_timer();
            return true;
        }
        false
    }
}

/// The page with its setups, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    Rc::new_cyclic(|me| Page::new(me.clone()))
        .widget
        .clone()
        .upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ruler_runs_from_one_minute_at_the_left_edge_to_three_hours_at_the_right() {
        assert_eq!(ruler_value(0.0, 358.0), 1);
        assert_eq!(ruler_value(358.0, 358.0), 180);
        assert_eq!(ruler_value(-40.0, 358.0), 1);
        assert_eq!(ruler_value(900.0, 358.0), 180);
        // Half way is 90.5 minutes, which rounds to 91; a quarter of the way is 45.75.
        assert_eq!(ruler_value(179.0, 358.0), 91);
        assert_eq!(ruler_value(89.5, 358.0), 46);
        assert_eq!(ruler_value(10.0, 0.0), 1);
        // Back and forth.
        for minutes in [1, 7, 25, 90, 180] {
            assert_eq!(ruler_value(ruler_x(minutes, 500.0), 500.0), minutes);
        }
        assert_eq!(ruler_x(1, 500.0), 0.0);
        assert_eq!(ruler_x(180, 500.0), 500.0);
    }

    #[test]
    fn the_ruler_names_every_half_hour_and_the_arrows_home_and_end_move_it() {
        let names: Vec<String> = ruler_marks().into_iter().map(|(_, name)| name).collect();
        assert_eq!(names, ["30", "1h", "1h 30", "2h", "2h 30", "3h"]);
        assert_eq!(ruler_label(5), "5");
        assert_eq!(minutes_text(25), "25 min");
        assert_eq!(minutes_text(65), "1 h 05");
        assert_eq!(minutes_text(120), "2 h");
        assert_eq!(ruler_key(gdk::Key::Right, 25), Some(26));
        assert_eq!(ruler_key(gdk::Key::Left, 1), Some(1));
        assert_eq!(ruler_key(gdk::Key::Up, 178), Some(180));
        assert_eq!(ruler_key(gdk::Key::Page_Down, 5), Some(1));
        assert_eq!(ruler_key(gdk::Key::Home, 90), Some(1));
        assert_eq!(ruler_key(gdk::Key::End, 90), Some(180));
        assert_eq!(ruler_key(gdk::Key::a, 90), None);
    }

    #[test]
    fn the_sign_is_minutes_while_there_are_minutes_and_seconds_in_the_last_one() {
        assert_eq!(sign_text(45), "45s");
        assert_eq!(sign_text(59), "59s");
        assert_eq!(sign_text(60), "1m");
        assert_eq!(sign_text(12 * 60 + 59), "12m");
        assert_eq!(sign_text(3600), "1h 00m");
        assert_eq!(sign_text(3600 + 65 * 60), "2h 05m");
        assert_eq!(clock_text(65), "01:05");
        assert_eq!(clock_text(3665), "1:01:05");
    }

    fn running(end: u64, paused_left: Option<u64>) -> Status {
        Status {
            timer: Some(TimerView {
                end,
                label: "Tea".into(),
                paused_left,
            }),
            ..Status::default()
        }
    }

    #[test]
    fn the_closed_island_says_the_time_left_the_pause_or_the_stopwatch_and_nothing_once_it_has_rung()
     {
        // 12 minutes and 10 seconds left.
        let status = running(1_000_000 + 730, None);
        assert_eq!(
            sign(&status, 1_000_000_000),
            Some(("lucide-alarm-clock-symbolic", "Tea · 12m".to_owned()))
        );
        assert_eq!(
            sign(&running(1_000_000 + 45, None), 1_000_000_000),
            Some(("lucide-alarm-clock-symbolic", "Tea · 45s".to_owned()))
        );
        assert_eq!(
            sign(&running(0, Some(300)), 1_000_000_000),
            Some(("lucide-pause-symbolic", "Tea paused · 5m".to_owned()))
        );
        assert_eq!(sign(&running(1_000_000, None), 1_000_000_000), None);
        let watch = Status {
            stopwatch: Some(WatchView {
                running: true,
                started: 1_000_000_000 - 125_000,
                before: 0,
            }),
            ..Status::default()
        };
        assert_eq!(
            sign(&watch, 1_000_000_000),
            Some(("lucide-alarm-clock-symbolic", "Stopwatch · 2m".to_owned()))
        );
        let stopped = Status {
            stopwatch: Some(WatchView::default()),
            ..Status::default()
        };
        assert_eq!(sign(&stopped, 1_000_000_000), None);
        assert_eq!(sign(&Status::default(), 1_000_000_000), None);
    }

    #[test]
    fn a_stopwatch_beside_a_timer_is_named_in_the_line_and_the_button_is_the_timers() {
        let watch = WatchView {
            running: true,
            started: 1_000_000_000 - 125_000,
            before: 0,
        };
        let mut both = running(1_000_000 + 730, None);
        both.stopwatch = Some(watch.clone());
        assert_eq!(
            sign(&both, 1_000_000_000).map(|(_, text)| text),
            Some("Tea · stopwatch 2m · 12m".to_owned())
        );
        // The notch still shows the timer's time only.
        assert_eq!(
            crate::island::signs::page_words("Tea · stopwatch 2m · 12m").0,
            "12m"
        );
        assert_eq!(act(&both, 1_000_000_000), Some(Act::PauseTimer));
        assert_eq!(
            act(&running(0, Some(300)), 1_000_000_000),
            Some(Act::ResumeTimer)
        );
        // A timer that has rung leaves the button to the stopwatch.
        let rung = Status {
            stopwatch: Some(watch),
            ..running(1_000_000, None)
        };
        assert_eq!(act(&rung, 1_000_000_000), Some(Act::StopStopwatch));
        assert_eq!(act(&running(1_000_000, None), 1_000_000_000), None);
        assert_eq!(act(&Status::default(), 1_000_000_000), None);
        assert_eq!(act_args(Act::PauseTimer), Some(["timer", "pause"]));
        assert_eq!(act_args(Act::ResumeTimer), Some(["timer", "resume"]));
        assert_eq!(act_args(Act::StopStopwatch), Some(["stopwatch", "stop"]));
        assert_eq!(act_args(Act::Skip), None);
        assert_eq!(act_args(Act::StopRecording), None);
    }

    #[test]
    fn the_sign_steps_each_second_under_a_minute_and_at_the_minute_boundaries_above_it() {
        let ms = Duration::from_millis;
        // Under a minute: to the next whole second.
        assert_eq!(next_tick_down(45_300), ms(300));
        assert_eq!(next_tick_down(45_000), ms(1000));
        assert_eq!(next_tick_down(1_200), ms(200));
        assert_eq!(next_tick_down(500), ms(500));
        // 60 s is still "1m"; it turns to "59s" a second later.
        assert_eq!(next_tick_down(60_000), ms(1000));
        // Above it: when the reading reaches the last second of the minute below.
        assert_eq!(next_tick_down(125_000), ms(6000));
        assert_eq!(next_tick_down(120_000), ms(1000));
        assert_eq!(next_tick_down(90_500), ms(31_500));
        assert_eq!(next_tick_down(0), ms(1));
        // Counting up.
        assert_eq!(next_tick_up(0), ms(1000));
        assert_eq!(next_tick_up(12_250), ms(750));
        assert_eq!(next_tick_up(59_900), ms(100));
        assert_eq!(next_tick_up(60_000), ms(60_000));
        assert_eq!(next_tick_up(125_000), ms(55_000));
        // The page ticks at the second.
        assert_eq!(to_next_second(10_250), ms(755));
        // Whichever runs.
        let mut status = running(1_000_000 + 125, None);
        assert_eq!(sign_wait(&status, 1_000_000_000), Some(ms(6000)));
        status.stopwatch = Some(WatchView {
            running: true,
            started: 1_000_000_000 - 55_000,
            before: 0,
        });
        assert_eq!(sign_wait(&status, 1_000_000_000), Some(ms(1000)));
        assert_eq!(sign_wait(&running(0, Some(60)), 1_000_000_000), None);
        assert_eq!(sign_wait(&Status::default(), 1_000_000_000), None);
    }

    /// Needs a Wayland display and a HOME of its own (run it inside tests/look/session.sh).
    #[test]
    #[ignore = "needs a Wayland display and a HOME of its own"]
    fn timer_the_keys_follow_the_face_to_the_page_and_back() {
        let home = std::env::var_os("HOME").unwrap_or_default();
        assert!(
            std::path::Path::new(&home).starts_with(std::env::temp_dir()),
            "the page reads and watches the clock's state: give this test a HOME under the temporary folder"
        );
        gtk::init().expect("a display");
        let page = Rc::new_cyclic(|me| Page::new(me.clone()));
        page.wire();
        let window = gtk::Window::new();
        window.set_child(Some(&page.widget));
        page.widget.set_visible(true);
        *page.status.borrow_mut() = Status {
            timer: Some(TimerView {
                end: now_ms() / 1000 + 600,
                label: "Tea".into(),
                paused_left: None,
            }),
            ..Status::default()
        };
        page.active.set(true);
        page.render();
        window.present();
        let focus = || gtk::prelude::GtkWindowExt::focus(&window);
        page.face_open.grab_focus();
        page.face_open.emit_clicked();
        assert_eq!(
            focus(),
            Some(page.tabs[0].1.clone().upcast()),
            "the page's first control"
        );
        assert!(ModulePage::escape(page.as_ref()));
        assert_eq!(
            focus(),
            Some(page.face_open.clone().upcast()),
            "back on the clock"
        );
        // Return on a tab is the tab's, not the setup's Start.
        *page.status.borrow_mut() = Status::default();
        page.render();
        page.tabs[0].1.grab_focus();
        assert!(!page.key(gdk::Key::Return, gdk::ModifierType::empty()));
    }

    #[test]
    fn only_a_plain_timer_has_the_open_face() {
        assert!(shows_face("run", false, false));
        assert!(!shows_face("run", false, true), "asked for: the whole page");
        assert!(!shows_face("run", true, false), "a Pomodoro keeps the page");
        for view in ["setup-timer", "setup-pomodoro", "stopwatch"] {
            assert!(!shows_face(view, false, false), "{view}");
        }
    }

    /// What the clock writes (`toml::to_string` of its `State`), with the kinds of quotes it uses.
    const NOW: &str = "[[alarms]]\nid = 7\nhour = 6\nminute = 45\ndays = [\"Mon\"]\nlabel = \"Gym\"\nenabled = true\n\n\
        [timer]\nunit = \"autark-timer-1\"\nend = 1800000300\ntotal = 300\nlabel = \"Focus 2 of 4\"\n\n\
        [pomodoro]\nfocus = 25\nshort = 5\nlong = 15\nevery = 4\ntotal = 4\nsession = 2\nphase = \"focus\"\n\n\
        [stopwatch]\nrunning = true\nstarted = 1_800_000_000_123\nbefore = 4000\n";

    #[test]
    fn the_state_is_read_with_its_timer_pomodoro_and_stopwatch() {
        let status = parse_state(NOW);
        assert_eq!(
            status.timer,
            Some(TimerView {
                end: 1_800_000_300,
                label: "Focus 2 of 4".into(),
                paused_left: None
            })
        );
        assert_eq!(
            status.pomodoro,
            Some(PomodoroView {
                total: 4,
                session: 2,
                phase: "focus".into()
            })
        );
        assert_eq!(
            status.stopwatch,
            Some(WatchView {
                running: true,
                started: 1_800_000_000_123,
                before: 4000
            })
        );
        // Literal quotes, escapes, and a paused timer.
        let paused = parse_state(
            "[timer]\nunit = ''\nend = 0\ntotal = 60\nlabel = 'Tea time'\npaused_left = 42\n",
        );
        assert_eq!(paused.timer.as_ref().and_then(|t| t.paused_left), Some(42));
        let escaped = parse_state("[timer]\nlabel = \"Tea \\\"now\\\"\"\nend = 5\n");
        assert_eq!(escaped.timer.unwrap().label, "Tea \"now\"");
    }

    #[test]
    fn a_state_file_from_the_older_clock_or_none_at_all_reads_as_what_it_has() {
        let old = "[[alarms]]\nid = 1\nhour = 7\nminute = 0\nlabel = \"\"\nenabled = true\ndays = []\n\n[timer]\nunit = \"autark-timer-9\"\nend = 100\ntotal = 60\n";
        let status = parse_state(old);
        let timer = status.timer.unwrap();
        assert_eq!(
            (timer.end, timer.label.as_str(), timer.paused_left),
            (100, "", None)
        );
        assert!(status.pomodoro.is_none() && status.stopwatch.is_none());
        assert_eq!(parse_state(""), Status::default());
        assert_eq!(parse_state("[[alarms]]\nid = 1\n"), Status::default());
        // Something broken is left out and does not stop the rest.
        let broken = parse_state("[timer]\nend = =\nlabel = \"open\npaused_left = 9\n");
        assert_eq!(broken.timer.and_then(|t| t.paused_left), Some(9));
    }

    #[test]
    fn what_the_page_asks_the_clock_for_is_in_seconds_and_minutes_as_the_clock_takes_them() {
        assert_eq!(timer_args(25), ["timer", "start", "1500"]);
        assert_eq!(timer_args(180), ["timer", "start", "10800"]);
        assert_eq!(
            pomodoro_args([25, 5, 15, 4, 4]),
            ["pomodoro", "start", "25", "5", "15", "4", "4"]
        );
        assert!(
            FOCUS.contains(&DEFAULTS[0])
                && SHORT.contains(&DEFAULTS[1])
                && LONG.contains(&DEFAULTS[2])
        );
        assert!(EVERY.contains(&DEFAULTS[3]) && SESSIONS.contains(&DEFAULTS[4]));
    }
}
