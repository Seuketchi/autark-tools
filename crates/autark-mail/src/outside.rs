//! Mail asked, from outside, to write to an address: `autark-mail --to=<address>[,<address>...]`. Started again while
//! it runs, it hands that to the one running. It opens the writing window and no more: nothing is sent from here.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::compose;
use crate::drafts::{self, Draft};
use crate::window::Mail;

/// How often the accounts are looked for, and how many times: two minutes in all, for a Mail only just started that is
/// still reading them, or a keyring that wants its password first.
const LOOK_AGAIN: Duration = Duration::from_millis(200);
const LOOKS: u32 = 600;

/// What the arguments, without the program's name, ask for: a To line to write to, or `None` just to open Mail. Only
/// addresses are taken, so nothing outside can set a name, a subject or a file.
pub fn asked(arguments: &[OsString]) -> Result<Option<String>, String> {
    let refused = |argument: &OsStr| {
        format!(
            "“{}” isn't taken. Usage: autark-mail [--to=<address>[,<address>...]]",
            argument.to_string_lossy()
        )
    };
    match arguments {
        [] => Ok(None),
        [argument] => to_line(argument).map(Some).ok_or_else(|| refused(argument)),
        [_, extra, ..] => Err(refused(extra)),
    }
}

/// The To line of `--to=`, if it holds addresses and nothing else.
fn to_line(argument: &OsStr) -> Option<String> {
    let list = argument.to_str()?.strip_prefix("--to=")?;
    let found = drafts::recipients(list).ok()?;
    // Bare ones: a name of the caller's choosing would stand in the writing window as the person's own.
    let bare = drafts::entries(list)
        .iter()
        .zip(&found)
        .all(|(entry, address)| *entry == address.email);
    let addresses: Vec<&str> = found.iter().map(|address| address.email.as_str()).collect();
    (bare && !addresses.is_empty()).then(|| addresses.join(", "))
}

/// The application, one to a session under the name `id`: it shows the window, and takes what a later start asks.
pub fn application(id: &str) -> gtk::Application {
    let app = gtk::Application::builder()
        .application_id(id)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let running: Rc<RefCell<Weak<Mail>>> = Rc::default();
    app.connect_activate({
        let running = running.clone();
        move |app| {
            if let Some(window) = app.active_window() {
                window.present();
                return;
            }
            let mail = Mail::new(app);
            mail.window.present();
            running.replace(Rc::downgrade(&mail));
        }
    });
    app.connect_command_line(move |app, line| {
        let arguments = line.arguments();
        // Asked again here: anything in the session can hand the running Mail a command line.
        match asked(arguments.get(1..).unwrap_or_default()) {
            Ok(to) => {
                app.activate();
                let mail = running.borrow().upgrade();
                if let (Some(to), Some(mail)) = (to, mail) {
                    write(&mail, to);
                }
                glib::ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("mail: {why}");
                glib::ExitCode::FAILURE
            }
        }
    });
    app
}

/// Opens the writing window to `to` once there is an account to write from. With none, the window's own page says so.
fn write(mail: &Rc<Mail>, to: String) {
    if open(mail, &to) {
        return;
    }
    let weak = Rc::downgrade(mail);
    let mut looks = 0;
    glib::timeout_add_local(LOOK_AGAIN, move || {
        looks += 1;
        match weak.upgrade() {
            Some(mail) if !open(&mail, &to) && looks < LOOKS => glib::ControlFlow::Continue,
            _ => glib::ControlFlow::Break,
        }
    });
}

/// Whether there was an account, and the window is open.
fn open(mail: &Rc<Mail>, to: &str) -> bool {
    if mail.accounts().is_empty() {
        return false;
    }
    let draft = Draft {
        to: to.to_owned(),
        ..Draft::default()
    };
    compose::open(mail, draft);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn given(arguments: &[&str]) -> Result<Option<String>, String> {
        let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
        asked(&arguments)
    }

    #[test]
    fn only_bare_addresses_are_taken() {
        assert_eq!(given(&[]), Ok(None));
        assert_eq!(given(&["--to=bo@x.org"]), Ok(Some("bo@x.org".into())));
        assert_eq!(
            given(&["--to=bo@x.org,cy@x.org, -d@x.org"]),
            Ok(Some("bo@x.org, cy@x.org, -d@x.org".into()))
        );
        for arguments in [
            &["bo@x.org"][..],
            &["-bo@x.org"],
            &["--to", "bo@x.org"],
            &["--to="],
            &["--to=,"],
            &["--to=nobody"],
            &["--to=bo@x.org,nobody"],
            &["--to=Your Bank <eve@x.org>"],
            &["--to=<bo@x.org>"],
            &["--to=mailto:bo@x.org"],
            &["--to=bo@x.org?subject=hi"],
            &["mailto:bo@x.org"],
            &["--attach=/etc/passwd"],
            &["--to=bo@x.org", "--to=cy@x.org"],
            &["--to=bo@x.org", "--attach=x"],
        ] {
            assert!(given(arguments).is_err(), "{arguments:?}");
        }
    }
}
