//! Spotlight-style launcher and clipboard history (Super+V).
//!
//! Runs once and stays resident: each later `autark-launcher` opens or closes it, so the
//! compositor binds Super+Space to that. `--daemon` starts it hidden, for login. `--clipboard` opens it on the clipboard history (Super+V), `--apps` opens it on the Apps view
//! (every installed app), or closes it if that is showing.

mod actions;
mod apps;
mod bus;
mod capsule;
mod clipboard;
mod convert;
mod emoji;
mod finder;
mod island;
mod search;
mod snippets;
mod speak;
mod url_clean;
mod windows;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use autark_common::motion::{self, Drive, SpringValue};
use autark_common::outside;
use search::{Hit, Icon, Index, Target};

fn main() -> glib::ExitCode {
    let daemon = std::env::args().any(|arg| arg == "--daemon");
    let apps = std::env::args().any(|arg| arg == "--apps");
    let clipboard = std::env::args().any(|arg| arg == "--clipboard");
    let power = std::env::args().any(|arg| arg == "--power");
    let app = gtk::Application::builder()
        .application_id("org.autark.Launcher")
        .build();
    app.connect_startup(|_| load_css());
    let launcher: Rc<RefCell<Option<Rc<Launcher>>>> = Rc::default();
    let get = {
        let launcher = launcher.clone();
        move |app: &gtk::Application| {
            launcher
                .borrow_mut()
                .get_or_insert_with(|| Launcher::new(app))
                .clone()
        }
    };
    // `--apps` opens or closes the Apps view, in the launcher already running if there is one.
    let toggle_apps = gio::SimpleAction::new("apps", None);
    toggle_apps.connect_activate({
        let (app, get) = (app.downgrade(), get.clone());
        move |_, _| {
            let Some(app) = app.upgrade() else { return };
            get(&app).toggle_apps();
        }
    });
    app.add_action(&toggle_apps);
    // `--clipboard` does the same for the clipboard history.
    let toggle_clipboard = gio::SimpleAction::new("clipboard", None);
    toggle_clipboard.connect_activate({
        let (app, get) = (app.downgrade(), get.clone());
        move |_, _| {
            let Some(app) = app.upgrade() else { return };
            get(&app).toggle_clipboard();
        }
    });
    app.add_action(&toggle_clipboard);
    // `--power` opens it on Log out (Super+Esc): Enter asks, Enter again logs out.
    let ask_power = gio::SimpleAction::new("power", None);
    ask_power.connect_activate({
        let (app, get) = (app.downgrade(), get.clone());
        move |_, _| {
            let Some(app) = app.upgrade() else { return };
            get(&app).show_power();
        }
    });
    app.add_action(&ask_power);
    // Started hidden, the first activation is the daemon's own and shows nothing.
    let skip = Cell::new(daemon || apps || clipboard || power);
    app.connect_activate(move |app| {
        let launcher = get(app);
        if !skip.replace(false) {
            launcher.toggle();
        }
    });
    if apps || clipboard || power {
        if let Err(err) = app.register(None::<&gio::Cancellable>) {
            eprintln!("launcher: {err}");
            return glib::ExitCode::FAILURE;
        }
        let action = if clipboard {
            "clipboard"
        } else if power {
            "power"
        } else {
            "apps"
        };
        app.activate_action(action, None);
        if app.is_remote() {
            // The call goes out before this exits; the app is left as it is rather than torn down unrun.
            if let Some(connection) = app.dbus_connection()
                && let Err(err) = connection.flush_sync(None::<&gio::Cancellable>)
            {
                eprintln!("launcher: {err}");
            }
            std::mem::forget(app);
            return glib::ExitCode::SUCCESS;
        }
    }
    // GTK would read our flags as files to open.
    app.run_with_args(&[] as &[&str])
}

thread_local! {
    /// The launcher the clipboard thread's wake-up goes to (the main thread's only).
    static CLIPPED: RefCell<std::rc::Weak<Launcher>> = RefCell::default();
}

struct Launcher {
    window: gtk::ApplicationWindow,
    dialog: gtk::Box,
    /// The field's row.
    header: gtk::Box,
    /// What is under the field: Frost's pane of glass.
    panel: gtk::Box,
    entry: gtk::Entry,
    /// The button to the Apps view and back: beside the field, or at Frost's panel's foot.
    browse: gtk::Button,
    results: gtk::Box,
    scroller: gtk::ScrolledWindow,
    /// Every installed app, shown in place of the results while `browsing`.
    grid: Rc<apps::Grid>,
    browsing: Cell<bool>,
    footer: gtk::Box,
    index: RefCell<Index>,
    /// What was copied (pins first), kept on disk; shown in place of the results while `clipping`.
    clips: RefCell<clipboard::History>,
    /// Tells `org.autark.Clipboard1` listeners that the history changed.
    bus: bus::Notifier,
    clipping: Cell<bool>,
    hits: RefCell<Vec<Hit>>,
    /// What a search of the home folder found for `found.0` (a query, as typed and lower-cased): shown with the results while
    /// that is still what is typed.
    found: RefCell<(String, Vec<finder::Found>)>,
    /// The text copied last, for a clean-link question to know the clipboard still holds what it asked about.
    last_copy: RefCell<String>,
    /// Set to end the home folder search that is running when another starts or the launcher hides.
    find_cancel: RefCell<Arc<AtomicBool>>,
    /// Whether `wtype` is there to type the paste that picking a snippet or an emoji ends with.
    can_paste: bool,
    /// The rows shown, each with its Enter box.
    rows: RefCell<Vec<(gtk::Box, gtk::Label)>>,
    selected: Cell<usize>,
    /// The action picked once that asks before it runs (restart, shut down, log out): picked again, it runs.
    armed: Cell<Option<actions::Action>>,
    /// The "esc" key in the field; Frost's capsule leaves it out.
    esc: gtk::Label,
    /// Frost's category chips, under the field once something is typed.
    chips: gtk::Box,
    /// Drawn in the Frost look (Spotlight) rather than Linen's.
    frost: Cell<bool>,
    pointer: RefCell<Pointer>,
    /// What the clipboard thread has handed over and the main loop has not taken yet.
    copies: RefCell<Option<Arc<clipboard::Inbox<clipboard::Change>>>>,
    /// Asks the clipboard thread what is on the clipboard.
    selection: clipboard::Selection,
    /// Which history entry is on the clipboard, for when it is cleared.
    held: RefCell<clipboard::Held>,
    /// Shared with the clipboard thread: while set, copies are not read.
    paused: Arc<AtomicBool>,
    /// The timer that deletes the next copy to grow too old.
    expiry: RefCell<Option<glib::SourceId>>,
    veil: Rc<Veil>,
    /// Frost: the surface that catches a click outside the panel, while it is open.
    catcher: RefCell<Option<outside::Catcher>>,
    /// The size and look the window's input region was last set for.
    region: Cell<Option<RegionKey>>,
}

impl Launcher {
    fn new(app: &gtk::Application) -> Rc<Self> {
        // Resident between openings.
        std::mem::forget(app.hold());

        let bus = bus::Notifier::default();
        let window = gtk::ApplicationWindow::new(app);
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some("autark-launcher"));
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.add_css_class("launcher");

        let search_icon = gtk::Image::from_icon_name("system-search-symbolic");
        search_icon.set_pixel_size(20);
        search_icon.add_css_class("search-icon");
        let entry = gtk::Entry::builder()
            .placeholder_text(SEARCH_NAME)
            .hexpand(true)
            .build();
        speak::name(&entry, SEARCH_NAME);
        let esc = gtk::Label::new(Some("esc"));
        esc.add_css_class("key");
        esc.set_valign(gtk::Align::Center);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        header.add_css_class("header");
        header.append(&search_icon);
        let browse = gtk::Button::from_icon_name("view-app-grid-symbolic");
        browse.add_css_class("browse");
        browse.set_valign(gtk::Align::Center);
        browse.set_tooltip_text(Some("All apps"));
        speak::name(&browse, BROWSE_NAME);
        header.append(&entry);
        header.append(&browse);
        header.append(&esc);

        let results = gtk::Box::new(gtk::Orientation::Vertical, 2);
        results.add_css_class("results");

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        footer.add_css_class("footer");
        for hint in ["↑↓ to move", "↵ to open"] {
            footer.append(&gtk::Label::new(Some(hint)));
        }
        footer.append(&gtk::Label::new(Some("Super + Space to toggle")));

        let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        chips.add_css_class("chips");
        chips.set_visible(false);

        let dialog = gtk::Box::new(gtk::Orientation::Vertical, 0);
        dialog.add_css_class("dialog");
        dialog.set_halign(gtk::Align::Center);
        dialog.set_valign(gtk::Align::Start);
        let capsule = capsule::Capsule::new(&header);
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.add_css_class("panel");
        dialog.append(&capsule);
        dialog.append(&panel);
        panel.append(&chips);
        // Long result lists scroll instead of running off small screens.
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(520)
            .child(&results)
            .build();
        panel.append(&scroller);
        // Built once the launcher is, as opening an app closes the launcher.
        let opener: Rc<RefCell<std::rc::Weak<Launcher>>> = Rc::default();
        let grid = apps::Grid::new({
            let opener = opener.clone();
            move |app| {
                if let Some(launcher) = opener.borrow().upgrade() {
                    launcher.launch(app);
                }
            }
        });
        panel.append(&grid.root);
        panel.append(&footer);
        let veil = Veil::new(&window, &capsule, &panel);

        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("backdrop");
        backdrop.append(&dialog);
        window.set_child(Some(&backdrop));

