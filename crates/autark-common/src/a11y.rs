//! Words for a screen reader, said aloud as something happens.

use gtk::glib::translate::{ToGlibPtr, from_glib_full};
use gtk::prelude::*;

/// Has a screen reader say `words`, as coming from `widget`: the only way to, as GTK 4.22 crashes when asked where it
/// found no accessibility bus, the widget then having a stand-in with nothing to announce with. So GTK is only asked
/// for a widget that speaks to the bus. That is settled when the widget is made, by the one look GTK takes for the bus
/// in a process: a bus that comes later changes nothing, and one that goes takes the words with it and no more.
pub fn announce(
    widget: &impl IsA<gtk::Accessible>,
    words: &str,
    priority: gtk::AccessibleAnnouncementPriority,
) {
    // Not the bindings' `at_context`, which takes it that there is one: with accessibility switched off there is none.
    // SAFETY: a widget is an accessible, and what comes back is ours to drop, or null.
    let context: Option<gtk::ATContext> = unsafe {
        from_glib_full(gtk::ffi::gtk_accessible_get_at_context(
            widget.as_ref().to_glib_none().0,
        ))
    };
    if context.is_some_and(|context| context.type_().name() == "GtkAtSpiContext") {
        widget.announce(words, priority);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::process::{Child, Command};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gtk::{gio, glib};

    use super::*;

    const SAID: gtk::AccessibleAnnouncementPriority = gtk::AccessibleAnnouncementPriority::Medium;

    fn spin() {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_millis(400);
        while Instant::now() < end {
            context.iteration(false);
        }
    }

    /// A window on screen, whose own context GTK has made ready. GTK starts here: once in a process.
    fn window() -> gtk::Window {
        gtk::init().expect("a display");
        present()
    }

    fn present() -> gtk::Window {
        let window = gtk::Window::new();
        window.present();
        spin();
        window
    }

    /// Where the accessibility bus is, if there is one.
    fn bus_address() -> Option<String> {
        let session = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .expect("a session bus");
        let asked = session.call_sync(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            "org.a11y.Bus",
            "GetAddress",
            None,
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        );
        asked.ok()?.child_value(0).get::<String>()
    }

    /// An accessibility bus of the test's own, which goes when this is dropped.
    struct Bus(Child);

    impl Bus {
        fn start() -> Self {
            // Never beside a desktop's own.
            assert!(
                glib::home_dir().starts_with("/tmp"),
                "run this in tests/look/files.sh"
            );
            assert_eq!(
                bus_address(),
                None,
                "there is a bus already: run this in tests/look/files.sh"
            );
            let launcher = Command::new("/usr/libexec/at-spi-bus-launcher")
                .arg("--launch-immediately")
                .spawn()
                .expect("at-spi-bus-launcher");
            let bus = Self(launcher);
            let end = Instant::now() + Duration::from_secs(5);
            while bus_address().is_none() {
                assert!(Instant::now() < end, "the bus never answered");
                spin();
            }
            bus
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            // Asked to go, not killed: it takes its bus with it.
            let pid = rustix::process::Pid::from_child(&self.0);
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            let _ = self.0.wait();
        }
    }

    #[test]
    #[ignore = "needs a display and no accessibility bus (TEST_PACKAGE=autark-common tests/look/files.sh)"]
    fn nothing_is_said_where_there_was_no_accessibility_bus_even_once_one_comes() {
        let window = window();
        assert_eq!(bus_address(), None, "run this in tests/look/files.sh");
        // GTK would crash here: that the test goes on is what it checks.
        announce(&window, "no bus", SAID);
        let _bus = Bus::start();
        announce(&window, "a bus came", SAID);
        // GTK found no bus when it started, and does not look again.
        announce(&present(), "made after the bus came", SAID);
    }

    #[test]
    #[ignore = "needs a display (TEST_PACKAGE=autark-common tests/look/files.sh)"]
    fn nothing_is_said_with_accessibility_switched_off() {
        // SAFETY: this test has its process to itself, and GTK has not started to read the environment.
        unsafe { std::env::set_var("GTK_A11Y", "none") };
        announce(&window(), "switched off", SAID);
    }

    #[test]
    #[ignore = "needs a display and no accessibility bus of its own (TEST_PACKAGE=autark-common tests/look/files.sh)"]
    fn words_are_said_on_the_accessibility_bus_and_its_going_is_no_crash() {
        let bus = Bus::start();
        let address = bus_address().unwrap();
        let window = window();
        let ear = gio::DBusConnection::for_address_sync(
            &address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap();
        let heard = Rc::new(RefCell::new(Vec::new()));
        let told = heard.clone();
        let _listening = ear.subscribe_to_signal(
            None,
            Some("org.a11y.atspi.Event.Object"),
            Some("Announcement"),
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let words = signal
                    .parameters
                    .child_value(3)
                    .as_variant()
                    .and_then(|said| said.get::<String>());
                told.borrow_mut().extend(words);
            },
        );
        spin();
        announce(&window, "Copying: done", SAID);
        spin();
        assert_eq!(*heard.borrow(), ["Copying: done"]);
        drop(bus);
        spin();
        announce(&window, "the bus has gone", SAID);
        spin();
    }
}
