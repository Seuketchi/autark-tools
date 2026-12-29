//! Wi-Fi, through iwd: turning it on and off, the network it's on (address and security) with Disconnect,
//! the known networks (joining automatically or not, forgetting them), the others in range with a password
//! asked in the row, and joining a hidden network. The page follows iwd's signals and rebuilds from a
//! fresh read each time; it scans while it's on screen.

mod picture;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use autark_common::theme;
use gtk::glib;
use gtk::prelude::*;
use zbus::OwnedObjectPath;
use zeroize::Zeroizing;

use crate::iwd::{self, Snapshot};
use crate::{bus, icon, privileged, ui};
use picture::Face;

pub(super) const ARCS: [&str; 3] = [
    "M8.5 15.5a5 5 0 0 1 7 0",
    "M5 12a10 10 0 0 1 14 0",
    "M2 8.5a15 15 0 0 1 20 0",
];
pub(super) const DOT: &str = "M12 19h.01";
/// How often it scans while the page is shown and connected (iwd scans by itself while disconnected).
const SCAN_EVERY: Duration = Duration::from_secs(30);

struct Wifi {
    connection: RefCell<Option<zbus::Connection>>,
    passphrase: RefCell<Option<iwd::Passphrase>>,
    snapshot: RefCell<Snapshot>,
    /// The security of the network it's on, from iwd's diagnostics.
    security: RefCell<Option<String>>,
    top: gtk::Box,
    lists: gtk::Box,
    status: gtk::Label,
    /// The network asking for its password, and the field it's typed in, kept across rebuilds.
    asking: RefCell<Option<(String, gtk::PasswordEntry)>>,
    /// A join in progress, by network path.
    joining: RefCell<Option<String>>,
    /// Why the join asked for in a row failed, by network path, said under its field.
    failed: RefCell<Option<(String, String)>>,
    /// A "⋯" menu is open: a rebuild would close it, so it waits.
    menu_open: Cell<bool>,
    stale: Cell<bool>,
    later: ui::Debounce,
    shown: Cell<bool>,
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Wi-Fi", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let wifi = Wifi::new(status.clone());
    column.append(&wifi.top);
    column.append(&wifi.lists);
    ui::status_at_top(&column, &status);

    page.connect_map({
        let wifi = wifi.clone();
        move |_| {
            wifi.shown.set(true);
            wifi.scan();
        }
    });
    page.connect_unmap({
        let wifi = wifi.clone();
        move |_| wifi.shown.set(false)
    });
    glib::timeout_add_local(SCAN_EVERY, {
        let wifi = Rc::downgrade(&wifi);
        move || match wifi.upgrade() {
            Some(wifi) => {
                if wifi.shown.get() {
                    wifi.scan();
                }
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        }
    });
    glib::spawn_future_local({
        let wifi = wifi.clone();
        async move { wifi.start().await }
    });
    page.upcast()
}

impl Wifi {
    fn new(status: gtk::Label) -> Rc<Self> {
        Rc::new(Wifi {
            connection: RefCell::default(),
            passphrase: RefCell::default(),
            snapshot: RefCell::default(),
            security: RefCell::default(),
            top: gtk::Box::new(gtk::Orientation::Vertical, 0),
            lists: gtk::Box::new(gtk::Orientation::Vertical, 20),
            status,
            asking: RefCell::default(),
            joining: RefCell::default(),
            failed: RefCell::default(),
            menu_open: Cell::new(false),
            stale: Cell::new(false),
            later: ui::Debounce::default(),
            shown: Cell::new(false),
        })
    }

    async fn start(self: &Rc<Self>) {
        let connection = match bus::system().await {
            Ok(connection) => connection,
            Err(error) => return self.unavailable(&bus::message(error, iwd::DAEMON)),
        };
        *self.connection.borrow_mut() = Some(connection.clone());
        self.update().await;
        let weak = Rc::downgrade(self);
        let watched = iwd::watch(&connection, move || {
            if let Some(wifi) = weak.upgrade() {
                let again = wifi.clone();
                wifi.later.run(Duration::from_millis(150), move || {
                    glib::spawn_future_local(async move { again.update().await });
                });
            }
        })
        .await;
        if let Err(error) = watched {
            eprintln!("settings: watching iwd: {error}");
        }
    }

