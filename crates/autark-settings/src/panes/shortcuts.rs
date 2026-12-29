//! Shortcuts: every shortcut of the desktop's by group, over a keyboard that lights the keys of the one pointed at.
//! They are Wayfire's, written to `wayfire.ini`, which it rereads.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::shortcuts::{self, Row, Style};
use gtk::prelude::*;
use gtk::{gdk, glib};

use super::keyboard::board::Board;
use crate::wayfire::{self, Ini};
use crate::{privileged, ui};

struct Shortcuts {
    status: gtk::Label,
    board: Board,
    /// The tabs' place, and the tabs in it now.
    tabs: gtk::Box,
    shown: RefCell<Vec<String>>,
    list: gtk::Box,
    query: RefCell<String>,
    tab: RefCell<String>,
}

/// What the list shows: the tabs (none while searching) with the one chosen, and the groups under them, each with its
/// heading while searching.
struct View {
    tabs: Vec<String>,
    tab: String,
    sections: Vec<(Option<String>, Vec<Row>)>,
}

fn view(rows: Vec<Row>, query: &str, tab: &str) -> View {
    let searching = !query.trim().is_empty();
    let groups = shortcuts::grouped(rows.into_iter().filter(|row| row.matches(query)).collect());
    if searching {
        return View {
            tabs: Vec::new(),
            tab: tab.to_owned(),
            sections: groups
                .into_iter()
                .map(|(name, rows)| (Some(name), rows))
                .collect(),
        };
    }
    let tabs: Vec<String> = groups.iter().map(|(name, _)| name.clone()).collect();
    let at = tabs.iter().position(|name| name == tab).unwrap_or(0);
    View {
        tab: tabs.get(at).cloned().unwrap_or_default(),
        tabs,
        sections: groups
            .into_iter()
            .skip(at)
            .take(1)
            .map(|(_, rows)| (None, rows))
            .collect(),
    }
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Shortcuts", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let shortcuts = Rc::new(Shortcuts {
        status,
        board: Board::new(true),
        tabs: gtk::Box::new(gtk::Orientation::Horizontal, 0),
        shown: RefCell::default(),
        list: gtk::Box::new(gtk::Orientation::Vertical, 14),
        query: RefCell::default(),
        tab: RefCell::default(),
    });
    column.append(&shortcuts.board.frame);
    column.append(&shortcuts.bar());
    column.append(&shortcuts.tabs);
    column.append(&shortcuts.list);
    shortcuts.show();
    ui::status_at_top(&column, &shortcuts.status);
    page.upcast()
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
    const HIGH: [&str; 12] = [
        "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
    ];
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
        71 => "KP7",
        72 => "KP8",
        73 => "KP9",
        75 => "KP4",
        76 => "KP5",
        77 => "KP6",
        79 => "KP1",
        80 => "KP2",
        81 => "KP3",
        82 => "KP0",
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
        113 => "MUTE",
        114 => "VOLUMEDOWN",
        115 => "VOLUMEUP",
        183..=194 => HIGH[(code - 183) as usize],
        224 => "BRIGHTNESSDOWN",
        225 => "BRIGHTNESSUP",
        237 => "BLUETOOTH",
        248 => "MICMUTE",
        _ => return None,
    })
}

/// Keys that mean something with no modifier: function and media keys, and Print.
fn stands_alone(key: &str) -> bool {
    (key.starts_with('F') && key.len() > 1)
        || matches!(
            key,
            "SYSRQ"
                | "MUTE"
                | "VOLUMEDOWN"
                | "VOLUMEUP"
                | "BRIGHTNESSDOWN"
                | "BRIGHTNESSUP"
                | "BLUETOOTH"
                | "MICMUTE"
        )
}

/// The modifiers in `state`, as a binding names them, in the order the pane writes them.
fn modifiers_of(state: gdk::ModifierType) -> Vec<&'static str> {
    [
        (gdk::ModifierType::CONTROL_MASK, "<ctrl>"),
        (gdk::ModifierType::ALT_MASK, "<alt>"),
        (gdk::ModifierType::SHIFT_MASK, "<shift>"),
        (gdk::ModifierType::SUPER_MASK, "<super>"),
    ]
    .into_iter()
    .filter(|(mask, _)| state.contains(*mask))
    .map(|(_, name)| name)
    .collect()
}

/// A key press as a Wayfire binding, if it can be one: a modifier and a key, or a function key alone.
fn binding_of(code: u32, state: gdk::ModifierType) -> Option<String> {
    let key = evdev_name(code)?;
    let mut parts = modifiers_of(state);
    // Alone or with only Shift, a typing key would stop typing.
    if (parts.is_empty() || parts == ["<shift>"]) && !stands_alone(key) {
        return None;
    }
    let key = format!("KEY_{key}");
    parts.push(&key);
    Some(parts.join(" "))
}

/// A click with modifiers held as a Wayfire binding: a plain click would stop clicking.
fn click_binding(button: u32, state: gdk::ModifierType) -> Option<String> {
    let parts = modifiers_of(state);
    let button = match button {
        1 => "BTN_LEFT",
        2 => "BTN_MIDDLE",
        3 => "BTN_RIGHT",
        _ => return None,
    };
    (!parts.is_empty()).then(|| format!("{} {button}", parts.join(" ")))
}

/// The modifiers held and let go with no key between: Super on its own is a binding.
#[derive(Default)]
struct Bare {
    peak: Vec<&'static str>,
    other: bool,
}

