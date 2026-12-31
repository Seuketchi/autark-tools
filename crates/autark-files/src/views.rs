//! The icon and list views over one shared, sorted selection model. Each item takes a right
//! click for its menu, can be dragged out, and a folder takes drops. Also the switch between
//! the two views.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::theme::Palette;
use autark_common::{kit, motion, theme};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::entry::{self, Entry, Sort};
use crate::icons::{self, Art};
use crate::menus::{self, Ctx, Section};
use crate::nav::Location;
use crate::thumbnails::Thumbnails;
use crate::window::{Window, mark as sign};
use crate::{gallery, page, speak};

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
/// Where the status bar's slider has its knob at each of `ZOOMS`, in hundredths: the default is in the middle, as the
/// design draws it.
const KNOB: [f64; 5] = [0.0, 54.0, 69.0, 85.0, 100.0];
/// The design's signs, on 24 units (`kit::stroke`): the gallery, a small and a large square, a clock, a search, the
/// Trash and a warning.
const GALLERY: &str = "M5 4L19 4A1.5 1.5 0 0 1 20.5 5.5L20.5 13A1.5 1.5 0 0 1 19 14.5L5 14.5A1.5 1.5 0 0 1 3.5 13L3.5 5.5A1.5 1.5 0 0 1 5 4ZM4.5 18.5L7.5 18.5M10.5 18.5L13.5 18.5M16.5 18.5L19.5 18.5";
const SMALL_TILES: &str = "M9 7.5L15 7.5A1.5 1.5 0 0 1 16.5 9L16.5 15A1.5 1.5 0 0 1 15 16.5L9 16.5A1.5 1.5 0 0 1 7.5 15L7.5 9A1.5 1.5 0 0 1 9 7.5Z";
const LARGE_TILES: &str =
    "M6 4L18 4A2 2 0 0 1 20 6L20 18A2 2 0 0 1 18 20L6 20A2 2 0 0 1 4 18L4 6A2 2 0 0 1 6 4Z";
const CLOCK: &str = "M3.5 12A8.5 8.5 0 0 1 20.5 12A8.5 8.5 0 0 1 3.5 12ZM12 7L12 12L15.5 14";
const SEARCH: &str = "M4 10.5A6.5 6.5 0 0 1 17 10.5A6.5 6.5 0 0 1 4 10.5ZM15.5 15.5L20.5 20.5";
const BIN: &str = "M4.5 6.5L19.5 6.5M9 6.5L9 4L15 4L15 6.5M6.5 6.5L7.5 20L16.5 20L17.5 6.5";
const WARNING: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";
/// How long a pause ends what was typed to find an item.
const TYPING: Duration = Duration::from_millis(1000);

thread_local! {
    /// The icon size the tiles are drawn at: the saved one, shared by every window as `state` is.
    static ICON_SIZE: Cell<u32> = const { Cell::new(64) };
    /// The items the views are showing, so the one being renamed can be found.
    static BOUND: RefCell<Vec<glib::WeakRef<gtk::ListItem>>> = const { RefCell::new(Vec::new()) };
    /// The views there are, what each was made with and what to show bold in its names (`mark`).
    static MADE: RefCell<Vec<Made>> = const { RefCell::new(Vec::new()) };
    /// Tiles that are in no view (`tile`), and what each shows.
    static LOOSE: RefCell<Vec<(glib::WeakRef<gtk::Widget>, PathBuf)>> = const { RefCell::new(Vec::new()) };
}

struct Made {
    view: glib::WeakRef<gtk::Widget>,
    hooks: std::rc::Weak<Hooks>,
    marked: Rc<RefCell<String>>,
}

/// Notes a view; what it shows bold is asked of the string given back.
fn made(view: &impl IsA<gtk::Widget>, hooks: &Rc<Hooks>, marked: Rc<RefCell<String>>) {
    MADE.with(|made| {
        let mut made = made.borrow_mut();
        made.retain(|made| made.view.upgrade().is_some());
        made.push(Made {
            view: view.upcast_ref().downgrade(),
            hooks: Rc::downgrade(hooks),
            marked,
        });
    });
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

/// What a tile holds at an icon size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Tile {
    /// The box a file's drawing or picture goes in, with the room under it for its shadow.
    art: (i32, i32),
    /// The box a folder's goes in.
    folder: (i32, i32),
    /// How tall what holds the icon is, and how wide the tile is inside its padding.
    holder: i32,
    width: i32,
}

/// The design's tile at the default 64: files fit 132 × 94 and folders are 88 wide, in a tile 148 wide.
fn tile_size(size: u32) -> Tile {
    let size = size as i32;
    let at = |design: i32| design * size / 64;
    let folder = at(88);
    Tile {
        art: (at(132), at(94) + 3),
        folder: (folder, folder * 3 / 4 + 3),
        holder: at(94) + 7,
        width: at(132) + 8,
    }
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
    // Gallery stands with the two (F-14 fills it); the menus and the toolbar choose the view by these.
    win.views.add_named(&gallery::widget(win), Some("gallery"));
    let me = win.me.clone();
    win.views.connect_visible_child_name_notify(move |_| {
        if let Some(this) = me.upgrade() {
            follow_view(&this);
        }
    });
    install_slider(win);
    install_empty(win);
    follow_view(win);
    // Where the window is says whether there are icons to size.
    crate::page::on_shown(win, follow_view);
    win.add_action("view-grid", |this| this.grid_button.set_active(true));
    win.add_action("view-list", |this| this.list_button.set_active(true));
    win.add_action("zoom-in", |this| zoom(this, true));
    win.add_action("zoom-out", |this| zoom(this, false));
    install_sort(win);
    typing(win, &win.views);
}

/// Sets the icon size one step up or down and draws the tiles again at it.
fn zoom(win: &Window, up: bool) {
    resize(win, zoomed(icon_size(), up));
}

