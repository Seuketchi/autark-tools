//! The card at the lower right: what is being copied or moved from where to where, how far it has got, and Cancel
//! (FILES-08). It comes once work has lasted half a second. A `Job` is one run of work: it hands the worker a cancel
//! flag and a progress callback, and its card follows the callback's numbers from the main thread. Once the work is
//! over the card says how it went, with Undo or Try again.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autark_common::files::Progress;
use autark_common::{a11y, kit, motion, theme};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::entry::{self, Entry};
use crate::menus::Ctx;
use crate::thumbnails::Thumbnails;
use crate::window::Window;
use crate::{drives, icons};

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// Work shorter than this never shows a card.
const SHOW_AFTER: Duration = Duration::from_millis(500);
/// How often a card looks at the numbers.
const TICK: Duration = Duration::from_millis(100);
/// How long a card that says it is done stays.
const DONE_STAYS: Duration = Duration::from_secs(4);
/// How long a picture takes to cross, and how long after one the next leaves, in seconds.
const CROSSING: f64 = 1.4;
const LEAVING: f64 = 0.45;
/// The card inside its padding, and the picture of the trip in it.
const WIDTH: i32 = 428;
const TRIP_HEIGHT: i32 = 96;
/// Where the way from the one to the other starts and ends, and how far down it runs.
const WAY: (f64, f64) = (96.0, 326.0);
const MIDDLE: f64 = 42.0;
/// Where the line of a job that failed breaks off: just short of the warning, as a part of the whole way.
const BROKEN: f64 = 0.417;
/// The box of a picture on its way.
const TRAVELLER: (i32, i32) = (44, 36);

const TICK_SIGN: &str = "M5 12.5L9.5 17L19 7.5";
const WARN_SIGN: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";

/// What a button of the card does, once.
type Press = Box<dyn FnOnce(&Window)>;

/// Told how many items are left.
pub type Watch = Rc<dyn Fn(usize)>;

/// What is being copied or moved, and into which folder.
#[derive(Clone, Debug)]
pub struct Trip {
    pub sources: Vec<PathBuf>,
    pub into: PathBuf,
}

/// How a job ended, as far as its card goes.
pub enum Outcome {
    /// The card just goes: whoever ran the job says how it went.
    Gone,
    Done {
        more: String,
        undo: Option<Press>,
    },
    /// `step` is the history step of what did go; `again` tries the rest.
    Failed {
        more: String,
        step: Option<u64>,
        again: Option<Press>,
    },
}

enum State {
    Running,
    Done(Option<Press>),
    Failed {
        step: Option<u64>,
        again: Option<Press>,
    },
}

/// How far off the sheet's foot the cards stand.
const FOOT: i32 = 23;

/// Stands the cards clear of what lies over the foot of the sheet, `over` pixels up; 0 when nothing does.
pub fn lift(win: &Window, over: i32) {
    win.part::<Cards>().stack.set_margin_bottom(FOOT.max(over));
}

/// The window's cards, the newest lowest.
struct Cards {
    stack: gtk::Box,
    shown: RefCell<Vec<Rc<Card>>>,
}

impl Default for Cards {
    fn default() -> Self {
        let stack = gtk::Box::new(gtk::Orientation::Vertical, 8);
        stack.add_css_class("copy-cards");
        stack.set_halign(gtk::Align::End);
        stack.set_valign(gtk::Align::End);
        stack.set_margin_end(12);
        stack.set_margin_bottom(FOOT);
        Self {
            stack,
            shown: RefCell::default(),
        }
    }
}

impl Cards {
    fn remove(&self, gone: impl Fn(&Card) -> bool) {
        let mut shown = self.shown.borrow_mut();
        shown.retain(|card| {
            let gone = gone(card);
            if gone {
                card.stop_closing();
                self.stack.remove(&card.root);
            }
            !gone
        });
    }
}

struct Card {
    root: gtk::Box,
    trip: Option<TripView>,
    bar: gtk::ProgressBar,
    says: gtk::Label,
    more: gtk::Label,
    button: gtk::Button,
    state: RefCell<State>,
    cancel: Arc<AtomicBool>,
    closing: RefCell<Option<glib::SourceId>>,
}

/// The picture of the trip: where from, where to, and what is on its way.
struct TripView {
    area: gtk::Fixed,
    way: gtk::DrawingArea,
    mark: gtk::DrawingArea,
    /// Where the line stops, as a share of the way, once the work has failed; and whether the line is quiet.
    stop: Rc<Cell<Option<f64>>>,
    quiet: Rc<Cell<bool>>,
    failed: Rc<Cell<bool>>,
    /// The pictures on their way, each with when it left.
    travellers: RefCell<Vec<(gtk::Widget, f64)>>,
    /// The file being worked on, and the one whose picture left last.
    current: RefCell<PathBuf>,
    left: RefCell<PathBuf>,
    thumbnails: Thumbnails,
}

