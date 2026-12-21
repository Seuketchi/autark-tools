//! Keyboard: key repeat, what Caps Lock does, the layouts (Alt+Shift switches between them), and the
//! desktop's shortcuts. All of it is Wayfire's, set live over its IPC and kept in `wayfire.ini`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::ui;
use crate::wayfire::{self, Ini};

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

/// The shortcuts the pane offers: what they do, the command Wayfire runs, and its name in `[command]`
/// if there isn't one yet.
const SHORTCUTS: [(&str, &str, &str); 5] = [
    ("Open the launcher", "autark-launcher", "launcher"),
    (
        "Screenshot of the screen",
        "autark-shot screen",
        "shot_screen",
    ),
    (
        "Screenshot of an area or window",
        "autark-shot area",
        "shot_area",
    ),
    ("Screenshot options", "autark-shot options", "shot_options"),
    ("Force quit", "autark-monitor --force-quit", "force_quit"),
];

struct Keyboard {
    status: gtk::Label,
    layouts: gtk::Box,
    note: gtk::Label,
    shortcuts: gtk::Box,
}

pub fn build() -> gtk::Widget {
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
        shortcuts: ui::group(),
    });
    let ini = read();
    let value = |key: &str, default: &str| {
        ini.get("input", key)
            .or_else(|| wayfire::get(&format!("input/{key}")))
            .unwrap_or_else(|| default.to_owned())
    };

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
    caps.update_property(&[gtk::accessible::Property::Label("Caps Lock key")]);
    typing.append(&ui::row("Caps Lock key", None, &caps));
    column.append(&typing);

    column.append(&ui::section(
        "Layouts",
        Some(&keyboard.note),
        &keyboard.layouts,
    ));
    keyboard.show_layouts();
    column.append(&ui::section(
        "Shortcuts",
        Some(&ui::note("Kept in wayfire.ini")),
        &keyboard.shortcuts,
    ));
    keyboard.show_shortcuts();
    ui::status_at_top(&column, &keyboard.status);
    page.upcast()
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

/// A binding as keycaps: "<shift> <super> KEY_3" is Shift, Super, 3.
fn keycaps(binding: &str) -> Vec<String> {
    binding
        .split_whitespace()
        .map(|part| match part.trim_matches(|c| c == '<' || c == '>') {
            "super" | "logo" => "Super".to_owned(),
            "shift" => "Shift".to_owned(),
            "ctrl" => "Ctrl".to_owned(),
            "alt" => "Alt".to_owned(),
            key => key_label(key.strip_prefix("KEY_").unwrap_or(key)),
        })
        .collect()
}

fn key_label(key: &str) -> String {
    match key {
        "SPACE" => "Space".into(),
        "ESC" => "Esc".into(),
        "ENTER" => "Enter".into(),
        "TAB" => "Tab".into(),
        "BACKSPACE" => "Backspace".into(),
        "DELETE" => "Delete".into(),
        "SYSRQ" => "Print".into(),
        "MINUS" => "-".into(),
        "EQUAL" => "=".into(),
        "COMMA" => ",".into(),
        "DOT" => ".".into(),
        "SLASH" => "/".into(),
        "SEMICOLON" => ";".into(),
        "APOSTROPHE" => "'".into(),
        "GRAVE" => "`".into(),
        "BACKSLASH" => "\\".into(),
        "LEFTBRACE" => "[".into(),
        "RIGHTBRACE" => "]".into(),
        "UP" => "↑".into(),
        "DOWN" => "↓".into(),
        "LEFT" => "←".into(),
        "RIGHT" => "→".into(),
        key if key.len() == 1 || key.starts_with('F') && key[1..].parse::<u8>().is_ok() => {
            key.to_owned()
        }
        key => {
            let mut chars = key.chars();
            chars
                .next()
                .map(|first| first.to_string() + &chars.as_str().to_lowercase())
                .unwrap_or_default()
        }
    }
}