fn resize(win: &Window, size: u32) {
    if let Some(slider) = slider(win) {
        slider.set_value(knob(size));
    }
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

/// Where the slider's knob is at `size`.
fn knob(size: u32) -> f64 {
    let at = ZOOMS.iter().position(|&zoom| zoom >= size);
    KNOB[at.unwrap_or(KNOB.len() - 1)]
}

/// The size the slider asks for: the next one for a key, the nearest to where it was dragged or clicked.
fn asked(how: gtk::ScrollType, size: u32, value: f64) -> u32 {
    use gtk::ScrollType as By;
    match how {
        By::StepForward | By::StepRight | By::StepUp => zoomed(size, true),
        By::PageForward | By::PageRight | By::PageUp => zoomed(size, true),
        By::StepBackward | By::StepLeft | By::StepDown => zoomed(size, false),
        By::PageBackward | By::PageLeft | By::PageDown => zoomed(size, false),
        By::Start => ZOOMS[0],
        By::End => ZOOMS[ZOOMS.len() - 1],
        _ => ZOOMS
            .iter()
            .zip(KNOB)
            .min_by(|a, b| (a.1 - value).abs().total_cmp(&(b.1 - value).abs()))
            .map_or(size, |(&zoom, _)| zoom),
    }
}

/// The status bar's icon size: a small square, the slider, a large square. `install` connects it.
pub fn size_slider() -> gtk::Box {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    scale.set_draw_value(false);
    scale.set_size_request(96, -1);
    scale.set_valign(gtk::Align::Center);
    speak::name(&scale, "Icon size");
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("icon-size");
    bar.append(&sign(SMALL_TILES, 14));
    bar.append(&scale);
    bar.append(&sign(LARGE_TILES, 14));
    bar
}

/// The window's slider, at the end of its status bar.
fn slider(win: &Window) -> Option<gtk::Scale> {
    let bar = win.status.ancestor(gtk::CenterBox::static_type());
    let size = bar.and_downcast::<gtk::CenterBox>()?.end_widget()?;
    size.first_child()?.next_sibling().and_downcast()
}

fn install_slider(win: &Rc<Window>) {
    let Some(slider) = slider(win) else { return };
    slider.set_value(knob(icon_size()));
    let me = win.me.clone();
    slider.connect_change_value(move |_, how, value| {
        if let Some(this) = me.upgrade() {
            resize(&this, asked(how, icon_size(), value));
        }
        glib::Propagation::Stop
    });
}

/// The switch and the slider say what is shown.
fn follow_view(win: &Window) {
    let shown = win.views.visible_child_name();
    if let Some(slider) = slider(win).and_then(|slider| slider.parent()) {
        // Only icons have a size to choose, and a page of a drive or of Tidy Home has none; a window that picks has
        // no status bar of this kind.
        let icons = shown.as_deref() == Some("grid")
            && !matches!(*win.location.borrow(), Location::Volume(_) | Location::Tidy);
        slider.set_visible(icons && !win.mode.picks());
    }
    if shown.as_deref() == Some("gallery")
        && let Some(button) = win
            .grid_button
            .parent()
            .and_then(|switch| switch.last_child())
            .and_downcast::<gtk::ToggleButton>()
    {
        button.set_active(true);
    }
}

/// The words of an empty view are on top of it: what lands on them goes to the folder under them.
fn install_empty(win: &Rc<Window>) {
    let Some(hooks) = hooks_of(win.grid.upcast_ref()) else {
        return;
    };
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let menu_hooks = hooks.clone();
    click.connect_pressed(move |gesture, _, x, y| {
        if let Some(widget) = gesture.widget() {
            (menu_hooks.on_menu)(None, &widget, x, y);
        }
    });
    win.empty.root.add_controller(click);
    if hooks.takes_drops {
        let me = win.me.clone();
        win.empty.root.add_controller(drop_target(&hooks, move || {
            me.upgrade().and_then(|this| this.folder())
        }));
    }
}

fn hooks_of(view: &gtk::Widget) -> Option<Rc<Hooks>> {
    MADE.with(|made| {
        made.borrow()
            .iter()
            .find(|made| made.view.upgrade().as_ref() == Some(view))
            .and_then(|made| made.hooks.upgrade())
    })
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

/// Typing a name in `widget` selects the first item that starts with it: the views, or a page's body in their place.
/// No timer: a pause is noticed by the next key.
pub fn typing(win: &Window, widget: &impl IsA<gtk::Widget>) {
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
            } else if this.grid.is_mapped() {
                // Not while a page's body stands in its place: the keyboard is on that.
                this.grid.scroll_to(at, flags, None);
            }
        }
        glib::Propagation::Stop
    });
    widget.add_controller(key);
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

/// The Icons / List / Gallery switch in the toolbar: the box and the buttons of the first two. Gallery's stays greyed out
/// until there is a `win.view-gallery`.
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
    let gallery = gtk::ToggleButton::builder()
        .child(&sign(GALLERY, 16))
        .tooltip_text("Gallery (Ctrl+3)")
        .group(&grid_button)
        .action_name("win.view-gallery")
        .build();
    speak::name(&gallery, "Gallery");
    switch.append(&gallery);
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
    let scroller = |host: page::Host| {
        gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .child(&host)
            .build()
    };
    let views = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(motion::millis(motion::FAST))
        .build();
    views.add_css_class("views");
    views.add_named(&scroller(page::Host::new(grid)), Some("grid"));
    views.add_named(&scroller(page::Host::new(list)), Some("list"));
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

/// What the views show when there is nothing to list: a picture, what that means and what can be done. Also the
/// shapes of what is coming while a folder is read.
pub struct Empty {
    pub root: gtk::Box,
    art: gtk::Box,
    title: gtk::Label,
    hint: gtk::Label,
    button: gtk::Button,
}

/// The picture of an empty view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Picture {
    Folder,
    Inbox,
    Recent,
    Search,
    Trash,
}

impl Empty {
    pub fn new() -> Self {
        let art = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let title = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        title.add_css_class("empty-title");
        let hint = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        hint.add_css_class("empty-hint");
        let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
        words.append(&title);
        words.append(&hint);
        let button = gtk::Button::with_label("New Folder");
        button.add_css_class("empty-action");
        button.set_halign(gtk::Align::Center);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .visible(false)
            .build();
        root.add_css_class("empty-state");
        root.append(&art);
        root.append(&words);
        root.append(&button);
        Self {
            root,
            art,
            title,
            hint,
            button,
        }
    }

    /// Says something else than `show` chose, when more is known about why nothing is listed.
    pub fn retitle(&self, title: &str) {
        self.title.set_label(title);
    }

    /// A window that picks can't make folders or take files: neither the hint to nor the button.
    pub fn picking(&self) {
        self.hint.set_visible(false);
        self.button.set_visible(false);
    }

    /// Shows what an empty `location` means, or nothing when `count` rows are listed.
    pub fn show(&self, location: &Location, searching: bool, count: u32) {
        if count > 0 {
            self.root.set_visible(false);
            return;
        }
        let (picture, title, hint) = empty_text(location, searching);
        let art = match picture {
            Picture::Folder => icons::folder(132, &[]).upcast(),
            Picture::Inbox => {
                let tile = kit::tile(64, |palette| &palette.sys_orange, crate::inbox::SIGN);
                tile.set_halign(gtk::Align::Center);
                tile.upcast()
            }
            Picture::Recent => medallion(CLOCK),
            Picture::Search => medallion(SEARCH),
            Picture::Trash => medallion(BIN),
        };
        let writable =
            !searching && matches!(location, Location::Folder(_)) && !location.read_only();
        self.say(
            &art,
            title,
            hint,
            writable.then_some(("New Folder", "win.new-folder")),
        );
    }

