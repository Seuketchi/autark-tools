//! Bluetooth, through BlueZ: turning it on and off, the paired devices (connect, disconnect, forget, with
//! their battery when they report it), and the ones nearby to pair, with the passkey to confirm shown in
//! the row. While the pane is on screen the laptop searches and can be found under its name.

mod picture;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use autark_common::theme;
use gtk::glib;
use gtk::prelude::*;
use zbus::OwnedObjectPath;

use crate::bluez::{self, Ask, Gadget, Radio, Snapshot};
use crate::{bus, icon, privileged, ui};

/// How long a search shows the radar with nothing on it.
const SEARCH: Duration = Duration::from_secs(30);

/// A pairing under way, started here.
struct Pairing {
    path: String,
    /// The passkey or code to show large.
    code: Option<String>,
    /// What to tell the person: the passkey to compare, the code to type, or that it's waiting.
    note: String,
    /// Waiting for "Confirm".
    answer: Option<async_channel::Sender<bool>>,
}

/// A pairing that didn't take, until it is tried again or put away.
struct Failed {
    path: String,
    name: String,
    reason: String,
}

struct Bluetooth {
    failed: RefCell<Option<Failed>>,
    /// The first stretch of a search, when the radar shows even with nothing found yet.
    looking: Cell<bool>,
    /// "Search again" was pressed, so the radar shows over the connected devices too.
    asked: Cell<bool>,
    /// Which search this is, so an earlier one's end does not end it.
    round: Cell<u32>,
    /// A "⋯" menu is up, and a reading came meanwhile: drawn once it shuts.
    menu_open: Cell<bool>,
    stale: Cell<bool>,
    connection: RefCell<Option<zbus::Connection>>,
    snapshot: RefCell<Snapshot>,
    agent: Cell<bool>,
    top: gtk::Box,
    lists: gtk::Box,
    status: gtk::Label,
    pairing: RefCell<Option<Pairing>>,
    /// Devices connecting or disconnecting, so their button waits.
    busy: RefCell<Vec<String>>,
    later: ui::Debounce,
    shown: Cell<bool>,
    /// Drawn from a reading at least once, so a reading the same as the last can be skipped.
    drawn: Cell<bool>,
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Bluetooth", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let bluetooth = Bluetooth::new(status.clone());
    column.append(&bluetooth.top);
    column.append(&bluetooth.lists);
    ui::status_at_top(&column, &status);
    page.connect_map({
        let bluetooth = bluetooth.clone();
        move |_| {
            bluetooth.shown.set(true);
            bluetooth.visible(true);
        }
    });
    page.connect_unmap({
        let bluetooth = bluetooth.clone();
        move |_| {
            bluetooth.shown.set(false);
            bluetooth.visible(false);
        }
    });
    glib::spawn_future_local({
        let bluetooth = bluetooth.clone();
        async move { bluetooth.start().await }
    });
    page.upcast()
}

impl Bluetooth {
    fn new(status: gtk::Label) -> Rc<Self> {
        Rc::new(Self {
            connection: RefCell::default(),
            snapshot: RefCell::default(),
            agent: Cell::new(false),
            top: gtk::Box::new(gtk::Orientation::Vertical, 0),
            lists: gtk::Box::new(gtk::Orientation::Vertical, 20),
            status,
            pairing: RefCell::default(),
            failed: RefCell::default(),
            looking: Cell::default(),
            asked: Cell::default(),
            round: Cell::default(),
            menu_open: Cell::default(),
            stale: Cell::default(),
            busy: RefCell::default(),
            later: ui::Debounce::default(),
            shown: Cell::new(false),
            drawn: Cell::new(false),
        })
    }

    async fn start(self: &Rc<Self>) {
        let connection = match bus::system().await {
            Ok(connection) => connection,
            Err(error) => return self.unavailable(&bus::message(error, bluez::DAEMON)),
        };
        *self.connection.borrow_mut() = Some(connection.clone());
        self.update().await;
        let weak = Rc::downgrade(self);
        let watched = bluez::watch(&connection, move || {
            if let Some(bluetooth) = weak.upgrade() {
                let again = bluetooth.clone();
                // At most twice a second, even where devices nearby never stop changing.
                bluetooth
                    .later
                    .at_most(Duration::from_millis(500), move || {
                        glib::spawn_future_local(async move { again.update().await });
                    });
            }
        })
        .await;
        if let Err(error) = watched {
            eprintln!("settings: watching BlueZ: {error}");
        }
    }

