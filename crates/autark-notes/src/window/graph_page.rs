//! The Graph page: the whole map of the notes, with their folders at its foot, the card of the note pointed at, and
//! what to do while no note links to another.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gdk;
use gtk::prelude::*;

use super::{Notes, home};
use crate::colours::{self, Colour};
use crate::graph::{Graph, Kind, Pointed};
use crate::paper;
use crate::vault::Vault;

/// The least room left of the folders, for the count in the other corner.
const COUNT_ROOM: i32 = 320;
/// From a dot's button's top to about its dot's centre.
const DOT: f32 = 12.0;
/// The card beside its dot: how far off, and how far its middle hangs under the dot.
const CARD_AWAY: i32 = 76;
const CARD_DOWN: i32 = 45;

pub(super) struct State {
    graph: Rc<Graph>,
    legend: gtk::FlowBox,
    /// The folders the legend was built from.
    listed: RefCell<Vec<String>>,
    no_links: gtk::Box,
    card: RefCell<Option<gtk::Popover>>,
}

impl State {
    pub(super) fn new() -> Self {
        let graph = Graph::new(Kind::Page);
        let legend = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(100)
            .column_spacing(6)
            .row_spacing(6)
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .margin_start(COUNT_ROOM)
            .margin_end(20)
            .margin_bottom(20)
            .build();
        legend.add_css_class("legend");
        let no_links = gtk::Box::new(gtk::Orientation::Vertical, 4);
        no_links.add_css_class("no-links");
        no_links.set_halign(gtk::Align::Center);
        no_links.set_valign(gtk::Align::Start);
        no_links.set_margin_top(24);
        no_links.set_width_request(400);
        no_links.set_can_target(false);
        no_links.set_visible(false);
        for (text, class) in [
            ("No links yet", "no-links-title"),
            ("Type [[ in a note to link it to another.", "no-links-hint"),
        ] {
            let line = gtk::Label::builder()
                .label(text)
                .wrap(true)
                .justify(gtk::Justification::Center)
                .build();
            line.add_css_class(class);
            no_links.append(&line);
        }
        graph.widget.add_overlay(&legend);
        graph.widget.add_overlay(&no_links);
        Self {
            graph,
            legend,
            listed: RefCell::default(),
            no_links,
            card: RefCell::default(),
        }
    }
}

pub(super) fn build(notes: &Rc<Notes>) -> gtk::Widget {
    notes.graph.graph.widget.clone().upcast()
}

/// Draws the graph as the notes are now.
pub(super) fn show(notes: &Rc<Notes>) -> bool {
    point(notes, None);
    let state = &notes.graph;
    state
        .graph
        .show(&notes.vault.borrow(), notes.current.borrow().as_deref());
    list_folders(notes);
    let (count, links) = state.graph.counts();
    state.no_links.set_visible(count > 0 && links == 0);
    true
}

pub(super) fn connect(notes: &Rc<Notes>) {
    let weak = Rc::downgrade(notes);
    notes.graph.graph.connect_open(move |path| {
        if let Some(notes) = weak.upgrade() {
            notes.show(&path, home::control_held(&notes.window));
        }
    });
    let weak = Rc::downgrade(notes);
    notes.graph.graph.connect_hover(move |over| {
        if let Some(notes) = weak.upgrade() {
            point(&notes, over);
        }
    });
    let weak = Rc::downgrade(notes);
    notes.graph.graph.widget.connect_unmap(move |_| {
        if let Some(notes) = weak.upgrade() {
            point(&notes, None);
            notes.graph.graph.light(None);
        }
    });
}

