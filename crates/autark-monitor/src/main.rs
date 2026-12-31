//! Activity, the task manager: apps and processes with CPU, memory, disk, network and energy
//! impact, read from `autark-stats`, and force quit. `autark-monitor --force-quit` opens just
//! the force-quit dialog, and `--quit-apps` the Quit apps list; the compositor binds Ctrl+Alt+Esc to the first.
//! `--tab NAME` opens on a page, and `--cause` on the app the Processor page's first line names.

mod actions;
mod chart;
mod details;
mod force_quit;
#[cfg(test)]
#[path = "../../autark-common/testing/pane_check.rs"]
mod pane_check;
mod ports;
mod ports_page;
mod quit_apps;
mod sidebar;
mod stats;
mod table;
mod wayfire;
mod window;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

/// The window's own styles: the frame, then each part's.
const CSS: &str = concat!(
    include_str!("monitor.css"),
    include_str!("sidebar.css"),
    include_str!("chart.css"),
    include_str!("table.css"),
    include_str!("dialogs.css"),
    include_str!("details.css"),
);

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Activity")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_startup(|_| load_css());
    let monitor: RefCell<Option<Rc<window::Monitor>>> = RefCell::default();
    app.connect_command_line(move |app, command_line| {
        let monitor = monitor
            .borrow_mut()
            .get_or_insert_with(|| window::Monitor::new(app))
            .clone();
        if command_line
            .arguments()
            .iter()
            .any(|arg| arg.to_str() == Some("--force-quit"))
        {
            // The list fills from the first reading, a moment after start.
            let (monitor, hold) = (monitor.clone(), app.hold());
            glib::timeout_add_local_once(
                std::time::Duration::from_millis(if monitor.has_snapshot() { 0 } else { 1200 }),
                move || {
                    monitor.show_force_quit();
                    drop(hold);
                },
            );
        } else if command_line
            .arguments()
            .iter()
            .any(|arg| arg.to_str() == Some("--quit-apps"))
        {
            let (monitor, hold) = (monitor.clone(), app.hold());
            glib::timeout_add_local_once(
                std::time::Duration::from_millis(if monitor.has_snapshot() { 0 } else { 1200 }),
                move || {
                    monitor.show_quit_apps();
                    drop(hold);
                },
            );
        } else {
            let arguments = command_line.arguments();
            if let Some(name) = arguments
                .iter()
                .position(|arg| arg.to_str() == Some("--tab"))
                .and_then(|at| arguments.get(at + 1))
                .and_then(|name| name.to_str())
            {
                monitor.select_tab(name);
            }
            monitor.show_window();
            // Over `--tab`: the alert's button opens on what the alert is about.
            if arguments.iter().any(|arg| arg.to_str() == Some("--cause")) {
                monitor.open_cause();
            }
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}

fn load_css() {
    autark_common::app::install(CSS);
}
