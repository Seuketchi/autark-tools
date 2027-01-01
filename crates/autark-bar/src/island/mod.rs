//! The island: a solid black capsule in the bar's row, at the middle of the top edge. It rests small and empty; with
//! something live (music playing, an agent at work, a recording, a keep-awake hold) it is wider and shows a sign at
//! each end (see [`live`] and [`signs`]); it widens into a strip for a notice or a glance when the pointer is on it, with
//! a line for each live thing and the buttons to pause, stop or skip it, and a click opens it into a card with pages and
//! quick buttons. Music and a timer open on a smaller face of their own, with the pages' icons under it.
//!
//! The decisions are in [`state`] (the three states and the notices), [`live`] (what is live and where its signs go),
//! [`registry`] (the pages) and [`quick`] (the buttons and Keep awake); [`agents`] is the first page. They hold no
//! widgets, so their tests run without a compositor. This file is the widgets and the wiring: one layer-shell window, the
//! pointer and key controllers, and a timer that calls the state machine when it says something is due.
//!
//! The card is built once. A render only changes what differs (a label, a class, the lines of the agents page), so a
//! click is never lost to widgets being rebuilt under the pointer. Nothing moves while nothing is happening: no sign
//! moves unless its thing is live, and then by steps, never an animation: the agent dot every second (see [`pulse`]), the
//! sound wave at 4 Hz on a timer that exists only while it is shown.
//!
//! The ideas (rest, strip and expanded states, notices that wait their turn, pages) come from how such overlays behave in
//! general; no code of Vorssaint (GPL-3.0) is used.

pub mod agents;
pub mod banner;
pub mod bus;
pub mod config;
pub mod cover;
pub mod fader;
pub mod grid;
pub mod light;
pub mod live;
pub mod motion;
pub mod pages;
pub mod pulse;
pub mod quick;
pub mod registry;
pub mod screen;
pub mod signs;
pub mod speak;
pub mod stage;
pub mod state;
pub mod usage;

use std::cell::{Cell, RefCell};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::outside;
use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::mpris::Summary;
use crate::shared::Shared;
use autark_common::motion as shared;
use fader::Fader;
use live::{Act, Kind, Line, Live, Say};
use pages::grid::Grid;
use pages::{LiveSign, ModulePage, PageEvent, music};
use quick::{Action, KeepAwake, Quick};
use registry::{Page, Registry};
use signs::Signs;
use stage::Stage;
use state::{Escape, Input, Island, Mode, Notice};

/// Everything that changes while the island runs.
struct Core {
    island: Island,
    registry: Registry,
    agents: agents::Model,
    keep: KeepAwake,
    /// The process holding the machine awake. It is reaped by a thread of its own, which reports its end.
    keep_pid: Option<u32>,
    keep_program: Option<std::path::PathBuf>,
    timer: Option<glib::SourceId>,
    /// A recording is going on and the player that plays, as the sources last said.
    recording: bool,
    media: Summary,
    /// The voice assistant that is connected, as it last said.
    assistant: Option<bus::Assistant>,
}

impl Core {
    /// `pages`: how many pages have a sign of their own to show (see `ModulePage::live`).
    fn live(&self, pages: usize) -> Live {
        Live {
            recording: self.recording,
            page: pages > 0,
            other_page: pages > 1,
            media: self.media.present && self.media.playing,
            agents: self.agents.working > 0,
            keep_awake: self.keep.active(),
            assistant: self.assistant.as_ref().and_then(|a| a.state),
        }
    }
}

/// A button of the strip: hidden with nothing to do, else it does what it says. Made once; what it does follows its line.
struct ActButton {
    button: gtk::Button,
    act: Rc<Cell<Option<Act>>>,
}

impl ActButton {
    fn new() -> ActButton {
        let button = gtk::Button::new();
        button.add_css_class("island-step");
        button.set_valign(gtk::Align::Center);
        button.set_focusable(false);
        button.set_visible(false);
        let act: Rc<Cell<Option<Act>>> = Rc::default();
        button.connect_clicked({
            let act = act.clone();
            move |_| {
                if let Some(act) = act.get() {
                    perform(act);
                }
            }
        });
        ActButton { button, act }
    }

    fn set(&self, act: Option<Act>) {
        if let Some(act) = act
            && self.act.get() != Some(act)
        {
            speak::name(&self.button, act_name(act));
        }
        self.act.set(act);
        if let Some(act) = act
            && self.button.label().as_deref() != Some(act.label())
        {
            self.button.set_label(act.label());
        }
        if self.button.is_visible() != act.is_some() {
            self.button.set_visible(act.is_some());
        }
    }
}

/// A line under the notch's own in the strip: a live thing's words and its button.
struct StripRow {
    root: gtk::Box,
    words: gtk::Label,
    act: ActButton,
}

/// The lines under the notch's own, one place for each thing that can be live besides the lead (and one for the lead,
/// while a notice has its line).
struct StripRows {
    root: gtk::Box,
    rows: [StripRow; 7],
}

impl StripRows {
    fn new() -> StripRows {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
        root.set_margin_bottom(8);
        root.set_visible(false);
        let rows = std::array::from_fn(|_| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let words = gtk::Label::new(None);
            words.add_css_class("island-text");
            words.set_xalign(0.0);
            words.set_hexpand(true);
            words.set_max_width_chars(48);
            words.set_ellipsize(gtk::pango::EllipsizeMode::End);
            hover_when_cut(&words);
            let act = ActButton::new();
            row.append(&words);
            row.append(&act.button);
            row.set_visible(false);
            root.append(&row);
            StripRow {
                root: row,
                words,
                act,
            }
        });
        StripRows { root, rows }
    }

    fn show(&self, lines: &[Line]) {
        for (at, row) in self.rows.iter().enumerate() {
            let line = lines.get(at);
            if let Some(line) = line {
                cut(&row.words, line.kind.cut_in_the_middle());
                set_label(&row.words, &line.say.words);
            }
            row.act.set(line.and_then(|line| line.say.act));
            row.root.set_visible(line.is_some());
        }
        self.root.set_visible(!lines.is_empty());
    }
}

/// Words that do not fit on their line are on hover, whole; words that do fit get no tooltip over the line below.
fn hover_when_cut(label: &gtk::Label) {
    label.set_has_tooltip(true);
    label.connect_query_tooltip(|label, _, _, _, tooltip| {
        let cut = label.layout().is_ellipsized();
        if cut {
            tooltip.set_text(Some(&label.label()));
        }
        cut
    });
}

fn cut(label: &gtk::Label, middle: bool) {
    let mode = if middle {
        gtk::pango::EllipsizeMode::Middle
    } else {
        gtk::pango::EllipsizeMode::End
    };
    if label.ellipsize() != mode {
        label.set_ellipsize(mode);
    }
}

/// A strip button's name: its word ("Stop", "Pause") does not say of what.
fn act_name(act: Act) -> &'static str {
    match act {
        Act::PauseTimer => "Pause timer",
        Act::ResumeTimer => "Resume timer",
        Act::StopStopwatch => "Stop stopwatch",
        Act::StopRecording => "Stop recording",
        Act::Skip => "Skip to the next track",
    }
}

/// What a button of the strip does.
fn perform(act: Act) {
    match act {
        Act::PauseTimer | Act::ResumeTimer | Act::StopStopwatch => pages::timer::perform(act),
        Act::StopRecording => pages::captures::stop_recording(),
        Act::Skip => crate::mpris::hub().command(crate::mpris::Command::Next),
    }
}

