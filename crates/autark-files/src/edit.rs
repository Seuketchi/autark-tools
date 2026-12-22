//! Changing files from the window: copy, cut and paste (also with other apps), drag and drop, the
//! Trash (put back, delete, empty), delete immediately, duplicate, compress and extract, new folder
//! and rename, with Undo and Redo for what can be taken back. The work runs off the main thread
//! (`ops::run_with`, with a progress strip, Cancel and a prompt for names already taken); a move,
//! rename or trash asks `code::guard` first. Other modules call `perform`.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use autark_common::files;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::entry::Entry;
use crate::listing::{self, Undo};
use crate::menus::{self, Ctx, Section};
use crate::nav::{self, Location};
use crate::ops::{self, Clash, Op, Options};
use crate::progress::Job;
use crate::window::Window;
use crate::{Clip, code, drives, views};

pub const ACTIONS: &[&str] = &[
    "new-folder",
    "rename",
    "copy",
    "cut",
    "paste",
    "duplicate",
    "trash",
    "delete-now",
    "undo",
    "redo",
    "compress",
    "compress-tar",
    "extract-here",
    "put-back",
    "delete",
    "empty-trash",
];
pub const RESERVED: &[&str] = &[];
/// Undo and Redo work wherever the focus is in the window; a text field in focus gets them first (see `undo`).
pub const ACCELS: &[(&str, &[&str])] = &[
    ("new-folder", &["<Control><Shift>n"]),
    ("undo", &["<Control>z"]),
    ("redo", &["<Control><Shift>z"]),
];
pub const KEYS: &[(&str, &str)] = &[
    ("Delete", "trash"),
    ("F2", "rename"),
    ("<Control>c", "copy"),
    ("<Control>x", "cut"),
    ("<Control>v", "paste"),
    ("<Control>d", "duplicate"),
    ("<Shift>Delete", "delete-now"),
];

/// What can be taken back and put again: each entry is what one operation did.
#[derive(Default)]
struct History {
    undo: Vec<Vec<ops::Undo>>,
    redo: Vec<Vec<ops::Undo>>,
}

/// How many operations Undo remembers.
const HISTORY: usize = 100;

impl History {
    /// A new operation was done: what was to be redone no longer follows from it.
    fn did(&mut self, records: Vec<ops::Undo>) {
        if records.is_empty() {
            return;
        }
        self.redo.clear();
        Self::keep(&mut self.undo, records);
    }

    fn keep(stack: &mut Vec<Vec<ops::Undo>>, records: Vec<ops::Undo>) {
        stack.push(records);
        if stack.len() > HISTORY {
            stack.remove(0);
        }
    }
}

struct Part {
    history: RefCell<History>,
    /// An undo or redo is running: the next waits for it.
    busy: Cell<bool>,
    rename: gtk::Popover,
    rename_entry: gtk::Entry,
    /// The file the rename popover is open for, kept from `begin_rename`: by Enter the selection
    /// may be on another file.
    renaming: RefCell<Option<Entry>>,
}

impl Default for Part {
    fn default() -> Self {
        let rename_entry = gtk::Entry::new();
        rename_entry.set_width_chars(24);
        rename_entry.update_property(&[gtk::accessible::Property::Label("Name")]);
        let rename = gtk::Popover::builder().child(&rename_entry).build();
        Self {
            history: Default::default(),
            busy: Cell::new(false),
            rename,
            rename_entry,
            renaming: RefCell::new(None),
        }
    }
}

/// The popover a name is typed in when its item isn't on screen.
fn install_rename(win: &Window) {
    let part = win.part::<Part>();
    // On the window, below the toolbar: not in the info pane, which can be hidden, not in the
    // views, whose keys would see what is typed in the box, and not in the path bar, which is
    // emptied and filled again at each move.
    part.rename.set_parent(&win.window);
    part.rename.set_position(gtk::PositionType::Bottom);
    part.rename
        .set_pointing_to(Some(&gdk::Rectangle::new(340, 60, 1, 1)));
    let me = win.me.clone();
    part.rename_entry.connect_activate(move |entry| {
        if let Some(this) = me.upgrade() {
            finish_rename(&this, entry.text().trim());
        }
    });
    // Escape or a click elsewhere closes the popover with no rename: the folder's changes may show again. Once the
    // event is over, so Enter's own handler still finds the file it is renaming.
    let me = win.me.clone();
    part.rename.connect_closed(move |_| {
        let me = me.clone();
        glib::idle_add_local_once(move || {
            if let Some(this) = me.upgrade() {
                let part = this.part::<Part>();
                if !part.rename.is_visible() {
                    part.renaming.take();
                }
            }
        });
    });
    // The popover itself, not the window: the window's own close handler may already have let go of it.
    let rename = part.rename.clone();
    win.window.connect_close_request(move |_| {
        if rename.parent().is_some() {
            rename.unparent();
        }
        glib::Propagation::Proceed
    });
}

/// For a window that picks: New Folder, which names the folder it makes, and no other change.
pub fn install_pick(win: &Rc<Window>) {
    install_rename(win);
    win.add_action("new-folder", new_folder);
}

pub fn menu_pick(_win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    (ctx.section == Section::New && ctx.selected.is_empty())
        .then(|| menus::section(&[("New Folder", "win.new-folder")]))
}

pub fn install(win: &Rc<Window>) {
    install_rename(win);
    win.add_action("new-folder", new_folder);
    win.add_action("rename", begin_rename);
    win.add_action("copy", |this| copy(this, false));
    win.add_action("cut", |this| copy(this, true));
    win.add_action("paste", paste);
    win.add_action("duplicate", duplicate);
    win.add_action("trash", trash_selected);
    win.add_action("delete-now", delete_now);
    win.add_action("undo", |this| undo_or_text(this, Way::Undo));
    win.add_action("redo", |this| undo_or_text(this, Way::Redo));
    win.add_action("compress", |this| compress(this, false));
    win.add_action("compress-tar", |this| compress(this, true));
    win.add_action("extract-here", extract_here);
    win.add_action("put-back", put_back);
    win.add_action("delete", delete_selected);
    win.add_action("empty-trash", empty_trash);
}

pub fn menu(win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    let paste = ctx.section == Section::New && can_paste(win);
    items(ctx, paste).map(|items| menus::section(&items))
}

