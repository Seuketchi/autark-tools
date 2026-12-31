//! Mouse & Touchpad: Wayfire's `[input]` options for pointers, set live over its IPC and kept in `wayfire.ini` (see
//! `wayfire.rs`). Wayfire applies a change at once, so there's nothing to restart.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use autark_common::theme::Palette;
use gtk::glib;
use gtk::prelude::*;

use crate::ui;
use crate::wayfire::{self, Ini};

mod devices;
mod picture;

use devices::Devices;
use picture::{Action, Picture, View};

/// Where the kernel lists what can point.
const INPUTS: &str = "/sys/class/input";
/// The design's signs for the two devices, on 24 units.
const PAD: &str = "M5 5L19 5A2 2 0 0 1 21 7L21 17A2 2 0 0 1 19 19L5 19A2 2 0 0 1 3 17L3 7A2 2 0 0 1 5 5ZM3 15L21 15M12 15L12 19";
const MOUSE: &str = "M12 3A5 5 0 0 1 17 8L17 16A5 5 0 0 1 7 16L7 8A5 5 0 0 1 12 3ZM12 7L12 10.5";
const PROFILES: [(&str, &str); 3] = [
    ("default", "Default"),
    ("adaptive", "Accelerate"),
    ("flat", "Flat"),
];
const CLICKS: [(&str, &str); 3] = [
    ("default", "Default"),
    ("button-areas", "Button areas"),
    ("clickfinger", "Number of fingers"),
];
const SCROLLS: [(&str, &str); 3] = [
    ("default", "Default"),
    ("two-finger", "Two fingers"),
    ("edge", "Along the edge"),
];

struct Mouse {
    status: gtk::Label,
    debounce: ui::Debounce,
}

fn read(key: &str) -> Option<String> {
    Ini::parse(&std::fs::read_to_string(wayfire::ini_path()).unwrap_or_default())
        .get("input", key)
        .or_else(|| wayfire::get(&format!("input/{key}")))
}

fn flag(key: &str, fallback: bool) -> bool {
    read(key).map_or(fallback, |value| value.trim() == "true")
}

fn number(key: &str, fallback: f64) -> f64 {
    read(key)
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(fallback)
}

pub fn build() -> gtk::Widget {
    build_with(INPUTS.into())
}

/// What the page changes as devices come and go and settings change. The page's root holds it; what is on the page
/// reaches it weakly.
struct Page {
    class: PathBuf,
    stack: gtk::Stack,
    picture: Picture,
    cards: [gtk::ToggleButton; 2],
    notes: [gtk::Label; 2],
    groups: [gtk::Box; 2],
    /// Where the "Ignore while a mouse is connected" row stands: at the end of the touchpad's rows, or alone over them
    /// while it is what switches the touchpad off.
    ignore: gtk::Box,
    over: gtk::Box,
}

impl Page {
    fn update(&self) {
        let devices = devices::read(&self.class);
        let Devices { touchpad, mouse } = &devices;
        let ignored = flag("disable_touchpad_while_mouse", false) && mouse.is_some() && *touchpad;
        self.notes[0].set_label(match (touchpad, ignored) {
            (false, _) => "No touchpad found",
            (true, true) => "Ignored while a mouse is connected",
            (true, false) => "Built in",
        });
        self.notes[1].set_label(mouse.as_deref().unwrap_or("No mouse connected"));
        for (card, note) in self.cards.iter().zip(&self.notes) {
            ui::describe(card, &note.label());
        }
        ui::lock(&self.groups[0], ignored);
        ui::lock(&self.groups[1], mouse.is_none());
        let home = if ignored { &self.over } else { &self.groups[0] };
        if self.ignore.parent().as_ref() != Some(home.upcast_ref()) {
            if let Some(from) = self.ignore.parent().and_downcast::<gtk::Box>() {
                from.remove(&self.ignore);
            }
            home.append(&self.ignore);
        }
        self.over.set_visible(ignored);

        let on_mouse = self.stack.visible_child_name().as_deref() == Some("mouse");
        let view = View {
            mouse: on_mouse,
            ignored: !on_mouse && ignored,
            absent: if on_mouse { mouse.is_none() } else { !touchpad },
            natural: if on_mouse {
                flag("mouse_natural_scroll", false)
            } else {
                flag("natural_scroll", true)
            },
            left_handed: flag("left_handed_mode", false),
            gesture: number("gesture_sensitivity", 1.0),
            action: Action::Rest,
        };
        // Unchanged, what is playing plays on.
        if (View {
            action: Action::Rest,
            ..self.picture.view()
        }) != view
        {
            self.picture.show(view);
        }
    }
}

