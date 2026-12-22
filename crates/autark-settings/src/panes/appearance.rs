//! Appearance: edits `theme.toml`, which every Autark tool and the wallpaper watch, and passes the theme on to
//! other GTK apps through their `settings.ini`. The pane follows the file too, so an edit by hand shows here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::theme::{
    self, ACCENTS, Controls, Design, FROST_ACCENTS, Look, Mode, Palette, Theme,
};
use autark_common::wallpaper::{self, SCENES};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::{config, ui, wayfire};

/// The theme cards' colours: ground, bar and window, as in the design.
const LIGHT_CARD: [&str; 3] = ["#F6F4EF", "#E2DDD3", "#FFFFFF"];
const DARK_CARD: [&str; 3] = ["#1A1916", "#26241F", "#2E2B26"];
const THEMES: [(&str, &str); 3] = [("light", "Light"), ("dark", "Dark"), ("auto", "Auto")];
const SIZES: [(&str, &str); 3] = [("100", "Default"), ("115", "Larger"), ("130", "Largest")];
pub(super) const SIZE_NOTE: &str = "For Autark and other GTK apps";
/// The switches Appearance and Accessibility both show: key in `theme.toml`, name and note.
pub(super) const SWITCHES: [(&str, &str, &str); 2] = [
    (
        "reduce_motion",
        "Reduce motion",
        "No magnifying dock, sliding panels, fades or window effects",
    ),
    (
        "contrast",
        "Increase contrast",
        "A high-contrast Linen: darker text and borders",
    ),
];
const FONTS: [(&str, &str); 2] = [("Geist", "Geist"), ("Inter", "Inter")];
const LOOKS: [(&str, &str); 2] = [("linen", "Linen"), ("frost", "Frost")];
const CONTROLS: [(&str, &str); 2] = [
    ("dots", "Dots at the left"),
    ("quiet", "Quiet buttons at the right"),
];
const PICTURE: &str = "picture";
/// A little smaller than the design's 140 by 80, so the picture card fits beside the four scenes.
const WALL: (i32, i32) = (128, 73);

