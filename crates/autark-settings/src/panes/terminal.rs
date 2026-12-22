//! Terminal: edits `terminal.toml`, which open terminal windows watch, so a change shows at once. The desktop's own
//! light or dark and accent are on the Appearance pane; this is the terminal's font, cursor and colours.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use autark_common::theme::{Design, Palette, Theme};
use gtk::prelude::*;

use crate::{config, ui};

const SCHEMES: [(&str, &str); 3] = [
    ("follow", "Match the desktop"),
    ("light", "Light"),
    ("dark", "Dark"),
];
const CURSORS: [(&str, &str); 3] = [
    ("block", "Block"),
    ("bar", "Bar"),
    ("underline", "Underline"),
];
const FONTS: [(&str, &str); 2] = [
    ("Geist Mono", "Geist Mono"),
    ("monospace", "System monospace"),
];
const SCROLLBACK: [(&str, &str); 4] = [
    ("1000", "1,000 lines"),
    ("10000", "10,000 lines"),
    ("100000", "100,000 lines"),
    ("0", "None"),
];
const COLOURS: [(&str, &str); 3] = [
    ("foreground", "Text"),
    ("background", "Background"),
    ("cursor_color", "Cursor"),
];

/// What the terminal paints when a colour is left empty: text, background and cursor, as the terminal picks them
/// (its heading, sidebar and text colours) from the palette of the scheme: the desktop's own, or the light or dark
/// one of the same look and accent.
fn defaults(scheme: &str, theme: &Theme) -> [String; 3] {
    let palette = match scheme {
        "light" | "dark" => {
            let dark = scheme == "dark";
            match theme.design {
                Design::Linen => Palette::linen(dark, &theme.accent, theme.contrast),
                Design::Frost => Palette::frost(dark, &theme.accent, theme.contrast, theme.blur),
            }
        }
        _ => theme.palette(),
    };
    [palette.heading, palette.sidebar, palette.text]
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title(
        "Terminal",
        Some("Dark mode and the accent colour follow Appearance; the rest is here."),
    ));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    let document = config::read("terminal");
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
                config::edit("terminal", |document| config::set_in(document, key, value)),
                &report,
            )
        }
    };

    let look = ui::group();
    let scheme = config::get_str(&document, "scheme").unwrap_or_else(|| "follow".into());
    let theme = Theme::load();
    // The colour fields, once they are built: the scheme row is above them and changes what they suggest.
    let entries: Rc<RefCell<Vec<gtk::Entry>>> = Rc::default();
    look.append(&ui::row(
        "Colours",
        Some("Light or dark for the terminal's body, whatever the desktop is"),
        &ui::segmented(&SCHEMES, &scheme, {
            let set = set.clone();
            let entries = entries.clone();
            let theme = theme.clone();
            move |scheme| {
                for (entry, fallback) in entries.borrow().iter().zip(defaults(scheme, &theme)) {
                    entry.set_placeholder_text(Some(&fallback));
                }
                set("scheme", scheme.into())
            }
        }),
    ));
    let font = config::get_str(&document, "font").unwrap_or_else(|| "Geist Mono".into());
    look.append(&ui::row(
        "Font",
        None,
        &ui::choice(&FONTS, &font, {
            let set = set.clone();
            move |font| set("font", font.into())
        }),
    ));
    look.append(&slider_row(
        "Text size",
        config::get_float(&document, "font_size")
            .unwrap_or(13.0)
            .clamp(8.0, 32.0),
        (8.0, 32.0, 1.0),
        |size| format!("{} px", size.round()),
        {
            let set = set.clone();
            move |size| set("font_size", size.round().into())
        },
    ));
    look.append(&slider_row(
        "Line spacing",
        config::get_float(&document, "line_height")
            .unwrap_or(1.0)
            .clamp(1.0, 2.0),
        (1.0, 2.0, 0.05),
        |height| format!("{height:.2}"),
        {
            let set = set.clone();
            move |height| set("line_height", ((height * 20.0).round() / 20.0).into())
        },
    ));
    column.append(&ui::section("Look", None, &look));

    let cursor = ui::group();
    let shape = config::get_str(&document, "cursor").unwrap_or_else(|| "block".into());
    cursor.append(&ui::row(
        "Shape",
        None,
        &ui::segmented(&CURSORS, &shape, {
            let set = set.clone();
            move |shape| set("cursor", shape.into())
        }),
    ));
    cursor.append(&ui::row(
        "Blink",
        None,
        &ui::switch(
            config::get_bool(&document, "cursor_blink").unwrap_or(false),
            {
                let set = set.clone();
                move |on| set("cursor_blink", on.into())
            },
        ),
    ));
    let kept = config::get_int(&document, "scrollback")
        .unwrap_or(10_000)
        .to_string();
    // A count set by hand shows as itself, not as 1,000.
    let own = format!("{kept} lines");
    let mut scrollback = SCROLLBACK.to_vec();
    if !SCROLLBACK.iter().any(|(value, _)| *value == kept) {
        scrollback.push((kept.as_str(), own.as_str()));
    }
    cursor.append(&ui::row(
        "Scrollback",
        Some("Lines kept above the screen"),
        &ui::choice(&scrollback, &kept, {
            let set = set.clone();
            move |lines| set("scrollback", lines.parse::<i64>().unwrap_or(10_000).into())
        }),
    ));
    column.append(&ui::section("Cursor and history", None, &cursor));

    let colours = ui::group();
    let fallbacks = defaults(&scheme, &theme);
    let fields: Vec<(&'static str, gtk::Entry)> = COLOURS
        .iter()
        .zip(fallbacks)
        .map(|(&(key, label), fallback)| {
            let entry = ui::field(&config::get_str(&document, key).unwrap_or_default(), 10, {
                let report = report.clone();
                move |text| {
                    let text = text.trim();
                    if text.is_empty() {
                        report(config::edit("terminal", |document| {
                            config::remove_in(document, key)
                        }));
                        return true;
                    }
                    if gtk::gdk::RGBA::parse(text).is_err() {
                        return false;
                    }
                    report(config::edit("terminal", |document| {
                        config::set_in(document, key, text)
                    }));
                    true
                }
            });
            entry.set_placeholder_text(Some(&fallback));
            colours.append(&ui::row(label, None, &entry));
            (key, entry)
        })
        .collect();
    *entries.borrow_mut() = fields.iter().map(|(_, entry)| entry.clone()).collect();
    let reset = ui::button("Use the theme's colours", move |_| {
        for (key, entry) in &fields {
            entry.set_text("");
            entry.remove_css_class("invalid");
            report(config::edit("terminal", |document| {
                config::remove_in(document, key)
            }));
        }
    });
    colours.append(&ui::row("Reset", Some("Leave a field empty to use the theme's colour; the sixteen colours can be set with the palette key in terminal.toml"), &reset));
    column.append(&ui::section("Colours", None, &colours));
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// A slider with its value beside it, writing 250 ms after it stops moving.
fn slider_row(
    label: &str,
    value: f64,
    (min, max, step): (f64, f64, f64),
    show: impl Fn(f64) -> String + 'static,
    write: impl Fn(f64) -> bool + Clone + 'static,
) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let shown = gtk::Label::new(Some(&show(value)));
    shown.add_css_class("value");
    shown.set_width_chars(6);
    shown.set_xalign(1.0);
    let debounce = ui::Debounce::saving();
    line.append(&ui::slider(min, max, step, value, "", "", {
        let shown = shown.clone();
        move |value| {
            shown.set_label(&show(value));
            let write = write.clone();
            debounce.run(Duration::from_millis(250), move || write(value));
        }
    }));
    line.append(&shown);
    ui::row(label, None, &line)
}

