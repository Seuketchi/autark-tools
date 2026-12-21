//! Island: the options the bar's Island reads from `island.toml`, `island-calendar.toml`, `calendar.toml`,
//! `island-camera.toml`, `island-clipboard.toml` and `island-downloads.toml`. The bar follows those files, so a change
//! shows in the Island at once. The order of the tiles and which are hidden are edited inside the Island itself.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::{config, ui};

const WEEK_STARTS: [(&str, &str); 3] = [
    ("monday", "Monday"),
    ("sunday", "Sunday"),
    ("saturday", "Saturday"),
];

/// How tall the AI Agents page may be before it scrolls, in px: the range the Island keeps it in, and its default.
const AGENTS_HEIGHT: (i64, i64, i64) = (160, 700, 300);
/// The most minutes before an event that the countdown can be set to.
const COUNTDOWN_MAX: i64 = 120;

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title(
        "Island",
        Some("The card at the top of the screen. Changes show in it at once."),
    ));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let set = {
        let status = status.clone();
        Rc::new(
            move |file: &'static str, key: &'static str, value: Option<toml_edit::Value>| {
                let result = config::edit(file, |document| match value {
                    Some(value) => config::set_in(document, key, value),
                    None => config::remove_in(document, key),
                });
                status.set_visible(result.is_err());
                if let Err(error) = result {
                    status.set_label(&error);
                }
            },
        )
    };

    // ---- the Island --------------------------------------------------------------------------------------------
    let island = config::read("island");
    let group = ui::group();
    let enabled = ui::switch(config::get_bool(&island, "enabled").unwrap_or(true), {
        let set = set.clone();
        move |on| set("island", "enabled", Some(on.into()))
    });
    group.append(&ui::row("Show the Island", None, &enabled));
    let height = agents_height(config::get_int(&island, "agents_height"));
    let value = ui::value(&format!("{height} px"));
    value.set_width_chars(6);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let debounce = ui::Debounce::default();
    line.append(&ui::slider(
        AGENTS_HEIGHT.0 as f64,
        AGENTS_HEIGHT.1 as f64,
        10.0,
        height as f64,
        "",
        "",
        {
            let (value, set) = (value.clone(), set.clone());
            move |height| {
                let height = agents_height(Some(height.round() as i64));
                value.set_label(&format!("{height} px"));
                let set = set.clone();
                debounce.run(Duration::from_millis(250), move || {
                    set("island", "agents_height", Some(height.into()))
                });
            }
        },
    ));
    line.append(&value);
    group.append(&ui::row(
        "AI Agents page height",
        Some("How tall the page grows before it scrolls"),
        &line,
    ));
    column.append(&ui::section("Island", None, &group));

    // ---- Calendar ----------------------------------------------------------------------------------------------
    let group = ui::group();
    let countdown = countdown_minutes(config::get_int(
        &config::read("island-calendar"),
        "countdown_minutes",
    ));
    let value = ui::value(&countdown_label(countdown));
    value.set_width_chars(8);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let debounce = ui::Debounce::default();
    line.append(&ui::slider(
        0.0,
        COUNTDOWN_MAX as f64,
        5.0,
        countdown as f64,
        "",
        "",
        {
            let (value, set) = (value.clone(), set.clone());
            move |minutes| {
                let minutes = countdown_minutes(Some(minutes.round() as i64));
                value.set_label(&countdown_label(minutes));
                let set = set.clone();
                debounce.run(Duration::from_millis(250), move || {
                    set("island-calendar", "countdown_minutes", Some(minutes.into()))
                });
            }
        },
    ));
    line.append(&value);
    group.append(&ui::row(
        "Count down to the next event",
        Some("The closed Island says how long is left once an event is this close"),
        &line,
    ));
    let week = config::get_str(&config::read("calendar"), "week_start")
        .map(|name| name.to_ascii_lowercase())
        .filter(|name| WEEK_STARTS.iter().any(|(value, _)| value == name))
        .unwrap_or_else(|| "monday".into());
    let days = ui::segmented(&WEEK_STARTS, &week, {
        let set = set.clone();
        move |day| set("calendar", "week_start", Some(day.into()))
    });
    group.append(&ui::row(
        "Week starts on",
        Some("For the month grid; the Calendar app uses it too"),
        &days,
    ));
    column.append(&ui::section("Calendar", None, &group));

    // ---- Camera ------------------------------------------------------------------------------------------------
    let group = ui::group();
    let saved = config::get_str(&config::read("island-camera"), "device").unwrap_or_default();
    let found = cameras(Path::new("/sys/class/video4linux"), Path::new("/dev"));
    let options = camera_options(&found, &saved);
    let choices: Vec<(&str, &str)> = options
        .iter()
        .map(|(path, name)| (path.as_str(), name.as_str()))
        .collect();
    let camera = ui::choice(&choices, &saved, {
        let set = set.clone();
        move |device| {
            let value = (!device.is_empty()).then(|| device.into());
            set("island-camera", "device", value)
        }
    });
    group.append(&ui::row(
        "Camera for the mirror",
        Some(if found.is_empty() {
            "No camera found"
        } else {
            "The first one is used unless you pick another"
        }),
        &camera,
    ));
    column.append(&ui::section("Camera", None, &group));

    // ---- Clipboard ---------------------------------------------------------------------------------------------
    let group = ui::group();
    let compact = ui::switch(
        config::get_bool(&config::read("island-clipboard"), "compact").unwrap_or(false),
        {
            let set = set.clone();
            move |on| set("island-clipboard", "compact", Some(on.into()))
        },
    );
    group.append(&ui::row(
        "Compact cards",
        Some("One line for each copied item"),
        &compact,
    ));
    column.append(&ui::section("Clipboard", None, &group));

    // ---- Downloads ---------------------------------------------------------------------------------------------
    let group = ui::group();
    let folder = config::get_str(&config::read("island-downloads"), "folder").unwrap_or_default();
    let shown = ui::value(&folder_label(&folder));
    shown.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    shown.set_max_width_chars(32);
    let reset = ui::button("Use default", {
        let (shown, set) = (shown.clone(), set.clone());
        move |button| {
            set("island-downloads", "folder", None);
            shown.set_label(&folder_label(""));
            button.set_visible(false);
        }
    });
    reset.set_visible(!folder.is_empty());
    let choose = ui::button("Choose…", {
        let (shown, set, reset) = (shown.clone(), set.clone(), reset.clone());
        move |button| {
            let dialog = gtk::FileDialog::builder()
                .title("Watch this folder")
                .modal(true)
                .build();
            if let Some(downloads) = glib::user_special_dir(glib::UserDirectory::Downloads) {
                dialog.set_initial_folder(Some(&gio::File::for_path(downloads)));
            }
            let window = button.root().and_downcast::<gtk::Window>();
            let (shown, set, reset) = (shown.clone(), set.clone(), reset.clone());
            dialog.select_folder(window.as_ref(), gio::Cancellable::NONE, move |chosen| {
                if let Ok(folder) = chosen
                    && let Some(path) = folder.path()
                {
                    let path = path.to_string_lossy().into_owned();
                    shown.set_label(&folder_label(&path));
                    reset.set_visible(true);
                    set("island-downloads", "folder", Some(path.into()));
                }
            });
        }
    });
    let end = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    end.append(&shown);
    end.append(&reset);
    end.append(&choose);
    group.append(&ui::row(
        "Downloads folder",
        Some("The folder the Downloads page watches"),
        &end,
    ));
    column.append(&ui::section("Downloads", None, &group));

    let tiles = ui::note(
        "The order of the Island’s tiles and which ones are hidden are changed inside the Island: open it, then use its grid.",
    );
    tiles.set_wrap(true);
    column.append(&tiles);
    column.append(&status);
    page.upcast()
}

