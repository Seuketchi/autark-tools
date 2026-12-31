//! Keeping notes: opening, writing and saving them, their names, new notes, pins, the Trash, and changes made outside.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use gtk::prelude::*;
use gtk::{gio, glib};

use super::cards::Tone;
use super::frame::Page;
use super::{Notes, display};
use crate::save;
use crate::vault::{Note, Vault, read_text};

#[derive(Default)]
pub(super) struct State {
    /// The name last refused and the note it was refused for, so that leaving that note again doesn't say it again.
    refused: RefCell<Option<(String, String)>>,
    /// The folder is being read again.
    reading: Cell<bool>,
    /// Something changed after that read began: it is read once more.
    again: Cell<bool>,
    /// The copy of another program's version that a save which then failed has made.
    theirs: save::Made,
}

/// Which notes are held and when each was written: a read begun before this changed is old news.
type Held = Vec<(String, SystemTime)>;

fn held(vault: &Vault) -> Held {
    vault
        .notes
        .iter()
        .map(|note| (note.path.clone(), note.modified))
        .collect()
}

pub(super) fn connect(notes: &Rc<Notes>) {
    let weak = Rc::downgrade(notes);
    notes.editor.connect_edit(move || {
        if let Some(notes) = weak.upgrade() {
            notes.edited();
        }
    });
    let weak = Rc::downgrade(notes);
    notes.editor.connect_rename(move |title| {
        if let Some(notes) = weak.upgrade() {
            // A name with spaces round it is the file's own until the field is edited.
            if notes.title_edited() {
                notes.rename(&title);
            }
        }
    });
    let weak = Rc::downgrade(notes);
    notes.window.connect_close_request(move |window| {
        let Some(notes) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        if notes.save() {
            notes.drop_fresh("");
            return glib::Propagation::Proceed;
        }
        notes.ask_to_close(window);
        glib::Propagation::Stop
    });
}

impl Notes {
    pub fn open(self: &Rc<Self>, path: &str) {
        self.show(path, false);
    }

    /// Opens a note in the current tab, or a new one. A note already open in a tab switches
    /// to that tab instead.
    pub fn show(self: &Rc<Self>, path: &str, new_tab: bool) {
        if !self.save() {
            return;
        }
        self.drop_fresh(path);
        if self.vault.borrow().get(path).is_none() {
            return;
        }
        {
            let mut tabs = self.tabs.borrow_mut();
            if let Some(index) = tabs.iter().position(|tab| tab == path) {
                self.tab.set(index);
            } else if new_tab || tabs.is_empty() {
                tabs.push(path.to_owned());
                self.tab.set(tabs.len() - 1);
            } else {
                let index = self.tab.get().min(tabs.len() - 1);
                tabs[index] = path.to_owned();
                self.tab.set(index);
            }
        }
        let (title, text) = {
            let vault = self.vault.borrow();
            let Some(note) = vault.get(path) else { return };
            (note.title.clone(), note.text.clone())
        };
        self.current.replace(Some(path.to_owned()));
        self.last_read.replace(text.clone());
        let full = self.vault.borrow().full_path(path);
        self.mode.set(save::mode_of(&full, 0o600));
        // Nothing is unsaved here: a card left from a folder that was gone, and is back, has had its say.
        if self.vault.borrow().root.is_dir() && self.save_error.take().is_some() {
            self.hide_failed();
        }
        {
            let mut state = self.state.borrow_mut();
            state.open = Some(path.to_owned());
            state.tabs = self.tabs.borrow().clone();
            state.save(&self.vault.borrow().root);
        }
        self.editor.load(&title, &text);
        self.frame
            .path
            .set_label(&format!("{}/{path}", display(&self.vault.borrow().root)));
        self.go(Page::Note);
        self.refresh_backlinks();
        self.refresh_list();
        self.refresh_tabs();
        if self.find.bar.reveals_child() {
            self.found(self.editor.match_from_cursor());
        }
    }

    pub fn toggle_pin(self: &Rc<Self>, path: &str) {
        // What is kept about a folder is not saved from half a read of it.
        if !self.ready() {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            if state.is_pinned(path) {
                state.pinned.retain(|pinned| pinned != path);
            } else {
                state.pinned.push(path.to_owned());
            }
            state.save(&self.vault.borrow().root);
        }
        self.refresh_list();
        // Home shows the pinned ones apart.
        self.refresh_page();
    }

    pub(super) fn trash(self: &Rc<Self>, path: &str) {
        if !self.ready() {
            return;
        }
        let title = self
            .vault
            .borrow()
            .get(path)
            .map_or_else(|| path.to_owned(), |note| note.title.clone());
        let stayed = format!("Couldn’t move “{title}” to the Trash");
        // What is typed goes to its file first. If it can't, the note stays where it can still be saved.
        if self.current.borrow().as_deref() == Some(path) && !self.save_text() {
            let why = "What you typed couldn’t be saved, so the note stays.";
            self.show_notice(Tone::Danger, &stayed, why, None, true);
            return;
        }
        let file = gio::File::for_path(self.vault.borrow().full_path(path));
        if let Err(err) = file.trash(gio::Cancellable::NONE) {
            eprintln!("notes: moving {path} to the trash: {err}");
            let why = format!("{}. The note is where it was.", err.message());
            self.show_notice(Tone::Danger, &stayed, &why, None, true);
            return;
        }
        self.vault
            .borrow_mut()
            .notes
            .retain(|note| note.path != path);
        {
            let mut state = self.state.borrow_mut();
            state.pinned.retain(|pinned| pinned != path);
            state.save(&self.vault.borrow().root);
        }
        if self.fresh.borrow().as_deref() == Some(path) {
            self.fresh.replace(None);
        }
        let was_open = self.current.borrow().as_deref() == Some(path);
        self.prune_tabs();
        if was_open {
            self.current.replace(None);
            // From a list page the note behind it goes and the page stays.
            if self.stack.visible_child_name().as_deref() == Some("note") {
                let next = self
                    .tabs
                    .borrow()
                    .get(self.tab.get())
                    .cloned()
                    .or_else(|| self.shown().first().cloned());
                match next {
                    Some(next) => self.open(&next),
                    None => self.stack.set_visible_child_name("empty"),
                }
            }
        }
        self.refresh_sidebar();
        self.refresh_list();
        self.refresh_page();
    }

