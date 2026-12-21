//! Every module that adds to a window, once each. A module gives:
//! - `install(&Rc<Window>)`: adds its actions (`win.<name>`) and connects its signals;
//! - `ACTIONS`: the actions `install` adds, and `RESERVED`: the ones it will add later;
//! - `ACCELS`: app-wide keys for its actions, and `KEYS`: keys only the views take, so a text field keeps them;
//! - `menu(&Window, &Ctx)`: its items for one section of the context menu (see `menus`).
//!
//! The order here is the order of their items within a menu section. Every action belongs to the command table
//! in the tests below; a new one goes into the table first.

use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;

use crate::menus::Ctx;
use crate::window::Window;
use crate::{
    code, edit, filing, fm1, inbox, info, listing, mount, nav, open, progress, quicklook, recents,
    search, sidebar, templates, tidy, tidy_report, views,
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
];

/// Sets every module's app-wide keys.
pub fn accels(app: &gtk::Application) {
    for (action, keys) in ALL.iter().flat_map(|feature| feature.accels) {
        app.set_accels_for_action(&format!("win.{action}"), keys);
    }
}

/// In a debug build, that each module added the actions it says it does, and none it keeps reserved.
pub fn check(win: &Window) {
    for feature in ALL {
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