    fn connection(&self) -> Option<zbus::Connection> {
        self.connection.borrow().clone()
    }

    /// Reads BlueZ afresh, registering the pairing agent when BlueZ is new, or says it isn't running.
    async fn update(self: &Rc<Self>) {
        let Some(connection) = self.connection() else {
            return;
        };
        match bluez::read(&connection).await {
            Ok(snapshot) => {
                let was_off = !self
                    .snapshot
                    .borrow()
                    .adapter
                    .as_ref()
                    .is_some_and(|adapter| adapter.powered);
                // The same reading again is not drawn again, so a button is not rebuilt under a press.
                let same = self.drawn.get() && *self.snapshot.borrow() == snapshot;
                *self.snapshot.borrow_mut() = snapshot;
                if !same {
                    self.render();
                    self.drawn.set(true);
                }
                if !self.agent.get() {
                    self.listen(&connection).await;
                }
                // Turned on (or BlueZ started) while shown: search and be found now.
                if was_off && self.shown.get() {
                    self.visible(true);
                }
            }
            Err(error) => {
                self.agent.set(false);
                self.drawn.set(false);
                *self.snapshot.borrow_mut() = Snapshot::default();
                self.unavailable(&bus::message(error, bluez::DAEMON));
            }
        }
    }

    /// Takes the agent's questions as they come.
    async fn listen(self: &Rc<Self>, connection: &zbus::Connection) {
        let asks = match bluez::agent(connection).await {
            Ok(asks) => asks,
            Err(error) => return eprintln!("settings: BlueZ agent: {error}"),
        };
        self.agent.set(true);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(ask) = asks.recv().await {
                let Some(bluetooth) = weak.upgrade() else {
                    return;
                };
                bluetooth.asked(ask);
            }
        });
    }

    fn asked(self: &Rc<Self>, ask: Ask) {
        let mut pairing = self.pairing.borrow_mut();
        match ask {
            Ask::Confirm {
                device,
                passkey,
                answer,
            } => match pairing.as_mut().filter(|pairing| pairing.path == device) {
                Some(pairing) => {
                    let code = format!("{passkey:06}");
                    pairing.note =
                        format!("Pairing… confirm {} on the device", bluez::spaced(&code));
                    pairing.code = Some(code);
                    pairing.answer = Some(answer);
                }
                // Not started here: refused.
                None => {
                    let _ = answer.try_send(false);
                }
            },
            Ask::Show { device, code } => {
                if let Some(pairing) = pairing.as_mut().filter(|pairing| pairing.path == device) {
                    pairing.note = format!(
                        "Type {} on the device, then press Enter",
                        bluez::spaced(&code)
                    );
                    pairing.code = Some(code);
                }
            }
            Ask::Done => {
                if let Some(pairing) = pairing.as_mut() {
                    pairing.answer = None;
                }
            }
        }
        drop(pairing);
        self.render();
    }

    /// While shown: searching for devices, and findable by them.
    fn visible(self: &Rc<Self>, on: bool) {
        let Some(connection) = self.connection() else {
            return;
        };
        let Some(adapter) = self
            .snapshot
            .borrow()
            .adapter
            .clone()
            .filter(|adapter| adapter.powered)
        else {
            return;
        };
        if on {
            self.look(false);
        }
        glib::spawn_future_local(async move {
            let Ok(proxy) = bluez::AdapterProxy::builder(&connection)
                .path(adapter.path)
                .build()
                .await
            else {
                return;
            };
            // Already searching, or not, is as good.
            if on {
                let _ = proxy.start_discovery().await;
            } else {
                let _ = proxy.stop_discovery().await;
            }
            let _ = proxy.set_discoverable(on).await;
        });
    }

    /// Shows the radar for a while, over the connected devices too when it was `asked` for.
    fn look(self: &Rc<Self>, asked: bool) {
        let round = self.round.get().wrapping_add(1);
        self.round.set(round);
        self.looking.set(true);
        self.asked.set(asked);
        self.render();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(SEARCH, move || {
            if let Some(bluetooth) = weak.upgrade()
                && bluetooth.round.get() == round
            {
                bluetooth.looking.set(false);
                bluetooth.render();
            }
        });
    }

    /// Starts BlueZ's search over, which drops what it found that has since gone.
    fn search_again(self: &Rc<Self>) {
        let (Some(connection), Some(adapter)) =
            (self.connection(), self.snapshot.borrow().adapter.clone())
        else {
            return self.look(true);
        };
        self.look(true);
        glib::spawn_future_local(async move {
            let Ok(proxy) = bluez::AdapterProxy::builder(&connection)
                .path(adapter.path)
                .build()
                .await
            else {
                return;
            };
            let _ = proxy.stop_discovery().await;
            let _ = proxy.start_discovery().await;
        });
    }

    fn power(self: &Rc<Self>, path: OwnedObjectPath, on: bool) {
        let bluetooth = self.clone();
        glib::spawn_future_local(async move {
            let Some(connection) = bluetooth.connection() else {
                return;
            };
            let result = async {
                bluez::AdapterProxy::builder(&connection)
                    .path(path)
                    .build()
                    .await?
                    .set_powered(on)
                    .await
            };
            bluetooth.report(
                result
                    .await
                    .err()
                    .map(|error| bus::message(error, bluez::DAEMON)),
            );
        });
    }

    fn unavailable(self: &Rc<Self>, text: &str) {
        ui::clear(&self.top);
        ui::clear(&self.lists);
        let label = ui::note(&format!("{text} Bluetooth is set through BlueZ."));
        label.add_css_class("unavailable");
        label.set_wrap(true);
        self.top.append(&label);
        // The service is usually just off, which is root's to start; the helper does it with your password.
        let turn_on = ui::button("Turn on Bluetooth", {
            let this = self.clone();
            move |button| {
                let again = this.clone();
                privileged::apply(
                    button,
                    "turn Bluetooth on",
                    &["service", "enable", "bluetooth"],
                    None,
                    &this.status,
                    move |_| {
                        glib::spawn_future_local(async move {
                            glib::timeout_future_seconds(2).await;
                            again.start().await;
                        });
                    },
                );
            }
        });
        turn_on.set_halign(gtk::Align::Start);
        self.top.append(&turn_on);
    }

    fn report(&self, error: Option<String>) {
        self.status.set_visible(error.is_some());
        if let Some(error) = error {
            self.status.set_label(&error);
        }
    }

    fn render(self: &Rc<Self>) {
        // Not from under an open menu.
        if self.menu_open.get() {
            self.stale.set(true);
            return;
        }
        self.stale.set(false);
        ui::rebuild_keeping_focus(&[&self.top, &self.lists], || self.build_page());
    }

    fn build_page(self: &Rc<Self>) {
        let snapshot = self.snapshot.borrow().clone();
        ui::clear(&self.top);
        ui::clear(&self.lists);
        let Some(adapter) = snapshot.adapter.clone() else {
            let label = ui::note("There’s no Bluetooth adapter.");
            label.add_css_class("unavailable");
            self.top.append(&label);
            return;
        };
        if !adapter.powered {
            let turn_on = ui::button("Turn on Bluetooth", {
                let bluetooth = self.clone();
                let path = adapter.path.clone();
                move |_| bluetooth.power(path.clone(), true)
            });
            turn_on.add_css_class("suggested");
            turn_on.set_widget_name("bt:on");
            self.top.append(&picture::off(&turn_on));
            self.mine(&adapter, snapshot.mine.iter());
            return;
        }
        let power = ui::switch(true, {
            let bluetooth = self.clone();
            let path = adapter.path.clone();
            move |on| bluetooth.power(path.clone(), on)
        });
        ui::name(&power, "Bluetooth");
        power.set_widget_name("bt:power");
        let ours = if adapter.alias.is_empty() {
            "This laptop"
        } else {
            &adapter.alias
        };

        if let Some(pairing) = self.pairing.borrow().as_ref() {
            self.top
                .append(&self.pairing_picture(ours, pairing, &snapshot));
            self.mine(&adapter, snapshot.mine.iter());
            return;
        }
        if let Some(failed) = self.failed.borrow().as_ref() {
            self.top
                .append(&self.failed_picture(ours, failed, &snapshot));
            self.mine(&adapter, snapshot.mine.iter());
            return;
        }
        let connected: Vec<&Gadget> = snapshot.mine.iter().filter(|one| one.connected).collect();
        let radar = if connected.is_empty() {
            self.looking.get() || !snapshot.nearby.is_empty()
        } else {
            self.looking.get() && self.asked.get()
        };
        if radar {
            let found: Vec<picture::Found> = snapshot
                .nearby
                .iter()
                .map(|device| picture::Found {
                    glyph: bluez::glyph(&device.icon),
                    name: device.name.clone(),
                    ring: device.ring,
                })
                .collect();
            let (frame, buttons) = picture::searching(&power, &found);
            for (button, device) in buttons.iter().zip(&snapshot.nearby) {
                let bluetooth = self.clone();
                let (path, name) = (device.path.to_string(), device.name.clone());
                button.connect_clicked(move |_| {
                    bluetooth.pair_or_confirm(path.clone(), name.clone())
                });
                button.set_widget_name(&format!("bt:pair:{}", device.path));
            }
            self.top.append(&frame);
            self.mine(&adapter, snapshot.mine.iter());
            if let Some(rest) = snapshot.nearby.get(picture::HELD..)
                && !rest.is_empty()
            {
                self.nearby(rest, None);
            }
        } else if connected.is_empty() {
            let again = self.again_button();
            again.add_css_class("glass");
            self.top.append(&picture::nothing(&power, &again));
            self.mine(&adapter, snapshot.mine.iter());
        } else {
            let cards: Vec<gtk::Box> = connected
                .iter()
                .map(|device| {
                    picture::card(
                        bluez::glyph(&device.icon),
                        &device.name,
                        &status(device),
                        device.battery,
                        &[
                            self.connect_button(device).upcast(),
                            self.more(&adapter, device).upcast(),
                        ],
                    )
                })
                .collect();
            let name = if adapter.alias.is_empty() {
                "this laptop".to_owned()
            } else {
                format!("“{}”", adapter.alias)
            };
            let text = format!("This laptop shows up as {name} while this page is open");
            self.top.append(&picture::connected(&power, &text, &cards));
            self.mine(&adapter, snapshot.mine.iter().filter(|one| !one.connected));
            self.nearby(&snapshot.nearby, Some(&self.again_button()));
        }
    }

    fn pairing_picture(
        self: &Rc<Self>,
        ours: &str,
        pairing: &Pairing,
        snapshot: &Snapshot,
    ) -> gtk::Overlay {
        let device = find(snapshot, &pairing.path);
        let name = device.map_or("Device", |device| device.name.as_str());
        let mut buttons = vec![self.cancel_button(&pairing.path, name)];
        if pairing.answer.is_some() {
            buttons.push(self.pair_button("Confirm", &pairing.path, name));
        }
        picture::pairing(
            &picture::Ends {
                ours,
                theirs: name,
                glyph: bluez::glyph(device.map_or("", |device| &device.icon)),
            },
            pairing.code.as_deref(),
            &pairing.note,
            &buttons,
        )
    }

    fn failed_picture(
        self: &Rc<Self>,
        ours: &str,
        failed: &Failed,
        snapshot: &Snapshot,
    ) -> gtk::Overlay {
        let device = find(snapshot, &failed.path);
        picture::failed(
            &picture::Ends {
                ours,
                theirs: &failed.name,
                glyph: bluez::glyph(device.map_or("", |device| &device.icon)),
            },
            &format!("Couldn’t pair with {}", failed.name),
            &failed.reason,
            &[
                self.cancel_button(&failed.path, &failed.name),
                self.pair_button("Try again", &failed.path, &failed.name),
            ],
        )
    }

    fn pair_button(self: &Rc<Self>, label: &str, path: &str, name: &str) -> gtk::Button {
        let bluetooth = self.clone();
        let device = (path.to_owned(), name.to_owned());
        let button = ui::button(label, move |_| {
            bluetooth.pair_or_confirm(device.0.clone(), device.1.clone())
        });
        button.add_css_class("suggested");
        button.set_widget_name(&format!("bt:pair:{path}"));
        ui::name(&button, &format!("{label} {name}"));
        button
    }

    fn cancel_button(self: &Rc<Self>, path: &str, name: &str) -> gtk::Button {
        let bluetooth = self.clone();
        let device = path.to_owned();
        let button = ui::button("Cancel", move |_| bluetooth.cancel_pairing(device.clone()));
        button.add_css_class("glass");
        button.set_widget_name(&format!("bt:cancel:{path}"));
        ui::name(&button, &format!("Cancel pairing {name}"));
        button
    }

    fn again_button(self: &Rc<Self>) -> gtk::Button {
        let bluetooth = self.clone();
        let button = ui::button("Search again", move |_| bluetooth.search_again());
        button.set_widget_name("bt:search");
        button
    }

    fn connect_button(self: &Rc<Self>, device: &Gadget) -> gtk::Button {
        let busy = self.busy.borrow().contains(&device.path.to_string());
        let bluetooth = self.clone();
        let (path, connected) = (device.path.to_string(), device.connected);
        let button = ui::button(
            match (busy, connected) {
                (true, true) => "Disconnecting…",
                (true, false) => "Connecting…",
                (false, true) => "Disconnect",
                (false, false) => "Connect",
            },
            move |_| bluetooth.connect(path.clone(), !connected),
        );
        button.set_sensitive(!busy);
        button.set_widget_name(&format!("bt:connect:{}", device.path));
        ui::name(
            &button,
            &format!(
                "{} {}",
                if connected { "Disconnect" } else { "Connect" },
                device.name
            ),
        );
        button
    }

    /// "⋯": forgetting the device.
    fn more(self: &Rc<Self>, adapter: &Radio, device: &Gadget) -> gtk::MenuButton {
        let menu = gtk::MenuButton::new();
        menu.add_css_class("more");
        menu.set_valign(gtk::Align::Center);
        menu.set_child(Some(&super::vpn::dots()));
        menu.set_widget_name(&format!("bt:more:{}", device.path));
        ui::name(&menu, &format!("More for {}", device.name));
        let popover = gtk::Popover::new();
        popover.add_css_class("menu");
        popover.set_has_arrow(false);
        // Its right edge under the button's.
        popover.set_halign(gtk::Align::End);
        let forget = self.forget_button(adapter.path.clone(), device.path.clone(), &device.name);
        let shut = popover.downgrade();
        forget.connect_clicked(move |_| {
            if let Some(popover) = shut.upgrade() {
                popover.popdown();
            }
        });
        popover.set_child(Some(&forget));
        popover.connect_map({
            let bluetooth = Rc::downgrade(self);
            move |_| {
                if let Some(bluetooth) = bluetooth.upgrade() {
                    bluetooth.menu_open.set(true);
                }
            }
        });
        popover.connect_unmap({
            let bluetooth = Rc::downgrade(self);
            move |_| {
                let Some(bluetooth) = bluetooth.upgrade() else {
                    return;
                };
                bluetooth.menu_open.set(false);
                // Not from inside the menu's own closing.
                glib::idle_add_local_once(move || {
                    if bluetooth.stale.get() {
                        bluetooth.render();
                    }
                });
            }
        });
        menu.set_popover(Some(&popover));
        menu
    }

    /// The paired devices as rows: with their switch button while Bluetooth is on.
    fn mine<'a>(self: &Rc<Self>, adapter: &Radio, devices: impl Iterator<Item = &'a Gadget>) {
        let group = ui::group();
        for device in devices {
            let line = row(&device.icon, &device.name, Some(&status(device)));
            if adapter.powered {
                line.append(&self.connect_button(device));
            }
            line.append(&self.more(adapter, device));
            group.append(&line);
        }
        if self.snapshot.borrow().mine.is_empty() {
            group.append(&row("audio-headphones", "No devices paired yet", None));
        }
        // All of them are in the picture.
        if group.first_child().is_some() {
            self.lists.append(&ui::section("My devices", None, &group));
        }
    }

    /// The unpaired ones in range, each with its "Pair".
    fn nearby(self: &Rc<Self>, devices: &[Gadget], again: Option<&gtk::Button>) {
        let group = ui::group();
        for device in devices {
            let line = row(&device.icon, &device.name, Some("Ready to pair"));
            let button = self.pair_button("Pair", device.path.as_str(), &device.name);
            button.remove_css_class("suggested");
            line.append(&button);
            group.append(&line);
        }
        if devices.is_empty() {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            ui::mark_row(&line);
            line.add_css_class("bt-row");
            line.append(&ui::note(
                "Nothing else nearby. Put a device in pairing mode to see it here.",
            ));
            group.append(&line);
        }
        let section = ui::section("Nearby", None, &group);
        if let (Some(again), Some(top)) = (again, section.first_child().and_downcast::<gtk::Box>())
        {
            top.append(again);
        }
        self.lists.append(&section);
    }

    /// Forget, for a paired device.
    fn forget_button(
        self: &Rc<Self>,
        adapter: OwnedObjectPath,
        device: OwnedObjectPath,
        name: &str,
    ) -> gtk::Button {
        let bluetooth = self.clone();
        let widget_name = format!("bt:forget:{device}");
        let called = name.to_owned();
        let forget = ui::button("Forget…", move |button| {
            let (bluetooth, adapter, device) = (bluetooth.clone(), adapter.clone(), device.clone());
            privileged::confirm(
                button,
                &format!("Forget {called}?"),
                "It is disconnected and unpaired. To use it again you have to pair it again.",
                "Forget",
                move || bluetooth.forget(adapter, device),
            );
        });
        forget.add_css_class("flat");
        forget.add_css_class("danger");
        forget.set_widget_name(&widget_name);
        ui::name(&forget, &format!("Forget {name}"));
        forget
    }

    fn forget(self: &Rc<Self>, adapter: OwnedObjectPath, device: OwnedObjectPath) {
        let bluetooth = self.clone();
        glib::spawn_future_local(async move {
            let Some(connection) = bluetooth.connection() else {
                return;
            };
            let result = async {
                bluez::AdapterProxy::builder(&connection)
                    .path(adapter)
                    .build()
                    .await?
                    .remove_device(&device)
                    .await
            };
            bluetooth.report(
                result
                    .await
                    .err()
                    .map(|error| bus::message(error, bluez::DAEMON)),
            );
        });
    }

    fn connect(self: &Rc<Self>, path: String, on: bool) {
        let Some(connection) = self.connection() else {
            return;
        };
        self.busy.borrow_mut().push(path.clone());
        self.render();
        let bluetooth = self.clone();
        glib::spawn_future_local(async move {
            let result = async {
                let device = bluez::DeviceProxy::builder(&connection)
                    .path(path.as_str())
                    .build()
                    .await?;
                if on {
                    device.connect().await
                } else {
                    device.disconnect().await
                }
            };
            let result = result.await;
            bluetooth.busy.borrow_mut().retain(|busy| *busy != path);
            bluetooth.report(result.err().map(|error| {
                failed(
                    if on {
                        "Couldn’t connect"
                    } else {
                        "Couldn’t disconnect"
                    },
                    error,
                )
            }));
            bluetooth.render();
        });
    }

    /// Pair, then trust and connect; or, while a passkey waits, say it matches.
    fn pair_or_confirm(self: &Rc<Self>, path: String, name: String) {
        let answer = self
            .pairing
            .borrow_mut()
            .as_mut()
            .filter(|pairing| pairing.path == path)
            .and_then(|pairing| {
                pairing.note = "Pairing…".into();
                pairing.answer.take()
            });
        if let Some(answer) = answer {
            let _ = answer.try_send(true);
            self.render();
            return;
        }
        let Some(connection) = self.connection() else {
            return;
        };
        self.failed.take();
        *self.pairing.borrow_mut() = Some(Pairing {
            path: path.clone(),
            code: None,
            note: "Pairing…".into(),
            answer: None,
        });
        self.report(None);
        self.render();
        let bluetooth = self.clone();
        glib::spawn_future_local(async move {
            let result = async {
                let device = bluez::DeviceProxy::builder(&connection)
                    .path(path.as_str())
                    .build()
                    .await?;
                device.pair().await?;
                device.set_trusted(true).await?;
                // Paired is what was asked; a device that won't connect at once can be connected later.
                let _ = device.connect().await;
                Ok::<(), zbus::Error>(())
            };
            let result = result.await;
            // Cancelled here meanwhile: nothing to say.
            if bluetooth
                .pairing
                .borrow_mut()
                .take_if(|pairing| pairing.path == path)
                .is_none()
            {
                return;
            }
            *bluetooth.failed.borrow_mut() = result.err().map(|error| Failed {
                path,
                name,
                reason: reason(error),
            });
            bluetooth.render();
        });
    }

    /// Stops a pairing under way, or puts away one that failed.
    fn cancel_pairing(self: &Rc<Self>, path: String) {
        let pairing = self
            .pairing
            .borrow_mut()
            .take_if(|pairing| pairing.path == path);
        self.failed.take();
        self.render();
        let Some(pairing) = pairing else {
            return;
        };
        if let Some(answer) = pairing.answer {
            let _ = answer.try_send(false);
        }
        let Some(connection) = self.connection() else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Ok(device) = bluez::DeviceProxy::builder(&connection)
                .path(path.as_str())
                .build()
                .await
            {
                let _ = device.cancel_pairing().await;
            }
        });
    }
}

