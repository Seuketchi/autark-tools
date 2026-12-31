//! The file chooser dialog: a window that picks (`picker::open`) with the portal's request laid on it. Under the
//! files are the name to save as, the file type, the app's own choices, and Cancel and the answer's button.
//!
//! `ask` shows one and is told the `proto::Answer`, or `None` when it was closed without one. Closing the window it
//! gives back (`window.close()`) takes the request back.
//!
//! Each dialog reads `files.toml` afresh and writes nothing there. Where it was answered from and how its view was
//! set are kept in `$XDG_STATE_HOME/autark/picker.toml`.

use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde::{Deserialize, Serialize};

use crate::App;
use crate::entry::{Entry, Sort, tilde};
use crate::listing;
use crate::nav::{self, Location};
use crate::picker::proto::{self, Answer, Choice, Filter, Rule};
use crate::picker::{self, Pick, readable};
use crate::speak;
use crate::state::{self, State};
use crate::window::{Mode, Window};

/// What an app asks for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Request {
    /// One file or several, or folders.
    Open(proto::OpenFile),
    /// A name to save one file under.
    Save(proto::SaveFile),
    /// A folder to save several files in.
    SaveFiles(proto::SaveFiles),
}

impl Request {
    pub(crate) fn common(&self) -> &proto::Common {
        match self {
            Request::Open(open) => &open.common,
            Request::Save(save) => &save.common,
            Request::SaveFiles(save) => &save.common,
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Request::Open(open) if open.directory => Kind::Folders {
                multiple: open.multiple,
            },
            Request::Open(open) => Kind::Files {
                multiple: open.multiple,
            },
            Request::Save(_) => Kind::Save,
            Request::SaveFiles(_) => Kind::SaveFiles,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Files { multiple: bool },
    Folders { multiple: bool },
    Save,
    SaveFiles,
}

impl Kind {
    /// Whether only folders are listed: what is chosen is a folder.
    fn folders(self) -> bool {
        matches!(self, Kind::Folders { .. } | Kind::SaveFiles)
    }

    fn several(self) -> bool {
        matches!(
            self,
            Kind::Files { multiple: true } | Kind::Folders { multiple: true }
        )
    }

    fn accept_label(self) -> &'static str {
        match self {
            Kind::Files { .. } => "_Open",
            Kind::Folders { .. } => "_Select",
            Kind::Save | Kind::SaveFiles => "_Save",
        }
    }
}

/// How many characters of a string an app sent are shown.
const SHOWN: usize = 200;
/// The same for an item of a drop-down, which can't be ellipsized short of a factory of our own, and that would lose
/// the tick on the chosen one.
const IN_A_LIST: usize = 48;

/// How many rows the answer's bar shows before they scroll.
const ROWS: i32 = 5;

/// How wide the labels of the answer's rows are at least, and the search field, as drawn.
const LABEL: i32 = 64;
const SEARCH: i32 = 180;

/// Where one of the app's choices is answered.
enum Chooser {
    List(gtk::DropDown, Vec<String>),
    Check(gtk::CheckButton),
}

/// One dialog's request and the widgets it adds to the window.
pub(crate) struct Dialog {
    request: Request,
    title: String,
    kind: Kind,
    /// The file types offered; none where folders are chosen.
    filters: Vec<Filter>,
    /// Which of `filters` is on.
    on: Cell<usize>,
    types: Option<gtk::DropDown>,
    name: Option<gtk::Entry>,
    /// A name as it is on disk, for when the field still shows it: one that isn't UTF-8 can't be read back from it.
    given: RefCell<Option<OsString>>,
    /// The file whose name was last put in the field, so a list read again doesn't undo what was typed since.
    copied: RefCell<Option<PathBuf>>,
    /// The one selected, where only one may be.
    only: RefCell<Option<PathBuf>>,
    choices: Vec<(String, Chooser)>,
    bar: gtk::Box,
    /// The last row of `bar`: the note or the window's status, Cancel and the answer's button.
    buttons: gtk::Box,
    /// The warning sign before `note`.
    sign: gtk::Image,
    /// Why the answer's button is off.
    note: gtk::Label,
    accept: gtk::Button,
    cancel: gtk::Button,
    /// The folder it was answered from, to start in next time.
    from: RefCell<Option<PathBuf>>,
    /// A question that is up, to take back when the window goes.
    asking: RefCell<Option<glib::WeakRef<gtk::Window>>>,
}

/// `name` on one line, whatever is in it.
fn one_line(name: &OsStr) -> String {
    name.to_string_lossy()
        .chars()
        .map(|c| match c {
            // They break a line in a label just as a newline does.
            '\u{2028}' | '\u{2029}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

/// A string an app sent, as it is shown: on one line and only so much of it, since a very long one makes a window
/// too big to draw. What the app is told back is as it sent it.
fn clip(text: &str, most: usize) -> String {
    let mut line = one_line(OsStr::new(text));
    if let Some((end, _)) = line.char_indices().nth(most) {
        line.truncate(end);
        line.push('…');
    }
    line
}

/// Ends `label` in "…" past `chars` characters, or sooner where there is less room, so that no words of an app's
/// widen the dialog past the screen.
fn ellipsize(label: &gtk::Label, chars: i32) {
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(chars);
}

/// Makes the dialog for `request` under `title`, and tells `done` once how it went. The window it gives back is the
/// caller's to present; closed or destroyed, before that or after, it answers `None`.
/// `shared` is from `App::for_picking`, and `picker::start` has run.
pub fn ask(
    app: &gtk::Application,
    shared: &Rc<App>,
    title: &str,
    request: Request,
    done: impl FnOnce(Option<Answer>) + 'static,
) -> Rc<Window> {
    assert!(
        shared.state.borrow().read_only,
        "a dialog goes with App::for_picking"
    );
    let remembered = Remembered::load(&Remembered::path());
    let mut state = State::load_read_only();
    if shared.windows.borrow().is_empty() {
        remembered.apply(&mut state);
    } else {
        // Another dialog is up: the view stays as it is set there, which that one has yet to keep.
        let now = shared.state.borrow();
        state.list_view = now.list_view;
        state.sort_by = now.sort_by;
        state.sort_descending = now.sort_descending;
        state.icon_size = now.icon_size;
    }
    *shared.state.borrow_mut() = state;

    let folder = request
        .common()
        .folder
        .clone()
        .filter(|folder| folder.is_dir())
        .or_else(|| remembered.folder().filter(|folder| folder.is_dir()));
    let dialog = Rc::new(Dialog::new(title, request));
    let answered = dialog.clone();
    let pick = Rc::new(Pick {
        answer: RefCell::new(Some(Box::new(move |paths| {
            done(paths.map(|paths| answered.answer(paths)));
        }))),
        dialog: Some(dialog.clone()),
    });
    let win = picker::open(app, shared, folder, pick);
    dialog.attach(&win);
    win
}

impl Dialog {
    fn new(title: &str, request: Request) -> Self {
        let kind = request.kind();
        let common = request.common();

        let grid = gtk::Grid::builder()
            .row_spacing(8)
            .column_spacing(8)
            .build();
        let mut rows = 0;
        let mut row = |label: &gtk::Label, widget: &gtk::Widget| {
            label.set_xalign(0.0);
            label.set_size_request(LABEL, -1);
            ellipsize(label, 32);
            grid.attach(label, 0, rows, 1, 1);
            grid.attach(widget, 1, rows, 1, 1);
            rows += 1;
        };

        let name = match &request {
            Request::Save(save) => {
                let entry = gtk::Entry::builder()
                    .hexpand(true)
                    .activates_default(false)
                    .build();
                if let Some(name) = &save.name {
                    entry.set_text(&name.to_string_lossy());
                }
                let label = gtk::Label::with_mnemonic("_Name");
                label.set_mnemonic_widget(Some(&entry));
                speak::name(&entry, "Name");
                row(&label, entry.upcast_ref());
                Some(entry)
            }
            _ => None,
        };
        if let Request::SaveFiles(save) = &request {
            let names: Vec<String> = save.files.iter().map(|name| one_line(name)).collect();
            let list = gtk::Label::builder()
                .label(clip(&names.join(", "), SHOWN))
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(48)
                .hexpand(true)
                .build();
            let label = gtk::Label::new(Some(&match names.len() {
                1 => "1 file".to_owned(),
                n => format!("{n} files"),
            }));
            row(&label, list.upcast_ref());
        }

        let mut choices = Vec::new();
        for Choice {
            id,
            label,
            options,
            selected,
        } in &common.choices
        {
            let label = clip(label, SHOWN);
            let chooser = if options.is_empty() {
                let words = gtk::Label::new(Some(&label));
                words.set_xalign(0.0);
                ellipsize(&words, 48);
                let check = gtk::CheckButton::new();
                check.set_child(Some(&words));
                speak::name(&check, &label);
                check.set_active(selected == "true");
                row(&gtk::Label::new(None), check.upcast_ref());
                Chooser::Check(check)
            } else {
                let labels: Vec<String> = options
                    .iter()
                    .map(|(_, label)| clip(label, IN_A_LIST))
                    .collect();
                let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                let list = gtk::DropDown::from_strings(&labels);
                list.set_halign(gtk::Align::Start);
                let at = options.iter().position(|(id, _)| id == selected);
                list.set_selected(at.and_then(|at| u32::try_from(at).ok()).unwrap_or(0));
                speak::name(&list, &label);
                row(&gtk::Label::new(Some(&label)), list.upcast_ref());
                Chooser::List(list, options.iter().map(|(id, _)| id.clone()).collect())
            };
            choices.push((id.clone(), chooser));
        }

        let filters = match &request {
            _ if kind.folders() => Vec::new(),
            Request::Open(proto::OpenFile { filters, .. })
            | Request::Save(proto::SaveFile { filters, .. }) => match &filters.current {
                Some(current) if filters.list.is_empty() => vec![current.clone()],
                _ => filters.list.clone(),
            },
            Request::SaveFiles(_) => Vec::new(),
        };
        let on = match &request {
            Request::Open(proto::OpenFile { filters: all, .. })
            | Request::Save(proto::SaveFile { filters: all, .. }) => all
                .current
                .as_ref()
                .and_then(|current| filters.iter().position(|filter| filter == current))
                .unwrap_or(0),
            Request::SaveFiles(_) => 0,
        };
        let types = (!filters.is_empty()).then(|| {
            let names: Vec<String> = filters
                .iter()
                .map(|filter| clip(&filter.name, IN_A_LIST))
                .collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let list = gtk::DropDown::from_strings(&names);
            list.set_halign(gtk::Align::Start);
            list.set_selected(u32::try_from(on).unwrap_or(0));
            let label = gtk::Label::with_mnemonic("File _type");
            label.set_mnemonic_widget(Some(&list));
            speak::name(&list, "File type");
            row(&label, list.upcast_ref());
            list
        });

        let note = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .visible(false)
            .css_classes(["note"])
            .build();
        let sign = gtk::Image::from_icon_name("dialog-warning-symbolic");
        sign.add_css_class("note-sign");
        sign.set_visible(false);
        let cancel = gtk::Button::with_mnemonic("_Cancel");
        let accept_label = common
            .accept_label
            .as_deref()
            .map(|label| clip(label, SHOWN));
        let accept =
            gtk::Button::with_mnemonic(accept_label.as_deref().unwrap_or(kind.accept_label()));
        accept.add_css_class("primary");
        if let Some(words) = accept.child().and_downcast::<gtk::Label>() {
            ellipsize(&words, 32);
        }
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.append(&sign);
        buttons.append(&note);
        buttons.append(&cancel);
        buttons.append(&accept);

        let bar = gtk::Box::new(gtk::Orientation::Vertical, 8);
        bar.add_css_class("picker-bar");
        // An app may ask any number of questions: past a few they scroll. Not sooner: a scroller has a least height
        // of its own, and cuts off the focus ring at its edge.
        if rows > ROWS {
            // Room for that ring inside it.
            grid.set_margin_start(3);
            grid.set_margin_end(3);
            grid.set_margin_top(3);
            grid.set_margin_bottom(3);
            bar.append(
                &gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .propagate_natural_height(true)
                    .max_content_height(180)
                    .child(&grid)
                    .build(),
            );
        } else if rows > 0 {
            bar.append(&grid);
        }
        bar.append(&buttons);

        let given = match &request {
            Request::Save(save) => save.name.clone(),
            _ => None,
        };
        Self {
            title: clip(title, SHOWN),
            kind,
            filters,
            on: Cell::new(on),
            types,
            name,
            given: RefCell::new(given),
            copied: RefCell::default(),
            only: RefCell::default(),
            choices,
            bar,
            buttons,
            sign,
            note,
            accept,
            cancel,
            from: RefCell::default(),
            asking: RefCell::default(),
            request,
        }
    }

    pub(crate) fn title(&self) -> &str {
        &self.title
    }

    /// Lays the dialog on its window.
    fn attach(self: &Rc<Self>, win: &Rc<Window>) {
        win.window.add_css_class("picker");
        win.window.set_default_size(920, 640);
        let heading = gtk::Label::builder()
            .label(&self.title)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["picker-title"])
            .build();
        win.main
            .prepend(&gtk::WindowHandle::builder().child(&heading).build());
        win.main.append(&self.bar);
        win.window.set_title(Some(&self.title));
        win.sheet.add_css_class("picker-sheet");
        win.search.set_size_request(SEARCH, -1);
        self.take_status(win);

        // The window names its own controls; the views are what a dialog is about.
        speak::name(&win.grid, "Files");
        speak::name(&win.list, "Files");

        self.filter_rows(win);
        if !self.kind.several() {
            win.grid.set_enable_rubberband(false);
            win.list.set_enable_rubberband(false);
        }

        let me = win.me.clone();
        self.accept.connect_clicked(move |_| {
            if let Some(win) = me.upgrade() {
                submit(&win);
            }
        });
        let me = win.me.clone();
        self.cancel.connect_clicked(move |_| {
            if let Some(win) = me.upgrade() {
                win.window.close();
            }
        });
        if let Some(name) = &self.name {
            let me = win.me.clone();
            name.connect_activate(move |_| {
                if let Some(win) = me.upgrade() {
                    submit(&win);
                }
            });
            let me = win.me.clone();
            name.connect_changed(move |_| {
                if let Some(win) = me.upgrade() {
                    with(&win, Dialog::update);
                }
            });
        }
        let me = win.me.clone();
        win.selection.connect_selection_changed(move |_, _, _| {
            if let Some(win) = me.upgrade() {
                with(&win, Dialog::selected);
            }
        });
        let me = win.me.clone();
        win.selection.connect_items_changed(move |_, _, _, _| {
            if let Some(win) = me.upgrade() {
                with(&win, Dialog::update);
                forget_unselected(&win);
            }
        });

        // A window destroyed outright never asks to close: it still says no, once, and is let go of.
        let me = win.me.clone();
        win.window.connect_unrealize(move |_| {
            if let Some(win) = me.upgrade() {
                win.app
                    .windows
                    .borrow_mut()
                    .retain(|other| !Rc::ptr_eq(other, &win));
                if let Mode::Pick(pick) = &win.mode {
                    pick.closed(&win);
                }
            }
        });

        // Escape clears a search, then says no. Whatever has a use for it first (a menu, a name being typed) takes
        // it before this.
        let keys = gtk::EventControllerKey::new();
        let me = win.me.clone();
        keys.connect_key_pressed(move |_, key, _, _| match me.upgrade() {
            Some(win) if key == gdk::Key::Escape => {
                if win.search.text().is_empty() {
                    win.window.close();
                } else {
                    win.search.set_text("");
                    win.focus_view();
                }
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        win.window.add_controller(keys);
        // The search field keeps Escape for itself, so an empty one is asked first.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = win.me.clone();
        keys.connect_key_pressed(move |_, key, _, _| match me.upgrade() {
            Some(win) if key == gdk::Key::Escape && win.search.text().is_empty() => {
                win.window.close();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        win.search.add_controller(keys);

        // Realized now, so that one closed or destroyed before it was ever shown says its no too.
        WidgetExt::realize(&win.window);

        self.update(win);
        if let Some(name) = &self.name {
            // The name without its extension, ready to type over.
            name.grab_focus();
            let text = name.text();
            let stem = text
                .rfind('.')
                .filter(|&dot| dot > 0)
                .map_or(text.as_str(), |dot| &text[..dot]);
            name.select_region(0, i32::try_from(stem.chars().count()).unwrap_or(-1));
        } else if matches!(self.kind, Kind::Files { .. } | Kind::Folders { .. }) {
            // The keyboard starts on the first of what is listed.
            listing::when_listed(win, |win| {
                win.focus_view();
                win.focus_empty_view();
            });
        }
    }

    /// The dialog has no status bar of its own: what that would say goes beside the buttons.
    fn take_status(&self, win: &Window) {
        let Some(says) = win.status.parent().and_downcast::<gtk::Box>() else {
            return;
        };
        if let Some(status_bar) = says.parent() {
            status_bar.set_visible(false);
        }
        says.remove(&win.status);
        win.status.set_hexpand(true);
        win.status.set_xalign(0.0);
        ellipsize(&win.status, 48);
        self.buttons
            .insert_child_after(&win.status, Some(&self.note));
    }

    /// What is chosen so far, in a few words: how many files, or the folder that would be. Nothing for a save,
    /// whose name is in its field.
    fn summary(&self, win: &Window) -> String {
        let several = |n: usize, one: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {one}s"),
        };
        match self.kind {
            Kind::Files { .. } => {
                let selected = win.selected();
                if selected.is_empty() || selected.iter().any(|entry| entry.is_dir) {
                    String::new()
                } else {
                    several(selected.len(), "file")
                }
            }
            Kind::Folders { .. } | Kind::SaveFiles => match self.folders(win).as_slice() {
                [] => String::new(),
                [one] => clip(
                    &one.file_name().unwrap_or(one.as_os_str()).to_string_lossy(),
                    SHOWN,
                ),
                many => several(many.len(), "folder"),
            },
            Kind::Save => String::new(),
        }
    }

    /// Lists only folders where one is chosen, and only the file type that is on elsewhere.
    fn filter_rows(self: &Rc<Self>, win: &Rc<Window>) {
        if !self.kind.folders() && self.filters.is_empty() {
            return;
        }
        let Some(sorted) = win.selection.model().and_downcast::<gtk::SortListModel>() else {
            return;
        };
        let dialog = Rc::downgrade(self);
        let filter = gtk::CustomFilter::new(move |object| {
            let (Some(dialog), Some(entry)) = (dialog.upgrade(), crate::views::entry_of(object))
            else {
                return true;
            };
            dialog.lists(&entry)
        });
        sorted.set_model(Some(&gtk::FilterListModel::new(
            Some(win.store.clone()),
            Some(filter.clone()),
        )));
        if let Some(types) = &self.types {
            let dialog = Rc::downgrade(self);
            let me = win.me.clone();
            types.connect_selected_notify(move |types| {
                let (Some(dialog), Some(win)) = (dialog.upgrade(), me.upgrade()) else {
                    return;
                };
                dialog.on.set(types.selected() as usize);
                filter.changed(gtk::FilterChange::Different);
                listing::show_counts(&win);
                dialog.update(&win);
            });
        }
    }

    fn lists(&self, entry: &Entry) -> bool {
        if self.kind.folders() {
            return entry.is_dir;
        }
        self.filters
            .get(self.on.get())
            .is_none_or(|filter| passes(filter, entry))
    }

    /// The views were counted and the status says so: the dialog says what is chosen instead, and has its own
    /// words for a view that shows nothing although the folder has something in it.
    pub(crate) fn counted(&self, win: &Window, total: u32) {
        // A search with nothing picked keeps its count: a search can stop early, and that has to be said.
        if win.search.text().is_empty() || !win.selected().is_empty() {
            win.status.set_label(&self.summary(win));
        }
        if total == 0 && win.store.n_items() > 0 && win.search.text().is_empty() {
            win.empty.retitle(if self.kind.folders() {
                "No folders here"
            } else {
                "No files of this type here"
            });
        }
    }

    /// The selection changed: holds it to one where one is asked for, and offers a chosen file's name to save as.
    fn selected(&self, win: &Window) {
        let selection = win.selected();
        if !self.kind.several() && selection.len() > 1 {
            // The one newly chosen stays.
            let only = self.only.borrow().clone();
            let bits = win.selection.selection();
            let keep = (0..bits.size())
                .filter_map(|n| u32::try_from(n).ok())
                .map(|n| bits.nth(n))
                .find(|&at| win.entry_at(at).map(|entry| entry.path) != only)
                .unwrap_or_else(|| bits.minimum());
            win.selection.select_item(keep, true);
            return;
        }
        self.only
            .replace(selection.first().map(|entry| entry.path.clone()));
        if let [one] = selection.as_slice()
            && !one.is_dir
            && self.copied.borrow().as_ref() != Some(&one.path)
        {
            self.take_name(one);
        }
        self.update(win);
    }

    /// Puts `entry`'s name in the name field.
    fn take_name(&self, entry: &Entry) {
        let (Some(field), Some(own)) = (&self.name, entry.path.file_name()) else {
            return;
        };
        self.copied.replace(Some(entry.path.clone()));
        self.given.replace(Some(own.to_owned()));
        field.set_text(&own.to_string_lossy());
    }

    /// The name to save as.
    fn file_name(&self) -> OsString {
        let text = self.name.as_ref().map(|field| field.text().to_string());
        let text = text.unwrap_or_default();
        match &*self.given.borrow() {
            Some(given) if given.to_string_lossy() == text => given.clone(),
            _ => text.into(),
        }
    }

    /// The folders that are chosen: those selected, or else the one shown.
    fn folders(&self, win: &Window) -> Vec<PathBuf> {
        let selected = win.selected();
        if !selected.is_empty() && selected.iter().all(|entry| entry.is_dir) {
            return selected.into_iter().map(|entry| entry.path).collect();
        }
        win.folder().into_iter().collect()
    }

    /// The folder a save goes into: the one shown, or the selected file's own while the name is still that file's
    /// (a search lists files from further down).
    fn save_folder(&self, win: &Window) -> Option<PathBuf> {
        let shown = win.folder()?;
        match win.selected().as_slice() {
            [one] if !one.is_dir && one.path.file_name() == Some(&self.file_name()) => {
                one.path.parent().map(Path::to_path_buf)
            }
            _ => Some(shown),
        }
    }

    /// `state` for a save into `folder` under the name in the field.
    fn can_save_in(&self, folder: &Path) -> (bool, &'static str) {
        let name = self.file_name();
        if Location::Folder(folder.to_path_buf()).read_only() {
            (false, "You can't save in this folder")
        } else if proto::is_name(&name) {
            (true, "")
        } else if name.as_encoded_bytes().contains(&b'/') {
            (false, "A name can't have “/” in it")
        } else {
            (false, "")
        }
    }

    /// Whether the answer's button can be pressed, and if not for a reason the user wouldn't see, why.
    fn state(&self, win: &Window) -> (bool, &'static str) {
        match self.kind {
            Kind::Files { .. } => (!win.selected().is_empty(), ""),
            Kind::Folders { .. } => (!self.folders(win).is_empty(), ""),
            Kind::Save => match self.save_folder(win) {
                Some(folder) => self.can_save_in(&folder),
                None => (false, "Choose a folder to save in"),
            },
            Kind::SaveFiles => match self.folders(win).as_slice() {
                [folder] if Location::Folder(folder.clone()).read_only() => {
                    (false, "You can't save in this folder")
                }
                [_] => (true, ""),
                _ => (false, "Choose one folder to save in"),
            },
        }
    }

    pub(crate) fn update(&self, win: &Window) {
        let (ready, why) = self.state(win);
        self.accept.set_sensitive(ready);
        self.note.set_label(why);
        self.note.set_visible(!why.is_empty());
        self.sign.set_visible(!why.is_empty());
        win.status.set_visible(why.is_empty());
    }

    /// The window is closing.
    pub(crate) fn closed(&self, win: &Window) {
        if let Some(question) = self.asking.take().and_then(|question| question.upgrade()) {
            question.destroy();
        }
        let path = Remembered::path();
        let mut remembered = Remembered::load(&path);
        let state = win.app.state.borrow();
        remembered.list_view = Some(win.views.visible_child_name().as_deref() == Some("list"));
        remembered.sort_by = Some(state.sort_by);
        remembered.sort_descending = Some(state.sort_descending);
        remembered.icon_size = Some(state.icon_size);
        if let Some(from) = self.from.borrow().as_ref().and_then(|from| from.to_str()) {
            remembered.folder = Some(from.to_owned());
        }
        remembered.save(&path);
    }

    /// What the app is told when `paths` were chosen.
    fn answer(&self, paths: Vec<PathBuf>) -> Answer {
        let writable = match self.request {
            Request::Open(_) => paths.iter().all(|path| writable(path)),
            Request::Save(_) | Request::SaveFiles(_) => true,
        };
        let choices = self
            .choices
            .iter()
            .map(|(id, chooser)| {
                let value = match chooser {
                    Chooser::Check(check) => check.is_active().to_string(),
                    Chooser::List(list, ids) => ids
                        .get(list.selected() as usize)
                        .cloned()
                        .unwrap_or_default(),
                };
                (id.clone(), value)
            })
            .collect();
        Answer {
            paths,
            choices,
            filter: self.filters.get(self.on.get()).cloned(),
            writable,
        }
    }
}

/// Forgets the file whose name was put in the field once it is no longer selected (a search run again, or typed on),
/// so that choosing it again offers its name again. Not at once: a folder read again lets go of its rows and selects
/// them anew, and the name may have been changed since.
fn forget_unselected(win: &Window) {
    let forgettable = |dialog: &Dialog, win: &Window| {
        dialog.copied.borrow().is_some() && win.selection.selection().is_empty()
    };
    let mut due = false;
    with(win, |dialog, win| due = forgettable(dialog, win));
    if !due {
        return;
    }
    let me = win.me.clone();
    glib::idle_add_local_once(move || {
        if let Some(win) = me.upgrade() {
            with(&win, |dialog, win| {
                if forgettable(dialog, win) {
                    dialog.copied.take();
                }
            });
        }
    });
}

/// Runs `run` on `win`'s dialog, if it has one.
fn with(win: &Window, run: impl FnOnce(&Dialog, &Window)) {
    if let Mode::Pick(pick) = &win.mode
        && let Some(dialog) = &pick.dialog
    {
        run(dialog, win);
    }
}

/// Answers with `paths`, chosen from the folder shown, and closes.
fn finish(win: &Window, paths: Vec<PathBuf>) {
    let Mode::Pick(pick) = &win.mode else {
        return;
    };
    if let Some(dialog) = &pick.dialog {
        let from = win
            .folder()
            .or_else(|| paths.first()?.parent().map(Path::to_path_buf));
        dialog.from.replace(from);
    }
    pick.answer(Some(paths));
    win.window.close();
}

/// Answers with `files`, unless one of them can't be read.
fn finish_files(win: &Window, files: &[Entry]) {
    if let Some(bad) = files
        .iter()
        .find(|entry| entry.broken || entry.special || !readable(&entry.path))
    {
        listing::say(
            win,
            &format!("“{}” isn't a file that can be read", bad.display_name()),
            None,
        );
        return;
    }
    if !files.is_empty() {
        finish(win, files.iter().map(|entry| entry.path.clone()).collect());
    }
}

/// What the answer's button does.
fn submit(win: &Window) {
    let Mode::Pick(pick) = &win.mode else {
        return;
    };
    let Some(dialog) = &pick.dialog else {
        return;
    };
    if !dialog.state(win).0 {
        return;
    }
    match (&dialog.request, dialog.kind) {
        (_, Kind::Files { .. }) => {
            let selected = win.selected();
            match selected.as_slice() {
                [one] if one.is_dir => nav::go(win, Location::Folder(one.path.clone()), true),
                many if many.iter().any(|entry| entry.is_dir) => {
                    listing::say(win, "Folders can't be chosen with the files", None);
                }
                files => finish_files(win, files),
            }
        }
        (_, Kind::Folders { .. }) => finish(win, dialog.folders(win)),
        (Request::SaveFiles(save), _) => {
            if let [folder] = dialog.folders(win).as_slice() {
                let paths = save.paths_in(folder);
                // The app matches them to its names by their order: all of them or none.
                if folder.is_absolute() && paths.len() == save.files.len() {
                    finish(win, paths);
                }
            }
        }
        _ => {
            if let Some(folder) = dialog.save_folder(win) {
                save_as(win, dialog, folder.join(dialog.file_name()));
            }
        }
    }
}

/// Saves as `path`: a folder of that name is gone into, and a file is replaced only if the user says so.
fn save_as(win: &Window, dialog: &Rc<Dialog>, path: PathBuf) {
    if path.is_dir() {
        nav::go(win, Location::Folder(path), true);
        return;
    }
    let name = one_line(path.file_name().unwrap_or_default());
    match path.symlink_metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => finish(win, vec![path]),
        Err(err) => listing::say(win, &format!("Can't save there: {err}"), None),
        // A FIFO, socket or device, or a link to one: writing to it replaces nothing and may never end.
        Ok(_) if path.metadata().is_ok_and(|it| !it.is_file()) => listing::say(
            win,
            &format!("“{name}” isn't a file that can be saved over"),
            None,
        ),
        Ok(_) => {
            // Named, since a search lists files of other folders than the one shown.
            let folder = path.parent().map(tilde).unwrap_or_default();
            let folder = one_line(OsStr::new(&folder));
            replace(win, dialog, &name, &folder, path);
        }
    }
}

/// Asks whether `path`, a file that is there, is to be saved over, showing what it is. Only Replace answers;
/// Cancel has the keyboard, and it, Enter and Escape leave the dialog as it was.
fn replace(win: &Window, dialog: &Dialog, name: &str, folder: &str, path: PathBuf) {
    let question = crate::dialog::sheet(win, &format!("Replace “{}”?", clip(name, SHOWN)));
    question.text(&format!(
        "“{folder}” already has a file of that name. Saving over it replaces what it holds."
    ));
    if let Some(entry) = Entry::read(&path) {
        question.add(&there(win, &entry));
    }
    let go = question.button("Replace");
    go.add_css_class("destructive-action");
    let (me, closing) = (win.me.clone(), question.window.downgrade());
    let path = RefCell::new(Some(path));
    go.connect_clicked(move |_| {
        let Some(path) = path.take() else {
            return;
        };
        if let Some(question) = closing.upgrade() {
            question.close();
        }
        if let Some(win) = me.upgrade() {
            finish(&win, vec![path]);
        }
    });
    dialog.asking.replace(Some(question.window.downgrade()));
    question.show(&question.cancel);
}

/// The file a save would replace: its picture, size and date.
fn there(win: &Window, entry: &Entry) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let picture = crate::icons::icon(entry, 60, 76, &win.app.thumbnails);
    picture.set_valign(gtk::Align::Center);
    card.append(&picture);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_valign(gtk::Align::Center);
    let facts = format!(
        "{} · {}",
        crate::entry::size(entry.size),
        crate::entry::date(entry.modified)
    );
    for (text, class) in [("Already here", "picker-which"), (&facts, "picker-facts")] {
        let label = gtk::Label::new(Some(text));
        label.set_xalign(0.0);
        label.add_css_class(class);
        words.append(&label);
    }
    card.append(&words);
    card
}

/// A double click or Enter on the file `entry`.
pub(crate) fn activated(win: &Window, dialog: &Rc<Dialog>, entry: &Entry) {
    match dialog.kind {
        Kind::Files { multiple } => {
            let selected = win.selected();
            if multiple && selected.iter().any(|other| other.path == entry.path) {
                submit(win);
            } else {
                finish_files(win, std::slice::from_ref(entry));
            }
        }
        Kind::Save => {
            dialog.take_name(entry);
            // The file itself, wherever a search found it, selected or not.
            if let Some(folder) = entry.path.parent()
                && dialog.can_save_in(folder).0
            {
                save_as(win, dialog, entry.path.clone());
            }
        }
        // Files aren't listed where a folder is chosen.
        Kind::Folders { .. } | Kind::SaveFiles => {}
    }
}

/// Whether the user may write to `path`, as `access(2)` says.
fn writable(path: &Path) -> bool {
    gio::File::for_path(path)
        .query_info(
            gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE,
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .is_ok_and(|info| info.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE))
}

/// Whether `filter` lists `entry`. Folders always pass: they are the way to the files.
fn passes(filter: &Filter, entry: &Entry) -> bool {
    entry.is_dir
        || filter.rules.iter().any(|rule| match rule {
            Rule::Glob(pattern) => glob(pattern, &entry.name),
            Rule::Mime(wanted) => mime(wanted, &entry.content_type),
        })
}

/// Whether a file of type `kind` is a `wanted`: that type or one of its kind, or any of a family (`image/*`).
fn mime(wanted: &str, kind: &str) -> bool {
    match wanted.strip_suffix("/*") {
        Some("*") => true,
        Some(family) => kind.split_once('/').is_some_and(|(own, _)| own == family),
        None => gio::content_type_is_a(kind, wanted),
    }
}

/// Whether the shell pattern matches all of `name`: `*`, `?`, `[a-z]`, `[!a]` and `\` before a plain character.
/// Case counts. A `*` is gone back to only from the last one, so no pattern takes long.
fn glob(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, n));
            p += 1;
        } else if let Some(next) = one(&pattern, p, name[n]) {
            (p, n) = (next, n + 1);
        } else if let Some((at, from)) = star {
            star = Some((at, from + 1));
            (p, n) = (at + 1, from + 1);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// Where the pattern goes on if what is at `at` matches `c`.
fn one(pattern: &[char], at: usize, c: char) -> Option<usize> {
    match *pattern.get(at)? {
        '?' => Some(at + 1),
        '[' => match class(pattern, at, c) {
            Some((matched, end)) => matched.then_some(end),
            // One never closed is a plain "[".
            None => (c == '[').then_some(at + 1),
        },
        '\\' if at + 1 < pattern.len() => (pattern[at + 1] == c).then_some(at + 2),
        plain => (plain == c).then_some(at + 1),
    }
}

/// The set that opens at `start`: whether it has `c`, and where it ends.
fn class(pattern: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut at = start + 1;
    let not = matches!(pattern.get(at), Some('!' | '^'));
    at += usize::from(not);
    let first = at;
    let mut found = false;
    loop {
        let mut low = *pattern.get(at)?;
        if low == ']' && at > first {
            return Some((found != not, at + 1));
        }
        if low == '\\' {
            at += 1;
            low = *pattern.get(at)?;
        }
        match (pattern.get(at + 1), pattern.get(at + 2)) {
            (Some('-'), Some(&high)) if high != ']' => {
                found |= (low..=high).contains(&c);
                at += 3;
            }
            _ => {
                found |= low == c;
                at += 1;
            }
        }
    }
}

/// What dialogs keep between them, in `picker.toml`.
#[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
#[serde(default)]
struct Remembered {
    /// The folder the last answer was chosen from.
    folder: Option<String>,
    list_view: Option<bool>,
    sort_by: Option<Sort>,
    sort_descending: Option<bool>,
    icon_size: Option<u32>,
}

impl Remembered {
    fn path() -> PathBuf {
        state::folder().join("picker.toml")
    }

    /// Nothing for a file that isn't there or can't be read.
    fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) {
        let result = toml::to_string(self)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                path.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| autark_common::files::write_atomically(path, text.as_bytes()))
            });
        if let Err(err) = result {
            eprintln!("files: saving {}: {err}", path.display());
        }
    }

    fn folder(&self) -> Option<PathBuf> {
        self.folder
            .as_ref()
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute())
    }

