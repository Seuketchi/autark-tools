//! The sidebar, in sections:
//! - Favourites: Recents, Home, Inbox (the Downloads folder; it keeps its name on disk), Documents, Pictures and
//!   Videos where they exist, then the folders the user has added;
//! - Documents: the PARA folders in it (Projects, Areas, Resources, Archive) that exist;
//! - Code: the repos `code::repos` finds, with their branch and a badge on a linked worktree;
//! - Locations: the system disk, mounted drives and the Trash.
//!
//! A section with nothing in it isn't shown. Clicking a heading folds its section, and the fold is remembered.
//! Clicking a row goes there and dropping files on it moves them there. A folder dropped on the sidebar is added
//! to Favourites, and the added ones can be dragged into another order.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::cairo::Context;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::code::{self, Repo};
use crate::drives::{self, Drive};
use crate::menus::{self, Ctx, Section};
use crate::nav::{self, Location};
use crate::window::Window;
use crate::{edit, entry, icons, inbox, speak, state};

pub const ACTIONS: &[&str] = &["add-favourite", "remove-favourite", "toggle-section"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// The folders of the PARA layout, inside Documents.
const PARA: [(&str, Glyph); 4] = [
    ("Projects", Glyph::Projects),
    ("Areas", Glyph::Areas),
    ("Resources", Glyph::Resources),
    ("Archive", Glyph::Archive),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    Recents,
    Home,
    Inbox,
    Documents,
    Pictures,
    Videos,
    Projects,
    Areas,
    Resources,
    Archive,
    Folder,
    Repo,
    Drive,
    Trash,
}

/// What a row is, for its menu and whether it can be dragged.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Always there while its folder is: Recents, Home, Inbox and the standard folders, the PARA folders.
    Standard,
    /// Added by the user: it can be removed and moved.
    Favourite,
    Repo,
    Drive {
        removable: bool,
    },
    /// A removable drive that is plugged in and not mounted (UDisks2): a click mounts it. `device` is
    /// what `win.mount` takes.
    Unmounted {
        device: String,
    },
    Trash,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Place {
    pub glyph: Glyph,
    pub name: String,
    pub location: Location,
    /// Shown at the end of the row: a drive's file system, a repo's branch.
    pub note: Option<String>,
    /// A small label beside the note: "worktree".
    pub badge: Option<&'static str>,
    pub kind: Kind,
}

/// One section of the sidebar.
#[derive(PartialEq, Debug)]
pub struct Group {
    /// Its name in `State::sidebar_collapsed`.
    pub id: &'static str,
    pub title: &'static str,
    pub places: Vec<Place>,
}

/// The user's standard folders, those that exist.
#[derive(Clone, Debug, Default)]
pub struct Folders {
    pub home: PathBuf,
    /// Downloads, shown as the Inbox.
    pub downloads: Option<PathBuf>,
    pub documents: Option<PathBuf>,
    pub pictures: Option<PathBuf>,
    pub videos: Option<PathBuf>,
}

impl Folders {
    /// The folders XDG names (`special`), else the usual ones under `home`, where they exist.
    pub fn find(home: &Path, special: impl Fn(glib::UserDirectory) -> Option<PathBuf>) -> Self {
        let folder = |dir, usual: &str| {
            Some(
                special(dir)
                    .filter(|path| path != home)
                    .unwrap_or_else(|| home.join(usual)),
            )
            .filter(|path| path.is_dir())
        };
        Self {
            home: home.to_path_buf(),
            downloads: folder(glib::UserDirectory::Downloads, "Downloads"),
            documents: folder(glib::UserDirectory::Documents, "Documents"),
            pictures: folder(glib::UserDirectory::Pictures, "Pictures"),
            videos: folder(glib::UserDirectory::Videos, "Videos"),
        }
    }

    /// This user's.
    pub fn here() -> Self {
        Self::find(&glib::home_dir(), glib::user_special_dir)
    }

    /// Whether `path` has a row of its own in Favourites.
    fn is_standard(&self, path: &Path) -> bool {
        path == self.home
            || [
                &self.downloads,
                &self.documents,
                &self.pictures,
                &self.videos,
            ]
            .into_iter()
            .any(|folder| folder.as_deref() == Some(path))
    }
}

/// The sidebar's sections, the empty ones left out.
pub fn groups(
    folders: &Folders,
    saved: &[String],
    drives: Vec<Drive>,
    repos: Vec<Repo>,
) -> Vec<Group> {
    let standard = |glyph, name: &str, path: &Path| Place {
        glyph,
        name: name.to_owned(),
        location: Location::Folder(path.to_path_buf()),
        note: None,
        badge: None,
        kind: Kind::Standard,
    };
    let mut favourites = vec![
        Place {
            glyph: Glyph::Recents,
            name: "Recents".to_owned(),
            location: Location::Recents,
            note: None,
            badge: None,
            kind: Kind::Standard,
        },
        standard(Glyph::Home, "Home", &folders.home),
    ];
    for (glyph, name, folder) in [
        (Glyph::Inbox, "Inbox", &folders.downloads),
        (Glyph::Documents, "Documents", &folders.documents),
        (Glyph::Pictures, "Pictures", &folders.pictures),
        (Glyph::Videos, "Videos", &folders.videos),
    ] {
        if let Some(folder) = folder {
            favourites.push(standard(glyph, name, folder));
        }
    }
    for (name, path) in self::favourites(saved) {
        let location = Location::Folder(path.clone());
        if folders.is_standard(&path) || favourites.iter().any(|place| place.location == location) {
            continue;
        }
        favourites.push(Place {
            glyph: Glyph::Folder,
            name,
            location,
            note: None,
            badge: None,
            kind: Kind::Favourite,
        });
    }

    let documents = folders
        .documents
        .iter()
        .flat_map(|documents| {
            PARA.iter()
                .map(move |(name, glyph)| (documents.join(name), *name, *glyph))
        })
        .filter(|(path, _, _)| path.is_dir())
        .map(|(path, name, glyph)| standard(glyph, name, &path))
        .collect();

    let code = repos
        .into_iter()
        .map(|repo| Place {
            glyph: Glyph::Repo,
            name: repo.path.file_name().map_or_else(
                || repo.path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
            location: Location::Folder(repo.path),
            note: repo.branch,
            badge: repo.worktree.then_some("worktree"),
            kind: Kind::Repo,
        })
        .collect();

    let mut locations: Vec<Place> = drives
        .into_iter()
        .map(|drive| Place {
            glyph: Glyph::Drive,
            name: drive.name,
            location: Location::Folder(drive.path),
            note: Some(drive.filesystem),
            badge: None,
            kind: Kind::Drive {
                removable: drive.removable,
            },
        })
        .collect();
    locations.push(Place {
        glyph: Glyph::Trash,
        name: "Trash".to_owned(),
        location: Location::Trash,
        note: None,
        badge: None,
        kind: Kind::Trash,
    });

    [
        ("favourites", "FAVOURITES", favourites),
        ("documents", "DOCUMENTS", documents),
        ("code", "CODE", code),
        ("locations", "LOCATIONS", locations),
    ]
    .into_iter()
    .filter(|(_, _, places)| !places.is_empty())
    .map(|(id, title, places)| Group { id, title, places })
    .collect()
}

/// Puts the plugged-in drives that aren't mounted among the Locations, before the Trash. Their place
/// has no folder to go to (the location is empty): a click on one mounts it instead.
pub fn with_unmounted(groups: &mut [Group], volumes: &[drives::Volume]) {
    let Some(locations) = groups.iter_mut().find(|group| group.id == "locations") else {
        return;
    };
    let at = locations.places.len().saturating_sub(1);
    let places = volumes.iter().map(|volume| Place {
        glyph: Glyph::Drive,
        name: volume.name.clone(),
        location: Location::Folder(PathBuf::new()),
        note: Some("Not mounted".to_owned()),
        badge: None,
        kind: Kind::Unmounted {
            device: volume.object.clone(),
        },
    });
    locations.places.splice(at..at, places);
}

/// Leaves the Trash out, for a window that picks: what is in it isn't there to be opened.
fn without_trash(groups: &mut Vec<Group>) {
    for group in groups.iter_mut() {
        group.places.retain(|place| place.kind != Kind::Trash);
    }
    groups.retain(|group| !group.places.is_empty());
}

/// Moves `moving` to just before `before` in `list`, or to the end when `before` isn't there. They are compared as
/// paths, so "~/a" finds a favourite saved as "/home/me/a".
fn reorder(list: &mut Vec<String>, moving: &str, before: Option<&str>) {
    let at = |list: &[String], wanted: &str| {
        let wanted = state::expand(wanted);
        list.iter().position(|saved| state::expand(saved) == wanted)
    };
    let Some(from) = at(list, moving) else {
        return;
    };
    let item = list.remove(from);
    let to = before
        .and_then(|before| at(list, before))
        .unwrap_or(list.len());
    list.insert(to, item);
}

/// Adds the folder `path` to the favourites, unless it is there already or has a row of its own.
fn add(list: &mut Vec<String>, folders: &Folders, path: &Path) -> bool {
    let saved = entry::tilde(path);
    if !path.is_dir() || folders.is_standard(path) || list.contains(&saved) {
        return false;
    }
    list.push(saved);
    true
}

/// Folds the section `id` shut, or opens it.
fn toggle(collapsed: &mut Vec<String>, id: &str) {
    if let Some(at) = collapsed.iter().position(|folded| folded == id) {
        collapsed.remove(at);
    } else {
        collapsed.push(id.to_owned());
    }
}

/// For a window that picks: the sections fold, and nothing is added, moved or dropped.
pub fn install_pick(win: &Rc<Window>) {
    win.add_path_action("toggle-section", |this, id| {
        toggle(&mut this.app.state.borrow_mut().sidebar_collapsed, id);
        this.app.state.borrow().save();
        // The heading is rebuilt, so the focus goes to the new one: a keyboard user stays where they were.
        let (app, me, name) = (this.app.clone(), this.me.clone(), heading_name(id));
        glib::idle_add_local_once(move || {
            app.each_window(refresh);
            let Some(this) = me.upgrade() else {
                return;
            };
            let mut child = this.sidebar.first_child();
            while let Some(widget) = child {
                if widget.widget_name() == name {
                    widget.grab_focus();
                    break;
                }
                child = widget.next_sibling();
            }
        });
    });
}

pub fn install(win: &Rc<Window>) {
    win.add_path_action("add-favourite", |this, path| {
        let added = add(
            &mut this.app.state.borrow_mut().favourites,
            &Folders::here(),
            Path::new(path),
        );
        if added {
            this.app.state.borrow().save();
            refresh_soon(this);
        }
    });
    win.add_path_action("remove-favourite", |this, path| {
        let path = entry::tilde(Path::new(path));
        this.app
            .state
            .borrow_mut()
            .favourites
            .retain(|saved| entry::tilde(&state::expand(saved)) != path);
        this.app.state.borrow().save();
        refresh_soon(this);
    });
    install_pick(win);

    // A folder dropped on the sidebar, not on a row, is added to Favourites; a favourite dragged below the rows
    // goes last.
    let drop = gtk::DropTarget::new(
        gdk::FileList::static_type(),
        gdk::DragAction::COPY | gdk::DragAction::LINK,
    );
    let me = win.me.clone();
    drop.connect_drop(move |_, value, _, _| {
        let Some(this) = me.upgrade() else {
            return false;
        };
        let folders = Folders::here();
        let added = dropped_paths(value)
            .iter()
            .filter(|path| add(&mut this.app.state.borrow_mut().favourites, &folders, path))
            .count();
        if added > 0 {
            this.app.state.borrow().save();
            refresh_soon(&this);
        }
        added > 0
    });
    win.sidebar.add_controller(drop);
    win.sidebar.add_controller(reorder_target(win, None));
}

/// Add to or Remove from Favourites, for one selected folder that hasn't a row of its own.
pub fn menu(win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    if ctx.section != Section::Place || ctx.location == Location::Trash {
        return None;
    }
    let [one] = ctx.selected.as_slice() else {
        return None;
    };
    if !one.is_dir || Folders::here().is_standard(&one.path) {
        return None;
    }
    let path = one.path.to_string_lossy().into_owned();
    let favourite = win
        .app
        .state
        .borrow()
        .favourites
        .iter()
        .any(|saved| state::expand(saved) == one.path);
    let (label, action) = if favourite {
        ("Remove from Favourites", "win.remove-favourite")
    } else {
        ("Add to Favourites", "win.add-favourite")
    };
    let menu = gio::Menu::new();
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&path.to_variant()));
    menu.append_item(&item);
    Some(menu)
}