impl Bare {
    fn modifier(key: gdk::Key) -> Option<&'static str> {
        match key {
            gdk::Key::Super_L | gdk::Key::Super_R | gdk::Key::Meta_L | gdk::Key::Meta_R => {
                Some("<super>")
            }
            gdk::Key::Control_L | gdk::Key::Control_R => Some("<ctrl>"),
            gdk::Key::Alt_L | gdk::Key::Alt_R => Some("<alt>"),
            gdk::Key::Shift_L | gdk::Key::Shift_R => Some("<shift>"),
            _ => None,
        }
    }

    fn press(&mut self, modifier: &'static str) {
        if !self.peak.contains(&modifier) {
            self.peak.push(modifier);
        }
    }

    /// A key that isn't a modifier went down, so this isn't a modifier on its own.
    fn key(&mut self) {
        self.other = true;
    }

    /// The caps of the modifiers held now.
    fn held(&self) -> Vec<String> {
        shortcuts::caps(&self.peak.join(" "))
    }

    /// A modifier came up: the binding, if the modifiers were held on their own.
    fn release(&mut self) -> Option<String> {
        let peak = std::mem::take(&mut self.peak);
        let other = std::mem::take(&mut self.other);
        if other || peak.is_empty() {
            return None;
        }
        let order = ["<ctrl>", "<alt>", "<shift>", "<super>"];
        let mut peak = peak;
        peak.sort_by_key(|name| order.iter().position(|o| o == name));
        Some(peak.join(" "))
    }
}

/// What a window that waits for keys says, for what the shortcut is made of.
fn prompt_for(style: Style, what: &str) -> (String, &'static str) {
    match style {
        Style::Keys => (
            format!("Press the keys for “{what}”"),
            "A modifier and a key, or a function key. Esc cancels.",
        ),
        Style::KeysOrModifier => (
            format!("Press the keys for “{what}”"),
            "A modifier and a key, or a modifier on its own, like Super: press it and let go. Esc cancels.",
        ),
        Style::Mouse => (
            format!("Hold the keys, then click, for “{what}”"),
            "Hold Ctrl, Alt, Shift or Super, and click a mouse button. Esc cancels.",
        ),
        Style::Modifier => (
            format!("Hold the keys for “{what}”"),
            "Hold Ctrl, Alt, Shift or Super, then let go. Esc cancels.",
        ),
    }
}

/// Listens on `window`, while `active`, for the keys (or the click) that make a shortcut of `style`; `chosen` gets the
/// binding. Esc calls `cancel`.
fn listen(
    window: &gtk::Window,
    style: Style,
    active: Rc<Cell<bool>>,
    cancel: impl Fn() + 'static,
    held: impl Fn(Vec<String>) + 'static,
    chosen: impl Fn(String) + 'static,
) {
    let held = Rc::new(held);
    let chosen = Rc::new(chosen);
    let bare = Rc::new(RefCell::new(Bare::default()));
    let by_modifier = matches!(style, Style::KeysOrModifier | Style::Modifier);
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let (active, bare, chosen) = (active.clone(), bare.clone(), chosen.clone());
        let held = held.clone();
        move |_, key, keycode, state| {
            if !active.get() {
                return glib::Propagation::Proceed;
            }
            if let Some(modifier) = Bare::modifier(key) {
                bare.borrow_mut().press(modifier);
                let keys = bare.borrow().held();
                held(keys);
                return glib::Propagation::Stop;
            }
            bare.borrow_mut().key();
            let code = keycode.saturating_sub(8);
            let state = state & gtk::accelerator_get_default_mod_mask();
            if code == 1 && state.is_empty() {
                cancel();
                return glib::Propagation::Stop;
            }
            if matches!(style, Style::Keys | Style::KeysOrModifier)
                && let Some(binding) = binding_of(code, state)
            {
                chosen(binding);
            }
            glib::Propagation::Stop
        }
    });
    keys.connect_key_released({
        let (active, chosen) = (active.clone(), chosen.clone());
        move |_, key, _, _| {
            if !active.get() || Bare::modifier(key).is_none() {
                return;
            }
            let binding = bare.borrow_mut().release();
            match binding {
                Some(binding) if by_modifier => chosen(binding),
                _ => held(Vec::new()),
            }
        }
    });
    window.add_controller(keys);
    if style == Style::Mouse {
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed({
            let (active, chosen) = (active.clone(), chosen.clone());
            move |gesture, _, _, _| {
                if !active.get() {
                    return;
                }
                let state = gesture.current_event_state() & gtk::accelerator_get_default_mod_mask();
                if let Some(binding) = click_binding(gesture.current_button(), state) {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    chosen(binding);
                }
            }
        });
        window.add_controller(click);
    }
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
}

impl Shortcuts {
    fn report(&self, result: Result<(), String>) {
        self.status.set_visible(result.is_err());
        if let Err(error) = result {
            self.status.set_label(&error);
        }
    }

    /// The search and the button to make a shortcut of your own.
    fn bar(self: &Rc<Self>) -> gtk::Box {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search shortcuts")
            .hexpand(true)
            .build();
        ui::name(&search, "Search shortcuts");
        search.connect_search_changed({
            let page = self.clone();
            move |search| {
                *page.query.borrow_mut() = search.text().to_string();
                page.show();
            }
        });
        bar.append(&search);
        let add = ui::button("Add a shortcut…", {
            let page = self.clone();
            move |button| page.add_custom(button.root().and_downcast::<gtk::Window>().as_ref())
        });
        ui::name(&add, "Add a shortcut that runs a command");
        add.set_valign(gtk::Align::Center);
        search.set_valign(gtk::Align::Center);
        bar.append(&add);
        bar
    }

