//! Details: what the Wi-Fi link was given and what it runs on. Reached from the Wi-Fi row on Network.

use std::cell::RefCell;

use gtk::prelude::*;
use serde_json::Value;

use super::network::follow;
use super::wired::{link_rows, links_where};
use crate::ui;

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Wi-Fi details", None));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 20);
    column.append(&body);
    let drawn = RefCell::new(read());
    show(&body, drawn.borrow().as_deref());
    // A network is joined or left while the page is up.
    follow(&page, read, move |links| {
        if *drawn.borrow() != links {
            ui::rebuild_keeping_focus(&[&body], || show(&body, links.as_deref()));
            drawn.replace(links);
        }
    });
    page.upcast()
}

fn read() -> Option<Vec<(Value, Value)>> {
    links_where(|link| link["Type"] == "wlan")
}

/// Every Wi-Fi link's rows.
fn show(body: &gtk::Box, links: Option<&[(Value, Value)]>) {
    ui::clear(body);
    let Some(links) = links else {
        body.append(&ui::note(
            "networkctl isn't answering, so there's nothing to show.",
        ));
        return;
    };
    if links.is_empty() {
        body.append(&ui::note("No Wi-Fi device found."));
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn the_built_page_says_what_the_link_was_given_and_runs_on() {
        gtk::init().expect("a display");
        let link = (
            json!({"Name": "wlan0", "Type": "wlan", "OperationalState": "routable"}),
            json!({
                "SSID": "Home 5G",
                "Addresses": [{"Family": 2, "AddressString": "192.168.1.24", "PrefixLength": 24}],
                "Routes": [{"Family": 2, "DestinationPrefixLength": 0, "Gateway": [192, 168, 1, 1]}],
                "DNS": [{"AddressString": "192.168.1.1"}, {"AddressString": "9.9.9.9"}],
                "HardwareAddress": [58, 145, 92, 7, 226, 75],
                "Driver": "iwlwifi",
                "Vendor": "Intel",
                "Model": "Wi-Fi 6E AX211",
            }),
        );
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        show(&body, Some(&[link]));
        let said = labels(body.upcast_ref());
        for text in [
            "Connected to Home 5G",
            "Wi-Fi settings…",
            "192.168.1.24/24",
            "192.168.1.1",
            "DNS from this link",
            "192.168.1.1, 9.9.9.9",
            "3a:91:5c:07:e2:4b",
            "Intel Wi-Fi 6E AX211",
            "iwlwifi",
        ] {
            assert!(said.iter().any(|label| label == text), "{text}: {said:?}");
        }
        show(&body, Some(&[]));
        assert!(labels(body.upcast_ref()).contains(&"No Wi-Fi device found.".to_owned()));
    }
}