/// BlueZ's error names, in words.
fn why(error: &zbus::Error) -> Option<&'static str> {
    let zbus::Error::MethodError(name, ..) = error else {
        return None;
    };
    Some(match name.as_str() {
        "org.bluez.Error.AuthenticationCanceled" | "org.bluez.Error.AuthenticationRejected" => {
            "it was cancelled."
        }
        "org.bluez.Error.AuthenticationFailed" | "org.bluez.Error.AuthenticationTimeout" => {
            "the device didn’t confirm. Put it in pairing mode and try again."
        }
        "org.bluez.Error.ConnectionAttemptFailed" | "org.bluez.Error.Failed" => {
            "the device didn’t answer. Is it on and close by?"
        }
        "org.bluez.Error.InProgress" => "it’s already under way.",
        "org.bluez.Error.Blocked" | "org.bluez.Error.NotReady" => "Bluetooth is off or blocked.",
        _ => return None,
    })
}

fn failed(what: &str, error: zbus::Error) -> String {
    match why(&error) {
        Some(why) => format!("{what}: {why}"),
        None => format!("{what}: {}", bus::message(error, bluez::DAEMON)),
    }
}

/// Why a pairing didn't take, as its own sentence.
fn reason(error: zbus::Error) -> String {
    let Some(why) = why(&error) else {
        return bus::message(error, bluez::DAEMON);
    };
    let mut letters = why.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

fn find<'a>(snapshot: &'a Snapshot, path: &str) -> Option<&'a Gadget> {
    snapshot
        .mine
        .iter()
        .chain(&snapshot.nearby)
        .find(|device| device.path.as_str() == path)
}