    /// A folder that could not be opened, and why, as the system puts it.
    pub fn fail(&self, name: &str, why: &str) {
        let art = gtk::Overlay::builder()
            .child(&icons::folder(132, &[]))
            .halign(gtk::Align::Center)
            .build();
        art.add_overlay(&warning());
        self.say(
            art.upcast_ref(),
            &format!("Can’t open “{name}”"),
            why,
            Some(("Try again", "win.reload")),
        );
    }

    fn say(&self, art: &gtk::Widget, title: &str, hint: &str, action: Option<(&str, &str)>) {
        self.place(art, gtk::Align::Center);
        self.title.set_label(title);
        self.title.set_visible(true);
        self.hint.set_label(hint);
        self.hint.set_visible(!hint.is_empty());
        self.button.set_visible(action.is_some());
        if let Some((label, action)) = action {
            self.button.set_label(label);
            self.button.set_action_name(Some(action));
        }
        self.root.set_visible(true);
    }

    /// The shapes of what is coming, where it will be.
    pub fn loading(&self) {
        let shapes = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .can_focus(false)
            .homogeneous(true)
            .column_spacing(6)
            .row_spacing(4)
            .max_children_per_line(6)
            .halign(gtk::Align::Start)
            .build();
        shapes.add_css_class("skeletons");
        for at in 0..12 {
            shapes.append(&skeleton(at));
        }
        self.place(shapes.upcast_ref(), gtk::Align::Fill);
        self.title.set_visible(false);
        self.hint.set_visible(false);
        self.button.set_visible(false);
        self.root.set_visible(true);
    }

    fn place(&self, art: &gtk::Widget, align: gtk::Align) {
        while let Some(child) = self.art.first_child() {
            self.art.remove(&child);
        }
        self.art.append(art);
        self.root.set_halign(align);
        self.root.set_valign(align);
        // A message stands a little above the middle; the shapes start where the tiles will.
        self.root
            .set_margin_bottom(if align == gtk::Align::Center { 48 } else { 0 });
    }
}

/// A sign in a round of the control colour, 72 across.
fn medallion(glyph: &'static str) -> gtk::Widget {
    drawn(72, 72, move |cr, palette| {
        kit::disc(cr, 36.0, 36.0, 36.0, &palette.control);
        cr.translate(26.0, 26.0);
        theme::set_source(cr, &palette.text2, 1.0);
        kit::stroke(cr, glyph, 20.0);
    })
}

/// The warning on a folder that would not open.
fn warning() -> gtk::Widget {
    let mark = drawn(36, 36, |cr, palette| {
        kit::disc(cr, 18.0, 18.0, 18.0, &palette.surface);
        cr.translate(8.0, 8.0);
        theme::set_source(cr, &palette.warning, 1.0);
        kit::stroke(cr, WARNING, 20.0);
    });
    mark.set_halign(gtk::Align::Start);
    mark.set_valign(gtk::Align::Start);
    mark.set_margin_start(48);
    mark.set_margin_top(54);
    mark
}

/// One tile that is on its way, fainter along its row.
fn skeleton(at: usize) -> gtk::Widget {
    const FAINT: [f64; 6] = [1.0, 0.85, 0.7, 0.55, 0.4, 0.28];
    let shape = drawn(148, 156, move |cr, palette| {
        let (width, height) = [(76.0, 96.0), (120.0, 80.0)][at % 2];
        let name = [84.0, 64.0, 96.0][at % 3];
        theme::set_source(cr, &palette.control, 1.0);
        rounded(
            cr,
            (148.0 - width) / 2.0,
            106.0 - height,
            width,
            height,
            6.0,
        );
        rounded(cr, (148.0 - name) / 2.0, 116.0, name, 8.0, 4.0);
    });
    shape.set_opacity(FAINT[at % FAINT.len()]);
    shape
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    use std::f64::consts::FRAC_PI_2;
    cr.new_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(
        x + radius,
        y + height - radius,
        radius,
        FRAC_PI_2,
        2.0 * FRAC_PI_2,
    );
    cr.arc(
        x + radius,
        y + radius,
        radius,
        2.0 * FRAC_PI_2,
        3.0 * FRAC_PI_2,
    );
    cr.close_path();
    let _ = cr.fill();
}

/// A picture in the theme's colours, redrawn when they change. It says nothing the words beside it do not.
fn drawn(
    width: i32,
    height: i32,
    draw: impl Fn(&gtk::cairo::Context, &Palette) + 'static,
) -> gtk::Widget {
    let area = gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .halign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area.set_draw_func(move |_, cr, _, _| draw(cr, &theme::look().palette));
    area.upcast()
}

/// The picture, title and hint for an empty view of `location`, or of a search there that found nothing.
fn empty_text(location: &Location, searching: bool) -> (Picture, &'static str, &'static str) {
    if searching {
        return (
            Picture::Search,
            "No results",
            "Try other words, or search all of Home.",
        );
    }
    match location {
        Location::Trash => (
            Picture::Trash,
            "The Trash is empty",
            "What you delete waits here until the Trash is emptied.",
        ),
        Location::Recents => (
            Picture::Recent,
            "Nothing recent yet",
            "Files you open or save show up here.",
        ),
        Location::Past { .. } => (Picture::Folder, "This folder was empty then", ""),
        // Covered by their pages.
        Location::Tidy | Location::Volume(_) => (Picture::Folder, "", ""),
        Location::Folder(_) if location.read_only() => {
            (Picture::Folder, "This folder is empty", "")
        }
        Location::Folder(folder) => (
            if crate::inbox::folder().as_ref() == Some(folder) {
                Picture::Inbox
            } else {
                Picture::Folder
            },
            "This folder is empty",
            "Drag files here, or paste them with Ctrl+V.",
        ),
    }
}