        let clips = clipboard::History::open(clipboard::default_dir());
        let paused = Arc::new(AtomicBool::new(clips.paused()));
        let launcher = Rc::new(Self {
            window,
            dialog: dialog.clone(),
            header,
            panel,
            entry,
            browse: browse.clone(),
            results,
            scroller,
            grid,
            browsing: Cell::new(false),
            footer,
            index: RefCell::new(Index::load()),
            clips: RefCell::new(clips),
            bus,
            clipping: Cell::new(false),
            hits: RefCell::default(),
            found: RefCell::default(),
            last_copy: RefCell::default(),
            find_cancel: RefCell::default(),
            can_paste: on_path("wtype"),
            rows: RefCell::default(),
            selected: Cell::new(0),
            armed: Cell::new(None),
            esc,
            chips,
            frost: Cell::new(false),
            pointer: RefCell::default(),
            copies: RefCell::default(),
            selection: clipboard::Selection::default(),
            held: RefCell::new(clipboard::Held::open(clipboard::held_file())),
            paused: paused.clone(),
            expiry: RefCell::default(),
            veil,
            catcher: RefCell::default(),
            region: Cell::new(None),
        });
        launcher.restyle(&autark_common::theme::look());
        *launcher.veil.hidden.borrow_mut() = Some(Rc::new({
            let launcher = Rc::downgrade(&launcher);
            move || {
                if let Some(launcher) = launcher.upgrade() {
                    launcher.hidden();
                }
            }
        }));
        // Which of the window takes the pointer follows its size, which the compositor gives and the results change.
        launcher.window.connect_realize({
            let launcher = Rc::downgrade(&launcher);
            move |window| {
                let Some(surface) = window.surface() else {
                    return;
                };
                let launcher = launcher.clone();
                surface.connect_layout(move |_, width, height| {
                    if let Some(launcher) = launcher.upgrade() {
                        launcher.layout(width, height);
                    }
                });
            }
        });
        autark_common::theme::on_change({
            let launcher = Rc::downgrade(&launcher);
            move |look| {
                if let Some(launcher) = launcher.upgrade() {
                    launcher.restyle(look);
                }
            }
        });
        bus::serve(&launcher.bus, {
            let launcher = Rc::downgrade(&launcher);
            move |request| {
                if let Some(launcher) = launcher.upgrade() {
                    launcher.serve_clipboard(request);
                }
            }
        });
        // What's copied arrives from a thread of its own, which wakes the main loop when there is something: no
        // timer looks for it meanwhile.
        let copies = clipboard::watch_clips(paused, launcher.selection.clone(), || {
            glib::MainContext::default().invoke(|| {
                if let Some(launcher) = CLIPPED.with(|clipped| clipped.borrow().upgrade()) {
                    launcher.take_copies();
                }
            });
        });
        *launcher.copies.borrow_mut() = Some(copies);
        // Copies that grew too old while the launcher was not running go now.
        launcher.expire();
        CLIPPED.with(|clipped| *clipped.borrow_mut() = Rc::downgrade(&launcher));
        *opener.borrow_mut() = Rc::downgrade(&launcher);
        browse.connect_clicked({
            let launcher = Rc::downgrade(&launcher);
            move |_| {
                if let Some(launcher) = launcher.upgrade() {
                    if launcher.browsing.get() {
                        launcher.leave_apps()
                    } else {
                        launcher.show_apps()
                    }
                }
            }
        });

