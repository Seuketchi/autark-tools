//! Network: what systemd-networkd and systemd-resolved say about each link and the DNS in use, read with
//! `networkctl` and `resolvectl`. Wi-Fi is joined on its own pane. Changing addresses or DNS means writing root's files in
//! `/etc/systemd`, so this pane shows them and doesn't pretend to edit them.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::process::Command;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;

use crate::{bus, iwd, privileged, ui};

const PRESETS: [(&str, &str, &[&str]); 4] = [
    (
        "quad9",
        "Quad9",
        &[
            "9.9.9.9#dns.quad9.net",
            "149.112.112.112#dns.quad9.net",
            "2620:fe::fe#dns.quad9.net",
            "2620:fe::9#dns.quad9.net",
        ],
    ),
    (
        "cloudflare",
        "Cloudflare",
        &["1.1.1.1#cloudflare-dns.com", "1.0.0.1#cloudflare-dns.com"],
    ),
    (
        "google",
        "Google",
        &["8.8.8.8#dns.google", "8.8.4.4#dns.google"],
    ),
    (
        "adguard",
        "AdGuard (blocks ads)",
        &[
            "94.140.14.14#dns.adguard-dns.com",
            "94.140.15.15#dns.adguard-dns.com",
        ],
    ),
];
const TLS: [(&str, &str); 3] = [
    ("yes", "Required"),
    ("opportunistic", "When the server can"),
    ("no", "Off"),
];

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Network", Some("What the network is doing, which DNS servers it asks, and which apps may use it. Join Wi-Fi networks on the Wi-Fi pane.")));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fill(&body, &status);
    column.append(&body);
    let apps = gtk::Box::new(gtk::Orientation::Vertical, 0);
    app_access_section(&apps, Rc::new(PolicyDir(NET_D.into())), &status);
    column.append(&ui::section(
        "App access",
        Some(&ui::note("Who may use the network")),
        &apps,
    ));
    let private = gtk::Box::new(gtk::Orientation::Vertical, 0);
    private_address_section(&private, Rc::new(IwdAddress::new(&private)), &status);
    column.append(&ui::section("Private Wi-Fi address", None, &private));
    column.append(&ui::note(
        "On gives a network a new random address every time you join. Off gives it the same private address each time; the real one is never used.",
    ));
    ui::status_at_top(&column, &status);
    let refresh = ui::button("Refresh", {
        let (body, status) = (body.clone(), status.clone());
        move |_| fill(&body, &status)
    });
    column.append(&refresh);
    page.upcast()
}

fn fill(body: &gtk::Box, status: &gtk::Label) {
    ui::clear(body);
    let Some(list) = json(&["networkctl", "--json=short", "list"]) else {
        body.append(&ui::note(
            "networkctl isn't answering, so there's nothing to show.",
        ));
        return;
    };
    let links: Vec<&Value> = list["Interfaces"]
        .as_array()
        .map(|all| all.iter().filter(|link| link["Name"] != "lo").collect())
        .unwrap_or_default();
    if links.is_empty() {
        body.append(&ui::note("No network devices found."));
    }
    for link in links {
        let name = link["Name"].as_str().unwrap_or("");
        let detail = json(&["networkctl", "--json=short", "status", name]).unwrap_or(Value::Null);
        body.append(&ui::section(
            &heading(link),
            None,
            &link_rows(link, &detail),
        ));
    }
    body.append(&ui::section("DNS", None, &dns_rows(body, status)));
}

fn heading(link: &Value) -> String {
    let kind = match link["Type"].as_str() {
        Some("ether") => "Wired",
        Some("wlan") => "Wi-Fi",
        Some(other) => other,
        None => "Link",
    };
    format!("{kind} · {}", link["Name"].as_str().unwrap_or(""))
}

