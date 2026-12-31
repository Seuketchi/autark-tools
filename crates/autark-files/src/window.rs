//! One Files window: sidebar, toolbar (back, path, view switch, search), the icon or list view,
//! the info pane and the status bar. This file is the layout and what every module shares; what
//! the window does lives in the modules `features.rs` lists, each adding its actions, keys and
//! menu items, and keeping its own state on the window with `Window::part`.

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use autark_common::app as sheet;
use autark_common::theme::{self, Design};
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::entry::Entry;
use crate::features::Feature;
use crate::info::Info;
use crate::nav::{self, Location};
use crate::picker::Pick;
use crate::views::{self, Hooks};
use crate::{App, edit, features, listing, menus, picker, speak};

/// What a window is for.
#[derive(Clone)]
pub enum Mode {
    /// Files itself.
    Browse,
    /// Choosing a file for another app: only `features::PICK`, and what is chosen goes to the `Pick`.
    Pick(Rc<Pick>),
}

impl Mode {
    /// The modules a window like this has.
    pub(crate) fn features(&self) -> &'static [Feature] {
        match self {
            Mode::Browse => features::ALL,
            Mode::Pick(_) => features::PICK,
        }
    }

    pub fn picks(&self) -> bool {
        matches!(self, Mode::Pick(_))
    }
}

pub struct Window {
    pub mode: Mode,
    pub window: gtk::ApplicationWindow,
    pub app: Rc<App>,
    pub location: RefCell<Location>,
    pub store: gio::ListStore,
    pub selection: gtk::MultiSelection,
    pub views: gtk::Stack,
    pub grid: gtk::GridView,
    pub list: gtk::ColumnView,
    /// The sidebar's rows.
    pub sidebar: gtk::Box,
    pub crumbs: gtk::Box,
    pub back: gtk::Button,
    /// Shown once `win.forward` exists.
    pub forward: gtk::Button,
    pub empty_trash: gtk::Button,
    pub grid_button: gtk::ToggleButton,
    pub list_button: gtk::ToggleButton,
    /// Shown once `win.toggle-info` exists.
    pub info_toggle: gtk::ToggleButton,
    pub search: gtk::SearchEntry,
    /// Hidden rows under the toolbar, for search's chips and the timeline's slider.
    #[allow(dead_code, reason = "filled by FILES-12 (search) and M7-03 (timeline)")]
    pub search_slot: gtk::Box,
    #[allow(dead_code, reason = "filled by FILES-12 (search) and M7-03 (timeline)")]
    pub timeline_slot: gtk::Box,
    pub info: Info,
    /// Over the views when they list nothing.
    pub empty: views::Empty,
    pub status: gtk::Label,
    /// Everything beside the sidebar, top to bottom: the toolbar, the views and the status bar.
    pub main: gtk::Box,
    pub undo: gtk::Button,
    /// What sits in the toolbar beside the path: stretched to its height in Linen, centred at its own in Frost.
    header_items: Vec<gtk::Widget>,
    /// The window buttons, the toolbar they sit in under Linen and the sidebar's top row they sit in under Frost.
    controls: gtk::WindowControls,
    toolbar: gtk::Box,
    /// Whether the look puts the buttons in the sidebar (Frost), and whether it draws them as dots, once it is known.
    look: Cell<Option<(bool, bool)>>,
    sidebar_head: gtk::Box,
    /// The sidebar with its scroller, which gives way when the window is narrow.
    side_holder: gtk::ScrolledWindow,
    /// What the window's width leaves room for (see `room_for`).
    pub room: Cell<Room>,
    /// Each module's own state, by type (see `part`).
    parts: RefCell<HashMap<TypeId, Rc<dyn Any>>>,
    pub me: Weak<Window>,
}

impl Window {
    /// A Files window on `start`.
    pub fn new(app: &gtk::Application, shared: &Rc<App>, start: Location) -> Rc<Self> {
        Self::with_mode(app, shared, start, Mode::Browse)
    }

