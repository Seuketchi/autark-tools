//! Graphics card: which apps start on the NVIDIA card, in `graphics.toml` (see `autark_common::graphics`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use autark_common::graphics::{self, Change, Choices};
use autark_common::theme;
use gtk::gio;
use gtk::prelude::*;

use crate::ui::live;
use crate::{icon, ui};

const ASKS: &str = "Asks for the card by itself. Its switch still turns it off.";
const LATER: &str = "Open now. The change applies the next time it starts.";
const TERMINAL: &str = "What you start in it uses the card too.";
/// How faint a switch that does nothing is, in either look.
const LOCKED: f64 = 0.45;

/// What is said under an app's name: `on` its switch, `asks` when its entry runs `prime-run`, and `running` what it
/// was started with, if it is open.
fn app_note(
    on: bool,
    locked: bool,
    asks: bool,
    terminal: bool,
    running: Option<bool>,
) -> Option<&'static str> {
    if locked {
        None
    } else if running.is_some_and(|card| card != on) {
        Some(LATER)
    } else if asks {
        Some(ASKS)
    } else {
        (terminal && on).then_some(TERMINAL)
    }
}

/// An app's switch and what is said under it: `open` is the apps that are running.
fn app_state(
    choices: &Choices,
    ready: bool,
    id: &str,
    exec: &str,
    terminal: bool,
    open: &HashMap<String, bool>,
) -> (bool, Option<&'static str>) {
    let on = choices.app_on(id);
    let running = graphics::started_on_card(open, id, exec);
    let note = app_note(
        on,
        choices.locked(ready),
        graphics::asks_for_card(exec),
        terminal,
        running,
    );
    (on, note)
}

/// What is said under the main switch.
fn main_note(on: bool, ready: bool) -> Option<&'static str> {
    ready.then_some(if on {
        "Apps start on the graphics card. It sleeps when none of them needs it."
    } else {
        "Every new app uses the built-in graphics. Apps already open keep the card until they are quit. Your choices are kept."
    })
}

/// An app's row, its switch held weakly: the switches' own callbacks bring every row up to date.
struct Line {
    row: gtk::Box,
    switch: ui::Slot<gtk::Switch>,
    note: gtk::glib::WeakRef<gtk::Label>,
    icon: Option<gio::Icon>,
    /// In small letters, as the search compares it.
    name: String,
    id: String,
    exec: String,
    terminal: bool,
}

fn show(label: &gtk::Label, text: Option<&str>) {
    label.set_label(text.unwrap_or_default());
    label.set_visible(text.is_some());
}

/// A row with `icon`, the words and the switch.
fn row(
    icon: Option<&gtk::Image>,
    label: &str,
    note: &gtk::Label,
    switch: &gtk::Switch,
) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    ui::mark_row(&row);
    if let Some(icon) = icon {
        row.append(icon);
    }
    let words = ui::row_label(label, None);
    words.append(note);
    row.append(&words);
    switch.set_valign(gtk::Align::Center);
    ui::name(switch, label);
    row.append(switch);
    row
}

fn not_ready() -> gtk::Box {
    ui::notice(
        "The graphics card isn't ready",
        Some(
            "It didn't start with the laptop, so apps use the built-in graphics for now. Your choices are kept.",
        ),
        None,
    )
}

/// The chip and the screen, on 24 units.
pub(super) const CHIP: &str =
    "M7 7h10v10H7zM10 10h4v4h-4zM10 4v3M14 4v3M10 17v3M14 17v3M4 10h3M4 14h3M17 10h3M17 14h3";
const MONITOR: &str = "M3 5h18v11H3zM9 20h6M12 16v4";

/// How many apps' icons stand under one side of the picture, and in the collapsed row's stack.
const SHOWN: usize = 4;
const STACKED: usize = 5;

/// One side of the picture: its disc, its name and the icons of the apps that use it.
struct Side {
    column: gtk::Box,
    disc: gtk::DrawingArea,
    name: gtk::Label,
    icons: gtk::Box,
    lit: Rc<Cell<bool>>,
}

fn side(glyph: &'static str, name: &str) -> Side {
    let lit = Rc::new(Cell::new(false));
    let disc = gtk::DrawingArea::builder()
        .content_width(80)
        .content_height(80)
        .halign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&disc);
    disc.set_draw_func({
        let lit = lit.clone();
        move |_, cr, _, _| {
            let look = theme::look();
            let sign = if lit.get() {
                if let Ok(rgba) = gtk::gdk::RGBA::parse(theme::now(&look.palette.accent)) {
                    cr.arc(40.0, 40.0, 40.0, 0.0, std::f64::consts::TAU);
                    cr.set_source_rgba(
                        rgba.red().into(),
                        rgba.green().into(),
                        rgba.blue().into(),
                        0.16,
                    );
                    let _ = cr.fill();
                }
                live::disc(cr, 40.0, 40.0, 28.0, &look.palette.accent);
                &look.palette.on_accent
            } else {
                live::bubble(cr, 40.0, 40.0, 28.0);
                &look.palette.text
            };
            live::source(cr, sign);
            cr.translate(28.0, 28.0);
            icon::stroke(cr, glyph, 24.0);
        }
    });
    let name = gtk::Label::new(Some(name));
    name.add_css_class("side-name");
    let icons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    icons.set_halign(gtk::Align::Center);
    icons.set_margin_top(10);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.set_valign(gtk::Align::Start);
    column.append(&disc);
    column.append(&name);
    column.append(&icons);
    Side {
        column,
        disc,
        name,
        icons,
        lit,
    }
}