fn status(device: &Gadget) -> String {
    match (device.connected, device.battery) {
        (true, Some(battery)) => format!("Connected · battery {battery}%"),
        (true, None) => "Connected".to_owned(),
        (false, _) => "Not connected".to_owned(),
    }
}

/// A row of a list: the device's sign, its name and what it is doing.
fn row(icon_name: &str, name: &str, note: Option<&str>) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    ui::mark_row(&line);
    line.add_css_class("bt-row");
    let glyph = bluez::glyph(icon_name);
    let area = gtk::DrawingArea::builder()
        .content_width(20)
        .content_height(20)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |_, cr, _, _| {
        theme::set_source(cr, &theme::look().palette.text, 1.0);
        icon::stroke(cr, glyph, 20.0);
    });
    theme::redraw_on_change(&area);
    line.append(&area);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    column.add_css_class("bt-words");
    column.set_hexpand(true);
    column.set_valign(gtk::Align::Center);
    let label = gtk::Label::new(Some(name));
    label.add_css_class("row-label");
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    column.append(&label);
    if let Some(note) = note {
        let note = ui::note(note);
        note.set_xalign(0.0);
        column.append(&note);
    }
    line.append(&column);
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluez::{Gadget, Radio};

    fn path(name: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(format!("/org/bluez/{name}")).unwrap()
    }

    fn gadget(id: &str, name: &str, connected: bool) -> Gadget {
        Gadget {
            path: path(id),
            name: name.into(),
            icon: "audio-headphones".into(),
            connected,
            battery: connected.then_some(80),
            ring: 1,
        }
    }

    /// Headphones connected, a mouse paired and a speaker nearby.
    fn around() -> Snapshot {
        Snapshot {
            adapter: Some(Radio {
                path: path("hci0"),
                alias: "fake-laptop".into(),
                powered: true,
                discovering: true,
            }),
            mine: vec![
                gadget("phones", "Fernway Headphones", true),
                gadget("mouse", "Larkspur Mouse", false),
            ],
            nearby: vec![gadget("speaker", "Tideline Speaker", false)],
        }
    }

    fn page(snapshot: Snapshot) -> Rc<Bluetooth> {
        gtk::init().expect("a display");
        let bluetooth = Bluetooth::new(ui::note(""));
        *bluetooth.snapshot.borrow_mut() = snapshot;
        bluetooth.render();
        bluetooth
    }

    fn all(widget: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        found.push(widget.clone());
        let mut child = widget.first_child();
        while let Some(next) = child {
            all(&next, found);
            child = next.next_sibling();
        }
    }

    fn widgets(bluetooth: &Bluetooth) -> Vec<gtk::Widget> {
        let mut found = Vec::new();
        all(bluetooth.top.upcast_ref(), &mut found);
        all(bluetooth.lists.upcast_ref(), &mut found);
        found
    }

    fn words(bluetooth: &Bluetooth) -> Vec<String> {
        widgets(bluetooth)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .map(|label| label.text().to_string())
            .collect()
    }

    fn says(bluetooth: &Bluetooth, text: &str) -> bool {
        words(bluetooth).iter().any(|word| word == text)
    }

    fn button(bluetooth: &Bluetooth, what: &str, device: &str) -> Option<gtk::Button> {
        let name = format!("bt:{what}:{}", path(device));
        widgets(bluetooth)
            .into_iter()
            .filter(|widget| widget.widget_name() == name.as_str())
            .find_map(|widget| widget.downcast().ok())
    }

    fn named(bluetooth: &Bluetooth, name: &str) -> bool {
        widgets(bluetooth)
            .iter()
            .any(|widget| widget.widget_name() == name)
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn connected_devices_head_the_page_as_cards() {
        let bluetooth = page(around());
        let words = words(&bluetooth);
        let count = |text: &str| words.iter().filter(|word| *word == text).count();
        assert_eq!(count("Fernway Headphones"), 1, "only its card: {words:?}");
        for text in [
            "This laptop shows up as “fake-laptop” while this page is open",
            "Connected · battery 80%",
            "My devices",
            "Larkspur Mouse",
            "Nearby",
            "Ready to pair",
        ] {
            assert!(count(text) > 0, "{text}: {words:?}");
        }
        assert!(
            widgets(&bluetooth)
                .iter()
                .any(|widget| widget.has_css_class("bt-card"))
        );
        assert!(button(&bluetooth, "connect", "phones").is_some());
        assert!(button(&bluetooth, "forget", "phones").is_some());
        assert!(named(&bluetooth, "bt:search"));
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn off_says_so_and_keeps_the_paired_devices() {
        let mut snapshot = around();
        snapshot.adapter.as_mut().unwrap().powered = false;
        let bluetooth = page(snapshot);
        assert!(says(&bluetooth, "Bluetooth is off"));
        assert!(named(&bluetooth, "bt:on"));
        assert!(button(&bluetooth, "forget", "mouse").is_some());
        assert!(button(&bluetooth, "connect", "mouse").is_none());
        assert!(!says(&bluetooth, "Nearby"));
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn with_nothing_connected_the_nearby_devices_lie_on_the_radar() {
        let mut snapshot = around();
        snapshot.mine.remove(0);
        let bluetooth = page(snapshot);
        assert!(says(&bluetooth, "Searching…"));
        let found = button(&bluetooth, "pair", "speaker").expect("its bubble");
        assert!(found.has_css_class("bt-found"));
        assert!(!says(&bluetooth, "Nearby"), "it is not listed twice");
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_search_that_finds_nothing_says_so() {
        let mut snapshot = around();
        snapshot.mine.clear();
        snapshot.nearby.clear();
        let bluetooth = page(snapshot);
        assert!(says(&bluetooth, "Nothing else nearby"));
        assert!(says(&bluetooth, "No devices paired yet"));
        assert!(named(&bluetooth, "bt:search"));
        bluetooth.looking.set(true);
        bluetooth.render();
        assert!(says(&bluetooth, "Searching…"));
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn pairing_shows_the_passkey_and_a_failure_offers_another_go() {
        let bluetooth = page(around());
        let speaker = path("speaker").to_string();
        let (answer, _answered) = async_channel::bounded(1);
        *bluetooth.pairing.borrow_mut() = Some(Pairing {
            path: speaker.clone(),
            code: Some("482913".into()),
            note: "Pairing… confirm 482 913 on the device".into(),
            answer: Some(answer),
        });
        bluetooth.render();
        for digit in [
            "4",
            "8",
            "2",
            "9",
            "1",
            "3",
            "Tideline Speaker",
            "fake-laptop",
        ] {
            assert!(says(&bluetooth, digit), "{digit}");
        }
        let confirm = button(&bluetooth, "pair", "speaker").expect("Confirm");
        assert_eq!(confirm.label().as_deref(), Some("Confirm"));
        assert!(button(&bluetooth, "cancel", "speaker").is_some());

        *bluetooth.pairing.borrow_mut() = None;
        *bluetooth.failed.borrow_mut() = Some(Failed {
            path: speaker,
            name: "Tideline Speaker".into(),
            reason: "The device didn’t confirm.".into(),
        });
        bluetooth.render();
        assert!(says(&bluetooth, "Couldn’t pair with Tideline Speaker"));
        assert!(says(&bluetooth, "The device didn’t confirm."));
        let again = button(&bluetooth, "pair", "speaker").expect("Try again");
        assert_eq!(again.label().as_deref(), Some("Try again"));
        button(&bluetooth, "cancel", "speaker")
            .expect("Cancel")
            .emit_clicked();
        assert!(!says(&bluetooth, "Couldn’t pair with Tideline Speaker"));
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn forgetting_a_device_asks_first() {
        let mut snapshot = around();
        snapshot.mine[1].name = "Buds".into();
        let bluetooth = page(snapshot);
        button(&bluetooth, "forget", "mouse")
            .expect("in its menu")
            .emit_clicked();
        let (title, ..) = crate::privileged::take_question().expect("a question");
        assert_eq!(title, "Forget Buds?");
    }
}