/// The widgets of the card, made once.
struct Card {
    /// The top row, which an open face has none of.
    header: gtk::Box,
    /// The pages' icons under an open face (see [`FACE_PAGES`]), and the one for all pages.
    icons: gtk::Box,
    page_icons: Vec<(&'static str, gtk::Button)>,
    all_pages: gtk::Button,
    title: gtk::Label,
    /// Leaves the module grid (the satellite opens it) for the page it was opened from.
    back: gtk::Button,
    /// What a page puts in the top row beside the title, by page.
    extras: Vec<(&'static str, gtk::Widget)>,
    lines: gtk::Box,
    /// Every page that has widgets of its own, by id: Now Playing, AI Agents and the pages that are built.
    pages: Vec<(&'static str, Rc<dyn ModulePage>)>,
    /// The Now Playing page, which also takes the players' summary.
    music: Rc<pages::Music>,
    /// The assistant's page, which also takes what the assistant says.
    assistant: Rc<pages::assistant::Page>,
    grid: Rc<Grid>,
    /// The lines shown now, so the labels are replaced only when they change.
    shown: RefCell<Vec<String>>,
    /// The satellites, by what they do.
    quicks: Vec<(Action, gtk::Button)>,
    choices: Vec<(u64, gtk::Button)>,
    /// The menu of the Keep awake tile: the lengths of a hold (there is no row of them under the pages any more). It hangs
    /// from the card, and the tile on the Controls and Tools pages opens it.
    menu: Option<gtk::Popover>,
}

struct Ui {
    core: RefCell<Core>,
    /// The config files that are followed, so that a change in Settings is applied at once (see [`reload`]).
    watches: RefCell<Vec<autark_common::watch::Watch>>,
    /// The tasks that listen (the bus name, the banners, the agents); aborting them lets go of what they hold.
    tasks: RefCell<Vec<glib::JoinHandle<()>>>,
    /// The Island has been turned off and is being taken down.
    closing: Cell<bool>,
    /// The handler of the application's shutdown, which is let go of with the window.
    shutdown: RefCell<Option<glib::SignalHandlerId>>,
    window: gtk::ApplicationWindow,
    /// The module grid shows in the card, in place of a page.
    grid_open: Cell<bool>,
    /// A page has a file dialog open (see [`PageEvent::Dialog`]): the card is folded away, and if it is asked for all the
    /// same, the dialog keeps the keyboard and no surface over the screen covers it.
    dialog: Cell<bool>,
    /// What had the keyboard when the card folded for a dialog.
    focus: RefCell<Option<gtk::Widget>>,
    /// How the keep-awake hold stood when the pages were last told (none: not yet).
    hold_told: Cell<Option<bool>>,
    /// Redraws the minutes of a keep-awake hold; there only while a hold is shown.
    hold_timer: RefCell<Option<glib::SourceId>>,
    /// The stage: the notch, drawn at the size it moves to (see [`stage`]).
    root: Stage,
    /// The head (signs and one line) and the body of the open card, which sit in the stage's content.
    head: gtk::Box,
    body: gtk::Box,
    /// Whether the notch has been given its first size, which it takes without a move.
    placed: Cell<bool>,
    signs: Signs,
    text: gtk::Label,
    /// The button of the notch's own line, and the lines under it (the strip only).
    head_act: ActButton,
    strip_rows: StripRows,
    /// Ticks the time of a recording while its words are shown.
    record_timer: RefCell<Option<glib::SourceId>>,
    card: Card,
    /// The timer that steps the dot, present only while an agent works.
    pulse: RefCell<pulse::Pulse>,
    pulse_timer: RefCell<Option<glib::SourceId>>,
    /// The 4 Hz timer of the wave, present only while music plays.
    beat_timer: RefCell<Option<glib::SourceId>>,
    /// The banners notifyd hands over (see [`banner`]), the widget that shows the first, and the timer for the deadline of the
    /// one shown (there only while a banner with a time to go is shown).
    banners: RefCell<banner::Queue>,
    banner: banner::Banners,
    banner_timer: RefCell<Option<glib::SourceId>>,
    /// The connector of the screen in use, as the compositor last said (see [`screen`]); the Island goes there.
    screen: RefCell<Option<String>>,
    /// The handler of the display's list of screens, which is let go of with the window.
    screens: RefCell<Option<(gtk::gio::ListModel, glib::SignalHandlerId)>>,
    /// Out of sight while a full-screen window covers the screen (see [`cover`]), and whether the pointer is on the notch.
    cover: Cell<cover::Cover>,
    pointer_in: Cell<bool>,
    /// The transparent surface that catches a click outside the open card; there only while a card is open (see [`outside`]).
    outside: RefCell<Option<outside::Catcher>>,
    /// Fades the strip's words, the card's body and the page that comes up, in step with the notch's move.
    text_fade: Fader,
    body_fade: Fader,
    page_fades: Vec<Fader>,
    /// The words the strip is going to say (the label shows them once the old ones have faded out).
    words: RefCell<String>,
    /// The page the open card shows (none: the grid, or the card is closed).
    page_shown: Cell<Option<&'static str>>,
    /// How tall the card was when it last settled on each page, and the floor the card opens at: a page that fills in from a
    /// service (the agents' logs) starts short and grows, and the notch should not start for a height it will leave a
    /// moment later. The floor goes when the move has settled.
    heights: RefCell<Vec<(&'static str, i32)>>,
    floor: Cell<i32>,
    /// The pages have been laid out once (see [`warm`]).
    warmed: Cell<bool>,
}

thread_local! {
    /// The one strong hold on the running Island: everything else (the controllers, the listeners, the timers) holds it
    /// weakly, so that letting go of this one frees it (see [`teardown`]).
    static OWNER: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) };
}

/// What starting the Island again needs, kept by the watch of the config files so that turning the Island back on builds it
/// as at start.
#[derive(Clone)]
struct Launch {
    app: gtk::Application,
    recording: Shared<bool>,
    fullscreen: Shared<bool>,
}

/// Creates the island window. Nothing is created while `island.toml` turns it off: the file is watched, and the window is
/// made when it is turned on. Turning it off later takes the window down again (see [`teardown`]).
pub fn start(app: &gtk::Application, recording: Shared<bool>, fullscreen: Shared<bool>) {
    let launch = Launch {
        app: app.clone(),
        recording,
        fullscreen,
    };
    let config: config::Island = autark_common::config::load("island");
    if config.enabled {
        build(&launch, config);
    } else {
        wait_for_on(launch);
    }
}

/// Watches `island.toml` until it says the Island is on, and then builds it.
fn wait_for_on(launch: Launch) {
    let waiting: Rc<RefCell<Option<autark_common::watch::Watch>>> = Rc::default();
    let watch = autark_common::watch::config("island", {
        let waiting = waiting.clone();
        move || {
            let config: config::Island = autark_common::config::load("island");
            if !config.enabled {
                return;
            }
            // Once it is on this watch is done (the window's own watches take over). It is let go of after this call, as
            // it is the one calling.
            if let Some(watch) = waiting.borrow_mut().take() {
                glib::idle_add_local_once(move || drop(watch));
                build(&launch, config);
            }
        }
    });
    *waiting.borrow_mut() = Some(watch);
}

/// What the files in [`config::WATCHED`] changing does: every page reads its own file again, and when `island.toml` has
/// turned the Island off the window is taken down and the file is waited on (once the watch's call has returned, as the
/// watch is among what goes).
fn reload(ui: &Rc<Ui>, launch: &Launch) {
    let config: config::Island = autark_common::config::load("island");
    if !config.enabled {
        if !ui.closing.replace(true) {
            let (ui, launch) = (ui.clone(), launch.clone());
            glib::idle_add_local_once(move || {
                teardown(&ui);
                drop(ui);
                wait_for_on(launch);
            });
        }
        return;
    }
    for (_, page) in &ui.card.pages {
        page.reload();
    }
}

/// Takes the Island down so that nothing of it is left running: the card is collapsed (every page is put away, which
/// stops what it follows, a camera that is on included), the bus name and the other listeners are let go, the timers and
/// the files' watches stop, a keep-awake hold ends and the window is destroyed.
fn teardown(ui: &Rc<Ui>) {
    for (_, page) in &ui.card.pages {
        page.set_active(false);
    }
    // The tasks own the bus connection and the other listeners; dropping one lets go of what it holds, the name included.
    for task in ui.tasks.borrow_mut().drain(..) {
        task.abort();
    }
    ui.watches.borrow_mut().clear();
    if let Some(id) = ui.shutdown.take()
        && let Some(app) = ui.window.application()
    {
        app.disconnect(id);
    }
    if let Some((screens, id)) = ui.screens.take() {
        screens.disconnect(id);
    }
    stop_keep_awake(ui);
    {
        let mut core = ui.core.borrow_mut();
        if let Some(id) = core.timer.take() {
            id.remove();
        }
    }
    for timer in [
        &ui.record_timer,
        &ui.hold_timer,
        &ui.pulse_timer,
        &ui.beat_timer,
        &ui.banner_timer,
    ] {
        if let Some(id) = timer.borrow_mut().take() {
            id.remove();
        }
    }
    ui.window.destroy();
    // The last hold: the caller's own, if any, is the only one left.
    OWNER.with(|owner| owner.borrow_mut().take());
}

fn build(launch: &Launch, config: config::Island) -> std::rc::Weak<Ui> {
    let Launch {
        app,
        recording,
        fullscreen,
    } = launch.clone();
    let app = &app;
    autark_common::theme::install(include_str!("island.css"));

    let mut registry = Registry::default();
    registry.register(Page {
        id: agents::PAGE,
        title: registry::module(agents::PAGE).map_or("Agents", |m| m.title),
        priority: 10,
        available: false,
        glance: None,
    });
    registry.register(Page {
        id: music::PAGE,
        title: registry::module(music::PAGE).map_or("Now Playing", |m| m.title),
        priority: 5,
        available: false,
        glance: None,
    });
    // PATH is read once: what is installed does not change under a running bar.
    let path = std::env::var("PATH").unwrap_or_default();
    let keep_program = quick::find_in_path(quick::KEEP_AWAKE, &path);
    let buttons = quick::buttons();

    let window = gtk::ApplicationWindow::new(app);
    window.add_css_class("island");
    window.init_layer_shell();
    window.set_layer(Layer::Overlay);
    window.set_namespace(Some("autark-island"));
    window.set_anchor(Edge::Top, true);
    // The notch sits in the bar's row, at the very top: a surface that asks for -1 ignores the bar's exclusive zone (a
    // margin would count from below it) and is laid out from the screen's edge. It is above the bar, which is on Top.
    window.set_exclusive_zone(-1);
    // Closed, the Island takes no key; the open card holds the keyboard (see `stage::keyboard_wanted`).
    window.set_keyboard_mode(KeyboardMode::None);

    // The stage draws the notch (`.island-pill`); the content is the head and, when the card is open, the body.
    let root = Stage::new(motion::Size::new(motion::REST_WIDTH, 0.0));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("island-content");
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    head.add_css_class("island-head");
    let signs = Signs::new();
    // The text always takes the room between the two ends, empty or not, so that the signs stay at the ends.
    let text = gtk::Label::new(None);
    text.add_css_class("island-text");
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(48);
    text.set_hexpand(true);
    hover_when_cut(&text);
    let head_act = ActButton::new();
    speak::group(&head, "Island");
    speak::describe(&head, "Click to open or close");
    head.append(&signs.lead);
    head.append(&text);
    head.append(&signs.trail);
    // Outermost, past where the closed capsule ends: a click on a sign there must not find a button that has just
    // slid under the pointer.
    head.append(&head_act.button);
    content.append(&head);
    let strip_rows = StripRows::new();
    content.append(&strip_rows.root);
    // The banner's handlers reach the Island through this, which is filled in once the Island exists.
    let me: Rc<RefCell<std::rc::Weak<Ui>>> = Rc::default();
    let banner = banner::Banners::new(banner::Handlers {
        open: Box::new({
            let me = me.clone();
            move |id| {
                banner::call(id, None);
                if let Some(ui) = me.borrow().upgrade() {
                    banner_apply(&ui, |queue, now| queue.close(id, now));
                }
            }
        }),
        action: Box::new(|id, key| {
            banner::call(id, Some(key.to_owned()));
        }),
        dismiss: Box::new({
            let me = me.clone();
            move || {
                if let Some(ui) = me.borrow().upgrade() {
                    banner_apply(&ui, |queue, now| queue.dismiss(now));
                }
            }
        }),
        hover: Box::new({
            let me = me.clone();
            move |on| {
                if let Some(ui) = me.borrow().upgrade() {
                    banner_apply(&ui, |queue, now| queue.set_hover(on, now));
                }
            }
        }),
    });
    content.append(&banner.root);
    root.set_content(&content);
    window.set_child(Some(&root));
    crate::frost::follow(&root);
    crate::frost::follow(&root.shape());

    let (body, card, satellites) =
        build_card(&buttons, keep_program.is_some(), config.agents_height());
    // The pages that are built beyond the two above are in the registry too, and say themselves when they are there.
    for (id, page) in &card.pages {
        let id: &'static str = id;
        if id != agents::PAGE && id != music::PAGE {
            registry.register(Page {
                id,
                title: registry::module(id).map_or(id, |m| m.title),
                priority: 0,
                available: page.available(),
                glance: None,
            });
        }
    }
    // The closed capsule's art is the song's cover too.
    card.music.page().add_art(signs.art());
    body.set_visible(false);
    content.append(&body);
    let text_fade = Fader::new(&text);
    let body_fade = Fader::new(&body);
    let page_fades = card
        .pages
        .iter()
        .map(|(_, page)| Fader::new(&page.widget()))
        .collect();
    let places = stage::slots(satellites);
    root.set_satellites(&places.left, &places.right, places.below.as_ref());
    let ui = Rc::new(Ui {
        window: window.clone(),
        grid_open: Cell::new(false),
        dialog: Cell::new(false),
        focus: RefCell::default(),
        hold_told: Cell::new(None),
        hold_timer: RefCell::new(None),
        watches: RefCell::default(),
        tasks: RefCell::default(),
        closing: Cell::new(false),
        shutdown: RefCell::new(None),
        core: RefCell::new(Core {
            island: Island::default(),
            registry,
            agents: agents::Model::default(),
            keep: KeepAwake::default(),
            keep_pid: None,
            keep_program,
            timer: None,
            recording: recording.get(),
            media: Summary::default(),
            assistant: None,
        }),
        root,
        head: head.clone(),
        body,
        placed: Cell::new(false),
        signs,
        text,
        head_act,
        strip_rows,
        record_timer: RefCell::new(None),
        card,
        pulse: RefCell::default(),
        pulse_timer: RefCell::new(None),
        beat_timer: RefCell::new(None),
        banners: RefCell::default(),
        banner,
        banner_timer: RefCell::new(None),
        screen: RefCell::default(),
        screens: RefCell::default(),
        cover: Cell::default(),
        pointer_in: Cell::new(false),
        outside: RefCell::new(None),
        text_fade,
        body_fade,
        page_fades,
        words: RefCell::default(),
        page_shown: Cell::new(None),
        heights: RefCell::default(),
        floor: Cell::new(0),
        warmed: Cell::new(false),
    });
    *me.borrow_mut() = Rc::downgrade(&ui);
    // The surface that catches clicks outside leaves out whatever the Island takes of its window, as the layout has it.
    ui.root.connect_taking({
        let ui = Rc::downgrade(&ui);
        move |width, rects| {
            if let Some(ui) = ui.upgrade()
                && let Ok(outside) = ui.outside.try_borrow()
                && let Some(catcher) = &*outside
            {
                catcher.set_hole_now(width, rects);
            }
        }
    });
    wire_card(&ui);
    // The body leaves the tree of widgets when the card has closed, so nothing in it takes focus or paints; it is shown
    // again before the next move opens it.
    ui.root.connect_settled({
        let ui = Rc::downgrade(&ui);
        move || {
            let Some(ui) = ui.upgrade() else { return };
            // What left (a banner's words) is taken away now that the notch has shrunk round it.
            if ui.banner.leaving() {
                ui.banner.finish();
                ui.root.set_class("banner", false);
            }
            let mode = ui.core.borrow().island.view().mode;
            if mode != Mode::Expanded {
                // Not from inside the frame: moving the window makes its surface again.
                let weak = Rc::downgrade(&ui);
                glib::idle_add_local_once(move || {
                    if let Some(ui) = weak.upgrade() {
                        follow_screen(&ui);
                    }
                });
            }
            if mode == Mode::Expanded {
                remember_height(&ui);
                // The page has had its time to fill in: the card is sized to what it holds now, not to the height it
                // last had (a page that is shorter than it was gives the room back).
                if ui.floor.replace(0) != 0 {
                    render(&ui);
                }
            } else {
                ui.body.set_visible(false);
            }
        }
    });
    watch_flags(&ui, &recording, &fullscreen);

    let motion = gtk::EventControllerMotion::new();
    // The widgets are owned by the Ui, so what they call holds it weakly: a strong hold would be a cycle, and the Island
    // would not be freed when it is turned off.
    motion.connect_enter({
        let ui = Rc::downgrade(&ui);
        move |_, _, _| {
            if let Some(ui) = ui.upgrade() {
                dispatch(&ui, Input::Enter);
            }
        }
    });
    motion.connect_leave({
        let ui = Rc::downgrade(&ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                dispatch(&ui, Input::Leave);
            }
        }
    });
    ui.root.add_controller(motion);
    let click = gtk::GestureClick::new();
    click.connect_released({
        let ui = Rc::downgrade(&ui);
        move |gesture, _, x, _| {
            // The click is the head's alone: the content's gesture below would answer it a second time. It is claimed
            // only now: claimed on the press, it would take the click from the strip's button too.
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let Some(ui) = ui.upgrade() {
                head_clicked(&ui, x);
            }
        }
    });
    head.add_controller(click);
    // An open face has no head: a click on the card itself, off its buttons, closes it.
    let click = gtk::GestureClick::new();
    click.connect_released({
        let ui = Rc::downgrade(&ui);
        move |gesture, _, x, y| {
            let Some(ui) = ui.upgrade() else { return };
            let open = ui.core.borrow().island.view().mode == Mode::Expanded;
            let button = gesture
                .widget()
                .is_some_and(|content| on_a_button(&content, x, y));
            if open && face_shown(&ui) && !button {
                dispatch(&ui, Input::Click);
            }
        }
    });
    content.add_controller(click);
    // Keys are looked at before the focused widget sees them (Capture), so that Escape and the grid's keys work with the
    // search field holding the focus.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let ui = Rc::downgrade(&ui);
        move |_, key, _, mods| match ui.upgrade() {
            Some(ui) if key_pressed(&ui, key, mods) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        }
    });
    window.add_controller(keys);
    wire_hooks(&ui);

    // The program that holds the machine awake does not outlive the bar when it quits. A bar that is killed or crashes
    // does not run this; then the kernel ends the program, which asked to be told of its parent's death (see
    // autark-keep-awake).
    let shutdown = app.connect_shutdown({
        let ui = Rc::downgrade(&ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                stop_keep_awake(&ui);
            }
        }
    });
    *ui.shutdown.borrow_mut() = Some(shutdown);

    render(&ui);
    // Once the window has first mapped, the card's pages are laid out once, hidden, in an idle callback of their own, so that
    // the first open does not do it inside the first frame of its move.
    window.connect_map({
        let ui = Rc::downgrade(&ui);
        move |_| {
            let ui = ui.clone();
            glib::idle_add_local_once(move || {
                if let Some(ui) = ui.upgrade() {
                    warm(&ui);
                }
            });
        }
    });
    window.present();
    let watches = config::WATCHED
        .iter()
        .map(|name| {
            let (ui, launch) = (Rc::downgrade(&ui), launch.clone());
            autark_common::watch::config(name, move || {
                if let Some(ui) = ui.upgrade() {
                    reload(&ui, &launch);
                }
            })
        })
        .collect();
    *ui.watches.borrow_mut() = watches;
    watch_agents(&ui);
    watch_music(&ui);
    serve_bus(&ui);
    watch_banners(&ui);
    watch_screen(&ui);
    let weak = Rc::downgrade(&ui);
    OWNER.with(|owner| *owner.borrow_mut() = Some(ui));
    weak
}