/// The fixed widths of the list's columns; the name takes what is left.
const WIDTHS: [(&str, i32); 6] = [
    (SIZE, 96),
    (MODIFIED, 148),
    (KIND, 140),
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
const HIDDEN_OPACITY: f64 = 0.45;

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

/// What a drag carries: the item under the pointer, and the files that go with it.
type Carried = (Entry, Vec<PathBuf>);

/// Right click, drag and drop for the widget showing one item; `at` says where that item is in the selection.
fn attach(
    widget: &gtk::Widget,
    at: impl Fn() -> Option<(u32, Entry)> + 'static,
    hooks: &Rc<Hooks>,
) {
    let at = Rc::new(at);
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let (item, menu_hooks) = (at.clone(), hooks.clone());
    click.connect_pressed(move |gesture, _, x, y| {
        let Some((position, _)) = item() else { return };
        gesture.set_state(gtk::EventSequenceState::Claimed);
        if let Some(widget) = gesture.widget() {
            (menu_hooks.on_menu)(Some(position), &widget, x, y);
        }
    });
    widget.add_controller(click);

    let drag = gtk::DragSource::builder()
        .actions(gdk::DragAction::COPY | gdk::DragAction::MOVE)
        .build();
    // The item under the pointer and the files that go with it, for the picture of them.
    let held: Rc<RefCell<Option<Carried>>> = Rc::default();
    let (item, drag_hooks, taken) = (at.clone(), hooks.clone(), held.clone());
    drag.connect_prepare(move |_, _, _| {
        let (position, entry) = item()?;
        let files = (drag_hooks.drag_files)(position);
        taken.replace(Some((
            entry,
            files.iter().filter_map(FileExt::path).collect(),
        )));
        (!files.is_empty())
            .then(|| gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()))
    });
    let thumbnails = hooks.thumbnails.clone();
    drag.connect_drag_begin(move |_, drag| {
        let Some((entry, files)) = held.borrow().clone() else {
            return;
        };
        let other = files
            .iter()
            .find(|path| **path != entry.path)
            .and_then(|path| Entry::read(path));
        let picture = dragged(&entry, other.as_ref(), files.len(), &thumbnails);
        if let Some(icon) = gtk::DragIcon::for_drag(drag).downcast_ref::<gtk::DragIcon>() {
            icon.set_child(Some(&picture));
        }
        drag.set_hotspot(20, 8);
    });
    widget.add_controller(drag);

    if !hooks.takes_drops {
        return;
    }
    let target = drop_target(hooks, move || {
        let (_, entry) = at()?;
        (entry.is_dir && entry.trashed.is_none()).then_some(entry.path)
    });
    // A folder that would take the drop lights up (`.drop-target`, which the sheet draws).
    let weak = widget.downgrade();
    target.connect_current_drop_notify(move |target| {
        if let Some(widget) = weak.upgrade() {
            // In a view it is the row or the cell that lights up; a loose tile has neither.
            let lit = row_of(&widget).unwrap_or(widget);
            if target.current_drop().is_some() {
                lit.add_css_class("drop-target");
            } else {
                lit.remove_css_class("drop-target");
            }
        }
    });
    widget.add_controller(target);
}

/// What the pointer carries: the item taken hold of, one more behind it, and how many there are.
fn dragged(
    entry: &Entry,
    other: Option<&Entry>,
    count: usize,
    thumbnails: &Thumbnails,
) -> gtk::Widget {
    let held = gtk::Fixed::new();
    held.set_size_request(170, 130);
    if let Some(other) = other {
        held.put(&icons::icon(other, 120, 83, thumbnails), 0.0, 20.0);
    }
    held.put(&icons::icon(entry, 120, 83, thumbnails), 30.0, 34.0);
    if count > 1 {
        let how_many = gtk::Label::new(Some(&entry::count(count)));
        let palette = &theme::look().palette;
        let ink = pango::AttrList::new();
        if let Ok(colour) = gdk::RGBA::parse(theme::now(&palette.on_accent)) {
            let channel = |part: f32| (part * f32::from(u16::MAX)) as u16;
            ink.insert(pango::AttrColor::new_foreground(
                channel(colour.red()),
                channel(colour.green()),
                channel(colour.blue()),
            ));
        }
        ink.insert(pango::AttrInt::new_weight(pango::Weight::Semibold));
        how_many.set_attributes(Some(&ink));
        let badge = gtk::Overlay::builder()
            .child(&drawn(24, 24, |cr, palette| {
                kit::disc(cr, 12.0, 12.0, 12.0, &palette.accent);
            }))
            .build();
        badge.add_overlay(&how_many);
        held.put(&badge, 138.0, 22.0);
    }
    held.upcast()
}

/// Where the item a view's `list_item` shows is.
fn at_item(list_item: &gtk::ListItem) -> impl Fn() -> Option<(u32, Entry)> + 'static {
    let item = list_item.downgrade();
    move || {
        let item = item.upgrade()?;
        let entry = item.item().as_ref().and_then(entry_of)?;
        Some((item.position(), entry))
    }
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

/// The widget showing the item at `position`: its tile in a page's body, or in the view being shown the tile or the
/// list's name cell.
fn showing(win: &Window, position: u32) -> Option<gtk::Widget> {
    let loose = win.selection.item(position).as_ref().and_then(entry_of);
    let loose = loose.and_then(|entry| {
        LOOSE.with(|loose| {
            loose.borrow().iter().find_map(|(tile, path)| {
                tile.upgrade().filter(|tile| {
                    *path == entry.path && tile.is_mapped() && tile.is_ancestor(&win.window)
                })
            })
        })
    });
    if loose.is_some() {
        return loose;
    }
    let class = if is_list(win) { "name-cell" } else { "tile" };
    BOUND.with(|bound| {
        bound
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .filter(|item| item.position() == position)
            .filter_map(|item| item.child())
            .find(|child| {
                child.has_css_class(class) && child.is_mapped() && child.is_ancestor(&win.window)
            })
    })
}

/// Where the picture of the item at `position` is, in `win.sheet`, when it is on screen.
pub fn bounds(win: &Window, position: u32) -> Option<gtk::graphene::Rect> {
    let item = showing(win, position)?;
    item.first_child()?.compute_bounds(&win.sheet)
}

/// Where `text` is in `name`, whatever the case, in bytes.
fn matched(name: &str, text: &str) -> Option<(u32, u32)> {
    let text: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    if text.is_empty() {
        return None;
    }
    name.char_indices().find_map(|(start, _)| {
        let mut wanted = text.iter();
        let mut end = start;
        for c in name[start..].chars() {
            if wanted.as_slice().is_empty() {
                break;
            }
            if !c.to_lowercase().all(|c| wanted.next() == Some(&c)) {
                return None;
            }
            end += c.len_utf8();
        }
        wanted
            .as_slice()
            .is_empty()
            .then(|| Some((u32::try_from(start).ok()?, u32::try_from(end).ok()?)))?
    })
}

/// Where each word of `text` is first said in `name`, in bytes.
fn marks(name: &str, text: &str) -> Vec<(u32, u32)> {
    text.split_whitespace()
        .filter_map(|word| matched(name, word))
        .collect()
}

/// Bolds `text` where `name`'s label says it.
fn embolden(name: &gtk::Label, text: &str) {
    let attributes = pango::AttrList::new();
    for (start, end) in marks(&name.label(), text) {
        let mut bold = pango::AttrInt::new_weight(pango::Weight::Bold);
        bold.set_start_index(start);
        bold.set_end_index(end);
        attributes.insert(bold);
    }
    name.set_attributes(Some(&attributes));
}