/// The Linux key name for an evdev code, for the keys a shortcut can use.
fn evdev_name(code: u32) -> Option<&'static str> {
    const ROW: [&str; 12] = [
        "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "MINUS", "EQUAL",
    ];
    const TOP: [&str; 12] = [
        "Q",
        "W",
        "E",
        "R",
        "T",
        "Y",
        "U",
        "I",
        "O",
        "P",
        "LEFTBRACE",
        "RIGHTBRACE",
    ];
    const HOME: [&str; 12] = [
        "A",
        "S",
        "D",
        "F",
        "G",
        "H",
        "J",
        "K",
        "L",
        "SEMICOLON",
        "APOSTROPHE",
        "GRAVE",
    ];
    const BOTTOM: [&str; 10] = ["Z", "X", "C", "V", "B", "N", "M", "COMMA", "DOT", "SLASH"];
    const FUNCTION: [&str; 10] = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10"];
    Some(match code {
        1 => "ESC",
        2..=13 => ROW[(code - 2) as usize],
        14 => "BACKSPACE",
        15 => "TAB",
        16..=27 => TOP[(code - 16) as usize],
        28 => "ENTER",
        30..=41 => HOME[(code - 30) as usize],
        43 => "BACKSLASH",
        44..=53 => BOTTOM[(code - 44) as usize],
        57 => "SPACE",
        59..=68 => FUNCTION[(code - 59) as usize],
        87 => "F11",
        88 => "F12",
        99 => "SYSRQ",
        102 => "HOME",
        103 => "UP",
        104 => "PAGEUP",
        105 => "LEFT",
        106 => "RIGHT",
        107 => "END",
        108 => "DOWN",
        109 => "PAGEDOWN",
        110 => "INSERT",
        111 => "DELETE",
        _ => return None,
    })
}

/// A key press as a Wayfire binding, if it can be one: a modifier and a key, or a function key alone.
fn binding_of(code: u32, state: gdk::ModifierType) -> Option<String> {
    let key = evdev_name(code)?;
    let mut parts = Vec::new();
    for (mask, name) in [
        (gdk::ModifierType::CONTROL_MASK, "<ctrl>"),
        (gdk::ModifierType::ALT_MASK, "<alt>"),
        (gdk::ModifierType::SHIFT_MASK, "<shift>"),
        (gdk::ModifierType::SUPER_MASK, "<super>"),
    ] {
        if state.contains(mask) {
            parts.push(name);
        }
    }
    // Alone or with only Shift, a typing key would stop typing.
    let function = (key.starts_with('F') && key.len() > 1) || key == "SYSRQ";
    if (parts.is_empty() || parts == ["<shift>"]) && !function {
        return None;
    }
    let key = format!("KEY_{key}");
    parts.push(&key);
    Some(parts.join(" "))
}