/// Builds every window's sidebar again once the event being handled is over: a drop or click handler that rebuilt
/// it at once would dispose the row whose controller is still running.
fn refresh_soon(win: &Window) {
    let app = win.app.clone();
    glib::idle_add_local_once(move || app.each_window(refresh));
}

/// Builds the window's sidebar again, with where it is marked.
pub fn refresh(win: &Window) {
    while let Some(child) = win.sidebar.first_child() {
        win.sidebar.remove(&child);
    }
    let location = win.location.borrow().clone();
    let (saved, collapsed) = {
        let state = win.app.state.borrow();
        (state.favourites.clone(), state.sidebar_collapsed.clone())
    };
    let mut sections = groups(&Folders::here(), &saved, drives::mounted(), code::repos());
    with_unmounted(&mut sections, &drives::unmounted());
    if win.mode.picks() {
        without_trash(&mut sections);
    }
    for group in sections {
        let folded = collapsed.iter().any(|id| id == group.id);
        win.sidebar
            .append(&heading_row(group.title, group.id, folded));
        if folded {
            continue;
        }
        for place in group.places {
            let row = row(place.glyph, &place.name, place.note.as_deref());
            // The Inbox's badge is how many of its items are older than a week.
            let badge = place
                .badge
                .map(str::to_owned)
                .or_else(|| (place.glyph == Glyph::Inbox).then(inbox::badge).flatten());
            if let Some(badge) = badge {
                // Plain small text like the branch: the theme's own `.badge` is a filled block. A worktree
                // gets a branch mark, which leaves the branch name its room.
                let mark: gtk::Widget = if badge == "worktree" {
                    icons::branch_mark().upcast()
                } else {
                    let label = gtk::Label::new(Some(&badge));
                    label.add_css_class("note");
                    label.upcast()
                };
                if let Some(content) = row.child().and_downcast::<gtk::Box>() {
                    content.append(&mark);
                }
                // The name may be cut short beside the branch and the badge.
                let said = if place.glyph == Glyph::Inbox {
                    format!("{} ({badge} older than a week)", place.name)
                } else {
                    format!(
                        "{}{}",
                        place.name,
                        place
                            .note
                            .as_deref()
                            .map(|note| format!(" ({note}, {badge})"))
                            .unwrap_or_default()
                    )
                };
                row.set_tooltip_text(Some(&said));
                // The badge is a small drawing or a few letters: say what it means.
                speak::describe(
                    &row,
                    &if place.glyph == Glyph::Inbox {
                        format!("{badge} older than a week")
                    } else {
                        badge.clone()
                    },
                );
            }
            if location == place.location {
                row.add_css_class("current");
                // Not the same as a description set above: "current" is what the highlight says to the eye.
                row.update_state(&[gtk::accessible::State::Selected(Some(true))]);
            }
            if let Kind::Unmounted { device } = &place.kind {
                speak::describe(&row, "Not mounted. Activating it mounts it and opens it.");
                let device = device.clone();
                row.connect_clicked(move |row| {
                    let _ = row.activate_action("win.mount", Some(&device.to_variant()));
                });
            } else {
                place_row(win, &row, place.location.clone());
            }
            let path = match &place.location {
                Location::Folder(path) => path.to_string_lossy().into_owned(),
                _ => String::new(),
            };
            match place.kind {
                // Favourites are changed in Files.
                Kind::Favourite if win.mode.picks() => {}
                Kind::Favourite => {
                    row_menu(
                        win,
                        &row,
                        &[("Remove from Favourites", "win.remove-favourite", &path)],
                    );
                    let saved = entry::tilde(Path::new(&path));
                    row.add_controller(reorder_source(&saved));
                    row.add_controller(reorder_target(win, Some(saved)));
                }
                Kind::Drive { removable: true } => {
                    row_menu(win, &row, &[("Eject", "win.eject", &path)]);
                }
                Kind::Unmounted { device } => {
                    row_menu(win, &row, &[("Mount", "win.mount", &device)]);
                }
                _ => {}
            }
            win.sidebar.append(&row);
        }
    }
}

