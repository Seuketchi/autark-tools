//! Accessibility: bigger text and pointer, more contrast, less motion, and the screen magnifier. Text size, contrast and
//! motion are Appearance's own controls and writer (`theme.toml`); the pointer is Wayfire's `cursor_size`.

use std::rc::Rc;
use std::time::Duration;

use autark_common::shortcuts;
use gtk::prelude::*;

use super::appearance;
use crate::wayfire::{self, Ini};
use crate::{config, ui};

mod picture;

use picture::{Picture, Show};

/// What holds while scrolling to zoom, as Wayfire's `zoom/modifier` writes it. Super + Alt is the opacity gesture's.
const ZOOM_KEYS: [(&str, &str); 4] = [
    ("<super>", "Super + scroll"),
    ("<ctrl>", "Ctrl + scroll"),
    ("<alt>", "Alt + scroll"),
    ("<super> <shift>", "Super + Shift + scroll"),
];
/// Zoom per scroll step, `zoom/speed`; Wayfire's own is 0.01.
const ZOOM_SPEEDS: [(&str, &str); 4] = [
    ("0.005", "Slow"),
    ("0.01", "Normal"),
    ("0.02", "Fast"),
    ("0.04", "Faster"),
];
/// What the grid plugin binds, with what each does and what the picture shows for it.
const GRID_KEYS: [(&str, &str, Show); 6] = [
    ("slot_l", "Fill the left half", Show::Left),
    ("slot_r", "Fill the right half", Show::Right),
    ("slot_t", "Fill the top half", Show::Top),
    ("slot_b", "Fill the bottom half", Show::Bottom),
    ("slot_c", "Fill the screen", Show::Full),
    ("restore", "Back to the size it was", Show::Rest),
];

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Accessibility", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let report = {
        let status = status.clone();
        Rc::new(move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        })
    };

    let ini = Ini::parse(&std::fs::read_to_string(wayfire::ini_path()).unwrap_or_default());
    // What the file says, else what Wayfire runs with.
    let option = |section: &str, key: &str| {
        ini.get(section, key)
            .or_else(|| wayfire::get(&format!("{section}/{key}")))
    };
    let cursor: f64 = option("input", "cursor_size")
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(24.0);
    let picture = Picture::new(cursor);
    column.append(&picture.frame);

    let theme = config::read("theme");
    let seeing = ui::group();
    let size = config::get_int(&theme, "text_size").unwrap_or(100);
    let sizes = appearance::text_size_choice(size, {
        let report = report.clone();
        move |size| {
            appearance::write_theme("text_size", size.into(), &*report);
        }
    });
    seeing.append(&ui::row("Text size", Some(appearance::SIZE_NOTE), &sizes));
    for (key, label, note) in appearance::SWITCHES {
        let report = report.clone();
        let switch = ui::switch(config::get_bool(&theme, key).unwrap_or(false), move |on| {
            appearance::write_theme(key, on.into(), &*report)
        });
        ui::name(&switch, label);
        seeing.append(&ui::row(label, Some(note), &switch));
    }

    let debounce = ui::Debounce::saving();
    let shown = ui::value(&format!("{} px", cursor.round()));
    shown.set_width_chars(6);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    line.append(&ui::slider(
        16.0,
        64.0,
        8.0,
        cursor.clamp(16.0, 64.0),
        "",
        "",
        {
            let (report, shown, picture) = (report.clone(), shown.clone(), picture.clone());
            move |size| {
                let size = size.round() as i64;
                shown.set_label(&format!("{size} px"));
                picture.set_pointer(size as f64);
                let report = report.clone();
                debounce.run(Duration::from_millis(250), move || {
                    report(wayfire::set(&[("input/cursor_size", size.to_string())]))
                });
            }
        },
    ));
    line.append(&shown);
    seeing.append(&ui::row(
        "Pointer size",
        Some("Apps pick it up when they next open"),
        &line,
    ));
    column.append(&ui::section("Seeing", None, &seeing));

    column.append(&ui::section(
        "Magnifier and windows",
        None,
        &magnifier(&option, report.clone(), &picture),
    ));
    column.append(&ui::section(
        "Move windows without the mouse",
        None,
        &window_keys(&option, &picture),
    ));
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// The magnifier is Wayfire's `zoom` plugin: on or off (it is in `core/plugins` or not), the key held while scrolling, and
/// how far each scroll step zooms.
fn magnifier(
    option: &impl Fn(&str, &str) -> Option<String>,
    report: Rc<dyn Fn(Result<(), String>)>,
    picture: &Picture,
) -> gtk::Box {
    let group = ui::group();
    let on = wayfire::plugin_in_ini("zoom").unwrap_or_else(|| wayfire::has_plugin("zoom"));

    let current = option("zoom", "modifier").unwrap_or_else(|| "<super>".into());
    let keys = word_choice(&ZOOM_KEYS, &current, |value| value.to_owned(), {
        let report = report.clone();
        move |value| report(wayfire::set(&[("zoom/modifier", value.to_owned())]))
    });
    ui::name(&keys, "Key held to zoom");

    let speed = option("zoom", "speed").unwrap_or_else(|| "0.01".into());
    let speeds = word_choice(&ZOOM_SPEEDS, &speed, same_number, {
        let report = report.clone();
        move |value| report(wayfire::set(&[("zoom/speed", value.to_owned())]))
    });
    ui::name(&speeds, "Zoom speed");

    let key_row = ui::row("Zoom key", None, &keys);
    let speed_row = ui::row("Zoom speed", None, &speeds);
    let switch = ui::switch(on, {
        let rows = [key_row.clone(), speed_row.clone()];
        move |on| {
            let kept = ui::kept(wayfire::set_plugin("zoom", on), &*report);
            if kept {
                for row in &rows {
                    ui::lock(row, !on);
                }
            }
            kept
        }
    });
    ui::name(&switch, "Zoom the screen");
    let zoom = ui::row(
        "Zoom the screen",
        Some("Hold the key and scroll the mouse wheel or two fingers"),
        &switch,
    );
    for row in [&zoom, &key_row, &speed_row] {
        shows(row, picture, Show::Zoom);
        group.append(row);
    }
    ui::lock(&key_row, !on);
    ui::lock(&speed_row, !on);
    group
}

