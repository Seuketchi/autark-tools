//! Changing a setting: directly where this user may, and through the root helper where not.

use std::path::Path;

use gtk::glib::variant::ToVariant;
use gtk::{gio, glib};

use crate::controls;

/// Calls the root helper (see `autark-hw-helper`), which polkit lets act for the person at the keyboard. When it isn't
/// installed that's said plainly, as that's the likeliest reason it fails.
///
/// The call runs in the background and `done` gets its result on the window's thread: polkit may ask for a password
/// and wait up to two minutes for it, and the window keeps drawing meanwhile. With no system bus to call, `done` may run
/// before this returns.
pub fn helper(
    method: &str,
    arguments: glib::Variant,
    done: impl FnOnce(Result<(), String>) + 'static,
) {
    let bus = match gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(error) => return done(Err(error.message().to_owned())),
    };
    // A password may be asked for, so there's time to type it.
    bus.call(
        Some("org.autark.Hardware1"),
        "/org/autark/Hardware1",
        "org.autark.Hardware1",
        method,
        Some(&arguments),
        None,
        gio::DBusCallFlags::NONE,
        120_000,
        gio::Cancellable::NONE,
        move |result| {
            done(
                result
                    .map(drop)
                    .map_err(|error| helper_error(error.message())),
            )
        },
    );
}

/// What a failed helper call says to the person.
fn helper_error(message: &str) -> String {
    if message.contains("ServiceUnknown") || message.contains("not provided by any .service") {
        "The hardware helper isn’t installed. It needs root once: see hardware/README.md."
            .to_owned()
    } else {
        message
            .rsplit_once(": ")
            .map_or(message.to_owned(), |(_, rest)| rest.to_owned())
    }
}

/// Sets a sysfs setting: directly if this user may, and through the helper (in the background) if not.
pub fn apply_setting(path: &Path, value: &str, done: impl FnOnce(Result<(), String>) + 'static) {
    apply_through(helper, path, value, done);
}

/// `apply_setting` with the way to the helper given, so that it can be stood in for.
fn apply_through<D: FnOnce(Result<(), String>) + 'static>(
    ask: impl FnOnce(&str, glib::Variant, D),
    path: &Path,
    value: &str,
    done: D,
) {
    match controls::write_value(path, value) {
        Ok(()) => done(Ok(())),
        Err(_) => ask(
            "WriteSetting",
            (path.to_string_lossy().as_ref(), value).to_variant(),
            done,
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn a_missing_helper_is_said_plainly_and_other_failures_in_their_own_words() {
        for message in [
            "GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: The name is not activatable",
            "The name org.autark.Hardware1 was not provided by any .service files",
        ] {
            assert!(helper_error(message).contains("isn’t installed"), "{message}");
        }
        assert_eq!(
            helper_error("GDBus.Error:org.freedesktop.DBus.Error.AccessDenied: Not authorized"),
            "Not authorized"
        );
        assert_eq!(helper_error("Timeout was reached"), "Timeout was reached");
    }

    // The helper in these tests is a stand-in: the real one is on the system bus.
    #[test]
    fn a_setting_this_user_may_write_is_written_directly_and_any_other_goes_to_the_helper() {
        let dir = std::env::temp_dir().join(format!("autark-hw-apply-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let said = Rc::new(RefCell::new(Vec::new()));
        let record = || {
            let said = said.clone();
            move |result| said.borrow_mut().push(result)
        };

        let file = dir.join("platform_profile");
        std::fs::write(&file, "").unwrap();
        let ask = |_: &str, _: glib::Variant, _| panic!("asked the helper for a writable file");
        apply_through(ask, &file, "balanced", record());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "balanced");

        // A file that can't be opened for writing, and one the helper refuses.
        let absent = dir.join("absent");
        let mut asked = None;
        apply_through(
            |method: &str, arguments: glib::Variant, done| {
                asked = Some((method.to_owned(), arguments.get::<(String, String)>()));
                done(Err("Not authorized".to_owned()));
            },
            &absent,
            "80",
            record(),
        );
        assert_eq!(
            asked,
            Some((
                "WriteSetting".to_owned(),
                Some((absent.to_string_lossy().into_owned(), "80".to_owned()))
            ))
        );
        assert!(!absent.exists());
        assert_eq!(*said.borrow(), [Ok(()), Err("Not authorized".to_owned())]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