/// Applies an input, draws what changed and sets the timer for what is due next.
fn dispatch(ui: &Rc<Ui>, input: Input) {
    match input {
        Input::Enter => ui.pointer_in.set(true),
        Input::Leave => ui.pointer_in.set(false),
        _ => {}
    }
    // What the person asks for brings the Island back from under a full-screen window; a notice does not.
    if matches!(input, Input::Enter | Input::Click | Input::Expand) {
        let mut cover = ui.cover.get();
        cover.reveal();
        ui.cover.set(cover);
    }
    {
        let mut core = ui.core.borrow_mut();
        let now = Instant::now();
        core.island.update(input, now);
        if let Some(id) = core.timer.take() {
            id.remove();
        }
        if let Some(deadline) = core.island.deadline() {
            let wait = deadline.saturating_duration_since(now) + Duration::from_millis(20);
            let weak = Rc::downgrade(ui);
            core.timer = Some(glib::timeout_add_local_once(wait, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.core.borrow_mut().timer = None;
                    dispatch(&ui, Input::Tick);
                }
            }));
        }
    }
    render(ui);
}

/// Changes the banners' queue, sets the timer for what is due next and draws.
fn banner_apply(ui: &Rc<Ui>, change: impl FnOnce(&mut banner::Queue, Instant)) {
    change(&mut ui.banners.borrow_mut(), Instant::now());
    banner_schedule(ui);
    render(ui);
}

/// Sets the one timer the banners have: for the deadline of the banner shown, if it has one.
fn banner_schedule(ui: &Rc<Ui>) {
    if let Some(id) = ui.banner_timer.borrow_mut().take() {
        id.remove();
    }
    let Some(deadline) = ui.banners.borrow().deadline() else {
        return;
    };
    let wait = deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(20);
    let weak = Rc::downgrade(ui);
    *ui.banner_timer.borrow_mut() = Some(glib::timeout_add_local_once(wait, move || {
        if let Some(ui) = weak.upgrade() {
            ui.banner_timer.borrow_mut().take();
            banner_apply(&ui, |queue, now| queue.tick(now));
        }
    }));
}

/// Listens for the banners notifyd hands over while the Island is on the bus (the signal rule is the bus's; this wakes only
/// for one).
fn watch_banners(ui: &Rc<Ui>) {
    let (sender, receiver) = async_channel::unbounded();
    let following = glib::spawn_future_local(async move {
        if let Err(err) = banner::follow(sender).await {
            eprintln!("island: banners: {err}");
        }
    });
    let weak = Rc::downgrade(ui);
    let handling = glib::spawn_future_local(async move {
        while let Ok(event) = receiver.recv().await {
            let Some(ui) = weak.upgrade() else { break };
            banner_apply(&ui, |queue, now| match event {
                banner::Event::Show(banner) => queue.push(banner, now),
                banner::Event::Closed(id) => queue.close(id, now),
            });
        }
    });
    ui.tasks.borrow_mut().extend([following, handling]);
}

/// Keeps the Island on the screen in use (see [`screen`]), also as screens are unplugged and plugged in again.
fn watch_screen(ui: &Rc<Ui>) {
    let (sender, receiver) = async_channel::unbounded();
    let following = screen::follow(sender);
    let weak = Rc::downgrade(ui);
    let handling = glib::spawn_future_local(async move {
        // Held as long as the task: aborting it hangs up.
        let _following = following;
        while let Ok(name) = receiver.recv().await {
            let Some(ui) = weak.upgrade() else { break };
            *ui.screen.borrow_mut() = Some(name);
            follow_screen(&ui);
        }
    });
    ui.tasks.borrow_mut().push(handling);
    // A screen that is plugged in may be named as in use before GTK knows it.
    let screens = gtk::prelude::WidgetExt::display(&ui.window).monitors();
    let weak = Rc::downgrade(ui);
    let id = screens.connect_items_changed(move |_, _, _, _| {
        let weak = weak.clone();
        glib::idle_add_local_once(move || {
            if let Some(ui) = weak.upgrade() {
                follow_screen(&ui);
            }
        });
    });
    *ui.screens.borrow_mut() = Some((screens, id));
}

/// Moves the window to the screen in use. Not under an open card: it is moved once the card has closed.
fn follow_screen(ui: &Ui) {
    if ui.core.borrow().island.view().mode == Mode::Expanded {
        return;
    }
    let monitors: Vec<gdk::Monitor> = gtk::prelude::WidgetExt::display(&ui.window)
        .monitors()
        .iter::<gdk::Monitor>()
        .filter_map(Result::ok)
        .collect();
    let connectors: Vec<Option<String>> = monitors
        .iter()
        .map(|monitor| monitor.connector().map(String::from))
        .collect();
    let Some(at) = screen::pick(ui.screen.borrow().as_deref(), &connectors) else {
        return;
    };
    if ui.window.monitor().as_ref() != Some(&monitors[at]) {
        ui.window.set_monitor(Some(&monitors[at]));
        ui.root.queue_allocate();
    }
}

fn notice(ui: &Rc<Ui>, key: &str, text: &str) {
    dispatch(
        ui,
        Input::Notice(Notice::new(key, text, Duration::from_secs(4))),
    );
}

/// The page the open card shows, if it is a page and not the grid.
fn shown_page(ui: &Ui) -> Option<(&'static str, Rc<dyn ModulePage>)> {
    if ui.grid_open.get() {
        return None;
    }
    let id = ui.core.borrow().registry.selected()?.id;
    ui.card
        .pages
        .iter()
        .find(|(page, _)| *page == id)
        .map(|(id, page)| (*id, page.clone()))
}

/// A key pressed in the window; whether it was used. Escape goes to the page's own layer first, then to the grid, and only
/// then closes the card (see [`state::escape`]).
fn key_pressed(ui: &Rc<Ui>, key: gdk::Key, mods: gdk::ModifierType) -> bool {
    let open = ui.core.borrow().island.view().mode == Mode::Expanded;
    if key == gdk::Key::Escape {
        // A banner is put away before anything else, the card being closed anyway.
        if !open && ui.banners.borrow().view().is_some() {
            banner_apply(ui, |queue, now| queue.dismiss(now));
            return true;
        }
        if !open {
            dispatch(ui, Input::Escape);
            return true;
        }
        let page = shown_page(ui);
        match state::escape(ui.grid_open.get(), || {
            page.as_ref().is_some_and(|(_, page)| page.escape())
        }) {
            Escape::Page => render(ui),
            Escape::Grid => leave_grid(ui),
            Escape::Close => dispatch(ui, Input::Escape),
        }
        return true;
    }
    if !open {
        return false;
    }
    // The person is typing in the card: it does not close under them.
    if ui.core.borrow().island.closing() {
        dispatch(ui, Input::Key);
    }
    if ui.grid_open.get() {
        return ui.card.grid.key(key);
    }
    shown_page(ui).is_some_and(|(_, page)| page.key(key, mods))
}

/// Opens the card on the module grid, with the keyboard in its search field.
fn show_grid(ui: &Rc<Ui>) {
    ui.core.borrow_mut().registry.remember_page();
    ui.grid_open.set(true);
    dispatch(ui, Input::Expand);
    ui.card.grid.open();
}

/// Leaves the grid for the page it was opened from.
fn leave_grid(ui: &Rc<Ui>) {
    ui.core.borrow_mut().registry.go_back();
    ui.grid_open.set(false);
    render(ui);
}

/// Opens the card on a page. A page that is not there says so in the strip instead.
fn open_page(ui: &Rc<Ui>, id: &'static str) {
    let there = ui.core.borrow_mut().registry.select(id);
    if !there {
        let title = registry::module(id).map_or(id, |m| m.title);
        notice(ui, "open", &format!("{title} is not available"));
        return;
    }
    ui.grid_open.set(false);
    dispatch(ui, Input::Expand);
}

