//! Choosing a file for another app, in a Files window with only what finding one takes (`features::PICK`). The app
//! that asks gives a `Pick` with what to do with the answer:
//!
//! ```no_run
//! # use gtk::prelude::*;
//! # fn ask(app: &gtk::Application) {
//! // Both once, in the app's startup.
//! autark_files::picker::start(app);
//! let shared = autark_files::App::for_picking();
//! let pick = autark_files::picker::Pick::new(|chosen| println!("{chosen:?}"));
//! autark_files::picker::open(app, &shared, None, pick).window.present();
//! # }
//! ```
//!
//! Nothing a pick does is remembered: `files.toml` stays as Files left it.

pub mod parent;
pub mod proto;
pub mod service;
pub mod ui;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::entry::Entry;
use crate::menus::{self, Ctx, Section};
use crate::nav::Location;
use crate::window::{Mode, Window};
use crate::{App, CSS, features, listing, state};

/// Told the files chosen, or `None` when the window was closed without choosing.
type Answer = Box<dyn FnOnce(Option<Vec<PathBuf>>)>;

/// One request for a file. It is answered once.
pub struct Pick {
    answer: RefCell<Option<Answer>>,
    /// The portal request's dialog (`ui::ask`); without one, a double click on a file is the answer.
    dialog: Option<Rc<ui::Dialog>>,
}

impl Pick {
    pub fn new(answer: impl FnOnce(Option<Vec<PathBuf>>) + 'static) -> Rc<Self> {
        Rc::new(Self {
            answer: RefCell::new(Some(Box::new(answer))),
            dialog: None,
        })
    }

    fn answer(&self, chosen: Option<Vec<PathBuf>>) {
        // Taken first: the answer may do anything, closing the window included.
        let answer = self.answer.take();
        if let Some(answer) = answer {
            answer(chosen);
        }
    }

    /// `entry`, a file, is the one: answers and closes the window. One that can't be read is refused.
    pub(crate) fn accept(&self, win: &Window, entry: &Entry) {
        if let Some(dialog) = &self.dialog {
            ui::activated(win, dialog, entry);
            return;
        }
        if entry.broken || entry.special || !readable(&entry.path) {
            listing::say(
                win,
                &format!("“{}” isn't a file that can be read", entry.display_name()),
                None,
            );
            return;
        }
        self.answer(Some(vec![entry.path.clone()]));
        win.window.close();
    }

    /// The window closed: that is a no, unless a file was chosen.
    pub(crate) fn closed(&self, win: &Window) {
        if let Some(dialog) = &self.dialog {
            dialog.closed(win);
        }
        self.answer(None);
    }

    /// The window's title, when the request gives one; else it is the folder shown.
    pub(crate) fn title(&self) -> Option<&str> {
        self.dialog.as_ref().map(|dialog| dialog.title())
    }

    /// The window shows another place.
    pub(crate) fn moved(&self, win: &Window) {
        if let Some(dialog) = &self.dialog {
            dialog.update(win);
        }
    }

    /// The views were counted: `total` rows are listed.
    pub(crate) fn counted(&self, win: &Window, total: u32) {
        if let Some(dialog) = &self.dialog {
            dialog.counted(win, total);
        }
    }
}

/// Whether the user may read `path`, as `access(2)` says.
fn readable(path: &Path) -> bool {
    gio::File::for_path(path)
        .query_info(
            gio::FILE_ATTRIBUTE_ACCESS_CAN_READ,
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .is_ok_and(|info| info.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_READ))
}

/// Readies `app` for windows that pick: Files' look, and the keys these windows have.
pub fn start(app: &gtk::Application) {
    autark_common::app::install(CSS);
    features::accels(app, features::PICK);
}

/// A window to choose a file in, on `folder` or else where Files starts. `shared` is from `App::for_picking`.
pub fn open(
    app: &gtk::Application,
    shared: &Rc<App>,
    folder: Option<PathBuf>,
    pick: Rc<Pick>,
) -> Rc<Window> {
    let folder = folder
        .filter(|folder| folder.is_dir())
        .unwrap_or_else(|| state::start_folder(&shared.state.borrow().start, &glib::home_dir()));
    let win = Window::with_mode(app, shared, Location::Folder(folder), Mode::Pick(pick));
    // Icons and List only: a dialog has no gallery, and the switch's third button would stay greyed out.
    let switch = win.grid_button.parent();
    if let Some(gallery) = switch.and_then(|switch| switch.last_child()) {
        gallery.set_visible(false);
    }
    win
}