fn link_rows(link: &Value, detail: &Value) -> gtk::Box {
    let group = ui::group();
    let state = match link["OperationalState"].as_str().unwrap_or("") {
        "routable" | "enslaved" => "Connected",
        "degraded" => "Connected, limited",
        "no-carrier" => "Cable unplugged",
        "off" | "dormant" => "Not connected",
        other if !other.is_empty() => other,
        _ => "Unknown",
    };
    let state = match detail["SSID"].as_str() {
        Some(ssid) if state.starts_with("Connected") => format!("{state} to {ssid}"),
        _ => state.to_owned(),
    };
    let end = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    end.append(&value(&state));
    if link["Type"] == "wlan" {
        let open = ui::button("Wi-Fi settings…", |button| {
            let _ = button.activate_action("win.show-pane", Some(&"wifi".to_variant()));
        });
        end.append(&open);
    }
    group.append(&ui::row("Status", None, &end));
    if let Some(address) = first_ipv4(detail) {
        group.append(&ui::row("IP address", None, &value(&address.0)));
        if let Some(router) = address.1 {
            group.append(&ui::row("Router", None, &value(&router)));
        }
    }
    let dns: Vec<&str> = detail["DNS"]
        .as_array()
        .map(|servers| {
            servers
                .iter()
                .filter_map(|server| server["AddressString"].as_str())
                .collect()
        })
        .unwrap_or_default();
    if !dns.is_empty() {
        group.append(&ui::row(
            "DNS from this link",
            None,
            &value(&dns.join(", ")),
        ));
    }
    if let Some(mac) = detail["HardwareAddress"].as_array() {
        let mac: Vec<String> = mac
            .iter()
            .filter_map(Value::as_u64)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if !mac.is_empty() {
            group.append(&ui::row("Hardware address", None, &value(&mac.join(":"))));
        }
    }
    let model = [detail["Vendor"].as_str(), detail["Model"].as_str()]
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    if !model.is_empty() {
        group.append(&ui::row(
            "Device",
            Some(detail["Driver"].as_str().unwrap_or("")),
            &value(&model),
        ));
    }
    group
}

/// The first IPv4 address with its prefix, and who handed it out.
fn first_ipv4(detail: &Value) -> Option<(String, Option<String>)> {
    let addresses = detail["Addresses"].as_array()?;
    let address = addresses.iter().find(|address| address["Family"] == 2)?;
    let text = format!(
        "{}/{}",
        address["AddressString"].as_str()?,
        address["PrefixLength"].as_u64().unwrap_or(0)
    );
    Some((
        text,
        address["ConfigProviderString"].as_str().map(str::to_owned),
    ))
}

/// The DNS settings in effect: every file in `resolved.conf.d` in order, later files winning, as systemd reads them.
pub fn resolved_config() -> BTreeMap<String, String> {
    let mut files: Vec<std::path::PathBuf> = vec!["/etc/systemd/resolved.conf".into()];
    let mut dropins: Vec<std::path::PathBuf> = std::fs::read_dir("/etc/systemd/resolved.conf.d")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "conf")
        })
        .collect();
    dropins.sort();
    files.extend(dropins);
    let mut values = BTreeMap::new();
    for file in files {
        for line in std::fs::read_to_string(file).unwrap_or_default().lines() {
            if let Some((key, value)) = line.split_once('=')
                && !line.trim_start().starts_with(['#', ';'])
            {
                values.insert(key.trim().to_owned(), value.trim().to_owned());
            }
        }
    }
    values
}

/// What the settings drop-in says about DNS: "default" (it says nothing), "network", a preset's id, or "custom".
pub(super) fn dns_mode() -> (String, String) {
    let ours = std::fs::read_to_string("/etc/systemd/resolved.conf.d/zz-autark-settings.conf")
        .unwrap_or_default();
    let ours: BTreeMap<String, String> = ours
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    match ours.get("DNS") {
        None => ("default".to_owned(), String::new()),
        Some(servers) if servers.is_empty() => ("network".to_owned(), String::new()),
        Some(servers) => {
            let preset = PRESETS
                .iter()
                .find(|(_, _, list)| list.join(" ") == *servers)
                .map(|(id, _, _)| (*id).to_owned());
            (
                preset.unwrap_or_else(|| "custom".to_owned()),
                servers.clone(),
            )
        }
    }
}