/// What the bus asked for (see [`bus`]).
fn handle(ui: &Rc<Ui>, request: bus::Request) {
    // Under the launcher no page can show, and one that came when it closed would come out of nowhere.
    if ui.core.borrow().island.quiet()
        && matches!(request, bus::Request::Open(_) | bus::Request::ShowGrid)
    {
        return;
    }
    let (open, shown) = {
        let core = ui.core.borrow();
        (
            core.island.view().mode == Mode::Expanded,
            core.registry.selected().map(|p| p.id),
        )
    };
    match request {
        bus::Request::Open(id) => match bus::opening(open, ui.grid_open.get(), shown, id) {
            bus::Opening::Close => dispatch(ui, Input::Escape),
            bus::Opening::Show => open_page(ui, id),
        },
        bus::Request::ShowGrid => show_grid(ui),
        bus::Request::Close => dispatch(ui, Input::Escape),
        bus::Request::Quiet(on) => dispatch(ui, Input::Quiet(on)),
        bus::Request::Assistant(said) => hear_assistant(ui, said),
    }
}

/// Takes in what the assistant says. Its card closes with it when it leaves.
fn hear_assistant(ui: &Rc<Ui>, said: Option<bus::Assistant>) {
    if ui.core.borrow().assistant == said {
        return;
    }
    let gone = said.is_none()
        && ui.core.borrow().island.view().mode == Mode::Expanded
        && shown_page(ui).is_some_and(|(id, _)| id == pages::assistant::PAGE);
    ui.card.assistant.set(said.as_ref());
    ui.core.borrow_mut().assistant = said;
    if gone {
        dispatch(ui, Input::Escape);
    } else {
        render(ui);
    }
}

/// Takes the name `org.autark.Island1` and acts on the calls on the main thread.
fn serve_bus(ui: &Rc<Ui>) {
    let (sender, receiver) = async_channel::unbounded();
    let (switch, switched) = async_channel::unbounded();
    ui.card.assistant.connect_switched(move |on| {
        let _ = switch.try_send(on);
    });
    let serving = glib::spawn_future_local(async move {
        if let Err(err) = bus::serve(sender, switched).await {
            eprintln!("island: {}: {err}", bus::NAME);
        }
    });
    let weak = Rc::downgrade(ui);
    let handling = glib::spawn_future_local(async move {
        while let Ok(request) = receiver.recv().await {
            let Some(ui) = weak.upgrade() else { break };
            handle(&ui, request);
        }
    });
    ui.tasks.borrow_mut().extend([serving, handling]);
}

/// What the pages say to the Island, and the drop on the Island that opens the first page that takes it. A page's event is
/// handled once the call that sent it has returned, so that a page may send one while it is being drawn.
fn wire_hooks(ui: &Rc<Ui>) {
    for (id, page) in &ui.card.pages {
        let (weak, id) = (Rc::downgrade(ui), *id);
        page.on_event(Rc::new(move |event| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                let Some(ui) = weak.upgrade() else { return };
                match event {
                    PageEvent::Changed => render(&ui),
                    PageEvent::Notice(text) => notice(&ui, id, &text),
                    PageEvent::Open => open_page(&ui, id),
                    PageEvent::Close => dispatch(&ui, Input::Escape),
                    PageEvent::Show(page) => open_page(&ui, page),
                    PageEvent::KeepAwake => keep_awake_tile(&ui),
                    PageEvent::Hold(on) => dispatch(&ui, Input::Hold(on)),
                    PageEvent::Dialog(on) => {
                        ui.dialog.set(on);
                        dispatch(&ui, Input::Dialog(on));
                    }
                }
            });
        }));
    }
    let drop = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
    drop.set_types(&[
        gdk::FileList::static_type(),
        gtk::gio::File::static_type(),
        String::static_type(),
    ]);
    drop.connect_drop({
        let ui = Rc::downgrade(ui);
        move |_, value, _, _| {
            let Some(ui) = ui.upgrade() else { return false };
            let Some((id, page)) = ui.card.pages.iter().find(|(_, page)| page.accepts_drop())
            else {
                return false;
            };
            let taken = page.drop_value(value);
            if taken {
                open_page(&ui, id);
            }
            taken
        }
    });
    ui.root.add_controller(drop);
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

/// Starts or stops the pulse. A stopped pulse leaves the dot bright, and no timer runs while nothing works.
fn set_pulse(ui: &Rc<Ui>, working: bool) {
    let change = ui.pulse.borrow_mut().set(working);
    let Some(change) = change else { return };
    let mut timer = ui.pulse_timer.borrow_mut();
    if let Some(id) = timer.take() {
        id.remove();
    }
    if change == pulse::Change::Start {
        let weak = Rc::downgrade(ui);
        *timer = Some(glib::timeout_add_local(pulse::STEP, move || {
            let Some(ui) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let dim = ui.pulse.borrow_mut().step();
            set_class(&ui.signs.agent, pulse::DIM, dim);
            glib::ControlFlow::Continue
        }));
    }
    set_class(&ui.signs.agent, pulse::DIM, ui.pulse.borrow().dim());
}

/// Lights the closed capsule's edge while the assistant listens, as strongly as the beat says.
fn light_edge(ui: &Ui) {
    let listening = {
        let core = ui.core.borrow();
        core.live(0).assistant == Some(live::Assistant::Listening)
            && core.island.view().mode == Mode::Rest
            && !core.island.quiet()
            && !ui.cover.get().covered()
            && ui.banners.borrow().view().is_none()
    };
    ui.root.set_light(if listening {
        light::glow(ui.signs.phase())
    } else {
        0.0
    });
}

/// Starts or stops the 4 Hz beat of the wave and of the assistant's light: a timer only while music plays or it talks.
fn set_beat(ui: &Rc<Ui>, needed: bool) {
    let mut timer = ui.beat_timer.borrow_mut();
    match pulse::transition(timer.is_some(), needed) {
        Some(pulse::Change::Start) => {
            let weak = Rc::downgrade(ui);
            *timer = Some(glib::timeout_add_local(live::BEAT, move || {
                let Some(ui) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                ui.signs.step();
                ui.card.assistant.step();
                light_edge(&ui);
                glib::ControlFlow::Continue
            }));
        }
        Some(pulse::Change::Stop) => {
            if let Some(id) = timer.take() {
                id.remove();
            }
        }
        None => {}
    }
}

fn set_label(label: &gtk::Label, text: &str) {
    if label.label() != text {
        label.set_label(text);
    }
}

fn render(ui: &Rc<Ui>) {
    // The pages that are built say whether they are there; the card follows.
    {
        let mut core = ui.core.borrow_mut();
        for (id, page) in &ui.card.pages {
            if *id != agents::PAGE && *id != music::PAGE {
                core.registry.set_available(id, page.available());
            }
        }
    }
    let core = ui.core.borrow();
    let view = core.island.view();
    // The grid is a view of the open card: a card that has closed opens on a page again.
    if view.mode != Mode::Expanded {
        ui.grid_open.set(false);
    }
    let keyboard = stage::keyboard_wanted(view.mode, ui.dialog.get());
    if ui.window.keyboard_mode() != keyboard {
        ui.window.set_keyboard_mode(keyboard);
    }
    sync_outside(ui, view.mode);
    for (class, mode) in [
        ("rest", Mode::Rest),
        ("strip", Mode::Strip),
        ("expanded", Mode::Expanded),
    ] {
        ui.root.set_class(class, view.mode == mode);
    }
    let now = Instant::now();
    // Out of sight while a full-screen window covers the screen, until the person asks for it at the top.
    let covered = {
        let mut cover = ui.cover.get();
        cover.settle(view.mode == Mode::Rest, ui.pointer_in.get());
        ui.cover.set(cover);
        cover.covered()
    };
    ui.root.set_covered(covered);
    // Banners wait while the card is open, the screen is covered or the launcher is open, and come when that ends. With
    // the list of notifications open none waits: each is in it.
    let quiet = core.island.quiet();
    let blocked = view.mode == Mode::Expanded || covered || quiet;
    let listed = view.mode == Mode::Expanded
        && shown_page(ui).is_some_and(|(id, _)| id == pages::notifications::PAGE);
    let changed = {
        let banners = ui.banners.borrow();
        (banners.blocked(), banners.listed()) != (blocked, listed)
    };
    if changed {
        let mut banners = ui.banners.borrow_mut();
        banners.set_listed(listed);
        banners.set_blocked(blocked, now);
        drop(banners);
        banner_schedule(ui);
    }
    let banner = ui.banners.borrow().view();
    ui.banner.show(banner.as_ref());
    // A banner that went keeps its padding until the notch has shrunk round it (see `connect_settled`).
    ui.root
        .set_class("banner", banner.is_some() || ui.banner.leaving());
    // Two pages may have a sign at once (a timer and a download).
    let page_signs: Vec<(&'static str, LiveSign)> = ui
        .card
        .pages
        .iter()
        .filter_map(|(id, page)| Some((*id, page.live()?)))
        .take(2)
        .collect();
    // Quiet, the capsule is the bare one the launcher's field grows from: no signs, and nothing that moves.
    let live = if quiet {
        Live::default()
    } else {
        core.live(page_signs.len())
    };
    for (at, (_, sign)) in page_signs.iter().enumerate() {
        ui.signs.set_page(at, sign);
    }
    // Buttons and lines are the strip's: the open card has its own controls, and a covered notch takes no click.
    let in_strip = view.mode == Mode::Strip && !covered;
    // At rest the notch says nothing in words, only with its signs.
    let strip = if view.mode == Mode::Rest {
        live::Strip::default()
    } else if banner.is_some() {
        // While a banner hangs under the head, the strip's own notice still shows there (it expires on its own clock and
        // would go unseen); the rest of the strip's words wait for the banner to leave.
        live::strip(Vec::new(), view.notice.as_deref(), false)
    } else {
        let lines = live.lines(|kind| say(&core, &page_signs, kind, in_strip, now));
        live::strip(lines, view.notice.as_deref(), ui.pointer_in.get())
    };
    cut(&ui.text, strip.middle);
    set_words(ui, &strip.words);
    ui.head_act.set(strip.act.filter(|_| in_strip));
    ui.strip_rows.show(if in_strip { &strip.rows } else { &[] });
    let acting = in_strip && (strip.act.is_some() || !strip.rows.is_empty());
    set_record_timer(ui, live.recording && in_strip);
    ui.root.set_class("live", live.wide());
    if let Some(assistant) = &core.assistant
        && let Some(state) = assistant.state
    {
        let compact = view.mode == Mode::Rest;
        ui.signs.set_assistant(state, &assistant.words, compact);
    }
    if view.mode == Mode::Rest {
        ui.signs.apply(&live.compact_slots(), true);
    } else {
        ui.signs.apply(&live.slots(), false);
    }
    if live.media {
        ui.signs.set_app(&core.media.desktop, &core.media.identity);
        ui.signs.set_track(&pages::music::heading(&core.media));
    }
    if view.mode == Mode::Expanded {
        // The body comes in a third of the way into the move, from nothing when the card was closed.
        if !ui.body.is_visible() {
            ui.body.set_visible(true);
            ui.body_fade.set(0.0);
        }
        let delay = if ui.body_fade.value() < 0.01 {
            motion::CONTENT_DELAY
        } else {
            Duration::ZERO
        };
        ui.body_fade.to(1.0, delay, shared::FAST);
        update_card(ui, &core);
        if let Some(widget) = ui.focus.take() {
            widget.grab_focus();
        }
    } else {
        // It fades out while the notch shrinks, and leaves the tree at the settle.
        ui.body_fade.to(0.0, Duration::ZERO, shared::FAST);
        if core.island.folded() {
            // Out of a dialog's way, not closed: the pages stay as they are (what is selected, a preview). The widget that
            // has the keyboard loses it when the body leaves the tree, so it is noted for the card's return.
            let mut focus = ui.focus.borrow_mut();
            if focus.is_none() {
                *focus = gtk::prelude::GtkWindowExt::focus(&ui.window);
            }
        } else {
            ui.focus.take();
            ui.page_shown.set(None);
            for (_, page) in &ui.card.pages {
                page.set_active(false);
            }
        }
    }
    let holding = core.keep.active();
    let face = view.mode == Mode::Expanded && face_shown(ui);
    // A card that is closing keeps what it showed while it fades.
    if view.mode == Mode::Expanded {
        ui.root.set_class("face", face);
        ui.card.header.set_visible(!face);
        let icons = shown_page(ui).is_none_or(|(_, page)| page.face_has_icons());
        ui.card.icons.set_visible(face && icons);
    }
    let head = head_shown(
        view.mode,
        live.wide(),
        &strip.words,
        face,
        view.notice.is_some(),
    );
    // The head comes back as a card with none closes: the body would drop by its height while it fades, so it goes at once.
    if head && !ui.head.is_visible() && view.mode != Mode::Expanded {
        ui.body_fade.set(0.0);
    }
    ui.head.set_visible(head);
    ui.body
        .set_margin_top(if head || face { 0 } else { BARE_TOP });
    // Only an agent at work pulses; the wave steps on the beat; a hold (or anything else) is still. Under a full-screen
    // window nothing moves: the notch is all but clear there, and each step would still be a frame.
    set_pulse(ui, live.agents && !covered);
    set_beat(ui, beat_needed(&live, view.mode, head, covered));
    // Let go of the core before the notch moves: with motion off it settles at once, inside `place`, and what runs at the
    // settle may render again (see `connect_settled`).
    drop(core);
    // Covered, the notch stays small and unseen, so that the strip at the top is all that listens.
    if covered {
        place(ui, Mode::Rest, false, false, live.wide(), false, false);
    } else {
        place(
            ui,
            view.mode,
            banner.is_some(),
            acting,
            live.wide(),
            face,
            quiet,
        );
    }
    light_edge(ui);
    if ui.hold_told.replace(Some(holding)) != Some(holding) {
        for (_, page) in &ui.card.pages {
            page.keep_awake_changed(holding);
        }
    }
    set_hold_timer(ui, state::hold_timer_needed(holding, view.mode));
}

/// The room over the open card's top row when there is no head above it: the row is not against the screen's edge.
const BARE_TOP: i32 = 10;

/// The pages behind the icons at the foot of an open face, before the one for all pages.
const FACE_PAGES: [&str; 5] = ["clipboard", "files", "captures", "scratchpad", "manor"];

/// Whether the wave's beat is wanted: only where the wave is drawn, which is in the head of the strip or of an open
/// page. The closed capsule has none. A talking assistant moves wherever it is drawn. Nothing does under a full-screen window.
fn beat_needed(live: &Live, mode: Mode, head: bool, covered: bool) -> bool {
    let wave = live.needs_beat() && mode != Mode::Rest && head;
    (wave || live.assistant_moves()) && !covered
}

/// Whether the head (the signs and one line) is there. The closed capsule is the head; the open card has it only with
/// something to show, else it is an empty row over the card. An open face says what is going on by itself, so it has the
/// head only for a notice.
fn head_shown(mode: Mode, live: bool, words: &str, face: bool, notice: bool) -> bool {
    if face {
        return notice;
    }
    mode != Mode::Expanded || live || !words.is_empty()
}

/// Whether the point is on a button, a greyed out one included: GTK gives such a button's click to what is under it.
fn on_a_button(root: &gtk::Widget, x: f64, y: f64) -> bool {
    let picked = root.pick(x, y, gtk::PickFlags::INSENSITIVE);
    std::iter::successors(picked, |widget| widget.parent())
        .take_while(|widget| widget != root)
        .any(|widget| widget.is::<gtk::Button>())
}

/// A click on the notch's own line: a closed Island opens on the page of the end that was clicked, an open one closes.
fn head_clicked(ui: &Rc<Ui>, x: f64) {
    let closed = ui.core.borrow().island.view().mode != Mode::Expanded;
    let right = x >= f64::from(ui.head.width()) / 2.0;
    match closed.then(|| side_page(ui, right)).flatten() {
        Some(id) => open_page(ui, id),
        None => dispatch(ui, Input::Click),
    }
}

/// The page behind the sign at the left or right end (see [`Live::page_at`]).
fn side_page(ui: &Ui, right: bool) -> Option<&'static str> {
    // The pages with a sign, as `render` takes them.
    let signs: Vec<&'static str> = ui
        .card
        .pages
        .iter()
        .filter(|(_, page)| page.live().is_some())
        .map(|(id, _)| *id)
        .take(2)
        .collect();
    let live = ui.core.borrow().live(signs.len());
    // The ring of an assistant that waits is at the left end alone: the rest of the capsule opens what it always did.
    if right && !live.wide() {
        return None;
    }
    live.page_at(right, |kind| match kind {
        Kind::Page => signs.first().copied(),
        Kind::OtherPage => signs.get(1).copied(),
        Kind::Media => Some(music::PAGE),
        Kind::Agents => Some(agents::PAGE),
        Kind::Assistant => Some(pages::assistant::PAGE),
        Kind::Recording | Kind::KeepAwake => None,
    })
}

