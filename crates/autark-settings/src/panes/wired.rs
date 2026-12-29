//! Wired: each cable port, whether a cable is in it, and what the network gave it. Read with `networkctl`; there is
//! nothing to set here.

use std::cell::RefCell;

use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;

use super::network::{first_ipv4, follow, is_port, json, router, status_word, value};
use super::private_address::mac;
use crate::ui;
use crate::ui::chain::{self, Chain, Leg, Node};

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Wired", None));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 20);
    column.append(&body);
    let drawn = RefCell::new(read());
    show(&body, &glib::host_name(), drawn.borrow().as_deref());
    // A cable goes in or out while the page is up.
    follow(&page, read, move |links| {
        if *drawn.borrow() != links {
            ui::rebuild_keeping_focus(&[&body], || {
                show(&body, &glib::host_name(), links.as_deref());
            });
            drawn.replace(links);
        }
    });
    page.upcast()
}

/// Each port with what networkctl says of it; none when networkctl doesn't answer.
fn read() -> Option<Vec<(Value, Value)>> {
    links_where(is_port)
}

/// The links `wanted` picks, each with what networkctl says of it.
pub(super) fn links_where(wanted: fn(&Value) -> bool) -> Option<Vec<(Value, Value)>> {
    let list = json(&["networkctl", "--json=short", "list"])?;
    let links = list["Interfaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|link| wanted(link))
        .map(|link| {
            let name = link["Name"].as_str().unwrap_or("");
            let detail =
                json(&["networkctl", "--json=short", "status", name]).unwrap_or(Value::Null);
            (link.clone(), detail)
        });
    Some(links.collect())
}

/// The picture of the first port that has a way out, else of the first port, and every port's rows.
fn show(body: &gtk::Box, host: &str, links: Option<&[(Value, Value)]>) {
    ui::clear(body);
    let Some(links) = links else {
        body.append(&ui::note(
            "networkctl isn't answering, so there's nothing to show.",
        ));
        return;
    };
    let Some(first) = links
        .iter()
        .find(|(_, detail)| router(detail).is_some())
        .or_else(|| links.first())
    else {
        body.append(&ui::note("No wired port found."));
        return;
    };
    let picture = chain::Picture::new();
    picture.show(chain_of(host, &first.0, &first.1));
    body.append(&picture.frame);
    for (link, detail) in links {
        let rows = link_rows(link, detail);
        if links.len() > 1 {
            let name = link["Name"].as_str().unwrap_or("");
            body.append(&ui::section(name, None, &rows));
        } else {
            body.append(&rows);
        }
    }
}

/// This laptop, the network at the other end of the cable and the internet; without a way out, nothing is reached.
fn chain_of(host: &str, link: &Value, detail: &Value) -> Chain {
    let gateway = router(detail);
    let said = if gateway.is_some() {
        first_ipv4(detail).and_then(|address| address.split('/').next().map(str::to_owned))
    } else {
        let state = link["OperationalState"].as_str().unwrap_or("");
        Some(status_word(Some("ether"), state).to_owned())
    };
    let leg = if gateway.is_some() {
        Leg::Plain
    } else {
        Leg::Unreached
    };
    let node = |name: &str, said, glyph, filled| Node {
        name: name.to_owned(),
        said,
        glyph,
        filled,
    };
    Chain {
        nodes: vec![
            node(host, said, chain::LAPTOP, true),
            node("Wired", gateway, chain::ROUTER, false),
            node("Internet", None, chain::GLOBE, false),
        ],
        legs: vec![leg; 2],
    }
}

/// What networkctl says of one link, a row each; a Wi-Fi link also names its network and leads to where networks are
/// joined.
pub(super) fn link_rows(link: &Value, detail: &Value) -> gtk::Box {
    let group = ui::group();
    let mut state = status_word(
        link["Type"].as_str(),
        link["OperationalState"].as_str().unwrap_or(""),
    )
    .to_owned();
    if let Some(ssid) = detail["SSID"].as_str()
        && state.starts_with("Connected")
    {
        state = state.replacen("Connected", &format!("Connected to {ssid}"), 1);
    }
    let end = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    end.append(&value(&state));
    if link["Type"] == "wlan" {
        end.append(&ui::button("Wi-Fi settings…", |button| {
            let _ = button.activate_action("win.show-pane", Some(&"wifi".to_variant()));
        }));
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
    if let Some(mac) = mac(detail) {
        group.append(&ui::row("Hardware address", None, &value(&mac)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn port() -> (Value, Value) {
        (
            json!({"Name": "enp3s0", "Type": "ether", "OperationalState": "routable"}),
            json!({
                "Addresses": [{"Family": 2, "AddressString": "192.168.1.30", "PrefixLength": 24}],
                "Routes": [{"Family": 2, "DestinationPrefixLength": 0, "Gateway": [192, 168, 1, 1]}],
                "HardwareAddress": [2, 0, 0, 170, 187, 204],
                "Driver": "r8169",
                "Model": "Gigabit adapter",
            }),
        )
    }

    #[test]
    fn the_picture_runs_from_the_laptop_to_the_internet_only_with_a_way_out() {
        let (link, detail) = port();
        let chain = chain_of("autark", &link, &detail);
        assert_eq!(chain.legs, [Leg::Plain, Leg::Plain]);
        assert_eq!(chain.nodes[0].said.as_deref(), Some("192.168.1.30"));
        assert_eq!(chain.nodes[1].name, "Wired");
        assert_eq!(chain.nodes[1].said.as_deref(), Some("192.168.1.1"));

        let out = json!({"Name": "enp3s0", "Type": "ether", "OperationalState": "no-carrier"});
        let chain = chain_of("autark", &out, &Value::Null);
        assert_eq!(chain.legs, [Leg::Unreached, Leg::Unreached]);
        assert_eq!(chain.nodes[0].said.as_deref(), Some("Cable unplugged"));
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
    #[ignore = "needs a Wayland display"]
    fn the_built_page_says_what_the_port_was_given() {
        gtk::init().expect("a display");
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        show(&body, "autark", Some(&[port()]));
        let said = labels(body.upcast_ref());
        for text in [
            "Connected",
            "192.168.1.30/24",
            "192.168.1.1",
            "02:00:00:aa:bb:cc",
            "Gigabit adapter",
            "r8169",
        ] {
            assert!(said.iter().any(|label| label == text), "{text}: {said:?}");
        }
        show(&body, "autark", Some(&[]));
        assert!(labels(body.upcast_ref()).contains(&"No wired port found.".to_owned()));
    }
}