/// A section's heading: clicking it, or Enter or Space on it, folds the section, and "Show" or "Hide" says which
/// it will do.
fn heading_row(title: &str, id: &str, folded: bool) -> gtk::Button {
    let label = heading(title);
    label.set_hexpand(true);
    let toggle = gtk::Label::new(Some(if folded { "Show" } else { "Hide" }));
    toggle.add_css_class("heading");
    toggle.add_css_class("app-section");
    toggle.add_css_class("section-toggle");
    // Shown while the pointer is over the heading or it has the focus, as Finder does, and always on a folded one.
    toggle.set_opacity(if folded { 1.0 } else { 0.0 });
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&label);
    content.append(&toggle);
    let head = gtk::Button::builder().child(&content).build();
    head.add_css_class("flat");
    head.add_css_class("section-head");
    head.set_widget_name(&heading_name(id));
    head.update_property(&[gtk::accessible::Property::Label(&format!(
        "{} {title}",
        if folded { "Show" } else { "Hide" }
    ))]);
    if !folded {
        let shown =
            move |toggle: &gtk::Label, on: bool| toggle.set_opacity(if on { 1.0 } else { 0.0 });
        let hover = gtk::EventControllerMotion::new();
        let (entered, left) = (toggle.clone(), toggle.clone());
        hover.connect_enter(move |_, _, _| shown(&entered, true));
        hover.connect_leave(move |_| shown(&left, false));
        head.add_controller(hover);
        let focus = gtk::EventControllerFocus::new();
        let (entered, left) = (toggle.clone(), toggle);
        focus.connect_enter(move |_| shown(&entered, true));
        focus.connect_leave(move |_| shown(&left, false));
        head.add_controller(focus);
    }
    let id = id.to_owned();
    head.connect_clicked(move |head| {
        let _ = head.activate_action("win.toggle-section", Some(&id.to_variant()));
    });
    head
}