    /// Reads iwd afresh, registering the passphrase agent when iwd is new, or says it isn't running.
    async fn update(self: &Rc<Self>) {
        let Some(connection) = self.connection() else {
            return;
        };
        match self.refresh().await {
            Ok(()) => {
                if self.passphrase.borrow().is_none() {
                    match iwd::agent(&connection).await {
                        Ok(passphrase) => *self.passphrase.borrow_mut() = Some(passphrase),
                        Err(error) => eprintln!("settings: iwd agent: {error}"),
                    }
                }
            }
            Err(error) => {
                // A restarted iwd knows no agent.
                self.passphrase.borrow_mut().take();
                *self.snapshot.borrow_mut() = Snapshot::default();
                self.unavailable(&bus::message(error, iwd::DAEMON));
            }
        }
    }

    fn connection(&self) -> Option<zbus::Connection> {
        self.connection.borrow().clone()
    }

    fn unavailable(&self, text: &str) {
        ui::clear(&self.top);
        ui::clear(&self.lists);
        let label = ui::note(&format!("{text} Wi-Fi is set through iwd."));
        label.add_css_class("unavailable");
        label.set_wrap(true);
        self.top.append(&label);
    }

    fn report(&self, error: Option<String>) {
        self.status.set_visible(error.is_some());
        if let Some(error) = error {
            self.status.set_label(&error);
        }
    }

