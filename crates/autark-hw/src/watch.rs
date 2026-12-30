//! `autark-hw watch`: stays running, and when hardware that needs attention appears (a USB device nothing drives, a card
//! whose driver exists but isn't loaded, firmware a driver can't find) it says so in a notification. It looks again once
//! things have settled, so one plugged-in device isn't announced for each of its interfaces.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use autark_common::launch::{launch, named_program};
use autark_hw::doctor::{self, Finding, Machine, Status};
use autark_hw::{aliases, devices, hotplug, kbd_light, kernel_log};
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

/// How long after the last event the machine is looked at again.
const SETTLE: Duration = Duration::from_millis(2500);

fn findings() -> Vec<Finding> {
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|text| text.trim().to_owned())
        .unwrap_or_default();
    let devices = devices::read();
    let aliases = aliases::load(&kernel);
    let loaded = doctor::loaded_modules();
    let notes = kernel_log::read();
    let findings = doctor::diagnose(&Machine {
        devices: &devices,
        aliases: &aliases,
        loaded: &loaded,
        notes: &notes,
        firmware_root: Path::new("/lib/firmware"),
    });
    doctor::without_blocked(findings, &autark_hw::blocklist::system())
}

fn what(finding: &Finding) -> &'static str {
    if !finding.missing_firmware.is_empty() {
        "needs firmware its driver can't find"
    } else {
        match finding.status {
            Status::NoDriver => "has no driver in this kernel",
            Status::Loadable(_) => "has a driver that isn't loaded",
            Status::Declined(_) => "isn't supported by its driver",
            _ => "needs attention",
        }
    }
}

/// The ids of the notices sent, so that only a click on one of them is answered.
type Ours = Rc<RefCell<HashSet<u32>>>;

/// Runs `open` when one of `ours` is clicked, for as long as the results are held. A closed notice stops being one:
/// another notification server may give its number again.
fn on_click(
    bus: &gio::DBusConnection,
    ours: Ours,
    open: impl Fn() + 'static,
) -> [gio::SignalSubscription; 2] {
    let subscribe = |signal: &str, heard: Box<dyn Fn(&glib::Variant)>| {
        bus.subscribe_to_signal(
            Some("org.freedesktop.Notifications"),
            Some("org.freedesktop.Notifications"),
            Some(signal),
            Some("/org/freedesktop/Notifications"),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| heard(signal.parameters),
        )
    };
    let shown = ours.clone();
    [
        subscribe(
            "ActionInvoked",
            Box::new(move |said| {
                let clicked = said.get::<(u32, String)>();
                if clicked.is_some_and(|(id, key)| key == "default" && shown.borrow().contains(&id))
                {
                    open();
                }
            }),
        ),
        subscribe(
            "NotificationClosed",
            Box::new(move |said| {
                if let Some((id, _)) = said.get::<(u32, u32)>() {
                    ours.borrow_mut().remove(&id);
                }
            }),
        ),
    ]
}

/// Starts Settings on Hardware, in a scope of its own. On a thread of its own: it talks to systemd, and the watch
/// only looks at its bus between waits.
fn open_settings() {
    std::thread::spawn(|| {
        let request = named_program(["autark-settings", "hardware"]);
        if let Err(error) = async_io::block_on(launch(&request)) {
            eprintln!("hardware: starting {}: {error}", request.app);
        }
    });
}

/// Sends a notice that opens Settings on Hardware when clicked, and returns its id.
fn notify(bus: &gio::DBusConnection, summary: &str, body: &str) -> Option<u32> {
    let hints = HashMap::<&str, glib::Variant>::from([("category", "device".to_variant())]);
    let args = (
        "Hardware",
        0u32,
        "autark-hw",
        summary,
        body,
        vec!["default", "Open"],
        hints,
        -1i32,
    )
        .to_variant();
    bus.call_sync(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    )
    .ok()?
    .get::<(u32,)>()
    .map(|(id,)| id)
}

/// Sets the keyboard light as it was last chosen, at login. The controller is said to keep it by itself; if it
/// doesn't, this is what brings it back.
fn restore_keyboard_light() {
    let Some(file) = kbd_light::config_path() else {
        return;
    };
    let (sys, dev) = (Path::new("/sys"), Path::new("/dev"));
    if let Err(error) = kbd_light::restore(&file, sys, dev, kbd_light::Hidraw::open) {
        eprintln!("hardware: keyboard light: {error}");
    }
}

