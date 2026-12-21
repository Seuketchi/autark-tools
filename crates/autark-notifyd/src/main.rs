//! Notification centre and org.freedesktop.Notifications service, with widgets.

mod card;
mod centre;
mod config;
mod focus;
mod frost;
mod island;
mod server;
mod shared;
mod widgets;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autark_common::motion;
use gtk::glib;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, Layer, LayerShell};
use zbus::object_server::SignalEmitter;

use server::{Event, Notification, Server};

pub const WIDTH: i32 = 380;

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Notifyd")
        .build();
    app.connect_startup(|_| load_css());
    app.connect_activate(start);
    app.run()
}

fn start(app: &gtk::Application) {
    thread_local!(static STARTED: Cell<bool> = const { Cell::new(false) });
    if STARTED.replace(true) {
        return;
    }
    // Runs with no window open, between notifications.
    std::mem::forget(app.hold());

    let (events, received) = async_channel::unbounded();
    let kept: Arc<Mutex<Vec<server::KeptItem>>> = Arc::new(Mutex::new(Vec::new()));
    let focus = Arc::new(AtomicBool::new(
        focus::path().is_some_and(|path| focus::load(&path)),
    ));
    let app = app.clone();
    glib::spawn_future_local(async move {
        let connection = zbus::connection::Builder::session()
            .name("org.freedesktop.Notifications")
            .name("org.autark.Notifications1")
            .serve_at(server::PATH, Server::new(events.clone()))
            .serve_at(
                server::CONTROL_PATH,
                server::Control {
                    events,
                    kept: kept.clone(),
                    focus: focus.clone(),
                },
            )
            .build()
            .await;
        let connection = match connection {
            Ok(connection) => connection,
            Err(err) => {
                eprintln!(
                    "notifyd: can't serve notifications (is another notification daemon running?): {err}"
                );
                app.quit();
                return;
            }
        };
        let daemon = Daemon::new(&app, connection.clone(), kept, focus);
        daemon.follow_config();
        // Whether the Island is there to show banners, kept up to date as it comes and goes.
        {
            let weak = Rc::downgrade(&daemon);
            glib::spawn_future_local(async move {
                let result = island::watch(connection, move |present| {
                    if let Some(daemon) = weak.upgrade() {
                        daemon.island.set(present);
                    }
                })
                .await;
                if let Err(err) = result {
                    eprintln!("notifyd: can't watch for the Island: {err}");
                }
            });
        }
        // Stacked banners and the centre's cards follow the look when it changes.
        {
            let daemon = Rc::downgrade(&daemon);
            autark_common::theme::on_change(move |_| {
                if let Some(daemon) = daemon.upgrade() {
                    daemon.restack_banners();
                    daemon.centre.refresh();
                }
            });
        }
        while let Ok(event) = received.recv().await {
            match event {
                Event::Notify(notification) => daemon.notify(notification),
                Event::Close(id) => daemon.dismiss(id, server::CLOSED_BY_APP),
                Event::Toggle => daemon.toggle_centre(),
                Event::EditWidgets => daemon.centre.edit_widgets(),
                Event::Focus(on) => daemon.centre.set_focus(on),
                Event::Dismiss(id) => daemon.dismiss(id, server::DISMISSED),
                Event::Clear => daemon.clear(),
                Event::Open(id) => daemon.open(id),
                Event::Invoke(id, key) => daemon.press(id, &key),
            }
        }
    });
}

pub struct Daemon {
    connection: zbus::Connection,
    /// `notifyd.toml` as last read: it is followed while the daemon runs (see `follow_config`).
    config: RefCell<config::Notifyd>,
    _config_watch: RefCell<Option<autark_common::watch::Watch>>,
    /// Kept for the centre, newest first.
    notifications: RefCell<Vec<Notification>>,
    /// The same, as `org.autark.Notifications1.Kept` gives them to the lock screen.
    kept: Arc<Mutex<Vec<server::KeptItem>>>,
    /// Focus, shared with `org.autark.Notifications1`'s `Focus` property.
    pub do_not_disturb: Arc<AtomicBool>,
    /// Whether `org.autark.Island1` has an owner: then banners are the Island's (see `island.rs`).
    island: Cell<bool>,
    /// For the callbacks of a banner's exit.
    me: Weak<Self>,
    banner_window: gtk::ApplicationWindow,
    banners: gtk::Box,
    /// The app of each banner by notification ID, for stacking them under Frost; entries of banners that are gone
    /// are dropped the next time they stack.
    banner_apps: RefCell<HashMap<u32, String>>,
    /// The expiry timer of each transient banner handed to the Island, so a replacement cancels the one before.
    island_timers: RefCell<HashMap<u32, glib::SourceId>>,
    centre: centre::Centre,
    handlers: Rc<card::Handlers>,
    _desktop: gtk::ApplicationWindow,
    /// Widgets hold only weak references to their sources.
    _sources: Rc<widgets::Sources>,
}

