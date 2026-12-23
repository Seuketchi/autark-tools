//! The VPN in the bar: a tile in the Control Center that connects or disconnects one profile (the one that's up, else
//! the last one used, else the first), the code or login it asks for on a page of the panel, and a lock in the bar while
//! a tunnel is connected. A long press on the tile opens Settings → VPN, where the profiles are.
//!
//! One follower for the whole bar, through `client::follow`: it waits on the bus for the helper to come and go and for
//! its signals, and never starts it. No timer, no polling. The profiles are read from disk when the panel opens.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use autark_vpn_helper::client::{self, Failure, Prompt, State, Update, VpnProxy};
use gtk::glib;
use gtk::prelude::*;

use super::state::Tile;
use super::tile::TileView;
use crate::menu;
use crate::shared::Shared;
use crate::speak;

/// The panel's page for what a tunnel asks.
pub const PAGE: &str = "vpn";

/// What the helper says, shared by every monitor's bar.
struct Hub {
    /// Every tunnel that isn't disconnected.
    tunnels: Shared<Vec<(String, State)>>,
    /// What a tunnel the bar started asks for, until it's answered or the tunnel moves on.
    prompt: Shared<Option<Prompt>>,
    proxy: RefCell<Option<VpnProxy<'static>>>,
    /// Which panel started the last connect: its prompt opens there.
    starter: Cell<u64>,
    panels: Cell<u64>,
}

thread_local!(static HUB: OnceCell<Rc<Hub>> = const { OnceCell::new() });

fn hub() -> Rc<Hub> {
    HUB.with(|hub| {
        hub.get_or_init(|| {
            let hub = Rc::new(Hub {
                tunnels: Shared::new(Vec::new()),
                prompt: Shared::new(None),
                proxy: RefCell::default(),
                starter: Cell::new(0),
                panels: Cell::new(0),
            });
            glib::spawn_future_local({
                let hub = hub.clone();
                async move {
                    if let Err(err) = hub.follow().await {
                        eprintln!("control: vpn: {err}");
                    }
                }
            });
            hub
        })
        .clone()
    })
}

impl Hub {
    async fn follow(self: &Rc<Self>) -> zbus::Result<()> {
        let connection = client::bus().await?;
        *self.proxy.borrow_mut() = Some(client::proxy(&connection).await?);
        let hub = self.clone();
        client::follow(&connection, move |update| hub.heard(update)).await
    }

    fn heard(&self, update: Update) {
        match update {
            Update::All(tunnels) => {
                if self
                    .prompt
                    .get()
                    .is_some_and(|prompt| !tunnels.iter().any(|(name, _)| *name == prompt.name))
                {
                    self.prompt.set(None);
                }
                self.tunnels.set(tunnels);
            }
            Update::One { name, state, .. } => {
                if state != State::NeedsInput
                    && self.prompt.get().is_some_and(|prompt| prompt.name == name)
                {
                    self.prompt.set(None);
                }
                self.tunnels.set(moved(self.tunnels.get(), &name, state));
            }
            Update::Asks(prompt) => self.prompt.set(Some(prompt)),
        }
    }

    fn state(&self, name: &str) -> State {
        self.tunnels
            .get()
            .into_iter()
            .find(|(tunnel, _)| tunnel == name)
            .map_or(State::Disconnected, |(_, state)| state)
    }
}

/// `tunnels` once `name` is in `state`: a disconnected one leaves the list.
fn moved(mut tunnels: Vec<(String, State)>, name: &str, state: State) -> Vec<(String, State)> {
    tunnels.retain(|(tunnel, _)| tunnel != name);
    if state != State::Disconnected {
        tunnels.push((name.to_owned(), state));
    }
    tunnels
}

/// The profile the tile acts on: the one that's up, else the last one used, else the first. None without profiles.
fn target(profiles: &[String], tunnels: &[(String, State)], last: Option<&str>) -> Option<String> {
    tunnels
        .iter()
        .find(|(name, state)| client::is_on(*state) && profiles.contains(name))
        .map(|(name, _)| name.clone())
        .or_else(|| {
            last.filter(|last| profiles.iter().any(|name| name == last))
                .map(str::to_owned)
        })
        .or_else(|| profiles.first().cloned())
}

/// How the tile looks for `name` in `state`; `asking` while the password prompt is up.
fn tile(name: &str, state: State, asking: bool) -> Tile {
    let (on, sub) = match state {
        _ if asking => (true, client::label(State::Connecting).to_owned()),
        State::Connected => (true, name.to_owned()),
        State::Disconnected => (false, "Off".to_owned()),
        state => (client::is_on(state), client::label(state).to_owned()),
    };
    Tile { on, sub }
}

