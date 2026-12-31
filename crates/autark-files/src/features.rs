//! Every module that adds to a window, once each. A module gives:
//! - `install(&Rc<Window>)`: adds its actions (`win.<name>`) and connects its signals;
//! - `ACTIONS`: the actions `install` adds, and `RESERVED`: the ones it will add later;
//! - `ACCELS`: app-wide keys for its actions, and `KEYS`: keys only the views take, so a text field keeps them;
//! - `menu(&Window, &Ctx)`: its items for one section of the context menu (see `menus`).
//!
//! A window that picks a file installs only `PICK`.
//!
//! The order here is the order of their items within a menu section. Every action belongs to the command table
//! in the tests below; a new one goes into the table first.

use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;

use crate::menus::Ctx;
use crate::window::Window;
use crate::{
    code, dialog, drive_page, edit, filing, fm1, gallery, home, inbox, info, listing, mount, nav,
    open, page, progress, quicklook, recents, search, search_page, selection, sidebar, templates,
    tidy, tidy_report, trash_page, views,
};

pub struct Feature {
    /// The module's name.
    pub name: &'static str,
    pub install: fn(&Rc<Window>),
    pub actions: &'static [&'static str],
    pub reserved: &'static [&'static str],
    /// `(action, keys)`, the keys in `gtk::accelerator_parse` form.
    pub accels: &'static [(&'static str, &'static [&'static str])],
    /// `(key, action)` on the views only.
    pub keys: &'static [(&'static str, &'static str)],
    pub menu: fn(&Window, &Ctx) -> Option<gio::Menu>,
}

macro_rules! feature {
    ($module:ident) => {
        Feature {
            name: stringify!($module),
            install: $module::install,
            actions: $module::ACTIONS,
            reserved: $module::RESERVED,
            accels: $module::ACCELS,
            keys: $module::KEYS,
            menu: $module::menu,
        }
    };
}

pub const ALL: &[Feature] = &[
    feature!(inbox),
    feature!(tidy),
    feature!(recents),
    feature!(sidebar),
    feature!(nav),
    feature!(listing),
    feature!(open),
    feature!(edit),
    feature!(views),
    feature!(info),
    feature!(quicklook),
    feature!(search),
    feature!(mount),
    feature!(fm1),
    feature!(code),
    feature!(filing),
    feature!(templates),
    feature!(tidy_report),
    feature!(progress),
    feature!(page),
    feature!(dialog),
    feature!(home),
    feature!(gallery),
    feature!(selection),
    feature!(search_page),
    feature!(trash_page),
    feature!(drive_page),
];

/// What a window that picks a file has: finding the file and looking at it, and making a folder. Nothing here
/// moves, renames or deletes what is there, takes a drop or opens another app.
pub const PICK: &[Feature] = &[
    Feature {
        install: sidebar::install_pick,
        actions: &["toggle-section"],
        menu: no_menu,
        ..feature!(sidebar)
    },
    Feature {
        install: |win| {
            nav::install(win);
            // It would open a Files window.
            win.window.remove_action("new-window");
        },
        actions: &[
            "back",
            "forward",
            "up",
            "home",
            "go-to",
            "go",
            "show-in-folder",
            "close",
        ],
        ..feature!(nav)
    },
    feature!(listing),
    // Only the double click and Enter: a folder is entered, a file is the answer.
    Feature {
        install: open::install_activate,
        actions: &[],
        accels: &[],
        keys: &[],
        menu: no_menu,
        ..feature!(open)
    },
    feature!(views),
    feature!(search),
    feature!(recents),
    feature!(mount),
    feature!(quicklook),
    Feature {
        install: edit::install_pick,
        actions: &["new-folder"],
        accels: &[("new-folder", &["<Control><Shift>n"])],
        keys: &[],
        menu: edit::menu_pick,
        ..feature!(edit)
    },
];

fn no_menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// Sets the app-wide keys of `features`, for the actions they add.
pub fn accels(app: &gtk::Application, features: &[Feature]) {
    for feature in features {
        for (action, keys) in feature.accels {
            if feature.actions.contains(action) || feature.reserved.contains(action) {
                app.set_accels_for_action(&format!("win.{action}"), keys);
            }
        }
    }
}

