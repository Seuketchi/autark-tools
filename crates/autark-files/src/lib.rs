//! Files: browse, open, copy, move and trash files, with icon and list views, an info pane and
//! search. `autark-files [folder…]` opens a window on each folder, or on the home folder (`run`).
//!
//! `window.rs` is the layout; what a window does comes from the modules `features.rs` lists, and
//! the context menu from their items (`menus.rs`). Another app can open the same window to have a file
//! chosen: see `picker`.

mod clash;
mod code;
mod dialog;
mod drive_page;
mod drives;
mod edit;
mod entry;
mod features;
mod filing;
mod fm1;
mod gallery;
mod home;
mod icons;
mod inbox;
mod info;
mod listing;
mod menus;
mod mount;
mod nav;
mod open;
mod ops;
mod page;
pub mod picker;
mod progress;
mod quicklook;
mod recents;
mod search;
mod search_page;
mod selection;
mod sidebar;
mod speak;
mod state;
mod templates;
mod thumbnails;
mod tidy;
mod tidy_report;
mod trash_page;
mod views;
pub mod window;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use window::Window;

/// The app's style sheets: `(file, its text)`, and all of them as one sheet.
macro_rules! sheets {
    ($($path:literal),+) => {
        #[cfg(test)]
        const SHEETS: &[(&str, &str)] = &[$(($path, include_str!($path))),+];
        const CSS: &str = concat!($(include_str!($path)),+);
    };
}
sheets!(
    "files.css",
    "css/sidebar.css",
    "css/views.css",
    "css/info.css",
    "css/selection.css",
    "css/dialog.css",
    "css/quicklook.css",
    "css/progress.css",
    "css/clash.css",
    "css/home.css",
    "css/recents.css",
    "css/gallery.css",
    "css/search.css",
    "css/inbox.css",
    "css/trash.css",
    "css/drive.css",
    "css/tidy.css",
    "css/picker.css"
);

/// What every window shares.
pub struct App {
    pub state: RefCell<state::State>,
    pub clipboard: RefCell<Option<Clip>>,
    pub thumbnails: thumbnails::Thumbnails,
    /// Open windows, kept here: everything else holds them weakly.
    pub windows: RefCell<Vec<Rc<Window>>>,
}

#[derive(Clone)]
pub struct Clip {
    pub paths: Vec<PathBuf>,
    /// Paste moves rather than copies.
    pub cut: bool,
}

impl App {
    fn new(state: state::State) -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(state),
            clipboard: RefCell::default(),
            thumbnails: Default::default(),
            windows: RefCell::default(),
        })
    }

    /// For windows that pick: Files' own favourites, view and sort to start from, and nothing written back.
    /// Made once in a process and shared by all its windows: only the first `App` a window opens with hears of drives
    /// being plugged in and mounted (`mount::start`).
    pub fn for_picking() -> Rc<Self> {
        Self::new(state::State::load_read_only())
    }

    pub fn each_window(&self, run: fn(&Window)) {
        let windows: Vec<Rc<Window>> = self.windows.borrow().clone();
        for window in windows {
            run(&window);
        }
    }
}

/// Runs the Files app.
pub fn run() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Files")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let shared = App::new(state::State::load());
    let service = shared.clone();
    app.connect_startup(move |app| {
        autark_common::app::install(CSS);
        features::accels(app, features::ALL);
        fm1::serve(app, &service);
    });
    app.connect_command_line(move |app, command_line| {
        open::command_line(app, &shared, command_line)
    });
    app.run()
}

#[cfg(test)]
mod tests {
    /// The selectors of every rule in `css`, comments dropped.
    fn selectors(css: &str) -> Vec<String> {
        let mut plain = String::new();
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            plain.push_str(&rest[..start]);
            rest = rest[start..]
                .split_once("*/")
                .map_or("", |(_, after)| after);
        }
        plain.push_str(rest);
        plain
            .split('}')
            .filter_map(|rule| rule.split_once('{'))
            .flat_map(|(head, _)| head.split(',').map(|s| s.trim().to_owned()))
            .filter(|selector| !selector.is_empty())
            .collect()
    }

    #[test]
    fn linen_rules_stay_out_of_frost_and_frost_rules_out_of_linen() {
        for (file, css) in super::SHEETS {
            let at = css
                .find("/* Frost:")
                .unwrap_or_else(|| panic!("{file}: no Frost section"));
            let (linen, frost) = css.split_at(at);
            for selector in selectors(linen) {
                assert!(selector.contains(":not(.frost)"), "{file}: {selector}");
            }
            let frost = selectors(frost);
            if *file == "files.css" {
                assert!(frost.len() > 20);
            }
            for selector in frost {
                assert!(
                    selector.starts_with("window.files.frost"),
                    "{file}: {selector}"
                );
            }
        }
    }

    #[test]
    fn the_sheet_is_every_file_in_order() {
        let joined: String = super::SHEETS.iter().map(|(_, css)| *css).collect();
        assert_eq!(joined, super::CSS);
    }
}