/// The tunnel the lock is for: the first that's connected.
fn locked(tunnels: &[(String, State)]) -> Option<&str> {
    tunnels
        .iter()
        .find(|(_, state)| *state == State::Connected)
        .map(|(name, _)| name.as_str())
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// The lock the bar shows while a tunnel is connected.
pub fn lock() -> gtk::Image {
    let image = gtk::Image::from_icon_name("lucide-lock-symbolic");
    image.set_pixel_size(14);
    image.add_css_class("icon");
    image.add_css_class("vpn-lock");
    image.set_valign(gtk::Align::Center);
    speak::name(&image, "VPN is connected");
    hub().tunnels.watch(&image, |image, tunnels| {
        let name = locked(tunnels);
        image.set_visible(name.is_some());
        if let Some(name) = name {
            let says = format!("VPN: {name} is connected");
            image.set_tooltip_text(Some(&says));
            speak::name(image, &says);
        }
    });
    image
}

/// The VPN tile's prompt page as it asks for a login, for the screen-reader name test.
#[cfg(test)]
pub fn sample_prompt() -> gtk::Widget {
    let stack = gtk::Stack::new();
    stack.add_named(
        &gtk::Box::new(gtk::Orientation::Vertical, 0),
        Some(super::MAIN),
    );
    let tile = VpnTile::new(&stack, gtk::Button::with_label("Back"), || {});
    tile.build_prompt(&Prompt {
        name: "Work".into(),
        kind: "password".into(),
        prompt: String::new(),
        fields: vec!["username".into(), "password".into()],
        echo: false,
    });
    stack.upcast()
}

/// The Control Center's VPN tile, with its prompt page and a line for what went wrong.
pub struct VpnTile {
    pub view: Rc<TileView>,
    /// Under the tiles: why the last connect didn't go, until the panel closes.
    pub note: gtk::Label,
    page: gtk::Box,
    stack: glib::WeakRef<gtk::Stack>,
    menu: RefCell<glib::WeakRef<gtk::MenuButton>>,
    profiles: RefCell<Vec<String>>,
    target: RefCell<Option<String>>,
    asking: Cell<bool>,
    id: u64,
    relayout: Box<dyn Fn()>,
}

impl VpnTile {
    /// Adds the prompt page to `stack`; `relayout` puts the tiles back in order when this one comes or goes.
    pub fn new(stack: &gtk::Stack, back: gtk::Button, relayout: impl Fn() + 'static) -> Rc<Self> {
        let hub = hub();
        hub.panels.set(hub.panels.get() + 1);
        let view = Rc::new(TileView::new("lucide-lock-symbolic", "VPN"));
        view.button.set_tooltip_text(Some("Hold for VPN settings"));
        let note = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .visible(false)
            .build();
        note.add_css_class("control-vpn-note");
        let page = gtk::Box::new(gtk::Orientation::Vertical, 10);
        page.add_css_class("control-panel");
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        head.append(&back);
        page.append(&head);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.add_css_class("control-vpn-prompt");
        page.append(&content);
        stack.add_named(&page, Some(PAGE));
        let vpn = Rc::new(Self {
            view,
            note,
            page: content,
            stack: stack.downgrade(),
            menu: RefCell::default(),
            profiles: RefCell::default(),
            target: RefCell::default(),
            asking: Cell::new(false),
            id: hub.panels.get(),
            relayout: Box::new(relayout),
        });
        vpn.view.show(None);
        vpn.wire(&hub);
        vpn
    }

    /// The button whose popover the panel is, so a prompt can open it again.
    pub fn set_menu(&self, menu: &gtk::MenuButton) {
        *self.menu.borrow_mut() = menu.downgrade();
    }

    fn wire(self: &Rc<Self>, hub: &Rc<Hub>) {
        let weak = Rc::downgrade(self);
        self.view.button.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(vpn) = weak.upgrade() {
                    vpn.clicked();
                }
            }
        });
        // A long press is for Settings, and claims the press so the click doesn't also go.
        let hold = gtk::GestureLongPress::new();
        hold.set_propagation_phase(gtk::PropagationPhase::Capture);
        hold.connect_pressed({
            let weak = weak.clone();
            move |gesture, _, _| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                if let Some(menu) = weak.upgrade().and_then(|vpn| vpn.menu.borrow().upgrade()) {
                    menu.popdown();
                }
                autark_common::launch::run_later("control", &["autark-settings", "vpn"]);
            }
        });
        self.view.button.add_controller(hold);
        hub.tunnels.watch(&self.view.button, {
            let weak = weak.clone();
            move |_, _| {
                if let Some(vpn) = weak.upgrade() {
                    vpn.render();
                }
            }
        });
        hub.prompt.watch(&self.page, move |_, prompt| {
            if let Some(vpn) = weak.upgrade() {
                vpn.asked(prompt.as_ref());
            }
        });
    }

    /// The panel opened: the profiles as they are on disk now, and a prompt still waiting comes back.
    pub fn refresh(self: &Rc<Self>) {
        *self.profiles.borrow_mut() = client::profiles(&home())
            .into_iter()
            .map(|profile| profile.name)
            .collect();
        self.note.set_visible(false);
        self.render();
        self.asked(hub().prompt.get().as_ref());
    }

    fn render(&self) {
        let hub = hub();
        let last = client::last_used_file().and_then(|file| client::last_used(&file));
        let target = target(&self.profiles.borrow(), &hub.tunnels.get(), last.as_deref());
        let was = self.view.button.is_visible();
        let shown = target
            .as_deref()
            .map(|name| tile(name, hub.state(name), self.asking.get()));
        self.view.show(shown.as_ref());
        *self.target.borrow_mut() = target;
        if was != self.view.button.is_visible() {
            (self.relayout)();
        }
    }

    fn say(&self, failure: Option<Failure>) {
        let text = failure.and_then(|failure| failure.message());
        self.note.set_label(text.as_deref().unwrap_or(""));
        self.note.set_visible(text.is_some());
    }

    fn clicked(self: &Rc<Self>) {
        let Some(name) = self.target.borrow().clone() else {
            return;
        };
        if self.asking.get() {
            // The password prompt is up: it, not the tile, answers now.
            return;
        }
        let hub = hub();
        let Some(proxy) = hub.proxy.borrow().clone() else {
            return self.say(Some(Failure::Unavailable));
        };
        let on = client::is_on(hub.state(&name));
        self.say(None);
        if !on {
            self.asking.set(true);
            hub.starter.set(self.id);
            if let Some(file) = client::last_used_file() {
                client::remember(&file, &name);
            }
        }
        self.render();
        let vpn = self.clone();
        glib::spawn_future_local(async move {
            let done = if on {
                proxy.disconnect(&name).await
            } else {
                proxy.connect(&name).await
            };
            vpn.asking.set(false);
            // A closed password prompt says nothing; the tile just goes back.
            vpn.say(done.err().map(|error| Failure::of(&error)));
            vpn.render();
        });
    }

    /// Shows what a tunnel this panel started asks for, opening the panel for it; or, when nothing is asked, leaves
    /// the page.
    fn asked(self: &Rc<Self>, prompt: Option<&Prompt>) {
        let Some(stack) = self.stack.upgrade() else {
            return;
        };
        let ours = prompt.filter(|_| hub().starter.get() == self.id);
        let Some(prompt) = ours else {
            if stack.visible_child_name().as_deref() == Some(PAGE) {
                stack.set_visible_child_name(super::MAIN);
            }
            return;
        };
        let first = self.build_prompt(prompt);
        if let Some(menu) = self.menu.borrow().upgrade()
            && !menu.is_active()
        {
            // The password prompt took the focus and the panel closed: it opens again for the code.
            menu.popup();
        }
        stack.set_visible_child_name(PAGE);
        if let Some(first) = first {
            first.grab_focus();
        }
    }

    /// Fills the page for `prompt`, and gives back its first field.
    fn build_prompt(self: &Rc<Self>, prompt: &Prompt) -> Option<gtk::Editable> {
        while let Some(child) = self.page.first_child() {
            self.page.remove(&child);
        }
        self.page.append(&menu::heading(&prompt.title()));
        if !prompt.prompt.is_empty() {
            // The server's own words, as it wrote them.
            let text = gtk::Label::builder()
                .label(&prompt.prompt)
                .xalign(0.0)
                .wrap(true)
                .build();
            text.add_css_class("control-vpn-note");
            self.page.append(&text);
        }
        let mut entries: Vec<gtk::Editable> = Vec::new();
        for input in prompt.inputs() {
            let entry: gtk::Editable = if input.hidden {
                gtk::PasswordEntry::builder()
                    .show_peek_icon(true)
                    .build()
                    .upcast()
            } else {
                gtk::Entry::new().upcast()
            };
            entry.set_hexpand(true);
            speak::name(&entry, input.label);
            if let Some(entry) = entry.dynamic_cast_ref::<gtk::Entry>() {
                entry.set_placeholder_text(Some(input.label));
            } else if let Some(entry) = entry.dynamic_cast_ref::<gtk::PasswordEntry>() {
                entry.set_placeholder_text(Some(input.label));
            }
            self.page.append(&entry);
            entries.push(entry);
        }
        let error = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .visible(false)
            .build();
        error.add_css_class("control-vpn-note");
        self.page.append(&error);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_halign(gtk::Align::End);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("control-vpn-cancel");
        let connect = gtk::Button::with_label("Connect");
        connect.add_css_class("join");
        buttons.append(&cancel);
        buttons.append(&connect);
        self.page.append(&buttons);

        let name = prompt.name.clone();
        let submit = {
            let (prompt, entries) = (prompt.clone(), entries.clone());
            Rc::new(move || {
                let values: Vec<String> = entries
                    .iter()
                    .map(|entry| entry.text().to_string())
                    .collect();
                if let Err(why) = prompt.check(&values) {
                    error.set_label(&why);
                    error.set_visible(true);
                    return;
                }
                for entry in &entries {
                    entry.set_text("");
                }
                let hub = hub();
                let Some(proxy) = hub.proxy.borrow().clone() else {
                    return;
                };
                hub.prompt.set(None);
                let name = prompt.name.clone();
                glib::spawn_future_local(async move {
                    let given: Vec<&str> = values.iter().map(String::as_str).collect();
                    if let Err(err) = proxy.answer(&name, &given).await {
                        eprintln!(
                            "control: vpn: answering {name}: {}",
                            Failure::of(&err).message().unwrap_or_default()
                        );
                    }
                });
            })
        };
        connect.connect_clicked({
            let submit = submit.clone();
            move |_| submit()
        });
        for entry in &entries {
            let submit = submit.clone();
            if let Some(entry) = entry.dynamic_cast_ref::<gtk::Entry>() {
                entry.connect_activate(move |_| submit());
            } else if let Some(entry) = entry.dynamic_cast_ref::<gtk::PasswordEntry>() {
                entry.connect_activate(move |_| submit());
            }
        }
        let first = entries.first().cloned();
        // Cancelled, the tunnel stops: it would wait for an answer that never comes.
        cancel.connect_clicked(move |_| {
            let hub = hub();
            hub.prompt.set(None);
            let Some(proxy) = hub.proxy.borrow().clone() else {
                return;
            };
            let name = name.clone();
            glib::spawn_future_local(async move {
                let _ = proxy.disconnect(&name).await;
            });
        });
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn the_tile_acts_on_the_tunnel_up_else_the_last_used_else_the_first() {
        let profiles = names(&["home", "work"]);
        assert_eq!(target(&[], &[], Some("work")), None);
        assert_eq!(target(&profiles, &[], None).as_deref(), Some("home"));
        assert_eq!(
            target(&profiles, &[], Some("work")).as_deref(),
            Some("work")
        );
        // A last-used profile that's gone isn't it.
        assert_eq!(target(&profiles, &[], Some("old")).as_deref(), Some("home"));
        let up = [("work".to_owned(), State::NeedsInput)];
        assert_eq!(
            target(&profiles, &up, Some("home")).as_deref(),
            Some("work")
        );
        // A tunnel going down isn't one that's up.
        let going = [("work".to_owned(), State::Disconnecting)];
        assert_eq!(
            target(&profiles, &going, Some("home")).as_deref(),
            Some("home")
        );
    }

    #[test]
    fn the_tile_says_where_its_tunnel_is() {
        let t = |on, sub: &str| Tile {
            on,
            sub: sub.to_owned(),
        };
        assert_eq!(tile("work", State::Disconnected, false), t(false, "Off"));
        // The password prompt is up.
        assert_eq!(
            tile("work", State::Disconnected, true),
            t(true, "Connecting…")
        );
        assert_eq!(
            tile("work", State::Connecting, false),
            t(true, "Connecting…")
        );
        assert_eq!(
            tile("work", State::NeedsInput, false),
            t(true, "Waiting for you")
        );
        assert_eq!(tile("work", State::Connected, false), t(true, "work"));
        assert_eq!(
            tile("work", State::Disconnecting, false),
            t(false, "Disconnecting…")
        );
    }

    #[test]
    fn the_lock_is_there_while_a_tunnel_is_connected() {
        let mut tunnels = Vec::new();
        assert_eq!(locked(&tunnels), None);
        tunnels = moved(tunnels, "work", State::Connecting);
        assert_eq!(locked(&tunnels), None);
        tunnels = moved(tunnels, "work", State::Connected);
        assert_eq!(locked(&tunnels), Some("work"));
        tunnels = moved(tunnels, "home", State::Reconnecting);
        assert_eq!(locked(&tunnels), Some("work"));
        tunnels = moved(tunnels, "work", State::Disconnected);
        assert_eq!(locked(&tunnels), None);
        assert_eq!(tunnels, [("home".to_owned(), State::Reconnecting)]);
    }

    #[test]
    fn nothing_here_runs_on_a_timer() {
        let source = include_str!("vpn.rs");
        let (code, _) = source.split_once("#[cfg(test)]").unwrap();
        for timer in ["timeout_add", "Timer::", "interval", "sleep"] {
            assert!(!code.contains(timer), "{timer}");
        }
    }
}
