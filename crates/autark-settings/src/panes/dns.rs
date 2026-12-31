//! DNS servers: who answers when this laptop looks up a name, and whether the question is sealed on the way. A choice
//! is written by the root helper; what is in use now is read from `resolvectl`.

use std::collections::BTreeMap;

use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;

use super::network::{
    BLOCKER, PRESETS, RESOLVED_DIR, UNBOUND_CONF, dns_mode, json, local_encryption, mismatch,
    resolved_config, servers_in_use, value,
};
use crate::ui::chain::{self, Chain, Leg, Node};
use crate::{privileged, ui};

/// The design's server, on 24 units.
pub(super) const SERVER: &str = "M4 4h16v7H4zM4 13h16v7H4zM8 7.5h.01M8 16.5h.01";

const TLS: [(&str, &str); 3] = [
    ("yes", "Required"),
    ("opportunistic", "When the server can"),
    ("no", "Off"),
];

/// The choices, with what "Autark's choice" is today: the blocker's when its drop-in is installed.
fn options(blocker: bool) -> Vec<(&'static str, &'static str)> {
    let autark = if blocker {
        "Autark (blocks ads and trackers)"
    } else {
        "Autark's choice (Quad9)"
    };
    let mut options = vec![("default", autark), ("network", "From the network")];
    options.extend(PRESETS.iter().map(|(id, name, _)| (*id, *name)));
    options.push(("custom", "My own servers"));
    options
}

/// What is chosen now, in the choice's own words: the Network page says it on its door.
pub(super) fn chosen() -> &'static str {
    let (mode, _) = dns_mode();
    let blocker = std::path::Path::new(RESOLVED_DIR).join(BLOCKER).exists();
    options(blocker)
        .into_iter()
        .find(|(id, _)| *id == mode)
        .map_or("My own servers", |(_, name)| name)
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("DNS servers", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 20);
    fill(&body, &status);
    column.append(&body);
    ui::status_at_top(&column, &status);
    page.upcast()
}

fn fill(body: &gtk::Box, status: &gtk::Label) {
    ui::clear(body);
    let state = read_dns();
    let picture = chain::Picture::new();
    picture.show(chain_of(&state, &glib::host_name()));
    body.append(&picture.frame);
    body.append(&dns_rows_for(body, status, &state));
}

/// The picture: this laptop asks, the server answers, and the way between them is a tunnel when the question is
/// encrypted.
fn chain_of(state: &DnsState, host: &str) -> Chain {
    let tls = state.config.get("DNSOverTLS").map_or("no", String::as_str);
    let sealed = match local_encryption(&state.config, &state.unbound) {
        Some(local) => local.starts_with("On"),
        None => tls != "no",
    };
    let name = match state.mode.as_str() {
        "default" if state.blocker => "Autark",
        "default" => "Quad9",
        "network" => "From the network",
        mode => PRESETS
            .iter()
            .find(|(id, _, _)| *id == mode)
            .and_then(|(_, name, _)| name.split(" (").next())
            .unwrap_or("Your servers"),
    };
    let in_use = state
        .status
        .as_ref()
        .map(servers_in_use)
        .and_then(|(global, links)| global.into_iter().chain(links).next())
        .map(|address| address.to_string());
    let address = in_use.or_else(|| {
        let first = state.config.get("DNS")?.split_whitespace().next()?;
        first.split('#').next().map(str::to_owned)
    });
    let node = |name: &str, said, glyph, filled| Node {
        name: name.to_owned(),
        said,
        glyph,
        filled,
    };
    Chain {
        nodes: vec![
            node(
                host,
                Some("Asks for a name".to_owned()),
                chain::LAPTOP,
                true,
            ),
            node(name, address, SERVER, false),
        ],
        legs: vec![if sealed { Leg::Sealed } else { Leg::Plain }],
    }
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

    let options = options(state.blocker);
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
            Some("Lookups can't be read or changed on the way"),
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

#[cfg(test)]
mod tests {
    use super::super::network::merge;
    use super::*;

    const UNBOUND: &str = "server:\n    verbosity: 1\nforward-zone:\n    name: \".\"\n    forward-tls-upstream: yes\n    forward-addr: 9.9.9.9@853#dns.quad9.net\n";

    fn state(mode: &str, config: &str, blocker: bool) -> DnsState {
        DnsState {
            mode: mode.to_owned(),
            servers: String::new(),
            config: merge(&[config.to_owned()]),
            blocker,
            unbound: UNBOUND.to_owned(),
            status: None,
        }
    }

    #[test]
    fn the_picture_names_the_server_and_seals_the_way_only_when_encrypted() {
        let quad9 = state(
            "quad9",
            "DNS=9.9.9.9#dns.quad9.net 149.112.112.112#dns.quad9.net\nDNSOverTLS=opportunistic\n",
            false,
        );
        let chain = chain_of(&quad9, "autark");
        assert_eq!(chain.legs, [Leg::Sealed]);
        let said: Vec<(&str, Option<&str>)> = chain
            .nodes
            .iter()
            .map(|node| (node.name.as_str(), node.said.as_deref()))
            .collect();
        assert_eq!(
            said,
            [
                ("autark", Some("Asks for a name")),
                ("Quad9", Some("9.9.9.9"))
            ]
        );

        // The blocker is asked on this laptop, in the clear, and it asks Quad9 over TLS.
        let blocker = state(
            "default",
            "DNS=127.0.0.1:5335\nDNSOverTLS=no\nDomains=~.\n",
            true,
        );
        let chain = chain_of(&blocker, "autark");
        assert_eq!(chain.legs, [Leg::Sealed]);
        assert_eq!(chain.nodes[1].name, "Autark");

        let mut network = state("network", "DNS=\nDNSOverTLS=no\n", false);
        network.status = Some(serde_json::json!([
            {"ifname": "wlan0", "servers": [{"addressString": "192.168.1.1"}]}
        ]));
        let chain = chain_of(&network, "autark");
        assert_eq!(chain.legs, [Leg::Plain]);
        assert_eq!(chain.nodes[1].name, "From the network");
        assert_eq!(chain.nodes[1].said.as_deref(), Some("192.168.1.1"));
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
}