    /// A window on `start` for `mode`. One that picks needs an app of its own (`App::for_picking`): the views save
    /// how they are set, and a pick must leave that as Files has it.
    pub fn with_mode(
        app: &gtk::Application,
        shared: &Rc<App>,
        start: Location,
        mode: Mode,
    ) -> Rc<Self> {
        assert_eq!(
            mode.picks(),
            shared.state.borrow().read_only,
            "a window that picks goes with App::for_picking, and no other window does"
        );
        let this = Rc::new_cyclic(|me: &Weak<Window>| Self::build(app, shared, mode, me.clone()));
        this.connect();
        this.watch_width();
        for feature in this.mode.features() {
            (feature.install)(&this);
        }
        features::check(&this);
        let has = |name: &str| this.window.lookup_action(name).is_some();
        this.forward.set_visible(has("forward"));
        this.info_toggle.set_visible(has("toggle-info") && this.room.get().info);
        this.dress(&theme::look());
        let me = Rc::downgrade(&this);
        theme::on_change(move |look| {
            if let Some(this) = me.upgrade() {
                this.dress(look);
            }
        });
        nav::go(&this, start, false);
        shared.windows.borrow_mut().push(this.clone());
        this
    }

    fn build(app: &gtk::Application, shared: &Rc<App>, mode: Mode, me: Weak<Window>) -> Self {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .default_width(1200)
            .default_height(712)
            .title("Files")
            .build();
        window.add_css_class("files");
        sheet::adopt(&window);
        // One pane of glass with the content laid in it. A dialog that picks keeps its solid window.
        if !mode.picks() {
            window.add_css_class("app-pane");
        }
        window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let hooks = Rc::new(Hooks {
            on_menu: Rc::new({
                let me = me.clone();
                move |position, widget, x, y| {
                    if let Some(this) = me.upgrade() {
                        if this.mode.picks() {
                            picker::context_menu(&this, position, widget, x, y);
                        } else {
                            menus::context_menu(&this, position, widget, x, y);
                        }
                    }
                }
            }),
            on_drop: Rc::new({
                let me = me.clone();
                move |paths, folder, target| {
                    me.upgrade()
                        .is_some_and(|this| edit::drop_on(&this, paths, folder, target))
                }
            }),
            takes_drops: !mode.picks(),
            drag_files: Rc::new({
                let me = me.clone();
                move |position| {
                    // Not out of a window that picks: where they land, they may be moved.
                    me.upgrade()
                        .filter(|this| !this.mode.picks())
                        .map(|this| edit::drag_files(&this, position))
                        .unwrap_or_default()
                }
            }),
            thumbnails: shared.thumbnails.clone(),
        });

        let list = views::list(&gtk::MultiSelection::new(None::<gio::ListModel>), &hooks);
        let selection = listing::selection(&store, &list);
        list.set_model(Some(&selection));
        let grid = views::grid(&selection, &hooks);
        let drop_me = me.clone();
        let views = views::stack(&grid, &list, &hooks, move || {
            drop_me.upgrade().and_then(|this| this.folder())
        });

        // Sidebar.
        let places = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let side = gtk::Box::new(gtk::Orientation::Vertical, 0);
        side.add_css_class("sidebar");
        side.add_css_class("app-sidebar");
        side.set_size_request(216, -1);
        // Rows expand to fill it; that mustn't widen the sidebar itself.
        side.set_hexpand(false);
        // Frost's window buttons sit here, at the top of the full-height sidebar, as a Finder window has them.
        let sidebar_head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sidebar_head.add_css_class("sidebar-head");
        sidebar_head.set_visible(false);
        side.append(&gtk::WindowHandle::builder().child(&sidebar_head).build());
        side.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&places)
                .build(),
        );

        // Toolbar.
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.add_css_class("back");
        back.set_tooltip_text(Some("Back (Alt+Left)"));
        speak::name(&back, "Back");
        let forward = gtk::Button::from_icon_name("go-next-symbolic");
        forward.add_css_class("forward");
        forward.set_tooltip_text(Some("Forward (Alt+Right)"));
        speak::name(&forward, "Forward");
        forward.set_action_name(Some("win.forward"));
        forward.set_visible(false);
        let crumbs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        crumbs.add_css_class("crumbs");
        speak::group(&crumbs, "Path");
        crumbs.set_hexpand(true);
        // A long path doesn't hold the window wide: the path bar scrolls, and stays at the end, which is where you are.
        let crumbs_holder = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .child(&crumbs)
            .build();
        crumbs_holder.hadjustment().connect_changed(|bar| bar.set_value(bar.upper() - bar.page_size()));
        let empty_trash = gtk::Button::with_label("Empty Trash");
        empty_trash.add_css_class("empty-trash");
        empty_trash.set_action_name(Some("win.empty-trash"));
        let (switch, grid_button, list_button) = views::switch();
        let info_toggle = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-right-symbolic")
            .tooltip_text("Info (Ctrl+Alt+I)")
            .action_name("win.toggle-info")
            .visible(false)
            .build();
        info_toggle.add_css_class("info-toggle");
        speak::name(&info_toggle, "Info pane");
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search")
            .width_chars(18)
            .build();
        search.add_css_class("search");
        speak::name(&search, "Search files");
        search.add_css_class("app-search");
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        toolbar.add_css_class("files-toolbar");
        toolbar.add_css_class("app-header");
        let header_items: Vec<gtk::Widget> = vec![
            back.clone().upcast(),
            forward.clone().upcast(),
            empty_trash.clone().upcast(),
            switch.clone().upcast(),
            info_toggle.clone().upcast(),
            search.clone().upcast(),
        ];
        for widget in [
            back.upcast_ref::<gtk::Widget>(),
            forward.upcast_ref(),
            crumbs_holder.upcast_ref(),
            empty_trash.upcast_ref(),
            switch.upcast_ref(),
            info_toggle.upcast_ref(),
            search.upcast_ref(),
        ] {
            toolbar.append(widget);
        }
        let controls = autark_common::chrome::controls(true);
        let slot = || {
            let slot = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            slot.set_visible(false);
            slot
        };
        let (search_slot, timeline_slot) = (slot(), slot());
        search_slot.add_css_class("search-slot");
        timeline_slot.add_css_class("timeline-slot");

        let info = Info::new(shared.thumbnails.clone());

        let (status_bar, status, undo) = listing::status_bar();

        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.set_vexpand(true);
        let empty = views::Empty::new();
        let over = gtk::Overlay::builder().child(&views).hexpand(true).build();
        over.add_overlay(&empty.root);
        body.append(&over);
        body.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::External)
                .propagate_natural_width(true)
                .child(&info.root)
                // `info` shows it as it was last left; a window that picks goes without.
                .visible(!mode.picks())
                .build(),
        );
        let main = gtk::Box::new(gtk::Orientation::Vertical, 0);
        main.set_hexpand(true);
        main.add_css_class("main");
        // The views and the preview, with the rows over them, as one sheet; the toolbar and the status bar around it.
        let content_sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content_sheet.set_overflow(gtk::Overflow::Hidden);
        if !mode.picks() {
            content_sheet.add_css_class("app-sheet");
        }
        content_sheet.append(&search_slot);
        content_sheet.append(&timeline_slot);
        content_sheet.append(&body);
        main.append(&gtk::WindowHandle::builder().child(&toolbar).build());
        main.append(&content_sheet);
        main.append(&status_bar);
        // Both side panes ask for no width of their own from the window, so a narrow window can go below what they
        // would need; `fit` takes them away, the preview first, when there isn't room.
        let side_holder = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .child(&side)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.append(&side_holder);
        content.append(&main);
        window.set_child(Some(&content));

        let list_view = shared.state.borrow().list_view;
        views.set_visible_child_name(if list_view { "list" } else { "grid" });
        list_button.set_active(list_view);
        grid_button.set_active(!list_view);

        Self {
            mode,
            window,
            app: shared.clone(),
            location: RefCell::new(Location::Folder(glib::home_dir())),
            store,
            selection,
            views,
            grid,
            list,
            sidebar: places,
            crumbs,
            back,
            forward,
            empty_trash,
            grid_button,
            list_button,
            info_toggle,
            search,
            search_slot,
            timeline_slot,
            info,
            empty,
            status,
            main,
            undo,
            header_items,
            controls,
            toolbar,
            sidebar_head,
            side_holder,
            room: Cell::new(Room::ALL),
            look: Cell::new(None),
            parts: RefCell::default(),
            me,
        }
    }

    /// Lays the toolbar out for the look: Frost centres the back button, the view switch and the search field at
    /// their own height, as the app header does; Linen stretches them as it always has.
    fn dress(&self, look: &theme::Look) {
        for item in &self.header_items {
            item.set_valign(header_align(look.theme.design));
        }
        let frost = look.theme.design == Design::Frost;
        self.sidebar_head.set_visible(frost);
        self.look.set(Some((frost, look.theme.dots())));
        self.place_window_buttons();
    }

    /// Frost's window buttons sit at the top of the sidebar; with the sidebar gone they go first in the toolbar.
    fn place_window_buttons(&self) {
        let Some((frost, dots)) = self.look.get() else {
            return;
        };
        let in_sidebar = frost && self.room.get().sidebar;
        place_controls(
            &self.controls,
            if in_sidebar {
                &self.sidebar_head
            } else {
                &self.toolbar
            },
            !frost && !dots,
        );
    }

    #[cfg(test)]
    pub fn side_holder_visible(&self) -> bool {
        self.side_holder.is_visible()
    }

    /// Whether the window buttons are somewhere on screen.
    #[cfg(test)]
    pub fn controls_in_window(&self) -> bool {
        self.controls.is_ancestor(&self.window) && self.controls.is_visible()
    }

    /// Takes the preview away when the window is too narrow for it, then the sidebar, and puts them back when it
    /// is wide enough again. What the user chose with Info stays what they chose.
    fn fit(&self) {
        let width = self.window.width();
        if width <= 0 {
            return;
        }
        let min = |widget: &gtk::Widget| widget.measure(gtk::Orientation::Horizontal, -1).0;
        // The window buttons are in the sidebar's head, and not in the toolbar's width, while the sidebar is there.
        let buttons = if self.controls.parent().as_ref() == Some(self.sidebar_head.upcast_ref()) {
            min(self.controls.upcast_ref())
        } else {
            0
        };
        let main = min(self.views.upcast_ref())
            .max(min(self.toolbar.upcast_ref()) + buttons)
            .max(min(self.status.upcast_ref()));
        let room = room_for(width, main);
        if room == self.room.replace(room) {
            return;
        }
        self.side_holder.set_visible(room.sidebar);
        // The sheet leaves its left edge to the sidebar, and needs its own without one.
        if room.sidebar {
            self.main.remove_css_class("no-sidebar");
        } else {
            self.main.add_css_class("no-sidebar");
        }
        self.place_window_buttons();
        let has_info = self.window.lookup_action("toggle-info");
        if let Some(action) = has_info.and_downcast_ref::<gio::SimpleAction>() {
            action.set_enabled(room.info);
        }
        self.info_toggle.set_visible(has_info.is_some() && room.info);
        crate::info::fit(self);
    }

    /// Watches the window's width, for `fit`.
    fn watch_width(&self) {
        let me = self.me.clone();
        self.window.connect_realize(move |window| {
            let me = me.clone();
            let Some(surface) = window.surface() else {
                return;
            };
            surface.connect_layout(move |_, _, _| {
                let me = me.clone();
                // After the window has taken the new size.
                glib::idle_add_local_once(move || {
                    if let Some(this) = me.upgrade() {
                        this.fit();
                    }
                });
            });
        });
    }

    /// What every window does whatever modules it has: the views' own keys, and letting go of it when it closes.
    fn connect(&self) {
        // Keys that would steal from text fields stay on the views.
        let keys = gtk::ShortcutController::new();
        for (trigger, action) in self.mode.features().iter().flat_map(|f| f.keys) {
            keys.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(trigger),
                Some(gtk::NamedAction::new(&format!("win.{action}"))),
            ));
        }
        self.views.add_controller(keys);

        let me = self.me.clone();
        self.window.connect_close_request(move |_| {
            if let Some(this) = me.upgrade() {
                this.app
                    .windows
                    .borrow_mut()
                    .retain(|window| !Rc::ptr_eq(window, &this));
                if let Mode::Pick(pick) = &this.mode {
                    pick.closed(&this);
                }
            }
            glib::Propagation::Proceed
        });
    }

    /// A module's own state on this window, made the first time it is asked for. Each module keeps a private type
    /// for it, so it can add what it needs without touching this file.
    pub fn part<T: Default + 'static>(&self) -> Rc<T> {
        let part = self
            .parts
            .borrow_mut()
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Rc::new(T::default()))
            .clone();
        part.downcast::<T>()
            .expect("a part is kept under its own type")
    }

    /// Adds `win.<name>`, running `run` on this window.
    pub fn add_action(&self, name: &str, run: fn(&Window)) {
        let action = gio::SimpleAction::new(name, None);
        let me = self.me.clone();
        action.connect_activate(move |_, _| {
            if let Some(this) = me.upgrade() {
                run(&this);
            }
        });
        self.window.add_action(&action);
    }

    /// Adds `win.<name>`, taking a string (a path, an app's id) for `run`.
    pub fn add_path_action(&self, name: &str, run: fn(&Window, &str)) {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        let me = self.me.clone();
        action.connect_activate(move |_, parameter| {
            if let (Some(this), Some(value)) = (
                me.upgrade(),
                parameter.and_then(|parameter| parameter.get::<String>()),
            ) {
                run(&this, &value);
            }
        });
        self.window.add_action(&action);
    }

    /// The folder shown, or `None` in the Trash and Recents.
    pub fn folder(&self) -> Option<PathBuf> {
        match &*self.location.borrow() {
            Location::Folder(path) => Some(path.clone()),
            Location::Trash | Location::Recents | Location::Past { .. } => None,
        }
    }

    pub fn in_trash(&self) -> bool {
        *self.location.borrow() == Location::Trash
    }

    pub fn selected(&self) -> Vec<Entry> {
        let bits = self.selection.selection();
        (0..bits.size())
            .filter_map(|n| {
                self.selection
                    .item(bits.nth(n as u32))
                    .as_ref()
                    .and_then(views::entry_of)
            })
            .collect()
    }

    pub fn entry_at(&self, position: u32) -> Option<Entry> {
        self.selection
            .item(position)
            .as_ref()
            .and_then(views::entry_of)
    }

    pub fn focus_view(&self) {
        if self.views.visible_child_name().as_deref() == Some("list") {
            self.list.grab_focus();
        } else {
            self.grid.grab_focus();
        }
    }

    /// `focus_view` in a dialog, once the folder it shows is listed: with no row to be on, the keyboard goes to the view's
    /// own frame. Left to GTK it moves on to the next button, Cancel, and Enter then ends the dialog.
    pub(crate) fn focus_empty_view(&self) {
        if self.selection.n_items() == 0
            && let Some(page) = self.views.visible_child()
        {
            page.grab_focus();
        }
    }
}

