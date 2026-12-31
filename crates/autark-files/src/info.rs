//! The info pane: what is picked, its picture, what it is, when it changed, where it is, and what can be done
//! with it. Text files show their first lines. It opens when something is picked, its button keeps it shut, and
//! it keeps off the Trash, which has its own list and bar. Get Info is a card over the window.

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::dialog;
use crate::entry::{self, Entry};
use crate::icons;
use crate::listing;
use crate::menus::Ctx;
use crate::speak;
use crate::thumbnails::Thumbnails;
use crate::window::{self, Window};

pub const ACTIONS: &[&str] = &["get-info", "toggle-info"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[
    ("get-info", &["<Control>i"]),
    ("toggle-info", &["<Control><Alt>i"]),
];
pub const KEYS: &[(&str, &str)] = &[];

/// The pane is built with the window (`Info::new`) and follows the selection (`Info::show`).
/// Here are Get Info and the toggle that shows and hides the pane.
pub fn install(win: &Rc<Window>) {
    win.add_action("get-info", get_info);
    // Shown or hidden as it was last left.
    let shown = !win.app.state.borrow().hide_info;
    place(win, shown);
    let toggle = gio::SimpleAction::new_stateful("toggle-info", None, &shown.to_variant());
    let me = win.me.clone();
    toggle.connect_change_state(move |action, state| {
        let shown = state.and_then(|state| state.get::<bool>()).unwrap_or(true);
        action.set_state(&shown.to_variant());
        if let Some(this) = me.upgrade() {
            place(&this, shown);
            let mut saved = this.app.state.borrow_mut();
            saved.hide_info = !shown;
            saved.save();
            drop(saved);
            // A hidden pane isn't kept up to date, so it catches up as it shows.
            if shown {
                this.info.show_now(&this.selected());
            }
        }
    });
    win.window.add_action(&toggle);

    // The button is lit while the pane is on screen, so not while nothing is picked.
    let button = win.info_toggle.clone();
    let lit = move |pane: &gtk::Box| {
        if pane.get_visible() {
            button.remove_css_class("idle");
        } else {
            button.add_css_class("idle");
        }
    };
    lit(&win.info.root);
    win.info.root.connect_visible_notify(lit);

    let me = win.me.clone();
    win.search.connect_changed(move |search| {
        if let Some(this) = me.upgrade() {
            this.info.searching(!search.text().trim().is_empty());
        }
    });
}

/// Shows or hides the pane, which sits in a scrolled window of its own.
fn place(win: &Window, shown: bool) {
    if let Some(holder) = win.info.root.ancestor(gtk::ScrolledWindow::static_type()) {
        // A window too narrow for it keeps it away whatever was chosen; the choice stays.
        holder.set_visible(shown && win.room.get().info);
    }
}

/// The window's width changed what there is room for: puts the pane as the user left it, if it fits.
pub fn fit(win: &Window) {
    if win.mode.picks() {
        return;
    }
    let shown = !win.app.state.borrow().hide_info;
    place(win, shown);
    if shown && win.room.get().info {
        win.info.show_now(&win.selected());
    }
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// `O_NONBLOCK` on Linux: opening a FIFO for reading then doesn't wait for a writer.
const O_NONBLOCK: i32 = 0o4000;

/// Up to `max` bytes from the start of the regular file at `path`, for a preview. Meant to run off
/// the main thread, but it can't block either way: it checks that the path is a regular file
/// before opening it, opens it non-blocking, and checks again on what it has opened (the name may
/// have been swapped for a FIFO in between).
pub fn read_start(path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    let not_regular = || std::io::Error::other("not a regular file");
    if !std::fs::metadata(path)?.is_file() {
        return Err(not_regular());
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(not_regular());
    }
    let mut bytes = Vec::new();
    file.take(max as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// What is inside a folder, found without opening any file.
#[derive(Debug, PartialEq)]
pub struct Summary {
    /// The items in it, without the hidden ones.
    pub items: usize,
    /// What the files in it and under it add up to.
    pub bytes: u64,
    /// Everything was counted, rather than stopping at the budget.
    pub complete: bool,
}

/// How many entries a folder's summary looks at before it gives up and says "more than".
/// The pane's width, as drawn.
pub(crate) const WIDTH: i32 = 264;
/// Where the picture goes in the pane: the room it has, and the most it takes of it.
const ART_HEIGHT: i32 = 168;
const ART_WIDTH: i32 = 224;
const ART_HIGHEST: i32 = 160;
/// A folder's picture: its 88 by 66, with the room `icons` leaves under it.
const FOLDER: (i32, i32) = (88, 69);
/// Get Info's card: its width, and the space inside its edge.
const CARD_WIDTH: i32 = 420;
const CARD_PADDING: i32 = 20;
/// The close button's sign, on the 24 grid.
const CROSS: &str = "M6.5 6.5L17.5 17.5M17.5 6.5L6.5 17.5";

const SUMMARY_BUDGET: usize = 20_000;

/// Counts the items of `dir` and adds up its size, looking at no more than `budget` entries and
/// never following a link, opening a file or going into another disk mounted inside it.
pub fn summarize(dir: &Path, budget: usize) -> Option<Summary> {
    let mut summary = Summary {
        items: 0,
        bytes: 0,
        complete: true,
    };
    let mut left = budget;
    let disk = dir.metadata().ok()?.dev();
    let mut folders = vec![(dir.to_path_buf(), true)];
    while let Some((folder, top)) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(_) if top => return None,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if left == 0 {
                summary.complete = false;
                return Some(summary);
            }
            left -= 1;
            if top && !entry.file_name().to_string_lossy().starts_with('.') {
                summary.items += 1;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                // A mount inside the folder (a network share, another disk) isn't part of it.
                if entry
                    .metadata()
                    .is_ok_and(|metadata| metadata.dev() == disk)
                {
                    folders.push((entry.path(), false));
                }
            } else if kind.is_file()
                && let Ok(metadata) = entry.metadata()
            {
                summary.bytes += metadata.len();
            }
        }
    }
    Some(summary)
}

/// "Folder, 12 items, 3.4 MB".
fn folder_label(summary: &Summary) -> String {
    let items = match summary.items {
        1 => "1 item".to_owned(),
        n => format!("{} items", entry::count(n)),
    };
    let more = if summary.complete { "" } else { "more than " };
    format!("Folder, {items}, {more}{}", entry::size(summary.bytes))
}

/// How much of a text file the preview reads.
const PREVIEW_BYTES: usize = 2048;
const PREVIEW_LINES: usize = 14;

#[derive(Clone)]
pub struct Info {
    pub root: gtk::Box,
    art: gtk::Box,
    pub name: gtk::Label,
    kind: gtk::Label,
    buttons: gtk::Box,
    pub open: gtk::Button,
    /// Quick Look, or Show in Folder for what a search found.
    second: gtk::Button,
    details: gtk::Box,
    preview: gtk::Label,
    thumbnails: Thumbnails,
    /// Counts up with each selection shown, so a preview or a count that arrives late for an
    /// earlier one is left alone.
    generation: Rc<Cell<u64>>,
    /// The pane on its way in (see `open_later`).
    opening: Rc<Cell<Option<glib::SourceId>>>,
    /// Set while the view shows the file large itself (see `keep_shut`).
    shut: Rc<Cell<bool>>,
}

impl Info {
    pub fn new(thumbnails: Thumbnails) -> Self {
        let art = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        art.set_size_request(-1, ART_HEIGHT);
        let name = gtk::Label::builder()
            .justify(gtk::Justification::Center)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(22)
            .build();
        name.add_css_class("info-name");
        let kind = gtk::Label::builder()
            .justify(gtk::Justification::Center)
            .wrap(true)
            .max_width_chars(28)
            .build();
        kind.add_css_class("info-kind");
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.append(&name);
        words.append(&kind);
        let open = gtk::Button::with_label("Open");
        open.add_css_class("open");
        open.add_css_class("primary");
        let second = gtk::Button::new();
        second.add_css_class("second");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::Center);
        buttons.append(&open);
        buttons.append(&second);
        let details = gtk::Box::new(gtk::Orientation::Vertical, 8);
        details.add_css_class("details");
        let preview = gtk::Label::builder()
            .xalign(0.0)
            .yalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(28)
            .build();
        preview.add_css_class("preview");

        let root = gtk::Box::new(gtk::Orientation::Vertical, 14);
        root.add_css_class("info");
        root.set_size_request(WIDTH, -1);
        root.set_hexpand(false);
        root.set_visible(false);
        for widget in [
            art.upcast_ref::<gtk::Widget>(),
            words.upcast_ref(),
            buttons.upcast_ref(),
            details.upcast_ref(),
            preview.upcast_ref(),
        ] {
            root.append(widget);
        }
        let info = Self {
            root,
            art,
            name,
            kind,
            buttons,
            open,
            second,
            details,
            preview,
            thumbnails,
            generation: Rc::new(Cell::new(0)),
            opening: Rc::default(),
            shut: Rc::default(),
        };
        info.searching(false);
        info
    }

    /// Whether the pane is up to be filled: left open, in a window with room for it. It is on screen once
    /// something is picked.
    pub fn shown(&self) -> bool {
        self.root.parent().is_none_or(|holder| holder.is_visible())
    }

    pub fn show(&self, selected: &[Entry]) {
        if !self.wanted(selected) {
            self.stop_opening();
            self.root.set_visible(false);
        } else if self.root.get_visible() {
            self.fill(selected);
        } else {
            self.open_later(selected.to_vec());
        }
    }

    /// `show` for a pane that was asked for, which has no click to wait out.
    fn show_now(&self, selected: &[Entry]) {
        self.stop_opening();
        self.root.set_visible(self.wanted(selected));
        self.fill(selected);
    }

    /// Whether the pane has something to show of `selected`: nothing picked has not, nor has what is in the Trash.
    fn wanted(&self, selected: &[Entry]) -> bool {
        !self.shut.get()
            && !selected.is_empty()
            && selected.iter().all(|entry| entry.trashed.is_none())
    }

    /// Keeps the pane off the screen whatever is picked, while the view shows the file large itself: the
    /// gallery. It comes back with the next change of the selection after this is taken off.
    pub fn keep_shut(&self, shut: bool) {
        self.shut.set(shut);
        if shut {
            self.stop_opening();
            self.root.set_visible(false);
        }
    }

    /// Opens the pane once a double click would be over: opening it moves the icons, and the second click of
    /// one must land on what the first did. Nor does it open under a held button, in the middle of a drag.
    /// It is filled only once it is up: a picture asked for while it is hidden would never be made.
    fn open_later(&self, selected: Vec<Entry>) {
        self.stop_opening();
        let info = self.clone();
        let wait = u64::try_from(self.root.settings().gtk_double_click_time()).unwrap_or(400);
        let source = glib::timeout_add_local(Duration::from_millis(wait), move || {
            if button_held(&info.root) {
                return glib::ControlFlow::Continue;
            }
            info.opening.set(None);
            info.root.set_visible(true);
            info.fill(&selected);
            glib::ControlFlow::Break
        });
        self.opening.set(Some(source));
    }

    fn stop_opening(&self) {
        if let Some(source) = self.opening.take() {
            source.remove();
        }
    }

    fn searching(&self, searching: bool) {
        let (label, action) = if searching {
            ("Show in Folder", "win.show-in-folder")
        } else {
            ("Quick Look", "win.quick-look")
        };
        self.second.set_label(label);
        self.second.set_action_name(Some(action));
    }

    fn fill(&self, selected: &[Entry]) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let one = match selected {
            [one] => Some(one),
            _ => None,
        };
        self.buttons.set_visible(one.is_some());
        self.details.set_visible(one.is_some());
        self.preview.set_visible(false);
        while let Some(child) = self.art.first_child() {
            self.art.remove(&child);
        }
        while let Some(child) = self.details.first_child() {
            self.details.remove(&child);
        }
        let Some(first) = selected.first() else {
            return;
        };
        let art = match one {
            Some(entry) => picture(entry, ART_WIDTH, ART_HIGHEST, &self.thumbnails),
            None => fan(selected, &self.thumbnails),
        };
        art.set_halign(gtk::Align::Center);
        art.set_valign(gtk::Align::Center);
        art.set_hexpand(true);
        self.art.append(&art);
        if one.is_none() {
            self.name.set_label(&format!("{} items", selected.len()));
            let bytes: u64 = selected
                .iter()
                .filter(|entry| !entry.is_dir)
                .map(|entry| entry.size)
                .sum();
            self.kind
                .set_label(&format!("{} in files", entry::size(bytes)));
            return;
        }
        let entry = first;
        self.name.set_label(&entry.name);
        self.kind.set_label(&if entry.is_dir {
            // The count and size come off the main thread, and the label says so meanwhile.
            self.count_later(entry, generation);
            "Folder".to_owned()
        } else {
            format!("{}, {}", entry.kind(), entry::size(entry.size))
        });

        let folder = entry.path.parent().unwrap_or(&entry.path);
        for (label, value) in [
            ("Modified", entry::date(entry.modified)),
            ("Where", entry::tilde(folder)),
        ] {
            self.details.append(&pair(label, &value).0);
        }
        if entry.is_text() && !entry.special && !entry.broken {
            self.preview_later(entry, generation);
        }
    }

    /// Fills in what a folder holds once it has been counted, if it is still the one shown.
    fn count_later(&self, entry: &Entry, generation: u64) {
        let (path, kind, current) = (
            entry.path.clone(),
            self.kind.clone(),
            self.generation.clone(),
        );
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(move || summarize(&path, SUMMARY_BUDGET)).await;
            if let Ok(Some(summary)) = found
                && current.get() == generation
            {
                kind.set_label(&folder_label(&summary));
            }
        });
    }

    /// Shows the start of a text file once it has been read, if it is still the one shown.
    fn preview_later(&self, entry: &Entry, generation: u64) {
        let (path, preview, current) = (
            entry.path.clone(),
            self.preview.clone(),
            self.generation.clone(),
        );
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || {
                read_start(&path, PREVIEW_BYTES)
                    .ok()
                    .and_then(|bytes| first_lines(&bytes))
            })
            .await;
            if let Ok(Some(text)) = read
                && current.get() == generation
            {
                preview.set_label(&text);
                preview.set_visible(true);
            }
        });
    }
}

