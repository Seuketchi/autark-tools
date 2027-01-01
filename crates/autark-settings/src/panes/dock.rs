//! Desktop & Dock: a small desktop that tries each choice, the wallpaper, the doors to the Island, the Launcher and
//! the Terminal, `dock.toml`, which the dock watches, and the widgets. `autark-notifyd` watches both of theirs: the
//! switches in its own state file, and where the weather is for in `notifyd.toml`.

mod picture;

use std::path::Path;
use std::time::Duration;

use autark_common::theme::Palette;
use gtk::glib;
use gtk::prelude::*;
use toml_edit::{Decor, DocumentMut, Item, RawString};

use super::appearance::wallpaper;
use crate::{bus, config, ui};
use picture::{Choices, Preview, Side};

#[zbus::proxy(
    interface = "org.autark.Notifications1",
    default_service = "org.autark.Notifications1",
    default_path = "/org/autark/Notifications"
)]
trait Notifications {
    fn edit_widgets(&self) -> zbus::Result<()>;
}

const POSITIONS: [(&str, &str); 3] = [("left", "Left"), ("bottom", "Bottom"), ("right", "Right")];

const WHERE_HINT: &str = "Nothing is sent while you type";
const SET: &str = "Location set";
const REMOVED: &str = "Location removed";
const WHERE_RULE: &str = "Latitude is a number from -90 to 90, longitude from -180 to 180";

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Desktop & Dock", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    let document = config::read("dock");
    let report = {
        let status = status.clone();
        move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        }
    };
    let set = {
        let report = report.clone();
        move |key: &'static str, value: toml_edit::Value| {
            ui::kept(
                config::edit("dock", |document| config::set_in(document, key, value)),
                &report,
            )
        }
    };

    let size = config::get_int(&document, "size")
        .unwrap_or(52)
        .clamp(32, 80);
    let magnify = config::get_bool(&document, "magnify").unwrap_or(true);
    let dots = config::get_bool(&document, "dots").unwrap_or(true);
    let position = config::get_str(&document, "position").unwrap_or_else(|| "bottom".into());
    let hides = config::get_bool(&document, "autohide").unwrap_or(false);
    let preview = Preview::new(Choices {
        size: size as f64,
        magnify,
        dots,
        side: side(&position),
        autohide: hides,
    });
    column.append(&preview.frame);
    column.append(&ui::section(
        "Wallpaper",
        None,
        &wallpaper::picker(report.clone()),
    ));
    column.append(&doors());

    let dock = ui::group();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let value = gtk::Label::new(Some(&format!("{size} px")));
    value.add_css_class("value");
    value.set_width_chars(6);
    value.set_xalign(1.0);
    let debounce = ui::Debounce::saving();
    line.append(&ui::slider(32.0, 80.0, 1.0, size as f64, "", "", {
        let (value, set, preview) = (value.clone(), set.clone(), preview.clone());
        move |size| {
            let size = size.round() as i64;
            value.set_label(&format!("{size} px"));
            preview.change(|choices| choices.size = size as f64);
            let set = set.clone();
            debounce.run(Duration::from_millis(250), move || set("size", size.into()));
        }
    }));
    line.append(&value);
    dock.append(&ui::row("Size", None, &line));

    let magnified = ui::switch(magnify, {
        let (set, preview) = (set.clone(), preview.clone());
        move |on| {
            preview.change(|choices| choices.magnify = on);
            set("magnify", on.into())
        }
    });
    dock.append(&ui::row("Magnify icons on hover", None, &magnified));
    let dotted = ui::switch(dots, {
        let (set, preview) = (set.clone(), preview.clone());
        move |on| {
            preview.change(|choices| choices.dots = on);
            set("dots", on.into())
        }
    });
    dock.append(&ui::row("Show dots under running apps", None, &dotted));
    let sides = ui::segmented(&POSITIONS, &position, {
        let (set, preview) = (set.clone(), preview.clone());
        move |position| {
            preview.change(|choices| choices.side = side(position));
            set("position", position.into())
        }
    });
    dock.append(&ui::row("Position on screen", None, &sides));
    let autohide = ui::switch(hides, {
        let set = set.clone();
        move |on| {
            preview.change(|choices| choices.autohide = on);
            set("autohide", on.into())
        }
    });
    dock.append(&ui::row(
        "Hide and show the dock automatically",
        None,
        &autohide,
    ));
    column.append(&ui::section("Dock", None, &dock));

    let desktop = ui::group();
    let widgets = config::state_path("widgets");
    let shown = config::get_bool(&config::read_path(&widgets), "desktop").unwrap_or(false);
    let switch = ui::switch(shown, {
        let (widgets, report) = (widgets.clone(), report.clone());
        move |on| ui::kept(set_widgets(&widgets, "desktop", on), &report)
    });
    let desktop_switch = ui::Slot::default();
    desktop_switch.set(&switch);
    desktop.append(&ui::row(
        "Show widgets on the desktop",
        Some("The clock, your notes and the rest, under your windows"),
        &switch,
    ));
    let edit =
        ui::button("Edit widgets…", {
            let report = report.clone();
            move |_| {
                let report = report.clone();
                glib::spawn_future_local(async move {
                    let opened = async {
                        NotificationsProxy::new(&bus::session().await?)
                            .await?
                            .edit_widgets()
                            .await
                    };
                    report(opened.await.map_err(|error| {
                        bus::message(error, "The widgets service (autark-notifyd)")
                    }));
                });
            }
        });
    desktop.append(&ui::row(
        "Widgets",
        Some("Choose which to show, and where each goes"),
        &edit,
    ));
    column.append(&ui::section("Desktop", None, &desktop));
    let weather_switch = ui::Slot::default();
    column.append(&ui::section(
        "Weather",
        None,
        &weather(&widgets, report, &weather_switch),
    ));
    follow_widgets(
        page.upcast_ref(),
        &widgets,
        [("desktop", desktop_switch), ("weather", weather_switch)],
    );
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// `dock.toml`'s `position`.
fn side(position: &str) -> Side {
    match position {
        "left" => Side::Left,
        "right" => Side::Right,
        _ => Side::Bottom,
    }
}

