//! Settings: every pane edits the same config files you can (`~/.config/autark/*.toml`, `wayfire.ini`), and
//! the tools pick the change up by watching their file; the daemons are also told over D-Bus where they offer
//! it. `autark-settings [page] [row]` opens the window, on a page by id (`display`, `sound`…) if given, at the row
//! those words name. For `person` the second word is the account's login name.

mod bluez;
mod bus;
mod config;
mod icon;
mod iwd;
mod panes;
mod privileged;
#[cfg(test)]
mod search_test;
mod ui;
mod wayfire;
mod window;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Settings")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let shell: Rc<RefCell<Option<Rc<window::Shell>>>> = Rc::default();
    app.connect_startup(|_| load_css());
    app.connect_command_line(move |app, command_line| {
        let arguments: Vec<String> = command_line
            .arguments()
            .iter()
            .skip(1)
            .filter_map(|argument| argument.to_str().map(str::to_owned))
            .collect();
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let shell = shell
            .borrow_mut()
            .get_or_insert_with(|| window::Shell::new(app))
            .clone();
        match asked(&arguments) {
            Ok(Some((id, row))) => shell.show_at(id, row),
            Ok(None) if shell.window.is_visible() => {}
            Ok(None) => shell.show(panes::PANES[0].id),
            Err(refused) => {
                eprintln!("settings: {refused}");
                return glib::ExitCode::FAILURE;
            }
        }
        shell.window.present();
        glib::ExitCode::SUCCESS
    });
    app.run()
}

/// What a command line asks for after the program's name: a page, and a row of it (the person, for `person`).
fn asked<'a>(arguments: &[&'a str]) -> Result<Option<(&'a str, Option<&'a str>)>, String> {
    let Some(&id) = arguments.first() else {
        return Ok(None);
    };
    if panes::find(id).is_none() {
        let ids: Vec<&str> = panes::PANES.iter().map(|pane| pane.id).collect();
        return Err(format!("no page {id:?}; the pages are {}", ids.join(", ")));
    }
    Ok(Some((id, arguments.get(1).copied())))
}

/// The window's own rules, the shell's, then each page's.
fn load_css() {
    autark_common::app::install(concat!(
        include_str!("settings.css"),
        include_str!("css/shell.css"),
        include_str!("css/about.css"),
        include_str!("css/accessibility.css"),
        include_str!("css/accounts.css"),
        include_str!("css/app_access.css"),
        include_str!("css/appearance.css"),
        include_str!("css/bluetooth.css"),
        include_str!("css/datetime.css"),
        include_str!("css/defaults.css"),
        include_str!("css/display.css"),
        include_str!("css/dns.css"),
        include_str!("css/dock.css"),
        include_str!("css/fans.css"),
        include_str!("css/features.css"),
        include_str!("css/graphics.css"),
        include_str!("css/hardware.css"),
        include_str!("css/island.css"),
        include_str!("css/keyboard.css"),
        include_str!("css/language.css"),
        include_str!("css/launcher.css"),
        include_str!("css/lock.css"),
        include_str!("css/mouse.css"),
        include_str!("css/network.css"),
        include_str!("css/notifications.css"),
        include_str!("css/person.css"),
        include_str!("css/power.css"),
        include_str!("css/privacy.css"),
        include_str!("css/private_address.css"),
        include_str!("css/shortcuts.css"),
        include_str!("css/sound.css"),
        include_str!("css/startup.css"),
        include_str!("css/storage.css"),
        include_str!("css/system.css"),
        include_str!("css/terminal.css"),
        include_str!("css/updates.css"),
        include_str!("css/users.css"),
        include_str!("css/vpn.css"),
        include_str!("css/wifi.css"),
        include_str!("css/wired.css"),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_names_a_page_and_a_row() {
        assert_eq!(asked(&[]), Ok(None));
        assert_eq!(asked(&["power"]), Ok(Some(("power", None))));
        assert_eq!(
            asked(&["vpn", "Add profile"]),
            Ok(Some(("vpn", Some("Add profile"))))
        );
        let refused = asked(&["printer"]).expect_err("no such page");
        assert!(
            refused.contains("printer") && refused.contains("wifi"),
            "{refused}"
        );
    }
}
