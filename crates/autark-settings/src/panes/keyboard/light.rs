//! The keyboard's light: what it shows, the rows that change it, and sending a choice to the keyboard.

use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use autark_hw::kbd_light::{self, Direction, Effect, RAINBOW, Rgb, Setting};
use gtk::glib;
use gtk::prelude::*;

use crate::ui;

/// What the keyboard shows at one moment: a colour for each zone, and how bright.
pub(super) struct Shine {
    pub zones: [Rgb; 4],
    pub strength: f64,
}

/// How long one round of an effect takes at `speed`: the cycle the keyboard is sent.
pub(super) fn cycle_seconds(speed: u8) -> f64 {
    (1200.0 - 9.0 * f64::from(speed.min(100))) / 100.0
}

/// The rainbow the keyboard runs through, `phase` of the way round.
fn rainbow(phase: f64) -> Rgb {
    let at = phase.rem_euclid(1.0) * RAINBOW.len() as f64;
    let (from, part) = (at.floor() as usize % RAINBOW.len(), at.fract());
    let (from, to) = (RAINBOW[from], RAINBOW[(from + 1) % RAINBOW.len()]);
    let between = |from: u8, to: u8| {
        (f64::from(from) + (f64::from(to) - f64::from(from)) * part).round() as u8
    };
    Rgb(
        between(from.0, to.0),
        between(from.1, to.1),
        between(from.2, to.2),
    )
}

/// What `setting` shows `seconds` into its round, or nothing if it is off.
pub(super) fn shine(setting: &Setting, seconds: f64) -> Option<Shine> {
    let brightness = f64::from(setting.brightness.min(100)) / 100.0;
    let round = seconds / cycle_seconds(setting.speed);
    let (zones, strength) = match setting.effect {
        Effect::Off => return None,
        Effect::Static => (setting.zones, brightness),
        Effect::Breathing => {
            let breath = 0.625 + 0.375 * (std::f64::consts::TAU * round).cos();
            (setting.zones, brightness * breath)
        }
        Effect::ColorCycle => ([rainbow(round); 4], brightness),
        Effect::Wave => {
            let way = match setting.direction {
                Direction::Right => -0.25,
                Direction::Left => 0.25,
            };
            (
                std::array::from_fn(|zone| rainbow(round + way * zone as f64)),
                brightness,
            )
        }
    };
    Some(Shine { zones, strength })
}

/// The backlight's steps, as the values a LED of `max` takes and their words.
pub(super) fn levels(max: u32) -> Vec<(String, String)> {
    let words: &[&str] = match max {
        0 => &["Off"],
        1 => &["Off", "On"],
        2 => &["Off", "Low", "High"],
        _ => &["Off", "Low", "Medium", "High"],
    };
    let steps = words.len().saturating_sub(1).max(1) as f64;
    words
        .iter()
        .enumerate()
        .map(|(at, word)| {
            let value = (f64::from(max) * at as f64 / steps).round() as u32;
            (value.to_string(), (*word).to_owned())
        })
        .collect()
}

/// The step nearest to what the LED is at, `now`.
pub(super) fn nearest(levels: &[(String, String)], now: u32) -> String {
    levels
        .iter()
        .min_by_key(|(value, _)| value.parse::<u32>().unwrap_or(0).abs_diff(now))
        .map(|(value, _)| value.clone())
        .unwrap_or_default()
}

/// Sets the keyboard at `node`, opened by `open`, and remembers the choice in `file`. One the keyboard didn't take
/// isn't remembered.
pub(super) fn set_keyboard<D: kbd_light::Device>(
    node: Option<PathBuf>,
    open: impl FnOnce(&Path) -> io::Result<D>,
    file: Option<&Path>,
    setting: &Setting,
) -> Result<(), String> {
    let Some(node) = node else {
        return Err("Couldn’t set the keyboard light: its controller isn’t there.".to_owned());
    };
    open(&node)
        .and_then(|mut keyboard| kbd_light::apply(&mut keyboard, setting))
        .map_err(|error| format!("Couldn’t set the keyboard light: {error}"))?;
    let Some(file) = file else {
        return Ok(());
    };
    kbd_light::save(file, setting)
        .map_err(|error| format!("The keyboard light is set, but couldn’t be remembered: {error}"))
}

