//! Network: the way out of this laptop drawn on a picture, airplane mode (through `autark-airplane`), and a door to each
//! part of the network. What is drawn is read from systemd-networkd with `networkctl`. This file also reads what
//! systemd-resolved is set to, for the DNS servers page and Privacy.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;

use autark_common::theme;
use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;

use super::{app_access, dns, vpn};
use crate::ui::chain::{self, Chain, Leg, Node};
use crate::ui::live;
use crate::{icon, privileged, ui};
use autark_airplane as airplane;

pub(super) const PRESETS: [(&str, &str, &[&str]); 4] = [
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
/// The design's signs for the doors and the airplane picture, on 24 units.
const WIFI: &str =
    "M2.5 9a14 14 0 0 1 19 0M5.5 12.5a10 10 0 0 1 13 0M8.8 16a5.5 5.5 0 0 1 6.4 0M12 19.5h.01";
const PORT: &str = "M4 4h16v13H4zM8 8v3M12 8v3M16 8v3M12 17v4M8 21h8";
const LOCK: &str = "M6 11L18 11L18 21L6 21ZM8.5 11L8.5 8A3.5 3.5 0 0 1 15.5 8L15.5 11";
const PLANE: &str = "M10.5 4.5a1.5 1.5 0 0 1 3 0V10l7.5 4.5v2l-7.5-2V19l2 1.5V22l-3.5-1l-3.5 1v-1.5l2-1.5v-4.5l-7.5 2v-2L10.5 10z";

/// What the airplane row says it does.
const RADIOS: &str = "Switches off every radio: Wi-Fi, Bluetooth and mobile broadband.";

/// What the page shows of the network, read in one go so that it redraws only when something changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Seen {
    /// Whether networkctl answered.
    answered: bool,
    way: vpn::Way,
    /// The way out answers only partly.
    limited: bool,
    /// What the Wi-Fi and the wired door say; none without the device.
    wifi: Option<String>,
    wired: Option<String>,
    vpn: bool,
    dns: String,
    decided: usize,
}

