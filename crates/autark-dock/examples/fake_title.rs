//! A window whose title changes ten times a second, for checking that the dock's clicks work while titles change
//! (`tests/look/dock-clicks.sh`). Its app ID is `org.autark.FakeTitle`.

use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.FakeTitle")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(|app| {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Title 0")
            .default_width(400)
            .default_height(300)
            .build();
        let count = std::cell::Cell::new(0u32);
        let weak = window.downgrade();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(window) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            count.set(count.get() + 1);
            window.set_title(Some(&format!("Title {}", count.get())));
            glib::ControlFlow::Continue
        });
        window.present();
    });
    app.run()
}
