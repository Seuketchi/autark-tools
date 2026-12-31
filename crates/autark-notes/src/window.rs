//! The Notes window: folders and tags, the note list, and the editor with its backlinks.
//!
//! Each part of the window is a child module with its own widgets, `State` and `impl Notes`; `frame` places them.

mod cards;
mod find;
mod folder_page;
mod foot;
mod frame;
mod graph_page;
mod home;
mod keeping;
mod linking;
mod list;
mod menu;
pub(crate) mod open;
mod search;
mod sidebar;
mod tabs;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use autark_common::app as sheet;
use autark_common::theme;
use gtk::gio;
use gtk::prelude::*;

use crate::editor::Editor;
use crate::save;
use crate::state::State;
use crate::switcher::Switcher;
use crate::vault::Vault;

/// A window action: what it runs when its shortcut is pressed.
type Action = fn(&Rc<Notes>);

pub struct Notes {
    pub window: gtk::ApplicationWindow,
    vault: RefCell<Vault>,
    state: RefCell<State>,
    /// `None` shows every note.
    folder: RefCell<Option<String>>,
    tag: RefCell<Option<String>>,
    current: RefCell<Option<String>>,
    /// A note made with New and not yet written in; it's removed if left empty.
    fresh: RefCell<Option<String>>,
    /// The editor has text the file doesn't.
    dirty: Cell<bool>,
    /// The open note's text as we last read or wrote it, to tell a change made outside from ours.
    last_read: RefCell<String>,
    /// Its file's permissions as last seen: copies of it are made with them, and so is one that's been deleted.
    mode: Cell<u32>,
    /// Where text that can't be saved is kept, and the open note's copy there once it has one.
    recovery: RefCell<PathBuf>,
    recovery_copy: RefCell<Option<PathBuf>>,
    /// Why the open note couldn't be saved; `None` once it can.
    save_error: RefCell<Option<String>>,
    save_generation: Cell<u64>,
    rescan_pending: Cell<bool>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    stack: gtk::Stack,
    pub editor: Rc<Editor>,
    switcher: Rc<Switcher>,
    /// The switcher's pick opens in a new tab.
    switch_to_new_tab: Cell<bool>,
    /// Open notes, one per tab; the strip shows once there are two.
    tabs: RefCell<Vec<String>>,
    tab: Cell<usize>,
    // Each part's own.
    frame: frame::State,
    sidebar: sidebar::State,
    list: list::State,
    strip: tabs::State,
    find: find::State,
    foot: foot::State,
    cards: cards::State,
    graph: graph_page::State,
    home: home::State,
    folder_page: folder_page::State,
    search: search::State,
    opening: open::State,
    linking: linking::State,
    keeping: keeping::State,
}

impl Notes {
    pub fn new(app: &gtk::Application, root: &Path) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Notes")
            .default_width(1240)
            .default_height(760)
            .build();
        window.add_css_class("notes");
        sheet::adopt(&window);
        window.add_css_class("app-pane");
        window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

        let sidebar = sidebar::State::new();
        let list = list::State::new();
        let strip = tabs::State::new();
        let find = find::State::new();
        let foot = foot::State::new();
        let cards = cards::State::new();
        let graph = graph_page::State::new();
        let editor = Editor::new();
        let switcher = Switcher::new();
        let stack = gtk::Stack::builder()
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(autark_common::motion::millis(autark_common::motion::FAST))
            .build();
        let frame = frame::place(
            &window,
            frame::Parts {
                sidebar: &sidebar.pane,
                list: &list.scroller,
                tabs: strip.scroller.upcast_ref(),
                alert: &cards.alert,
                find: &find.bar,
                editor: editor.widget.upcast_ref(),
                foot: &foot.footer,
                stack: &stack,
                switcher: switcher.widget.upcast_ref(),
            },
        );

