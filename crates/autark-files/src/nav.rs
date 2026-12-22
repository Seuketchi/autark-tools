//! Navigation: where a window is (`Location`), the way back and forward, going up and home, Go to Folder, the
//! path bar in the toolbar, and new and closed windows.

use std::cell::{Cell, RefCell};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::menus::{self, Ctx, Section};
use crate::window::{Mode, Window};
use crate::{drives, edit, entry, inbox, listing, sidebar, speak};

#[derive(Clone, PartialEq, Debug)]
pub enum Location {
    Folder(PathBuf),
    Trash,
    /// Recently used files (`recents::items`).
    Recents,
    /// `folder` as it was: inside a snapshot mounted at `root`, which shows as `label` ("Yesterday, 14:00").
    /// Nothing in it can be changed.
    #[allow(dead_code, reason = "opened by the timeline (M7-03)")]
    Past {
        root: PathBuf,
        folder: PathBuf,
        label: String,
    },
}

impl Location {
    /// A place nothing can be made, pasted or dropped in: the Trash, Recents, the past, and folders the user can't
    /// write to. The context menu leaves out its edit sections.
    pub fn read_only(&self) -> bool {
        match self {
            Location::Folder(path) => !writable(path),
            Location::Trash | Location::Recents | Location::Past { .. } => true,
        }
    }

    /// The location one level up, staying inside a snapshot.
    pub fn parent(&self) -> Option<Location> {
        match self {
            Location::Folder(path) => path.parent().map(|up| Location::Folder(up.to_path_buf())),
            Location::Past {
                root,
                folder,
                label,
            } if folder != root => folder.parent().map(|up| Location::Past {
                root: root.clone(),
                folder: up.to_path_buf(),
                label: label.clone(),
            }),
            _ => None,
        }
    }
}

/// Whether the user may make things in `path`, as `access(2)` says.
fn writable(path: &Path) -> bool {
    gio::File::for_path(path)
        .query_info(
            gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE,
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .is_ok_and(|info| info.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE))
}

/// The window's actions that change what is in the folder shown. In the past and in a folder the user can't write
/// to they are switched off, so a key or a shortcut can't run them either. Copying out stays.
const CHANGES: &[&str] = &[
    "new-folder",
    "rename",
    "cut",
    "paste",
    "trash",
    "delete-now",
    "duplicate",
    "compress",
    "compress-tar",
    "extract-here",
    "hide-items",
    "unhide-items",
];

/// Whether the window's `action` may run at `location`. Only the past and folders the user can't write to refuse
/// changes; Recents and the Trash have their own rules in their menus.
pub fn allowed(action: &str, location: &Location) -> bool {
    let fixed = match location {
        Location::Past { .. } => true,
        Location::Folder(path) => !writable(path),
        Location::Trash | Location::Recents => false,
    };
    !(fixed && CHANGES.contains(&action))
}

/// Switches the changing actions off or on for where the window is now.
fn lock_changes(win: &Window) {
    let location = win.location.borrow().clone();
    for name in CHANGES {
        // FILES-08's actions may not be there yet.
        if let Some(action) = win
            .window
            .lookup_action(name)
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(allowed(name, &location));
        }
    }
}

pub const ACTIONS: &[&str] = &[
    "back",
    "forward",
    "up",
    "home",
    "go-to",
    "go",
    "show-in-folder",
    "new-window",
    "close",
];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[
    ("new-window", &["<Control>n"]),
    ("close", &["<Control>w"]),
    ("back", &["<Alt>Left", "<Control>bracketleft"]),
    ("forward", &["<Alt>Right", "<Control>bracketright"]),
    ("up", &["<Alt>Up"]),
    ("home", &["<Alt>Home"]),
    ("go-to", &["<Control>l", "<Control><Shift>g"]),
];
pub const KEYS: &[(&str, &str)] = &[("BackSpace", "back")];

/// Alt and an arrow move around even where the focus is on the grid or the list, which would otherwise take them.
const FIRST: &[(&str, &str)] = &[
    ("<Alt>Left", "back"),
    ("<Alt>Right", "forward"),
    ("<Alt>Up", "up"),
    ("<Alt>Home", "home"),
];

/// How many places the back and forward lists offer.
const LISTED: usize = 12;

/// Where a window has been, and where it was before going back.
#[derive(Default, Debug)]
struct History {
    back: Vec<Location>,
    forward: Vec<Location>,
}