fn dns_rows(body: &gtk::Box, status: &gtk::Label) -> gtk::Box {
    let group = ui::group();
    let (mode, servers) = dns_mode();
    let config = resolved_config();
    let tls = config
        .get("DNSOverTLS")
        .map(String::as_str)
        .unwrap_or("no")
        .to_owned();

    let mut options: Vec<(&str, &str)> = vec![
        ("default", "Autark's choice (Quad9)"),
        ("network", "From the network"),
    ];
    options.extend(PRESETS.iter().map(|(id, name, _)| (*id, *name)));
    options.push(("custom", "My own servers"));
    let servers_dropdown = ui::choice(&options, &mode, {
        let (body, status, tls) = (body.clone(), status.clone(), tls.clone());
        move |choice| {
            let preset = PRESETS.iter().find(|(id, _, _)| *id == choice);
            let mut args: Vec<&str> = vec!["resolved-dns"];
            match (choice, preset) {
                ("default", _) => args.push("default"),
                ("network", _) => args.push("network"),
                (_, Some((_, _, list))) => {
                    args.push("custom");
                    args.extend(list.iter());
                }
                _ => {
                    // "My own servers" waits for addresses typed in the box below.
                    return;
                }
            }
            if choice == "network" && tls == "yes" {
                status.set_label("Required encryption needs servers with a name, which the network's don't have. Choose “When the server can” first.");
                status.set_visible(true);
                return;
            }
            let (body, status_for_after) = (body.clone(), status.clone());
            privileged::apply(
                &body.clone(),
                "change the DNS servers",
                &args,
                None,
                &status,
                move |_| fill(&body, &status_for_after),
            );
        }
    });
    group.append(&ui::row(
        "DNS servers",
        Some("Who answers when this laptop looks up a name"),
        &servers_dropdown,
    ));

    let own = ui::field(&servers, 38, {
        let (body, status, tls) = (body.clone(), status.clone(), tls.clone());
        move |text| {
            let words: Vec<String> = text
                .split([' ', ','])
                .filter(|word| !word.is_empty())
                .map(str::to_owned)
                .collect();
            let fine = !words.is_empty()
                && words.len() <= 6
                && words.iter().all(|word| {
                    word.split('#')
                        .next()
                        .is_some_and(|address| address.parse::<std::net::IpAddr>().is_ok())
                });
            if !fine {
                return false;
            }
            if tls == "yes" && words.iter().any(|word| !word.contains('#')) {
                status.set_label("Required encryption needs each server written as address#name, like 9.9.9.9#dns.quad9.net.");
                status.set_visible(true);
                return false;
            }
            let mut args: Vec<&str> = vec!["resolved-dns", "custom"];
            args.extend(words.iter().map(String::as_str));
            let (body, status_for_after) = (body.clone(), status.clone());
            privileged::apply(
                &body.clone(),
                "change the DNS servers",
                &args,
                None,
                &status,
                move |_| fill(&body, &status_for_after),
            );
            true
        }
    });
    own.set_placeholder_text(Some("9.9.9.9 149.112.112.112"));
    own.set_sensitive(mode == "custom" || mode == "default");
    group.append(&ui::row(
        "Your own servers",
        Some("Addresses with spaces between; add #name for encryption. Press Enter to apply."),
        &own,
    ));

    let tls_dropdown = ui::choice(&TLS, &tls, {
        let (body, status, mode) = (body.clone(), status.clone(), mode.clone());
        move |choice| {
            if choice == "yes" && mode == "network" {
                status.set_label("Required encryption needs servers with a name; the network's DNS doesn't have one. Pick Quad9, Cloudflare or your own first.");
                status.set_visible(true);
                return;
            }
            let (body, status_for_after) = (body.clone(), status.clone());
            privileged::apply(
                &body.clone(),
                "change whether DNS is encrypted",
                &["resolved-tls", choice],
                None,
                &status,
                move |_| fill(&body, &status_for_after),
            );
        }
    });
    group.append(&ui::row(
        "Encrypted DNS",
        Some("DNS over TLS: lookups can't be read or changed on the way"),
        &tls_dropdown,
    ));

    let servers: Vec<String> = json(&["resolvectl", "--json=short", "status"])
        .as_ref()
        .and_then(|all| all.as_array())
        .and_then(|all| all.first())
        .and_then(|global| global["servers"].as_array())
        .map(|all| {
            all.iter()
                .filter_map(|server| server["addressString"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if !servers.is_empty() {
        group.append(&ui::row("In use now", None, &value(&servers.join("\n"))));
    }
    group
}

fn value(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("value");
    label.set_xalign(1.0);
    label.set_selectable(true);
    label.set_wrap(true);
    label.set_justify(gtk::Justification::Right);
    label
}

fn text(command: &[&str]) -> String {
    Command::new(command[0])
        .args(&command[1..])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default()
}

fn json(command: &[&str]) -> Option<Value> {
    serde_json::from_str(&text(command)).ok()
}

// ---- App access and the private Wi-Fi address: the lists and the mapping, with no D-Bus in them ----

/// What the owner can say an app may do on the network, in the words the pane shows. `Ask` is an app with no answer yet:
/// the firewall asks about it the first time it connects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Ask,
    Allow,
    LocalOnly,
    TailnetOnly,
    Block,
}

impl Access {
    /// The four answers an owner can give, in the order the drop-down shows them.
    pub const CHOICES: [Access; 4] = [
        Access::Allow,
        Access::LocalOnly,
        Access::TailnetOnly,
        Access::Block,
    ];

    /// The word the policy files use (`allow`, `lan`, `tailnet`, `block`). `Ask` has none: it is no line at all.
    pub fn policy(self) -> Option<&'static str> {
        match self {
            Access::Ask => None,
            Access::Allow => Some("allow"),
            Access::LocalOnly => Some("lan"),
            Access::TailnetOnly => Some("tailnet"),
            Access::Block => Some("block"),
        }
    }

    pub fn from_policy(word: &str) -> Option<Self> {
        Self::CHOICES
            .into_iter()
            .find(|access| access.policy() == Some(word))
    }

    pub fn label(self) -> &'static str {
        match self {
            Access::Ask => "Asks first",
            Access::Allow => "Allow",
            Access::LocalOnly => "Local network only",
            Access::TailnetOnly => "Tailnet only",
            Access::Block => "Block",
        }
    }
}

/// An installed app: its desktop id without `.desktop` (what the firewall keys on) and the name to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    pub id: String,
    pub name: String,
    pub access: Access,
    /// A policy line for an app that isn't installed (any more).
    pub installed: bool,
}

