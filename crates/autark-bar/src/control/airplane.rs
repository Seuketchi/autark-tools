//! Airplane mode in the bar: a tile in the Control Center, a page that asks before the radios go off, a line under the
//! tiles with the countdown and "Keep on" while the revert waits, and a plane in the bar while airplane mode is on. The
//! radios, and the guards against cutting off a session from afar, are `autark-airplane`'s.
//!
//! One follower for the whole bar: a file monitor on the state `autark-airplane` keeps, so what Settings, the command
//! line or the revert do shows. Nothing is polled; the countdown ticks only while the panel is open and a revert waits.
//! What switches radios runs on a thread of its own: it starts programs and can wait for a lock.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use autark_airplane::{Airplane, Error, Status};
use autark_common::watch::{self, Watch};
use gtk::prelude::*;
use gtk::{gio, glib};

use super::state;
use super::tile::TileView;
use crate::shared::Shared;
use crate::speak;

/// The panel's page that asks before the radios go off.
pub const PAGE: &str = "airplane";

/// Airplane mode as every monitor's bar shows it.
pub struct Hub {
    air: Arc<Airplane>,
    status: Shared<Status>,
    /// While a thread is switching radios.
    busy: Shared<bool>,
    watch: RefCell<Option<Watch>>,
}

thread_local!(static HUB: OnceCell<Option<Rc<Hub>>> = const { OnceCell::new() });

/// None without a `HOME` to find the state in.
pub fn hub() -> Option<Rc<Hub>> {
    HUB.with(|hub| {
        hub.get_or_init(|| match Airplane::system() {
            Ok(air) => Some(Hub::new(air)),
            Err(err) => {
                eprintln!("control: airplane: {err}");
                None
            }
        })
        .clone()
    })
}

fn read(air: &Airplane) -> Status {
    air.status().unwrap_or_else(|err| {
        eprintln!("control: airplane: {err}");
        Status { on: false, trial_left: None, pending: Vec::new() }
    })
}

impl Hub {
    fn new(air: Airplane) -> Rc<Self> {
        let hub = Rc::new(Self {
            status: Shared::new(read(&air)),
            busy: Shared::new(false),
            air: Arc::new(air),
            watch: RefCell::default(),
        });
        // The monitor needs the folder.
        if let Err(err) = std::fs::create_dir_all(&hub.air.state) {
            eprintln!("control: airplane: {}: {err}", hub.air.state.display());
        }
        let weak = Rc::downgrade(&hub);
        *hub.watch.borrow_mut() = Some(watch::files(&[hub.air.state.join("airplane")], move || {
            if let Some(hub) = weak.upgrade() {
                hub.refresh();
            }
        }));
        // What a trial's timer could not do: the laptop has rebooted since.
        hub.run(Airplane::recover, |result| {
            if let Err(err) = result {
                eprintln!("control: airplane: {err}");
            }
        });
        hub
    }

    /// Shows the state as it is now, unless a change is half way: `run` shows it when it is over.
    fn refresh(&self) {
        if !self.busy.get() {
            self.status.set(read(&self.air));
        }
    }

    /// Runs `work` on a thread of its own, with nothing to click until `then` has its result.
    fn run<T: Send + 'static>(
        self: &Rc<Self>,
        work: impl FnOnce(&Airplane) -> T + Send + 'static,
        then: impl FnOnce(T) + 'static,
    ) {
        self.busy.set(true);
        let (hub, air) = (self.clone(), self.air.clone());
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || work(&air)).await;
            hub.busy.set(false);
            hub.refresh();
            match result {
                Ok(result) => then(result),
                Err(_) => eprintln!("control: airplane: stopped half way; run: autark-airplane status"),
            }
        });
    }
}

/// The plane the bar shows while airplane mode is on.
pub fn glyph(hub: Option<&Rc<Hub>>) -> gtk::Image {
    let image = gtk::Image::from_icon_name("lucide-plane-symbolic");
    image.set_pixel_size(14);
    image.add_css_class("icon");
    image.set_valign(gtk::Align::Center);
    image.set_visible(false);
    speak::name(&image, "Airplane mode is on");
    let Some(hub) = hub else { return image };
    hub.status.watch(&image, |image, status| {
        image.set_visible(status.on);
        let says = if status.trial_left.is_some() {
            "Airplane mode is on; the radios come back unless you keep it"
        } else {
            "Airplane mode is on"
        };
        image.set_tooltip_text(Some(says));
        speak::name(image, says);
    });
    image
}

