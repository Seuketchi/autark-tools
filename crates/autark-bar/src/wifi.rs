//! Wi-Fi: iwd over D-Bus (Autark's stack), else NetworkManager; hidden without a Wi-Fi device.
//! The Control Center's Wi-Fi page is the network list: turn Wi-Fi on or off, and join a network.

mod iwd;
mod network_manager;

use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::stream::{Fuse, LocalBoxStream};
use gtk::cairo::{Context, LineCap};
use gtk::glib;
use gtk::prelude::*;

use crate::menu;
use crate::shared::Shared;
use crate::speak;

#[derive(Clone, Default, PartialEq)]
pub enum Wifi {
    #[default]
    Unavailable,
    Off,
    Disconnected,
    Connected {
        name: String,
        bars: u8,
    },
}

/// One network in the list. `id` is whatever the backend needs to join it.
#[derive(Clone, PartialEq)]
pub struct Network {
    pub id: String,
    pub name: String,
    pub bars: u8,
    pub secured: bool,
    pub known: bool,
    pub connected: bool,
}

pub enum Update {
    Status(Wifi),
    Networks(Vec<Network>),
    /// Joining this network (by name) has started.
    Joining(String),
    /// Joining this network failed.
    Failed(Failed),
    /// The backend stopped: nothing it said can be trusted until it is back.
    Lost,
}

/// The network that last failed to join: its id to ask for the password under its row, its name to say so.
#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    pub id: String,
    pub name: String,
}

/// Why a backend's run ended.
#[derive(Debug, PartialEq)]
pub enum Ended {
    /// Its service isn't running.
    NotRunning,
    /// It runs, but has no Wi-Fi device (yet).
    NoDevice,
    /// The bar is done with it.
    Closed,
}

/// The first wait before a backend is started again, and the longest.
const FIRST_WAIT: Duration = Duration::from_secs(2);
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// The wait before the next start: doubled while starts keep failing, back to the first after a run that lasted.
fn next_wait(wait: Duration, ran_for: Duration) -> Duration {
    if ran_for >= LONGEST_WAIT {
        FIRST_WAIT
    } else {
        (wait * 2).min(LONGEST_WAIT)
    }
}

pub enum Command {
    Scan,
    Connect {
        id: String,
        passphrase: Option<String>,
    },
    SetPowered(bool),
    /// Forgets a network joined before, with its saved password.
    Forget {
        id: String,
    },
}

/// A change notification the backends wait on; `never()` stands in when there's nothing to watch.
type Changes = Fuse<LocalBoxStream<'static, ()>>;

fn changes<T: 'static>(stream: impl futures_util::Stream<Item = T> + 'static) -> Changes {
    stream.map(|_| ()).boxed_local().fuse()
}

fn never() -> Changes {
    changes(futures_util::stream::pending::<()>())
}

/// What every bar shows, kept by the one backend watcher.
#[derive(Clone, Default, PartialEq)]
pub struct State {
    status: Wifi,
    networks: Vec<Network>,
    /// The network that last failed to join, until something connects or another join starts.
    failed: Option<Failed>,
    /// The network being joined, until it is joined or fails.
    joining: Option<String>,
}

#[derive(Clone)]
pub struct Source {
    state: Shared<State>,
    commands: async_channel::Sender<Command>,
}

/// Starts the backend once for every bar: iwd if it runs, else NetworkManager.
pub fn source() -> Source {
    let state = Shared::new(State::default());
    let (commands, received_commands) = async_channel::unbounded();
    let (updates, received) = async_channel::unbounded();
    // A hiccup (iwd restarting, a network gone while it is read, no device yet) ends a run; the next one starts after
    // a short wait, so the tile comes back without a new login.
    glib::spawn_future_local(async move {
        let mut wait = FIRST_WAIT;
        loop {
            let started = Instant::now();
            let ended = match iwd::run(updates.clone(), received_commands.clone()).await {
                Ok(Ended::NotRunning) => {
                    network_manager::run(updates.clone(), received_commands.clone()).await
                }
                other => other,
            };
            match ended {
                Ok(Ended::Closed) => return,
                Ok(_) => {}
                Err(err) => eprintln!("wifi: {err}"),
            }
            if updates.send(Update::Lost).await.is_err() {
                return;
            }
            wait = next_wait(wait, started.elapsed());
            glib::timeout_future(wait).await;
        }
    });
    glib::spawn_future_local({
        let state = state.clone();
        async move {
            let mut current = State::default();
            while let Ok(update) = received.recv().await {
                current.apply(update);
                state.set(current.clone());
            }
            // The backend has stopped, so what's shown can't be trusted.
            state.set(State::default());
        }
    });
    Source { state, commands }
}