/// `notifyd.toml`'s `[weather]`, as typed here.
#[derive(Debug, PartialEq)]
struct Location {
    latitude: f64,
    longitude: f64,
    place: String,
}

/// A coordinate as typed, if it is a number no further than `most` from zero.
fn degrees(text: &str, most: f64) -> Option<f64> {
    // A comma for the point, a degree sign, and the minus or dash a web page writes.
    let text = text.trim();
    let text = text.strip_suffix('°').unwrap_or(text).trim_end();
    let degrees: f64 = text
        .replace(['−', '–'], "-")
        .replace(',', ".")
        .parse()
        .ok()?;
    (-most..=most).contains(&degrees).then_some(degrees)
}

/// What was typed, or `None`: the daemon refuses the whole file over half a location, and there is no forecast for a
/// place off the globe.
fn location(latitude: &str, longitude: &str, place: &str) -> Option<Location> {
    Some(Location {
        latitude: degrees(latitude, 90.0)?,
        longitude: degrees(longitude, 180.0)?,
        place: place.trim().to_owned(),
    })
}

fn write_location(document: &mut DocumentMut, at: &Location) {
    config::set_in(document, "weather.latitude", at.latitude);
    config::set_in(document, "weather.longitude", at.longitude);
    if at.place.is_empty() {
        remove_place(document);
    } else {
        config::set_in(document, "weather.place", at.place.as_str());
    }
}