/// Shows `show` on the small screen while the pointer or the keys are on `row`, and marks the row and its keys.
fn shows(row: &gtk::Box, picture: &Picture, show: Show) {
    let set = {
        let (row, picture) = (row.downgrade(), picture.clone());
        Rc::new(move |on: bool| {
            let Some(row) = row.upgrade() else {
                return;
            };
            if on {
                row.add_css_class("found");
            } else {
                row.remove_css_class("found");
            }
            lit(row.upcast_ref(), on);
            picture.show(if on { show } else { Show::Rest });
        })
    };
    let pointer = gtk::EventControllerMotion::new();
    pointer.connect_enter({
        let set = set.clone();
        move |_, _, _| set(true)
    });
    pointer.connect_leave({
        let set = set.clone();
        move |_| set(false)
    });
    row.add_controller(pointer);
    let keys = gtk::EventControllerFocus::new();
    keys.connect_enter({
        let set = set.clone();
        move |_| set(true)
    });
    keys.connect_leave(move |_| set(false));
    row.add_controller(keys);
}

/// Lights the keycaps under `widget`, or puts them out.
fn lit(widget: &gtk::Widget, on: bool) {
    if widget.has_css_class("keycap") {
        if on {
            widget.add_css_class("lit");
        } else {
            widget.remove_css_class("lit");
        }
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        lit(&next, on);
        child = next.next_sibling();
    }
}

/// The keycaps of each way a Wayfire binding can be pressed. A mouse button is held while dragging.
fn caps_of(binding: &str) -> Vec<Vec<String>> {
    binding
        .split('|')
        .map(|way| {
            shortcuts::caps(way)
                .into_iter()
                .map(|cap| match cap.as_str() {
                    "Mouse left" => "Drag".to_owned(),
                    "Mouse right" => "Right-drag".to_owned(),
                    "Mouse middle" => "Middle-drag".to_owned(),
                    _ => cap,
                })
                .collect::<Vec<_>>()
        })
        .filter(|way| !way.is_empty())
        .collect()
}

/// A binding as keycaps, or "Not set".
fn keycaps(binding: Option<String>) -> gtk::Widget {
    let ways = binding
        .filter(|binding| binding.trim() != "none")
        .map_or_else(Vec::new, |binding| caps_of(&binding));
    if ways.is_empty() {
        return ui::value("Not set").upcast();
    }
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    line.set_valign(gtk::Align::Center);
    for (index, way) in ways.iter().enumerate() {
        if index > 0 {
            line.append(&ui::note("or"));
        }
        let caps = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        for cap in way {
            let key = gtk::Label::new(Some(cap));
            key.add_css_class("keycap");
            caps.append(&key);
        }
        line.append(&caps);
    }
    line.upcast()
}

/// Wayfire has no plugin for moving a window by key to anywhere; its `grid` plugin snaps it to a half, the middle or back,
/// and the mouse moves it freely. So the keys are shown as the file has them.
fn window_keys(option: &impl Fn(&str, &str) -> Option<String>, picture: &Picture) -> gtk::Box {
    let group = ui::group();
    let grid = wayfire::plugin_in_ini("grid").unwrap_or_else(|| wayfire::has_plugin("grid"));
    let add = |what: &str, binding: Option<String>, show: Show| {
        let row = ui::row(what, None, &keycaps(binding));
        shows(&row, picture, show);
        group.append(&row);
    };
    if grid {
        for (key, what, show) in GRID_KEYS {
            add(what, option("grid", key), show);
        }
    } else {
        group.append(&ui::row(
            "Snap windows with the keyboard",
            Some("It is switched off in this session."),
            &ui::value("Not available"),
        ));
    }
    add(
        "Move with the mouse",
        option("move", "activate"),
        Show::Moved,
    );
    add(
        "Resize with the mouse",
        option("resize", "activate"),
        Show::Resized,
    );
    group
}

