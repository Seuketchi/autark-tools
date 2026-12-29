//! "Performance and fans": the controller's own modes, where its driver offers them, with the processor's
//! temperature and the fans beside the heading.

use std::cell::RefCell;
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

/// The section, or none on a laptop whose controller offers no modes.
pub(super) fn section(
    sys: &Path,
    report: impl Fn(Result<(), String>) + 'static,
) -> Option<gtk::Box> {
    let found = controls::detect(sys);
    if found.modes.is_empty() {
        return None;
    }
    let report: Report = Rc::new(report);
    let group = ui::group();
    for label in MODES {
        if let Some(mode) = found.modes.iter().find(|mode| mode.label == label) {
            let control = if mode.choices == ["off", "on"] {
                boost(mode, report.clone()).upcast::<gtk::Widget>()
            } else {
                choices(mode, report.clone()).upcast()
            };
            group.append(&ui::row(mode.label, Some(mode.note), &control));
        }
    }
    let aside = gtk::Label::new(Some(&readings(&found)));
    let section = ui::section("Performance and fans", Some(&aside), &group);
    follow(sys.to_owned(), aside.downgrade());
    Some(section)
}

/// Reads the temperature and the fans again while the page is on screen.
fn follow(sys: PathBuf, aside: glib::WeakRef<gtk::Label>) {
    glib::timeout_add_local(Duration::from_secs(2), move || {
        let Some(aside) = aside.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if aside.is_mapped() {
            aside.set_label(&readings(&controls::detect(&sys)));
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
fn boost(mode: &Mode, report: Report) -> gtk::Switch {
    let slot = ui::Slot::<gtk::Switch>::default();
    let (path, label) = (mode.path.clone(), mode.label);
    let switch = ui::switch(mode.current == "on", {
        let slot = slot.clone();
        move |on| {
            let (slot, report) = (slot.clone(), report.clone());
            apply::apply_setting(&path, if on { "on" } else { "off" }, move |result| {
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
    switch
}

/// One button for each of a mode's choices; a refused write presses the old one again.
fn choices(mode: &Mode, report: Report) -> gtk::Box {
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
    let (path, label, known) = (mode.path.clone(), mode.label, mode.choices.clone());
    let pill = ui::segmented(&options, &mode.current, {
        let slot = slot.clone();
        move |word| {
            if ui::putting_back() {
                return;
            }
            let (slot, report, held) = (slot.clone(), report.clone(), held.clone());
            let (word, known) = (word.to_owned(), known.clone());
            apply::apply_setting(&path, &word.clone(), move |result| match result {
                Ok(()) => {
                    held.replace(word);
                    report(Ok(()));
                }
                Err(error) => {
                    report(Err(said(label, &error)));
                    let back = known.iter().position(|known| *known == *held.borrow());
                    glib::idle_add_local_once(move || slot.put_back(|pill| press(pill, back)));
                }
            });
        }
    });
    slot.set(&pill);
    pill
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