    /// The tabs and the shortcuts of the one chosen, or all that the search fits.
    fn show(self: &Rc<Self>) {
        let query = self.query.borrow().clone();
        let tab = self.tab.borrow().clone();
        let view = view(shortcuts::rows(&read_text()), &query, &tab);
        self.tab.replace(view.tab.clone());
        // Kept while they are the same, so that the one just picked keeps the focus.
        if *self.shown.borrow() != view.tabs {
            ui::clear(&self.tabs);
            if !view.tabs.is_empty() {
                let options: Vec<(&str, &str)> = view
                    .tabs
                    .iter()
                    .map(|name| (name.as_str(), name.as_str()))
                    .collect();
                let page = self.clone();
                self.tabs
                    .append(&ui::segmented(&options, &view.tab, move |name| {
                        page.tab.replace(name.to_owned());
                        page.show();
                    }));
            }
            self.shown.replace(view.tabs.clone());
        }
        ui::clear(&self.list);
        self.board.show_keys(&[]);
        if view.sections.is_empty() {
            let none = gtk::Label::new(Some(if query.trim().is_empty() {
                "No shortcuts."
            } else {
                "No shortcut fits that."
            }));
            none.add_css_class("no-shortcut");
            let card = ui::group();
            card.append(&none);
            self.list.append(&card);
        }
        for (heading, rows) in view.sections {
            let card = ui::group();
            for row in &rows {
                card.append(&self.line(row));
            }
            match heading {
                Some(heading) => self.list.append(&ui::section(&heading, None, &card)),
                None => self.list.append(&card),
            }
        }
    }

    /// One shortcut: its name and what is wrong with it, its keys (each one changes it), and what can be done with it.
    /// While it is pointed at or has the focus, its first keys are lit on the keyboard above.
    fn line(self: &Rc<Self>, row: &Row) -> gtk::Box {
        let marks = row.marks();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        ui::mark_row(&line);
        line.add_css_class("shortcut");
        let text = ui::row_label(
            &row.label,
            (!marks.is_empty()).then(|| marks.join("\n")).as_deref(),
        );
        if !marks.is_empty()
            && let Some(note) = text.last_child()
        {
            note.add_css_class("error");
        }
        line.append(&text);
        let keys = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        keys.set_valign(gtk::Align::Center);
        let mut first = None;
        for (way, slot, set) in row.slots() {
            if first.is_some() {
                keys.append(&ui::note("or"));
            }
            first.get_or_insert_with(|| shortcuts::caps(&set.combo));
            let caps = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            for cap in shortcuts::caps(&set.combo) {
                let key = gtk::Label::new(Some(&cap));
                key.add_css_class("keycap");
                caps.append(&key);
            }
            let change = gtk::Button::builder().child(&caps).build();
            change.add_css_class("flat");
            change.add_css_class("keys");
            change.set_tooltip_text(Some("Change"));
            ui::name(
                &change,
                &format!(
                    "Change {} for {}",
                    shortcuts::caps(&set.combo).join("+"),
                    row.label.to_lowercase()
                ),
            );
            let (page, row) = (self.clone(), row.clone());
            change.connect_clicked(move |button| {
                page.capture(
                    button.root().and_downcast::<gtk::Window>().as_ref(),
                    &row,
                    way,
                    Some(slot),
                );
            });
            keys.append(&change);
        }
        line.append(&keys);
        // Another way to do it, shown with the row pointed at; or the first, always.
        let mut another = None;
        if let Some(way) = row.add_to() {
            let add = ui::button(if row.is_set() { "+" } else { "Set" }, {
                let (page, row) = (self.clone(), row.clone());
                move |button| {
                    page.capture(
                        button.root().and_downcast::<gtk::Window>().as_ref(),
                        &row,
                        way,
                        None,
                    );
                }
            });
            ui::name(
                &add,
                &if row.is_set() {
                    format!("Add another shortcut for {}", row.label.to_lowercase())
                } else {
                    format!("Set a shortcut for {}", row.label.to_lowercase())
                },
            );
            if row.is_set() {
                add.set_visible(false);
                another = Some(add.clone());
            }
            line.append(&add);
        }
        if row.resettable() && !row.at_default() {
            let reset = ui::button("Reset", {
                let (page, row) = (self.clone(), row.clone());
                move |button| {
                    page.reset(button.root().and_downcast::<gtk::Window>().as_ref(), &row);
                }
            });
            ui::name(
                &reset,
                &format!(
                    "Reset the shortcuts for {} to what Autark ships",
                    row.label.to_lowercase()
                ),
            );
            line.append(&reset);
        }
        self.pointing(&line, first.unwrap_or_default(), another);
        line
    }