    /// Saves shortly after typing stops.
    pub(super) fn edited(self: &Rc<Self>) {
        self.dirty.set(true);
        // Typed in, a new note is the writer's: it is kept even if emptied again.
        let typed_in = *self.fresh.borrow() == *self.current.borrow();
        if typed_in {
            self.fresh.replace(None);
        }
        let generation = self.save_generation.get() + 1;
        self.save_generation.set(generation);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(600), move || {
            if let Some(notes) = weak.upgrade()
                && notes.save_generation.get() == generation
            {
                // The text only: a title is renamed once it is left, not while it is half typed.
                notes.save_text();
            }
        });
    }

    /// Saves the open note, its title first. False when its text couldn't be written: the note stays open with
    /// the reason shown and a copy kept, so nothing typed is lost.
    pub fn save(self: &Rc<Self>) -> bool {
        self.commit_title();
        self.save_text()
    }

    /// Whether the title field says something else than the open note's name.
    fn title_edited(&self) -> bool {
        let typed = self.editor.title.text();
        self.current.borrow().as_ref().is_some_and(|path| {
            self.vault
                .borrow()
                .get(path)
                .is_some_and(|note| note.title != typed.as_str())
        })
    }

    /// Renames the note to the title as typed, if it was changed and not yet renamed (the title still has focus).
    pub(super) fn commit_title(self: &Rc<Self>) {
        // The field holds a name with spaces round it as it is: only an edit renames.
        if !self.title_edited() {
            return;
        }
        let typed = self.editor.title.text().trim().to_owned();
        let changed = self.current.borrow().as_ref().is_some_and(|path| {
            self.vault.borrow().get(path).is_some_and(|note| {
                let refused = self.keeping.refused.borrow();
                let said = refused
                    .as_ref()
                    .is_some_and(|(p, t)| p == path && *t == typed);
                note.title != typed && !said
            })
        });
        if changed {
            self.rename(&typed);
        }
    }

    pub(super) fn save_text(self: &Rc<Self>) -> bool {
        if !self.dirty.get() {
            return true;
        }
        let Some(path) = self.current.borrow().clone() else {
            self.dirty.set(false);
            return true;
        };
        let text = self.editor.text();
        let (full, title, theirs) = {
            let vault = self.vault.borrow();
            let (title, folder) = vault
                .get(&path)
                .map(|note| (note.title.clone(), note.folder.clone()))
                .unwrap_or_default();
            let theirs = vault.free_path(&folder, &format!("{title} (changed outside)"));
            (vault.full_path(&path), title, theirs)
        };
        let theirs_full = self.vault.borrow().full_path(&theirs);
        let last_read = self.last_read.borrow().clone();
        let root = self.vault.borrow().root.clone();
        // With the whole folder gone, nothing is made in its place.
        let there = root.is_dir();
        let saved = if there {
            let made = &self.keeping.theirs;
            save::save(&full, &text, &last_read, &self.mode, made, || {
                theirs_full.clone()
            })
        } else {
            Err(std::io::ErrorKind::NotFound.into())
        };
        let kept = match saved {
            Ok(kept) => kept,
            Err(err) => {
                eprintln!("notes: saving {path}: {err}");
                let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                let copy = save::keep(
                    &self.recovery.borrow(),
                    &name,
                    &text,
                    self.recovery_copy.borrow().as_deref(),
                    self.mode.get(),
                );
                let why = if there { reason(&err) } else { gone(&root) };
                let body = match copy {
                    Ok(copy) => {
                        let body = format!(
                            "{why}. Your text stays here, and a copy is in {}.",
                            display(&copy)
                        );
                        self.recovery_copy.replace(Some(copy));
                        body
                    }
                    Err(copy_err) => {
                        eprintln!("notes: keeping a copy of {path}: {copy_err}");
                        format!("{why}. Your text stays here until it can be.")
                    }
                };
                self.save_error.replace(Some(body.clone()));
                self.show_failed(&format!("Couldn’t save “{title}”"), &body);
                return false;
            }
        };
        self.dirty.set(false);
        self.last_read.replace(text.clone());
        self.recovery_copy.replace(None);
        if self.save_error.take().is_some() {
            self.hide_failed();
            // The folder may be a new one since the watch on it was set.
            self.schedule_rescan();
        }
        if let Some(note) = self.vault.borrow_mut().get_mut(&path) {
            note.set_text(text);
            note.modified = SystemTime::now();
        }
        if let Some(kept) = kept {
            // An earlier try's copy, when that one made it, and it may have been listed since.
            let theirs = kept
                .strip_prefix(&root)
                .map_or(theirs, |kept| kept.to_string_lossy().into_owned());
            // What isn't text is kept as a file, but is no note to list or open.
            let outside = read_text(&kept).ok();
            let listed = self.vault.borrow().get(&theirs).is_some();
            if let Some(outside) = outside.as_ref().filter(|_| !listed) {
                self.add_note(&theirs, outside);
            }
            let name = theirs
                .rsplit('/')
                .next()
                .unwrap_or(&theirs)
                .trim_end_matches(".md");
            self.show_notice(
                Tone::Warning,
                &format!("“{title}” was changed by another program while you wrote"),
                &format!("Yours is saved here; the other version is kept as “{name}”."),
                outside.map(|_| theirs.clone()),
                true,
            );
        }
        self.refresh_sidebar();
        self.refresh_list();
        self.refresh_backlinks();
        true
    }

    /// The open note's name, as the cards say it.
    pub(super) fn current_title(&self) -> Option<String> {
        let current = self.current.borrow();
        let vault = self.vault.borrow();
        vault
            .get(current.as_deref()?)
            .map(|note| note.title.clone())
    }

    /// "Try again" on the card of a failed save: writes the same file.
    pub(super) fn try_again(self: &Rc<Self>) {
        if self.dirty.get() {
            self.save();
        } else if self.vault.borrow().root.is_dir() {
            self.save_error.replace(None);
            self.hide_failed();
            self.schedule_rescan();
        }
    }

    pub fn new_note(self: &Rc<Self>) {
        if !self.save() {
            return;
        }
        let folder = self.folder.borrow().clone().unwrap_or_default();
        let path = self.vault.borrow().free_path(&folder, "Untitled");
        if !self.create(&path, "") {
            return;
        }
        self.tag.replace(None);
        self.frame.search.set_text("");
        self.refresh_sidebar();
        self.open(&path);
        self.fresh.replace(Some(path));
        self.editor.title.grab_focus();
        self.editor.title.select_region(0, -1);
    }

    /// Removes the note made with New if it's still empty when another note opens.
    pub(super) fn drop_fresh(self: &Rc<Self>, opening: &str) {
        let Some(fresh) = self.fresh.take() else {
            return;
        };
        let empty = self
            .vault
            .borrow()
            .get(&fresh)
            .is_some_and(|note| note.text.trim().is_empty());
        if fresh == opening || !empty {
            return;
        }
        let full = self.vault.borrow().full_path(&fresh);
        if read_text(&full).is_ok_and(|text| text.trim().is_empty())
            && std::fs::remove_file(&full).is_ok()
        {
            self.vault
                .borrow_mut()
                .notes
                .retain(|note| note.path != fresh);
            self.prune_tabs();
            self.refresh_sidebar();
        }
    }

    /// Writes a new note to disk and adds it to the vault. A file already there, one the list doesn't show, is
    /// never written over.
    pub(super) fn create(self: &Rc<Self>, path: &str, text: &str) -> bool {
        // Nothing is written in a folder that is not read, or not there.
        if !self.ready() {
            return false;
        }
        let full = self.vault.borrow().full_path(path);
        let made =
            std::fs::File::create_new(&full).and_then(|mut file| file.write_all(text.as_bytes()));
        if let Err(err) = made {
            eprintln!("notes: creating {path}: {err}");
            let why = if err.kind() == std::io::ErrorKind::AlreadyExists {
                "A file with that name is already there".to_owned()
            } else {
                reason(&err)
            };
            self.not_made(path, &format!("{why}."));
            return false;
        }
        self.add_note(path, text);
        true
    }

    /// Says why there is no note at `path`.
    fn not_made(self: &Rc<Self>, path: &str, why: &str) {
        let title = format!("Couldn’t make “{path}”");
        self.show_notice(Tone::Danger, &title, why, None, true);
    }

    /// Adds a note just written to the vault.
    pub(super) fn add_note(&self, path: &str, text: &str) {
        let title = path
            .rsplit('/')
            .next()
            .unwrap_or(path)
            .trim_end_matches(".md")
            .to_owned();
        let folder = path
            .rsplit_once('/')
            .map(|(folder, _)| folder.to_owned())
            .unwrap_or_default();
        self.vault.borrow_mut().notes.push(Note::new(
            path.to_owned(),
            title,
            folder,
            SystemTime::now(),
            text.to_owned(),
        ));
    }

    /// Opens the note a link points at, creating it in the vault's top folder if it doesn't
    /// exist yet, as Obsidian does.
    pub fn follow(self: &Rc<Self>, target: &str, new_tab: bool) {
        if !self.save() {
            return;
        }
        let found = self
            .vault
            .borrow()
            .resolve(target)
            .map(|note| note.path.clone());
        let path = match found {
            Some(path) => path,
            None => {
                // A link with a folder in it makes the note there, as Obsidian does, so that the link finds it.
                let path = format!("{}.md", target.trim_matches('/').trim_end_matches(".md"));
                // Never a hidden name, nor a way out of the vault.
                let hidden = path
                    .split('/')
                    .any(|part| part.is_empty() || part.starts_with('.'));
                if hidden {
                    return;
                }
                // No new name, of the note or of a folder, that a link to it would end inside.
                let mut parts = path.trim_end_matches(".md").rsplit('/');
                let name = parts.next().unwrap_or_default();
                // A folder's last “]” has a “/” after it, not the link's end.
                let problem = title_problem(name, false).or_else(|| {
                    parts.find_map(|folder| {
                        title_problem(folder.strip_suffix(']').unwrap_or(folder), false)
                    })
                });
                if let Some(problem) = problem {
                    self.not_made(&path, &sentence(problem));
                    return;
                }
                if !self.make_folders(&path) || !self.create(&path, "") {
                    return;
                }
                self.refresh_sidebar();
                path
            }
        };
        self.show(&path, new_tab);
    }

    /// Makes the folders `path` is in that aren't there, and lists them.
    fn make_folders(self: &Rc<Self>, path: &str) -> bool {
        let Some((folder, _)) = path.rsplit_once('/') else {
            return true;
        };
        if !self.ready() {
            return false;
        }
        let full = self.vault.borrow().full_path(folder);
        if !within(&self.vault.borrow().root, &full) {
            self.not_made(path, "That folder leads outside the folder of notes.");
            return false;
        }
        if full.is_dir() {
            return true;
        }
        if let Err(err) = std::fs::create_dir_all(&full) {
            eprintln!("notes: making {folder}: {err}");
            self.not_made(path, &format!("{}.", reason(&err)));
            return false;
        }
        {
            let folders = &mut self.vault.borrow_mut().folders;
            for (end, _) in folder.match_indices('/').chain([(folder.len(), "")]) {
                if !folders.iter().any(|known| known == &folder[..end]) {
                    folders.push(folder[..end].to_owned());
                }
            }
            folders.sort_by_key(|folder| folder.to_lowercase());
        }
        self.watch();
        true
    }

    /// Renames the open note's file and points every link to it at the new name.
    pub(super) fn rename(self: &Rc<Self>, title: &str) {
        let Some(old_path) = self.current.borrow().clone() else {
            return;
        };
        let (old_title, folder) = match self.vault.borrow().get(&old_path) {
            Some(note) => (note.title.clone(), note.folder.clone()),
            None => return,
        };
        let new_path = if folder.is_empty() {
            format!("{title}.md")
        } else {
            format!("{folder}/{title}.md")
        };
        let taken = new_path != old_path
            && (self.vault.borrow().get(&new_path).is_some()
                || self
                    .vault
                    .borrow()
                    .full_path(&new_path)
                    .symlink_metadata()
                    .is_ok());
        if title == old_title {
            self.editor.title.set_text(&old_title);
            return;
        }
        // A refused name stays in the title, to be put right.
        if let Some(problem) = title_problem(title, taken) {
            self.refuse(&old_path, &old_title, title, problem);
            return;
        }
        if !self.save_text() {
            return;
        }
        let (old_full, new_full) = (
            self.vault.borrow().full_path(&old_path),
            self.vault.borrow().full_path(&new_path),
        );
        if let Err(err) = std::fs::rename(&old_full, &new_full) {
            eprintln!("notes: renaming {old_path}: {err}");
            self.refuse(&old_path, &old_title, title, &reason(&err));
            return;
        }
        self.keeping.refused.replace(None);
        // A new note with a name of its own is kept, written in or not.
        if self.fresh.borrow().as_deref() == Some(old_path.as_str()) {
            self.fresh.replace(None);
        }
        // Which links go to it is told while it still has its old name. One note at a time is read as it is on disk now,
        // relinked and written: another program may have written in it since the folder was read, or since the note
        // before it was done.
        // Those whose links could not be updated.
        let mut left = Vec::new();
        let relinked: Vec<(String, String)> = {
            let vault = self.vault.borrow();
            let mut done = Vec::new();
            let others = vault.backlinks(&old_path).into_iter();
            let others = others.map(|note| (note, vault.full_path(&note.path)));
            // The note's links to itself too, in its file under the new name.
            let own = vault.get(&old_path).map(|note| (note, new_full.clone()));
            for (note, full) in others.chain(own) {
                let written = match read_text(&full) {
                    Ok(on_disk) => match vault.relink(&on_disk, &old_path, title) {
                        Some(text) => {
                            write(&full, &text).map(|()| done.push((note.path.clone(), text)))
                        }
                        None => Ok(()),
                    },
                    // Gone since the folder was read, and its links with it.
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(err) => Err(err),
                };
                if let Err(err) = written {
                    eprintln!("notes: updating links in {}: {err}", note.path);
                    let name = if note.path == old_path {
                        title
                    } else {
                        &note.title
                    };
                    left.push(format!("“{name}”"));
                }
            }
            done
        };
        {
            let mut vault = self.vault.borrow_mut();
            if let Some(note) = vault.get_mut(&old_path) {
                note.path = new_path.clone();
                note.title = title.to_owned();
            }
            for (mut path, text) in relinked {
                // The note's own: what is on screen is brought up to its file, or the next save would undo it.
                if path == old_path {
                    self.editor.reload(&text);
                    self.last_read.replace(text.clone());
                    path = new_path.clone();
                }
                if let Some(note) = vault.get_mut(&path) {
                    note.set_text(text);
                }
            }
        }
        {
            let mut state = self.state.borrow_mut();
            for pinned in state
                .pinned
                .iter_mut()
                .filter(|pinned| **pinned == old_path)
            {
                *pinned = new_path.clone();
            }
            for tab in self
                .tabs
                .borrow_mut()
                .iter_mut()
                .filter(|tab| **tab == old_path)
            {
                *tab = new_path.clone();
            }
            state.open = Some(new_path.clone());
            state.tabs = self.tabs.borrow().clone();
            state.save(&self.vault.borrow().root);
        }
        self.current.replace(Some(new_path.clone()));
        self.refresh_tabs();
        self.frame.path.set_label(&format!(
            "{}/{new_path}",
            display(&self.vault.borrow().root)
        ));
        self.refresh_sidebar();
        self.refresh_list();
        self.refresh_backlinks();
        if !left.is_empty() {
            let title = format!("Couldn’t update the links to “{title}”");
            // A card can't hold hundreds of names.
            let more = left.len().saturating_sub(5);
            left.truncate(5);
            let mut names = left.join(", ");
            if more > 0 {
                names = format!("{names} and {more} more");
            }
            let body = format!("They still say “{old_title}” in {names}.");
            self.show_notice(Tone::Warning, &title, &body, None, true);
        }
    }

    /// Says why the note keeps its name.
    fn refuse(self: &Rc<Self>, path: &str, old: &str, typed: &str, problem: &str) {
        self.keeping
            .refused
            .replace(Some((path.to_owned(), typed.to_owned())));
        let title = format!("Couldn’t rename “{old}” to “{typed}”");
        self.show_notice(Tone::Warning, &title, &sentence(problem), None, false);
    }

    /// Follows changes made outside: another editor, git, Obsidian.
    pub(super) fn watch(self: &Rc<Self>) {
        let vault = self.vault.borrow();
        let dirs = std::iter::once(vault.root.clone())
            .chain(vault.folders.iter().map(|folder| vault.root.join(folder)));
        let mut monitors = Vec::new();
        for dir in dirs {
            let Ok(monitor) = gio::File::for_path(&dir)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            else {
                continue;
            };
            let weak = Rc::downgrade(self);
            monitor.connect_changed(move |_, file, other, event| {
                let Some(notes) = weak.upgrade() else { return };
                let file = if event == gio::FileMonitorEvent::Renamed {
                    other.unwrap_or(file)
                } else {
                    file
                };
                if notes.is_own_write(file, event) {
                    return;
                }
                notes.schedule_rescan();
            });
            monitors.push(monitor);
        }
        self.monitors.replace(monitors);
    }

    /// Our own saves: temporary files, and notes whose content matches what we hold.
    pub(super) fn is_own_write(&self, file: &gio::File, event: gio::FileMonitorEvent) -> bool {
        let Some(path) = file.path() else { return true };
        // The folder itself going, or its drive.
        if event == gio::FileMonitorEvent::Unmounted || !self.vault.borrow().root.is_dir() {
            return false;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') {
            return true;
        }
        if event == gio::FileMonitorEvent::Deleted || event == gio::FileMonitorEvent::MovedOut {
            return false;
        }
        let vault = self.vault.borrow();
        let Ok(rel) = path.strip_prefix(&vault.root) else {
            return true;
        };
        let Some(note) = vault.get(&rel.to_string_lossy()) else {
            return !name.ends_with(".md") && !path.is_dir();
        };
        read_text(&path).is_ok_and(|text| text == note.text)
    }

    pub(super) fn schedule_rescan(self: &Rc<Self>) {
        if self.rescan_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(notes) = weak.upgrade() {
                notes.rescan_pending.set(false);
                notes.rescan();
            }
        });
    }

    /// Whether the folder is being read again.
    #[cfg(test)]
    pub(super) fn rescanning(&self) -> bool {
        self.keeping.reading.get()
    }

    /// Reads the folder again, off this thread, and takes in what changed.
    pub(super) fn rescan(self: &Rc<Self>) {
        if !self.ready() {
            return;
        }
        let root = self.vault.borrow().root.clone();
        if !root.is_dir() {
            self.folder_gone(&root);
            return;
        }
        // One read at a time: what is asked for during it is looked at after it.
        if self.keeping.reading.replace(true) {
            self.keeping.again.set(true);
            return;
        }
        let asked = self.asked();
        let before = held(&self.vault.borrow());
        let job =
            gio::spawn_blocking(move || Vault::read(&root, &AtomicBool::new(false), |_, _, _| {}));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let read = job.await;
            let Some(notes) = weak.upgrade() else { return };
            notes.keeping.reading.set(false);
            let again = notes.keeping.again.replace(false);
            // A folder that can't be read for now keeps the notes it showed.
            if let Ok(Ok(Some(read))) = read {
                notes.take_rescan(asked, &before, read);
            }
            if again {
                notes.rescan();
            }
        });
    }

    /// Takes in the folder as read again. Not if it has been left meanwhile, and if a note was written here since the
    /// read began, it is read once more.
    fn take_rescan(self: &Rc<Self>, asked: u64, before: &Held, read: Vault) {
        if asked != self.asked() || !self.ready() {
            return;
        }
        let root = self.vault.borrow().root.clone();
        if !root.is_dir() {
            self.folder_gone(&root);
            return;
        }
        if held(&self.vault.borrow()) != *before {
            self.rescan();
            return;
        }
        let current = self.current.borrow().clone();
        // A note with unsaved text stays open even if its file went away (moved, deleted): the next save puts it
        // back, or says why it can't.
        let was = std::mem::replace(&mut *self.vault.borrow_mut(), read);
        let unsaved = current
            .as_ref()
            .filter(|_| self.dirty.get())
            .and_then(|path| was.notes.into_iter().find(|note| note.path == *path));
        let mut gone = false;
        if let Some(note) = unsaved
            && self.vault.borrow().get(&note.path).is_none()
        {
            self.vault.borrow_mut().notes.push(note);
            gone = true;
        }
        if let Some(path) = current {
            let full = self.vault.borrow().full_path(&path);
            self.mode.set(save::mode_of(&full, self.mode.get()));
            let text = self.vault.borrow().get(&path).map(|note| note.text.clone());
            match text {
                // Text being written isn't replaced: the save keeps both.
                Some(_) if self.dirty.get() => {}
                Some(text) => {
                    if text != self.editor.text() {
                        self.editor.reload(&text);
                    }
                    self.last_read.replace(text);
                }
                None => {
                    self.current.replace(None);
                    self.dirty.set(false);
                    // A page over the note stays.
                    if self.stack.visible_child_name().as_deref() == Some("note") {
                        self.stack.set_visible_child_name("empty");
                    }
                }
            }
        }
        self.prune_tabs();
        self.watch();
        self.refresh_sidebar();
        self.refresh_list();
        self.refresh_backlinks();
        self.refresh_page();
        if gone {
            self.save_text();
        }
    }
}