/// The Control Center's airplane tile, with its page and the line under the tiles.
pub struct AirplaneTile {
    pub view: Rc<TileView>,
    /// Under the tiles: the countdown and "Keep on", what is waited for and "Stop waiting", or why something didn't go.
    pub under: gtk::Box,
    line: gtk::Label,
    keep: gtk::Button,
    stop: gtk::Button,
    question: gtk::Label,
    /// On the page: why the radios were not switched off.
    problem: gtk::Label,
    turn_on: gtk::Button,
    cancel: gtk::Button,
    /// Whether the question shown warned of a session from afar, which the answer then goes ahead with.
    warned: Cell<bool>,
    error: RefCell<Option<String>>,
    open: Cell<bool>,
    counting: Cell<bool>,
    tick: RefCell<Option<glib::SourceId>>,
    stack: glib::WeakRef<gtk::Stack>,
    hub: Rc<Hub>,
    relayout: Box<dyn Fn()>,
}

fn text(class: &str) -> gtk::Label {
    let label = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(34).build();
    label.add_css_class(class);
    label
}

fn button(label: &str, class: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class(class);
    button
}

impl AirplaneTile {
    /// Adds the page to `stack`; `relayout` puts the tiles back in order when this one comes or goes.
    pub fn new(hub: Rc<Hub>, stack: &gtk::Stack, back: gtk::Button, relayout: impl Fn() + 'static) -> Rc<Self> {
        let view = Rc::new(TileView::new("lucide-plane-symbolic", "Airplane"));
        let line = text("control-airplane-line");
        let keep = button("Keep on", "control-airplane-button");
        let stop = button("Stop waiting", "control-airplane-button");
        let under = gtk::Box::new(gtk::Orientation::Vertical, 6);
        under.append(&line);
        under.append(&keep);
        under.append(&stop);
        under.set_visible(false);

        let page = gtk::Box::new(gtk::Orientation::Vertical, 10);
        page.add_css_class("control-panel");
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        head.append(&back);
        page.append(&head);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
        content.add_css_class("control-airplane-page");
        let title = text("heading");
        title.set_label("Turn on airplane mode?");
        let question = text("control-airplane-question");
        let problem = text("control-airplane-line");
        problem.set_visible(false);
        let answers = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        answers.set_halign(gtk::Align::End);
        let cancel = button("Cancel", "control-airplane-button");
        let turn_on = button("Turn on", "join");
        answers.append(&cancel);
        answers.append(&turn_on);
        content.append(&title);
        content.append(&question);
        content.append(&problem);
        content.append(&answers);
        page.append(&content);
        stack.add_named(&page, Some(PAGE));

        let tile = Rc::new(Self {
            view,
            under,
            line,
            keep,
            stop,
            question,
            problem,
            turn_on,
            cancel,
            warned: Cell::new(false),
            error: RefCell::default(),
            open: Cell::new(false),
            counting: Cell::new(false),
            tick: RefCell::default(),
            stack: stack.downgrade(),
            hub,
            relayout: Box::new(relayout),
        });
        tile.view.show(None);
        tile.wire();
        tile
    }