/// The widget name of section `id`'s heading.
fn heading_name(id: &str) -> String {
    format!("section-{id}")
}

/// The paths in a dropped file list.
fn dropped_paths(value: &glib::Value) -> Vec<PathBuf> {
    value
        .get::<gdk::FileList>()
        .map(|list| list.files().iter().filter_map(|file| file.path()).collect())
        .unwrap_or_default()
}

/// What a favourite row carries when it is dragged to another place in the list: its own type, so another app
/// it is dropped on finds nothing it can take.
#[derive(Clone, Debug, glib::Boxed)]
#[boxed_type(name = "AutarkFilesFavourite")]
struct Dragged(String);

/// Lets a favourite row be dragged to another place in the list.
fn reorder_source(saved: &str) -> gtk::DragSource {
    let source = gtk::DragSource::builder()
        .actions(gdk::DragAction::MOVE)
        .build();
    let carried = Dragged(saved.to_owned());
    source
        .connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&carried.to_value())));
    source
}

/// Takes a dragged favourite, putting it before `before`, or last when it is dropped on the sidebar below the
/// rows. Dropped on a row that isn't a favourite, it stays where it was.
fn reorder_target(win: &Window, before: Option<String>) -> gtk::DropTarget {
    let target = gtk::DropTarget::new(Dragged::static_type(), gdk::DragAction::MOVE);
    let me = win.me.clone();
    target.connect_drop(move |target, value, x, y| {
        let (Some(this), Ok(Dragged(moving))) = (me.upgrade(), value.get::<Dragged>()) else {
            return false;
        };
        if before.is_none() && over_a_row(target, x, y) {
            return false;
        }
        reorder(
            &mut this.app.state.borrow_mut().favourites,
            &moving,
            before.as_deref(),
        );
        this.app.state.borrow().save();
        refresh_soon(&this);
        true
    });
    target
}