/// Whether the pointer's main button is down.
fn button_held(widget: &gtk::Box) -> bool {
    widget
        .display()
        .default_seat()
        .and_then(|seat| seat.pointer())
        .is_some_and(|pointer| {
            pointer
                .modifier_state()
                .contains(gtk::gdk::ModifierType::BUTTON1_MASK)
        })
}

/// An item's picture, as large as it fits in `width` by `height`; a folder keeps the size it is drawn at.
fn picture(entry: &Entry, width: i32, height: i32, thumbnails: &Thumbnails) -> gtk::Widget {
    let (width, height) = if entry.is_dir {
        (width.min(FOLDER.0), height.min(FOLDER.1))
    } else {
        (width, height)
    };
    icons::icon(entry, width, height, thumbnails)
}

/// Several picked: the first three, the first in front of the other two.
fn fan(selected: &[Entry], thumbnails: &Thumbnails) -> gtk::Widget {
    let fan = gtk::Fixed::new();
    fan.set_size_request(220, ART_HIGHEST);
    let behind = selected.iter().skip(1).take(2).zip([0.0, 118.0]);
    for (entry, x) in behind {
        fan.put(&picture(entry, 96, 110, thumbnails), x, 34.0);
    }
    if let Some(front) = selected.first() {
        fan.put(&picture(front, 108, 140, thumbnails), 56.0, 8.0);
    }
    fan.upcast()
}