/// What the policy files in `/etc/autark/net.d` say, as `autark-netpolicy` reads them: `(file name, text)` in name
/// order, a later file winning over an earlier one, a file that doesn't parse ignored whole and a line that isn't one of
/// the four words ignored alone.
pub fn merge_policies(files: &[(String, String)]) -> BTreeMap<String, Access> {
    let mut merged = BTreeMap::new();
    for (name, text) in files {
        if !name.ends_with(".toml") {
            continue;
        }
        let Ok(table) = text.parse::<toml::Table>() else {
            continue;
        };
        let Some(apps) = table.get("apps").and_then(toml::Value::as_table) else {
            continue;
        };
        for (app, value) in apps {
            if let Some(access) = value.as_str().and_then(Access::from_policy) {
                merged.insert(app.clone(), access);
            }
        }
    }
    merged
}

/// Installed apps by name, then policy lines for apps that aren't installed, by id.
pub fn app_rows(apps: &[App], policies: &BTreeMap<String, Access>) -> Vec<AppRow> {
    let mut rows: Vec<AppRow> = apps
        .iter()
        .map(|app| AppRow {
            id: app.id.clone(),
            name: app.name.clone(),
            access: policies.get(&app.id).copied().unwrap_or(Access::Ask),
            installed: true,
        })
        .collect();
    rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.id.clone()));
    let gone = policies
        .iter()
        .filter(|(id, _)| !apps.iter().any(|app| &app.id == *id))
        .map(|(id, access)| AppRow {
            id: id.clone(),
            name: id.clone(),
            access: *access,
            installed: false,
        });
    rows.extend(gone);
    rows
}

/// Where the owner's answers go. They are read from the files in `/etc/autark/net.d`, which anyone may read, and changed
/// by `autark-netpolicy` (the root daemon), which asks polkit for an administrator's password: Settings never writes them.
pub trait AppAccess {
    /// Every `*.toml` of the policy directory as `(name, text)`, sorted by name.
    fn files(&self) -> Vec<(String, String)>;
    /// Saves `access` for `app`, or says why it could not be.
    fn set(&self, app: &str, access: Access, done: Done);
}

/// What `NetPolicy1.SetPolicy(s app, s policy)` is called with for an answer, or why there is no such call.
pub fn set_call(app: &str, access: Access) -> Result<(String, &'static str), String> {
    match access.policy() {
        Some(word) => Ok((app.to_owned(), word)),
        None => Err("An app can't be put back to asking from here.".to_owned()),
    }
}

#[zbus::proxy(
    interface = "org.autark.NetPolicy1",
    default_service = "org.autark.NetPolicy1",
    default_path = "/org/autark/NetPolicy1"
)]
trait NetPolicy {
    fn set_policy(&self, app: &str, policy: &str) -> zbus::Result<()>;
}

/// The policy directory, read as the user (it's world-readable, root-owned); answers go to the daemon.
pub struct PolicyDir(pub std::path::PathBuf);