/// One of the two cards that choose whose settings the page shows.
fn device_card(glyph: &'static str, label: &str) -> (gtk::ToggleButton, gtk::Label) {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let tile = ui::tile(32, |palette: &Palette| &palette.sys_gray, glyph);
    tile.set_valign(gtk::Align::Center);
    line.append(&tile);
    let words = ui::row_label(label, Some(""));
    let note = words
        .last_child()
        .and_downcast::<gtk::Label>()
        .expect("the note");
    line.append(&words);
    let card = gtk::ToggleButton::new();
    card.set_child(Some(&line));
    card.add_css_class("device-card");
    ui::name(&card, label);
    (card, note)
}

/// Plays `action` in the picture while the pointer or the keys are on `row`, and marks the row.
fn plays(row: &gtk::Box, page: &Rc<Page>, action: Action) {
    let start = {
        let (page, row) = (Rc::downgrade(page), row.downgrade());
        move || {
            if let (Some(page), Some(row)) = (page.upgrade(), row.upgrade()) {
                row.add_css_class("found");
                page.picture.play(action);
            }
        }
    };
    let stop = {
        let row = row.downgrade();
        move || {
            if let Some(row) = row.upgrade() {
                row.remove_css_class("found");
            }
        }
    };
    let pointer = gtk::EventControllerMotion::new();
    pointer.connect_enter({
        let start = start.clone();
        move |_, _, _| start()
    });
    pointer.connect_leave({
        let stop = stop.clone();
        move |_| stop()
    });
    row.add_controller(pointer);
    let keys = gtk::EventControllerFocus::new();
    keys.connect_enter(move |_| start());
    keys.connect_leave(move |_| stop());
    row.add_controller(keys);
}