impl History {
    /// Leaving `from` for somewhere new: `from` is the way back, and the way forward is gone.
    fn visit(&mut self, from: Location) {
        self.back.push(from);
        self.forward.clear();
    }

    /// Moves `steps` back (negative) or forward (positive) from `from`, giving where that is.
    fn step(&mut self, from: Location, steps: isize) -> Option<Location> {
        let (taken, other) = if steps < 0 {
            (&mut self.back, &mut self.forward)
        } else {
            (&mut self.forward, &mut self.back)
        };
        let count = steps.unsigned_abs();
        if count == 0 || count > taken.len() {
            return None;
        }
        other.push(from);
        for _ in 1..count {
            let passed = taken.pop()?;
            other.push(passed);
        }
        taken.pop()
    }
}

#[derive(Default)]
struct Part {
    history: RefCell<History>,
    /// Set while navigating, so clearing the search box doesn't reload twice.
    navigating: Cell<bool>,
    /// Where the path bar's "…" leads, for `nav.crumb(i)`.
    folded: RefCell<Vec<Location>>,
}

pub fn install(win: &Rc<Window>) {
    win.add_action("show-in-folder", show_in_folder);
    win.add_action("back", |this| step(this, -1));
    win.add_action("forward", |this| step(this, 1));
    win.add_action("up", go_up);
    win.add_action("home", |this| {
        go(this, Location::Folder(glib::home_dir()), true)
    });
    win.add_action("go-to", go_to);
    win.add_action("new-window", |this| {
        if let Some(app) = this.window.application() {
            Window::new(&app, &this.app, this.location.borrow().clone())
                .window
                .present();
        }
    });
    win.add_action("close", |this| this.window.close());
    win.add_path_action("go", |this, path| {
        go(this, Location::Folder(PathBuf::from(path)), true)
    });

    // The back and forward lists step through `nav.step(n)`, which isn't a command of its own.
    let steps = gio::SimpleActionGroup::new();
    let action = gio::SimpleAction::new("step", Some(glib::VariantTy::INT32));
    let me = win.me.clone();
    action.connect_activate(move |_, parameter| {
        if let (Some(this), Some(steps)) = (me.upgrade(), parameter.and_then(|p| p.get::<i32>())) {
            step(&this, steps as isize);
        }
    });
    steps.add_action(&action);
    let action = gio::SimpleAction::new("crumb", Some(glib::VariantTy::INT32));
    let me = win.me.clone();
    action.connect_activate(move |_, parameter| {
        let (Some(this), Some(at)) = (me.upgrade(), parameter.and_then(|p| p.get::<i32>())) else {
            return;
        };
        let to = this
            .part::<Part>()
            .folded
            .borrow()
            .get(at as usize)
            .cloned();
        if let Some(to) = to {
            go(&this, to, true);
        }
    });
    steps.add_action(&action);
    win.window.insert_action_group("nav", Some(&steps));

    let me = win.me.clone();
    win.back.connect_clicked(move |_| {
        if let Some(this) = me.upgrade() {
            step(&this, -1);
        }
    });
    history_menu(win, &win.back, -1);
    history_menu(win, &win.forward, 1);

    let keys = gtk::ShortcutController::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    for (trigger, action) in FIRST {
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string(trigger),
            Some(gtk::NamedAction::new(&format!("win.{action}"))),
        ));
    }
    win.window.add_controller(keys);
}

pub fn menu(_win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    let show = ctx.section == Section::Place
        && ctx.location != Location::Trash
        && ctx.selected.len() == 1
        && ctx.searching;
    show.then(|| {
        let menu = gio::Menu::new();
        menu.append(Some("Show in Folder"), Some("win.show-in-folder"));
        menu
    })
}

pub fn go(win: &Window, location: Location, remember: bool) {
    let part = win.part::<Part>();
    let current = win.location.borrow().clone();
    if remember && current != location {
        part.history.borrow_mut().visit(current);
    }
    arrive(win, location);
}

/// Shows `location` without touching the history.
fn arrive(win: &Window, location: Location) {
    // A rename begun here doesn't follow the window elsewhere.
    edit::cancel_rename(win);
    let part = win.part::<Part>();
    part.navigating.set(true);
    win.search.set_text("");
    part.navigating.set(false);
    win.location.replace(location);
    lock_changes(win);
    listing::watch(win);
    refresh_toolbar(win);
    sidebar::refresh(win);
    listing::reload(win);
    win.focus_view();
    if let Mode::Pick(pick) = &win.mode {
        pick.moved(win);
        listing::when_listed(win, Window::focus_empty_view);
    }
}