impl Daemon {
    fn new(
        app: &gtk::Application,
        connection: zbus::Connection,
        kept: Arc<Mutex<Vec<server::KeptItem>>>,
        focus: Arc<AtomicBool>,
    ) -> Rc<Self> {
        Rc::new_cyclic(|daemon: &Weak<Self>| {
            let banners = gtk::Box::new(gtk::Orientation::Vertical, 8);
            let banner_window = gtk::ApplicationWindow::new(app);
            banner_window.init_layer_shell();
            banner_window.set_layer(Layer::Overlay);
            banner_window.set_namespace(Some("autark-notifications"));
            banner_window.set_anchor(Edge::Top, true);
            banner_window.set_anchor(Edge::Right, true);
            banner_window.set_margin(Edge::Top, 12);
            banner_window.set_margin(Edge::Right, 12);
            banner_window.add_css_class("notifications");
            frost::mark(&banner_window, true);
            banner_window.set_child(Some(&banners));

            let handlers = Rc::new(card::Handlers {
                action: Box::new({
                    let daemon = daemon.clone();
                    move |id, key| {
                        if let Some(daemon) = daemon.upgrade() {
                            daemon.invoke(id, key);
                        }
                    }
                }),
                dismiss: Box::new({
                    let daemon = daemon.clone();
                    move |id| {
                        if let Some(daemon) = daemon.upgrade() {
                            daemon.dismiss(id, server::DISMISSED);
                        }
                    }
                }),
            });
            let config = config::Notifyd::load();
            let focus_on = focus.load(Ordering::Relaxed);
            let sources = widgets::Sources::new(&config);
            Self {
                connection,
                config: RefCell::new(config),
                _config_watch: RefCell::default(),
                notifications: RefCell::default(),
                kept,
                do_not_disturb: focus,
                island: Cell::new(false),
                me: daemon.clone(),
                banner_window,
                banners,
                banner_apps: RefCell::default(),
                island_timers: RefCell::default(),
                centre: centre::Centre::new(app, daemon.clone(), &sources, focus_on),
                handlers,
                _desktop: widgets::desktop(app, &sources),
                _sources: sources,
            }
        })
    }

    /// Follows `notifyd.toml`: how long banners stay and how many show apply to the next banner, a lower limit trims the
    /// ones up.
    fn follow_config(self: &Rc<Self>) {
        let me = Rc::downgrade(self);
        let watch = config::follow(autark_common::config::paths("notifyd"), move |new| {
            if let Some(daemon) = me.upgrade() {
                daemon.apply_config(new);
            }
        });
        *self._config_watch.borrow_mut() = Some(watch);
    }

    fn apply_config(&self, new: config::Notifyd) {
        let old = self.config.replace(new.clone());
        if new.max_banners < old.max_banners {
            self.trim_banners();
        }
    }

    /// Past the limit the oldest banners go, as they expire: fading out.
    fn trim_banners(&self) {
        let max = self.config.borrow().max_banners;
        while self.banner_count() > max {
            let Some(oldest) = self.live_banners().last() else {
                break;
            };
            self.retire(&oldest);
        }
    }

    pub fn notifications(&self) -> Vec<Notification> {
        self.notifications.borrow().clone()
    }

    pub fn handlers(&self) -> Rc<card::Handlers> {
        self.handlers.clone()
    }