/// Whether two numbers written as text are the same number ("0.010" and "0.01").
fn same_number(a: &str) -> String {
    a.trim()
        .parse::<f64>()
        .map_or_else(|_| a.to_owned(), |n| format!("{n}"))
}

/// The choices with the file's own value added when it isn't one of them, and which value is selected. `normal` puts a
/// value in the form the options use, so "0.010" is "0.01".
fn with_current(
    options: &[(&str, &str)],
    current: &str,
    normal: impl Fn(&str) -> String,
) -> (Vec<(String, String)>, String) {
    let current = current.trim();
    let mut owned: Vec<(String, String)> = options
        .iter()
        .map(|(value, label)| (value.to_string(), label.to_string()))
        .collect();
    let found = owned
        .iter()
        .find(|(value, _)| normal(value) == normal(current))
        .map(|(value, _)| value.clone());
    let selected = found.unwrap_or_else(|| {
        owned.push((current.to_owned(), current.to_owned()));
        current.to_owned()
    });
    (owned, selected)
}

/// A drop-down of `options` with `current` selected (see `with_current`).
fn word_choice(
    options: &[(&str, &str)],
    current: &str,
    normal: impl Fn(&str) -> String,
    changed: impl Fn(&str) + 'static,
) -> gtk::DropDown {
    let (owned, selected) = with_current(options, current, normal);
    let options: Vec<(&str, &str)> = owned
        .iter()
        .map(|(value, label)| (value.as_str(), label.as_str()))
        .collect();
    ui::choice(&options, &selected, changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_binding_reads_as_keycaps_and_a_button_as_a_drag() {
        assert_eq!(caps_of("<super> KEY_KP8"), [["Super", "Num 8"]]);
        assert_eq!(caps_of("<super> BTN_RIGHT"), [["Super", "Right-drag"]]);
        assert_eq!(
            caps_of("<super> KEY_LEFT | <ctrl> KEY_1"),
            [["Super", "←"], ["Ctrl", "1"]]
        );
    }

    #[test]
    fn a_speed_written_another_way_still_selects_its_choice() {
        let (options, selected) = with_current(&ZOOM_SPEEDS, "0.010", same_number);
        assert_eq!((options.len(), selected.as_str()), (4, "0.01"));
        let (options, selected) = with_current(&ZOOM_SPEEDS, " 0.03 ", same_number);
        assert_eq!(options.len(), 5);
        assert_eq!(selected, "0.03");
        assert_eq!(options[4], ("0.03".to_owned(), "0.03".to_owned()));
    }

    #[test]
    fn the_zoom_key_is_a_wayfire_modifier_and_not_the_opacity_one() {
        let (options, selected) = with_current(&ZOOM_KEYS, "<super>", str::to_owned);
        assert_eq!((options.len(), selected.as_str()), (4, "<super>"));
        // Super + Alt belongs to the opacity gesture, so it isn't offered; a file that has it keeps it.
        assert!(options.iter().all(|(value, _)| value != "<super> <alt>"));
        let (options, selected) = with_current(&ZOOM_KEYS, "<super> <alt>", str::to_owned);
        assert_eq!((options.len(), selected.as_str()), (5, "<super> <alt>"));
    }

    fn labels(widget: &gtk::Widget, found: &mut Vec<gtk::Label>) {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            found.push(label.clone());
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            labels(&next, found);
            child = next.next_sibling();
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn what_cant_be_used_is_locked_or_says_why_and_the_keys_are_keycaps() {
        let ini = wayfire::ini_path();
        assert!(ini.starts_with("/tmp"), "not the real {}", ini.display());
        std::fs::create_dir_all(ini.parent().expect("a folder")).unwrap();
        std::fs::write(
            &ini,
            "[core]\nplugins = blur\n[move]\nactivate = <super> BTN_LEFT\n[resize]\nactivate = <super> BTN_RIGHT\n",
        )
        .unwrap();
        gtk::init().expect("a display");
        let page = build();
        let mut all = Vec::new();
        labels(&page, &mut all);
        let text = |wanted: &str| all.iter().find(|label| label.text() == wanted);
        let locked = |wanted: &str| {
            let label = text(wanted).expect(wanted);
            std::iter::successors(
                Some(label.clone().upcast::<gtk::Widget>()),
                gtk::Widget::parent,
            )
            .any(|widget| widget.has_css_class("locked"))
        };
        // Zoom is off, so its key and speed can't be picked; grid is off, and the row says so.
        assert!(locked("Zoom key") && locked("Zoom speed") && !locked("Zoom the screen"));
        assert!(text("It is switched off in this session.").is_some());
        let caps: Vec<_> = all
            .iter()
            .filter(|label| label.has_css_class("keycap"))
            .map(|label| label.text().to_string())
            .collect();
        assert_eq!(caps, ["Super", "Drag", "Super", "Right-drag"]);
    }
}
