//! What search finds, in the words people type, and that every row has a name search knows. Run the whole set
//! with `tests/look/settings.sh test search_`.

use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

use crate::panes::{self, PANES};

/// The page the first result of a search is on.
fn first(query: &str) -> Option<&'static str> {
    panes::search(query).first().map(|hit| hit.pane)
}

/// The plain words research.md found Settings had no answer for.
#[test]
fn search_finds_the_page_for_the_words_people_type() {
    let missed: Vec<String> = [
        ("join wifi", "wifi"),
        ("pair headphones", "bluetooth"),
        ("battery limit", "power"),
        ("charge limit", "power"),
        ("keyboard light", "keyboard"),
        ("backlight", "keyboard"),
        ("fan", "fans"),
        ("cooler boost", "power"),
        ("night mode", "display"),
        ("dim screen", "display"),
        ("bigger text", "appearance"),
        ("font size", "appearance"),
        ("animations", "appearance"),
        ("mouse speed", "mouse"),
        ("scroll direction", "mouse"),
        ("battery percentage", "power"),
        ("app permissions", "app-access"),
        ("automation", "fans"),
        ("brightness", "display"),
        ("screen brightness", "display"),
        ("keyboard brightness", "keyboard"),
        ("driver", "hardware"),
        ("wifi driver", "wifi-details"),
        ("wifi adapter", "wifi-details"),
        ("wifi details", "wifi-details"),
    ]
    .into_iter()
    .filter(|(query, pane)| first(query) != Some(pane))
    .map(|(query, pane)| format!("{query:?} gives {:?}, not {pane}", first(query)))
    .collect();
    assert_eq!(missed, Vec::<String>::new());
}

