//! The sidebar, in sections:
//! - Favourites: Recents, Home, Inbox (the Downloads folder; it keeps its name on disk), Documents, Pictures and
//!   Videos where they exist, then the folders the user has added;
//! - Documents: the PARA folders in it (Projects, Areas, Resources, Archive) that exist;
//! - Code: the repos `code::repos` finds, with their branch and a badge on a linked worktree;
//! - Locations: the system disk, mounted drives and the Trash.
//!
//! A section with nothing in it isn't shown. Clicking a heading folds its section, and the fold is remembered.
//! Clicking a row goes there and dropping files on it moves them there. A folder dropped on the sidebar is added
//! to Favourites, and the added ones can be dragged into another order. A drive that can be pulled out has an
//! eject button, and a mounted drive's file system and free space are its row's tooltip.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use autark_common::kit;
use autark_common::theme::Palette;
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

/// The eject sign, on 24 units.
const EJECT: &str = "M12 5.5L18.5 14L5.5 14ZM5.5 18L18.5 18";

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
    /// Shown at the end of the row: a repo's branch, "Not mounted". A mounted drive's is its file system, which
    /// its tooltip says instead.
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
        ("favourites", "Favourites", favourites),
        ("documents", "Documents", documents),
        ("code", "Code", code),
        ("locations", "Locations", locations),
    ]
    .into_iter()
    .filter(|(_, _, places)| !places.is_empty())
    .map(|(id, title, places)| Group { id, title, places })
    .collect()
}

/// Puts the plugged-in drives that aren't mounted among the Locations, before the Trash. Their place
/// is the drive's page, which is shown when mounting fails; a click on the row mounts it.
pub fn with_unmounted(groups: &mut [Group], volumes: &[drives::Volume]) {
    let Some(locations) = groups.iter_mut().find(|group| group.id == "locations") else {
        return;
    };
    let at = locations.places.len().saturating_sub(1);
    let places = volumes.iter().map(|volume| Place {
        glyph: Glyph::Drive,
        name: volume.name.clone(),
        location: Location::Volume(volume.object.clone()),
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
            win.sidebar.append(&place_widget(win, place, &location));
        }
    }
}

/// Whether the row of `place` is the marked one while the window is at `at`. The Tidy page tidies Home, so Home
/// is marked on it.
fn is_current(place: &Place, at: &Location) -> bool {
    place.location == *at || (*at == Location::Tidy && place.glyph == Glyph::Home)
}

/// What a mounted drive's row says on hover: its file system, and the room left on it when that is known.
fn drive_says(filesystem: &str, free: Option<u64>) -> String {
    match free {
        Some(free) => format!("{filesystem}, {} available", entry::size(free)),
        None => filesystem.to_owned(),
    }
}

/// One place as the sidebar shows it, the window being at `at`: its row with its marks, tooltip, menu and drag and
/// drop. A drive that can be pulled out has its eject button over the row's end.
fn place_widget(win: &Window, place: Place, at: &Location) -> gtk::Widget {
    // A drive's file system is in its tooltip, not on the row.
    let is_drive = matches!(place.kind, Kind::Drive { .. });
    let note = place.note.as_deref().filter(|_| !is_drive);
    let row = row(place.glyph, &place.name, note);
    if let (true, Some(filesystem), Location::Folder(path)) =
        (is_drive, &place.note, &place.location)
    {
        let (filesystem, path) = (filesystem.clone(), path.clone());
        speak::describe(&row, &filesystem);
        row.set_has_tooltip(true);
        // Asked when the pointer rests there: the room left changes while the sidebar stands.
        row.connect_query_tooltip(move |_, _, _, _, tooltip| {
            tooltip.set_text(Some(&drive_says(&filesystem, drives::free_space(&path))));
            true
        });
    }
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
            label.add_css_class("count");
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
                note.map(|note| format!(" ({note}, {badge})"))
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
    let current = is_current(&place, at);
    if current {
        row.add_css_class("current");
        // Not the same as a description set above: "current" is what the highlight says to the eye.
        row.update_state(&[gtk::accessible::State::Selected(Some(true))]);
    }
    let path = match &place.location {
        Location::Folder(path) => path.to_string_lossy().into_owned(),
        _ => String::new(),
    };
    // What takes the drops and the right click: the row, or the row and its eject button together.
    let whole: gtk::Widget = if place.kind == (Kind::Drive { removable: true }) {
        with_eject(&row, &place.name, &path, current).upcast()
    } else {
        row.clone().upcast()
    };
    if let Kind::Unmounted { device } = &place.kind {
        speak::describe(&row, "Not mounted. Activating it mounts it and opens it.");
        let device = device.clone();
        row.connect_clicked(move |row| {
            let _ = row.activate_action("win.mount", Some(&device.to_variant()));
        });
    } else {
        place_row(win, &row, &whole, place.location.clone());
    }
    match place.kind {
        // Favourites are changed in Files.
        Kind::Favourite if win.mode.picks() => {}
        Kind::Favourite => {
            row_menu(
                win,
                &whole,
                &[("Remove from Favourites", "win.remove-favourite", &path)],
            );
            let saved = entry::tilde(Path::new(&path));
            row.add_controller(reorder_source(&saved));
            row.add_controller(reorder_target(win, Some(saved)));
        }
        Kind::Drive { removable: true } => {
            row_menu(win, &whole, &[("Eject", "win.eject", &path)]);
        }
        Kind::Unmounted { device } => {
            row_menu(win, &whole, &[("Mount", "win.mount", &device)]);
        }
        _ => {}
    }
    whole
}