/// Whether the window is on its way somewhere (the search box is being cleared for it).
pub fn navigating(win: &Window) -> bool {
    win.part::<Part>().navigating.get()
}

/// Goes `steps` back (negative) or forward (positive) through the history.
fn step(win: &Window, steps: isize) {
    let current = win.location.borrow().clone();
    let to = win.part::<Part>().history.borrow_mut().step(current, steps);
    if let Some(to) = to {
        arrive(win, to);
    }
}

fn go_up(win: &Window) {
    let up = win.location.borrow().parent();
    if let Some(up) = up {
        go(win, up, true);
    }
}

fn show_in_folder(win: &Window) {
    let Some(entry) = win.selected().into_iter().next() else {
        return;
    };
    let Some(parent) = entry.path.parent() else {
        return;
    };
    go(win, Location::Folder(parent.to_path_buf()), true);
    listing::select_paths(win, &[entry.path]);
}

/// A right click on the back or forward button lists the places that way, nearest first.
fn history_menu(win: &Window, button: &gtk::Button, direction: isize) {
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let me = win.me.clone();
    click.connect_pressed(move |gesture, _, x, y| {
        let (Some(this), Some(widget)) = (me.upgrade(), gesture.widget()) else {
            return;
        };
        let menu = gio::Menu::new();
        {
            let part = this.part::<Part>();
            let history = part.history.borrow();
            let places = if direction < 0 {
                &history.back
            } else {
                &history.forward
            };
            for (n, place) in places.iter().rev().take(LISTED).enumerate() {
                let item = gio::MenuItem::new(Some(&title(place)), None);
                let steps = (n as i32 + 1) * direction as i32;
                item.set_action_and_target_value(Some("nav.step"), Some(&steps.to_variant()));
                menu.append_item(&item);
            }
        }
        if menu.n_items() > 0 {
            menus::popup(&this, &menu, &widget, x, y);
        }
    });
    button.add_controller(click);
}

/// One step of the path bar: its name, and where clicking it goes.
#[derive(Clone, PartialEq, Debug)]
struct Crumb {
    name: String,
    to: Option<Location>,
}

/// The path bar for `location`: from Home when it is in the home folder, else from the system disk, `system`.
fn crumbs(location: &Location, home: &Path, system: &str) -> Vec<Crumb> {
    let named = |name: &str| Crumb {
        name: name.to_owned(),
        to: None,
    };
    match location {
        Location::Trash => vec![named("Trash")],
        Location::Recents => vec![named("Recents")],
        Location::Folder(path) => {
            let (start, name, rest) = match path.strip_prefix(home) {
                Ok(rest) => (home.to_path_buf(), "Home", rest),
                Err(_) => (
                    PathBuf::from("/"),
                    system,
                    path.strip_prefix("/").unwrap_or(path),
                ),
            };
            let mut shown = steps(start, name, rest, Location::Folder);
            // Downloads is the Inbox here; on disk it keeps its name.
            if let Some(inbox) = inbox::folder() {
                for crumb in &mut shown {
                    if crumb.to == Some(Location::Folder(inbox.clone())) {
                        crumb.name = "Inbox".to_owned();
                    }
                }
            }
            shown
        }
        Location::Past {
            root,
            folder,
            label,
        } => {
            let rest = folder.strip_prefix(root).unwrap_or(Path::new(""));
            steps(root.clone(), label, rest, |folder| Location::Past {
                root: root.clone(),
                folder,
                label: label.clone(),
            })
        }
    }
}

/// The crumbs from `start`, named `name`, down through each part of `rest`.
fn steps(start: PathBuf, name: &str, rest: &Path, at: impl Fn(PathBuf) -> Location) -> Vec<Crumb> {
    let mut path = start;
    let mut out = vec![Crumb {
        name: name.to_owned(),
        to: Some(at(path.clone())),
    }];
    for part in rest.iter() {
        path.push(part);
        out.push(Crumb {
            name: part.to_string_lossy().into_owned(),
            to: Some(at(path.clone())),
        });
    }
    out
}

