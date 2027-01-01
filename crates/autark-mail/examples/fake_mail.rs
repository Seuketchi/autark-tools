//! The mail window for the look harness, with no mail server: this builds the app's own window and compose window
//! (it includes their source files) over a stand-in `backend` that hands back the two accounts of the design's
//! boards with their folders and invented messages, in the situation `MAIL_STATE` names (see `testing/stub.rs`), and
//! keeps a send or a delete to itself. Mail's real server code
//! talks IMAP and SMTP over TLS against the public roots, so a stand-in server can't be reached by it; this is the
//! window with nothing but the network taken out. It never touches the session bus or the accounts service.
//! `tests/look/mail-fixture.sh` shoots it as the Mail app.

#![allow(dead_code)] // The real window and logic files carry more than the stand-in backend uses.

use gtk::glib;
use gtk::prelude::*;

/// What `src/backend.rs` gives the window and compose, from a table instead of a server.
#[path = "../testing/stub.rs"]
mod backend;
#[path = "../src/compose.rs"]
mod compose;
#[path = "../src/css.rs"]
mod css;
#[path = "../src/drafts.rs"]
mod drafts;
#[path = "../src/logic.rs"]
mod logic;
#[path = "../src/window/mod.rs"]
mod window;

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.MailFixture")
        .build();
    app.connect_startup(|_| autark_common::app::install(css::SHEET));
    app.connect_activate(|app| {
        let mail = window::Mail::new(app);
        mail.window.present();
        // `AUTARK_MAIL_FIXTURE_MEASURE=<ms>` prints the narrowest the window can be made once that long has passed
        // (a list and a message have loaded by then), for the "fits half of a 1920 px screen" check.
        if let Some(wait) = std::env::var("AUTARK_MAIL_FIXTURE_MEASURE")
            .ok()
            .and_then(|ms| ms.parse::<u64>().ok())
        {
            let window = mail.window.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(wait), move || {
                let (narrowest, ..) = window.measure(gtk::Orientation::Horizontal, -1);
                println!("narrowest window: {narrowest} px");
            });
        }
    });
    app.run()
}