pub fn run() -> ExitCode {
    restore_keyboard_light();
    let mut monitor = match Command::new("udevadm")
        .args([
            "monitor",
            "--udev",
            "--property",
            "--subsystem-match=usb",
            "--subsystem-match=pci",
            "--subsystem-match=thunderbolt",
            "--subsystem-match=bluetooth",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(monitor) => monitor,
        Err(error) => {
            eprintln!("hardware: can't start udevadm: {error}");
            return ExitCode::FAILURE;
        }
    };
    let Some(output) = monitor.stdout.take() else {
        return ExitCode::FAILURE;
    };
    // Lines arrive on their own thread, as events; this one waits for them, and for quiet after the last.
    let (lines, events) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
    let ours = Ours::default();
    let _clicks = bus
        .as_ref()
        .map(|bus| on_click(bus, ours.clone(), open_settings));
    let mut known: HashSet<String> = hotplug::problem_keys(&findings());
    println!("watching: {} problems known now", known.len());
    let mut chunk = String::new();
    let mut changed_at: Option<Instant> = None;
    loop {
        match events.recv_timeout(Duration::from_millis(500)) {
            Ok(line) => {
                chunk.push_str(&line);
                chunk.push('\n');
                if line.is_empty() {
                    if hotplug::parse_events(&chunk)
                        .iter()
                        .any(hotplug::worth_a_look)
                    {
                        changed_at = Some(Instant::now());
                    }
                    chunk.clear();
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return ExitCode::FAILURE,
        }
        // A click on a notice arrives here, between the looks at udev.
        while glib::MainContext::default().iteration(false) {}
        if changed_at.is_some_and(|at| at.elapsed() >= SETTLE) {
            changed_at = None;
            let now = findings();
            for finding in hotplug::newly_wrong(&known, &now) {
                let sent = bus.as_ref().and_then(|bus| {
                    notify(
                        bus,
                        &finding.device.title(),
                        &format!(
                            "This {what}. Click to see what can be done.",
                            what = what(finding)
                        ),
                    )
                });
                ours.borrow_mut().extend(sent);
            }
            known = hotplug::problem_keys(&now);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::process::Child;

    use super::*;

    /// A bus of the test's own, stopped when this drops.
    struct Bus(Child, String);

    impl Bus {
        fn start() -> Option<Self> {
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()
                .ok()?;
            let mut address = String::new();
            BufReader::new(child.stdout.take()?)
                .read_line(&mut address)
                .ok()?;
            Some(Self(child, address.trim().to_owned()))
        }

        fn connect(&self) -> gio::DBusConnection {
            gio::DBusConnection::for_address_sync(
                &self.1,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
                gio::Cancellable::NONE,
            )
            .expect("connected")
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A call to the bus itself, answered once everything sent before it has been taken in.
    fn ask(on: &gio::DBusConnection, method: &str, arguments: Option<&glib::Variant>) {
        on.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            method,
            arguments,
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        )
        .expect("answered");
    }

    #[test]
    fn a_click_on_one_of_our_notices_is_answered_and_no_other() {
        let Some(bus) = Bus::start() else {
            eprintln!("skipped: no dbus-daemon to run a private bus");
            return;
        };
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let (server, watcher) = (bus.connect(), bus.connect());
                let name = ("org.freedesktop.Notifications", 0u32).to_variant();
                ask(&server, "RequestName", Some(&name));
                let ours = Ours::default();
                ours.borrow_mut().insert(7);
                let opened = Rc::new(Cell::new(0));
                let count = opened.clone();
                let _clicks = on_click(&watcher, ours, move || count.set(count.get() + 1));
                ask(&watcher, "GetId", None);
                let emit = |signal: &str, arguments: glib::Variant| {
                    server
                        .emit_signal(
                            None,
                            "/org/freedesktop/Notifications",
                            "org.freedesktop.Notifications",
                            signal,
                            Some(&arguments),
                        )
                        .expect("sent");
                };
                for (id, key) in [(8u32, "default"), (7, "reply"), (7, "default")] {
                    emit("ActionInvoked", (id, key).to_variant());
                }
                // A closed notice's number can be given to another program's.
                emit("NotificationClosed", (7u32, 2u32).to_variant());
                emit("ActionInvoked", (7u32, "default").to_variant());
                server.flush_sync(gio::Cancellable::NONE).expect("flushed");
                let end = Instant::now() + Duration::from_secs(2);
                while Instant::now() < end {
                    context.iteration(false);
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(opened.get(), 1);
            })
            .expect("the context");
    }
}