/// Bolds `text` in the names both views show, now and as they scroll; with `""`, nothing.
pub fn mark(win: &Window, text: &str) {
    let views: [&gtk::Widget; 2] = [win.grid.upcast_ref(), win.list.upcast_ref()];
    MADE.with(|made| {
        for made in made.borrow().iter() {
            if made
                .view
                .upgrade()
                .is_some_and(|view| views.contains(&&view))
            {
                text.clone_into(&mut made.marked.borrow_mut());
            }
        }
    });
    let shown: Vec<gtk::ListItem> = BOUND.with(|bound| {
        bound
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
            .collect()
    });
    for item in shown {
        if let Some(child) = item.child()
            && views.iter().any(|view| child.is_ancestor(*view))
            && let Some(name) = child.last_child().and_downcast::<gtk::Label>()
        {
            embolden(&name, text);
        }
    }
}

/// The tile's room: its padding, the icon, then two lines of the name whether or not it takes both, so that the
/// rows stand as far apart as the columns (154).
fn size_tile(tile: &impl IsA<gtk::Widget>, size: &Tile) {
    tile.set_size_request(size.width, size.holder + 49);
}

/// A tile as the icon view draws one: the icon's holder, then the name.
fn new_tile() -> gtk::Box {
    let size = tile_size(icon_size());
    let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    holder.set_halign(gtk::Align::Center);
    // What is in it takes all of it, to stand in its middle; the tile doesn't grow for that.
    holder.set_hexpand(false);
    holder.set_size_request(size.art.0, size.holder);
    // Two lines at most, as Finder wraps long names.
    let name = gtk::Label::builder()
        .ellipsize(pango::EllipsizeMode::Middle)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .lines(2)
        .justify(gtk::Justification::Center)
        .halign(gtk::Align::Center)
        .max_width_chars(18)
        .build();
    name.add_css_class("name");
    // Room for two lines is always kept: a name of one stands at its top, close under the icon.
    name.set_valign(gtk::Align::Start);
    let tile = gtk::Box::new(gtk::Orientation::Vertical, 5);
    tile.add_css_class("tile");
    size_tile(&tile, &size);
    tile.append(&holder);
    tile.append(&name);
    tile
}

/// Puts `entry`'s icon and name in a tile.
fn fill_tile(tile: &gtk::Widget, entry: &Entry, thumbnails: &Thumbnails) {
    let Some(holder) = tile.first_child().and_downcast::<gtk::Box>() else {
        return;
    };
    clear(&holder);
    let size = tile_size(icon_size());
    let (width, height) = if entry.is_dir { size.folder } else { size.art };
    let icon = icons::icon(entry, width, height, thumbnails);
    icon.set_hexpand(true);
    // Folders and pictures stand on one line.
    icon.set_valign(gtk::Align::End);
    holder.append(&icon);
    if let Some(name) = holder.next_sibling().and_downcast::<gtk::Label>() {
        name.set_label(&entry.display_name());
        name.set_visible(true);
    }
    tile.set_tooltip_text(Some(&entry.name));
    dim(tile, entry);
}

/// The class of what [`picks`] made stand for a file.
pub const PICKS: &str = "picks-file";

/// A tile by itself, for a page's body (the grouped Recents): it looks and behaves as the icon view's, and what is
/// picked in it is the window's selection. The item has to be in that selection.
pub fn tile(win: &Window, entry: &Entry) -> gtk::Widget {
    let tile = new_tile();
    tile.add_css_class("loose");
    tile.set_halign(gtk::Align::Start);
    tile.set_valign(gtk::Align::Start);
    if let Some(hooks) = hooks_of(win.grid.upcast_ref()) {
        fill_tile(tile.upcast_ref(), entry, &hooks.thumbnails);
    }
    picks(win, &tile, entry);
    tile.upcast()
}