/// Puts forward the note whose dot the pointer or the keyboard is on, with its card beside it; `None` takes both back.
fn point(notes: &Notes, over: Pointed) {
    let state = &notes.graph;
    if let Some(card) = state.card.take() {
        card.popdown();
    }
    state
        .graph
        .point_at(over.as_ref().map(|(path, _)| path.as_str()));
    let Some((path, dot)) = over else { return };
    let map = &state.graph.widget;
    let Some(bounds) = dot.compute_bounds(map) else {
        return;
    };
    let (x, y) = (bounds.x() + bounds.width() / 2.0, bounds.y() + DOT);
    let at = gdk::Rectangle::new(x as i32, y as i32, 1, 1);
    let card = paper::peek(&notes.vault.borrow(), &path, map, &at);
    // Towards the middle of the map, where there is room.
    let (side, away) = if x > map.width() as f32 / 2.0 {
        (gtk::PositionType::Left, -CARD_AWAY)
    } else {
        (gtk::PositionType::Right, CARD_AWAY)
    };
    card.set_position(side);
    card.set_offset(away, CARD_DOWN);
    state.card.replace(Some(card));
}

/// The folders at the foot, in the sidebar's order: each outermost one, whose colour its own folders share, and the top
/// level (`""`) when a note is there.
fn listed(vault: &Vault) -> Vec<String> {
    let loose = vault.notes.iter().any(|note| note.folder.is_empty());
    vault
        .folders
        .iter()
        .filter(|folder| !folder.contains('/'))
        .cloned()
        .chain(loose.then(String::new))
        .collect()
}

fn list_folders(notes: &Rc<Notes>) {
    let state = &notes.graph;
    let (folders, listed) = {
        let vault = notes.vault.borrow();
        (vault.folders.clone(), listed(&vault))
    };
    // As it was, the keyboard stays where it is.
    if *state.listed.borrow() == listed {
        return;
    }
    while let Some(child) = state.legend.first_child() {
        state.legend.remove(&child);
    }
    for folder in &listed {
        // The keyboard goes to the pill, not to the box around it.
        let child = gtk::FlowBoxChild::builder()
            .child(&pill(notes, folder, colours::of(&folders, folder)))
            .focusable(false)
            .build();
        state.legend.insert(&child, -1);
    }
    state.listed.replace(listed);
}

/// Whether a note of `folder` is one of `outer`'s: in it or in a folder inside it. `""` is outside every folder.
fn within(folder: &str, outer: &str) -> bool {
    folder
        .strip_prefix(outer)
        .is_some_and(|rest| rest.is_empty() || (!outer.is_empty() && rest.starts_with('/')))
}

