//! The context menu, built from the modules' `menu()` items. The menu has fixed sections, top to
//! bottom as `Section` lists them. Each module is asked once per section, in `features::ALL`'s
//! order, and what they give for one section goes into it together. In a read-only place
//! (`Location::read_only`) the sections that change things there are left out whatever the
//! modules say.

use gtk::prelude::*;
use gtk::{gdk, gio, glib, graphene};

use crate::entry::Entry;
use crate::nav::Location;
use crate::window::Window;
use crate::{features, open};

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
    let menu = build(win, win.selected());
    files_popover(win, &menu, widget, x, y).popup();
}

/// The toolbar's three dots: an empty spot's menu, whatever is picked, under the button.
pub fn more(win: &Window) {
    let menu = build(win, Vec::new());
    if menu.n_items() == 0 {
        return;
    }
    let button = &win.more;
    // Its right edge a little past the button's, its top at the toolbar's foot.
    let (x, y) = (button.width() + 4, button.height() + 9);
    let popover = files_popover(win, &menu, button.upcast_ref(), x.into(), y.into());
    popover.add_css_class("more");
    popover.set_halign(gtk::Align::End);
    popover.popup();
}

/// The menu for `selected`: the sections of the place shown, each with what the modules give for it.
fn build(win: &Window, selected: Vec<Entry>) -> gio::Menu {
    let mut ctx = Ctx {
        section: Section::First,
        location: win.location.borrow().clone(),
        selected,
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
            menu.append_section(None, &ordered(section, &part));
        }
    }
    menu
}

fn action_of(menu: &impl IsA<gio::MenuModel>, n: i32) -> Option<String> {
    menu.item_attribute_value(n, "action", None)
        .and_then(|action| action.get::<String>())
}

/// Where an item goes within its section, where the design's order is not the one the modules come in.
fn rank(section: Section, action: Option<&str>) -> u8 {
    match (section, action) {
        (Section::View, Some("win.view-grid")) => 0,
        (Section::View, Some("win.view-list")) => 1,
        (Section::View, Some("win.view-gallery")) => 2,
        // The submenu: Sort By.
        (Section::View, None) => 3,
        (Section::Place, Some("win.copy-path")) => 0,
        (Section::Place, Some("win.hide-items" | "win.unhide-items")) => 1,
        (Section::Place, Some("win.open-terminal")) => 2,
        (Section::View | Section::Place, _) => 4,
        _ => 0,
    }
}

/// `part`, one section's items, in the design's order.
fn ordered(section: Section, part: &gio::Menu) -> gio::Menu {
    let mut items: Vec<(u8, i32)> = (0..part.n_items())
        .map(|n| (rank(section, action_of(part, n).as_deref()), n))
        .collect();
    items.sort_unstable();
    let out = gio::Menu::new();
    for (_, n) in items {
        out.append_item(&gio::MenuItem::from_model(part, n));
    }
    out
}

/// The key that runs `action`, as its module gives it: an app-wide one, else one only the views take.
fn key_of(action: &str) -> Option<&'static str> {
    let name = action.strip_prefix("win.")?;
    let everywhere = features::ALL
        .iter()
        .flat_map(|feature| feature.accels)
        .find(|(known, _)| *known == name)
        .and_then(|(_, keys)| keys.first().copied());
    everywhere.or_else(|| {
        features::ALL
            .iter()
            .flat_map(|feature| feature.keys)
            .find(|(_, known)| *known == name)
            .map(|(key, _)| *key)
    })
}

/// `menu` as Files shows it: each item with its key, and the view that is on ticked among the views.
fn dressed(win: &Window, menu: &gio::MenuModel) -> gio::Menu {
    let out = gio::Menu::new();
    for n in 0..menu.n_items() {
        let item = gio::MenuItem::from_model(menu, n);
        if let Some(action) = action_of(menu, n) {
            if let Some(key) = key_of(&action) {
                item.set_attribute_value("accel", Some(&key.to_variant()));
            }
            // Gallery is ticked like the others once there is one; until then it is greyed out.
            let view = action.strip_prefix("win.view-").filter(|view| {
                *view != "gallery" || win.window.lookup_action("view-gallery").is_some()
            });
            if let Some(view) = view {
                item.set_action_and_target_value(Some("view.as"), Some(&view.to_variant()));
            }
        }
        for link in ["section", "submenu"] {
            if let Some(inner) = menu.item_link(n, link) {
                item.set_link(link, Some(&dressed(win, &inner)));
            }
        }
        out.append_item(&item);
    }
    out
}