        let notes = Rc::new(Self {
            window,
            // `start` reads the folder.
            vault: RefCell::new(Vault::empty(root)),
            state: RefCell::default(),
            folder: RefCell::default(),
            tag: RefCell::default(),
            current: RefCell::default(),
            fresh: RefCell::default(),
            dirty: Cell::new(false),
            last_read: RefCell::default(),
            mode: Cell::default(),
            recovery: RefCell::new(save::recovery_dir()),
            recovery_copy: RefCell::default(),
            save_error: RefCell::default(),
            save_generation: Cell::new(0),
            rescan_pending: Cell::new(false),
            monitors: RefCell::default(),
            stack,
            editor,
            switcher,
            switch_to_new_tab: Cell::new(false),
            tabs: RefCell::default(),
            tab: Cell::new(0),
            frame,
            sidebar,
            list,
            strip,
            find,
            foot,
            cards,
            graph,
            home: Default::default(),
            folder_page: Default::default(),
            search: Default::default(),
            opening: Default::default(),
            linking: Default::default(),
            keeping: Default::default(),
        });
        frame::place_pages(&notes);
        notes.dress(&theme::look());
        let weak = Rc::downgrade(&notes);
        theme::on_change(move |look| {
            if let Some(notes) = weak.upgrade() {
                notes.dress(look);
            }
        });
        find::connect(&notes);
        cards::connect(&notes);
        search::connect(&notes);
        frame::connect(&notes);
        keeping::connect(&notes);
        linking::connect(&notes);
        graph_page::connect(&notes);
        notes.add_actions(app);
        notes.start();
        notes
    }

    fn add_actions(self: &Rc<Self>, app: &gtk::Application) {
        let actions: [(&str, &[&str], Action); 11] = [
            ("new-note", &["<Control>n"], |notes| notes.new_note()),
            ("save", &["<Control>s"], |notes| {
                notes.save();
            }),
            ("search", &["<Control><Shift>f"], |notes| {
                notes.frame.search.grab_focus();
            }),
            ("open-vault", &["<Control><Shift>o"], |notes| {
                notes.choose_vault()
            }),
            ("quick-open", &["<Control>o"], |notes| {
                notes.quick_open(false)
            }),
            ("new-tab", &["<Control>t"], |notes| notes.quick_open(true)),
            ("close-tab", &["<Control>w"], |notes| {
                notes.close_tab(notes.tab.get())
            }),
            (
                "next-tab",
                &["<Control>Page_Down", "<Control>Tab"],
                |notes| notes.cycle_tab(1),
            ),
            (
                "previous-tab",
                &["<Control>Page_Up", "<Control><Shift>Tab"],
                |notes| notes.cycle_tab(-1),
            ),
            ("find", &["<Control>f"], |notes| notes.show_find(false)),
            ("replace", &["<Control>h"], |notes| notes.show_find(true)),
        ];
        for (name, accels, run) in actions {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            // Behind quick open's dim only the keys that are its own, and Save, do anything.
            let own = matches!(name, "quick-open" | "new-tab" | "save");
            action.connect_activate(move |_, _| {
                if let Some(notes) = weak.upgrade()
                    && (own || !notes.switcher.is_shown())
                {
                    run(&notes);
                }
            });
            self.window.add_action(&action);
            app.set_accels_for_action(&format!("win.{name}"), accels);
        }
    }

    /// The vault's folder.
    pub fn root(&self) -> PathBuf {
        self.vault.borrow().root.clone()
    }
}

/// A path with the home folder shown as `~`.
pub fn display(path: &Path) -> String {
    let home = crate::config::home();
    match path.strip_prefix(&home) {
        Ok(rest) => PathBuf::from("~").join(rest).to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

/// What the GTK tests of the window's parts share. They need a display: run them in the look harness's private session
/// (`tests/look/notes.sh test window`), never the desktop's.
#[cfg(test)]
mod testing {
    use gtk::glib;

    use super::*;

    /// A vault of its own in a temporary folder, with these notes in it.
    pub(super) fn vault(name: &str, notes: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("autark-notes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for (path, text) in notes {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    /// The process's one application: with a bus there, a second with no ID can't register.
    pub(super) fn app() -> gtk::Application {
        thread_local! {
            static APP: gtk::Application = {
                let app = gtk::Application::new(None::<&str>, Default::default());
                app.register(None::<&gio::Cancellable>)
                    .expect("an application with no ID registers without a bus");
                app
            };
        }
        APP.with(Clone::clone)
    }

    pub(super) fn notes(app: &gtk::Application, root: &Path) -> Rc<Notes> {
        let notes = Notes::new(app, root);
        notes.recovery.replace(root.join(".recovery"));
        notes
    }

    /// Reads the folder again and waits until it is taken in.
    pub(super) fn rescanned(notes: &Rc<Notes>) {
        notes.rescan();
        while notes.rescanning() {
            glib::MainContext::default().iteration(true);
        }
    }

    pub(super) fn settle() {
        let context = glib::MainContext::default();
        while context.iteration(false) {}
    }

    pub(super) fn typed(notes: &Rc<Notes>, text: &str) {
        let mut end = notes.editor.buffer.end_iter();
        notes.editor.buffer.insert(&mut end, text);
    }

    pub(super) fn current(notes: &Notes) -> Option<String> {
        notes.current.borrow().clone()
    }
}