/// Whether the page of the open card shows its open face (see `ModulePage::face`).
fn face_shown(ui: &Ui) -> bool {
    shown_page(ui).is_some_and(|(_, page)| page.face())
}

/// What a live thing says in the strip, and its action. A recording's time is said only in the strip (`timed`), where it
/// is kept up to date.
fn say(
    core: &Core,
    page_signs: &[(&'static str, LiveSign)],
    kind: Kind,
    timed: bool,
    now: Instant,
) -> Option<Say> {
    let page = |at: usize| {
        page_signs.get(at).map(|(id, sign)| Say {
            words: sign.text.clone(),
            act: (*id == pages::timer::PAGE)
                .then(pages::timer::strip_act)
                .flatten(),
        })
    };
    let plain = |words: Option<String>| words.map(|words| Say { words, act: None });
    match kind {
        Kind::Recording => Some(Say {
            words: if timed {
                pages::captures::recording_words()
            } else {
                "Recording".to_owned()
            },
            act: Some(Act::StopRecording),
        }),
        Kind::Page => page(0),
        Kind::OtherPage => page(1),
        Kind::Media => core.registry.glance(music::PAGE).map(|words| Say {
            words,
            act: (core.media.can_control && core.media.can_next).then_some(Act::Skip),
        }),
        Kind::Agents => plain(core.registry.glance(agents::PAGE)),
        Kind::KeepAwake => plain(
            core.keep
                .text(now)
                .map(|left| format!("Keeping awake · {left}")),
        ),
        Kind::Assistant => core.assistant.as_ref().map(|assistant| {
            let talking = assistant.state.is_some_and(live::Assistant::busy);
            let words = if talking && !assistant.words.is_empty() {
                &assistant.words
            } else {
                &assistant.name
            };
            Say {
                words: words.clone(),
                act: None,
            }
        }),
    }
}

/// The time of a recording changes each second in the strip: a timer then, and none otherwise.
fn set_record_timer(ui: &Rc<Ui>, needed: bool) {
    let mut timer = ui.record_timer.borrow_mut();
    match pulse::transition(timer.is_some(), needed) {
        Some(pulse::Change::Start) => {
            let weak = Rc::downgrade(ui);
            *timer = Some(glib::timeout_add_local(Duration::from_secs(1), move || {
                let Some(ui) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                render(&ui);
                glib::ControlFlow::Continue
            }));
        }
        Some(pulse::Change::Stop) => {
            if let Some(id) = timer.take() {
                id.remove();
            }
        }
        None => {}
    }
}

/// Puts the surface that catches a click outside over the screen while a card is open, and takes it away when it has closed.
fn sync_outside(ui: &Rc<Ui>, mode: Mode) {
    let mut outside = ui.outside.borrow_mut();
    match (
        stage::outside_wanted(mode, ui.dialog.get()),
        outside.is_some(),
    ) {
        (true, false) => {
            let weak = Rc::downgrade(ui);
            let (width, rects) = ui.root.taking();
            // On the Island's screen, not the one that has the keyboard.
            // The one it was moved to; before any move, the one the compositor put it on.
            let monitor = ui.window.monitor().or_else(|| {
                let surface = ui.window.surface()?;
                surface.display().monitor_at_surface(&surface)
            });
            *outside = Some(outside::Catcher::new(
                move || {
                    let weak = weak.clone();
                    // Not from inside the click: the surface is taken away when the card closes.
                    outside::later(move || {
                        if let Some(ui) = weak.upgrade() {
                            dispatch(&ui, Input::Outside);
                        }
                    });
                },
                width,
                rects,
                monitor.as_ref(),
            ));
        }
        (false, true) => {
            outside.take();
        }
        _ => {}
    }
}

/// The minutes left in a hold change under a card that is open or a strip that shows them, and nothing else does: a timer
/// of 30 s then, and none otherwise.
fn set_hold_timer(ui: &Rc<Ui>, needed: bool) {
    let mut timer = ui.hold_timer.borrow_mut();
    match pulse::transition(timer.is_some(), needed) {
        Some(pulse::Change::Start) => {
            let weak = Rc::downgrade(ui);
            *timer = Some(glib::timeout_add_seconds_local(30, move || {
                let Some(ui) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                render(&ui);
                glib::ControlFlow::Continue
            }));
        }
        Some(pulse::Change::Stop) => {
            if let Some(id) = timer.take() {
                id.remove();
            }
        }
        None => {}
    }
}

/// Lays out and draws the body, each page and the grid once at the card's width, one after the other and all inside this
/// call, so no frame sees them: their styles, text layouts and icons are ready for the first open and for a page's first
/// show, and the renderer has built what it needs to draw them (the first draw of a card was the 190 ms frame of the first
/// open). A hidden widget measures as nothing, so each is shown for its measure and hidden again; the drawing goes to a
/// texture that is thrown away, never to the window.
fn warm(ui: &Rc<Ui>) {
    if ui.warmed.replace(true) || ui.body.is_visible() || ui.root.running() {
        return;
    }
    let width = motion::CARD_WIDTH as i32;
    let renderer = ui.window.native().and_then(|native| native.renderer());
    ui.body.set_visible(true);
    // Half clear, as it is while it fades in: drawing that is a pass of its own for the renderer.
    ui.body.set_opacity(0.5);
    let pages = ui.card.pages.iter().map(|(_, page)| page.widget());
    for widget in pages.chain([ui.card.grid.widget.clone().upcast::<gtk::Widget>()]) {
        let was = widget.is_visible();
        widget.set_visible(true);
        let height = card_natural(ui, width);
        if let Some(renderer) = &renderer {
            draw_once(renderer, &ui.body, width, height);
        }
        widget.set_visible(was);
    }
    ui.body.set_opacity(1.0);
    ui.body.set_visible(false);
}

/// Draws `widget` at `width` by `height` to a texture nobody sees.
fn draw_once(renderer: &gtk::gsk::Renderer, widget: &gtk::Box, width: i32, height: i32) {
    let Some(parent) = widget.parent() else {
        return;
    };
    widget.size_allocate(&gtk::Allocation::new(0, 0, width, height), -1);
    let snapshot = gtk::Snapshot::new();
    parent.snapshot_child(widget, &snapshot);
    if let Some(node) = snapshot.to_node() {
        let viewport = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
        let _ = renderer.render_texture(&node, Some(&viewport));
    }
}

/// How tall the head and the open card are at `width`, as laid out now.
fn card_natural(ui: &Ui, width: i32) -> i32 {
    let content = ui.body.parent().expect("the body is in the content");
    content.measure(gtk::Orientation::Vertical, width).1
}

/// The card has settled on a page: the next time it opens there it starts at this height (see `Ui::heights`).
fn remember_height(ui: &Ui) {
    let Some(id) = ui.page_shown.get() else {
        return;
    };
    // The face's height says nothing of the page's.
    if face_shown(ui) {
        return;
    }
    let height = card_natural(ui, motion::CARD_WIDTH as i32);
    let mut heights = ui.heights.borrow_mut();
    match heights.iter_mut().find(|(h, _)| *h == id) {
        Some(known) => known.1 = height,
        None => heights.push((id, height)),
    }
}

/// Says `words` in the strip. A change fades the old words out and the new in (over `FAST` between them); a change of the
/// digits alone (a countdown) is made at once.
fn set_words(ui: &Rc<Ui>, words: &str) {
    if *ui.words.borrow() == words {
        return;
    }
    let digits_only = |a: &str, b: &str| {
        !a.is_empty()
            && a.chars()
                .filter(|c| !c.is_ascii_digit())
                .eq(b.chars().filter(|c| !c.is_ascii_digit()))
    };
    let before = std::mem::replace(&mut *ui.words.borrow_mut(), words.to_owned());
    if !autark_common::motion::enabled()
        || digits_only(&before, words)
        || ui.text.label().is_empty()
    {
        // Nothing to fade out: the words are there, and come in over `FAST` if they are new.
        let appearing = ui.text.label().is_empty() && !words.is_empty();
        ui.text_fade.set(if appearing { 0.0 } else { 1.0 });
        set_label(&ui.text, words);
        if appearing {
            ui.text_fade.to(1.0, Duration::ZERO, shared::FAST);
        }
        return;
    }
    let weak = Rc::downgrade(ui);
    let half = shared::FAST / 2;
    ui.text_fade.to_then(0.0, Duration::ZERO, half, move || {
        let Some(ui) = weak.upgrade() else { return };
        let words = ui.words.borrow().clone();
        set_label(&ui.text, &words);
        ui.text_fade.to(1.0, Duration::ZERO, half);
    });
}

/// The padding of the notch's content while it shows a banner (island.css: `.island-stage.banner .island-content`).
const BANNER_PAD: i32 = 14;
/// The strip's padding at each side (island.css: `.island-stage.strip .island-content`); the notch at rest has less.
const STRIP_PAD: i32 = 12;
/// The strip's width while it has a button or lines under it: words and a button do not fit in [`motion::STRIP_WIDTH`].
const ACTING_WIDTH: f64 = 380.0;

/// Sends the stage to the size of `mode`, with the satellites out for the open card. The first call only places it.
/// `live`: something is going on, so the closed capsule is not the small one; `face`: the open card shows a page's face;
/// `at_once`: with no move, so that nothing shrinks in sight of the launcher.
fn place(ui: &Ui, mode: Mode, banner: bool, acting: bool, live: bool, face: bool, at_once: bool) {
    let (lead, trail) = ui.signs.widths();
    let width = if banner {
        banner::WIDTH
    } else if face {
        motion::FACE_WIDTH
    } else if mode == Mode::Rest {
        if live {
            motion::compact_width(lead, trail)
        } else {
            motion::REST_WIDTH
        }
    } else {
        let usual = if acting {
            ACTING_WIDTH
        } else {
            motion::width_of(mode)
        };
        // Never narrower than the signs: the head's two gaps and the content's padding go with them.
        usual.max(f64::from(
            lead + trail + 2 * ui.head.spacing() + 2 * STRIP_PAD,
        ))
    };
    let height = if mode == Mode::Expanded {
        // The card at the width it opens to (the padding is the content's own).
        let natural = card_natural(ui, width as i32);
        // A face has a height of its own, so it does not open at the one the whole page had.
        let floor = if face { 0 } else { ui.floor.get() };
        f64::from(natural.max(floor))
    } else {
        let (_, natural, _, _) = ui.head.measure(gtk::Orientation::Vertical, -1);
        // The strip's lines and a banner hang under the head, at the width they take (the padding is the content's own).
        let lines = ui
            .strip_rows
            .root
            .measure(gtk::Orientation::Vertical, width as i32 - 2 * STRIP_PAD)
            .1;
        let under = if banner {
            let inner = width as i32 - 2 * BANNER_PAD;
            ui.banner.root.measure(gtk::Orientation::Vertical, inner).1 + BANNER_PAD
        } else {
            0
        };
        f64::from(natural + lines + under)
    };
    let size = motion::Size::new(width, height);
    let out = mode == Mode::Expanded;
    let moved = ui.root.target() != size || ui.root.satellites_out() != out;
    if !ui.placed.replace(true) {
        ui.root.jump(size);
    } else if at_once && (moved || ui.root.running()) {
        ui.root.snap(size, out);
    } else if moved {
        ui.root.go(size, out);
    }
}

/// The card's widgets, empty. What they say is set by [`update_card`], and what the buttons do by [`wire_card`].
fn build_card(
    buttons: &[Quick],
    keep_program: bool,
    agents_height: i32,
) -> (gtk::Box, Card, Vec<gtk::Widget>) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    // The top row: back (in the grid), the title, the grid's search and what a page puts there.
    let back = gtk::Button::from_icon_name("lucide-chevron-left-symbolic");
    back.set_tooltip_text(Some("Back"));
    speak::name(&back, "Back to the page before");
    back.add_css_class("island-step");
    let title = gtk::Label::builder().hexpand(true).xalign(0.0).build();
    title.add_css_class("island-title");
    let grid = Grid::new();
    header.append(&back);
    header.append(&title);
    header.append(&grid.search);
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let music = Rc::new(pages::Music::new(crate::mpris::hub()));
    let mut pages: Vec<(&'static str, Rc<dyn ModulePage>)> = vec![
        (music::PAGE, music.clone()),
        (agents::PAGE, Rc::new(pages::Agents::new(agents_height))),
    ];
    pages.extend(pages::built());
    let assistant = pages::assistant::Page::new();
    pages.push((pages::assistant::PAGE, assistant.clone()));
    let mut extras = Vec::new();
    for (id, page) in &pages {
        if let Some(extra) = page.title_extra() {
            extra.set_visible(false);
            header.append(&extra);
            extras.push((*id, extra));
        }
    }
    body.append(&header);
    body.append(&lines);
    for (_, page) in &pages {
        let widget = page.widget();
        widget.set_visible(false);
        body.append(&widget);
    }
    grid.widget.set_visible(false);
    body.append(&grid.widget);

    // The icons at the foot of an open face: the first at the left end, the rest spread to the right one.
    let icons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    icons.set_margin_start(4);
    icons.set_margin_end(4);
    icons.set_margin_top(4);
    icons.set_visible(false);
    let page_icons: Vec<(&'static str, gtk::Button)> = FACE_PAGES
        .into_iter()
        .filter_map(registry::module)
        .map(|module| (module.id, page_icon(module.icon, module.title)))
        .collect();
    let all_pages = page_icon("lucide-layout-grid-symbolic", "All modules");
    let row = page_icons.iter().map(|(_, button)| button);
    for (at, button) in row.chain([&all_pages]).enumerate() {
        button.set_hexpand(at > 0);
        button.set_halign(if at > 0 {
            gtk::Align::End
        } else {
            gtk::Align::Start
        });
        icons.append(button);
    }
    body.append(&icons);

    // The satellites float beside the card as round buttons (see [`stage`]): an icon, and the name as a tooltip.
    let mut quicks = Vec::new();
    let mut satellites = Vec::new();
    for quick in buttons {
        let button = gtk::Button::from_icon_name(quick.icon);
        button.add_css_class("island-satellite");
        button.add_css_class(&format!("island-quick-{}", quick.id));
        button.set_tooltip_text(Some(quick.label));
        speak::name(&button, quick.label);
        button.set_size_request(stage::SATELLITE, stage::SATELLITE);
        quicks.push((quick.action, button.clone()));
        satellites.push(button.upcast::<gtk::Widget>());
    }

    let mut choices = Vec::new();
    let mut menu = None;
    if keep_program {
        let popover = gtk::Popover::new();
        popover.add_css_class("island-menu");
        popover.set_has_arrow(false);
        // Under the card, at its right: it opens from a tile of a page, and the card has no button of its own for it.
        popover.set_position(gtk::PositionType::Bottom);
        popover.set_parent(&body);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        for seconds in quick::CHOICES {
            let button = gtk::Button::with_label(&hold_text(seconds));
            speak::name(&button, &hold_name(seconds));
            button.add_css_class("island-choice");
            list.append(&button);
            choices.push((seconds, button));
        }
        popover.set_child(Some(&list));
        menu = Some(popover);
    }
    let card = Card {
        header,
        icons,
        page_icons,
        all_pages,
        title,
        back,
        extras,
        lines,
        pages,
        music,
        assistant,
        grid,
        shown: RefCell::default(),
        quicks,
        choices,
        menu,
    };
    (body, card, satellites)
}

/// An icon at the foot of an open face, with the page's own name on hover and to a screen reader.
fn page_icon(icon: &str, name: &str) -> gtk::Button {
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(16);
    let button = gtk::Button::builder().child(&image).build();
    button.add_css_class("island-page-icon");
    pages::name_button(&button, name);
    button
}

/// `30 min`, `1 h`, `2 h`.
fn hold_text(seconds: u64) -> String {
    if seconds < 3600 {
        format!("{} min", seconds / 60)
    } else {
        format!("{} h", seconds / 3600)
    }
}

/// A hold's length as it is spoken.
fn hold_name(seconds: u64) -> String {
    let (count, unit) = if seconds < 3600 {
        (seconds / 60, "minute")
    } else {
        (seconds / 3600, "hour")
    };
    let s = if count == 1 { "" } else { "s" };
    format!("Keep awake for {count} {unit}{s}")
}

/// Connects the card's buttons, once.
fn wire_card(ui: &Rc<Ui>) {
    // A click on the title closes the card, as one on the head does: the head is not there with nothing live.
    let close = gtk::GestureClick::new();
    close.connect_released({
        let ui = Rc::downgrade(ui);
        move |_, _, _, _| {
            if let Some(ui) = ui.upgrade() {
                dispatch(&ui, Input::Click);
            }
        }
    });
    ui.card.title.add_controller(close);
    ui.card.back.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                leave_grid(&ui);
            }
        }
    });
    ui.card.grid.set_on_open({
        let ui = Rc::downgrade(ui);
        move |id| {
            if let Some(ui) = ui.upgrade() {
                open_page(&ui, id);
            }
        }
    });
    for (id, button) in &ui.card.page_icons {
        let (ui, id) = (Rc::downgrade(ui), *id);
        button.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                open_page(&ui, id);
                // The icon went with the face.
                if let Some((_, page)) = shown_page(&ui) {
                    pages::hand_keys_to(&page.widget());
                }
            }
        });
    }
    ui.card.all_pages.connect_clicked({
        let ui = Rc::downgrade(ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                show_grid(&ui);
            }
        }
    });
    for (action, button) in &ui.card.quicks {
        let (ui, action) = (Rc::downgrade(ui), *action);
        button.connect_clicked(move |_| {
            let Some(ui) = ui.upgrade() else { return };
            match action {
                Action::Grid => show_grid(&ui),
                Action::Page(id) => open_page(&ui, id),
                Action::Settings => {
                    dispatch(&ui, Input::Escape);
                    pages::tiles::run_after_hide(&None, quick::SETTINGS);
                }
            }
        });
    }
    if let Some(menu) = ui.card.menu.clone() {
        // The menu is a surface of its own, so the pointer leaves the card's while it is over the menu: that is not the
        // pointer leaving the Island.
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter({
            let ui = Rc::downgrade(ui);
            move |_, _, _| {
                if let Some(ui) = ui.upgrade() {
                    dispatch(&ui, Input::Enter);
                }
            }
        });
        menu.add_controller(motion);
        menu.connect_closed({
            let ui = Rc::downgrade(ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    dispatch(&ui, Input::Leave);
                }
            }
        });
    }
    for (seconds, button) in &ui.card.choices {
        let (ui, seconds) = (Rc::downgrade(ui), *seconds);
        button.connect_clicked(move |_| {
            let Some(ui) = ui.upgrade() else { return };
            if let Some(menu) = &ui.card.menu {
                menu.popdown();
            }
            start_keep_awake(&ui, seconds);
        });
    }
}