    /// The view as dialogs left it, over the one Files has.
    fn apply(&self, state: &mut State) {
        state.list_view = self.list_view.unwrap_or(state.list_view);
        state.sort_by = self.sort_by.unwrap_or(state.sort_by);
        state.sort_descending = self.sort_descending.unwrap_or(state.sort_descending);
        state.icon_size = self.icon_size.unwrap_or(state.icon_size);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gtk::glib::translate::IntoGlib;

    use super::*;
    use crate::picker::proto::{Common, Filters, OpenFile, SaveFile, SaveFiles};
    use crate::speak::tree::unnamed;

    fn all(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all(&widget));
            child = widget.next_sibling();
        }
        found
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            // Generous: a busy machine takes a while to draw and list.
            assert!(start.elapsed() < Duration::from_secs(20), "waiting: {what}");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn listed(win: &Window) {
        let done = Rc::new(Cell::new(false));
        let set = done.clone();
        listing::when_listed(win, move |_| set.set(true));
        until("the rows", || done.get());
        // The selection's own follow-ups.
        while glib::MainContext::default().iteration(false) {}
    }

    fn rows(win: &Window) -> Vec<String> {
        (0..win.selection.n_items())
            .filter_map(|n| win.entry_at(n))
            .map(|entry| entry.name)
            .collect()
    }