/// A label and its value on one line, and the value's own label.
fn pair(label: &str, value: &str) -> (gtk::Box, gtk::Label) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let label = gtk::Label::builder()
        .label(label)
        .xalign(0.0)
        .yalign(0.0)
        .build();
    label.add_css_class("label");
    let value = gtk::Label::builder()
        .label(value)
        .xalign(1.0)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(18)
        .justify(gtk::Justification::Right)
        .build();
    row.append(&label);
    row.append(&value);
    (row, value)
}

/// The first lines of what a text file starts with, or `None` if it isn't readable text.
fn first_lines(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    if text.contains('\0') {
        return None;
    }
    let lines: Vec<&str> = text.lines().take(PREVIEW_LINES).collect();
    let joined = lines.join("\n");
    (!joined.trim().is_empty()).then_some(joined)
}

/// What Get Info shows about one item.
#[derive(Debug)]
struct Details {
    size: u64,
    /// For a folder: what is in it.
    summary: Option<Summary>,
    permissions: String,
    owner: String,
    group: String,
    /// Where a link points.
    link: Option<std::path::PathBuf>,
}

/// "rwxr-xr-x (755)" for a mode.
fn permissions(mode: u32) -> String {
    let mut text = String::new();
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 0o7;
        text.push(if bits & 4 != 0 { 'r' } else { '-' });
        text.push(if bits & 2 != 0 { 'w' } else { '-' });
        text.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    format!("{text} ({:o})", mode & 0o777)
}