impl Notes {
    /// The whole folder has gone (a drive pulled): what is on screen stays, nothing is written, and the card says so.
    fn folder_gone(self: &Rc<Self>, root: &Path) {
        if self.dirty.get() {
            // Fails, with the card and a copy.
            self.save_text();
            return;
        }
        let why = gone(root);
        let (title, body) = match self.current_title() {
            Some(title) => (
                format!("Couldn’t save “{title}”"),
                format!("{why}. Your text stays here."),
            ),
            None => (why, "Nothing is written until it is back.".to_owned()),
        };
        self.save_error.replace(Some(body.clone()));
        self.show_failed(&title, &body);
    }
}

fn gone(root: &Path) -> String {
    format!("The folder {} isn’t there", display(root))
}

/// What the system says went wrong, without its error number.
fn reason(err: &std::io::Error) -> String {
    let said = err.to_string();
    said.split(" (os error ").next().unwrap_or(&said).to_owned()
}

/// Writes through a hidden temporary file and a rename, so a crash never leaves half a note.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    autark_common::files::write_atomically(path, text.as_bytes())
}

/// `problem` as a card says it.
fn sentence(problem: &str) -> String {
    let mut letters = problem.chars();
    let first = letters.next().map(char::to_uppercase);
    let rest: String = first.into_iter().flatten().chain(letters).collect();
    format!("{rest}.")
}