pub const NET_D: &str = "/etc/autark/net.d";
impl AppAccess for PolicyDir {
    fn files(&self) -> Vec<(String, String)> {
        let mut files: Vec<(String, String)> = std::fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                name.ends_with(".toml").then_some(())?;
                Some((name, std::fs::read_to_string(entry.path()).ok()?))
            })
            .collect();
        files.sort();
        files
    }

    fn set(&self, app: &str, access: Access, done: Done) {
        let (app, word) = match set_call(app, access) {
            Ok(call) => call,
            Err(why) => return done(Err(why)),
        };
        glib::spawn_future_local(async move {
            let result = async {
                let connection = bus::system().await?;
                NetPolicyProxy::new(&connection)
                    .await?
                    .set_policy(&app, word)
                    .await
            }
            .await;
            done(result.map_err(|error| bus::message(error, "autark-netpolicy")));
        });
    }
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

/// The apps that have a launcher entry.
fn installed_apps() -> Vec<App> {
    gtk::gio::AppInfo::all()
        .iter()
        .filter(|app| app.should_show())
        .filter_map(|app| {
            let id = app.id()?;
            Some(App {
                id: id.strip_suffix(".desktop").unwrap_or(&id).to_owned(),
                name: app.name().to_string(),
            })
        })
        .collect()
}

/// Fills `body` with a drop-down for each app. A change that the daemon refuses (a password not given, an owner's own
/// file that wins) shows why and draws the list again with what is really saved.
fn app_access_section(body: &gtk::Box, store: Rc<dyn AppAccess>, status: &gtk::Label) {
    ui::clear(body);
    let group = ui::group();
    let policies = merge_policies(&store.files());
    let rows = app_rows(&installed_apps(), &policies);
    if rows.is_empty() {
        group.append(&ui::note("No apps found."));
    }
    for row in rows {
        let mut options: Vec<(&str, &str)> = Vec::new();
        if row.access == Access::Ask {
            options.push(("ask", Access::Ask.label()));
        }
        options.extend(
            Access::CHOICES
                .iter()
                .map(|access| (access.policy().unwrap_or(""), access.label())),
        );
        let current = row.access.policy().unwrap_or("ask");
        let dropdown = ui::choice(&options, current, {
            let (body, store, status, id) =
                (body.clone(), store.clone(), status.clone(), row.id.clone());
            move |choice| {
                let Some(access) = Access::from_policy(choice) else {
                    return;
                };
                let (body, status) = (body.clone(), status.clone());
                let again = store.clone();
                store.set(
                    &id,
                    access,
                    Box::new(move |result| match result {
                        Ok(()) => status.set_visible(false),
                        Err(why) => {
                            status.set_label(&why);
                            status.set_visible(true);
                            glib::idle_add_local_once(move || {
                                app_access_section(&body, again, &status)
                            });
                        }
                    }),
                );
            }
        });
        let note = (!row.installed).then_some("Not installed");
        group.append(&ui::row(&row.name, note, &dropdown));
    }
    body.append(&group);
}

