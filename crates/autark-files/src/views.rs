//! The icon and list views over one shared, sorted selection model. Each item takes a right
//! click for its menu, can be dragged out, and a folder takes drops. Also the switch between
//! the two views.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::motion;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::entry::{self, Entry, Sort};
use crate::icons;
use crate::menus::{self, Ctx, Section};
use crate::nav::Location;
use crate::speak;
use crate::thumbnails::Thumbnails;
use crate::window::Window;

pub const ACTIONS: &[&str] = &["view-grid", "view-list", "sort-by", "zoom-in", "zoom-out"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[
    ("view-grid", &["<Control>1"]),
    ("view-list", &["<Control>2"]),
    (
        "zoom-in",
        &["<Control>equal", "<Control>plus", "<Control>KP_Add"],
    ),
    ("zoom-out", &["<Control>minus", "<Control>KP_Subtract"]),
];
pub const KEYS: &[(&str, &str)] = &[];

/// The list's column showing each item's folder (hidden until `show_where`).
const WHERE: &str = "where";

/// The ids of the list's columns, for `listing` to show, hide and sort by.
pub const NAME: &str = "name";
pub const SIZE: &str = "size";
pub const MODIFIED: &str = "modified";
pub const KIND: &str = "kind";
/// Trash-only columns: when an item was deleted and the folder it came from (hidden until Trash shows them).
pub const DELETED: &str = "deleted";
pub const FROM: &str = "from";

/// The icon view's sizes, smallest to largest (Ctrl+- and Ctrl+=).
const ZOOMS: [u32; 5] = [48, 64, 80, 96, 128];
/// How long a pause ends what was typed to find an item.
const TYPING: Duration = Duration::from_millis(1000);

thread_local! {
    /// The icon size the tiles are drawn at: the saved one, shared by every window as `state` is.
    static ICON_SIZE: Cell<u32> = const { Cell::new(64) };
    /// The items the views are showing, so the one being renamed can be found.
    static BOUND: RefCell<Vec<glib::WeakRef<gtk::ListItem>>> = const { RefCell::new(Vec::new()) };
}

fn icon_size() -> u32 {
    ICON_SIZE.with(Cell::get)
}

/// The next size up or down from `size`, staying within the sizes there are.
fn zoomed(size: u32, up: bool) -> u32 {
    let at = ZOOMS
        .iter()
        .position(|&zoom| zoom >= size)
        .unwrap_or(ZOOMS.len() - 1);
    let at = if up {
        // A size between two steps goes up to the next one.
        if ZOOMS[at] > size {
            at
        } else {
            (at + 1).min(ZOOMS.len() - 1)
        }
    } else {
        at.saturating_sub(1)
    };
    ZOOMS[at]
}

/// The icon's box and the tile around it at an icon size: 72 × 58 in a 116-wide tile at the default 64.
fn tile_size(size: u32) -> (i32, i32, i32) {
    let size = size as i32;
    let (width, height) = (size * 9 / 8, size * 29 / 32);
    (width, height, width + 44)
}

pub fn install(win: &Rc<Window>) {
    ICON_SIZE.with(|cell| {
        cell.set(
            win.app
                .state
                .borrow()
                .icon_size
                .clamp(ZOOMS[0], ZOOMS[ZOOMS.len() - 1]),
        )
    });
    for (button, list) in [(&win.grid_button, false), (&win.list_button, true)] {
        let me = win.me.clone();
        button.connect_toggled(move |button| {
            if button.is_active()
                && let Some(this) = me.upgrade()
            {
                set_list_view(&this, list);
            }
        });
    }
    win.add_action("view-grid", |this| this.grid_button.set_active(true));
    win.add_action("view-list", |this| this.list_button.set_active(true));
    win.add_action("zoom-in", |this| zoom(this, true));
    win.add_action("zoom-out", |this| zoom(this, false));
    install_sort(win);
    install_typing(win);
}

/// Sets the icon size one step up or down and draws the tiles again at it.
fn zoom(win: &Window, up: bool) {
    let size = zoomed(icon_size(), up);
    if size == icon_size() {
        return;
    }
    ICON_SIZE.with(|cell| cell.set(size));
    {
        let mut state = win.app.state.borrow_mut();
        state.icon_size = size;
        state.save();
    }
    // Letting go of the model and taking it back makes the view set every visible tile up again.
    win.grid.set_model(None::<&gtk::MultiSelection>);
    win.grid.set_model(Some(&win.selection));
}

/// The list's column with this id.
fn column_by_id(list: &gtk::ColumnView, id: &str) -> Option<gtk::ColumnViewColumn> {
    let columns = list.columns();
    (0..columns.n_items())
        .filter_map(|n| columns.item(n).and_downcast::<gtk::ColumnViewColumn>())
        .find(|column| column.id().as_deref() == Some(id))
}

const SORT_IDS: [(&str, Sort); 4] = [
    (NAME, Sort::Name),
    (SIZE, Sort::Size),
    (MODIFIED, Sort::Modified),
    (KIND, Sort::Kind),
];

/// `win.sort-by`: orders both views by a column (Name, Size, Modified, Kind); choosing the one it is already by
/// turns the order round. The action's state follows the headers too, and the choice is kept in `state`.
fn install_sort(win: &Rc<Window>) {
    let current = {
        let state = win.app.state.borrow();
        SORT_IDS
            .iter()
            .find(|(_, sort)| *sort == state.sort_by)
            .map_or(NAME, |(id, _)| id)
    };
    let action = gio::SimpleAction::new_stateful(
        "sort-by",
        Some(glib::VariantTy::STRING),
        &current.to_variant(),
    );
    let me = win.me.clone();
    action.connect_activate(move |_, parameter| {
        let (Some(this), Some(id)) = (
            me.upgrade(),
            parameter.and_then(|parameter| parameter.get::<String>()),
        ) else {
            return;
        };
        let Some(column) = column_by_id(&this.list, &id) else {
            return;
        };
        let reversed = this
            .list
            .sorter()
            .and_downcast::<gtk::ColumnViewSorter>()
            .is_some_and(|sorter| {
                sorter.primary_sort_column().as_ref() == Some(&column)
                    && sorter.primary_sort_order() == gtk::SortType::Ascending
            });
        this.list.sort_by_column(
            Some(&column),
            if reversed {
                gtk::SortType::Descending
            } else {
                gtk::SortType::Ascending
            },
        );
    });
    win.window.add_action(&action);
    // The saved order, before anything is listed.
    let state = win.app.state.borrow();
    if let Some(column) = SORT_IDS
        .iter()
        .find(|(_, sort)| *sort == state.sort_by)
        .and_then(|(id, _)| column_by_id(&win.list, id))
    {
        win.list.sort_by_column(
            Some(&column),
            if state.sort_descending {
                gtk::SortType::Descending
            } else {
                gtk::SortType::Ascending
            },
        );
    }
    drop(state);
    // The headers (and the menu) say the same, and the choice is kept.
    if let Some(sorter) = win.list.sorter().and_downcast::<gtk::ColumnViewSorter>() {
        let me = win.me.clone();
        sorter.connect_changed(move |sorter, _| {
            let Some(this) = me.upgrade() else { return };
            let id = sorter.primary_sort_column().and_then(|column| column.id());
            let Some((id, sort)) = SORT_IDS
                .iter()
                .find(|(known, _)| Some(*known) == id.as_deref())
            else {
                return;
            };
            if let Some(action) = this.window.lookup_action("sort-by") {
                action.change_state(&id.to_variant());
            }
            let descending = sorter.primary_sort_order() == gtk::SortType::Descending;
            let mut state = this.app.state.borrow_mut();
            if state.sort_by != *sort || state.sort_descending != descending {
                state.sort_by = *sort;
                state.sort_descending = descending;
                state.save();
            }
        });
    }
}

/// Finds an item by what is typed: the first name starting with it, ignoring case.
fn find_by_prefix<'a>(names: impl Iterator<Item = &'a str>, typed: &str) -> Option<usize> {
    let typed = typed.to_lowercase();
    names
        .enumerate()
        .find(|(_, name)| name.to_lowercase().starts_with(&typed))
        .map(|(at, _)| at)
}