/// The context menu of a window that picks: `menus::context_menu` with only the items of its own modules.
pub(crate) fn context_menu(
    win: &Window,
    position: Option<u32>,
    widget: &gtk::Widget,
    x: f64,
    y: f64,
) {
    match position {
        Some(position) if !win.selection.is_selected(position) => {
            win.selection.select_item(position, true);
        }
        None => {
            win.selection.unselect_all();
        }
        _ => {}
    }
    menus::popup(win, &menu(win), widget, x, y);
}

/// The context menu for what is selected now. An item's own is Quick Look, which Files leaves to the space bar: all
/// else Files offers for one is a change or another app.
fn menu(win: &Window) -> gio::Menu {
    let mut ctx = Ctx {
        section: Section::First,
        location: win.location.borrow().clone(),
        selected: win.selected(),
        searching: !win.search.text().is_empty(),
    };
    let read_only = ctx.location.read_only();
    let menu = gio::Menu::new();
    for section in Section::ALL {
        if read_only && section.edits() {
            continue;
        }
        ctx.section = section;
        let part = gio::Menu::new();
        for items in win
            .mode
            .features()
            .iter()
            .filter_map(|feature| (feature.menu)(win, &ctx))
        {
            for n in 0..items.n_items() {
                part.append_item(&gio::MenuItem::from_model(&items, n));
            }
        }
        if section == Section::Open && !ctx.selected.is_empty() {
            part.append(Some("Quick Look"), Some("win.quick-look"));
        }
        if part.n_items() > 0 {
            menu.append_section(None, &part);
        }
    }
    menu
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::edit;

    /// Runs the main loop until `done`, for at most twenty seconds: the first run in a new session, on a busy machine
    /// that draws in software, has held the loop for more than five in one go.
    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "waiting: {what}");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn listed(win: &Window) {
        let done = Rc::new(std::cell::Cell::new(false));
        let set = done.clone();
        listing::when_listed(win, move |_| set.set(true));
        until("the rows", || done.get());
    }

    /// What a double click on the item named `name` does.
    fn double_click(win: &Window, name: &str) {
        let at = (0..win.selection.n_items())
            .find(|&n| win.entry_at(n).is_some_and(|entry| entry.name == name))
            .unwrap_or_else(|| panic!("{name} isn't listed"));
        win.grid.emit_by_name::<()>("activate", &[&at]);
    }

    /// Every label's text under `widget`.
    fn labels(widget: &gtk::Widget) -> Vec<String> {
        let mut found: Vec<String> = widget
            .downcast_ref::<gtk::Label>()
            .map(|label| label.text().into())
            .into_iter()
            .collect();
        let mut child = widget.first_child();
        while let Some(widget) = child {
            found.extend(labels(&widget));
            child = widget.next_sibling();
        }
        found
    }

    /// The actions the context menu offers with what is selected now.
    fn offered(win: &Window) -> HashSet<String> {
        fn walk(menu: &gio::MenuModel, found: &mut HashSet<String>) {
            for n in 0..menu.n_items() {
                found.extend(
                    menu.item_attribute_value(n, "action", None)
                        .and_then(|action| action.get::<String>()),
                );
                for link in ["section", "submenu"] {
                    if let Some(inner) = menu.item_link(n, link) {
                        walk(&inner, found);
                    }
                }
            }
        }
        let mut found = HashSet::new();
        walk(menu(win).upcast_ref(), &mut found);
        found
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/session.sh)"]
    fn a_pick_enters_folders_answers_with_a_file_and_leaves_files_toml_alone() {
        let home = glib::home_dir();
        let state_home = PathBuf::from(std::env::var_os("XDG_STATE_HOME").expect("a state folder"));
        for path in [&home, &state_home] {
            assert!(
                path.starts_with("/tmp") || path.starts_with(std::env::temp_dir()),
                "{} isn't a folder this test may write in",
                path.display()
            );
        }
        let saved = state_home.join("autark/files.toml");
        std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
        // From before the favourites' migration, so that merely loading it would be enough to change it.
        let text = "# mine\nfavourites = [\"~\"]\nicon_size = 80\n";
        std::fs::write(&saved, text).unwrap();
        let dir = home.join("pick-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
        std::fs::write(dir.join("keep.txt"), "k").unwrap();
        std::fs::write(dir.join("locked.txt"), "l").unwrap();
        std::fs::set_permissions(
            dir.join("locked.txt"),
            std::os::unix::fs::PermissionsExt::from_mode(0o000),
        )
        .unwrap();
        std::os::unix::fs::symlink(dir.join("gone"), dir.join("broken")).unwrap();

        gtk::init().unwrap();
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.PickTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        start(&app);
        let shared = App::for_picking();
        let answers: Rc<RefCell<Vec<Option<Vec<PathBuf>>>>> = Rc::default();
        let ask = || {
            let answers = answers.clone();
            Pick::new(move |chosen| answers.borrow_mut().push(chosen))
        };

        let win = open(&app, &shared, Some(dir.clone()), ask());
        win.window.present();
        listed(&win);

        // Only the subset.
        let has: HashSet<String> = win
            .window
            .list_actions()
            .into_iter()
            .map(Into::into)
            .collect();
        let allowed: HashSet<String> = features::PICK
            .iter()
            .flat_map(|feature| feature.actions.iter().map(|action| (*action).to_owned()))
            .collect();
        assert_eq!(has, allowed);
        let rows = labels(win.sidebar.upcast_ref());
        assert!(rows.iter().any(|row| row == "Home"), "{rows:?}");
        assert!(!rows.iter().any(|row| row == "Trash"), "{rows:?}");
        assert!(!win.info.shown() && !win.info_toggle.is_visible());
        win.selection.unselect_all();
        let menu = offered(&win);
        assert!(menu.contains("win.new-folder") && menu.contains("win.view-list"));
        win.selection.select_item(0, true);
        assert!(offered(&win).contains("win.quick-look"));
        for action in offered(&win).union(&menu) {
            assert!(
                allowed.contains(action.trim_start_matches("win.")),
                "{action}"
            );
        }

        // Everything that Files would save.
        for action in ["view-list", "zoom-in", "view-grid"] {
            gio::prelude::ActionGroupExt::activate_action(&win.window, action, None);
        }
        for (action, target) in [("sort-by", "size"), ("toggle-section", "locations")] {
            gio::prelude::ActionGroupExt::activate_action(
                &win.window,
                action,
                Some(&target.to_variant()),
            );
        }

        // A link to nothing and a file that can't be read are no answer; a folder is entered; a file is the answer,
        // and the window goes.
        double_click(&win, "broken");
        double_click(&win, "locked.txt");
        assert!(answers.borrow().is_empty());
        double_click(&win, "sub");
        assert_eq!(win.folder(), Some(dir.join("sub")));
        assert!(answers.borrow().is_empty());
        listed(&win);
        double_click(&win, "b.txt");
        assert_eq!(
            answers.take(),
            [Some(vec![dir.join("sub/b.txt")])],
            "answered once, with the file"
        );
        until("the window to close", || shared.windows.borrow().is_empty());

        // New Folder during a search names nothing: what is selected there is a file the search found.
        let win = open(&app, &shared, Some(dir.clone()), ask());
        win.window.present();
        listed(&win);
        let run = |action| {
            gio::prelude::ActionGroupExt::activate_action(&win.window, action, None);
        };
        win.search.set_text("keep");
        until("the search", || {
            win.selection.n_items() == 1
                && win
                    .entry_at(0)
                    .is_some_and(|entry| entry.name == "keep.txt")
        });
        win.selection.select_item(0, true);
        run("new-folder");
        assert!(dir.join("untitled folder").is_dir());
        let since = Instant::now();
        until("the search to run again", || {
            assert!(!edit::renaming(&win), "a name box on the file selected");
            since.elapsed() > Duration::from_millis(400)
        });
        // In the folder itself the new one is named.
        win.search.set_text("");
        until("the folder", || win.selection.n_items() > 1);
        listed(&win);
        run("new-folder");
        until("the name box", || edit::renaming(&win));
        assert_eq!(win.selected()[0].path, dir.join("untitled folder 2"));
        edit::cancel_rename(&win);

        // Closed without choosing: Quick Look goes with it, and nothing keeps the window.
        run("quick-look");
        assert!(
            crate::dialog::testing::all::<gtk::Widget>(&win.sheet)
                .iter()
                .any(|widget| widget.has_css_class("quicklook"))
        );
        win.window.close();
        until("the no", || !answers.borrow().is_empty());
        assert_eq!(answers.take(), [None]);
        let gone = Rc::downgrade(&win);
        drop(win);
        until("the window to be let go of", || gone.upgrade().is_none());

        assert_eq!(std::fs::read_to_string(&saved).unwrap(), text);

        // Files itself has it all, and still saves.
        let files = App::new(state::State::load());
        let win = Window::new(&app, &files, Location::Folder(dir.clone()));
        listed(&win);
        assert!(win.window.lookup_action("trash").is_some());
        let rows = labels(win.sidebar.upcast_ref());
        assert!(rows.iter().any(|row| row == "Trash"), "{rows:?}");
        assert_ne!(std::fs::read_to_string(&saved).unwrap(), text);
        win.window.close();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