/// `row` with an eject button over its end. A button of its own beside the row's, not inside it: the keyboard
/// reaches it, and pressing it doesn't go to the drive.
fn with_eject(row: &gtk::Button, name: &str, path: &str, current: bool) -> gtk::Overlay {
    // Room for the button, so that the name is cut short before it.
    if let Some(content) = row.child() {
        content.set_margin_end(22);
    }
    let sign = gtk::DrawingArea::builder()
        .content_width(14)
        .content_height(14)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    sign.add_css_class("glyph");
    sign.set_draw_func(|area, cr, width, _| {
        cr.set_source_color(&area.color());
        kit::stroke(cr, EJECT, f64::from(width));
    });
    let eject = gtk::Button::builder()
        .child(&sign)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .margin_end(4)
        .tooltip_text("Eject")
        .build();
    eject.add_css_class("flat");
    eject.add_css_class("eject");
    if current {
        eject.add_css_class("current");
    }
    speak::name(&eject, &format!("Eject {name}"));
    let path = path.to_owned();
    eject.connect_clicked(move |eject| {
        let _ = eject.activate_action("win.eject", Some(&path.to_variant()));
    });
    let whole = gtk::Overlay::builder().child(row).build();
    whole.add_overlay(&eject);
    whole.add_css_class("ejectable");
    whole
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
        if widget.has_css_class("place") || widget.has_css_class("ejectable") {
            return true;
        }
        at = widget.parent();
    }
    false
}

/// Clicking `row` goes there; dropping files on `whole` moves them there (to the Trash, for the Trash), but not in a
/// window that picks.
fn place_row(win: &Window, row: &gtk::Button, whole: &gtk::Widget, location: Location) {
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
            Location::Recents | Location::Past { .. } | Location::Tidy | Location::Volume(_) => {
                false
            }
        }
    });
    whole.add_controller(drop);
}