/// What has been typed to find an item, and when the last key was.
#[derive(Default)]
struct Typed {
    text: String,
    at: Option<Instant>,
}

impl Typed {
    /// Adds a key; a pause since the one before starts the text again.
    fn push(&mut self, c: char, now: Instant) -> &str {
        if self.at.is_none_or(|at| now.duration_since(at) > TYPING) {
            self.text.clear();
        }
        self.at = Some(now);
        self.text.push(c);
        &self.text
    }
}

/// Typing a name in either view selects the first item that starts with it. No timer: a pause is noticed by the
/// next key.
fn install_typing(win: &Rc<Window>) {
    let key = gtk::EventControllerKey::new();
    let typed = RefCell::new(Typed::default());
    let me = win.me.clone();
    key.connect_key_pressed(move |_, key, _, state| {
        let Some(this) = me.upgrade() else {
            return glib::Propagation::Proceed;
        };
        if state.intersects(
            gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK,
        ) {
            return glib::Propagation::Proceed;
        }
        let Some(c) = key
            .to_unicode()
            .filter(|c| !c.is_control() && !c.is_whitespace())
        else {
            return glib::Propagation::Proceed;
        };
        let mut typed = typed.borrow_mut();
        let text = typed.push(c, Instant::now()).to_owned();
        drop(typed);
        let items = this.selection.n_items();
        let names: Vec<String> = (0..items)
            .filter_map(|n| this.selection.item(n))
            .filter_map(|object| {
                object
                    .downcast_ref::<glib::BoxedAnyObject>()
                    .map(|boxed| boxed.borrow::<Entry>().name.clone())
            })
            .collect();
        if let Some(at) = find_by_prefix(names.iter().map(String::as_str), &text) {
            let at = at as u32;
            this.selection.select_item(at, true);
            let flags = gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT;
            if is_list(&this) {
                this.list.scroll_to(at, None, flags, None);
            } else {
                this.grid.scroll_to(at, flags, None);
            }
        }
        glib::Propagation::Stop
    });
    win.views.add_controller(key);
}