/// The items of `ctx.section`, with Paste offered when `paste` says the clipboard has files.
fn items(ctx: &Ctx, paste: bool) -> Option<Vec<(&'static str, &'static str)>> {
    let selected = &ctx.selected;
    let in_trash = ctx.location == Location::Trash;
    Some(match ctx.section {
        // The menu leaves the Edit section out of a read-only place (Recents, /usr), and Copy is
        // all that place can still do with a file, so it is offered here instead.
        Section::Open if ctx.location.read_only() && !in_trash && !selected.is_empty() => {
            vec![("Copy", "win.copy")]
        }
        Section::Bin if in_trash && selected.is_empty() => vec![("Empty Trash", "win.empty-trash")],
        Section::Bin if in_trash => vec![
            ("Put Back", "win.put-back"),
            ("Delete Immediately…", "win.delete"),
        ],
        Section::New if !in_trash && selected.is_empty() => {
            let mut first = vec![("New Folder", "win.new-folder")];
            if paste {
                first.push(("Paste", "win.paste"));
            }
            first
        }
        Section::Edit if !in_trash && !selected.is_empty() => {
            let mut edit = vec![
                ("Copy", "win.copy"),
                ("Cut", "win.cut"),
                ("Duplicate", "win.duplicate"),
            ];
            if selected.len() == 1 {
                edit.push(("Rename…", "win.rename"));
            }
            edit
        }
        Section::Pack if !in_trash && !selected.is_empty() => {
            let mut pack = vec![
                ("Compress", "win.compress"),
                ("Compress as tar.gz", "win.compress-tar"),
            ];
            if selected
                .iter()
                .all(|entry| !entry.is_dir && ops::is_archive(&entry.path))
            {
                pack.insert(0, ("Extract Here", "win.extract-here"));
            }
            pack
        }
        Section::Trash if !in_trash && !selected.is_empty() => {
            vec![
                ("Move to Trash", "win.trash"),
                ("Delete Immediately…", "win.delete-now"),
            ]
        }
        _ => return None,
    })
}

/// Whether the source can't let go of the files (another app's read-only view, say): the drop
/// can only copy.
fn copies(target: &gtk::DropTarget) -> bool {
    target
        .current_drop()
        .is_some_and(|drop| !drop.actions().contains(gdk::DragAction::MOVE))
}

/// Whether Ctrl and Shift are held, as the seat's keyboard says (the pointer device the drop
/// reports has no key state of its own).
fn modifiers(target: &gtk::DropTarget) -> (bool, bool) {
    let Some(drop) = target.current_drop() else {
        return (false, false);
    };
    let device = drop.device();
    let state = device.seat().keyboard().map_or_else(
        || device.modifier_state(),
        |keyboard| keyboard.modifier_state(),
    );
    (
        state.contains(gdk::ModifierType::CONTROL_MASK),
        state.contains(gdk::ModifierType::SHIFT_MASK),
    )
}

/// Files dropped on `folder` in the views: Ctrl copies, Shift moves, and otherwise they move
/// within a disk and copy to another one (see `ops::drag_op`).
pub fn drop_on(
    win: &Window,
    paths: Vec<PathBuf>,
    folder: PathBuf,
    target: &gtk::DropTarget,
) -> bool {
    let (ctrl, shift) = modifiers(target);
    drop_with(win, paths, folder, ctrl || copies(target), shift)
}

fn copy(win: &Window, cut: bool) {
    let paths: Vec<PathBuf> = win
        .selected()
        .into_iter()
        .filter(|entry| entry.trashed.is_none())
        .map(|entry| entry.path)
        .collect();
    if paths.is_empty() {
        return;
    }
    // The paths as text too, for pasting into a terminal or an editor.
    let text: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    set_clipboard(win, &paths, cut, &text.join("\n"));
    let count = if paths.len() == 1 {
        "1 item".to_owned()
    } else {
        format!("{} items", paths.len())
    };
    listing::say(
        win,
        &format!(
            "{count} ready to paste{}",
            if cut { ", moving" } else { "" }
        ),
        None,
    );
    *win.app.clipboard.borrow_mut() = Some(Clip { paths, cut });
}

/// The clipboard format other file managers use for copied and cut files.
const COPIED_FILES: &str = "x-special/gnome-copied-files";

/// What another app reads from the clipboard: the files as a list and as `x-special/gnome-copied-files`
/// (which also says whether they were cut), and their paths as text for a terminal or an editor.
fn set_clipboard(win: &Window, paths: &[PathBuf], cut: bool, text: &str) {
    let files: Vec<gio::File> = paths.iter().map(gio::File::for_path).collect();
    let copied = glib::Bytes::from_owned(copied_files_text(cut, paths).into_bytes());
    let provider = gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_bytes(COPIED_FILES, &copied),
        gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()),
        gdk::ContentProvider::for_value(&text.to_value()),
    ]);
    if WidgetExt::display(&win.window)
        .clipboard()
        .set_content(Some(&provider))
        .is_err()
    {
        WidgetExt::display(&win.window).clipboard().set_text(text);
    }
}

/// "copy" or "cut", then a `file://` URI a line.
fn copied_files_text(cut: bool, paths: &[PathBuf]) -> String {
    let mut text = if cut { "cut" } else { "copy" }.to_owned();
    for path in paths {
        text.push('\n');
        text.push_str(&gio::File::for_path(path).uri());
    }
    text
}

/// Reads what `copied_files_text` writes, or a bare `text/uri-list`: whether the files were cut, and where they are.
fn parse_copied_files(text: &str) -> Option<(bool, Vec<PathBuf>)> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next()?;
    let (cut, first) = match first {
        "cut" => (true, None),
        "copy" => (false, None),
        uri => (false, Some(uri)),
    };
    let paths: Vec<PathBuf> = first
        .into_iter()
        .chain(lines)
        .filter(|line| !line.starts_with('#'))
        .filter_map(|uri| gio::File::for_uri(uri).path())
        .collect();
    (!paths.is_empty()).then_some((cut, paths))
}

/// A plain list of URIs, which a browser, Dolphin or Thunar puts on the clipboard.
const URI_LIST: &str = "text/uri-list";
/// Dolphin's "1" when the files were cut.
const KDE_CUT: &str = "application/x-kde-cutselection";
/// More than this on the clipboard isn't a list of files to paste.
const CLIPBOARD_LIMIT: usize = 4 << 20;

/// Whether the clipboard holds files to paste: ours, or another app's.
fn can_paste(win: &Window) -> bool {
    let formats = WidgetExt::display(&win.window).clipboard().formats();
    formats.contain_mime_type(COPIED_FILES)
        || formats.contain_mime_type(URI_LIST)
        || formats.contains_type(gdk::FileList::static_type())
}

/// What `read_files` found on the clipboard.
enum Found {
    /// Whether they were cut, and where they are.
    Files(bool, Vec<PathBuf>),
    /// More than `CLIPBOARD_LIMIT`: not read.
    TooMany,
    Nothing,
}

/// All of the clipboard's `mime`: `Err` when it is over the limit, so that no half of it is ever read as a list.
async fn read_mime(clipboard: &gdk::Clipboard, mime: &str) -> Option<Result<Vec<u8>, ()>> {
    let (stream, _) = clipboard
        .read_future(&[mime], glib::Priority::DEFAULT)
        .await
        .ok()?;
    let mut text = Vec::new();
    loop {
        let chunk = stream
            .read_bytes_future(64 * 1024, glib::Priority::DEFAULT)
            .await
            .ok()?;
        if chunk.is_empty() {
            return Some(Ok(text));
        }
        text.extend_from_slice(&chunk);
        if text.len() > CLIPBOARD_LIMIT {
            return Some(Err(()));
        }
    }
}