/// The height of the AI Agents page: the file's value, kept to the range the Island keeps it in.
fn agents_height(value: Option<i64>) -> i64 {
    value
        .unwrap_or(AGENTS_HEIGHT.2)
        .clamp(AGENTS_HEIGHT.0, AGENTS_HEIGHT.1)
}

/// The countdown's lead time in minutes: 0 (off) up to [`COUNTDOWN_MAX`].
fn countdown_minutes(value: Option<i64>) -> i64 {
    value.unwrap_or(0).clamp(0, COUNTDOWN_MAX)
}

fn countdown_label(minutes: i64) -> String {
    match minutes {
        0 => "Off".to_owned(),
        minutes => format!("{minutes} min"),
    }
}

fn folder_label(folder: &str) -> String {
    if folder.is_empty() {
        "Downloads".to_owned()
    } else {
        folder.to_owned()
    }
}

/// The cameras under `sys` (`/sys/class/video4linux`) whose node exists under `dev`, as `(path, name)` by number: the
/// ones the Island's mirror lists. Only the first node of a device captures; the next ones (index 1 and up) are metadata.
fn cameras(sys: &Path, dev: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(sys) else {
        return Vec::new();
    };
    let mut found: Vec<(u32, String, String)> = Vec::new();
    for entry in entries.flatten() {
        let node = entry.file_name().to_string_lossy().into_owned();
        let Some(number) = node
            .strip_prefix("video")
            .and_then(|number| number.parse::<u32>().ok())
        else {
            continue;
        };
        let read = |file: &str| std::fs::read_to_string(entry.path().join(file)).ok();
        let index = read("index")
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(0);
        if index != 0 || !dev.join(&node).exists() {
            continue;
        }
        let name = read("name")
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| node.clone());
        found.push((number, dev.join(&node).to_string_lossy().into_owned(), name));
    }
    found.sort_by_key(|(number, ..)| *number);
    found
        .into_iter()
        .map(|(_, path, name)| (path, name))
        .collect()
}