/// Looks at `path` without opening it, so it can't block on a FIFO.
fn details(path: &Path) -> std::io::Result<Details> {
    let own = path.symlink_metadata()?;
    let link = own
        .file_type()
        .is_symlink()
        .then(|| std::fs::read_link(path).ok())
        .flatten();
    // What a link points at, or the link itself when that is gone.
    let shown = path.metadata().unwrap_or_else(|_| own.clone());
    let summary = shown
        .is_dir()
        .then(|| summarize(path, SUMMARY_BUDGET))
        .flatten();
    let named = gio::File::for_path(path)
        .query_info(
            "owner::user,owner::group",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .ok();
    let name = |attribute: &str, number: u32| {
        named
            .as_ref()
            .and_then(|info| info.attribute_string(attribute))
            .map_or_else(|| number.to_string(), |name| name.to_string())
    };
    Ok(Details {
        size: shown.len(),
        summary,
        permissions: permissions(own.permissions().mode()),
        owner: name("owner::user", own.uid()),
        group: name("owner::group", own.gid()),
        link,
    })
}

/// Get Info: one item's details on a card over the window, the current folder's when nothing is
/// selected.
fn get_info(win: &Window) {
    let selected = win.selected();
    let entry = match selected.as_slice() {
        [one] => one.clone(),
        [] => match win.folder().and_then(|folder| Entry::read(&folder)) {
            Some(folder) => folder,
            None => return,
        },
        _ => {
            listing::say(win, "Get Info shows one item at a time", None);
            return;
        }
    };
    let path = entry.path.clone();
    let me = win.me.clone();
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(move || details(&path)).await;
        let Some(this) = me.upgrade() else { return };
        match found {
            Ok(Ok(found)) => show_details(&this, &entry, &found),
            Ok(Err(err)) => listing::say(
                &this,
                &format!("Can't get info on “{}”: {err}", entry.name),
                None,
            ),
            Err(_) => {}
        }
    });
}