    fn position(win: &Window, name: &str) -> u32 {
        rows(win)
            .iter()
            .position(|row| row == name)
            .and_then(|at| u32::try_from(at).ok())
            .unwrap_or_else(|| panic!("{name} isn't listed in {:?}", rows(win)))
    }

    fn select(win: &Window, names: &[&str]) {
        win.selection.unselect_all();
        for name in names {
            win.selection.select_item(position(win, name), false);
        }
    }

    fn activate(win: &Window, name: &str) {
        win.grid
            .emit_by_name::<()>("activate", &[&position(win, name)]);
    }

    /// Whether the keyboard is on something inside the view.
    fn in_view(win: &Window) -> bool {
        gtk::prelude::GtkWindowExt::focus(&win.window)
            .is_some_and(|at| at != win.grid && at.is_ancestor(&win.grid))
    }

    fn escape(win: &Window) {
        let controllers = win.window.observe_controllers();
        let stopped = (0..controllers.n_items())
            .filter_map(|n| {
                controllers
                    .item(n)
                    .and_downcast::<gtk::EventControllerKey>()
            })
            .filter(|keys| keys.propagation_phase() == gtk::PropagationPhase::Bubble)
            .any(|keys| {
                keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[
                        &gdk::Key::Escape.into_glib(),
                        &0u32,
                        &gdk::ModifierType::empty(),
                    ],
                )
            });
        assert!(stopped, "Escape wasn't taken");
    }

    /// The words of the question that is up.
    fn question_text() -> Vec<String> {
        until("the question", || question("Replace").is_some());
        question("Replace")
            .and_then(|button| button.root())
            .map(|root| all(root.upcast_ref()))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .map(|label| label.text().to_string())
            .collect()
    }

    fn dialog(win: &Window) -> Rc<Dialog> {
        let Mode::Pick(pick) = &win.mode else {
            panic!("not a dialog");
        };
        pick.dialog.clone().expect("a dialog")
    }

    /// The button saying `label` in another window than the dialog: a question's.
    fn question(label: &str) -> Option<gtk::Button> {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .filter(|top| top.is_visible() && !top.has_css_class("picker"))
            .flat_map(|top| all(top.upcast_ref()))
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().is_some_and(|text| text == label))
    }

    fn answer_question(label: &str) {
        until("the question", || question(label).is_some());
        question(label).unwrap().emit_clicked();
        until("the question to go", || question(label).is_none());
    }

    fn common(folder: Option<&Path>) -> Common {
        Common {
            accept_label: None,
            modal: true,
            folder: folder.map(Path::to_path_buf),
            choices: Vec::new(),
        }
    }

    fn open(folder: Option<&Path>, multiple: bool, directory: bool) -> Request {
        Request::Open(OpenFile {
            common: common(folder),
            filters: Filters::default(),
            multiple,
            directory,
        })
    }

    fn save(folder: Option<&Path>, name: &str) -> Request {
        Request::Save(SaveFile {
            common: common(folder),
            filters: Filters::default(),
            name: Some(name.into()),
        })
    }

    fn mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/session.sh)"]
    fn the_dialog_answers_each_request_and_writes_only_its_own_file() {
        let home = glib::home_dir();
        let state_home = PathBuf::from(std::env::var_os("XDG_STATE_HOME").expect("a state folder"));
        for path in [&home, &state_home] {
            assert!(
                path.starts_with("/tmp") || path.starts_with(std::env::temp_dir()),
                "{} isn't a folder this test may write in",
                path.display()
            );
        }
        let files_toml = state_home.join("autark/files.toml");
        let picker_toml = state_home.join("autark/picker.toml");
        std::fs::create_dir_all(files_toml.parent().unwrap()).unwrap();
        let text = "# mine\nfavourites = [\"~\"]\nicon_size = 80\n";
        std::fs::write(&files_toml, text).unwrap();
        let _ = std::fs::remove_file(&picker_toml);
        let dir = home.join("dialog-test");
        let ro = dir.join("read-only");
        if ro.exists() {
            mode(&ro, 0o755);
        }
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::create_dir_all(&ro).unwrap();
        for name in ["a.txt", "b.png", "c.PNG", "d.txt"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        mode(&ro, 0o555);

        gtk::init().unwrap();
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.DialogTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        picker::start(&app);
        let shared = App::for_picking();
        let answers: Rc<RefCell<Vec<Option<Answer>>>> = Rc::default();
        let show = |title: &str, request: Request| {
            let answers = answers.clone();
            let win = ask(&app, &shared, title, request, move |answer| {
                answers.borrow_mut().push(answer)
            });
            win.window.present();
            listed(&win);
            win
        };
        let gone = || {
            until("the window to close", || shared.windows.borrow().is_empty());
        };
        let chosen = || {
            gone();
            let mut all = answers.take();
            assert_eq!(all.len(), 1, "answered once");
            all.remove(0)
        };
        let paths = || chosen().expect("an answer").paths;

        // Several files, with file types and the app's own questions.
        let win = show("Open", open(Some(&dir), false, false));
        // A dialog, not one of Files' glass windows.
        assert!(!win.window.has_css_class("app-pane"));
        assert!(
            !all(win.window.upcast_ref())
                .iter()
                .any(|widget| widget.has_css_class("app-sheet"))
        );
        let pane = win
            .info
            .root
            .ancestor(gtk::ScrolledWindow::static_type())
            .expect("the pane's holder");
        for width in [700, 1270] {
            win.window.set_default_size(width, 640);
            until("the new width", || {
                win.window.width() == width && win.room.get().info == (width > 1000)
            });
            assert!(!pane.is_visible(), "the info pane at {width} px");
        }
        win.window.close();
        assert_eq!(chosen(), None);

        let images = Filter {
            name: "Images".into(),
            rules: vec![Rule::Glob("*.[pP][nN][gG]".into())],
        };
        let texts = Filter {
            name: "Text".into(),
            rules: vec![Rule::Mime("text/plain".into())],
        };
        let mut asked = common(Some(&dir));
        asked.accept_label = Some("_Attach".into());
        asked.choices = vec![
            Choice {
                id: "encoding".into(),
                label: "Encoding".into(),
                options: vec![
                    ("utf8".into(), "Unicode".into()),
                    ("latin1".into(), "Western".into()),
                ],
                selected: "utf8".into(),
            },
            Choice {
                id: "compress".into(),
                label: "Compress_these".into(),
                options: Vec::new(),
                selected: "false".into(),
            },
        ];
        let win = show(
            "Attach files",
            Request::Open(OpenFile {
                common: asked,
                filters: Filters {
                    list: vec![images.clone(), texts.clone()],
                    current: Some(texts),
                },
                multiple: true,
                directory: false,
            }),
        );
        let it = dialog(&win);
        assert_eq!(win.window.title().as_deref(), Some("Attach files"));
        assert_eq!(rows(&win), ["read-only", "sub", "a.txt", "d.txt"]);
        assert_eq!(it.accept.label().as_deref(), Some("_Attach"));
        assert!(!it.accept.is_sensitive(), "nothing chosen");
        assert_eq!(unnamed(win.window.upcast_ref()), Vec::<String>::new());
        it.types.as_ref().unwrap().set_selected(0);
        listed(&win);
        assert_eq!(rows(&win), ["read-only", "sub", "b.png", "c.PNG"]);
        for (_, chooser) in &it.choices {
            match chooser {
                Chooser::List(list, _) => list.set_selected(1),
                Chooser::Check(check) => check.set_active(true),
            }
        }
        select(&win, &["b.png", "c.PNG"]);
        assert!(it.accept.is_sensitive());
        it.accept.emit_clicked();
        let answer = chosen().unwrap();
        assert_eq!(answer.paths, [dir.join("b.png"), dir.join("c.PNG")]);
        assert_eq!(
            answer.choices,
            [
                ("encoding".to_owned(), "latin1".to_owned()),
                ("compress".to_owned(), "true".to_owned())
            ]
        );
        assert_eq!(answer.filter, Some(images));
        assert!(answer.writable);
        assert_eq!(
            Remembered::load(&picker_toml).folder(),
            Some(dir.clone()),
            "where it was answered from"
        );

        // One file: a second one chosen takes the first one's place. With no folder asked for it starts where the
        // last answer was.
        let win = show("Open", open(None, false, false));
        assert_eq!(win.folder(), Some(dir.clone()));
        win.selection.select_item(position(&win, "a.txt"), false);
        win.selection.select_item(position(&win, "d.txt"), false);
        assert_eq!(win.selected().len(), 1);
        assert_eq!(win.selected()[0].name, "d.txt");
        // A folder chosen is gone into, not answered.
        select(&win, &["sub"]);
        dialog(&win).accept.emit_clicked();
        assert_eq!(win.folder(), Some(dir.join("sub")));
        assert!(answers.borrow().is_empty());
        listed(&win);
        assert!(win.empty.root.is_visible());
        nav::go(&win, Location::Folder(dir.clone()), true);
        listed(&win);
        // The view is kept for the next dialog.
        gio::prelude::ActionGroupExt::activate_action(&win.window, "view-list", None);
        win.list
            .emit_by_name::<()>("activate", &[&position(&win, "a.txt")]);
        assert_eq!(paths(), [dir.join("a.txt")]);
        let win = show("Open", open(None, false, false));
        assert_eq!(win.views.visible_child_name().as_deref(), Some("list"));
        assert_eq!(unnamed(win.window.upcast_ref()), Vec::<String>::new());
        gio::prelude::ActionGroupExt::activate_action(&win.window, "view-grid", None);
        dialog(&win).cancel.emit_clicked();
        assert_eq!(chosen(), None);

        // A second dialog leaves the view of the first as it was set there.
        let first = show("Open", open(None, false, false));
        gio::prelude::ActionGroupExt::activate_action(&first.window, "view-list", None);
        let second = show("Open", open(None, false, false));
        assert_eq!(second.views.visible_child_name().as_deref(), Some("list"));
        second.window.close();
        until("the second to go", || shared.windows.borrow().len() == 1);
        first.window.close();
        gone();
        assert_eq!(answers.take(), [None, None]);
        assert_eq!(Remembered::load(&picker_toml).list_view, Some(true));
        let win = show("Open", open(None, false, false));
        gio::prelude::ActionGroupExt::activate_action(&win.window, "view-grid", None);
        win.window.close();
        assert_eq!(chosen(), None);

        // Folders: only they are listed; the one shown is chosen when none is selected.
        let win = show("Choose a folder", open(Some(&dir), false, true));
        assert_eq!(rows(&win), ["read-only", "sub"]);
        dialog(&win).accept.emit_clicked();
        assert_eq!(paths(), std::slice::from_ref(&dir));
        let win = show("Choose folders", open(Some(&dir), true, true));
        select(&win, &["read-only", "sub"]);
        dialog(&win).accept.emit_clicked();
        let answer = chosen().unwrap();
        assert_eq!(answer.paths, [ro.clone(), dir.join("sub")]);
        assert!(!answer.writable, "one of them can't be written to");

        // Save: a name that is taken is asked about, and Cancel keeps the dialog.
        let win = show("Save As", save(Some(&dir), "a.txt"));
        let it = dialog(&win);
        assert_eq!(unnamed(win.window.upcast_ref()), Vec::<String>::new());
        assert!(it.accept.is_sensitive());
        it.accept.emit_clicked();
        answer_question("Cancel");
        assert!(answers.borrow().is_empty() && win.window.is_visible());
        it.accept.emit_clicked();
        answer_question("Replace");
        assert_eq!(paths(), [dir.join("a.txt")]);

        // A click on a file takes its name; a double click asks to replace it.
        let win = show("Save As", save(Some(&dir), "new.txt"));
        let it = dialog(&win);
        let field = it.name.clone().unwrap();
        select(&win, &["d.txt"]);
        assert_eq!(field.text(), "d.txt");
        activate(&win, "a.txt");
        answer_question("Cancel");
        assert_eq!(field.text(), "a.txt");
        for (name, why) in [("", ""), ("..", ""), ("a/b", "A name can't have “/” in it")] {
            field.set_text(name);
            assert!(!it.accept.is_sensitive(), "{name:?}");
            assert_eq!(it.note.text(), why);
            field.emit_activate();
            assert!(answers.borrow().is_empty());
        }
        // A folder's name goes into it.
        field.set_text("sub");
        field.emit_activate();
        assert_eq!(win.folder(), Some(dir.join("sub")));
        listed(&win);
        field.set_text("new.txt");
        field.emit_activate();
        assert_eq!(paths(), [dir.join("sub/new.txt")]);

        // A folder that can't be written to can't be saved in.
        let win = show("Save As", save(Some(&ro), "new.txt"));
        let it = dialog(&win);
        assert!(!it.accept.is_sensitive());
        assert_eq!(it.note.text(), "You can't save in this folder");
        it.name.as_ref().unwrap().emit_activate();
        assert!(answers.borrow().is_empty());
        win.window.close();
        assert_eq!(chosen(), None);

        // Several files to one folder: each gets a free name, in the order asked.
        let several = || SaveFiles {
            common: common(Some(&dir)),
            files: vec!["a.txt".into(), "z.txt".into()],
        };
        let win = show("Save files", Request::SaveFiles(several()));
        let it = dialog(&win);
        assert_eq!(rows(&win), ["read-only", "sub"]);
        assert_eq!(unnamed(win.window.upcast_ref()), Vec::<String>::new());
        select(&win, &["read-only"]);
        assert!(!it.accept.is_sensitive());
        win.selection.unselect_all();
        it.accept.emit_clicked();
        assert_eq!(paths(), [dir.join("a 2.txt"), dir.join("z.txt")]);

        // The dialog closed with the question up: the question goes, and the answer is no.
        let win = show("Save As", save(Some(&dir), "a.txt"));
        dialog(&win).accept.emit_clicked();
        until("the question", || question("Replace").is_some());
        win.window.close();
        assert_eq!(chosen(), None);
        until("the question to go", || question("Replace").is_none());

        // A search lists files of folders further down: the one picked is the one saved over.
        std::fs::write(dir.join("sub/deep.txt"), "x").unwrap();
        std::fs::write(dir.join("sub/a.txt"), "x").unwrap();
        for name in ["deep.txt", "a.txt"] {
            let win = show("Save As", save(Some(&dir), "new.txt"));
            let it = dialog(&win);
            win.search.set_text(name);
            until("the search", || {
                rows(&win).len() == if name == "a.txt" { 2 } else { 1 }
            });
            listed(&win);
            let found = (0..win.selection.n_items())
                .find(|&at| win.entry_at(at).unwrap().path == dir.join("sub").join(name))
                .expect("the file further down");
            win.selection.select_item(found, true);
            it.accept.emit_clicked();
            assert!(
                question_text()
                    .iter()
                    .any(|text| text.contains("sub” already has")),
                "the question names the folder"
            );
            answer_question("Replace");
            assert_eq!(paths(), [dir.join("sub").join(name)]);
        }
        // A double click on one is it too, selected or not.
        let win = show("Save As", save(Some(&dir), "new.txt"));
        win.search.set_text("deep");
        until("the search", || rows(&win) == ["deep.txt"]);
        listed(&win);
        win.selection.unselect_all();
        activate(&win, "deep.txt");
        answer_question("Replace");
        assert_eq!(paths(), [dir.join("sub/deep.txt")]);
        // A new name typed there goes into the folder shown; Escape clears the search before it says no.
        let win = show("Save As", save(Some(&dir), "new.txt"));
        win.search.set_text("deep");
        until("the search", || rows(&win) == ["deep.txt"]);
        listed(&win);
        win.focus_view();
        escape(&win);
        assert_eq!(win.search.text(), "");
        assert!(answers.borrow().is_empty() && win.window.is_visible());
        escape(&win);
        assert_eq!(chosen(), None);

        // One found and picked, and then no longer highlighted as the search runs again: its name stays in the field,
        // and is saved in the folder shown.
        let name = |win: &Window| dialog(win).name.as_ref().unwrap().text().to_string();
        let again = |win: &Window| {
            gio::prelude::ActionGroupExt::activate_action(&win.window, "reload", None);
            until("the search to run again", || {
                win.selection.n_items() > 0 && win.selection.selection().is_empty()
            });
            let since = Instant::now();
            until("it to settle", || {
                since.elapsed() > Duration::from_millis(100)
            });
        };
        let pick = |win: &Window, path: &Path| {
            let at = (0..win.selection.n_items())
                .find(|&at| win.entry_at(at).unwrap().path == path)
                .expect("the file");
            win.selection.select_item(at, true);
        };
        let win = show("Save As", save(Some(&dir), "new.txt"));
        win.search.set_text("deep");
        until("the search", || rows(&win) == ["deep.txt"]);
        listed(&win);
        pick(&win, &dir.join("sub/deep.txt"));
        assert_eq!(name(&win), "deep.txt");
        again(&win);
        // Picked again, it gives its name again, whatever was typed in between.
        dialog(&win).name.as_ref().unwrap().set_text("typed.txt");
        pick(&win, &dir.join("sub/deep.txt"));
        assert_eq!(name(&win), "deep.txt");
        again(&win);
        dialog(&win).accept.emit_clicked();
        assert_eq!(paths(), [dir.join("deep.txt")]);
        // And if the folder shown has one of that name, that is the one asked about.
        let win = show("Save As", save(Some(&dir), "new.txt"));
        win.search.set_text("a.txt");
        until("the search", || rows(&win).len() == 2);
        listed(&win);
        pick(&win, &dir.join("sub/a.txt"));
        again(&win);
        dialog(&win).accept.emit_clicked();
        assert!(
            question_text()
                .iter()
                .any(|text| text.contains("dialog-test” already has")),
            "the question names the folder shown"
        );
        answer_question("Replace");
        assert_eq!(paths(), [dir.join("a.txt")]);
        // A folder read again keeps what is selected, and a name typed since.
        let win = show("Save As", save(Some(&dir), "new.txt"));
        pick(&win, &dir.join("a.txt"));
        dialog(&win).name.as_ref().unwrap().set_text("mine.txt");
        gio::prelude::ActionGroupExt::activate_action(&win.window, "reload", None);
        listed(&win);
        let since = Instant::now();
        until("it to settle", || {
            since.elapsed() > Duration::from_millis(200)
        });
        assert_eq!(win.selected()[0].path, dir.join("a.txt"));
        assert_eq!(name(&win), "mine.txt");
        win.window.close();
        assert_eq!(chosen(), None);

        // Only a file is saved over: not a FIFO, nor a link to a device.
        let fifo = dir.join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        std::os::unix::fs::symlink("/dev/null", dir.join("null")).unwrap();
        for name in ["pipe", "null"] {
            let win = show("Save As", save(Some(&dir), name));
            dialog(&win).accept.emit_clicked();
            assert_eq!(
                win.status.text(),
                format!("“{name}” isn't a file that can be saved over")
            );
            assert!(answers.borrow().is_empty() && question("Replace").is_none());
            win.window.close();
            assert_eq!(chosen(), None);
        }

        // An app's strings are shown clipped: one of any length would make a window too big to draw, which crashes.
        // What it is told back is as it sent it.
        let long = "w".repeat(3000);
        let mut asked = common(Some(&dir));
        asked.accept_label = Some(long.clone());
        asked.choices = vec![
            Choice {
                id: long.clone(),
                label: long.clone(),
                options: vec![(long.clone(), long.clone())],
                selected: long.clone(),
            },
            Choice {
                id: "check".into(),
                label: long.clone(),
                options: Vec::new(),
                selected: "true".into(),
            },
        ];
        let all_files = Filter {
            name: long.clone(),
            rules: vec![Rule::Glob("*".into())],
        };
        let request = Request::Open(OpenFile {
            common: asked,
            filters: Filters {
                list: vec![all_files.clone()],
                current: None,
            },
            multiple: false,
            directory: false,
        });
        let win = show(&long, request);
        let drawn = Instant::now();
        until("some frames", || {
            drawn.elapsed() > Duration::from_millis(500)
        });
        let too_long: Vec<usize> = all(win.window.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .map(|label| label.text().chars().count())
            .filter(|&chars| chars > SHOWN + 1)
            .collect();
        assert_eq!(too_long, Vec::<usize>::new());
        assert!(win.window.title().unwrap().chars().count() <= SHOWN + 1);
        // Narrow enough for half of a 1920 px screen, as the window is without them.
        let (least, ..) = win.window.measure(gtk::Orientation::Horizontal, -1);
        assert!(least <= 960, "the dialog needs {least} px at least");
        select(&win, &["a.txt"]);
        dialog(&win).accept.emit_clicked();
        let answer = chosen().unwrap();
        assert_eq!(
            answer.choices,
            [
                (long.clone(), long.clone()),
                ("check".to_owned(), "true".to_owned())
            ]
        );
        assert_eq!(answer.filter, Some(all_files));

        // The keyboard starts on the first file of an Open dialog.
        let win = show("Open", open(Some(&dir), false, false));
        until("the focus", || in_view(&win));
        // Destroyed, not closed: a no all the same, once.
        win.window.destroy();
        assert_eq!(chosen(), None);
        // In an empty folder, gone into or begun in, it stays with the view: on Cancel, Enter would end the dialog.
        let empty = dir.join("empty");
        std::fs::create_dir(&empty).unwrap();
        for start in [&dir, &empty] {
            let win = show("Open", open(Some(start), false, false));
            if start != &empty {
                until("the focus", || in_view(&win));
                activate(&win, "empty");
                listed(&win);
            }
            assert_eq!(win.folder(), Some(empty.clone()));
            let since = Instant::now();
            until("some frames", || {
                since.elapsed() > Duration::from_millis(300)
            });
            let at = gtk::prelude::GtkWindowExt::focus(&win.window);
            assert!(
                at.as_ref().is_some_and(|at| at.is_ancestor(&win.views)),
                "the keyboard is on {at:?}"
            );
            win.window.close();
            assert_eq!(chosen(), None);
        }
        // And one that was never shown, either way.
        for end in [
            |win: &Window| win.window.destroy(),
            |win: &Window| win.window.close(),
        ] {
            let told = answers.clone();
            let request = open(Some(&dir), false, false);
            let win = ask(&app, &shared, "Open", request, move |answer| {
                told.borrow_mut().push(answer)
            });
            end(&win);
            assert_eq!(chosen(), None);
        }

        assert_eq!(std::fs::read_to_string(&files_toml).unwrap(), text);
        mode(&ro, 0o755);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The labels of `root` that are on screen.
    fn seen(root: &gtk::Widget) -> Vec<String> {
        all(root)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .filter(|label| label.is_mapped() && !label.text().is_empty())
            .map(|label| label.text().to_string())
            .collect()
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_dialog_is_laid_out_as_drawn() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "{} isn't throwaway",
            home.display()
        );
        let dir = home.join("layout-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        gtk::init().unwrap();
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.DialogTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        picker::start(&app);
        let shared = App::for_picking();
        let show = |title: &str, request: Request| {
            let win = ask(&app, &shared, title, request, |_| {});
            win.window.present();
            listed(&win);
            win
        };
        let close = |win: Rc<Window>| {
            win.window.close();
            until("the window to close", || shared.windows.borrow().is_empty());
        };
        let settled = || {
            let since = Instant::now();
            until("it to settle", || {
                since.elapsed() > Duration::from_millis(300)
            });
        };

        // Icons and List only, the files on a sheet, and no status bar: what it would say is beside the buttons.
        let win = show("Attach", open(Some(&dir), true, false));
        settled();
        let switch = win.grid_button.parent().unwrap();
        let shown: Vec<bool> = all(&switch)
            .into_iter()
            .filter(|widget| widget.is::<gtk::ToggleButton>())
            .map(|button| button.is_visible())
            .collect();
        assert_eq!(shown, [true, true, false], "no gallery");
        assert!(win.sheet.has_css_class("picker-sheet"));
        assert!(win.status.is_ancestor(&dialog(&win).bar));
        select(&win, &["a.txt"]);
        settled();
        assert_eq!(win.status.text(), "1 file");
        select(&win, &["a.txt", "b.txt"]);
        settled();
        assert_eq!(win.status.text(), "2 files");
        win.selection.unselect_all();
        settled();
        assert_eq!(win.status.text(), "");
        close(win);

        // A folder dialog says what Select would choose.
        let win = show("Choose", open(Some(&dir), false, true));
        settled();
        assert_eq!(win.status.text(), "layout-test");
        select(&win, &["sub"]);
        settled();
        assert_eq!(win.status.text(), "sub");
        close(win);

        // Why a name can't be saved takes the place of the status, with a sign; a good one has neither.
        let win = show("Save As", save(Some(&dir), "new.txt"));
        let it = dialog(&win);
        let field = it.name.clone().unwrap();
        settled();
        assert!(!it.note.is_visible() && win.status.is_visible());
        field.set_text("a/b");
        assert!(it.note.is_visible() && !win.status.is_visible());
        assert!(it.note.prev_sibling().is_some_and(|sign| sign.is_visible()));
        field.set_text("a.txt");
        assert!(!it.note.is_visible() && win.status.is_visible());

        // The question shows the file that is there, and Cancel has the keyboard.
        it.accept.emit_clicked();
        until("the question", || question("Replace").is_some());
        settled();
        let replace = question("Replace").unwrap();
        assert!(replace.has_css_class("destructive-action"));
        let asked = replace.root().and_downcast::<gtk::Window>().unwrap();
        assert_eq!(asked.default_widget(), question("Cancel").map(Cast::upcast));
        let said = seen(asked.upcast_ref());
        assert!(said.iter().any(|said| said == "Already here"), "{said:?}");
        assert!(
            said.iter().any(|said| said.starts_with("1 byte · ")),
            "{said:?}"
        );
        answer_question("Cancel");
        close(win);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn nothing_in_a_name_breaks_the_line() {
        let name = "a\nb\u{2028}c\u{2029}d\u{85}e\tf";
        assert_eq!(one_line(OsStr::new(name)), "a b c d e f");
    }

    #[test]
    fn a_pattern_matches_the_whole_name_and_counts_case() {
        for (pattern, name, matches) in [
            ("*.txt", "a.txt", true),
            ("*.txt", ".txt", true),
            ("*.txt", "a.TXT", false),
            ("*.txt", "a.txt.bak", false),
            ("*.[pP][nN][gG]", "Shot.PnG", true),
            ("*.[pP][nN][gG]", "Shot.jpg", false),
            ("*", "", true),
            ("a?c", "abc", true),
            ("a?c", "ac", false),
            ("a*b*c", "a-b-b-c", true),
            ("a*b*c", "acb", false),
            ("[0-9]*", "7up", true),
            ("[!0-9]*", "7up", false),
            ("[^0-9]*", "up", true),
            ("[]]", "]", true),
            ("[a-]", "-", true),
            ("[ab", "[ab", true),
            ("\\*", "*", true),
            ("\\*", "a", false),
            ("*é?", "café!", true),
        ] {
            assert_eq!(glob(pattern, name), matches, "{pattern} {name}");
        }
        // Not one that takes for ever.
        assert!(!glob(&"a*".repeat(40), &"a".repeat(39)));
    }

    #[test]
    fn a_type_is_itself_its_kind_or_its_family() {
        assert!(mime("image/png", "image/png"));
        assert!(mime("image/*", "image/jpeg"));
        assert!(mime("*/*", "inode/fifo"));
        assert!(mime("text/plain", "text/x-csrc"));
        assert!(!mime("image/*", "text/plain"));
        assert!(!mime("image/png", "image/jpeg"));
    }

    #[test]
    fn what_dialogs_remember_round_trips_and_lies_over_files_view() {
        let dir = std::env::temp_dir().join(format!("autark-picker-{}", std::process::id()));
        let path = dir.join("state/picker.toml");
        assert_eq!(Remembered::load(&path), Remembered::default());
        let kept = Remembered {
            folder: Some("/srv".into()),
            list_view: Some(true),
            sort_by: Some(Sort::Modified),
            sort_descending: Some(true),
            icon_size: None,
        };
        kept.save(&path);
        assert_eq!(Remembered::load(&path), kept);
        let mut state = State {
            icon_size: 96,
            ..State::default()
        };
        kept.apply(&mut state);
        assert!(state.list_view && state.sort_descending);
        assert_eq!((state.sort_by, state.icon_size), (Sort::Modified, 96));
        std::fs::write(&path, "nonsense").unwrap();
        assert_eq!(Remembered::load(&path), Remembered::default());
        let relative = Remembered {
            folder: Some("srv".into()),
            ..Remembered::default()
        };
        assert_eq!(relative.folder(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