impl State {
    pub fn status(&self) -> &Wifi {
        &self.status
    }

    fn apply(&mut self, update: Update) {
        match update {
            Update::Status(status) => {
                if matches!(status, Wifi::Connected { .. }) {
                    self.failed = None;
                }
                self.status = status;
            }
            Update::Networks(networks) => self.networks = networks,
            Update::Joining(name) => {
                self.failed = None;
                self.joining = Some(name);
            }
            Update::Failed(failed) => {
                self.joining = None;
                self.failed = Some(failed);
            }
            Update::Lost => *self = State::default(),
        }
        // Joined: whatever was being joined is done.
        if let Wifi::Connected { name, .. } = &self.status
            && self.joining.as_ref() == Some(name)
        {
            self.joining = None;
        }
    }
}

/// Whether the list is to be built again: not while the password field is open under a row, since rebuilding moves
/// the focus back into the field and GTK selects its text, so the next key would replace what was typed.
fn rebuild_list(shown: Option<&[Network]>, found: &[Network], typing: bool) -> bool {
    !typing && shown != Some(found)
}

impl Source {
    /// What the backend last said, for the Control Center's tile.
    pub fn state(&self) -> &Shared<State> {
        &self.state
    }

    /// Looks for networks again, as the Wi-Fi page is opened.
    pub fn scan(&self) {
        let _ = self.commands.try_send(Command::Scan);
    }

    /// Turns the radio on or off, as the switch in the network list does.
    pub fn set_powered(&self, on: bool) {
        let _ = self.commands.try_send(Command::SetPowered(on));
    }
}

/// A made-up backend with a connected network and one not joined yet, for the screen-reader name test.
#[cfg(test)]
pub fn sample() -> Source {
    let network = |id: &str, bars, known, connected| Network {
        id: id.into(),
        name: id.into(),
        bars,
        secured: true,
        known,
        connected,
    };
    let mut state = State::default();
    state.apply(Update::Status(Wifi::Connected {
        name: "Home".into(),
        bars: 3,
    }));
    state.apply(Update::Networks(vec![
        network("Home", 3, true, true),
        network("Cafe", 1, false, false),
    ]));
    Source {
        state: Shared::new(state),
        commands: async_channel::unbounded().0,
    }
}