/// A label of the trip's picture, centred under what it names.
fn name_under(area: &gtk::Fixed, path: &str, x: f64, width: i32) {
    let label = gtk::Label::builder()
        .label(path)
        .ellipsize(pango::EllipsizeMode::Middle)
        .width_request(width)
        .max_width_chars(1)
        .build();
    label.add_css_class("copy-name");
    area.put(&label, x, 76.0);
}

impl TripView {
    fn new(win: &Window, trip: &Trip) -> Self {
        let thumbnails = win.app.thumbnails.clone();
        let area = gtk::Fixed::new();
        area.set_size_request(WIDTH, TRIP_HEIGHT);
        area.set_overflow(gtk::Overflow::Hidden);
        let stop = Rc::new(Cell::new(None));
        let quiet = Rc::new(Cell::new(false));
        let failed = Rc::new(Cell::new(false));
        let way = way(stop.clone(), quiet.clone());
        area.put(&way, WAY.0, MIDDLE - 2.0);

        // From the one folder that is being copied, else from the folder the things are in.
        let from = match trip.sources.as_slice() {
            [one] if one.is_dir() => Some(one.as_path()),
            [first, ..] => first.parent(),
            [] => None,
        };
        if let Some(from) = from {
            if let Some(entry) = Entry::read(from) {
                area.put(&icons::icon(&entry, 72, 70, &thumbnails), 8.0, 4.0);
            }
            name_under(&area, &shown_name(from), 0.0, 88);
        }
        let drive = drives::mounted()
            .into_iter()
            .find(|drive| drive.removable && trip.into.starts_with(&drive.path));
        match drive {
            Some(drive) => {
                area.put(
                    &icons::drive(80, Some(|palette| &palette.glow)),
                    340.0,
                    12.0,
                );
                name_under(&area, &drive.name, 332.0, 96);
            }
            None => {
                if let Some(entry) = Entry::read(&trip.into) {
                    area.put(&icons::icon(&entry, 72, 70, &thumbnails), 344.0, 4.0);
                }
                name_under(&area, &shown_name(&trip.into), 332.0, 96);
            }
        }

        let mark = mark(failed.clone());
        mark.set_visible(false);
        area.put(&mark, 200.0, MIDDLE - 14.0);
        speak_as_picture(&area);
        Self {
            area,
            way,
            mark,
            stop,
            quiet,
            failed,
            travellers: RefCell::default(),
            current: RefCell::default(),
            left: RefCell::default(),
            thumbnails,
        }
    }

    /// Sends a picture of the file being worked on off from `x`.
    fn send(&self, x: f64, left: f64) {
        let current = self.current.borrow().clone();
        let Some(entry) = Entry::read(&current) else {
            return;
        };
        let picture = icons::icon(&entry, TRAVELLER.0, TRAVELLER.1, &self.thumbnails);
        picture.set_size_request(TRAVELLER.0, TRAVELLER.1);
        picture.add_css_class("traveller");
        self.area
            .put(&picture, x, MIDDLE - f64::from(TRAVELLER.1) / 2.0);
        self.travellers.borrow_mut().push((picture, left));
        self.left.replace(current);
    }

    /// Where a picture is once it has come `part` of the way.
    fn x(part: f64) -> f64 {
        WAY.0 + (WAY.1 - WAY.0) * part - f64::from(TRAVELLER.0) / 2.0
    }

    /// One frame, `now` seconds after the pictures started to move.
    fn travel(&self, now: f64) {
        self.travellers.borrow_mut().retain(|(picture, left)| {
            let part = (now - left) / CROSSING;
            // `now` starts again from nought when the window comes back: what left before then is gone.
            let there = !(0.0..1.0).contains(&part);
            if there {
                self.area.remove(picture);
            } else {
                self.area.move_(
                    picture,
                    Self::x(part),
                    MIDDLE - f64::from(TRAVELLER.1) / 2.0,
                );
            }
            !there
        });
        let due = self
            .travellers
            .borrow()
            .last()
            .is_none_or(|(_, left)| now - left >= LEAVING);
        if due {
            self.send(Self::x(0.0), now);
        }
    }

    /// With motion off, the file being worked on rests half way.
    fn rest(&self) {
        if *self.left.borrow() == *self.current.borrow() {
            return;
        }
        self.clear();
        self.send(Self::x(0.5), 0.0);
    }

    fn clear(&self) {
        for (picture, _) in self.travellers.borrow_mut().drain(..) {
            self.area.remove(&picture);
        }
    }