/// Where each shortcut's binding lives in `[command]`: the name after `command_`, found by its command.
fn command_name(ini: &Ini, command: &str, fallback: &str) -> String {
    ini.keys("command")
        .into_iter()
        .filter_map(|key| key.strip_prefix("command_").map(str::to_owned))
        .find(|name| ini.get("command", &format!("command_{name}")).as_deref() == Some(command))
        .unwrap_or_else(|| fallback.to_owned())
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
            let remove = ui::button("Remove", move |_| {
                let mut rest = layouts_of(
                    &keyboard.input("xkb_layout"),
                    &keyboard.input("xkb_variant"),
                );
                if index < rest.len() {
                    rest.remove(index);
                }
                keyboard.set_layouts(&rest);
            });
            remove.add_css_class("danger");
            remove.set_sensitive(layouts.len() > 1);
            remove.update_property(&[gtk::accessible::Property::Label(&format!("Remove {name}"))]);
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
        search.update_property(&[gtk::accessible::Property::Label("Search layouts")]);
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
            row.update_property(&[gtk::accessible::Property::Label(name)]);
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

    fn show_shortcuts(self: &Rc<Self>) {
        ui::clear(&self.shortcuts);
        let ini = read();
        for (what, command, fallback) in SHORTCUTS {
            let name = command_name(&ini, command, fallback);
            let binding = ini.get("command", &format!("binding_{name}"));
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
            ui::mark_row(&line);
            let label = gtk::Label::new(Some(what));
            label.add_css_class("row-label");
            label.set_xalign(0.0);
            label.set_hexpand(true);
            line.append(&label);
            let keys = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            keys.set_valign(gtk::Align::Center);
            match &binding {
                Some(binding) => {
                    for cap in keycaps(binding) {
                        let key = gtk::Label::new(Some(&cap));
                        key.add_css_class("keycap");
                        keys.append(&key);
                    }
                }
                None => keys.append(&ui::note("Not set")),
            }
            line.append(&keys);
            let keyboard = self.clone();
            let change = ui::button(
                if binding.is_some() { "Change" } else { "Set" },
                move |button| {
                    keyboard.capture(
                        button.root().and_downcast::<gtk::Window>().as_ref(),
                        what,
                        command,
                        fallback,
                    );
                },
            );
            change.update_property(&[gtk::accessible::Property::Label(&format!(
                "Change the shortcut for {}",
                what.to_lowercase()
            ))]);
            line.append(&change);
            self.shortcuts.append(&line);
        }
    }

    /// Waits for the new keys of one shortcut. The compositor's own shortcuts are held off meanwhile,
    /// so the keys of another one can be taken.
    fn capture(
        self: &Rc<Self>,
        parent: Option<&gtk::Window>,
        what: &'static str,
        command: &'static str,
        fallback: &'static str,
    ) {
        let window = dialog("Change shortcut", parent, 380, -1);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.add_css_class("page");
        let prompt = gtk::Label::new(Some(&format!("Press the keys for “{what}”")));
        prompt.add_css_class("row-label");
        prompt.set_wrap(true);
        column.append(&prompt);
        let hint = ui::note("A modifier and a key, or a function key. Esc cancels.");
        hint.set_wrap(true);
        column.append(&hint);
        let problem = ui::note("");
        problem.add_css_class("error");
        problem.set_wrap(true);
        problem.set_visible(false);
        column.append(&problem);
        // The keys pressed that something else already has, while the pane offers to take them over.
        let pending: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let name = command_name(&read(), command, fallback);
        let save = {
            let keyboard = self.clone();
            let weak = window.downgrade();
            let name = name.clone();
            move |binding: String, from: Option<wayfire::Clash>| {
                // Wayfire rereads `wayfire.ini` when it changes, which is how `[command]`'s bindings apply.
                let mut options = Vec::new();
                if let Some(clash) = &from {
                    options.push((clash.option.clone(), clash.without(&binding)));
                }
                options.push((format!("command/binding_{name}"), binding));
                options.push((format!("command/command_{name}"), command.to_owned()));
                let options: Vec<(&str, String)> = options
                    .iter()
                    .map(|(option, value)| (option.as_str(), value.clone()))
                    .collect();
                keyboard.report(wayfire::write(&options));
                keyboard.show_shortcuts();
                if let Some(window) = weak.upgrade() {
                    window.close();
                }
            }
        };
        let replace = ui::button("Replace it", {
            let pending = pending.clone();
            let save = save.clone();
            let name = name.clone();
            move |_| {
                if let Some(binding) = pending.borrow_mut().take() {
                    // The file may have changed since the keys were pressed: whatever has them now is what goes.
                    let clash = wayfire::find_clash(&read(), &binding, Some(&name));
                    save(binding, clash);
                }
            }
        });
        replace.add_css_class("danger");
        replace.set_halign(gtk::Align::Start);
        replace.set_visible(false);
        column.append(&replace);
        let cancel = ui::button("Cancel", {
            let window = window.downgrade();
            move |_| {
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            }
        });
        cancel.set_halign(gtk::Align::End);
        column.append(&cancel);
        window.set_child(Some(&column));

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = window.downgrade();
        keys.connect_key_pressed(move |_, _, keycode, state| {
            let code = keycode.saturating_sub(8);
            let state = state & gtk::accelerator_get_default_mod_mask();
            if code == 1 && state.is_empty() {
                if let Some(window) = weak.upgrade() {
                    window.close();
                }
                return glib::Propagation::Stop;
            }
            let Some(binding) = binding_of(code, state) else {
                return glib::Propagation::Stop;
            };
            // Every binding in wayfire.ini counts, in whatever order its modifiers are written.
            match wayfire::find_clash(&read(), &binding, Some(&name)) {
                Some(clash) => {
                    let keys = keycaps(&binding).join("+");
                    let (label, message) = clash_texts(&keys, &clash);
                    problem.set_label(&message);
                    problem.set_visible(true);
                    replace.set_label(&label);
                    replace.update_property(&[gtk::accessible::Property::Label(&label)]);
                    replace.set_visible(true);
                    *pending.borrow_mut() = Some(binding);
                }
                None => save(binding, None),
            }
            glib::Propagation::Stop
        });
        window.add_controller(keys);
        window.connect_map(|window| {
            if let Some(toplevel) = window.surface().and_downcast::<gdk::Toplevel>() {
                toplevel.inhibit_system_shortcuts(None::<&gdk::Event>);
            }
        });
        window.connect_unmap(|window| {
            if let Some(toplevel) = window.surface().and_downcast::<gdk::Toplevel>() {
                toplevel.restore_system_shortcuts();
            }
        });
        window.present();
    }
}

/// Whether this pane can set the shortcut that `clash` holds again: only its own few.
fn editable_here(clash: &wayfire::Clash) -> bool {
    clash
        .command
        .as_deref()
        .is_some_and(|command| SHORTCUTS.iter().any(|(_, own, _)| *own == command))
}

/// The Replace button's words and the warning over it, for keys `clash` already has.
fn clash_texts(keys: &str, clash: &wayfire::Clash) -> (String, String) {
    let label = format!("Turn off {keys} for {}", clash.owner);
    let mut message = format!(
        "{keys} already {}. Press other keys, or turn it off there and use it here.",
        clash.does
    );
    if !editable_here(clash) {
        message.push_str(if clash.command.is_some() {
            " It can't be turned back on from this pane."
        } else {
            " It's one of Wayfire's own, and can't be turned back on from this pane."
        });
    }
    (label, message)
}