/// Whether what is made at `folder` stays in `root`: the nearest folder there already is may be a link out of it.
fn within(root: &Path, folder: &Path) -> bool {
    let there = folder
        .ancestors()
        .find(|dir| dir.symlink_metadata().is_ok());
    let there = there.and_then(|dir| dir.canonicalize().ok());
    there
        .zip(root.canonicalize().ok())
        .is_some_and(|(there, root)| there.starts_with(root))
}

/// Why `title` can't name a note, or `None` when it can. `taken`: another note has that name.
fn title_problem(title: &str, taken: bool) -> Option<&'static str> {
    if title.is_empty() {
        Some("a note needs a name")
    } else if title.contains('/') {
        Some("a name can't have “/” in it")
    } else if title.contains(['#', '|']) || title.contains("]]") || title.ends_with(']') {
        Some(
            "a name can't have “#”, “|” or “]]” in it or end in “]”, which would break links to it",
        )
    } else if title.starts_with('.') {
        Some("a name starting with “.” would hide the note")
    } else if taken {
        Some("another note already has that name")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_name_says_why() {
        assert_eq!(title_problem("Plan", false), None);
        assert_eq!(title_problem("", false), Some("a note needs a name"));
        assert_eq!(
            title_problem("a/b", false),
            Some("a name can't have “/” in it")
        );
        assert!(title_problem(".hidden", false).is_some());
        // Marks a link ends at. A last “]” runs into the link's own.
        for title in ["C#", "a|b", "x]]", "Plan [draft]"] {
            assert_eq!(
                title_problem(title, false),
                Some(
                    "a name can't have “#”, “|” or “]]” in it or end in “]”, which would break links to it"
                ),
                "{title}"
            );
        }
        assert_eq!(title_problem("[draft] Plan", false), None);
        assert_eq!(
            title_problem("Plan", true),
            Some("another note already has that name")
        );
    }
}