struct Appearance {
    /// Each card or dot with the value it stands for, to mark the chosen one.
    looks: Vec<(&'static str, gtk::Button)>,
    themes: Vec<(&'static str, gtk::Button)>,
    /// The accent dots, which are the chosen look's own: Linen's six or Frost's nine.
    accents: RefCell<Vec<(&'static str, gtk::Button)>>,
    accent_dots: gtk::Box,
    accent_design: Cell<Option<Design>>,
    /// The rows that only the Frost look reads, dimmed in Linen.
    frost_group: gtk::Box,
    walls: Vec<(&'static str, gtk::Button)>,
    accent_label: gtk::Label,
    /// The picture card's face, which shows the chosen picture.
    picture: gtk::Picture,
    status: gtk::Label,
    /// Set while the controls are moved to match the file, so that isn't written back.
    syncing: std::cell::Cell<bool>,
    switches: RefCell<Vec<(&'static str, gtk::Switch)>>,
    /// Whether Wayfire has its blur plugin; if not, the Blur switch shows off and can't be turned on.
    blur_available: Cell<bool>,
    choices: RefCell<Vec<(&'static str, gtk::DropDown)>>,
    /// Watches `nightlight.toml` for the note under Theme.
    night_monitor: RefCell<Option<gio::FileMonitor>>,
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Appearance", None));
    let look = theme::look();
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    let accent_label = ui::note("");
    let picture = gtk::Picture::new();
    picture.set_content_fit(gtk::ContentFit::Cover);
    let pane = Rc::new_cyclic(|pane: &std::rc::Weak<Appearance>| {
        let themes = THEMES
            .iter()
            .map(|&(id, label)| {
                let face = gtk::DrawingArea::builder()
                    .content_width(140)
                    .content_height(88)
                    .build();
                face.set_draw_func(move |_, cr, width, height| {
                    draw_theme(cr, id, f64::from(width), f64::from(height))
                });
                theme::redraw_on_change(&face);
                let pane = pane.clone();
                (id, card(&face, label, move || set(&pane, "theme", id)))
            })
            .collect();
        let looks = LOOKS
            .iter()
            .map(|&(id, label)| {
                let face = gtk::DrawingArea::builder()
                    .content_width(140)
                    .content_height(88)
                    .build();
                let design = design_named(id);
                face.set_draw_func(move |_, cr, width, _height| {
                    draw_look(cr, design, f64::from(width))
                });
                theme::redraw_on_change(&face);
                let pane = pane.clone();
                (id, card(&face, label, move || set_look(&pane, id)))
            })
            .collect();
        let mut walls: Vec<(&str, gtk::Button)> = SCENES
            .iter()
            .map(|scene| {
                let face = gtk::DrawingArea::builder()
                    .content_width(WALL.0)
                    .content_height(WALL.1)
                    .build();
                face.set_draw_func(move |_, cr, width, height| {
                    // Linen has a dark scene; the card shows the one the theme would.
                    let shown = wallpaper::scene_for(scene.id, theme::look().dark).unwrap_or(scene);
                    wallpaper::draw(cr, shown, f64::from(width), f64::from(height))
                });
                theme::redraw_on_change(&face);
                let pane = pane.clone();
                (
                    scene.id,
                    card(&face, scene.label, move || {
                        set(&pane, "wallpaper", scene.id)
                    }),
                )
            })
            .collect();
        let face = gtk::Overlay::builder()
            .width_request(WALL.0)
            .height_request(WALL.1)
            .child(&picture)
            .build();
        let plus = gtk::Image::from_icon_name("list-add-symbolic");
        plus.add_css_class("choose");
        face.add_overlay(&plus);
        let pane_for_picture = pane.clone();
        walls.push((
            PICTURE,
            card(&face, "Picture…", move || {
                choose_picture(&pane_for_picture)
            }),
        ));
        Appearance {
            looks,
            themes,
            accents: RefCell::default(),
            accent_dots: gtk::Box::new(gtk::Orientation::Horizontal, 14),
            accent_design: Cell::new(None),
            frost_group: ui::group(),
            walls,
            accent_label,
            picture,
            status: status.clone(),
            syncing: Default::default(),
            switches: RefCell::default(),
            blur_available: Cell::new(false),
            choices: RefCell::default(),
            night_monitor: RefCell::default(),
        }
    });

    // Cards wrap onto another line when the window is narrow, instead of making it wider.
    let row = |cards: &[(&str, gtk::Button)], spacing: i32| {
        let line = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .max_children_per_line(16)
            .column_spacing(spacing as u32)
            .row_spacing(10)
            .halign(gtk::Align::Start)
            .build();
        for (_, button) in cards {
            line.append(button);
            // The button is what takes focus, not its wrapper.
            if let Some(wrapper) = button.parent() {
                wrapper.set_focusable(false);
            }
        }
        line
    };
    column.append(&labelled("Look", &row(&pane.looks, 16)));
    let themes = gtk::Box::new(gtk::Orientation::Vertical, 10);
    themes.append(&row(&pane.themes, 16));
    themes.append(&auto_night(&pane));
    column.append(&labelled("Theme", &themes));
    let dots = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    dots.append(&pane.accent_dots);
    pane.accent_label.set_margin_start(6);
    dots.append(&pane.accent_label);
    column.append(&labelled("Accent colour", &dots));
    column.append(&labelled("Wallpaper", &row(&pane.walls, 12)));

    let group = ui::group();
    let document = config::read("theme");
    let size = config::get_int(&document, "text_size").unwrap_or(100);
    let pane_for_size = Rc::downgrade(&pane);
    let sizes = text_size_choice(size, move |size| {
        set_value(&pane_for_size, "text_size", size.into());
    });
    group.append(&ui::row("Text size", Some(SIZE_NOTE), &sizes));
    pane.choices.borrow_mut().push(("text_size", sizes));
    // Each look has its own default font, which the theme works out.
    let pane_for_font = Rc::downgrade(&pane);
    let fonts = ui::choice(&FONTS, &look.theme.font, move |value| {
        set_value(&pane_for_font, "font", value.into());
    });
    fonts.update_property(&[gtk::accessible::Property::Label("Font")]);
    group.append(&ui::row("Font", None, &fonts));
    pane.choices.borrow_mut().push(("font", fonts));
    let frost = &pane.frost_group;
    let blur_available = wayfire::has_plugin("blur");
    let blur = {
        let pane_for_switch = Rc::downgrade(&pane);
        let switch = ui::switch(look.theme.blur, move |on| {
            set_value(&pane_for_switch, "blur", on.into())
        });
        switch.update_property(&[gtk::accessible::Property::Label("Blur")]);
        switch.set_sensitive(blur_available);
        switch
    };
    frost.append(&ui::row(
        "Blur",
        Some(if blur_available {
            "Glass blurs what is behind it; off makes it near-opaque"
        } else {
            "Wayfire's blur plugin isn't loaded"
        }),
        &blur,
    ));
    pane.blur_available.set(blur_available);
    pane.switches.borrow_mut().push(("blur", blur));
    let buttons = {
        let pane_for_choice = Rc::downgrade(&pane);
        let current = control_name(look.theme.controls);
        let dropdown = ui::choice(&CONTROLS, current, move |value| {
            set_value(&pane_for_choice, "controls", value.into())
        });
        dropdown.update_property(&[gtk::accessible::Property::Label("Window buttons")]);
        dropdown
    };
    frost.append(&ui::row("Window buttons", None, &buttons));
    pane.choices.borrow_mut().push(("controls", buttons));
    column.append(&ui::section(
        "Frost",
        Some(&ui::note("Blur and buttons apply to the Frost look")),
        frost,
    ));

    for (key, label, note) in SWITCHES {
        let pane_for_switch = Rc::downgrade(&pane);
        let switch = ui::switch(
            config::get_bool(&document, key).unwrap_or(false),
            move |on| set_value(&pane_for_switch, key, on.into()),
        );
        switch.update_property(&[gtk::accessible::Property::Label(label)]);
        group.append(&ui::row(label, Some(note), &switch));
        pane.switches.borrow_mut().push((key, switch));
    }
    column.append(&ui::section("Accessibility", None, &group));
    ui::status_at_top(&column, &status);

    pane.show(&look);
    // Kept by the listener, as a page once built stays for as long as Settings is open.
    theme::on_change(move |look| pane.show(look));
    page.upcast()
}

impl Appearance {
    /// Marks what `look` chose, and moves the controls to match.
    fn show(self: &Rc<Self>, look: &Look) {
        let chosen = &look.theme;
        let mode = match chosen.theme {
            Mode::Light => "light",
            Mode::Dark => "dark",
            Mode::Auto => "auto",
        };
        mark(&self.themes, mode);
        mark(&self.looks, design_id(chosen.design));
        if self.accent_design.get() != Some(chosen.design) {
            self.rebuild_accents(chosen.design);
        }
        let accent = accent_in(chosen.design, &chosen.accent);
        mark(&self.accents.borrow(), accent);
        self.accent_label.set_label(&title(accent));
        self.frost_group
            .set_sensitive(chosen.design == Design::Frost);
        let picked = if wallpaper::is_picture(&chosen.wallpaper) {
            PICTURE
        } else {
            chosen.wallpaper.as_str()
        };
        mark(&self.walls, picked);
        if wallpaper::is_picture(&chosen.wallpaper) {
            self.picture
                .set_filename(Some(wallpaper::picture_path(&chosen.wallpaper)));
        } else {
            self.picture.set_paintable(gdk::Paintable::NONE);
        }
        self.syncing.set(true);
        for (key, switch) in self.switches.borrow().iter() {
            switch.set_active(match *key {
                "contrast" => chosen.contrast,
                "blur" => chosen.blur && self.blur_available.get(),
                _ => chosen.reduce_motion,
            });
        }
        for (key, dropdown) in self.choices.borrow().iter() {
            let index = match *key {
                "text_size" => SIZES
                    .iter()
                    .position(|(value, _)| *value == chosen.text_size.to_string()),
                "controls" => CONTROLS
                    .iter()
                    .position(|(value, _)| *value == control_name(chosen.controls)),
                _ => FONTS.iter().position(|(value, _)| *value == chosen.font),
            };
            if let Some(index) = index {
                dropdown.set_selected(index as u32);
            }
        }
        self.syncing.set(false);
    }

    /// The accent dots for `design`, in place of the last look's.
    fn rebuild_accents(self: &Rc<Self>, design: Design) {
        ui::clear(&self.accent_dots);
        let buttons: Vec<(&'static str, gtk::Button)> = accents_for(design)
            .into_iter()
            .map(|(id, light, dark)| {
                let face = gtk::DrawingArea::builder()
                    .content_width(28)
                    .content_height(28)
                    .build();
                face.set_draw_func(move |_, cr, width, height| {
                    theme::set_source(cr, if theme::look().dark { dark } else { light }, 1.0);
                    cr.arc(
                        f64::from(width) / 2.0,
                        f64::from(height) / 2.0,
                        f64::from(width.min(height)) / 2.0,
                        0.0,
                        std::f64::consts::TAU,
                    );
                    cr.fill().ok();
                });
                theme::redraw_on_change(&face);
                let button = gtk::Button::builder()
                    .child(&face)
                    .css_classes(["dot"])
                    .tooltip_text(title(id))
                    .build();
                button.update_property(&[gtk::accessible::Property::Label(&title(id))]);
                let pane = Rc::downgrade(self);
                button.connect_clicked(move |_| set(&pane, "accent", id));
                self.accent_dots.append(&button);
                (id, button)
            })
            .collect();
        *self.accents.borrow_mut() = buttons;
        self.accent_design.set(Some(design));
    }

    fn report(&self, result: Result<(), String>) {
        self.status.set_visible(result.is_err());
        if let Err(error) = result {
            self.status.set_label(&error);
        }
    }
}

/// The text size control, the same one in Appearance and Accessibility.
pub(super) fn text_size_choice(current: i64, changed: impl Fn(i64) + 'static) -> gtk::DropDown {
    let dropdown = ui::choice(&SIZES, &current.to_string(), move |value| {
        changed(value.parse().unwrap_or(100))
    });
    dropdown.update_property(&[gtk::accessible::Property::Label("Text size")]);
    dropdown
}

/// A card: its face in a rounded frame with the label below, ringed in the accent when chosen.
fn card(face: &impl IsA<gtk::Widget>, label: &str, picked: impl Fn() + 'static) -> gtk::Button {
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame.add_css_class("card-face");
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.set_halign(gtk::Align::Center);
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
    button.connect_clicked(move |_| picked());
    button
}

fn mark(buttons: &[(&str, gtk::Button)], chosen: &str) {
    for (id, button) in buttons {
        let on = *id == chosen;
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

/// What the Auto theme says about when it is dark. Auto follows Night light's nights, so this reads
/// `nightlight.toml` (at `path`, shown as written) the way the daemon does: its custom times, or the sun where
/// it has a location, which is also what Auto uses while the schedule is off.
fn auto_note(document: &toml_edit::DocumentMut, path: &str) -> String {
    let time =
        |key: &str, fallback: &str| config::get_str(document, key).unwrap_or(fallback.into());
    let (from, to) = (time("from", "22:00"), time("to", "07:00"));
    let located = config::get_float(document, "latitude").is_some()
        && config::get_float(document, "longitude").is_some();
    let schedule = config::get_str(document, "schedule").unwrap_or_else(|| "sun".into());
    match (schedule.as_str(), located) {
        ("custom", _) => {
            format!(
                "Auto is dark from {from} to {to}, the times in Night light's schedule ({path})."
            )
        }
        ("off", true) => format!(
            "Night light's schedule is off, so Auto is dark from sunset to sunrise at its location ({path})."
        ),
        ("off", false) => format!(
            "Night light's schedule is off and has no location, so Auto is dark from {from} to {to} ({path})."
        ),
        (_, true) => format!(
            "Auto is dark from sunset to sunrise at the location in Night light's schedule ({path})."
        ),
        (_, false) => format!(
            "Auto is dark from {from} to {to}: Night light's schedule is sunset to sunrise but has no location, so its custom times are used ({path})."
        ),
    }
}

/// Under the theme cards: where Auto's night times come from, and a way to change them. It follows
/// `nightlight.toml`, so a change made in Display shows here.
fn auto_night(pane: &Rc<Appearance>) -> gtk::Box {
    let path = config::path("nightlight");
    let home = std::env::var("HOME").unwrap_or_default();
    let shown = shown_path(&path, &home);
    let note = ui::note("");
    note.set_wrap(true);
    let refresh = {
        let note = note.clone();
        move || note.set_label(&auto_note(&config::read("nightlight"), &shown))
    };
    refresh();
    let line = gtk::Box::new(gtk::Orientation::Vertical, 8);
    line.append(&note);
    let change = ui::button("Night light schedule…", |button| {
        // `win.show-pane` is Settings' own action for one pane to point at another.
        let _ = button.activate_action("win.show-pane", Some(&"display".to_variant()));
    });
    change.set_halign(gtk::Align::Start);
    change.update_property(&[gtk::accessible::Property::Description(
        "Opens Display, where Night light's schedule is set",
    )]);
    line.append(&change);
    // A missing file is watched too; the monitor lives as long as the pane, which Settings keeps.
    let monitor = gio::File::for_path(&path)
        .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE);
    if let Ok(monitor) = monitor {
        monitor.connect_changed(move |_, _, _, _| refresh());
        *pane.night_monitor.borrow_mut() = Some(monitor);
    }
    line
}

/// `path` with `home` at its start written as `~`.
fn shown_path(path: &std::path::Path, home: &str) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !home.is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

fn labelled(heading: &str, body: &impl IsA<gtk::Widget>) -> gtk::Box {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let label = gtk::Label::new(Some(heading));
    label.add_css_class("section-heading");
    label.set_xalign(0.0);
    section.append(&label);
    section.append(body);
    section
}

/// "sage" as "Sage".
fn title(id: &str) -> String {
    let mut chars = id.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A theme card: a little desktop with a bar, a window and an accent stroke; Auto is half light, half dark.
fn draw_theme(cr: &gtk::cairo::Context, id: &str, width: f64, height: f64) {
    let accent = theme::look().palette.accent.clone();
    let halves: &[(f64, [&str; 3])] = match id {
        "dark" => &[(0.0, DARK_CARD)],
        "auto" => &[(0.0, LIGHT_CARD), (0.5, DARK_CARD)],
        _ => &[(0.0, LIGHT_CARD)],
    };
    for &(from, [ground, bar, window]) in halves {
        cr.save().ok();
        cr.rectangle(width * from, 0.0, width, height);
        cr.clip();
        theme::set_source(cr, ground, 1.0);
        cr.paint().ok();
        theme::set_source(cr, bar, 1.0);
        cr.rectangle(0.0, 0.0, width, 9.0);
        cr.fill().ok();
        theme::set_source(cr, window, 1.0);
        rounded(cr, 18.0, 22.0, 92.0, 52.0, 6.0);
        cr.fill().ok();
        cr.restore().ok();
    }
    theme::set_source(cr, &accent, 1.0);
    rounded(cr, 28.0, 34.0, 40.0, 6.0, 3.0);
    cr.fill().ok();
}

fn design_named(id: &str) -> Design {
    if id == "frost" {
        Design::Frost
    } else {
        Design::Linen
    }
}

fn design_id(design: Design) -> &'static str {
    match design {
        Design::Linen => "linen",
        Design::Frost => "frost",
    }
}

fn control_name(controls: Controls) -> &'static str {
    match controls {
        Controls::Dots => "dots",
        Controls::Quiet => "quiet",
    }
}

/// A look's accents: name, light hex and dark hex.
fn accents_for(design: Design) -> Vec<(&'static str, &'static str, &'static str)> {
    match design {
        Design::Linen => ACCENTS.iter().map(|a| (a.0, a.1, a.2)).collect(),
        Design::Frost => FROST_ACCENTS.iter().map(|a| (a.0, a.1, a.2)).collect(),
    }
}

/// Linen's accent names and the Frost ones that stand for them.
const ACCENT_PAIRS: [(&str, &str); 4] = [
    ("sage", "green"),
    ("plum", "purple"),
    ("coral", "red"),
    ("stone", "graphite"),
];

/// The accent as `design` shows it: its own name for one it has, its counterpart for the other look's, and
/// the design's default (what the palette falls back to) for any other.
fn accent_in(design: Design, accent: &str) -> &'static str {
    let (known, default) = match design {
        Design::Linen => (accents_for(design), "sage"),
        Design::Frost => (accents_for(design), "blue"),
    };
    let counterpart = ACCENT_PAIRS
        .iter()
        .find_map(|&(linen, frost)| match design {
            Design::Linen if accent == frost => Some(linen),
            Design::Frost if accent == linen => Some(frost),
            _ => None,
        });
    let wanted = counterpart.unwrap_or(accent);
    known
        .iter()
        .map(|accent| accent.0)
        .find(|name| *name == wanted)
        .unwrap_or(default)
}

/// Switches `document` to `design`. A named accent goes along as its counterpart, so sage stays green; one
/// the other look has no name for is left as written.
fn choose_look(document: &mut toml_edit::DocumentMut, design: Design) {
    config::set_in(document, "look", design_id(design));
    if let Some(accent) = config::get_str(document, "accent") {
        let moved = ACCENT_PAIRS
            .iter()
            .find_map(|&(linen, frost)| match design {
                Design::Linen if accent == frost => Some(linen),
                Design::Frost if accent == linen => Some(frost),
                _ => None,
            });
        if let Some(moved) = moved {
            config::set_in(document, "accent", moved);
        }
    }
}

/// A look's card: a little desktop as the look draws it. Frost has a glassy bar, a window with its dots at the
/// left and a flat accent stroke; Linen a solid bar and its quiet buttons at the right.
fn draw_look(cr: &gtk::cairo::Context, design: Design, width: f64) {
    let look = theme::look();
    let palette = match design {
        Design::Linen => Palette::linen(look.dark, &look.theme.accent, false),
        Design::Frost => Palette::frost(look.dark, &look.theme.accent, false, true),
    };
    theme::set_source(cr, &palette.wall, 1.0);
    cr.paint().ok();
    let bar = match design {
        Design::Linen => palette.sidebar.clone(),
        Design::Frost => theme::mix(&palette.surface, &palette.wall, 0.35),
    };
    theme::set_source(cr, &bar, 1.0);
    cr.rectangle(
        0.0,
        0.0,
        width,
        if design == Design::Frost { 7.0 } else { 9.0 },
    );
    cr.fill().ok();
    theme::set_source(cr, &palette.surface, 1.0);
    rounded(
        cr,
        18.0,
        22.0,
        92.0,
        52.0,
        if design == Design::Frost { 8.0 } else { 6.0 },
    );
    cr.fill().ok();
    match design {
        Design::Frost => {
            for (index, dot) in [&palette.dot_close, &palette.dot_minimize, &palette.dot_zoom]
                .into_iter()
                .enumerate()
            {
                theme::set_source(cr, dot, 1.0);
                cr.arc(
                    26.0 + 7.0 * index as f64,
                    29.0,
                    2.2,
                    0.0,
                    std::f64::consts::TAU,
                );
                cr.fill().ok();
            }
        }
        Design::Linen => {
            theme::set_source(cr, &palette.faint, 1.0);
            for index in 0..3 {
                rounded(cr, 82.0 + 8.0 * f64::from(index), 27.0, 5.0, 5.0, 2.0);
                cr.fill().ok();
            }
        }
    }
    theme::set_source(cr, &palette.accent, 1.0);
    rounded(cr, 28.0, 42.0, 40.0, 6.0, 3.0);
    cr.fill().ok();
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, PI + FRAC_PI_2);
    cr.close_path();
}

fn set(pane: &std::rc::Weak<Appearance>, key: &'static str, value: &str) {
    set_value(pane, key, value.into());
}

/// Writes `key` to `theme.toml` unless it's already so, then passes the theme on (see [`write_theme`]). The
/// pane catches up when the file's watch says it changed.
/// Says whether the change went through (or was not needed).
fn set_value(pane: &std::rc::Weak<Appearance>, key: &'static str, value: toml_edit::Value) -> bool {
    let Some(pane) = pane.upgrade() else {
        return true;
    };
    if pane.syncing.get() {
        return true;
    }
    let document = config::read("theme");
    let same = match (&value, key) {
        (toml_edit::Value::String(text), _) => {
            config::get_str(&document, key).as_deref() == Some(text.value().as_str())
        }
        (toml_edit::Value::Boolean(on), _) => config::get_bool(&document, key) == Some(*on.value()),
        (toml_edit::Value::Integer(number), _) => {
            config::get_int(&document, key) == Some(*number.value())
        }
        _ => false,
    };
    if same {
        return true;
    }
    write_theme(key, value, |result| pane.report(result))
}

/// Writes `key` to `theme.toml` and passes the theme on: to other GTK apps and, for Reduce motion, to Wayfire.
/// Appearance and Accessibility both change it through here. False only when `theme.toml` couldn't be written, so
/// a control keeps showing what the file says even when passing it on failed (which is reported).
pub(super) fn write_theme(
    key: &str,
    value: toml_edit::Value,
    report: impl Fn(Result<(), String>),
) -> bool {
    if let Err(error) = config::edit("theme", |document| config::set_in(document, key, value)) {
        report(Err(error));
        return false;
    }
    let theme = Theme::load();
    let gtk =
        theme::write_gtk_settings(&theme).map_err(|error| format!("GTK’s settings.ini: {error}"));
    let windows = if key == "reduce_motion" {
        window_effects(!theme.reduce_motion)
    } else {
        Ok(())
    };
    report(gtk.and(windows));
    true
}

/// Wayfire's open and close effects, its `animate` plugin, on or off.
fn window_effects(on: bool) -> Result<(), String> {
    if wayfire::plugin_in_ini("animate").is_some() {
        return wayfire::set_plugin("animate", on);
    }
    // The file lists no plugins, so Wayfire runs a list of its own: that one is written, changed. `set_plugin`
    // would write a list of `animate` alone. Without a Wayfire to ask there is nothing to change.
    match wayfire::get("core/plugins") {
        Some(running) => wayfire::set(&[("core/plugins", with_animate(&running, on))]),
        None => Ok(()),
    }
}

/// Wayfire's plugin list with `animate` in it or not.
fn with_animate(plugins: &str, on: bool) -> String {
    let mut names: Vec<&str> = plugins
        .split_whitespace()
        .filter(|name| *name != "animate")
        .collect();
    if on {
        names.push("animate");
    }
    names.join(" ")
}

/// Switches the look in `theme.toml`, like [`set_value`] for the one key that moves another with it.
fn set_look(pane: &std::rc::Weak<Appearance>, id: &str) {
    let Some(pane) = pane.upgrade() else { return };
    let design = design_named(id);
    if pane.syncing.get() || Theme::load().design == design {
        return;
    }
    let written = config::edit("theme", |document| choose_look(document, design));
    let written = written.and_then(|()| {
        theme::write_gtk_settings(&Theme::load())
            .map_err(|error| format!("GTK’s settings.ini: {error}"))
    });
    pane.report(written);
}

/// Opens a file chooser for a picture, and makes it the wallpaper.
fn choose_picture(pane: &std::rc::Weak<Appearance>) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Pictures"));
    filter.add_pixbuf_formats();
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title("Choose a picture")
        .modal(true)
        .filters(&filters)
        .default_filter(&filter)
        .build();
    let pictures = glib::user_special_dir(glib::UserDirectory::Pictures);
    if let Some(folder) = pictures {
        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
    }
    let window = pane
        .upgrade()
        .and_then(|pane| pane.picture.root())
        .and_downcast::<gtk::Window>();
    let pane = pane.clone();
    dialog.open(
        window.as_ref(),
        gio::Cancellable::NONE,
        move |chosen| match chosen {
            Ok(file) => {
                if let Some(path) = file.path() {
                    set(&pane, "wallpaper", &path.to_string_lossy());
                }
            }
            Err(error)
                if error.matches(gtk::DialogError::Dismissed)
                    || error.matches(gtk::DialogError::Cancelled) => {}
            Err(error) => {
                if let Some(pane) = pane.upgrade() {
                    pane.report(Err(format!("Couldn’t open the file chooser: {error}")));
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(text: &str) -> toml_edit::DocumentMut {
        text.parse().unwrap()
    }

    const PATH: &str = "~/.config/autark/nightlight.toml";

    #[test]
    fn auto_says_where_its_custom_nights_come_from() {
        let note = auto_note(
            &document("schedule = \"custom\"\nfrom = \"18:00\"\nto = \"07:00\"\n"),
            PATH,
        );
        assert_eq!(
            note,
            "Auto is dark from 18:00 to 07:00, the times in Night light's schedule (~/.config/autark/nightlight.toml)."
        );
    }

    #[test]
    fn auto_follows_the_sun_where_there_is_a_location() {
        let note = auto_note(
            &document("schedule = \"sun\"\nlatitude = 7.07\nlongitude = 125.6\n"),
            PATH,
        );
        assert_eq!(
            note,
            "Auto is dark from sunset to sunrise at the location in Night light's schedule (~/.config/autark/nightlight.toml)."
        );
        // The schedule being off doesn't change what Auto does.
        let off = auto_note(
            &document("schedule = \"off\"\nlatitude = 7.07\nlongitude = 125.6\n"),
            PATH,
        );
        assert!(off.contains("sunset to sunrise"), "{off}");
        assert!(off.contains("schedule is off"), "{off}");
    }

    #[test]
    fn auto_uses_the_set_times_until_a_location_is_set() {
        // The default schedule is the sun, and the daemon's own times are 22:00 to 07:00.
        let note = auto_note(&document(""), PATH);
        assert!(
            note.starts_with("Auto is dark from 22:00 to 07:00"),
            "{note}"
        );
        assert!(note.contains("no location"), "{note}");
        assert!(
            note.ends_with("(~/.config/autark/nightlight.toml)."),
            "{note}"
        );
        let half = auto_note(&document("latitude = 7.07\nfrom = \"20:30\"\n"), PATH);
        assert!(
            half.starts_with("Auto is dark from 20:30 to 07:00"),
            "{half}"
        );
    }

    #[test]
    fn the_path_is_shown_from_home() {
        assert_eq!(
            shown_path(
                std::path::Path::new("/home/ada/.config/autark/nightlight.toml"),
                "/home/ada"
            ),
            "~/.config/autark/nightlight.toml"
        );
        assert_eq!(
            shown_path(
                std::path::Path::new("/etc/autark/nightlight.toml"),
                "/home/ada"
            ),
            "/etc/autark/nightlight.toml"
        );
    }

    #[test]
    fn each_look_has_its_own_accents() {
        let linen: Vec<_> = accents_for(Design::Linen).iter().map(|a| a.0).collect();
        let frost: Vec<_> = accents_for(Design::Frost).iter().map(|a| a.0).collect();
        assert_eq!(linen, ["sage", "blue", "teal", "plum", "coral", "stone"]);
        assert_eq!(frost.len(), 9);
        assert!(frost.contains(&"orange") && frost.contains(&"graphite"));
    }

    #[test]
    fn an_accent_shows_as_the_looks_own_name() {
        assert_eq!(accent_in(Design::Frost, "sage"), "green");
        assert_eq!(accent_in(Design::Frost, "stone"), "graphite");
        assert_eq!(accent_in(Design::Frost, "orange"), "orange");
        assert_eq!(accent_in(Design::Linen, "purple"), "plum");
        assert_eq!(accent_in(Design::Linen, "teal"), "teal");
        // What the palette falls back to for a name the look doesn't have.
        assert_eq!(accent_in(Design::Linen, "orange"), "sage");
        assert_eq!(accent_in(Design::Frost, "nonsense"), "blue");
    }

    #[test]
    fn switching_look_writes_the_key_and_carries_the_accent() {
        let mut file = document("# mine\ntheme = \"dark\"\naccent = \"sage\" # green\n");
        choose_look(&mut file, Design::Frost);
        assert_eq!(
            file.to_string(),
            "# mine\ntheme = \"dark\"\naccent = \"green\" # green\nlook = \"frost\"\n"
        );
        choose_look(&mut file, Design::Linen);
        assert_eq!(config::get_str(&file, "look").as_deref(), Some("linen"));
        assert_eq!(config::get_str(&file, "accent").as_deref(), Some("sage"));
    }

    #[test]
    fn switching_look_leaves_an_unset_or_unmatched_accent() {
        let mut file = document("");
        choose_look(&mut file, Design::Frost);
        assert_eq!(file.to_string(), "look = \"frost\"\n");
        let mut file = document("accent = \"orange\"\n");
        choose_look(&mut file, Design::Linen);
        assert_eq!(config::get_str(&file, "accent").as_deref(), Some("orange"));
    }

    #[test]
    fn every_accent_pair_goes_both_ways() {
        for (linen, frost) in ACCENT_PAIRS {
            assert_eq!(accent_in(Design::Frost, linen), frost);
            assert_eq!(accent_in(Design::Linen, frost), linen);
            assert_eq!(accent_in(Design::Frost, frost), frost);
            assert_eq!(accent_in(Design::Linen, linen), linen);

            let mut file = document(&format!("accent = \"{linen}\"\n"));
            choose_look(&mut file, Design::Frost);
            assert_eq!(config::get_str(&file, "accent").as_deref(), Some(frost));
            choose_look(&mut file, Design::Linen);
            assert_eq!(config::get_str(&file, "accent").as_deref(), Some(linen));

            let mut file = document(&format!("accent = \"{frost}\"\n"));
            choose_look(&mut file, Design::Linen);
            assert_eq!(config::get_str(&file, "accent").as_deref(), Some(linen));
            choose_look(&mut file, Design::Frost);
            assert_eq!(config::get_str(&file, "accent").as_deref(), Some(frost));
        }
    }

    /// S26, G28: what a change in either pane writes. It runs again in a child process with its own HOME, where
    /// `gsettings` is a script that notes what it was asked and there is no Wayfire to talk to, so nothing of the
    /// person's is touched.
    #[test]
    fn a_theme_change_reaches_other_apps_and_wayfire() {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "AUTARK_THEME_TEST_HOME";
        let Some(home) = std::env::var_os(CHILD).map(std::path::PathBuf::from) else {
            let home = std::env::temp_dir().join(format!("autark-theme-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(home.join("bin")).unwrap();
            let gsettings = home.join("bin/gsettings");
            std::fs::write(&gsettings, "#!/bin/sh\necho \"$@\" >> \"$HOME/asked\"\n").unwrap();
            std::fs::set_permissions(&gsettings, std::fs::Permissions::from_mode(0o755)).unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "panes::appearance::tests::a_theme_change_reaches_other_apps_and_wayfire",
                ])
                .env(CHILD, &home)
                .env("HOME", &home)
                .env("PATH", home.join("bin"))
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("WAYFIRE_CONFIG_FILE", home.join("wayfire.ini"))
                .env_remove("WAYFIRE_SOCKET")
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let said = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && said.contains("1 passed"),
                "{said}"
            );
            return;
        };

        let ini = home.join("wayfire.ini");
        let read = |path: &str| std::fs::read_to_string(home.join(path)).unwrap_or_default();
        let change = |key: &str, value: toml_edit::Value| {
            assert!(write_theme(key, value, |result| result.unwrap()), "{key}");
        };
        std::fs::write(&ini, "[core]\nplugins = animate grid\n").unwrap();
        for (reduce, flag, word, plugins) in [
            (true, "0", "false", "grid"),
            (false, "1", "true", "grid animate"),
        ] {
            std::fs::write(home.join("asked"), "").unwrap();
            change("reduce_motion", reduce.into());
            for version in ["gtk-3.0", "gtk-4.0"] {
                let settings = read(&format!(".config/{version}/settings.ini"));
                let line = format!("gtk-enable-animations={flag}");
                assert!(settings.lines().any(|l| l == line), "{version}: {settings}");
            }
            let asked = read("asked");
            let line = format!("set org.gnome.desktop.interface enable-animations {word}");
            assert!(asked.lines().any(|l| l == line), "{asked}");
            assert_eq!(
                read("wayfire.ini"),
                format!("[core]\nplugins = {plugins}\n")
            );
        }

        change("text_size", 130.into());
        let settings = read(".config/gtk-4.0/settings.ini");
        assert!(
            settings
                .lines()
                .any(|l| l.starts_with("gtk-font-name=") && l.ends_with(" 14")),
            "{settings}"
        );

        // A file that lists no plugins leaves Wayfire on its own list; one of just `animate` would replace it.
        std::fs::write(&ini, "[core]\nvwidth = 3\n").unwrap();
        change("reduce_motion", true.into());
        change("reduce_motion", false.into());
        assert_eq!(read("wayfire.ini"), "[core]\nvwidth = 3\n");
    }

    #[test]
    fn the_running_plugin_list_gains_or_loses_only_animate() {
        assert_eq!(with_animate("ipc animate grid", false), "ipc grid");
        assert_eq!(with_animate("ipc grid", true), "ipc grid animate");
        assert_eq!(with_animate("ipc animate grid", true), "ipc grid animate");
    }

    #[test]
    fn a_pane_tile_has_its_named_system_colour_in_frost() {
        let palette = Palette::frost(false, "blue", false, true);
        let named = [
            ("#6AB0FF", &palette.sys_blue),
            ("#FF7A96", &palette.sys_pink),
            ("#4FD8E6", &palette.sys_cyan),
            ("#FF8F7A", &palette.sys_red),
            ("#FFBE5C", &palette.sys_orange),
            ("#A88BFF", &palette.sys_purple),
            ("#5EDC94", &palette.sys_green),
            ("#7FB89A", &palette.sys_teal),
        ];
        for (hex, colour) in named {
            assert!(colour.starts_with('#'), "{hex}: {colour}");
            assert_eq!(
                crate::window::sys_colour(&palette, (hex, "#000000")),
                colour
            );
        }
        for pane in crate::panes::PANES {
            let expected = named
                .iter()
                .find(|(hex, _)| *hex == pane.tile.0)
                .map_or(&palette.sys_gray, |(_, colour)| *colour);
            assert_eq!(
                crate::window::sys_colour(&palette, pane.tile),
                expected,
                "{}",
                pane.id
            );
        }
        assert!(palette.sys_gray.starts_with('#'));
    }
}