/// In a debug build, that each of the window's modules added the actions it says it does, and none it keeps
/// reserved.
pub fn check(win: &Window) {
    for feature in win.mode.features() {
        for action in feature.actions {
            debug_assert!(
                win.window.lookup_action(action).is_some(),
                "{} doesn't add win.{action}",
                feature.name
            );
        }
        for action in feature.reserved {
            debug_assert!(
                win.window.lookup_action(action).is_none(),
                "{} adds win.{action}, which it keeps reserved",
                feature.name
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// The command table: each action and the module that adds it (FILES-01's ticket, by owner).
    const COMMANDS: &[(&str, &str)] = &[
        // FILES-11
        ("open", "open"),
        ("open-with", "open"),
        ("open-other-app", "open"),
        ("open-terminal", "open"),
        ("copy-path", "open"),
        // FILES-08
        ("new-folder", "edit"),
        ("rename", "edit"),
        ("copy", "edit"),
        ("cut", "edit"),
        ("paste", "edit"),
        ("duplicate", "edit"),
        ("trash", "edit"),
        ("delete-now", "edit"),
        ("undo", "edit"),
        ("redo", "edit"),
        ("compress", "edit"),
        ("compress-tar", "edit"),
        ("extract-here", "edit"),
        ("put-back", "edit"),
        ("delete", "edit"),
        ("empty-trash", "edit"),
        // FILES-03
        ("hide-items", "tidy"),
        ("unhide-items", "tidy"),
        ("show-hidden", "tidy"),
        // FILES-13
        ("add-favourite", "sidebar"),
        ("remove-favourite", "sidebar"),
        ("toggle-section", "sidebar"),
        // FILES-05
        ("back", "nav"),
        ("forward", "nav"),
        ("up", "nav"),
        ("home", "nav"),
        ("go-to", "nav"),
        ("go", "nav"),
        ("show-in-folder", "nav"),
        ("new-window", "nav"),
        ("close", "nav"),
        // FILES-04
        ("reload", "listing"),
        // FILES-12
        ("find", "search"),
        // FILES-09
        ("view-grid", "views"),
        ("view-list", "views"),
        // F-14
        ("view-gallery", "gallery"),
        ("sort-by", "views"),
        ("zoom-in", "views"),
        ("zoom-out", "views"),
        // FILES-06
        ("get-info", "info"),
        ("toggle-info", "info"),
        ("quick-look", "quicklook"),
        // FILES-10
        ("mount", "mount"),
        ("eject", "mount"),
        // FILES-15
        ("file-to", "filing"),
        ("move-to-archive", "filing"),
        // FILES-16
        ("inbox-stale", "inbox"),
        // FILES-17
        ("new-project", "templates"),
        ("new-code-project", "templates"),
        // FILES-18
        ("tidy-report", "tidy_report"),
    ];

    #[test]
    fn every_command_is_added_or_reserved_by_its_module_and_no_other() {
        for (action, module) in COMMANDS {
            let feature = ALL
                .iter()
                .find(|feature| feature.name == *module)
                .unwrap_or_else(|| panic!("no module {module}"));
            assert!(
                feature.actions.contains(action) || feature.reserved.contains(action),
                "{module} neither adds nor reserves {action}"
            );
        }
        let mut seen = HashSet::new();
        for feature in ALL {
            for action in feature.actions.iter().chain(feature.reserved) {
                assert!(
                    COMMANDS.contains(&(action, feature.name)),
                    "{} has {action}, which isn't in the command table as its own",
                    feature.name
                );
                assert!(seen.insert(*action), "{action} twice");
            }
        }
    }

    #[test]
    fn a_picking_window_has_only_its_subset() {
        let names: Vec<&str> = PICK.iter().map(|feature| feature.name).collect();
        assert_eq!(
            names,
            [
                "sidebar",
                "nav",
                "listing",
                "open",
                "views",
                "search",
                "recents",
                "mount",
                "quicklook",
                "edit"
            ]
        );
        let actions: HashSet<&str> = PICK
            .iter()
            .flat_map(|feature| feature.actions.iter().copied())
            .collect();
        for feature in PICK {
            let whole = ALL.iter().find(|all| all.name == feature.name).unwrap();
            for action in feature.actions {
                assert!(whole.actions.contains(action), "{action}");
            }
            for (_, action) in feature.keys {
                assert!(actions.contains(action), "a key for {action}");
            }
        }
        // Everything Files can do that a picking window can't.
        let left_out: Vec<&str> = COMMANDS
            .iter()
            .map(|(action, _)| *action)
            .filter(|action| !actions.contains(action))
            .collect();
        assert_eq!(
            left_out,
            [
                "open",
                "open-with",
                "open-other-app",
                "open-terminal",
                "copy-path",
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
                "hide-items",
                "unhide-items",
                "show-hidden",
                "add-favourite",
                "remove-favourite",
                "new-window",
                "view-gallery",
                "get-info",
                "toggle-info",
                "file-to",
                "move-to-archive",
                "inbox-stale",
                "new-project",
                "new-code-project",
                "tidy-report",
            ]
        );
    }

    #[test]
    fn each_module_is_listed_once() {
        let names: HashSet<&str> = ALL.iter().map(|feature| feature.name).collect();
        assert_eq!(names.len(), ALL.len());
    }

    #[test]
    fn keys_name_actions_their_module_adds_or_reserves() {
        for feature in ALL {
            let actions = feature
                .accels
                .iter()
                .map(|(action, _)| action)
                .chain(feature.keys.iter().map(|(_, action)| action));
            for action in actions {
                assert!(
                    feature.actions.contains(action) || feature.reserved.contains(action),
                    "{} has keys for {action}, which it doesn't add",
                    feature.name
                );
            }
        }
    }
}