/// The drop-down's choices: the first camera (an empty `device`), each camera, and the one the file names if it isn't
/// plugged in.
fn camera_options(found: &[(String, String)], saved: &str) -> Vec<(String, String)> {
    let mut options = vec![(String::new(), "First camera".to_owned())];
    options.extend(found.iter().cloned());
    if !saved.is_empty() && !found.iter().any(|(path, _)| path == saved) {
        options.push((saved.to_owned(), format!("{saved} (not connected)")));
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-island-pane-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_islands_options_are_written_to_their_files_and_read_back_with_the_rest_kept() {
        let dir = folder("write");
        let file = dir.join("island.toml");
        std::fs::write(&file, "# mine\nenabled = true\nextra = \"kept\"\n").unwrap();

        let mut document = config::read_path(&file);
        config::set_in(&mut document, "enabled", false);
        config::set_in(&mut document, "agents_height", 420);
        config::write_path(&file, &document).unwrap();

        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.starts_with("# mine\nenabled = false\nextra = \"kept\"\n"),
            "{text}"
        );
        let document = config::read_path(&file);
        assert_eq!(config::get_bool(&document, "enabled"), Some(false));
        assert_eq!(config::get_int(&document, "agents_height"), Some(420));

        // The countdown and the folder, in files of their own; "use default" takes the key out.
        let downloads = dir.join("island-downloads.toml");
        let mut document = config::read_path(&downloads);
        config::set_in(&mut document, "folder", "/home/me/Pictures \"x\"");
        config::write_path(&downloads, &document).unwrap();
        assert_eq!(
            config::get_str(&config::read_path(&downloads), "folder").as_deref(),
            Some("/home/me/Pictures \"x\"")
        );
        let mut document = config::read_path(&downloads);
        config::remove_in(&mut document, "folder");
        config::write_path(&downloads, &document).unwrap();
        assert_eq!(std::fs::read_to_string(&downloads).unwrap(), "");
    }

    #[test]
    fn the_sliders_stay_in_the_range_the_island_keeps() {
        assert_eq!(agents_height(None), 300);
        assert_eq!(agents_height(Some(1)), 160);
        assert_eq!(agents_height(Some(5000)), 700);
        assert_eq!(agents_height(Some(420)), 420);
        assert_eq!(countdown_minutes(None), 0);
        assert_eq!(countdown_minutes(Some(-5)), 0);
        assert_eq!(countdown_minutes(Some(900)), 120);
        assert_eq!(countdown_label(0), "Off");
        assert_eq!(countdown_label(15), "15 min");
    }

    #[test]
    fn the_cameras_are_the_first_node_of_each_device_that_is_in_dev_by_number() {
        let dir = folder("cameras");
        let (sys, dev) = (dir.join("sys"), dir.join("dev"));
        std::fs::create_dir_all(&dev).unwrap();
        for (node, index, name) in [
            ("video10", "0", "Capture card"),
            ("video0", "0", "Integrated Camera"),
            ("video1", "1", "Integrated Camera"),
            ("video2", "0", "Not in /dev"),
        ] {
            let at = sys.join(node);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("index"), format!("{index}\n")).unwrap();
            std::fs::write(at.join("name"), format!("{name}\n")).unwrap();
            if node != "video2" {
                std::fs::write(dev.join(node), "").unwrap();
            }
        }
        let found = cameras(&sys, &dev);
        let names: Vec<_> = found.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, ["Integrated Camera", "Capture card"]);
        assert!(found[0].0.ends_with("/dev/video0"));
        assert!(cameras(&dir.join("missing"), &dev).is_empty());

        let options = camera_options(&found, "/dev/video7");
        assert_eq!(options[0], (String::new(), "First camera".to_owned()));
        assert_eq!(options.len(), 4);
        assert_eq!(options[3].1, "/dev/video7 (not connected)");
        assert_eq!(camera_options(&found, "").len(), 3);
    }
}
