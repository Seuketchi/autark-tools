//! Keyboard: the way to the shortcuts, key repeat, what Caps Lock does, and the layouts (Alt+Shift switches between
//! them). All of it is Wayfire's, set live over its IPC and kept in `wayfire.ini`.

pub(super) mod board;
mod light;

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use autark_hw::controls;
use autark_hw::kbd_light::{self, Hidraw, Setting};
use gtk::prelude::*;
use gtk::{gio, glib};

use self::board::Board;
use super::shortcuts::dialog;
use crate::wayfire::{self, Ini};
use crate::{privileged, ui};

/// The xkb options Caps Lock can take here; any other options are left alone.
const CAPS: [(&str, &str); 3] = [
    ("caps", "Caps Lock"),
    ("ctrl", "Control"),
    ("escape", "Escape"),
];
const CAPS_OPTIONS: [&str; 3] = ["ctrl:nocaps", "caps:escape", "caps:ctrl_modifier"];
/// Switches layouts once there's more than one, unless another `grp:` option already does.
const SWITCH: &str = "grp:alt_shift_toggle";
const RULES: &str = "/usr/share/X11/xkb/rules/evdev.lst";

struct Keyboard {
    status: gtk::Label,
    layouts: gtk::Box,
    note: gtk::Label,
}

pub fn build() -> gtk::Widget {
    make(Path::new("/sys"), Path::new("/dev"))
}

fn make(sys: &Path, dev: &Path) -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Keyboard", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let keyboard = Rc::new(Keyboard {
        status,
        layouts: ui::group(),
        note: ui::note(""),
    });
    let ini = read();
    let value = |key: &str, default: &str| {
        ini.get("input", key)
            .or_else(|| wayfire::get(&format!("input/{key}")))
            .unwrap_or_else(|| default.to_owned())
    };

    let board = Board::new(false);
    column.append(&board.frame);
    let report: Rc<dyn Fn(Result<(), String>)> = Rc::new({
        let keyboard = keyboard.clone();
        move |result| keyboard.report(result)
    });
    if let Some(card) = light_card(sys, dev, &board, report) {
        column.append(&ui::section("Keyboard light", None, &card));
    }
    column.append(&doors());

    let typing = ui::group();
    let rate: f64 = value("kb_repeat_rate", "40").parse().unwrap_or(40.0);
    let repeat = ui::slider(10.0, 60.0, 1.0, rate, "Slow", "Fast", {
        let keyboard = keyboard.clone();
        let later = ui::Debounce::saving();
        move |rate| {
            let keyboard = keyboard.clone();
            later.run(std::time::Duration::from_millis(250), move || {
                keyboard.set(&[("input/kb_repeat_rate", (rate.round() as i64).to_string())])
            });
        }
    });
    typing.append(&ui::row("Key repeat rate", None, &repeat));
    // Long to short reads left to right, so the slider runs backwards through the delay.
    let delay: f64 = value("kb_repeat_delay", "400").parse().unwrap_or(400.0);
    let wait = ui::slider(
        150.0,
        800.0,
        50.0,
        950.0 - delay.clamp(150.0, 800.0),
        "Long",
        "Short",
        {
            let keyboard = keyboard.clone();
            let later = ui::Debounce::saving();
            move |position| {
                let keyboard = keyboard.clone();
                // In the slider's steps of 50 ms, which a click between them doesn't keep to.
                let delay = ((950.0 - position) / 50.0).round() as i64 * 50;
                later.run(std::time::Duration::from_millis(250), move || {
                    keyboard.set(&[("input/kb_repeat_delay", delay.to_string())])
                });
            }
        },
    );
    typing.append(&ui::row("Delay until repeat", None, &wait));
    let options = value("xkb_options", "");
    let caps = ui::choice(&CAPS, caps_of(&options), {
        let keyboard = keyboard.clone();
        move |caps| keyboard.set_caps(caps)
    });
    ui::name(&caps, "Caps Lock key");
    typing.append(&ui::row("Caps Lock key", None, &caps));
    column.append(&ui::section("Typing", None, &typing));

    column.append(&ui::section(
        "Layouts",
        Some(&keyboard.note),
        &keyboard.layouts,
    ));
    keyboard.show_layouts();
    ui::status_at_top(&column, &keyboard.status);
    page.upcast()
}