/// Brings the open card up to date: the top row, the page that shows (or the grid) and the length that is running.
fn update_card(ui: &Rc<Ui>, core: &Core) {
    let card = &ui.card;
    let grid = ui.grid_open.get();
    let selected = core.registry.selected();
    let shown = if grid { None } else { selected.map(|p| p.id) };
    card.back.set_visible(grid);
    card.title.set_visible(!grid);
    card.grid.search.set_visible(grid);
    set_label(&card.title, selected.map_or("Nothing to show", |p| p.title));
    // A page that comes up in an open card fades in (a card that is opening fades its whole body, see `render`), and the card
    // opens at the height this page last settled at.
    let changed = ui.page_shown.replace(shown) != shown;
    if changed {
        let floor = shown.map_or(0, |id| {
            ui.heights
                .borrow()
                .iter()
                .find(|(h, _)| *h == id)
                .map_or(0, |(_, h)| *h)
        });
        ui.floor.set(floor);
    }
    for (i, (id, page)) in card.pages.iter().enumerate() {
        let on = shown == Some(*id);
        let widget = page.widget();
        if widget.is_visible() != on {
            widget.set_visible(on);
            if on && changed && ui.body_fade.value() >= 1.0 {
                ui.page_fades[i].set(0.0);
                ui.page_fades[i].to(1.0, Duration::ZERO, shared::FAST);
            } else {
                ui.page_fades[i].set(1.0);
            }
        }
        page.set_active(on);
        for (extra_for, extra) in &card.extras {
            if extra_for == id && extra.is_visible() != on {
                extra.set_visible(on);
            }
        }
    }
    if grid {
        let there: Vec<&str> = core.registry.available().iter().map(|p| p.id).collect();
        let tiles = registry::MODULES
            .iter()
            .filter(|m| there.contains(&m.id))
            .collect();
        card.grid.set_tiles(tiles, core.registry.came_from());
    }
    card.grid.widget.set_visible(grid);
    let there = core.registry.available();
    for (id, button) in &card.page_icons {
        button.set_visible(there.iter().any(|page| page.id == *id));
    }
    let lines = if selected.is_none() && !grid {
        vec!["Nothing to show yet.".to_owned()]
    } else {
        Vec::new()
    };
    card.lines.set_visible(!lines.is_empty());
    if *card.shown.borrow() != lines {
        while let Some(child) = card.lines.first_child() {
            card.lines.remove(&child);
        }
        for line in &lines {
            let label = gtk::Label::builder()
                .label(line)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            label.add_css_class("island-caption");
            card.lines.append(&label);
        }
        *card.shown.borrow_mut() = lines;
    }
    for (seconds, button) in &card.choices {
        set_class(button, "on", core.keep.seconds() == Some(*seconds));
    }
}