        launcher.entry.connect_changed({
            let launcher = Rc::downgrade(&launcher);
            move |_| {
                if let Some(launcher) = launcher.upgrade() {
                    launcher.leave_apps();
                    launcher.search();
                }
            }
        });
        launcher.entry.connect_activate({
            let launcher = Rc::downgrade(&launcher);
            move |_| {
                if let Some(launcher) = launcher.upgrade() {
                    if launcher.browsing.get() {
                        launcher.grid.focus();
                    } else {
                        launcher.open(launcher.selected.get());
                    }
                }
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let launcher = Rc::downgrade(&launcher);
            move |_, key, _, modifiers| {
                let Some(launcher) = launcher.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
                let count = launcher.hits.borrow().len();
                match key {
                    gdk::Key::Escape => launcher.hide(),
                    gdk::Key::Return | gdk::Key::KP_Enter
                        if modifiers.contains(gdk::ModifierType::SHIFT_MASK)
                            && launcher.clipping.get() =>
                    {
                        launcher.open_as(launcher.selected.get(), true)
                    }
                    gdk::Key::p | gdk::Key::P if control && launcher.clipping.get() => {
                        launcher.pin_selected()
                    }
                    gdk::Key::d | gdk::Key::D if control && launcher.clipping.get() => {
                        launcher.forget_selected()
                    }
                    gdk::Key::Down if launcher.browsing.get() && launcher.entry.has_focus() => {
                        launcher.grid.focus()
                    }
                    _ if launcher.browsing.get() => return glib::Propagation::Proceed,
                    gdk::Key::Down
                        if down_opens_apps(&launcher.entry.text(), count, launcher.showing()) =>
                    {
                        launcher.show_apps()
                    }
                    gdk::Key::Down if count > 0 => {
                        launcher.select((launcher.selected.get() + 1) % count)
                    }
                    gdk::Key::Up if count > 0 => {
                        launcher.select((launcher.selected.get() + count - 1) % count)
                    }
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        });
        launcher.window.add_controller(keys);

        // A click outside the dialog closes the launcher.
        let outside = gtk::GestureClick::new();
        outside.connect_released({
            let (launcher, dialog) = (Rc::downgrade(&launcher), dialog.downgrade());
            move |_, _, x, y| {
                let (Some(launcher), Some(dialog)) = (launcher.upgrade(), dialog.upgrade()) else {
                    return;
                };
                let inside = dialog
                    .compute_bounds(&launcher.window)
                    .is_some_and(|bounds| {
                        bounds.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
                    });
                if !inside {
                    launcher.hide();
                }
            }
        });
        backdrop.add_controller(outside);
        // Where the pointer is, seen before the rows see it, so a row knows whether it moved.
        let tracking = gtk::EventControllerMotion::new();
        tracking.set_propagation_phase(gtk::PropagationPhase::Capture);
        let track = |launcher: std::rc::Weak<Launcher>| {
            move |_: &gtk::EventControllerMotion, x: f64, y: f64| {
                if let Some(launcher) = launcher.upgrade() {
                    launcher.pointer.borrow_mut().at(x, y);
                }
            }
        };
        tracking.connect_enter(track(Rc::downgrade(&launcher)));
        tracking.connect_motion(track(Rc::downgrade(&launcher)));
        launcher.window.add_controller(tracking);
        launcher
    }

    /// Takes what the clipboard thread handed over: a batch, of which only the latest copy is cleaned (an older one is
    /// no longer on the clipboard). A copy the clipboard is cleared of soon after is forgotten; one held when its app
    /// closes is put back on it from the history, as is one that goes later without a word on why. One that is cleared
    /// while its app is open is not.
    fn take_copies(self: &Rc<Self>) {
        let batch = self
            .copies
            .borrow()
            .as_ref()
            .map(|inbox| inbox.take())
            .unwrap_or_default();
        let newest = batch
            .iter()
            .rposition(|change| matches!(change, clipboard::Change::Copied(..)));
        let any = !batch.is_empty();
        let latest = batch.len().saturating_sub(1);
        for (index, change) in batch.into_iter().enumerate() {
            // Something was copied since: that is on the clipboard, and stays.
            let superseded = index < latest;
            let step = self.held.borrow_mut().step(change);
            match step {
                clipboard::Step::Keep(copy) => {
                    if let Some(id) = self.arrived(copy, Some(index) == newest) {
                        self.held.borrow_mut().kept(id);
                    }
                }
                clipboard::Step::Cleared(id) => {
                    self.forget_cleared(&id);
                }
                clipboard::Step::Gone(id) => {
                    if !self.forget_cleared(&id) && !superseded {
                        self.offer_again(&id);
                    }
                }
                clipboard::Step::Restore(id) if !superseded => self.offer_again(&id),
                clipboard::Step::Restore(_) => {}
                clipboard::Step::Nothing => {}
            }
        }
        if any {
            self.expire();
        }
        if any && self.clipping.get() && self.is_open() {
            self.search();
        }
    }

    /// Puts `id` back on the clipboard, which has lost it.
    fn offer_again(&self, id: &str) {
        if let Err(err) = clipboard::offer_again(&self.clips.borrow(), id) {
            eprintln!("launcher: offering the last copy again: {err}");
        }
    }

    /// Forgets `id` if it was copied just now: the clipboard was cleared of it. Returns whether it went.
    fn forget_cleared(&self, id: &str) -> bool {
        match self.clips.borrow_mut().forget_cleared(id, clipboard::now()) {
            Ok(gone) => {
                if gone {
                    self.bus.changed();
                }
                gone
            }
            Err(err) => {
                eprintln!("launcher: saving the clipboard history: {err}");
                false
            }
        }
    }

    /// Deletes the copies that have grown too old, and sets a timer for the next one. The timer is at most ten minutes
    /// away: a sleeping laptop's timers stand still while its clock goes on.
    fn expire(self: &Rc<Self>) {
        let now = clipboard::now();
        match self.clips.borrow_mut().expire(now) {
            Ok(true) => {
                self.bus.changed();
                if self.clipping.get() && self.is_open() {
                    self.search();
                }
            }
            Ok(false) => {}
            Err(err) => eprintln!("launcher: saving the clipboard history: {err}"),
        }
        if let Some(timer) = self.expiry.take() {
            timer.remove();
        }
        let Some(due) = self.clips.borrow().next_expiry() else {
            return;
        };
        let wait = due.saturating_sub(now).clamp(1, 600);
        let launcher = Rc::downgrade(self);
        let timer = glib::timeout_add_seconds_local_once(wait as u32, move || {
            if let Some(launcher) = launcher.upgrade() {
                // This timer has run, so it is not to be removed again.
                launcher.expiry.take();
                launcher.expire();
            }
        });
        *self.expiry.borrow_mut() = Some(timer);
    }

    /// Pauses the history, or takes it up again.
    fn set_paused(&self, paused: bool) -> Result<(), String> {
        self.paused.store(paused, Ordering::SeqCst);
        let saved = self.clips.borrow_mut().set_paused(paused);
        self.clipboard_placeholder();
        saved.map_err(|err| format!("the pause holds until the launcher restarts: {err}"))
    }

    fn toggle(self: &Rc<Self>) {
        if self.is_open() {
            self.hide();
            return;
        }
        self.index.borrow_mut().refresh();
        self.leave_clipboard();
        self.entry.set_text("");
        self.search();
        self.reshape();
        // Taken back from a launcher that was still on its way out.
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        if self.frost.get() {
            // The field takes the Island's place: nothing of the Island may show round it.
            island::quiet(true);
        }
        self.catch();
        self.veil.open();
        self.window.present();
        self.entry.grab_focus();
    }

    /// Whether the launcher is open: shown, and not on its way out.
    fn is_open(&self) -> bool {
        self.veil.is_open()
    }

    /// Frost: puts the surface that catches a click outside the panel under it, until the panel starts to close.
    /// (Linen's backdrop is the whole window, and takes that click itself.)
    fn catch(self: &Rc<Self>) {
        if !self.frost.get() || self.catcher.borrow().is_some() {
            return;
        }
        let launcher = Rc::downgrade(self);
        *self.catcher.borrow_mut() = Some(outside::Catcher::new(
            move || {
                let launcher = launcher.clone();
                // Not from inside the click: closing takes the surface away.
                outside::later(move || {
                    if let Some(launcher) = launcher.upgrade() {
                        launcher.hide();
                    }
                });
            },
            0,
            Vec::new(),
            self.window
                .surface()
                .and_then(|surface| WidgetExt::display(&self.window).monitor_at_surface(&surface))
                .as_ref(),
        ));
    }

    /// The window has this size (in Frost, the field, the panel and room for its shadow): which of it takes the pointer,
    /// and what the surface behind it leaves out. Only when something changed, as a surface says its size every frame.
    fn layout(&self, width: i32, height: i32) {
        let frost = self.frost.get();
        let key = ((width, height), frost);
        if self.region.replace(Some(key)) == Some(key) {
            return;
        }
        let Some(surface) = self.window.surface() else {
            return;
        };
        let (x, y, w, h) = if frost {
            let dialog = frost_dialog((width, height));
            if let Some(catcher) = &*self.catcher.borrow() {
                catcher.set_hole_now(width, &[dialog]);
            }
            dialog
        } else {
            (0, 0, width, height)
        };
        surface.set_input_region(Some(&gtk::cairo::Region::create_rectangle(
            &gtk::cairo::RectangleInt::new(x, y, w, h),
        )));
    }

    /// The window is hidden: the view goes back to results.
    fn hidden(&self) {
        self.armed.set(None);
        self.leave_clipboard();
        self.leave_apps();
        // Only now that the field is gone, so that no banner shows while it shrinks.
        island::quiet(false);
        self.region.set(None);
    }

    /// Follows the look: Frost's Spotlight or Linen's panel.
    fn restyle(self: &Rc<Self>, look: &autark_common::theme::Look) {
        let frost = look.theme.design == autark_common::theme::Design::Frost;
        self.frost.set(frost);
        for (widget, class) in [
            (self.window.upcast_ref::<gtk::Widget>(), "frost"),
            (self.entry.upcast_ref(), "display"),
        ] {
            if frost {
                widget.add_css_class(class);
            } else {
                widget.remove_css_class(class);
            }
        }
        self.esc.set_visible(!frost);
        self.veil.set_frost(frost);
        // Frost's field holds the search sign and what is typed, and nothing else.
        let in_header = self.browse.parent().as_ref() == Some(self.header.upcast_ref());
        if frost && in_header {
            self.header.remove(&self.browse);
            self.footer.append(&self.browse);
        } else if !frost && !in_header {
            self.footer.remove(&self.browse);
            self.header
                .insert_child_after(&self.browse, Some(&self.entry));
        }
        self.browse.set_hexpand(frost);
        self.browse.set_halign(if frost {
            gtk::Align::End
        } else {
            gtk::Align::Fill
        });
        // Frost's rows touch, as drawn.
        self.results.set_spacing(if frost { 0 } else { 2 });
        self.arrange();
        if self.is_open() {
            self.search();
        }
    }

    /// What the panel shows in place of results.
    fn showing(&self) -> Showing {
        if self.browsing.get() {
            Showing::Apps
        } else if self.clipping.get() {
            Showing::Clipboard
        } else {
            Showing::Results
        }
    }

    /// Shows the parts under the field that the look and the state call for (see [`shape`]).
    fn reshape(&self) {
        let showing = self.showing();
        let shape = shape(
            self.frost.get(),
            !self.entry.text().trim().is_empty(),
            showing,
        );
        // Frost's panel has no empty band where there is nothing to list; Linen keeps its own.
        let listed = !self.frost.get() || self.results.get_visible();
        self.scroller.set_visible(
            shape.results && listed && matches!(showing, Showing::Results | Showing::Clipboard),
        );
        self.chips.set_visible(shape.chips);
        self.footer.set_visible(shape.footer);
        // Frost's empty field is the capsule alone.
        self.panel.set_visible(!shape.field_only);
        self.fit();
    }

    /// Frost's window is as tall as what it holds. GTK grows a window that has been shown before only up to what it
    /// cannot do without, so from the second opening on a list that grew stayed cut to a few rows: it is told.
    fn fit(&self) {
        let height = match self.window.child() {
            Some(content) if self.frost.get() => content.measure(gtk::Orientation::Vertical, -1).1,
            _ => -1,
        };
        self.window.set_default_size(-1, height);
    }

    /// Frost's window is the field and the panel with room for its shadow, at the screen's very top and over the bar;
    /// Linen's is the whole screen, behind its dim.
    fn arrange(&self) {
        let frost = self.frost.get();
        for edge in [Edge::Left, Edge::Right, Edge::Bottom] {
            self.window.set_anchor(edge, !frost);
        }
        self.window.set_anchor(Edge::Top, true);
        self.window.set_exclusive_zone(if frost { -1 } else { 0 });
        let room = if frost { SHADOW } else { 0 };
        self.dialog
            .set_margin_top(if frost { capsule::TOP } else { 0 });
        self.dialog.set_margin_bottom(room);
        self.dialog.set_margin_start(room);
        self.dialog.set_margin_end(room);
    }

    /// Opens the launcher on the clipboard history, or closes it if that is what shows.
    fn toggle_clipboard(self: &Rc<Self>) {
        if self.is_open() && self.clipping.get() {
            self.hide();
            return;
        }
        if !self.is_open() {
            self.toggle();
        }
        self.leave_apps();
        self.clipping.set(true);
        self.clipboard_placeholder();
        self.entry.set_text("");
        self.search();
        self.entry.grab_focus();
    }

    /// What the field says on the clipboard history: how to use it, or that copies are not being kept.
    fn clipboard_placeholder(&self) {
        if !self.clipping.get() {
            return;
        }
        speak::name(&self.entry, "Search the clipboard history");
        self.entry
            .set_placeholder_text(Some(if self.clips.borrow().paused() {
                "History paused: new copies are not kept · ^P pin · ^D forget"
            } else {
                "Search the clipboard · ⇧↵ plain · ^P pin · ^D forget"
            }));
    }

    /// Back to searching apps, files and actions.
    fn leave_clipboard(&self) {
        if self.clipping.replace(false) {
            self.entry.set_placeholder_text(Some(SEARCH_NAME));
            speak::name(&self.entry, SEARCH_NAME);
        }
    }

    /// A copy has arrived. A link with tracking parameters is cleaned (Clean URL, see `url_clean`) when it is the latest copy:
    /// on its own, so that what the history keeps and what is on the clipboard is the clean link, or after a question in a
    /// notification; `off` leaves it.
    fn arrived(self: &Rc<Self>, copy: clipboard::Incoming, latest: bool) -> Option<String> {
        // A picture (or anything not text) copied after a link: a yes to the link's question must not overwrite it.
        if latest && !matches!(copy, clipboard::Incoming::Text(_)) {
            self.last_copy.replace(String::new());
        }
        if latest
            && let clipboard::Incoming::Text(text) = &copy
            && let mode = url_clean::Settings::load().clean_url
            && mode != url_clean::Mode::Off
            && let Some(cleaned) = url_clean::clean(text, &url_clean::Trackers::load())
        {
            match mode {
                url_clean::Mode::Auto => match clipboard::copy_text(&cleaned.text) {
                    // What comes back from the clipboard is the clean link, and is kept as such.
                    Ok(()) => return self.remember(clipboard::Incoming::Text(cleaned.text)),
                    Err(err) => eprintln!("launcher: cleaning a link: {err}"),
                },
                url_clean::Mode::Ask => self.ask_to_clean(text.clone(), cleaned),
                url_clean::Mode::Off => {}
            }
        }
        self.remember(copy)
    }

    /// Asks in a notification whether to clean the link `original`; if so, and the clipboard still holds it, puts the clean
    /// one there.
    fn ask_to_clean(self: &Rc<Self>, original: String, cleaned: url_clean::Cleaned) {
        let (summary, body) = url_clean::question(&cleaned);
        let launcher = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            match url_clean::ask(&summary, &body).await {
                Ok(true) => {
                    let Some(launcher) = launcher.upgrade() else {
                        return;
                    };
                    if *launcher.last_copy.borrow() != original {
                        return;
                    }
                    if let Err(err) = clipboard::copy_text(&cleaned.text) {
                        eprintln!("launcher: cleaning a link: {err}");
                    }
                }
                Ok(false) => {}
                Err(err) => eprintln!("launcher: asking about a link: {err}"),
            }
        });
    }