/// The files on the clipboard from another app.
async fn read_files(clipboard: &gdk::Clipboard) -> Found {
    let formats = clipboard.formats();
    for mime in [COPIED_FILES, URI_LIST] {
        if !formats.contain_mime_type(mime) {
            continue;
        }
        let text = match read_mime(clipboard, mime).await {
            Some(Ok(text)) => text,
            Some(Err(())) => return Found::TooMany,
            None => return Found::Nothing,
        };
        let Some((cut, paths)) = parse_copied_files(&String::from_utf8_lossy(&text)) else {
            return Found::Nothing;
        };
        // Dolphin's cut is a second format beside a plain list.
        let kde_cut = mime == URI_LIST
            && formats.contain_mime_type(KDE_CUT)
            && matches!(read_mime(clipboard, KDE_CUT).await, Some(Ok(text)) if text.trim_ascii() == b"1");
        return Found::Files(cut || kde_cut, paths);
    }
    if formats.contains_type(gdk::FileList::static_type()) {
        let Ok(value) = clipboard
            .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
            .await
        else {
            return Found::Nothing;
        };
        let Ok(list) = value.get::<gdk::FileList>() else {
            return Found::Nothing;
        };
        let paths: Vec<PathBuf> = list.files().iter().filter_map(|file| file.path()).collect();
        if !paths.is_empty() {
            return Found::Files(false, paths);
        }
    }
    Found::Nothing
}

fn paste(win: &Window) {
    let Some(folder) = win.folder() else { return };
    let clipboard = WidgetExt::display(&win.window).clipboard();
    // Our own copy is used as it is; anything else on the clipboard is read from it.
    let ours = clipboard.is_local()
        && clipboard.formats().contain_mime_type(COPIED_FILES)
        && win.app.clipboard.borrow().is_some();
    if ours && let Some(clip) = win.app.clipboard.borrow().clone() {
        paste_files(win, clip.paths, clip.cut, folder);
        return;
    }
    let me = win.me.clone();
    glib::spawn_future_local(async move {
        let found = read_files(&clipboard).await;
        let Some(this) = me.upgrade() else { return };
        match found {
            Found::Files(cut, paths) => paste_files(&this, paths, cut, folder),
            Found::TooMany => listing::say(&this, "Too many files on the clipboard", None),
            Found::Nothing => listing::say(&this, "Nothing to paste", None),
        }
    });
}

/// Puts `paths` into `folder`: moved when `cut`, else copied.
fn paste_files(win: &Window, paths: Vec<PathBuf>, cut: bool, folder: PathBuf) {
    if cut {
        // A cut is used up only once the move is done: if it is cancelled, it can be pasted again.
        let moving = paths.clone();
        code::guard(win, &moving, move |win| {
            let cut = paths.clone();
            run(win, Op::Move(paths, folder), Then::Cut(cut))
        });
    } else {
        run(win, Op::Copy(paths, folder), Then::Select);
    }
}

/// Copies each of the selected beside itself, as “name 2”.
fn duplicate(win: &Window) {
    let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for entry in win.selected() {
        let Some(folder) = entry.path.parent().map(Path::to_path_buf) else {
            continue;
        };
        if entry.trashed.is_some() {
            continue;
        }
        match groups.iter_mut().find(|(known, _)| *known == folder) {
            Some((_, paths)) => paths.push(entry.path),
            None => groups.push((folder, vec![entry.path])),
        }
    }
    for (folder, paths) in groups {
        perform(win, Op::Copy(paths, folder));
    }
}

/// Paths dropped on `folder` with Ctrl and Shift as given: see `ops::drag_op`.
fn drop_with(win: &Window, paths: Vec<PathBuf>, folder: PathBuf, ctrl: bool, shift: bool) -> bool {
    let paths: Vec<PathBuf> = paths
        .into_iter()
        .filter(|path| ctrl || path.parent() != Some(folder.as_path()))
        .filter(|path| *path != folder)
        .collect();
    if paths.is_empty() {
        return false;
    }
    match ops::drag_op(paths, folder, ctrl, shift) {
        Op::Move(paths, folder) => {
            let moving = paths.clone();
            code::guard(win, &moving, move |win| {
                run(win, Op::Move(paths, folder), Then::Nothing)
            });
        }
        op => run(win, op, Then::Nothing),
    }
    true
}

pub fn drag_files(win: &Window, position: u32) -> Vec<gio::File> {
    let entries = if win.selection.is_selected(position) {
        win.selected()
    } else {
        win.entry_at(position).into_iter().collect()
    };
    entries
        .iter()
        .filter(|entry| entry.trashed.is_none())
        .map(|entry| gio::File::for_path(&entry.path))
        .collect()
}

/// Moves `paths` to the Trash, with Undo.
pub fn trash(win: &Window, paths: Vec<PathBuf>) {
    let moving = paths.clone();
    code::guard(win, &moving, move |win| {
        run(win, Op::Trash(paths, now()), Then::Nothing)
    });
}

fn trash_selected(win: &Window) {
    if win.in_trash() {
        delete_selected(win);
        return;
    }
    // Not in the past or a folder the user can't write to; Recents may trash what it shows (nav::allowed).
    if !nav::allowed("trash", &win.location.borrow()) {
        return;
    }
    let paths: Vec<PathBuf> = win.selected().into_iter().map(|entry| entry.path).collect();
    if paths.is_empty() {
        return;
    }
    trash(win, paths);
}

/// The folders apps save into (Downloads, Documents…): moving one away breaks them.
fn user_folders() -> Vec<PathBuf> {
    use glib::UserDirectory::{Desktop, Documents, Downloads, Music, Pictures, Videos};
    [Desktop, Documents, Downloads, Music, Pictures, Videos]
        .into_iter()
        .filter_map(glib::user_special_dir)
        .collect()
}

fn is_user_folder(path: &Path, folders: &[PathBuf]) -> bool {
    folders.iter().any(|folder| folder == path)
}

/// Asks before a user folder is moved, trashed or renamed: it warns and never blocks, with Cancel
/// as the default.
fn warn_user_folder(win: &Window, folder: &Path, then: impl FnOnce(&Window) + 'static) {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let dialog = gtk::AlertDialog::builder()
        .message(format!(
            "“{name}” is a system folder that apps save into. Move it anyway?"
        ))
        .buttons(["Cancel", "Continue"])
        .cancel_button(0)
        .default_button(0)
        .modal(true)
        .build();
    let me = win.me.clone();
    dialog.choose(Some(&win.window), gio::Cancellable::NONE, move |answer| {
        if answer == Ok(1)
            && let Some(this) = me.upgrade()
        {
            then(&this);
        }
    });
}