fn effect_word(effect: Effect) -> &'static str {
    match effect {
        Effect::Off => "Off",
        Effect::Static => "Static",
        Effect::Breathing => "Breathing",
        Effect::ColorCycle => "Colour cycle",
        Effect::Wave => "Wave",
    }
}

/// Runs `pick` with the place of the button clicked. "clicked", not "toggled": picking what is already marked sends it
/// too, which is how the first choice is sent.
fn on_click(choices: &gtk::Box, pick: impl Fn(usize) + 'static) {
    let pick = Rc::new(pick);
    let mut child = choices.first_child();
    let mut at = 0;
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            let pick = pick.clone();
            button.connect_clicked(move |_| pick(at));
            at += 1;
        }
    }
}

/// A percentage's slider and what it says; `let_go` gets it once it rests.
fn percent(name: &str, now: u8, let_go: impl Fn(u8) + 'static) -> gtk::Box {
    let value = gtk::Label::new(Some(&format!("{now}%")));
    value.add_css_class("value");
    value.set_width_chars(6);
    value.set_xalign(1.0);
    let later = ui::Debounce::saving();
    let let_go = Rc::new(let_go);
    let line = ui::slider(0.0, 100.0, 1.0, now.into(), "", "", {
        let value = value.clone();
        move |at| {
            let at = at.round() as u8;
            value.set_label(&format!("{at}%"));
            let let_go = let_go.clone();
            later.run(Duration::from_millis(300), move || let_go(at));
        }
    });
    if let Some(scale) = line.first_child().and_downcast::<gtk::Scale>() {
        ui::name(&scale, name);
    }
    line.append(&value);
    line
}