/// How wide the sidebar is, and the preview pane beside the views.
const SIDEBAR_WIDTH: i32 = 216;
const INFO_WIDTH: i32 = 248;

/// Which side panes a window has room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    pub sidebar: bool,
    pub info: bool,
}

impl Room {
    pub const ALL: Room = Room {
        sidebar: true,
        info: true,
    };
}

/// What `width` leaves room for when the views, toolbar and status bar need `main` between them. The preview
/// goes first, then the sidebar, so the main part is never squeezed.
pub fn room_for(width: i32, main: i32) -> Room {
    Room {
        sidebar: width >= SIDEBAR_WIDTH + main,
        info: width >= SIDEBAR_WIDTH + main + INFO_WIDTH,
    }
}

/// Puts the window buttons in `bar`, first, or last when `last` (Linen's own buttons go at the right).
fn place_controls(controls: &gtk::WindowControls, bar: &gtk::Box, last: bool) {
    if controls.parent().as_ref() != Some(bar.upcast_ref()) {
        if let Some(parent) = controls.parent().and_downcast::<gtk::Box>() {
            parent.remove(controls);
        }
        bar.append(controls);
    }
    if !last {
        bar.reorder_child_after(controls, None::<&gtk::Widget>);
    } else if let Some(end) = bar
        .last_child()
        .filter(|end| end != controls.upcast_ref::<gtk::Widget>())
    {
        bar.reorder_child_after(controls, Some(&end));
    }
}