    fn notify(self: &Rc<Self>, notification: Notification) {
        let update;
        let dropped;
        {
            let mut kept = self.notifications.borrow_mut();
            update = kept.iter().any(|kept| kept.id == notification.id)
                || self.banner(notification.id).is_some();
            kept.retain(|kept| kept.id != notification.id);
            if !notification.transient {
                kept.insert(0, notification.clone());
            }
            dropped = server::trim(&mut kept, server::MAX_KEPT);
        }
        for id in dropped {
            self.remove_banner(id);
            self.emit_closed(id, server::EXPIRED);
            self.banner_closed(id);
        }
        self.share_kept();
        // With the centre open on them, new notifications show up there instead of as banners.
        let quiet = (self.do_not_disturb.load(Ordering::Relaxed)
            && notification.urgency != server::CRITICAL)
            || notification.quiet;
        if !quiet && !self.centre.shows_notifications() {
            self.present(&notification);
        }
        // A chime for something new; an update to one already shown (progress, say) comes quietly.
        if !quiet && !update && !notification.silent && notification.urgency != server::LOW {
            autark_common::audio::play(autark_common::audio::Effect::Alert);
        }
        self.centre.refresh();
    }

    /// Shows a banner where it is shown now: in the Island when it is on the bus, else in the corner.
    fn present(self: &Rc<Self>, notification: &Notification) {
        match island::Delivery::of(self.island.get()) {
            island::Delivery::Corner => self.show_banner(notification),
            island::Delivery::Island => self.banner_to_island(notification),
        }
    }

    /// Hands the banner to the Island. A banner of the corner that the same notification had before goes, since it is being
    /// replaced. A transient notification is kept nowhere, so its sender is told it expired when the banner's time is up.
    fn banner_to_island(self: &Rc<Self>, notification: &Notification) {
        self.remove_banner(notification.id);
        let timeout = island::banner_timeout(notification, self.config.borrow().banner_seconds);
        let connection = self.connection.clone();
        let n = notification.clone();
        glib::spawn_future_local(async move {
            if let Ok(emitter) = SignalEmitter::new(&connection, server::CONTROL_PATH) {
                let _ = server::Control::banner(
                    &emitter,
                    n.id,
                    &n.app_name,
                    &n.icon,
                    &n.summary,
                    &n.body,
                    n.actions.clone(),
                    n.urgency,
                    timeout.map_or(0, |t| t.as_millis().clamp(1, u128::from(u32::MAX)) as u32),
                )
                .await;
            }
        });
        // A replacement brings its own timer: the one before must not say this id expired.
        if let Some(old) = self.island_timers.borrow_mut().remove(&notification.id) {
            old.remove();
        }
        if let (true, Some(timeout)) = (notification.transient, timeout) {
            let (daemon, id) = (Rc::downgrade(self), notification.id);
            let source = glib::timeout_add_local_once(timeout, move || {
                if let Some(daemon) = daemon.upgrade() {
                    daemon.island_timers.borrow_mut().remove(&id);
                    daemon.emit_closed(id, server::EXPIRED);
                }
            });
            self.island_timers.borrow_mut().insert(id, source);
        }
    }

    fn show_banner(self: &Rc<Self>, notification: &Notification) {
        // A banner replaced under its ID is already on screen: the new one takes its place without sliding in again.
        let replaced = self.banner(notification.id).is_some();
        if let Some(old) = self.banner(notification.id) {
            self.banners.remove(&old);
        }
        let card = card::new(notification, &self.handlers);
        self.banner_apps
            .borrow_mut()
            .insert(notification.id, notification.app_name.clone());
        let instant = replaced || !motion::enabled();
        let banner = gtk::Revealer::builder()
            .reveal_child(instant)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(motion::millis(motion::STANDARD))
            .child(&card)
            .build();
        banner.set_widget_name(&notification.id.to_string());
        self.banners.prepend(&banner);
        // Past the limit the oldest go, as they expire: fading out.
        self.trim_banners();
        self.banner_window.set_visible(true);
        self.restack_banners();
        if !instant {
            reveal_when_mapped(&banner);
        }

        let Some(timeout) =
            island::banner_timeout(notification, self.config.borrow().banner_seconds)
        else {
            return;
        };
        let (daemon, banner, id, transient) = (
            Rc::downgrade(self),
            banner.downgrade(),
            notification.id,
            notification.transient,
        );
        glib::timeout_add_local_once(timeout, move || {
            let Some(daemon) = daemon.upgrade() else {
                return;
            };
            // Only this card: a replacement under the same ID has its own timer.
            if let Some(banner) = banner
                .upgrade()
                .filter(|banner| banner.parent().is_some() && !banner.has_css_class(LEAVING))
            {
                daemon.retire(&banner);
                if transient {
                    daemon.emit_closed(id, server::EXPIRED);
                }
            }
        });
    }

