//! The context menu, built from the modules' `menu()` items. The menu has fixed sections, top to
//! bottom as `Section` lists them. Each module is asked once per section, in `features::ALL`'s
//! order, and what they give for one section goes into it together. In a read-only place
//! (`Location::read_only`) the sections that change things there are left out whatever the
//! modules say.

use gtk::prelude::*;
use gtk::{gdk, gio, glib, graphene};

use crate::entry::Entry;
use crate::features;
use crate::nav::Location;
use crate::window::Window;

/// The context menu's sections, top to bottom.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    /// Ahead of everything (the Inbox puts filing here).
    First,
    /// Open, Open With.
    Open,
    /// New Folder, Paste: with nothing selected.
    New,
    /// Copy, Cut, Rename.
    Edit,
    /// Extract, Compress.
    Pack,
    /// Show Hidden, Icons, List: with nothing selected.
    View,
    /// Favourites, Show in Folder.
    Place,
    /// Move to Trash.
    Trash,
    /// In the Trash: Put Back, Delete Immediately, Empty Trash.
    Bin,
}

impl Section {
    pub const ALL: [Section; 9] = [
        Section::First,
        Section::Open,
        Section::New,
        Section::Edit,
        Section::Pack,
        Section::View,
        Section::Place,
        Section::Trash,
        Section::Bin,
    ];

    /// Whether the section changes the place it is opened in, so a read-only place goes without it.
    pub fn edits(self) -> bool {
        matches!(
            self,
            Section::New | Section::Edit | Section::Pack | Section::Trash
        )
    }
}

/// What a module's `menu()` is asked about.
pub struct Ctx {
    /// The section being filled.
    pub section: Section,
    pub location: Location,
    /// What the menu is for: the selection, after the right click has selected what it was on.
    pub selected: Vec<Entry>,
    /// Whether the view shows search results.
    pub searching: bool,
}

/// A menu of `(label, action)` items.
pub fn section(items: &[(&str, &str)]) -> gio::Menu {
    let section = gio::Menu::new();
    for (label, action) in items {
        section.append(Some(label), Some(action));
    }
    section
}

/// The sections that go in the menu at `location`, in order.
fn sections(location: &Location) -> impl Iterator<Item = Section> {
    let read_only = location.read_only();
    Section::ALL
        .into_iter()
        .filter(move |section| !(read_only && section.edits()))
}

/// Right click on the item at `position`, or on the empty view when `None`.
pub fn context_menu(win: &Window, position: Option<u32>, widget: &gtk::Widget, x: f64, y: f64) {
    match position {
        Some(position) if !win.selection.is_selected(position) => {
            win.selection.select_item(position, true);
        }
        None => {
            win.selection.unselect_all();
        }
        _ => {}
    }
    let mut ctx = Ctx {
        section: Section::First,
        location: win.location.borrow().clone(),
        selected: win.selected(),
        searching: !win.search.text().is_empty(),
    };
    let menu = gio::Menu::new();
    for section in sections(&ctx.location) {
        ctx.section = section;
        let part = gio::Menu::new();
        for feature in features::ALL {
            if let Some(items) = (feature.menu)(win, &ctx) {
                for n in 0..items.n_items() {
                    part.append_item(&gio::MenuItem::from_model(&items, n));
                }
            }
        }
        if part.n_items() > 0 {
            menu.append_section(None, &part);
        }
    }
    popup(win, &menu, widget, x, y);
}

/// Shows `menu` at `x`, `y` in `widget`.
pub fn popup(win: &Window, menu: &gio::Menu, widget: &gtk::Widget, x: f64, y: f64) {
    let content = win.window.child().expect("window content");
    let point = widget
        .compute_point(&content, &graphene::Point::new(x as f32, y as f32))
        .unwrap_or_else(|| graphene::Point::new(x as f32, y as f32));
    let popover = gtk::PopoverMenu::from_model(Some(menu));
    popover.add_css_class("menu");
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_parent(&content);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(
        point.x() as i32,
        point.y() as i32,
        1,
        1,
    )));
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        // After the chosen action has run, which needs the popover still in place.
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn read_only_places_drop_the_edit_sections() {
        let all: Vec<Section> = sections(&Location::Folder(PathBuf::from("/tmp"))).collect();
        assert_eq!(all, Section::ALL);
        let trash: Vec<Section> = sections(&Location::Trash).collect();
        assert_eq!(
            trash,
            [
                Section::First,
                Section::Open,
                Section::View,
                Section::Place,
                Section::Bin
            ]
        );
    }
}