/// Whether `x`, `y` in the drop target's widget is over one of its rows.
fn over_a_row(target: &gtk::DropTarget, x: f64, y: f64) -> bool {
    let Some(sidebar) = target.widget() else {
        return false;
    };
    let mut at = sidebar.pick(x, y, gtk::PickFlags::DEFAULT);
    while let Some(widget) = at {
        if widget == sidebar {
            return false;
        }
        if widget.has_css_class("place") {
            return true;
        }
        at = widget.parent();
    }
    false
}

/// Clicking goes there; dropping files moves them there (to the Trash, for the Trash), but not in a window that
/// picks.
fn place_row(win: &Window, row: &gtk::Button, location: Location) {
    let me = win.me.clone();
    let target = location.clone();
    row.connect_clicked(move |_| {
        if let Some(this) = me.upgrade() {
            nav::go(&this, target.clone(), true);
        }
    });
    if win.mode.picks() {
        return;
    }
    let drop = gtk::DropTarget::new(
        gdk::FileList::static_type(),
        gdk::DragAction::COPY | gdk::DragAction::MOVE,
    );
    let me = win.me.clone();
    drop.connect_drop(move |target, value, _, _| {
        let Some(this) = me.upgrade() else {
            return false;
        };
        let paths = dropped_paths(value);
        match &location {
            // As in the views: Ctrl copies, Shift moves, and a source that can only give a copy is copied.
            Location::Folder(folder) => edit::drop_on(&this, paths, folder.clone(), target),
            Location::Trash => {
                edit::trash(&this, paths);
                true
            }
            Location::Recents | Location::Past { .. } => false,
        }
    });
    row.add_controller(drop);
}

/// A right-click menu of `(label, action, path)` items on a sidebar row.
fn row_menu(win: &Window, row: &gtk::Button, items: &[(&str, &str, &str)]) {
    let menu = gio::Menu::new();
    for (label, action, path) in items {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some(action), Some(&path.to_variant()));
        menu.append_item(&item);
    }
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let me = win.me.clone();
    click.connect_pressed(move |gesture, _, x, y| {
        if let (Some(this), Some(widget)) = (me.upgrade(), gesture.widget()) {
            menus::popup(&this, &menu, &widget, x, y);
        }
    });
    row.add_controller(click);
}

/// A 16-pixel line glyph in the accent colour.
pub fn glyph(kind: Glyph) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(16)
        .content_height(16)
        .valign(gtk::Align::Center)
        .build();
    area.add_css_class("glyph");
    area.set_draw_func(move |area, cr, width, _| {
        cr.scale(f64::from(width) / 24.0, f64::from(width) / 24.0);
        cr.set_source_color(&area.color());
        cr.set_line_width(2.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        draw(cr, kind);
        let _ = cr.stroke();
    });
    area
}

