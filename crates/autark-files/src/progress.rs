//! The progress strip: what a copy or move has done, how much is left, and Cancel (FILES-08). It sits in
//! the status bar beside the message, and shows only for work that lasts over half a second. A `Job` is
//! one run of it: it hands the worker a cancel flag and a progress callback, and the strip follows the
//! callback's numbers from the main thread.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autark_common::files::Progress;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::entry;
use crate::menus::Ctx;
use crate::window::Window;

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// Work shorter than this never shows the strip.
const SHOW_AFTER: Duration = Duration::from_millis(500);
/// How often the strip looks at the numbers.
const TICK: Duration = Duration::from_millis(100);

/// The strip's widgets, kept on the window.
struct Strip {
    root: gtk::Box,
    label: gtk::Label,
    bar: gtk::ProgressBar,
    cancel: gtk::Button,
    /// The jobs running, oldest first, by the number each was started with, with its cancel flag.
    /// The strip shows the newest, and Cancel stops it.
    jobs: RefCell<Vec<(u64, Arc<AtomicBool>)>>,
}

impl Default for Strip {
    fn default() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.add_css_class("progress-strip");
        root.set_visible(false);
        let label = gtk::Label::new(None);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let bar = gtk::ProgressBar::new();
        bar.set_valign(gtk::Align::Center);
        crate::speak::name(&bar, "Progress");
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("cancel");
        cancel.add_css_class("flat");
        root.append(&label);
        root.append(&bar);
        root.append(&cancel);
        Self {
            root,
            label,
            bar,
            cancel,
            jobs: RefCell::new(Vec::new()),
        }
    }
}

pub fn install(win: &Rc<Window>) {
    let strip = win.part::<Strip>();
    // Beside the message, in the middle of the status bar.
    if let Some(middle) = win.status.parent().and_downcast::<gtk::Box>() {
        middle.append(&strip.root);
    }
    let weak: Weak<Strip> = Rc::downgrade(&strip);
    strip.cancel.connect_clicked(move |button| {
        if let Some(strip) = weak.upgrade()
            && let Some((_, flag)) = strip.jobs.borrow().last()
        {
            flag.store(true, Ordering::Relaxed);
            strip.label.set_label("Cancelling…");
            button.set_sensitive(false);
        }
    });
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// One run of an operation, as the strip follows it.
pub struct Job {
    /// Set to stop the work; the worker looks at it between chunks.
    pub cancel: Arc<AtomicBool>,
    shared: Arc<Mutex<Progress>>,
    ticker: RefCell<Option<glib::SourceId>>,
    /// This job's place among the strip's jobs.
    number: u64,
    win: Weak<Window>,
}

thread_local! {
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

impl Job {
    /// Starts following a job: `verb` is what the strip says it is doing ("Copying").
    pub fn start(win: &Window, verb: &'static str) -> Rc<Self> {
        let number = COUNT.with(|count| count.replace(count.get() + 1));
        let job = Rc::new(Self {
            cancel: Arc::new(AtomicBool::new(false)),
            shared: Arc::new(Mutex::new(Progress::default())),
            ticker: RefCell::new(None),
            number,
            win: win.me.clone(),
        });
        win.part::<Strip>()
            .jobs
            .borrow_mut()
            .push((number, job.cancel.clone()));
        let started = Instant::now();
        let weak = Rc::downgrade(&job);
        let tick = glib::timeout_add_local(TICK, move || {
            let Some(job) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            job.update(verb, started.elapsed());
            glib::ControlFlow::Continue
        });
        *job.ticker.borrow_mut() = Some(tick);
        job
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

    fn update(&self, verb: &str, elapsed: Duration) {
        if elapsed < SHOW_AFTER {
            return;
        }
        let Some(win) = self.win.upgrade() else {
            return;
        };
        let strip = win.part::<Strip>();
        // Only the newest job speaks; an older one still has its place in the list.
        if strip.jobs.borrow().last().map(|(number, _)| *number) != Some(self.number) {
            return;
        }
        let Ok(progress) = self.shared.lock().map(|progress| progress.clone()) else {
            return;
        };
        if !strip.root.is_visible() {
            strip.root.set_visible(true);
            win.status.set_visible(false);
        }
        let cancelling = self.cancel.load(Ordering::Relaxed);
        strip.cancel.set_sensitive(!cancelling);
        let said = if cancelling {
            "Cancelling…".to_owned()
        } else {
            describe(verb, &progress, elapsed)
        };
        strip.label.set_label(&said);
        // The bar says which job it measures: "Copying 3 of 10…", not just "Progress".
        crate::speak::name(&strip.bar, &said);
        strip.bar.set_fraction(fraction(&progress));
    }

    /// The work is over: the strip goes away once no job is left.
    pub fn finish(&self) {
        if let Some(tick) = self.ticker.take() {
            tick.remove();
        }
        let Some(win) = self.win.upgrade() else {
            return;
        };
        let strip = win.part::<Strip>();
        strip
            .jobs
            .borrow_mut()
            .retain(|(number, _)| *number != self.number);
        if strip.jobs.borrow().is_empty() && strip.root.is_visible() {
            strip.root.set_visible(false);
            win.status.set_visible(true);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.finish();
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

/// "Copying 3 of 12 items · 1.2 MB of 40.0 MB · 8 s left".
pub fn describe(verb: &str, progress: &Progress, elapsed: Duration) -> String {
    let mut text = if progress.total_items > 0 {
        format!(
            "{verb} {} of {} items",
            entry::count(progress.items.min(progress.total_items)),
            entry::count(progress.total_items)
        )
    } else {
        verb.to_owned()
    };
    if progress.total_bytes > 0 {
        text.push_str(&format!(
            " · {} of {}",
            entry::size(progress.bytes),
            entry::size(progress.total_bytes)
        ));
    }
    if let Some(left) = time_left(progress, elapsed) {
        text.push_str(&format!(" · {}", duration(left)));
    }
    text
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_strip_says_what_how_much_and_how_long() {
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
}