/// Makes `widget` stand for `entry` in a page's body, as a tile does: a click, Ctrl+click, Space, Enter, its menu
/// and dragging it act on that file, and it has the class `selected` while the file is picked. The item has to be in
/// the window's selection. `widget` holds the picture first and the name's label last, which a rename hides.
pub fn picks(win: &Window, widget: &gtk::Box, entry: &Entry) {
    let tile = widget.clone();
    tile.set_focusable(true);
    tile.add_css_class(PICKS);
    speak::name(&tile, &entry.display_name());
    let hooks = hooks_of(win.grid.upcast_ref());

    let at = {
        let (selection, path) = (win.selection.clone(), entry.path.clone());
        move || {
            (0..selection.n_items()).find_map(|position| {
                let entry = selection.item(position).as_ref().and_then(entry_of)?;
                (entry.path == path).then_some((position, entry))
            })
        }
    };
    let click = gtk::GestureClick::new();
    let (item, selection, grid) = (at.clone(), win.selection.clone(), win.grid.downgrade());
    click.connect_pressed(move |gesture, presses, _, _| {
        let Some((position, _)) = item() else { return };
        if let Some(widget) = gesture.widget() {
            widget.grab_focus();
        }
        if gesture
            .current_event_state()
            .contains(gdk::ModifierType::CONTROL_MASK)
        {
            if selection.is_selected(position) {
                selection.unselect_item(position);
            } else {
                selection.select_item(position, false);
            }
        } else {
            selection.select_item(position, true);
            if presses == 2
                && let Some(grid) = grid.upgrade()
            {
                grid.emit_by_name::<()>("activate", &[&position]);
            }
        }
    });
    tile.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    let (item, selection, grid) = (at.clone(), win.selection.clone(), win.grid.downgrade());
    keys.connect_key_pressed(move |keys, key, _, _| {
        let Some((position, _)) = item() else {
            return glib::Propagation::Proceed;
        };
        match key {
            // In a page's body, which the views' own Space doesn't reach.
            gdk::Key::space => {
                selection.select_item(position, true);
                if let Some(tile) = keys.widget() {
                    let _ = tile.activate_action("win.quick-look", None);
                }
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                selection.select_item(position, true);
                if let Some(grid) = grid.upgrade() {
                    grid.emit_by_name::<()>("activate", &[&position]);
                }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    tile.add_controller(keys);
    if let Some(hooks) = &hooks {
        attach(tile.upcast_ref(), at.clone(), hooks);
    }

    // It shows what is picked for as long as it is there.
    let shows = {
        let (tile, at) = (tile.downgrade(), at);
        move |selection: &gtk::MultiSelection| {
            let Some(tile) = tile.upgrade() else { return };
            if at().is_some_and(|(position, _)| selection.is_selected(position)) {
                tile.add_css_class("selected");
            } else {
                tile.remove_css_class("selected");
            }
        }
    };
    shows(&win.selection);
    let following = win
        .selection
        .connect_selection_changed(move |selection, _, _| shows(selection));
    let (selection, following) = (win.selection.clone(), Cell::new(Some(following)));
    tile.connect_destroy(move |_| {
        if let Some(following) = following.take() {
            selection.disconnect(following);
        }
    });
    LOOSE.with(|loose| {
        let mut loose = loose.borrow_mut();
        loose.retain(|(tile, _)| tile.upgrade().is_some());
        loose.push((
            tile.upcast_ref::<gtk::Widget>().downgrade(),
            entry.path.clone(),
        ));
    });
}

pub fn grid(model: &gtk::MultiSelection, hooks: &Rc<Hooks>) -> gtk::GridView {
    let factory = gtk::SignalListItemFactory::new();
    let setup_hooks = hooks.clone();
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let tile = new_tile();
        attach(tile.upcast_ref(), at_item(list_item), &setup_hooks);
        list_item.set_child(Some(&tile));
    });
    let bind_hooks = hooks.clone();
    let marked: Rc<RefCell<String>> = Rc::default();
    let bold = marked.clone();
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
        bound(list_item);
        // The size may have changed since the tile was made.
        let size = tile_size(icon_size());
        if let Some(holder) = tile.first_child() {
            holder.set_size_request(size.art.0, size.holder);
        }
        size_tile(&tile, &size);
        fill_tile(&tile, &entry, &bind_hooks.thumbnails);
        if let Some(name) = tile.last_child().and_downcast::<gtk::Label>() {
            embolden(&name, &bold.borrow());
        }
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
    made(&grid, hooks, marked);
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
        .width_chars(if is_list(win) { 24 } else { 8 })
        .max_width_chars(if is_list(win) { 40 } else { 16 })
        .build();
    field.add_css_class("rename");
    speak::name(&field, "New name");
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
}

/// One list column: a label per item, filled by `text`.
fn column(spec: &Column, hooks: &Rc<Hooks>) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    let setup_hooks = hooks.clone();
    let number = spec.id == SIZE;
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let label = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        label.add_css_class("sub");
        // Figures of one width, so sizes read down the column.
        if number {
            label.add_css_class("num");
        }
        attach(label.upcast_ref(), at_item(list_item), &setup_hooks);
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
        let cell = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        cell.set_hexpand(true);
        cell.add_css_class("name-cell");
        let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        holder.set_hexpand(false);
        holder.set_size_request(34, 28);
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        cell.append(&holder);
        cell.append(&label);
        attach(cell.upcast_ref(), at_item(list_item), &setup_hooks);
        list_item.set_child(Some(&cell));
    });
    let bind_hooks = hooks.clone();
    let marked: Rc<RefCell<String>> = Rc::default();
    let bold = marked.clone();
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
        let icon = row_icon(&entry, &bind_hooks.thumbnails);
        icon.set_hexpand(true);
        icon.set_valign(gtk::Align::Center);
        holder.append(&icon);
        if let Some(label) = holder.next_sibling().and_downcast::<gtk::Label>() {
            label.set_label(&entry.display_name());
            label.set_visible(true);
            embolden(&label, &bold.borrow());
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
    let name = gtk::ColumnViewColumn::new(Some("Name"), Some(factory));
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
            id: MODIFIED,
            title: "Modified",
            text: |entry| entry::date(entry.modified),
            by: Some(Sort::Modified),
            width: width(MODIFIED),
        },
        Column {
            id: SIZE,
            title: "Size",
            text: |entry| {
                if entry.is_dir {
                    "–".to_owned()
                } else {
                    entry::size(entry.size)
                }
            },
            by: Some(Sort::Size),
            width: width(SIZE),
        },
        Column {
            id: KIND,
            title: "Kind",
            text: Entry::kind,
            by: Some(Sort::Kind),
            width: width(KIND),
        },
        Column {
            id: WHERE,
            title: "Where",
            text: |entry| entry.path.parent().map(entry::tilde).unwrap_or_default(),
            by: None,
            width: width(WHERE),
        },
        Column {
            id: DELETED,
            title: "Deleted",
            text: deleted_text,
            by: None,
            width: width(DELETED),
        },
        Column {
            id: FROM,
            title: "From",
            text: from_text,
            by: None,
            width: width(FROM),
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
    view.sort_by_column(Some(&name), gtk::SortType::Ascending);
    mark_sorted(&view);
    if let Some(sorter) = view.sorter() {
        let view = view.downgrade();
        sorter.connect_changed(move |_, _| {
            if let Some(view) = view.upgrade() {
                mark_sorted(&view);
            }
        });
    }
    made(&view, hooks, marked);
    view
}

/// The title of the column the list is sorted by is set apart (`.sorted`): a sheet can't tell which it is.
fn mark_sorted(view: &gtk::ColumnView) {
    let sorter = view.sorter().and_downcast::<gtk::ColumnViewSorter>();
    let by = sorter.and_then(|sorter| sorter.primary_sort_column());
    let headers = view.first_child();
    for (n, column) in view
        .columns()
        .iter::<gtk::ColumnViewColumn>()
        .flatten()
        .enumerate()
    {
        if let Some(title) = headers.as_ref().and_then(|header| nth_child(header, n)) {
            if Some(&column) == by.as_ref() {
                title.add_css_class("sorted");
            } else {
                title.remove_css_class("sorted");
            }
        }
    }
}

/// A list row's small picture, 34 × 26 as designed. A folder, and a file there is nothing to draw of, stay plain.
fn row_icon(entry: &Entry, thumbnails: &Thumbnails) -> gtk::Widget {
    let plain =
        entry.is_dir || (icons::art_of(entry) == Art::Blank && !Thumbnails::can_make(entry));
    if !plain {
        return icons::icon(entry, 34, 29, thumbnails);
    }
    let icon = icons::mini(entry);
    // A folder no higher than 24 takes the light colours of a selected row.
    let (width, height) = if entry.is_dir { (28, 24) } else { (34, 29) };
    icon.set_content_width(width);
    icon.set_content_height(height);
    icon.upcast()
}