    fn wire(self: &Rc<Self>) {
        let on_click = |button: &gtk::Button, act: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(tile) = weak.upgrade() {
                    act(&tile);
                }
            });
        };
        on_click(&self.view.button, Self::clicked);
        on_click(&self.turn_on, Self::turn_on);
        on_click(&self.cancel, |tile| tile.leave_page());
        on_click(&self.keep, |tile| tile.act(Airplane::keep, |result| result.err().map(|err| err.sentence())));
        on_click(&self.stop, |tile| tile.act(Airplane::stop_waiting, |result| result.err().map(|err| err.sentence())));

        let weak = Rc::downgrade(self);
        self.hub.status.watch(&self.view.button, move |_, status| {
            if let Some(tile) = weak.upgrade() {
                tile.show(status);
            }
        });
        let weak = Rc::downgrade(self);
        self.hub.busy.watch(&self.view.button, move |_, busy| {
            if let Some(tile) = weak.upgrade() {
                for button in [&tile.view.button, &tile.keep, &tile.stop, &tile.turn_on] {
                    button.set_sensitive(!busy);
                }
            }
        });
    }

    /// The tile: off at once, and on only after the page has asked.
    fn clicked(self: &Rc<Self>) {
        if !read(&self.hub.air).on {
            self.ask();
            return;
        }
        self.act(Airplane::off, |result| match result {
            // Radios that are not there are said by the line, as waited for.
            Ok(_) | Err(Error::NotOn) => None,
            Err(err) => Some(err.sentence()),
        });
    }

    fn ask(self: &Rc<Self>) {
        let why = self.hub.air.remote();
        self.question.set_label(&autark_airplane::question(&self.hub.air.drops(), &why));
        self.warned.set(!why.is_empty());
        self.problem.set_visible(false);
        if let Some(stack) = self.stack.upgrade() {
            stack.set_visible_child_name(PAGE);
        }
    }

    fn leave_page(&self) {
        if let Some(stack) = self.stack.upgrade()
            && stack.visible_child_name().as_deref() == Some(PAGE)
        {
            stack.set_visible_child_name(super::MAIN);
        }
    }

    fn turn_on(self: &Rc<Self>) {
        let confirmed = self.warned.get();
        self.problem.set_visible(false);
        self.error.take();
        let weak = Rc::downgrade(self);
        self.hub.run(
            move |air| air.on(confirmed),
            move |result| {
                let Some(tile) = weak.upgrade() else { return };
                match result {
                    Ok(_) => tile.leave_page(),
                    // Someone connected while the question was up: ask again, with that in it.
                    Err(Error::Remote(_)) => tile.ask(),
                    Err(err) => {
                        tile.problem.set_label(&err.sentence());
                        tile.problem.set_visible(true);
                    }
                }
            },
        );
    }

    /// Does `work`, and shows under the tiles what `problem` makes of its result.
    fn act<T: Send + 'static>(
        self: &Rc<Self>,
        work: impl FnOnce(&Airplane) -> T + Send + 'static,
        problem: impl FnOnce(T) -> Option<String> + 'static,
    ) {
        self.error.take();
        let weak: Weak<Self> = Rc::downgrade(self);
        self.hub.run(work, move |result| {
            let Some(tile) = weak.upgrade() else { return };
            *tile.error.borrow_mut() = problem(result);
            tile.hub.refresh();
        });
    }

    fn show(self: &Rc<Self>, status: &Status) {
        let air = &self.hub.air;
        let radios = air.radios().unwrap_or_default();
        let shown = self.view.button.get_visible();
        self.view.show(state::airplane_tile(status, !radios.is_empty()).as_ref());
        if self.view.button.get_visible() != shown {
            (self.relayout)();
        }

        let on_anyway: Vec<String> = radios
            .iter()
            .filter(|radio| !radio.soft_blocked && !radio.hard_blocked)
            .map(|radio| format!("{} ({})", radio.label(), radio.name))
            .collect();
        let named = Status {
            pending: status.pending.iter().map(|name| air.waiting_label(name)).collect(),
            ..*status
        };
        let error = self.error.borrow().clone();
        let lines: Vec<String> = error.into_iter().chain(state::airplane_note(&named, &on_anyway)).collect();
        self.line.set_label(&lines.join("\n"));
        self.under.set_visible(!lines.is_empty());
        self.keep.set_visible(status.trial_left.is_some_and(|left| left > 0));
        self.stop.set_visible(!status.pending.is_empty());

        self.counting.set(status.trial_left.is_some_and(|left| left > 0));
        self.count();
    }

    /// Ticks the countdown, while there is one and the panel is open to see it.
    fn count(self: &Rc<Self>) {
        if !(self.open.get() && self.counting.get()) || self.tick.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_seconds_local(1, move || {
            let Some(tile) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            tile.hub.refresh();
            if tile.counting.get() {
                return glib::ControlFlow::Continue;
            }
            tile.tick.take();
            glib::ControlFlow::Break
        });
        *self.tick.borrow_mut() = Some(id);
    }

    /// The panel opens or closes.
    pub fn set_open(self: &Rc<Self>, open: bool) {
        self.open.set(open);
        if let Some(tick) = self.tick.take() {
            tick.remove();
        }
        if open {
            self.hub.refresh();
        } else {
            // What went wrong was for this opening of the panel.
            self.error.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use autark_airplane::{FakeRfkill, FileTimer, Timer};

    use super::*;

    fn put(root: &Path, path: &str, content: &str) {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }

    const HEADER: &str = "  sl  local_address rem_address   st\n";

    /// A fake laptop with Wi-Fi on and Bluetooth off: nothing here reaches a radio or systemd.
    fn fake_laptop(root: &Path, timer: Box<dyn Timer>) -> Airplane {
        for (index, kind, name, soft) in [(0, "bluetooth", "hci9", "1"), (1, "wlan", "phy9", "0")] {
            for (file, content) in [("type", kind), ("name", name), ("soft", soft), ("hard", "0")] {
                put(root, &format!("sys/class/rfkill/rfkill{index}/{file}"), content);
            }
        }
        put(root, "proc/net/tcp", HEADER);
        put(root, "proc/uptime", "1000.00 1.00\n");
        put(root, "dev/rfkill", "");
        Airplane {
            sys: root.join("sys"),
            proc: root.join("proc"),
            device: Box::new(FakeRfkill { device: root.join("dev/rfkill"), sys: root.join("sys") }),
            state: root.join("state"),
            ssh: false,
            timer,
        }
    }

    fn file_timer(root: &Path) -> Box<dyn Timer> {
        Box::new(FileTimer(root.join("timer")))
    }

    /// The bytes written to the fake device.
    fn written(root: &Path) -> usize {
        std::fs::read(root.join("dev/rfkill")).unwrap().len()
    }

    fn settle() {
        while glib::MainContext::default().iteration(false) {}
    }

    /// Runs the main loop until `done`.
    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < end, "never: {what}");
            settle();
            std::thread::sleep(Duration::from_millis(5));
        }
        settle();
    }

    /// A tile on its own stack, as the panel has it.
    fn tile(air: Airplane) -> (Rc<AirplaneTile>, gtk::Stack) {
        gtk::init().expect("a display");
        let stack = gtk::Stack::new();
        stack.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some(super::super::MAIN));
        let tile = AirplaneTile::new(Hub::new(air), &stack, gtk::Button::with_label("Back"), || {});
        wait_for("the recover at start", || tile.view.button.is_sensitive());
        (tile, stack)
    }

    fn page(stack: &gtk::Stack) -> String {
        stack.visible_child_name().unwrap_or_default().into()
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn airplane_asks_first_warns_a_session_from_afar_and_counts_down_until_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (tile, stack) = tile(fake_laptop(root, file_timer(root)));
        assert!(tile.view.button.is_visible() && !tile.under.is_visible());

        tile.view.button.emit_clicked();
        assert_eq!(page(&stack), PAGE);
        assert!(tile.question.label().contains("Wi-Fi (phy9)") && !tile.question.label().contains("cut off"));
        tile.cancel.emit_clicked();
        assert_eq!(page(&stack), super::super::MAIN);
        assert_eq!(written(root), 0);

        // Someone comes in while the question is up: it is asked again, with that in it.
        tile.view.button.emit_clicked();
        put(root, "proc/net/tcp", &format!("{HEADER}   0: 0A0200C0:0016 140200C0:C000 01\n"));
        tile.turn_on.emit_clicked();
        wait_for("the warning", || tile.question.label().contains("cut off"));
        assert_eq!((page(&stack).as_str(), written(root)), (PAGE, 0));

        tile.turn_on.emit_clicked();
        wait_for("airplane mode", || page(&stack) != PAGE && tile.view.button.is_sensitive());
        assert_eq!(written(root), 16, "both radios blocked");
        assert!(tile.view.button.has_css_class("on"));
        assert!(tile.under.is_visible() && tile.keep.get_visible() && !tile.stop.get_visible());
        assert!(tile.line.label().contains("in 120 s"), "{}", tile.line.label());

        // Time passes while the panel is open.
        tile.set_open(true);
        put(root, "proc/uptime", "1060.00 1.00\n");
        wait_for("the countdown", || tile.line.label().contains("in 60 s"));
        put(root, "proc/uptime", "1200.00 1.00\n");
        wait_for("the time being up", || tile.line.label() == "The radios are coming back.");
        assert!(!tile.keep.get_visible());
        assert!(tile.tick.borrow().is_none(), "nothing left to count");
        put(root, "proc/uptime", "1000.00 1.00\n");
        tile.set_open(false);
        tile.set_open(true);
        assert!(tile.tick.borrow().is_some());
        tile.set_open(false);
        assert!(tile.tick.borrow().is_none(), "a closed panel has no timer");

        tile.keep.emit_clicked();
        wait_for("kept", || !tile.under.is_visible() && tile.view.button.is_sensitive());
        assert!(tile.view.button.has_css_class("on"));

        // Off asks nothing, and what was off stays off.
        tile.view.button.emit_clicked();
        wait_for("off", || !tile.view.button.has_css_class("on") && tile.view.button.is_sensitive());
        assert_eq!(page(&stack), super::super::MAIN);
        assert_eq!(written(root), 24, "only Wi-Fi is switched back");
    }

    /// A laptop the revert isn't set up on.
    struct NotSetUp;

    impl Timer for NotSetUp {
        fn arm(&self, _: &str, _: u64) -> std::io::Result<()> {
            Err(std::io::Error::other("Run: systemctl --user enable autark-airplane.service"))
        }

        fn disarm(&self, _: &str) {}
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn airplane_that_cannot_be_reverted_says_why_on_the_page() {
        let dir = tempfile::tempdir().unwrap();
        let (tile, stack) = tile(fake_laptop(dir.path(), Box::new(NotSetUp)));
        tile.view.button.emit_clicked();
        tile.turn_on.emit_clicked();
        wait_for("the reason", || tile.problem.is_visible() && tile.view.button.is_sensitive());
        let why = tile.problem.label();
        assert!(why.contains("systemctl --user enable"), "{why}");
        // It ends with the command to copy, with nothing after it.
        assert!(why.starts_with("Couldn't") && why.ends_with("enable autark-airplane.service"), "{why}");
        assert_eq!((page(&stack).as_str(), written(dir.path())), (PAGE, 0));
        // Asked again, the old reason is gone.
        tile.cancel.emit_clicked();
        tile.view.button.emit_clicked();
        assert!(!tile.problem.is_visible());
    }

    /// A laptop whose revert takes until the test lets it go, as systemd may.
    struct SlowTimer(Mutex<mpsc::Receiver<()>>);

    impl Timer for SlowTimer {
        fn arm(&self, _: &str, _: u64) -> std::io::Result<()> {
            let _ = self.0.lock().unwrap().recv_timeout(Duration::from_secs(3));
            Ok(())
        }

        fn disarm(&self, _: &str) {}
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn airplane_switching_does_not_hold_the_main_loop() {
        let dir = tempfile::tempdir().unwrap();
        let (release, held) = mpsc::channel();
        let (tile, _stack) = tile(fake_laptop(dir.path(), Box::new(SlowTimer(Mutex::new(held)))));
        tile.view.button.emit_clicked();
        tile.turn_on.emit_clicked();
        settle();
        assert!(!tile.view.button.is_sensitive() && !tile.turn_on.is_sensitive());
        release.send(()).unwrap();
        wait_for("airplane mode", || tile.view.button.is_sensitive() && tile.view.button.has_css_class("on"));
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn airplane_shows_what_is_done_elsewhere_and_can_stop_waiting() {
        gtk::init().expect("a display");
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (tile, _stack) = tile(fake_laptop(root, file_timer(root)));
        let plane = glyph(Some(&tile.hub));
        assert!(!plane.get_visible());

        // The command line, say.
        let elsewhere = fake_laptop_again(root);
        elsewhere.on(false).unwrap();
        wait_for("the plane", || plane.get_visible() && tile.view.button.has_css_class("on"));

        assert_eq!(
            crate::speak::tree::name_of(&plane).as_deref(),
            Some("Airplane mode is on; the radios come back unless you keep it")
        );

        // Off from the tile with Wi-Fi gone: the line says it is waited for, and says it once.
        std::fs::remove_dir_all(root.join("sys/class/rfkill/rfkill1")).unwrap();
        tile.view.button.emit_clicked();
        wait_for("the plane to go", || !plane.get_visible() && tile.stop.get_visible() && tile.view.button.is_sensitive());
        assert_eq!(tile.line.label(), "Waiting to switch back on: Wi-Fi (phy9).");
        assert!(tile.under.is_visible() && !tile.keep.get_visible());

        tile.stop.emit_clicked();
        wait_for("no more waiting", || !tile.under.is_visible() && tile.view.button.is_sensitive());
        assert!(elsewhere.status().unwrap().pending.is_empty());
    }

    /// The same fake laptop, without putting its radios back to how they started.
    fn fake_laptop_again(root: &Path) -> Airplane {
        Airplane {
            sys: root.join("sys"),
            proc: root.join("proc"),
            device: Box::new(FakeRfkill { device: root.join("dev/rfkill"), sys: root.join("sys") }),
            state: root.join("state"),
            ssh: false,
            timer: file_timer(root),
        }
    }
}