    /// The banners (a revealer each), newest first, but not those on their way out.
    fn live_banners(&self) -> impl Iterator<Item = gtk::Widget> {
        std::iter::successors(self.banners.first_child(), |child| child.next_sibling())
            .filter(|child| !child.has_css_class(LEAVING))
    }

    fn banner_count(&self) -> usize {
        self.live_banners().count()
    }

    fn banner(&self, id: u32) -> Option<gtk::Widget> {
        let name = id.to_string();
        self.live_banners()
            .find(|child| child.widget_name() == name)
    }

    /// Takes a banner down: it fades out over `FAST` and is removed when it has, which closes the window if it was
    /// the last. With motion off it goes at once. It stops being found by its ID at once.
    fn retire(&self, banner: &impl IsA<gtk::Widget>) {
        let banner = banner.upcast_ref::<gtk::Widget>();
        let Some(revealer) = banner.downcast_ref::<gtk::Revealer>() else {
            self.banners.remove(banner);
            self.hide_if_empty();
            return;
        };
        banner.set_widget_name("");
        banner.add_css_class(LEAVING);
        if !motion::enabled() || !banner.is_mapped() {
            self.banners.remove(banner);
            self.hide_if_empty();
            return;
        }
        revealer.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        revealer.set_transition_duration(motion::millis(motion::FAST));
        let daemon = self.me.clone();
        revealer.connect_child_revealed_notify(move |revealer| {
            if revealer.is_child_revealed() {
                return;
            }
            if let Some(daemon) = daemon.upgrade()
                && revealer.parent().is_some()
            {
                daemon.banners.remove(revealer);
                daemon.hide_if_empty();
            }
        });
        revealer.set_reveal_child(false);
    }

    fn remove_banner(&self, id: u32) {
        if let Some(banner) = self.banner(id) {
            self.retire(&banner);
        }
        self.hide_if_empty();
    }

    /// Under Frost, banners from one app stack: the newest in front with cards peeking out under it, the rest
    /// out of sight until it goes. Linen shows them all.
    fn restack_banners(&self) {
        let cards: Vec<gtk::Widget> = self.live_banners().collect();
        let mut apps = self.banner_apps.borrow_mut();
        let names: Vec<String> = cards
            .iter()
            .enumerate()
            .map(|(index, card)| {
                // A banner we know nothing about (it can't be) is its own app.
                card.widget_name()
                    .parse::<u32>()
                    .ok()
                    .and_then(|id| apps.get(&id).cloned())
                    .unwrap_or_else(|| format!("\u{0}{index}"))
            })
            .collect();
        let slots = if frost::on() {
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            frost::stacks(&refs, |_| false)
        } else {
            vec![frost::Slot::Alone; cards.len()]
        };
        for (banner, slot) in cards.iter().zip(&slots) {
            // The revealer is the banner; the card inside takes the slot. A hidden one leaves no gap either.
            if let Some(card) = banner
                .downcast_ref::<gtk::Revealer>()
                .and_then(|r| r.child())
            {
                card::apply_slot(&card, *slot);
            }
            banner.set_visible(*slot != frost::Slot::Hidden);
        }
        let live: Vec<u32> = cards
            .iter()
            .filter_map(|card| card.widget_name().parse().ok())
            .collect();
        apps.retain(|id, _| live.contains(id));
    }

    fn hide_if_empty(&self) {
        self.restack_banners();
        if self.banners.first_child().is_none() {
            self.banner_window.set_visible(false);
        }
    }

    /// Banners make way for the centre: everything they show is in it.
    fn toggle_centre(&self) {
        self.centre.toggle();
        if self.centre.shows_notifications() {
            while let Some(card) = self.banners.first_child() {
                self.banners.remove(&card);
            }
            self.hide_if_empty();
        }
    }

    pub fn dismiss(&self, id: u32, reason: u32) {
        self.notifications.borrow_mut().retain(|kept| kept.id != id);
        self.share_kept();
        self.remove_banner(id);
        self.centre.refresh();
        self.emit_closed(id, reason);
        self.banner_closed(id);
        forget_image(id);
    }

    /// Dismisses every kept notification in one step: the centre is drawn again and the lock screen told once, not once
    /// per notification. Each sender still hears that its notification closed.
    pub fn clear(&self) {
        let ids = server::ids(&self.notifications.take());
        self.share_kept();
        for &id in &ids {
            self.remove_banner(id);
            self.emit_closed(id, server::DISMISSED);
            self.banner_closed(id);
            forget_image(id);
        }
        self.centre.refresh();
    }