    /// Keeps a copy at the front of the history, once however many times it's copied. Returns its id when it is kept.
    fn remember(&self, copy: clipboard::Incoming) -> Option<String> {
        if let clipboard::Incoming::Text(text) = &copy {
            self.last_copy.replace(text.clone());
        }
        match self.clips.borrow_mut().add(copy, clipboard::now()) {
            Ok(Some(id)) => {
                self.bus.changed();
                Some(id)
            }
            Ok(None) => None,
            Err(err) => {
                eprintln!("launcher: saving the clipboard history: {err}");
                None
            }
        }
    }

    /// Answers a call on `org.autark.Clipboard1`. A call that changes the history says so afterwards (a read or a copy
    /// does not: the copy comes back as a new copy of its own).
    fn serve_clipboard(self: &Rc<Self>, request: bus::Request) {
        use bus::Request;
        let nothing = |done: Result<(), String>| done.map(|()| String::new());
        let (reply, answer, changes) = match request {
            // The clipboard thread answers this one.
            Request::Selection(reply) => {
                return self
                    .selection
                    .ask(|number, private| reply.send(Ok(format!("{number} {private}"))));
            }
            Request::List(reply) => (reply, Ok(self.clips.borrow().listing()), false),
            Request::Paused(reply) => (reply, Ok(self.clips.borrow().paused().to_string()), false),
            Request::SetPaused(paused, reply) => (reply, nothing(self.set_paused(paused)), true),
            Request::Copy(id, reply) => (
                reply,
                nothing(clipboard::copy_clip(&self.clips.borrow(), &id, false)),
                false,
            ),
            Request::Pin(id, pinned, reply) => (
                reply,
                nothing(
                    self.clips
                        .borrow_mut()
                        .set_pinned(&id, pinned, clipboard::now()),
                ),
                true,
            ),
            Request::Delete(id, reply) => (
                reply,
                nothing(
                    self.clips
                        .borrow_mut()
                        .remove(&id)
                        .map_err(|err| err.to_string()),
                ),
                true,
            ),
            Request::Clear(reply) => (
                reply,
                nothing(
                    self.clips
                        .borrow_mut()
                        .clear_unpinned()
                        .map(drop)
                        .map_err(|err| err.to_string()),
                ),
                true,
            ),
        };
        if changes {
            self.bus.changed();
            self.expire();
            if self.clipping.get() && self.is_open() {
                self.search();
            }
        }
        reply.send(answer);
    }

    /// The history as results, pinned first, filtered by what's typed.
    fn clip_hits(&self, query: &str) -> Vec<Hit> {
        let now = clipboard::now();
        let clips = self.clips.borrow();
        clips
            .view(query)
            .into_iter()
            .map(|clip| {
                let icon = match &clip.content {
                    clipboard::Content::Image { .. } => clips
                        .image_path(&clip.id)
                        .map(|path| gio::FileIcon::new(&gio::File::for_path(path)))
                        .map_or(Icon::Glyph("image-x-generic-symbolic"), |icon| {
                            Icon::Gicon(icon.upcast())
                        }),
                    clipboard::Content::Files { .. } => Icon::Glyph("folder-documents-symbolic"),
                    clipboard::Content::Text { .. } => Icon::Glyph("edit-paste-symbolic"),
                };
                Hit {
                    group: search::Group::Clipboard,
                    title: clip.title(80),
                    detail: format!(
                        "{}{} · {}",
                        if clip.pinned { "Pinned · " } else { "" },
                        clip.detail(),
                        clipboard::ago(now.saturating_sub(clip.at))
                    ),
                    icon,
                    target: Target::Clip(clip.id.clone()),
                }
            })
            .collect()
    }

    /// The history entry the selected row shows.
    fn selected_clip(&self) -> Option<String> {
        match &self.hits.borrow().get(self.selected.get())?.target {
            Target::Clip(id) => Some(id.clone()),
            _ => None,
        }
    }

    /// Pins the selected copy, or lets go of its pin; the row stays selected where it moves to.
    fn pin_selected(self: &Rc<Self>) {
        let Some(id) = self.selected_clip() else {
            return;
        };
        let pinned = self.clips.borrow().get(&id).is_some_and(|clip| clip.pinned);
        if let Err(err) = self
            .clips
            .borrow_mut()
            .set_pinned(&id, !pinned, clipboard::now())
        {
            eprintln!("launcher: pinning: {err}");
        }
        self.bus.changed();
        self.expire();
        self.search();
        let moved = self
            .hits
            .borrow()
            .iter()
            .position(|hit| matches!(&hit.target, Target::Clip(shown) if *shown == id));
        if let Some(index) = moved {
            self.select(index);
        }
    }

    /// Takes the selected copy out of the history.
    fn forget_selected(self: &Rc<Self>) {
        let Some(id) = self.selected_clip() else {
            return;
        };
        let at = self.selected.get();
        if let Err(err) = self.clips.borrow_mut().remove(&id) {
            eprintln!("launcher: forgetting: {err}");
        }
        self.bus.changed();
        self.search();
        let last = self.hits.borrow().len().saturating_sub(1);
        self.select(at.min(last));
    }

    /// Opens the launcher on the Apps view, or closes it if that is what shows.
    fn toggle_apps(self: &Rc<Self>) {
        if self.is_open() && self.browsing.get() {
            self.hide();
            return;
        }
        if !self.is_open() {
            self.toggle();
        }
        self.show_apps();
    }

    fn show_apps(self: &Rc<Self>) {
        self.entry.set_text("");
        self.grid.fill(self.index.borrow().all_apps());
        self.browsing.set(true);
        self.dialog.add_css_class("browsing");
        self.scroller.set_visible(false);
        self.grid.root.set_visible(true);
        speak::name(&self.browse, "Back to search");
        self.reshape();
        self.entry.grab_focus();
    }

    /// Opens the launcher with "Log out" typed, which puts that action first.
    fn show_power(self: &Rc<Self>) {
        if !self.is_open() {
            self.toggle();
        }
        self.entry.set_text("Log out");
        self.entry.set_position(-1);
    }

    /// Back to results, as typing does.
    fn leave_apps(&self) {
        if !self.browsing.replace(false) {
            return;
        }
        self.dialog.remove_css_class("browsing");
        self.grid.root.set_visible(false);
        self.scroller.set_visible(true);
        speak::name(&self.browse, BROWSE_NAME);
        self.reshape();
    }

    fn hide(&self) {
        // A walk of the home folder that is still going is not wanted, and what it found is not kept.
        self.find_cancel.borrow().store(true, Ordering::Relaxed);
        *self.found.borrow_mut() = (String::new(), Vec::new());
        if self.frost.get() {
            // The keys go back at once: the field takes longer to shrink than a paste or a window switch waits.
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        // At once, so that a click while the field shrinks reaches what is under it.
        self.catcher.borrow_mut().take();
        // The window fades out; the view goes back to results (see `hidden`) once it has.
        self.veil.close();
    }

    /// Shows what the typed text finds, and starts looking for files by that name under the home folder.
    fn search(self: &Rc<Self>) {
        self.render(false);
        self.find_files();
    }

    /// Looks under the home folder for the typed name on a thread of its own, and shows what it finds when it is done, if that
    /// is still what is typed. A walk that is running is ended when another starts.
    fn find_files(self: &Rc<Self>) {
        let query = typed_name(&self.entry.text());
        if self.found.borrow().0 == query {
            return;
        }
        self.find_cancel.borrow().store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        *self.find_cancel.borrow_mut() = cancel.clone();
        *self.found.borrow_mut() = (String::new(), Vec::new());
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
        if query.chars().count() < 2 || self.showing() != Showing::Results {
            return;
        }
        let Some(home) = home else {
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let walk = {
                let (query, cancel) = (query.clone(), cancel.clone());
                move || finder::find(Path::new(&home), &query, &cancel)
            };
            let Ok(found) = gio::spawn_blocking(walk).await else {
                return;
            };
            let Some(launcher) = weak.upgrade() else {
                return;
            };
            // Another keystroke, or the launcher closing, made this one moot.
            if cancel.load(Ordering::Relaxed)
                || typed_name(&launcher.entry.text()) != query
                || launcher.showing() != Showing::Results
            {
                return;
            }
            *launcher.found.borrow_mut() = (query, found);
            launcher.render(true);
        });
    }

    /// Builds the rows for what is typed. `keep` leaves the selection where it is, as when files turn up while one reads.
    fn render(self: &Rc<Self>, keep: bool) {
        if !keep {
            self.armed.set(None);
        }
        let typed = !self.entry.text().trim().is_empty();
        let hits = if !shape(self.frost.get(), typed, self.showing()).results {
            // Frost's empty field is the field alone, as Spotlight's: nothing to open with Enter either.
            Vec::new()
        } else if self.clipping.get() {
            self.clip_hits(&self.entry.text())
        } else {
            let found = self.found.borrow();
            let found: &[finder::Found] = if found.0 == typed_name(&self.entry.text()) {
                &found.1
            } else {
                &[]
            };
            self.index.borrow().search(&self.entry.text(), found)
        };
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        let mut rows = Vec::new();
        for (index, hit) in hits.iter().enumerate() {
            if index == 0 || hits[index - 1].group != hit.group {
                let heading = gtk::Label::builder()
                    .label(group_heading(hit.group, self.frost.get()))
                    .xalign(0.0)
                    .build();
                heading.add_css_class("group");
                self.results.append(&heading);
            }
            let (row, open) = self.row(hit, index);
            self.results.append(&row);
            rows.push((row, open));
        }
        let query = self.entry.text();
        if hits.is_empty() && !query.trim().is_empty() {
            let empty = gtk::Label::new(Some(&format!("No matches for “{}”", query.trim())));
            empty.add_css_class("empty");
            self.results.append(&empty);
        }
        self.results
            .set_visible(self.results.first_child().is_some());
        self.fill_chips(&hits);
        self.pointer.borrow_mut().rows_changed();
        *self.rows.borrow_mut() = rows;
        let count = hits.len();
        let selected = if keep {
            // The selected item, not its row number: files found late are put above the actions.
            let at = self.selected.get();
            search::follow(self.hits.borrow().get(at), &hits)
                .unwrap_or(at.min(count.saturating_sub(1)))
        } else {
            0
        };
        *self.hits.borrow_mut() = hits;
        self.select(selected);
        self.reshape();
    }

