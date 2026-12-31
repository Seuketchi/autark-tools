//! Private Wi-Fi address: whether each saved network is joined with a new random address every time, or with the same
//! private one. iwd's network files are root's, so reading or changing them goes through the root helper.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use autark_common::theme;
use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;

use super::network::json;
use crate::ui::{chain, live};
use crate::{bus, icon, iwd, privileged, ui};

/// The design's Wi-Fi sign, on 24 units.
const WIFI: &str =
    "M2.5 9a14 14 0 0 1 19 0M5.5 12.5a10 10 0 0 1 13 0M8.8 16a5.5 5.5 0 0 1 6.4 0M12 19.5h.01";

/// The pictures's rows of pills: their middles, from the top, for one, two and three networks.
const ROWS: [&[f64]; 3] = [&[92.0], &[66.0, 118.0], &[40.0, 92.0, 144.0]];

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Private Wi-Fi address", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 20);
    private_address_section(&body, Rc::new(IwdAddress::new(&body)), &status);
    column.append(&body);
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// What the Wi-Fi stack lets a network's address be made private.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Switch {
    On,
    Off,
    /// Not read yet: iwd's network files are root's, and reading them asks for the password.
    Unread,
    /// The switch is there but can't be used, and this is why.
    Disabled(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkRow {
    pub ssid: String,
    pub kind: String,
    pub switch: Switch,
}

/// What was read of each saved network, by `(ssid, kind)`.
type Known = Rc<RefCell<HashMap<(String, String), Result<bool, String>>>>;

/// How a change or a read ends.
pub type Done = Box<dyn FnOnce(Result<(), String>)>;

/// Per-network private address. iwd's way is `[Settings] AlwaysRandomizeAddress` in the network's file under
/// `/var/lib/iwd` (root's), which iwd honours only when `/etc/iwd/main.conf` says `AddressRandomization=network`.
pub trait PrivateAddress {
    /// `Err(why)` when no switch can work at all (iwd absent, or set to a mode that ignores the setting).
    fn available(&self) -> Result<(), String>;
    /// Whether `ssid` of `kind` (`psk`, `open`, `8021x`) has the setting on, as far as `read` has found out: `None`
    /// before that, `Err(why)` when that network couldn't be read.
    fn get(&self, ssid: &str, kind: &str) -> Option<Result<bool, String>>;
    /// Finds out `get` for these `(ssid, kind)` networks, which may ask for the password once.
    fn read(&self, known: &[(String, String)], done: Done);
    fn set(&self, ssid: &str, kind: &str, on: bool, done: Done);
}

/// The helper's arguments to read one network's setting.
pub fn read_args(ssid: &str, kind: &str) -> Vec<String> {
    ["wifi-private-address", "get", ssid, kind]
        .map(str::to_owned)
        .to_vec()
}

/// The helper's arguments to change one network's setting.
pub fn set_args(ssid: &str, kind: &str, on: bool) -> Vec<String> {
    [
        "wifi-private-address",
        "set",
        ssid,
        kind,
        if on { "on" } else { "off" },
    ]
    .map(str::to_owned)
    .to_vec()
}

/// What the helper printed: `on` or `off`.
pub fn parse_state(output: &str) -> Result<bool, String> {
    match output.trim() {
        "on" => Ok(true),
        "off" => Ok(false),
        other => Err(format!("the helper said {other:?}, not on or off")),
    }
}

/// `[General] AddressRandomization` of iwd's `main.conf`: `disabled` (also when it says nothing), `once` or `network`.
pub fn address_randomization(main_conf: &str) -> String {
    ini_value(main_conf, "General", "AddressRandomization").unwrap_or_else(|| "disabled".to_owned())
}

/// The value of `key` in `[section]` of an iwd-style ini file.
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = name == section;
        } else if inside
            && !line.starts_with(['#', ';'])
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// Whether iwd's `main.conf` makes the per-network setting count; otherwise the reason it doesn't.
pub fn iwd_allows_per_network(main_conf: &str) -> Result<(), String> {
    match address_randomization(main_conf).as_str() {
        "network" => Ok(()),
        mode => Err(format!(
            "iwd ignores a network's own setting unless /etc/iwd/main.conf says AddressRandomization=network (it says {mode})."
        )),
    }
}

