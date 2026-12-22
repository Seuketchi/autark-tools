//! Choosing a file for another app, in a Files window with only what finding one takes (`features::PICK`). The app
//! that asks gives a `Pick` with what to do with the answer:
//!
//! ```no_run
//! # use gtk::prelude::*;
//! # fn ask(app: &gtk::Application) {
//! autark_files::picker::start(app); // once, in the app's startup
//! let shared = autark_files::App::for_picking();
//! let pick = autark_files::picker::Pick::new(|chosen| println!("{chosen:?}"));
//! autark_files::picker::open(app, &shared, None, pick).window.present();
//! # }
//! ```
//!
//! Nothing a pick does is remembered: `files.toml` stays as Files left it.

use std::cell::RefCell;
use std::path::PathBuf;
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
}

impl Pick {
    pub fn new(answer: impl FnOnce(Option<Vec<PathBuf>>) + 'static) -> Rc<Self> {
        Rc::new(Self {
            answer: RefCell::new(Some(Box::new(answer))),
        })
    }

    fn answer(&self, chosen: Option<Vec<PathBuf>>) {
        // Taken first: the answer may do anything, closing the window included.
        let answer = self.answer.take();
        if let Some(answer) = answer {
            answer(chosen);
        }
    }

    /// `entry`, a file, is the one: answers and closes the window. One no app could read is refused.
    pub(crate) fn accept(&self, win: &Window, entry: &Entry) {
        if entry.broken || entry.special {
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
    pub(crate) fn closed(&self) {
        self.answer(None);
    }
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
    Window::with_mode(app, shared, Location::Folder(folder), Mode::Pick(pick))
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

    /// Runs the main loop until `done`, for at most five seconds.
    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(5), "waiting: {what}");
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

        // A link to nothing is no answer; a folder is entered; a file is the answer, and the window goes.
        double_click(&win, "broken");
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

        // Closed without choosing.
        let win = open(&app, &shared, Some(dir.clone()), ask());
        win.window.present();
        win.window.close();
        until("the no", || !answers.borrow().is_empty());
        assert_eq!(answers.take(), [None]);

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