    fn pointing(self: &Rc<Self>, line: &gtk::Box, caps: Vec<String>, another: Option<gtk::Button>) {
        let at = Rc::new(Cell::new((false, false)));
        let apply = {
            let (at, board, line) = (at.clone(), self.board.clone(), line.downgrade());
            let another = another.map(|button| button.downgrade());
            move |change: fn(&mut (bool, bool))| {
                let mut now = at.get();
                let was = now.0 || now.1;
                change(&mut now);
                at.set(now);
                let on = now.0 || now.1;
                if on == was {
                    return;
                }
                if let Some(line) = line.upgrade() {
                    if on {
                        line.add_css_class("shown");
                    } else {
                        line.remove_css_class("shown");
                    }
                }
                if let Some(another) = another.as_ref().and_then(glib::WeakRef::upgrade) {
                    another.set_visible(on);
                }
                board.show_keys(if on { &caps } else { &[] });
            }
        };
        let apply = Rc::new(apply);
        let pointer = gtk::EventControllerMotion::new();
        pointer.connect_enter({
            let apply = apply.clone();
            move |_, _, _| apply(|at| at.0 = true)
        });
        pointer.connect_leave({
            let apply = apply.clone();
            move |_| apply(|at| at.0 = false)
        });
        line.add_controller(pointer);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter({
            let apply = apply.clone();
            move |_| apply(|at| at.1 = true)
        });
        focus.connect_leave(move |_| apply(|at| at.1 = false));
        line.add_controller(focus);
    }

    /// Writes `changes` and what they take from another shortcut, once, and shows the list as it now is.
    fn put(self: &Rc<Self>, changes: Vec<(String, String)>, taking: &[(String, wayfire::Clash)]) {
        let mut writes: Vec<(String, String)> = Vec::new();
        for (binding, clash) in taking {
            // The other shortcut keeps whatever else it had; two taken from one option come out of one value.
            let have = writes
                .iter()
                .find(|(option, _)| *option == clash.option)
                .map_or_else(|| clash.keys.clone(), |(_, value)| value.clone());
            let rest = without_keys(&have, binding);
            writes.retain(|(option, _)| *option != clash.option);
            writes.push((clash.option.clone(), rest));
        }
        writes.extend(changes);
        let writes: Vec<(&str, String)> = writes
            .iter()
            .map(|(option, value)| (option.as_str(), value.clone()))
            .collect();
        // Wayfire rereads `wayfire.ini` when it changes, which is how `[command]`'s bindings apply.
        self.report(wayfire::write(&writes));
        self.show();
    }

    /// Says a shortcut isn't in the file any more (it was changed by hand while the list was open), and lists it again.
    fn gone(self: &Rc<Self>, label: &str) {
        self.report(Err(format!(
            "“{label}” isn't in wayfire.ini any more, so nothing was changed. The list shows the file as it is now."
        )));
        self.show();
    }

    /// Brings the shipped keys back for a shortcut, asking first if something else has them now.
    fn reset(self: &Rc<Self>, parent: Option<&gtk::Window>, row: &Row) {
        let Some(first) = row.ways.first() else {
            return;
        };
        let Some(row) = fresh(&first.option) else {
            self.gone(&row.label);
            return;
        };
        let changes = row.reset();
        let (options, keys) = reset_keys(&changes);
        let taking = clashes_for(&read_text(), &keys, &options);
        if taking.is_empty() {
            self.put(changes, &[]);
            return;
        }
        let message = taking
            .iter()
            .map(|(binding, clash)| clash_texts(&shortcuts::caps(binding).join("+"), clash).1)
            .collect::<Vec<_>>()
            .join("\n");
        let (label, _) = clash_texts(&shortcuts::caps(&taking[0].0).join("+"), &taking[0].1);
        let window = dialog("Reset shortcut", parent, 400, -1);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.add_css_class("page");
        let prompt = gtk::Label::new(Some(&format!("Reset “{}”?", row.label)));
        prompt.add_css_class("row-label");
        column.append(&prompt);
        let problem = ui::note(&message);
        problem.add_css_class("error");
        problem.set_wrap(true);
        column.append(&problem);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        let cancel = ui::button("Cancel", {
            let window = window.downgrade();
            move |_| {
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            }
        });
        buttons.append(&cancel);
        let yes = ui::button(&label, {
            let (page, window) = (self.clone(), window.downgrade());
            let (first, name) = (first.option.clone(), row.label.clone());
            move |_| {
                // The file may have changed meanwhile: what has the keys now is what goes.
                if let Some(row) = fresh(&first) {
                    let changes = row.reset();
                    let (options, keys) = reset_keys(&changes);
                    let taking = clashes_for(&read_text(), &keys, &options);
                    page.put(changes, &taking);
                } else {
                    page.gone(&name);
                }
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            }
        });
        yes.add_css_class("danger");
        buttons.append(&yes);
        column.append(&buttons);
        window.set_child(Some(&column));
        window.present();
    }