/// `view.as`, what the views in a menu are radio items of: its state is the view that is on.
fn view_actions(win: &Window) -> gio::SimpleActionGroup {
    let gallery = win.window.lookup_action("view-gallery").is_some();
    let on = if gallery && win.app.state.borrow().gallery_view {
        "gallery"
    } else if win.views.visible_child_name().as_deref() == Some("list") {
        "list"
    } else {
        "grid"
    };
    let action =
        gio::SimpleAction::new_stateful("as", Some(glib::VariantTy::STRING), &on.to_variant());
    let me = win.me.clone();
    action.connect_activate(move |_, view| {
        let view = view.and_then(|view| view.get::<String>());
        if let (Some(this), Some(view)) = (me.upgrade(), view) {
            let _ = WidgetExt::activate_action(&this.window, &format!("win.view-{view}"), None);
        }
    });
    let group = gio::SimpleActionGroup::new();
    group.add_action(&action);
    group
}

fn files_popover(
    win: &Window,
    menu: &gio::Menu,
    widget: &gtk::Widget,
    x: f64,
    y: f64,
) -> gtk::PopoverMenu {
    let popover = popover(win, &dressed(win, menu.upcast_ref()), widget, x, y);
    popover.insert_action_group("view", Some(&view_actions(win)));
    popover
}

/// Shows `menu` at `x`, `y` in `widget`.
pub fn popup(win: &Window, menu: &gio::Menu, widget: &gtk::Widget, x: f64, y: f64) {
    popover(win, menu, widget, x, y).popup();
}

/// Whether the keyboard is on the sidebar.
fn in_sidebar(win: &Window) -> bool {
    gtk::prelude::GtkWindowExt::focus(&win.window)
        .is_some_and(|focus| focus.is_ancestor(&win.sidebar))
}