fn build_with(class: PathBuf) -> gtk::Widget {
    let (root, column) = ui::page();
    column.append(&ui::title("Mouse & Touchpad", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let pane = Rc::new(Mouse {
        status,
        debounce: ui::Debounce::saving(),
    });

    let (pad_card, pad_note) = device_card(PAD, "Touchpad");
    let (mouse_card, mouse_note) = device_card(MOUSE, "Mouse");
    mouse_card.set_group(Some(&pad_card));
    pad_card.set_active(true);
    pad_card.set_widget_name("device:touchpad");
    mouse_card.set_widget_name("device:mouse");
    let cards = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    cards.set_homogeneous(true);
    cards.append(&pad_card);
    cards.append(&mouse_card);
    column.append(&cards);
    let picture = Picture::new();
    column.append(&picture.frame);

    let pad = ui::group();
    let mice = ui::group();
    pad.set_widget_name("pad");
    mice.set_widget_name("mice");
    let over = ui::group();
    let ignore = gtk::Box::new(gtk::Orientation::Vertical, 0);
    ignore.set_widget_name("ignore");
    let under = gtk::Box::new(gtk::Orientation::Vertical, 20);
    under.append(&over);
    under.append(&pad);
    let stack = gtk::Stack::new();
    stack.set_vhomogeneous(false);
    stack.add_named(&under, Some("touchpad"));
    stack.add_named(&mice, Some("mouse"));
    column.append(&stack);

    let page = Rc::new(Page {
        class,
        stack: stack.clone(),
        picture,
        cards: [pad_card.clone(), mouse_card.clone()],
        notes: [pad_note, mouse_note],
        groups: [pad.clone(), mice.clone()],
        ignore: ignore.clone(),
        over,
    });
    let again = {
        let page = Rc::downgrade(&page);
        move || {
            if let Some(page) = page.upgrade() {
                page.update();
            }
        }
    };
    for (card, name) in [(&pad_card, "touchpad"), (&mouse_card, "mouse")] {
        let stack = stack.downgrade();
        card.connect_toggled(move |card| {
            if card.is_active()
                && let Some(stack) = stack.upgrade()
            {
                stack.set_visible_child_name(name);
            }
        });
    }
    // Also turned by a search result, to show the row it found.
    stack.connect_visible_child_name_notify({
        let page = Rc::downgrade(&page);
        move |stack| {
            let Some(page) = page.upgrade() else {
                return;
            };
            let mouse = stack.visible_child_name().as_deref() == Some("mouse");
            page.cards[usize::from(mouse)].set_active(true);
            page.update();
        }
    });
    // A switch that changes what the picture shows says so.
    let shows = |option: &'static str, on: bool| {
        let (pane, again) = (pane.clone(), again.clone());
        ui::switch(on, move |on| {
            let kept = pane.set(option, on.to_string());
            again();
            kept
        })
    };
    let add = |group: &gtk::Box,
               label: &str,
               note: Option<&str>,
               end: &gtk::Widget,
               action: Option<Action>| {
        let row = ui::row(label, note, end);
        if let Some(action) = action {
            plays(&row, &page, action);
        }
        group.append(&row);
    };

    add(
        &pad,
        "Pointer speed",
        None,
        pane.speed(
            "input/touchpad_cursor_speed",
            number("touchpad_cursor_speed", 0.0),
        )
        .upcast_ref(),
        Some(Action::Point),
    );
    add(
        &pad,
        "Scroll speed",
        None,
        pane.scroll_speed(
            "input/touchpad_scroll_speed",
            number("touchpad_scroll_speed", 1.0),
        )
        .upcast_ref(),
        Some(Action::Scroll),
    );
    add(
        &pad,
        "Natural scrolling",
        Some("Content moves with your finger or wheel"),
        shows("input/natural_scroll", flag("natural_scroll", true)).upcast_ref(),
        Some(Action::Scroll),
    );
    add(
        &pad,
        "Tap to click",
        None,
        pane.toggle("input/tap_to_click", flag("tap_to_click", true))
            .upcast_ref(),
        Some(Action::Tap),
    );
    add(
        &pad,
        "Tap and drag",
        Some("Tap, then drag with the same finger"),
        pane.toggle("input/tap_and_drag", flag("tap_and_drag", true))
            .upcast_ref(),
        Some(Action::Tap),
    );
    add(
        &pad,
        "Gesture sensitivity",
        Some("For swipes between workspaces"),
        pane.gesture(
            "input/gesture_sensitivity",
            number("gesture_sensitivity", 1.0),
        )
        .upcast_ref(),
        Some(Action::Swipe),
    );
    add(
        &pad,
        "Acceleration",
        None,
        pane.profile(
            "input/touchpad_accel_profile",
            &read("touchpad_accel_profile").unwrap_or_else(|| "default".into()),
        )
        .upcast_ref(),
        Some(Action::Point),
    );
    add(
        &pad,
        "Scroll with",
        None,
        pane.choose("input/scroll_method", &SCROLLS, "default")
            .upcast_ref(),
        Some(Action::Scroll),
    );
    add(
        &pad,
        "Click with",
        None,
        pane.choose("input/click_method", &CLICKS, "default")
            .upcast_ref(),
        Some(Action::Tap),
    );
    add(
        &pad,
        "Ignore while typing",
        Some("Stops a palm from moving the pointer"),
        pane.toggle(
            "input/disable_touchpad_while_typing",
            flag("disable_touchpad_while_typing", true),
        )
        .upcast_ref(),
        None,
    );
    add(
        &ignore,
        "Ignore while a mouse is connected",
        None,
        shows(
            "input/disable_touchpad_while_mouse",
            flag("disable_touchpad_while_mouse", false),
        )
        .upcast_ref(),
        None,
    );
    add(
        &mice,
        "Pointer speed",
        None,
        pane.speed(
            "input/mouse_cursor_speed",
            number("mouse_cursor_speed", 0.0),
        )
        .upcast_ref(),
        Some(Action::Point),
    );
    add(
        &mice,
        "Scroll speed",
        None,
        pane.scroll_speed(
            "input/mouse_scroll_speed",
            number("mouse_scroll_speed", 1.0),
        )
        .upcast_ref(),
        Some(Action::Scroll),
    );
    add(
        &mice,
        "Natural scrolling",
        Some("Content moves with your finger or wheel"),
        shows(
            "input/mouse_natural_scroll",
            flag("mouse_natural_scroll", false),
        )
        .upcast_ref(),
        Some(Action::Scroll),
    );
    add(
        &mice,
        "Left-handed",
        Some("Swap the left and right buttons"),
        shows("input/left_handed_mode", flag("left_handed_mode", false)).upcast_ref(),
        Some(Action::Buttons),
    );
    add(
        &mice,
        "Middle click from both buttons",
        None,
        pane.toggle("input/middle_emulation", flag("middle_emulation", false))
            .upcast_ref(),
        Some(Action::Buttons),
    );
    add(
        &mice,
        "Acceleration",
        None,
        pane.profile(
            "input/mouse_accel_profile",
            &read("mouse_accel_profile").unwrap_or_else(|| "default".into()),
        )
        .upcast_ref(),
        Some(Action::Point),
    );
    column.append(&pane.status);
    page.update();

    // Devices come and go: while the page is shown, look again every two seconds.
    let looking = Rc::new(Cell::new(false));
    root.connect_map(move |root| {
        page.update();
        if looking.replace(true) {
            return;
        }
        let (page, looking, root) = (Rc::downgrade(&page), looking.clone(), root.downgrade());
        glib::timeout_add_local(Duration::from_secs(2), move || {
            match (page.upgrade(), root.upgrade()) {
                (Some(page), Some(root)) if root.is_mapped() => {
                    page.update();
                    glib::ControlFlow::Continue
                }
                _ => {
                    looking.set(false);
                    glib::ControlFlow::Break
                }
            }
        });
    });
    root.upcast()
}

impl Mouse {
    /// Says whether it went through.
    fn set(&self, option: &'static str, value: String) -> bool {
        let result = wayfire::set(&[(option, value)]);
        self.status.set_visible(result.is_err());
        let kept = result.is_ok();
        if let Err(error) = result {
            self.status.set_label(&error);
        }
        kept
    }

    fn toggle(self: &Rc<Self>, option: &'static str, on: bool) -> gtk::Switch {
        let this = self.clone();
        ui::switch(on, move |on| this.set(option, on.to_string()))
    }

    fn choose(
        self: &Rc<Self>,
        option: &'static str,
        options: &[(&str, &str)],
        fallback: &str,
    ) -> gtk::DropDown {
        let this = self.clone();
        let current =
            read(option.trim_start_matches("input/")).unwrap_or_else(|| fallback.to_owned());
        ui::choice(options, &current, move |value| {
            this.set(option, value.to_owned())
        })
    }

    fn profile(self: &Rc<Self>, option: &'static str, current: &str) -> gtk::DropDown {
        let this = self.clone();
        ui::choice(&PROFILES, current, move |value| {
            this.set(option, value.to_owned())
        })
    }

    /// A slider written 250 ms after it stops, with `step` of resolution.
    fn slider(
        self: &Rc<Self>,
        option: &'static str,
        (min, max, step): (f64, f64, f64),
        value: f64,
        left: &str,
        right: &str,
    ) -> gtk::Box {
        let this = self.clone();
        ui::slider(
            min,
            max,
            step,
            value.clamp(min, max),
            left,
            right,
            move |value| {
                let this = this.clone();
                let value = (value / step).round() * step;
                let again = this.clone();
                again.debounce.run(Duration::from_millis(250), move || {
                    this.set(option, format!("{value:.2}"))
                });
            },
        )
    }

    fn speed(self: &Rc<Self>, option: &'static str, value: f64) -> gtk::Box {
        self.slider(option, (-1.0, 1.0, 0.05), value, "Slow", "Fast")
    }

    fn scroll_speed(self: &Rc<Self>, option: &'static str, value: f64) -> gtk::Box {
        self.slider(option, (0.2, 3.0, 0.1), value, "Slow", "Fast")
    }

    fn gesture(self: &Rc<Self>, option: &'static str, value: f64) -> gtk::Box {
        self.slider(option, (0.1, 3.0, 0.1), value, "Low", "High")
    }
}

#[cfg(test)]
mod tests {
    use super::devices::tests::class;
    use super::*;

    fn find(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if widget.widget_name() == name {
            return Some(widget.clone());
        }
        std::iter::successors(widget.first_child(), gtk::Widget::next_sibling)
            .find_map(|child| find(&child, name))
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_page_shows_one_device_and_locks_what_cant_be_used() {
        let ini = wayfire::ini_path();
        assert!(ini.starts_with("/tmp"), "not the real {}", ini.display());
        std::fs::create_dir_all(ini.parent().expect("a folder")).unwrap();
        std::fs::write(&ini, "[input]\ndisable_touchpad_while_mouse = true\n").unwrap();
        gtk::init().expect("a display");
        let pad = ("ELAN Touchpad", "i2c-ELAN", "5", "2e0800000000003", "0");
        let mouse = ("MX Master 3S", "aa:bb", "0", "0", "903");
        let page = build_with(class("page", &[pad, mouse]));
        let stack = find(&page, "pad")
            .and_then(|pad| pad.ancestor(gtk::Stack::static_type()))
            .and_downcast::<gtk::Stack>()
            .expect("the stack");
        let locked = |name: &str| find(&page, name).expect(name).has_css_class("locked");
        let over_the_pad = || {
            let ignore = find(&page, "ignore").expect("the row");
            !ignore.is_ancestor(&find(&page, "pad").expect("pad"))
        };
        // The touchpad is off for the mouse: its rows are locked, and the way back on stands over them.
        assert_eq!(stack.visible_child_name().as_deref(), Some("touchpad"));
        assert!(locked("pad") && !locked("mice") && over_the_pad());
        let card = |name: &str| {
            find(&page, name)
                .and_downcast::<gtk::ToggleButton>()
                .expect(name)
        };
        card("device:mouse").set_active(true);
        assert_eq!(stack.visible_child_name().as_deref(), Some("mouse"));
        card("device:touchpad").set_active(true);
        // A search result on the other device's rows turns to them.
        let found = crate::window::find_row(&page, "Left-handed").expect("the row");
        crate::window::turn_to(&found);
        assert_eq!(stack.visible_child_name().as_deref(), Some("mouse"));
        assert!(card("device:mouse").is_active());

        // Without a mouse, its rows are locked and nothing ignores the touchpad.
        let page = build_with(class("alone", &[pad]));
        let locked = |name: &str| find(&page, name).expect(name).has_css_class("locked");
        assert!(locked("mice") && !locked("pad"));
    }
}