fn polyline(cr: &Context, points: &[(f64, f64)]) {
    cr.move_to(points[0].0, points[0].1);
    for &(x, y) in &points[1..] {
        cr.line_to(x, y);
    }
}

fn circle(cr: &Context, x: f64, y: f64, radius: f64) {
    cr.new_sub_path();
    cr.arc(x, y, radius, 0.0, 2.0 * PI);
}

fn draw(cr: &Context, kind: Glyph) {
    match kind {
        Glyph::Recents => {
            circle(cr, 12.0, 12.0, 8.5);
            polyline(cr, &[(12.0, 7.0), (12.0, 12.0), (15.5, 14.5)]);
        }
        Glyph::Home => {
            polyline(cr, &[(3.0, 11.0), (12.0, 4.0), (21.0, 11.0)]);
            polyline(cr, &[(5.0, 10.0), (5.0, 20.0), (19.0, 20.0), (19.0, 10.0)]);
            polyline(
                cr,
                &[(10.0, 20.0), (10.0, 14.0), (14.0, 14.0), (14.0, 20.0)],
            );
        }
        Glyph::Inbox => {
            polyline(
                cr,
                &[
                    (3.0, 13.0),
                    (5.5, 5.0),
                    (18.5, 5.0),
                    (21.0, 13.0),
                    (21.0, 20.0),
                    (3.0, 20.0),
                    (3.0, 13.0),
                ],
            );
            polyline(
                cr,
                &[
                    (3.0, 13.0),
                    (8.0, 13.0),
                    (9.5, 16.0),
                    (14.5, 16.0),
                    (16.0, 13.0),
                    (21.0, 13.0),
                ],
            );
        }
        Glyph::Documents => {
            polyline(
                cr,
                &[
                    (14.0, 3.0),
                    (6.0, 3.0),
                    (6.0, 21.0),
                    (18.0, 21.0),
                    (18.0, 7.0),
                    (14.0, 3.0),
                    (14.0, 7.0),
                    (18.0, 7.0),
                ],
            );
        }
        Glyph::Pictures => {
            cr.rectangle(3.0, 5.0, 18.0, 14.0);
            polyline(
                cr,
                &[
                    (3.0, 17.0),
                    (9.0, 11.0),
                    (13.0, 15.0),
                    (16.0, 12.0),
                    (21.0, 17.0),
                ],
            );
            circle(cr, 16.0, 8.5, 1.2);
        }
        Glyph::Videos => {
            cr.rectangle(3.0, 6.0, 13.0, 12.0);
            polyline(cr, &[(16.0, 10.0), (21.0, 7.0), (21.0, 17.0), (16.0, 14.0)]);
        }
        Glyph::Projects => {
            cr.rectangle(3.0, 8.0, 18.0, 12.0);
            polyline(cr, &[(9.0, 8.0), (9.0, 5.0), (15.0, 5.0), (15.0, 8.0)]);
            polyline(cr, &[(3.0, 13.0), (21.0, 13.0)]);
        }
        Glyph::Areas => {
            circle(cr, 12.0, 12.0, 8.5);
            circle(cr, 12.0, 12.0, 3.5);
        }
        Glyph::Resources => {
            cr.rectangle(4.0, 4.0, 4.0, 16.0);
            cr.rectangle(10.0, 4.0, 4.0, 16.0);
            polyline(
                cr,
                &[
                    (16.0, 5.5),
                    (19.5, 4.5),
                    (21.0, 19.0),
                    (17.5, 20.0),
                    (16.0, 5.5),
                ],
            );
        }
        Glyph::Archive => {
            cr.rectangle(3.0, 4.0, 18.0, 5.0);
            polyline(cr, &[(4.5, 9.0), (4.5, 20.0), (19.5, 20.0), (19.5, 9.0)]);
            polyline(cr, &[(10.0, 13.0), (14.0, 13.0)]);
        }
        Glyph::Folder => {
            polyline(
                cr,
                &[
                    (3.0, 6.0),
                    (9.0, 6.0),
                    (11.0, 8.0),
                    (21.0, 8.0),
                    (21.0, 19.0),
                    (3.0, 19.0),
                    (3.0, 6.0),
                ],
            );
        }
        Glyph::Repo => {
            circle(cr, 7.0, 5.0, 2.0);
            circle(cr, 7.0, 19.0, 2.0);
            circle(cr, 17.0, 7.0, 2.0);
            polyline(cr, &[(7.0, 7.0), (7.0, 17.0)]);
            cr.move_to(17.0, 9.0);
            cr.curve_to(17.0, 14.0, 7.0, 12.0, 7.0, 17.0);
        }
        Glyph::Drive => {
            cr.rectangle(3.0, 14.0, 18.0, 5.0);
            polyline(cr, &[(5.0, 14.0), (7.0, 5.0), (17.0, 5.0), (19.0, 14.0)]);
            circle(cr, 7.0, 16.5, 0.3);
        }
        Glyph::Trash => {
            polyline(cr, &[(4.0, 7.0), (20.0, 7.0)]);
            polyline(cr, &[(9.0, 7.0), (9.0, 4.0), (15.0, 4.0), (15.0, 7.0)]);
            polyline(cr, &[(6.0, 7.0), (7.0, 20.0), (17.0, 20.0), (18.0, 7.0)]);
        }
    }
}

