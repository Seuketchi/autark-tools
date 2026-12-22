//! The Tools page: a rail of the small tools one reaches for, a dot on the ones that are on, and an edit mode (the Edit button
//! in the top row) to drag them into another order, hide some and bring them back from a tray. The order and the hidden ones
//! are kept in `island-tools.toml`.
//!
//! Some tools act at once (keep awake, the mic). Some hide the Island first and then act, because they look at the screen
//! (text, the colour picker, the screenshot, the recorder) or open a window of their own (the clipboard). Two open another
//! page (the camera and the scratchpad). The macOS-only tools of the reference are left out; see
//! `docs/island-tools-features.md`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::gdk;
use gtk::prelude::*;

use super::tiles::{self, Events, Rail, Shape, TileDef};
use super::{ModulePage, PageEvent};
use crate::island::quick;

/// The tools, in their default order.
pub(super) const TOOLS: [TileDef; 9] = [
    TileDef {
        id: "keep-awake",
        title: "Keep awake",
        icon: "lucide-coffee-symbolic",
    },
    TileDef {
        id: "mic",
        title: "Mic mute",
        icon: "lucide-mic-symbolic",
    },
    TileDef {
        id: "text",
        title: "Text",
        icon: "lucide-scan-text-symbolic",
    },
    TileDef {
        id: "pick",
        title: "Colour",
        icon: "lucide-pipette-symbolic",
    },
    TileDef {
        id: "clipboard",
        title: "Clipboard",
        icon: "lucide-clipboard-symbolic",
    },
    TileDef {
        id: "screenshot",
        title: "Screenshot",
        icon: "lucide-camera-symbolic",
    },
    TileDef {
        id: "record",
        title: "Record",
        icon: "lucide-circle-dot-symbolic",
    },
    TileDef {
        id: "camera",
        title: "Camera",
        icon: "lucide-webcam-symbolic",
    },
    TileDef {
        id: "scratchpad",
        title: "Scratchpad",
        icon: "lucide-pencil-symbolic",
    },
];

const NAME: &str = "island-tools";

/// The program and arguments a tool runs once the Island has hidden, by tile; the tools that open a page are not here.
fn command(id: &str) -> Option<&'static [&'static str]> {
    Some(match id {
        "text" => &["autark-shot", "text"],
        "pick" => &["autark-shot", "pick"],
        "clipboard" => &["autark-launcher", "--clipboard"],
        "screenshot" => &["autark-shot", "screen"],
        "record" => &["autark-shot", "record"],
        _ => return None,
    })
}

/// The page that a tool opens, if it opens one.
fn page_of(id: &str) -> Option<&'static str> {
    match id {
        "camera" => Some("camera"),
        "scratchpad" => Some("scratchpad"),
        _ => None,
    }
}

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    let page = Rc::new_cyclic(|me| Tools::new(me.clone()));
    page.wire();
    Some(page)
}

pub struct Tools {
    me: Weak<Tools>,
    widget: gtk::Box,
    rail: Rc<Rail>,
    edit: gtk::Button,
    events: RefCell<Option<Events>>,
    active: Cell<bool>,
    watching: Cell<bool>,
}

impl Tools {
    fn new(me: Weak<Tools>) -> Tools {
        let path = std::env::var("PATH").unwrap_or_default();
        let defs: Vec<TileDef> = TOOLS
            .iter()
            .filter(|d| {
                d.id != "keep-awake" || quick::find_in_path(quick::KEEP_AWAKE, &path).is_some()
            })
            .copied()
            .collect();
        let rail = Rail::new(defs, NAME, &[], Shape::Square);
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.add_css_class("island-tools");
        widget.append(&rail.widget);
        widget.set_visible(false);
        let edit = gtk::Button::with_label("Edit");
        crate::island::speak::name(&edit, "Edit the tools");
        edit.add_css_class("island-step");
        edit.set_visible(false);
        Tools {
            me,
            widget,
            rail,
            edit,
            events: RefCell::new(None),
            active: Cell::new(false),
            watching: Cell::new(false),
        }
    }

    fn send(&self, event: PageEvent) {
        if let Some(f) = self.events.borrow().as_ref() {
            f(event);
        }
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.rail.set_on_activate({
            let weak = weak.clone();
            move |id| {
                if let Some(page) = weak.upgrade() {
                    page.run(id);
                }
            }
        });
        self.rail.set_on_resize({
            let weak = weak.clone();
            move || {
                if let Some(page) = weak.upgrade()
                    && page.active.get()
                {
                    page.send(PageEvent::Changed);
                }
            }
        });
        self.edit.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.set_editing(!page.rail.editing());
            }
        });
    }

    fn set_editing(&self, editing: bool) {
        self.rail.set_editing(editing);
        self.edit.set_label(if editing { "Done" } else { "Edit" });
        crate::island::speak::name(
            &self.edit,
            if editing {
                "Done editing the tools"
            } else {
                "Edit the tools"
            },
        );
    }

    /// What a tile does.
    fn run(&self, id: &'static str) {
        if id == "keep-awake" {
            self.send(PageEvent::KeepAwake);
        } else if id == "mic" {
            tiles::toggle_mic();
        } else if let Some(page) = page_of(id) {
            self.send(PageEvent::Show(page));
        } else if let Some(argv) = command(id) {
            tiles::run_after_hide(&self.events.borrow(), argv);
        }
    }
}

impl ModulePage for Tools {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if active {
            if !self.watching.replace(true) {
                // The mic's dot follows PipeWire for as long as the page lives, and only draws while it is shown.
                let weak = self.me.clone();
                tiles::audio().watch(&self.widget, move |_, snapshot| {
                    if let Some(page) = weak.upgrade() {
                        page.rail.set_on("mic", tiles::mic_muted(snapshot));
                    }
                });
            }
        } else {
            self.set_editing(false);
        }
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.events.borrow_mut() = Some(f);
    }

    fn title_extra(&self) -> Option<gtk::Widget> {
        Some(self.edit.clone().upcast())
    }

    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        if mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
            return false;
        }
        self.rail.key(key)
    }

    /// Escape leaves the edit mode first.
    fn escape(&self) -> bool {
        if self.rail.editing() {
            self.set_editing(false);
            return true;
        }
        false
    }

    fn keep_awake_changed(&self, on: bool) {
        self.rail.set_on("keep-awake", on);
    }
}

/// The page and its Edit button, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let page = page().expect("the tools page");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&page.widget());
    if let Some(extra) = page.title_extra() {
        root.append(&extra);
    }
    root.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_either_runs_a_program_or_opens_a_page_or_is_one_of_the_two_that_act_at_once() {
        for tool in &TOOLS {
            let acts = ["keep-awake", "mic"].contains(&tool.id);
            let opens = page_of(tool.id).is_some();
            let runs = command(tool.id).is_some();
            assert_eq!(
                [acts, opens, runs].iter().filter(|x| **x).count(),
                1,
                "{} does one thing",
                tool.id
            );
        }
    }

    #[test]
    fn the_tools_that_look_at_the_screen_run_the_shot_program_with_its_own_word() {
        assert_eq!(command("text"), Some(&["autark-shot", "text"][..]));
        assert_eq!(command("pick"), Some(&["autark-shot", "pick"][..]));
        assert_eq!(
            command("clipboard"),
            Some(&["autark-launcher", "--clipboard"][..])
        );
        assert_eq!(command("camera"), None);
        assert_eq!(page_of("scratchpad"), Some("scratchpad"));
    }
}