/// Icons and List, and how to sort them, with nothing selected.
pub fn menu(_win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    if !(ctx.section == Section::View && ctx.location != Location::Trash && ctx.selected.is_empty())
    {
        return None;
    }
    let menu = menus::section(&[("Icons", "win.view-grid"), ("List", "win.view-list")]);
    let sort = gio::Menu::new();
    for (label, id) in [
        ("Name", NAME),
        ("Size", SIZE),
        ("Date Modified", MODIFIED),
        ("Kind", KIND),
    ] {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("win.sort-by"), Some(&id.to_variant()));
        sort.append_item(&item);
    }
    menu.append_submenu(Some("Sort By"), &sort);
    Some(menu)
}

/// The Icons / List switch in the toolbar: the box and its two buttons.
pub fn switch() -> (gtk::Box, gtk::ToggleButton, gtk::ToggleButton) {
    let grid_button = gtk::ToggleButton::builder()
        .icon_name("view-grid-symbolic")
        .tooltip_text("Icons (Ctrl+1)")
        .build();
    let list_button = gtk::ToggleButton::builder()
        .icon_name("view-list-symbolic")
        .tooltip_text("List (Ctrl+2)")
        .group(&grid_button)
        .build();
    let switch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    switch.add_css_class("view-switch");
    speak::group(&switch, "View as");
    speak::name(&grid_button, "Icons");
    speak::name(&list_button, "List");
    switch.add_css_class("app-segmented");
    switch.append(&grid_button);
    switch.append(&list_button);
    (switch, grid_button, list_button)
}

/// The two views in a stack, each scrolling, crossfading between them. A right click on the empty view asks for
/// the menu with nothing selected, and files dropped there go to `folder`.
pub fn stack(
    grid: &gtk::GridView,
    list: &gtk::ColumnView,
    hooks: &Rc<Hooks>,
    folder: impl Fn() -> Option<PathBuf> + 'static,
) -> gtk::Stack {
    let scroller = |child: &gtk::Widget| {
        gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .child(child)
            .build()
    };
    let views = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(motion::millis(motion::FAST))
        .build();
    views.add_css_class("views");
    views.add_named(&scroller(grid.upcast_ref()), Some("grid"));
    views.add_named(&scroller(list.upcast_ref()), Some("list"));
    for page in [views.child_by_name("grid"), views.child_by_name("list")]
        .into_iter()
        .flatten()
    {
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let hooks = hooks.clone();
        click.connect_pressed(move |gesture, _, x, y| {
            if let Some(widget) = gesture.widget() {
                (hooks.on_menu)(None, &widget, x, y);
            }
        });
        page.add_controller(click);
    }
    if hooks.takes_drops {
        views.add_controller(drop_target(hooks, folder));
    }
    // Scrolling brings other icons on screen: tell the thumbnails to look again. Nothing runs while it is still.
    for page in [views.child_by_name("grid"), views.child_by_name("list")]
        .into_iter()
        .flatten()
    {
        if let Some(scroller) = page.downcast_ref::<gtk::ScrolledWindow>() {
            let thumbnails = hooks.thumbnails.clone();
            scroller
                .vadjustment()
                .connect_value_changed(move |_| thumbnails.nudge());
        }
    }
    // The other view comes on screen: its icons may be waiting, too, once the crossfade has laid them out.
    let thumbnails = hooks.thumbnails.clone();
    views.connect_visible_child_notify(move |_| {
        let thumbnails = thumbnails.clone();
        glib::timeout_add_local_once(Duration::from_millis(250), move || thumbnails.nudge());
    });
    views
}

fn is_list(win: &Window) -> bool {
    win.views.visible_child_name().as_deref() == Some("list")
}

fn set_list_view(win: &Window, list: bool) {
    // The crossfade is a motion like any other: not with reduce_motion.
    win.views.set_transition_type(if motion::enabled() {
        gtk::StackTransitionType::Crossfade
    } else {
        gtk::StackTransitionType::None
    });
    win.views
        .set_visible_child_name(if list { "list" } else { "grid" });
    win.app.state.borrow_mut().list_view = list;
    win.app.state.borrow().save();
    win.focus_view();
}

/// What the views show when there is nothing to list: a picture, what that means and what can be done.
pub struct Empty {
    pub root: gtk::Box,
    icon: gtk::Image,
    title: gtk::Label,
    hint: gtk::Label,
}

impl Empty {
    pub fn new() -> Self {
        let icon = gtk::Image::builder().pixel_size(64).build();
        icon.add_css_class("empty-icon");
        let title = gtk::Label::new(None);
        title.add_css_class("empty-title");
        let hint = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        hint.add_css_class("empty-hint");
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .visible(false)
            // Clicks and drops go through to the view under it.
            .can_target(false)
            .build();
        root.add_css_class("empty-state");
        root.append(&icon);
        root.append(&title);
        root.append(&hint);
        Self {
            root,
            icon,
            title,
            hint,
        }
    }