/// The Wi-Fi page of the Control Center: the switch, and the networks to join (a password asked under a secured one that was
/// not joined before). It follows the backend for as long as it exists; [`Source::scan`] looks again when it is shown.
pub fn panel(source: &Source) -> gtk::Box {
    let commands = source.commands.clone();
    let power = gtk::Switch::builder().valign(gtk::Align::Center).build();
    speak::name(&power, "Wi-Fi");
    // Set while the switch is moved to match the backend, so that isn't sent back as a change.
    let syncing = Rc::new(std::cell::Cell::new(false));
    power.connect_state_set({
        let (commands, syncing) = (commands.clone(), syncing.clone());
        move |_, on| {
            if !syncing.get() {
                let _ = commands.try_send(Command::SetPowered(on));
            }
            glib::Propagation::Proceed
        }
    });
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let heading = menu::heading("Wi-Fi");
    heading.set_hexpand(true);
    header.append(&heading);
    header.append(&power);

    let message = menu::caption("");
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    // Frost groups the rows in a card; Linen has no rule for it.
    list.add_css_class("card");
    // A long list scrolls instead of running off the screen.
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(LIST_HEIGHT)
        .child(&list)
        .build();
    let networks = gtk::Box::new(gtk::Orientation::Vertical, 10);
    networks.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    networks.append(&menu::caption("Networks"));
    networks.append(&message);
    networks.append(&scroller);

    let panel = gtk::Box::new(gtk::Orientation::Vertical, 10);
    panel.append(&header);
    panel.append(&networks);

    let join = Join::new(commands.clone());
    let shown = RefCell::new(None::<Vec<Network>>);
    let rows: Rows = Rc::default();
    let last_failed = RefCell::new(None::<Failed>);
    source.state.watch(&panel, move |_, state| {
        syncing.set(true);
        power.set_active(state.status != Wifi::Off);
        syncing.set(false);
        networks.set_visible(state.status != Wifi::Off);
        let note = match (&state.joining, &state.failed) {
            (Some(name), _) => Some(format!("Connecting to {name}…")),
            (None, Some(failed)) => Some(format!("Couldn't join {}", failed.name)),
            (None, None) => None,
        };
        message.set_visible(note.is_some());
        if let Some(note) = note {
            message.set_label(&note);
        }
        let mut shown = shown.borrow_mut();
        if rebuild_list(shown.as_deref(), &state.networks, join.is_typing()) {
            show_networks(&list, &state.networks, &join, &commands, &rows);
            *shown = Some(state.networks.clone());
        }
        // A join that failed: ask for the password under its row (a saved one may have changed), once per failure.
        if *last_failed.borrow() != state.failed {
            last_failed.replace(state.failed.clone());
            if let Some(failed) = &state.failed
                && let Some((row, network)) = rows
                    .borrow()
                    .iter()
                    .find(|(_, network)| network.id == failed.id)
                && network.secured
            {
                join.show_after(row, network, true);
            }
        }
    });
    panel
}

/// The rows shown, with the network each is for.
type Rows = Rc<RefCell<Vec<(gtk::Button, Network)>>>;

/// The tallest the list grows before it scrolls.
const LIST_HEIGHT: i32 = 360;

fn show_networks(
    list: &gtk::Box,
    found: &[Network],
    join: &Join,
    commands: &async_channel::Sender<Command>,
    rows: &Rows,
) {
    join.detach();
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    rows.borrow_mut().clear();
    for network in found {
        let row = network_row(network);
        list.append(&row);
        rows.borrow_mut().push((row.clone(), network.clone()));
        // Put back under its row as it was, without taking the focus (which would select what was typed).
        if join.is_for(&network.id) {
            join.show_after(&row, network, false);
        }
        let (network, join, commands) = (network.clone(), join.clone(), commands.clone());
        row.connect_clicked(move |row| {
            if network.connected {
                return;
            }
            if network.secured && !network.known {
                join.show_after(row, &network, true);
            } else {
                let _ = commands.try_send(Command::Connect {
                    id: network.id.clone(),
                    passphrase: None,
                });
            }
        });
    }
}

fn network_row(network: &Network) -> gtk::Button {
    let bars = network.bars;
    let label = gtk::Label::builder()
        .label(&network.name)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(26)
        .build();
    let check = gtk::Label::new(Some("✓"));
    check.add_css_class("check");
    check.set_opacity(if network.connected { 1.0 } else { 0.0 });
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.append(&fan(14, move || bars));
    content.append(&label);
    if network.secured {
        content.append(&lock());
    }
    content.append(&check);
    let row = gtk::Button::builder().child(&content).build();
    row.add_css_class("row");
    speak::name(&row, &network_name(network));
    row
}

/// A network's row as spoken: its strength, lock and check mark are only drawn.
fn network_name(network: &Network) -> String {
    let mut name = network.name.clone();
    if network.connected {
        name.push_str(", connected");
    }
    if network.secured {
        name.push_str(", secured");
    }
    name.push_str(match network.bars {
        0 | 1 => ", weak signal",
        2 => ", fair signal",
        _ => ", strong signal",
    });
    name
}

/// The password field shown under a secured network that hasn't been joined before, or whose join failed; for one
/// joined before it has Forget too.
#[derive(Clone)]
struct Join {
    widget: gtk::Box,
    entry: gtk::PasswordEntry,
    forget: gtk::Button,
    network: Rc<RefCell<Option<String>>>,
}