    /// Waits for the new keys of one shortcut (`slot`), or for another way to do it (`None`). The compositor's own
    /// shortcuts are held off meanwhile, so the keys of another one can be taken.
    fn capture(
        self: &Rc<Self>,
        parent: Option<&gtk::Window>,
        row: &Row,
        way: usize,
        slot: Option<usize>,
    ) {
        let Some(chosen_way) = row.ways.get(way) else {
            return;
        };
        let (option, style) = (chosen_way.option.clone(), chosen_way.style);
        let label = row.label.clone();
        let window = dialog(
            if slot.is_some() {
                "Change shortcut"
            } else {
                "Add a shortcut"
            },
            parent,
            400,
            -1,
        );
        let column = gtk::Box::new(gtk::Orientation::Vertical, 16);
        column.add_css_class("page");
        column.add_css_class("press");
        let (words, how) = prompt_for(style, &label);
        let prompt = gtk::Label::new(Some(&words));
        prompt.add_css_class("press-title");
        prompt.set_wrap(true);
        prompt.set_justify(gtk::Justification::Center);
        column.append(&prompt);
        let pressed = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        pressed.set_halign(gtk::Align::Center);
        show_pressed(&pressed, &[], false);
        column.append(&pressed);
        let hint = ui::note(how);
        hint.set_wrap(true);
        hint.set_xalign(0.5);
        hint.set_justify(gtk::Justification::Center);
        column.append(&hint);
        let problem = ui::note("");
        problem.add_css_class("error");
        problem.set_wrap(true);
        problem.set_xalign(0.5);
        problem.set_justify(gtk::Justification::Center);
        problem.set_visible(false);
        column.append(&problem);
        // The keys pressed that something else already has, while the pane offers to take them over.
        let pending: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let save = {
            let page = self.clone();
            let weak = window.downgrade();
            let (label, option) = (label.clone(), option.clone());
            move |binding: Option<String>| {
                // What the file says now, not what the list said when it was drawn; found by its option, as two
                // shortcuts can have the same name.
                let way = fresh(&option)
                    .and_then(|row| row.ways.into_iter().find(|way| way.option == option));
                if let Some(way) = way {
                    let taking = match &binding {
                        Some(binding) => clashes_for(
                            &read_text(),
                            std::slice::from_ref(binding),
                            std::slice::from_ref(&option),
                        ),
                        None => Vec::new(),
                    };
                    page.put(way.edit(slot, binding.as_deref()), &taking);
                } else {
                    page.gone(&label);
                }
                if let Some(window) = weak.upgrade() {
                    window.close();
                }
            }
        };
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::Center);
        if let Some(at) = slot {
            let many = chosen_way.slots.len() > 1;
            let combo =
                shortcuts::caps(&chosen_way.slots[at.min(chosen_way.slots.len() - 1)].combo)
                    .join("+");
            let off = ui::button(
                if many {
                    "Remove these keys"
                } else {
                    "Turn off"
                },
                {
                    let (save, combo, label) = (save.clone(), combo.clone(), label.clone());
                    move |button| {
                        let save = save.clone();
                        let verb = if many { "Remove" } else { "Turn off" };
                        privileged::confirm(
                            button,
                            &format!("{verb} {combo}?"),
                            &format!("These keys stop working for “{label}”."),
                            verb,
                            move || save(None),
                        );
                    }
                },
            );
            off.add_css_class("danger");
            ui::name(
                &off,
                &format!("{} {combo}", if many { "Remove" } else { "Turn off" },),
            );
            buttons.append(&off);
        }
        let cancel = ui::button("Cancel", {
            let window = window.downgrade();
            move |_| {
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            }
        });
        buttons.append(&cancel);
        let replace = ui::button("Replace it", {
            let (pending, save) = (pending.clone(), save.clone());
            move |_| {
                if let Some(binding) = pending.borrow_mut().take() {
                    save(Some(binding));
                }
            }
        });
        replace.add_css_class("suggested");
        replace.set_visible(false);
        buttons.append(&replace);
        column.append(&buttons);
        window.set_child(Some(&column));
        let board = self.board.clone();
        window.connect_close_request({
            let board = board.clone();
            move |_| {
                board.show_keys(&[]);
                glib::Propagation::Proceed
            }
        });

