//! "Performance and fans": the kernel's power profile and the controller's own modes, where either is offered, with
//! the processor's temperature and the fans beside the heading.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use autark_hw::apply;
use autark_hw::controls::{self, Controls, Mode};
use gtk::glib;
use gtk::prelude::*;

use crate::ui;

/// The rows, in the order the page has them, whatever order the kernel's records give them.
const MODES: [&str; 3] = ["Performance mode", "Fan mode", "Cooler boost"];

type Report = Rc<dyn Fn(Result<(), String>)>;

/// Puts a control at what the machine says now, unless a change made here is still being written.
type Show = Box<dyn Fn(&str)>;

/// The section, or none on a laptop with neither a power profile nor controller modes.
pub(super) fn section(
    sys: &Path,
    report: impl Fn(Result<(), String>) + 'static,
) -> Option<gtk::Box> {
    let found = controls::detect(sys);
    // The kernel's own power profile, where it has one, is picked like the controller's modes.
    let profile = found.profile.as_ref().map(|profile| Mode {
        label: "Power profile",
        note: "How hard the machine works against how hot and loud it gets.",
        current: profile.current.clone(),
        choices: profile.choices.clone(),
        path: profile.path.clone(),
        writable: profile.writable,
    });
    if found.modes.is_empty() && profile.is_none() {
        return None;
    }
    let report: Report = Rc::new(report);
    let group = ui::group();
    let modes = MODES
        .iter()
        .filter_map(|label| found.modes.iter().find(|mode| mode.label == *label));
    let mut shown = Vec::new();
    for mode in profile.iter().chain(modes) {
        let (control, show) = if mode.choices == ["off", "on"] {
            let (switch, show) = boost(mode, report.clone());
            (switch.upcast::<gtk::Widget>(), show)
        } else {
            let (pill, show) = choices(mode, report.clone());
            (pill.upcast(), show)
        };
        group.append(&ui::row(mode.label, Some(mode.note), &control));
        shown.push((mode.label, show));
    }
    let aside = gtk::Label::new(Some(&readings(&found)));
    let section = ui::section("Performance and fans", Some(&aside), &group);
    follow(sys.to_owned(), aside.downgrade(), shown);
    Some(section)
}