/// The pages as they are built, each shown in a window of the pane's size. A throwaway HOME, a private session bus,
/// no system bus and a display of its own, as `settings.sh test` gives. Services are not there.
fn on_each_page(mut look: impl FnMut(&'static panes::Pane, &gtk::Widget)) {
    let home = std::env::var("HOME").unwrap_or_default();
    assert!(
        home.starts_with("/tmp"),
        "run in a throwaway HOME, not {home}"
    );
    // The grid plugin's rows are there only when Wayfire has it on.
    let ini = crate::wayfire::ini_path();
    assert!(ini.starts_with("/tmp"), "not the real {}", ini.display());
    std::fs::create_dir_all(ini.parent().expect("a folder")).expect("the config folder");
    std::fs::write(&ini, "[core]\nplugins = grid\n").expect("wayfire.ini");
    gtk::init().expect("a display");
    crate::load_css();
    for pane in PANES {
        let page = panes::build(pane.id);
        let holder = gtk::Window::new();
        holder.set_default_size(960 - 252, 700);
        holder.set_child(Some(&page));
        holder.present();
        // A page that fills in from a file or a failed call has done so by now.
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + Duration::from_millis(300);
        while std::time::Instant::now() < end {
            context.iteration(false);
        }
        look(pane, &page);
        holder.close();
    }
}

/// Every name in a page's file finds a row (or a heading) on it, so a result never just opens the top. A row that
/// only a service fills in goes in `NEEDS_A_SERVICE`; anything else is a name to fix or a row to name.
#[test]
#[ignore = "needs a display, a throwaway HOME and a private bus"]
fn search_finds_a_row_for_every_name() {
    const NEEDS_A_SERVICE: &[&str] = &[
        // iwd lists the networks, and the device the hidden one is joined with.
        "Known networks",
        "Join a hidden network",
        // networkctl (systemd-networkd) lists the ports; without it the Wired page has no rows.
        "IP address",
        // Likewise the Details page of the Wi-Fi link.
        "DNS from this link",
        // BlueZ: the adapter and what's near it.
        "Nearby",
        // autark-displays: the displays and what each can do.
        "Resolution",
        "Refresh rate",
        "Scale",
        "Brightness",
        "Rotation",
        // UPower: the battery.
        "Battery health",
        // A radio other than Wi-Fi and Bluetooth, on a laptop that has one.
        "Mobile data",
        "GPS",
        "NFC",
        "Ultra-wideband",
        // The kernel's power profile, and the laptop controller's driver (msi-ec): its modes.
        "Power profile",
        "Performance mode",
        "Fan mode",
        "Cooler boost",
        // The keyboard's light, on a laptop that has one.
        "Keyboard backlight",
        "Effect",
        "Wave direction",
        "Colours",
        "Same colour for all zones",
        "Speed",
        "Brightness",
        "Not allowed yet",
        // A saved VPN login: its section is there with one.
        "Saved logins",
    ];
    for label in NEEDS_A_SERVICE {
        assert!(
            panes::INDEX.iter().any(|(indexed, _)| indexed == label),
            "{label} isn't a row's name any more"
        );
    }
    let mut missing = Vec::new();
    on_each_page(|pane, page| {
        for (label, _) in pane.names.rows {
            if crate::window::find_row(page, label).is_none() && !NEEDS_A_SERVICE.contains(label) {
                missing.push(format!("{}: {label}", pane.id));
            }
        }
    });
    assert_eq!(missing, Vec::<String>::new(), "no row found for");
}

/// Every row's name on `widget`, with the row it names. Headings written as notes are not rows.
fn row_names(widget: &gtk::Widget, found: &mut Vec<(String, gtk::Widget)>) {
    if widget.has_css_class("row-label")
        && !widget.has_css_class("note")
        && let Some(label) = widget.downcast_ref::<gtk::Label>()
    {
        let row = std::iter::successors(Some(widget.clone()), |widget| widget.parent())
            .find(|widget| widget.has_css_class("row") || widget.has_css_class("app-row"))
            .unwrap_or_else(|| widget.clone());
        found.push((label.text().to_string(), row));
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        row_names(&next, found);
        child = next.next_sibling();
    }
}

/// Whether a row is not a setting of its own: something the page lists (the keys' actions, apps, layouts, disks,
/// tools), a fact about the laptop, a warning, or a setting whose home is another page (S41).
fn not_a_setting(page: &str, name: &str, row: &gtk::Widget) -> bool {
    let listed = gtk::gio::AppInfo::all()
        .iter()
        .any(|app| app.display_name() == name)
        || holds(row, "code")
        // A shortcut, one of the keys' list.
        || row.has_css_class("shortcut")
        // A person of this laptop.
        || row.has_css_class("person")
        // A door on System: each page's own names find it.
        || row.widget_name().starts_with("system:door:")
        // What the laptop has, and the doors to more of it.
        || row.widget_name().starts_with("hardware:")
        // A temperature or a fan of this laptop's.
        || row.widget_name() == "fans:reading";
    listed
        || matches!(page, "about" | "features")
        || (page == "storage" && (name.starts_with('/') || ["Trash", "Pictures"].contains(&name)))
        || [
            ("updates", "Autark"),
            // The doors on Apps: each page's own names find it.
            ("defaults", "Startup apps"),
            ("defaults", "Optional tools"),
            ("updates", "Packages"),
            ("datetime", "Now"),
            ("accounts", "The keyring is locked"),
            ("privacy", "Encrypted DNS"),
            ("network", "Wi-Fi"),
            ("network", "VPN"),
            ("network", "DNS servers"),
            ("network", "Private Wi-Fi address"),
            ("display", "Graphics card"),
            ("dock", "Island"),
            ("dock", "Launcher"),
            ("dock", "Terminal"),
            // The door to a page of its own, and a setting whose home is DNS servers, as Lock & Privacy shows them.
            ("lock", "App access"),
            ("lock", "Encrypted DNS"),
            ("accessibility", "Reduce motion"),
            ("accessibility", "Increase contrast"),
        ]
        .contains(&(page, name))
}

/// Whether `widget` or anything in it has the class.
fn holds(widget: &gtk::Widget, class: &str) -> bool {
    let mut child = widget.first_child();
    while let Some(next) = child {
        if holds(&next, class) {
            return true;
        }
        child = next.next_sibling();
    }
    widget.has_css_class(class)
}

/// Every row a page shows has a name search knows: in its page's file under `panes/names/`.
#[test]
#[ignore = "needs a display, a throwaway HOME and a private bus"]
fn search_has_a_name_for_every_row() {
    let mut unnamed = Vec::new();
    on_each_page(|pane, page| {
        let mut shown = Vec::new();
        row_names(page, &mut shown);
        // A page folded into this one keeps the names of its rows.
        let folded: Vec<_> = PANES
            .iter()
            .filter(|child| child.parent == Some(pane.id) && child.names.merged)
            .collect();
        for (name, row) in shown {
            if not_a_setting(pane.id, &name, &row) {
                continue;
            }
            let words = panes::plain_words(&name);
            let known = words.is_empty()
                || std::iter::once(pane)
                    .chain(folded.iter().copied())
                    .flat_map(|page| {
                        page.names
                            .rows
                            .iter()
                            .flat_map(|(row, others)| std::iter::once(row).chain(others.iter()))
                            .chain(page.names.also)
                    })
                    .any(|known| panes::plain_words(known) == words)
                || panes::plain_words(pane.label) == words;
            if !known {
                unnamed.push(format!("{}: {name}", pane.id));
            }
        }
    });
    assert_eq!(unnamed, Vec::<String>::new(), "rows search does not know");
}
