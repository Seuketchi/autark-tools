//! A stand-in for a full-screen video, to see the Island get out of its way (`fake_fullscreen --private-bus`): one window,
//! full screen, a dark picture with a line of text. It refuses the live session, where it would cover the real desktop.

use gtk::prelude::*;

#[path = "fake/guard.rs"]
mod guard;

fn main() {
    guard::private_bus_only("fake_fullscreen", "the whole screen");
    let app = gtk::Application::builder()
        .application_id("org.autark.FakeFullscreen")
        .build();
    app.connect_activate(|app| {
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("Fake full screen"));
        let label = gtk::Label::new(Some("A video, full screen"));
        label.add_css_class("title-1");
        let colour = gtk::CssProvider::new();
        colour.load_from_string("window { background: #1b2a3a; } label { color: #9fb4c8; }");
        gtk::style_context_add_provider_for_display(
            &gtk::prelude::WidgetExt::display(&window),
            &colour,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        window.set_child(Some(&label));
        window.fullscreen();
        window.present();
    });
    app.run_with_args::<&str>(&[]);
}