    /// Says something else than `show` chose, when more is known about why nothing is listed.
    pub fn retitle(&self, title: &str) {
        self.title.set_label(title);
    }

    /// Shows what an empty `location` means, or nothing when `count` rows are listed.
    pub fn show(&self, location: &Location, searching: bool, count: u32) {
        if count > 0 {
            self.root.set_visible(false);
            return;
        }
        let (icon, title, hint) = empty_text(location, searching);
        self.icon.set_icon_name(Some(icon));
        self.title.set_label(title);
        self.hint.set_label(hint);
        self.hint.set_visible(!hint.is_empty());
        self.root.set_visible(true);
    }
}

/// The icon, title and hint for an empty view of `location`, or of a search there that found nothing.
fn empty_text(location: &Location, searching: bool) -> (&'static str, &'static str, &'static str) {
    if searching {
        return (
            "system-search-symbolic",
            "No results",
            "Try other words, or search all of Home.",
        );
    }
    match location {
        Location::Trash => (
            "user-trash-symbolic",
            "The Trash is empty",
            "What you delete waits here until the Trash is emptied.",
        ),
        Location::Recents => (
            "document-open-recent-symbolic",
            "Nothing recent yet",
            "Files you open or save show up here.",
        ),
        Location::Past { .. } => ("folder-symbolic", "This folder was empty then", ""),
        Location::Folder(_) if location.read_only() => {
            ("folder-symbolic", "This folder is empty", "")
        }
        Location::Folder(_) => (
            "folder-symbolic",
            "This folder is empty",
            "Drag files here, or paste them with Ctrl+V.",
        ),
    }
}

/// The fixed widths of the list's columns; the name takes what is left.
const WIDTHS: [(&str, i32); 6] = [
    (SIZE, 90),
    (MODIFIED, 150),
    // Wide enough for "OpenDocument Text document" and the like.
    (KIND, 210),
    (WHERE, 240),
    (DELETED, 150),
    (FROM, 240),
];

fn width(id: &str) -> i32 {
    WIDTHS
        .iter()
        .find(|(column, _)| *column == id)
        .map_or(100, |(_, width)| *width)
}

/// Whether a column shows during a search, for those a search changes: Where comes in, and Kind makes room for it,
/// or the names would be cut to a letter or two.
fn in_search(id: &str) -> Option<bool> {
    match id {
        WHERE => Some(true),
        KIND => Some(false),
        _ => None,
    }
}

/// Shows the list's search columns (each item's folder in Where), or puts them back as a folder has them.
pub fn show_where(list: &gtk::ColumnView, show: bool) {
    let columns = list.columns();
    for column in (0..columns.n_items())
        .filter_map(|n| columns.item(n).and_downcast::<gtk::ColumnViewColumn>())
    {
        if let Some(shown) = column.id().as_deref().and_then(in_search) {
            column.set_visible(shown == show);
        }
    }
}

pub type OnMenu = Rc<dyn Fn(Option<u32>, &gtk::Widget, f64, f64)>;
/// Paths dropped, the folder they were dropped on, and the drop target (`edit` decides between copy and move).
pub type OnDrop = Rc<dyn Fn(Vec<PathBuf>, PathBuf, &gtk::DropTarget) -> bool>;
pub type DragFiles = Rc<dyn Fn(u32) -> Vec<gio::File>>;

pub struct Hooks {
    pub on_menu: OnMenu,
    pub on_drop: OnDrop,
    /// Whether files can be dropped at all: without it no folder lights up under them either.
    pub takes_drops: bool,
    pub drag_files: DragFiles,
    pub thumbnails: Thumbnails,
}

pub fn entry_of(object: &glib::Object) -> Option<Entry> {
    object
        .downcast_ref::<glib::BoxedAnyObject>()
        .map(|boxed| boxed.borrow::<Entry>().clone())
}

pub fn object(entry: Entry) -> glib::BoxedAnyObject {
    glib::BoxedAnyObject::new(entry)
}

/// Gives a dropped file list as paths.
fn paths(value: &glib::Value) -> Vec<PathBuf> {
    value
        .get::<gdk::FileList>()
        .map(|list| list.files().iter().filter_map(|file| file.path()).collect())
        .unwrap_or_default()
}

/// A drop target taking files into `folder` (asked for at drop time).
pub fn drop_target(
    hooks: &Rc<Hooks>,
    folder: impl Fn() -> Option<PathBuf> + 'static,
) -> gtk::DropTarget {
    let target = gtk::DropTarget::new(
        gdk::FileList::static_type(),
        gdk::DragAction::COPY | gdk::DragAction::MOVE,
    );
    let folder = Rc::new(folder);
    let accepts = folder.clone();
    target.connect_accept(move |_, _| accepts().is_some());
    let hooks = hooks.clone();
    target.connect_drop(move |target, value, _, _| {
        let Some(folder) = folder() else { return false };
        (hooks.on_drop)(paths(value), folder, target)
    });
    target
}

/// How faint a hidden item is when Show Hidden lists it.
const HIDDEN_OPACITY: f64 = 0.5;