fn header_align(design: Design) -> gtk::Align {
    if design == Design::Frost {
        gtk::Align::Center
    } else {
        gtk::Align::Fill
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preview_goes_first_and_then_the_sidebar() {
        // The views need 565, the toolbar a little more: the main part needs 600.
        let main = 600;
        assert_eq!(room_for(1200, main), Room::ALL);
        // Half of a 1920 px screen: Files was 1020 wide at least, and now fits.
        assert_eq!(
            room_for(960, main),
            Room {
                sidebar: true,
                info: false
            }
        );
        assert_eq!(
            room_for(640, main),
            Room {
                sidebar: false,
                info: false
            }
        );
        // The edges: exactly enough keeps the pane.
        assert!(room_for(SIDEBAR_WIDTH + main + INFO_WIDTH, main).info);
        assert!(!room_for(SIDEBAR_WIDTH + main + INFO_WIDTH - 1, main).info);
        assert!(room_for(SIDEBAR_WIDTH + main, main).sidebar);
        assert!(!room_for(SIDEBAR_WIDTH + main - 1, main).sidebar);
    }

    /// Every widget under `root`, itself first.
    fn all(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all(&widget));
            child = widget.next_sibling();
        }
        found
    }

    fn spin() {
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + std::time::Duration::from_millis(600);
        while std::time::Instant::now() < end {
            context.iteration(false);
        }
    }

    fn colour_is(widget: &gtk::Widget, hex: &str) -> bool {
        let (got, want) = (widget.color(), gtk::gdk::RGBA::parse(hex).unwrap());
        [
            (got.red(), want.red()),
            (got.green(), want.green()),
            (got.blue(), want.blue()),
            (got.alpha(), want.alpha()),
        ]
        .iter()
        .all(|(got, want)| (got - want).abs() < 0.01)
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/session.sh)"]
    fn frosts_window_is_one_pane_with_the_content_on_a_sheet() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        std::fs::create_dir_all(home.join(".config/autark")).unwrap();
        std::fs::write(
            home.join(".config/autark/theme.toml"),
            "look = \"frost\"\ntheme = \"light\"\n",
        )
        .unwrap();
        let folder = home.join("pane-test/inner");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "x").unwrap();
        gtk::init().expect("a display");
        sheet::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.PaneTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(folder));
        win.window.set_default_size(1100, 640);
        win.window.present();
        spin();
        assert!(win.window.has_css_class("app-pane"));

        let widgets = all(win.window.upcast_ref());
        let sheet = widgets
            .iter()
            .find(|widget| widget.has_css_class("app-sheet"))
            .expect("a sheet");
        assert_eq!(
            sheet.overflow(),
            gtk::Overflow::Hidden,
            "its content keeps to the corners"
        );
        for content in [
            win.views.upcast_ref::<gtk::Widget>(),
            win.info.root.upcast_ref(),
            win.search_slot.upcast_ref(),
            win.timeline_slot.upcast_ref(),
        ] {
            assert!(content.is_ancestor(sheet), "{} is content", content.type_());
        }
        for frame in [
            win.sidebar.upcast_ref::<gtk::Widget>(),
            win.toolbar.upcast_ref(),
            win.status.upcast_ref(),
        ] {
            assert!(
                !frame.is_ancestor(sheet),
                "{} is on the glass",
                frame.type_()
            );
        }

        // What is on the glass is written and drawn in the main ink, or on the accent where picked: never a grey,
        // nor accent words.
        for widget in &widgets {
            if widget.has_css_class("progress-strip") {
                widget.set_visible(true);
            }
        }
        // A place with a note and a branch mark, and a picked one.
        for current in [false, true] {
            let note = gtk::Label::new(Some(if current { "picked" } else { "12 GB" }));
            note.add_css_class("note");
            let marked = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            marked.append(&note);
            marked.append(&crate::icons::branch_mark());
            let row = gtk::Button::builder().child(&marked).build();
            row.add_css_class("place");
            if current {
                row.add_css_class("current");
            }
            win.sidebar.append(&row);
        }
        spin();
        // Shown last: a status that comes in late, as the free space does, takes Undo away again.
        win.undo.set_visible(true);
        let look = theme::look();
        let palette = &look.palette;
        let mut checked = Vec::new();
        for widget in all(win.window.upcast_ref()) {
            let drawn = widget.is::<gtk::Label>()
                || widget.has_css_class("glyph")
                || widget.has_css_class("branch-mark");
            // A field and the view switch have a solid fill of their own; a disabled control is meant to be faint.
            let own_fill = widget.ancestor(gtk::SearchEntry::static_type()).is_some()
                || widget.ancestor(gtk::Popover::static_type()).is_some();
            if !drawn
                || !widget.is_mapped()
                || !widget.is_sensitive()
                || own_fill
                || widget.is_ancestor(sheet)
            {
                continue;
            }
            let picked = std::iter::successors(Some(widget.clone()), |w| w.parent())
                .any(|w| w.has_css_class("current") && w.has_css_class("place"));
            let want = if picked {
                &palette.on_accent
            } else {
                &palette.text
            };
            let what = widget
                .downcast_ref::<gtk::Label>()
                .map_or_else(|| "a glyph".to_owned(), |label| label.text().to_string());
            assert!(
                colour_is(&widget, want),
                "{what:?} is {}, not {want}",
                widget.color()
            );
            checked.push(what);
        }
        for expected in [
            "a glyph",
            "Undo",
            "Cancel",
            "12 GB",
            "picked",
            "inner",
            "pane-test",
        ] {
            assert!(
                checked.iter().any(|seen| seen == expected),
                "{expected} was not looked at: {checked:?}"
            );
        }

        // The sidebar is the sheet's left edge; without one the sheet has its own, as wide as its right one.
        let left = || {
            let origin = gtk::graphene::Point::new(0.0, 0.0);
            sheet
                .compute_point(&win.main, &origin)
                .expect("a place")
                .x()
        };
        assert_eq!(left(), 0.0, "beside the sidebar");
        win.window.set_default_size(460, 640);
        spin();
        assert!(!win.side_holder_visible(), "{} px wide", win.window.width());
        assert_eq!(left(), 8.0, "with the sidebar gone");
        win.window.set_default_size(1100, 640);
        spin();
        assert_eq!(left(), 0.0, "and back");
        win.window.close();
    }

    /// The colour `widget` is drawn in, `x` px in from its left edge and half-way down.
    fn drawn_at(widget: &gtk::Widget, x: usize) -> [u8; 3] {
        // Its own size, padding included: `width()` is the content's, and would scale the picture.
        let paintable = gtk::WidgetPaintable::new(Some(widget));
        let width = paintable.intrinsic_width() as usize;
        let height = paintable.intrinsic_height() as usize;
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, width as f64, height as f64);
        let texture = widget
            .native()
            .and_then(|native| native.renderer())
            .expect("a renderer")
            .render_texture(
                snapshot.to_node().expect("something drawn"),
                Some(&gtk::graphene::Rect::new(
                    0.0,
                    0.0,
                    width as f32,
                    height as f32,
                )),
            );
        let mut pixels = vec![0; width * height * 4];
        texture.download(&mut pixels, width * 4);
        let at = (height / 2 * width + x) * 4;
        // Blue first.
        [pixels[at + 2], pixels[at + 1], pixels[at]]
    }

    fn near(got: [u8; 3], hex: &str) -> bool {
        let want = gtk::gdk::RGBA::parse(hex).unwrap();
        [want.red(), want.green(), want.blue()]
            .iter()
            .zip(got)
            .all(|(want, got)| (want * 255.0 - f32::from(got)).abs() < 3.0)
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/session.sh)"]
    fn the_keyboard_is_ringed_on_the_rows_filled_with_the_accent() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        std::fs::create_dir_all(home.join(".config/autark")).unwrap();
        std::fs::write(
            home.join(".config/autark/theme.toml"),
            "look = \"frost\"\ntheme = \"light\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(home.join("ring-test")).unwrap();
        gtk::init().expect("a display");
        sheet::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.RingTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(home));
        win.window.set_default_size(1100, 640);
        win.window.present();
        spin();
        let look = theme::look();
        let palette = &look.palette;
        // The ring is inset: the fill shows at the edge, then the ring, in the ink that reads on it.
        let ringed = |row: &gtk::Widget, what: &str| {
            gtk::prelude::GtkWindowExt::set_focus_visible(&win.window, false);
            spin();
            assert!(
                near(drawn_at(row, 3), &palette.accent),
                "{what} without the keyboard: {:?}",
                drawn_at(row, 3)
            );
            gtk::prelude::GtkWindowExt::set_focus_visible(&win.window, true);
            spin();
            assert!(
                row.state_flags().contains(gtk::StateFlags::FOCUS_VISIBLE),
                "{what} is not where the keyboard is"
            );
            assert!(near(drawn_at(row, 0), &palette.accent), "{what}'s edge");
            assert!(
                near(drawn_at(row, 3), &palette.on_accent),
                "{what}'s ring is {:?}, not {}",
                drawn_at(row, 3),
                palette.on_accent
            );
        };

        let place = all(win.sidebar.upcast_ref())
            .into_iter()
            .find(|widget| widget.has_css_class("place") && widget.has_css_class("current"))
            .expect("the picked place");
        place.grab_focus();
        ringed(&place, "the picked place");

        win.views.set_visible_child_name("list");
        spin();
        win.selection.select_item(0, true);
        win.focus_view();
        spin();
        let row = std::iter::successors(gtk::prelude::GtkWindowExt::focus(&win.window), |widget| {
            widget.parent()
        })
        .find(|widget| widget.css_name() == "row")
        .expect("the keyboard on a row of the list");
        assert!(row.state_flags().contains(gtk::StateFlags::SELECTED));
        ringed(&row, "the selected row");
        win.window.close();
    }

    #[test]
    fn frost_centres_the_header_items_and_linen_stretches_them() {
        assert_eq!(header_align(Design::Frost), gtk::Align::Center);
        assert_eq!(header_align(Design::Linen), gtk::Align::Fill);
    }
}