    /// The end of the trip: a tick half way, or a warning there with the line broken off at it.
    fn end(&self, failed: bool) {
        self.clear();
        self.failed.set(failed);
        self.quiet.set(failed);
        self.stop.set(failed.then_some(BROKEN));
        self.way.queue_draw();
        arrive(&self.mark, "springs");
        self.mark.set_visible(true);
        self.mark.queue_draw();
    }
}

/// Plays `widget` in, with motion on: `class` names the sheet's transition, which starts from `.entering` once the
/// widget has been drawn that way.
fn arrive(widget: &impl IsA<gtk::Widget>, class: &str) {
    if !motion::enabled() {
        return;
    }
    widget.add_css_class(class);
    widget.add_css_class("entering");
    let drawn = Cell::new(false);
    widget.add_tick_callback(move |widget, _| {
        if !drawn.replace(true) {
            return glib::ControlFlow::Continue;
        }
        widget.remove_css_class("entering");
        glib::ControlFlow::Break
    });
}

fn shown_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The picture says nothing the words under it don't.
fn speak_as_picture(area: &gtk::Fixed) {
    area.update_state(&[gtk::accessible::State::Hidden(true)]);
}

/// The dashed line from the one to the other.
fn way(stop: Rc<Cell<Option<f64>>>, quiet: Rc<Cell<bool>>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width((WAY.1 - WAY.0) as i32)
        .content_height(4)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area.set_draw_func(move |_, cr, width, _| {
        let palette = &theme::look().palette;
        let (colour, alpha) = if quiet.get() {
            (&palette.text2, 0.6)
        } else {
            (&palette.accent, 0.5)
        };
        theme::set_source(cr, colour, alpha);
        cr.set_line_width(2.0);
        cr.set_dash(&[2.0, 7.0], 0.0);
        cr.move_to(0.0, 2.0);
        cr.line_to(f64::from(width) * stop.get().unwrap_or(1.0), 2.0);
        let _ = cr.stroke();
    });
    area
}

/// The disc half way along once the work is over: a tick, or a warning.
fn mark(failed: Rc<Cell<bool>>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(28)
        .content_height(28)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area.set_draw_func(move |_, cr, _, _| {
        let palette = &theme::look().palette;
        let (fill, ink, sign) = if failed.get() {
            (&palette.surface, &palette.danger, WARN_SIGN)
        } else {
            (&palette.accent, &palette.on_accent, TICK_SIGN)
        };
        kit::disc(cr, 14.0, 14.0, 14.0, fill);
        cr.translate(6.0, 6.0);
        theme::set_source(cr, ink, 1.0);
        kit::stroke(cr, sign, 16.0);
    });
    area
}