/// Packs the selection into an archive beside it.
fn compress(win: &Window, tar: bool) {
    let paths: Vec<PathBuf> = win.selected().into_iter().map(|entry| entry.path).collect();
    if !paths.is_empty() {
        run(win, Op::Compress(paths, tar), Then::Select);
    }
}

/// Unpacks each selected archive beside itself.
fn extract_here(win: &Window) {
    let paths: Vec<PathBuf> = win
        .selected()
        .into_iter()
        .map(|entry| entry.path)
        .filter(|path| ops::is_archive(path))
        .collect();
    if !paths.is_empty() {
        run(win, Op::Extract(paths), Then::Select);
    }
}

/// Puts the selected Trash items back where they came from.
pub fn put_back(win: &Window) {
    let items: Vec<files::Trashed> = win
        .selected()
        .into_iter()
        .filter_map(|entry| entry.trashed)
        .collect();
    if !items.is_empty() {
        run(win, Op::Restore(items), Then::Nothing);
    }
}

fn delete_selected(win: &Window) {
    let items: Vec<files::Trashed> = win
        .selected()
        .into_iter()
        .filter_map(|entry| entry.trashed)
        .collect();
    if items.is_empty() {
        return;
    }
    let what = if items.len() == 1 {
        format!(
            "“{}”",
            items[0]
                .original
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        )
    } else {
        format!("{} items", items.len())
    };
    confirm(win, &format!("Delete {what} for good?"), move |this| {
        run(this, Op::Delete(items), Then::Nothing)
    });
}

fn empty_trash(win: &Window) {
    let mounts: Vec<PathBuf> = drives::mounted()
        .into_iter()
        .map(|drive| drive.path)
        .collect();
    let items = files::trashed(&mounts);
    if items.is_empty() {
        return;
    }
    let what = if items.len() == 1 {
        "the item".to_owned()
    } else {
        format!("all {} items", items.len())
    };
    confirm(
        win,
        &format!("Delete {what} in the Trash for good?"),
        move |this| run(this, Op::Delete(items), Then::Nothing),
    );
}

fn confirm(win: &Window, question: &str, then: impl FnOnce(&Window) + 'static) {
    let dialog = gtk::AlertDialog::builder()
        .message(question)
        .detail("This can't be undone.")
        .buttons(["Cancel", "Delete"])
        .cancel_button(0)
        .default_button(0)
        .modal(true)
        .build();
    let me = win.me.clone();
    dialog.choose(Some(&win.window), gio::Cancellable::NONE, move |answer| {
        if answer == Ok(1)
            && let Some(this) = me.upgrade()
        {
            then(&this);
        }
    });
}

fn new_folder(win: &Window) {
    let Some(folder) = win.folder() else { return };
    let path = files::free_name(&folder, "untitled folder");
    if let Err(err) = std::fs::create_dir(&path) {
        listing::say(win, &format!("Couldn't make a folder here: {err}"), None);
        return;
    }
    listing::reload(win);
    listing::select_paths(win, std::slice::from_ref(&path));
    // During a search the rows are still the ones found before, and the selection one of those: only the new folder
    // is named here.
    listing::when_listed(win, move |win| {
        if matches!(win.selected().as_slice(), [one] if one.path == path) {
            begin_rename(win);
        }
    });
}

fn begin_rename(win: &Window) {
    let Ok([entry]) = <[Entry; 1]>::try_from(win.selected()) else {
        return;
    };
    if entry.trashed.is_some() {
        return;
    }
    let part = win.part::<Part>();
    *part.renaming.borrow_mut() = Some(entry.clone());
    // The name without its extension, ready to type over.
    let stem = if entry.is_dir {
        entry.name.chars().count()
    } else {
        entry
            .name
            .rfind('.')
            .filter(|&dot| dot > 0)
            .map_or(entry.name.chars().count(), |dot| {
                entry.name[..dot].chars().count()
            })
    };
    // On the item itself when it is on screen; the popover is for when it is not.
    let (done, gave_up) = (win.me.clone(), win.me.clone());
    if views::start_rename(
        win,
        &entry.name,
        stem as i32,
        move |name| {
            if let Some(win) = done.upgrade() {
                finish_rename(&win, &name);
            }
        },
        move || {
            if let Some(win) = gave_up.upgrade() {
                cancel_rename(&win);
            }
        },
    ) {
        return;
    }
    part.rename_entry.set_text(&entry.name);
    part.rename.popup();
    part.rename_entry.grab_focus();
    part.rename_entry.select_region(0, stem as i32);
}

/// Whether a name box (on the item or in the popover) is open in `win`.
pub fn renaming(win: &Window) -> bool {
    win.part::<Part>().renaming.borrow().is_some()
}

/// Puts the rename popover away without renaming anything (the window moved to another place).
pub fn cancel_rename(win: &Window) {
    let part = win.part::<Part>();
    part.rename.popdown();
    part.renaming.take();
}

/// Renames the file `begin_rename` opened the popover for, whatever is selected now.
fn finish_rename(win: &Window, name: &str) {
    let part = win.part::<Part>();
    part.rename.popdown();
    let Some(entry) = part.renaming.take() else {
        return;
    };
    if name.is_empty() || name == entry.name {
        return;
    }
    let name = OsString::from(name);
    let path = entry.path.clone();
    let guarded = path.clone();
    code::guard(win, std::slice::from_ref(&guarded), move |win| {
        run(win, Op::Rename(path, name), Then::Select)
    });
}

/// Delete Immediately: the selected files, with no Trash, after asking. In the Trash it is Delete.
fn delete_now(win: &Window) {
    if win.in_trash() {
        delete_selected(win);
        return;
    }
    if !nav::allowed("delete-now", &win.location.borrow()) {
        return;
    }
    let paths: Vec<PathBuf> = win.selected().into_iter().map(|entry| entry.path).collect();
    if paths.is_empty() {
        return;
    }
    let moving = paths.clone();
    code::guard(win, &moving, move |win| {
        confirm(
            win,
            &format!("Delete {} for good?", things(&paths)),
            move |this| run(this, Op::Remove(paths), Then::Nothing),
        )
    });
}

/// "“plan.md”" or "3 items".
fn things(paths: &[PathBuf]) -> String {
    match paths {
        [one] => format!(
            "“{}”",
            one.file_name().unwrap_or_default().to_string_lossy()
        ),
        _ => format!("{} items", paths.len()),
    }
}

/// Runs `op` and selects what it made: for other modules (filing, the timeline), so that what they
/// do has the progress strip, the prompt for taken names and Undo like anything done here.
pub fn perform(win: &Window, op: Op) {
    run(win, op, Then::Select);
}

/// [`perform`], then `done` with whether it went through: not cancelled, no errors, and something done. It isn't
/// called when the user stops it before it starts (a clash or a user folder's warning, cancelled).
pub fn perform_then(win: &Window, op: Op, done: impl FnOnce(&Window, bool) + 'static) {
    run(win, op, Then::Report(Box::new(done)));
}