/// The keyboard's light, as far as this laptop has one: its backlight's steps, and the four zones of its controller.
/// Draws what is set on `board`; showing it sends nothing.
fn light_card(
    sys: &Path,
    dev: &Path,
    board: &Board,
    report: Rc<dyn Fn(Result<(), String>)>,
) -> Option<gtk::Box> {
    let led = controls::detect(sys)
        .lights
        .into_iter()
        .find(|led| led.name.ends_with("kbd_backlight"));
    let node = kbd_light::find(sys, dev);
    if led.is_none() && node.is_none() {
        return None;
    }
    let card = ui::group();
    let saved = kbd_light::config_path().and_then(|file| kbd_light::load(&file));
    // A plain backlight is drawn as white under every key, as bright as its step.
    let white = |step: u32, max: u32| Setting {
        brightness: (step * 100 / max.max(1)) as u8,
        ..Setting::default()
    };
    if let Some(led) = led {
        let now =
            std::fs::read_to_string(sys.join("class/leds").join(&led.name).join("brightness"))
                .ok()
                .and_then(|text| text.trim().parse().ok())
                .unwrap_or(0);
        let levels = light::levels(led.max);
        let options: Vec<(&str, &str)> = levels
            .iter()
            .map(|(value, word)| (value.as_str(), word.as_str()))
            .collect();
        let own_picture = node.is_none();
        if own_picture {
            board.light(Some(white(now, led.max)));
        }
        let current = light::nearest(&levels, now);
        let held = Cell::new(levels.iter().position(|(value, _)| *value == current));
        let known: Vec<String> = levels.iter().map(|(value, _)| value.clone()).collect();
        let slot = ui::Slot::<gtk::Box>::default();
        let steps = ui::segmented(&options, &current, {
            let (board, report, slot) = (board.clone(), report.clone(), slot.clone());
            move |word| {
                if ui::putting_back() {
                    return;
                }
                let Ok(value) = word.parse::<u32>() else {
                    return;
                };
                let result = set_led(&led.name, value);
                if result.is_ok() {
                    held.set(known.iter().position(|known| known == word));
                    if own_picture {
                        board.light(Some(white(value, led.max)));
                    }
                } else {
                    // Once the press is over: the group is still letting the old one up.
                    let (slot, back) = (slot.clone(), held.get());
                    glib::idle_add_local_once(move || slot.put_back(|pill| ui::press(pill, back)));
                }
                report(result);
            }
        });
        slot.set(&steps);
        card.append(&ui::row("Keyboard backlight", None, &steps));
    }
    let Some(node) = node else {
        return Some(card);
    };
    // Looking sends nothing; it only says whether the udev rule has let this user in.
    if !controls::writable(&node) {
        card.append(&ui::row(
            "Not allowed yet",
            Some(
                "Your account can’t reach the keyboard’s controller. ./install.sh --root in autark-tools installs the permission.",
            ),
            &gtk::Box::default(),
        ));
        return Some(card);
    }
    board.light(Some(saved.unwrap_or_default()));
    let (board, sys, dev) = (board.clone(), sys.to_owned(), dev.to_owned());
    light::rows(&card, saved, move |setting| {
        // The controller is looked for at each pick, as its number can move while the page is open.
        let result = light::set_keyboard(
            kbd_light::find(&sys, &dev),
            Hidraw::open,
            kbd_light::config_path().as_deref(),
            setting,
        );
        if result.is_ok() {
            board.light(Some(*setting));
        }
        report(result);
    });
    Some(card)
}

