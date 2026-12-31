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
use autark_common::kit;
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
    /// The toolbar's three dots: what an empty spot's menu offers.
    pub more: gtk::Button,
    pub search: gtk::SearchEntry,
    /// Hidden rows under the toolbar, for search's chips and the timeline's slider.
    #[allow(dead_code, reason = "filled by FILES-12 (search) and M7-03 (timeline)")]
    pub search_slot: gtk::Box,
    #[allow(dead_code, reason = "filled by FILES-12 (search) and M7-03 (timeline)")]
    pub timeline_slot: gtk::Box,
    pub info: Info,
    /// The content sheet, with room over it for what covers all of it: a dialog, a question.
    pub sheet: gtk::Overlay,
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
        this.show_view_tools();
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
        side.set_size_request(SIDEBAR_WIDTH, -1);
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
        let back = gtk::Button::builder().child(&mark(BACK, 16)).build();
        back.add_css_class("back");
        back.set_tooltip_text(Some("Back (Alt+Left)"));
        speak::name(&back, "Back");
        let forward = gtk::Button::builder().child(&mark(NEXT, 16)).build();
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
        crumbs_holder
            .hadjustment()
            .connect_changed(|bar| bar.set_value(bar.upper() - bar.page_size()));
        let empty_trash = gtk::Button::with_label("Empty Trash");
        empty_trash.add_css_class("empty-trash");
        empty_trash.set_action_name(Some("win.empty-trash"));
        let (switch, grid_button, list_button) = views::switch();
        grid_button.set_child(Some(&mark(GRID, 16)));
        list_button.set_child(Some(&mark(LIST, 16)));
        let info_toggle = gtk::ToggleButton::builder()
            .child(&mark(SIDE, 16))
            .tooltip_text("Info (Ctrl+Alt+I)")
            .action_name("win.toggle-info")
            .visible(false)
            .build();
        info_toggle.add_css_class("info-toggle");
        speak::name(&info_toggle, "Info pane");
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search")
            .width_chars(8)
            .max_width_chars(8)
            .build();
        search.add_css_class("search");
        speak::name(&search, "Search files");
        search.add_css_class("app-search");
        // The capsule keeps its ring while something is typed in it.
        search.connect_changed(|search| {
            if search.text().is_empty() {
                search.remove_css_class("typed");
            } else {
                search.add_css_class("typed");
            }
        });
        let more = gtk::Button::builder()
            .child(&mark(DOTS, 16))
            .tooltip_text("More")
            .visible(!mode.picks())
            .build();
        more.add_css_class("more");
        speak::name(&more, "More");
        let arrows = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        arrows.append(&back);
        arrows.append(&forward);
        // The picker keeps its own spacing: its frames are not these.
        let apart = if mode.picks() { 12 } else { 10 };
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, apart);
        toolbar.add_css_class("files-toolbar");
        toolbar.add_css_class("app-header");
        let header_items: Vec<gtk::Widget> = vec![
            arrows.clone().upcast(),
            empty_trash.clone().upcast(),
            switch.clone().upcast(),
            info_toggle.clone().upcast(),
            more.clone().upcast(),
            search.clone().upcast(),
        ];
        for widget in [
            arrows.upcast_ref::<gtk::Widget>(),
            crumbs_holder.upcast_ref(),
            empty_trash.upcast_ref(),
            switch.upcast_ref(),
            info_toggle.upcast_ref(),
            more.upcast_ref(),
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
        let over = gtk::Overlay::builder()
            .child(&views)
            .hexpand(true)
            .vexpand(true)
            .build();
        over.add_overlay(&empty.root);
        // The rows over the views are over them alone: the preview starts at the sheet's top, beside them.
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&search_slot);
        column.append(&timeline_slot);
        column.append(&over);
        body.append(&column);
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
        // The views and the preview, with the rows over the views, as one sheet; the toolbar and the status bar around it.
        let sheet = gtk::Overlay::builder().child(&body).build();
        sheet.set_overflow(gtk::Overflow::Hidden);
        if !mode.picks() {
            sheet.add_css_class("app-sheet");
        }
        main.append(&gtk::WindowHandle::builder().child(&toolbar).build());
        main.append(&sheet);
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
            more,
            search,
            search_slot,
            timeline_slot,
            info,
            sheet,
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
        // A narrow window's path bar keeps only where it is. Not while Go to Folder is being typed in it.
        if !self
            .crumbs
            .first_child()
            .is_some_and(|child| child.is::<gtk::Entry>())
        {
            nav::refresh_toolbar(self);
        }
        let has_info = self.window.lookup_action("toggle-info");
        if let Some(action) = has_info.and_downcast_ref::<gio::SimpleAction>() {
            action.set_enabled(room.info);
        }
        self.show_view_tools();
        crate::info::fit(self);
    }

    /// The view switch and the info button: there wherever there are views to switch and something to say of what is
    /// picked, which the Tidy page has neither of.
    pub(crate) fn show_view_tools(&self) {
        let views = *self.location.borrow() != Location::Tidy;
        if let Some(switch) = self.grid_button.parent() {
            switch.set_visible(views);
        }
        let has_info = self.window.lookup_action("toggle-info").is_some();
        self.info_toggle
            .set_visible(views && has_info && self.room.get().info);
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

    /// Whether the keyboard is on the files: in the icon view, the list or the gallery's strip, on a tile of a page over
    /// them, or on the frame of a view with nothing in it. A page's header is inside the same views, and its own buttons
    /// and files are not what is picked in them.
    pub(crate) fn keys_on_files(&self) -> bool {
        let Some(focus) = gtk::prelude::GtkWindowExt::focus(&self.window) else {
            return false;
        };
        let frame = focus == *self.views.upcast_ref::<gtk::Widget>()
            || focus.parent().as_ref() == Some(self.views.upcast_ref())
            || focus.is::<crate::page::Host>();
        frame
            || std::iter::successors(Some(focus), |widget| widget.parent()).any(|widget| {
                widget == *self.grid.upcast_ref::<gtk::Widget>()
                    || widget == *self.list.upcast_ref::<gtk::Widget>()
                    || widget.has_css_class("gallery-strip")
                    || widget.has_css_class(views::PICKS)
            })
    }

    /// Does what the files' own key `trigger` does where the keyboard is now, as the key would be handed up from
    /// there, and says whether it did anything.
    #[cfg(test)]
    pub fn press_view_key(&self, trigger: &str) -> bool {
        let written = |trigger: Option<gtk::ShortcutTrigger>| trigger.map(|t| t.to_str());
        let wanted = written(gtk::ShortcutTrigger::parse_string(trigger));
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window);
        std::iter::successors(focus, |widget| widget.parent()).any(|widget| {
            let controllers = widget.observe_controllers();
            (0..controllers.n_items())
                .filter_map(|n| {
                    controllers
                        .item(n)
                        .and_downcast::<gtk::ShortcutController>()
                })
                // Not GTK's own, such as a button's Space.
                .filter(|keys| {
                    matches!(
                        keys.name().as_deref(),
                        Some("view-keys" | "quicklook-space")
                    )
                })
                .flat_map(|keys| {
                    (0..keys.n_items())
                        .filter_map(move |n| keys.item(n).and_downcast::<gtk::Shortcut>())
                })
                .filter(|shortcut| written(shortcut.trigger()) == wanted)
                .any(|shortcut| {
                    shortcut.action().is_some_and(|action| {
                        action.activate(
                            gtk::ShortcutActionFlags::empty(),
                            &widget,
                            shortcut.arguments().as_ref(),
                        )
                    })
                })
        })
    }

    /// The modules' keys for the files, for whatever shows them: the views, and a page that lies over them with tiles
    /// of its own.
    pub(crate) fn view_keys(&self) -> gtk::ShortcutController {
        let keys = gtk::ShortcutController::new();
        keys.set_name(Some("view-keys"));
        for (trigger, action) in self.mode.features().iter().flat_map(|f| f.keys) {
            let (me, action) = (self.me.clone(), format!("win.{action}"));
            keys.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(trigger),
                Some(gtk::CallbackAction::new(move |views, _| {
                    let done = me.upgrade().is_some_and(|this| this.keys_on_files())
                        && views.activate_action(&action, None).is_ok();
                    if done {
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    }
                })),
            ));
        }
        keys
    }

    /// What every window does whatever modules it has: the views' own keys, and letting go of it when it closes.
    fn connect(&self) {
        // Keys that would steal from text fields stay on the views.
        self.views.add_controller(self.view_keys());

        let me = self.me.clone();
        self.more.connect_clicked(move |_| {
            if let Some(this) = me.upgrade() {
                menus::more(&this);
            }
        });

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
            Location::Trash
            | Location::Recents
            | Location::Past { .. }
            | Location::Tidy
            | Location::Volume(_) => None,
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
        if self.views.visible_child_name().as_deref() == Some("gallery") {
            crate::gallery::focus(self);
        } else if self.views.visible_child_name().as_deref() == Some("list") {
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
const SIDEBAR_WIDTH: i32 = 220;
const INFO_WIDTH: i32 = crate::info::WIDTH;
/// The least the main part is given beside the sidebar: the design's narrow window, 760, is without one.
const MAIN_WIDTH: i32 = 580;

/// The signs of the toolbar and the path bar, on 24 units (`kit::sign`).
/// Back.
pub(crate) const BACK: &str = "M14.5 6.5L9 12L14.5 17.5";
/// Forward, and between two folders of the path.
pub(crate) const NEXT: &str = "M9.5 6.5L15 12L9.5 17.5";
/// Icons.
pub(crate) const GRID: &str = "M5.5 4L9 4A1.5 1.5 0 0 1 10.5 5.5L10.5 9A1.5 1.5 0 0 1 9 10.5L5.5 10.5A1.5 1.5 0 0 1 4 9L4 5.5A1.5 1.5 0 0 1 5.5 4ZM15 4L18.5 4A1.5 1.5 0 0 1 20 5.5L20 9A1.5 1.5 0 0 1 18.5 10.5L15 10.5A1.5 1.5 0 0 1 13.5 9L13.5 5.5A1.5 1.5 0 0 1 15 4ZM5.5 13.5L9 13.5A1.5 1.5 0 0 1 10.5 15L10.5 18.5A1.5 1.5 0 0 1 9 20L5.5 20A1.5 1.5 0 0 1 4 18.5L4 15A1.5 1.5 0 0 1 5.5 13.5ZM15 13.5L18.5 13.5A1.5 1.5 0 0 1 20 15L20 18.5A1.5 1.5 0 0 1 18.5 20L15 20A1.5 1.5 0 0 1 13.5 18.5L13.5 15A1.5 1.5 0 0 1 15 13.5Z";
/// List.
pub(crate) const LIST: &str = "M9 6.5L20 6.5M9 12L20 12M9 17.5L20 17.5M4.15 6.5A0.65 0.65 0 1 1 5.45 6.5A0.65 0.65 0 1 1 4.15 6.5ZM4.15 12A0.65 0.65 0 1 1 5.45 12A0.65 0.65 0 1 1 4.15 12ZM4.15 17.5A0.65 0.65 0 1 1 5.45 17.5A0.65 0.65 0 1 1 4.15 17.5Z";
/// The info pane.
pub(crate) const SIDE: &str = "M5.5 5L18.5 5A2 2 0 0 1 20.5 7L20.5 17A2 2 0 0 1 18.5 19L5.5 19A2 2 0 0 1 3.5 17L3.5 7A2 2 0 0 1 5.5 5ZM14.5 5L14.5 19";
/// More.
pub(crate) const DOTS: &str = "M5.2 12A0.8 0.8 0 1 1 6.8 12A0.8 0.8 0 1 1 5.2 12ZM11.2 12A0.8 0.8 0 1 1 12.8 12A0.8 0.8 0 1 1 11.2 12ZM17.2 12A0.8 0.8 0 1 1 18.8 12A0.8 0.8 0 1 1 17.2 12Z";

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
        sidebar: width >= SIDEBAR_WIDTH + main.max(MAIN_WIDTH),
        info: width >= SIDEBAR_WIDTH + main + INFO_WIDTH,
    }
}