/// Draws a hidden item faintly, as Finder and Nautilus do.
fn dim(widget: &gtk::Widget, entry: &Entry) {
    widget.set_opacity(if entry.hidden { HIDDEN_OPACITY } else { 1.0 });
}

/// The row (or grid cell) that holds `widget`, which the drop highlight and the faint look of hidden items belong to.
fn row_of(widget: &gtk::Widget) -> Option<gtk::Widget> {
    let mut at = Some(widget.clone());
    while let Some(widget) = at {
        if matches!(widget.css_name().as_str(), "row" | "child") {
            return Some(widget);
        }
        at = widget.parent();
    }
    None
}

/// Right click, drag and drop for the widget showing one item.
fn attach(widget: &gtk::Widget, list_item: &gtk::ListItem, hooks: &Rc<Hooks>) {
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let (item, menu_hooks) = (list_item.downgrade(), hooks.clone());
    click.connect_pressed(move |gesture, _, x, y| {
        let Some(item) = item.upgrade() else { return };
        gesture.set_state(gtk::EventSequenceState::Claimed);
        if let Some(widget) = gesture.widget() {
            (menu_hooks.on_menu)(Some(item.position()), &widget, x, y);
        }
    });
    widget.add_controller(click);

    let drag = gtk::DragSource::builder()
        .actions(gdk::DragAction::COPY | gdk::DragAction::MOVE)
        .build();
    let (item, drag_hooks) = (list_item.downgrade(), hooks.clone());
    drag.connect_prepare(move |_, _, _| {
        let item = item.upgrade()?;
        let files = (drag_hooks.drag_files)(item.position());
        (!files.is_empty())
            .then(|| gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()))
    });
    widget.add_controller(drag);

    if !hooks.takes_drops {
        return;
    }
    let item = list_item.downgrade();
    let target = drop_target(hooks, move || {
        let entry = item.upgrade()?.item().as_ref().and_then(entry_of)?;
        (entry.is_dir && entry.trashed.is_none()).then_some(entry.path)
    });
    // A folder that would take the drop lights up (`.drop-target`, which files.css draws).
    let weak = widget.downgrade();
    target.connect_current_drop_notify(move |target| {
        if let Some(row) = weak.upgrade().as_ref().and_then(row_of) {
            if target.current_drop().is_some() {
                row.add_css_class("drop-target");
            } else {
                row.remove_css_class("drop-target");
            }
        }
    });
    widget.add_controller(target);
}

/// Notes that the view is showing `list_item`, and drops the ones it no longer shows.
fn bound(list_item: &gtk::ListItem) {
    BOUND.with(|bound| {
        let mut bound = bound.borrow_mut();
        bound.retain(|weak| weak.upgrade().is_some_and(|item| item != *list_item));
        bound.push(list_item.downgrade());
    });
}

fn unbound(list_item: &gtk::ListItem) {
    BOUND.with(|bound| {
        bound
            .borrow_mut()
            .retain(|weak| weak.upgrade().is_some_and(|item| item != *list_item));
    });
}

/// The widget showing the item at `position` in the view being shown: the tile or the list's name cell.
fn showing(win: &Window, position: u32) -> Option<gtk::Widget> {
    let class = if is_list(win) { "name-cell" } else { "tile" };
    BOUND.with(|bound| {
        bound
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .filter(|item| item.position() == position)
            .filter_map(|item| item.child())
            .find(|child| child.has_css_class(class))
    })
}

pub fn grid(model: &gtk::MultiSelection, hooks: &Rc<Hooks>) -> gtk::GridView {
    let factory = gtk::SignalListItemFactory::new();
    let setup_hooks = hooks.clone();
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (holder_width, holder_height, tile_width) = tile_size(icon_size());
        let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        holder.set_halign(gtk::Align::Center);
        holder.set_size_request(holder_width, holder_height);
        // Two lines at most, as Finder wraps long names.
        let name = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(2)
            .justify(gtk::Justification::Center)
            .max_width_chars(16)
            .build();
        name.add_css_class("name");
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 8);
        tile.add_css_class("tile");
        tile.set_size_request(tile_width, -1);
        tile.append(&holder);
        tile.append(&name);
        attach(tile.upcast_ref(), list_item, &setup_hooks);
        list_item.set_child(Some(&tile));
    });
    let bind_hooks = hooks.clone();
    factory.connect_bind(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(entry), Some(tile)) = (
            list_item.item().as_ref().and_then(entry_of),
            list_item.child(),
        ) else {
            return;
        };
        let Some(holder) = tile.first_child().and_downcast::<gtk::Box>() else {
            return;
        };
        bound(list_item);
        clear(&holder);
        let (width, height, _) = tile_size(icon_size());
        holder.append(&icons::icon(&entry, width, height, &bind_hooks.thumbnails));
        if let Some(name) = holder.next_sibling().and_downcast::<gtk::Label>() {
            name.set_label(&entry.display_name());
            name.set_visible(true);
        }
        tile.set_tooltip_text(Some(&entry.name));
        dim(&tile, &entry);
    });
    // An item that scrolls away lets go of its icon, which tells the thumbnails nobody wants theirs any more.
    factory.connect_unbind(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        unbound(list_item);
        if let Some(holder) = list_item
            .child()
            .and_then(|tile| tile.first_child())
            .and_downcast::<gtk::Box>()
        {
            clear(&holder);
        }
        if let Some(row) = list_item.child().as_ref().and_then(row_of) {
            row.remove_css_class("drop-target");
        }
        if let Some(tile) = list_item.child() {
            end_edit(&tile);
        }
    });
    let grid = gtk::GridView::builder()
        .model(model)
        .factory(&factory)
        .min_columns(2)
        .max_columns(12)
        .enable_rubberband(true)
        .build();
    grid.add_css_class("icons");
    // Columns from the tiles' minimum width, so as many fit as the design shows.
    grid.set_hscroll_policy(gtk::ScrollablePolicy::Minimum);
    grid
}