/// Sets a LED through logind, which lets the person at the keyboard do it without root.
fn set_led(name: &str, value: u32) -> Result<(), String> {
    gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
        .and_then(|bus| {
            bus.call_sync(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1/session/auto",
                "org.freedesktop.login1.Session",
                "SetBrightness",
                Some(&("leds", name, value).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            )
        })
        .map(|_| ())
        .map_err(|error| format!("Couldn’t set the keyboard backlight: {}", error.message()))
}

/// The ways to the pages under this one.
fn doors() -> gtk::Box {
    let group = ui::group();
    for to in super::doors("keyboard") {
        group.append(&ui::door(
            &ui::tile(32, |palette| &palette.sys_gray, to.glyph),
            to.label,
            None,
            move |door| {
                let _ = door.activate_action("win.show-pane", Some(&to.id.to_variant()));
            },
        ));
    }
    group
}

fn read() -> Ini {
    Ini::parse(&std::fs::read_to_string(wayfire::ini_path()).unwrap_or_default())
}

/// What Caps Lock does under these xkb options.
fn caps_of(options: &str) -> &'static str {
    let options: Vec<&str> = options.split(',').map(str::trim).collect();
    if options.contains(&"caps:escape") {
        "escape"
    } else if options.contains(&"ctrl:nocaps") || options.contains(&"caps:ctrl_modifier") {
        "ctrl"
    } else {
        "caps"
    }
}

/// The xkb options with Caps Lock's set to `caps` and the others kept.
fn with_caps(options: &str, caps: &str) -> String {
    let mut kept: Vec<&str> = options
        .split(',')
        .map(str::trim)
        .filter(|option| !option.is_empty() && !CAPS_OPTIONS.contains(option))
        .collect();
    match caps {
        "ctrl" => kept.push("ctrl:nocaps"),
        "escape" => kept.push("caps:escape"),
        _ => {}
    }
    kept.join(",")
}

/// The xkb options with the layout switch added for more than one layout, or taken out for one.
fn with_switch(options: &str, layouts: usize) -> String {
    let mut kept: Vec<&str> = options
        .split(',')
        .map(str::trim)
        .filter(|option| !option.is_empty() && *option != SWITCH)
        .collect();
    if layouts > 1 && !kept.iter().any(|option| option.starts_with("grp:")) {
        kept.push(SWITCH);
    }
    kept.join(",")
}

/// `xkb_layout` and `xkb_variant` as (layout, variant) pairs.
fn layouts_of(layout: &str, variant: &str) -> Vec<(String, String)> {
    let variants: Vec<&str> = variant.split(',').map(str::trim).collect();
    layout
        .split(',')
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .enumerate()
        .map(|(index, code)| {
            (
                code.to_owned(),
                variants.get(index).unwrap_or(&"").to_string(),
            )
        })
        .collect()
}