fn show_details(win: &Window, entry: &Entry, found: &Details) {
    let size = match &found.summary {
        Some(summary) => folder_label(summary)
            .trim_start_matches("Folder, ")
            .to_owned(),
        None => format!(
            "{} ({} bytes)",
            entry::size(found.size),
            entry::count(found.size as usize)
        ),
    };
    let mut rows = vec![
        ("Kind", entry.kind()),
        ("Size", size),
        ("Where", entry::tilde(&entry.path)),
        ("Modified", entry::date(entry.modified)),
        ("Permissions", found.permissions.clone()),
        ("Owner", format!("{}, {}", found.owner, found.group)),
    ];
    if let Some(target) = &found.link {
        rows.push(("Link to", target.to_string_lossy().into_owned()));
    }
    lay(win, entry, rows);
}

/// The card a window has up.
#[derive(Default)]
struct Part {
    card: RefCell<glib::WeakRef<gtk::Window>>,
}

/// Puts the card up as one of the window's questions (`dialog`): the window behind dims and takes nothing until
/// it is closed.
fn lay(win: &Window, entry: &Entry, rows: Vec<(&str, String)>) {
    // Asked again from outside (another program's Show Properties), the new card takes the old one's place.
    let part = win.part::<Part>();
    if let Some(old) = part.card.borrow().upgrade() {
        old.close();
    }
    let title = format!("{} Info", entry.name);
    let card = dialog::sheet(win, &title);
    part.card.borrow().set(Some(&card.window));
    card.window.add_css_class("getinfo");
    // Nothing to cancel on a card that is only read: its way out is the cross beside the title, and Escape.
    if let Some(buttons) = card.cancel.parent() {
        buttons.set_visible(false);
    }
    let done = gtk::Button::builder()
        .child(&window::mark(CROSS, 16))
        .tooltip_text("Close (Esc)")
        .build();
    done.add_css_class("getinfo-close");
    speak::name(&done, "Close");
    let closing = card.window.downgrade();
    done.connect_clicked(move |_| {
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });
    // The question's own title, with the cross at its end, and the card's narrower edge.
    if let Some(content) = card.window.child() {
        content.set_margin_top(CARD_PADDING);
        content.set_margin_bottom(CARD_PADDING);
        content.set_margin_start(CARD_PADDING);
        content.set_margin_end(CARD_PADDING);
        content.set_size_request(CARD_WIDTH - 2 * CARD_PADDING, -1);
        if let Some(words) = content.first_child().and_downcast::<gtk::Box>()
            && let Some(heading) = words.first_child().and_downcast::<gtk::Label>()
        {
            words.remove(&heading);
            heading.set_hexpand(true);
            heading.set_wrap(false);
            heading.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            heading.set_max_width_chars(30);
            let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            top.append(&heading);
            top.append(&done);
            words.prepend(&top);
        }
    }

    let look = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    look.add_css_class("getinfo-look");
    look.set_size_request(-1, 190);
    let art = picture(entry, 130, 166, &win.app.thumbnails);
    art.set_halign(gtk::Align::Center);
    art.set_valign(gtk::Align::Center);
    art.set_hexpand(true);
    look.append(&art);
    card.add(&look);

    let details = gtk::Box::new(gtk::Orientation::Vertical, 10);
    details.add_css_class("details");
    let mut paths = Vec::new();
    for (label, value) in rows {
        let (row, shown) = pair(label, &value);
        shown.set_max_width_chars(40);
        details.append(&row);
        // The paths can be copied from.
        if matches!(label, "Where" | "Link to") {
            shown.set_selectable(true);
            paths.push(shown);
        }
    }
    card.add(&details);
    card.show(&done);
    // A label that can be selected is selected whole when the window first hands it the keyboard.
    for path in paths {
        path.select_region(0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A temporary folder, removed when the test ends.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("autark-info-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn fifo(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            let status = std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success());
            path
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Runs `work` on a thread and fails if it hasn't finished in two seconds: a read that blocks
    /// would hang the test, not fail it.
    fn within_two_seconds<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
        receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("the read blocked")
    }

    #[test]
    fn a_fifo_is_never_waited_for() {
        let temp = Temp::new("fifo");
        let fifo = temp.fifo("aaa.txt");
        let (path, other) = (fifo.clone(), temp.0.join("link.txt"));
        std::os::unix::fs::symlink(&fifo, &other).unwrap();
        // The FIFO itself, and a link to it, with nobody writing.
        assert!(within_two_seconds(move || read_start(&path, 100)).is_err());
        assert!(within_two_seconds(move || read_start(&other, 100)).is_err());
    }

    #[test]
    fn only_regular_files_are_read_and_only_up_to_the_bound() {
        let temp = Temp::new("bound");
        std::fs::write(temp.0.join("big.txt"), "0123456789").unwrap();
        assert_eq!(
            read_start(&temp.0.join("big.txt"), 4).unwrap(),
            b"0123".to_vec()
        );
        assert_eq!(
            read_start(&temp.0.join("big.txt"), 100).unwrap(),
            b"0123456789".to_vec()
        );
        // A link to a regular file is read; a folder and a missing file are refused.
        std::os::unix::fs::symlink(temp.0.join("big.txt"), temp.0.join("link")).unwrap();
        assert_eq!(
            read_start(&temp.0.join("link"), 3).unwrap(),
            b"012".to_vec()
        );
        assert!(read_start(&temp.0, 10).is_err());
        assert!(read_start(&temp.0.join("missing"), 10).is_err());
    }

    #[test]
    fn a_text_preview_is_the_first_lines_and_not_binary() {
        let many: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        let shown = first_lines(many.as_bytes()).unwrap();
        assert_eq!(shown.lines().count(), PREVIEW_LINES);
        assert!(shown.starts_with("line 1\n"));
        assert_eq!(first_lines(b"a\0b"), None);
        assert_eq!(first_lines(b"  \n\n"), None);
    }

    #[test]
    fn a_folder_is_counted_without_opening_what_is_in_it() {
        let temp = Temp::new("count");
        std::fs::create_dir_all(temp.0.join("a/b")).unwrap();
        std::fs::write(temp.0.join("a/b/x"), "12345").unwrap();
        std::fs::write(temp.0.join("y"), "123").unwrap();
        std::fs::write(temp.0.join(".hidden"), "1234567").unwrap();
        temp.fifo("pipe");
        // A link out of the folder is not followed.
        std::os::unix::fs::symlink("/usr", temp.0.join("out")).unwrap();
        let found = summarize(&temp.0, 1000).unwrap();
        // a, y, pipe and out are shown; .hidden isn't counted but its bytes are.
        assert_eq!(
            found,
            Summary {
                items: 4,
                bytes: 15,
                complete: true
            }
        );
        // A folder bigger than the budget says so.
        let cut = summarize(&temp.0, 2).unwrap();
        assert!(!cut.complete);
        assert!(folder_label(&cut).contains("more than"));
        assert_eq!(summarize(&temp.0.join("missing"), 10), None);
    }

    #[test]
    fn permissions_read_like_ls() {
        assert_eq!(permissions(0o100644), "rw-r--r-- (644)");
        assert_eq!(permissions(0o755), "rwxr-xr-x (755)");
        assert_eq!(permissions(0o000), "--------- (0)");
    }

    #[test]
    fn details_name_the_owner_and_where_a_link_points() {
        let temp = Temp::new("details");
        std::fs::write(temp.0.join("f"), "12345").unwrap();
        std::os::unix::fs::symlink("f", temp.0.join("l")).unwrap();
        let file = details(&temp.0.join("f")).unwrap();
        assert_eq!(file.size, 5);
        assert!(file.link.is_none() && file.summary.is_none());
        assert!(!file.owner.is_empty() && !file.group.is_empty());
        let link = details(&temp.0.join("l")).unwrap();
        assert_eq!(link.link, Some(PathBuf::from("f")));
        assert_eq!(link.size, 5);
        let folder = details(&temp.0).unwrap();
        assert_eq!(folder.summary.map(|summary| summary.items), Some(2));
        // A FIFO is looked at, not opened.
        let fifo = temp.fifo("p");
        assert!(within_two_seconds(move || details(&fifo)).is_ok());
        assert!(details(&temp.0.join("missing")).is_err());
    }

    /// A window on a folder of two text files, in the sandbox's throwaway HOME, wide enough for the pane.
    fn window_on(name: &str) -> (std::rc::Rc<crate::App>, std::rc::Rc<Window>) {
        let home = gtk::glib::home_dir();
        let folder = home.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "first\nsecond\n").unwrap();
        std::fs::write(folder.join("b.txt"), "other").unwrap();
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.InfoTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = crate::App::new(crate::state::State::load());
        let win = open(&app, &shared, &folder);
        (shared, win)
    }

    fn open(
        app: &gtk::Application,
        shared: &std::rc::Rc<crate::App>,
        folder: &Path,
    ) -> std::rc::Rc<Window> {
        let win = Window::new(
            app,
            shared,
            crate::nav::Location::Folder(folder.to_path_buf()),
        );
        win.window.set_default_size(1200, 712);
        win.window.present();
        wait(800);
        assert!(
            win.room.get().info,
            "the window is wide enough for the pane"
        );
        win
    }

    fn wait(milliseconds: u64) {
        let context = gtk::glib::MainContext::default();
        let end = std::time::Instant::now() + std::time::Duration::from_millis(milliseconds);
        while std::time::Instant::now() < end {
            while context.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Longer than the time the pane waits for a second click.
    fn wait_to_open() {
        let settings = gtk::Settings::default().expect("settings");
        wait(u64::try_from(settings.gtk_double_click_time()).unwrap() + 300);
    }

    fn pick(win: &Window, position: u32) {
        win.selection.select_item(position, true);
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

    fn words(root: &gtk::Widget) -> Vec<String> {
        all(root)
            .iter()
            .filter(|widget| widget.is_visible())
            .filter_map(|widget| widget.downcast_ref::<gtk::Label>())
            .map(|label| label.text().to_string())
            .collect()
    }

    fn button(win: &Window, label: &str) -> Option<gtk::Button> {
        all(win.info.root.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.is_visible() && button.label().as_deref() == Some(label))
    }

    /// The words on the buttons that can be seen.
    fn button_labels(root: &gtk::Widget) -> Vec<String> {
        all(root)
            .iter()
            .filter(|widget| widget.is_mapped())
            .filter_map(|widget| widget.downcast_ref::<gtk::Button>())
            .filter_map(|button| button.label())
            .map(|label| label.to_string())
            .collect()
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_pane_opens_on_a_pick_and_stays_shut_across_picks_and_restarts() {
        let (shared, win) = window_on("pane");
        assert!(!win.info.root.is_visible(), "nothing picked, no pane");

        pick(&win, 0);
        wait(100);
        assert!(
            !win.info.root.is_visible(),
            "the views hold still long enough for a double click"
        );
        wait_to_open();
        assert!(win.info.root.is_visible());
        assert_eq!(win.info.name.text(), "a.txt");
        assert_eq!(win.info.root.parent().unwrap().width(), WIDTH);
        assert!(!win.info_toggle.has_css_class("idle"));

        pick(&win, 1);
        wait(100);
        assert_eq!(
            win.info.name.text(),
            "b.txt",
            "an open pane follows at once"
        );

        win.selection.unselect_all();
        wait(100);
        assert!(!win.info.root.is_visible());
        assert!(win.info_toggle.has_css_class("idle"));

        let toggle = |win: &Window| {
            gtk::prelude::ActionGroupExt::activate_action(&win.window, "toggle-info", None);
        };
        toggle(&win);
        for position in [0, 1, 0] {
            pick(&win, position);
            wait_to_open();
            assert!(!win.info.root.is_mapped(), "shut stays shut across picks");
        }
        let kept = crate::state::State::load();
        assert!(kept.hide_info);

        // Started again from what was saved.
        let again = crate::App::new(kept);
        let folder = gtk::glib::home_dir().join("pane");
        let app = win.window.application().unwrap();
        let next = open(&app, &again, &folder);
        pick(&next, 0);
        wait_to_open();
        assert!(
            !next.info.root.is_mapped(),
            "shut stays shut across restarts"
        );

        toggle(&next);
        wait(100);
        assert!(next.info.root.is_mapped(), "asked for, it opens at once");
        assert_eq!(next.info.name.text(), "a.txt");
        drop(shared);
    }

    /// The colour in the middle of `widget` as it is drawn: blue, green, red, alpha.
    fn middle(win: &Window, widget: &gtk::Widget) -> [u8; 4] {
        let (width, height) = (widget.width(), widget.height());
        let snapshot = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(widget)).snapshot(
            &snapshot,
            f64::from(width),
            f64::from(height),
        );
        let node = snapshot.to_node().expect("something drawn");
        let area = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
        let texture = win
            .window
            .renderer()
            .expect("a renderer")
            .render_texture(&node, Some(&area));
        let stride = texture.width() as usize * 4;
        let mut pixels = vec![0; stride * texture.height() as usize];
        texture.download(&mut pixels, stride);
        // A whole pixel along: half a stride of an odd width would land inside one.
        let at = stride * (texture.height() as usize / 2) + texture.width() as usize / 2 * 4;
        [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_picture_the_views_never_made_is_made_once_the_pane_is_up() {
        let (_shared, win) = window_on("late");
        // Outside the folder shown, so nothing has asked for its thumbnail.
        let red = gtk::glib::home_dir().join("red.png");
        let pixels =
            gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 64, 48)
                .expect("a picture");
        pixels.fill(0xff00_00ff);
        pixels.savev(&red, "png", &[]).unwrap();
        win.info.show(&[Entry::read(&red).expect("the picture")]);
        wait_to_open();
        wait(1500);
        let art = win.info.root.first_child().expect("the picture's place");
        assert_eq!(middle(&win, &art), [0, 0, 255, 255]);
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_double_click_opens_nothing_in_the_pane() {
        let (_shared, win) = window_on("quick");
        pick(&win, 0);
        wait(100);
        // What opening a folder does: the pick is gone before the pane was due.
        win.selection.unselect_all();
        wait_to_open();
        assert!(!win.info.root.is_visible());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_pane_offers_quick_look_and_for_results_show_in_folder() {
        let (_shared, win) = window_on("offers");
        pick(&win, 0);
        wait_to_open();
        assert!(button(&win, "Open").is_some());
        let second = button(&win, "Quick Look").expect("Quick Look");
        assert_eq!(second.action_name().as_deref(), Some("win.quick-look"));
        assert!(words(win.info.root.upcast_ref()).contains(&"first\nsecond".to_owned()));

        win.search.set_text("a.txt");
        wait(1500);
        pick(&win, 0);
        wait_to_open();
        let second = button(&win, "Show in Folder").expect("Show in Folder");
        assert_eq!(second.action_name().as_deref(), Some("win.show-in-folder"));
        assert!(button(&win, "Quick Look").is_none());

        win.search.set_text("");
        wait(1500);
        pick(&win, 0);
        wait_to_open();
        assert!(button(&win, "Quick Look").is_some());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn several_picked_fan_their_pictures_and_offer_no_buttons() {
        let (_shared, win) = window_on("several");
        win.selection.select_all();
        wait_to_open();
        let seen = words(win.info.root.upcast_ref());
        assert!(seen.contains(&"2 items".to_owned()), "{seen:?}");
        assert!(
            seen.iter().any(|line| line.ends_with(" in files")),
            "{seen:?}"
        );
        assert!(button(&win, "Open").is_none() && button(&win, "Quick Look").is_none());
        let fan = all(win.info.root.upcast_ref())
            .into_iter()
            .find(|widget| widget.is::<gtk::Fixed>())
            .expect("a fan");
        assert_eq!(
            all(&fan)
                .into_iter()
                .filter(|widget| widget.parent().as_ref() == Some(&fan))
                .count(),
            2
        );
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn get_info_is_a_card_the_window_waits_behind() {
        use crate::dialog::testing::{asked, escape, question};

        let (_shared, win) = window_on("card");
        pick(&win, 0);
        wait(100);
        let ask = || {
            gtk::prelude::ActionGroupExt::activate_action(&win.window, "get-info", None);
            wait(500);
        };
        ask();
        let card = question();
        assert!(card.is_modal(), "keys and clicks stay with the card");
        assert_eq!(card.transient_for().as_ref(), Some(win.window.upcast_ref()));
        assert!(win.window.has_css_class("asking"), "the window behind dims");
        assert!(
            all(card.upcast_ref())
                .iter()
                .filter_map(|widget| widget.downcast_ref::<gtk::Label>())
                .all(|label| label.selection_bounds().is_none()),
            "the card opens with nothing picked out"
        );
        let seen = words(card.upcast_ref());
        for expected in [
            "a.txt Info",
            "Kind",
            "Size",
            "Where",
            "~/card/a.txt",
            "Modified",
            "Permissions",
            "Owner",
        ] {
            assert!(
                seen.contains(&expected.to_owned()),
                "{expected} in {seen:?}"
            );
        }
        assert!(
            button_labels(card.upcast_ref()).is_empty(),
            "nothing to cancel"
        );
        assert!(crate::speak::tree::unnamed(card.upcast_ref()).is_empty());

        escape(&card);
        wait(100);
        assert!(asked().is_empty(), "Escape closes it");
        assert!(!win.window.has_css_class("asking"));

        ask();
        ask();
        let card = question();
        let close = all(card.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.has_css_class("getinfo-close"))
            .expect("a close button");
        close.emit_clicked();
        wait(100);
        assert!(asked().is_empty());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn what_is_in_the_trash_opens_no_pane() {
        let (_shared, win) = window_on("binned");
        let gone = gtk::glib::home_dir().join("gone.txt");
        std::fs::write(&gone, "x").unwrap();
        let trash = autark_common::files::home_trash();
        assert!(trash.starts_with("/tmp"), "{}", trash.display());
        let item = autark_common::files::trash_item(&gone, "2026-12-30T10:00:00", &trash).unwrap();
        win.info
            .show(&[Entry::trashed(&item).expect("in the Trash")]);
        wait_to_open();
        assert!(!win.info.root.is_visible());
        // Asked for by its button, the same.
        win.info
            .show_now(&[Entry::trashed(&item).expect("in the Trash")]);
        wait(100);
        assert!(!win.info.root.is_visible());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_pane_starts_at_the_top_of_the_sheet_beside_the_search_chips() {
        let (_shared, win) = window_on("beside");
        win.search.set_text("a.txt");
        wait(1500);
        pick(&win, 0);
        wait_to_open();
        assert!(win.search_slot.is_mapped() && win.info.root.is_mapped());
        let top = |widget: &gtk::Widget| {
            widget
                .compute_point(&win.sheet, &gtk::graphene::Point::new(0.0, 0.0))
                .expect("on the sheet")
        };
        let pane = win
            .info
            .root
            .ancestor(gtk::ScrolledWindow::static_type())
            .unwrap();
        assert_eq!(top(&pane).y(), 0.0);
        let chips = win.search_slot.upcast_ref::<gtk::Widget>();
        assert!(top(chips).x() + chips.width() as f32 <= top(&pane).x());
    }
}