/// A modal window over Settings, counted as Settings by the bar and dock.
fn dialog(title: &str, parent: Option<&gtk::Window>, width: i32, height: i32) -> gtk::Window {
    let window = gtk::Window::builder()
        .title(title)
        .modal(true)
        .resizable(false)
        .default_width(width)
        .default_height(height)
        .build();
    window.set_transient_for(parent);
    window.set_application(parent.and_then(|parent| parent.application()).as_ref());
    window.add_css_class("settings");
    window.add_css_class("dialog");
    window
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn bindings_read_and_capture() {
        assert_eq!(keycaps("<shift> <super> KEY_3"), ["Shift", "Super", "3"]);
        assert_eq!(keycaps("<ctrl> <alt> KEY_ESC"), ["Ctrl", "Alt", "Esc"]);
        assert_eq!(
            binding_of(57, gdk::ModifierType::SUPER_MASK).as_deref(),
            Some("<super> KEY_SPACE")
        );
        assert_eq!(
            binding_of(
                4,
                gdk::ModifierType::SUPER_MASK | gdk::ModifierType::SHIFT_MASK
            )
            .as_deref(),
            Some("<shift> <super> KEY_3")
        );
        assert_eq!(
            binding_of(30, gdk::ModifierType::empty()),
            None,
            "a plain letter would stop typing"
        );
        assert_eq!(binding_of(30, gdk::ModifierType::SHIFT_MASK), None);
        assert_eq!(
            binding_of(88, gdk::ModifierType::empty()).as_deref(),
            Some("KEY_F12")
        );
    }

    #[test]
    fn a_shortcut_taken_by_another_app_is_a_clash_in_any_modifier_order() {
        let ini = Ini::parse(
            "[command]\nbinding_files = <super> KEY_E\ncommand_files = autark-launch --app autark-files -- autark-files\n\
             binding_l = <super> KEY_SPACE\ncommand_l = autark-launcher\n",
        );
        // Launcher (name `l`) set to Super+E: Files has it.
        let clash = wayfire::find_clash(&ini, "<super> KEY_E", Some("l")).unwrap();
        assert_eq!(clash.does, "opens Files");
        let (label, message) = clash_texts("Super+E", &clash);
        assert_eq!(label, "Turn off Super+E for Files");
        assert_eq!(
            format!(
                "{} already {}",
                keycaps("<super> KEY_E").join("+"),
                clash.does
            ),
            "Super+E already opens Files"
        );
        assert!(
            message.starts_with("Super+E already opens Files."),
            "{message}"
        );
        assert!(
            message.ends_with("can't be turned back on from this pane."),
            "{message}"
        );
        // The launcher's own binding can be set again here, so no warning of that.
        let taken =
            Ini::parse("[command]\nbinding_x = <super> KEY_L\ncommand_x = autark-launcher\n");
        let clash = wayfire::find_clash(&taken, "<super> KEY_L", None).unwrap();
        assert!(!clash_texts("Super+L", &clash).1.contains("turned back on"));
        // A Wayfire built-in can't.
        let builtin = Ini::parse("[wm-actions]\ntoggle_fullscreen = <super> KEY_F\n");
        let clash = wayfire::find_clash(&builtin, "<super> KEY_F", None).unwrap();
        let (label, message) = clash_texts("Super+F", &clash);
        assert_eq!(label, "Turn off Super+F for Wayfire's “toggle fullscreen”");
        assert!(message.contains("Wayfire's own"), "{message}");
        // The keys captured come out in the pane's own order (ctrl, alt, shift, super); the file may have another.
        let ini = Ini::parse(
            "[command]\nbinding_a = <super> <shift> KEY_3\ncommand_a = autark-shot screen\n",
        );
        let captured = binding_of(
            4,
            gdk::ModifierType::SUPER_MASK | gdk::ModifierType::SHIFT_MASK,
        )
        .unwrap();
        assert_eq!(captured, "<shift> <super> KEY_3");
        assert!(wayfire::find_clash(&ini, &captured, Some("b")).is_some());
    }

    #[test]
    fn shortcuts_are_found_by_command() {
        let ini =
            Ini::parse("[command]\nbinding_l = <super> KEY_SPACE\ncommand_l = autark-launcher\n");
        assert_eq!(command_name(&ini, "autark-launcher", "launcher"), "l");
        assert_eq!(
            command_name(&ini, "autark-shot area", "shot_area"),
            "shot_area"
        );
    }
}
