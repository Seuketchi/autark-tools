//! VPN: the OpenVPN profiles in `~/.config/openvpn`, as autark-vpn.sh keeps them, each with a switch, through the
//! root helper (`org.autark.Vpn1`). Connecting asks for an administrator's password first (polkit keeps it for the
//! session); what openvpn then asks for, a code or a login, is asked here. A login can be saved for a profile, in its
//! `auth` file as the script saves it; nothing else typed here is kept. A profile can be renamed or removed while
//! its tunnel is down. Profiles are read from disk, so looking at
//! the pane starts nothing.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use autark_vpn_helper::client::{self, Failure, Prompt, State, Update, VpnProxy};
use gtk::prelude::*;
use gtk::{gio, glib};
use zeroize::Zeroizing;

use crate::{privileged, ui};

struct Vpn {
    home: PathBuf,
    proxy: RefCell<Option<VpnProxy<'static>>>,
    /// Each tunnel the helper has told of, with its detail; a profile not here is disconnected.
    states: RefCell<HashMap<String, (State, String)>>,
    /// Profiles whose Connect hasn't come back: the password prompt is up.
    asking: RefCell<HashSet<String>>,
    /// The prompt open for a profile, so a new ask replaces it and a tunnel that moves on closes it.
    prompts: RefCell<HashMap<String, gtk::Window>>,
    /// Whether the helper can be reached at all; without the bus, the switches can't do anything.
    reachable: Cell<bool>,
    profiles: gtk::Box,
    logins: gtk::Box,
    status: gtk::Label,
    page: gtk::ScrolledWindow,
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title(
        "VPN",
        Some(
            "Your OpenVPN profiles, kept in ~/.config/openvpn. Connecting one asks for an administrator's password \
             first.",
        ),
    ));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let vpn = Rc::new(Vpn {
        home,
        proxy: RefCell::default(),
        states: RefCell::default(),
        asking: RefCell::default(),
        prompts: RefCell::default(),
        reachable: Cell::new(false),
        profiles: ui::group(),
        logins: ui::group(),
        status: status.clone(),
        page: page.clone(),
    });
    column.append(&ui::section("Profiles", None, &vpn.profiles));
    ui::status_at_top(&column, &status);
    column.append(&ui::section(
        "Saved logins",
        Some(&gtk::Label::new(Some("Kept in each profile's folder"))),
        &vpn.logins,
    ));
    vpn.render();
    glib::spawn_future_local({
        let vpn = vpn.clone();
        async move { vpn.start().await }
    });
    page.upcast()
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

/// A detail as the line under a name says it: "(the login was turned down)".
fn why(detail: &str) -> String {
    format!("({})", detail.trim().trim_end_matches('.'))
}

impl Vpn {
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
                if state != State::NeedsInput {
                    self.close_prompt(&name);
                }
                self.states.borrow_mut().insert(name, (state, detail));
            }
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
        let profiles = client::profiles(&self.home);
        ui::rebuild_keeping_focus(&[&self.profiles, &self.logins], || {
            ui::clear(&self.profiles);
            ui::clear(&self.logins);
            for profile in &profiles {
                let (on, said) = shown(
                    self.states.borrow().get(&profile.name),
                    self.asking.borrow().contains(&profile.name),
                );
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
                // A tunnel that's up keeps its name: the helper knows it by that, and the switch must still reach it.
                let end = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                for (label, rename) in [("Rename…", true), ("Remove…", false)] {
                    let (weak, name) = (Rc::downgrade(self), profile.name.clone());
                    let button = ui::button(label, move |_| {
                        if let Some(vpn) = weak.upgrade() {
                            if rename {
                                vpn.rename(&name);
                            } else {
                                vpn.remove(&name);
                            }
                        }
                    });
                    ui::name(
                        &button,
                        &format!("{} {}", label.trim_end_matches('…'), profile.name),
                    );
                    let which = if rename { "rename" } else { "remove" };
                    button.set_widget_name(&format!("{which}:{}", profile.name));
                    button.set_sensitive(!on);
                    end.append(&button);
                }
                end.append(&switch);
                self.profiles
                    .append(&ui::row(&profile.name, Some(&said), &end));

                let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let save = ui::button("Save…", {
                    let (weak, name) = (Rc::downgrade(self), profile.name.clone());
                    move |_| {
                        if let Some(vpn) = weak.upgrade() {
                            vpn.save_login(&name);
                        }
                    }
                });
                save.set_widget_name(&format!("save:{}", profile.name));
                ui::name(&save, &format!("Save a login for {}", profile.name));
                buttons.append(&save);
                if profile.login_saved {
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
                    forget.set_widget_name(&format!("forget:{}", profile.name));
                    ui::name(&forget, &format!("Forget the login for {}", profile.name));
                    buttons.append(&forget);
                }
                let note = if profile.login_saved {
                    "Saved"
                } else {
                    "Asked each time"
                };
                self.logins
                    .append(&ui::row(&profile.name, Some(note), &buttons));
            }
            if profiles.is_empty() {
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
                ui::mark_row(&line);
                line.append(&ui::note(
                    "No profiles yet. Add one from the .ovpn file your provider gave you.",
                ));
                self.profiles.append(&line);
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
                ui::mark_row(&line);
                line.append(&ui::note("A login can be saved once there's a profile."));
                self.logins.append(&line);
            }
            let add = ui::button("Add profile…", {
                let weak = Rc::downgrade(self);
                move |_| {
                    if let Some(vpn) = weak.upgrade() {
                        vpn.choose();
                    }
                }
            });
            add.set_widget_name("vpn:add");
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
            ui::mark_row(&line);
            line.append(&ui::row_label("Import a .ovpn file", None));
            line.append(&add);
            self.profiles.append(&line);
        });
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
    /// otherwise wait for an answer.
    fn ask(self: &Rc<Self>, prompt: Prompt) {
        self.close_prompt(&prompt.name);
        let name = prompt.name.clone();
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
            "Connect",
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
                    .is_some_and(|open| open == window);
                if ours {
                    vpn.prompts.borrow_mut().remove(&closing);
                    vpn.flip(closing.clone(), false);
                }
            }
            glib::Propagation::Proceed
        });
        self.prompts.borrow_mut().insert(name, window.clone());
        window.present();
    }

    /// Closes `name`'s prompt without stopping its tunnel: it was answered, or the tunnel moved on.
    fn close_prompt(&self, name: &str) {
        let open = self.prompts.borrow_mut().remove(name);
        if let Some(window) = open {
            window.close();
        }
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
            "Save",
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
            "Rename",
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
            "Remove",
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
        filter.set_name(Some("OpenVPN profiles"));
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
                    let imported = client::import(&vpn.home, &path);
                    vpn.say(imported.err());
                    vpn.render();
                }
            },
        );
    }
}

/// A small modal form: `fields` are (label, hidden). `submit` gets what was typed; an error stays in the form.
fn dialog(
    parent: Option<&gtk::Window>,
    title: &str,
    note: &str,
    fields: &[(&str, bool)],
    ok: &str,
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
    let cancel = ui::button("Cancel", {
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
    window
}

#[cfg(test)]
mod tests {
    use super::*;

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
