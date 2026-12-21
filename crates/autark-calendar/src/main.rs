//! Calendar: every account's events in one place, over CalDAV. Accounts are signed in once, by
//! `autark-accounts`. While it runs it also serves `org.autark.Calendar1` for the Island and scripts. With `--service` it only serves
//! that, with no window and no display, and leaves after it has been idle for a while: the session bus starts it
//! (`data/org.autark.Calendar1.service`) when the Island's Calendar page or a script calls it.

mod backend;
mod editor;
mod logic;
mod service;
mod window;

use std::sync::Arc;

use gtk::glib;
use gtk::prelude::*;
use serde::Deserialize;

/// `calendar.toml`.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// `monday` (the default), `sunday` or `saturday`.
    pub week_start: String,
}

/// `--service`: serve `org.autark.Calendar1` and nothing else, until it has been idle for `IDLE_LIMIT`.
fn serve_alone(backend: Arc<backend::Backend>) -> glib::ExitCode {
    let idle = Arc::new(service::Idle::default());
    let served = async_io::block_on(async {
        let _connection = zbus::connection::Builder::session()
            .name("org.autark.Calendar1")
            .serve_at(
                service::PATH,
                service::Service {
                    backend,
                    idle: idle.clone(),
                },
            )
            .build()
            .await?;
        // One wait at a time for what is left of the idle time; a call in the meantime makes it longer.
        while let Some(left) = idle.left(service::IDLE_LIMIT) {
            async_io::Timer::after(left).await;
        }
        zbus::Result::Ok(())
    });
    match served {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("calendar: serving org.autark.Calendar1: {err}");
            glib::ExitCode::FAILURE
        }
    }
}

fn main() -> glib::ExitCode {
    let backend = Arc::new(backend::Backend::default());
    if std::env::args().any(|arg| arg == "--service") {
        return serve_alone(backend);
    }
    let app = gtk::Application::builder()
        .application_id("org.autark.Calendar")
        .build();
    app.connect_startup(|_| autark_common::app::install(include_str!("calendar.css")));
    let served = backend.clone();
    app.connect_startup(move |_| {
        // The service lives as long as the process; a name already taken (a second copy) isn't an error.
        let service = service::Service {
            backend: served.clone(),
            idle: Arc::default(),
        };
        match async_io::block_on(
            zbus::connection::Builder::session()
                .name("org.autark.Calendar1")
                .serve_at(service::PATH, service)
                .build(),
        ) {
            Ok(connection) => std::mem::forget(connection),
            Err(err) => eprintln!("calendar: serving org.autark.Calendar1: {err}"),
        }
    });
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        window::Calendar::new(app, backend.clone()).window.present();
    });
    app.run()
}
