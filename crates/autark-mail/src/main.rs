//! Mail: every account's mail in one place, over IMAP and SMTP. Accounts are signed in once, by
//! `autark-accounts`. While it runs it also serves `org.autark.Mail1` for the Island and scripts. `autark-mail daemon` serves it
//! without a window, which is how the session bus starts it when something asks and the app isn't open. `--to=` asks
//! for a message to be written (see `outside`).

#[cfg(test)]
mod add_account_test;
mod backend;
mod compose;
mod css;
mod drafts;
mod logic;
mod outside;
#[cfg(test)]
#[path = "../../autark-common/testing/pane_check.rs"]
mod pane_check;
#[cfg(test)]
mod pane_test;
mod service;
mod window;

use gtk::glib;
use gtk::prelude::*;

fn main() -> glib::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("daemon") {
        return daemon();
    }
    // Refused here, before Mail is started or the running one is asked.
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if let Err(why) = outside::asked(&arguments) {
        eprintln!("mail: {why}");
        return glib::ExitCode::FAILURE;
    }
    let app = outside::application("org.autark.Mail");
    app.connect_startup(|_| autark_common::app::install(css::SHEET));
    app.connect_startup(|_| {
        // The service lives as long as the process; a name already taken (a second copy) isn't an error.
        match async_io::block_on(
            zbus::connection::Builder::session()
                .name("org.autark.Mail1")
                .serve_at(service::PATH, service::Service)
                .build(),
        ) {
            Ok(connection) => std::mem::forget(connection),
            Err(err) => eprintln!("mail: serving org.autark.Mail1: {err}"),
        }
    });
    let code = app.run();
    // Say goodbye to the servers the window's sessions were kept open on.
    backend::sign_out_all();
    code
}

/// Serves `org.autark.Mail1` and nothing else, for as long as the session lasts.
fn daemon() -> glib::ExitCode {
    match async_io::block_on(
        zbus::connection::Builder::session()
            .name("org.autark.Mail1")
            .serve_at(service::PATH, service::Service)
            .build(),
    ) {
        Ok(connection) => {
            std::mem::forget(connection);
            loop {
                std::thread::park();
            }
        }
        Err(err) => {
            eprintln!("mail: serving org.autark.Mail1: {err}");
            glib::ExitCode::FAILURE
        }
    }
}