/// Reads the machine again while the page is on screen: the temperature and the fans, and what each control is at,
/// which an automation or a key on the laptop changes too.
fn follow(sys: PathBuf, aside: glib::WeakRef<gtk::Label>, shown: Vec<(&'static str, Show)>) {
    glib::timeout_add_local(Duration::from_secs(2), move || {
        let Some(aside) = aside.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if aside.is_mapped() {
            let found = controls::detect(&sys);
            aside.set_label(&readings(&found));
            for (label, show) in &shown {
                let current = match *label {
                    "Power profile" => found.profile.as_ref().map(|profile| &profile.current),
                    label => found
                        .modes
                        .iter()
                        .find(|mode| mode.label == label)
                        .map(|mode| &mode.current),
                };
                if let Some(current) = current {
                    show(current);
                }
            }
        }
        glib::ControlFlow::Continue
    });
}

/// "Processor 62 °C · Fan 1 3555 rpm"
fn readings(controls: &Controls) -> String {
    controls
        .temperatures
        .iter()
        .filter(|reading| reading.label == "Processor")
        .chain(&controls.fans)
        .map(|reading| format!("{} {}", reading.label, reading.value))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// What a kernel's word for a choice is called: capitalised, with spaces, and `auto` as the word it stands for.
fn plain(word: &str) -> String {
    if word == "auto" {
        return "Automatic".to_owned();
    }
    let spaced = word.replace(['-', '_'], " ");
    let mut letters = spaced.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

fn said(label: &str, error: &str) -> String {
    format!("Couldn’t change {}: {error}", label.to_lowercase())
}

/// A switch for a mode that is only on or off; a refused write puts it back.
fn boost(mode: &Mode, report: Report) -> (gtk::Switch, Show) {
    let slot = ui::Slot::<gtk::Switch>::default();
    let writing = Rc::new(Cell::new(0));
    let (path, label) = (mode.path.clone(), mode.label);
    let switch = ui::switch(mode.current == "on", {
        let (slot, writing) = (slot.clone(), writing.clone());
        move |on| {
            let (slot, report, writing) = (slot.clone(), report.clone(), writing.clone());
            writing.set(writing.get() + 1);
            apply::apply_setting(&path, if on { "on" } else { "off" }, move |result| {
                writing.set(writing.get() - 1);
                match result {
                    Ok(()) => report(Ok(())),
                    Err(error) => {
                        report(Err(said(label, &error)));
                        // Once this flip is over.
                        glib::idle_add_local_once(move || {
                            slot.put_back(|switch| switch.set_active(!on))
                        });
                    }
                }
            });
        }
    });
    slot.set(&switch);
    let show = Box::new(move |current: &str| {
        if writing.get() == 0 {
            slot.put_back(|switch| switch.set_active(current == "on"));
        }
    });
    (switch, show)
}

/// One button for each of a mode's choices; a refused write presses the old one again.
fn choices(mode: &Mode, report: Report) -> (gtk::Box, Show) {
    let words: Vec<(String, String)> = mode
        .choices
        .iter()
        .map(|word| (word.clone(), plain(word)))
        .collect();
    let options: Vec<(&str, &str)> = words
        .iter()
        .map(|(word, label)| (word.as_str(), label.as_str()))
        .collect();
    let slot = ui::Slot::<gtk::Box>::default();
    let held = Rc::new(RefCell::new(mode.current.clone()));
    let writing = Rc::new(Cell::new(0));
    let (path, label, known) = (mode.path.clone(), mode.label, mode.choices.clone());
    let pill = ui::segmented(&options, &mode.current, {
        let (slot, held, writing, known) =
            (slot.clone(), held.clone(), writing.clone(), known.clone());
        move |word| {
            if ui::putting_back() {
                return;
            }
            let (slot, report, held, writing) =
                (slot.clone(), report.clone(), held.clone(), writing.clone());
            let (word, known) = (word.to_owned(), known.clone());
            writing.set(writing.get() + 1);
            apply::apply_setting(&path, &word.clone(), move |result| {
                writing.set(writing.get() - 1);
                match result {
                    Ok(()) => {
                        held.replace(word);
                        report(Ok(()));
                    }
                    Err(error) => {
                        report(Err(said(label, &error)));
                        let back = known.iter().position(|known| *known == *held.borrow());
                        glib::idle_add_local_once(move || {
                            slot.put_back(|pill| press(pill, back))
                        });
                    }
                }
            });
        }
    });
    slot.set(&pill);
    let show = Box::new(move |current: &str| {
        if writing.get() == 0 && *held.borrow() != current {
            held.replace(current.to_owned());
            let index = known.iter().position(|known| known == current);
            slot.put_back(|pill| press(pill, index));
        }
    });
    (pill, show)
}

/// Presses the button at `index`, or lets all of them up.
fn press(pill: &gtk::Box, index: Option<usize>) {
    let mut next = pill.first_child();
    let mut at = 0;
    while let Some(button) = next {
        next = button.next_sibling();
        if let Ok(button) = button.downcast::<gtk::ToggleButton>() {
            if index == Some(at) {
                button.set_active(true);
            } else if index.is_none() {
                button.set_active(false);
            }
        }
        at += 1;
    }
}

#[cfg(test)]
mod tests {
    use autark_hw::controls::Reading;

    use super::*;

    fn button(root: &gtk::Widget, label: &str) -> Option<gtk::ToggleButton> {
        root.clone()
            .downcast::<gtk::ToggleButton>()
            .ok()
            .filter(|button| button.label().is_some_and(|said| said == label))
            .or_else(|| {
                std::iter::successors(root.first_child(), |child| child.next_sibling())
                    .find_map(|child| button(&child, label))
            })
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_kernels_power_profile_is_offered_and_written() {
        gtk::init().expect("a display");
        let sys = tempfile::tempdir().expect("a folder");
        let acpi = sys.path().join("firmware/acpi");
        std::fs::create_dir_all(&acpi).expect("made");
        let profile = acpi.join("platform_profile");
        std::fs::write(&profile, "balanced\n").expect("written");
        std::fs::write(
            acpi.join("platform_profile_choices"),
            "low-power balanced performance\n",
        )
        .expect("written");
        // A laptop whose controller has no modes still has this one.
        let section = section(sys.path(), |result| result.expect("written"))
            .expect("a section")
            .upcast::<gtk::Widget>();
        let row = crate::window::find_row(&section, "Power profile").expect("its row");
        button(&row, "Performance")
            .expect("a choice")
            .set_active(true);
        assert_eq!(
            std::fs::read_to_string(&profile).expect("read"),
            "performance"
        );
    }

    /// A made-up controller with Cooler Boost off and the performance mode at comfort.
    fn controller(sys: &Path) -> PathBuf {
        let ec = sys.join("devices/platform/msi-ec");
        std::fs::create_dir_all(&ec).expect("made");
        for (file, text) in [
            ("cooler_boost", "off\n"),
            ("shift_mode", "comfort\n"),
            ("available_shift_modes", "eco comfort turbo\n"),
        ] {
            std::fs::write(ec.join(file), text).expect("written");
        }
        ec
    }

    /// The section in a window of its own, so that it is on screen.
    fn shown(section: gtk::Box) -> (gtk::Window, gtk::Widget) {
        let window = gtk::Window::new();
        window.set_child(Some(&section));
        window.present();
        crate::ui::tests::settle(100);
        (window, section.upcast())
    }

    fn boost_switch(section: &gtk::Widget) -> gtk::Switch {
        crate::window::find_row(section, "Cooler boost")
            .and_then(|row| row.last_child())
            .and_downcast()
            .expect("its switch")
    }

    #[test]
    #[ignore = "needs a display"]
    fn what_the_machine_changes_by_itself_is_shown_and_not_written_back() {
        gtk::init().expect("a display");
        let sys = tempfile::tempdir().expect("a folder");
        let ec = controller(sys.path());
        let written = Rc::new(RefCell::new(0));
        let count = written.clone();
        let (_window, section) = shown(
            section(sys.path(), move |_| *count.borrow_mut() += 1).expect("a section"),
        );
        let boost = boost_switch(&section);
        assert!(!boost.is_active());
        // The automation turns the fans on, and something else picks a mode.
        std::fs::write(ec.join("cooler_boost"), "on\n").expect("written");
        std::fs::write(ec.join("shift_mode"), "turbo\n").expect("written");
        crate::ui::tests::settle(2500);
        assert!(boost.is_active() && boost.state());
        let mode = crate::window::find_row(&section, "Performance mode").expect("its row");
        assert!(button(&mode, "Turbo").expect("a choice").is_active());
        assert_eq!(*written.borrow(), 0);
    }

    /// The hardware helper, slow to answer, as it is while a password is asked for.
    struct SlowHelper;

    #[zbus::interface(name = "org.autark.Hardware1")]
    impl SlowHelper {
        fn write_setting(&self, _path: &str, _value: &str) {
            std::thread::sleep(Duration::from_secs(4));
        }
    }

    fn slow_helper() -> zbus::Connection {
        let address = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap_or_default();
        assert!(address.starts_with("unix:path=/tmp/"), "not a private bus");
        zbus::block_on(async {
            let connection = zbus::connection::Builder::system().build().await?;
            connection
                .object_server()
                .at("/org/autark/Hardware1", SlowHelper)
                .await?;
            connection.request_name("org.autark.Hardware1").await?;
            zbus::Result::Ok(connection)
        })
        .expect("served")
    }

    #[test]
    #[ignore = "needs a display and a private bus"]
    fn a_switch_still_being_written_is_left_as_it_was_flipped() {
        use std::os::unix::fs::PermissionsExt;

        gtk::init().expect("a display");
        let _helper = slow_helper();
        let sys = tempfile::tempdir().expect("a folder");
        let ec = controller(sys.path());
        // Not this user's to write, so it goes through the helper.
        std::fs::set_permissions(ec.join("cooler_boost"), std::fs::Permissions::from_mode(0o400))
            .expect("locked");
        let (_window, section) = shown(section(sys.path(), |_| ()).expect("a section"));
        let boost = boost_switch(&section);
        boost.set_active(true);
        crate::ui::tests::settle(2500);
        assert!(boost.is_active(), "not put back under the person's hand");
    }

    #[test]
    fn the_readings_stand_beside_the_heading_processor_first() {
        let reading = |label: &str, value: &str| Reading {
            label: label.into(),
            value: value.into(),
        };
        let controls = Controls {
            temperatures: vec![reading("SSD", "40 °C"), reading("Processor", "62 °C")],
            fans: vec![reading("Fan 1", "3555 rpm"), reading("Fan 2", "3100 rpm")],
            ..Controls::default()
        };
        assert_eq!(
            readings(&controls),
            "Processor 62 °C · Fan 1 3555 rpm · Fan 2 3100 rpm"
        );
        assert_eq!(readings(&Controls::default()), "");
    }

    #[test]
    fn the_controllers_words_read_as_words() {
        assert_eq!(plain("auto"), "Automatic");
        assert_eq!(plain("silent"), "Silent");
        assert_eq!(plain("super-turbo"), "Super turbo");
    }
}
