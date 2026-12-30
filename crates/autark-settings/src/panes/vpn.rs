//! VPN: the OpenVPN profiles in `~/.config/openvpn`, as autark-vpn.sh keeps them, and the WireGuard ones in
//! `~/.config/wireguard`, each with a switch, through the root helper (`org.autark.Vpn1`). Connecting asks for an
//! administrator's password first (polkit keeps it for the session); what openvpn then asks for, a code or a login, is
//! asked here, and a WireGuard tunnel's keys are answered from the keyring without asking. A tunnel that could cut a
//! remote session is kept only by a click. A login can be saved for an OpenVPN profile, in its `auth` file as the
//! script saves it; nothing else typed here is kept. A profile can be removed, and an OpenVPN one renamed, while its
//! tunnel is down. Profiles are read from disk, so looking at the pane starts nothing.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use autark_accounts::secrets;
use autark_common::theme;
use autark_vpn_helper::client::{
    self, Ask, Failure, Prompt, State, Update, VpnProxy, WireguardImport,
};
use autark_vpn_helper::wg_keys;
use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;
use zeroize::Zeroizing;

use super::network;
use crate::ui::chain::{self, Chain, Leg, Node};
use crate::ui::live;
use crate::{icon, privileged, ui};

/// The design's padlock, on 24 units.
const LOCK: &str = "M6 11L18 11L18 21L6 21ZM8.5 11L8.5 8A3.5 3.5 0 0 1 15.5 8L15.5 11";

struct Vpn {
    home: PathBuf,
    proxy: RefCell<Option<VpnProxy<'static>>>,
    /// Each tunnel the helper has told of, with its detail; a profile not here is disconnected.
    states: RefCell<HashMap<String, (State, String)>>,
    /// Profiles whose Connect hasn't come back: the password prompt is up.
    asking: RefCell<HashSet<String>>,
    /// The question open for a profile, so a new one replaces it and a tunnel that moves on closes it.
    prompts: RefCell<HashMap<String, (Prompt, gtk::Window)>>,
    /// Whether the helper can be reached at all; without the bus, the switches can't do anything.
    reachable: Cell<bool>,
    /// How the laptop is on the network, for the picture.
    way: RefCell<Way>,
    picture: chain::Picture,
    /// What stands for the whole page while there is no profile.
    empty: gtk::Overlay,
    /// What only shows with a profile: the profiles, and the word about passwords.
    listed: [gtk::Widget; 3],
    profiles: gtk::Box,
    /// Shown while a login is saved.
    saved: gtk::Box,
    logins: gtk::Box,
    status: gtk::Label,
    page: gtk::ScrolledWindow,
}

pub fn build() -> gtk::Widget {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let (page, vpn) = Vpn::new(home);
    page.connect_map({
        let vpn = Rc::downgrade(&vpn);
        move |_| {
            if let Some(vpn) = vpn.upgrade() {
                glib::spawn_future_local(async move { vpn.find_way().await });
            }
        }
    });
    glib::spawn_future_local(async move { vpn.start().await });
    page
}

/// A profile's row: only an OpenVPN one can be renamed, or has a login to save.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    name: String,
    wireguard: bool,
    login_saved: bool,
}

