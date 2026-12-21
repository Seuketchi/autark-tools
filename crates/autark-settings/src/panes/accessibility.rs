//! Accessibility: bigger text and pointer, more contrast, less motion, and the screen magnifier. Text size, contrast and
//! motion are `theme.toml`, the same keys as Appearance (every app restyles live); the pointer is Wayfire's `cursor_size`.

use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;

use crate::wayfire::{self, Ini};
use crate::{config, ui};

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
/// What the grid plugin binds, with what each does.
const GRID_KEYS: [(&str, &str); 6] = [
    ("slot_l", "Fill the left half"),
    ("slot_r", "Fill the right half"),
    ("slot_t", "Fill the top half"),
    ("slot_b", "Fill the bottom half"),
    ("slot_c", "Fill the screen"),
    ("restore", "Back to the size it was"),
];

const TEXT_SIZES: [(&str, &str); 3] = [("100", "Normal"), ("115", "Large"), ("130", "Larger")];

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

    let theme = config::read("theme");
    let seeing = ui::group();
    let size = config::get_int(&theme, "text_size")
        .unwrap_or(100)
        .to_string();
    seeing.append(&ui::row(
        "Text size",
        Some("For every Autark app"),
        &ui::segmented(&TEXT_SIZES, &size, {
            let report = report.clone();
            move |size| {
                report(config::edit("theme", |document| {
                    config::set_in(document, "text_size", size.parse::<i64>().unwrap_or(100))
                }))
            }
        }),
    ));
    for (key, label, note) in [
        (
            "contrast",
            "Increase contrast",
            "Darker text and firmer borders",
        ),
        ("reduce_motion", "Reduce motion", "No sliding or fading"),
    ] {
        let report = report.clone();
        let switch = ui::switch(config::get_bool(&theme, key).unwrap_or(false), move |on| {
            ui::kept(
                config::edit("theme", |document| config::set_in(document, key, on)),
                &*report,
            )
        });
        seeing.append(&ui::row(label, Some(note), &switch));
    }

    let cursor: f64 = Ini::parse(&std::fs::read_to_string(wayfire::ini_path()).unwrap_or_default())
        .get("input", "cursor_size")
        .or_else(|| wayfire::get("input/cursor_size"))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(24.0);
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
            let (report, shown) = (report.clone(), shown.clone());
            move |size| {
                let size = size.round() as i64;
                shown.set_label(&format!("{size} px"));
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

    let ini = Ini::parse(&std::fs::read_to_string(wayfire::ini_path()).unwrap_or_default());
    // What the file says, else what Wayfire runs with.
    let option = |section: &str, key: &str| {
        ini.get(section, key)
            .or_else(|| wayfire::get(&format!("{section}/{key}")))
    };
    column.append(&ui::section(
        "Magnifier and windows",
        None,
        &magnifier(&option, report.clone()),
    ));
    column.append(&ui::section(
        "Move windows without the mouse",
        None,
        &window_keys(&option),
    ));
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// The magnifier is Wayfire's `zoom` plugin: on or off (it is in `core/plugins` or not), the key held while scrolling, and
/// how far each scroll step zooms.
fn magnifier(
    option: &impl Fn(&str, &str) -> Option<String>,
    report: Rc<dyn Fn(Result<(), String>)>,
) -> gtk::Box {
    let group = ui::group();
    let on = wayfire::plugin_in_ini("zoom").unwrap_or_else(|| wayfire::has_plugin("zoom"));

    let current = option("zoom", "modifier").unwrap_or_else(|| "<super>".into());
    let keys = word_choice(&ZOOM_KEYS, &current, |value| value.to_owned(), {
        let report = report.clone();
        move |value| report(wayfire::set(&[("zoom/modifier", value.to_owned())]))
    });
    keys.update_property(&[gtk::accessible::Property::Label("Key held to zoom")]);

    let speed = option("zoom", "speed").unwrap_or_else(|| "0.01".into());
    let speeds = word_choice(&ZOOM_SPEEDS, &speed, same_number, {
        let report = report.clone();
        move |value| report(wayfire::set(&[("zoom/speed", value.to_owned())]))
    });
    speeds.update_property(&[gtk::accessible::Property::Label("Zoom speed")]);

    let switch = ui::switch(on, {
        let (keys, speeds) = (keys.clone(), speeds.clone());
        move |on| {
            let kept = ui::kept(wayfire::set_plugin("zoom", on), &*report);
            if kept {
                keys.set_sensitive(on);
                speeds.set_sensitive(on);
            }
            kept
        }
    });
    switch.update_property(&[gtk::accessible::Property::Label("Zoom the screen")]);
    keys.set_sensitive(on);
    speeds.set_sensitive(on);
    group.append(&ui::row(
        "Zoom the screen",
        Some("Hold the key and scroll the mouse wheel or two fingers"),
        &switch,
    ));
    group.append(&ui::row("Zoom key", None, &keys));
    group.append(&ui::row("Zoom speed", None, &speeds));
    group
}

/// Wayfire has no plugin for moving a window by key to anywhere; its `grid` plugin snaps it to a half, the middle or back,
/// and the mouse moves it freely. So the keys are shown as the file has them.
fn window_keys(option: &impl Fn(&str, &str) -> Option<String>) -> gtk::Box {
    let group = ui::group();
    let grid = wayfire::plugin_in_ini("grid").unwrap_or_else(|| wayfire::has_plugin("grid"));
    if grid {
        for (key, what) in GRID_KEYS {
            let keys = ui::value(&option("grid", key).map_or_else(
                || "Not set".to_owned(),
                |binding| wayfire::describe_binding(&binding),
            ));
            keys.set_wrap(true);
            group.append(&ui::row(what, None, &keys));
        }
    } else {
        group.append(&ui::row(
            "Snap windows with the keyboard",
            Some("Wayfire's grid plugin isn't on"),
            &ui::value("Not available"),
        ));
    }
    for (section, what) in [
        ("move", "Move with the mouse"),
        ("resize", "Resize with the mouse"),
    ] {
        let keys = option(section, "activate").map_or_else(
            || "Not set".to_owned(),
            |binding| wayfire::describe_binding(&binding),
        );
        group.append(&ui::row(what, None, &ui::value(&keys)));
    }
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
}