    /// Frost's chips for `hits`: one per kind found, which moves the selection to its first row, and the clipboard.
    fn fill_chips(self: &Rc<Self>, hits: &[Hit]) {
        while let Some(child) = self.chips.first_child() {
            self.chips.remove(&child);
        }
        if !self.frost.get() {
            return;
        }
        for group in chips(hits.iter().map(|hit| hit.group)) {
            let chip = gtk::Button::with_label(chip_label(group));
            chip.add_css_class("chip");
            chip.set_focus_on_click(false);
            chip.connect_clicked({
                let launcher = Rc::downgrade(self);
                move |_| {
                    let Some(launcher) = launcher.upgrade() else {
                        return;
                    };
                    if group == search::Group::Clipboard {
                        launcher.toggle_clipboard();
                        return;
                    }
                    let first = launcher
                        .hits
                        .borrow()
                        .iter()
                        .position(|hit| hit.group == group);
                    if let Some(first) = first {
                        launcher.select(first);
                    }
                    launcher.entry.grab_focus();
                }
            });
            self.chips.append(&chip);
        }
    }

    /// The row for `hit`, and its Enter box.
    fn row(self: &Rc<Self>, hit: &Hit, index: usize) -> (gtk::Box, gtk::Label) {
        // Frost's row is one line, the detail at its right end.
        let frost = self.frost.get();
        let icon: gtk::Widget = match &hit.icon {
            Icon::Gicon(icon) => {
                let image = gtk::Image::from_gicon(icon);
                image.set_pixel_size(if frost { 28 } else { 32 });
                image.upcast()
            }
            Icon::Text(text) => {
                let label = gtk::Label::new(Some(text));
                label.add_css_class("emoji");
                let tile = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                tile.add_css_class("glyph");
                tile.set_valign(gtk::Align::Center);
                tile.set_homogeneous(true);
                tile.append(&label);
                tile.upcast()
            }
            Icon::Glyph(name) => {
                let image = gtk::Image::from_icon_name(name);
                image.set_pixel_size(18);
                let tile = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                tile.add_css_class("glyph");
                tile.set_valign(gtk::Align::Center);
                tile.set_homogeneous(true);
                tile.append(&image);
                tile.upcast()
            }
        };
        let asked = match hit.target {
            Target::Action(action) if self.armed.get() == Some(action) => Some(action),
            _ => None,
        };
        // Cut short and held to a width: a long window title once stretched the panel across the screen.
        let title = gtk::Label::builder()
            .label(&hit.title)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(if frost { 40 } else { 48 })
            .hexpand(frost)
            .build();
        title.add_css_class("title");
        let detail = gtk::Label::builder()
            .label(asked.map_or(hit.detail.as_str(), |action| action.question()))
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            // The two share the panel's width under Frost.
            .max_width_chars(if frost { 28 } else { 64 })
            .build();
        detail.add_css_class("detail");
        let text = if frost {
            gtk::Box::new(gtk::Orientation::Horizontal, 12)
        } else {
            gtk::Box::new(gtk::Orientation::Vertical, 0)
        };
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&title);
        text.append(&detail);
        let spoken = row_name(
            hit,
            asked.map_or(hit.detail.as_str(), |action| action.question()),
            asked.is_some(),
            self.can_paste,
        );
        let open = gtk::Label::new(Some(open_hint(
            &hit.target,
            asked.is_some(),
            self.can_paste,
            frost,
        )));
        // Frost draws it as a key, its own height in the row.
        open.set_valign(gtk::Align::Center);
        open.add_css_class("open");

        // A button to a screen reader, which can name it; the role is set as the box is made.
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .accessible_role(gtk::AccessibleRole::Button)
            .build();
        speak::name(&row, &spoken);
        row.add_css_class("row");
        row.append(&icon);
        row.append(&text);
        row.append(&open);

        // Choosing by hover waits for the pointer to move (see `Pointer`); the window saw where it is first.
        let hover = gtk::EventControllerMotion::new();
        let choose = |launcher: std::rc::Weak<Launcher>| {
            move |_: &gtk::EventControllerMotion, _: f64, _: f64| {
                if let Some(launcher) = launcher.upgrade()
                    && launcher.pointer.borrow().moved
                    && launcher.selected.get() != index
                {
                    launcher.select(index);
                }
            }
        };
        hover.connect_enter(choose(Rc::downgrade(self)));
        hover.connect_motion(choose(Rc::downgrade(self)));
        row.add_controller(hover);
        let click = gtk::GestureClick::new();
        click.connect_released({
            let launcher = Rc::downgrade(self);
            move |gesture, _, _, _| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                if let Some(launcher) = launcher.upgrade() {
                    launcher.open(index);
                }
            }
        });
        row.add_controller(click);
        (row, open)
    }

    fn select(&self, index: usize) {
        self.selected.set(index);
        for (position, (row, open)) in self.rows.borrow().iter().enumerate() {
            // Frost's details end at the panel's edge: only the selected row keeps room for its Enter box.
            if self.frost.get() {
                open.set_visible(position == index);
            }
            if position == index {
                row.add_css_class("selected");
                self.scroll_to(row);
            } else {
                row.remove_css_class("selected");
            }
        }
    }

    /// Keeps the selected row in view; the entry keeps the keyboard, so GTK won't scroll for us.
    fn scroll_to(&self, row: &gtk::Box) {
        let Some(bounds) = row.compute_bounds(&self.results) else {
            return;
        };
        let adjustment = self.scroller.vadjustment();
        let (top, bottom) = (
            f64::from(bounds.y()),
            f64::from(bounds.y() + bounds.height()),
        );
        if top < adjustment.value() {
            adjustment.set_value(top);
        } else if bottom > adjustment.value() + adjustment.page_size() {
            adjustment.set_value(bottom - adjustment.page_size());
        }
    }

    /// Starts an app, counts the opening for ranking, and closes the launcher.
    fn launch(&self, app: &gio::AppInfo) {
        let context = WidgetExt::display(&self.window).app_launch_context();
        autark_common::launch::launch_app_later("launcher", app, &context);
        self.index.borrow_mut().opened(app);
        self.hide();
    }

    fn open(self: &Rc<Self>, index: usize) {
        self.open_as(index, false)
    }

    /// Opens a row; `plain` puts a copy back as text without formatting.
    fn open_as(self: &Rc<Self>, index: usize, plain: bool) {
        let hits = self.hits.borrow();
        let Some(hit) = hits.get(index) else {
            return;
        };
        let context = WidgetExt::display(&self.window).app_launch_context();
        match &hit.target {
            Target::App(app) => {
                let app = app.clone();
                drop(hits);
                self.launch(&app);
                return;
            }
            Target::File(uri) => {
                autark_common::launch::open_uri_later("launcher", uri, &context);
            }
            Target::Window(id) => {
                // The launcher has to be gone first, or the compositor gives the focus back to what it took it from.
                let id = *id;
                drop(hits);
                self.hide();
                glib::timeout_add_local_once(std::time::Duration::from_millis(60), move || {
                    if let Err(err) = windows::focus(id) {
                        eprintln!("launcher: switching to a window: {err}");
                    }
                });
                return;
            }
            Target::Copy(text) => {
                if let Err(err) = clipboard::copy_text(text) {
                    eprintln!("launcher: copying: {err}");
                }
            }
            Target::Insert { text, template } => {
                let text = if *template {
                    let (date, time) = now_text();
                    let latest = latest_text(&self.clips.borrow());
                    snippets::expand(
                        text,
                        &snippets::Vars {
                            date: &date,
                            time: &time,
                            clipboard: &latest,
                        },
                    )
                } else {
                    text.clone()
                };
                match clipboard::copy_text(&text) {
                    Ok(()) if self.can_paste => {
                        let keys = windows::paste_keys(&self.index.borrow().front_app());
                        // Typed once the launcher has given the keyboard back.
                        glib::timeout_add_local_once(
                            std::time::Duration::from_millis(200),
                            move || {
                                let command: Vec<&str> = std::iter::once("wtype")
                                    .chain(keys.iter().copied())
                                    .collect();
                                autark_common::launch::run_later("launcher", &command);
                            },
                        );
                    }
                    Ok(()) => {}
                    Err(err) => eprintln!("launcher: copying: {err}"),
                }
            }
            Target::Clip(id) => {
                if let Err(err) = clipboard::copy_clip(&self.clips.borrow(), id, plain) {
                    eprintln!("launcher: copying: {err}");
                }
            }
            Target::Action(action) => {
                let action = *action;
                if action.asks() && self.armed.get() != Some(action) {
                    // Restart, Shut down and Log out ask first: the row says so, and Enter again runs it.
                    self.armed.set(Some(action));
                    drop(hits);
                    self.render(true);
                    return;
                }
                self.armed.set(None);
                glib::spawn_future_local(async move {
                    if let Err(err) = action.run().await {
                        eprintln!("launcher: {}: {err}", action.title());
                    }
                });
            }
        }
        drop(hits);
        self.hide();
    }
}