#[cfg(test)]
mod tests {
    use autark_common::theme::{Design, Mode, Theme};

    use super::defaults;

    fn frost(mode: Mode) -> Theme {
        Theme {
            design: Design::Frost,
            theme: mode,
            ..Theme::default()
        }
    }

    /// The field from the issue: under Frost the suggestions were Linen's (#3E3A34 on #EFECE5).
    #[test]
    fn the_colours_suggested_are_the_current_looks() {
        assert_eq!(
            defaults("follow", &frost(Mode::Light)),
            ["#1D1D1F", "#E8E8E8", "#1D1D1F"]
        );
        assert_eq!(
            defaults(
                "follow",
                &Theme {
                    theme: Mode::Light,
                    ..Theme::default()
                }
            ),
            ["#3E3A34", "#EFECE5", "#24221E"],
            "Linen's are still Linen's"
        );
    }

    #[test]
    fn a_scheme_of_its_own_suggests_its_own() {
        let light_desktop = frost(Mode::Light);
        assert_eq!(defaults("dark", &light_desktop)[1], "#2C2C2E");
        assert_eq!(defaults("light", &frost(Mode::Dark))[1], "#E8E8E8");
        assert_eq!(defaults("follow", &frost(Mode::Dark))[1], "#2C2C2E");
    }
}