/// Both kinds of profile as one list, by name.
fn entries(openvpn: Vec<client::Profile>, wireguard: Vec<String>) -> Vec<Entry> {
    let mut all: Vec<Entry> = openvpn
        .into_iter()
        .map(|profile| Entry {
            name: profile.name,
            wireguard: false,
            login_saved: profile.login_saved,
        })
        .collect();
    for name in wireguard {
        if !all.iter().any(|entry| entry.name == name) {
            all.push(Entry {
                name,
                wireguard: true,
                login_saved: false,
            });
        }
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// What a profile's row shows: whether its switch is on, and the words under its name.
fn shown(state: Option<&(State, String)>, asking: bool) -> (bool, String) {
    if asking {
        return (true, "Waiting for permission…".to_owned());
    }
    let Some((state, detail)) = state else {
        return (false, client::label(State::Disconnected).to_owned());
    };
    let label = client::label(*state);
    let said = match state {
        // Connected's detail is openvpn's own word for it, and NeedsInput's prompt is up already.
        State::Connected | State::NeedsInput => label.to_owned(),
        _ if detail.is_empty() => label.to_owned(),
        _ => format!("{label} {}", why(detail)),
    };
    (client::is_on(*state), said)
}

/// How the laptop is on the network: its name, its address, and the router it sends by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Way {
    pub(super) name: String,
    pub(super) address: Option<String>,
    /// The router's name: the Wi-Fi network's, else "Router". None without a way out.
    pub(super) router: Option<String>,
    pub(super) gateway: Option<String>,
}

/// The way out of this laptop: the first link networkctl tells of that has a default route. `list` is
/// `networkctl list`, `status` what `networkctl status` says of one link.
pub(super) fn way_out(
    name: String,
    list: Option<&Value>,
    status: impl Fn(&str) -> Option<Value>,
) -> Way {
    let out = list
        .and_then(|list| list["Interfaces"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|link| link["Name"].as_str())
        .filter(|&link| link != "lo")
        .filter_map(status)
        .find(|detail| network::router(detail).is_some());
    let Some(detail) = out else {
        return Way {
            name,
            ..Way::default()
        };
    };
    Way {
        name,
        address: network::first_ipv4(&detail)
            .and_then(|address| address.split('/').next().map(str::to_owned)),
        router: Some(detail["SSID"].as_str().unwrap_or("Router").to_owned()),
        gateway: network::router(&detail),
    }
}

fn read_way(name: String) -> Way {
    let list = network::json(&["networkctl", "--json=short", "list"]);
    way_out(name, list.as_ref(), |link| {
        network::json(&["networkctl", "--json=short", "status", link])
    })
}

/// The tunnel the picture shows, with its state: the first that is up, else the first on its way. A state of None is
/// one still asking for permission.
fn pictured(
    profiles: &[Entry],
    states: &HashMap<String, (State, String)>,
    asking: &HashSet<String>,
) -> Option<(String, Option<State>)> {
    let state = |entry: &Entry| states.get(&entry.name).map(|(state, _)| *state);
    let up = profiles
        .iter()
        .find(|entry| state(entry) == Some(State::Connected))
        .map(|entry| (entry.name.clone(), Some(State::Connected)));
    up.or_else(|| {
        profiles.iter().find_map(|entry| {
            if asking.contains(&entry.name) {
                return Some((entry.name.clone(), None));
            }
            let state = state(entry).filter(|state| client::is_on(*state))?;
            Some((entry.name.clone(), Some(state)))
        })
    })
}

/// The picture: this laptop, its router, the tunnel if one is up or coming, and the internet.
fn chain_of(way: &Way, tunnel: Option<(String, Option<State>)>) -> Chain {
    let node = |name: &str, said: Option<String>, glyph, filled| Node {
        name: name.to_owned(),
        said,
        glyph,
        filled,
    };
    let mut nodes = vec![
        node(&way.name, way.address.clone(), chain::LAPTOP, true),
        node(
            way.router.as_deref().unwrap_or("No network"),
            way.gateway.clone(),
            chain::ROUTER,
            false,
        ),
    ];
    let legs = match &tunnel {
        None => vec![Leg::Plain, Leg::Plain],
        Some((_, None)) => vec![Leg::Plain, Leg::Waiting, Leg::Unreached],
        Some((_, Some(State::Connected))) => vec![Leg::Sealed, Leg::Sealed, Leg::Plain],
        Some(_) => vec![Leg::Sealed, Leg::Waiting, Leg::Unreached],
    };
    if let Some((name, state)) = tunnel {
        let up = state == Some(State::Connected);
        let said = match state {
            None => "Waiting for permission…",
            Some(State::Connected) => "VPN",
            Some(state) => client::label(state),
        };
        nodes.push(node(&name, Some(said.to_owned()), chain::SHIELD, up));
    }
    nodes.push(node("Internet", None, chain::GLOBE, false));
    let legs = match way.router {
        Some(_) => legs,
        None => vec![Leg::Unreached; legs.len()],
    };
    Chain { nodes, legs }
}

/// A sign drawn before a row's words, or on a button.
fn sign(glyph: &'static str, size: i32, wide: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(wide)
        .content_height(size)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area.set_draw_func(move |_, cr, width, _| {
        theme::set_source(cr, &theme::look().palette.text, 1.0);
        cr.translate(f64::from(width - size) / 2.0, 0.0);
        icon::stroke(cr, glyph, f64::from(size));
    });
    area
}

/// Three dots, for the button that holds a row's menu.
pub(super) fn dots() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(16)
        .content_height(16)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area.set_draw_func(|_, cr, _, _| {
        theme::set_source(cr, &theme::look().palette.text, 1.0);
        for x in [3.0, 8.0, 13.0] {
            cr.new_path();
            cr.arc(x, 8.0, 1.5, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
    });
    area
}

/// What the page shows while there is no profile: the shield in its rings, and the way to add one.
fn empty_state(add: &gtk::Button) -> gtk::Overlay {
    let frame = live::picture(live::SCENE);
    let rings = gtk::DrawingArea::builder()
        .content_width(116)
        .content_height(116)
        .halign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&rings);
    rings.set_draw_func(|_, cr, width, height| {
        let look = theme::look();
        let (x, y) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
        cr.set_line_width(1.5);
        for (radius, seen) in [(36.0, 0.7), (46.0, 0.45), (56.5, 0.28)] {
            theme::set_source(cr, &look.palette.sys_blue, seen);
            cr.new_path();
            cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
        }
        live::bubble(cr, x, y, 28.0);
        theme::set_source(cr, &look.palette.text, 1.0);
        cr.translate(x - 14.0, y - 14.0);
        cr.new_path();
        icon::stroke(cr, chain::SHIELD, 28.0);
    });
    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    column.set_halign(gtk::Align::Center);
    column.set_valign(gtk::Align::Center);
    column.append(&rings);
    for (class, text) in [
        ("picture-title", "No profiles yet"),
        (
            "picture-line",
            "Add one from the .ovpn or .conf file your provider gave you.",
        ),
    ] {
        let label = gtk::Label::new(Some(text));
        label.add_css_class(class);
        label.set_wrap(true);
        label.set_justify(gtk::Justification::Center);
        column.append(&label);
    }
    add.set_halign(gtk::Align::Center);
    add.add_css_class("suggested");
    column.append(add);
    frame.add_overlay(&column);
    frame
}

/// A detail as the line under a name says it: "(the login was turned down)".
fn why(detail: &str) -> String {
    format!("({})", detail.trim().trim_end_matches('.'))
}

impl Vpn {
    /// The pane, showing what's on disk; `start` has it follow the helper.
    fn new(home: PathBuf) -> (gtk::Widget, Rc<Vpn>) {
        let (page, column) = ui::page();
        column.append(&ui::title("VPN", None));
        let status = ui::note("");
        status.add_css_class("error");
        status.set_wrap(true);
        status.set_visible(false);
        let picture = chain::Picture::new();
        let (profiles, logins) = (ui::group(), ui::group());
        let listed = ui::section("Profiles", None, &profiles);
        let saved = ui::section("Saved logins", None, &logins);
        let asks = ui::note("Connecting a profile asks for an administrator's password first.");
        let add = || {
            let add = ui::button("Add profile…", |_| {});
            add.set_widget_name("vpn:add");
            add
        };
        let (beside, alone) = (add(), add());
        // The design's button beside the heading.
        listed
            .first_child()
            .and_downcast::<gtk::Box>()
            .expect("a section's heading line")
            .append(&beside);
        let empty = empty_state(&alone);
        let way = Way {
            name: std::fs::read_to_string("/proc/sys/kernel/hostname")
                .map(|name| name.trim().to_owned())
                .unwrap_or_default(),
            ..Way::default()
        };
        column.append(&picture.frame);
        column.append(&listed);
        column.append(&saved);
        column.append(&asks);
        column.append(&empty);
        ui::status_at_top(&column, &status);
        let vpn = Rc::new(Vpn {
            home,
            proxy: RefCell::default(),
            states: RefCell::default(),
            asking: RefCell::default(),
            prompts: RefCell::default(),
            reachable: Cell::new(false),
            way: RefCell::new(way),
            listed: [
                picture.frame.clone().upcast(),
                listed.upcast(),
                asks.upcast(),
            ],
            picture,
            empty,
            profiles,
            saved,
            logins,
            status,
            page: page.clone(),
        });
        for add in [beside, alone] {
            let weak = Rc::downgrade(&vpn);
            add.connect_clicked(move |_| {
                if let Some(vpn) = weak.upgrade() {
                    vpn.choose();
                }
            });
        }
        vpn.render();
        (page.upcast(), vpn)
    }

    async fn find_way(self: &Rc<Self>) {
        let name = self.way.borrow().name.clone();
        if let Ok(way) = gio::spawn_blocking(move || read_way(name)).await {
            self.way.replace(way);
            self.render();
        }
    }

    async fn start(self: &Rc<Self>) {
        let connection = match client::bus().await {
            Ok(connection) => connection,
            Err(error) => {
                return self.say(Some(format!("The system bus can't be reached: {error}.")));
            }
        };
        match client::proxy(&connection).await {
            Ok(proxy) => *self.proxy.borrow_mut() = Some(proxy),
            Err(error) => {
                return self.say(Some(format!("The VPN helper can't be reached: {error}.")));
            }
        }
        self.reachable.set(true);
        self.render();
        let weak = Rc::downgrade(self);
        let followed = client::follow(&connection, move |update| {
            if let Some(vpn) = weak.upgrade() {
                vpn.heard(update);
            }
        })
        .await;
        if let Err(error) = followed {
            eprintln!("settings: following the VPN helper: {error}");
        }
    }

    fn heard(self: &Rc<Self>, update: Update) {
        match update {
            Update::All(tunnels) => {
                *self.states.borrow_mut() = tunnels
                    .into_iter()
                    .map(|(name, state)| (name, (state, String::new())))
                    .collect();
            }
            Update::One {
                name,
                state,
                detail,
            } => {
                let passed = self
                    .prompts
                    .borrow()
                    .get(&name)
                    .is_some_and(|(prompt, _)| !prompt.still_asked(state));
                if passed {
                    self.close_prompt(&name);
                }
                self.states.borrow_mut().insert(name, (state, detail));
            }
            Update::Asks(prompt) if prompt.ask() == Ask::Keys => self.answer_keys(prompt, Ok(())),
            Update::Asks(prompt) => self.ask(prompt),
        }
        // Tunnels that aren't up any more go, so a new connect starts clean.
        let open: HashSet<String> = self.prompts.borrow().keys().cloned().collect();
        for name in open {
            let up = self
                .states
                .borrow()
                .get(&name)
                .is_some_and(|(state, _)| client::is_on(*state));
            if !up {
                self.close_prompt(&name);
            }
        }
        self.render();
    }

    fn window(&self) -> Option<gtk::Window> {
        self.page.root().and_downcast::<gtk::Window>()
    }

    /// Shows a failure's message under the profiles, or clears it.
    fn say(&self, text: Option<String>) {
        self.status.set_label(text.as_deref().unwrap_or(""));
        self.status.set_visible(text.is_some());
    }

    fn render(self: &Rc<Self>) {
        let profiles = entries(
            client::profiles(&self.home),
            client::wireguard_profiles(&self.home),
        );
        let none = profiles.is_empty();
        self.empty.set_visible(none);
        for part in &self.listed {
            part.set_visible(!none);
        }
        self.saved
            .set_visible(profiles.iter().any(|profile| profile.login_saved));
        let tunnel = pictured(&profiles, &self.states.borrow(), &self.asking.borrow());
        self.picture.show(chain_of(&self.way.borrow(), tunnel));
        ui::rebuild_keeping_focus(&[&self.profiles, &self.logins], || {
            ui::clear(&self.profiles);
            ui::clear(&self.logins);
            for profile in &profiles {
                let (on, mut said) = shown(
                    self.states.borrow().get(&profile.name),
                    self.asking.borrow().contains(&profile.name),
                );
                if profile.wireguard {
                    said = format!("WireGuard · {said}");
                }
                let name = profile.name.clone();
                let weak = Rc::downgrade(self);
                let switch = ui::switch(on, move |on| {
                    // After the signal: flipping re-renders, which replaces this switch.
                    let (weak, name) = (weak.clone(), name.clone());
                    glib::idle_add_local_once(move || {
                        if let Some(vpn) = weak.upgrade() {
                            vpn.flip(name, on);
                        }
                    });
                });
                switch.set_widget_name(&format!("vpn:{}", profile.name));
                switch.set_sensitive(self.reachable.get());
                ui::name(&switch, &format!("Connect {}", profile.name));
                let end = gtk::Box::new(gtk::Orientation::Horizontal, 16);
                end.append(&switch);
                end.append(&self.menu(profile, on));
                self.profiles.append(&ui::item(
                    &sign(chain::SHIELD, 20, 28),
                    &profile.name,
                    Some(&said),
                    Some(end.upcast_ref()),
                ));
                if !profile.login_saved {
                    continue;
                }
                let forget = ui::button("Forget", {
                    let (weak, name) = (Rc::downgrade(self), profile.name.clone());
                    move |button: &gtk::Button| {
                        let (weak, name) = (weak.clone(), name.clone());
                        privileged::confirm(
                            button,
                            &format!("Forget the login for {name}?"),
                            "The saved name and password are removed. You're asked for them when you next connect.",
                            "Forget",
                            move || {
                                if let Some(vpn) = weak.upgrade() {
                                    let forgot = client::forget_login(&vpn.home, &name);
                                    vpn.say(forgot.err());
                                    vpn.render();
                                }
                            },
                        );
                    }
                });
                forget.add_css_class("danger");
                forget.set_widget_name(&format!("forget:{}", profile.name));
                ui::name(&forget, &format!("Forget the login for {}", profile.name));
                self.logins.append(&ui::item(
                    &sign(LOCK, 20, 28),
                    &profile.name,
                    Some("Saved"),
                    Some(forget.upcast_ref()),
                ));
            }
        });
    }

    /// The "⋯" at the end of a profile's row: what can be done to it besides connecting.
    fn menu(self: &Rc<Self>, profile: &Entry, on: bool) -> gtk::MenuButton {
        let menu = gtk::MenuButton::new();
        menu.add_css_class("more");
        menu.set_valign(gtk::Align::Center);
        menu.set_child(Some(&dots()));
        menu.set_widget_name(&format!("more:{}", profile.name));
        ui::name(&menu, &format!("More for {}", profile.name));
        let popover = gtk::Popover::new();
        popover.add_css_class("menu");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let actions: &[(&str, &str)] = if profile.wireguard {
            &[("Remove…", "remove")]
        } else {
            &[
                ("Rename…", "rename"),
                ("Remove…", "remove"),
                ("Save a login…", "save"),
            ]
        };
        for &(label, which) in actions {
            let (weak, name) = (Rc::downgrade(self), profile.name.clone());
            let (wireguard, shut) = (profile.wireguard, popover.downgrade());
            let button = ui::button(label, move |_| {
                if let Some(popover) = shut.upgrade() {
                    popover.popdown();
                }
                let Some(vpn) = weak.upgrade() else {
                    return;
                };
                match which {
                    "rename" => vpn.rename(&name),
                    "save" => vpn.save_login(&name),
                    _ if wireguard => vpn.remove_wireguard(&name),
                    _ => vpn.remove(&name),
                }
            });
            button.add_css_class("flat");
            if let Some(words) = button.child().and_downcast::<gtk::Label>() {
                words.set_xalign(0.0);
            }
            button.set_widget_name(&format!("{which}:{}", profile.name));
            let about = match which {
                "rename" => "Rename",
                "save" => "Save a login for",
                _ => "Remove",
            };
            ui::name(&button, &format!("{about} {}", profile.name));
            // A tunnel that's up keeps its name: the helper knows it by that, and the switch must still reach it.
            button.set_sensitive(which == "save" || !on);
            column.append(&button);
        }
        popover.set_child(Some(&column));
        menu.set_popover(Some(&popover));
        menu
    }

    /// Connects or disconnects `name`, as its switch was flipped.
    fn flip(self: &Rc<Self>, name: String, on: bool) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return self.render();
        };
        self.say(None);
        if on {
            self.asking.borrow_mut().insert(name.clone());
            if let Some(file) = client::last_used_file() {
                client::remember(&file, &name);
            }
        }
        self.render();
        let vpn = self.clone();
        glib::spawn_future_local(async move {
            let done = if on {
                proxy.connect(&name).await
            } else {
                proxy.disconnect(&name).await
            };
            vpn.asking.borrow_mut().remove(&name);
            if let Err(error) = done {
                // A closed password prompt says nothing: the switch just goes back.
                vpn.say(Failure::of(&error).message());
            }
            vpn.render();
        });
    }

    /// Asks for what a tunnel this pane started needs. Cancelling the prompt stops the tunnel, which would
    /// otherwise wait for an answer; keeping one takes a click.
    fn ask(self: &Rc<Self>, prompt: Prompt) {
        self.close_prompt(&prompt.name);
        let name = prompt.name.clone();
        let asked = prompt.clone();
        let inputs = prompt.inputs();
        let fields: Vec<(&str, bool)> = inputs
            .iter()
            .map(|input| (input.label, input.hidden))
            .collect();
        let (title, text) = (prompt.title(), prompt.prompt.clone());
        let weak = Rc::downgrade(self);
        let window = dialog(
            self.window().as_ref(),
            &title,
            &text,
            &fields,
            prompt.buttons(),
            move |values| {
                let values = Zeroizing::new(values);
                prompt.check(&values)?;
                let Some(vpn) = weak.upgrade() else {
                    return Ok(());
                };
                let Some(proxy) = vpn.proxy.borrow().clone() else {
                    return Err("The VPN helper can't be reached.".to_owned());
                };
                // Answered: not a cancel any more.
                vpn.prompts.borrow_mut().remove(&prompt.name);
                if prompt.ask() == Ask::Unlock {
                    let prompt = prompt.clone();
                    vpn.unlock(move |vpn, unlocked| vpn.answer_keys(prompt, unlocked));
                    return Ok(());
                }
                let name = prompt.name.clone();
                let vpn = vpn.clone();
                glib::spawn_future_local(async move {
                    let given: Vec<&str> = values.iter().map(String::as_str).collect();
                    if let Err(error) = proxy.answer(&name, &given).await {
                        vpn.say(Failure::of(&error).message());
                    }
                    drop(given);
                    drop(values);
                });
                Ok(())
            },
        );
        let weak = Rc::downgrade(self);
        let closing = name.clone();
        window.connect_close_request(move |window| {
            if let Some(vpn) = weak.upgrade() {
                let ours = vpn
                    .prompts
                    .borrow()
                    .get(&closing)
                    .is_some_and(|(_, open)| open == window);
                if ours {
                    vpn.prompts.borrow_mut().remove(&closing);
                    vpn.flip(closing.clone(), false);
                }
            }
            glib::Propagation::Proceed
        });
        self.prompts
            .borrow_mut()
            .insert(name, (asked, window.clone()));
        window.present();
    }

    /// Closes `name`'s prompt without stopping its tunnel: it was answered, or the tunnel moved on.
    fn close_prompt(&self, name: &str) {
        let open = self.prompts.borrow_mut().remove(name);
        if let Some((_, window)) = open {
            window.close();
        }
    }

    /// Answers a WireGuard tunnel's question for its keys from the keyring, asking for it to be unlocked if need be.
    fn answer_keys(self: &Rc<Self>, prompt: Prompt, unlocked: Result<(), String>) {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let vpn = self.clone();
        glib::spawn_future_local(async move {
            let answered = match zbus::Connection::session().await {
                Ok(session) => {
                    client::answer_unlocked(&proxy, &session, &vpn.home, &prompt, unlocked).await
                }
                Err(error) => {
                    let _ = proxy.disconnect(&prompt.name).await;
                    Err(format!("The keyring can't be reached: {error}."))
                }
            };
            match answered {
                Ok(None) => {}
                Ok(Some(locked)) => vpn.ask(locked),
                Err(why) => vpn.say(Some(why)),
            }
        });
    }

    /// Has the keyring unlock, which asks for its password in a window of its own, then does `then`.
    fn unlock(self: &Rc<Self>, then: impl FnOnce(Rc<Self>, Result<(), String>) + 'static) {
        let vpn = self.clone();
        glib::spawn_future_local(async move {
            let unlocked = match zbus::Connection::session().await {
                Ok(session) => secrets::unlock(&session).await,
                Err(error) => Err(error.to_string()),
            };
            then(vpn, unlocked);
        });
    }

    /// Offers to unlock the keyring, and does `then` once it is.
    fn offer_unlock(self: &Rc<Self>, then: impl FnOnce(Rc<Self>) + 'static) {
        let weak = Rc::downgrade(self);
        let then = Cell::new(Some(then));
        let window = dialog(
            self.window().as_ref(),
            "Unlock your keyring",
            "A WireGuard profile's keys are kept in your keyring, which is locked. Unlock it to go on.",
            &[],
            ("Unlock", "Cancel"),
            move |_| {
                if let (Some(vpn), Some(then)) = (weak.upgrade(), then.take()) {
                    vpn.unlock(move |vpn, unlocked| match unlocked {
                        Ok(()) => then(vpn),
                        Err(why) => {
                            let why = client::unlock_refusal(&why);
                            vpn.say(why.map(|why| format!("Nothing was changed: {why}.")));
                        }
                    });
                }
                Ok(())
            },
        );
        window.present();
    }

    /// Imports the WireGuard profile at `path`, off the main loop, and offers to delete the file it came from.
    fn import_wireguard(self: &Rc<Self>, path: PathBuf) {
        let vpn = self.clone();
        let (home, source) = (self.home.clone(), path.clone());
        self.say(None);
        glib::spawn_future_local(async move {
            let imported = gio::spawn_blocking(move || {
                zbus::block_on(async {
                    let session = zbus::Connection::session()
                        .await
                        .map_err(|error| format!("The keyring can't be reached: {error}."))?;
                    client::import_wireguard(&session, &home, &source).await
                })
            })
            .await
            .unwrap_or_else(|_| Err("The profile couldn't be imported.".to_owned()));
            match imported {
                Ok(imported) => {
                    vpn.render();
                    vpn.offer_delete(imported);
                }
                Err(why) if wg_keys::is_locked(&why) => {
                    vpn.offer_unlock(move |vpn| vpn.import_wireguard(path));
                }
                Err(why) => vpn.say(Some(why)),
            }
        });
    }

    fn offer_delete(self: &Rc<Self>, imported: WireguardImport) {
        let weak = Rc::downgrade(self);
        let body = delete_question(&imported.name, &imported.original);
        privileged::confirm(
            &self.page,
            "Delete the original file?",
            &body,
            "Delete",
            move || {
                if let Some(vpn) = weak.upgrade() {
                    vpn.say(imported.delete_original().err());
                }
            },
        );
    }

    fn remove_wireguard(self: &Rc<Self>, name: &str) {
        let weak = Rc::downgrade(self);
        let profile_name = name.to_owned();
        let window = dialog(
            self.window().as_ref(),
            &format!("Remove {name}?"),
            "Its folder in ~/.config/wireguard goes, and its keys leave your keyring.",
            &[],
            ("Remove", "Cancel"),
            move |_| {
                if let Some(vpn) = weak.upgrade() {
                    vpn.forget_wireguard(profile_name.clone());
                }
                Ok(())
            },
        );
        window.present();
    }

    fn forget_wireguard(self: &Rc<Self>, name: String) {
        let vpn = self.clone();
        glib::spawn_future_local(async move {
            let removed = match zbus::Connection::session().await {
                Ok(session) => client::remove_wireguard(&session, &vpn.home, &name).await,
                Err(error) => Err(format!("The keyring can't be reached: {error}.")),
            };
            match removed {
                Err(why) if wg_keys::is_locked(&why) => {
                    vpn.offer_unlock(move |vpn| vpn.forget_wireguard(name));
                }
                removed => {
                    vpn.say(removed.err());
                    vpn.render();
                }
            }
        });
    }

    fn save_login(self: &Rc<Self>, name: &str) {
        let weak = Rc::downgrade(self);
        let profile_name = name.to_owned();
        let window = dialog(
            self.window().as_ref(),
            &format!("Save a login for {name}"),
            "Kept in the profile's folder, readable by you alone, and given to the VPN when it asks. A code is still \
             asked each time.",
            &[("Username", false), ("Password", true)],
            ("Save", "Cancel"),
            move |values| {
                let values = Zeroizing::new(values);
                let Some(vpn) = weak.upgrade() else {
                    return Ok(());
                };
                client::save_login(&vpn.home, &profile_name, &values[0], &values[1])?;
                vpn.say(None);
                vpn.render();
                Ok(())
            },
        );
        window.present();
    }

    fn rename(self: &Rc<Self>, name: &str) {
        let weak = Rc::downgrade(self);
        let from = name.to_owned();
        let window = dialog(
            self.window().as_ref(),
            &format!("Rename {name}"),
            "Up to 10 lowercase letters, digits, - and _.",
            &[("New name", false)],
            ("Rename", "Cancel"),
            move |values| {
                let Some(vpn) = weak.upgrade() else {
                    return Ok(());
                };
                let to = values[0].trim();
                client::rename(&vpn.home, &from, to)?;
                if let Some(file) = client::last_used_file()
                    && client::last_used(&file).as_deref() == Some(from.as_str())
                {
                    client::remember(&file, to);
                }
                vpn.say(None);
                vpn.render();
                Ok(())
            },
        );
        window.present();
    }

    fn remove(self: &Rc<Self>, name: &str) {
        let weak = Rc::downgrade(self);
        let profile_name = name.to_owned();
        let window = dialog(
            self.window().as_ref(),
            &format!("Remove {name}?"),
            "Its folder in ~/.config/openvpn goes, with its files and its saved login.",
            &[],
            ("Remove", "Cancel"),
            move |_| {
                let Some(vpn) = weak.upgrade() else {
                    return Ok(());
                };
                client::remove(&vpn.home, &profile_name)?;
                vpn.say(None);
                vpn.render();
                Ok(())
            },
        );
        window.present();
    }

    fn choose(self: &Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("VPN profiles"));
        filter.add_suffix("ovpn");
        filter.add_suffix("conf");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title("Add a VPN profile")
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let weak = Rc::downgrade(self);
        dialog.open(
            self.window().as_ref(),
            None::<&gio::Cancellable>,
            move |result| {
                if let (Some(vpn), Ok(file)) = (weak.upgrade(), result)
                    && let Some(path) = file.path()
                {
                    if client::is_wireguard_file(&path) {
                        return vpn.import_wireguard(path);
                    }
                    let imported = client::import(&vpn.home, &path);
                    vpn.say(imported.err());
                    vpn.render();
                }
            },
        );
    }
}