/// One row for each known network.
pub fn network_rows(known: &[(String, String)], backend: &dyn PrivateAddress) -> Vec<NetworkRow> {
    let available = backend.available();
    known
        .iter()
        .map(|(ssid, kind)| NetworkRow {
            ssid: ssid.clone(),
            kind: kind.clone(),
            switch: match &available {
                Err(why) => Switch::Disabled(why.clone()),
                Ok(()) => match backend.get(ssid, kind) {
                    None => Switch::Unread,
                    Some(Ok(true)) => Switch::On,
                    Some(Ok(false)) => Switch::Off,
                    Some(Err(why)) => Switch::Disabled(why),
                },
            },
        })
        .collect()
}

// ---- The sections on the pane ----

/// iwd's `main.conf` as the user reads it, and the helper (as root) for the network files.
pub struct IwdAddress {
    main_conf: String,
    /// Where the password prompt goes.
    anchor: gtk::Widget,
    state: Known,
}

impl IwdAddress {
    pub fn new(anchor: &impl IsA<gtk::Widget>) -> Self {
        Self {
            main_conf: std::fs::read_to_string("/etc/iwd/main.conf").unwrap_or_default(),
            anchor: anchor.clone().upcast(),
            state: Rc::default(),
        }
    }

    fn window(&self) -> Option<gtk::Window> {
        self.anchor.root().and_downcast::<gtk::Window>()
    }
}

/// Asks the helper about each network in turn; the first failure (no helper, a wrong password, Cancel) ends it, a later
/// one is that network's alone.
fn read_next(
    window: Option<gtk::Window>,
    state: Known,
    mut queue: Vec<(String, String)>,
    first: bool,
    done: Done,
) {
    if queue.is_empty() {
        return done(Ok(()));
    }
    let (ssid, kind) = queue.remove(0);
    let parent = window.clone();
    privileged::run(
        parent.as_ref(),
        "read the private-address settings of your Wi-Fi networks",
        read_args(&ssid, &kind),
        None,
        move |result| {
            let result = result.and_then(|text| parse_state(&text));
            if first && let Err(why) = &result {
                return done(Err(why.clone()));
            }
            state.borrow_mut().insert((ssid, kind), result);
            read_next(window, state, queue, false, done);
        },
    );
}

impl PrivateAddress for IwdAddress {
    fn available(&self) -> Result<(), String> {
        iwd_allows_per_network(&self.main_conf)
    }

    fn get(&self, ssid: &str, kind: &str) -> Option<Result<bool, String>> {
        self.state
            .borrow()
            .get(&(ssid.to_owned(), kind.to_owned()))
            .cloned()
    }

    fn read(&self, known: &[(String, String)], done: Done) {
        read_next(
            self.window(),
            self.state.clone(),
            known.to_vec(),
            true,
            done,
        );
    }

    fn set(&self, ssid: &str, kind: &str, on: bool, done: Done) {
        let (state, key) = (self.state.clone(), (ssid.to_owned(), kind.to_owned()));
        privileged::run(
            self.window().as_ref(),
            "change the private address of a Wi-Fi network",
            set_args(ssid, kind, on),
            None,
            move |result| {
                done(result.and_then(|text| parse_state(&text)).map(|on| {
                    state.borrow_mut().insert(key, Ok(on));
                }))
            },
        );
    }
}

/// The network joined now and the address it is joined with, as networkctl tells it.
fn joined() -> Option<(String, String)> {
    let list = json(&["networkctl", "--json=short", "list"])?;
    list["Interfaces"]
        .as_array()?
        .iter()
        .filter(|link| link["Type"] == "wlan")
        .filter_map(|link| link["Name"].as_str())
        .find_map(|name| {
            let detail = json(&["networkctl", "--json=short", "status", name])?;
            Some((detail["SSID"].as_str()?.to_owned(), mac(&detail)?))
        })
}

/// A link's hardware address, as it is written.
pub(super) fn mac(detail: &Value) -> Option<String> {
    let bytes: Vec<String> = detail["HardwareAddress"]
        .as_array()?
        .iter()
        .filter_map(Value::as_u64)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    (!bytes.is_empty()).then(|| bytes.join(":"))
}