/// `menu` in a popover at `x`, `y` in `widget`, its submenus opening beside it, not yet shown.
fn popover(
    win: &Window,
    menu: &gio::Menu,
    widget: &gtk::Widget,
    x: f64,
    y: f64,
) -> gtk::PopoverMenu {
    let content = win.window.child().expect("window content");
    let point = widget
        .compute_point(&content, &graphene::Point::new(x as f32, y as f32))
        .unwrap_or_else(|| graphene::Point::new(x as f32, y as f32));
    let popover = gtk::PopoverMenu::from_model_full(menu, gtk::PopoverMenuFlags::NESTED);
    popover.add_css_class("menu");
    open::app_rows(&popover, menu.upcast_ref());
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_parent(&content);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(
        point.x() as i32,
        point.y() as i32,
        1,
        1,
    )));
    let (me, from_sidebar) = (win.me.clone(), in_sidebar(win));
    popover.connect_closed(move |popover| {
        let (popover, me) = (popover.clone(), me.clone());
        // After the chosen action has run, which needs the popover still in place.
        glib::idle_add_local_once(move || {
            let win = me.upgrade().filter(|_| !from_sidebar);
            // Still in the menu, or nowhere: unparented, GTK would give it to the first thing in the window.
            let left = win.as_ref().is_some_and(|win| {
                gtk::prelude::GtkWindowExt::focus(&win.window)
                    .is_none_or(|focus| focus.is_ancestor(&popover))
                    || in_sidebar(win)
            });
            popover.unparent();
            if left && let Some(win) = win {
                win.focus_view();
            }
        });
    });
    popover
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use super::*;
    use crate::window::{Mode, Window};
    use crate::{App, picker};

    fn labels(menu: &gio::Menu) -> Vec<String> {
        (0..menu.n_items())
            .filter_map(|n| menu.item_attribute_value(n, "label", None))
            .filter_map(|label| label.get::<String>())
            .collect()
    }

    #[test]
    fn a_section_comes_in_the_designs_order() {
        // As the modules give them: views, then tidy, then gallery.
        let view = section(&[("Icons", "win.view-grid"), ("List", "win.view-list")]);
        view.append_submenu(Some("Sort By"), &gio::Menu::new());
        view.append(Some("Show Hidden Files"), Some("win.show-hidden"));
        view.append(Some("Gallery"), Some("win.view-gallery"));
        assert_eq!(
            labels(&ordered(Section::View, &view)),
            ["Icons", "List", "Gallery", "Sort By", "Show Hidden Files"]
        );
        let place = section(&[
            ("Hide", "win.hide-items"),
            ("Add to Favourites", "win.add-favourite"),
            ("Copy Path", "win.copy-path"),
            ("Open in Terminal", "win.open-terminal"),
        ]);
        assert_eq!(
            labels(&ordered(Section::Place, &place)),
            ["Copy Path", "Hide", "Open in Terminal", "Add to Favourites"]
        );
    }

    #[test]
    fn items_say_their_keys_wherever_they_are_taken() {
        for (action, key) in [
            ("win.open", Some("<Control>o")),
            ("win.copy", Some("<Control>c")),
            ("win.rename", Some("F2")),
            ("win.trash", Some("Delete")),
            ("win.new-folder", Some("<Control><Shift>n")),
            ("win.view-gallery", Some("<Control>3")),
            ("win.compress", None),
        ] {
            assert_eq!(key_of(action), key, "{action}");
        }
    }

    fn spin() {
        let context = glib::MainContext::default();
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < until {
            context.iteration(false);
        }
    }

    fn actions(menu: &gio::MenuModel, found: &mut HashSet<String>) {
        for n in 0..menu.n_items() {
            found.extend(
                menu.item_attribute_value(n, "action", None)
                    .and_then(|action| action.get::<String>()),
            );
            for link in ["section", "submenu"] {
                if let Some(inner) = menu.item_link(n, link) {
                    actions(&inner, found);
                }
            }
        }
    }

    /// What the menu that `open` brings up offers; it is closed again.
    fn offered(win: &Window, open: impl FnOnce()) -> HashSet<String> {
        open();
        spin();
        let content = win.window.child().expect("window content");
        let mut child = content.first_child();
        while let Some(widget) = child {
            if let Some(popover) = widget.downcast_ref::<gtk::PopoverMenu>() {
                let mut found = HashSet::new();
                actions(&popover.menu_model().expect("a menu"), &mut found);
                popover.popdown();
                spin();
                return found;
            }
            child = widget.next_sibling();
        }
        panic!("no menu came up");
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn three_dots_offers_all_an_empty_spot_does_and_a_picking_window_has_none() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        let folder = home.join("menu-test");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "x").unwrap();
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.MenuTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(folder.clone()));
        win.window.present();
        spin();

        let spot = offered(&win, || {
            context_menu(&win, None, win.views.upcast_ref(), 5.0, 5.0)
        });
        // Something picked changes nothing: the three dots are about the folder.
        win.selection.select_item(0, true);
        let dots = offered(&win, || win.more.emit_clicked());
        assert!(spot.contains("win.new-folder"), "{spot:?}");
        assert!(spot.is_subset(&dots), "{spot:?} {dots:?}");
        assert!(win.more.is_visible());

        let picking = Window::with_mode(
            &app,
            &App::for_picking(),
            Location::Folder(folder),
            Mode::Pick(picker::Pick::new(|_| {})),
        );
        picking.window.present();
        spin();
        assert!(!picking.more.is_visible() && !picking.info_toggle.is_visible());
        assert!(picking.window.lookup_action("view-gallery").is_none());
        assert!(
            !picking
                .mode
                .features()
                .iter()
                .any(|feature| feature.name == "gallery")
        );
    }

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

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_menus_action_leaves_the_keyboard_with_the_files() {
        let win = crate::dialog::testing::window();
        let folder = glib::home_dir().join("focus-test");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "x").unwrap();
        crate::nav::go(&win, Location::Folder(folder), true);
        spin();
        for action in ["win.view-list", "win.view-grid", "win.show-hidden"] {
            win.focus_view();
            context_menu(&win, None, win.views.upcast_ref(), 5.0, 5.0);
            spin();
            let popover = crate::dialog::testing::all::<gtk::PopoverMenu>(&win.window)
                .into_iter()
                .find(|popover| popover.is_visible())
                .expect("a menu");
            // What choosing an item does: the action, then the menu goes.
            popover.activate_action(action, None).unwrap();
            popover.popdown();
            spin();
            let focus =
                gtk::prelude::GtkWindowExt::focus(&win.window).expect("the keyboard somewhere");
            assert!(
                focus.is_ancestor(&win.views) || focus == win.views,
                "{action}: {focus:?}"
            );
        }
    }
}