    fn scan(self: &Rc<Self>) {
        let Some(connection) = self.connection() else {
            return;
        };
        let Some(device) = self
            .snapshot
            .borrow()
            .device
            .clone()
            .filter(|device| device.state.is_some())
        else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Ok(station) = iwd::StationProxy::builder(&connection)
                .path(device.path)
                .build()
                .await
            {
                // Refused while iwd is already scanning, which is as good.
                let _ = station.scan().await;
            }
        });
    }

    async fn refresh(self: &Rc<Self>) -> zbus::Result<()> {
        let Some(connection) = self.connection() else {
            return Ok(());
        };
        let snapshot = iwd::read(&connection).await?;
        let security = match &snapshot.device {
            Some(device) if device.connected.is_some() => {
                iwd::security(&connection, &device.path).await
            }
            _ => None,
        };
        let first = self.snapshot.borrow().device.is_none();
        *self.snapshot.borrow_mut() = snapshot;
        *self.security.borrow_mut() = security;
        self.render();
        if first && self.shown.get() {
            self.scan();
        }
        Ok(())
    }

    /// Rebuilds the page from the last read, keeping keyboard focus where it was.
    fn render(self: &Rc<Self>) {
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
        let Some(device) = snapshot.device.clone() else {
            let label = ui::note("There’s no Wi-Fi device.");
            label.add_css_class("unavailable");
            self.top.append(&label);
            return;
        };
        let current = snapshot
            .networks
            .iter()
            .find(|network| network.connected)
            .cloned();
        let joining = self.joining.borrow().clone().and_then(|path| {
            snapshot
                .networks
                .iter()
                .find(|network| network.path.as_str() == path)
                .map(|network| network.name.clone())
        });
        let connecting = device.state.as_deref() == Some("connecting");
        let face = if !device.powered {
            Face::Off
        } else if let Some(name) = joining {
            Face::Joining(name)
        } else if let Some(network) = &current {
            Face::On {
                name: network.name.clone(),
                details: self.details(&device, network),
            }
        } else if connecting {
            Face::Joining("Wi-Fi".into())
        } else {
            Face::Searching {
                title: if device.scanning {
                    "Searching…"
                } else {
                    "Not connected"
                },
                found: snapshot
                    .networks
                    .iter()
                    .filter(|network| network.known.is_none())
                    .skip(1)
                    .take(2)
                    .map(|network| (network.name.clone(), network.kind != "open"))
                    .collect(),
            }
        };
        let mut buttons: Vec<gtk::Widget> = Vec::new();
        match &face {
            Face::Joining(_) => {
                let cancel = self.station_button("Cancel", &device.path);
                cancel.set_widget_name("wifi:abort");
                ui::name(&cancel, "Stop joining");
                buttons.push(cancel.upcast());
            }
            Face::On { name, .. } => {
                let disconnect = self.station_button("Disconnect", &device.path);
                disconnect.set_widget_name("wifi:disconnect");
                ui::name(&disconnect, &format!("Disconnect from {name}"));
                buttons.push(disconnect.upcast());
                let known = current
                    .as_ref()
                    .and_then(|network| network.known.as_ref())
                    .and_then(|path| snapshot.known.iter().find(|known| known.path == *path));
                if let Some(known) = known {
                    let menu = self.more(known);
                    menu.add_css_class("glass");
                    buttons.push(menu.upcast());
                }
            }
            _ => {}
        }
        let searching = matches!(face, Face::Searching { .. });
        self.top
            .append(&picture::header(face, &self.power(&device), &buttons));

        self.known_section(&snapshot, device.powered);
        if device.powered {
            self.others_section(&snapshot, searching && device.scanning, device.scanning);
        }
    }

    /// "Connected · 192.168.1.24 · WPA3-Personal", for the network it's on.
    fn details(&self, device: &iwd::WifiDevice, network: &iwd::InRange) -> String {
        let mut details = vec!["Connected".to_owned()];
        details.extend(iwd::address(&device.interface));
        details.push(
            self.security
                .borrow()
                .clone()
                .unwrap_or_else(|| kind(&network.kind).into()),
        );
        details.join(" · ")
    }

    /// The switch that turns Wi-Fi on and off.
    fn power(self: &Rc<Self>, device: &iwd::WifiDevice) -> gtk::Switch {
        let wifi = self.clone();
        let path = device.path.clone();
        let power = ui::switch(device.powered, move |on| {
            let (wifi, path) = (wifi.clone(), path.clone());
            glib::spawn_future_local(async move {
                let Some(connection) = wifi.connection() else {
                    return;
                };
                let result = async {
                    iwd::DeviceProxy::builder(&connection)
                        .path(path)
                        .build()
                        .await?
                        .set_powered(on)
                        .await
                };
                wifi.report(
                    result
                        .await
                        .err()
                        .map(|error| bus::message(error, iwd::DAEMON)),
                );
            });
        });
        ui::name(&power, "Wi-Fi");
        power.set_widget_name("wifi:power");
        power
    }

    /// Disconnect, and Cancel while joining: both make the station drop what it's doing.
    fn station_button(self: &Rc<Self>, label: &str, device: &OwnedObjectPath) -> gtk::Button {
        let wifi = self.clone();
        let path = device.clone();
        let button = ui::button(label, move |_| {
            let (wifi, path) = (wifi.clone(), path.clone());
            glib::spawn_future_local(async move {
                let Some(connection) = wifi.connection() else {
                    return;
                };
                let result = async {
                    iwd::StationProxy::builder(&connection)
                        .path(path)
                        .build()
                        .await?
                        .disconnect()
                        .await
                };
                wifi.report(
                    result
                        .await
                        .err()
                        .map(|error| bus::message(error, iwd::DAEMON)),
                );
            });
        });
        button.add_css_class("glass");
        button
    }

    /// The networks joined before, but for the one it's on, which heads the page.
    fn known_section(self: &Rc<Self>, snapshot: &Snapshot, powered: bool) {
        let group = ui::group();
        for known in &snapshot.known {
            let in_range = snapshot
                .networks
                .iter()
                .find(|network| network.known.as_ref() == Some(&known.path));
            if powered && in_range.is_some_and(|network| network.connected) {
                continue;
            }
            let note = match (powered, in_range) {
                (false, _) => known.auto_connect.then(|| "Joins automatically".to_owned()),
                (true, None) => Some("Not in range".to_owned()),
                (true, Some(network)) => Some(if known.auto_connect {
                    format!("{} · joins automatically", kind(&network.kind))
                } else {
                    kind(&network.kind).to_owned()
                }),
            };
            let line = row(
                &fan(in_range.map(|network| iwd::bars(network.signal))),
                &known.name,
                note.as_deref(),
            );
            if let Some(network) = in_range {
                line.append(&self.join_end(network.path.as_str(), &network.name, false));
            }
            line.append(&self.more(known));
            group.append(&line);
        }
        if group.first_child().is_some() {
            self.lists
                .append(&ui::section("Known networks", None, &group));
        }
    }

    /// The "⋯" of a known network: joining it by itself, and forgetting it.
    fn more(self: &Rc<Self>, known: &iwd::Known) -> gtk::MenuButton {
        let menu = gtk::MenuButton::new();
        menu.add_css_class("more");
        menu.set_valign(gtk::Align::Center);
        menu.set_child(Some(&super::vpn::dots()));
        menu.set_widget_name(&format!("wifi:more:{}", known.path));
        ui::name(&menu, &format!("More for {}", known.name));
        let popover = gtk::Popover::new();
        popover.add_css_class("menu");
        popover.set_has_arrow(false);
        // Its right edge under the button's.
        popover.set_halign(gtk::Align::End);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 2);

        let (wifi, path, on) = (Rc::downgrade(self), known.path.clone(), !known.auto_connect);
        let shut = popover.downgrade();
        let auto = item(known.auto_connect, "Join automatically", move |_| {
            if let Some(popover) = shut.upgrade() {
                popover.popdown();
            }
            if let Some(wifi) = wifi.upgrade() {
                wifi.join_automatically(path.clone(), on);
            }
        });
        auto.set_widget_name(&format!("wifi:auto:{}", known.path));
        ui::name(&auto, &format!("Join {} automatically", known.name));
        auto.update_state(&[gtk::accessible::State::Pressed(if known.auto_connect {
            gtk::AccessibleTristate::True
        } else {
            gtk::AccessibleTristate::False
        })]);
        column.append(&auto);

        let forget = self.forget_button(known.path.clone(), &known.name);
        let shut = popover.downgrade();
        forget.connect_clicked(move |_| {
            if let Some(popover) = shut.upgrade() {
                popover.popdown();
            }
        });
        column.append(&forget);
        popover.set_child(Some(&column));
        popover.connect_map({
            let wifi = Rc::downgrade(self);
            move |_| {
                if let Some(wifi) = wifi.upgrade() {
                    wifi.menu_open.set(true);
                }
            }
        });
        popover.connect_unmap({
            let wifi = Rc::downgrade(self);
            move |_| {
                let Some(wifi) = wifi.upgrade() else {
                    return;
                };
                wifi.menu_open.set(false);
                // Not from inside the menu's own closing.
                glib::idle_add_local_once(move || {
                    if wifi.stale.get() {
                        wifi.render();
                    }
                });
            }
        });
        menu.set_popover(Some(&popover));
        menu
    }

    fn join_automatically(self: &Rc<Self>, path: OwnedObjectPath, on: bool) {
        let wifi = self.clone();
        glib::spawn_future_local(async move {
            let Some(connection) = wifi.connection() else {
                return;
            };
            let result = async {
                iwd::KnownNetworkProxy::builder(&connection)
                    .path(path)
                    .build()
                    .await?
                    .set_auto_connect(on)
                    .await
            };
            wifi.report(
                result
                    .await
                    .err()
                    .map(|error| bus::message(error, iwd::DAEMON)),
            );
        });
    }

    /// The networks in range it has never joined, and the way to one that hides its name.
    fn others_section(self: &Rc<Self>, snapshot: &Snapshot, searching: bool, scanning: bool) {
        let group = ui::group();
        for network in snapshot
            .networks
            .iter()
            .filter(|network| network.known.is_none() && !network.connected)
        {
            let path = network.path.to_string();
            let enterprise = network.kind == "8021x";
            let note = if enterprise {
                "Needs a provisioning file in /var/lib/iwd"
            } else {
                kind(&network.kind)
            };
            let line = row(
                &fan(Some(iwd::bars(network.signal))),
                &network.name,
                Some(note),
            );
            let asking = self
                .asking
                .borrow()
                .as_ref()
                .filter(|(asked, _)| *asked == path)
                .map(|(_, entry)| entry.clone());
            match asking {
                Some(entry) if self.joining.borrow().as_deref() != Some(path.as_str()) => {
                    group.append(&self.asking_row(line, &entry, &path, &network.name));
                }
                _ => {
                    let end = self.join_end(&path, &network.name, network.kind == "psk");
                    end.set_sensitive(!enterprise && self.joining.borrow().is_none());
                    line.append(&end);
                    group.append(&line);
                }
            }
        }
        if searching {
            group.append(&skeleton(150));
            group.append(&skeleton(110));
        } else if group.first_child().is_none() {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
            ui::mark_row(&line);
            line.append(&ui::note(if scanning {
                "Searching…"
            } else {
                "No other networks in range"
            }));
            group.append(&line);
        }

        let wifi = self.clone();
        let hidden = ui::button("Join a hidden network…", move |button| {
            wifi.join_hidden(button.root().and_downcast::<gtk::Window>().as_ref())
        });
        hidden.set_widget_name("wifi:hidden");
        let section = ui::section("Other networks", None, &group);
        if let Some(heading) = section.first_child().and_downcast::<gtk::Box>() {
            heading.append(&hidden);
        }
        self.lists.append(&section);
    }

    /// The row of the network being joined, grown to take its password: its words, then the field with Cancel and
    /// Join, then why the last try failed.
    fn asking_row(
        self: &Rc<Self>,
        words: gtk::Box,
        entry: &gtk::PasswordEntry,
        path: &str,
        name: &str,
    ) -> gtk::Box {
        let block = gtk::Box::new(gtk::Orientation::Vertical, 10);
        ui::mark_row(&block);
        block.add_css_class("wifi-asking");
        words.remove_css_class("row");
        words.remove_css_class("app-row");
        block.append(&words);
        let failed = self
            .failed
            .borrow()
            .as_ref()
            .filter(|(failed, _)| failed == path)
            .map(|(_, why)| why.clone());

        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.add_css_class("wifi-answer");
        let had_focus = entry.has_focus();
        if let Some(parent) = entry.parent().and_downcast::<gtk::Box>() {
            parent.remove(entry);
        }
        entry.set_hexpand(true);
        if failed.is_some() {
            entry.add_css_class("error");
        } else {
            entry.remove_css_class("error");
        }
        line.append(entry);
        if had_focus {
            entry.grab_focus();
        }
        let wifi = self.clone();
        let cancel = ui::button("Cancel", move |_| {
            wifi.asking.borrow_mut().take();
            wifi.failed.borrow_mut().take();
            wifi.render();
        });
        cancel.set_widget_name(&format!("wifi:cancel:{path}"));
        ui::name(&cancel, &format!("Cancel joining {name}"));
        line.append(&cancel);
        let join = self.join_button(path.to_owned(), name, true);
        join.add_css_class("suggested");
        line.append(&join);
        block.append(&line);

        if let Some(why) = failed {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            line.add_css_class("wifi-failed");
            line.append(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
            let why = gtk::Label::new(Some(&why));
            why.set_wrap(true);
            why.set_xalign(0.0);
            line.append(&why);
            block.append(&line);
        }
        block
    }

    /// The end of a row that can be joined: Join, or how far it has got.
    fn join_end(self: &Rc<Self>, path: &str, name: &str, needs_password: bool) -> gtk::Widget {
        if self.joining.borrow().as_deref() != Some(path) {
            return self
                .join_button(path.to_owned(), name, needs_password)
                .upcast();
        }
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.set_valign(gtk::Align::Center);
        line.append(&gtk::Spinner::builder().spinning(true).build());
        line.append(&ui::note("Joining…"));
        line.upcast()
    }

    /// Forget, for a known network.
    fn forget_button(self: &Rc<Self>, path: OwnedObjectPath, name: &str) -> gtk::Button {
        let wifi = self.clone();
        let widget_name = format!("wifi:forget:{path}");
        let network = name.to_owned();
        let forget = item(false, "Forget…", move |button| {
            let (wifi, path) = (wifi.clone(), path.clone());
            privileged::confirm(
                button,
                &format!("Forget {network}?"),
                "It won't be joined automatically any more, and joining it again may need its password. If you're on it now, you're disconnected.",
                "Forget",
                move || wifi.forget(path),
            );
        });
        ui::name(&forget, &format!("Forget {name}"));
        forget.set_widget_name(&widget_name);
        forget
    }

    fn forget(self: &Rc<Self>, path: OwnedObjectPath) {
        let wifi = self.clone();
        glib::spawn_future_local(async move {
            let Some(connection) = wifi.connection() else {
                return;
            };
            let result = async {
                iwd::KnownNetworkProxy::builder(&connection)
                    .path(path)
                    .build()
                    .await?
                    .forget()
                    .await
            };
            wifi.report(
                result
                    .await
                    .err()
                    .map(|error| bus::message(error, iwd::DAEMON)),
            );
        });
    }

    /// Join: a secured network not known yet asks for its password in the row first.
    fn join_button(self: &Rc<Self>, path: String, name: &str, needs_password: bool) -> gtk::Button {
        let wifi = self.clone();
        let label = name.to_owned();
        let widget_name = format!("wifi:join:{path}");
        let button = ui::button("Join", move |_| {
            let typed = wifi
                .asking
                .borrow()
                .as_ref()
                .filter(|(asked, _)| *asked == path)
                .map(|(_, entry)| Zeroizing::new(entry.text().to_string()));
            match (needs_password, typed) {
                (true, None) => {
                    let entry = gtk::PasswordEntry::builder()
                        .placeholder_text("Password")
                        .show_peek_icon(true)
                        .width_chars(16)
                        .valign(gtk::Align::Center)
                        .build();
                    entry.add_css_class("field");
                    ui::name(&entry, &format!("Password for {label}"));
                    entry.set_widget_name(&format!("wifi:password:{path}"));
                    let (again, asked, label) = (wifi.clone(), path.clone(), label.clone());
                    entry.connect_activate(move |entry| {
                        again.join(
                            asked.clone(),
                            label.clone(),
                            Some(Zeroizing::new(entry.text().to_string())),
                        )
                    });
                    *wifi.asking.borrow_mut() = Some((path.clone(), entry.clone()));
                    wifi.failed.borrow_mut().take();
                    wifi.render();
                    entry.grab_focus();
                }
                (_, typed) => wifi.join(path.clone(), label.clone(), typed),
            }
        });
        ui::name(&button, &format!("Join {name}"));
        button.set_widget_name(&widget_name);
        button
    }

    fn join(self: &Rc<Self>, path: String, name: String, passphrase: Option<Zeroizing<String>>) {
        let Some(connection) = self.connection() else {
            return;
        };
        if let Some(slot) = self.passphrase.borrow().as_ref()
            && let Ok(mut slot) = slot.lock()
        {
            *slot = passphrase.clone();
        }
        *self.joining.borrow_mut() = Some(path.clone());
        self.failed.borrow_mut().take();
        self.report(None);
        self.render();
        let wifi = self.clone();
        glib::spawn_future_local(async move {
            let result = async {
                iwd::NetworkProxy::builder(&connection)
                    .path(path.as_str())
                    .build()
                    .await?
                    .connect()
                    .await
            };
            let result = result.await;
            wifi.joining.borrow_mut().take();
            wifi.clear_passphrase();
            match result {
                Ok(()) => {
                    wifi.asking.borrow_mut().take();
                    wifi.report(None);
                }
                Err(error) => {
                    let why = joining_failed(&name, passphrase.is_some(), error);
                    // Under the row's own field when it has one, else at the top.
                    if wifi
                        .asking
                        .borrow()
                        .as_ref()
                        .is_some_and(|(asked, _)| *asked == path)
                    {
                        *wifi.failed.borrow_mut() = Some((path.clone(), why));
                    } else {
                        wifi.report(Some(why));
                    }
                }
            }
            wifi.render();
        });
    }

    fn clear_passphrase(&self) {
        if let Some(slot) = self.passphrase.borrow().as_ref()
            && let Ok(mut slot) = slot.lock()
        {
            slot.take();
        }
    }

    /// A dialog for a network that doesn't broadcast its name: the name, and its password if it has one.
    fn join_hidden(self: &Rc<Self>, parent: Option<&gtk::Window>) {
        let Some(device) = self.snapshot.borrow().device.clone() else {
            return;
        };
        let window = gtk::Window::builder()
            .title("Join a hidden network")
            .modal(true)
            .resizable(false)
            .default_width(380)
            // Its own heading says what it is; Escape and Cancel close it.
            .decorated(false)
            .build();
        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed({
            let window = window.downgrade();
            move |_, key, _, _| match (key, window.upgrade()) {
                (gtk::gdk::Key::Escape, Some(window)) => {
                    window.close();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        window.add_controller(escape);
        window.set_transient_for(parent);
        window.set_application(parent.and_then(|parent| parent.application()).as_ref());
        window.add_css_class("settings");
        window.add_css_class("dialog");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.add_css_class("page");
        let heading = gtk::Label::new(Some("Join a hidden network"));
        heading.add_css_class("section-heading");
        column.append(&heading);
        let name = gtk::Entry::builder()
            .placeholder_text("Network name")
            .build();
        name.add_css_class("field");
        ui::name(&name, "Network name");
        column.append(&name);
        let password = gtk::PasswordEntry::builder()
            .placeholder_text("Password, if it has one")
            .show_peek_icon(true)
            .build();
        password.add_css_class("field");
        ui::name(&password, "Password");
        column.append(&password);
        let problem = ui::note("");
        problem.add_css_class("error");
        problem.set_wrap(true);
        problem.set_visible(false);
        column.append(&problem);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::Center);
        let cancel = ui::button("Cancel", {
            let window = window.downgrade();
            move |_| {
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            }
        });
        let join = ui::button("Join", |_| {});
        join.add_css_class("suggested");
        buttons.append(&cancel);
        buttons.append(&join);
        column.append(&buttons);
        window.set_child(Some(&column));

        let submit = {
            let (wifi, window, name, password, problem, join) = (
                self.clone(),
                window.downgrade(),
                name.clone(),
                password.clone(),
                problem.clone(),
                join.clone(),
            );
            move || {
                let ssid = name.text().trim().to_owned();
                if ssid.is_empty() {
                    problem.set_label("Type the network’s name.");
                    problem.set_visible(true);
                    return;
                }
                let Some(connection) = wifi.connection() else {
                    return;
                };
                let typed = Some(Zeroizing::new(password.text().to_string()))
                    .filter(|typed| !typed.is_empty());
                if let Some(slot) = wifi.passphrase.borrow().as_ref()
                    && let Ok(mut slot) = slot.lock()
                {
                    *slot = typed.clone();
                }
                join.set_sensitive(false);
                problem.set_visible(false);
                let (wifi, window, problem, join, path) = (
                    wifi.clone(),
                    window.clone(),
                    problem.clone(),
                    join.clone(),
                    device.path.clone(),
                );
                glib::spawn_future_local(async move {
                    let result = async {
                        iwd::StationProxy::builder(&connection)
                            .path(path)
                            .build()
                            .await?
                            .connect_hidden_network(&ssid)
                            .await
                    };
                    let result = result.await;
                    wifi.clear_passphrase();
                    join.set_sensitive(true);
                    match result {
                        Ok(()) => {
                            if let Some(window) = window.upgrade() {
                                window.close();
                            }
                        }
                        Err(error) => {
                            problem.set_label(&joining_failed(&ssid, typed.is_some(), error));
                            problem.set_visible(true);
                        }
                    }
                });
            }
        };
        let submit = Rc::new(submit);
        join.connect_clicked({
            let submit = submit.clone();
            move |_| submit()
        });
        password.connect_activate({
            let submit = submit.clone();
            move |_| submit()
        });
        name.connect_activate(move |_| submit());
        window.present();
    }
}

/// Why joining failed, in words: iwd says little more than that it did.
fn joining_failed(name: &str, with_password: bool, error: zbus::Error) -> String {
    match &error {
        zbus::Error::MethodError(kind, ..) => match kind.as_str() {
            "net.connman.iwd.Failed" | "net.connman.iwd.InvalidFormat" if with_password => {
                format!("Couldn’t join {name}. Check the password.")
            }
            "net.connman.iwd.Failed" => format!("Couldn’t join {name}."),
            "net.connman.iwd.Aborted" | "net.connman.iwd.Agent.Error.Canceled" => {
                format!("Joining {name} was cancelled.")
            }
            "net.connman.iwd.NotFound" => format!("{name} isn’t in range."),
            "net.connman.iwd.NotSupported" => {
                format!("{name} uses security iwd can’t join from here.")
            }
            _ => format!("Couldn’t join {name}: {}", bus::message(error, iwd::DAEMON)),
        },
        _ => format!("Couldn’t join {name}: {}", bus::message(error, iwd::DAEMON)),
    }
}

/// The Wi-Fi fan with `bars` of three lit, or all faint when out of range.
fn fan(bars: Option<u8>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(18)
        .content_height(18)
        .valign(gtk::Align::Center)
        .build();
    area.set_draw_func(move |_, cr, _, _| {
        let look = theme::look();
        let lit = bars.unwrap_or(0);
        for (index, arc) in ARCS.iter().enumerate() {
            theme::set_source(
                cr,
                &look.palette.text,
                if (index as u8) < lit { 1.0 } else { 0.22 },
            );
            icon::stroke(cr, arc, 18.0);
        }
        theme::set_source(
            cr,
            &look.palette.text,
            if bars.is_some() { 1.0 } else { 0.22 },
        );
        icon::stroke(cr, DOT, 18.0);
    });
    theme::redraw_on_change(&area);
    ui::name(
        &area,
        &match bars {
            Some(bars) => format!("Signal {bars} of 3"),
            None => "Not in range".to_owned(),
        },
    );
    area
}

/// What a network asks for, by iwd's kind.
fn kind(kind: &str) -> &'static str {
    if kind == "open" { "Open" } else { "Secured" }
}

/// A network's row: its signal, its name with what is said about it, and room for what can be done.
fn row(lead: &impl IsA<gtk::Widget>, name: &str, note: Option<&str>) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    ui::mark_row(&line);
    line.add_css_class("wifi-row");
    line.append(lead);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    column.add_css_class("wifi-words");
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

/// A row for a network still being found.
fn skeleton(width: i32) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    ui::mark_row(&line);
    line.add_css_class("wifi-skeleton");
    for (wide, high) in [(20, 20), (width, 10)] {
        let bone = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bone.add_css_class("bone");
        bone.set_size_request(wide, high);
        bone.set_valign(gtk::Align::Center);
        line.append(&bone);
    }
    line.set_accessible_role(gtk::AccessibleRole::Presentation);
    line
}

/// A line of a "⋯" menu, ticked when what it turns on is on.
fn item(ticked: bool, label: &str, clicked: impl Fn(&gtk::Button) + 'static) -> gtk::Button {
    let button = ui::button(label, clicked);
    button.add_css_class("flat");
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let tick = gtk::Image::from_icon_name("object-select-symbolic");
    tick.set_opacity(if ticked { 1.0 } else { 0.0 });
    line.append(&tick);
    line.append(&gtk::Label::new(Some(label)));
    button.set_child(Some(&line));
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(name: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(format!("/net/connman/iwd/{name}")).unwrap()
    }

    fn network(id: &str, name: &str, kind: &str, known: bool) -> iwd::InRange {
        iwd::InRange {
            path: path(id),
            name: name.into(),
            kind: kind.into(),
            connected: false,
            known: known.then(|| path(&format!("known/{id}"))),
            signal: -5500,
        }
    }

    fn known(id: &str, name: &str) -> iwd::Known {
        iwd::Known {
            path: path(&format!("known/{id}")),
            name: name.into(),
            kind: "psk".into(),
            auto_connect: true,
            last_connected: String::new(),
        }
    }

    /// On Home 5G, with Home and Office known and two others in range.
    fn around(powered: bool) -> Snapshot {
        let mut here = network("here", "Home 5G", "psk", true);
        here.connected = true;
        Snapshot {
            device: Some(iwd::WifiDevice {
                path: path("0/3"),
                interface: "wlan-none".into(),
                powered,
                state: powered.then(|| "connected".into()),
                connected: powered.then(|| path("here")),
                scanning: false,
            }),
            networks: if powered {
                vec![
                    here,
                    network("home", "Home", "psk", true),
                    network("cafe", "Cafe Luna", "psk", false),
                    network("air", "FreeAirport", "open", false),
                ]
            } else {
                Vec::new()
            },
            known: vec![
                known("here", "Home 5G"),
                known("home", "Home"),
                known("office", "Office"),
            ],
        }
    }

    fn page(snapshot: Snapshot) -> Rc<Wifi> {
        gtk::init().expect("a display");
        let wifi = Wifi::new(ui::note(""));
        *wifi.snapshot.borrow_mut() = snapshot;
        *wifi.security.borrow_mut() = Some("WPA3-Personal".into());
        wifi.render();
        wifi
    }

    fn all(widget: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        found.push(widget.clone());
        let mut child = widget.first_child();
        while let Some(next) = child {
            all(&next, found);
            child = next.next_sibling();
        }
    }

    fn widgets(wifi: &Wifi) -> Vec<gtk::Widget> {
        let mut found = Vec::new();
        all(wifi.top.upcast_ref(), &mut found);
        all(wifi.lists.upcast_ref(), &mut found);
        found
    }

    fn words(wifi: &Wifi) -> Vec<String> {
        widgets(wifi)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .map(|label| label.text().to_string())
            .collect()
    }

    fn button(wifi: &Wifi, name: &str) -> Option<gtk::Button> {
        widgets(wifi)
            .into_iter()
            .filter(|widget| widget.widget_name() == name)
            .find_map(|widget| widget.downcast().ok())
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn the_network_it_is_on_heads_the_page_and_the_rest_are_listed() {
        let wifi = page(around(true));
        let words = words(&wifi);
        let count = |text: &str| words.iter().filter(|word| *word == text).count();
        assert_eq!(count("Home 5G"), 1, "only in the picture: {words:?}");
        for text in [
            "Connected · WPA3-Personal",
            "Secured · joins automatically",
            "Not in range",
            "Cafe Luna",
            "Open",
        ] {
            assert!(count(text) > 0, "{text}: {words:?}");
        }
        assert!(button(&wifi, "wifi:disconnect").is_some());
        assert!(button(&wifi, "wifi:hidden").is_some());
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn off_says_so_and_keeps_the_known_networks() {
        let wifi = page(around(false));
        let words = words(&wifi);
        for text in ["Wi-Fi is off", "Joins automatically", "Office", "Home 5G"] {
            assert!(words.iter().any(|word| word == text), "{text}: {words:?}");
        }
        assert!(!words.iter().any(|word| word == "Other networks"));
        assert!(button(&wifi, "wifi:hidden").is_none());
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_secured_network_asks_for_its_password_in_its_row() {
        let wifi = page(around(true));
        let cafe = path("cafe").to_string();
        button(&wifi, &format!("wifi:join:{cafe}"))
            .expect("its Join")
            .emit_clicked();
        let asking = widgets(&wifi)
            .into_iter()
            .find(|widget| widget.has_css_class("wifi-asking"))
            .expect("the row has grown");
        let mut inside = Vec::new();
        all(&asking, &mut inside);
        assert!(
            inside
                .iter()
                .any(|widget| widget.is::<gtk::PasswordEntry>())
        );
        assert!(button(&wifi, &format!("wifi:cancel:{cafe}")).is_some());

        *wifi.failed.borrow_mut() = Some((cafe, "Couldn’t join Cafe Luna.".into()));
        wifi.render();
        assert!(
            words(&wifi)
                .iter()
                .any(|word| word == "Couldn’t join Cafe Luna.")
        );
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn forgetting_a_network_asks_first() {
        let wifi = page(around(true));
        let office = path("known/office");
        button(&wifi, &format!("wifi:forget:{office}"))
            .expect("in its menu")
            .emit_clicked();
        let (title, ..) = crate::privileged::take_question().expect("a question");
        assert_eq!(title, "Forget Office?");
        assert!(button(&wifi, &format!("wifi:auto:{office}")).is_some());
    }
}