impl Side {
    fn show(&self, name: &str, lit: bool, icons: &[Option<gio::Icon>]) {
        self.name.set_label(name);
        self.lit.set(lit);
        self.disc.queue_draw();
        ui::clear(&self.icons);
        for icon in icons.iter().take(SHOWN) {
            self.icons.append(&app_icon(icon.as_ref(), 40));
        }
        if icons.len() > SHOWN {
            self.icons
                .append(&ui::note(&format!("+{}", icons.len() - SHOWN)));
        }
    }
}

/// An app's icon, or the plain program's where its own can't be drawn.
fn app_icon(found: Option<&gio::Icon>, size: i32) -> gtk::Image {
    let known = found.filter(|icon| {
        gtk::gdk::Display::default()
            .is_some_and(|display| gtk::IconTheme::for_display(&display).has_gicon(*icon))
    });
    let image = known.map_or_else(
        || gtk::Image::from_icon_name("application-x-executable"),
        gtk::Image::from_gicon,
    );
    image.set_pixel_size(size);
    image
}

/// The two groups of the list and the row that stands for the folded one.
struct Lists {
    off: gtk::Box,
    off_section: gtk::Box,
    on: gtk::Box,
    on_section: gtk::Box,
    folded: gtk::Button,
    words: gtk::Label,
    arrow: gtk::Image,
    stack: gtk::Fixed,
    open: Cell<bool>,
    search: gtk::SearchEntry,
    /// Which apps are off, as the groups were last filled.
    filled: RefCell<Option<Vec<bool>>>,
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Graphics card", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_visible(false);
    let report = {
        let status = status.clone();
        move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        }
    };

    let ready = graphics::ready();
    let picture = live::picture(live::LINE);
    let card = side(CHIP, "Graphics card");
    let built_in = side(MONITOR, "Built-in graphics");
    let sides = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    sides.set_homogeneous(true);
    sides.set_margin_top(8);
    sides.append(&card.column);
    sides.append(&built_in.column);
    picture.add_overlay(&sides);
    column.append(&picture);
    if !ready {
        column.append(&not_ready());
    }

    let choices = Choices::load();
    let lines: Rc<RefCell<Vec<Line>>> = Rc::default();
    let main_said = ui::note("");
    let main_switch: ui::Slot<gtk::Switch> = ui::Slot::default();
    let lists = Rc::new(Lists::new());
    // Reads the file and the open apps again: the dock's menu writes the same switches.
    let refresh = {
        let lines = lines.clone();
        let main_said = main_said.downgrade();
        let main_switch = main_switch.clone();
        let lists = lists.clone();
        Rc::new(move || {
            let choices = Choices::load();
            let locked = choices.locked(ready);
            let open = graphics::open_apps(Path::new("/proc"));
            main_switch.put_back(|switch| switch.set_active(choices.main_on()));
            if let Some(said) = main_said.upgrade() {
                show(&said, main_note(choices.main_on(), ready));
            }
            let mut uses = Vec::new();
            let mut spared = Vec::new();
            for line in lines.borrow().iter() {
                let Some(said) = line.note.upgrade() else {
                    continue;
                };
                let (on, note) =
                    app_state(&choices, ready, &line.id, &line.exec, line.terminal, &open);
                show(&said, note);
                line.switch.put_back(|switch| {
                    switch.set_active(on);
                    switch.set_sensitive(!locked);
                    switch.set_opacity(if locked { LOCKED } else { 1.0 });
                    ui::describe(switch, note.unwrap_or_default());
                });
                if on && !locked {
                    uses.push(line.icon.clone());
                } else {
                    spared.push(line.icon.clone());
                }
            }
            let lit = ready && choices.main_on();
            let name = if ready {
                "Graphics card"
            } else {
                "Graphics card, not ready"
            };
            card.show(name, lit, &uses);
            built_in.show("Built-in graphics", false, &spared);
            let off: Vec<bool> = lines
                .borrow()
                .iter()
                .map(|line| !choices.app_on(&line.id))
                .collect();
            lists.fill(&lines.borrow(), off, ready);
        })
    };

    let main = ui::group();
    let switch = ui::switch(choices.main_on(), {
        let (report, refresh) = (report.clone(), refresh.clone());
        move |on| {
            let saved = ui::kept(graphics::save(Change::Main(on)), &report);
            // A switch that did not save goes back by itself.
            if saved {
                refresh();
            }
            saved
        }
    });
    switch.set_sensitive(ready);
    switch.set_opacity(if ready { 1.0 } else { LOCKED });
    main_switch.set(&switch);
    main.append(&row(None, "Use the graphics card", &main_said, &switch));
    column.append(&main);

    for app in graphics::apps() {
        let said = ui::note("");
        let switch = ui::switch(choices.app_on(&app.id), {
            let (report, refresh, id) = (report.clone(), refresh.clone(), app.id.clone());
            move |on| {
                let saved = ui::kept(graphics::save(Change::App(&id, on)), &report);
                if saved {
                    refresh();
                }
                saved
            }
        });
        let row = row(
            Some(&app_icon(app.icon.as_ref(), 28)),
            &app.name,
            &said,
            &switch,
        );
        let slot = ui::Slot::default();
        slot.set(&switch);
        lines.borrow_mut().push(Line {
            row,
            switch: slot,
            note: said.downgrade(),
            icon: app.icon,
            name: app.name.to_lowercase(),
            exec: app.exec,
            terminal: app.terminal,
            id: app.id,
        });
    }
    column.append(&lists.search);
    column.append(&lists.off_section);
    column.append(&lists.on_section);
    lists.search.connect_search_changed({
        let (lists, lines) = (Rc::downgrade(&lists), Rc::downgrade(&lines));
        move |_| {
            if let (Some(lists), Some(lines)) = (lists.upgrade(), lines.upgrade()) {
                lists.narrow(&lines.borrow());
            }
        }
    });
    lists.folded.connect_clicked({
        let (lists, lines) = (Rc::downgrade(&lists), Rc::downgrade(&lines));
        move |_| {
            if let (Some(lists), Some(lines)) = (lists.upgrade(), lines.upgrade()) {
                lists.open.set(!lists.open.get());
                lists.narrow(&lines.borrow());
            }
        }
    });
    refresh();
    ui::status_at_top(&column, &status);
    // While the pane shows, it follows a switch thrown in the dock's menu and an app that has quit.
    let shown = page.downgrade();
    gtk::glib::timeout_add_seconds_local(2, move || {
        let Some(page) = shown.upgrade() else {
            return gtk::glib::ControlFlow::Break;
        };
        if page.is_mapped() {
            refresh();
        }
        gtk::glib::ControlFlow::Continue
    });
    page.upcast()
}

