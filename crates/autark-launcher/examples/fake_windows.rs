//! A few plain windows with titles of their own (`fake_windows --private-bus`), for the launcher's Windows results to list in a
//! shot. They draw nothing but their name, and they run only inside the look harness's private desktop, as a window opened
//! in the live session would be one the person has to close.

use gtk::prelude::*;

fn main() -> gtk::glib::ExitCode {
    // Only the harness's private session: its address is not the user's own bus (`$XDG_RUNTIME_DIR/bus`).
    let private = std::env::args().any(|arg| arg == "--private-bus")
        && std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok_and(|address| {
            std::env::var("XDG_RUNTIME_DIR")
                .map_or(true, |runtime| !address.contains(&format!("{runtime}/bus")))
        });
    if !private {
        eprintln!(
            "fake_windows: refusing to open windows outside a private session (pass --private-bus inside the look harness)"
        );
        std::process::exit(2);
    }
    let app = gtk::Application::builder()
        .application_id("org.autark.FakeWindows")
        .build();
    app.connect_activate(|app| {
        // The last is a 300-letter title, which once stretched the launcher across the screen.
        let long = format!("Quarterly {} - Browser", "long title ".repeat(28));
        for title in [
            "Quarterly report - Notes",
            "Inbox - Mail",
            "Design review - Calendar",
            long.as_str(),
        ] {
            let window = gtk::ApplicationWindow::builder()
                .application(app)
                .title(title)
                .default_width(360)
                .default_height(200)
                .build();
            let label = gtk::Label::builder()
                .label(title)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            window.set_child(Some(&label));
            window.present();
        }
    });
    app.run_with_args::<&str>(&[])
}