/// What `networkctl list` and what `networkctl status` says of each link tell the page.
fn seen(name: String, list: Option<&Value>, status: &dyn Fn(&str) -> Option<Value>) -> Seen {
    let Some(list) = list else {
        return Seen {
            way: vpn::Way {
                name,
                ..vpn::Way::default()
            },
            ..Seen::default()
        };
    };
    let links: Vec<&Value> = list["Interfaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|link| link["Name"] != "lo")
        .collect();
    let named = |link: &Value| link["Name"].as_str().unwrap_or("").to_owned();
    let details: HashMap<String, Value> = links
        .iter()
        .filter_map(|link| Some((named(link), status(&named(link))?)))
        .collect();
    let state = |link: &Value| link["OperationalState"].as_str().unwrap_or("").to_owned();
    let detail = |link: &Value| details.get(&named(link));

    let mut way = vpn::way_out(name, Some(list), |link| details.get(link).cloned());
    // The link the way goes by; without a way out, one that answers only partly.
    let main = links
        .iter()
        .find(|link| detail(link).is_some_and(|detail| router(detail).is_some()))
        .or_else(|| links.iter().find(|link| state(link) == "degraded"));
    let limited = main.is_some_and(|link| state(link) == "degraded");
    if let Some(link) = main {
        if detail(link)
            .and_then(|detail| detail["SSID"].as_str())
            .is_none()
        {
            way.router = Some(if is_port(link) { "Wired" } else { "Router" }.to_owned());
        } else if way.router.is_none() {
            way.router = detail(link).and_then(|detail| detail["SSID"].as_str().map(str::to_owned));
        }
        if way.address.is_none() {
            way.address = detail(link)
                .and_then(first_ipv4)
                .and_then(|address| address.split('/').next().map(str::to_owned));
        }
    }

    let wifi = links
        .iter()
        .find(|link| link["Type"] == "wlan")
        .map(|link| {
            if state(link) == "off" {
                return "Off".to_owned();
            }
            let word = status_word(Some("wlan"), &state(link)).to_owned();
            match detail(link).and_then(|detail| detail["SSID"].as_str()) {
                Some(ssid) if word.starts_with("Connected") => {
                    word.replacen("Connected", &format!("Connected to {ssid}"), 1)
                }
                _ => word,
            }
        });
    let wired = links
        .iter()
        .find(|link| is_port(link))
        .map(|link| status_word(Some("ether"), &state(link)).to_owned());
    let tunnel = links.iter().any(|link| {
        (link["Type"] == "wireguard" || named(link).starts_with("tun")) && state(link) != "off"
    });
    Seen {
        answered: true,
        way,
        limited,
        wifi,
        wired,
        vpn: tunnel,
        ..Seen::default()
    }
}

fn read_seen() -> Seen {
    let list = json(&["networkctl", "--json=short", "list"]);
    let mut seen = seen(glib::host_name().into(), list.as_ref(), &|link| {
        json(&["networkctl", "--json=short", "status", link])
    });
    seen.dns = dns::chosen().to_owned();
    seen.decided = app_access::decided();
    seen
}

/// This laptop, its router and the internet, as far as the way goes.
fn path_of(seen: &Seen) -> Chain {
    let node = |name: &str, said: Option<String>, glyph, filled| Node {
        name: name.to_owned(),
        said,
        glyph,
        filled,
    };
    let way = &seen.way;
    let internet = node("Internet", None, chain::GLOBE, false);
    let Some(router) = &way.router else {
        let laptop = node(
            &way.name,
            Some("Not connected".to_owned()),
            chain::LAPTOP,
            true,
        );
        return Chain {
            nodes: vec![laptop, internet],
            legs: vec![Leg::Unreached],
        };
    };
    let (said, leg) = if seen.limited {
        (Some("Connected, limited".to_owned()), Leg::Unreached)
    } else {
        (way.gateway.clone(), Leg::Plain)
    };
    Chain {
        nodes: vec![
            node(&way.name, way.address.clone(), chain::LAPTOP, true),
            node(router, said, chain::ROUTER, false),
            internet,
        ],
        legs: vec![Leg::Plain, leg],
    }
}

/// The path picture, and under it what is wrong with it, with a way to look again.
fn draw_way(body: &gtk::Box, seen: &Seen, again: impl Fn() + 'static) {
    ui::clear(body);
    if seen.answered {
        let picture = chain::Picture::new();
        picture.show(path_of(seen));
        if seen.limited {
            picture.frame.add_overlay(&unreached_mark());
        }
        body.append(&picture.frame);
    }
    let (title, what) = if !seen.answered {
        (
            "networkctl isn’t answering",
            "There is nothing to show of the network until it does.",
        )
    } else if seen.limited {
        (
            "Connected, limited",
            "Check the router’s own cable or lights, then look again.",
        )
    } else {
        return;
    };
    let refresh = ui::button("Refresh", move |_| again());
    refresh.add_css_class("suggested");
    body.append(&ui::notice(title, Some(what), Some(&refresh)));
}

/// The red cross on the leg that isn't reached, between the router and the internet.
fn unreached_mark() -> gtk::DrawingArea {
    let mark = gtk::DrawingArea::builder()
        .content_width(26)
        .content_height(26)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .margin_start(422)
        .margin_top(59)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&mark);
    mark.set_draw_func(|_, cr, _, _| {
        let look = theme::look();
        live::disc(cr, 13.0, 13.0, 13.0, &look.palette.danger);
        live::source(cr, &look.palette.knob);
        cr.set_line_width(2.0);
        for (from, to) in [((9.0, 9.0), (17.0, 17.0)), ((17.0, 9.0), (9.0, 17.0))] {
            cr.move_to(from.0, from.1);
            cr.line_to(to.0, to.1);
        }
        let _ = cr.stroke();
    });
    mark
}

/// What the Wi-Fi row opens: the link's details, which lead on to the Wi-Fi page; that page itself without a link.
fn wifi_page(seen: &Seen) -> &'static str {
    if seen.wifi.is_some() {
        "wifi-details"
    } else {
        "wifi"
    }
}

