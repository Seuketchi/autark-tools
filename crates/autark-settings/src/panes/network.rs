//! Network: what systemd-networkd and systemd-resolved say about each link and the DNS in use, read with
//! `networkctl` and `resolvectl`. Wi-Fi is joined on its own pane. Changing addresses or DNS means writing root's files in
//! `/etc/systemd`, so this pane shows them and doesn't pretend to edit them. Airplane mode is here too, through
//! `autark-airplane`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;

use crate::{bus, iwd, privileged, ui};
use autark_airplane as airplane;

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
    if let Ok(air) = airplane::Airplane::system()
        && let Some(row) = airplane_section(Arc::new(air), &status)
    {
        column.append(&row);
    }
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

/// A link's state in words.
fn status_word<'a>(kind: Option<&str>, operational: &'a str) -> &'a str {
    match operational {
        "routable" | "enslaved" => "Connected",
        "degraded" => "Connected, limited",
        // Only a wired port has a cable: Wi-Fi that hasn't joined a network has no carrier either.
        "no-carrier" if kind == Some("ether") => "Cable unplugged",
        "no-carrier" => "Not connected",
        "off" | "dormant" => "Not connected",
        other if !other.is_empty() => other,
        _ => "Unknown",
    }
}

/// The gateway of the link's IPv4 default route, which needn't be whoever handed out the address (the DHCP server).
pub(super) fn router(detail: &Value) -> Option<String> {
    detail["Routes"]
        .as_array()?
        .iter()
        .filter(|route| {
            route["Family"] == 2
                && route["DestinationPrefixLength"] == 0
                // The main table: a VPN's own tables are not where this link sends by default.
                && route["Table"].as_u64().is_none_or(|table| table == 254)
        })
        .find_map(|route| {
            let bytes: Vec<u8> = route["Gateway"]
                .as_array()?
                .iter()
                .filter_map(|byte| u8::try_from(byte.as_u64()?).ok())
                .collect();
            Some(std::net::Ipv4Addr::from(<[u8; 4]>::try_from(bytes).ok()?).to_string())
        })
}