/// What deleting the file a profile was imported from asks first.
fn delete_question(name: &str, original: &Path) -> String {
    format!(
        "{name} is imported, and its keys are in your keyring. {} still holds them as plain text. Deleting it removes \
         the file; copies elsewhere, in backups or on the disk, may remain. This can't be undone.",
        original.display()
    )
}

/// A small modal form: `fields` are (label, hidden), `buttons` the words that go on and give up. `submit` gets what was
/// typed; an error stays in the form. With nothing to type, the focus is on giving up.
fn dialog(
    parent: Option<&gtk::Window>,
    title: &str,
    note: &str,
    fields: &[(&str, bool)],
    (ok, give_up): (&str, &str),
    submit: impl Fn(Vec<String>) -> Result<(), String> + 'static,
) -> gtk::Window {
    let window = gtk::Window::builder()
        .title(title)
        .modal(true)
        .resizable(false)
        .default_width(380)
        .build();
    window.set_transient_for(parent);
    window.set_application(parent.and_then(|parent| parent.application()).as_ref());
    window.add_css_class("settings");
    window.add_css_class("dialog");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.add_css_class("page");
    let heading = gtk::Label::builder().label(title).xalign(0.0).build();
    heading.add_css_class("title");
    column.append(&heading);
    if !note.is_empty() {
        let note = ui::note(note);
        note.set_wrap(true);
        column.append(&note);
    }
    let mut entries: Vec<gtk::Editable> = Vec::new();
    for (label, hidden) in fields {
        let line = gtk::Box::new(gtk::Orientation::Vertical, 4);
        line.append(&ui::note(label));
        let entry: gtk::Widget = if *hidden {
            gtk::PasswordEntry::builder()
                .show_peek_icon(true)
                .build()
                .upcast()
        } else {
            gtk::Entry::new().upcast()
        };
        entry.add_css_class("field");
        ui::name(&entry, label);
        line.append(&entry);
        entries.push(entry.downcast().expect("an entry is editable"));
        column.append(&line);
    }
    let error = ui::note("");
    error.add_css_class("error");
    error.set_wrap(true);
    error.set_visible(false);
    column.append(&error);
    let go = {
        let (window, entries, error) = (window.downgrade(), entries.clone(), error.clone());
        Rc::new(move || {
            let values: Vec<String> = entries
                .iter()
                .map(|entry| entry.text().to_string())
                .collect();
            match submit(values) {
                Ok(()) => {
                    for entry in &entries {
                        entry.set_text("");
                    }
                    if let Some(window) = window.upgrade() {
                        window.close();
                    }
                }
                Err(text) => {
                    error.set_label(&text);
                    error.set_visible(true);
                }
            }
        })
    };
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = ui::button(give_up, {
        let window = window.downgrade();
        move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    });
    let confirm = ui::button(ok, {
        let go = go.clone();
        move |_| go()
    });
    confirm.add_css_class("suggested");
    for entry in &entries {
        let go = go.clone();
        if let Some(entry) = entry.dynamic_cast_ref::<gtk::Entry>() {
            entry.connect_activate(move |_| go());
        } else if let Some(entry) = entry.dynamic_cast_ref::<gtk::PasswordEntry>() {
            entry.connect_activate(move |_| go());
        }
    }
    buttons.append(&cancel);
    buttons.append(&confirm);
    column.append(&buttons);
    window.set_child(Some(&column));
    // Enter, typed as the question came up, mustn't say yes to it.
    if entries.is_empty() {
        gtk::prelude::GtkWindowExt::set_focus(&window, Some(&cancel));
    }
    window
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openvpn_and_wireguard_profiles_share_one_list() {
        let openvpn = |name: &str, login_saved| client::Profile {
            name: name.to_owned(),
            login_saved,
        };
        let entry = |name: &str, wireguard, login_saved| Entry {
            name: name.to_owned(),
            wireguard,
            login_saved,
        };
        let listed = entries(
            vec![openvpn("home", false), openvpn("work", true)],
            vec!["lab".to_owned(), "work".to_owned()],
        );
        // A name both have is the OpenVPN one's, as the helper takes it.
        assert_eq!(
            listed,
            [
                entry("home", false, false),
                entry("lab", true, false),
                entry("work", false, true)
            ]
        );
    }

    #[test]
    #[ignore = "needs a display"]
    fn keeping_a_tunnel_takes_a_click() {
        gtk::init().expect("a display");
        let (_page, vpn) = Vpn::new(std::env::temp_dir().join("no-such-home"));
        vpn.ask(Prompt {
            name: "lab".into(),
            kind: "keep".into(),
            prompt: "It disconnects in 2 minutes unless you keep it.".into(),
            fields: Vec::new(),
            echo: false,
        });
        let window = vpn.prompts.borrow()["lab"].1.clone();
        // Enter, typed somewhere else as the question came up, mustn't keep it: the focus is on the way out.
        let focused = gtk::prelude::GtkWindowExt::focus(&window)
            .and_downcast::<gtk::Button>()
            .and_then(|button| button.label());
        assert_eq!(focused.as_deref(), Some("Disconnect"));
        // It stays up with its tunnel, and goes with it.
        let moved = |state| Update::One {
            name: "lab".into(),
            state,
            detail: String::new(),
        };
        vpn.heard(moved(State::Connected));
        assert!(vpn.prompts.borrow().contains_key("lab"));
        vpn.heard(moved(State::Disconnecting));
        assert!(!vpn.prompts.borrow().contains_key("lab"));
    }

    #[test]
    fn deleting_the_original_says_it_cant_be_undone() {
        let body = delete_question("lab", Path::new("/home/a/lab.conf"));
        assert!(
            body.contains("This can't be undone.") && body.contains("/home/a/lab.conf"),
            "{body}"
        );
        // Nor is the key promised to be gone for good.
        assert!(body.contains("may remain"), "{body}");
    }

    fn way() -> Way {
        Way {
            name: "autark".into(),
            address: Some("192.168.1.24".into()),
            router: Some("Home 5G".into()),
            gateway: Some("192.168.1.1".into()),
        }
    }

    #[test]
    fn the_way_out_is_the_link_with_a_default_route() {
        let list = serde_json::json!({"Interfaces": [{"Name": "lo"}, {"Name": "enp3s0"}, {"Name": "wlan0"}]});
        let status = |link: &str| {
            Some(match link {
                "wlan0" => serde_json::json!({
                    "SSID": "Home 5G",
                    "Addresses": [{"Family": 2, "AddressString": "192.168.1.24", "PrefixLength": 24}],
                    "Routes": [{"Family": 2, "DestinationPrefixLength": 0, "Gateway": [192, 168, 1, 1]}],
                }),
                _ => serde_json::json!({}),
            })
        };
        assert_eq!(way_out("autark".into(), Some(&list), status), way());
        let nowhere = Way {
            name: "autark".into(),
            ..Way::default()
        };
        assert_eq!(way_out("autark".into(), None, status), nowhere);
    }

    #[test]
    fn the_picture_follows_the_tunnel() {
        let drawn = |way: &Way, state: Option<Option<State>>| {
            let chain = chain_of(way, state.map(|state| ("office".to_owned(), state)));
            let tunnel = chain
                .nodes
                .iter()
                .find(|node| node.glyph == chain::SHIELD)
                .map(|node| (node.said.clone().unwrap_or_default(), node.filled));
            (chain.nodes.len(), tunnel, chain.legs)
        };
        let shield = |said: &str, filled| Some((said.to_owned(), filled));
        use Leg::{Plain, Sealed, Unreached, Waiting};
        assert_eq!(drawn(&way(), None), (3, None, vec![Plain, Plain]));
        assert_eq!(
            drawn(&way(), Some(None)),
            (
                4,
                shield("Waiting for permission…", false),
                vec![Plain, Waiting, Unreached]
            )
        );
        assert_eq!(
            drawn(&way(), Some(Some(State::Connecting))),
            (
                4,
                shield("Connecting…", false),
                vec![Sealed, Waiting, Unreached]
            )
        );
        assert_eq!(
            drawn(&way(), Some(Some(State::Connected))),
            (4, shield("VPN", true), vec![Sealed, Sealed, Plain])
        );
        let nowhere = Way::default();
        assert_eq!(chain_of(&nowhere, None).nodes[1].name, "No network");
        assert_eq!(drawn(&nowhere, None), (3, None, vec![Unreached, Unreached]));
    }

    #[test]
    fn the_picture_shows_a_tunnel_that_is_up_before_one_on_its_way() {
        let listed = entries(Vec::new(), vec!["a".to_owned(), "b".to_owned()]);
        let states = |all: &[(&str, State)]| {
            all.iter()
                .map(|&(name, state)| (name.to_owned(), (state, String::new())))
                .collect::<HashMap<_, _>>()
        };
        let none = HashSet::new();
        let both = states(&[("a", State::Connecting), ("b", State::Connected)]);
        assert_eq!(
            pictured(&listed, &both, &none),
            Some(("b".to_owned(), Some(State::Connected)))
        );
        let asked = HashSet::from(["a".to_owned()]);
        assert_eq!(
            pictured(&listed, &states(&[]), &asked),
            Some(("a".to_owned(), None))
        );
        let off = states(&[("a", State::Disconnected)]);
        assert_eq!(pictured(&listed, &off, &none), None);
    }

    /// A HOME of its own with these OpenVPN profiles, each with a saved login or not.
    fn home_with(test: &str, profiles: &[(&str, bool)]) -> PathBuf {
        let home = std::env::temp_dir().join(format!("vpn-page-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for &(name, saved) in profiles {
            let folder = home.join(".config/openvpn").join(name);
            std::fs::create_dir_all(&folder).expect("the profile's folder");
            std::fs::write(folder.join(format!("{name}.ovpn")), "client\n").expect("the profile");
            if saved {
                std::fs::write(folder.join("auth"), "me\nnot-a-password\n").expect("the login");
            }
        }
        home
    }

    fn find(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if widget.widget_name() == name {
            return Some(widget.clone());
        }
        std::iter::successors(widget.first_child(), gtk::Widget::next_sibling)
            .find_map(|child| find(&child, name))
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_profiles_menu_holds_what_can_be_done_to_it() {
        gtk::init().expect("a display");
        let home = home_with("menu", &[("lab", false), ("office", true)]);
        let (page, vpn) = Vpn::new(home.clone());
        let usable = |name: &str| find(&page, name).map(|widget| widget.get_sensitive());
        for name in ["rename:office", "remove:office", "save:office", "save:lab"] {
            assert_eq!(usable(name), Some(true), "{name}");
        }
        // Only a saved login is listed to be forgotten.
        assert!(find(&page, "forget:office").is_some());
        assert!(find(&page, "forget:lab").is_none());
        assert!(vpn.saved.get_visible() && !vpn.empty.get_visible());
        vpn.heard(Update::One {
            name: "office".into(),
            state: State::Connected,
            detail: String::new(),
        });
        let usable = |name: &str| find(&page, name).map(|widget| widget.get_sensitive());
        assert_eq!(usable("rename:office"), Some(false));
        assert_eq!(usable("remove:office"), Some(false));
        assert_eq!(usable("save:office"), Some(true));
        assert_eq!(usable("rename:lab"), Some(true));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    #[ignore = "needs a display"]
    fn with_no_profile_the_page_asks_for_one() {
        gtk::init().expect("a display");
        let (_page, vpn) = Vpn::new(home_with("empty", &[]));
        assert!(vpn.empty.get_visible());
        assert!(!vpn.saved.get_visible());
        assert!(vpn.listed.iter().all(|part| !part.get_visible()));
    }

    #[test]
    fn a_row_says_where_its_tunnel_is() {
        assert_eq!(shown(None, false), (false, "Not connected".to_owned()));
        // The password prompt is up: the switch stays where it was flipped.
        assert_eq!(
            shown(None, true),
            (true, "Waiting for permission…".to_owned())
        );
        let connected = (State::Connected, "SUCCESS".to_owned());
        assert_eq!(
            shown(Some(&connected), false),
            (true, "Connected".to_owned())
        );
        let turned_down = (State::Connecting, "the login was turned down".to_owned());
        assert_eq!(
            shown(Some(&turned_down), false),
            (true, "Connecting… (the login was turned down)".to_owned())
        );
        let stopped = (
            State::Disconnected,
            "openvpn stopped: exit status: 1.".to_owned(),
        );
        assert_eq!(
            shown(Some(&stopped), false),
            (
                false,
                "Not connected (openvpn stopped: exit status: 1)".to_owned()
            )
        );
        let waiting = (State::NeedsInput, String::new());
        assert_eq!(
            shown(Some(&waiting), false),
            (true, "Waiting for you".to_owned())
        );
    }
}