/// A folder's dot and name; its notes light while the pointer or the keyboard is on it.
fn pill(notes: &Rc<Notes>, folder: &str, colour: Colour) -> gtk::Button {
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("folder-dot");
    dot.add_css_class(colour.class());
    dot.set_valign(gtk::Align::Center);
    let name = colours::name(folder);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&dot);
    content.append(&gtk::Label::new(Some(name)));
    let button = gtk::Button::builder().child(&content).build();
    button.add_css_class("folder-pill");
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    let light = {
        let (weak, folder) = (Rc::downgrade(notes), folder.to_owned());
        move |on: bool| {
            let Some(notes) = weak.upgrade() else { return };
            let lit = on.then(|| {
                let vault = notes.vault.borrow();
                vault
                    .notes
                    .iter()
                    .filter(|note| within(&note.folder, &folder))
                    .map(|note| note.path.clone())
                    .collect()
            });
            notes.graph.graph.light(lit);
        }
    };
    let pointer = gtk::EventControllerMotion::new();
    let (enter, leave) = (light.clone(), light.clone());
    pointer.connect_enter(move |_, _, _| enter(true));
    pointer.connect_leave(move |_| leave(false));
    button.add_controller(pointer);
    let keyboard = gtk::EventControllerFocus::new();
    let (enter, leave) = (light.clone(), light);
    keyboard.connect_enter(move |_| enter(true));
    keyboard.connect_leave(move |_| leave(false));
    button.add_controller(keyboard);
    button
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gtk::glib;

    use super::super::frame::Page;
    use super::super::testing::{app, current, notes, settle, vault};
    use super::*;

    const NOTES: &[(&str, &str)] = &[
        ("Garden/Kitchen garden.md", "[[Tomatoes]] and [[Shopping]]"),
        ("Garden/Seeds/Tomatoes.md", "Red ones."),
        ("Home/House jobs.md", "[[Shopping]]"),
        ("Trips/Ferry.md", "Times."),
        ("Shopping.md", "Milk."),
    ];

    /// The window on the Graph page, its dots in place.
    fn on_graph(name: &str, held: &[(&str, &str)]) -> Rc<Notes> {
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        let notes = notes(&app(), &vault(name, held));
        notes.window.present();
        notes.go(Page::Graph);
        let began = Instant::now();
        while widgets::<gtk::Button>(&notes.graph.graph.widget)
            .iter()
            .filter(|button| button.has_css_class("node"))
            .count()
            < held.len()
        {
            assert!(began.elapsed() < Duration::from_secs(5), "no dots");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
        pump();
        notes
    }

    fn pump() {
        let until = Instant::now() + Duration::from_millis(100);
        while Instant::now() < until {
            settle();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Every widget of the type under this one.
    fn widgets<T: IsA<gtk::Widget>>(under: &impl IsA<gtk::Widget>) -> Vec<T> {
        let mut found = Vec::new();
        let mut next = under.as_ref().first_child();
        while let Some(widget) = next {
            found.extend(widget.downcast_ref::<T>().cloned());
            found.extend(widgets::<T>(&widget));
            next = widget.next_sibling();
        }
        found
    }

    /// A note's dot's button.
    fn button(notes: &Notes, title: &str) -> gtk::Button {
        widgets::<gtk::Button>(&notes.graph.graph.widget)
            .into_iter()
            .find(|button| {
                widgets::<gtk::Label>(button)
                    .iter()
                    .any(|name| name.has_css_class("name") && name.text() == title)
            })
            .expect("a dot for the note")
    }

    fn dot(notes: &Notes, title: &str) -> gtk::Box {
        widgets::<gtk::Box>(&button(notes, title))
            .into_iter()
            .find(|widget| widget.has_css_class("dot"))
            .unwrap()
    }

    /// The folders' pills, each with the name on it.
    fn pills(notes: &Notes) -> Vec<(String, gtk::Button)> {
        widgets::<gtk::Button>(&notes.graph.legend)
            .into_iter()
            .map(|pill| {
                let name = widgets::<gtk::Label>(&pill)[0].text().to_string();
                (name, pill)
            })
            .collect()
    }

    fn names(notes: &Notes) -> Vec<String> {
        pills(notes).into_iter().map(|(name, _)| name).collect()
    }

    /// The pointer comes to the widget, or leaves it.
    fn hover(widget: &impl IsA<gtk::Widget>, on: bool) {
        let all = widget.observe_controllers();
        for pointer in (0..all.n_items())
            .filter_map(|at| all.item(at).and_downcast::<gtk::EventControllerMotion>())
        {
            if on {
                pointer.emit_by_name::<()>("enter", &[&1.0f64, &1.0f64]);
            } else {
                pointer.emit_by_name::<()>("leave", &[]);
            }
        }
    }

    /// What the card on the map says, if one is up.
    fn card(notes: &Notes) -> Option<Vec<String>> {
        let card = notes.graph.card.borrow();
        card.as_ref().map(|card| {
            widgets::<gtk::Label>(card)
                .iter()
                .map(|label| label.text().to_string())
                .collect()
        })
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn no_dot_stands_under_the_words_that_there_are_no_links() {
        crate::load_css();
        let paths: Vec<String> = (0..22).map(|i| format!("Note {i}.md")).collect();
        let held: Vec<(&str, &str)> = paths.iter().map(|path| (path.as_str(), "text")).collect();
        let notes = on_graph("graph-unlinked", &held);
        pump();
        let area = &notes.graph.graph.widget;
        let said = notes.graph.no_links.compute_bounds(area).expect("shown");
        assert!(notes.graph.no_links.is_visible() && said.height() > 0.0);
        for button in widgets::<gtk::Button>(area) {
            if button.has_css_class("node") {
                let at = button.compute_bounds(area).expect("a dot");
                assert!(at.intersection(&said).is_none(), "{at:?} under {said:?}");
            }
        }
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_click_on_a_dot_opens_its_note() {
        let notes = on_graph("graph-click", NOTES);
        button(&notes, "Ferry").emit_clicked();
        settle();
        assert_eq!(current(&notes).as_deref(), Some("Trips/Ferry.md"));
        assert!(!notes.graph.graph.widget.is_mapped());
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_legend_lists_the_folders_in_the_sidebars_order() {
        let notes = on_graph("graph-legend", NOTES);
        // As the sidebar has them: outermost only, then the notes outside every folder.
        let mut sidebar: Vec<String> = notes.vault.borrow().folders.clone();
        sidebar.retain(|folder| !folder.contains('/'));
        assert_eq!(sidebar, ["Garden", "Home", "Trips"]);
        assert_eq!(names(&notes), ["Garden", "Home", "Trips", "Notes"]);
        notes.window.destroy();

        let notes = on_graph("graph-legend-foldered", &[("Home/Jobs.md", "Paint.")]);
        assert_eq!(names(&notes), ["Home"]);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_keyboard_gives_the_same_card_as_the_pointer() {
        let notes = on_graph("graph-card", NOTES);
        let kitchen = button(&notes, "Kitchen garden");
        hover(&kitchen, true);
        let pointed = card(&notes).expect("a card under the pointer");
        assert!(pointed.iter().any(|line| line == "Kitchen garden"));
        assert!(dot(&notes, "Kitchen garden").has_css_class("current"));
        assert!(dot(&notes, "Ferry").opacity() < 0.5);
        hover(&kitchen, false);
        assert_eq!(card(&notes), None);
        assert!(dot(&notes, "Ferry").opacity() > 0.9);

        assert!(kitchen.grab_focus());
        assert_eq!(card(&notes), Some(pointed));
        assert!(dot(&notes, "Ferry").opacity() < 0.5);
        gtk::prelude::GtkWindowExt::set_focus(&notes.window, None::<&gtk::Widget>);
        assert_eq!(card(&notes), None);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folders_pill_lights_its_notes_and_those_of_the_folders_inside() {
        let notes = on_graph("graph-pill", NOTES);
        let garden = pills(&notes).swap_remove(0).1;
        let faint = |title: &str| dot(&notes, title).opacity() < 0.5;
        hover(&garden, true);
        assert!(!faint("Kitchen garden") && !faint("Tomatoes"));
        assert!(faint("Ferry") && faint("Shopping"));
        hover(&garden, false);
        assert!(!faint("Ferry"));
        assert!(garden.grab_focus());
        assert!(faint("Ferry") && !faint("Tomatoes"));
        // The top level is only what is outside every folder.
        assert!(pills(&notes).pop().unwrap().1.grab_focus());
        assert!(!faint("Shopping") && faint("Tomatoes"));
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_no_links_card_shows_only_while_no_note_links() {
        let notes = on_graph("graph-unlinked", &[("A.md", "One."), ("B.md", "Two.")]);
        assert!(notes.graph.no_links.is_visible());
        notes.window.destroy();
        let notes = on_graph("graph-linked", NOTES);
        assert!(!notes.graph.no_links.is_visible());
        notes.window.destroy();
    }

    #[test]
    fn a_folder_holds_its_own_and_the_top_level_only_what_is_loose() {
        assert!(within("Garden", "Garden") && within("Garden/Seeds", "Garden"));
        assert!(!within("Gardening", "Garden") && !within("Home", "Garden"));
        assert!(within("", "") && !within("Garden", ""));
    }
}