/// A door to each part of the network, with what it is set to.
fn doors(seen: &Seen) -> gtk::Box {
    let group = ui::group();
    let door = |tile: gtk::DrawingArea, label: &str, said: Option<&str>, to: &'static str| {
        let door = ui::door(&tile, label, said, move |door| {
            let _ = door.activate_action("win.show-pane", Some(&to.to_variant()));
        });
        group.append(&door);
        door
    };
    let answered = |said: &'static str| seen.answered.then_some(said);
    door(
        ui::tile(32, |palette| &palette.sys_blue, WIFI),
        "Wi-Fi",
        seen.wifi.as_deref(),
        wifi_page(seen),
    );
    door(
        ui::tile(32, |palette| &palette.sys_blue, PORT),
        "Wired",
        seen.wired.as_deref().or(answered("No wired port")),
        "wired",
    );
    door(
        ui::tile(32, |palette| &palette.sys_blue, chain::SHIELD),
        "VPN",
        answered(if seen.vpn { "On" } else { "Off" }),
        "vpn",
    );
    door(
        ui::tile(32, |palette| &palette.sys_indigo, dns::SERVER),
        "DNS servers",
        Some(&seen.dns),
        "dns",
    );
    let apps = door(
        ui::tile(32, |palette| &palette.sys_green, chain::GLOBE),
        "App access",
        Some(&format!("{} decided", seen.decided)),
        "app-access",
    );
    // The door says whose page it opens.
    if let Some(words) = apps
        .child()
        .and_then(|line| line.first_child())
        .and_then(|tile| tile.next_sibling())
        .and_downcast::<gtk::Box>()
    {
        words.append(&ui::note("In Lock & Privacy"));
    }
    door(
        ui::tile(32, |palette| &palette.sys_gray, LOCK),
        "Private Wi-Fi address",
        None,
        "private-address",
    );
    group
}

/// The parts of the page that follow the network.
struct View {
    way: gtk::Box,
    doors: gtk::Box,
    seen: RefCell<Option<Seen>>,
}

impl View {
    /// Draws what was read, if it isn't what is drawn already.
    fn show(self: &Rc<Self>, seen: Seen) {
        if self.seen.borrow().as_ref() == Some(&seen) {
            return;
        }
        ui::rebuild_keeping_focus(&[&self.way, &self.doors], || {
            let view = Rc::downgrade(self);
            draw_way(&self.way, &seen, move || {
                if let Some(view) = view.upgrade() {
                    view.seen.take();
                    view.show(read_seen());
                }
            });
            ui::clear(&self.doors);
            self.doors.append(&doors(&seen));
        });
        self.seen.replace(Some(seen));
    }
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Network", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let view = Rc::new(View {
        way: gtk::Box::new(gtk::Orientation::Vertical, 20),
        doors: gtk::Box::new(gtk::Orientation::Vertical, 0),
        seen: RefCell::default(),
    });
    let airplane = airplane::Airplane::system()
        .ok()
        .and_then(|air| airplane_section(Arc::new(air), &status));
    match airplane {
        // The airplane picture takes the path's place while it shows.
        Some(section) => {
            if let Some(picture) = section.first_child() {
                view.way.set_visible(!picture.get_visible());
                let way = view.way.clone();
                picture.connect_visible_notify(move |picture| {
                    way.set_visible(!picture.get_visible());
                });
                section.insert_child_after(&view.way, Some(&picture));
            }
            column.append(&section);
        }
        None => column.append(&view.way),
    }
    column.append(&view.doors);
    view.show(read_seen());
    ui::status_at_top(&column, &status);

    // A cable or a network coming or going changes it: the page follows while it is up.
    follow(&page, read_seen, move |seen| view.show(seen));
    page.upcast()
}

/// Reads the network again every few seconds while `page` is up, off the main loop, and hands it to `show`.
pub(super) fn follow<T: Send + 'static>(
    page: &impl IsA<gtk::Widget>,
    read: fn() -> T,
    show: impl Fn(T) + 'static,
) {
    let shown = page.as_ref().downgrade();
    let reading = Rc::new(Cell::new(false));
    let show = Rc::new(show);
    glib::timeout_add_seconds_local(3, move || {
        let Some(page) = shown.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if page.is_mapped() && !reading.replace(true) {
            let (show, reading) = (show.clone(), reading.clone());
            glib::spawn_future_local(async move {
                if let Ok(read) = gio::spawn_blocking(read).await {
                    show(read);
                }
                reading.set(false);
            });
        }
        glib::ControlFlow::Continue
    });
}

/// A link's state in words.
pub(super) fn status_word<'a>(kind: Option<&str>, operational: &'a str) -> &'a str {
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