/// Fills `body` once iwd has been asked who the saved networks are.
fn private_address_section(body: &gtk::Box, backend: Rc<dyn PrivateAddress>, status: &gtk::Label) {
    let (body, status) = (body.clone(), status.clone());
    glib::spawn_future_local(async move {
        let known = match bus::system().await {
            Ok(connection) => iwd::read(&connection).await.map(|snapshot| {
                snapshot
                    .known
                    .into_iter()
                    .map(|known| (known.name, known.kind))
                    .collect::<Vec<_>>()
            }),
            Err(error) => Err(error),
        };
        ui::clear(&body);
        match known {
            Ok(known) => list(&body, backend, &status, known, joined()),
            Err(error) => body.append(&ui::note(&bus::message(error, iwd::DAEMON))),
        }
    });
}

/// What the picture's middle pill says for a network: the address in use when it is the one joined, else what its
/// switch means.
fn pill(row: &NetworkRow, joined: Option<&(String, String)>) -> String {
    if let Some((ssid, mac)) = joined
        && *ssid == row.ssid
    {
        return mac.clone();
    }
    match row.switch {
        Switch::On => "New address",
        Switch::Off => "Same address",
        Switch::Unread => "Not read yet",
        Switch::Disabled(_) => "Unavailable",
    }
    .to_owned()
}

/// The picture: this laptop, and for each of up to three networks, the address it is joined with.
fn picture(rows: &[NetworkRow], joined: Option<&(String, String)>) -> gtk::Overlay {
    let frame = live::picture(184);
    let shown = &rows[..rows.len().min(ROWS.len())];
    let heights = ROWS[shown.len().saturating_sub(1)];
    let lines = gtk::DrawingArea::builder()
        .content_width(620)
        .content_height(184)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&lines);
    lines.set_draw_func(move |_, cr, _, _| {
        let look = theme::look();
        theme::set_source(cr, &look.palette.accent, 1.0);
        cr.set_line_width(2.5);
        for &y in heights {
            cr.move_to(122.0, 92.0);
            cr.curve_to(190.0, 92.0, 200.0, y, 256.0, y);
            cr.line_to(284.0, y);
            cr.move_to(422.0, y);
            cr.line_to(500.0, y);
        }
        let _ = cr.stroke();
        live::disc(cr, 92.0, 92.0, 32.0, &look.palette.accent);
        cr.translate(78.0, 78.0);
        live::source(cr, &look.palette.on_accent);
        icon::stroke(cr, chain::LAPTOP, 28.0);
    });
    let fixed = gtk::Fixed::new();
    fixed.put(&lines, 0.0, 0.0);
    for (row, &y) in shown.iter().zip(heights) {
        let address = gtk::Label::new(Some(&pill(row, joined)));
        address.add_css_class("address-pill");
        address.set_size_request(132, -1);
        fixed.put(&address, 288.0, y - 13.0);
        let network = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        network.add_css_class("address-pill");
        network.append(&sign(16));
        let name = gtk::Label::new(Some(&row.ssid));
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        // Its own width, up to twelve letters: an ellipsizing label in a `Fixed` is otherwise all dots.
        name.set_width_chars(i32::try_from(row.ssid.chars().count().min(11) + 1).unwrap_or(12));
        name.set_max_width_chars(12);
        network.append(&name);
        fixed.put(&network, 500.0, y - 13.0);
    }
    frame.add_overlay(&fixed);
    frame
}

/// The Wi-Fi sign drawn before a network's words.
fn sign(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area.set_draw_func(|_, cr, width, _| {
        theme::set_source(cr, &theme::look().palette.text, 1.0);
        icon::stroke(cr, WIFI, width.into());
    });
    area
}

/// The words under a network's name.
fn words(switch: &Switch) -> &str {
    match switch {
        Switch::On => "New address every time",
        Switch::Off => "Same private address each time",
        Switch::Unread => "Not read yet: iwd's files are root's.",
        Switch::Disabled(why) => why,
    }
}