/// Takes everything out of the box.
fn clear(holder: &gtk::Box) {
    while let Some(child) = holder.first_child() {
        holder.remove(&child);
    }
}

/// Puts the name back in place of an inline rename's field, if one was open on this tile or cell.
fn end_edit(item: &gtk::Widget) {
    let mut child = item.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if widget.has_css_class("rename") {
            if let Some(parent) = widget.parent().and_downcast::<gtk::Box>() {
                parent.remove(&widget);
            }
        } else if widget.is::<gtk::Label>() {
            widget.set_visible(true);
        }
    }
}

/// Renames the single selected item where it stands: its name becomes a field, the part before the extension
/// selected. Enter calls `commit` with what was typed, Escape or leaving the field gives up (`cancel`). Gives
/// `false` when the item is not on screen, and the caller asks some other way.
pub fn start_rename(
    win: &Window,
    name: &str,
    stem: i32,
    commit: impl Fn(String) + 'static,
    cancel: impl Fn() + 'static,
) -> bool {
    let selected = win.selection.selection();
    if selected.size() != 1 {
        return false;
    }
    let Some(item) = showing(win, selected.nth(0)) else {
        return false;
    };
    // The tile and the list's name cell are both a box with the name's label last.
    end_edit(&item);
    let (Some(parent), Some(label)) = (
        item.downcast_ref::<gtk::Box>(),
        item.last_child().and_downcast::<gtk::Label>(),
    ) else {
        return false;
    };
    let field = gtk::Entry::builder()
        .text(name)
        .hexpand(true)
        .max_width_chars(if is_list(win) { 40 } else { 16 })
        .build();
    field.add_css_class("rename");
    speak::name(&field, "New name");
    if !is_list(win) {
        EditableExt::set_alignment(&field, 0.5);
    }
    label.set_visible(false);
    parent.append(&field);
    field.grab_focus();
    field.select_region(0, stem);

    let done = Rc::new(Cell::new(false));
    let (commit, cancel) = (Rc::new(commit), Rc::new(cancel));
    let finish = {
        let (done, field) = (done.clone(), field.downgrade());
        let (commit, cancel) = (commit.clone(), cancel.clone());
        move |accepted: bool| {
            if done.replace(true) {
                return;
            }
            let Some(field) = field.upgrade() else { return };
            let text = field.text().to_string();
            // Gone from the tile before the owner reads the result, so a rebuilt list never sees it.
            if let Some(parent) = field.parent().and_downcast::<gtk::Box>() {
                if let Some(label) = field.prev_sibling() {
                    label.set_visible(true);
                }
                parent.remove(&field);
            }
            if accepted {
                commit(text);
            } else {
                cancel();
            }
        }
    };
    let accept = finish.clone();
    field.connect_activate(move |_| accept(true));
    let escape = finish.clone();
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            escape(false);
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    field.add_controller(keys);
    // Clicking away leaves the name as it was, as Esc does.
    let focus = gtk::EventControllerFocus::new();
    let leave = finish;
    focus.connect_leave(move |focus| {
        // Switching to another window takes the focus away too: the name stays in its field for when this one is back.
        let active = focus
            .widget()
            .and_then(|field| field.root())
            .and_downcast::<gtk::Window>()
            .is_none_or(|window| window.is_active());
        if active {
            leave(false);
        }
    });
    field.add_controller(focus);
    true
}

/// What a list column other than the name shows, and how.
struct Column {
    id: &'static str,
    title: &'static str,
    text: fn(&Entry) -> String,
    by: Option<Sort>,
    width: i32,
    /// Numbers line up on the right.
    end: bool,
}

/// One list column: a label per item, filled by `text`.
fn column(spec: &Column, hooks: &Rc<Hooks>) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let setup_hooks = hooks.clone();
    let end = spec.end;
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let label = gtk::Label::builder()
            .xalign(if end { 1.0 } else { 0.0 })
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        label.add_css_class("sub");
        if end {
            label.add_css_class("num");
        }
        attach(label.upcast_ref(), list_item, &setup_hooks);
        list_item.set_child(Some(&label));
    });
    let text = spec.text;
    factory.connect_bind(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        if let (Some(entry), Some(label)) = (
            list_item.item().as_ref().and_then(entry_of),
            list_item.child().and_downcast::<gtk::Label>(),
        ) {
            label.set_label(&text(&entry));
            dim(label.upcast_ref(), &entry);
        }
    });
    let column = gtk::ColumnViewColumn::new(Some(spec.title), Some(factory));
    column.set_id(Some(spec.id));
    column.set_fixed_width(spec.width);
    column.set_resizable(true);
    if let Some(by) = spec.by {
        column.set_sorter(Some(&sorter(by)));
    }
    column
}