/// Fills `body` with a switch for each known Wi-Fi network once iwd has been asked who they are.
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
        let known = match known {
            Ok(known) => known,
            Err(error) => {
                body.append(&ui::note(&bus::message(error, iwd::DAEMON)));
                return;
            }
        };
        if known.is_empty() {
            body.append(&ui::note("No saved Wi-Fi networks."));
            return;
        }
        let again = {
            let (body, backend, status) = (body.clone(), backend.clone(), status.clone());
            move || private_address_section(&body, backend.clone(), &status)
        };
        let rows = network_rows(&known, backend.as_ref());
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
            read.set_margin_bottom(10);
            body.append(&read);
        }
        let group = ui::group();
        for row in rows {
            let (on, note) = match &row.switch {
                Switch::On => (true, None),
                Switch::Off => (false, None),
                Switch::Unread => (false, Some("Not read yet: iwd's files are root's.")),
                Switch::Disabled(why) => (false, Some(why.as_str())),
            };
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
            group.append(&ui::row(&row.ssid, note, &switch));
        }
        body.append(&group);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: &str) -> (String, String) {
        (name.to_owned(), text.to_owned())
    }

    #[test]
    fn the_four_answers_map_to_the_policy_words_and_back() {
        let words = ["allow", "lan", "tailnet", "block"];
        for (access, word) in Access::CHOICES.iter().zip(words) {
            assert_eq!(access.policy(), Some(word));
            assert_eq!(Access::from_policy(word), Some(*access));
        }
        assert_eq!(Access::Ask.policy(), None);
        assert_eq!(Access::from_policy("ask"), None);
        assert_eq!(Access::from_policy("Allow"), None);
    }

    #[test]
    fn the_drop_down_says_local_network_only_and_tailnet_only() {
        let labels: Vec<&str> = Access::CHOICES.iter().map(|a| a.label()).collect();
        assert_eq!(
            labels,
            ["Allow", "Local network only", "Tailnet only", "Block"]
        );
    }

    #[test]
    fn a_later_file_wins_and_the_asked_file_is_read_first() {
        let policies = merge_policies(&[
            file(
                "00-asked.toml",
                "[apps]\nfirefox = \"block\"\nkate = \"lan\"\n",
            ),
            file("10-owner.toml", "[apps]\nfirefox = \"allow\"\n"),
        ]);
        assert_eq!(policies["firefox"], Access::Allow);
        assert_eq!(policies["kate"], Access::LocalOnly);
    }

    #[test]
    fn a_broken_file_or_line_is_ignored_like_the_firewall_does() {
        let policies = merge_policies(&[
            file("00-asked.toml", "[apps]\nfirefox = \"block\"\n"),
            file("10-broken.toml", "[apps\nfirefox = \"allow\"\n"),
            file(
                "20-lines.toml",
                "[apps]\nkate = \"sometimes\"\n\"org.gnome.Calculator\" = \"tailnet\"\nbad = 3\n",
            ),
            file("30-notes.txt", "[apps]\nfirefox = \"lan\"\n"),
        ]);
        assert_eq!(policies["firefox"], Access::Block);
        assert!(!policies.contains_key("kate"));
        assert!(!policies.contains_key("bad"));
        assert_eq!(policies["org.gnome.Calculator"], Access::TailnetOnly);
    }

    #[test]
    fn an_app_with_no_line_is_asked_and_rows_sort_by_name() {
        let apps = [
            App {
                id: "org.gnome.Calculator".into(),
                name: "calculator".into(),
            },
            App {
                id: "firefox".into(),
                name: "Firefox".into(),
            },
            App {
                id: "kate".into(),
                name: "Kate".into(),
            },
        ];
        let policies = merge_policies(&[file(
            "10.toml",
            "[apps]\nfirefox = \"lan\"\ngone = \"block\"\n",
        )]);
        let rows = app_rows(&apps, &policies);
        let seen: Vec<(&str, Access, bool)> = rows
            .iter()
            .map(|r| (r.id.as_str(), r.access, r.installed))
            .collect();
        assert_eq!(
            seen,
            [
                ("org.gnome.Calculator", Access::Ask, true),
                ("firefox", Access::LocalOnly, true),
                ("kate", Access::Ask, true),
                ("gone", Access::Block, false),
            ]
        );
    }

    #[test]
    fn an_answer_is_sent_to_the_daemon_as_the_app_and_the_policy_word() {
        assert_eq!(
            set_call("org.gnome.Calculator", Access::LocalOnly),
            Ok(("org.gnome.Calculator".to_owned(), "lan"))
        );
        assert_eq!(set_call("firefox", Access::Block).unwrap().1, "block");
        assert_eq!(
            set_call("firefox", Access::TailnetOnly).unwrap().1,
            "tailnet"
        );
        assert_eq!(set_call("firefox", Access::Allow).unwrap().1, "allow");
    }

    #[test]
    fn an_app_cannot_be_put_back_to_asking() {
        assert!(set_call("firefox", Access::Ask).is_err());
        let seen = Rc::new(RefCell::new(None));
        let store = PolicyDir("/nonexistent".into());
        let sink = seen.clone();
        store.set(
            "firefox",
            Access::Ask,
            Box::new(move |result| *sink.borrow_mut() = Some(result)),
        );
        assert!(seen.borrow().as_ref().unwrap().is_err());
        assert!(store.files().is_empty());
    }

    #[test]
    fn the_policy_directory_is_read_in_name_order() {
        let dir = std::env::temp_dir().join(format!("autark-net-d-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("10-owner.toml"), "[apps]\nb = \"allow\"\n").unwrap();
        std::fs::write(dir.join("00-asked.toml"), "[apps]\na = \"block\"\n").unwrap();
        std::fs::write(dir.join("README"), "x").unwrap();
        let files = PolicyDir(dir.clone()).files();
        std::fs::remove_dir_all(&dir).unwrap();
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["00-asked.toml", "10-owner.toml"]);
    }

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
}