/// Adds the light's rows to `card`, on the last choice made here if any. `send` gets each new one; showing them sends
/// nothing, as the keyboard keeps what it shows.
pub(super) fn rows(card: &gtk::Box, saved: Option<Setting>, send: impl Fn(&Setting) + 'static) {
    let first = saved.unwrap_or_default();
    let setting = Rc::new(Cell::new(first));
    // Whether a colour picked for one zone is every zone's.
    let linked = Rc::new(Cell::new(
        saved.is_some_and(|saved| saved.zones == [saved.zones[0]; 4]),
    ));

    let options = Effect::ALL.map(|effect| (effect.name(), effect_word(effect)));
    let effects = ui::segmented(&options, first.effect.name(), |_| {});
    let effect_row = ui::row(
        "Effect",
        saved
            .is_none()
            .then_some("The keyboard keeps what it shows until you pick something here."),
        &effects,
    );
    let directions = ui::segmented(
        &[("left", "Left"), ("right", "Right")],
        first.direction.name(),
        |_| {},
    );
    let direction_row = ui::row("Wave direction", None, &directions);
    let swatches: [gtk::ColorDialogButton; 4] = std::array::from_fn(|at| {
        let zone = at + 1;
        let dialog = gtk::ColorDialog::builder()
            .title(format!("Zone {zone} colour"))
            .with_alpha(false)
            .build();
        let button = gtk::ColorDialogButton::new(Some(dialog));
        button.set_rgba(&rgba(first.zones[at]));
        button.set_tooltip_text(Some(&format!("Zone {zone}, from the left")));
        ui::name(&button, &format!("Colour of zone {zone}"));
        button
    });
    let zones = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    zones.add_css_class("zones");
    for swatch in &swatches {
        zones.append(swatch);
    }
    let colour_row = ui::row(
        "Colours",
        Some("Zones 1 to 4, left to right. Colour cycle and wave run through the rainbow."),
        &zones,
    );

    let send = Rc::new(send);
    // The rows made below, greyed when the effect has no use for them; the direction is the wave's alone.
    type Uses = fn(Effect) -> bool;
    type Greyed = (glib::WeakRef<gtk::Box>, Uses);
    let greyed: Rc<RefCell<Vec<Greyed>>> = Rc::default();
    let follow = {
        let greyed = greyed.clone();
        let direction_row = direction_row.downgrade();
        let swatches = swatches.each_ref().map(|swatch| swatch.downgrade());
        Rc::new(move |next: &Setting| {
            for (row, uses) in greyed.borrow().iter() {
                if let Some(row) = row.upgrade() {
                    row.set_sensitive(uses(next.effect));
                }
            }
            if let Some(row) = direction_row.upgrade() {
                row.set_visible(next.effect == Effect::Wave);
            }
            for (swatch, zone) in swatches.iter().zip(next.zones) {
                if let Some(swatch) = swatch.upgrade() {
                    swatch.set_rgba(&rgba(zone));
                }
            }
        })
    };
    let change: Rc<dyn Fn(Setting)> = Rc::new({
        let (setting, follow) = (setting.clone(), follow.clone());
        move |next| {
            setting.set(next);
            follow(&next);
            send(&next);
        }
    });

    let same = ui::switch(linked.get(), {
        let (change, setting, linked) = (change.clone(), setting.clone(), linked.clone());
        move |on| {
            linked.set(on);
            let now = setting.get();
            if on && now.zones != [now.zones[0]; 4] {
                change(Setting {
                    zones: [now.zones[0]; 4],
                    ..now
                });
            }
        }
    });
    let same_row = ui::row("Same colour for all zones", None, &same);
    let speed_row = ui::row(
        "Speed",
        None,
        &percent("Speed", first.speed, {
            let (change, setting) = (change.clone(), setting.clone());
            move |speed| {
                if speed != setting.get().speed {
                    change(Setting {
                        speed,
                        ..setting.get()
                    });
                }
            }
        }),
    );
    let brightness_row = ui::row(
        "Brightness",
        None,
        &percent("Brightness", first.brightness, {
            let (change, setting) = (change.clone(), setting.clone());
            move |brightness| {
                if brightness != setting.get().brightness {
                    change(Setting {
                        brightness,
                        ..setting.get()
                    });
                }
            }
        }),
    );
    let rows: [(&gtk::Box, Uses); 4] = [
        (&colour_row, Effect::uses_zones),
        (&same_row, Effect::uses_zones),
        (&speed_row, Effect::uses_speed),
        (&brightness_row, Effect::uses_brightness),
    ];
    greyed
        .borrow_mut()
        .extend(rows.map(|(row, uses)| (row.downgrade(), uses)));
    follow(&first);

    on_click(&effects, {
        let (change, setting) = (change.clone(), setting.clone());
        move |at| {
            change(Setting {
                effect: Effect::ALL[at],
                ..setting.get()
            })
        }
    });
    on_click(&directions, {
        let (change, setting) = (change.clone(), setting.clone());
        move |at| {
            change(Setting {
                direction: Direction::ALL[at],
                ..setting.get()
            })
        }
    });
    for (at, swatch) in swatches.iter().enumerate() {
        let (change, setting, linked) = (change.clone(), setting.clone(), linked.clone());
        swatch.connect_rgba_notify(move |swatch| {
            let picked = colour(&swatch.rgba());
            let mut next = setting.get();
            // Also how a swatch that was only brought up to date is told from one that was picked.
            if next.zones[at] == picked {
                return;
            }
            if linked.get() {
                next.zones = [picked; 4];
            } else {
                next.zones[at] = picked;
            }
            change(next);
        });
    }

    for row in [
        &effect_row,
        &direction_row,
        &colour_row,
        &same_row,
        &speed_row,
        &brightness_row,
    ] {
        card.append(row);
    }
}

pub(super) fn rgba(color: Rgb) -> gtk::gdk::RGBA {
    let part = |value: u8| f32::from(value) / 255.0;
    gtk::gdk::RGBA::new(part(color.0), part(color.1), part(color.2), 1.0)
}