/// Takes `weather.place` out. The comment lines above it stay where they were.
fn remove_place(document: &mut DocumentMut) {
    let Some(weather) = document.get_mut("weather").and_then(Item::as_table_mut) else {
        config::remove_in(document, "weather.place");
        return;
    };
    let keys: Vec<String> = weather.iter().map(|(key, _)| key.to_owned()).collect();
    let Some(at) = keys.iter().position(|key| key == "place") else {
        return;
    };
    let Some((key, _)) = weather.remove_entry("place") else {
        return;
    };
    let above = comment_in(key.leaf_decor());
    if above.is_empty() {
        return;
    }
    if let Some(mut next) = keys.get(at + 1).and_then(|next| weather.key_mut(next)) {
        let decor = next.leaf_decor_mut();
        let prefix = format!(
            "{above}{}",
            decor.prefix().and_then(RawString::as_str).unwrap_or("")
        );
        decor.set_prefix(prefix);
    } else if let Some(value) = at
        .checked_sub(1)
        .and_then(|before| weather.get_mut(&keys[before]))
        .and_then(Item::as_value_mut)
    {
        // After the line before it, and that line's own comment.
        let decor = value.decor_mut();
        let suffix = format!(
            "{}\n{}",
            decor.suffix().and_then(RawString::as_str).unwrap_or(""),
            above.trim_end_matches('\n')
        );
        decor.set_suffix(suffix);
    }
}

/// The text before a key or a table's header, if there is a comment in it.
fn comment_in(decor: &Decor) -> String {
    decor
        .prefix()
        .and_then(RawString::as_str)
        .filter(|prefix| prefix.contains('#'))
        .unwrap_or_default()
        .to_owned()
}

/// Takes `[weather]` out, for no location at all. The comment above it stays, above the table that follows.
fn remove_location(document: &mut DocumentMut) {
    let tables: Vec<String> = document.iter().map(|(key, _)| key.to_owned()).collect();
    let Some(at) = tables.iter().position(|key| key == "weather") else {
        return;
    };
    let above = document
        .get("weather")
        .and_then(Item::as_table)
        .map(|weather| comment_in(weather.decor()))
        .unwrap_or_default();
    document.remove("weather");
    if above.is_empty() {
        return;
    }
    let next = tables[at + 1..]
        .iter()
        .find(|key| document.get(key).is_some_and(Item::is_table));
    if let Some(table) = next.and_then(|key| document.get_mut(key).and_then(Item::as_table_mut)) {
        let decor = table.decor_mut();
        let prefix = format!(
            "{above}{}",
            decor.prefix().and_then(RawString::as_str).unwrap_or("")
        );
        decor.set_prefix(prefix);
    } else {
        let trailing = format!("{above}{}", document.trailing().as_str().unwrap_or(""));
        document.set_trailing(trailing);
    }
}

/// How long a switch waits for another program that is writing the widgets' file; the window is held still meanwhile.
const TURN: Duration = Duration::from_millis(500);

/// One switch in the widgets' state file; the rest of the file stays as it is. notifyd and the desktop's menu write the
/// file too, so it is read and written in turn with them.
fn set_widgets(path: &Path, key: &str, on: bool) -> Result<(), String> {
    autark_common::files::locked(path, TURN, || {
        let mut document = config::read_path(path);
        config::set_in(&mut document, key, on);
        config::write_path(path, &document)
    })
    .map_err(|error| format!("{}: {error}", path.display()))?
}