impl Join {
    fn new(commands: async_channel::Sender<Command>) -> Self {
        let entry = gtk::PasswordEntry::builder()
            .show_peek_icon(true)
            .hexpand(true)
            .build();
        entry.set_placeholder_text(Some("Password"));
        speak::name(&entry, "Password");
        let button = gtk::Button::with_label("Join");
        button.add_css_class("join");
        let forget = gtk::Button::with_label("Forget");
        forget.add_css_class("join");
        forget.set_tooltip_text(Some("Forget this network and its saved password"));
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        widget.add_css_class("join-row");
        widget.append(&entry);
        widget.append(&button);
        widget.append(&forget);
        let join = Self {
            widget,
            entry,
            forget,
            network: Rc::default(),
        };
        join.forget.connect_clicked({
            let (join, commands) = (join.clone(), commands.clone());
            move |_| {
                if let Some(id) = join.network.borrow_mut().take() {
                    let _ = commands.try_send(Command::Forget { id });
                }
                join.entry.set_text("");
                join.detach();
            }
        });
        let submit = {
            let join = join.clone();
            move || {
                let passphrase = join.entry.text().to_string();
                let Some(id) = join.network.borrow_mut().take() else {
                    return;
                };
                if !passphrase.is_empty() {
                    let _ = commands.try_send(Command::Connect {
                        id,
                        passphrase: Some(passphrase),
                    });
                }
                join.entry.set_text("");
                join.detach();
            }
        };
        join.entry.connect_activate({
            let submit = submit.clone();
            move |_| submit()
        });
        button.connect_clicked(move |_| submit());
        join
    }

    fn is_for(&self, id: &str) -> bool {
        self.network.borrow().as_deref() == Some(id)
    }

    /// Whether the field is open under a row and has the keyboard.
    fn is_typing(&self) -> bool {
        self.widget.parent().is_some()
            && self
                .entry
                .state_flags()
                .contains(gtk::StateFlags::FOCUS_WITHIN)
    }

    fn show_after(&self, row: &gtk::Button, network: &Network, focus: bool) {
        self.detach();
        if !self.is_for(&network.id) {
            self.entry.set_text("");
            *self.network.borrow_mut() = Some(network.id.clone());
        }
        self.forget.set_visible(network.known);
        speak::name(&self.entry, &format!("Password for {}", network.name));
        if let Some(list) = row.parent().and_downcast::<gtk::Box>() {
            list.insert_child_after(&self.widget, Some(row));
            if focus {
                self.entry.grab_focus();
            }
        }
    }

    /// Takes the field out of the list, keeping which network it was for.
    fn detach(&self) {
        if let Some(list) = self.widget.parent().and_downcast::<gtk::Box>() {
            list.remove(&self.widget);
        }
    }
}

/// The design's Wi-Fi fan: three arcs over a dot, lit from the inside out by signal strength.
fn fan(size: i32, bars: impl Fn() -> u8 + 'static) -> gtk::DrawingArea {
    let icon = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .valign(gtk::Align::Center)
        .build();
    icon.set_draw_func(move |area, cr, width, height| {
        draw_fan(area, cr, width.min(height), bars())
    });
    icon
}

fn draw_fan(area: &gtk::DrawingArea, cr: &Context, size: i32, bars: u8) {
    let lit = area.color();
    let dim = lit.with_alpha(lit.alpha() * 0.25);
    let scale = f64::from(size) / 24.0;
    cr.scale(scale, scale);
    cr.set_line_width(2.0);
    cr.set_line_cap(LineCap::Round);

    // Each arc spans from (12 - half, y) to (12 + half, y) on a circle of the given radius.
    for (index, (half, y, radius)) in [
        (3.5_f64, 15.5_f64, 5.0_f64),
        (7.0, 12.0, 10.0),
        (10.0, 8.5, 15.0),
    ]
    .into_iter()
    .enumerate()
    {
        let centre = y + (radius * radius - half * half).sqrt();
        let start = (y - centre).atan2(-half);
        cr.new_sub_path();
        cr.arc(12.0, centre, radius, start, -PI - start);
        cr.set_source_color(if (index as u8) < bars { &lit } else { &dim });
        let _ = cr.stroke();
    }
    cr.arc(12.0, 19.0, 1.0, 0.0, 2.0 * PI);
    cr.set_source_color(if bars > 0 { &lit } else { &dim });
    let _ = cr.fill();
}