    /// A button of a notification was pressed: its action runs, then it is dismissed unless it is `resident`.
    pub fn press(&self, id: u32, key: &str) {
        let dismiss = self
            .notifications
            .borrow()
            .iter()
            .find(|kept| kept.id == id)
            .is_none_or(server::dismissed_by_button);
        self.invoke(id, key);
        if dismiss {
            self.dismiss(id, server::DISMISSED);
        }
    }

    /// Copies the kept notifications to where `Kept` answers from, and says they changed.
    fn share_kept(&self) {
        if let Ok(mut kept) = self.kept.lock() {
            *kept = self
                .notifications
                .borrow()
                .iter()
                .map(Notification::item)
                .collect();
        }
        let connection = self.connection.clone();
        glib::spawn_future_local(async move {
            if let Ok(emitter) = SignalEmitter::new(&connection, server::CONTROL_PATH) {
                let _ = server::Control::kept_changed(&emitter).await;
            }
        });
    }

    /// Opens a kept notification as clicking its card does: runs what opening it runs, then dismisses it. An id that is not
    /// kept is ignored.
    fn open(&self, id: u32) {
        let key = self
            .notifications
            .borrow()
            .iter()
            .find(|kept| kept.id == id)
            .map(|kept| kept.open_key().map(str::to_owned));
        let Some(key) = key else { return };
        if let Some(key) = key {
            self.invoke(id, &key);
        }
        self.dismiss(id, server::DISMISSED);
    }

    fn invoke(&self, id: u32, key: &str) {
        let uri = self
            .notifications
            .borrow()
            .iter()
            .find(|kept| kept.id == id)
            .and_then(|kept| {
                kept.opens
                    .iter()
                    .find(|(open, _)| open == key)
                    .map(|(_, uri)| uri.clone())
            });
        let context = WidgetExt::display(&self.banner_window).app_launch_context();
        if let Some(uri) = uri {
            autark_common::launch::open_uri_later("notifyd", &uri, &context);
        }
        // A token from the compositor for the click, so the sender's window may take focus: without one Wayfire keeps
        // a browser or chat app that is behind another window where it is.
        let token = context.startup_notify_id(None::<&gtk::gio::AppInfo>, &[]);
        let (connection, key) = (self.connection.clone(), key.to_owned());
        glib::spawn_future_local(async move {
            if let Ok(emitter) = SignalEmitter::new(&connection, server::PATH) {
                if let Some(token) = token {
                    let _ = Server::activation_token(&emitter, id, &token).await;
                }
                let _ = Server::action_invoked(&emitter, id, &key).await;
            }
        });
    }

    /// Tells the Island to take down the banner of a notification that is gone.
    fn banner_closed(&self, id: u32) {
        if !self.island.get() {
            return;
        }
        let connection = self.connection.clone();
        glib::spawn_future_local(async move {
            if let Ok(emitter) = SignalEmitter::new(&connection, server::CONTROL_PATH) {
                let _ = server::Control::banner_closed(&emitter, id).await;
            }
        });
    }

    fn emit_closed(&self, id: u32, reason: u32) {
        let connection = self.connection.clone();
        glib::spawn_future_local(async move {
            if let Ok(emitter) = SignalEmitter::new(&connection, server::PATH) {
                let _ = Server::notification_closed(&emitter, id, reason).await;
            }
        });
    }
}

/// Deletes the picture a notification came with as data, if it did.
fn forget_image(id: u32) {
    if let Some(dir) = server::image_dir() {
        let _ = std::fs::remove_file(dir.join(format!("{id}.png")));
    }
}

/// The class of a banner that is fading out: no longer one of the banners, only waiting to be removed.
const LEAVING: &str = "leaving";

/// Slides a banner in once it is on screen: a revealer that is told to reveal before it is mapped jumps instead.
fn reveal_when_mapped(banner: &gtk::Revealer) {
    let reveal = |banner: &gtk::Revealer| {
        let banner = banner.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(banner) = banner.upgrade() {
                banner.set_reveal_child(true);
            }
        });
    };
    if banner.is_mapped() {
        reveal(banner);
    } else {
        let done = Cell::new(false);
        banner.connect_map(move |banner| {
            if !done.replace(true) {
                reveal(banner);
            }
        });
    }
}

fn load_css() {
    autark_common::theme::install(include_str!("notifyd.css"));
}