/// [`perform`] for a move that numbers a taken name ("name 2") instead of asking what to do
/// (Move to Archive).
pub fn perform_numbered(win: &Window, op: Op) {
    launch(win, op, Clash::KeepBoth, Then::Select);
}

/// Which way `step` goes through the history.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    Undo,
    Redo,
}

/// Ctrl+Z and Ctrl+Shift+Z: a text field in focus (the rename box, search) takes back its own
/// typing, and anywhere else it is the files that are taken back.
fn undo_or_text(win: &Window, way: Way) {
    let mut focus = gtk::prelude::GtkWindowExt::focus(&win.window);
    while let Some(widget) = focus {
        if widget.is::<gtk::Editable>() {
            let name = if way == Way::Undo {
                "text.undo"
            } else {
                "text.redo"
            };
            let _ = widget.activate_action(name, None);
            return;
        }
        focus = widget.parent();
    }
    step(win, way);
}

/// Takes back (or puts again) the last operation that can be.
fn step(win: &Window, way: Way) {
    let part = win.part::<Part>();
    if part.busy.get() {
        listing::say(win, "Still working on the last one", None);
        return;
    }
    let records = {
        let mut history = part.history.borrow_mut();
        match way {
            Way::Undo => history.undo.pop(),
            Way::Redo => history.redo.pop(),
        }
    };
    let Some(records) = records else {
        let nothing = match way {
            Way::Undo => "Nothing to undo",
            Way::Redo => "Nothing to redo",
        };
        listing::say(win, nothing, None);
        return;
    };
    part.busy.set(true);
    let (home, stamp) = (files::home_trash(), now());
    let me = win.me.clone();
    glib::spawn_future_local(async move {
        let reverted = gio::spawn_blocking(move || revert(&records, &home, &stamp)).await;
        let Some(this) = me.upgrade() else { return };
        let part = this.part::<Part>();
        part.busy.set(false);
        let Ok(Reverted {
            inverses,
            errors,
            failed,
        }) = reverted
        else {
            return;
        };
        let kept = if failed.is_empty() {
            ""
        } else {
            "kept, to try again"
        };
        {
            let mut history = part.history.borrow_mut();
            // The other way's stack gets what puts it back; a redo isn't a new operation.
            if !inverses.is_empty() {
                match way {
                    Way::Undo => History::keep(&mut history.redo, inverses.clone()),
                    Way::Redo => History::keep(&mut history.undo, inverses.clone()),
                }
            }
            // What couldn't be taken back stays where it was, for another try.
            if !failed.is_empty() {
                match way {
                    Way::Undo => History::keep(&mut history.undo, failed),
                    Way::Redo => History::keep(&mut history.redo, failed),
                }
            }
        }
        this.app.each_window(listing::reload_keeping_selection);
        // Where things are now: a move put back is selected where it went.
        let there: Vec<PathBuf> = inverses
            .iter()
            .filter_map(|record| match record {
                ops::Undo::Moved { to, .. } => Some(to.clone()),
                ops::Undo::Created { path } => Some(path.clone()),
                ops::Undo::Trashed(_) => None,
            })
            .collect();
        listing::select_paths(&this, &there);
        match errors.as_slice() {
            [] => listing::say(
                &this,
                if way == Way::Undo { "Undone" } else { "Redone" },
                None,
            ),
            [one] if kept.is_empty() => listing::say(&this, one, None),
            [one] => listing::say(&this, &format!("{one} ({kept})"), None),
            [first, rest @ ..] if kept.is_empty() => {
                listing::say(&this, &format!("{first} (and {} more)", rest.len()), None)
            }
            [first, rest @ ..] => listing::say(
                &this,
                &format!("{first} (and {} more; {kept})", rest.len()),
                None,
            ),
        }
    });
}

/// What `revert` did.
struct Reverted {
    /// What undoes it in turn, in the order it was done.
    inverses: Vec<ops::Undo>,
    errors: Vec<String>,
    /// The records that couldn't be undone, in their original order.
    failed: Vec<ops::Undo>,
}

/// Undoes `records`, last first. Putting a move back, or a trashed file, and trashing what an
/// operation made are each the other's inverse, so the same step serves Undo and Redo.
fn revert(records: &[ops::Undo], home_trash: &Path, now: &str) -> Reverted {
    let mut reverted = Reverted {
        inverses: Vec::new(),
        errors: Vec::new(),
        failed: Vec::new(),
    };
    for record in records.iter().rev() {
        // What the record would act on is gone (deleted in a terminal, say): there is nothing to take back, and
        // keeping the record would only block every older one behind it.
        if let Some(gone) = gone(record) {
            reverted.errors.push(format!(
                "“{}” is no longer there, so that step was skipped",
                gone.file_name().unwrap_or_default().to_string_lossy()
            ));
            continue;
        }
        match invert(record, home_trash, now) {
            Ok(inverse) => reverted.inverses.push(inverse),
            Err(message) => {
                reverted.errors.push(message);
                reverted.failed.push(record.clone());
            }
        }
    }
    reverted.failed.reverse();
    reverted
}

/// The path a record would act on, when nothing is there any more.
fn gone(record: &ops::Undo) -> Option<&Path> {
    let path = match record {
        ops::Undo::Moved { to, .. } => to,
        ops::Undo::Created { path } => path,
        ops::Undo::Trashed(item) => &item.path,
    };
    path.symlink_metadata().is_err().then_some(path.as_path())
}

fn invert(record: &ops::Undo, home_trash: &Path, now: &str) -> Result<ops::Undo, String> {
    let name = |path: &Path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    match record {
        ops::Undo::Moved { from, to } => {
            let result = if from.parent() == to.parent() {
                files::rename(to, from)
            } else {
                from.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| files::move_tree(to, from))
            };
            result.map_err(|err| format!("Couldn't put back “{}”: {err}", name(from)))?;
            Ok(ops::Undo::Moved {
                from: to.clone(),
                to: from.clone(),
            })
        }
        ops::Undo::Created { path } => files::trash_item(path, now, home_trash)
            .map(ops::Undo::Trashed)
            .map_err(|err| format!("Couldn't move “{}” to the Trash: {err}", name(path))),
        ops::Undo::Trashed(item) => files::restore(item)
            .map(|path| ops::Undo::Created { path })
            .map_err(|err| format!("Couldn't put back “{}”: {err}", name(&item.original))),
    }
}

/// The names in `paths` that `into` already has, which a copy or move would run into. A file
/// copied into its own folder, or moved where it already is, doesn't count: that makes “name 2”
/// or changes nothing.
fn clashes(paths: &[PathBuf], into: &Path) -> Vec<PathBuf> {
    paths
        .iter()
        .filter(|path| {
            let Some(name) = path.file_name() else {
                return false;
            };
            if path.parent() == Some(into) {
                return false;
            }
            into.join(name).symlink_metadata().is_ok()
        })
        .cloned()
        .collect()
}