/// When a trashed item was deleted, as the list shows it. Empty for anything not in Trash.
fn deleted_text(entry: &Entry) -> String {
    entry
        .trashed
        .as_ref()
        .map(|trashed| entry::date(deleted_at(&trashed.deleted)))
        .unwrap_or_default()
}

/// The folder a trashed item came from, with `~`.
fn from_text(entry: &Entry) -> String {
    entry
        .trashed
        .as_ref()
        .and_then(|trashed| trashed.original.parent())
        .map(entry::tilde)
        .unwrap_or_default()
}

/// A `.trashinfo` deletion time (local, `2026-10-17T18:30:00`) as a time.
fn deleted_at(deleted: &str) -> Option<std::time::SystemTime> {
    let when = glib::DateTime::from_iso8601(deleted, Some(&glib::TimeZone::local())).ok()?;
    let seconds = u64::try_from(when.to_unix()).ok()?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
}

/// Orders by a key of the Trash record, folders first as elsewhere.
fn trashed_sorter(key: fn(&autark_common::files::Trashed) -> String) -> gtk::CustomSorter {
    gtk::CustomSorter::new(move |a, b| {
        let (Some(a), Some(b)) = (
            a.downcast_ref::<glib::BoxedAnyObject>(),
            b.downcast_ref::<glib::BoxedAnyObject>(),
        ) else {
            return gtk::Ordering::Equal;
        };
        let (a, b) = (a.borrow::<Entry>(), b.borrow::<Entry>());
        let of = |entry: &Entry| entry.trashed.as_ref().map(key).unwrap_or_default();
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| of(&a).cmp(&of(&b)))
            .into()
    })
}

pub fn sorter(by: Sort) -> gtk::CustomSorter {
    gtk::CustomSorter::new(move |a, b| {
        let (Some(a), Some(b)) = (
            a.downcast_ref::<glib::BoxedAnyObject>(),
            b.downcast_ref::<glib::BoxedAnyObject>(),
        ) else {
            return gtk::Ordering::Equal;
        };
        let (a, b) = (a.borrow::<Entry>(), b.borrow::<Entry>());
        // Folders first, as in the icon view.
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| entry::compare(&a, &b, by))
            .into()
    })
}

pub fn list(model: &gtk::MultiSelection, hooks: &Rc<Hooks>) -> gtk::ColumnView {
    let factory = gtk::SignalListItemFactory::new();
    let setup_hooks = hooks.clone();
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let cell = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        cell.set_hexpand(true);
        cell.add_css_class("name-cell");
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        cell.append(&gtk::Box::new(gtk::Orientation::Horizontal, 0));
        cell.append(&label);
        attach(cell.upcast_ref(), list_item, &setup_hooks);
        list_item.set_child(Some(&cell));
    });
    factory.connect_bind(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(entry), Some(cell)) = (
            list_item.item().as_ref().and_then(entry_of),
            list_item.child(),
        ) else {
            return;
        };
        let Some(holder) = cell.first_child().and_downcast::<gtk::Box>() else {
            return;
        };
        bound(list_item);
        clear(&holder);
        holder.append(&icons::mini(&entry));
        if let Some(label) = holder.next_sibling().and_downcast::<gtk::Label>() {
            label.set_label(&entry.display_name());
            label.set_visible(true);
        }
        dim(&cell, &entry);
    });
    factory.connect_unbind(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        unbound(list_item);
        if let Some(cell) = list_item.child() {
            end_edit(&cell);
            if let Some(row) = row_of(&cell) {
                row.remove_css_class("drop-target");
            }
        }
    });
    let name = gtk::ColumnViewColumn::new(Some("NAME"), Some(factory));
    name.set_expand(true);
    name.set_resizable(true);
    name.set_id(Some(NAME));
    name.set_sorter(Some(&sorter(Sort::Name)));

    let view = gtk::ColumnView::builder()
        .model(model)
        .show_column_separators(false)
        .show_row_separators(false)
        .enable_rubberband(true)
        .build();
    view.add_css_class("rows");
    view.append_column(&name);
    let columns = [
        Column {
            id: SIZE,
            title: "SIZE",
            text: |entry| {
                if entry.is_dir {
                    "–".to_owned()
                } else {
                    entry::size(entry.size)
                }
            },
            by: Some(Sort::Size),
            width: width(SIZE),
            end: true,
        },
        Column {
            id: MODIFIED,
            title: "MODIFIED",
            text: |entry| entry::date(entry.modified),
            by: Some(Sort::Modified),
            width: width(MODIFIED),
            end: false,
        },
        Column {
            id: KIND,
            title: "KIND",
            text: Entry::kind,
            by: Some(Sort::Kind),
            width: width(KIND),
            end: false,
        },
        Column {
            id: WHERE,
            title: "WHERE",
            text: |entry| entry.path.parent().map(entry::tilde).unwrap_or_default(),
            by: None,
            width: width(WHERE),
            end: false,
        },
        Column {
            id: DELETED,
            title: "DELETED",
            text: deleted_text,
            by: None,
            width: width(DELETED),
            end: false,
        },
        Column {
            id: FROM,
            title: "FROM",
            text: from_text,
            by: None,
            width: width(FROM),
            end: false,
        },
    ];
    for spec in &columns {
        let col = column(spec, hooks);
        match spec.id {
            // Search's and Trash's own columns show when their place does.
            WHERE | DELETED | FROM => col.set_visible(false),
            _ => {}
        }
        match spec.id {
            DELETED => col.set_sorter(Some(&trashed_sorter(|trashed| trashed.deleted.clone()))),
            FROM => col.set_sorter(Some(&trashed_sorter(|trashed| {
                entry::tilde(trashed.original.parent().unwrap_or(&trashed.original))
            }))),
            _ => {}
        }
        view.append_column(&col);
    }
    // A number's title is as far right as the numbers under it.
    let headers = view.first_child();
    for (n, column) in view
        .columns()
        .iter::<gtk::ColumnViewColumn>()
        .flatten()
        .enumerate()
    {
        if column.id().as_deref() == Some(SIZE)
            && let Some(button) = headers.as_ref().and_then(|header| nth_child(header, n))
            && let Some(label) = first_label(&button)
        {
            label.set_xalign(1.0);
            label.set_hexpand(true);
        }
    }
    view.sort_by_column(Some(&name), gtk::SortType::Ascending);
    view
}

