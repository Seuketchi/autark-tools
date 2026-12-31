//! Terminal: edits `terminal.toml`, which open terminal windows watch, so a change shows at once. The desktop's own
//! light or dark and accent are on the Appearance pane; this is the terminal's colour theme, font, cursor, window and
//! colours.

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::rc::Rc;
use std::time::Duration;

use autark_common::theme::{self, Design, Palette, Theme};
use gtk::glib::WeakRef;
use gtk::prelude::*;
use toml_edit::DocumentMut;

use crate::{config, ui};

mod picture;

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
const TABS: [(&str, &str); 2] = [("auto", "With two or more"), ("always", "Always")];

/// Widgets a handler reaches without keeping them.
type Weaks<W> = Rc<RefCell<Vec<WeakRef<W>>>>;

/// The sixteen colours of a preset, black … white then the bright ones.
type Sixteen = [&'static str; 16];

/// A value `preset` takes, with what it is previewed by: a copy of the Terminal's own colours (its presets.rs; a test
/// holds the two together).
struct Preset {
    id: &'static str,
    label: &'static str,
    /// For a light terminal, then a dark one.
    sixteen: [Sixteen; 2],
    /// The text, background and cursor of a preset that brings its own, light then dark; the others take the theme's.
    body: Option<[[&'static str; 3]; 2]>,
}

/// iTerm2's own two looks share their sixteen.
const ITERM2: Sixteen = [
    "#000000", "#C91B00", "#00C200", "#C7C400", "#0225C7", "#C930C7", "#00C5C7", "#C7C7C7",
    "#676767", "#FF6E67", "#5FFA68", "#FFFC67", "#6871FF", "#FF77FF", "#60FDFF", "#FFFFFF",
];

const PRESETS: [Preset; 4] = [
    Preset {
        id: "warm",
        label: "Warm",
        sixteen: [
            [
                "#1A1916", "#A94C3E", "#4B714D", "#816421", "#466B93", "#825A87", "#2F7275",
                "#CFC9BE", "#6B665C", "#913A2E", "#3C5D3E", "#6C5116", "#34587E", "#6E4872",
                "#235E5F", "#F2EEE6",
            ],
            [
                "#2E2B26", "#E0806F", "#8DBE8A", "#D8B263", "#7FA6D6", "#C092C6", "#6DBDBE",
                "#D8D2C6", "#99948B", "#EE9A8A", "#A3D0A0", "#E6C77E", "#98BCE6", "#D3A8D8",
                "#88CFCF", "#F4F0E8",
            ],
        ],
        body: None,
    },
    Preset {
        id: "vivid",
        label: "Vivid",
        sixteen: [
            [
                "#141416", "#C52E25", "#177830", "#975A00", "#0064D2", "#A831B7", "#007383",
                "#D1D1D6", "#636366", "#B00011", "#006416", "#804800", "#0040DD", "#9600A5",
                "#005F69", "#F2F2F7",
            ],
            [
                "#2C2C2E", "#FF5F57", "#32D74B", "#FFD60A", "#409CFF", "#DA8FFF", "#40CBE0",
                "#D1D1D6", "#949498", "#FF8A80", "#6FE585", "#FFE566", "#80BFFF", "#E9B8FF",
                "#80E0EE", "#FFFFFF",
            ],
        ],
        body: None,
    },
    Preset {
        id: "cool",
        label: "Cool",
        sixteen: [
            [
                "#171B24", "#A54C57", "#4C7151", "#7F6524", "#486A97", "#805B8A", "#2A727B",
                "#C9CFD9", "#5C6678", "#8F3846", "#3C5D3E", "#695218", "#375782", "#6B4879",
                "#1E5E66", "#EEF1F6",
            ],
            [
                "#2E3440", "#D9868F", "#A3BE8C", "#E5C988", "#88A9D2", "#BE9CC4", "#88C0D0",
                "#D8DEE9", "#8B95A8", "#E8A3AA", "#B9D3A4", "#F0DAA5", "#A6C3E8", "#D2B3D8",
                "#A8D8E5", "#ECEFF4",
            ],
        ],
        body: None,
    },
    Preset {
        id: "iterm2",
        label: "iTerm2",
        sixteen: [ITERM2, ITERM2],
        body: Some([
            ["#000000", "#FFFFFF", "#000000"],
            ["#C7C7C7", "#000000", "#C7C7C7"],
        ]),
    },
];

/// The keys that replace a theme's or a preset's colours.
const CUSTOM: [&str; 4] = ["foreground", "background", "cursor_color", "palette"];

fn custom_colours(document: &DocumentMut) -> bool {
    CUSTOM.iter().any(|key| document.contains_key(key))
}

fn use_theme_colours(document: &mut DocumentMut) {
    remove_colours(document, &CUSTOM);
}

/// Removes `colours`. The comment lines above each stay in the file: over the next key that does, or at its end.
fn remove_colours(document: &mut DocumentMut, colours: &[&str]) {
    let keys: Vec<String> = document.iter().map(|(key, _)| key.to_owned()).collect();
    let mut above = String::new();
    for name in keys {
        let removed = colours.contains(&name.as_str());
        // A table keeps its comments elsewhere, so they are not handed to one.
        if !removed && !document[&name].is_value() {
            continue;
        }
        let Some(mut key) = document.as_table_mut().key_mut(&name) else {
            continue;
        };
        let decor = key.leaf_decor_mut();
        let own = decor.prefix().and_then(|prefix| prefix.as_str());
        if removed {
            above.push_str(own.unwrap_or_default());
            config::remove_in(document, &name);
        } else if !above.is_empty() {
            above.push_str(own.unwrap_or_default());
            decor.set_prefix(std::mem::take(&mut above));
        }
    }
    if !above.is_empty() {
        above.push_str(document.trailing().as_str().unwrap_or_default());
        document.set_trailing(above);
    }
}

/// Changes `terminal.toml`, replacing the file whole. One this makes is 0644, whatever the umask; one that is there
/// keeps its mode.
fn save(change: impl FnOnce(&mut DocumentMut)) -> Result<(), String> {
    let path = config::path("terminal");
    let new = !path.exists();
    config::edit("terminal", change)?;
    if new {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
            .map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

/// Whether the terminal's body is dark: as `scheme` says, or as the desktop is now.
fn dark(scheme: &str, theme: &Theme) -> bool {
    match scheme {
        "light" => false,
        "dark" => true,
        _ => theme.dark(),
    }
}

/// What the terminal paints when a colour is left empty: text, background and cursor. A preset's own, where it has
/// them; else as the terminal picks them (its heading, sidebar and text colours) from the palette of the scheme: the
/// desktop's own, or the light or dark one of the same look and accent.
fn defaults(preset: &str, scheme: &str, theme: &Theme) -> [String; 3] {
    let own = PRESETS
        .iter()
        .find(|offered| offered.id == preset)
        .and_then(|offered| offered.body);
    if let Some(body) = own {
        return body[usize::from(dark(scheme, theme))].map(str::to_owned);
    }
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
    column.append(&ui::title("Terminal", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    let document = config::read("terminal");
    let (shot, repaint) = picture::picture();
    column.append(&shot);
    // Shown while the file has colours of its own, which every change may bring or take.
    let reset = ui::button("Use theme colours instead", |_| {});
    reset.set_visible(custom_colours(&document));
    let report = {
        let status = status.clone();
        // Weak, here and below: a handler that held what it sits in would keep the whole pane after it is replaced.
        let custom = reset.downgrade();
        move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
            if let Some(custom) = custom.upgrade() {
                custom.set_visible(custom_colours(&config::read("terminal")));
            }
            repaint();
        }
    };
    let set = {
        let report = report.clone();
        move |key: &'static str, value: toml_edit::Value| {
            ui::kept(
                save(|document| config::set_in(document, key, value)),
                &report,
            )
        }
    };

    // What the previews and the colour fields go by: the preset and the scheme as last chosen.
    let preset = Rc::new(RefCell::new(
        config::get_str(&document, "preset").unwrap_or_else(|| "warm".into()),
    ));
    let scheme = config::get_str(&document, "scheme").unwrap_or_else(|| "follow".into());
    let shade = Rc::new(RefCell::new(scheme.clone()));
    let theme = Theme::load();
    // The colour fields, once they are built: the rows above them change what they suggest.
    let entries: Weaks<gtk::Entry> = Rc::default();
    let previews: Weaks<gtk::DrawingArea> = Rc::default();
    let suggest = {
        let (preset, shade, theme) = (preset.clone(), shade.clone(), theme.clone());
        let (entries, previews) = (entries.clone(), previews.clone());
        move || {
            let fallbacks = defaults(&preset.borrow(), &shade.borrow(), &theme);
            for (entry, fallback) in entries.borrow().iter().zip(fallbacks) {
                if let Some(entry) = entry.upgrade() {
                    entry.set_placeholder_text(Some(&fallback));
                }
            }
            for preview in previews.borrow().iter().filter_map(WeakRef::upgrade) {
                preview.queue_draw();
            }
        }
    };

    let themes = gtk::FlowBox::builder()
        .column_spacing(12)
        .row_spacing(12)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .homogeneous(true)
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["themes"])
        .build();
    for offered in &PRESETS {
        let area = preview(offered, &shade);
        previews.borrow_mut().push(area.downgrade());
        let button = card(&area, offered.label);
        button.set_widget_name(offered.id);
        button.connect_clicked({
            let (set, suggest, preset) = (set.clone(), suggest.clone(), preset.clone());
            move |button| {
                if set("preset", offered.id.into()) {
                    preset.replace(offered.id.to_owned());
                    if let Some(cards) = button.ancestor(gtk::FlowBox::static_type()) {
                        mark(&cards, offered.id);
                    }
                    suggest();
                }
            }
        });
        themes.append(&button);
        // The card is the control, not the box's cell around it.
        if let Some(cell) = button.parent() {
            cell.set_focusable(false);
        }
    }
    mark(themes.upcast_ref(), &preset.borrow());
    reset.connect_clicked({
        let (report, entries) = (report.clone(), entries.clone());
        move |_| {
            let result = save(use_theme_colours);
            if result.is_ok() {
                for entry in entries.borrow().iter().filter_map(WeakRef::upgrade) {
                    // Not as typed by hand, which would be saved again when the field loses focus.
                    let slot = ui::Slot::default();
                    slot.set(&entry);
                    slot.put_back(|entry: &gtk::Entry| entry.set_text(""));
                    entry.remove_css_class("invalid");
                }
            }
            report(result);
        }
    });
    let chooser = ui::section("Colour theme", None, &themes);
    // The design's button beside the heading.
    chooser
        .first_child()
        .and_downcast::<gtk::Box>()
        .expect("a section's heading line")
        .append(&reset);
    column.append(&chooser);

    let look = ui::group();
    look.append(&ui::row(
        "Colours",
        Some("Light or dark for the terminal's body, whatever the desktop is"),
        &ui::segmented(&SCHEMES, &scheme, {
            let (set, suggest, shade) = (set.clone(), suggest.clone(), shade.clone());
            move |scheme| {
                shade.replace(scheme.to_owned());
                suggest();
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
        None,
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
        None,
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
    look.append(&slider_row(
        "Opacity",
        Some("Below 100% the desktop shows through. Needs Blur on and Increase contrast off."),
        config::get_float(&document, "opacity")
            .unwrap_or(1.0)
            .clamp(0.5, 1.0),
        (0.5, 1.0, 0.05),
        |opacity| format!("{}%", (opacity * 100.0).round()),
        {
            let set = set.clone();
            move |opacity| set("opacity", ((opacity * 20.0).round() / 20.0).into())
        },
    ));
    let follows = gtk::Label::new(Some("Dark mode and the accent colour follow Appearance"));
    column.append(&ui::section("Look", Some(&follows), &look));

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

    let window = ui::group();
    let tabs = config::get_str(&document, "tabs").unwrap_or_else(|| "auto".into());
    window.append(&ui::row(
        "Tab bar",
        None,
        &ui::segmented(&TABS, &tabs, {
            let set = set.clone();
            move |tabs| set("tabs", tabs.into())
        }),
    ));
    window.append(&ui::row(
        "Status bar",
        Some("Folder, git branch, and how the last command ended"),
        &ui::switch(
            config::get_bool(&document, "status_bar").unwrap_or(false),
            {
                let set = set.clone();
                move |on| set("status_bar", on.into())
            },
        ),
    ));
    column.append(&ui::section("Window", None, &window));

    let colours = ui::group();
    let fallbacks = defaults(&preset.borrow(), &scheme, &theme);
    let fields: Vec<(&'static str, gtk::Entry)> = COLOURS
        .iter()
        .zip(fallbacks)
        .map(|(&(key, label), fallback)| {
            let entry = ui::field(&config::get_str(&document, key).unwrap_or_default(), 10, {
                let report = report.clone();
                move |text| {
                    let text = text.trim();
                    if text.is_empty() {
                        report(save(|document| remove_colours(document, &[key])));
                        return true;
                    }
                    if gtk::gdk::RGBA::parse(text).is_err() {
                        return false;
                    }
                    report(save(|document| config::set_in(document, key, text)));
                    true
                }
            });
            entry.set_placeholder_text(Some(&fallback));
            entry.set_has_frame(false);
            let field = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            field.add_css_class("colour-field");
            field.append(&swatch(&entry));
            field.append(&entry);
            colours.append(&ui::row(label, None, &field));
            (key, entry)
        })
        .collect();
    *entries.borrow_mut() = fields.iter().map(|(_, entry)| entry.downgrade()).collect();
    let section = gtk::Box::new(gtk::Orientation::Vertical, 8);
    section.append(&colours);
    section.append(&ui::note(
        "The sixteen colours can be set with the palette key in terminal.toml.",
    ));
    let empty = gtk::Label::new(Some("Leave a field empty to use the colour theme's colour"));
    column.append(&ui::section("Colours", Some(&empty), &section));
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// A preset's sixteen colours in two rows of eight, on the body they are painted on.
fn preview(preset: &'static Preset, scheme: &Rc<RefCell<String>>) -> gtk::DrawingArea {
    const SWATCH: i32 = 13;
    const GAP: i32 = 2;
    const PAD: i32 = 8;
    const WIDE: i32 = 8 * SWATCH + 7 * GAP;
    let area = gtk::DrawingArea::builder()
        .content_width(WIDE + 2 * PAD)
        .content_height(2 * SWATCH + GAP + 2 * PAD)
        .build();
    let scheme = scheme.clone();
    area.set_draw_func(move |_, cr, width, height| {
        let left = (width - WIDE) / 2;
        let top = (height - 2 * SWATCH - GAP) / 2;
        let look = theme::look();
        let scheme = scheme.borrow();
        theme::set_source(cr, &defaults(preset.id, &scheme, &look.theme)[1], 1.0);
        let _ = cr.paint();
        let sixteen = preset.sixteen[usize::from(dark(&scheme, &look.theme))];
        for (index, hex) in sixteen.iter().enumerate() {
            let at = |from: i32, step: usize| f64::from(from + step as i32 * (SWATCH + GAP));
            let [r, g, b] = theme::rgb(hex);
            cr.set_source_rgb(r, g, b);
            cr.rectangle(
                at(left, index % 8),
                at(top, index / 8),
                SWATCH.into(),
                SWATCH.into(),
            );
            let _ = cr.fill();
        }
    });
    theme::redraw_on_change(&area);
    area
}

/// A card: the preview in a rounded frame with the preset's name below.
fn card(face: &gtk::DrawingArea, label: &str) -> gtk::Button {
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame.add_css_class("card-face");
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.append(face);
    let text = gtk::Label::new(Some(label));
    text.add_css_class("card-label");
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
    inner.append(&frame);
    inner.append(&text);
    let button = gtk::Button::builder()
        .child(&inner)
        .css_classes(["card"])
        .build();
    ui::name(&button, &format!("{label} colour theme"));
    button
}

/// Rings the card named `chosen`, of those in `cards`, and says to a screen reader that it is pressed.
fn mark(cards: &gtk::Widget, chosen: &str) {
    let cells = std::iter::successors(cards.first_child(), |cell| cell.next_sibling());
    for button in cells.filter_map(|cell| cell.first_child()) {
        let on = button.widget_name() == chosen;
        if on {
            button.add_css_class("picked");
        } else {
            button.remove_css_class("picked");
        }
        button.update_state(&[gtk::accessible::State::Pressed(if on {
            gtk::AccessibleTristate::True
        } else {
            gtk::AccessibleTristate::False
        })]);
    }
}

/// The colour a field holds, or suggests, as a square before it.
fn swatch(entry: &gtk::Entry) -> gtk::DrawingArea {
    const SIDE: i32 = 16;
    let area = gtk::DrawingArea::builder()
        .content_width(SIDE)
        .content_height(SIDE)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let field = entry.downgrade();
    area.set_draw_func(move |_, cr, width, height| {
        let Some(entry) = field.upgrade() else {
            return;
        };
        let typed = entry.text();
        let colour = if typed.is_empty() {
            entry.placeholder_text().unwrap_or_default()
        } else {
            typed
        };
        let (wide, high) = (f64::from(width), f64::from(height));
        cr.rectangle(0.5, 0.5, wide - 1.0, high - 1.0);
        if let Ok(rgba) = gtk::gdk::RGBA::parse(colour.as_str()) {
            cr.set_source_color(&rgba);
            let _ = cr.fill_preserve();
        }
        theme::set_source(cr, &theme::look().palette.text, 0.35);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    });
    theme::redraw_on_change(&area);
    let again = area.clone();
    entry.connect_changed(move |_| again.queue_draw());
    let again = area.clone();
    entry.connect_placeholder_text_notify(move |_| again.queue_draw());
    area
}

/// A slider with its value beside it, writing 250 ms after it stops moving.
fn slider_row(
    label: &str,
    note: Option<&str>,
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
    ui::row(label, note, &line)
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;

    use autark_common::theme::{Design, Mode, Theme};
    use gtk::prelude::*;
    use toml_edit::DocumentMut;

    use super::{PRESETS, Preset, build, custom_colours, defaults, save, use_theme_colours};
    use crate::config;
    use crate::ui::tests::tree::unnamed;

    #[test]
    fn a_preset_with_a_body_of_its_own_suggests_that() {
        let light = frost(Mode::Light);
        assert_eq!(
            defaults("iterm2", "follow", &light),
            ["#000000", "#FFFFFF", "#000000"]
        );
        assert_eq!(
            defaults("iterm2", "dark", &light),
            ["#C7C7C7", "#000000", "#C7C7C7"]
        );
        assert_eq!(
            defaults("iterm2", "light", &frost(Mode::Dark)),
            ["#000000", "#FFFFFF", "#000000"]
        );
    }

    /// The page, in a throwaway HOME. Run it in the look harness's headless session (tests/look/session.sh):
    /// `cargo test -p autark-settings terminal -- --ignored`.
    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_page_offers_the_presets_and_drops_custom_colours_only_when_asked() {
        let path = config::path("terminal");
        assert!(
            std::env::var("HOME").is_ok_and(|home| home.starts_with("/tmp"))
                && path.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            path.display()
        );
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mine = "# mine\nmystery = 1\npreset = \"cool\"\n";
        std::fs::write(&path, format!("{mine}background = \"#101010\"\n")).unwrap();
        gtk::init().expect("a display");
        crate::load_css();
        let page = build();
        let holder = gtk::Window::new();
        holder.set_default_size(708, 700);
        holder.set_child(Some(&page));
        holder.present();
        let context = gtk::glib::MainContext::default();
        let settle = || while context.iteration(false) {};
        settle();
        assert_eq!(unnamed(page.upcast_ref()), Vec::<String>::new());

        let labels: Vec<String> = all::<gtk::Label>(page.upcast_ref())
            .iter()
            .map(|label| label.text().into())
            .collect();
        for (label, _) in crate::panes::INDEX
            .iter()
            .filter(|(_, pane)| *pane == "terminal")
        {
            assert!(labels.iter().any(|shown| shown == label), "{label}");
        }
        let cards: Vec<gtk::Button> = all::<gtk::Button>(page.upcast_ref())
            .into_iter()
            .filter(|button| button.has_css_class("card"))
            .collect();
        let picked = || -> Vec<bool> {
            cards
                .iter()
                .map(|card| card.has_css_class("picked"))
                .collect()
        };
        assert_eq!(picked(), [false, false, true, false], "cool of four");
        let reset = all::<gtk::Button>(page.upcast_ref())
            .into_iter()
            .find(|button| button.label().as_deref() == Some("Use theme colours instead"))
            .expect("the button");
        assert!(reset.is_mapped(), "the file has a background of its own");

        cards[3].emit_clicked();
        settle();
        assert_eq!(picked(), [false, false, false, true]);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\nmystery = 1\npreset = \"iterm2\"\nbackground = \"#101010\"\n",
            "choosing a theme leaves the colours of one's own"
        );
        let entries = || all::<gtk::Entry>(page.upcast_ref());
        let suggested = || -> Vec<String> {
            entries()
                .iter()
                .filter_map(|entry| entry.placeholder_text().map(String::from))
                .collect()
        };
        let toggle = |label: &str| {
            all::<gtk::ToggleButton>(page.upcast_ref())
                .into_iter()
                .find(|button| button.label().as_deref() == Some(label))
                .expect(label)
                .set_active(true);
        };
        for (scheme, body) in [("Light", "#FFFFFF"), ("Dark", "#000000")] {
            toggle(scheme);
            assert_eq!(suggested()[1], body, "iTerm2's {scheme} body");
        }

        reset.emit_clicked();
        settle();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\nmystery = 1\npreset = \"iterm2\"\nscheme = \"dark\"\n"
        );
        assert!(!reset.is_mapped(), "nothing custom is left");
        assert!(entries().iter().all(|entry| entry.text().is_empty()));

        // What the other controls write, under the names the terminal reads.
        toggle("Always");
        all::<gtk::Switch>(page.upcast_ref())
            .last()
            .expect("Status bar")
            .set_active(true);
        all::<gtk::Scale>(page.upcast_ref())
            .iter()
            .find(|scale| scale.adjustment().lower() == 0.5)
            .expect("Opacity")
            .set_value(0.8);
        // The slider writes once it rests.
        crate::ui::flush_pending();
        let written = std::fs::read_to_string(&path).unwrap();
        for line in [
            "scheme = \"dark\"",
            "tabs = \"always\"",
            "status_bar = true",
            "opacity = 0.8",
        ] {
            assert!(
                written.lines().any(|found| found == line),
                "{line}: {written}"
            );
        }

        // A file that can't be saved: nothing shows as chosen or removed that is not.
        std::fs::write(&path, "background = = 1\n").unwrap();
        entries()[0].set_text("#202020");
        cards[0].emit_clicked();
        reset.emit_clicked();
        assert_eq!(
            picked(),
            [false, false, false, true],
            "iTerm2 is still the one"
        );
        assert_eq!(
            entries()[0].text(),
            "#202020",
            "the field is left as it was"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "background = = 1\n"
        );

        // The previews fit half a screen: two to a line, inside the narrowest pane's 300 px.
        let least = all::<gtk::FlowBox>(page.upcast_ref())[0]
            .measure(gtk::Orientation::Horizontal, -1)
            .0;
        assert!(least <= 300, "{least}");

        holder.close();

        // The pane is built again each time it is opened: one let go of must take all that is in it.
        std::fs::write(&path, "# head\nforeground = \"#101010\"\n").unwrap();
        let spare = build();
        let held: Vec<(String, gtk::glib::WeakRef<gtk::Widget>)> = all::<gtk::Widget>(&spare)
            .into_iter()
            .map(|widget| (widget.type_().name().to_owned(), widget.downgrade()))
            .collect();
        // A field cleared by hand takes its colour and leaves the lines above it.
        let field = all::<gtk::Entry>(&spare).into_iter().next().expect("Text");
        field.set_text("");
        field.emit_activate();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# head\n");
        drop((spare, field));
        settle();
        let left: Vec<&str> = held
            .iter()
            .filter(|(_, widget)| widget.upgrade().is_some())
            .map(|(name, _)| name.as_str())
            .collect();
        assert!(left.is_empty(), "{} still held: {left:?}", left.len());
    }

    /// Every `W` under `root`, in the order shown.
    fn all<W: IsA<gtk::Widget>>(root: &gtk::Widget) -> Vec<W> {
        let mut found: Vec<W> = root.clone().downcast::<W>().into_iter().collect();
        let mut child = root.first_child();
        while let Some(next) = child {
            found.extend(all::<W>(&next));
            child = next.next_sibling();
        }
        found
    }

    #[test]
    fn custom_colours_are_seen_and_only_they_are_removed() {
        let document = |text: &str| text.parse::<DocumentMut>().unwrap();
        assert!(!custom_colours(&document(
            "preset = \"cool\"\nmystery = 1\n"
        )));
        for line in [
            "foreground = \"#111111\"",
            "background = \"#111111\"",
            "cursor_color = \"#111111\"",
            "palette = [\"#000000\"]",
        ] {
            assert!(custom_colours(&document(line)), "{line}");
        }
        let mut file = document(
            "# mine\nmystery = 1 # why\nforeground = \"#111111\"\nbackground = \"#222222\"\n\
             cursor_color = \"#333333\"\npalette = [\"#000000\"]\n# last\npreset = \"cool\"\n",
        );
        use_theme_colours(&mut file);
        assert_eq!(
            file.to_string(),
            "# mine\nmystery = 1 # why\n# last\npreset = \"cool\"\n"
        );

        // The lines above a colour, the file's heading and options commented out among them, are not the colour's.
        let removed = |text: &str| {
            let mut file = text.parse::<DocumentMut>().unwrap();
            use_theme_colours(&mut file);
            file.to_string()
        };
        assert_eq!(
            removed(
                "# My terminal\n\n# opacity = 0.9\nforeground = \"#111111\"\nbackground = \"#222222\"\n\
                 # mine\nmystery = 1\ncursor_color = \"#333333\"\n# from a friend\n\
                 palette = [\"#000000\"]\n# the end\n"
            ),
            "# My terminal\n\n# opacity = 0.9\n# mine\nmystery = 1\n# from a friend\n# the end\n",
            "over the next key that stays, else at the end"
        );
        assert_eq!(
            removed("# head\nforeground = \"#111111\"\n\n[own]\na = 1\n"),
            "\n[own]\na = 1\n# head\n",
            "a table is no place for them"
        );
    }

    /// It runs again in a child process with its own config folder and a umask that would make a private file.
    #[test]
    fn a_save_replaces_the_file_whole_keeps_what_was_there_and_a_new_one_is_0644() {
        const CHILD: &str = "AUTARK_TERMINAL_TEST_HOME";
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("autark-terminal-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "panes::terminal::tests::a_save_replaces_the_file_whole_keeps_what_was_there_and_a_new_one_is_0644",
                ])
                .env(CHILD, "1")
                .env("XDG_CONFIG_HOME", &home)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let said = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && said.contains("1 passed"),
                "{said}"
            );
            return;
        }
        // SAFETY: the child runs only this test.
        unsafe { libc::umask(0o077) };
        let path = config::path("terminal");
        let preset = |name: &str| {
            let name = name.to_owned();
            save(move |file| config::set_in(file, "preset", name))
        };
        preset("cool").unwrap();
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o644, "a new file");

        let before = "# mine\nmystery = 1\npreset = \"warm\" # note\n";
        std::fs::write(&path, before).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut old = std::fs::File::open(&path).unwrap();
        preset("vivid").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\nmystery = 1\npreset = \"vivid\" # note\n"
        );
        assert_eq!(mode(&path), 0o600, "one that was there keeps its mode");
        // Who had the old file open still reads all of it: it was replaced, not written over.
        let mut held = String::new();
        old.read_to_string(&mut held).unwrap();
        assert_eq!(held, before);
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["terminal.toml"], "nothing left behind");
    }

    #[test]
    fn the_previews_are_the_terminals_own_colours() {
        let source = include_str!("../../../autark-terminal/src/presets.rs");
        for Preset {
            id,
            sixteen: sets,
            body,
            ..
        } in PRESETS
        {
            for (mode, sixteen) in ["LIGHT", "DARK"].into_iter().zip(sets) {
                let start = format!("const {}_{mode}: [&str; 16] = [", id.to_uppercase());
                let (_, rest) = source.split_once(&start).expect(&start);
                let block = rest.split_once("];").expect("the end of the table").0;
                let own: Vec<&str> = block.split('"').skip(1).step_by(2).collect();
                assert_eq!(own, sixteen, "{id} {mode}");
            }
            for (dark, [text, background, cursor]) in body
                .into_iter()
                .flat_map(|body| [false, true].into_iter().zip(body))
            {
                let arm = format!(
                    "(Self::Iterm2, {dark}) => Some([\"{text}\", \"{background}\", \"{cursor}\"])"
                );
                assert!(source.contains(&arm), "{arm}");
            }
        }
    }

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
            defaults("warm", "follow", &frost(Mode::Light)),
            ["#151E1B", "#F2F4F3", "#17201D"]
        );
        assert_eq!(
            defaults(
                "warm",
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
        assert_eq!(defaults("warm", "dark", &light_desktop)[1], "#1B2330");
        assert_eq!(defaults("warm", "light", &frost(Mode::Dark))[1], "#F2F4F3");
        assert_eq!(defaults("warm", "follow", &frost(Mode::Dark))[1], "#1B2330");
    }
}