impl Card {
    fn new(win: &Window, trip: Option<&Trip>, cancel: Arc<AtomicBool>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.add_css_class("copy-card");
        root.set_overflow(gtk::Overflow::Hidden);
        let trip = trip.map(|trip| TripView::new(win, trip));
        if let Some(trip) = &trip {
            root.append(&trip.area);
        }
        let bar = gtk::ProgressBar::new();
        bar.set_size_request(WIDTH, -1);
        crate::speak::name(&bar, "Progress");
        root.append(&bar);
        let line = |class: &str| {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::Middle)
                .max_width_chars(1)
                .hexpand(true)
                .build();
            label.add_css_class(class);
            label
        };
        let (says, more) = (line("copy-says"), line("copy-more"));
        // What it says under the first line may be a whole sentence or two (a file kept under another name).
        more.set_wrap(true);
        more.set_wrap_mode(pango::WrapMode::WordChar);
        more.set_lines(3);
        more.set_ellipsize(pango::EllipsizeMode::End);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_valign(gtk::Align::Center);
        words.append(&says);
        words.append(&more);
        let button = gtk::Button::with_label("Cancel");
        button.set_valign(gtk::Align::Center);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&words);
        row.append(&button);
        root.append(&row);

        let card = Rc::new(Self {
            root,
            trip,
            bar,
            says,
            more,
            button,
            state: RefCell::new(State::Running),
            cancel,
            closing: RefCell::new(None),
        });
        let (weak, me) = (Rc::downgrade(&card), win.me.clone());
        card.button.connect_clicked(move |_| {
            if let (Some(card), Some(win)) = (weak.upgrade(), me.upgrade()) {
                card.pressed(&win);
            }
        });
        // The pictures cross only while the card is on screen and motion is on.
        if let Some(trip) = &card.trip {
            let weak = Rc::downgrade(&card);
            kit::animate(&trip.area, move |now| {
                let Some(card) = weak.upgrade() else {
                    return false;
                };
                let running = matches!(*card.state.borrow(), State::Running);
                if running && let Some(trip) = &card.trip {
                    trip.travel(now);
                }
                running
            });
        }
        card
    }

    fn pressed(&self, win: &Window) {
        let press = match &mut *self.state.borrow_mut() {
            State::Running => {
                self.cancel.store(true, Ordering::Relaxed);
                self.cancelling();
                return;
            }
            State::Done(press) => press.take(),
            State::Failed { again, .. } => again.take(),
        };
        win.part::<Cards>().remove(|card| std::ptr::eq(card, self));
        if let Some(press) = press {
            press(win);
        }
    }

    fn words(&self, says: &str, more: &str) {
        self.says.set_label(says);
        self.more.set_label(more);
        self.more.set_visible(!more.is_empty());
        self.says.set_tooltip_text(Some(says));
        self.more.set_tooltip_text(Some(more));
    }

    fn cancelling(&self) {
        self.words("Cancelling…", "");
        self.button.set_sensitive(false);
        if let Some(trip) = &self.trip {
            trip.quiet.set(true);
            trip.way.queue_draw();
        }
    }

    /// The numbers of a job still at work.
    fn running(&self, verb: &str, progress: &Progress, elapsed: Duration) {
        self.bar.set_fraction(fraction(progress));
        // The bar says which job it measures: "Copying 3 of 10…", not just "Progress".
        crate::speak::name(&self.bar, &describe(verb, progress, elapsed));
        if self.cancel.load(Ordering::Relaxed) {
            self.cancelling();
        } else {
            let (says, more) = words(verb, progress, elapsed);
            self.words(&says, &more);
        }
        if let Some(trip) = &self.trip {
            trip.current.replace(progress.current.clone());
            if !motion::enabled() {
                trip.rest();
            }
        }
    }

    /// Says how the job ended.
    fn end(&self, verb: &str, more: &str, state: State, fraction: f64) {
        let failed = matches!(state, State::Failed { .. });
        let button = match &state {
            State::Done(press) => press.is_some().then_some("Undo"),
            State::Failed { again, .. } => again.is_some().then_some("Try again"),
            State::Running => None,
        };
        let says = if failed {
            format!("{verb}: not all of it went")
        } else {
            format!("{verb}: done")
        };
        self.words(&says, more);
        self.state.replace(state);
        self.button.set_sensitive(true);
        self.button.set_visible(button.is_some());
        self.button.set_label(button.unwrap_or_default());
        self.bar.set_visible(failed);
        self.bar.set_fraction(fraction);
        if failed {
            self.bar.add_css_class("failed");
        }
        if let Some(trip) = &self.trip {
            trip.end(failed);
        }
        // Said aloud: the card may come and go without the keyboard ever being on it.
        a11y::announce(
            &self.root,
            &format!("{says}. {more}"),
            gtk::AccessibleAnnouncementPriority::Medium,
        );
    }

    fn stop_closing(&self) {
        if let Some(timer) = self.closing.take() {
            timer.remove();
        }
    }
}