        listen(
            &window,
            style,
            Rc::new(Cell::new(true)),
            {
                let weak = window.downgrade();
                move || {
                    if let Some(window) = weak.upgrade() {
                        window.close();
                    }
                }
            },
            {
                let (pressed, pending) = (pressed.clone(), pending.clone());
                move |caps| {
                    // Keys waiting to be replaced stay shown.
                    if pending.borrow().is_none() {
                        show_pressed(&pressed, &caps, false);
                    }
                }
            },
            {
                let option = option.clone();
                move |binding| {
                    let caps = shortcuts::caps(&binding);
                    show_pressed(&pressed, &caps, true);
                    board.show_keys(&caps);
                    // Every binding in wayfire.ini counts, in whatever order its modifiers are written.
                    let taking = clashes_for(
                        &read_text(),
                        std::slice::from_ref(&binding),
                        std::slice::from_ref(&option),
                    );
                    match taking.first() {
                        Some((_, clash)) => {
                            let keys = caps.join("+");
                            let (words, _) = clash_texts(&keys, clash);
                            problem.set_label(&format!("{keys} already {}.", clash.does));
                            problem.set_visible(true);
                            hint.set_visible(false);
                            ui::describe(&replace, &words);
                            replace.set_visible(true);
                            *pending.borrow_mut() = Some(binding);
                        }
                        None => save(Some(binding)),
                    }
                }
            },
        );
        window.present();
    }

    /// A shortcut that runs a command of your own.
    fn add_custom(self: &Rc<Self>, parent: Option<&gtk::Window>) {
        let window = dialog("Add a shortcut", parent, 420, -1);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.add_css_class("page");
        let prompt = gtk::Label::new(Some("Run this command"));
        prompt.add_css_class("row-label");
        prompt.set_xalign(0.0);
        column.append(&prompt);
        let command = gtk::Entry::builder()
            .placeholder_text("a command, such as my-script --now")
            .activates_default(false)
            .build();
        ui::name(&command, "Command to run");
        column.append(&command);
        let armed = Rc::new(Cell::new(false));
        let keys = gtk::Button::with_label("Press the keys…");
        keys.set_halign(gtk::Align::Start);
        ui::describe(&keys, "Choose the keys");
        column.append(&keys);
        let problem = ui::note("");
        problem.add_css_class("error");
        problem.set_wrap(true);
        problem.set_visible(false);
        column.append(&problem);
        // The keys chosen.
        let chosen: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        let cancel = ui::button("Cancel", {
            let window = window.downgrade();
            move |_| {
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            }
        });
        buttons.append(&cancel);
        let add = ui::button("Add", {
            let (page, window) = (self.clone(), window.downgrade());
            let (command, chosen, problem) = (command.clone(), chosen.clone(), problem.clone());
            move |_| {
                let text = command.text().trim().to_owned();
                let Some(binding) = chosen.borrow().clone() else {
                    return;
                };
                if text.is_empty() {
                    return;
                }
                // What has the keys now is what goes.
                let taking = clashes_for(&read_text(), std::slice::from_ref(&binding), &[]);
                match shortcuts::new_custom(&read_text(), &text, &binding) {
                    Ok(writes) => {
                        page.put(writes, &taking);
                        if let Some(window) = window.upgrade() {
                            window.close();
                        }
                    }
                    // A command wayfire.ini can't hold as written: said here, and the window stays to change it.
                    Err(why) => {
                        problem.set_label(&why);
                        problem.set_visible(true);
                    }
                }
            }
        });
        add.set_sensitive(false);
        buttons.append(&add);
        column.append(&buttons);
        window.set_child(Some(&column));

        let ready = {
            let (add, command, chosen) = (add.clone(), command.clone(), chosen.clone());
            move || {
                add.set_sensitive(!command.text().trim().is_empty() && chosen.borrow().is_some())
            }
        };
        command.connect_changed({
            let ready = ready.clone();
            move |_| ready()
        });
        keys.connect_clicked({
            let (armed, keys) = (armed.clone(), keys.clone());
            move |_| {
                armed.set(true);
                keys.set_label("Press the keys…");
                keys.grab_focus();
            }
        });
        listen(
            &window,
            Style::Keys,
            armed.clone(),
            {
                let (armed, keys) = (armed.clone(), keys.clone());
                move || {
                    armed.set(false);
                    keys.set_label("Press the keys…");
                }
            },
            |_| {},
            {
                let (armed, keys, chosen) = (armed.clone(), keys.clone(), chosen.clone());
                move |binding| {
                    armed.set(false);
                    let caps = shortcuts::caps(&binding).join("+");
                    let taking = clashes_for(&read_text(), std::slice::from_ref(&binding), &[]);
                    match taking.first() {
                        Some((_, clash)) => {
                            let (words, message) = clash_texts(&caps, clash);
                            problem.set_label(&format!(
                                "{message} Add takes it: {}.",
                                words.to_lowercase()
                            ));
                            problem.set_visible(true);
                        }
                        None => problem.set_visible(false),
                    }
                    keys.set_label(&caps);
                    *chosen.borrow_mut() = Some(binding);
                    ready();
                }
            },
        );
        window.present();
    }
}

/// The keys pressed so far, large: filled once they make a shortcut, else with a gap for the rest.
fn show_pressed(line: &gtk::Box, caps: &[String], whole: bool) {
    ui::clear(line);
    let waiting = (!whole).then(|| "…".to_owned());
    for cap in caps.iter().chain(waiting.as_ref()) {
        let key = gtk::Label::new(Some(cap));
        key.add_css_class("keycap");
        key.add_css_class("big");
        if whole {
            key.add_css_class("lit");
        }
        line.append(&key);
    }
}

fn read_text() -> String {
    std::fs::read_to_string(wayfire::ini_path()).unwrap_or_default()
}

/// A shortcut as the file has it now.
fn fresh(option: &str) -> Option<Row> {
    shortcuts::rows(&read_text())
        .into_iter()
        .find(|row| row.ways.iter().any(|way| way.option == option))
}

/// What a reset sets: the options it writes keys to, and the keys it gives them.
fn reset_keys(changes: &[(String, String)]) -> (Vec<String>, Vec<String>) {
    let writes: Vec<&(String, String)> = changes
        .iter()
        .filter(|(option, _)| !option.starts_with("command/command_"))
        .collect();
    (
        writes.iter().map(|(option, _)| option.clone()).collect(),
        writes
            .iter()
            .flat_map(|(_, value)| shortcuts::alternatives(value))
            .collect(),
    )
}

/// What already has each of `bindings`, in whatever order the modifiers are written. The options in `own` don't
/// count: they are the ones being set.
fn clashes_for(text: &str, bindings: &[String], own: &[String]) -> Vec<(String, wayfire::Clash)> {
    let mut probe = Ini::parse(text);
    for option in own {
        if let Some((section, key)) = option.split_once('/') {
            probe.set(section, key, "none");
        }
    }
    bindings
        .iter()
        .filter_map(|binding| {
            wayfire::find_clash(&probe, binding, None).map(|clash| (binding.clone(), clash))
        })
        .collect()
}

/// `keys` (alternatives with `|`) without `binding`, whatever order its modifiers are in; `none` if that leaves none.
fn without_keys(keys: &str, binding: &str) -> String {
    wayfire::Clash {
        option: String::new(),
        keys: keys.to_owned(),
        owner: String::new(),
        does: String::new(),
        command: None,
    }
    .without(binding)
}