fn colour(rgba: &gtk::gdk::RGBA) -> Rgb {
    let part = |value: f32| (value * 255.0).round() as u8;
    Rgb(part(rgba.red()), part(rgba.green()), part(rgba.blue()))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use autark_hw::kbd_light::{Device, Report};

    use super::*;

    const RED: Rgb = Rgb(255, 0, 0);
    const GREEN: Rgb = Rgb(0, 255, 0);
    const WHITE: Rgb = Rgb(255, 255, 255);

    fn set(effect: Effect) -> Setting {
        Setting {
            effect,
            zones: [RED, GREEN, RED, GREEN],
            brightness: 80,
            ..Setting::default()
        }
    }

    #[test]
    fn the_picture_shows_what_each_effect_does() {
        assert!(shine(&set(Effect::Off), 0.0).is_none());
        let still = shine(&set(Effect::Static), 3.0).expect("lit");
        assert_eq!(still.zones, [RED, GREEN, RED, GREEN]);
        assert!((still.strength - 0.8).abs() < 1e-9);
        // At rest (no motion) a breath is at its fullest, and it sinks from there.
        let full = shine(&set(Effect::Breathing), 0.0).expect("lit");
        assert!((full.strength - 0.8).abs() < 1e-9);
        assert!(shine(&set(Effect::Breathing), 3.0).expect("lit").strength < 0.5);
        let cycle = shine(&set(Effect::ColorCycle), 0.0).expect("lit");
        assert_eq!(cycle.zones, [cycle.zones[0]; 4]);
        let wave = shine(&set(Effect::Wave), 0.0).expect("lit");
        assert_ne!(wave.zones[0], wave.zones[1]);
        // A wave to the right: what the first zone shows now, the next shows a quarter of the way round later.
        let setting = set(Effect::Wave);
        let quarter = cycle_seconds(setting.speed) / 4.0;
        let later = shine(&setting, quarter).expect("lit");
        assert_eq!(later.zones[1], wave.zones[0]);
    }

    #[test]
    fn the_backlight_s_steps_are_spread_over_what_the_led_takes() {
        assert_eq!(
            levels(3),
            [("0", "Off"), ("1", "Low"), ("2", "Medium"), ("3", "High")].map(owned)
        );
        assert_eq!(
            levels(100),
            [
                ("0", "Off"),
                ("33", "Low"),
                ("67", "Medium"),
                ("100", "High")
            ]
            .map(owned)
        );
        assert_eq!(levels(1), [("0", "Off"), ("1", "On")].map(owned));
        assert_eq!(
            levels(2),
            [("0", "Off"), ("1", "Low"), ("2", "High")].map(owned)
        );
        assert_eq!(nearest(&levels(100), 40), "33");
    }

    fn owned((value, word): (&str, &str)) -> (String, String) {
        (value.to_owned(), word.to_owned())
    }

    /// The keyboard stood in for.
    struct Fake {
        refuses: bool,
    }

    impl Device for Fake {
        fn send_feature(&mut self, _: &Report) -> io::Result<()> {
            if self.refuses {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        }
    }

    #[test]
    fn a_choice_is_remembered_only_when_the_keyboard_took_it() {
        let file =
            std::env::temp_dir().join(format!("autark-settings-light-{}.toml", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let open = |refuses| move |_: &Path| Ok(Fake { refuses });
        let node = Some(PathBuf::from("hidraw0"));
        let error =
            set_keyboard(node.clone(), open(true), Some(&file), &set(Effect::Static)).unwrap_err();
        assert!(
            error.starts_with("Couldn’t set the keyboard light"),
            "{error}"
        );
        assert_eq!(kbd_light::load(&file), None);
        set_keyboard(node, open(false), Some(&file), &set(Effect::Static)).unwrap();
        assert_eq!(kbd_light::load(&file), Some(set(Effect::Static)));
        let gone = set_keyboard(None, open(false), Some(&file), &set(Effect::Off)).unwrap_err();
        assert!(gone.contains("isn’t there"), "{gone}");
        std::fs::remove_file(&file).unwrap();
    }

    fn all<T: IsA<gtk::Widget>>(root: &gtk::Widget) -> Vec<T> {
        let mut found = Vec::new();
        if let Some(widget) = root.downcast_ref::<T>() {
            found.push(widget.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all::<T>(&widget));
            child = widget.next_sibling();
        }
        found
    }

    fn row(card: &gtk::Box, name: &str) -> gtk::Widget {
        all::<gtk::Label>(card.upcast_ref())
            .into_iter()
            .find(|label| label.has_css_class("row-label") && label.label() == name)
            .and_then(|label| label.parent()?.parent())
            .unwrap_or_else(|| panic!("no row called {name}"))
    }

    fn click(card: &gtk::Box, word: &str) {
        all::<gtk::ToggleButton>(card.upcast_ref())
            .into_iter()
            .find(|button| button.label().is_some_and(|label| label == word))
            .unwrap_or_else(|| panic!("no button {word}"))
            .emit_clicked();
    }

    fn swatches(card: &gtk::Box) -> Vec<gtk::ColorDialogButton> {
        all(card.upcast_ref())
    }

    fn slide(card: &gtk::Box, name: &str, value: f64) {
        all::<gtk::Scale>(&row(card, name))
            .remove(0)
            .set_value(value);
        crate::ui::tests::settle(400);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_rows_send_each_change_and_only_changes() {
        gtk::init().expect("a display");
        opens_on_the_last_choice_without_sending_it();
        let sent = Rc::new(RefCell::new(Vec::<Setting>::new()));
        let card = ui::group();
        rows(&card, None, {
            let sent = sent.clone();
            move |setting| sent.borrow_mut().push(*setting)
        });
        let last = || *sent.borrow().last().expect("something sent");
        let count = || sent.borrow().len();

        assert_eq!(count(), 0);
        assert!(row(&card, "Colours").is_sensitive());
        assert!(!row(&card, "Speed").is_sensitive());
        assert!(!row(&card, "Wave direction").is_visible());
        // The effect already marked can be picked: that's how the first one is sent.
        click(&card, "Static");
        assert_eq!((count(), last()), (1, Setting::default()));
        swatches(&card)[0].set_rgba(&rgba(RED));
        assert_eq!((count(), last().zones), (2, [RED, WHITE, WHITE, WHITE]));
        let same = all::<gtk::Switch>(card.upcast_ref()).remove(0);
        same.set_active(true);
        assert_eq!((count(), last().zones), (3, [RED; 4]));
        swatches(&card)[2].set_rgba(&rgba(GREEN));
        assert_eq!((count(), last().zones), (4, [GREEN; 4]));
        same.set_active(false);
        assert_eq!(count(), 4, "nothing changes by unlinking");
        click(&card, "Wave");
        assert_eq!(last().effect, Effect::Wave);
        assert!(!row(&card, "Colours").is_sensitive());
        assert!(row(&card, "Speed").is_sensitive());
        assert!(row(&card, "Wave direction").is_visible());
        click(&card, "Left");
        assert_eq!(last().direction, Direction::Left);
        slide(&card, "Speed", 100.0);
        assert_eq!(last().speed, 100);
        slide(&card, "Brightness", 0.0);
        assert_eq!(last().brightness, 0);
        click(&card, "Off");
        assert!(!row(&card, "Brightness").is_sensitive());
        let before = count();
        same.set_active(true);
        assert_eq!(count(), before);
    }

    fn opens_on_the_last_choice_without_sending_it() {
        let saved = Setting {
            effect: Effect::Wave,
            zones: [Rgb(1, 2, 3); 4],
            direction: Direction::Left,
            ..Setting::default()
        };
        let card = ui::group();
        rows(&card, Some(saved), |_| {
            panic!("showing the rows sends nothing")
        });
        crate::ui::tests::settle(400);
        let marked: Vec<String> = all::<gtk::ToggleButton>(card.upcast_ref())
            .into_iter()
            .filter(|button| button.is_active())
            .filter_map(|button| Some(button.label()?.to_string()))
            .collect();
        assert_eq!(marked, ["Wave", "Left"]);
        assert!(all::<gtk::Switch>(card.upcast_ref())[0].is_active());
    }
}
