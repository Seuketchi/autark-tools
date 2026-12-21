//! Player: video and audio through GStreamer, in a window of Autark's own. `autark-player [file or address]…`
//! opens each in a window; without one, the window asks for a file.

mod media;
mod mpris;
mod scale;
mod window;

use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gio, glib};

fn main() -> glib::ExitCode {
    // Each run has its window; `HANDLES_OPEN` gives it the files from the command line.
    let app = gtk::Application::builder()
        .application_id("org.autark.Player")
        .flags(gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(|_| autark_common::app::install(include_str!("player.css")));
    app.connect_activate(|app| new_player(app).window.present());
    // Several files play one after another in one window, not all at once in several.
    app.connect_open(|app, files, _| {
        let uris: Vec<String> = files.iter().map(|file| file.uri().to_string()).collect();
        let player = new_player(app);
        player.open_all(&uris);
        player.window.present();
    });
    app.run()
}

/// A window that tells MPRIS what it plays.
fn new_player(app: &gtk::Application) -> Rc<window::Player> {
    let player = window::Player::new(app);
    let shared: Rc<dyn mpris::Deck> = player.clone();
    let deck: Weak<dyn mpris::Deck> = Rc::downgrade(&shared);
    player.observe(move |change| mpris::changed(&deck, change));
    player
}