impl Lists {
    fn new() -> Lists {
        let off = ui::group();
        let on = ui::group();
        let stack = gtk::Fixed::new();
        stack.set_valign(gtk::Align::Center);
        let words = gtk::Label::new(None);
        words.add_css_class("folded-words");
        words.set_xalign(0.0);
        words.set_hexpand(true);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&stack);
        line.append(&words);
        let arrow = gtk::Image::from_icon_name("go-next-symbolic");
        line.append(&arrow);
        let folded = gtk::Button::builder().child(&line).build();
        ui::mark_row(&folded);
        folded.add_css_class("door");
        let folded_group = ui::group();
        folded_group.append(&folded);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        body.append(&folded_group);
        body.append(&on);
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search apps"));
        ui::name(&search, "Search apps");
        Lists {
            off_section: ui::section("Off for", None, &off),
            off,
            on_section: ui::section("On for", None, &body),
            on,
            folded,
            words,
            arrow,
            stack,
            open: Cell::new(false),
            search,
            filled: RefCell::default(),
        }
    }

    /// Puts each app's row in the group its switch belongs to, in the apps' own order.
    fn fill(&self, lines: &[Line], off: Vec<bool>, ready: bool) {
        let count = off.iter().filter(|off| !**off).count();
        let words = on_words(count, ready);
        self.words.set_label(&words);
        ui::name(&self.folded, &words);
        if self.filled.borrow().as_ref() == Some(&off) {
            return;
        }
        ui::rebuild_keeping_focus(&[&self.off, &self.on], || {
            ui::clear(&self.off);
            ui::clear(&self.on);
            for (line, off) in lines.iter().zip(&off) {
                if *off {
                    self.off.append(&line.row);
                } else {
                    self.on.append(&line.row);
                }
            }
        });
        while let Some(child) = self.stack.first_child() {
            self.stack.remove(&child);
        }
        let using = lines.iter().zip(&off).filter(|(_, off)| !**off);
        for (place, (line, _)) in using.take(STACKED).enumerate() {
            self.stack
                .put(&app_icon(line.icon.as_ref(), 28), 18.0 * place as f64, 0.0);
        }
        self.filled.replace(Some(off));
        self.narrow(lines);
    }

    /// Shows what the search asks for; without one, the apps that use the card stay folded away.
    fn narrow(&self, lines: &[Line]) {
        let asked = self.search.text().to_lowercase();
        for line in lines {
            line.row.set_visible(line.name.contains(&asked));
        }
        let shows = |group: &gtk::Box| {
            std::iter::successors(group.first_child(), |child| child.next_sibling())
                .any(|child| child.get_visible())
        };
        let searching = !asked.is_empty();
        self.off_section.set_visible(shows(&self.off));
        self.on_section.set_visible(shows(&self.on));
        if let Some(folded) = self.folded.parent() {
            folded.set_visible(!searching);
        }
        self.on.set_visible(searching || self.open.get());
        self.arrow.set_icon_name(Some(if self.open.get() {
            "go-down-symbolic"
        } else {
            "go-next-symbolic"
        }));
        self.folded
            .update_state(&[gtk::accessible::State::Expanded(Some(self.open.get()))]);
    }
}