/// What is typed, as the search for files takes it: trimmed and in lower case.
/// Room the Frost panel's window keeps around the dialog for its shadow, which a surface cannot draw outside itself.
const SHADOW: i32 = 48;

/// What the window's input region was set for: the window's size, and Frost or not.
type RegionKey = ((i32, i32), bool);

/// A rectangle: x, y, width, height.
type Rect = (i32, i32, i32, i32);

/// The field and the panel in Frost's window of this width and height: all that takes the pointer. The window is at the
/// screen's top edge, so it is also what the outside catcher leaves out.
fn frost_dialog((width, height): (i32, i32)) -> Rect {
    (
        SHADOW,
        capsule::TOP,
        width - 2 * SHADOW,
        height - capsule::TOP - SHADOW,
    )
}

/// What a row's box says Enter does. Under Frost it names the key where Enter opens.
fn open_hint(target: &Target, asked: bool, can_paste: bool, frost: bool) -> &'static str {
    match target {
        Target::Clip(_) | Target::Copy(_) => "↵ copy",
        Target::Insert { .. } if can_paste => "↵ paste",
        Target::Insert { .. } => "↵ copy",
        Target::Window(_) => "↵ switch",
        Target::Action(_) if asked => "↵ again",
        _ if frost => "Enter",
        _ => "↵ open",
    }
}

/// The panel's opacity moving between 0 and 1 over [`motion::FAST`], eased with [`motion::ease`]. A move turned
/// round halfway goes back from where it is, taking as long as the distance it has to cover.
#[derive(Clone, Debug, PartialEq)]
struct Fade {
    value: f64,
    from: f64,
    to: f64,
    /// The frame time (microseconds) the move began; `None` until its first frame, and at rest.
    started: Option<i64>,
}

impl Fade {
    fn new(value: f64) -> Self {
        Self {
            value,
            from: value,
            to: value,
            started: None,
        }
    }

    fn go(&mut self, to: f64) {
        self.from = self.value;
        self.to = to;
        self.started = None;
    }

    fn set(&mut self, value: f64) {
        *self = Self::new(value);
    }

    fn running(&self) -> bool {
        self.value != self.to
    }

    /// Moves on to the frame at `frame_time`; says whether it is still on its way.
    fn step(&mut self, frame_time: i64) -> bool {
        if !self.running() {
            return false;
        }
        let started = *self.started.get_or_insert(frame_time);
        let span = motion::FAST.as_secs_f64() * 1e6 * (self.to - self.from).abs();
        let done = if span > 0.0 {
            ((frame_time - started) as f64 / span).clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.value = if done >= 1.0 {
            self.to
        } else {
            self.from + (self.to - self.from) * motion::ease(done)
        };
        self.running()
    }
}

/// How near its end the field's growth counts as there, as a share of the whole: about 2 px.
const GROWN: f64 = 0.004;

/// The launcher on its way in or out: the fade, and under Frost the field growing from the Island at rest.
struct Opening {
    fade: Fade,
    grow: SpringValue,
    /// Frost: there is a field to grow, and the window stays until it has.
    grows: bool,
}

impl Opening {
    fn new(open: bool) -> Self {
        let at = f64::from(u8::from(open));
        Self {
            fade: Fade::new(at),
            grow: SpringValue::new(motion::SPRING_OPEN, at).with_precision(GROWN),
            grows: false,
        }
    }

    fn set_grows(&mut self, grows: bool) {
        self.grows = grows;
    }

    /// Sets off towards open or closed, from wherever it is.
    fn go(&mut self, open: bool) {
        let to = f64::from(u8::from(open));
        self.fade.go(to);
        if self.grows {
            let spring = if open {
                motion::SPRING_OPEN
            } else {
                motion::SPRING_SETTLE
            };
            self.grow.go_with(spring, to);
        } else {
            self.grow.set(to);
        }
    }

    /// Is open or closed at once, as without motion.
    fn set(&mut self, open: bool) {
        let to = f64::from(u8::from(open));
        self.fade.set(to);
        self.grow.set(to);
    }

    /// Moves on to the frame at `frame_time`; says whether it is still on its way.
    fn step(&mut self, frame_time: i64) -> bool {
        self.fade.step(frame_time);
        self.grow.step(frame_time);
        self.running()
    }

    fn faded(&self) -> f64 {
        self.fade.value
    }

    fn grown(&self) -> f64 {
        self.grow.value()
    }

    fn running(&self) -> bool {
        self.fade.running() || self.grow.running()
    }
}

/// Showing and hiding the launcher's window. Linen's fades as one over [`motion::FAST`]. Frost's field grows and shrinks
/// while its panel fades. It is unmapped once that is over (at once without motion).
struct Veil {
    window: glib::WeakRef<gtk::ApplicationWindow>,
    capsule: capsule::Capsule,
    panel: gtk::Box,
    opening: RefCell<Opening>,
    drive: Drive,
    /// On its way to hidden, so no longer open though still mapped.
    closing: Cell<bool>,
    /// Called once the window is hidden, however it got there.
    hidden: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Veil {
    fn new(
        window: &gtk::ApplicationWindow,
        capsule: &capsule::Capsule,
        panel: &gtk::Box,
    ) -> Rc<Self> {
        Rc::new(Self {
            window: window.downgrade(),
            capsule: capsule.clone(),
            panel: panel.clone(),
            opening: RefCell::new(Opening::new(true)),
            drive: Drive::default(),
            closing: Cell::new(false),
            hidden: RefCell::default(),
        })
    }

    fn set_frost(&self, frost: bool) {
        self.opening.borrow_mut().set_grows(frost);
        self.capsule.set_field(frost);
        if let Some(window) = self.window.upgrade() {
            self.apply(&window);
        }
    }

    /// Draws where the opening has got to.
    fn apply(&self, window: &gtk::ApplicationWindow) {
        let opening = self.opening.borrow();
        // Frost's field is the Island: it is solid from its first frame, and only the panel fades.
        let (whole, panel) = if opening.grows {
            (1.0, opening.faded())
        } else {
            (opening.faded(), 1.0)
        };
        window.set_opacity(whole);
        self.panel.set_opacity(panel);
        self.capsule.set_open(opening.grown());
    }

    fn is_open(&self) -> bool {
        !self.closing.get()
            && self
                .window
                .upgrade()
                .is_some_and(|window| window.is_visible())
    }

    /// Maps the window and brings it in (or, from halfway out, back).
    fn open(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.closing.set(false);
        if !motion::enabled() {
            self.drive.stop();
            self.opening.borrow_mut().set(true);
            self.apply(&window);
            window.set_visible(true);
            return;
        }
        if !window.is_visible() {
            self.opening.borrow_mut().set(false);
            self.apply(&window);
            window.set_visible(true);
        }
        self.go(&window, true);
    }

    fn close(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if !window.is_visible() || self.closing.get() {
            return;
        }
        if !motion::enabled() {
            self.unmap(&window);
            return;
        }
        self.closing.set(true);
        self.go(&window, false);
    }

    fn unmap(&self, window: &gtk::ApplicationWindow) {
        self.drive.stop();
        self.closing.set(false);
        window.set_visible(false);
        self.opening.borrow_mut().set(true);
        self.apply(window);
        let hidden = self.hidden.borrow().clone();
        if let Some(hidden) = hidden {
            hidden();
        }
    }

    fn go(self: &Rc<Self>, window: &gtk::ApplicationWindow, open: bool) {
        self.opening.borrow_mut().go(open);
        let (veil, weak) = (Rc::downgrade(self), window.downgrade());
        self.drive.start(window, move |frame_time| {
            let (Some(veil), Some(window)) = (veil.upgrade(), weak.upgrade()) else {
                return false;
            };
            let more = veil.opening.borrow_mut().step(frame_time);
            veil.apply(&window);
            if !more && !open {
                veil.unmap(&window);
            }
            more
        });
    }
}

fn typed_name(text: &str) -> String {
    text.trim().to_lowercase()
}

/// Whether `program` is on the `PATH`.
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|folder| {
            std::fs::metadata(folder.join(program)).is_ok_and(|meta| {
                meta.is_file()
                    && std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0
            })
        })
    })
}

/// Today's date and the time now, as a snippet's `{date}` and `{time}` are filled in.
fn now_text() -> (String, String) {
    let now = glib::DateTime::now_local().ok();
    let format = |pattern: &str| {
        now.as_ref()
            .and_then(|now| now.format(pattern).ok())
            .map(|text| text.to_string())
            .unwrap_or_default()
    };
    (
        format("%Y-%m-%d"),
        format(autark_common::hours::pattern(autark_common::hours::twelve())),
    )
}

/// What was copied last, as text (a snippet's `{clipboard}`): nothing when it was an image or there is no history.
fn latest_text(history: &clipboard::History) -> String {
    history
        .view("")
        .into_iter()
        .filter_map(|clip| Some((clip.at, clip.plain_text()?)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, text)| text)
        .unwrap_or_default()
}

/// Where the pointer was, so that rows appearing under a resting pointer aren't chosen by it: only moving it
/// chooses one, or Enter would open whatever row happened to land under it.
#[derive(Default)]
struct Pointer {
    at: Option<(f64, f64)>,
    moved: bool,
}

impl Pointer {
    /// New rows came under the pointer: until it moves, it chooses none of them.
    fn rows_changed(&mut self) {
        self.moved = false;
    }

    /// The pointer is at `x`, `y` in the window: whether it has moved since the rows came.
    fn at(&mut self, x: f64, y: f64) -> bool {
        if self.at.is_some_and(|at| at != (x, y)) {
            self.moved = true;
        }
        self.at = Some((x, y));
        self.moved
    }
}