/// Sets the switches from the widgets' state file whenever it changes (Edit widgets turns the widgets on, the desktop's
/// menu off), for as long as the page is there. Nothing is written back.
fn follow_widgets(
    page: &gtk::Widget,
    path: &Path,
    switches: [(&'static str, ui::Slot<gtk::Switch>); 2],
) {
    let file = path.to_owned();
    let watch = autark_common::watch::files(&[path], move || {
        // A file that does not parse says nothing: the switches stay, as the daemon keeps what it had.
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let Ok(document) = text.parse::<DocumentMut>() else {
            return;
        };
        for (key, switch) in &switches {
            let on = config::get_bool(&document, key).unwrap_or(false);
            switch.put_back(|switch| switch.set_active(on));
        }
    });
    page.connect_destroy(move |_| {
        let _ = &watch;
    });
}

/// The weather's switch, and where it is for. The place is written when asked for, never while it is typed: the
/// daemon asks for a new one's weather as soon as the file holds it.
fn weather(
    widgets: &Path,
    report: impl Fn(Result<(), String>) + Clone + 'static,
    shown: &ui::Slot<gtk::Switch>,
) -> gtk::Box {
    let group = ui::group();
    let on = config::get_bool(&config::read_path(widgets), "weather").unwrap_or(false);
    let switch = ui::switch(on, {
        let (widgets, report) = (widgets.to_owned(), report.clone());
        move |on| ui::kept(set_widgets(&widgets, "weather", on), &report)
    });
    shown.set(&switch);
    group.append(&ui::row(
        "Show the weather",
        Some("Each update sends your location to Open-Meteo"),
        &switch,
    ));

    let document = config::read("notifyd");
    let degrees_in = |key| {
        config::get_float(&document, key)
            .map(|at| at.to_string())
            .unwrap_or_default()
    };
    let field = |label: &str, text: &str, example: &str| {
        let entry = gtk::Entry::builder()
            .text(text)
            .placeholder_text(example)
            .width_chars(16)
            .max_width_chars(16)
            .build();
        entry.add_css_class("field");
        group.append(&ui::row(label, None, &entry));
        entry
    };
    let latitude = field("Latitude", &degrees_in("weather.latitude"), "51.5072");
    let longitude = field("Longitude", &degrees_in("weather.longitude"), "-0.1276");
    let place = field(
        "Place name",
        &config::get_str(&document, "weather.place").unwrap_or_default(),
        "Optional",
    );

    let said = ui::note(WHERE_HINT);
    let entries = [latitude.clone(), longitude.clone(), place.clone()];
    let set = ui::button("Set location", {
        let said = said.clone();
        // The answer is seen under the row's name and heard from there.
        let say = {
            let said = said.clone();
            move |words: &str| {
                said.set_label(words);
                autark_common::a11y::announce(
                    &said,
                    words,
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
        };
        move |_| {
            let entries = [&latitude, &longitude, &place];
            if entries.iter().all(|entry| entry.text().trim().is_empty()) {
                for entry in entries {
                    mark_refused(entry, false);
                }
                let written = config::edit("notifyd", remove_location);
                if ui::kept(written, &report) {
                    say(REMOVED);
                } else {
                    said.set_label(WHERE_HINT);
                }
                return;
            }
            for (entry, most) in [(&latitude, 90.0), (&longitude, 180.0)] {
                mark_refused(entry, degrees(&entry.text(), most).is_none());
            }
            let Some(at) = location(&latitude.text(), &longitude.text(), &place.text()) else {
                say(WHERE_RULE);
                return;
            };
            let written = config::edit("notifyd", |document| write_location(document, &at));
            if ui::kept(written, &report) {
                say(SET);
            } else {
                said.set_label(WHERE_HINT);
            }
        }
    });
    for entry in &entries {
        let said = said.clone();
        entry.connect_changed(move |_| {
            if [SET, REMOVED].contains(&said.label().as_str()) {
                said.set_label(WHERE_HINT);
            }
        });
    }
    for entry in entries {
        let set = set.downgrade();
        entry.connect_activate(move |_| {
            if let Some(set) = set.upgrade() {
                set.emit_clicked();
            }
        });
    }
    let row = ui::row("Weather location", None, &set);
    if let Some(words) = row.first_child().and_downcast::<gtk::Box>() {
        words.append(&said);
    }
    group.append(&row);
    group
}

/// A box that was not taken, in red and to a screen reader.
fn mark_refused(entry: &gtk::Entry, refused: bool) {
    if refused {
        entry.add_css_class("invalid");
        entry.update_state(&[gtk::accessible::State::Invalid(
            gtk::AccessibleInvalidState::True,
        )]);
    } else {
        entry.remove_css_class("invalid");
        entry.reset_state(gtk::AccessibleState::Invalid);
    }
}

/// The ways to the pages under this one, side by side.
fn doors() -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    line.set_homogeneous(true);
    for to in super::doors("dock") {
        let colour: fn(&Palette) -> &str = if to.id == "launcher" {
            |palette| &palette.sys_purple
        } else {
            |palette| &palette.sys_gray
        };
        let group = ui::group();
        group.set_hexpand(true);
        group.append(&ui::door(
            &ui::tile(32, colour, to.glyph),
            to.label,
            None,
            move |door| {
                let _ = door.activate_action("win.show-pane", Some(&to.id.to_variant()));
            },
        ));
        line.append(&group);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_leads_to_the_picker_here() {
        for query in ["wallpaper", "background"] {
            let hit = &crate::panes::search(query)[0];
            assert_eq!((hit.pane, hit.row), ("dock", Some("Wallpaper")), "{query}");
        }
    }

    fn all(widget: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        found.push(widget.clone());
        let mut child = widget.first_child();
        while let Some(next) = child {
            all(&next, found);
            child = next.next_sibling();
        }
    }

    fn find(page: &gtk::Widget, wanted: impl Fn(&gtk::Widget) -> bool) -> gtk::Widget {
        let mut found = Vec::new();
        all(page, &mut found);
        found.into_iter().find(wanted).expect("a widget")
    }

    fn labelled_as(page: &gtk::Widget, text: &str) -> gtk::Widget {
        find(page, |widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
        })
    }

    /// The entry in the row that `label` names.
    fn entry_beside(page: &gtk::Widget, label: &str) -> gtk::Entry {
        let row = std::iter::successors(Some(labelled_as(page, label)), gtk::Widget::parent)
            .find(|widget| widget.has_css_class("row"))
            .expect("its row");
        find(&row, |widget| widget.is::<gtk::Entry>())
            .downcast()
            .expect("an entry")
    }

    #[test]
    fn a_typed_location_keeps_every_other_line() {
        let before = "# banners\nbanner_seconds = 9 # long\n\n[weather]\n# home\nlatitude = 1.5 # north\n\
                      longitude = 2.5\nplace = \"There\"\n";
        let mut document = before.parse().unwrap();
        let typed = location(" 14.5995 ", "120.9842", "Manila").expect("a location");
        write_location(&mut document, &typed);
        let after = before
            .replace("1.5", "14.5995")
            .replace("2.5", "120.9842")
            .replace("There", "Manila");
        assert_eq!(document.to_string(), after);

        let unnamed = location("14.5995", "120.9842", "  ").expect("a location");
        write_location(&mut document, &unnamed);
        assert!(!document.to_string().contains("place"), "{document}");

        let mut document = "banner_seconds = 9\n".parse().unwrap();
        write_location(
            &mut document,
            &location("-90", "180", "").expect("a location"),
        );
        assert_eq!(
            document.to_string(),
            "banner_seconds = 9\n\n[weather]\nlatitude = -90.0\nlongitude = 180.0\n"
        );
    }

    #[test]
    fn a_name_goes_from_a_table_written_on_one_line_too() {
        let mut document = "weather = { latitude = 1.0, longitude = 2.0, place = \"There\" }\n"
            .parse()
            .unwrap();
        write_location(&mut document, &location("1", "2", "").expect("a location"));
        assert!(
            config::get_str(&document, "weather.place").is_none(),
            "{document}"
        );
    }

    #[test]
    fn the_lines_above_a_name_stay_when_the_name_goes() {
        // Last in its table, and first.
        for before in [
            "[weather]\nlatitude = 1.0\nlongitude = 2.0 # east\n# shown under it\nplace = \"There\"\n\n[other]\n",
            "[weather]\n# shown under it\nplace = \"There\"\nlatitude = 1.0\nlongitude = 2.0\n",
        ] {
            let mut document = before.parse().unwrap();
            write_location(&mut document, &location("1", "2", "").expect("a location"));
            assert_eq!(
                document.to_string(),
                before.replace("place = \"There\"\n", "")
            );
        }
    }

    #[test]
    fn taking_the_location_out_keeps_the_rest_of_the_file() {
        let mut document = "# mine\n[weather]\nlatitude = 1.5\nlongitude = 2.5\nplace = \"There\"\n\n# more\n[other]\nx = 1\n"
            .parse()
            .unwrap();
        remove_location(&mut document);
        assert_eq!(document.to_string(), "# mine\n\n# more\n[other]\nx = 1\n");
        for (before, after) in [
            (
                "banner_seconds = 9\n\n[weather]\nlatitude = 1.0\nlongitude = 2.0\n",
                "banner_seconds = 9\n",
            ),
            (
                "# top\n[weather]\nlatitude = 1.0\nlongitude = 2.0\n",
                "# top\n",
            ),
            (
                "weather = { latitude = 1.0, longitude = 2.0 }\nmax_banners = 2\n",
                "max_banners = 2\n",
            ),
            ("max_banners = 2\n", "max_banners = 2\n"),
        ] {
            let mut document = before.parse().unwrap();
            remove_location(&mut document);
            assert_eq!(document.to_string(), after, "{before}");
        }
    }

    #[test]
    fn degrees_are_read_as_people_write_them() {
        for (latitude, longitude) in [
            ("14,5", "121,25"),
            (" 14.5° ", "121,25 °"),
            ("14.5", "+121.25"),
        ] {
            let at = location(latitude, longitude, "")
                .unwrap_or_else(|| panic!("{latitude} {longitude}"));
            assert_eq!(
                (at.latitude, at.longitude),
                (14.5, 121.25),
                "{latitude} {longitude}"
            );
        }
        // The long minus and the dash that a copied coordinate comes with.
        let at = location("−33,9", "–70.6°", "").expect("south and west");
        assert_eq!((at.latitude, at.longitude), (-33.9, -70.6));
    }

    #[test]
    fn half_a_location_or_one_off_the_globe_is_none() {
        for (latitude, longitude) in [
            ("", ""),
            ("14.5", ""),
            ("", "121"),
            ("90.1", "0"),
            ("0", "-180.1"),
            ("nan", "0"),
            ("0", "inf"),
            ("1,234.5", "121"),
            ("14,5,0", "121"),
            ("°", "121"),
            ("−", "121"),
            ("14°30", "121"),
            ("north", "121"),
        ] {
            assert_eq!(
                location(latitude, longitude, "Here"),
                None,
                "{latitude:?} {longitude:?}"
            );
        }
    }

    #[test]
    fn two_switches_written_at_once_lose_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("widgets.toml");
        std::fs::write(&path, "desktop = false\nweather = false\n").unwrap();
        for round in 0..60 {
            let on = round % 2 == 0;
            let together = std::sync::Barrier::new(2);
            std::thread::scope(|writers| {
                for key in ["desktop", "weather"] {
                    let (path, together) = (&path, &together);
                    writers.spawn(move || {
                        together.wait();
                        set_widgets(path, key, on).unwrap();
                    });
                }
            });
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                format!("desktop = {on}\nweather = {on}\n"),
                "round {round}"
            );
        }
    }

    #[test]
    fn a_switch_gives_up_on_a_file_another_program_holds_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("widgets.toml");
        std::fs::write(&path, "desktop = false\n").unwrap();
        let (held, holding) = std::sync::mpsc::channel();
        std::thread::scope(|other| {
            other.spawn(|| {
                autark_common::files::locked(&path, Duration::ZERO, || {
                    held.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(1500));
                })
                .unwrap();
            });
            holding.recv().unwrap();
            let why = set_widgets(&path, "desktop", true).expect_err("not while it is held");
            assert!(why.ends_with("another program is writing it"), "{why}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "desktop = false\n");
        });
    }

    #[test]
    fn a_widgets_switch_writes_its_own_key_and_keeps_the_layout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("widgets.toml");
        let before = "# mine\ndesktop = true\nweather = false # for now\nlayout = [\n    \
                      { kind = \"clock\", size = \"large\", column = 0, row = 0 },\n]\n";
        std::fs::write(&path, before).unwrap();
        set_widgets(&path, "weather", true).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before.replace("false", "true")
        );

        std::fs::write(&path, "desktop = tru\n").unwrap();
        assert!(set_widgets(&path, "weather", true).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "desktop = tru\n");
    }

    #[test]
    fn search_leads_to_the_weather_here() {
        for query in ["weather", "forecast", "latitude", "longitude", "open-meteo"] {
            let hit = &crate::panes::search(query)[0];
            assert_eq!(hit.pane, "dock", "{query}");
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn typing_a_location_writes_nothing_until_it_is_set() {
        use crate::ui::tests::settle;
        let file = config::path("notifyd");
        assert!(file.starts_with("/tmp"), "not the real {}", file.display());
        std::fs::create_dir_all(file.parent().expect("a folder")).unwrap();
        let before = "# mine\nbanner_seconds = 9\n";
        std::fs::write(&file, before).unwrap();
        let written = || std::fs::read_to_string(&file).unwrap();
        gtk::init().expect("a display");
        crate::load_css();
        let page = build();
        let window = gtk::Window::new();
        window.set_default_size(720, 900);
        window.add_css_class("settings");
        window.set_child(Some(&page));
        window.present();
        settle(600);

        let latitude = entry_beside(&page, "Latitude");
        let longitude = entry_beside(&page, "Longitude");
        let place = entry_beside(&page, "Place name");
        for (entry, text) in [(&latitude, "14.5"), (&longitude, "121"), (&place, "Manila")] {
            entry.grab_focus();
            entry.set_text(text);
            settle(100);
        }
        latitude.grab_focus();
        settle(100);
        assert_eq!(written(), before, "typing and moving between the boxes");

        let button = find(&page, |widget| {
            widget
                .downcast_ref::<gtk::Button>()
                .is_some_and(|button| button.label().as_deref() == Some("Set location"))
        })
        .downcast::<gtk::Button>()
        .expect("a button");
        button.emit_clicked();
        let set = format!(
            "{before}\n[weather]\nlatitude = 14.5\nlongitude = 121.0\nplace = \"Manila\"\n"
        );
        assert_eq!(written(), set);

        longitude.set_text("");
        button.emit_clicked();
        assert_eq!(written(), set, "half a location is not written");
        assert!(longitude.has_css_class("invalid"));
        assert!(!latitude.has_css_class("invalid"));
        // Told to a screen reader too, not by the red alone.
        let refused = |entry: &gtk::Entry| {
            gtk::test_accessible_has_state(entry, gtk::AccessibleState::Invalid)
        };
        assert!(refused(&longitude) && !refused(&latitude));

        // Enter in a box sets it too.
        longitude.set_text("120.5");
        longitude.emit_activate();
        assert_eq!(written(), set.replace("121.0", "120.5"));
        assert!(!longitude.has_css_class("invalid"));
        assert!(!refused(&longitude));
        labelled_as(&page, "Location set");

        // The answer is about what was in the boxes, so it goes when they are edited.
        longitude.set_text("120.25");
        labelled_as(&page, WHERE_HINT);

        // Three empty boxes take the location out.
        for entry in [&latitude, &longitude, &place] {
            entry.set_text("");
        }
        button.emit_clicked();
        assert_eq!(written(), before);
        labelled_as(&page, "Location removed");
        assert!(!latitude.has_css_class("invalid") && !longitude.has_css_class("invalid"));
        place.set_text("M");
        labelled_as(&page, WHERE_HINT);

        let mut found = Vec::new();
        all(&page, &mut found);
        for label in found
            .iter()
            .filter_map(|it| it.downcast_ref::<gtk::Label>())
        {
            let text = label.text().to_lowercase();
            assert!(!text.contains("notification cent"), "{text}");
        }
        window.close();
    }

    /// The switch in the row that `label` names.
    fn switch_beside(page: &gtk::Widget, label: &str) -> gtk::Switch {
        let row = std::iter::successors(Some(labelled_as(page, label)), gtk::Widget::parent)
            .find(|widget| widget.has_css_class("row"))
            .expect("its row");
        find(&row, |widget| widget.is::<gtk::Switch>())
            .downcast()
            .expect("a switch")
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_switches_follow_the_widgets_file_and_write_nothing_back() {
        use crate::ui::tests::settle;
        use std::os::unix::fs::MetadataExt;
        let file = config::state_path("widgets");
        assert!(file.starts_with("/tmp"), "not the real {}", file.display());
        std::fs::create_dir_all(file.parent().expect("a folder")).unwrap();
        std::fs::write(&file, "desktop = false\n").unwrap();
        gtk::init().expect("a display");
        crate::load_css();
        let page = build();
        let window = gtk::Window::new();
        window.set_child(Some(&page));
        window.present();
        settle(600);
        let desktop = switch_beside(&page, "Show widgets on the desktop");
        let weather = switch_beside(&page, "Show the weather");
        assert!(!desktop.is_active() && !weather.is_active());

        // What Edit widgets, the desktop's menu or a hand does while the page is open.
        std::fs::write(&file, "desktop = true\nweather = true\n").unwrap();
        let written = std::fs::metadata(&file).unwrap().ino();
        settle(900);
        assert!(desktop.is_active() && weather.is_active());
        assert_eq!(
            std::fs::metadata(&file).unwrap().ino(),
            written,
            "nothing was written back"
        );
        std::fs::write(&file, "desktop = false\nweather = true\n").unwrap();
        settle(1500);
        assert!(!desktop.is_active() && weather.is_active());
        // A file that does not parse says nothing.
        std::fs::write(&file, "desktop = tru\n").unwrap();
        settle(1500);
        assert!(!desktop.is_active() && weather.is_active());
        window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_page_has_the_picture_the_picker_and_three_doors_over_the_docks_rows() {
        use crate::ui::tests::{settle, shown};
        let file = config::path("dock");
        assert!(file.starts_with("/tmp"), "not the real {}", file.display());
        std::fs::create_dir_all(file.parent().expect("a folder")).unwrap();
        std::fs::write(&file, "").unwrap();
        gtk::init().expect("a display");
        crate::load_css();
        let page = build();
        let window = gtk::Window::new();
        window.set_default_size(720, 900);
        window.add_css_class("settings");
        window.set_child(Some(&page));
        window.present();
        settle(600);

        let at = |widget: &gtk::Widget| {
            widget
                .compute_point(&page, &gtk::graphene::Point::zero())
                .expect("on the page")
        };
        let y = |text| at(&labelled_as(&page, text)).y();
        let picture = find(&page, |widget| widget.has_css_class("picture"));
        assert!(at(&picture).y() < y("Wallpaper"), "the picture comes first");
        assert!(y("Wallpaper") < y("Island"));
        assert!(y("Island") < y("Dock") && y("Dock") < y("Size"));
        assert!(y("Island") == y("Launcher") && y("Launcher") == y("Terminal"));

        // A choice is tried on the picture: the dock moves to the left edge.
        let before = shown(&picture, 29, 102);
        std::iter::successors(Some(labelled_as(&page, "Left")), gtk::Widget::parent)
            .find_map(|widget| widget.downcast::<gtk::ToggleButton>().ok())
            .expect("its button")
            .set_active(true);
        settle(800);
        assert_ne!(shown(&picture, 29, 102), before, "the dock is there now");
        assert_eq!(
            config::get_str(&config::read("dock"), "position").as_deref(),
            Some("left")
        );
        window.close();
    }
}