fn nth_child(widget: &gtk::Widget, n: usize) -> Option<gtk::Widget> {
    let mut child = widget.first_child();
    for _ in 0..n {
        child = child?.next_sibling();
    }
    child
}

/// The first label at or under `widget`.
fn first_label(widget: &gtk::Widget) -> Option<gtk::Label> {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        return Some(label.clone());
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        if let Some(label) = first_label(&next) {
            return Some(label);
        }
        child = next.next_sibling();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_view_says_what_it_is_and_what_to_do() {
        assert_eq!(empty_text(&Location::Trash, false).1, "The Trash is empty");
        assert_eq!(
            empty_text(&Location::Recents, false).1,
            "Nothing recent yet"
        );
        assert_eq!(empty_text(&Location::Trash, true).1, "No results");
        let writable = std::env::temp_dir();
        let (_, title, hint) = empty_text(&Location::Folder(writable), false);
        assert_eq!(title, "This folder is empty");
        assert!(hint.contains("paste"));
    }

    #[test]
    fn a_search_leaves_the_names_room() {
        // The list in a default window with the info pane open is about 736 px wide.
        let fixed: i32 = WIDTHS
            .iter()
            .filter(|(id, _)| in_search(id).unwrap_or(matches!(*id, SIZE | MODIFIED)))
            .map(|(_, width)| width)
            .sum();
        assert!(736 - fixed >= 240, "names get {} px", 736 - fixed);
    }

    #[test]
    fn zoom_steps_stay_within_the_sizes() {
        assert_eq!(zoomed(64, true), 80);
        assert_eq!(zoomed(64, false), 48);
        assert_eq!(zoomed(48, false), 48);
        assert_eq!(zoomed(128, true), 128);
        // A saved size between two steps goes to the next one in the direction asked.
        assert_eq!(zoomed(70, true), 80);
        assert_eq!(zoomed(70, false), 64);
    }

    #[test]
    fn the_default_size_keeps_the_tile_it_always_had() {
        assert_eq!(tile_size(64), (72, 58, 116));
        let (w, h, tile) = tile_size(128);
        assert!(w > 72 && h > 58 && tile > 116);
    }

    #[test]
    fn typing_finds_the_first_name_starting_with_it() {
        let names = ["Apple", "avocado", "Banana", "band.txt"];
        assert_eq!(find_by_prefix(names.into_iter(), "a"), Some(0));
        assert_eq!(find_by_prefix(names.into_iter(), "av"), Some(1));
        assert_eq!(find_by_prefix(names.into_iter(), "BAN"), Some(2));
        assert_eq!(find_by_prefix(names.into_iter(), "band"), Some(3));
        assert_eq!(find_by_prefix(names.into_iter(), "z"), None);
    }

    #[test]
    fn what_is_typed_starts_again_after_a_pause() {
        let mut typed = Typed::default();
        let start = Instant::now();
        assert_eq!(typed.push('b', start), "b");
        assert_eq!(typed.push('a', start + Duration::from_millis(400)), "ba");
        assert_eq!(typed.push('n', start + Duration::from_millis(1300)), "ban");
        assert_eq!(typed.push('x', start + Duration::from_millis(3000)), "x");
    }

    #[test]
    fn trashinfo_times_parse_and_junk_does_not() {
        assert!(deleted_at("2026-10-17T18:30:00").is_some());
        assert!(deleted_at("yesterday").is_none());
        assert!(deleted_at("").is_none());
    }
}