/// The name a location goes by: the last crumb of its path bar.
fn title(location: &Location) -> String {
    crumbs(location, &glib::home_dir(), &drives::system_name())
        .pop()
        .map_or_else(|| "Files".to_owned(), |crumb| crumb.name)
}

/// The most crumbs the path bar shows before it folds the middle ones into "…".
const SHOWN: usize = 5;

/// What the path bar shows of `count` crumbs: all of them, or the first, "…" for the middle, and the last three.
#[derive(PartialEq, Debug)]
enum Shown {
    Crumb(usize),
    Folded(std::ops::Range<usize>),
}

fn collapse(count: usize) -> Vec<Shown> {
    if count <= SHOWN {
        return (0..count).map(Shown::Crumb).collect();
    }
    let tail = SHOWN - 2;
    let mut shown = vec![Shown::Crumb(0), Shown::Folded(1..count - tail)];
    shown.extend((count - tail..count).map(Shown::Crumb));
    shown
}

fn refresh_toolbar(win: &Window) {
    {
        let part = win.part::<Part>();
        let history = part.history.borrow();
        win.back.set_sensitive(!history.back.is_empty());
        win.forward.set_sensitive(!history.forward.is_empty());
    }
    win.empty_trash.set_visible(win.in_trash());
    while let Some(child) = win.crumbs.first_child() {
        win.crumbs.remove(&child);
    }
    let location = win.location.borrow().clone();
    let all = crumbs(&location, &glib::home_dir(), &drives::system_name());
    // A dialog keeps the title it was asked for.
    let own = match &win.mode {
        Mode::Pick(pick) => pick.title(),
        Mode::Browse => None,
    };
    win.window.set_title(Some(
        own.unwrap_or_else(|| all.last().map_or("Files", |crumb| crumb.name.as_str())),
    ));
    let last = all.len().saturating_sub(1);
    for (n, shown) in collapse(all.len()).into_iter().enumerate() {
        if n > 0 {
            let separator = gtk::Label::new(Some("›"));
            separator.add_css_class("separator");
            win.crumbs.append(&separator);
        }
        match shown {
            Shown::Crumb(at) => {
                let crumb = gtk::Button::with_label(&all[at].name);
                crumb.add_css_class("crumb");
                if at == last {
                    crumb.add_css_class("current");
                    speak::describe(&crumb, "Current folder");
                } else if let Some(to) = all[at].to.clone() {
                    let me = win.me.clone();
                    crumb.connect_clicked(move |_| {
                        if let Some(this) = me.upgrade() {
                            go(&this, to.clone(), true);
                        }
                    });
                }
                win.crumbs.append(&crumb);
            }
            Shown::Folded(range) => win.crumbs.append(&folded(win, &all[range])),
        }
    }
}

/// "…" for the middle of a long path, listing those folders when clicked.
fn folded(win: &Window, hidden: &[Crumb]) -> gtk::Button {
    let button = gtk::Button::with_label("…");
    button.add_css_class("crumb");
    let hidden_names = hidden
        .iter()
        .map(|crumb| crumb.name.as_str())
        .collect::<Vec<_>>()
        .join(" › ");
    button.set_tooltip_text(Some(&hidden_names));
    // "…" says nothing aloud.
    speak::name(&button, "Folders in between");
    speak::describe(&button, &hidden_names);
    // Each crumb keeps its own location, so a folder in the past opens in the past.
    let menu = gio::Menu::new();
    let mut folded = Vec::new();
    for crumb in hidden {
        if let Some(to) = &crumb.to {
            let item = gio::MenuItem::new(Some(&crumb.name), None);
            item.set_action_and_target_value(
                Some("nav.crumb"),
                Some(&(folded.len() as i32).to_variant()),
            );
            menu.append_item(&item);
            folded.push(to.clone());
        }
    }
    win.part::<Part>().folded.replace(folded);
    let me = win.me.clone();
    button.connect_clicked(move |button| {
        let Some(this) = me.upgrade() else {
            return;
        };
        if menu.n_items() > 0 {
            let height = f64::from(button.height());
            menus::popup(&this, &menu, button.upcast_ref(), 0.0, height);
        }
    });
    button
}