/// Whether a link is a port a cable goes in; the pairs that containers make say they are ether too.
pub(super) fn is_port(link: &Value) -> bool {
    link["Type"] == "ether"
        && !link["Name"]
            .as_str()
            .is_some_and(|name| name.starts_with("veth"))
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

pub(super) const RESOLVED_DIR: &str = "/etc/systemd/resolved.conf.d";
/// Settings' own drop-in: today's name, which sorts after the blocker's, then the name it had before.
const OURS: [&str; 2] = ["zzz-autark-settings.conf", "zz-autark-settings.conf"];
/// The system's drop-in that sends every lookup to the local unbound, which blocks ads and trackers.
pub(super) const BLOCKER: &str = "zz-autark-unbound.conf";
pub(super) const UNBOUND_CONF: &str = "/etc/unbound/unbound.conf";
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
pub(super) fn servers_in_use(status: &Value) -> (Vec<std::net::IpAddr>, Vec<std::net::IpAddr>) {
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
pub(super) fn mismatch(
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

pub(super) fn value(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("value");
    label.set_xalign(1.0);
    label.set_selectable(true);
    // Or the first value takes the focus, all selected, when its page is opened.
    label.set_focusable(false);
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
        (false, _) => RADIOS.to_owned(),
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

/// The switches of the radios with no page of their own, each with its radio's index.
type OtherSwitches = Vec<(u32, ui::Slot<gtk::Switch>)>;

/// The airplane row's parts. The widgets are held weakly, as their own handlers hold this.
#[derive(Clone)]
struct AirplaneView {
    air: Arc<airplane::Airplane>,
    /// While a thread of its own is switching radios.
    busy: Rc<Cell<bool>>,
    note: glib::WeakRef<gtk::Label>,
    /// The picture, what it says, and how much of the trial its ring shows.
    picture: glib::WeakRef<gtk::Overlay>,
    said: glib::WeakRef<gtk::Label>,
    ring: glib::WeakRef<gtk::DrawingArea>,
    left: Rc<Cell<f64>>,
    keep: glib::WeakRef<gtk::Button>,
    stop: glib::WeakRef<gtk::Button>,
    switch: ui::Slot<gtk::Switch>,
    others: Rc<RefCell<OtherSwitches>>,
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
                let radios = self.air.radios().unwrap_or_default();
                for (index, switch) in self.others.borrow().iter() {
                    if let Some(radio) = radios.iter().find(|radio| radio.index == *index) {
                        switch.put_back(|switch| {
                            switch.set_active(!radio.soft_blocked && !radio.hard_blocked);
                            switch.set_sensitive(!radio.hard_blocked);
                        });
                    }
                }
                let on_anyway: Vec<String> = radios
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
                // While it is on, the picture says how things stand and the row what the switch does.
                note.set_label(if row.on { RADIOS } else { &row.note });
                if let Some(said) = self.said.upgrade() {
                    said.set_label(if row.on { &row.note } else { "" });
                }
                self.left.set(
                    status
                        .trial_left
                        .map_or(1.0, |left| left as f64 / airplane::TRIAL_SECONDS as f64),
                );
                if let Some(ring) = self.ring.upgrade() {
                    ring.queue_draw();
                }
                if let Some(picture) = self.picture.upgrade() {
                    picture.set_visible(row.on);
                }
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

/// The airplane picture: the count to keep the radios off, in a ring around a plane. It starts hidden.
fn airplane_picture(
    keep: &gtk::Button,
    left: Rc<Cell<f64>>,
) -> (gtk::Overlay, gtk::Label, gtk::DrawingArea) {
    let frame = live::picture(184);
    let fixed = gtk::Fixed::new();
    let ring = gtk::DrawingArea::builder()
        .content_width(140)
        .content_height(140)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&ring);
    ring.set_draw_func(move |_, cr, _, _| {
        use std::f64::consts::{FRAC_PI_2, TAU};
        let look = theme::look();
        cr.new_path();
        cr.arc(70.0, 70.0, 62.0, 0.0, TAU);
        theme::set_source(cr, &look.palette.accent, 0.12);
        let _ = cr.fill();
        cr.set_line_width(4.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.arc(70.0, 70.0, 44.0, 0.0, TAU);
        theme::set_source(cr, &look.palette.text, 0.12);
        let _ = cr.stroke();
        cr.arc(70.0, 70.0, 44.0, -FRAC_PI_2, TAU * left.get() - FRAC_PI_2);
        theme::set_source(cr, &look.palette.accent, 1.0);
        let _ = cr.stroke();
        live::disc(cr, 70.0, 70.0, 32.0, &look.palette.accent);
        cr.translate(54.0, 54.0);
        live::source(cr, &look.palette.on_accent);
        icon::stroke(cr, PLANE, 32.0);
    });
    fixed.put(&ring, 28.0, 22.0);
    let title = gtk::Label::new(Some("Airplane mode"));
    title.add_css_class("airplane-title");
    fixed.put(&title, 180.0, 42.0);
    let said = gtk::Label::new(None);
    said.add_css_class("airplane-said");
    said.set_xalign(0.0);
    said.set_size_request(400, -1);
    said.set_wrap(true);
    fixed.put(&said, 180.0, 74.0);
    fixed.put(keep, 180.0, 114.0);
    frame.add_overlay(&fixed);
    frame.set_visible(false);
    (frame, said, ring)
}

/// What a radio with no page of its own is called, and what it does. Wi-Fi and Bluetooth have their pages.
fn other_radio(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "wlan" | "bluetooth" => return None,
        "wwan" => ("Mobile data", "Connects through the mobile network."),
        "gps" => ("GPS", "Finds where the laptop is."),
        "nfc" => ("NFC", "Talks to cards and phones held close."),
        "uwb" => ("Ultra-wideband", "Finds nearby devices precisely."),
        _ => ("Wireless", "A radio that can be switched off."),
    })
}

/// A switch for one radio, which writes the event `rfkill` writes.
fn radio_row(
    air: Arc<airplane::Airplane>,
    radio: &airplane::Radio,
    (name, what): (&'static str, &'static str),
    status: gtk::Label,
) -> (gtk::Box, ui::Slot<gtk::Switch>) {
    let index = radio.index;
    let switch = ui::switch(!radio.soft_blocked && !radio.hard_blocked, move |on| {
        // struct rfkill_event: the radio's index, then type, op (2 is change), soft and hard, a byte each.
        let mut event = [0u8; 8];
        event[..4].copy_from_slice(&index.to_ne_bytes());
        event[5] = 2;
        event[6] = u8::from(!on);
        let written = air
            .device
            .open()
            .and_then(|mut device| device.write_all(&event));
        status.set_visible(written.is_err());
        if let Err(error) = &written {
            status.set_label(&format!("Couldn’t switch {name}: {error}"));
        }
        written.is_ok()
    });
    switch.set_sensitive(!radio.hard_blocked);
    ui::name(&switch, name);
    let note = if radio.hard_blocked {
        "Turned off by a switch on the laptop."
    } else {
        what
    };
    let slot = ui::Slot::default();
    slot.set(&switch);
    (ui::row(name, Some(note), &switch), slot)
}

/// The airplane mode picture and row. None when there is no radio to switch. The picture is the first child and shows
/// only while airplane mode is on.
fn airplane_section(air: Arc<airplane::Airplane>, status: &gtk::Label) -> Option<gtk::Box> {
    let quiet = |now: airplane::Status| !now.on && now.pending.is_empty();
    if air.radios().is_ok_and(|radios| radios.is_empty()) && air.status().is_ok_and(quiet) {
        return None;
    }
    let radios = air.radios().unwrap_or_default();

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 20);
    ui::mark_row(&row);
    let text = ui::row_label("Airplane mode", None);
    let note = ui::note("");
    text.append(&note);
    row.append(&text);
    // As `ui::button` makes them; they are wired up below, once what they show through exists.
    let button = |label: &str| {
        let button = gtk::Button::with_label(label);
        button.set_valign(gtk::Align::Center);
        ui::describe(&button, "Airplane mode");
        button
    };
    let (keep, stop) = (button("Keep on"), button("Stop waiting"));
    keep.add_css_class("suggested");
    stop.add_css_class("small");
    row.append(&stop);
    let left = Rc::new(Cell::new(1.0));
    let (picture, said, ring) = airplane_picture(&keep, left.clone());
    let view = AirplaneView {
        air: air.clone(),
        busy: Rc::default(),
        note: note.downgrade(),
        picture: picture.downgrade(),
        said: said.downgrade(),
        ring: ring.downgrade(),
        left,
        keep: keep.downgrade(),
        stop: stop.downgrade(),
        switch: ui::Slot::default(),
        others: Rc::default(),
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

    let others = view.others.clone();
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
    for radio in &radios {
        if let Some((name, what)) = other_radio(&radio.kind) {
            let (row, switch) = radio_row(air.clone(), radio, (name, what), status.clone());
            others.borrow_mut().push((radio.index, switch));
            group.append(&row);
        }
    }
    let section = gtk::Box::new(gtk::Orientation::Vertical, 20);
    section.append(&picture);
    section.append(&group);
    Some(section)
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
    fn the_wifi_row_opens_the_details_of_a_link_that_is_there() {
        let there = Seen {
            wifi: Some("Connected to Home 5G".to_owned()),
            ..Seen::default()
        };
        assert_eq!(wifi_page(&there), "wifi-details");
        assert_eq!(wifi_page(&Seen::default()), "wifi");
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

    /// `networkctl`'s word of a Wi-Fi link that is the way out, in `state`, and of a port with no cable.
    fn told(state: &str) -> Seen {
        let list = serde_json::json!({"Interfaces": [
            {"Name": "lo"},
            {"Name": "wlan0", "Type": "wlan", "OperationalState": state},
            {"Name": "veth1a2b", "Type": "ether", "OperationalState": "enslaved"},
            {"Name": "enp3s0", "Type": "ether", "OperationalState": "no-carrier"},
        ]});
        let mut seen = seen("autark".to_owned(), Some(&list), &|link| {
            Some(if link == "wlan0" {
                serde_json::json!({
                    "SSID": "Home 5G",
                    "Addresses": [{"Family": 2, "AddressString": "192.168.1.24", "PrefixLength": 24}],
                    "Routes": [{"Family": 2, "DestinationPrefixLength": 0, "Gateway": [192, 168, 1, 1]}],
                })
            } else {
                serde_json::json!({})
            })
        });
        seen.dns = "Autark's choice (Quad9)".to_owned();
        seen
    }

    fn said(chain: &Chain) -> Vec<(&str, Option<&str>)> {
        chain
            .nodes
            .iter()
            .map(|node| (node.name.as_str(), node.said.as_deref()))
            .collect()
    }

    #[test]
    fn the_path_runs_from_the_laptop_by_the_router_to_the_internet() {
        let seen = told("routable");
        assert_eq!(seen.wifi.as_deref(), Some("Connected to Home 5G"));
        assert_eq!(seen.wired.as_deref(), Some("Cable unplugged"));
        assert!(seen.answered && !seen.limited && !seen.vpn);
        let chain = path_of(&seen);
        assert_eq!(chain.legs, [Leg::Plain, Leg::Plain]);
        assert_eq!(
            said(&chain),
            [
                ("autark", Some("192.168.1.24")),
                ("Home 5G", Some("192.168.1.1")),
                ("Internet", None)
            ]
        );
    }

    #[test]
    fn a_limited_connection_does_not_reach_the_internet_and_no_network_reaches_nothing() {
        let limited = told("degraded");
        assert!(limited.limited);
        let chain = path_of(&limited);
        assert_eq!(chain.legs, [Leg::Plain, Leg::Unreached]);
        assert_eq!(said(&chain)[1], ("Home 5G", Some("Connected, limited")));
        assert_eq!(
            limited.wifi.as_deref(),
            Some("Connected to Home 5G, limited")
        );

        let none = seen(
            "autark".to_owned(),
            Some(&serde_json::json!({"Interfaces": []})),
            &|_| None,
        );
        let chain = path_of(&none);
        assert_eq!(chain.legs, [Leg::Unreached]);
        assert_eq!(
            said(&chain),
            [("autark", Some("Not connected")), ("Internet", None)]
        );
    }

    #[test]
    fn a_radio_that_is_off_says_off_and_a_tunnel_link_says_on() {
        let list = serde_json::json!({"Interfaces": [
            {"Name": "wlan0", "Type": "wlan", "OperationalState": "off"},
            {"Name": "wg0", "Type": "wireguard", "OperationalState": "routable"},
        ]});
        let seen = seen("autark".to_owned(), Some(&list), &|_| None);
        assert_eq!(seen.wifi.as_deref(), Some("Off"));
        assert_eq!(seen.wired, None);
        assert!(seen.vpn);
    }

    /// Every label's text under `widget`.
    fn texts(widget: &gtk::Widget) -> Vec<String> {
        let mut all = Vec::new();
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            all.push(label.label().to_string());
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            all.extend(texts(&next));
            child = next.next_sibling();
        }
        all
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn refresh_shows_only_when_something_is_wrong() {
        gtk::init().expect("a display");
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        draw_way(&body, &told("routable"), || {});
        assert!(!texts(body.upcast_ref()).contains(&"Refresh".to_owned()));
        draw_way(&body, &told("degraded"), || {});
        assert!(texts(body.upcast_ref()).contains(&"Refresh".to_owned()));
        draw_way(&body, &Seen::default(), || {});
        assert!(texts(body.upcast_ref()).contains(&"Refresh".to_owned()));
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn each_part_of_the_network_has_its_door() {
        gtk::init().expect("a display");
        let mut seen = told("routable");
        seen.decided = 3;
        let said = texts(doors(&seen).upcast_ref());
        for text in [
            "Wi-Fi",
            "Connected to Home 5G",
            "Wired",
            "Cable unplugged",
            "VPN",
            "Off",
            "DNS servers",
            "Autark's choice (Quad9)",
            "App access",
            "In Lock & Privacy",
            "3 decided",
            "Private Wi-Fi address",
        ] {
            assert!(said.iter().any(|label| label == text), "{text}: {said:?}");
        }
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn airplane_mode_has_its_picture_only_while_it_is_on() {
        gtk::init().expect("a display");
        let dir = tempfile::tempdir().unwrap();
        let air = fake_laptop(dir.path(), false);
        let status = gtk::Label::new(None);
        let section = airplane_section(air.clone(), &status).expect("there are radios");
        let picture = section.first_child().expect("the picture");
        let switch: gtk::Switch = found(section.upcast_ref()).expect("a switch");
        wait_for(|| switch.is_sensitive());
        assert!(!picture.get_visible());

        air.on(false).unwrap();
        let section = airplane_section(air, &status).expect("there are radios");
        let picture = section.first_child().expect("the picture");
        assert!(picture.get_visible());
        assert!(
            texts(&picture)
                .iter()
                .any(|text| text.contains("unless you keep it"))
        );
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
    fn a_radio_with_no_page_of_its_own_has_a_switch_here() {
        gtk::init().expect("a display");
        let dir = tempfile::tempdir().unwrap();
        let air = fake_laptop(dir.path(), false);
        let wwan = dir.path().join("sys/class/rfkill/rfkill2");
        std::fs::create_dir_all(&wwan).unwrap();
        for (file, content) in [
            ("type", "wwan"),
            ("name", "wwan9"),
            ("soft", "0"),
            ("hard", "0"),
        ] {
            std::fs::write(wwan.join(file), content).unwrap();
        }
        let status = gtk::Label::new(None);
        let section = airplane_section(air, &status)
            .expect("there are radios")
            .upcast::<gtk::Widget>();
        fn switches(widget: &gtk::Widget) -> usize {
            usize::from(widget.is::<gtk::Switch>())
                + std::iter::successors(widget.first_child(), |child| child.next_sibling())
                    .map(|child| switches(&child))
                    .sum::<usize>()
        }
        // Airplane mode's and mobile data's: Wi-Fi and Bluetooth have pages of their own.
        assert_eq!(switches(&section), 2);
        let row = crate::window::find_row(&section, "Mobile data").expect("its row");
        let switch: gtk::Switch = found(&row).expect("a switch");
        assert!(switch.is_active());
        let blocked = || std::fs::read_to_string(wwan.join("soft")).unwrap().trim() == "1";
        switch.set_active(false);
        settle();
        assert!(blocked(), "switched off");
        switch.set_active(true);
        settle();
        assert!(!blocked(), "switched on");

        // Blocked from elsewhere, as airplane mode does, and then let go.
        let window = gtk::Window::new();
        window.set_child(Some(&section));
        window.present();
        for (soft, on) in [("1", false), ("0", true)] {
            std::fs::write(wwan.join("soft"), soft).unwrap();
            // A timer of whole seconds can come most of a second late.
            crate::ui::tests::settle(2500);
            assert_eq!(switch.is_active(), on, "soft {soft}");
            assert_eq!(blocked(), !on, "and nothing was written back");
        }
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