/// The picture, what the switches mean, and a switch for each saved network.
fn list(
    body: &gtk::Box,
    backend: Rc<dyn PrivateAddress>,
    status: &gtk::Label,
    known: Vec<(String, String)>,
    joined: Option<(String, String)>,
) {
    if known.is_empty() {
        body.append(&ui::note("No saved Wi-Fi networks."));
        return;
    }
    let again = {
        let (body, backend, status) = (body.clone(), backend.clone(), status.clone());
        move || private_address_section(&body, backend.clone(), &status)
    };
    let mut rows = network_rows(&known, backend.as_ref());
    // The one joined leads.
    rows.sort_by_key(|row| joined.as_ref().is_none_or(|(ssid, _)| *ssid != row.ssid));
    body.append(&picture(&rows, joined.as_ref()));
    body.append(&ui::note(
        "On gives a network a new random address every time you join. Off gives it the same private address each time; the real one is never used.",
    ));
    if rows.iter().any(|row| row.switch == Switch::Unread) {
        let read = ui::button("Show these settings…", {
            let (backend, status, known, again) = (
                backend.clone(),
                status.clone(),
                known.clone(),
                again.clone(),
            );
            move |_| {
                let (status, again) = (status.clone(), again.clone());
                backend.read(
                    &known,
                    Box::new(move |result| match result {
                        Ok(()) => {
                            status.set_visible(false);
                            again();
                        }
                        Err(why) => {
                            status.set_label(&why);
                            status.set_visible(true);
                        }
                    }),
                );
            }
        });
        read.set_halign(gtk::Align::Start);
        body.append(&read);
    }
    let group = ui::group();
    for row in rows {
        let on = row.switch == Switch::On;
        let usable = matches!(row.switch, Switch::On | Switch::Off);
        let switch = ui::switch(on, {
            let (backend, status, again) = (backend.clone(), status.clone(), again.clone());
            let (ssid, kind) = (row.ssid.clone(), row.kind.clone());
            move |now| {
                let (status, again) = (status.clone(), again.clone());
                backend.set(
                    &ssid,
                    &kind,
                    now,
                    Box::new(move |result| match result {
                        Ok(()) => status.set_visible(false),
                        Err(why) => {
                            status.set_label(&why);
                            status.set_visible(true);
                            // Show what the network really has.
                            again();
                        }
                    }),
                );
            }
        });
        switch.set_sensitive(usable);
        ui::name(&switch, &format!("New random address for {}", row.ssid));
        group.append(&ui::item(
            &sign(20),
            &row.ssid,
            Some(words(&row.switch)),
            Some(switch.upcast_ref()),
        ));
    }
    body.append(&group);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iwd_main_conf_decides_whether_the_per_network_setting_counts() {
        assert_eq!(
            address_randomization("[General]\nAddressRandomization=network\n"),
            "network"
        );
        assert_eq!(
            address_randomization("[General]\nAddressRandomization = once\n"),
            "once"
        );
        assert_eq!(address_randomization(""), "disabled");
        assert_eq!(
            address_randomization("[Network]\nAddressRandomization=network\n"),
            "disabled"
        );
        assert!(iwd_allows_per_network("[General]\nAddressRandomization=network\n").is_ok());
        let why = iwd_allows_per_network("[General]\nAddressRandomization=once\n").unwrap_err();
        assert!(why.contains("main.conf") && why.contains("once"), "{why}");
    }

    struct Fake {
        available: Result<(), String>,
        networks: Vec<(&'static str, Result<bool, String>)>,
    }

    impl PrivateAddress for Fake {
        fn available(&self) -> Result<(), String> {
            self.available.clone()
        }
        fn get(&self, ssid: &str, _kind: &str) -> Option<Result<bool, String>> {
            self.networks
                .iter()
                .find(|(name, _)| *name == ssid)
                .map(|(_, state)| state.clone())
        }
        fn read(&self, _: &[(String, String)], done: Done) {
            done(Ok(()));
        }
        fn set(&self, _: &str, _: &str, _: bool, done: Done) {
            done(Ok(()));
        }
    }

    fn known() -> Vec<(String, String)> {
        vec![
            ("Home".into(), "psk".into()),
            ("Cafe".into(), "open".into()),
        ]
    }

    #[test]
    fn each_known_network_gets_its_switch() {
        let fake = Fake {
            available: Ok(()),
            networks: vec![("Home", Ok(true)), ("Cafe", Ok(false))],
        };
        let rows = network_rows(&known(), &fake);
        assert_eq!(rows[0].switch, Switch::On);
        assert_eq!(rows[1].switch, Switch::Off);
        assert_eq!(rows[1].kind, "open");
    }

    #[test]
    fn a_network_not_read_yet_is_unread_and_not_off() {
        let fake = Fake {
            available: Ok(()),
            networks: vec![("Home", Ok(true))],
        };
        let rows = network_rows(&known(), &fake);
        assert_eq!(rows[0].switch, Switch::On);
        assert_eq!(rows[1].switch, Switch::Unread);
    }

    #[test]
    fn the_helper_is_asked_with_the_ssid_kind_and_state() {
        assert_eq!(
            read_args("Home Wi-Fi", "psk"),
            ["wifi-private-address", "get", "Home Wi-Fi", "psk"]
        );
        assert_eq!(
            set_args("Home", "open", true),
            ["wifi-private-address", "set", "Home", "open", "on"]
        );
        assert_eq!(set_args("Home", "open", false)[4], "off");
        assert_eq!(parse_state("on\n"), Ok(true));
        assert_eq!(parse_state("off"), Ok(false));
        assert!(parse_state("").is_err());
    }

    #[test]
    fn no_working_stack_disables_every_switch_with_the_reason() {
        let fake = Fake {
            available: Err("iwd isn't running.".into()),
            networks: vec![],
        };
        let rows = network_rows(&known(), &fake);
        assert!(
            rows.iter()
                .all(|r| r.switch == Switch::Disabled("iwd isn't running.".into()))
        );
    }

    #[test]
    fn a_network_that_cant_be_read_is_disabled_alone() {
        let fake = Fake {
            available: Ok(()),
            networks: vec![("Home", Ok(true)), ("Cafe", Err("root only".into()))],
        };
        let rows = network_rows(&known(), &fake);
        assert_eq!(rows[0].switch, Switch::On);
        assert_eq!(rows[1].switch, Switch::Disabled("root only".into()));
    }

    /// A label's text, anywhere under `widget`.
    fn labels(widget: &gtk::Widget) -> Vec<String> {
        let mut all = Vec::new();
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            all.push(label.label().to_string());
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            all.extend(labels(&next));
            child = next.next_sibling();
        }
        all
    }

    #[test]
    fn a_pill_shows_the_address_only_of_the_network_joined() {
        let row = |ssid: &str, switch| NetworkRow {
            ssid: ssid.to_owned(),
            kind: "psk".to_owned(),
            switch,
        };
        let joined = ("Home".to_owned(), "3a:91:5c:07:e2:4b".to_owned());
        assert_eq!(
            pill(&row("Home", Switch::Off), Some(&joined)),
            "3a:91:5c:07:e2:4b"
        );
        assert_eq!(
            pill(&row("Office", Switch::On), Some(&joined)),
            "New address"
        );
        assert_eq!(pill(&row("Cafe", Switch::Off), None), "Same address");
        assert_eq!(pill(&row("Cafe", Switch::Unread), None), "Not read yet");
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn the_built_list_says_what_each_switch_means() {
        gtk::init().expect("a display");
        let fake = Fake {
            available: Ok(()),
            networks: vec![("Home", Ok(false)), ("Office", Ok(true))],
        };
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let known = vec![
            ("Office".to_owned(), "psk".to_owned()),
            ("Home".to_owned(), "psk".to_owned()),
        ];
        list(
            &body,
            Rc::new(fake),
            &gtk::Label::new(None),
            known,
            Some(("Home".to_owned(), "3a:91:5c:07:e2:4b".to_owned())),
        );
        let said = labels(body.upcast_ref());
        for text in [
            "3a:91:5c:07:e2:4b",
            "New address",
            "Same private address each time",
            "New address every time",
        ] {
            assert!(said.iter().any(|label| label == text), "{text}: {said:?}");
        }
        assert!(said.iter().position(|l| l == "Home") < said.iter().position(|l| l == "Office"));
    }
}