/// Asks what to do with names that are already taken, then goes on with the answer: for all of
/// them, as Finder's "Apply to All" does. Cancel stops the whole operation.
fn ask_clash(win: &Window, taken: &[PathBuf], go_on: impl FnOnce(&Window, Clash) + 'static) {
    let (question, detail) = match taken {
        [one] => (
            format!(
                "“{}” already exists in this folder.",
                one.file_name().unwrap_or_default().to_string_lossy()
            ),
            "Replace it, keep both, or skip it?",
        ),
        _ => (
            format!("{} items already exist in this folder.", taken.len()),
            "Replace them, keep both, or skip them?",
        ),
    };
    let dialog = gtk::AlertDialog::builder()
        .message(question)
        .detail(detail)
        .buttons(["Cancel", "Skip", "Keep Both", "Replace"])
        .cancel_button(0)
        .default_button(2)
        .modal(true)
        .build();
    let me = win.me.clone();
    dialog.choose(Some(&win.window), gio::Cancellable::NONE, move |answer| {
        let clash = match answer {
            Ok(1) => Clash::Skip,
            Ok(2) => Clash::KeepBoth,
            Ok(3) => Clash::Replace,
            _ => return,
        };
        if let Some(this) = me.upgrade() {
            go_on(&this, clash);
        }
    });
}

/// What the strip says an operation is doing.
fn verb(op: &Op) -> &'static str {
    match op {
        Op::Copy(..) => "Copying",
        Op::Move(..) => "Moving",
        Op::Trash(..) => "Moving to the Trash",
        Op::Restore(..) => "Putting back",
        Op::Delete(..) | Op::Remove(..) => "Deleting",
        Op::Compress(..) => "Compressing",
        Op::Extract(..) => "Extracting",
        Op::Rename(..) => "Renaming",
    }
}

