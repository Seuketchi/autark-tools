//! Keyboard: the way to the shortcuts, key repeat, what Caps Lock does, and the layouts (Alt+Shift switches between
//! them). All of it is Wayfire's, set live over its IPC and kept in `wayfire.ini`.

pub(super) mod board;

use std::rc::Rc;

use gtk::prelude::*;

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
}