/// A sign in the main ink, `size` pixels wide.
pub(crate) fn mark(glyph: &'static str, size: i32) -> gtk::DrawingArea {
    // 1.5 px strokes, as drawn.
    kit::sign_stroked(glyph, size, 1.5, |palette| &palette.text)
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
        // The pane is 264 wide, as drawn.
        assert!(room_for(SIDEBAR_WIDTH + main + 264, main).info);
        assert!(!room_for(SIDEBAR_WIDTH + main + 263, main).info);
        assert!(room_for(SIDEBAR_WIDTH + main + INFO_WIDTH, main).info);
        assert!(!room_for(SIDEBAR_WIDTH + main + INFO_WIDTH - 1, main).info);
        assert!(room_for(SIDEBAR_WIDTH + main, main).sidebar);
        assert!(!room_for(SIDEBAR_WIDTH + main - 1, main).sidebar);
        // At the design's narrow width the sidebar is gone, however little the main part needs.
        assert!(!room_for(760, 400).sidebar);
        assert!(room_for(960, 400).sidebar);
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
        assert_eq!(
            *sheet,
            win.sheet.clone().upcast::<gtk::Widget>(),
            "what is laid over the sheet covers all of it"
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
        for expected in ["a glyph", "Undo", "12 GB", "picked", "inner", "pane-test"] {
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