/// The folder typed into Go to Folder: `~` is home, and a relative path is taken from `here`.
fn typed(text: &str, home: &Path, here: &Path) -> Option<PathBuf> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let path = match text.strip_prefix('~') {
        Some("") => home.to_path_buf(),
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ if text.starts_with('/') => PathBuf::from(text),
        _ => here.join(text),
    };
    // "a/../b" means b, and "." means where it is, without asking the disk.
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other),
        }
    }
    Some(clean)
}

/// Completes the last part of `text` to the folders that start with it: as far as they all agree, and with a "/"
/// once there is only one. Folders starting with "." count only when the part does.
fn complete(text: &str, home: &Path, here: &Path) -> Option<String> {
    let (folder_text, start) = match text.rfind('/') {
        Some(at) => (&text[..=at], &text[at + 1..]),
        None if text == "~" => return Some("~/".to_owned()),
        None => ("", text),
    };
    let folder = if folder_text.is_empty() {
        here.to_path_buf()
    } else {
        typed(folder_text, home, here)?
    };
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|item| item.path().is_dir())
        .filter_map(|item| item.file_name().into_string().ok())
        .filter(|name| start.starts_with('.') || !name.starts_with('.'))
        .collect();
    names.sort();
    let mut matching: Vec<&String> = names
        .iter()
        .filter(|name| name.starts_with(start))
        .collect();
    if matching.is_empty() {
        let lower = start.to_lowercase();
        matching = names
            .iter()
            .filter(|name| name.to_lowercase().starts_with(&lower))
            .collect();
    }
    let first = matching.first()?;
    let mut shared = first.len();
    for name in &matching[1..] {
        shared = first
            .char_indices()
            .zip(name.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((at, a), _)| at + a.len_utf8())
            .min(shared);
    }
    // Names that differ only in case may agree on less than was typed: then leave the text as it is.
    if first[..shared].chars().count() < start.chars().count() {
        return None;
    }
    let mut out = format!("{folder_text}{}", &first[..shared]);
    if matching.len() == 1 {
        out.push('/');
    }
    Some(out)
}