/// A right-click menu of `(label, action, path)` items on a sidebar row.
fn row_menu(win: &Window, row: &gtk::Widget, items: &[(&str, &str, &str)]) {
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

/// A place's tile: coloured by its section, signed for the place (the design's sidebar).
fn tile_of(kind: Glyph) -> (fn(&Palette) -> &str, &'static str) {
    match kind {
        Glyph::Recents => (
            |p| &p.sys_blue,
            "M3.5 12A8.5 8.5 0 1 1 20.5 12A8.5 8.5 0 1 1 3.5 12ZM12 7L12 12L15.5 14",
        ),
        Glyph::Home => (
            |p| &p.sys_green,
            "M4 11L12 4L20 11M6 9.5L6 20L18 20L18 9.5M10 20L10 14L14 14L14 20",
        ),
        Glyph::Inbox => (|p| &p.sys_orange, inbox::SIGN),
        Glyph::Documents => (
            |p| &p.sys_gray,
            "M6 3.5L14 3.5L18.5 8L18.5 20.5L6 20.5ZM14 3.5L14 8L18.5 8M9 12L15.5 12M9 15.5L15.5 15.5",
        ),
        Glyph::Pictures => (
            |p| &p.sys_cyan,
            "M5 5L19 5A1.5 1.5 0 0 1 20.5 6.5L20.5 17.5A1.5 1.5 0 0 1 19 19L5 19A1.5 1.5 0 0 1 3.5 17.5L3.5 6.5A1.5 1.5 0 0 1 5 5ZM4 16.5L9 11.5L13 15.5L15.5 13L20 17",
        ),
        Glyph::Videos => (
            |p| &p.sys_purple,
            "M4.5 6L14 6A1.5 1.5 0 0 1 15.5 7.5L15.5 16.5A1.5 1.5 0 0 1 14 18L4.5 18A1.5 1.5 0 0 1 3 16.5L3 7.5A1.5 1.5 0 0 1 4.5 6ZM15.5 11L21 8L21 16L15.5 13Z",
        ),
        Glyph::Projects => (|p| &p.sys_indigo, "M12 4L21 9L12 14L3 9ZM3 14L12 19L21 14"),
        Glyph::Areas => (
            |p| &p.sys_indigo,
            "M5.5 4L9 4A1.5 1.5 0 0 1 10.5 5.5L10.5 9A1.5 1.5 0 0 1 9 10.5L5.5 10.5A1.5 1.5 0 0 1 4 9L4 5.5A1.5 1.5 0 0 1 5.5 4ZM15 4L18.5 4A1.5 1.5 0 0 1 20 5.5L20 9A1.5 1.5 0 0 1 18.5 10.5L15 10.5A1.5 1.5 0 0 1 13.5 9L13.5 5.5A1.5 1.5 0 0 1 15 4ZM5.5 13.5L9 13.5A1.5 1.5 0 0 1 10.5 15L10.5 18.5A1.5 1.5 0 0 1 9 20L5.5 20A1.5 1.5 0 0 1 4 18.5L4 15A1.5 1.5 0 0 1 5.5 13.5ZM15 13.5L18.5 13.5A1.5 1.5 0 0 1 20 15L20 18.5A1.5 1.5 0 0 1 18.5 20L15 20A1.5 1.5 0 0 1 13.5 18.5L13.5 15A1.5 1.5 0 0 1 15 13.5Z",
        ),
        Glyph::Resources => (
            |p| &p.sys_indigo,
            "M4 5L10 5L12 7L14 5L20 5L20 18L14 18L12 20L10 18L4 18ZM12 7L12 20",
        ),
        Glyph::Archive => (
            |p| &p.sys_indigo,
            "M3.5 4.5L20.5 4.5L20.5 9L3.5 9ZM5 9L5 19.5L19 19.5L19 9M10 13L14 13",
        ),
        Glyph::Folder => (
            |p| &p.sys_teal,
            "M3 18L3 6.5A1.5 1.5 0 0 1 4.5 5L9 5L11.4 7.5L19.5 7.5A1.5 1.5 0 0 1 21 9L21 18A1.5 1.5 0 0 1 19.5 19.5L4.5 19.5A1.5 1.5 0 0 1 3 18Z",
        ),
        Glyph::Repo => (
            |p| &p.sys_gray,
            "M5 6A2 2 0 1 1 9 6A2 2 0 1 1 5 6ZM5 18A2 2 0 1 1 9 18A2 2 0 1 1 5 18ZM15 8A2 2 0 1 1 19 8A2 2 0 1 1 15 8ZM7 8L7 16M17 10C17 14 7 12 7 16",
        ),
        Glyph::Drive => (
            |p| &p.sys_gray,
            "M5.5 6L18.5 6A2 2 0 0 1 20.5 8L20.5 16A2 2 0 0 1 18.5 18L5.5 18A2 2 0 0 1 3.5 16L3.5 8A2 2 0 0 1 5.5 6ZM3.5 13L20.5 13M16.5 15.6L16.51 15.6",
        ),
        Glyph::Trash => (
            |p| &p.sys_gray,
            "M4.5 6.5L19.5 6.5M9 6.5L9 4L15 4L15 6.5M6.5 6.5L7.5 20L16.5 20L17.5 6.5",
        ),
    }
}

/// The 20-pixel tile that leads a place's row.
pub fn glyph(kind: Glyph) -> gtk::DrawingArea {
    let (colour, sign) = tile_of(kind);
    kit::tile(20, colour, sign)
}

/// One row: tile, name, and an optional note at the end (a branch, "Not mounted").
pub fn row(kind: Glyph, name: &str, note: Option<&str>) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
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
        let titles: Vec<&str> = groups.iter().map(|group| group.title).collect();
        assert_eq!(titles, ["Favourites", "Documents", "Code", "Locations"]);
    }

    #[test]
    fn the_tidy_page_is_marked_as_home() {
        let temp = Temp::new("tidy");
        let found = groups(
            &Folders::find(&temp.0, |_| None),
            &[],
            vec![system()],
            Vec::new(),
        );
        let marked = |at: &Location| -> Vec<String> {
            found
                .iter()
                .flat_map(|group| &group.places)
                .filter(|place| is_current(place, at))
                .map(|place| place.name.clone())
                .collect()
        };
        assert_eq!(marked(&Location::Tidy), ["Home"]);
        assert_eq!(marked(&Location::Folder(temp.0.clone())), ["Home"]);
        assert_eq!(marked(&Location::Trash), ["Trash"]);
    }

    #[test]
    fn a_drives_row_says_its_file_system_and_the_room_left() {
        assert_eq!(
            drive_says("ext4", Some(71_000_000_000)),
            "ext4, 71.0 GB available"
        );
        assert_eq!(drive_says("vfat", None), "vfat");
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
            title: "Locations",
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
        // Its row is the marked one on the drive's page.
        assert_eq!(
            locations.places[1].location,
            Location::Volume("/org/freedesktop/UDisks2/block_devices/sdb1".to_owned())
        );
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

    /// A window on the folder `name` of the throwaway HOME, shown. The folder is made.
    fn window(name: &str) -> (Rc<Window>, PathBuf) {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp") && glib::user_data_dir().starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        let folder = home.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.SidebarTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = crate::App::new(state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(folder.clone()));
        win.window.set_default_size(1100, 640);
        win.window.present();
        spin();
        (win, folder)
    }

    fn spin() {
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while std::time::Instant::now() < end {
            context.iteration(false);
        }
    }

    fn all(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all(&widget));
            child = widget.next_sibling();
        }
        found
    }

    /// The row of the sidebar that is called `name`, if it is shown.
    fn row_named(win: &Window, name: &str) -> Option<gtk::Widget> {
        all(win.sidebar.upcast_ref()).into_iter().find(|widget| {
            widget.has_css_class("place")
                && all(widget).iter().any(|inside| {
                    inside
                        .downcast_ref::<gtk::Label>()
                        .is_some_and(|label| label.text() == name)
                })
        })
    }

    /// Drops `value` on `widget`, on its target for that type of thing.
    fn drop_value(widget: &gtk::Widget, value: glib::Value) -> bool {
        let controllers = widget.observe_controllers();
        let target = (0..controllers.n_items())
            .filter_map(|n| controllers.item(n).and_downcast::<gtk::DropTarget>())
            .find(|target| target.types().contains(&value.type_()))
            .expect("a drop target for it");
        target.emit_by_name::<bool>("drop", &[&glib::BoxedValue(value), &0.0f64, &0.0f64])
    }

    fn files(path: &Path) -> glib::Value {
        gdk::FileList::from_array(&[gio::File::for_path(path)]).to_value()
    }

    /// The labels of the menu a right click on `widget` shows.
    fn menu_of(win: &Window, widget: &gtk::Widget) -> Vec<String> {
        let controllers = widget.observe_controllers();
        let click = (0..controllers.n_items())
            .filter_map(|n| controllers.item(n).and_downcast::<gtk::GestureClick>())
            .find(|click| click.button() == gdk::BUTTON_SECONDARY)
            .expect("a right click");
        click.emit_by_name::<()>("pressed", &[&1i32, &1.0f64, &1.0f64]);
        spin();
        let popover = all(win.window.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::PopoverMenu>().ok())
            .find(|popover| popover.is_visible())
            .expect("a menu");
        let model = popover.menu_model().expect("its items");
        let labels = (0..model.n_items())
            .filter_map(|n| {
                model
                    .item_attribute_value(n, "label", None)
                    .and_then(|label| label.get::<String>())
            })
            .collect();
        popover.popdown();
        spin();
        labels
    }

    fn place(glyph: Glyph, name: &str, location: Location, kind: Kind) -> Place {
        Place {
            glyph,
            name: name.to_owned(),
            location,
            note: None,
            badge: None,
            kind,
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_drop_on_a_row_moves_and_on_the_trash_trashes() {
        let (win, folder) = window("side-drop");
        let into = folder.join("into");
        std::fs::create_dir_all(&into).unwrap();
        let (moved, binned) = (folder.join("moved.txt"), folder.join("binned.txt"));
        std::fs::write(&moved, "x").unwrap();
        std::fs::write(&binned, "x").unwrap();
        let elsewhere = Location::Recents;

        let row = place_widget(
            &win,
            place(
                Glyph::Projects,
                "into",
                Location::Folder(into.clone()),
                Kind::Standard,
            ),
            &elsewhere,
        );
        assert!(drop_value(&row, files(&moved)));
        let row = place_widget(
            &win,
            place(Glyph::Trash, "Trash", Location::Trash, Kind::Trash),
            &elsewhere,
        );
        assert!(drop_value(&row, files(&binned)));
        let trashed = glib::user_data_dir().join("Trash/files/binned.txt");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !(into.join("moved.txt").exists() && trashed.exists())
            && std::time::Instant::now() < end
        {
            spin();
        }
        assert!(into.join("moved.txt").exists() && !moved.exists());
        assert!(trashed.exists() && !binned.exists());
        win.window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn rows_have_their_menus_their_mark_and_a_removable_drive_its_eject_button() {
        let (win, folder) = window("side-menus");
        let device = "/org/freedesktop/UDisks2/block_devices/sdb1";
        let here = Location::Volume(device.to_owned());
        let drive = |name: &str, removable| {
            let mut drive = place(
                Glyph::Drive,
                name,
                Location::Folder(folder.clone()),
                Kind::Drive { removable },
            );
            drive.note = Some("ext4".to_owned());
            drive
        };
        let eject_of = |widget: &gtk::Widget| {
            all(widget)
                .into_iter()
                .find(|inside| inside.has_css_class("eject"))
        };
        let shown = |widget: gtk::Widget| {
            win.sidebar.append(&widget);
            spin();
            widget
        };

        let favourite = shown(place_widget(
            &win,
            place(
                Glyph::Folder,
                "kept",
                Location::Folder(folder.clone()),
                Kind::Favourite,
            ),
            &here,
        ));
        assert_eq!(menu_of(&win, &favourite), ["Remove from Favourites"]);
        assert!(!favourite.has_css_class("current"));

        let stick = shown(place_widget(&win, drive("Stick", true), &here));
        assert_eq!(menu_of(&win, &stick), ["Eject"]);
        let eject = eject_of(&stick).expect("an eject button");
        assert_eq!(eject.tooltip_text().as_deref(), Some("Eject"));
        // The file system is in the tooltip, not on the row.
        assert!(row_named(&win, "ext4").is_none());
        let system = shown(place_widget(&win, drive("System", false), &here));
        assert!(eject_of(&system).is_none());

        let mut waiting = place(
            Glyph::Drive,
            "Waiting",
            here.clone(),
            Kind::Unmounted {
                device: device.to_owned(),
            },
        );
        waiting.note = Some("Not mounted".to_owned());
        let waiting = shown(place_widget(&win, waiting, &here));
        assert_eq!(menu_of(&win, &waiting), ["Mount"]);
        assert!(waiting.has_css_class("current"), "marked on its page");
        assert!(row_named(&win, "Not mounted").is_some());
        win.window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_section_folds_and_favourites_are_added_moved_and_removed() {
        let (win, folder) = window("side-favourites");
        let (first, second) = (folder.join("first"), folder.join("second"));
        // From none: a fresh window starts with Home and the XDG folders.
        win.app.state.borrow_mut().favourites.clear();
        for dir in [&first, &second] {
            std::fs::create_dir_all(dir).unwrap();
            let path = dir.to_string_lossy().into_owned();
            win.sidebar
                .activate_action("win.add-favourite", Some(&path.to_variant()))
                .unwrap();
            spin();
        }
        let saved = || win.app.state.borrow().favourites.clone();
        assert_eq!(saved(), [entry::tilde(&first), entry::tilde(&second)]);

        let target = row_named(&win, "first").expect("a row for it");
        assert!(drop_value(
            &target,
            Dragged(entry::tilde(&second)).to_value()
        ));
        spin();
        assert_eq!(saved(), [entry::tilde(&second), entry::tilde(&first)]);

        let path = first.to_string_lossy().into_owned();
        win.sidebar
            .activate_action("win.remove-favourite", Some(&path.to_variant()))
            .unwrap();
        spin();
        assert_eq!(saved(), [entry::tilde(&second)]);
        assert!(row_named(&win, "first").is_none());

        let fold = || {
            win.sidebar
                .activate_action("win.toggle-section", Some(&"favourites".to_variant()))
                .unwrap();
            spin();
        };
        fold();
        assert!(row_named(&win, "second").is_none() && row_named(&win, "Home").is_none());
        fold();
        assert!(row_named(&win, "second").is_some() && row_named(&win, "Home").is_some());
        win.window.close();
    }
}