/// What the panel shows in place of results.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Showing {
    Results,
    Clipboard,
    Apps,
}

/// Which parts show under the field.
#[derive(Debug, PartialEq, Eq)]
struct Shape {
    /// The results (or the clipboard history, or the Apps view).
    results: bool,
    /// Frost's category chips.
    chips: bool,
    /// The hints.
    footer: bool,
    /// Nothing but the field: Frost shows its capsule alone.
    field_only: bool,
}

/// Whether Down opens All apps: from an empty field that lists nothing to move among. Under Linen the empty field lists
/// the apps opened before, once there are any, and Down moves among those.
fn down_opens_apps(typed: &str, listed: usize, showing: Showing) -> bool {
    showing == Showing::Results && listed == 0 && typed.trim().is_empty()
}

/// The panel's parts for the look (`frost` or Linen), whether anything is `typed` and what is `showing`. Linen
/// always shows its results and footer. Under Frost, as Spotlight, an empty field is the field alone; typing grows
/// the results and chips below it.
fn shape(frost: bool, typed: bool, showing: Showing) -> Shape {
    let quiet = frost && !typed && showing == Showing::Results;
    Shape {
        results: !quiet,
        chips: frost && typed && showing == Showing::Results,
        footer: !quiet,
        field_only: quiet,
    }
}

/// Frost's chips for results in `groups`: the apps, files and actions found, as they come, then the clipboard.
fn chips(groups: impl IntoIterator<Item = search::Group>) -> Vec<search::Group> {
    use search::Group;
    let mut chips = Vec::new();
    for group in groups {
        if matches!(
            group,
            Group::Applications
                | Group::Windows
                | Group::Snippets
                | Group::Emoji
                | Group::Files
                | Group::Actions
        ) && !chips.contains(&group)
        {
            chips.push(group);
        }
    }
    chips.push(Group::Clipboard);
    chips
}

fn chip_label(group: search::Group) -> &'static str {
    use search::Group;
    match group {
        Group::Convert => "Convert",
        Group::Applications => "Apps",
        Group::Windows => "Windows",
        Group::Snippets => "Snippets",
        Group::Emoji => "Emoji",
        Group::Files => "Files",
        Group::Actions => "Actions",
        Group::Clipboard => "Clipboard",
    }
}

/// The words above a group's rows: Frost writes them as its chips do, in sentence case.
fn group_heading(group: search::Group, frost: bool) -> &'static str {
    match group {
        _ if !frost => group.heading(),
        // The chip is the verb; the heading names what is under it.
        search::Group::Convert => "Conversion",
        group => chip_label(group),
    }
}

/// The field's name while it searches, and its placeholder.
const SEARCH_NAME: &str = "Search apps, files and actions";
/// The name of the button beside the field while it leads to the Apps view.
const BROWSE_NAME: &str = "Show all apps";

/// A result row as spoken: what Enter does with it, its title (the start of a long one) and the line under it.
fn row_name(hit: &Hit, detail: &str, asked: bool, can_paste: bool) -> String {
    let does = match hit.target {
        Target::Clip(_) | Target::Copy(_) => "Copy",
        Target::Insert { .. } if can_paste => "Paste",
        Target::Insert { .. } => "Copy",
        Target::Window(_) => "Switch to",
        Target::Action(_) if asked => "Confirm",
        _ => "Open",
    };
    let title: String = hit.title.chars().take(80).collect();
    if detail.is_empty() {
        format!("{does} {title}")
    } else {
        format!("{does} {title}, {detail}")
    }
}