pub fn install(win: &Rc<Window>) {
    let cards = win.part::<Cards>();
    win.sheet.add_overlay(&cards.stack);
    // Escape puts away a card that says what did not go, when nothing nearer wants the key.
    let keys = gtk::EventControllerKey::new();
    let me = win.me.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key != gdk::Key::Escape {
            return glib::Propagation::Proceed;
        }
        let Some(win) = me.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let cards = win.part::<Cards>();
        let before = cards.shown.borrow().len();
        cards.remove(|card| matches!(*card.state.borrow(), State::Failed { .. }));
        if cards.shown.borrow().len() < before {
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    win.window.add_controller(keys);
}

/// The history changed, and `has` says which steps are still there: a card saying done would undo something else
/// now, and one whose step is gone has nothing to finish.
pub fn history_changed(win: &Window, has: impl Fn(u64) -> bool) {
    win.part::<Cards>()
        .remove(|card| match &*card.state.borrow() {
            State::Running => false,
            State::Done(_) => true,
            State::Failed { step, .. } => step.is_some_and(|step| !has(step)),
        });
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// One run of an operation, as its card follows it.
pub struct Job {
    /// Set to stop the work; the worker looks at it between chunks.
    pub cancel: Arc<AtomicBool>,
    shared: Arc<Mutex<Progress>>,
    ticker: RefCell<Option<glib::SourceId>>,
    verb: &'static str,
    card: Rc<Card>,
    /// Told how many items are left, on every tick and at the end.
    watch: RefCell<Option<Watch>>,
    ended: Cell<bool>,
    win: Weak<Window>,
}

impl Job {
    /// Starts following a job: `verb` is what the card says it is doing ("Copying"), `trip` what it takes where.
    pub fn start(win: &Window, verb: &'static str, trip: Option<&Trip>) -> Rc<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Rc::new(Self {
            card: Card::new(win, trip, cancel.clone()),
            cancel,
            shared: Arc::new(Mutex::new(Progress::default())),
            ticker: RefCell::new(None),
            verb,
            watch: RefCell::new(None),
            ended: Cell::new(false),
            win: win.me.clone(),
        });
        let started = Instant::now();
        let weak = Rc::downgrade(&job);
        let tick = glib::timeout_add_local(TICK, move || {
            let Some(job) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            job.update(started.elapsed());
            glib::ControlFlow::Continue
        });
        *job.ticker.borrow_mut() = Some(tick);
        follow(&job, trip);
        job
    }

    /// Has `then` told how many items are left as the work goes on.
    pub fn watch(&self, then: impl Fn(usize) + 'static) {
        self.watch.replace(Some(Rc::new(then)));
    }

    /// The callback to hand the worker: it only writes the numbers down.
    pub fn reporter(&self) -> impl FnMut(&Progress) + Send + use<> {
        let shared = self.shared.clone();
        move |progress| {
            if let Ok(mut shared) = shared.lock() {
                shared.clone_from(progress);
            }
        }
    }

    fn progress(&self) -> Progress {
        self.shared
            .lock()
            .map(|progress| progress.clone())
            .unwrap_or_default()
    }

    fn tell(&self, progress: &Progress) {
        if progress.total_items > 0
            && let Some(watch) = &*self.watch.borrow()
        {
            watch(progress.total_items.saturating_sub(progress.items));
        }
    }

    fn update(&self, elapsed: Duration) {
        let progress = self.progress();
        self.tell(&progress);
        if elapsed < SHOW_AFTER {
            return;
        }
        let Some(win) = self.win.upgrade() else {
            return;
        };
        self.attach(&win);
        self.card.running(self.verb, &progress, elapsed);
    }

    fn attach(&self, win: &Window) {
        if self.card.root.parent().is_some() {
            return;
        }
        let cards = win.part::<Cards>();
        arrive(&self.card.root, "arriving");
        cards.stack.append(&self.card.root);
        cards.shown.borrow_mut().push(self.card.clone());
        // Its pictures asked to be made before the card was anywhere, so they are still waiting.
        win.app.thumbnails.nudge();
    }

    /// How many items the whole job is.
    pub fn total(&self) -> usize {
        self.progress().total_items
    }

    /// Whether the card has come.
    pub fn shown(&self) -> bool {
        self.card.root.parent().is_some()
    }

    /// The work is over. True when the card now says how it went.
    pub fn end(&self, outcome: Outcome) -> bool {
        if self.ended.replace(true) {
            return false;
        }
        if let Some(tick) = self.ticker.take() {
            tick.remove();
        }
        let progress = self.progress();
        self.tell(&progress);
        let Some(win) = self.win.upgrade() else {
            return false;
        };
        let cards = win.part::<Cards>();
        let this = Rc::as_ptr(&self.card);
        let (more, state, fraction) = match outcome {
            Outcome::Gone => {
                cards.remove(|card| std::ptr::eq(card, this));
                return false;
            }
            Outcome::Done { more, undo } => (more, State::Done(undo), 1.0),
            Outcome::Failed { more, step, again } => {
                (more, State::Failed { step, again }, fraction(&progress))
            }
        };
        // One card at a time says how things went.
        cards.remove(|card| {
            !std::ptr::eq(card, this) && !matches!(*card.state.borrow(), State::Running)
        });
        self.attach(&win);
        let done = matches!(state, State::Done(_));
        self.card.end(self.verb, &more, state, fraction);
        if done {
            let me = win.me.clone();
            let card = Rc::downgrade(&self.card);
            let timer = glib::timeout_add_local_once(DONE_STAYS, move || {
                if let (Some(win), Some(card)) = (me.upgrade(), card.upgrade()) {
                    // Gone by itself: there is no timer left to stop.
                    card.closing.take();
                    win.part::<Cards>()
                        .remove(|other| std::ptr::eq(other, Rc::as_ptr(&card)));
                }
            });
            self.card.closing.replace(Some(timer));
        }
        true
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.end(Outcome::Gone);
    }
}

/// How far along, from 0 to 1: by bytes when there are some to copy, else by items.
pub fn fraction(progress: &Progress) -> f64 {
    let (done, total) = if progress.total_bytes > 0 {
        (progress.bytes as f64, progress.total_bytes as f64)
    } else {
        (progress.items as f64, progress.total_items as f64)
    };
    if total <= 0.0 {
        0.0
    } else {
        (done / total).clamp(0.0, 1.0)
    }
}