fn link_rows(link: &Value, detail: &Value) -> gtk::Box {
    let group = ui::group();
    let state = status_word(
        link["Type"].as_str(),
        link["OperationalState"].as_str().unwrap_or(""),
    );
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
        group.append(&ui::row("IP address", None, &value(&address)));
    }
    if let Some(router) = router(detail) {
        group.append(&ui::row("Router", None, &value(&router)));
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

/// The first IPv4 address with its prefix.
pub(super) fn first_ipv4(detail: &Value) -> Option<String> {
    let addresses = detail["Addresses"].as_array()?;
    let address = addresses.iter().find(|address| address["Family"] == 2)?;
    Some(format!(
        "{}/{}",
        address["AddressString"].as_str()?,
        address["PrefixLength"].as_u64().unwrap_or(0)
    ))
}

const RESOLVED_DIR: &str = "/etc/systemd/resolved.conf.d";
/// Settings' own drop-in: today's name, which sorts after the blocker's, then the name it had before.
const OURS: [&str; 2] = ["zzz-autark-settings.conf", "zz-autark-settings.conf"];
/// The system's drop-in that sends every lookup to the local unbound, which blocks ads and trackers.
const BLOCKER: &str = "zz-autark-unbound.conf";
const UNBOUND_CONF: &str = "/etc/unbound/unbound.conf";
/// Keys whose value is a list: a non-empty line adds to it, an empty one clears it.
const LIST_KEYS: [&str; 3] = ["DNS", "FallbackDNS", "Domains"];

/// The DNS settings in effect: every file in `resolved.conf.d` in order, later files winning, as systemd reads them.
pub fn resolved_config() -> BTreeMap<String, String> {
    let mut files: Vec<std::path::PathBuf> = vec!["/etc/systemd/resolved.conf".into()];
    let mut dropins: Vec<std::path::PathBuf> = std::fs::read_dir(RESOLVED_DIR)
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
    let texts: Vec<String> = files
        .iter()
        .map(|file| std::fs::read_to_string(file).unwrap_or_default())
        .collect();
    merge(&texts)
}

/// Files read in order, as resolved does: a later value wins, except that a list key's lines add up and an empty line
/// clears what came before.
pub fn merge(texts: &[String]) -> BTreeMap<String, String> {
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for text in texts {
        for line in text.lines() {
            if line.trim_start().starts_with(['#', ';']) {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            match values.get_mut(key) {
                Some(list) if LIST_KEYS.contains(&key) && !value.is_empty() && !list.is_empty() => {
                    list.push(' ');
                    list.push_str(value);
                }
                _ => {
                    values.insert(key.to_owned(), value.to_owned());
                }
            }
        }
    }
    values
}

/// What the settings drop-in says about DNS: "default" (it says nothing), "network", a preset's id, or "custom".
pub(super) fn dns_mode() -> (String, String) {
    let ours = OURS
        .iter()
        .find_map(|name| std::fs::read_to_string(format!("{RESOLVED_DIR}/{name}")).ok())
        .unwrap_or_default();
    mode_of(&ours)
}

fn mode_of(ours: &str) -> (String, String) {
    let ours: BTreeMap<String, String> = ours
        .lines()
        .filter(|line| !line.trim_start().starts_with(['#', ';']))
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

/// The address of a server as resolved's files write it: `9.9.9.9#name`, `127.0.0.1:5335`, `[::1]:53` or `::1`.
fn server_address(server: &str) -> Option<std::net::IpAddr> {
    let server = server.split('#').next()?;
    let server = server.split('%').next()?;
    server.parse::<std::net::IpAddr>().ok().or_else(|| {
        server
            .parse::<std::net::SocketAddr>()
            .ok()
            .map(|socket| socket.ip())
    })
}

/// The global servers the files in effect list.
fn configured(config: &BTreeMap<String, String>) -> Vec<std::net::IpAddr> {
    config
        .get("DNS")
        .map(|list| list.split_whitespace().filter_map(server_address).collect())
        .unwrap_or_default()
}

/// Every lookup goes to a server on this laptop itself: Autark's blocker, or something like it.
fn local_only(config: &BTreeMap<String, String>) -> bool {
    let servers = configured(config);
    !servers.is_empty() && servers.iter().all(std::net::IpAddr::is_loopback)
}

/// unbound's file sends what it forwards over TLS.
fn unbound_encrypts(text: &str) -> bool {
    text.lines().map(str::trim).any(|line| {
        matches!(
            line.split_once(':'),
            Some((key, value)) if key.trim() == "forward-tls-upstream" && value.trim() == "yes"
        )
    })
}

/// Whether lookups are encrypted when resolved's own switch doesn't decide it: resolved asks a server on this laptop,
/// and that server (unbound) does the encrypting, or doesn't. None when resolved's switch is the one that counts.
pub(super) fn local_encryption(
    config: &BTreeMap<String, String>,
    unbound: &str,
) -> Option<&'static str> {
    local_only(config).then(|| {
        if unbound_encrypts(unbound) {
            "On: Autark's blocker sends them to Quad9 over TLS"
        } else {
            "Off: the DNS server on this laptop sends them as they are"
        }
    })
}

/// The global servers resolved asks now, and those the links have, from `resolvectl --json=short status`.
fn servers_in_use(status: &Value) -> (Vec<std::net::IpAddr>, Vec<std::net::IpAddr>) {
    let addresses = |scope: &Value| -> Vec<std::net::IpAddr> {
        scope["servers"]
            .as_array()
            .map(|all| {
                all.iter()
                    .filter_map(|server| server["addressString"].as_str())
                    .filter_map(|address| address.parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    };
    let (mut global, mut links) = (Vec::new(), Vec::new());
    for scope in status.as_array().into_iter().flatten() {
        if scope.get("ifname").is_some() {
            links.extend(addresses(scope));
        } else {
            global.extend(addresses(scope));
        }
    }
    (global, links)
}

/// After a change: what's wrong with what resolved really uses, if anything.
fn mismatch(
    config: &BTreeMap<String, String>,
    mode: &str,
    global: &[std::net::IpAddr],
    links: &[std::net::IpAddr],
) -> Option<String> {
    let list = |all: &[std::net::IpAddr]| {
        all.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    if mode == "network" {
        return (links.is_empty() && global.is_empty()).then(|| {
            "Saved, but the network hasn't given any DNS servers yet. If names don't look up in a moment, pick another choice.".to_owned()
        });
    }
    let mut wanted = configured(config);
    let mut used = global.to_vec();
    wanted.sort();
    wanted.dedup();
    used.sort();
    used.dedup();
    if wanted == used {
        return None;
    }
    Some(if used.is_empty() {
        format!(
            "Saved, but resolved isn't asking any server, not even {}.",
            list(&wanted)
        )
    } else {
        format!(
            "Saved, but resolved still asks {} and not {}.",
            list(&used),
            list(&wanted)
        )
    })
}

/// What the DNS rows show, read once per fill.
struct DnsState {
    mode: String,
    servers: String,
    config: BTreeMap<String, String>,
    /// The blocker's drop-in is installed, so Autark's choice is the blocker.
    blocker: bool,
    unbound: String,
    status: Option<Value>,
}

fn read_dns() -> DnsState {
    let (mode, servers) = dns_mode();
    DnsState {
        mode,
        servers,
        config: resolved_config(),
        blocker: std::path::Path::new(RESOLVED_DIR).join(BLOCKER).exists(),
        unbound: std::fs::read_to_string(UNBOUND_CONF).unwrap_or_default(),
        status: json(&["resolvectl", "--json=short", "status"]),
    }
}

/// Shows the pane again, and says so if resolved isn't using what was just chosen.
fn refill(body: &gtk::Box, status: &gtk::Label) {
    fill(body, status);
    let state = read_dns();
    let (global, links) = state
        .status
        .as_ref()
        .map(servers_in_use)
        .unwrap_or_default();
    if let Some(problem) = mismatch(&state.config, &state.mode, &global, &links) {
        status.set_label(&problem);
        status.set_visible(true);
    }
}

fn dns_rows(body: &gtk::Box, status: &gtk::Label) -> gtk::Box {
    dns_rows_for(body, status, &read_dns())
}

fn dns_rows_for(body: &gtk::Box, status: &gtk::Label, state: &DnsState) -> gtk::Box {
    let group = ui::group();
    let (mode, servers) = (state.mode.clone(), state.servers.clone());
    let config = &state.config;
    let tls = config
        .get("DNSOverTLS")
        .map(String::as_str)
        .unwrap_or("no")
        .to_owned();

    let own_slot = ui::Slot::default();
    let own = ui::field(&servers, 38, {
        let (body, status, tls, slot, servers) = (
            body.clone(),
            status.clone(),
            tls.clone(),
            own_slot.clone(),
            servers.clone(),
        );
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
            let (body, status_for_after, slot, servers) =
                (body.clone(), status.clone(), slot.clone(), servers.clone());
            privileged::apply_or(
                &body.clone(),
                "change the DNS servers",
                &args,
                None,
                &status,
                move |_| refill(&body, &status_for_after),
                move || slot.put_back(|own: &gtk::Entry| own.set_text(&servers)),
            );
            true
        }
    });
    own_slot.set(&own);
    own.set_widget_name("dns-own");
    own.set_placeholder_text(Some("9.9.9.9 149.112.112.112"));
    own.set_sensitive(mode == "custom" || mode == "default");

    let mut options: Vec<(&str, &str)> = vec![
        (
            "default",
            if state.blocker {
                "Autark (blocks ads and trackers)"
            } else {
                "Autark's choice (Quad9)"
            },
        ),
        ("network", "From the network"),
    ];
    options.extend(PRESETS.iter().map(|(id, name, _)| (*id, *name)));
    options.push(("custom", "My own servers"));
    let servers_slot = ui::Slot::default();
    let servers_dropdown = ui::choice(&options, &mode, {
        let (body, status, tls, own, slot) = (
            body.clone(),
            status.clone(),
            tls.clone(),
            own.clone(),
            servers_slot.clone(),
        );
        let owned: Vec<(String, String)> = options
            .iter()
            .map(|(value, label)| (value.to_string(), label.to_string()))
            .collect();
        let mode = mode.clone();
        move |choice| {
            let (slot_back, owned_back, mode_back) = (slot.clone(), owned.clone(), mode.clone());
            let put_back = move || {
                let options: Vec<(&str, &str)> = owned_back
                    .iter()
                    .map(|(value, label)| (value.as_str(), label.as_str()))
                    .collect();
                slot_back.put_back_choice(&options, &mode_back, &mode_back);
            };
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
                    // "My own servers" waits for addresses typed in the box below, so the box opens.
                    own.set_sensitive(true);
                    own.grab_focus();
                    return;
                }
            }
            if choice == "network" && tls == "yes" {
                status.set_label("Required encryption needs servers with a name, which the network's don't have. Choose “When the server can” first.");
                status.set_visible(true);
                put_back();
                return;
            }
            let (body, status_for_after) = (body.clone(), status.clone());
            privileged::apply_or(
                &body.clone(),
                "change the DNS servers",
                &args,
                None,
                &status,
                move |_| refill(&body, &status_for_after),
                put_back,
            );
        }
    });
    servers_slot.set(&servers_dropdown);
    servers_dropdown.set_widget_name("dns-servers");
    group.append(&ui::row(
        "DNS servers",
        Some("Who answers when this laptop looks up a name"),
        &servers_dropdown,
    ));
    group.append(&ui::row(
        "Your own servers",
        Some("Addresses with spaces between; add #name for encryption. Press Enter to apply."),
        &own,
    ));

    if let Some(text) = local_encryption(config, &state.unbound) {
        group.append(&ui::row(
            "Encrypted DNS",
            Some("Lookups can't be read or changed on the way"),
            &value(text),
        ));
    } else {
        let tls_slot = ui::Slot::default();
        let tls_dropdown = ui::choice(&TLS, &tls, {
            let (body, status, mode, slot, tls) = (
                body.clone(),
                status.clone(),
                mode.clone(),
                tls_slot.clone(),
                tls.clone(),
            );
            move |choice| {
                let (slot, tls) = (slot.clone(), tls.clone());
                let put_back = move || slot.put_back_choice(&TLS, &tls, &tls);
                if choice == "yes" && mode == "network" {
                    status.set_label("Required encryption needs servers with a name; the network's DNS doesn't have one. Pick Quad9, Cloudflare or your own first.");
                    status.set_visible(true);
                    put_back();
                    return;
                }
                let (body, status_for_after) = (body.clone(), status.clone());
                privileged::apply_or(
                    &body.clone(),
                    "change whether DNS is encrypted",
                    &["resolved-tls", choice],
                    None,
                    &status,
                    move |_| refill(&body, &status_for_after),
                    put_back,
                );
            }
        });
        tls_slot.set(&tls_dropdown);
        group.append(&ui::row(
            "Encrypted DNS",
            Some("DNS over TLS: lookups can't be read or changed on the way"),
            &tls_dropdown,
        ));
    }

    let in_use: Vec<String> = state
        .status
        .as_ref()
        .and_then(|all| all.as_array())
        .and_then(|all| all.first())
        .and_then(|global| global["servers"].as_array())
        .map(|all| {
            all.iter()
                .filter_map(|server| {
                    let address = server["addressString"].as_str()?;
                    Some(match server["port"].as_u64() {
                        Some(port) if port != 53 && port != 853 => {
                            format!("{address} (port {port})")
                        }
                        _ => address.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if !in_use.is_empty() {
        group.append(&ui::row("In use now", None, &value(&in_use.join("\n"))));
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

pub(super) fn json(command: &[&str]) -> Option<Value> {
    serde_json::from_str(&text(command)).ok()
}

// ---- Airplane mode: the radios, through autark-airplane, which guards against cutting off a session from afar ----

#[derive(Debug)]
struct AirplaneRow {
    on: bool,
    keep: bool,
    stop: bool,
    note: String,
}

/// The row for this state. `on_anyway` names the radios that are on although airplane mode is.
fn airplane_row(status: &airplane::Status, on_anyway: &[String]) -> AirplaneRow {
    let lead = match on_anyway {
        [] => "On.".to_owned(),
        radios => format!("On, but still switched on: {}.", radios.join(", ")),
    };
    let note = match (status.on, status.trial_left) {
        (false, _) if !status.pending.is_empty() => {
            format!(
                "Off. Waiting to switch back on: {}.",
                status.pending.join(", ")
            )
        }
        (false, _) => "Switches off every radio: Wi-Fi, Bluetooth and mobile broadband.".to_owned(),
        // The time is up: the timer is switching them back, and there is nothing left to keep.
        (true, Some(0)) => "The radios are coming back.".to_owned(),
        (true, Some(left)) => {
            format!("{lead} The radios come back in {left} s unless you keep it.")
        }
        (true, None) => format!("{lead} Turning it off brings back the radios that were on."),
    };
    AirplaneRow {
        on: status.on,
        keep: status.trial_left.is_some_and(|left| left > 0),
        stop: !status.pending.is_empty(),
        note,
    }
}

/// The airplane row's parts. The widgets are held weakly, as their own handlers hold this.
#[derive(Clone)]
struct AirplaneView {
    air: Arc<airplane::Airplane>,
    /// While a thread of its own is switching radios.
    busy: Rc<Cell<bool>>,
    note: glib::WeakRef<gtk::Label>,
    keep: glib::WeakRef<gtk::Button>,
    stop: glib::WeakRef<gtk::Button>,
    switch: ui::Slot<gtk::Switch>,
    status: gtk::Label,
}

impl AirplaneView {
    /// Shows the state as it is now: the bar, the command line and the timer change it too.
    fn show(&self) {
        // Half way through a change there is nothing settled to show; `run` shows when it is over.
        if self.busy.get() {
            return;
        }
        let (Some(note), Some(keep), Some(stop)) = (
            self.note.upgrade(),
            self.keep.upgrade(),
            self.stop.upgrade(),
        ) else {
            return;
        };
        match self.air.status() {
            Ok(mut status) => {
                let on_anyway: Vec<String> = self
                    .air
                    .radios()
                    .unwrap_or_default()
                    .iter()
                    .filter(|radio| !radio.soft_blocked && !radio.hard_blocked)
                    .map(|radio| format!("{} ({})", radio.label(), radio.name))
                    .collect();
                status.pending = status
                    .pending
                    .iter()
                    .map(|name| self.air.waiting_label(name))
                    .collect();
                let row = airplane_row(&status, &on_anyway);
                note.set_label(&row.note);
                keep.set_visible(row.keep);
                stop.set_visible(row.stop);
                self.switch.put_back(|switch| switch.set_active(row.on));
            }
            Err(error) => note.set_label(&error.sentence()),
        }
    }

    /// Runs `work` on a thread of its own: it starts systemd's programs, and can wait for the lock that the timer's
    /// revert holds. Nothing here can be clicked until `then` has its result.
    fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&airplane::Airplane) -> T + Send + 'static,
        then: impl FnOnce(&Self, T) + 'static,
    ) {
        self.set_busy(true);
        let (view, air) = (self.clone(), self.air.clone());
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || work(&air)).await;
            view.set_busy(false);
            match result {
                Ok(result) => then(&view, result),
                Err(_) => view.done(Some(
                    "Airplane mode stopped half way. Run: autark-airplane status".to_owned(),
                )),
            }
        });
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.switch.put_back(|switch| switch.set_sensitive(!busy));
        for button in [&self.keep, &self.stop] {
            if let Some(button) = button.upgrade() {
                button.set_sensitive(!busy);
            }
        }
    }

    /// After a change: the pane's error line says what went wrong, or goes.
    fn done(&self, problem: Option<String>) {
        if let Some(problem) = &problem {
            self.status.set_label(problem);
        }
        self.status.set_visible(problem.is_some());
        self.show();
    }

    fn ask(&self) {
        let Some(anchor) = self.note.upgrade() else {
            return;
        };
        let why = self.air.remote();
        let question = airplane::question(&self.air.drops(), &why);
        let confirmed = !why.is_empty();
        let view = self.clone();
        privileged::confirm(
            &anchor,
            "Turn on airplane mode?",
            &question,
            "Turn on",
            move || {
                view.run(
                    move |air| air.on(confirmed),
                    |view, result| match result {
                        // Someone connected while the question was up: ask again, with that in it.
                        Err(airplane::Error::Remote(_)) => view.ask(),
                        result => view.done(result.err().map(|error| error.sentence())),
                    },
                );
            },
        );
    }

    fn turn_off(&self) {
        self.run(airplane::Airplane::off, |view, result| {
            view.done(match result {
                // Radios that are not there are said by the row, as waited for.
                Ok(_) | Err(airplane::Error::NotOn) => None,
                Err(error) => Some(error.sentence()),
            });
        });
    }

    fn keep_on(&self) {
        self.run(airplane::Airplane::keep, |view, result| {
            view.done(result.err().map(|error| error.sentence()))
        });
    }

    /// Gives up on every radio that is waited for.
    fn stop_waiting(&self) {
        self.run(airplane::Airplane::stop_waiting, |view, result| {
            view.done(result.err().map(|error| error.sentence()))
        });
    }

    /// Ends a trial whose timer can't fire any more, and retries what is waited for.
    fn recover(&self) {
        self.run(airplane::Airplane::recover, |view, result| match result {
            // The row says which radios are waited for. And the error line may be saying something else of the pane's.
            Ok(_) | Err(airplane::Error::Missing(_)) => view.show(),
            Err(error) => view.done(Some(error.sentence())),
        });
    }
}

/// The airplane mode row. None when there is no radio to switch.
fn airplane_section(air: Arc<airplane::Airplane>, status: &gtk::Label) -> Option<gtk::Box> {
    let quiet = |now: airplane::Status| !now.on && now.pending.is_empty();
    if air.radios().is_ok_and(|radios| radios.is_empty()) && air.status().is_ok_and(quiet) {
        return None;
    }

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 20);
    ui::mark_row(&row);
    let text = ui::row_label("Airplane mode", None);
    let note = ui::note("");
    text.append(&note);
    row.append(&text);
    // As `ui::button` makes them; they are wired up below, once what they show through exists.
    let button = |label: &str| {
        let button = gtk::Button::with_label(label);
        button.add_css_class("small");
        button.set_valign(gtk::Align::Center);
        ui::describe(&button, "Airplane mode");
        row.append(&button);
        button
    };
    let (keep, stop) = (button("Keep on"), button("Stop waiting"));
    let view = AirplaneView {
        air,
        busy: Rc::default(),
        note: note.downgrade(),
        keep: keep.downgrade(),
        stop: stop.downgrade(),
        switch: ui::Slot::default(),
        status: status.clone(),
    };
    keep.connect_clicked({
        let view = view.clone();
        move |_| view.keep_on()
    });
    stop.connect_clicked({
        let view = view.clone();
        move |_| view.stop_waiting()
    });
    // It flips only once confirmed, when `show` moves it.
    let switch = ui::switch(false, {
        let view = view.clone();
        move |on| {
            if on {
                view.ask();
                return false;
            }
            view.turn_off();
            true
        }
    });
    ui::name(&switch, "Airplane mode");
    view.switch.set(&switch);
    row.append(&switch);
    // The row is up at once, with the state as saved; what `recover` changes follows.
    view.show();
    view.recover();

    // Counts the trial down, and follows changes made elsewhere while the pane is up.
    let shown = row.downgrade();
    glib::timeout_add_seconds_local(1, move || {
        let Some(row) = shown.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if row.is_mapped() {
            view.show();
        }
        glib::ControlFlow::Continue
    });

    let group = ui::group();
    group.append(&row);
    Some(group)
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
    app_access_list(body, Rc::new(installed_apps()), store, status);
}

fn app_access_list(
    body: &gtk::Box,
    apps: Rc<Vec<App>>,
    store: Rc<dyn AppAccess>,
    status: &gtk::Label,
) {
    ui::clear(body);
    let group = ui::group();
    let policies = merge_policies(&store.files());
    let rows = app_rows(&apps, &policies);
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
            let (body, apps, store, status, id) = (
                body.clone(),
                apps.clone(),
                store.clone(),
                status.clone(),
                row.id.clone(),
            );
            move |choice| {
                let Some(access) = Access::from_policy(choice) else {
                    return;
                };
                let (body, status) = (body.clone(), status.clone());
                let (apps, again) = (apps.clone(), store.clone());
                // Once answered, "Asks first" can't be chosen again, so it stops being offered.
                let first_answer = row.access == Access::Ask;
                store.set(
                    &id,
                    access,
                    Box::new(move |result| {
                        status.set_visible(result.is_err());
                        if let Err(why) = &result {
                            status.set_label(why);
                        }
                        if result.is_err() || first_answer {
                            glib::idle_add_local_once(move || {
                                ui::rebuild_keeping_focus(&[&body], || {
                                    app_access_list(&body, apps, again, &status)
                                });
                            });
                        }
                    }),
                );
            }
        });
        dropdown.set_widget_name(&format!("net:app:{}", row.id));
        ui::name(&dropdown, &format!("Network access for {}", row.name));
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
            ui::name(&switch, &format!("New random address for {}", row.ssid));
            group.append(&ui::row(&row.ssid, note, &switch));
        }
        body.append(&group);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCKER_FILE: &str =
        "[Resolve]\nDNS=\nDNS=127.0.0.1:5335\nDNSOverTLS=no\nFallbackDNS=\nDomains=~.\n";
    const AUTARK_DNS: &str = "[Resolve]\nDNS=9.9.9.9#dns.quad9.net 149.112.112.112#dns.quad9.net\nDNSOverTLS=yes\nFallbackDNS=\n";
    const UNBOUND: &str = "server:\n    verbosity: 1\nforward-zone:\n    name: \".\"\n    forward-tls-upstream: yes\n    forward-addr: 9.9.9.9@853#dns.quad9.net\n";

    #[test]
    fn the_blocker_is_seen_as_encrypting_not_as_off() {
        // S1: on this laptop the files in effect say DNSOverTLS=no, yet unbound sends everything to Quad9 over TLS.
        let config = merge(&[AUTARK_DNS.to_owned(), BLOCKER_FILE.to_owned()]);
        assert_eq!(config["DNS"], "127.0.0.1:5335");
        assert_eq!(config["DNSOverTLS"], "no");
        let shown = local_encryption(&config, UNBOUND).expect("the blocker decides");
        assert!(shown.starts_with("On"), "{shown}");
        assert!(
            local_encryption(&config, "forward-tls-upstream: no\n")
                .unwrap()
                .starts_with("Off")
        );
        assert!(
            local_encryption(&config, "# forward-tls-upstream: yes\n")
                .unwrap()
                .starts_with("Off")
        );
        // Servers picked in Settings, in a file sorting after the blocker's, take over and resolved's switch counts.
        let ours = "[Resolve]\nDNS=\nDNS=1.1.1.1#cloudflare-dns.com\nDNSOverTLS=yes\n".to_owned();
        let config = merge(&[AUTARK_DNS.to_owned(), BLOCKER_FILE.to_owned(), ours]);
        assert_eq!(config["DNS"], "1.1.1.1#cloudflare-dns.com");
        assert_eq!(config["DNSOverTLS"], "yes");
        assert_eq!(local_encryption(&config, UNBOUND), None);
    }

    #[test]
    fn dns_lines_add_up_unless_cleared() {
        let config = merge(&[
            "DNS=1.1.1.1\n".to_owned(),
            "DNS=8.8.8.8\n# DNS=9.9.9.9\n".to_owned(),
        ]);
        assert_eq!(config["DNS"], "1.1.1.1 8.8.8.8");
        let config = merge(&["DNS=1.1.1.1\n".to_owned(), "DNS=\n".to_owned()]);
        assert_eq!(config["DNS"], "");
        // Other keys: the last one wins.
        let config = merge(&["DNSOverTLS=yes\n".to_owned(), "DNSOverTLS=no\n".to_owned()]);
        assert_eq!(config["DNSOverTLS"], "no");
    }

    #[test]
    fn the_settings_file_is_read_for_the_mode() {
        assert_eq!(mode_of("").0, "default");
        assert_eq!(
            mode_of("[Resolve]\nDNS=\nDNSOverTLS=opportunistic\n").0,
            "network"
        );
        let cloudflare =
            "[Resolve]\nDNS=\nDNS=1.1.1.1#cloudflare-dns.com 1.0.0.1#cloudflare-dns.com\n";
        assert_eq!(mode_of(cloudflare).0, "cloudflare");
        assert_eq!(mode_of("[Resolve]\nDNS=\nDNS=10.0.0.1\n").0, "custom");
        // The new name sorts after the blocker's, so it wins; the old one didn't.
        assert!(OURS[0] > BLOCKER && OURS[1] < BLOCKER);
    }

    #[test]
    fn a_change_that_resolved_did_not_take_is_said() {
        let status: Value = serde_json::from_str(
            r#"[{"servers":[{"addressString":"127.0.0.1","port":5335}]},{"ifname":"wlan0"},{"ifname":"tailscale0","servers":[{"addressString":"100.100.100.100","port":53}]}]"#,
        )
        .unwrap();
        let (global, links) = servers_in_use(&status);
        assert_eq!(global, ["127.0.0.1".parse::<std::net::IpAddr>().unwrap()]);
        assert_eq!(links.len(), 1);
        let blocker = merge(&[BLOCKER_FILE.to_owned()]);
        assert_eq!(mismatch(&blocker, "default", &global, &links), None);
        // Cloudflare picked, but the blocker's file still won: that's the S1 bug, and it's said.
        let cloudflare = merge(&["DNS=1.1.1.1#cloudflare-dns.com\n".to_owned()]);
        let said = mismatch(&cloudflare, "cloudflare", &global, &links).unwrap();
        assert!(
            said.contains("127.0.0.1") && said.contains("1.1.1.1"),
            "{said}"
        );
        assert!(
            mismatch(&cloudflare, "cloudflare", &[], &[])
                .unwrap()
                .contains("isn't asking")
        );
        assert!(mismatch(&merge(&[]), "network", &[], &[]).is_some());
        assert_eq!(mismatch(&merge(&[]), "network", &[], &links), None);
    }

    fn named(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if root.widget_name() == name {
            return Some(root.clone());
        }
        std::iter::successors(root.first_child(), |child| child.next_sibling())
            .find_map(|child| named(&child, name))
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn my_own_servers_opens_the_box_from_a_preset() {
        // S12: on Quad9, picking "My own servers" left the box greyed out.
        gtk::init().expect("a display");
        let state = DnsState {
            mode: "quad9".to_owned(),
            servers: PRESETS[0].2.join(" "),
            config: merge(&[]),
            blocker: true,
            unbound: UNBOUND.to_owned(),
            status: None,
        };
        let (body, status) = (
            gtk::Box::new(gtk::Orientation::Vertical, 0),
            gtk::Label::new(None),
        );
        // A widget starts visible; the pane's error line starts hidden.
        status.set_visible(false);
        let rows = dns_rows_for(&body, &status, &state);
        let own = named(rows.upcast_ref(), "dns-own").expect("the box");
        let choice = named(rows.upcast_ref(), "dns-servers")
            .and_downcast::<gtk::DropDown>()
            .expect("the choice");
        assert!(!own.is_sensitive());
        choice.set_selected(choice.model().unwrap().n_items() - 1);
        assert!(own.is_sensitive());
        assert!(!status.is_visible(), "nothing was applied");
    }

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

    #[test]
    fn only_a_wired_link_has_a_cable_to_unplug() {
        assert_eq!(status_word(Some("wlan"), "no-carrier"), "Not connected");
        assert_eq!(status_word(Some("ether"), "no-carrier"), "Cable unplugged");
        assert_eq!(status_word(Some("wwan"), "no-carrier"), "Not connected");
    }

    #[test]
    fn the_router_is_the_gateway_not_the_dhcp_server() {
        let detail: Value = serde_json::from_str(
            r#"{"Addresses":[{"Family":2,"AddressString":"192.168.1.20","PrefixLength":24,"ConfigProviderString":"192.168.1.2"}],
                "Routes":[{"Family":2,"Destination":[192,168,1,0],"DestinationPrefixLength":24},
                          {"Family":10,"DestinationPrefixLength":0,"Gateway":[254,128,0,0,0,0,0,0,0,0,0,0,0,0,0,1]},
                          {"Family":2,"Destination":[0,0,0,0],"DestinationPrefixLength":0,"Gateway":[192,168,1,1]}]}"#,
        )
        .unwrap();
        assert_eq!(router(&detail).as_deref(), Some("192.168.1.1"));
        // No default route: no router to name, whoever gave the address.
        let detail: Value = serde_json::from_str(
            r#"{"Addresses":[{"Family":2,"AddressString":"10.0.0.5","PrefixLength":24,"ConfigProviderString":"10.0.0.2"}]}"#,
        )
        .unwrap();
        assert_eq!(router(&detail), None);
    }

    /// Answers that stay in memory.
    struct Answers(RefCell<Vec<(String, Access)>>);

    impl AppAccess for Answers {
        fn files(&self) -> Vec<(String, String)> {
            let lines: String = self
                .0
                .borrow()
                .iter()
                .map(|(app, access)| format!("\"{app}\" = \"{}\"\n", access.policy().unwrap()))
                .collect();
            vec![("00.toml".to_owned(), format!("[apps]\n{lines}"))]
        }

        fn set(&self, app: &str, access: Access, done: Done) {
            self.0.borrow_mut().push((app.to_owned(), access));
            done(Ok(()));
        }
    }

    fn dropdown(root: &gtk::Widget) -> Option<gtk::DropDown> {
        root.clone().downcast().ok().or_else(|| {
            std::iter::successors(root.first_child(), |child| child.next_sibling())
                .find_map(|child| dropdown(&child))
        })
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn an_answered_app_is_no_longer_offered_asks_first() {
        gtk::init().expect("a display");
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let apps = Rc::new(vec![App {
            id: "kate".into(),
            name: "Kate".into(),
        }]);
        let store = Rc::new(Answers(RefCell::default()));
        app_access_list(&body, apps, store.clone(), &gtk::Label::new(None));
        let choices = |body: &gtk::Box| {
            dropdown(body.upcast_ref())
                .expect("a drop-down")
                .model()
                .unwrap()
                .n_items()
        };
        assert_eq!(choices(&body), 5);
        dropdown(body.upcast_ref()).unwrap().set_selected(1);
        while gtk::glib::MainContext::default().iteration(false) {}
        assert_eq!(*store.0.borrow(), [("kate".to_owned(), Access::Allow)]);
        assert_eq!(choices(&body), 4, "what would be ignored is not offered");
        assert_eq!(dropdown(body.upcast_ref()).unwrap().selected(), 0);
    }

    #[test]
    fn the_airplane_row_says_what_state_it_is_in() {
        let row = |on, trial_left| {
            airplane_row(
                &airplane::Status {
                    on,
                    trial_left,
                    pending: Vec::new(),
                },
                &[],
            )
        };
        let off = row(false, None);
        assert!(
            !off.on && !off.keep && off.note.contains("Bluetooth"),
            "{off:?}"
        );
        let trial = row(true, Some(95));
        assert!(
            trial.on && trial.keep && trial.note.contains("in 95 s"),
            "{trial:?}"
        );
        let kept = row(true, None);
        assert!(kept.on && !kept.keep, "{kept:?}");
        let pending = vec!["Wi-Fi (phy0)".into()];
        let waiting = airplane_row(
            &airplane::Status {
                on: false,
                trial_left: None,
                pending,
            },
            &[],
        );
        assert!(
            !waiting.on && !waiting.keep && waiting.note.contains("switch back on: Wi-Fi (phy0)"),
            "{waiting:?}"
        );
        // The time is up and the revert is on its way: there is nothing left to keep.
        let due = row(true, Some(0));
        assert!(
            due.on && !due.keep && due.note == "The radios are coming back.",
            "{due:?}"
        );
    }

    #[test]
    fn the_airplane_row_owns_up_to_a_radio_that_is_on() {
        let status = |trial_left| airplane::Status {
            on: true,
            trial_left,
            pending: Vec::new(),
        };
        let on = vec!["Wi-Fi (phy9)".to_owned()];
        let kept = airplane_row(&status(None), &on);
        assert!(
            kept.note
                .starts_with("On, but still switched on: Wi-Fi (phy9)."),
            "{kept:?}"
        );
        let trial = airplane_row(&status(Some(95)), &on);
        assert!(
            trial.note.contains("Wi-Fi (phy9)") && trial.note.contains("in 95 s"),
            "{trial:?}"
        );
    }

    /// A fake laptop with Wi-Fi on and Bluetooth off: nothing here reaches a radio or systemd.
    fn fake_laptop(root: &std::path::Path, ssh: bool) -> Arc<airplane::Airplane> {
        let put = |path: &str, content: &str| {
            let full = root.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, content).unwrap();
        };
        for (index, kind, name, soft) in [(0, "bluetooth", "hci9", "1"), (1, "wlan", "phy9", "0")] {
            for (file, content) in [
                ("type", kind),
                ("name", name),
                ("soft", soft),
                ("hard", "0"),
            ] {
                put(&format!("sys/class/rfkill/rfkill{index}/{file}"), content);
            }
        }
        put("proc/net/tcp", "header\n");
        put("proc/uptime", "1000.00 1.00\n");
        put("dev/rfkill", "");
        Arc::new(airplane::Airplane {
            sys: root.join("sys"),
            proc: root.join("proc"),
            device: Box::new(airplane::FakeRfkill {
                device: root.join("dev/rfkill"),
                sys: root.join("sys"),
            }),
            state: root.join("state"),
            ssh,
            timer: Box::new(airplane::FileTimer(root.join("timer"))),
        })
    }

    fn found<W: IsA<gtk::Widget>>(root: &gtk::Widget) -> Option<W> {
        root.clone().downcast::<W>().ok().or_else(|| {
            std::iter::successors(root.first_child(), |child| child.next_sibling())
                .find_map(|child| found(&child))
        })
    }

    fn settle() {
        while gtk::glib::MainContext::default().iteration(false) {}
    }

    /// Runs the main loop until `done`: what switches radios works on a thread of its own.
    fn wait_for(done: impl Fn() -> bool) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !done() {
            assert!(std::time::Instant::now() < end, "it never happened");
            settle();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        settle();
    }

    /// The button under `root` that shows `label`.
    fn button(root: &gtk::Widget, label: &str) -> gtk::Button {
        fn find(widget: gtk::Widget, label: &str) -> Option<gtk::Button> {
            widget
                .clone()
                .downcast::<gtk::Button>()
                .ok()
                .filter(|button| button.label().as_deref() == Some(label))
                .or_else(|| {
                    std::iter::successors(widget.first_child(), |child| child.next_sibling())
                        .find_map(|child| find(child, label))
                })
        }
        find(root.clone(), label).unwrap_or_else(|| panic!("no button says {label}"))
    }

    /// A laptop whose revert takes until the test lets it go, as systemd may.
    struct SlowTimer(std::sync::Mutex<std::sync::mpsc::Receiver<()>>);

    impl airplane::Timer for SlowTimer {
        fn arm(&self, _: &str, _: u64) -> std::io::Result<()> {
            let _ = self
                .0
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(3));
            Ok(())
        }

        fn disarm(&self, _: &str) {}
    }

    /// A laptop the revert isn't set up on.
    struct NotSetUp;

    impl airplane::Timer for NotSetUp {
        fn arm(&self, _: &str, _: u64) -> std::io::Result<()> {
            Err(std::io::Error::other(
                "Run: systemctl --user enable autark-airplane.service",
            ))
        }

        fn disarm(&self, _: &str) {}
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn airplane_mode_that_cannot_be_reverted_says_what_to_run() {
        gtk::init().expect("a display");
        let dir = tempfile::tempdir().unwrap();
        let mut air = fake_laptop(dir.path(), false);
        Arc::get_mut(&mut air).unwrap().timer = Box::new(NotSetUp);
        let status = gtk::Label::new(None);
        status.set_visible(false);
        let section = airplane_section(air, &status).expect("there are radios");
        let switch: gtk::Switch = found(section.upcast_ref()).expect("a switch");
        wait_for(|| switch.is_sensitive());
        switch.set_active(true);
        settle();
        let (_, ok, _) = privileged::take_question().expect("a question");
        ok.emit_clicked();
        wait_for(|| status.is_visible() && switch.is_sensitive());
        assert!(
            status.label().contains("systemctl --user enable"),
            "{}",
            status.label()
        );
        // It ends with the command to copy, with nothing after it.
        assert!(status.label().starts_with("Couldn't"), "{}", status.label());
        assert!(
            status.label().ends_with("enable autark-airplane.service"),
            "{}",
            status.label()
        );
        assert!(!switch.is_active());
        assert_eq!(
            std::fs::read(dir.path().join("dev/rfkill")).unwrap().len(),
            0
        );
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn airplane_mode_asks_first_and_can_be_kept() {
        gtk::init().expect("a display");
        let dir = tempfile::tempdir().unwrap();
        let air = fake_laptop(dir.path(), true);
        let status = gtk::Label::new(None);
        status.set_visible(false);
        let section = airplane_section(air.clone(), &status).expect("there are radios");
        let switch: gtk::Switch = found(section.upcast_ref()).expect("a switch");
        let keep: gtk::Button = found(section.upcast_ref()).expect("the keep button");
        let written = || std::fs::read(dir.path().join("dev/rfkill")).unwrap().len();
        wait_for(|| switch.is_sensitive());
        assert!(!switch.is_active() && !keep.get_visible());

        // Asked first, with what drops and why it matters; Cancel changes nothing.
        switch.set_active(true);
        settle();
        let (title, _, cancel) = privileged::take_question().expect("a question");
        assert!(title.contains("airplane mode"), "{title}");
        assert!(!switch.is_active(), "not on until confirmed");
        cancel.emit_clicked();
        assert_eq!(written(), 0);
        assert!(!dir.path().join("timer").exists());

        switch.set_active(true);
        settle();
        let (_, ok, _) = privileged::take_question().expect("a question");
        ok.emit_clicked();
        wait_for(|| switch.is_sensitive() && keep.get_visible());
        assert!(!status.is_visible(), "{}", status.label());
        assert_eq!(written(), 16, "both radios blocked");
        assert!(switch.is_active() && keep.get_visible());
        assert_eq!(
            air.status().unwrap().trial_left,
            Some(airplane::TRIAL_SECONDS)
        );
        assert!(privileged::take_question().is_none());

        keep.emit_clicked();
        wait_for(|| keep.is_sensitive() && !keep.get_visible());
        assert!(switch.is_active());
        assert_eq!(air.status().unwrap().trial_left, None);

        switch.set_active(false);
        wait_for(|| switch.is_sensitive() && !air.status().unwrap().on);
        assert!(!switch.is_active());
        assert!(!air.status().unwrap().on);
        assert!(
            privileged::take_question().is_none(),
            "turning it off asks nothing"
        );
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn airplane_mode_does_not_hold_the_main_loop() {
        gtk::init().expect("a display");
        let dir = tempfile::tempdir().unwrap();
        let (release, held) = std::sync::mpsc::channel();
        let mut air = fake_laptop(dir.path(), false);
        Arc::get_mut(&mut air).unwrap().timer = Box::new(SlowTimer(std::sync::Mutex::new(held)));
        let status = gtk::Label::new(None);
        status.set_visible(false);
        let section = airplane_section(air, &status).expect("there are radios");
        let switch: gtk::Switch = found(section.upcast_ref()).expect("a switch");
        let keep = button(section.upcast_ref(), "Keep on");
        wait_for(|| switch.is_sensitive());
        switch.set_active(true);
        settle();
        let (_, ok, _) = privileged::take_question().expect("a question");
        ok.emit_clicked();
        settle();
        assert!(
            !switch.is_sensitive() && !keep.is_sensitive(),
            "no second go while this one runs"
        );
        release.send(()).unwrap();
        wait_for(|| switch.is_sensitive() && keep.is_sensitive());
        assert!(switch.is_active() && keep.get_visible());
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn airplane_mode_names_what_it_waits_for_and_what_is_on() {
        gtk::init().expect("a display");
        let dir = tempfile::tempdir().unwrap();
        let air = fake_laptop(dir.path(), false);
        let status = gtk::Label::new(None);
        status.set_visible(false);
        let shows = |root: &gtk::Box, text: &str| {
            fn labels(widget: gtk::Widget, out: &mut String) {
                if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                    *out += &label.label();
                }
                let mut child = widget.first_child();
                while let Some(it) = child {
                    child = it.next_sibling();
                    labels(it, out);
                }
            }
            let mut out = String::new();
            labels(root.clone().upcast(), &mut out);
            out.contains(text)
        };

        air.on(false).unwrap();
        air.keep().unwrap();
        std::fs::write(dir.path().join("sys/class/rfkill/rfkill1/soft"), "0").unwrap();
        let section = airplane_section(air.clone(), &status).expect("there are radios");
        assert!(shows(&section, "still switched on: Wi-Fi (phy9)"));
        assert!(!button(section.upcast_ref(), "Stop waiting").get_visible());

        // Wi-Fi is gone when airplane mode ends: the row says it is waited for, and says it once.
        let switch: gtk::Switch = found(section.upcast_ref()).expect("a switch");
        wait_for(|| switch.is_sensitive() && switch.is_active());
        std::fs::remove_dir_all(dir.path().join("sys/class/rfkill/rfkill1")).unwrap();
        switch.set_active(false);
        wait_for(|| switch.is_sensitive() && !air.status().unwrap().on);
        assert!(shows(&section, "switch back on: Wi-Fi (phy9)"));
        assert!(!status.is_visible(), "{}", status.label());
        let section = airplane_section(air.clone(), &status).expect("one is waited for");
        let stop = button(section.upcast_ref(), "Stop waiting");
        wait_for(|| stop.is_sensitive());
        assert!(shows(&section, "switch back on: Wi-Fi (phy9)"));
        // The row says it already: the pane's error line does not repeat it.
        assert!(!status.is_visible(), "{}", status.label());
        assert!(stop.get_visible());
        stop.emit_clicked();
        wait_for(|| stop.is_sensitive() && !stop.get_visible());
        assert!(air.status().unwrap().pending.is_empty());
    }
}