fn load_css() {
    autark_common::theme::install(include_str!("launcher.css"));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frame times at `hz` from 1 s, in microseconds.
    fn frames(hz: f64) -> impl Iterator<Item = i64> {
        (0..).map(move |n| 1_000_000 + (f64::from(n) * 1e6 / hz).round() as i64)
    }

    #[test]
    fn frosts_window_starts_a_shadow_above_the_dialog_and_wraps_it() {
        // The field alone, a 640 x 56 capsule 4 px down, in a window of 736 x 108: room for the panel's shadow at the
        // sides and below. The window starts at the screen's top edge, so there is no more room than the 4 px above.
        assert_eq!(frost_dialog((736, 108)), (48, 4, 640, 56));
        // The panel under it makes the window taller, not wider.
        assert_eq!(frost_dialog((736, 500)), (48, 4, 640, 448));
    }

    #[test]
    fn the_panel_fades_over_150_ms_in_many_frames_and_stops_there() {
        let mut fade = Fade::new(0.0);
        fade.go(1.0);
        let mut seen = Vec::new();
        for time in frames(144.0).take(60) {
            let more = fade.step(time);
            seen.push((((time - 1_000_000) as f64) / 1000.0, fade.value));
            if !more {
                break;
            }
        }
        let (end, last) = *seen.last().unwrap();
        assert_eq!(last, 1.0);
        assert!((150.0..=158.0).contains(&end), "done at {end} ms");
        assert!(seen.len() >= 20, "{} frames", seen.len());
        assert!(seen.windows(2).all(|pair| pair[1].1 >= pair[0].1));
        assert!(!fade.step(9_000_000), "at rest nothing steps");
    }

    #[test]
    fn a_fade_turned_round_goes_back_from_where_it_is() {
        let mut fade = Fade::new(1.0);
        fade.go(0.0);
        let mut times = frames(144.0);
        for _ in 0..10 {
            fade.step(times.next().unwrap());
        }
        let half = fade.value;
        assert!(half > 0.0 && half < 1.0, "{half}");
        fade.go(1.0);
        assert_eq!(fade.value, half, "no jump");
        let start = times.next().unwrap();
        let mut end = start;
        for time in std::iter::once(start).chain(times) {
            end = time;
            if !fade.step(time) {
                break;
            }
        }
        assert_eq!(fade.value, 1.0);
        assert!(end - start < 150_000, "{} us", end - start);
    }

    #[test]
    fn hover_selects_only_after_the_pointer_moves() {
        let mut pointer = Pointer::default();
        // The launcher opens under a resting pointer, and results appear under it.
        assert!(!pointer.at(640.0, 400.0));
        pointer.rows_changed();
        assert!(!pointer.at(640.0, 400.0), "still resting: no row is chosen");
        assert!(
            pointer.at(641.0, 402.0),
            "moved: the row under it is chosen"
        );
        assert!(pointer.at(641.0, 402.0));
        // Typing again puts new rows under it; they wait for it to move again.
        pointer.rows_changed();
        assert!(!pointer.at(641.0, 402.0));
        assert!(pointer.at(600.0, 380.0));
    }

    #[test]
    fn frosts_field_is_the_island_grown_to_640_by_56() {
        assert_eq!(capsule::TOP, 4);
        assert_eq!(
            capsule::shape(0.0),
            (72.0, 24.0, 12.0),
            "the Island at rest"
        );
        assert_eq!(capsule::shape(0.5), (356.0, 40.0, 20.0));
        assert_eq!(capsule::shape(1.0), (640.0, 56.0, 28.0));
        // The spring goes a little past: the corner stays at 28.
        assert_eq!(capsule::shape(1.25), (782.0, 64.0, 28.0));
    }

    /// Steps `opening` at 144 Hz until it rests: (seconds, how grown, how opaque the panel) at each frame.
    fn run(opening: &mut Opening) -> Vec<(f64, f64, f64)> {
        let mut seen = Vec::new();
        for time in frames(144.0).take(300) {
            let more = opening.step(time);
            let seconds = (time - 1_000_000) as f64 / 1e6;
            seen.push((seconds, opening.grown(), opening.faded()));
            if !more {
                break;
            }
        }
        seen
    }

    #[test]
    fn opening_grows_the_field_and_closing_shrinks_it_before_the_window_goes() {
        let mut opening = Opening::new(false);
        opening.set_grows(true);
        assert_eq!((opening.grown(), opening.faded()), (0.0, 0.0));
        opening.go(true);
        let seen = run(&mut opening);
        assert_eq!((opening.grown(), opening.faded()), (1.0, 1.0));
        assert!(seen.iter().any(|&(_, grown, _)| grown > 1.0), "it springs");
        opening.go(false);
        let seen = run(&mut opening);
        let &(end, grown, faded) = seen.last().unwrap();
        assert_eq!((grown, faded), (0.0, 0.0));
        assert!(!opening.running());
        // The panel has faded while the field is still shrinking, and the window stays until it has.
        assert!((0.25..0.45).contains(&end), "done at {end} s");
        let faded_out = seen.iter().find(|&&(_, _, faded)| faded == 0.0).unwrap();
        assert!(faded_out.1 > 0.0, "{faded_out:?}");
        assert!(seen.iter().all(|&(_, grown, _)| grown >= 0.0), "no dip");
    }

    #[test]
    fn linens_window_fades_and_waits_for_no_capsule() {
        let mut opening = Opening::new(true);
        opening.set_grows(false);
        opening.go(false);
        let seen = run(&mut opening);
        let end = seen.last().unwrap().0;
        assert!((0.15..=0.158).contains(&end), "done at {end} s");
    }

    #[test]
    fn without_motion_the_field_jumps() {
        let mut opening = Opening::new(false);
        opening.set_grows(true);
        opening.set(true);
        assert_eq!((opening.grown(), opening.faded()), (1.0, 1.0));
        assert!(!opening.running());
    }

    #[test]
    fn frost_says_enter_on_the_row_it_opens() {
        let file = Target::File("file:///a".into());
        assert_eq!(open_hint(&file, false, false, true), "Enter");
        assert_eq!(open_hint(&file, false, false, false), "↵ open");
        // What Enter does otherwise is still said.
        let copy = Target::Copy("x".into());
        assert_eq!(open_hint(&copy, false, false, true), "↵ copy");
        let insert = Target::Insert {
            text: "x".into(),
            template: false,
        };
        assert_eq!(open_hint(&insert, false, true, true), "↵ paste");
        assert_eq!(open_hint(&insert, false, false, true), "↵ copy");
        assert_eq!(
            open_hint(&Target::Window(1), false, false, true),
            "↵ switch"
        );
        let restart = Target::Action(actions::Action::Restart);
        assert_eq!(open_hint(&restart, true, false, true), "↵ again");
        assert_eq!(open_hint(&restart, false, false, true), "Enter");
    }

    /// `launcher.css` as selectors, each with its declarations.
    fn sheet() -> Vec<(String, String, String)> {
        let mut css = include_str!("launcher.css").to_owned();
        while let Some(at) = css.find("/*") {
            let end = css[at..].find("*/").expect("a comment ends") + at + 2;
            css.replace_range(at..end, "");
        }
        let mut found = Vec::new();
        for block in css.split('}') {
            let Some((selectors, body)) = block.split_once('{') else {
                continue;
            };
            for selector in selectors.split(',') {
                for line in body.split(';') {
                    if let Some((name, value)) = line.split_once(':') {
                        let selector = selector.split_whitespace().collect::<Vec<_>>().join(" ");
                        found.push((selector, name.trim().to_owned(), value.trim().to_owned()));
                    }
                }
            }
        }
        found
    }

    #[test]
    fn every_word_in_frost_reads_on_its_fill_over_anything() {
        use autark_common::theme::{Palette, contrast_ratio, mix};
        let sheet = sheet();
        // What Frost makes of `name` for the widget `selector` names: its own rule, or else the one both looks share.
        let frost = |selector: &str, name: &str| {
            let own = [format!(".frost {selector}"), selector.to_owned()];
            own.iter().find_map(|wanted| {
                sheet
                    .iter()
                    .rev()
                    .find(|(found, property, _)| found == wanted && property == name)
                    .map(|(.., value)| value.clone())
            })
        };
        let mut words: Vec<&str> = sheet
            .iter()
            .filter(|(selector, name, _)| name == "color" && !selector.starts_with("window."))
            .map(|(selector, ..)| selector.strip_prefix(".frost ").unwrap_or(selector))
            .collect();
        words.sort_unstable();
        words.dedup();
        assert!(
            words.contains(&".group") && words.contains(&".footer"),
            "{words:?}"
        );
        let mut failures = Vec::new();
        for (dark, contrast) in [(false, false), (false, true), (true, false), (true, true)] {
            let palette = Palette::frost(dark, "green", contrast, true);
            let colour = |value: &str| -> (String, f64) {
                let value = match value.strip_prefix('@') {
                    Some(name) => {
                        let name = match name {
                            "destructive_bg_color" => "danger",
                            name => name,
                        };
                        let tokens = palette.tokens();
                        let found = tokens.iter().find(|(token, _)| *token == name);
                        found
                            .unwrap_or_else(|| panic!("no token @{name}"))
                            .1
                            .to_string()
                    }
                    None => value.to_owned(),
                };
                if value == "white" {
                    ("#FFFFFF".into(), 1.0)
                } else if let Some(parts) = value.strip_prefix("rgba(") {
                    let parts: Vec<f64> = parts
                        .trim_end_matches(')')
                        .split(',')
                        .map(|part| part.trim().parse().unwrap())
                        .collect();
                    let hex = format!(
                        "#{:02X}{:02X}{:02X}",
                        parts[0] as u8, parts[1] as u8, parts[2] as u8
                    );
                    (hex, parts[3])
                } else {
                    (value, 1.0)
                }
            };
            for selector in &words {
                // The field is black, a selected row is the accent's, and the rest is the panel's glass over whatever.
                let grounds = if selector.starts_with(".header") {
                    vec!["#000000".to_owned()]
                } else if selector.contains("selected") || selector.contains(":focus") {
                    vec![palette.accent.clone()]
                } else {
                    let (glass, alpha) = colour("@glass");
                    ["#000000", "#FFFFFF"]
                        .map(|behind| mix(&glass, behind, alpha))
                        .to_vec()
                };
                let (ink, alpha) = colour(&frost(selector, "color").unwrap());
                let opacity: f64 = frost(selector, "opacity").map_or(1.0, |o| o.parse().unwrap());
                for ground in grounds {
                    let ground = match frost(selector, "background-color") {
                        Some(fill) if fill != "none" => {
                            let (fill, alpha) = colour(&fill);
                            mix(&fill, &ground, alpha)
                        }
                        _ => ground,
                    };
                    let shown = mix(&ink, &ground, alpha * opacity);
                    let ratio = contrast_ratio(&shown, &ground);
                    // The row's Enter box is hidden until the row is selected.
                    if ratio < 4.5 && *selector != ".row .open" {
                        failures.push(format!(
                            "{selector} dark={dark} contrast={contrast}: {ratio:.2}"
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Runs the main loop for `millis`, so that the window is mapped, sized and animated.
    fn run_for(millis: u64) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(millis);
        while std::time::Instant::now() < until {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    #[ignore = "needs a private desktop: run it under tests/look/session.sh with LOOK=frost"]
    fn frosts_second_opening_grows_to_show_every_result() {
        // Never on a real desktop: this opens the launcher and writes into the home folder.
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
        assert!(runtime.starts_with("/tmp/lk."), "not the harness's session");
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let apps = std::path::PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap())
            .join("applications");
        std::fs::create_dir_all(&apps).unwrap();
        for n in 1..=6 {
            let entry = format!("[Desktop Entry]\nType=Application\nName=Qax {n}\nExec=true\n");
            std::fs::write(apps.join(format!("qax-{n}.desktop")), entry).unwrap();
        }
        for n in 1..=4 {
            std::fs::write(home.join(format!("qax-file-{n}.txt")), "").unwrap();
        }
        gtk::init().expect("a display");
        let app = gtk::Application::builder()
            .application_id("org.autark.LauncherTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        load_css();
        let launcher = Launcher::new(&app);
        assert!(launcher.frost.get(), "run with LOOK=frost");
        for opening in 1..=3 {
            launcher.toggle();
            run_for(1200);
            // One letter lists the six apps; files are looked for from two letters on. The list grows twice, as it
            // does while one types.
            launcher.entry.set_text("q");
            run_for(500);
            launcher.entry.set_text("qax");
            run_for(1500);
            assert!(launcher.hits.borrow().len() >= 10);
            let (_, natural, _, _) = launcher.scroller.measure(gtk::Orientation::Vertical, 640);
            assert_eq!(launcher.scroller.height(), natural, "opening {opening}");
            launcher.hide();
            run_for(1200);
        }
        // What catches a click outside goes as soon as the launcher starts to close, not once it has.
        launcher.toggle();
        run_for(500);
        assert!(launcher.catcher.borrow().is_some());
        launcher.hide();
        assert!(
            launcher.catcher.borrow().is_none(),
            "the catcher goes at once"
        );
    }

    #[test]
    fn down_opens_all_apps_only_from_an_empty_field_that_lists_nothing() {
        // Nothing is listed, so there is nothing for Down to move to.
        assert!(down_opens_apps("", 0, Showing::Results));
        assert!(down_opens_apps("  ", 0, Showing::Results));
        // An empty field that lists apps: Down moves among them.
        assert!(!down_opens_apps("", 5, Showing::Results));
        // Text that finds nothing, an empty clipboard history, and All apps itself keep Down.
        assert!(!down_opens_apps("qqq", 0, Showing::Results));
        assert!(!down_opens_apps("", 0, Showing::Clipboard));
        assert!(!down_opens_apps("", 0, Showing::Apps));
    }

    #[test]
    fn under_frost_an_empty_field_is_the_field_alone() {
        let quiet = shape(true, false, Showing::Results);
        assert_eq!(
            quiet,
            Shape {
                results: false,
                chips: false,
                footer: false,
                field_only: true
            }
        );
        // Typing grows the results and the chips below, in the same panel.
        let typed = shape(true, true, Showing::Results);
        assert!(typed.results && typed.chips && typed.footer && !typed.field_only);
        // The clipboard and the Apps view keep their own parts, and no chips.
        for showing in [Showing::Clipboard, Showing::Apps] {
            let other = shape(true, false, showing);
            assert!(other.results && !other.chips && other.footer && !other.field_only);
        }
    }

    #[test]
    fn linen_keeps_its_layout() {
        for typed in [false, true] {
            for showing in [Showing::Results, Showing::Clipboard, Showing::Apps] {
                assert_eq!(
                    shape(false, typed, showing),
                    Shape {
                        results: true,
                        chips: false,
                        footer: true,
                        field_only: false
                    }
                );
            }
        }
    }

    #[test]
    fn frost_heads_its_groups_in_sentence_case() {
        use search::Group::{Applications, Convert, Files};
        assert_eq!(
            [Applications, Files, Convert].map(|group| group_heading(group, true)),
            ["Apps", "Files", "Conversion"]
        );
        assert_eq!(group_heading(Applications, false), "APPLICATIONS");
    }

    #[test]
    fn the_chips_name_what_was_found_and_offer_the_clipboard() {
        use search::Group::{Actions, Applications, Clipboard, Convert, Files};
        assert_eq!(
            chips([Files, Files, Applications, Convert]),
            vec![Files, Applications, Clipboard]
        );
        assert_eq!(chips([Convert]), vec![Clipboard]);
        assert_eq!(
            [Applications, Files, Actions, Clipboard].map(chip_label),
            ["Apps", "Files", "Actions", "Clipboard"]
        );
    }
}