/// What the Graphics card row on Display says now.
pub(super) fn said() -> String {
    let choices = Choices::load();
    let off = graphics::apps()
        .iter()
        .filter(|app| !choices.app_on(&app.id))
        .count();
    door_said(graphics::ready(), choices.main_on(), off)
}

fn door_said(ready: bool, main_on: bool, off: usize) -> String {
    if !ready {
        "Not ready".to_owned()
    } else if !main_on {
        "Off".to_owned()
    } else {
        match off {
            0 => "On for every app".to_owned(),
            1 => "Off for 1 app".to_owned(),
            off => format!("Off for {off} apps"),
        }
    }
}

/// What the folded row of the apps that use the card says.
fn on_words(count: usize, ready: bool) -> String {
    match (ready, count) {
        (false, count) => format!("{count} other apps, once the card is ready"),
        (true, 1) => "1 other app uses the graphics card".to_owned(),
        (true, count) => format!("{count} other apps use the graphics card"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_the_one_thing_worth_saying() {
        // (the app's switch, locked, it asks for the card, it is a terminal, what it was started with while open)
        assert_eq!(app_note(true, false, false, false, None), None);
        assert_eq!(app_note(true, false, false, false, Some(true)), None);
        assert_eq!(
            app_note(false, false, false, false, Some(true)),
            Some(LATER)
        );
        assert_eq!(app_note(true, false, true, false, Some(false)), Some(LATER));
        assert_eq!(app_note(true, false, true, false, Some(true)), Some(ASKS));
        assert_eq!(app_note(false, false, true, false, None), Some(ASKS));
        assert_eq!(app_note(true, false, false, true, None), Some(TERMINAL));
        assert_eq!(app_note(false, false, false, true, None), None);
        // Locked, none of them would be true.
        assert_eq!(app_note(true, true, true, true, Some(false)), None);
    }

    /// A tick made in the dock, and an app that has quit, show the next time the rows are brought up to date.
    #[test]
    fn a_row_follows_the_file_and_the_open_apps() {
        let on = Choices::default();
        let off: Choices = toml::from_str("[apps]\n\"kiln.desktop\" = false\n").expect("choices");
        let kiln = |choices: &Choices, open: &[(&str, bool)]| {
            let open: HashMap<String, bool> = open
                .iter()
                .map(|(name, card)| (name.to_string(), *card))
                .collect();
            app_state(choices, true, "kiln.desktop", "kiln", false, &open)
        };
        assert_eq!(kiln(&on, &[("kiln", true)]), (true, None));
        assert_eq!(kiln(&off, &[("kiln", true)]), (false, Some(LATER)));
        assert_eq!(kiln(&off, &[]), (false, None));
    }

    #[test]
    fn the_main_switch_says_what_it_does_and_nothing_while_the_card_is_not_ready() {
        assert!(main_note(true, true).is_some_and(|note| note.starts_with("Apps start on")));
        assert!(main_note(false, true).is_some_and(|note| note.starts_with("Every new app")));
        assert_eq!(main_note(true, false), None);
        assert_eq!(main_note(false, false), None);
    }

    #[test]
    fn the_door_and_the_collapsed_row_count_the_apps() {
        assert_eq!(door_said(false, true, 2), "Not ready");
        assert_eq!(door_said(true, false, 2), "Off");
        assert_eq!(door_said(true, true, 0), "On for every app");
        assert_eq!(door_said(true, true, 1), "Off for 1 app");
        assert_eq!(door_said(true, true, 2), "Off for 2 apps");
        assert_eq!(on_words(1, true), "1 other app uses the graphics card");
        assert_eq!(on_words(11, true), "11 other apps use the graphics card");
        assert_eq!(on_words(11, false), "11 other apps, once the card is ready");
    }
}
