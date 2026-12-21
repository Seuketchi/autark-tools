//! Top bar: app menu, clock, battery, Kith, the Control Center (which holds Wi-Fi and sound), notification centre button,
//! and a Recording item while the screen is being recorded. The island (a small overlay under the bar) is in `island/`;
//! `autark-bar --island-only` runs it alone, which is how it is tried out without a second bar.

mod app_name;
mod battery;
mod clock;
mod config;
mod control;
mod frost;
mod fullscreen;
mod icons;
mod island;
mod kith;
mod logo;
mod menu;
mod mpris;
mod notifications;
mod recording;
mod shared;
mod volume;
mod wifi;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use shared::Shared;

fn main() -> glib::ExitCode {
    // The island alone, under its own application id, so that it can run next to the real bar.
    let island_only = std::env::args().any(|arg| arg == "--island-only");
    let app = gtk::Application::builder()
        .application_id(if island_only {
            "org.autark.Island"
        } else {
            "org.autark.Bar"
        })
        .build();
    app.connect_startup(|_| {
        icons::install();
        load_css();
    });
    if island_only {
        app.connect_activate(|app| {
            std::mem::forget(app.hold());
            island::start(
                app,
                recording::source(),
                kith::source(),
                fullscreen::source(),
            );
        });
        return app.run_with_args::<&str>(&[]);
    }
    app.connect_activate(start);
    app.run()
}

/// What every monitor's bar shows, each watched once however many monitors there are.
struct Sources {
    battery_percent: Shared<bool>,
    app_name: Shared<Option<String>>,
    wifi: wifi::Source,
    volume: Shared<volume::Snapshot>,
    battery: Shared<Option<battery::Level>>,
    clock: Shared<String>,
    notifications: Shared<bool>,
    kith: Shared<kith::Kith>,
    recording: Shared<bool>,
}

fn start(app: &gtk::Application) {
    // A second launch only activates the running bar.
    thread_local!(static STARTED: Cell<bool> = const { Cell::new(false) });
    if STARTED.replace(true) {
        return;
    }
    // Keep running while no monitor is connected.
    std::mem::forget(app.hold());

    let config: config::Bar = autark_common::config::load("bar");
    let sources = Rc::new(Sources {
        battery_percent: Shared::new(config.battery_percent),
        app_name: app_name::source(),
        wifi: wifi::source(),
        volume: volume::source(),
        battery: battery::source(),
        clock: clock::source(&config.clock_format),
        notifications: notifications::source(),
        kith: kith::source(),
        recording: recording::source(),
    });

    island::start(
        app,
        sources.recording.clone(),
        sources.kith.clone(),
        fullscreen::source(),
    );

    let watched = sources.clone();
    let monitors = gdk::Display::default().expect("no display").monitors();
    let bars: Rc<RefCell<Vec<(gdk::Monitor, gtk::ApplicationWindow)>>> = Rc::default();
    let sync = {
        let (app, monitors) = (app.clone(), monitors.clone());
        move || {
            let current: Vec<gdk::Monitor> = (0..monitors.n_items())
                .filter_map(|index| monitors.item(index).and_downcast())
                .collect();
            let mut bars = bars.borrow_mut();
            bars.retain(|(monitor, window)| {
                let keep = current.contains(monitor);
                if !keep {
                    window.destroy();
                }
                keep
            });
            for monitor in current {
                if !bars.iter().any(|(shown, _)| *shown == monitor) {
                    let window = bar(&app, &monitor, &sources);
                    bars.push((monitor, window));
                }
            }
        }
    };
    sync();
    monitors.connect_items_changed(move |_, _, _, _| sync());

    // Settings' changes, or a hand edit, apply at once.
    let watch = autark_common::watch::config("bar", move || {
        let config: config::Bar = autark_common::config::load("bar");
        watched.battery_percent.set(config.battery_percent);
        clock::set_format(&watched.clock, &config.clock_format);
    });
    std::mem::forget(watch);
}

fn bar(
    app: &gtk::Application,
    monitor: &gdk::Monitor,
    sources: &Sources,
) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::new(app);
    window.init_layer_shell();
    window.set_monitor(Some(monitor));
    window.set_layer(Layer::Top);
    window.set_namespace(Some("autark-bar"));
    for edge in [Edge::Top, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.auto_exclusive_zone_enable();
    // Panels take the keyboard only when clicked, for fields like the Wi-Fi password.
    window.set_keyboard_mode(KeyboardMode::OnDemand);

    let start = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    start.append(&logo::new());
    start.append(&app_name::view(&sources.app_name));

    let end = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    end.append(&recording::view(&sources.recording));
    end.append(&mpris::view(&mpris::hub()));
    end.append(&control::vpn_lock());
    end.append(&battery::view(&sources.battery, &sources.battery_percent));
    end.append(&kith::view(&sources.kith));
    end.append(&control::view(&sources.wifi, &sources.volume));
    end.append(&clock::view(&sources.clock));
    end.append(&notifications::view(&sources.notifications));

    let bar = gtk::CenterBox::new();
    bar.add_css_class("bar");
    frost::follow(&bar);
    bar.set_start_widget(Some(&start));
    bar.set_end_widget(Some(&end));
    window.set_child(Some(&bar));
    window.present();
    window
}

fn load_css() {
    autark_common::theme::install(concat!(
        include_str!("bar.css"),
        include_str!("control/control.css")
    ));
}