fn watch_agents(ui: &Rc<Ui>) {
    let (sender, receiver) = async_channel::unbounded();
    let watching = glib::spawn_future_local(async move {
        if let Err(err) = agents::watch(sender).await {
            eprintln!("island: agents: {err}");
        }
    });
    let weak = Rc::downgrade(ui);
    let handling = glib::spawn_future_local(async move {
        while let Ok(event) = receiver.recv().await {
            let Some(ui) = weak.upgrade() else { break };
            match event {
                agents::Event::Service(up) => {
                    let mut core = ui.core.borrow_mut();
                    core.registry.set_available(agents::PAGE, up);
                    core.agents.available = up;
                    if !up {
                        core.agents = agents::Model::default();
                        core.registry.set_glance(agents::PAGE, None);
                    }
                    drop(core);
                    render(&ui);
                }
                agents::Event::State { working, rows } => {
                    let started = {
                        let mut core = ui.core.borrow_mut();
                        // A reading that comes after the service went is stale.
                        if !core.agents.available {
                            continue;
                        }
                        let before = core.agents.working;
                        core.agents.working = working;
                        core.agents.rows = rows;
                        let glance = core.agents.glance();
                        core.registry.set_glance(agents::PAGE, glance);
                        working > before
                    };
                    // An agent starting work is worth a short look; the rest is the dot.
                    dispatch(
                        &ui,
                        if started {
                            Input::Peek(Duration::from_secs(3))
                        } else {
                            Input::Tick
                        },
                    );
                }
                agents::Event::Finished {
                    agent,
                    model,
                    duration_ms,
                    output_tokens,
                } => {
                    let pulse = agents::finished(&agent, &model, duration_ms, output_tokens);
                    dispatch(&ui, Input::Notice(pulse));
                }
            }
        }
    });
    ui.tasks.borrow_mut().extend([watching, handling]);
}

/// Keeps the music page in step with the players on the bus: it is there while one is (or, to start one, while an app is
/// set for music), and the strip says the track while it plays.
fn watch_music(ui: &Rc<Ui>) {
    let weak = Rc::downgrade(ui);
    crate::mpris::hub()
        .summary()
        .watch(&ui.root, move |_, summary| {
            let Some(ui) = weak.upgrade() else { return };
            {
                let mut core = ui.core.borrow_mut();
                // Without a player the page is still there when an app is set for music, with a button that starts it: it
                // sits last, so that it is not what the card opens on.
                let launchable = !summary.present && pages::music::player_app().is_some();
                core.registry
                    .set_available(music::PAGE, summary.present || launchable);
                core.registry
                    .set_priority(music::PAGE, if summary.present { 5 } else { -1 });
                core.registry.set_glance(music::PAGE, summary.glance());
                core.media = summary.clone();
            }
            ui.card.music.page().show(summary);
            dispatch(&ui, Input::Tick);
        });
}

/// Keeps the notch's sign for a recording, and its cover for a full-screen window, in step with the bar's own sources.
fn watch_flags(ui: &Rc<Ui>, recording: &Shared<bool>, fullscreen: &Shared<bool>) {
    let weak = Rc::downgrade(ui);
    fullscreen.watch(&ui.root, {
        let weak = weak.clone();
        move |_, on| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cover = ui.cover.get();
            cover.set_fullscreen(*on);
            if ui.cover.replace(cover) != cover {
                render(&ui);
            }
        }
    });
    recording.watch(&ui.root, move |_, on| {
        let Some(ui) = weak.upgrade() else { return };
        // The first call is made while the window is still being built; the value is already in the core.
        if std::mem::replace(&mut ui.core.borrow_mut().recording, *on) != *on {
            render(&ui);
        }
    });
}

fn start_keep_awake(ui: &Rc<Ui>, seconds: u64) {
    let program = ui.core.borrow().keep_program.clone();
    let Some(program) = program else { return };
    stop_keep_awake(ui);
    let mut core = ui.core.borrow_mut();
    let command = core.keep.start(seconds, Instant::now());
    let spawned = Command::new(&program)
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let message = match spawned {
        Ok(mut child) => {
            let pid = child.id();
            core.keep_pid = Some(pid);
            // A thread of its own waits for the program, so that it is reaped the moment it ends and the island hears of
            // it: when the hold runs out, or when something else stops it.
            let (sender, receiver) = async_channel::bounded::<()>(1);
            std::thread::spawn(move || {
                let _ = child.wait();
                let _ = sender.send_blocking(());
            });
            let weak = Rc::downgrade(ui);
            glib::spawn_future_local(async move {
                if receiver.recv().await.is_err() {
                    return;
                }
                let Some(ui) = weak.upgrade() else { return };
                let ended = {
                    let mut core = ui.core.borrow_mut();
                    // Not the one that was stopped on purpose, nor one replaced by a later hold.
                    let mine = core.keep_pid == Some(pid);
                    if mine {
                        core.keep_pid = None;
                        core.keep.stop();
                    }
                    mine
                };
                if ended {
                    notice(&ui, "keep-awake", "Keep awake ended");
                }
            });
            format!("Keeping awake for {}", hold_text(seconds))
        }
        Err(err) => {
            eprintln!("island: {}: {err}", quick::KEEP_AWAKE);
            core.keep.stop();
            "Keep awake could not start".to_owned()
        }
    };
    drop(core);
    notice(ui, "keep-awake", &message);
}

/// The Keep awake tile of a page: while a hold runs it ends it, and otherwise it opens the menu of lengths.
fn keep_awake_tile(ui: &Rc<Ui>) {
    if ui.core.borrow().keep.active() {
        stop_keep_awake(ui);
        notice(ui, "keep-awake", "Keep awake off");
    } else if let Some(menu) = &ui.card.menu {
        // Under the card's left corner, where the tile is, and not under its middle: that is where the music satellite
        // floats.
        let under = ui.body.height().max(1) - 1;
        menu.set_pointing_to(Some(&gdk::Rectangle::new(0, under, 90, 1)));
        menu.popup();
    }
}

/// Ends the program holding the machine awake, with SIGTERM so that it lets go of its inhibitor itself. The thread that
/// waits for it reaps it. Forgetting the pid first is what tells that thread's report from a hold that ran out.
fn stop_keep_awake(ui: &Rc<Ui>) {
    let pid = {
        let mut core = ui.core.borrow_mut();
        core.keep.stop();
        core.keep_pid.take()
    };
    if let Some(pid) = pid {
        quick::terminate(pid);
    }
}

/// The card as it is built, with every module in the grid: what the screen-reader name test walks.
#[cfg(test)]
pub(crate) fn sample_card() -> gtk::Widget {
    let (body, card, satellites) = build_card(&quick::buttons(), true, 400);
    let pages: std::collections::HashSet<&str> = card.pages.iter().map(|(id, _)| *id).collect();
    card.grid.set_tiles(
        pages.iter().filter_map(|id| registry::module(id)).collect(),
        None,
    );
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&body);
    for satellite in &satellites {
        root.append(satellite);
    }
    root.upcast()
}

/// The strip's buttons, one for each thing they do, and a banner with an action.
#[cfg(test)]
pub(crate) fn sample_strip() -> gtk::Widget {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for act in [
        Act::PauseTimer,
        Act::ResumeTimer,
        Act::StopStopwatch,
        Act::StopRecording,
        Act::Skip,
    ] {
        let button = ActButton::new();
        button.set(Some(act));
        root.append(&button.button);
    }
    root.append(&banner::sample());
    root.upcast()
}

#[cfg(test)]
mod tests {
    use crate::frost::rules;

    const CSS: &str = include_str!("island.css");

    /// The rules about the pill itself (`.island-pill`, `.island-pill.rest`, `.island-pill.frost.expanded`...), not about
    /// what is inside it.
    fn pill_rules() -> Vec<(String, String)> {
        rules(CSS)
            .into_iter()
            .filter(|(selector, _)| {
                selector.split(',').any(|s| {
                    let s = s.trim();
                    s.starts_with(".island-pill") && !s.contains(' ')
                })
            })
            .collect()
    }

    #[test]
    fn the_pill_is_pure_black_and_opaque_in_every_state_and_look() {
        let pill = pill_rules();
        let base = pill
            .iter()
            .find(|(selector, _)| selector == ".island-pill")
            .expect("the pill rule");
        assert!(
            base.1.contains("background-color: #000000;"),
            "the pill is #000000: {}",
            base.1
        );
        for (selector, body) in &pill {
            for glass in [
                "opacity", "alpha(", "rgba(", "@", "blur", "backdrop", "gradient", "image",
            ] {
                assert!(
                    !body.contains(glass),
                    "`{selector}` has `{glass}`: the pill is solid black, nothing shows through or tints it"
                );
            }
            if let Some(background) = body.split("background").nth(1) {
                assert!(
                    background
                        .trim_start_matches("-color")
                        .trim_start()
                        .starts_with(": #000000;"),
                    "`{selector}` paints the pill with something but #000000: {body}"
                );
            }
        }
    }

    #[test]
    fn the_open_card_has_no_empty_head_over_it() {
        use super::{Mode, head_shown};
        assert!(!head_shown(Mode::Expanded, false, "", false, false));
        assert!(head_shown(Mode::Expanded, true, "", false, false), "a sign");
        assert!(
            head_shown(Mode::Expanded, false, "Keep awake off", false, false),
            "words"
        );
        // Closed, the head is the notch itself, with or without anything on it.
        assert!(head_shown(Mode::Rest, false, "", false, false));
        assert!(head_shown(Mode::Strip, false, "", false, false));
    }