/// How long is left, going by the pace so far; nothing until there is enough to go on.
pub fn time_left(progress: &Progress, elapsed: Duration) -> Option<Duration> {
    let done = fraction(progress);
    if elapsed < Duration::from_secs(1) || !(0.02..1.0).contains(&done) {
        return None;
    }
    Some(elapsed.mul_f64((1.0 - done) / done))
}

/// "Copying 3 of 12 items", and under it "1.2 MB of 40.0 MB · 8 s left".
fn words(verb: &str, progress: &Progress, elapsed: Duration) -> (String, String) {
    let says = if progress.total_items > 0 {
        format!(
            "{verb} {} of {} items",
            entry::count(progress.items.min(progress.total_items)),
            entry::count(progress.total_items)
        )
    } else {
        verb.to_owned()
    };
    let mut more = Vec::new();
    if progress.total_bytes > 0 {
        more.push(format!(
            "{} of {}",
            entry::size(progress.bytes),
            entry::size(progress.total_bytes)
        ));
    }
    if let Some(left) = time_left(progress, elapsed) {
        more.push(duration(left));
    }
    (says, more.join(" · "))
}

/// The two in one, as a screen reader is told.
pub fn describe(verb: &str, progress: &Progress, elapsed: Duration) -> String {
    let (says, more) = words(verb, progress, elapsed);
    if more.is_empty() {
        says
    } else {
        format!("{says} · {more}")
    }
}

/// "8 s left", "3 min left".
fn duration(left: Duration) -> String {
    let seconds = left.as_secs().max(1);
    if seconds < 90 {
        format!("{seconds} s left")
    } else {
        format!("{} min left", seconds.div_ceil(60))
    }
}

// F-18: what copies and moves are under way, so that a drive one of them is using isn't ejected.
thread_local! {
    static UNDER_WAY: RefCell<Vec<(std::rc::Weak<Job>, Trip)>> = const { RefCell::new(Vec::new()) };
}

/// Notes what `job` takes where. It drops out once the job has ended.
fn follow(job: &Rc<Job>, trip: Option<&Trip>) {
    UNDER_WAY.with_borrow_mut(|under_way| {
        under_way.retain(|(job, _)| job.upgrade().is_some_and(|job| !job.ended.get()));
        if let Some(trip) = trip {
            // As they really are: a link into a drive is on the drive.
            let real =
                |path: &PathBuf| std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            let trip = Trip {
                sources: named_in(&trip.sources, |path| real(&path.to_path_buf())),
                into: real(&trip.into),
            };
            under_way.push((Rc::downgrade(job), trip));
        }
    });
}

/// Where `sources` really are: the folder each is named in with `real`'s links followed, and its own name kept, since
/// a source is what is named, not what a link there points at, and may not be there yet (an Undo's).
fn named_in(sources: &[PathBuf], mut real: impl FnMut(&Path) -> PathBuf) -> Vec<PathBuf> {
    // A move of thousands of files is mostly out of one folder.
    let mut folders: HashMap<&Path, PathBuf> = HashMap::new();
    sources
        .iter()
        .map(|path| match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => folders
                .entry(parent)
                .or_insert_with(|| real(parent))
                .join(name),
            _ => real(path),
        })
        .collect()
}

impl Job {
    /// A job with no card and nothing to cancel, so that what it takes where is known while it lasts: Undo and Redo.
    pub fn unseen(win: &Window, trip: &Trip) -> Rc<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Rc::new(Self {
            card: Card::new(win, None, cancel.clone()),
            cancel,
            shared: Arc::new(Mutex::new(Progress::default())),
            ticker: RefCell::new(None),
            verb: "",
            watch: RefCell::new(None),
            ended: Cell::new(false),
            win: win.me.clone(),
        });
        follow(&job, Some(trip));
        job
    }
}