/// The Replace button's words and the warning over it, for keys `clash` already has.
fn clash_texts(keys: &str, clash: &wayfire::Clash) -> (String, String) {
    let label = format!("Turn off {keys} for {}", clash.owner);
    let mut message = format!(
        "{keys} already {}. Press other keys, or turn it off there and use it here.",
        clash.does
    );
    // A command's binding turned off is still listed, to set again; another option may not be.
    if clash.command.is_some() {
        message.push_str(" It stays in the list, to set again.");
    }
    (label, message)
}

/// A modal window over Settings, counted as Settings by the bar and dock.
pub(super) fn dialog(
    title: &str,
    parent: Option<&gtk::Window>,
    width: i32,
    height: i32,
) -> gtk::Window {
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

    const INI: &str = "[command]\nbinding_launcher = <super> KEY_SPACE\ncommand_launcher = autark-launcher\n\
                       binding_files = <super> KEY_E\ncommand_files = autark-launch --app autark-files -- autark-files\n\
                       [wm-actions]\ntoggle_fullscreen = <super> KEY_F\n";

    fn all() -> Vec<Row> {
        shortcuts::rows_with(INI, &|_| true)
    }

    #[test]
    fn bindings_read_and_capture() {
        assert_eq!(
            shortcuts::caps("<shift> <super> KEY_3"),
            ["Shift", "Super", "3"]
        );
        assert_eq!(
            shortcuts::caps("<ctrl> <alt> KEY_ESC"),
            ["Ctrl", "Alt", "Esc"]
        );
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
    fn every_key_a_shortcut_ships_with_can_be_captured_again() {
        // Media keys and the keypad are in the shipped file; changing one must be able to give it back.
        let none = gdk::ModifierType::empty();
        assert_eq!(binding_of(115, none).as_deref(), Some("KEY_VOLUMEUP"));
        assert_eq!(binding_of(224, none).as_deref(), Some("KEY_BRIGHTNESSDOWN"));
        assert_eq!(binding_of(248, none).as_deref(), Some("KEY_MICMUTE"));
        assert_eq!(
            binding_of(71, gdk::ModifierType::SUPER_MASK).as_deref(),
            Some("<super> KEY_KP7")
        );
        assert_eq!(
            binding_of(71, none),
            None,
            "a bare keypad digit would stop typing"
        );
        assert_eq!(
            binding_of(
                194,
                gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SUPER_MASK
            )
            .as_deref(),
            Some("<ctrl> <super> KEY_F24")
        );
    }

    #[test]
    fn a_click_with_modifiers_is_a_binding_and_a_plain_click_is_not() {
        assert_eq!(
            click_binding(1, gdk::ModifierType::SUPER_MASK).as_deref(),
            Some("<super> BTN_LEFT")
        );
        assert_eq!(
            click_binding(
                3,
                gdk::ModifierType::SUPER_MASK | gdk::ModifierType::CONTROL_MASK
            )
            .as_deref(),
            Some("<ctrl> <super> BTN_RIGHT")
        );
        assert_eq!(click_binding(1, gdk::ModifierType::empty()), None);
    }

    #[test]
    fn a_modifier_held_and_let_go_alone_is_a_binding() {
        let mut bare = Bare::default();
        bare.press("<super>");
        assert_eq!(bare.release().as_deref(), Some("<super>"));
        let mut bare = Bare::default();
        bare.press("<super>");
        bare.press("<alt>");
        assert_eq!(bare.release().as_deref(), Some("<alt> <super>"));
        // Super then a key is a shortcut with a key, not Super alone.
        let mut bare = Bare::default();
        bare.press("<super>");
        bare.key();
        assert_eq!(bare.release(), None);
        assert_eq!(bare.release(), None, "and what follows starts fresh");
    }

    #[test]
    fn a_shortcut_taken_by_another_app_is_a_clash_in_any_modifier_order() {
        let ini = "[command]\nbinding_files = <super> KEY_E\ncommand_files = autark-launch --app autark-files -- autark-files\n\
                   binding_l = <super> KEY_SPACE\ncommand_l = autark-launcher\n";
        // The launcher's keys (its own, so no clash with them) set to Super+E: Files has it.
        let own = ["command/binding_l".to_owned()];
        let taking = clashes_for(ini, &["<super> KEY_E".to_owned()], &own);
        let (binding, clash) = &taking[0];
        assert_eq!(binding, "<super> KEY_E");
        assert_eq!(clash.does, "opens Files");
        let (label, message) = clash_texts("Super+E", clash);
        assert_eq!(label, "Turn off Super+E for Files");
        assert!(
            message.starts_with("Super+E already opens Files."),
            "{message}"
        );
        // A Wayfire built-in is named as Wayfire's.
        let builtin = "[wm-actions]\ntoggle_fullscreen = <super> KEY_F\n";
        let taking = clashes_for(builtin, &["<super> KEY_F".to_owned()], &[]);
        let (label, message) = clash_texts("Super+F", &taking[0].1);
        assert_eq!(label, "Turn off Super+F for Wayfire's “toggle fullscreen”");
        assert!(message.contains("belongs to Wayfire's"), "{message}");
        // The keys captured come out in the pane's own order (ctrl, alt, shift, super); the file may have another.
        let ini = "[command]\nbinding_a = <super> <shift> KEY_3\ncommand_a = autark-shot screen\n";
        let captured = binding_of(
            4,
            gdk::ModifierType::SUPER_MASK | gdk::ModifierType::SHIFT_MASK,
        )
        .unwrap();
        assert_eq!(captured, "<shift> <super> KEY_3");
        assert_eq!(
            clashes_for(ini, std::slice::from_ref(&captured), &[]).len(),
            1
        );
        // The option being set doesn't clash with itself: its own keys are free to be set again.
        assert!(clashes_for(ini, &[captured], &["command/binding_a".to_owned()]).is_empty());
    }

    #[test]
    fn taking_keys_from_a_shortcut_leaves_its_other_keys() {
        assert_eq!(
            without_keys("<super> KEY_Q | <alt> KEY_F4", "<alt> KEY_F4"),
            "<super> KEY_Q"
        );
        assert_eq!(
            without_keys("<shift> <super> KEY_3", "<super> <shift> KEY_3"),
            "none"
        );
        assert_eq!(without_keys("none", "<super> KEY_3"), "none");
    }

    #[test]
    fn a_reset_that_would_take_keys_names_them() {
        // The launcher moved to Super+E, and Notes has Super+Space now; reset gives the launcher Super+Space back.
        let ini = "[command]\nbinding_launcher = <super> KEY_E\ncommand_launcher = autark-launcher\n\
                   binding_x = <super> KEY_SPACE\ncommand_x = autark-notes\n";
        let rows = shortcuts::rows_with(ini, &|_| true);
        let launcher = rows.iter().find(|row| row.label == "Launcher").unwrap();
        let changes = launcher.reset();
        let (options, keys) = reset_keys(&changes);
        assert_eq!(options, ["command/binding_launcher"]);
        assert_eq!(keys, ["<super> KEY_SPACE"]);
        let taking = clashes_for(ini, &keys, &options);
        assert_eq!(taking[0].1.owner, "Notes");
    }

    #[test]
    fn the_pane_and_the_shared_list_spell_the_same_keys_the_same() {
        for binding in [
            "<shift> <super> KEY_3",
            "<win> KEY_e",
            "<control> <alt> KEY_T",
            "<logo>",
        ] {
            assert_eq!(
                shortcuts::canonical(binding),
                wayfire::canonical_binding(binding),
                "{binding}"
            );
        }
    }

    #[test]
    fn without_a_search_one_group_shows_under_its_tab() {
        let view = view(all(), "", "Windows");
        assert_eq!(view.tabs.first().map(String::as_str), Some("Apps"));
        assert_eq!(view.tab, "Windows");
        assert_eq!(view.sections.len(), 1);
        assert_eq!(view.sections[0].0, None);
        assert!(view.sections[0].1.iter().all(|row| row.group == "Windows"));
        // A tab that has nothing left is given up for the first.
        assert_eq!(view_of("", "Gone").tab, "Apps");
    }

    fn view_of(query: &str, tab: &str) -> View {
        view(all(), query, tab)
    }

    #[test]
    fn a_search_runs_over_every_group_and_heads_each() {
        let view = view_of("super e", "Windows");
        assert!(view.tabs.is_empty());
        assert_eq!(view.sections[0].0.as_deref(), Some("Apps"));
        assert!(view_of("no such thing", "Apps").sections.is_empty());
    }

    fn texts(widget: &gtk::Widget) -> Vec<String> {
        let mut found = Vec::new();
        let mut waiting = vec![widget.clone()];
        while let Some(widget) = waiting.pop() {
            if !widget.is_visible() {
                continue;
            }
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                found.push(label.text().to_string());
            }
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                waiting.push(next);
            }
        }
        found
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_page_has_a_tab_for_each_group_and_shows_one() {
        use crate::ui::tests::settle;
        let ini = wayfire::ini_path();
        assert!(ini.starts_with("/tmp"), "not the real {}", ini.display());
        std::fs::create_dir_all(ini.parent().expect("a folder")).unwrap();
        std::fs::write(&ini, INI).unwrap();
        gtk::init().expect("a display");
        crate::load_css();
        let page = build();
        let window = gtk::Window::new();
        window.set_default_size(720, 900);
        window.add_css_class("settings");
        window.set_child(Some(&page));
        window.present();
        settle(300);
        let said = texts(&page);
        for text in ["Apps", "Windows", "Launcher", "Files"] {
            assert!(said.iter().any(|said| said == text), "{text} in {said:?}");
        }
        assert!(!said.iter().any(|said| said == "Fullscreen"), "{said:?}");
        // A row whose keys have the focus is shown, with the way to add more.
        let mut waiting = vec![page.clone()];
        let mut keys = None;
        while let Some(widget) = waiting.pop() {
            if widget.has_css_class("keys") && widget.tooltip_text().is_some() {
                keys = Some(widget.clone());
                break;
            }
            let mut child = widget.last_child();
            while let Some(previous) = child {
                child = previous.prev_sibling();
                waiting.push(previous);
            }
        }
        let keys = keys.expect("a shortcut's keys");
        let row = std::iter::successors(Some(keys.clone()), |widget| widget.parent())
            .find(|widget| widget.has_css_class("shortcut"))
            .expect("its row");
        assert!(!texts(&page).iter().any(|said| said == "+"));
        keys.grab_focus();
        settle(100);
        assert!(row.has_css_class("shown"));
        assert!(texts(&page).iter().any(|said| said == "+"));
        window.close();
    }
}
