//! Spotlight-style launcher, clipboard history (Super+V) and Kith's entry point: with AI on, results end
//! with Ask Kith, which turns the launcher into Kith's view (see `kith`).
//!
//! Runs once and stays resident: each later `autark-launcher` opens or closes it, so the
//! compositor binds Super+Space to that. `--daemon` starts it hidden, for login. `--clipboard` opens it on the clipboard history (Super+V), `--apps` opens it on the Apps view
//! (every installed app), or closes it if that is showing.

mod actions;
mod ai;
mod apps;
mod assistant;
mod bus;
mod clipboard;
mod convert;
mod emoji;
mod face;
mod finder;
mod kith;
mod search;
mod snippets;
mod url_clean;
mod windows;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autark_common::pick::NotDone;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use autark_common::motion::{self, Drive};
use autark_common::outside;
use search::{Hit, Icon, Index, Target};

fn main() -> glib::ExitCode {
    let daemon = std::env::args().any(|arg| arg == "--daemon");
    let assistant = std::env::args().any(|arg| arg == "--assistant");
    let apps = std::env::args().any(|arg| arg == "--apps");
    let clipboard = std::env::args().any(|arg| arg == "--clipboard");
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
    // `--assistant` opens or closes the Assistant panel, in the launcher already running if there is one.
    let toggle_assistant = gio::SimpleAction::new("assistant", None);
    toggle_assistant.connect_activate({
        let (app, get) = (app.downgrade(), get.clone());
        move |_, _| {
            let Some(app) = app.upgrade() else { return };
            let launcher = get(&app);
            // From an open launcher it carries on there, as Follow up does.
            if launcher.is_open() {
                launcher.follow_up()
            } else {
                launcher.panel.toggle()
            }
        }
    });
    app.add_action(&toggle_assistant);
    // `--apps` does the same for the Apps view.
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
    // Started hidden, the first activation is the daemon's own and shows nothing.
    let skip = Cell::new(daemon || assistant || apps || clipboard);
    app.connect_activate(move |app| {
        let launcher = get(app);
        if !skip.replace(false) {
            launcher.toggle();
        }
    });
    if assistant || apps || clipboard {
        if let Err(err) = app.register(None::<&gio::Cancellable>) {
            eprintln!("launcher: {err}");
            return glib::ExitCode::FAILURE;
        }
        app.activate_action(
            if assistant {
                "assistant"
            } else if clipboard {
                "clipboard"
            } else {
                "apps"
            },
            None,
        );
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
    search_icon: gtk::Image,
    /// Kith's face, in place of the search icon while Kith answers.
    kith_face: Rc<face::Face>,
    entry: gtk::Entry,
    results: gtk::Box,
    scroller: gtk::ScrolledWindow,
    /// Every installed app, shown in place of the results while `browsing`.
    grid: Rc<apps::Grid>,
    browsing: Cell<bool>,
    footer: gtk::Box,
    kith_hint: gtk::Label,
    /// "^K to give Kith" while a file is selected.
    give_hint: gtk::Label,
    /// How giving Kith a file, or taking it back, went; kept until the launcher hides or that file's time is up.
    gift: gtk::Label,
    /// The grant `gift` speaks of, if any.
    gift_for: RefCell<Option<String>>,
    /// The files given to Kith that it may still take, so they can be taken back.
    given: RefCell<Given>,
    kith: Rc<kith::View>,
    panel: Rc<assistant::Panel>,
    /// `ai.toml` as of opening.
    ai: Cell<kith::Settings>,
    /// Showing Kith's view rather than results.
    asking: Cell<bool>,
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
    rows: RefCell<Vec<gtk::Box>>,
    selected: Cell<usize>,
    /// The "esc" key in the field; Frost's capsule leaves it out.
    esc: gtk::Label,
    /// Frost's category chips, under the field once something is typed.
    chips: gtk::Box,
    /// Drawn in the Frost look (Spotlight) rather than Linen's.
    frost: Cell<bool>,
    pointer: RefCell<Pointer>,
    /// What the clipboard thread has handed over and the main loop has not taken yet.
    copies: RefCell<Option<Arc<clipboard::Inbox<clipboard::Incoming>>>>,
    veil: Rc<Veil>,
    /// Frost: the surface that catches a click outside the panel, while it is open.
    catcher: RefCell<Option<outside::Catcher>>,
    /// Frost: how far down the screen the field sits.
    top: Cell<i32>,
    /// The size, look and top the window's input region was last set for.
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
        let veil = Veil::new(&window);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.add_css_class("launcher");

        let search_icon = gtk::Image::from_icon_name("system-search-symbolic");
        search_icon.set_pixel_size(20);
        search_icon.add_css_class("search-icon");
        let kith_face = face::Face::new(30);
        kith_face.visor.widget().set_visible(false);
        let entry = gtk::Entry::builder()
            .placeholder_text("Search apps, files and actions")
            .hexpand(true)
            .build();
        let esc = gtk::Label::new(Some("esc"));
        esc.add_css_class("key");
        esc.set_valign(gtk::Align::Center);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        header.add_css_class("header");
        header.append(&search_icon);
        header.append(kith_face.visor.widget());
        let browse = gtk::Button::from_icon_name("view-app-grid-symbolic");
        browse.add_css_class("browse");
        browse.set_valign(gtk::Align::Center);
        browse.set_tooltip_text(Some("All apps"));
        header.append(&entry);
        header.append(&browse);
        header.append(&esc);

        let results = gtk::Box::new(gtk::Orientation::Vertical, 2);
        results.add_css_class("results");

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        footer.add_css_class("footer");
        let kith_hint = gtk::Label::new(Some("Tab to ask Kith"));
        for hint in ["↑↓ to move", "↵ to open"] {
            footer.append(&gtk::Label::new(Some(hint)));
        }
        footer.append(&kith_hint);
        let give_hint = gtk::Label::new(Some(GIVE_HINT));
        give_hint.set_visible(false);
        footer.append(&give_hint);
        let gift = gtk::Label::new(None);
        gift.set_visible(false);
        footer.append(&gift);
        footer.append(&gtk::Label::new(Some("Super + Space to toggle")));

        let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        chips.add_css_class("chips");
        chips.set_visible(false);

        let dialog = gtk::Box::new(gtk::Orientation::Vertical, 0);
        dialog.add_css_class("dialog");
        dialog.set_halign(gtk::Align::Center);
        dialog.set_valign(gtk::Align::Start);
        dialog.append(&header);
        dialog.append(&chips);
        // Long result lists scroll instead of running off small screens.
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(520)
            .child(&results)
            .build();
        dialog.append(&scroller);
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
        dialog.append(&grid.root);
        dialog.append(&footer);
        // Built once the launcher is, as its Open button closes the launcher.
        let hide: Rc<RefCell<std::rc::Weak<Launcher>>> = Rc::default();
        let kith = kith::View::new(
            {
                let hide = hide.clone();
                move || {
                    if let Some(launcher) = hide.borrow().upgrade() {
                        launcher.hide();
                    }
                }
            },
            {
                let hide = hide.clone();
                move || {
                    if let Some(launcher) = hide.borrow().upgrade() {
                        launcher.follow_up();
                    }
                }
            },
        );
        kith.root.set_visible(false);
        kith.footer.set_visible(false);
        dialog.insert_child_after(&kith.root, Some(&header));
        dialog.append(&kith.footer);

        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.add_css_class("backdrop");
        backdrop.append(&dialog);
        window.set_child(Some(&backdrop));

        let launcher = Rc::new(Self {
            window,
            dialog: dialog.clone(),
            search_icon,
            kith_face,
            entry,
            results,
            scroller,
            grid,
            browsing: Cell::new(false),
            footer,
            kith_hint,
            give_hint,
            gift,
            gift_for: RefCell::default(),
            given: RefCell::default(),
            kith,
            panel: assistant::Panel::new(app),
            ai: Cell::new(kith::Settings::load()),
            asking: Cell::new(false),
            index: RefCell::new(Index::load()),
            clips: RefCell::new(clipboard::History::open(clipboard::default_dir())),
            bus,
            clipping: Cell::new(false),
            hits: RefCell::default(),
            found: RefCell::default(),
            last_copy: RefCell::default(),
            find_cancel: RefCell::default(),
            can_paste: on_path("wtype"),
            rows: RefCell::default(),
            selected: Cell::new(0),
            esc,
            chips,
            frost: Cell::new(false),
            pointer: RefCell::default(),
            copies: RefCell::default(),
            veil,
            catcher: RefCell::default(),
            top: Cell::new(0),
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
        *hide.borrow_mut() = Rc::downgrade(&launcher);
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
        let copies = clipboard::watch_clips(|| {
            glib::MainContext::default().invoke(|| {
                if let Some(launcher) = CLIPPED.with(|clipped| clipped.borrow().upgrade()) {
                    launcher.take_copies();
                }
            });
        });
        *launcher.copies.borrow_mut() = Some(copies);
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
                    // Changing what's asked goes back to results, where Ask Kith asks again.
                    launcher.leave_kith();
                    launcher.leave_apps();
                    launcher.search();
                }
            }
        });
        launcher.entry.connect_activate({
            let launcher = Rc::downgrade(&launcher);
            move |_| {
                if let Some(launcher) = launcher.upgrade() {
                    if launcher.asking.get() {
                        launcher.kith.activate();
                    } else if launcher.browsing.get() {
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
                    gdk::Key::Return | gdk::Key::KP_Enter if control && launcher.asking.get() => {
                        launcher.follow_up()
                    }
                    gdk::Key::k | gdk::Key::K
                        if control
                            && modifiers.contains(gdk::ModifierType::SHIFT_MASK)
                            && !launcher.asking.get()
                            && !launcher.clipping.get()
                            && !launcher.browsing.get() =>
                    {
                        launcher.take_back()
                    }
                    gdk::Key::k | gdk::Key::K
                        if control
                            && !launcher.asking.get()
                            && !launcher.clipping.get()
                            && !launcher.browsing.get() =>
                    {
                        launcher.give_selected()
                    }
                    gdk::Key::Tab if !launcher.asking.get() && launcher.kith_row().is_some() => {
                        launcher.select(launcher.kith_row().unwrap_or(0))
                    }
                    _ if launcher.asking.get() => return glib::Propagation::Proceed,
                    gdk::Key::Down if launcher.browsing.get() && launcher.entry.has_focus() => {
                        launcher.grid.focus()
                    }
                    _ if launcher.browsing.get() => return glib::Propagation::Proceed,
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

    /// Takes what the clipboard thread handed over: a batch, of which only the latest copy is cleaned (an older one
    /// is no longer on the clipboard).
    fn take_copies(self: &Rc<Self>) {
        let batch = self
            .copies
            .borrow()
            .as_ref()
            .map(|inbox| inbox.take())
            .unwrap_or_default();
        let newest = batch.len().saturating_sub(1);
        let any = !batch.is_empty();
        for (index, copy) in batch.into_iter().enumerate() {
            self.arrived(copy, index == newest);
        }
        if any && self.clipping.get() && self.is_open() {
            self.search();
        }
    }

    fn toggle(self: &Rc<Self>) {
        if self.is_open() {
            self.hide();
            return;
        }
        self.index.borrow_mut().refresh();
        self.ai.set(kith::Settings::load());
        self.kith_hint.set_visible(self.ai.get().offered());
        self.leave_kith();
        self.leave_clipboard();
        self.entry.set_text("");
        self.search();
        if let Some(handed) = self.given.borrow_mut().latest(std::time::Instant::now()) {
            self.gift
                .set_label(&format!("^⇧K takes {} back from Kith", handed.name));
            self.gift.set_visible(self.ai.get().offered());
        }
        self.reshape();
        self.place();
        self.catch();
        self.veil.open();
        self.window.present();
        self.entry.grab_focus();
    }

    /// Whether the launcher is open: shown, and not on its way out.
    fn is_open(&self) -> bool {
        self.veil.is_open()
    }

    /// Frost: puts the surface that catches a click outside the panel under it, until the panel has closed. (Linen's
    /// backdrop is the whole window, and takes that click itself.)
    fn catch(self: &Rc<Self>) {
        if !self.frost.get() || self.catcher.borrow().is_some() {
            return;
        }
        let launcher = Rc::downgrade(self);
        *self.catcher.borrow_mut() = Some(outside::Catcher::new(
            move || {
                let launcher = launcher.clone();
                // Not from inside the click: the surface goes when the panel has closed.
                outside::later(move || {
                    if let Some(launcher) = launcher.upgrade() {
                        launcher.hide();
                    }
                });
            },
            0,
            Vec::new(),
        ));
    }

    /// The window has this size (in Frost, the dialog and room for its shadow): which of it takes the pointer, and
    /// what the surface behind it leaves out. Only when something changed, as a surface says its size every frame.
    fn layout(&self, width: i32, height: i32) {
        let frost = self.frost.get();
        let top = self.top.get();
        if self.region.replace(Some(((width, height), frost, top)))
            == Some(((width, height), frost, top))
        {
            return;
        }
        let Some(surface) = self.window.surface() else {
            return;
        };
        let (x, y, w, h) = if frost {
            let frame = frost_frame(top, (width, height));
            if let Some(catcher) = &*self.catcher.borrow() {
                catcher.set_hole_now(width, &[frame.hole]);
            }
            frame.dialog
        } else {
            (0, 0, width, height)
        };
        surface.set_input_region(Some(&gtk::cairo::Region::create_rectangle(
            &gtk::cairo::RectangleInt::new(x, y, w, h),
        )));
    }

    /// The window is hidden: the view goes back to results, and the catcher goes.
    fn hidden(&self) {
        self.leave_clipboard();
        self.leave_apps();
        self.leave_kith();
        self.gift.set_visible(false);
        self.gift_for.replace(None);
        self.catcher.borrow_mut().take();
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
        self.arrange();
        self.place();
        if self.is_open() {
            self.search();
        }
    }

    /// What the panel shows in place of results.
    fn showing(&self) -> Showing {
        if self.asking.get() {
            Showing::Kith
        } else if self.browsing.get() {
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
            // Its own flag: the footer it sits in may be hidden.
            self.gift.get_visible(),
        );
        // Frost's panel has no empty band where there is nothing to list; Linen keeps its own.
        let listed = !self.frost.get() || self.results.get_visible();
        self.scroller.set_visible(
            shape.results && listed && matches!(showing, Showing::Results | Showing::Clipboard),
        );
        self.chips.set_visible(shape.chips);
        self.footer.set_visible(shape.footer);
        if shape.field_only {
            self.dialog.add_css_class("field-only");
        } else {
            self.dialog.remove_css_class("field-only");
        }
    }

    /// Frost's window is the dialog and room for its shadow, at the top; Linen's is the whole screen, behind its dim.
    fn arrange(&self) {
        let frost = self.frost.get();
        for edge in [Edge::Left, Edge::Right, Edge::Bottom] {
            self.window.set_anchor(edge, !frost);
        }
        self.window.set_anchor(Edge::Top, true);
    }

    /// Puts Frost's panel about a fifth of the way down the screen; Linen's place is in its stylesheet.
    fn place(&self) {
        let frost = self.frost.get();
        let top = if frost {
            self.screen_height().map_or(0, field_top)
        } else {
            0
        };
        self.top.set(top);
        let frame = frost_frame(top, (2 * SHADOW, 2 * SHADOW));
        let room = if frost { SHADOW } else { 0 };
        self.window
            .set_margin(Edge::Top, if frost { frame.margin_top } else { 0 });
        self.dialog
            .set_margin_top(if frost { top - frame.margin_top } else { 0 });
        self.dialog.set_margin_bottom(room);
        self.dialog.set_margin_start(room);
        self.dialog.set_margin_end(room);
    }

    /// The height of the screen the launcher is on, or of the first one before it is on any.
    fn screen_height(&self) -> Option<i32> {
        let display = WidgetExt::display(&self.window);
        let monitor = self
            .window
            .surface()
            .and_then(|surface| display.monitor_at_surface(&surface))
            .or_else(|| display.monitors().item(0).and_downcast::<gdk::Monitor>())?;
        Some(monitor.geometry().height())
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
        self.leave_kith();
        self.clipping.set(true);
        self.kith_hint.set_visible(false);
        self.give_hint.set_visible(false);
        self.gift.set_visible(false);
        self.entry
            .set_placeholder_text(Some("Search the clipboard · ⇧↵ plain · ^P pin · ^D forget"));
        self.entry.set_text("");
        self.search();
        self.entry.grab_focus();
    }

    /// Back to searching apps, files and actions.
    fn leave_clipboard(&self) {
        if self.clipping.replace(false) {
            self.entry
                .set_placeholder_text(Some("Search apps, files and actions"));
        }
    }

    /// A copy has arrived. A link with tracking parameters is cleaned (Clean URL, see `url_clean`) when it is the latest copy:
    /// on its own, so that what the history keeps and what is on the clipboard is the clean link, or after a question in a
    /// notification; `off` leaves it.
    fn arrived(self: &Rc<Self>, copy: clipboard::Incoming, latest: bool) {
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
        self.remember(copy);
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

    /// Keeps a copy at the front of the history, once however many times it's copied.
    fn remember(&self, copy: clipboard::Incoming) {
        if let clipboard::Incoming::Text(text) = &copy {
            self.last_copy.replace(text.clone());
        }
        match self.clips.borrow_mut().add(copy, clipboard::now()) {
            Ok(Some(_)) => self.bus.changed(),
            Ok(None) => {}
            Err(err) => eprintln!("launcher: saving the clipboard history: {err}"),
        }
    }

    /// Answers a call on `org.autark.Clipboard1`. A call that changes the history says so afterwards (a read or a copy
    /// does not: the copy comes back as a new copy of its own).
    fn serve_clipboard(self: &Rc<Self>, request: bus::Request) {
        use bus::Request;
        let nothing = |done: Result<(), String>| done.map(|()| String::new());
        let (reply, answer, changes) = match request {
            Request::List(reply) => (reply, Ok(self.clips.borrow().listing()), false),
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

    /// Gives Kith the selected file (K4b): opened now, as you pick it, and handed to the Gate for Kith, which may
    /// take it once within ten minutes. The footer says how it went, and that Ctrl+Shift+K takes it back; the
    /// launcher stays open.
    fn give_selected(self: &Rc<Self>) {
        if !self.ai.get().offered() {
            return;
        }
        let uri = match self
            .hits
            .borrow()
            .get(self.selected.get())
            .map(|hit| &hit.target)
        {
            Some(Target::File(uri)) => uri.clone(),
            _ => return,
        };
        let Some(path) = gio::File::for_uri(&uri).path() else {
            self.tell(
                None,
                &gift_line(&Err("it isn't a file on this laptop".to_owned())),
            );
            return;
        };
        self.tell(None, "Giving Kith the file…");
        let launcher = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let given = ai::give_kith(path.display().to_string()).await;
            let Some(launcher) = launcher.upgrade() else {
                return;
            };
            let grant = given.as_ref().ok().map(|handed| handed.grant.clone());
            if let Ok(handed) = &given {
                launcher
                    .given
                    .borrow_mut()
                    .keep(handed.clone(), std::time::Instant::now());
            }
            launcher.tell(grant, &gift_line(&given));
        });
    }

    /// Takes back from Kith the file given to it last, if Kith hasn't taken it yet (#55). The footer says how it
    /// went.
    fn take_back(self: &Rc<Self>) {
        if !self.ai.get().offered() {
            return;
        }
        let Some(handed) = self.given.borrow_mut().latest(std::time::Instant::now()) else {
            self.tell(None, NOTHING_TO_TAKE_BACK);
            return;
        };
        self.tell(None, &format!("Taking {} back…", handed.name));
        let launcher = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let taken = ai::take_back(handed.grant.clone()).await;
            if let Some(launcher) = launcher.upgrade() {
                launcher.given.borrow_mut().settle(&handed.grant, &taken);
                launcher.tell(None, &take_back_line(&handed.name, &taken));
            }
        });
    }

    /// Shows `line` in the footer, about the file given under `grant` if any, until the launcher hides or, for a
    /// file, until its ten minutes are up.
    fn tell(self: &Rc<Self>, grant: Option<String>, line: &str) {
        self.gift.set_label(line);
        // Not over the clipboard history, which has its own footer.
        self.gift.set_visible(!self.clipping.get());
        self.reshape();
        if let Some(grant) = &grant {
            let launcher = Rc::downgrade(self);
            let grant = grant.clone();
            glib::timeout_add_local_once(GIVEN_FOR, move || {
                if let Some(launcher) = launcher.upgrade()
                    && launcher.gift_for.borrow().as_deref() == Some(grant.as_str())
                {
                    launcher.gift.set_visible(false);
                    launcher.gift_for.replace(None);
                    launcher.reshape();
                }
            });
        }
        self.gift_for.replace(grant);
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
        self.leave_kith();
        self.entry.set_text("");
        self.grid.fill(self.index.borrow().all_apps());
        self.browsing.set(true);
        self.dialog.add_css_class("browsing");
        self.scroller.set_visible(false);
        self.grid.root.set_visible(true);
        self.reshape();
        self.entry.grab_focus();
    }

    /// Back to results, as typing does.
    fn leave_apps(&self) {
        if !self.browsing.replace(false) {
            return;
        }
        self.dialog.remove_css_class("browsing");
        self.grid.root.set_visible(false);
        self.scroller.set_visible(true);
        self.reshape();
    }

    fn hide(&self) {
        // A walk of the home folder that is still going is not wanted, and what it found is not kept.
        self.find_cancel.borrow().store(true, Ordering::Relaxed);
        *self.found.borrow_mut() = (String::new(), Vec::new());
        // The window fades out; the view goes back to results (see `hidden`) once it has.
        self.veil.close();
    }

    /// Where the Ask Kith row is.
    fn kith_row(&self) -> Option<usize> {
        self.hits
            .borrow()
            .iter()
            .position(|hit| matches!(hit.target, Target::Kith(_)))
    }

    /// Swaps results for Kith's view and asks it about `text`.
    fn ask_kith(self: &Rc<Self>, text: &str) {
        self.asking.set(true);
        self.dialog.add_css_class("asking");
        self.search_icon.set_visible(false);
        self.kith_face.visor.widget().set_visible(true);
        self.scroller.set_visible(false);
        self.footer.set_visible(false);
        self.kith.root.set_visible(true);
        self.kith.footer.set_visible(true);
        self.reshape();
        self.kith.start(text, self.ai.get());
    }

    /// Carries on from Ask Kith in the Assistant panel, the answer still being written there.
    fn follow_up(&self) {
        self.kith.detach();
        self.hide();
        self.panel.open();
    }

    fn leave_kith(&self) {
        if !self.asking.replace(false) {
            return;
        }
        self.kith.cancel();
        self.dialog.remove_css_class("asking");
        self.search_icon.set_visible(true);
        self.kith_face.visor.widget().set_visible(false);
        self.scroller.set_visible(true);
        self.footer.set_visible(true);
        self.kith.root.set_visible(false);
        self.kith.footer.set_visible(false);
        self.reshape();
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
        let typed = !self.entry.text().trim().is_empty();
        let hits = if !shape(self.frost.get(), typed, self.showing(), false).results {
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
            self.index
                .borrow()
                .search(&self.entry.text(), self.ai.get().offered(), found)
        };
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        let mut rows = Vec::new();
        for (index, hit) in hits.iter().enumerate() {
            if index == 0 || hits[index - 1].group != hit.group {
                let heading = gtk::Label::builder()
                    .label(hit.group.heading())
                    .xalign(0.0)
                    .build();
                heading.add_css_class("group");
                self.results.append(&heading);
            }
            let row = self.row(hit, index);
            self.results.append(&row);
            rows.push(row);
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
        *self.hits.borrow_mut() = hits;
        self.select(if keep {
            self.selected.get().min(count.saturating_sub(1))
        } else {
            0
        });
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

    fn row(self: &Rc<Self>, hit: &Hit, index: usize) -> gtk::Box {
        let icon: gtk::Widget = match &hit.icon {
            Icon::Gicon(icon) => {
                let image = gtk::Image::from_gicon(icon);
                image.set_pixel_size(32);
                image.upcast()
            }
            Icon::Kith => {
                let tile = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                tile.add_css_class("glyph");
                tile.set_valign(gtk::Align::Center);
                tile.set_homogeneous(true);
                tile.append(&kith_mark());
                tile.upcast()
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
        let title = gtk::Label::builder().label(&hit.title).xalign(0.0).build();
        title.add_css_class("title");
        let detail = gtk::Label::builder()
            .label(&hit.detail)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        detail.add_css_class("detail");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&title);
        text.append(&detail);
        let open = gtk::Label::new(Some(match hit.target {
            Target::Kith(_) => "↵ ask",
            Target::Clip(_) | Target::Copy(_) => "↵ copy",
            Target::Insert { .. } if self.can_paste => "↵ paste",
            Target::Insert { .. } => "↵ copy",
            Target::Window(_) => "↵ switch",
            _ => "↵ open",
        }));
        open.add_css_class("open");

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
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
        row
    }

    fn select(&self, index: usize) {
        self.selected.set(index);
        let file = matches!(
            self.hits.borrow().get(index).map(|hit| &hit.target),
            Some(Target::File(_))
        );
        self.give_hint.set_visible(
            file && self.ai.get().offered() && !self.clipping.get() && !self.asking.get(),
        );
        for (position, row) in self.rows.borrow().iter().enumerate() {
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
        if let Target::Kith(text) = &hit.target {
            let text = text.clone();
            drop(hits);
            self.ask_kith(&text);
            return;
        }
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
            Target::Kith(_) => {}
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
                        // Typed once the launcher has given the keyboard back.
                        glib::timeout_add_local_once(std::time::Duration::from_millis(200), || {
                            autark_common::launch::run_later(
                                "launcher",
                                &["wtype", "-M", "ctrl", "v", "-m", "ctrl"],
                            );
                        });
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

/// What the window's input region was set for: the window's size, Frost or not, and the field's top.
type RegionKey = ((i32, i32), bool, i32);

/// A rectangle: x, y, width, height.
type Rect = (i32, i32, i32, i32);

/// Where Frost's small window and the dialog in it are, for a field `top` px down the screen and a window of `window`
/// (width, height).
#[derive(Debug, PartialEq)]
struct Frame {
    /// The window's top margin: it starts a shadow's width above the dialog.
    margin_top: i32,
    /// The dialog in the window's own pixels: all that takes the pointer.
    dialog: Rect,
    /// The same as the outside catcher leaves it out: x in the window, y in the output.
    hole: Rect,
}

fn frost_frame(top: i32, window: (i32, i32)) -> Frame {
    let margin_top = (top - SHADOW).max(0);
    let inset = top - margin_top;
    let (width, height) = (window.0 - 2 * SHADOW, window.1 - inset - SHADOW);
    Frame {
        margin_top,
        dialog: (SHADOW, inset, width, height),
        hole: (SHADOW, top, width, height),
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

/// Showing and hiding the launcher's window with a fade: it appears over [`motion::FAST`] and fades out over the same
/// before it is unmapped (instantly without motion). Opacity is all that moves.
struct Veil {
    window: glib::WeakRef<gtk::ApplicationWindow>,
    fade: Rc<RefCell<Fade>>,
    drive: Drive,
    /// Fading out: on its way to hidden, so no longer open though still mapped.
    closing: Cell<bool>,
    /// Called once the window is hidden, however it got there.
    hidden: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Veil {
    fn new(window: &gtk::ApplicationWindow) -> Rc<Self> {
        Rc::new(Self {
            window: window.downgrade(),
            fade: Rc::new(RefCell::new(Fade::new(1.0))),
            drive: Drive::default(),
            closing: Cell::new(false),
            hidden: RefCell::default(),
        })
    }

    fn is_open(&self) -> bool {
        !self.closing.get()
            && self
                .window
                .upgrade()
                .is_some_and(|window| window.is_visible())
    }

    /// Maps the window, fading in from clear (or, from halfway through fading out, back up).
    fn open(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.closing.set(false);
        if !motion::enabled() {
            self.drive.stop();
            self.fade.borrow_mut().set(1.0);
            window.set_opacity(1.0);
            window.set_visible(true);
            return;
        }
        if !window.is_visible() {
            self.fade.borrow_mut().set(0.0);
            window.set_opacity(0.0);
            window.set_visible(true);
        }
        self.fade_to(&window, 1.0);
    }

    /// Fades the window out and unmaps it; at once without motion.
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
        self.fade_to(&window, 0.0);
    }

    fn unmap(&self, window: &gtk::ApplicationWindow) {
        self.drive.stop();
        self.closing.set(false);
        window.set_visible(false);
        self.fade.borrow_mut().set(1.0);
        window.set_opacity(1.0);
        let hidden = self.hidden.borrow().clone();
        if let Some(hidden) = hidden {
            hidden();
        }
    }

    fn fade_to(self: &Rc<Self>, window: &gtk::ApplicationWindow, target: f64) {
        self.fade.borrow_mut().go(target);
        let (veil, weak) = (Rc::downgrade(self), window.downgrade());
        self.drive.start(window, move |frame_time| {
            let (Some(veil), Some(window)) = (veil.upgrade(), weak.upgrade()) else {
                return false;
            };
            let more = veil.fade.borrow_mut().step(frame_time);
            window.set_opacity(veil.fade.borrow().value);
            if !more && target == 0.0 {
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
    (format("%Y-%m-%d"), format("%H:%M"))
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

/// The footer's hint while a file is selected.
const GIVE_HINT: &str = "^K to give Kith";

/// How long a file given to Kith waits for it, as the Gate keeps it.
const GIVEN_FOR: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// What the footer says when there is nothing to take back.
const NOTHING_TO_TAKE_BACK: &str = "Nothing you gave Kith is waiting to be taken back";

/// What the footer says once giving Kith a file went, or didn't.
fn gift_line(given: &Result<autark_common::pick::Handed, String>) -> String {
    match given {
        Ok(handed) => format!(
            "Kith may read {} once, for ten minutes · ^⇧K takes it back",
            handed.name
        ),
        Err(why) => format!("Kith wasn't given it: {why}"),
    }
}

/// What the footer says once taking `name` back went, or didn't.
fn take_back_line(name: &str, taken: &Result<String, NotDone>) -> String {
    match taken {
        Ok(_) => format!("Kith can no longer read {name}"),
        Err(why) => format!("{name} wasn't taken back: {why}"),
    }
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
    Kith,
}

/// Which parts show under the field.
#[derive(Debug, PartialEq, Eq)]
struct Shape {
    /// The results (or the clipboard history, or the Apps view).
    results: bool,
    /// Frost's category chips.
    chips: bool,
    /// The hints and the status line.
    footer: bool,
    /// Nothing but the field: Frost draws it as a capsule.
    field_only: bool,
}

/// The panel's parts for the look (`frost` or Linen), whether anything is `typed`, what is `showing`, and whether
/// a `status` line (what Kith was given, or taken back) is up. Linen always shows its results and footer, Kith's
/// view its own footer. Under Frost, as Spotlight, an empty field is the field alone, unless a status line needs
/// the footer; typing grows the results and chips below it.
fn shape(frost: bool, typed: bool, showing: Showing, status: bool) -> Shape {
    let quiet = frost && !typed && showing == Showing::Results;
    Shape {
        results: !quiet,
        chips: frost && typed && showing == Showing::Results,
        footer: showing != Showing::Kith && (!quiet || status),
        field_only: quiet && !status,
    }
}

/// How far down the screen Frost's field sits, for a screen `height` px tall: about 22 %, as Spotlight's does.
fn field_top(height: i32) -> i32 {
    (f64::from(height) * 0.22).round() as i32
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
        Group::Kith => "Kith",
        Group::Clipboard => "Clipboard",
    }
}

/// The files given to Kith that it may still take, newest last, each with when it was given.
#[derive(Default)]
struct Given(Vec<(autark_common::pick::Handed, std::time::Instant)>);

impl Given {
    fn keep(&mut self, handed: autark_common::pick::Handed, at: std::time::Instant) {
        self.0.push((handed, at));
    }

    /// The file given last whose ten minutes aren't up at `now`; those whose time is up are dropped.
    fn latest(&mut self, now: std::time::Instant) -> Option<autark_common::pick::Handed> {
        self.0.retain(|(_, at)| now.duration_since(*at) < GIVEN_FOR);
        self.0.last().map(|(handed, _)| handed.clone())
    }

    fn forget(&mut self, grant: &str) {
        self.0.retain(|(handed, _)| handed.grant != grant);
    }

    /// Forgets the file under `grant` once the Gate has answered a take-back, either way; one the Gate couldn't be
    /// asked about may still wait, so it is kept.
    fn settle(&mut self, grant: &str, taken: &Result<String, NotDone>) {
        if !matches!(taken, Err(NotDone::Unreached(_))) {
            self.forget(grant);
        }
    }
}

/// Kith's sparkle, as the design draws it beside "Ask Kith".
fn kith_mark() -> gtk::Label {
    let mark = gtk::Label::new(Some("✦"));
    mark.add_css_class("kith-mark");
    mark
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
        // A field 176 px down, in a window of 776 x 148: the dialog is 680 x 52 inside 48 px of room all round.
        assert_eq!(
            frost_frame(176, (776, 148)),
            Frame {
                margin_top: 128,
                dialog: (48, 48, 680, 52),
                hole: (48, 176, 680, 52),
            }
        );
        // Near the top of the screen the window can't start above it: the dialog sits where it is asked to.
        assert_eq!(
            frost_frame(20, (776, 120)),
            Frame {
                margin_top: 0,
                dialog: (48, 20, 680, 52),
                hole: (48, 20, 680, 52),
            }
        );
        // No screen height known yet: the top.
        assert_eq!(frost_frame(0, (776, 100)).margin_top, 0);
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
    fn frosts_field_sits_at_about_a_fifth_of_the_screen() {
        assert_eq!(field_top(800), 176);
        assert_eq!(field_top(1080), 238);
        assert_eq!(field_top(0), 0);
    }

    #[test]
    fn under_frost_an_empty_field_is_the_field_alone() {
        let quiet = shape(true, false, Showing::Results, false);
        assert_eq!(
            quiet,
            Shape {
                results: false,
                chips: false,
                footer: false,
                field_only: true
            }
        );
        // A status line (what Kith was given, or taken back) still shows, under the field.
        let told = shape(true, false, Showing::Results, true);
        assert!(told.footer && !told.field_only && !told.results);
        // Typing grows the results and the chips below, in the same panel.
        let typed = shape(true, true, Showing::Results, false);
        assert!(typed.results && typed.chips && typed.footer && !typed.field_only);
        // The clipboard, the Apps view and Kith keep their own parts, and no chips.
        for showing in [Showing::Clipboard, Showing::Apps] {
            let other = shape(true, false, showing, false);
            assert!(other.results && !other.chips && other.footer && !other.field_only);
        }
        let kith = shape(true, true, Showing::Kith, false);
        assert!(!kith.chips && !kith.footer && !kith.field_only);
    }

    #[test]
    fn linen_keeps_its_layout() {
        for typed in [false, true] {
            for status in [false, true] {
                for showing in [Showing::Results, Showing::Clipboard, Showing::Apps] {
                    assert_eq!(
                        shape(false, typed, showing, status),
                        Shape {
                            results: true,
                            chips: false,
                            footer: true,
                            field_only: false
                        }
                    );
                }
                assert!(!shape(false, typed, Showing::Kith, status).footer);
            }
        }
    }

    #[test]
    fn the_chips_name_what_was_found_and_offer_the_clipboard() {
        use search::Group::{Actions, Applications, Clipboard, Files, Kith};
        assert_eq!(
            chips([Files, Files, Applications, Kith]),
            vec![Files, Applications, Clipboard]
        );
        assert_eq!(chips([Kith]), vec![Clipboard]);
        assert_eq!(
            [Applications, Files, Actions, Clipboard].map(chip_label),
            ["Apps", "Files", "Actions", "Clipboard"]
        );
    }

    #[test]
    fn the_footer_says_what_kith_was_given_or_why_not() {
        let handed = autark_common::pick::Handed {
            grant: "0123456789abcdef0123456789abcdef".to_owned(),
            name: "~/notes/plan.md".to_owned(),
            bytes: 18,
        };
        assert_eq!(
            gift_line(&Ok(handed)),
            "Kith may read ~/notes/plan.md once, for ten minutes · ^⇧K takes it back"
        );
        assert_eq!(
            gift_line(&Err("Kith doesn't read dotfiles or dot-folders".to_owned())),
            "Kith wasn't given it: Kith doesn't read dotfiles or dot-folders"
        );
    }

    #[test]
    fn the_footer_says_whether_a_file_was_taken_back() {
        assert_eq!(
            take_back_line("~/a.md", &Ok("~/a.md".to_owned())),
            "Kith can no longer read ~/a.md"
        );
        assert_eq!(
            take_back_line(
                "~/a.md",
                &Err(NotDone::Refused("Kith has taken it already".to_owned()))
            ),
            "~/a.md wasn't taken back: Kith has taken it already"
        );
    }

    #[test]
    fn a_file_is_forgotten_once_the_gate_answers_and_kept_while_it_cant_be_asked() {
        let handed = |grant: &str| autark_common::pick::Handed {
            grant: grant.to_owned(),
            name: format!("~/{grant}.md"),
            bytes: 1,
        };
        let now = std::time::Instant::now();
        let mut given = Given::default();
        given.keep(handed("a"), now);
        given.settle(
            "a",
            &Err(NotDone::Unreached("Kith isn’t running".to_owned())),
        );
        assert_eq!(given.latest(now).unwrap().grant, "a", "it may still wait");
        given.settle(
            "a",
            &Err(NotDone::Refused("Kith has taken it already".to_owned())),
        );
        assert_eq!(given.latest(now), None);
        given.keep(handed("b"), now);
        given.settle("b", &Ok("~/b.md".to_owned()));
        assert_eq!(given.latest(now), None);
    }

    #[test]
    fn the_file_given_last_and_still_waiting_is_the_one_taken_back() {
        let handed = |grant: &str| autark_common::pick::Handed {
            grant: grant.to_owned(),
            name: format!("~/{grant}.md"),
            bytes: 1,
        };
        let start = std::time::Instant::now();
        let mut given = Given::default();
        assert_eq!(given.latest(start), None);
        given.keep(handed("old"), start);
        given.keep(handed("new"), start + std::time::Duration::from_secs(60));
        let soon = start + std::time::Duration::from_secs(120);
        assert_eq!(given.latest(soon).unwrap().grant, "new");
        given.forget("new");
        assert_eq!(given.latest(soon).unwrap().grant, "old");
        // Its ten minutes are up.
        assert_eq!(given.latest(start + GIVEN_FOR), None);
    }
}