/// Go to Folder: a path entry over the path bar, starting from where the window is. Tab completes, Enter goes,
/// Escape or leaving it puts the path bar back.
pub(crate) fn go_to(win: &Window) {
    if win
        .crumbs
        .first_child()
        .and_downcast::<gtk::Entry>()
        .is_some()
    {
        return;
    }
    while let Some(child) = win.crumbs.first_child() {
        win.crumbs.remove(&child);
    }
    let start = match win.folder() {
        Some(folder) if folder == Path::new("/") => "/".to_owned(),
        Some(folder) => format!("{}/", entry::tilde(&folder)),
        None => "~/".to_owned(),
    };
    let field = gtk::Entry::builder()
        .text(&start)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .placeholder_text("Go to folder, such as ~/Documents")
        .build();
    field.add_css_class("go-to");
    speak::name(&field, "Go to folder");
    win.crumbs.append(&field);
    // All of it chosen, so typing a new path replaces it and an arrow key keeps it.
    field.grab_focus();
    field.select_region(0, -1);

    let me = win.me.clone();
    field.connect_activate(move |field| {
        let Some(this) = me.upgrade() else {
            return;
        };
        let here = this.folder().unwrap_or_else(glib::home_dir);
        let text = field.text();
        let Some(path) = typed(&text, &glib::home_dir(), &here) else {
            return;
        };
        if path.is_dir() {
            go(&this, Location::Folder(path), true);
        } else if let (true, Some(parent)) = (path.exists(), path.parent()) {
            go(&this, Location::Folder(parent.to_path_buf()), true);
            listing::select_paths(&this, &[path]);
        } else {
            field.add_css_class("error");
            listing::say(
                &this,
                &format!("There's no folder “{}”", entry::tilde(&path)),
                None,
            );
        }
    });

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (me, typing) = (win.me.clone(), field.clone());
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(this) = me.upgrade() else {
            return glib::Propagation::Proceed;
        };
        match key {
            gdk::Key::Escape => {
                refresh_toolbar(&this);
                this.focus_view();
                glib::Propagation::Stop
            }
            gdk::Key::Tab => {
                let here = this.folder().unwrap_or_else(glib::home_dir);
                if let Some(done) = complete(&typing.text(), &glib::home_dir(), &here) {
                    typing.set_text(&done);
                    typing.set_position(-1);
                }
                glib::Propagation::Stop
            }
            _ => {
                typing.remove_css_class("error");
                glib::Propagation::Proceed
            }
        }
    });
    field.add_controller(keys);

    // Clicking elsewhere puts the path bar back, once the click is over.
    let focus = gtk::EventControllerFocus::new();
    let me = win.me.clone();
    focus.connect_leave(move |focus| {
        let (Some(field), me) = (focus.widget(), me.clone()) else {
            return;
        };
        glib::idle_add_local_once(move || {
            if let Some(this) = me.upgrade() {
                let still = field.parent().is_some_and(|parent| parent == this.crumbs);
                if still && !field.has_focus() {
                    refresh_toolbar(&this);
                }
            }
        });
    });
    field.add_controller(focus);
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("autark-files-nav-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn folder(path: &str) -> Location {
        Location::Folder(PathBuf::from(path))
    }

    fn past(folder: &str) -> Location {
        Location::Past {
            root: PathBuf::from("/snap/1"),
            folder: PathBuf::from(folder),
            label: "Yesterday".to_owned(),
        }
    }

    fn names(crumbs: &[Crumb]) -> Vec<&str> {
        crumbs.iter().map(|crumb| crumb.name.as_str()).collect()
    }

    #[test]
    fn the_trash_recents_and_the_past_are_read_only_and_writable_folders_are_not() {
        assert!(Location::Trash.read_only());
        assert!(Location::Recents.read_only());
        assert!(past("/snap/1/a").read_only());
        let temp = Temp::new("writable");
        assert!(!Location::Folder(temp.0.clone()).read_only());
    }

    #[test]
    fn a_folder_one_cannot_write_to_is_read_only() {
        if std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0) {
            return; // root writes anywhere
        }
        let temp = Temp::new("locked");
        std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert!(Location::Folder(temp.0.clone()).read_only());
        assert!(Location::Folder(temp.0.join("gone")).read_only());
    }

    #[test]
    fn back_and_forward_retrace_the_way() {
        let mut history = History::default();
        history.visit(folder("/a"));
        history.visit(folder("/b"));
        // At /c, having come from /a by /b.
        assert_eq!(history.step(folder("/c"), -1), Some(folder("/b")));
        assert_eq!(history.step(folder("/b"), -1), Some(folder("/a")));
        assert_eq!(history.step(folder("/a"), -1), None);
        assert_eq!(history.step(folder("/a"), 1), Some(folder("/b")));
        assert_eq!(history.step(folder("/b"), 1), Some(folder("/c")));
        assert_eq!(history.step(folder("/c"), 1), None);
        // Two back at once, then somewhere new: the way forward is gone.
        assert_eq!(history.step(folder("/c"), -2), Some(folder("/a")));
        assert_eq!(history.forward, [folder("/c"), folder("/b")]);
        history.visit(folder("/a"));
        assert!(history.forward.is_empty());
        assert_eq!(history.back, [folder("/a")]);
        assert_eq!(history.step(folder("/d"), -5), None);
        assert_eq!(history.step(folder("/d"), 0), None);
    }

    #[test]
    fn up_stays_inside_a_snapshot() {
        assert_eq!(folder("/a/b").parent(), Some(folder("/a")));
        assert_eq!(folder("/").parent(), None);
        assert_eq!(past("/snap/1/a").parent(), Some(past("/snap/1")));
        assert_eq!(past("/snap/1").parent(), None);
        assert_eq!(Location::Trash.parent(), None);
    }

    #[test]
    fn the_path_bar_shows_the_whole_path_from_home_or_the_system_disk() {
        let home = Path::new("/home/me");
        let deep = crumbs(&folder("/home/me/a/b/c/d/e"), home, "Autark");
        assert_eq!(names(&deep), ["Home", "a", "b", "c", "d", "e"]);
        assert_eq!(deep[2].to, Some(folder("/home/me/a/b")));
        assert_eq!(
            names(&crumbs(&folder("/home/me"), home, "Autark")),
            ["Home"]
        );
        let outside = crumbs(&folder("/usr/share/doc/x/y"), home, "Autark");
        assert_eq!(names(&outside), ["Autark", "usr", "share", "doc", "x", "y"]);
        assert_eq!(outside[0].to, Some(folder("/")));
        assert_eq!(names(&crumbs(&folder("/"), home, "Autark")), ["Autark"]);
        assert_eq!(names(&crumbs(&Location::Trash, home, "Autark")), ["Trash"]);
        let then = crumbs(&past("/snap/1/Documents/notes"), home, "Autark");
        assert_eq!(names(&then), ["Yesterday", "Documents", "notes"]);
        assert_eq!(then[0].to, Some(past("/snap/1")));
    }

    #[test]
    fn a_long_path_folds_its_middle() {
        assert_eq!(collapse(1), [Shown::Crumb(0)]);
        assert_eq!(collapse(5).len(), 5);
        assert_eq!(
            collapse(8),
            [
                Shown::Crumb(0),
                Shown::Folded(1..5),
                Shown::Crumb(5),
                Shown::Crumb(6),
                Shown::Crumb(7),
            ]
        );
    }

    #[test]
    fn a_typed_path_knows_home_and_where_it_is() {
        let (home, here) = (Path::new("/home/me"), Path::new("/srv/www"));
        assert_eq!(typed("~", home, here), Some(PathBuf::from("/home/me")));
        assert_eq!(
            typed(" ~/Odd/ ", home, here),
            Some(PathBuf::from("/home/me/Odd"))
        );
        assert_eq!(typed("/etc", home, here), Some(PathBuf::from("/etc")));
        assert_eq!(
            typed("site", home, here),
            Some(PathBuf::from("/srv/www/site"))
        );
        assert_eq!(
            typed("../logs/./a", home, here),
            Some(PathBuf::from("/srv/logs/a"))
        );
        assert_eq!(
            typed("~other", home, here),
            Some(PathBuf::from("/srv/www/~other"))
        );
        assert_eq!(typed("  ", home, here), None);
    }

    #[test]
    fn changes_are_refused_in_the_past_and_where_one_cannot_write() {
        let temp = Temp::new("changes");
        let open = Location::Folder(temp.0.clone());
        for action in [
            "rename",
            "trash",
            "new-folder",
            "paste",
            "compress",
            "extract-here",
            "copy",
        ] {
            assert!(allowed(action, &open), "{action} in a writable folder");
        }
        for action in [
            "rename",
            "trash",
            "delete-now",
            "duplicate",
            "cut",
            "paste",
            "hide-items",
        ] {
            assert!(!allowed(action, &past("/snap/1/a")), "{action} in the past");
        }
        assert!(allowed("copy", &past("/snap/1/a")));
        assert!(allowed("show-hidden", &past("/snap/1/a")));
        // Recents shows files from writable folders: they can still be trashed and renamed.
        assert!(allowed("trash", &Location::Recents));
        assert!(allowed("rename", &Location::Recents));
        if std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0) {
            return; // root writes anywhere
        }
        std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert!(!allowed("rename", &open));
        assert!(!allowed("new-folder", &open));
        assert!(allowed("copy", &open));
    }

    #[test]
    fn completion_keeps_what_was_typed_when_names_differ_only_in_case() {
        let temp = Temp::new("case");
        for dir in ["Abc", "abd"] {
            std::fs::create_dir_all(temp.0.join(dir)).unwrap();
        }
        assert_eq!(complete("~/AB", &temp.0, &temp.0), None);
        assert_eq!(
            complete("~/abc", &temp.0, &temp.0).as_deref(),
            Some("~/Abc/")
        );
    }

    #[test]
    fn completion_finishes_folder_names() {
        let temp = Temp::new("complete");
        let home = &temp.0;
        for dir in [
            "Documents",
            "Downloads",
            "Odd",
            ".config",
            "code/app",
            "code/app-feature",
        ] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        std::fs::write(home.join("Ocean.txt"), "").unwrap();
        let here = home.join("code");
        assert_eq!(complete("~", home, &here).as_deref(), Some("~/"));
        assert_eq!(complete("~/O", home, &here).as_deref(), Some("~/Odd/"));
        assert_eq!(complete("~/D", home, &here).as_deref(), Some("~/Do"));
        assert_eq!(
            complete("~/doc", home, &here).as_deref(),
            Some("~/Documents/")
        );
        assert_eq!(complete("~/.c", home, &here).as_deref(), Some("~/.config/"));
        assert_eq!(complete("~/", home, &here).as_deref(), Some("~/"));
        assert_eq!(complete("ap", home, &here).as_deref(), Some("app"));
        assert_eq!(complete("~/Z", home, &here), None);
        assert_eq!(complete("~/nowhere/x", home, &here), None);
    }
}