#[cfg(test)]
mod widgets {
    use std::path::PathBuf;

    use super::super::cards::widgets::{button, shown};
    use super::super::testing::*;
    use super::*;

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_is_read_again_off_the_main_thread() {
        let app = app();
        let root = vault("again-off", &[("A.md", "a")]);
        let notes = notes(&app, &root);
        std::fs::write(root.join("Theirs.md"), "from git").unwrap();
        notes.rescan();
        let listed = || notes.vault.borrow().get("Theirs.md").is_some();
        assert!(!listed(), "read while the caller waited");
        let start = std::time::Instant::now();
        while !listed() {
            assert!(start.elapsed() < Duration::from_secs(10), "never taken in");
            settle();
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A read of the folder again as it would have come back, had it begun now.
    fn read_now(notes: &Notes) -> (u64, Held, Vault) {
        let vault = notes.vault.borrow();
        (notes.asked(), held(&vault), Vault::scan(&vault.root))
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_note_made_while_the_folder_is_read_again_is_not_lost_to_the_older_read() {
        let app = app();
        let root = vault("again-made", &[("A.md", "a")]);
        let notes = notes(&app, &root);
        let (asked, before, read) = read_now(&notes);
        notes.new_note();
        typed(&notes, "mine");
        notes.take_rescan(asked, &before, read);
        assert_eq!(current(&notes).as_deref(), Some("Untitled.md"));
        assert_eq!(notes.editor.text(), "mine");
        assert!(notes.vault.borrow().get("Untitled.md").is_some());
        assert!(notes.rescanning(), "read once more");
        assert!(notes.save());
        rescanned(&notes);
        assert_eq!(notes.editor.text(), "mine");
        assert_eq!(notes.vault.borrow().notes.len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_that_goes_while_it_is_read_again_keeps_what_was_listed() {
        let app = app();
        let root = vault("again-gone", &[("A.md", "a")]);
        let notes = notes(&app, &root);
        let (asked, before, _) = read_now(&notes);
        std::fs::remove_dir_all(&root).unwrap();
        notes.take_rescan(asked, &before, Vault::empty(&root));
        assert_eq!(notes.vault.borrow().notes.len(), 1);
        assert!(notes.cards.said().contains("isn’t there"));
        assert!(!root.exists());
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_read_of_a_folder_since_left_is_dropped() {
        let app = app();
        let first = vault("again-first", &[("First.md", "1")]);
        let second = vault("again-second", &[("Second.md", "2")]);
        let notes = notes(&app, &first);
        notes.rescan();
        notes.set_vault(&second);
        while notes.rescanning() {
            settle();
        }
        let vault = notes.vault.borrow();
        let paths: Vec<_> = vault.notes.iter().map(|note| &note.path).collect();
        assert_eq!(paths, ["Second.md"]);
        std::fs::remove_dir_all(&first).unwrap();
        std::fs::remove_dir_all(&second).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_note_that_cannot_be_saved_stays_open_with_its_text() {
        let app = app();
        let root = vault("unsaved", &[("a/One.md", "one"), ("Two.md", "two")]);
        let notes = notes(&app, &root);
        notes.open("a/One.md");
        typed(&notes, " and more");
        // Another program moves the folder away before the save.
        std::fs::rename(root.join("a"), root.join("b")).unwrap();
        notes.open("Two.md");
        assert_eq!(
            current(&notes).as_deref(),
            Some("a/One.md"),
            "stays on the note"
        );
        assert_eq!(notes.editor.text(), "one and more");
        assert!(notes.cards.alert.reveals_child());
        assert!(notes.cards.said().starts_with("Couldn’t save “One”"));
        let copy = notes
            .recovery_copy
            .borrow()
            .clone()
            .expect("a recovery copy");
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "one and more");
        // The rescan the move sets off keeps it open too.
        rescanned(&notes);
        assert_eq!(current(&notes).as_deref(), Some("a/One.md"));
        assert_eq!(notes.editor.text(), "one and more");
        // Once it can be saved, it is, and the error goes.
        std::fs::create_dir_all(root.join("a")).unwrap();
        assert!(notes.save());
        assert_eq!(
            std::fs::read_to_string(root.join("a/One.md")).unwrap(),
            "one and more"
        );
        assert!(!notes.cards.alert.reveals_child());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn an_outside_change_while_typing_is_kept_beside_ours() {
        let app = app();
        let root = vault("outside", &[("Plan.md", "first")]);
        let notes = notes(&app, &root);
        notes.open("Plan.md");
        typed(&notes, " typed");
        std::fs::write(root.join("Plan.md"), "from git").unwrap();
        rescanned(&notes);
        assert_eq!(
            notes.editor.text(),
            "first typed",
            "what is typed isn't replaced"
        );
        assert!(notes.save());
        assert_eq!(
            std::fs::read_to_string(root.join("Plan.md")).unwrap(),
            "first typed"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("Plan (changed outside).md")).unwrap(),
            "from git"
        );
        assert!(
            notes
                .vault
                .borrow()
                .get("Plan (changed outside).md")
                .is_some()
        );
        assert!(notes.cards.said().contains("changed by another program"));
        // With nothing typed, a change outside simply shows.
        std::fs::write(root.join("Plan.md"), "pulled").unwrap();
        rescanned(&notes);
        assert_eq!(notes.editor.text(), "pulled");
        typed(&notes, "!");
        assert!(notes.save());
        assert!(!root.join("Plan (changed outside) 2.md").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_private_note_stays_private_in_its_copies_and_made_again() {
        use std::os::unix::fs::PermissionsExt;

        let mode = |path: PathBuf| path.metadata().unwrap().permissions().mode() & 0o777;
        let app = app();
        let root = vault("private", &[("Plan.md", "first")]);
        let plan = root.join("Plan.md");
        std::fs::set_permissions(&plan, std::fs::Permissions::from_mode(0o600)).unwrap();
        let notes = notes(&app, &root);
        let (away, copies) = (root.with_extension("away"), root.with_extension("copies"));
        notes.recovery.replace(copies.clone());
        notes.open("Plan.md");
        typed(&notes, " typed");
        std::fs::write(&plan, "from git").unwrap();
        assert!(notes.save());
        assert_eq!(mode(root.join("Plan (changed outside).md")), 0o600);
        assert_eq!(mode(plan.clone()), 0o600);
        // Deleted by another program, and written again.
        std::fs::remove_file(&plan).unwrap();
        typed(&notes, " more");
        assert!(notes.save());
        assert_eq!(mode(plan.clone()), 0o600);
        // Its folder gone: the recovery copy.
        std::fs::rename(&root, &away).unwrap();
        typed(&notes, "!");
        assert!(!notes.save());
        let copy = notes.recovery_copy.borrow().clone().expect("a copy");
        assert_eq!(mode(copy), 0o600);
        std::fs::remove_dir_all(&away).unwrap();
        std::fs::remove_dir_all(&copies).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_typed_title_is_kept_on_ctrl_n_and_a_refused_one_says_why() {
        let app = app();
        let root = vault("title", &[("Other.md", "x")]);
        let notes = notes(&app, &root);
        notes.new_note();
        assert_eq!(current(&notes).as_deref(), Some("Untitled.md"));
        // The title still has focus when Ctrl+N comes.
        notes.editor.title.set_text("Shopping");
        notes.new_note();
        assert!(
            root.join("Shopping.md").exists(),
            "renamed, and kept though empty"
        );
        assert!(
            !root.join("Untitled.md").exists() || current(&notes).as_deref() == Some("Untitled.md")
        );
        notes.editor.title.set_text("a/b");
        notes.open("Other.md");
        assert!(
            notes.cards.said().contains("can't have “/”"),
            "{}",
            notes.cards.said()
        );
        notes.open("Shopping.md");
        notes.editor.title.set_text("Other");
        notes.open("Other.md");
        assert!(notes.cards.said().contains("already has that name"));
        assert!(root.join("Shopping.md").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn an_empty_new_note_goes_when_the_window_closes() {
        let app = app();
        let root = vault("fresh", &[("Other.md", "x")]);
        let notes = notes(&app, &root);
        notes.window.present();
        settle();
        notes.new_note();
        assert!(root.join("Untitled.md").exists());
        notes.window.close();
        settle();
        assert!(!root.join("Untitled.md").exists());
        assert!(root.join("Other.md").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_save_that_changes_nothing_shown_leaves_the_lists_be() {
        let app = app();
        let root = vault(
            "lists",
            &[
                (
                    "Long.md",
                    &format!("Heading line\n\n{}", "body ".repeat(60)),
                ),
                ("Other.md", "x"),
            ],
        );
        let notes = notes(&app, &root);
        notes.open("Long.md");
        // Saved once, it is the newest note, at the top.
        typed(&notes, " first");
        assert!(notes.save());
        // A row, not the heading over it, which is kept through a rebuild.
        let row = || {
            std::iter::successors(notes.list.rows.first_child(), |child| child.next_sibling())
                .find(|child| child.has_css_class("note"))
                .expect("a row")
        };
        let (list, folders) = (row(), notes.sidebar.folders.first_child());
        typed(&notes, " more");
        assert!(notes.save());
        assert_eq!(row(), list, "the list wasn't rebuilt");
        assert_eq!(
            notes.sidebar.folders.first_child(),
            folders,
            "the sidebar wasn't rebuilt"
        );
        // A new tag does change the sidebar.
        typed(&notes, " #idea");
        assert!(notes.save());
        assert_ne!(notes.sidebar.folders.first_child(), folders);
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn typed_text_is_written_when_the_note_is_left_for_another_a_tab_or_by_closing() {
        let app = app();
        let root = vault("left", &[("A.md", "a"), ("B.md", "b")]);
        let notes = notes(&app, &root);
        notes.window.present();
        let a = || std::fs::read_to_string(root.join("A.md")).unwrap();
        notes.open("A.md");
        typed(&notes, "1");
        notes.open("B.md");
        assert_eq!(a(), "a1", "another note");
        notes.open("A.md");
        typed(&notes, "2");
        notes.show("B.md", true);
        assert_eq!(a(), "a12", "a new tab");
        notes.open("A.md");
        typed(&notes, "3");
        notes.open("B.md");
        assert_eq!(a(), "a123", "back to a tab");
        notes.open("A.md");
        typed(&notes, "4");
        let at = notes.tab.get();
        notes.close_tab(at);
        assert_eq!(a(), "a1234", "its tab closed");
        notes.open("A.md");
        typed(&notes, "5");
        notes.window.close();
        assert_eq!(a(), "a12345", "the window closed");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_failed_save_keeps_one_copy_and_its_card_until_a_save_works() {
        let app = app();
        let root = vault("card", &[("a/One.md", "one")]);
        let notes = notes(&app, &root);
        notes.open("a/One.md");
        typed(&notes, " two");
        mode(&root.join("a"), 0o555);
        assert!(!notes.save());
        let said = notes.cards.said();
        assert!(said.starts_with("Couldn’t save “One”"), "{said}");
        assert!(
            said.contains("Permission denied. Your text stays here"),
            "{said}"
        );
        typed(&notes, " three");
        assert!(!notes.save());
        let copies: Vec<_> = std::fs::read_dir(root.join(".recovery"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(read(copies[0].path()), "one two three");
        // Another thing going wrong doesn't take the card away.
        notes.editor.title.set_text("x/y");
        assert!(!notes.save());
        let said = notes.cards.said();
        assert!(said.contains("Couldn’t save “One”"), "{said}");
        // Trying again while it still can't changes nothing.
        button(&notes.cards.alert, "Try again").emit_clicked();
        assert!(notes.dirty.get());
        assert_eq!(read(root.join("a/One.md")), "one");
        mode(&root.join("a"), 0o755);
        notes.editor.title.set_text("One");
        button(&notes.cards.alert, "Try again").emit_clicked();
        assert_eq!(read(root.join("a/One.md")), "one two three");
        assert!(!notes.dirty.get());
        assert!(!notes.cards.said().contains("Couldn’t save"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_new_note_that_was_typed_in_is_never_removed() {
        let app = app();
        let root = vault("touched", &[("Other.md", "x")]);
        let notes = notes(&app, &root);
        notes.new_note();
        settle();
        typed(&notes, "words");
        assert!(notes.save());
        // Emptied again: it is the writer's note now, empty or not.
        notes.editor.buffer.set_text("");
        notes.open("Other.md");
        assert!(root.join("Untitled.md").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_refused_name_stays_as_typed_and_is_said_once() {
        let app = app();
        let root = vault("refused", &[("Plan.md", "plan"), ("Other.md", "x")]);
        let notes = notes(&app, &root);
        notes.open("Plan.md");
        notes.editor.title.set_text("Other");
        notes.rename("Other");
        assert_eq!(notes.editor.title.text(), "Other");
        let said = notes.cards.said();
        assert!(
            said.starts_with("Couldn’t rename “Plan” to “Other”"),
            "{said}"
        );
        assert!(
            said.contains("Another note already has that name."),
            "{said}"
        );
        assert_eq!(read(root.join("Plan.md")), "plan");
        assert_eq!(read(root.join("Other.md")), "x");
        // Closed, it isn't brought back by each save after.
        shown::<gtk::Button>(notes.cards.alert.upcast_ref())
            .into_iter()
            .find(|button| button.has_css_class("card-close"))
            .expect("a way to close the card")
            .emit_clicked();
        typed(&notes, " more");
        assert!(notes.save());
        assert_eq!(notes.cards.said(), "");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_name_with_spaces_round_it_is_kept_until_the_title_is_edited() {
        let app = app();
        let root = vault(
            "keeping-spaces",
            &[(" Spaced .md", "text"), ("Other.md", "other")],
        );
        let notes = notes(&app, &root);
        notes.window.present();
        let spaced = || root.join(" Spaced .md").exists();

        // Left for another note, with text typed in it.
        notes.open(" Spaced .md");
        typed(&notes, " more");
        notes.open("Other.md");
        assert!(spaced(), "leaving the note renamed it");

        // The title field visited and left, nothing typed in it.
        notes.open(" Spaced .md");
        notes.editor.title.grab_focus();
        settle();
        notes.editor.view.grab_focus();
        settle();
        assert!(spaced(), "passing through the title renamed it");
        assert_eq!(notes.editor.title.text(), " Spaced ");

        // Edited, it is renamed, to the name without the spaces.
        notes.editor.title.set_text(" Spaced twice ");
        assert!(notes.save());
        assert!(!spaced());
        assert!(root.join("Spaced twice.md").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn links_are_rewritten_in_the_note_as_it_is_on_disk() {
        let app = app();
        let root = vault("relink", &[("A.md", "see [[B]]"), ("B.md", "b")]);
        let notes = notes(&app, &root);
        notes.open("B.md");
        std::fs::write(root.join("A.md"), "see [[B]] and what sync added").unwrap();
        notes.rename("C");
        assert_eq!(read(root.join("A.md")), "see [[C]] and what sync added");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn links_a_rename_could_not_update_are_said_on_a_card() {
        use std::os::unix::fs::PermissionsExt;

        let app = app();
        let root = vault(
            "relink-shut",
            &[
                ("Shut/A.md", "see [[B]]"),
                ("Shut/C.md", "[[B|too]]"),
                ("Free.md", "[[B]]"),
                ("B.md", "b"),
            ],
        );
        let notes = notes(&app, &root);
        notes.open("B.md");
        let shut = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(root.join("Shut"), mode).unwrap();
        };
        shut(0o500);
        notes.rename("New");
        shut(0o700);
        assert_eq!(read(root.join("Free.md")), "[[New]]");
        assert_eq!(read(root.join("Shut/A.md")), "see [[B]]");
        let said = notes.cards.said();
        assert!(
            said.starts_with("Couldn’t update the links to “New”"),
            "{said}"
        );
        assert!(said.contains("still say “B” in “A”, “C”."), "{said}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_renamed_notes_links_to_itself_follow_it() {
        let app = app();
        let root = vault(
            "relink-own",
            &[("Plan.md", "see [[Plan#Top]] and [[Plan|me]]")],
        );
        let notes = notes(&app, &root);
        notes.open("Plan.md");
        notes.editor.title.set_text("Budget");
        notes.commit_title();
        let renamed = "see [[Budget#Top]] and [[Budget|me]]";
        assert_eq!(read(root.join("Budget.md")), renamed);
        assert_eq!(notes.editor.text(), renamed);
        // What is typed next is saved over the new links, with nothing taken for another program's change.
        typed(&notes, " and more");
        assert!(notes.save());
        assert_eq!(read(root.join("Budget.md")), format!("{renamed} and more"));
        assert_eq!(
            std::fs::read_dir(&root)
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .path()
                        .extension()
                        .is_some_and(|ext| ext == "md")
                })
                .count(),
            1
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_ending_in_a_bracket_still_takes_new_notes() {
        let app = app();
        let root = vault("bracket-folder", &[("Old [2025]/A.md", "a")]);
        let notes = notes(&app, &root);
        notes.follow("Old [2025]/New", false);
        assert!(
            root.join("Old [2025]/New.md").exists(),
            "{}",
            notes.cards.said()
        );
        // With the “/” after it, “x]]” still ends a link.
        notes.follow("x]]/New", false);
        assert!(!root.join("x]]").exists(), "made a folder a link ends in");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_card_names_the_first_five_notes_and_counts_the_rest() {
        use std::os::unix::fs::PermissionsExt;

        let app = app();
        let linking: Vec<String> = ('A'..='H').map(|n| format!("Shut/{n}.md")).collect();
        let mut files: Vec<(&str, &str)> = linking
            .iter()
            .map(|path| (path.as_str(), "[[Old]]"))
            .collect();
        files.push(("Old.md", "old"));
        let root = vault("relink-many", &files);
        let notes = notes(&app, &root);
        notes.open("Old.md");
        let shut = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(root.join("Shut"), mode).unwrap();
        };
        shut(0o500);
        notes.rename("New");
        shut(0o700);
        let said = notes.cards.said();
        assert!(
            said.contains("in “A”, “B”, “C”, “D”, “E” and 3 more."),
            "{said}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn words_another_program_adds_while_links_are_rewritten_stay() {
        let app = app();
        let linking: Vec<String> = (0..200).map(|n| format!("L{n:03}.md")).collect();
        let mut files: Vec<(&str, &str)> = linking
            .iter()
            .map(|path| (path.as_str(), "see [[Old]]"))
            .collect();
        files.push(("Old.md", "old"));
        let root = vault("relink-meanwhile", &files);
        let notes = notes(&app, &root);
        notes.open("Old.md");
        let (first, last) = (root.join("L000.md"), root.join("L199.md"));
        // Adds its words to the last note as soon as the first one has been rewritten.
        let theirs = std::thread::spawn(move || {
            let start = std::time::Instant::now();
            while !read(first.clone()).contains("[[New]]") {
                assert!(start.elapsed() < Duration::from_secs(10), "never rewritten");
            }
            let mut file = std::fs::File::options().append(true).open(last).unwrap();
            std::io::Write::write_all(&mut file, b" and their words").unwrap();
        });
        notes.rename("New");
        theirs.join().unwrap();
        assert_eq!(read(root.join("L199.md")), "see [[New]] and their words");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_link_into_a_folder_makes_the_note_there_and_then_finds_it() {
        let app = app();
        let root = vault("dir-link", &[("One.md", "[[Dir/Sub/New]] [[../Out]]")]);
        let notes = notes(&app, &root);
        notes.open("One.md");
        notes.follow("Dir/Sub/New", false);
        assert_eq!(current(&notes).as_deref(), Some("Dir/Sub/New.md"));
        assert!(root.join("Dir/Sub/New.md").is_file());
        {
            let vault = notes.vault.borrow();
            assert_eq!(vault.folders, ["Dir", "Dir/Sub"]);
            assert_eq!(vault.resolve("Dir/Sub/New").unwrap().path, "Dir/Sub/New.md");
        }
        // Never out of the vault.
        notes.follow("../Out", false);
        assert!(!root.parent().unwrap().join("Out.md").exists());
        assert_eq!(current(&notes).as_deref(), Some("Dir/Sub/New.md"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_rename_rewrites_only_the_links_that_go_to_the_note() {
        let app = app();
        let root = vault(
            "relink-folders",
            &[
                ("Plan.md", "top"),
                ("Work/Plan.md", "work"),
                ("A.md", "[[Plan]] and [[Work/Plan#Now|the work plan]]"),
                ("B.md", "only [[Work/Plan]]"),
                ("Other/Only.md", "only"),
                ("C.md", "[[Only]]"),
            ],
        );
        let notes = notes(&app, &root);
        notes.open("Work/Plan.md");
        notes.rename("Budget");
        assert_eq!(
            read(root.join("A.md")),
            "[[Plan]] and [[Work/Budget#Now|the work plan]]"
        );
        assert_eq!(read(root.join("B.md")), "only [[Work/Budget]]");
        let linking: Vec<_> = notes
            .vault
            .borrow()
            .backlinks("Work/Budget.md")
            .iter()
            .map(|link| link.path.clone())
            .collect();
        assert_eq!(linking, ["A.md", "B.md"]);
        // A name another note has is written with its folder, or the link would go to that one.
        notes.open("Other/Only.md");
        notes.rename("Plan");
        assert_eq!(read(root.join("C.md")), "[[Other/Plan]]");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn their_version_that_is_not_text_is_kept_but_not_listed() {
        let app = app();
        let root = vault("theirs-nul", &[("A.md", "one")]);
        let notes = notes(&app, &root);
        notes.open("A.md");
        typed(&notes, " mine");
        std::fs::write(root.join("A.md"), "their\0bytes").unwrap();
        assert!(notes.save());
        let theirs = "A (changed outside).md";
        assert_eq!(std::fs::read(root.join(theirs)).unwrap(), b"their\0bytes");
        assert!(notes.vault.borrow().get(theirs).is_none());
        assert!(notes.cards.said().contains("changed by another program"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_link_through_a_linked_folder_makes_nothing_outside_the_folder_of_notes() {
        let app = app();
        let root = vault("through-link", &[("One.md", "[[out/New]]")]);
        let outside = vault("through-link-outside", &[]);
        std::os::unix::fs::symlink(&outside, root.join("out")).unwrap();
        let notes = notes(&app, &root);
        notes.open("One.md");
        for target in ["out/New", "out/Sub/New"] {
            notes.follow(target, false);
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "{target}");
            assert_eq!(current(&notes).as_deref(), Some("One.md"));
            let said = notes.cards.said();
            assert!(said.starts_with("Couldn’t make"), "{said}");
        }
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn no_note_is_made_with_marks_that_would_break_its_links() {
        let app = app();
        let root = vault("marks", &[("One.md", "[[C# notes]]"), ("C#.md", "old")]);
        let notes = notes(&app, &root);
        notes.open("One.md");
        notes.follow("New [draft]]", false);
        assert!(!root.join("New [draft]].md").exists());
        assert!(
            notes.cards.said().contains("name can't have"),
            "{}",
            notes.cards.said()
        );
        assert_eq!(current(&notes).as_deref(), Some("One.md"));
        // A file named so already still opens and saves.
        notes.open("C#.md");
        typed(&notes, " and more");
        assert!(notes.save());
        assert_eq!(read(root.join("C#.md")), "old and more");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_new_note_is_never_made_over_a_file() {
        let app = app();
        let root = vault("over", &[("One.md", "[[Raw]]")]);
        // Not UTF-8, so it is no note of the list: a link to its name must not empty it.
        std::fs::write(root.join("Raw.md"), [0xff, 0xfe, 0x41]).unwrap();
        let notes = notes(&app, &root);
        notes.open("One.md");
        notes.follow("Raw", false);
        assert_eq!(
            std::fs::read(root.join("Raw.md")).unwrap(),
            [0xff, 0xfe, 0x41]
        );
        let said = notes.cards.said();
        assert!(said.starts_with("Couldn’t make “Raw.md”"), "{said}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn what_cannot_be_trashed_stays_listed_pinned_and_in_its_tab() {
        let app = app();
        let root = vault("no-trash", &[("shut/A.md", "a"), ("B.md", "b")]);
        let notes = notes(&app, &root);
        notes.open("shut/A.md");
        notes.show("B.md", true);
        notes.toggle_pin("shut/A.md");
        mode(&root.join("shut"), 0o555);
        notes.trash("shut/A.md");
        assert!(root.join("shut/A.md").exists());
        assert!(notes.vault.borrow().get("shut/A.md").is_some());
        assert!(notes.state.borrow().is_pinned("shut/A.md"));
        assert!(notes.tabs.borrow().iter().any(|tab| tab == "shut/A.md"));
        let said = notes.cards.said();
        assert!(said.starts_with("Couldn’t move “A” to the Trash"), "{said}");
        mode(&root.join("shut"), 0o755);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_note_whose_text_cannot_be_saved_is_not_trashed() {
        let app = app();
        let root = vault("keep", &[("shut/A.md", "a"), ("B.md", "b")]);
        let notes = notes(&app, &root);
        notes.open("shut/A.md");
        typed(&notes, " typed");
        mode(&root.join("shut"), 0o555);
        notes.trash("shut/A.md");
        assert_eq!(current(&notes).as_deref(), Some("shut/A.md"));
        assert_eq!(notes.editor.text(), "a typed");
        assert!(notes.dirty.get());
        assert!(root.join("shut/A.md").exists());
        let said = notes.cards.said();
        assert!(said.contains("Couldn’t move “A” to the Trash"), "{said}");
        assert!(said.contains("Couldn’t save “A”"), "{said}");
        mode(&root.join("shut"), 0o755);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn when_the_folder_goes_the_screen_stays_and_nothing_is_written() {
        let app = app();
        let root = vault("gone-all", &[("sub/A.md", "a"), ("B.md", "b")]);
        let away = root.with_extension("away");
        let copies = root.with_extension("copies");
        let notes = notes(&app, &root);
        notes.recovery.replace(copies.clone());
        notes.open("sub/A.md");
        std::fs::rename(&root, &away).unwrap();
        rescanned(&notes);
        assert_eq!(current(&notes).as_deref(), Some("sub/A.md"));
        assert_eq!(notes.editor.text(), "a");
        assert_eq!(notes.vault.borrow().notes.len(), 2, "the list stays");
        let said = notes.cards.said();
        assert!(said.starts_with("Couldn’t save “A”"), "{said}");
        assert!(said.contains("isn’t there"), "{said}");
        // Nothing to write yet, and still no folder.
        button(&notes.cards.alert, "Try again").emit_clicked();
        assert!(!root.exists());
        typed(&notes, " typed");
        assert!(!notes.save());
        notes.new_note();
        notes.toggle_pin("B.md");
        assert!(!root.exists(), "no folder is made in its place");
        let copy = notes.recovery_copy.borrow().clone().expect("a copy");
        assert_eq!(read(copy), "a typed");
        std::fs::rename(&away, &root).unwrap();
        button(&notes.cards.alert, "Try again").emit_clicked();
        assert_eq!(read(root.join("sub/A.md")), "a typed");
        assert!(!notes.cards.said().contains("Couldn’t save"));
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&copies).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_change_outside_behind_a_page_shows_in_the_note() {
        let app = app();
        let root = vault("behind", &[("Plan.md", "first"), ("B.md", "b")]);
        let notes = notes(&app, &root);
        notes.open("Plan.md");
        notes.go(Page::Graph);
        std::fs::write(root.join("Plan.md"), "pulled").unwrap();
        rescanned(&notes);
        assert_eq!(notes.editor.text(), "pulled");
        // Deleted behind the page, the page stays.
        std::fs::remove_file(root.join("Plan.md")).unwrap();
        rescanned(&notes);
        assert_eq!(current(&notes), None);
        assert_eq!(notes.stack.visible_child_name().as_deref(), Some("graph"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
