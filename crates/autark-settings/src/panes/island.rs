//! Island: the options the bar's Island reads from `island.toml`, `island-camera.toml`, `island-clipboard.toml`
//! and `island-downloads.toml`. The bar follows those files, so a change
//! shows in the Island at once. The order of the Tools and which are hidden are edited inside the Island itself (Tools, Edit).

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::{config, ui};

mod picture;

use picture::Picture;

/// How tall the AI Agents page may be before it scrolls, in px: the range the Island keeps it in, and its default.
const AGENTS_HEIGHT: (i64, i64, i64) = (160, 700, 300);

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Island", None));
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
                let kept = result.is_ok();
                if let Err(error) = result {
                    status.set_label(&error);
                }
                kept
            },
        )
    };

    // ---- the Island --------------------------------------------------------------------------------------------
    let island = config::read("island");
    let on = config::get_bool(&island, "enabled").unwrap_or(true);
    let picture = Picture::new(on);
    column.append(&picture.frame);
    let said = ui::note("The card at the top of the screen. Changes show in it at once.");
    said.set_wrap(true);
    column.append(&said);
    // What an Island that is off would not show, locked while it is.
    let shown_only: Rc<std::cell::RefCell<Vec<gtk::Box>>> = Rc::default();
    let group = ui::group();
    let enabled = ui::switch(on, {
        let (set, picture, shown_only) = (set.clone(), picture.clone(), shown_only.clone());
        move |on| {
            let kept = set("island", "enabled", Some(on.into()));
            if kept {
                picture.set(on);
                for part in shown_only.borrow().iter() {
                    ui::lock(part, !on);
                }
            }
            kept
        }
    });
    group.append(&ui::row(
        "Show the Island",
        Some(
            "With it off there is no list of notifications on the desktop, only on the lock screen",
        ),
        &enabled,
    ));
    let height = agents_height(config::get_int(&island, "agents_height"));
    let value = ui::value(&format!("{height} px"));
    value.set_width_chars(6);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let debounce = ui::Debounce::saving();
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
    let tall = ui::row(
        "AI Agents page height",
        Some("How tall the page grows before it scrolls"),
        &line,
    );
    group.append(&tall);
    column.append(&ui::section("Island", None, &group));

    // ---- Pages -------------------------------------------------------------------------------------------------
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
    camera.set_sensitive(!found.is_empty() || !saved.is_empty());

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
    let pages = ui::section("Pages", None, &group);
    column.append(&pages);
    for part in [tall, pages] {
        ui::lock(&part, !on);
        shown_only.borrow_mut().push(part);
    }

    let tiles = ui::note(
        "The order of the Tools and which ones are hidden are changed inside the Island: open it, go to Tools and press Edit.",
    );
    tiles.set_wrap(true);
    column.append(&tiles);
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// The height of the AI Agents page: the file's value, kept to the range the Island keeps it in.
fn agents_height(value: Option<i64>) -> i64 {
    value
        .unwrap_or(AGENTS_HEIGHT.2)
        .clamp(AGENTS_HEIGHT.0, AGENTS_HEIGHT.1)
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

        // The folder, in a file of its own; "use default" takes the key out.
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

    fn all(widget: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        found.push(widget.clone());
        let mut child = widget.first_child();
        while let Some(next) = child {
            all(&next, found);
            child = next.next_sibling();
        }
    }

    fn labelled(page: &gtk::Widget, text: &str) -> Option<gtk::Label> {
        let mut found = Vec::new();
        all(page, &mut found);
        found
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .find(|label| label.text() == text)
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn an_island_that_is_off_locks_what_it_would_show() {
        let file = config::path("island");
        assert!(file.starts_with("/tmp"), "not the real {}", file.display());
        std::fs::create_dir_all(file.parent().expect("a folder")).unwrap();
        std::fs::write(&file, "enabled = false\n").unwrap();
        gtk::init().expect("a display");
        let page = build();
        let above = |text: &str| {
            let label = labelled(&page, text).expect(text);
            std::iter::successors(Some(label.upcast::<gtk::Widget>()), gtk::Widget::parent)
        };
        let locked = |text: &str| above(text).any(|widget| widget.has_css_class("locked"));
        assert!(!locked("Show the Island"));
        // Said at the switch that takes the list away.
        let off =
            "With it off there is no list of notifications on the desktop, only on the lock screen";
        assert!(labelled(&page, off).is_some());
        assert!(locked("AI Agents page height") && locked("Compact cards"));
        let row = above("Show the Island")
            .find(|widget| widget.has_css_class("row"))
            .expect("its row");
        row.last_child()
            .and_downcast::<gtk::Switch>()
            .expect("its switch")
            .set_active(true);
        assert!(!locked("AI Agents page height") && !locked("Compact cards"));
        assert_eq!(
            config::get_bool(&config::read("island"), "enabled"),
            Some(true)
        );
    }
}