    #[test]
    fn an_open_face_has_no_head_but_for_a_notice() {
        use super::{Mode, head_shown};
        assert!(!head_shown(Mode::Expanded, true, "A song", true, false));
        assert!(head_shown(
            Mode::Expanded,
            true,
            "Keep awake off",
            true,
            true
        ));
    }

    #[test]
    fn the_icons_under_an_open_face_open_these_pages() {
        assert_eq!(
            super::FACE_PAGES,
            ["clipboard", "files", "captures", "scratchpad", "manor"]
        );
        for id in super::FACE_PAGES {
            assert!(super::registry::module(id).is_some(), "{id}");
        }
    }

    #[test]
    fn the_wave_beats_only_where_it_is_drawn() {
        use super::{Live, Mode, beat_needed};
        let song = Live {
            media: true,
            ..Live::default()
        };
        assert!(beat_needed(&song, Mode::Strip, true, false));
        assert!(beat_needed(&song, Mode::Expanded, true, false));
        assert!(
            !beat_needed(&song, Mode::Rest, true, false),
            "the closed capsule has no wave"
        );
        assert!(!beat_needed(&song, Mode::Expanded, false, false), "no head");
        assert!(!beat_needed(&song, Mode::Strip, true, true), "covered");
        assert!(!beat_needed(&Live::default(), Mode::Strip, true, false));
    }

    #[test]
    fn what_is_on_the_pill_is_white_so_light_mode_reads_too() {
        let base = rules(CSS)
            .into_iter()
            .find(|(selector, _)| selector == ".island-stage")
            .unwrap();
        assert!(base.1.contains("color: #ffffff;"), "{}", base.1);
        // Nothing inside borrows the theme's text colour, which is dark in a light theme.
        for (selector, body) in rules(CSS) {
            assert!(
                !body.contains("@text"),
                "`{selector}` uses the theme's text colour on black"
            );
        }
    }

    /// The `min-height` of the rule `selector`, in px.
    fn height_of(selector: &str) -> i32 {
        let (_, body) = rules(CSS)
            .into_iter()
            .find(|(s, _)| s == selector)
            .unwrap_or_else(|| panic!("no rule `{selector}`"));
        let after = body.split("min-height:").nth(1).expect("a min-height");
        after
            .trim()
            .split("px")
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("`{selector}`: {body}"))
    }

    #[test]
    fn the_island_is_a_capsule_the_stage_rounds_and_24_px_high_closed_in_both_looks() {
        let base = pill_rules()
            .into_iter()
            .find(|(selector, _)| selector == ".island-pill")
            .unwrap();
        // The stage rounds all four corners, by how tall the capsule is (see `stage::corner_radius`).
        for part in ["border-radius: 0;", "border: none;", "box-shadow: none;"] {
            assert!(base.1.contains(part), "{}", base.1);
        }
        assert_eq!(height_of(".island-head"), super::stage::HEIGHT);
        for (selector, body) in rules(CSS) {
            if selector.contains(".island-head") && selector != ".island-head" {
                assert!(!body.contains("min-height"), "`{selector}`: {body}");
            }
        }
        for (selector, body) in pill_rules() {
            if selector != ".island-pill" {
                assert!(
                    !body.contains("border-radius"),
                    "`{selector}` sets a radius, which would jump at a move's start: the stage draws the corners"
                );
            }
            assert!(
                !body.contains("margin"),
                "`{selector}` has a margin: the stage places the capsule"
            );
        }
    }

    #[test]
    fn the_agents_dot_is_the_islands_accent_which_reads_on_black() {
        let css = include_str!("island.css");
        let rule = css
            .split(".island-dot {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the dot's rule");
        assert!(rule.contains("background-color: @island_accent;"), "{rule}");
    }

    /// Needs a Wayland display (run it inside tests/look/session.sh).
    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_greyed_out_button_still_counts_as_a_button() {
        use gtk::prelude::*;
        gtk::init().expect("a display");
        let button = gtk::Button::with_label("Next");
        button.set_sensitive(false);
        button.set_halign(gtk::Align::Start);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.append(&button);
        row.set_size_request(300, 60);
        let window = gtk::Window::new();
        window.set_child(Some(&row));
        window.present();
        let context = gtk::glib::MainContext::default();
        for _ in 0..200 {
            context.iteration(false);
            if row.width() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let at = button.compute_bounds(&row).expect("laid out");
        let x = f64::from(at.x() + at.width() / 2.0);
        let y = f64::from(at.y() + at.height() / 2.0);
        assert!(super::on_a_button(row.upcast_ref(), x, y), "greyed out");
        assert!(
            !super::on_a_button(row.upcast_ref(), 290.0, y),
            "the row beside it"
        );
    }

    #[test]
    fn the_caret_and_the_focus_rings_are_the_islands_accent() {
        let sheets = [
            CSS,
            include_str!("pages/timer.css"),
            include_str!("pages/scratchpad.css"),
            include_str!("pages/manor.css"),
        ];
        let mut rings = 0;
        for (selector, body) in sheets.into_iter().flat_map(rules) {
            if selector.contains(":focus") || selector.contains(".hot") {
                // A rule that only takes the toolkit's outline off draws no ring.
                if ["box-shadow", "outline:", "outline-color"]
                    .iter()
                    .any(|part| body.contains(part))
                    && !body.trim().eq("outline: none;")
                {
                    rings += 1;
                    assert!(body.contains("@island_accent"), "`{selector}`: {body}");
                }
            }
        }
        assert!(rings >= 6, "{rings} rings");
        assert!(
            rules(CSS)
                .iter()
                .any(|(_, body)| body.contains("caret-color: @island_accent;")),
            "the caret"
        );
    }

    #[test]
    fn the_satellites_are_round_and_pure_black_with_white_icons() {
        let satellite = rules(CSS)
            .into_iter()
            .find(|(selector, _)| selector == ".island-stage button.island-satellite")
            .expect("the satellite rule");
        let body = &satellite.1;
        assert!(body.contains("background-color: #000000;"), "{body}");
        assert!(body.contains("color: #ffffff;"), "{body}");
        assert!(body.contains("background-image: none;"), "{body}");
        // Round: the radius is half the side the stage lays them out at.
        let side = super::stage::SATELLITE;
        assert!(body.contains(&format!("min-width: {side}px;")), "{body}");
        assert!(body.contains(&format!("min-height: {side}px;")), "{body}");
        assert!(
            body.contains(&format!("border-radius: {}px;", side / 2)),
            "{body}"
        );
        for (selector, body) in rules(CSS) {
            if selector.contains("island-satellite") {
                for tint in ["alpha(", "opacity", "gradient", "image: url"] {
                    assert!(!body.contains(tint), "`{selector}` has `{tint}`");
                }
                if let Some(fill) = body.split("background-color:").nth(1) {
                    assert!(
                        fill.trim_start().starts_with("#000000;"),
                        "`{selector}`: {body}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_notchs_width_is_not_in_css_where_a_transition_would_resize_the_window() {
        for (selector, body) in pill_rules() {
            assert!(
                !body.contains("min-width") && !body.contains("width:"),
                "`{selector}` sets a width: the stage moves it (motion.rs)"
            );
        }
        // The capsule at rest is 72 px, compact 240, an open face 352 and the other pages 540.
        assert_eq!(super::motion::REST_WIDTH, 72.0);
        assert_eq!(super::motion::COMPACT_WIDTH, 240.0);
        assert_eq!(super::motion::FACE_WIDTH, 352.0);
        assert_eq!(super::motion::CARD_WIDTH, 540.0);
    }

    #[test]
    fn the_stylesheet_has_no_animation_and_the_pill_no_transition() {
        for (selector, body) in rules(CSS) {
            assert!(!body.contains("animation"), "`{selector}` animates");
            assert!(
                !body.contains("transition"),
                "`{selector}` transitions: a run of frames for a layer surface that has to be resized each time"
            );
        }
    }

    /// The Island is built in a private desktop and taken down, and nothing holds it: the controllers, the listeners and the
    /// shutdown handler would, if any held it strongly. Run it in `tests/look/session.sh`'s desktop and bus (it refuses any
    /// other), with the test binary run by hand: `cargo test -p autark-bar -- --ignored the_island_is_freed`.
    #[test]
    #[ignore = "needs a Wayland display and a bus of its own (tests/look/session.sh)"]
    fn the_island_is_freed_when_it_is_turned_off() {
        use super::*;

        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
        assert!(
            runtime.starts_with("/tmp/lk."),
            "this builds the Island: run it in the private desktop of tests/look/session.sh, not in the live session"
        );
        gtk::init().expect("a display");
        let app = gtk::Application::builder()
            .application_id("org.autark.IslandTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let launch = Launch {
            app,
            recording: Shared::new(false),
            fullscreen: Shared::new(false),
        };
        let weak = build(&launch, config::Island::default());
        let context = glib::MainContext::default();
        // Let it map, warm its pages and take its bus name.
        for _ in 0..30 {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(10));
        }
        let ui = weak.upgrade().expect("the Island is built");
        assert!(ui.window.is_visible());
        teardown(&ui);
        drop(ui);
        for _ in 0..30 {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            weak.upgrade().is_none(),
            "something still holds the Island after it was taken down"
        );
    }

    #[test]
    #[ignore = "needs a Wayland display and a bus of its own (tests/look/session.sh)"]
    fn no_banner_waits_for_a_notification_the_open_page_lists() {
        use super::*;

        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
        assert!(
            runtime.starts_with("/tmp/lk."),
            "this builds the Island: run it in the private desktop of tests/look/session.sh, not in the live session"
        );
        gtk::init().expect("a display");
        let app = gtk::Application::builder()
            .application_id("org.autark.IslandTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let launch = Launch {
            app,
            recording: Shared::new(false),
            fullscreen: Shared::new(false),
        };
        // notifyd as far as banners go: its name, and the `Banner` signal as it sends it.
        let notifyd = zbus::block_on(async {
            zbus::connection::Builder::session()
                .name("org.autark.Notifications1")
                .build()
                .await
        })
        .expect("the name, with no notifyd on this bus");
        let weak = build(&launch, config::Island::default());
        let context = glib::MainContext::default();
        let settle = || {
            for _ in 0..30 {
                while context.iteration(false) {}
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        settle();
        let ui = weak.upgrade().expect("the Island is built");
        let sends = |id: u32, transient: bool| {
            zbus::block_on(notifyd.emit_signal(
                None::<&str>,
                "/org/autark/Notifications",
                "org.autark.Notifications1",
                "Banner",
                &(
                    id,
                    "Mail",
                    "",
                    format!("Message {id}"),
                    "",
                    Vec::<(String, String)>::new(),
                    banner::CRITICAL,
                    0u32,
                    transient,
                ),
            ))
            .expect("sent");
            settle();
        };
        let arrives = |id| sends(id, false);
        let on_the_notch = || ui.banners.borrow().view().map(|view| view.banner.id);
        let close = || {
            dispatch(&ui, Input::Escape);
            settle();
        };

        // One is on the notch and one behind it when the page opens, and two come while it is open. Those its list has
        // are done with; a transient one is in no list, so it waits.
        arrives(1);
        sends(2, true);
        assert_eq!(on_the_notch(), Some(1));
        open_page(&ui, pages::notifications::PAGE);
        settle();
        arrives(3);
        sends(7, true);
        close();
        for waited in [Some(2), Some(7), None] {
            assert_eq!(on_the_notch(), waited);
            banner_apply(&ui, |queue, now| queue.dismiss(now));
        }
        arrives(4);
        assert_eq!(
            on_the_notch(),
            Some(4),
            "banners come again once it is closed"
        );
        banner_apply(&ui, |queue, now| queue.dismiss(now));

        // Behind any other page they wait, as before.
        show_grid(&ui);
        settle();
        arrives(5);
        close();
        assert_eq!(on_the_notch(), Some(5));
        teardown(&ui);
    }
}