/// Whether a copy or move that is still going, in any window, reads from or writes into something under `path`.
pub fn busy_under(path: &Path) -> bool {
    UNDER_WAY.with_borrow(|under_way| {
        under_way.iter().any(|(job, trip)| {
            job.upgrade().is_some_and(|job| !job.ended.get())
                && (trip.into.starts_with(path)
                    // A folder that holds the drive takes it along.
                    || trip.sources.iter().any(|at| at.starts_with(path) || path.starts_with(at)))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::testing;

    fn progress(bytes: u64, total_bytes: u64, items: usize, total_items: usize) -> Progress {
        Progress {
            bytes,
            total_bytes,
            items,
            total_items,
            ..Progress::default()
        }
    }

    #[test]
    fn a_folder_many_sources_share_is_resolved_once() {
        let sources = ["/a/one", "/a/two", "/b/three", "/a/four"].map(PathBuf::from);
        let mut asked = Vec::new();
        let found = named_in(&sources, |folder| {
            asked.push(folder.to_path_buf());
            Path::new("/real").join(folder.strip_prefix("/").unwrap())
        });
        assert_eq!(asked, [Path::new("/a"), Path::new("/b")]);
        let real = [
            "/real/a/one",
            "/real/a/two",
            "/real/b/three",
            "/real/a/four",
        ];
        assert_eq!(found, real.map(PathBuf::from));
    }

    #[test]
    fn the_fraction_goes_by_bytes_then_by_items() {
        assert_eq!(fraction(&progress(50, 200, 1, 4)), 0.25);
        assert_eq!(fraction(&progress(0, 0, 1, 4)), 0.25);
        assert_eq!(fraction(&progress(0, 0, 0, 0)), 0.0);
        assert_eq!(fraction(&progress(300, 200, 0, 0)), 1.0);
    }

    #[test]
    fn time_left_waits_for_enough_to_go_on() {
        let half = progress(50, 100, 0, 0);
        assert_eq!(time_left(&half, Duration::from_millis(500)), None);
        assert_eq!(
            time_left(&progress(1, 100, 0, 0), Duration::from_secs(5)),
            None
        );
        assert_eq!(
            time_left(&progress(100, 100, 0, 0), Duration::from_secs(5)),
            None
        );
        assert_eq!(
            time_left(&half, Duration::from_secs(4)),
            Some(Duration::from_secs(4))
        );
        assert_eq!(
            time_left(&progress(25, 100, 0, 0), Duration::from_secs(4)),
            Some(Duration::from_secs(12))
        );
    }

    #[test]
    fn the_card_says_what_how_much_and_how_long() {
        let text = describe(
            "Copying",
            &progress(10_000_000, 40_000_000, 3, 12),
            Duration::from_secs(6),
        );
        assert_eq!(
            text,
            "Copying 3 of 12 items · 10.0 MB of 40.0 MB · 18 s left"
        );
        assert_eq!(
            describe(
                "Moving",
                &progress(0, 0, 2, 20_000),
                Duration::from_millis(600)
            ),
            "Moving 2 of 20,000 items"
        );
        assert_eq!(duration(Duration::from_secs(300)), "5 min left");
        assert_eq!(duration(Duration::from_millis(100)), "1 s left");
    }

    /// The cards on screen.
    fn cards(win: &Window) -> Vec<gtk::Box> {
        testing::all::<gtk::Box>(&win.sheet)
            .into_iter()
            .filter(|card| card.has_css_class("copy-card") && card.is_mapped())
            .collect()
    }

    fn card(win: &Window) -> gtk::Box {
        let mut all = cards(win);
        assert_eq!(all.len(), 1, "one card");
        all.remove(0)
    }

    /// A copy of three files to a folder, one of them done, followed by a card.
    fn at_work(win: &Window) -> Rc<Job> {
        let home = glib::home_dir();
        let (from, into) = (home.join("from"), home.join("into"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&into).unwrap();
        std::fs::write(from.join("a.txt"), "a").unwrap();
        let trip = Trip {
            sources: vec![from.join("a.txt")],
            into,
        };
        let job = Job::start(win, "Copying", Some(&trip));
        job.reporter()(&Progress {
            bytes: 1,
            total_bytes: 3,
            items: 1,
            total_items: 3,
            current: from.join("a.txt"),
        });
        job
    }

    /// Where the pictures on their way are.
    fn travellers(win: &Window) -> Vec<f32> {
        let card = card(win);
        testing::all::<gtk::Widget>(&card)
            .into_iter()
            .filter(|widget| widget.has_css_class("traveller"))
            .filter_map(|widget| widget.compute_bounds(&card).map(|bounds| bounds.x()))
            .collect()
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_cards_stand_above_the_selection_bar() {
        let win = testing::window();
        let folder = glib::home_dir().join("picked");
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(folder.join(name), name).unwrap();
        }
        crate::nav::go(&win, crate::nav::Location::Folder(folder), true);
        testing::spin();
        let _job = at_work(&win);
        testing::spin();
        testing::spin();
        // The top of the cards and the foot of them, against the sheet's.
        let edges = |widget: &gtk::Widget| {
            let bounds = widget.compute_bounds(&win.sheet).unwrap();
            (bounds.y(), bounds.y() + bounds.height())
        };
        let alone = edges(card(&win).upcast_ref());
        win.selection.select_all();
        testing::spin();
        let bar = testing::all::<gtk::Box>(&win.sheet)
            .into_iter()
            .find(|bar| bar.has_css_class("selection-bar") && bar.is_mapped())
            .expect("the bar");
        let (bar_top, _) = edges(bar.upcast_ref());
        let (_, card_foot) = edges(card(&win).upcast_ref());
        assert!(card_foot <= bar_top, "{card_foot} over {bar_top}");
        win.selection.unselect_all();
        testing::spin();
        assert_eq!(edges(card(&win).upcast_ref()), alone, "back down");
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_card_comes_after_half_a_second_and_only_its_cancel_stops_the_work() {
        let win = testing::window();
        let job = at_work(&win);
        testing::spin();
        assert!(cards(&win).is_empty(), "work this short has no card");
        testing::spin();
        let words = testing::words(&card(&win));
        assert!(
            words.iter().any(|w| w == "Copying 1 of 3 items"),
            "{words:?}"
        );
        let unnamed = crate::speak::tree::unnamed(card(&win).upcast_ref());
        assert!(unnamed.is_empty(), "{unnamed:#?}");
        testing::escape(win.window.upcast_ref());
        assert!(!job.cancel.load(Ordering::Relaxed));
        let cancel = testing::button(&card(&win), "Cancel");
        cancel.emit_clicked();
        assert!(job.cancel.load(Ordering::Relaxed));
        testing::spin();
        let words = testing::words(&card(&win));
        assert!(words.iter().any(|w| w == "Cancelling…"), "{words:?}");
        assert!(!cancel.is_sensitive());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_folder_on_the_card_shows_what_is_in_it() {
        let win = testing::window();
        // Out of sight of the view, so that only the card asks after it.
        let from = glib::home_dir().join(".card/from");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("note.txt"), "x").unwrap();
        let trip = Trip {
            sources: vec![from.clone()],
            into: glib::home_dir(),
        };
        let job = Job::start(&win, "Copying", Some(&trip));
        for _ in 0..3 {
            testing::spin();
        }
        assert!(win.app.thumbnails.has_peeked(&from));
        job.end(Outcome::Gone);
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_pictures_cross_only_on_a_window_on_screen_with_motion_on() {
        let win = testing::window();
        let _job = at_work(&win);
        testing::spin();
        testing::spin();
        assert!(card(&win).has_css_class("arriving"));
        assert!(!card(&win).has_css_class("entering"), "it has come to rest");
        let before = travellers(&win);
        testing::spin();
        assert_ne!(travellers(&win), before, "they cross");
        win.window.set_visible(false);
        testing::spin();
        win.window.set_visible(true);
        win.window.set_visible(false);
        let hidden = testing::all::<gtk::Widget>(&win.sheet)
            .into_iter()
            .filter(|widget| widget.has_css_class("traveller"))
            .count();
        testing::spin();
        let still = testing::all::<gtk::Widget>(&win.sheet)
            .into_iter()
            .filter(|widget| widget.has_css_class("traveller"))
            .count();
        assert_eq!(still, hidden, "hidden, nothing leaves");
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_card_is_still_with_reduce_motion() {
        let win = testing::window();
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        let _job = at_work(&win);
        testing::spin();
        testing::spin();
        assert!(!card(&win).has_css_class("arriving"));
        let before = travellers(&win);
        assert_eq!(before.len(), 1, "the file being copied, resting");
        testing::spin();
        assert_eq!(travellers(&win), before);
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn done_goes_by_itself_and_failed_stays_until_it_is_put_away() {
        let win = testing::window();
        let job = at_work(&win);
        assert!(job.end(Outcome::Done {
            more: "3 items".into(),
            undo: Some(Box::new(|_| {})),
        }));
        testing::spin();
        let words = testing::words(&card(&win));
        assert!(words.iter().any(|w| w == "Copying: done"), "{words:?}");
        testing::button(&card(&win), "Undo");
        for _ in 0..11 {
            testing::spin();
        }
        assert!(cards(&win).is_empty(), "gone by itself");

        let tried = Rc::new(Cell::new(0));
        let failed = || {
            let tried = tried.clone();
            let job = at_work(&win);
            assert!(job.end(Outcome::Failed {
                more: "a.txt: No space left on device".into(),
                step: Some(7),
                again: Some(Box::new(move |_| tried.set(tried.get() + 1))),
            }));
            testing::spin();
        };
        failed();
        for _ in 0..11 {
            testing::spin();
        }
        let words = testing::words(&card(&win));
        assert!(
            words.iter().any(|w| w == "Copying: not all of it went"),
            "{words:?}"
        );
        history_changed(&win, |step| step == 7);
        testing::button(&card(&win), "Try again").emit_clicked();
        assert_eq!(tried.get(), 1);
        assert!(cards(&win).is_empty());
        failed();
        history_changed(&win, |_| false);
        assert!(cards(&win).is_empty(), "what it would add to is gone");
        failed();
        testing::escape(win.window.upcast_ref());
        assert!(cards(&win).is_empty(), "put away");
        assert_eq!(tried.get(), 1);
    }
}