fn nth_child(widget: &gtk::Widget, n: usize) -> Option<gtk::Widget> {
    let mut child = widget.first_child();
    for _ in 0..n {
        child = child?.next_sibling();
    }
    child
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
    fn the_default_size_is_the_designs_tile_and_the_others_scale_it() {
        let tile = tile_size(64);
        assert_eq!(
            (tile.width + 8, tile.art, tile.folder),
            (148, (132, 97), (88, 69))
        );
        let large = tile_size(128);
        assert!(large.art.0 == 264 && large.folder.0 == 176 && large.holder > tile.holder);
    }

    #[test]
    fn the_slider_goes_by_the_sizes_there_are() {
        use gtk::ScrollType as By;
        assert_eq!(knob(64), 54.0, "the default is in the middle");
        assert_eq!((knob(48), knob(128)), (0.0, 100.0));
        assert_eq!(asked(By::Jump, 64, 3.0), 48);
        assert_eq!(asked(By::Jump, 64, 60.0), 64);
        assert_eq!(asked(By::Jump, 64, 99.0), 128);
        assert_eq!(asked(By::StepRight, 64, 0.0), 80);
        assert_eq!(asked(By::StepLeft, 64, 0.0), 48);
        assert_eq!(asked(By::End, 64, 0.0), 128);
    }

    #[test]
    fn the_typed_words_are_found_in_a_name_whatever_the_case() {
        assert_eq!(matched("Low Tide.pdf", "tide"), Some((4, 8)));
        assert_eq!(matched("Été indien", "été"), Some((0, 5)));
        assert_eq!(matched("aab", "ab"), Some((1, 3)));
        assert_eq!(matched("tide", ""), None);
        assert_eq!(matched("tid", "tide"), None);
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

    use crate::App;

    fn spin() {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end {
            context.iteration(false);
        }
    }

    /// A window on a folder of `folders` folders and `files` files in the throwaway HOME.
    fn window(name: &str, folders: u32, files: u32) -> (Rc<Window>, PathBuf) {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        let folder = home.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        for n in 0..folders {
            std::fs::create_dir(folder.join(format!("d{n:03}"))).unwrap();
        }
        for n in 0..files {
            std::fs::write(folder.join(format!("f{n:03}.txt")), "x").unwrap();
        }
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.ViewsTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(folder.clone()));
        win.window.set_default_size(1100, 640);
        win.window.present();
        spin();
        (win, folder)
    }

    /// The controller of type `T` that `widget` or one of its parents has, the nearest first.
    fn controller<T: IsA<gtk::EventController> + IsA<glib::Object>>(
        widget: &gtk::Widget,
        wanted: impl Fn(&T) -> bool,
    ) -> Option<T> {
        let mut at = Some(widget.clone());
        while let Some(widget) = at {
            let all = widget.observe_controllers();
            let found = (0..all.n_items())
                .filter_map(|n| all.item(n).and_downcast::<T>())
                .find(|controller| wanted(controller));
            if found.is_some() {
                return found;
            }
            at = widget.parent();
        }
        None
    }

    fn position(win: &Window, name: &str) -> u32 {
        (0..win.selection.n_items())
            .find(|&at| {
                win.selection
                    .item(at)
                    .as_ref()
                    .and_then(entry_of)
                    .is_some_and(|entry| entry.name == name)
            })
            .unwrap_or_else(|| panic!("{name} isn't listed"))
    }

    /// The sandbox's own pointer (stipc), while the window runs.
    fn pointer(verb: &str, points: &[(f64, f64)], more: &[&str]) {
        let tool = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/look/wf.py");
        let mut command = std::process::Command::new("python3");
        command.args(["-I", tool, verb]);
        for (x, y) in points {
            command.args([x.round().to_string(), y.round().to_string()]);
        }
        let mut moving = command.args(more).spawn().expect("wf.py");
        while moving.try_wait().expect("wf.py").is_none() {
            glib::MainContext::default().iteration(false);
        }
        assert!(moving.wait().expect("wf.py").success(), "{verb}");
        spin();
    }

    /// Where the middle of the item at `at` is on the screen, the window filling it.
    fn middle(win: &Window, at: u32) -> (f64, f64) {
        let bounds = showing(win, at)
            .expect("on screen")
            .compute_bounds(&win.window)
            .unwrap();
        (
            f64::from(bounds.x() + bounds.width() / 2.0),
            f64::from(bounds.y() + bounds.height() / 2.0),
        )
    }

    fn dismiss(win: &Window) {
        let mut child = win.window.child().unwrap().first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if let Some(popover) = widget.downcast_ref::<gtk::PopoverMenu>() {
                popover.popdown();
            }
        }
        spin();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_row_of_icons_stands_154_under_the_one_before_its_name_close_under_it() {
        let (win, _) = window("pitch-test", 3, 20);
        spin();
        let bounds = |widget: &gtk::Widget| widget.compute_bounds(&win.window).unwrap();
        let first = showing(&win, 0).unwrap();
        let top = bounds(&first).y();
        let below = (1..win.selection.n_items())
            .filter_map(|at| showing(&win, at))
            .map(|item| bounds(&item).y())
            .find(|&y| y > top)
            .expect("a second row");
        assert_eq!(below - top, 154.0);
        let holder = first.first_child().unwrap();
        let name = first.last_child().unwrap();
        let gap = bounds(&name).y() - (bounds(&holder).y() + bounds(&holder).height());
        assert!(gap <= 5.0, "a one-line name stands {gap} under its icon");
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn scrolled_under_a_header_click_drop_and_rubber_band_still_find_their_items() {
        let (win, folder) = window("scrolled-test", 8, 100);
        win.window.fullscreen();
        let header = gtk::Box::new(gtk::Orientation::Vertical, 0);
        header.set_size_request(-1, 300);
        page::header(&win, Some(header.upcast()));
        spin();
        let scroller = win
            .grid
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let entry = |at: u32| entry_of(&win.selection.item(at).unwrap()).unwrap();
        // Once with the header partly in sight, once past it.
        for to in [200.0, 420.0] {
            scroller.vadjustment().set_value(to);
            spin();
            let seen: Vec<u32> = (0..win.selection.n_items())
                .filter(|&at| {
                    showing(&win, at)
                        .and_then(|item| item.compute_bounds(&scroller))
                        .is_some_and(|item| {
                            item.y() >= 0.0 && item.y() + item.height() <= scroller.height() as f32
                        })
                })
                .collect();
            let folder_at = *seen
                .iter()
                .find(|&&at| entry(at).is_dir)
                .expect("a folder in sight");
            let file_at = *seen
                .iter()
                .find(|&&at| !entry(at).is_dir)
                .expect("a file in sight");

            // A context click picks the item it is on.
            win.selection.unselect_all();
            pointer("click", &[middle(&win, file_at)], &["BTN_RIGHT"]);
            let picked = win.selected();
            assert_eq!(picked.len(), 1, "scrolled to {to}");
            assert_eq!(picked[0].path, entry(file_at).path, "scrolled to {to}");
            dismiss(&win);

            // A rubber band from the gap beside one item to the middle of the next takes both.
            win.selection.unselect_all();
            // The info pane that opened for the click goes with it: where things stand is read once it has.
            spin();
            let (x, y) = middle(&win, file_at);
            let half = f64::from(showing(&win, file_at).unwrap().width()) / 2.0;
            pointer(
                "drag",
                &[(x - half - 5.0, y), middle(&win, file_at + 1)],
                &[],
            );
            let picked: Vec<u32> = (0..win.selection.n_items())
                .filter(|&at| win.selection.is_selected(at))
                .collect();
            assert_eq!(picked, [file_at, file_at + 1], "scrolled to {to}");

            // What is dropped where a folder is drawn goes into that folder. (The pointer finds the folder; the drop
            // itself is told to its target, as the sandbox's pointer can't carry files past the rubber band.)
            win.selection.unselect_all();
            spin();
            let into = entry(folder_at);
            let (x, y) = middle(&win, folder_at);
            let under = win
                .window
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .expect("something there");
            let target: gtk::DropTarget = controller(&under, |_| true).unwrap();
            let brought = glib::home_dir().join(format!("brought-{to}.txt"));
            std::fs::write(&brought, "x").unwrap();
            let files = gdk::FileList::from_array(&[gio::File::for_path(&brought)]);
            target.emit_by_name::<bool>(
                "drop",
                &[&glib::BoxedValue(files.to_value()), &0.0f64, &0.0f64],
            );
            let landed = folder.join(&into.name).join(brought.file_name().unwrap());
            let end = Instant::now() + Duration::from_secs(5);
            while !landed.exists() && Instant::now() < end {
                spin();
            }
            assert!(
                landed.exists(),
                "scrolled to {to}: dropped on {}",
                into.name
            );
        }
        win.window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_folder_that_will_not_open_says_why_and_offers_to_try_again() {
        let home = glib::home_dir();
        let shut = home.join("shut-test/Drafts");
        std::fs::create_dir_all(&shut).unwrap();
        std::fs::set_permissions(&shut, std::os::unix::fs::PermissionsExt::from_mode(0o000))
            .unwrap();
        let (win, _) = window("shut-test/other", 0, 0);
        crate::nav::go(&win, Location::Folder(shut.clone()), true);
        spin();
        assert_eq!(win.empty.title.label(), "Can’t open “Drafts”");
        assert_eq!(win.empty.hint.label(), "Permission denied");
        assert_eq!(win.empty.button.label().as_deref(), Some("Try again"));
        assert!(win.empty.root.is_visible() && win.empty.button.is_visible());
        assert!(
            win.status.label().ends_with(" available"),
            "{}",
            win.status.label()
        );
        std::fs::set_permissions(&shut, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        win.empty.button.emit_clicked();
        spin();
        assert_eq!(win.empty.title.label(), "This folder is empty");
        assert_eq!(win.empty.button.label().as_deref(), Some("New Folder"));
        assert_eq!(win.status.label().split(',').next(), Some("0 items"));
        win.window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_icon_size_is_on_the_status_bar_and_gallery_waits_in_the_switch() {
        let (win, _) = window("slider-test", 1, 1);
        win.grid_button.set_active(true);
        spin();
        let slider = slider(&win).expect("a slider");
        assert!(slider.is_mapped());
        let was = icon_size();
        let take = |how: gtk::ScrollType| {
            slider.emit_by_name::<bool>("change-value", &[&how, &0.0f64]);
            spin();
        };
        take(gtk::ScrollType::StepRight);
        assert_eq!(icon_size(), zoomed(was, true));
        assert_eq!(slider.value(), knob(icon_size()));
        // The keys move it too.
        let _ = WidgetExt::activate_action(&win.window, "win.zoom-out", None);
        spin();
        assert_eq!((icon_size(), slider.value()), (was, knob(was)));
        win.list_button.set_active(true);
        spin();
        assert!(!slider.is_mapped(), "a list has no icon size");
        let gallery = win
            .grid_button
            .parent()
            .and_then(|switch| switch.last_child())
            .unwrap();
        assert!(gallery.is_visible() && gallery.is_sensitive());
        assert!(win.views.child_by_name("gallery").is_some());
        win.grid_button.set_active(true);
        spin();
        win.window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_loose_tile_picks_into_the_windows_selection_and_shows_the_match() {
        let (win, _) = window("tile-test", 1, 2);
        win.grid_button.set_active(true);
        spin();
        let at = position(&win, "f001.txt");
        let entry = entry_of(&win.selection.item(at).unwrap()).unwrap();
        let shape = |win: &Window| bounds(win, at).expect("on screen");
        let in_view = shape(&win);
        assert!(in_view.width() > 0.0);
        mark(&win, "001");
        spin();
        let name = showing(&win, at)
            .and_then(|item| item.last_child())
            .and_downcast::<gtk::Label>()
            .unwrap();
        assert!(
            name.attributes()
                .is_some_and(|all| !all.attributes().is_empty())
        );

        let loose = tile(&win, &entry);
        page::body(&win, Some(loose.clone()));
        spin();
        assert!(!loose.has_css_class("selected"));
        let click: gtk::GestureClick =
            controller(&loose, |click: &gtk::GestureClick| click.button() == 1).unwrap();
        click.emit_by_name::<()>("pressed", &[&1i32, &5.0f64, &5.0f64]);
        spin();
        assert!(win.selection.is_selected(at) && loose.has_css_class("selected"));
        assert_eq!(win.selection.selection().size(), 1);
        assert_ne!(shape(&win), in_view, "it is where the tile is now");
        win.selection.unselect_all();
        assert!(!loose.has_css_class("selected"));
        page::body(&win, None);
        win.window.close();
    }

    #[test]
    fn every_word_of_a_search_is_marked_where_a_name_says_it() {
        assert_eq!(marks("tide-map low.pdf", "low tide"), [(9, 12), (0, 4)]);
        assert_eq!(marks("tide-map.pdf", "low tide"), [(0, 4)]);
        assert!(marks("tide-map.pdf", "").is_empty());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_page_without_icons_has_no_size_slider() {
        let (win, folder) = window("pages-test", 0, 1);
        win.grid_button.set_active(true);
        spin();
        let slider = slider(&win).expect("a slider");
        assert!(slider.is_mapped());
        crate::mount::offline();
        let gone = "/org/freedesktop/UDisks2/block_devices/gone".to_owned();
        for page in [
            crate::nav::Location::Volume(gone),
            crate::nav::Location::Tidy,
        ] {
            crate::nav::go(&win, page, true);
            spin();
            assert!(!slider.is_mapped());
        }
        crate::nav::go(&win, crate::nav::Location::Folder(folder), true);
        spin();
        assert!(slider.is_mapped(), "and back with the icons");
    }
}