/// One row: glyph, name, and an optional note at the end ("ext4").
pub fn row(kind: Glyph, name: &str, note: Option<&str>) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.append(&glyph(kind));
    let label = gtk::Label::builder()
        .label(name)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    content.append(&label);
    if let Some(note) = note {
        let note = gtk::Label::new(Some(note));
        note.add_css_class("note");
        content.append(&note);
    }
    let button = gtk::Button::builder().child(&content).build();
    button.add_css_class("place");
    button
}

pub fn heading(text: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class("heading");
    label.add_css_class("app-section");
    label
}

/// The favourites as places, skipping folders that are gone.
pub fn favourites(saved: &[String]) -> Vec<(String, PathBuf)> {
    saved
        .iter()
        .map(|saved| state::expand(saved))
        .filter(|path| path.is_dir())
        .map(|path| {
            let name = if path == glib::home_dir() {
                "Home".to_owned()
            } else {
                path.file_name().map_or_else(
                    || path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                )
            };
            (name, path)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("autark-sidebar-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(group: &Group) -> Vec<&str> {
        group
            .places
            .iter()
            .map(|place| place.name.as_str())
            .collect()
    }

    fn system() -> Drive {
        Drive {
            name: "Autark".to_owned(),
            path: PathBuf::from("/"),
            filesystem: "ext4".to_owned(),
            removable: false,
        }
    }

    #[test]
    fn an_owner_like_home_has_four_sections() {
        let temp = Temp::new("owner");
        let home = &temp.0;
        for dir in [
            "Downloads",
            "Documents/Projects",
            "Documents/Areas",
            "Documents/Archive",
            "Pictures",
            "Videos",
            "galley",
        ] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        let folders = Folders::find(home, |_| None);
        let saved = [
            home.join("Documents").display().to_string(),
            home.join("galley").display().to_string(),
            home.join("gone").display().to_string(),
        ];
        let repos = vec![
            Repo {
                path: home.join("code/app"),
                branch: Some("main".to_owned()),
                worktree: false,
            },
            Repo {
                path: home.join("code/app-feature"),
                branch: Some("feature".to_owned()),
                worktree: true,
            },
        ];
        let groups = groups(&folders, &saved, vec![system()], repos);
        let ids: Vec<&str> = groups.iter().map(|group| group.id).collect();
        assert_eq!(ids, ["favourites", "documents", "code", "locations"]);
        assert_eq!(
            names(&groups[0]),
            [
                "Recents",
                "Home",
                "Inbox",
                "Documents",
                "Pictures",
                "Videos",
                "galley"
            ]
        );
        assert_eq!(
            groups[0].places[2].location,
            Location::Folder(home.join("Downloads"))
        );
        assert_eq!(groups[0].places[0].location, Location::Recents);
        assert_eq!(groups[0].places[6].kind, Kind::Favourite);
        assert_eq!(names(&groups[1]), ["Projects", "Areas", "Archive"]);
        assert_eq!(names(&groups[2]), ["app", "app-feature"]);
        assert_eq!(groups[2].places[1].note.as_deref(), Some("feature"));
        assert_eq!(groups[2].places[1].badge, Some("worktree"));
        assert_eq!(groups[2].places[0].badge, None);
        assert_eq!(names(&groups[3]), ["Autark", "Trash"]);
    }

    #[test]
    fn a_window_that_picks_shows_the_drives_and_no_trash() {
        let place = |kind| Place {
            glyph: Glyph::Drive,
            name: "x".to_owned(),
            location: Location::Trash,
            note: None,
            badge: None,
            kind,
        };
        let locations = |places| Group {
            id: "locations",
            title: "LOCATIONS",
            places,
        };
        let drive = || place(Kind::Drive { removable: false });
        let mut groups = vec![locations(vec![drive(), place(Kind::Trash)])];
        without_trash(&mut groups);
        assert_eq!(groups, [locations(vec![drive()])]);
        // With no drive the section goes too.
        let mut groups = vec![locations(vec![place(Kind::Trash)])];
        without_trash(&mut groups);
        assert!(groups.is_empty());
    }

    #[test]
    fn drives_that_are_not_mounted_sit_before_the_trash() {
        let temp = Temp::new("unmounted");
        let mut found = groups(
            &Folders::find(&temp.0, |_| None),
            &[],
            vec![system()],
            Vec::new(),
        );
        let stick = drives::Volume {
            object: "/org/freedesktop/UDisks2/block_devices/sdb1".to_owned(),
            name: "STICK".to_owned(),
            ..drives::Volume::default()
        };
        with_unmounted(&mut found, &[stick]);
        let locations = found.last().unwrap();
        assert_eq!(names(locations), ["Autark", "STICK", "Trash"]);
        assert_eq!(locations.places[1].note.as_deref(), Some("Not mounted"));
        assert_eq!(
            locations.places[1].kind,
            Kind::Unmounted {
                device: "/org/freedesktop/UDisks2/block_devices/sdb1".to_owned()
            }
        );
        // Nothing plugged in changes nothing.
        let before: Vec<String> = names(found.last().unwrap())
            .into_iter()
            .map(str::to_owned)
            .collect();
        with_unmounted(&mut found, &[]);
        assert_eq!(names(found.last().unwrap()), before);
    }

    #[test]
    fn empty_sections_are_left_out() {
        let temp = Temp::new("bare");
        let home = &temp.0;
        let groups = groups(&Folders::find(home, |_| None), &[], Vec::new(), Vec::new());
        let ids: Vec<&str> = groups.iter().map(|group| group.id).collect();
        assert_eq!(ids, ["favourites", "locations"]);
        assert_eq!(names(&groups[0]), ["Recents", "Home"]);
        assert_eq!(names(&groups[1]), ["Trash"]);
    }

    #[test]
    fn xdg_names_the_inbox_when_it_says_so() {
        let temp = Temp::new("xdg");
        let home = &temp.0;
        std::fs::create_dir_all(home.join("Téléchargements")).unwrap();
        std::fs::create_dir_all(home.join("Downloads")).unwrap();
        let named = home.join("Téléchargements");
        let folders = Folders::find(home, |dir| {
            (dir == glib::UserDirectory::Downloads).then(|| named.clone())
        });
        assert_eq!(folders.downloads, Some(named));
        // glib names home for a folder it doesn't know; the usual one is used then.
        let folders = Folders::find(home, |_| Some(home.clone()));
        assert_eq!(folders.downloads, Some(home.join("Downloads")));
    }

    #[test]
    fn favourites_move_before_another_or_to_the_end() {
        let mut list: Vec<String> = ["~", "~/a", "~/b", "~/c"].map(String::from).to_vec();
        reorder(&mut list, "~/c", Some("~/a"));
        assert_eq!(list, ["~", "~/c", "~/a", "~/b"]);
        reorder(&mut list, "~/c", None);
        assert_eq!(list, ["~", "~/a", "~/b", "~/c"]);
        reorder(&mut list, "~/missing", Some("~/a"));
        assert_eq!(list, ["~", "~/a", "~/b", "~/c"]);
    }

    #[test]
    fn favourites_saved_as_full_paths_still_move() {
        let home = glib::home_dir();
        let full = |name: &str| home.join(name).to_string_lossy().into_owned();
        let mut list = vec!["~".to_owned(), full("a"), "~/b".to_owned(), full("c")];
        reorder(&mut list, "~/c", Some("~/a"));
        assert_eq!(
            list,
            ["~".to_owned(), full("c"), full("a"), "~/b".to_owned()]
        );
        reorder(&mut list, &full("b"), Some(&full("c")));
        assert_eq!(
            list,
            ["~".to_owned(), "~/b".to_owned(), full("c"), full("a")]
        );
    }

    #[test]
    fn only_new_folders_without_a_row_are_added() {
        let temp = Temp::new("add");
        let home = &temp.0;
        std::fs::create_dir_all(home.join("Downloads")).unwrap();
        std::fs::create_dir_all(home.join("galley")).unwrap();
        std::fs::write(home.join("notes.txt"), "").unwrap();
        let folders = Folders::find(home, |_| None);
        let mut list = Vec::new();
        assert!(add(&mut list, &folders, &home.join("galley")));
        assert!(!add(&mut list, &folders, &home.join("galley")));
        assert!(!add(&mut list, &folders, &home.join("Downloads")));
        assert!(!add(&mut list, &folders, &home.join("notes.txt")));
        assert!(!add(&mut list, &folders, home));
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn a_section_folds_and_opens() {
        let mut collapsed = vec!["code".to_owned()];
        toggle(&mut collapsed, "documents");
        assert_eq!(collapsed, ["code", "documents"]);
        toggle(&mut collapsed, "code");
        assert_eq!(collapsed, ["documents"]);
    }
}