/// A small padlock beside secured networks.
fn lock() -> gtk::DrawingArea {
    let icon = gtk::DrawingArea::builder()
        .content_width(12)
        .content_height(12)
        .valign(gtk::Align::Center)
        .build();
    icon.add_css_class("lock");
    icon.set_draw_func(|area, cr, width, height| {
        let scale = f64::from(width.min(height)) / 24.0;
        cr.scale(scale, scale);
        cr.set_source_color(&area.color());
        cr.set_line_width(2.4);
        cr.set_line_cap(LineCap::Round);
        cr.move_to(7.5, 11.0);
        cr.line_to(7.5, 8.5);
        cr.arc(12.0, 8.5, 4.5, PI, 2.0 * PI);
        cr.line_to(16.5, 11.0);
        let _ = cr.stroke();
        cr.rectangle(5.0, 11.0, 14.0, 10.0);
        let _ = cr.fill();
    });
    icon
}

/// iwd's signal in 100 × dBm, or NetworkManager's 0–100 strength, as one to three arcs.
fn bars_from_dbm(signal: i16) -> u8 {
    match signal {
        s if s >= -6000 => 3,
        s if s >= -7000 => 2,
        _ => 1,
    }
}

fn bars_from_strength(strength: u8) -> u8 {
    match strength {
        0..=33 => 1,
        34..=66 => 2,
        _ => 3,
    }
}

/// Connected first, then networks joined before, then the strongest; one row per name.
fn sorted(mut networks: Vec<Network>) -> Vec<Network> {
    networks.sort_by(|a, b| {
        (b.connected, b.known, b.bars)
            .cmp(&(a.connected, a.known, a.bars))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut seen = std::collections::HashSet::new();
    networks.retain(|network| seen.insert(network.name.clone()));
    networks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(id: &str) -> Network {
        Network {
            id: id.into(),
            name: id.into(),
            bars: 2,
            secured: true,
            known: false,
            connected: false,
        }
    }

    #[test]
    fn the_list_is_left_alone_while_a_password_is_typed_so_a_scan_cannot_wipe_it() {
        let before = [net("a")];
        let after = [net("a"), net("b")];
        assert!(rebuild_list(None, &before, false));
        assert!(rebuild_list(Some(&before), &after, false));
        assert!(!rebuild_list(Some(&before), &before, false));
        // Typing: a scan's new list waits until the field is closed.
        assert!(!rebuild_list(Some(&before), &after, true));
    }

    #[test]
    fn joining_says_connecting_until_it_is_joined_or_fails() {
        let mut state = State::default();
        state.apply(Update::Joining("Cafe".into()));
        assert_eq!(state.joining.as_deref(), Some("Cafe"));
        state.apply(Update::Status(Wifi::Connected {
            name: "Cafe".into(),
            bars: 3,
        }));
        assert_eq!(state.joining, None);
        let failed = Failed {
            id: "/net/1".into(),
            name: "Home".into(),
        };
        state.apply(Update::Joining("Home".into()));
        state.apply(Update::Failed(failed.clone()));
        assert_eq!(state.joining, None);
        assert_eq!(state.failed, Some(failed));
        // Trying again clears the old failure.
        state.apply(Update::Joining("Home".into()));
        assert_eq!(state.failed, None);
    }

    #[test]
    fn a_lost_backend_shows_nothing_until_it_is_back() {
        let mut state = State::default();
        state.apply(Update::Status(Wifi::Disconnected));
        state.apply(Update::Networks(vec![net("a")]));
        state.apply(Update::Lost);
        assert!(state == State::default());
        assert!(state.status == Wifi::Unavailable);
    }

    #[test]
    fn a_failing_backend_is_started_again_less_and_less_often_and_at_once_after_a_long_run() {
        let short = Duration::from_millis(10);
        assert_eq!(next_wait(FIRST_WAIT, short), FIRST_WAIT * 2);
        assert_eq!(next_wait(LONGEST_WAIT, short), LONGEST_WAIT);
        assert_eq!(next_wait(Duration::from_secs(40), short), LONGEST_WAIT);
        assert_eq!(
            next_wait(LONGEST_WAIT, Duration::from_secs(3600)),
            FIRST_WAIT
        );
    }
}