/// How a job whose window was closed went, as a notification: nothing else is left to show it.
fn notify_done(app: &gtk::Application, what: &str, done: &ops::Done) {
    let title = if done.cancelled {
        format!("{what}: stopped")
    } else if done.errors.is_empty() {
        format!("{what}: done")
    } else {
        format!("{what}: not all of it went")
    };
    let notification = gio::Notification::new(&title);
    let body = match done.errors.as_slice() {
        [] => done.message.clone(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("{first} (and {} more)", rest.len()),
    };
    if !body.is_empty() {
        notification.set_body(Some(&body));
    }
    app.send_notification(None, &notification);
}

/// The folder apps save into that `op` would move away, trash or rename, if it is one.
fn user_folder_in(op: &Op, folders: &[PathBuf]) -> Option<PathBuf> {
    let paths: &[PathBuf] = match op {
        Op::Trash(paths, _) | Op::Move(paths, _) => paths,
        Op::Rename(path, _) => std::slice::from_ref(path),
        _ => return None,
    };
    paths
        .iter()
        .find(|path| is_user_folder(path, folders))
        .cloned()
}

/// Runs `op`, after asking if it would take a system folder (Downloads…) from where apps expect
/// it: whatever way it was started, dragged, cut and pasted, filed or trashed.
fn run(win: &Window, op: Op, then: Then) {
    match user_folder_in(&op, &user_folders()) {
        Some(folder) => warn_user_folder(win, &folder, move |win| proceed(win, op, then)),
        None => proceed(win, op, then),
    }
}

fn proceed(win: &Window, op: Op, then: Then) {
    let taken = match &op {
        Op::Copy(paths, into) | Op::Move(paths, into) => clashes(paths, into),
        _ => Vec::new(),
    };
    if taken.is_empty() {
        launch(win, op, Clash::KeepBoth, then);
    } else {
        ask_clash(win, &taken, move |win, clash| launch(win, op, clash, then));
    }
}

/// Runs `op` off the main thread, with the strip following it and Cancel stopping it, and
/// reports how it went.
fn launch(win: &Window, op: Op, clash: Clash, then: Then) {
    listing::say(win, "Working…", None);
    let what = verb(&op);
    let job = Job::start(win, what);
    let (cancel, mut report) = (job.cancel.clone(), job.reporter());
    let me = win.me.clone();
    // Files stays running while the job does, even with its last window closed: a copy or move is never cut off
    // half way by closing the window, and says how it went in a notification instead.
    let app = win.window.application();
    let held = app.as_ref().map(|app| app.hold());
    glib::spawn_future_local(async move {
        let _held = held;
        let done = gio::spawn_blocking(move || {
            ops::run_with(
                op,
                Options {
                    clash,
                    cancel: Some(&*cancel),
                    progress: Some(&mut report),
                    home_trash: None,
                },
            )
        })
        .await;
        job.finish();
        let Ok(done) = done else { return };
        let Some(this) = me.upgrade() else {
            if let Some(app) = app {
                notify_done(&app, what, &done);
            }
            return;
        };
        this.app.each_window(listing::reload_keeping_selection);
        if !matches!(then, Then::Nothing) {
            listing::select_paths(&this, &done.results);
        }
        if let Then::Cut(cut) = &then
            && !done.cancelled
        {
            // What was cut is moved: nothing is left on the clipboard to paste again, unless
            // the clipboard has been given something else meanwhile (a copy made while the
            // guard's warning was open).
            let same = this
                .app
                .clipboard
                .borrow()
                .as_ref()
                .is_some_and(|clip| clip.cut && &clip.paths == cut);
            if same {
                this.app.clipboard.borrow_mut().take();
                let clipboard = WidgetExt::display(&this.window).clipboard();
                if clipboard.is_local() {
                    let _ = clipboard.set_content(None::<&gdk::ContentProvider>);
                }
            }
        }
        let can_undo = !done.undo.is_empty();
        this.part::<Part>().history.borrow_mut().did(done.undo);
        let undo = can_undo.then(|| Rc::new(|win: &Window| step(win, Way::Undo)) as Undo);
        match done.errors.as_slice() {
            [] if done.message.is_empty() => listing::show_counts(&this),
            [] => listing::say(&this, &done.message, undo),
            [one] => listing::say(&this, one, None),
            [first, rest @ ..] => {
                listing::say(&this, &format!("{first} (and {} more)", rest.len()), None)
            }
        }
        let went = !done.cancelled && done.errors.is_empty() && !done.results.is_empty();
        if !done.no_trash.is_empty() {
            offer_delete(&this, done.no_trash);
        }
        if let Then::Report(report) = then {
            report(&this, went);
        }
    });
}

/// These can't go to the Trash, their disk having none: offers to delete them for good instead.
fn offer_delete(win: &Window, paths: Vec<PathBuf>) {
    confirm(
        win,
        &format!(
            "There is no Trash on this disk. Delete {} now?",
            things(&paths)
        ),
        move |this| run(this, Op::Remove(paths), Then::Nothing),
    );
}

/// What to do once an operation finishes.
enum Then {
    Nothing,
    /// Select what it made.
    Select,
    /// Select what it made, and use up the cut files (these paths) on the clipboard, if it still
    /// holds that cut.
    Cut(Vec<PathBuf>),
    /// Select what it made, and say whether it went through (`perform_then`).
    Report(Done),
}

/// Told whether an operation went through.
type Done = Box<dyn FnOnce(&Window, bool)>;

/// Local time as the Trash spec wants it.
fn now() -> String {
    glib::DateTime::now_local()
        .ok()
        .and_then(|now| now.format("%Y-%m-%dT%H:%M:%S").ok())
        .map(String::from)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::Undo as Record;

    /// A temporary folder, removed when the test ends, whether it passes or not.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("autark-edit-{name}-{}", std::process::id()));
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

    #[test]
    fn undo_and_redo_of_a_move_are_each_others_inverse() {
        let temp = Temp::new("move");
        let dir = &temp.0;
        let home = dir.join("Trash");
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("a"), "a").unwrap();
        let done = ops::run(Op::Move(vec![dir.join("a")], dir.join("into")));
        assert!(dir.join("into/a").exists());

        let Reverted {
            inverses: redo,
            errors,
            ..
        } = revert(&done.undo, &home, "t");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(dir.join("a").exists() && !dir.join("into/a").exists());

        let Reverted {
            inverses: again,
            errors,
            ..
        } = revert(&redo, &home, "t");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(dir.join("into/a").exists() && !dir.join("a").exists());
        assert_eq!(again, done.undo);
    }

    #[test]
    fn undoing_a_copy_trashes_it_and_redoing_brings_it_back() {
        let temp = Temp::new("copy");
        let dir = &temp.0;
        let home = dir.join("Trash");
        std::fs::write(dir.join("a"), "a").unwrap();
        let done = ops::run(Op::Copy(vec![dir.join("a")], dir.clone()));
        assert_eq!(done.results, vec![dir.join("a 2")]);

        let Reverted {
            inverses: redo,
            errors,
            ..
        } = revert(&done.undo, &home, "2026-10-17T18:30:00");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!dir.join("a 2").exists() && dir.join("a").exists());
        assert!(matches!(redo.as_slice(), [Record::Trashed(_)]));

        let Reverted { errors, .. } = revert(&redo, &home, "t");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(std::fs::read(dir.join("a 2")).unwrap(), b"a");
    }

    #[test]
    fn undoing_a_trash_puts_the_file_back_and_a_rename_goes_back_too() {
        let temp = Temp::new("trash");
        let dir = &temp.0;
        let home = dir.join("Trash");
        std::fs::write(dir.join("a"), "a").unwrap();
        let trashed = ops::run_with(
            Op::Trash(vec![dir.join("a")], "2026-10-17T18:30:00".into()),
            Options {
                home_trash: Some(&home),
                ..Options::default()
            },
        );
        assert!(!dir.join("a").exists());
        let Reverted { errors, .. } = revert(&trashed.undo, &home, "t");
        assert!(errors.is_empty() && dir.join("a").exists(), "{errors:?}");

        let renamed = ops::run(Op::Rename(dir.join("a"), "b".into()));
        let Reverted { errors, .. } = revert(&renamed.undo, &home, "t");
        assert!(errors.is_empty() && dir.join("a").exists() && !dir.join("b").exists());
    }

    #[test]
    fn an_undo_that_cannot_happen_says_so_and_goes_on_with_the_rest() {
        let temp = Temp::new("blocked");
        let dir = &temp.0;
        std::fs::write(dir.join("a"), "a").unwrap();
        std::fs::write(dir.join("b"), "b").unwrap();
        let done = ops::run(Op::Move(
            vec![dir.join("a"), dir.join("b")],
            dir.join("sub"),
        ));
        // `sub` doesn't exist, so nothing moved; make it, move, then take the name `a` back.
        assert!(done.undo.is_empty());
        std::fs::create_dir(dir.join("sub")).unwrap();
        let done = ops::run(Op::Move(
            vec![dir.join("a"), dir.join("b")],
            dir.join("sub"),
        ));
        std::fs::write(dir.join("a"), "new a").unwrap();
        let Reverted {
            inverses,
            errors,
            failed,
        } = revert(&done.undo, &dir.join("Trash"), "t");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(inverses.len(), 1);
        // The one that couldn't be undone is handed back, as it was recorded, to try again.
        assert_eq!(failed.len(), 1);
        assert!(done.undo.contains(&failed[0]));
        let Reverted { errors, .. } = revert(&failed, &dir.join("Trash"), "t");
        assert_eq!(errors.len(), 1, "still blocked");
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"new a");
        assert!(dir.join("b").exists() && dir.join("sub/a").exists());
    }

    /// F6: a copy whose file was deleted elsewhere can't be undone, and doesn't stay to block the older ones.
    #[test]
    fn an_undo_whose_file_is_gone_is_skipped_not_kept() {
        let temp = Temp::new("gone");
        let dir = temp.0.clone();
        std::fs::write(dir.join("a"), "a").unwrap();
        let done = ops::run(Op::Copy(vec![dir.join("a")], dir.clone()));
        let [ops::Undo::Created { path }] = done.undo.as_slice() else {
            panic!("{:?}", done.undo);
        };
        std::fs::remove_file(path).unwrap();
        let Reverted { errors, failed, .. } = revert(&done.undo, &dir.join("Trash"), "t");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("no longer there"), "{errors:?}");
        assert!(failed.is_empty(), "{failed:?}");
    }

    /// F5: Undo after Put Back moves the file to the Trash again.
    #[test]
    fn undo_after_put_back_trashes_it_again() {
        let temp = Temp::new("putback");
        let dir = temp.0.clone();
        let trash = dir.join("Trash");
        std::fs::write(dir.join("a"), "a").unwrap();
        let options = || ops::Options {
            home_trash: Some(&trash),
            ..ops::Options::default()
        };
        let trashed = ops::run_with(
            Op::Trash(vec![dir.join("a")], "2026-12-21T10:00:00".into()),
            options(),
        );
        let Some(ops::Undo::Trashed(item)) = trashed.undo.first().cloned() else {
            panic!("{:?}", trashed.undo);
        };
        let back = ops::run_with(Op::Restore(vec![item]), options());
        assert!(dir.join("a").exists());
        let Reverted { errors, failed, .. } = revert(&back.undo, &trash, "2026-12-21T10:01:00");
        assert!(errors.is_empty() && failed.is_empty(), "{errors:?}");
        assert!(!dir.join("a").exists());
        assert_eq!(std::fs::read_dir(trash.join("files")).unwrap().count(), 1);
    }

    fn ctx(section: Section, location: Location, selected: Vec<Entry>) -> Ctx {
        Ctx {
            section,
            location,
            selected,
            searching: false,
        }
    }

    #[test]
    fn a_read_only_place_still_offers_copy_and_nothing_that_changes_files() {
        let temp = Temp::new("menu");
        std::fs::write(temp.0.join("a"), "x").unwrap();
        let file = Entry::read(&temp.0.join("a")).unwrap();
        // Recents always; the folders the user can't write (/usr, /etc) once Location says so.
        let places = [
            Location::Recents,
            Location::Folder(PathBuf::from("/usr")),
            Location::Folder(PathBuf::from("/etc")),
        ];
        let read_only: Vec<_> = places.iter().filter(|place| place.read_only()).collect();
        assert!(read_only.contains(&&Location::Recents));
        for place in read_only {
            let open = items(
                &ctx(Section::Open, place.clone(), vec![file.clone()]),
                false,
            );
            assert_eq!(open, Some(vec![("Copy", "win.copy")]), "{place:?}");
            // Nothing is offered where a click would change a file; the menu drops these anyway.
            let none = |section| items(&ctx(section, place.clone(), vec![file.clone()]), false);
            assert!(
                none(Section::Open)
                    .iter()
                    .flatten()
                    .all(|(_, a)| *a == "win.copy")
            );
        }
        // With nothing selected there is nothing to copy.
        let empty = ctx(Section::Open, Location::Recents, vec![]);
        assert_eq!(items(&empty, false), None);
        // A place that can be written to leaves Copy to the Edit section, with the rest.
        let folder = Location::Folder(temp.0.clone());
        let edit = items(
            &ctx(Section::Edit, folder.clone(), vec![file.clone()]),
            false,
        )
        .unwrap();
        assert!(edit.contains(&("Copy", "win.copy")) && edit.contains(&("Cut", "win.cut")));
        assert_eq!(items(&ctx(Section::Open, folder, vec![file]), false), None);
    }

    #[test]
    fn the_folders_apps_save_into_are_known() {
        let folders = [
            PathBuf::from("/home/a/Downloads"),
            PathBuf::from("/home/a/Music"),
        ];
        assert!(is_user_folder(Path::new("/home/a/Downloads"), &folders));
        assert!(!is_user_folder(
            Path::new("/home/a/Downloads/inner"),
            &folders
        ));
        assert!(!is_user_folder(Path::new("/home/a/notes"), &folders));
        assert!(!is_user_folder(Path::new("/home/a/Downloads"), &[]));
    }

    #[test]
    fn moving_trashing_or_renaming_a_system_folder_is_noticed_but_copying_is_not() {
        let folders = [PathBuf::from("/home/a/Downloads")];
        let down = PathBuf::from("/home/a/Downloads");
        let other = PathBuf::from("/home/a/notes");
        let into = PathBuf::from("/home/a/Documents");
        let found = |op: Op| user_folder_in(&op, &folders);
        assert_eq!(
            found(Op::Trash(vec![other.clone(), down.clone()], String::new())),
            Some(down.clone())
        );
        assert_eq!(
            found(Op::Move(vec![down.clone()], into.clone())),
            Some(down.clone())
        );
        assert_eq!(
            found(Op::Rename(down.clone(), "x".into())),
            Some(down.clone())
        );
        assert_eq!(found(Op::Copy(vec![down.clone()], into.clone())), None);
        assert_eq!(found(Op::Move(vec![other.clone()], down)), None);
        assert_eq!(found(Op::Rename(other, "x".into())), None);
    }

    #[test]
    fn undoing_a_replace_brings_back_the_old_file_and_removes_the_new_one() {
        let temp = Temp::new("replace");
        let dir = &temp.0;
        let home = dir.join("Trash");
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("into/a"), "old").unwrap();
        std::fs::write(dir.join("a"), "new").unwrap();
        let done = ops::run_with(
            Op::Copy(vec![dir.join("a")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                home_trash: Some(&home),
                ..Options::default()
            },
        );
        assert_eq!(std::fs::read(dir.join("into/a")).unwrap(), b"new");

        let Reverted {
            inverses, errors, ..
        } = revert(&done.undo, &home, "t");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(std::fs::read(dir.join("into/a")).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 1);

        // And Redo puts the new one in its place again.
        let Reverted { errors, .. } = revert(&inverses, &home, "t");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(std::fs::read(dir.join("into/a")).unwrap(), b"new");
    }

    #[test]
    fn history_forgets_the_redo_stack_on_a_new_operation_and_keeps_a_limit() {
        let record = |n: usize| {
            vec![Record::Created {
                path: PathBuf::from(format!("/x/{n}")),
            }]
        };
        let mut history = History::default();
        history.did(record(1));
        History::keep(&mut history.redo, record(2));
        history.did(Vec::new());
        assert_eq!(history.redo.len(), 1, "an empty operation changes nothing");
        history.did(record(3));
        assert!(history.redo.is_empty());
        for n in 0..HISTORY + 10 {
            history.did(record(n));
        }
        assert_eq!(history.undo.len(), HISTORY);
    }

    #[test]
    fn only_names_that_are_really_taken_are_asked_about() {
        let temp = Temp::new("clash");
        let dir = &temp.0;
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("into")).unwrap();
        for file in ["src/a", "src/b", "into/a", "into/c", "c"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        let paths = vec![dir.join("src/a"), dir.join("src/b"), dir.join("c")];
        let into = dir.join("into");
        assert_eq!(
            clashes(&paths, &into),
            vec![dir.join("src/a"), dir.join("c")]
        );
        // Into its own folder: a second copy (“c 2”) or nothing to do, not a clash.
        assert!(clashes(&paths[2..], dir).is_empty());
    }

    #[test]
    fn copied_files_round_trip_through_the_clipboard_format() {
        let paths = vec![
            PathBuf::from("/home/me/plan 100%.md"),
            PathBuf::from("/home/me/caf\u{e9}/b"),
        ];
        let text = copied_files_text(true, &paths);
        assert!(
            text.starts_with("cut\nfile:///home/me/plan%20100%25.md\n"),
            "{text}"
        );
        assert_eq!(parse_copied_files(&text), Some((true, paths.clone())));
        assert_eq!(
            parse_copied_files(&copied_files_text(false, &paths)),
            Some((false, paths.clone()))
        );
        // A plain uri list, as a browser or a terminal gives it.
        assert_eq!(
            parse_copied_files("# files\nfile:///tmp/a%20b\nfile:///tmp/c\n"),
            Some((
                false,
                vec![PathBuf::from("/tmp/a b"), PathBuf::from("/tmp/c")]
            ))
        );
        assert_eq!(parse_copied_files("copy\n"), None);
        assert_eq!(parse_copied_files("https://example.com/"), None);
    }

    #[test]
    fn things_name_one_file_or_count_many() {
        assert_eq!(things(&[PathBuf::from("/a/plan.md")]), "“plan.md”");
        assert_eq!(
            things(&[PathBuf::from("/a"), PathBuf::from("/b")]),
            "2 items"
        );
    }
}