/// Every layout and variant xkb knows, as (layout, variant, name).
fn known_layouts() -> Vec<(String, String, String)> {
    let text = std::fs::read_to_string(RULES).unwrap_or_default();
    let mut known = Vec::new();
    let mut section = "";
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("! ") {
            section = name.trim();
            continue;
        }
        let line = line.trim();
        let Some((code, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let rest = rest.trim();
        match section {
            "layout" => known.push((code.to_owned(), String::new(), rest.to_owned())),
            "variant" => {
                if let Some((layout, name)) = rest.split_once(": ") {
                    known.push((layout.to_owned(), code.to_owned(), name.to_owned()));
                }
            }
            _ => {}
        }
    }
    known
}

fn layout_name(known: &[(String, String, String)], layout: &str, variant: &str) -> String {
    known
        .iter()
        .find(|(code, var, _)| code == layout && var == variant)
        .map(|(_, _, name)| name.clone())
        .unwrap_or_else(|| {
            if variant.is_empty() {
                layout.to_owned()
            } else {
                format!("{layout} ({variant})")
            }
        })
}

impl Keyboard {
    fn report(&self, result: Result<(), String>) {
        self.status.set_visible(result.is_err());
        if let Err(error) = result {
            self.status.set_label(&error);
        }
    }

    fn set(&self, options: &[(&str, String)]) {
        self.report(wayfire::set(options));
    }

    fn input(&self, key: &str) -> String {
        read()
            .get("input", key)
            .or_else(|| wayfire::get(&format!("input/{key}")))
            .unwrap_or_default()
    }

    fn set_caps(&self, caps: &str) {
        self.set(&[(
            "input/xkb_options",
            with_caps(&self.input("xkb_options"), caps),
        )]);
    }

    fn show_layouts(self: &Rc<Self>) {
        ui::clear(&self.layouts);
        let known = known_layouts();
        let layouts = layouts_of(&self.input("xkb_layout"), &self.input("xkb_variant"));
        let layouts = if layouts.is_empty() {
            vec![("us".to_owned(), String::new())]
        } else {
            layouts
        };
        for (index, (layout, variant)) in layouts.iter().enumerate() {
            let name = layout_name(&known, layout, variant);
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
            ui::mark_row(&line);
            let code = gtk::Label::new(Some(layout));
            code.add_css_class("code");
            code.set_width_chars(4);
            code.set_xalign(0.0);
            line.append(&code);
            let label = gtk::Label::new(Some(&name));
            label.add_css_class("row-label");
            label.set_xalign(0.0);
            label.set_hexpand(true);
            line.append(&label);
            let keyboard = self.clone();
            let called = name.clone();
            let remove = ui::button("Remove", move |button| {
                let keyboard = keyboard.clone();
                privileged::confirm(
                    button,
                    &format!("Remove {called}?"),
                    "It leaves the layouts you switch between. You can add it again.",
                    "Remove",
                    move || {
                        let mut rest = layouts_of(
                            &keyboard.input("xkb_layout"),
                            &keyboard.input("xkb_variant"),
                        );
                        if index < rest.len() {
                            rest.remove(index);
                        }
                        keyboard.set_layouts(&rest);
                    },
                );
            });
            remove.add_css_class("danger");
            remove.set_sensitive(layouts.len() > 1);
            ui::name(&remove, &format!("Remove {name}"));
            line.append(&remove);
            self.layouts.append(&line);
        }
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
        ui::mark_row(&line);
        let keyboard = self.clone();
        line.append(&ui::button("Add a layout…", move |button| {
            keyboard.pick_layout(button.root().and_downcast::<gtk::Window>().as_ref())
        }));
        self.layouts.append(&line);
        let switch = self
            .input("xkb_options")
            .split(',')
            .map(str::trim)
            .find(|option| option.starts_with("grp:"))
            .map(str::to_owned);
        self.note
            .set_label(match (layouts.len(), switch.as_deref()) {
                (1, _) => "Add one to switch between them",
                (_, Some(SWITCH)) => "Switch with Alt+Shift",
                (_, Some(_)) => "Switch with the keys in xkb_options",
                (_, None) => "Only the first is in use",
            });
    }

    fn set_layouts(self: &Rc<Self>, layouts: &[(String, String)]) {
        let layout = layouts
            .iter()
            .map(|(code, _)| code.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let variant = layouts
            .iter()
            .map(|(_, variant)| variant.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let options = with_switch(&self.input("xkb_options"), layouts.len());
        self.set(&[
            ("input/xkb_layout", layout),
            ("input/xkb_variant", variant),
            ("input/xkb_options", options),
        ]);
        self.show_layouts();
    }

    /// A searchable list of every layout xkb knows; choosing one adds it.
    fn pick_layout(self: &Rc<Self>, parent: Option<&gtk::Window>) {
        let window = dialog("Add a layout", parent, 420, 480);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.add_css_class("page");
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search layouts")
            .build();
        ui::name(&search, "Search layouts");
        column.append(&search);
        let list = gtk::ListBox::new();
        list.add_css_class("choices");
        list.set_activate_on_single_click(true);
        let known = known_layouts();
        for (layout, variant, name) in &known {
            let row = gtk::ListBoxRow::new();
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let code = gtk::Label::new(Some(layout));
            code.add_css_class("code");
            code.set_width_chars(4);
            code.set_xalign(0.0);
            line.append(&code);
            let label = gtk::Label::new(Some(name));
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            line.append(&label);
            row.set_child(Some(&line));
            row.set_widget_name(&format!("{layout}\t{variant}"));
            ui::name(&row, name);
            list.append(&row);
        }
        let names: Rc<Vec<String>> = Rc::new(
            known
                .iter()
                .map(|(layout, _, name)| format!("{layout} {name}").to_lowercase())
                .collect(),
        );
        list.set_filter_func({
            let (search, names) = (search.clone(), names.clone());
            move |row| {
                let query = search.text().to_lowercase();
                query.is_empty()
                    || names.get(row.index() as usize).is_some_and(|name| {
                        query.split_whitespace().all(|word| name.contains(word))
                    })
            }
        });
        search.connect_search_changed({
            let list = list.clone();
            move |_| list.invalidate_filter()
        });
        let keyboard = self.clone();
        list.connect_row_activated({
            let window = window.downgrade();
            move |_, row| {
                let name = row.widget_name();
                let Some((layout, variant)) = name.split_once('\t') else {
                    return;
                };
                let mut layouts = layouts_of(
                    &keyboard.input("xkb_layout"),
                    &keyboard.input("xkb_variant"),
                );
                if layouts.is_empty() {
                    layouts.push(("us".to_owned(), String::new()));
                }
                if !layouts
                    .iter()
                    .any(|(code, var)| code == layout && var == variant)
                {
                    layouts.push((layout.to_owned(), variant.to_owned()));
                }
                keyboard.set_layouts(&layouts);
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            }
        });
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        column.append(&scrolled);
        window.set_child(Some(&column));
        window.present();
        search.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a display and a private bus"]
    fn a_backlight_step_logind_refuses_is_put_back() {
        // The private bus has no logind, so the call is refused.
        assert!(
            std::env::var("DBUS_SYSTEM_BUS_ADDRESS")
                .is_ok_and(|address| address.starts_with("unix:path=/tmp/")),
            "never the real logind"
        );
        gtk::init().expect("a display");
        let (sys, dev) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let led = sys.path().join("class/leds/test::kbd_backlight");
        std::fs::create_dir_all(&led).unwrap();
        std::fs::write(led.join("brightness"), "0\n").unwrap();
        std::fs::write(led.join("max_brightness"), "2\n").unwrap();
        let errors = Rc::new(std::cell::Cell::new(0));
        let card = light_card(sys.path(), dev.path(), &Board::new(false), {
            let errors = errors.clone();
            Rc::new(move |result: Result<(), String>| {
                errors.set(errors.get() + usize::from(result.is_err()));
            })
        })
        .expect("a backlight");
        fn steps(widget: &gtk::Widget, found: &mut Vec<gtk::ToggleButton>) {
            found.extend(widget.downcast_ref::<gtk::ToggleButton>().cloned());
            let mut next = widget.first_child();
            while let Some(child) = next {
                steps(&child, found);
                next = child.next_sibling();
            }
        }
        let mut buttons = Vec::new();
        steps(card.upcast_ref(), &mut buttons);
        assert!(buttons[0].is_active());
        buttons[1].set_active(true);
        crate::ui::tests::settle(200);
        assert_eq!(
            errors.get(),
            1,
            "refused once, and putting back asks nothing"
        );
        assert!(buttons[0].is_active(), "the step the light is still at");
    }

    #[test]
    fn caps_lock_options_swap_and_others_stay() {
        assert_eq!(caps_of("grp:alt_shift_toggle,caps:escape"), "escape");
        assert_eq!(
            with_caps("grp:alt_shift_toggle,caps:escape", "ctrl"),
            "grp:alt_shift_toggle,ctrl:nocaps"
        );
        assert_eq!(with_caps("ctrl:nocaps", "caps"), "");
    }

    #[test]
    fn the_switch_comes_and_goes_with_layouts() {
        assert_eq!(
            with_switch("caps:escape", 2),
            "caps:escape,grp:alt_shift_toggle"
        );
        assert_eq!(
            with_switch("caps:escape,grp:alt_shift_toggle", 1),
            "caps:escape"
        );
        assert_eq!(
            with_switch("grp:win_space_toggle", 2),
            "grp:win_space_toggle",
            "someone's own switch stays"
        );
    }

    #[test]
    fn layouts_pair_with_variants() {
        assert_eq!(
            layouts_of("us,de", ",nodeadkeys"),
            [
                ("us".to_owned(), String::new()),
                ("de".to_owned(), "nodeadkeys".to_owned())
            ]
        );
        assert_eq!(layouts_of("us", ""), [("us".to_owned(), String::new())]);
    }
    /// A fake laptop's /sys and /dev: a keyboard LED, the light's controller, or neither.
    fn laptop(name: &str, led: bool, node: Option<u32>) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("autark-keyboard-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let put = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put("sys/class/leds/.keep", "");
        put("dev/.keep", "");
        if led {
            put("sys/class/leds/platform::kbd_backlight/brightness", "2\n");
            put(
                "sys/class/leds/platform::kbd_backlight/max_brightness",
                "3\n",
            );
        }
        if let Some(mode) = node {
            put(
                "sys/class/hidraw/hidraw0/device/uevent",
                "HID_ID=0003:00001462:00001601\n",
            );
            put("dev/hidraw0", "");
            std::fs::set_permissions(
                root.join("dev/hidraw0"),
                std::fs::Permissions::from_mode(mode),
            )
            .unwrap();
        }
        root
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_light_s_rows_are_what_the_laptop_has() {
        use crate::ui::tests::settle;
        gtk::init().expect("a display");
        crate::load_css();
        let shown = |root: &Path| {
            let page = make(&root.join("sys"), &root.join("dev"));
            let window = gtk::Window::new();
            window.set_default_size(720, 900);
            window.add_css_class("settings");
            window.set_child(Some(&page));
            window.present();
            settle(300);
            (window, page)
        };
        type Case<'a> = (&'a str, bool, Option<u32>, &'a [&'a str], &'a [&'a str]);
        let cases: [Case; 4] = [
            (
                "none",
                false,
                None,
                &["Typing"],
                &["Keyboard light", "Effect"],
            ),
            (
                "led",
                true,
                None,
                &["Keyboard light", "Keyboard backlight"],
                &["Effect"],
            ),
            (
                "refused",
                false,
                Some(0o400),
                &["Not allowed yet"],
                &["Effect"],
            ),
            (
                "controller",
                false,
                Some(0o600),
                &["Effect", "Brightness"],
                &["Keyboard backlight"],
            ),
        ];
        for (name, led, node, there, absent) in cases {
            let root = laptop(name, led, node);
            let (window, page) = shown(&root);
            let said = words(&page);
            for text in there {
                assert!(
                    said.iter().any(|said| said == text),
                    "{name}: {text} in {said:?}"
                );
            }
            for text in absent {
                assert!(!said.iter().any(|said| said == text), "{name}: {text}");
            }
            window.close();
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    fn words(root: &gtk::Widget) -> Vec<String> {
        let mut found = Vec::new();
        if !root.is_visible() {
            return found;
        }
        if let Some(label) = root.downcast_ref::<gtk::Label>() {
            found.push(label.text().to_string());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(words(&widget));
            child = widget.next_sibling();
        }
        found
    }
}
