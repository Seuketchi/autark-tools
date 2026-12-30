//! Hardware: the laptop seen through, what needs attention, what is inside it and the parts behind the scenes. A
//! driver that is on the disk and not loaded can be loaded here, through the hardware helper; nothing is installed.

mod picture;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use autark_common::theme::Palette;
use autark_hw::devices::{self, Class, Device};
use autark_hw::doctor::{self, Finding, Machine, Status};
use autark_hw::kernel_log::{self, Note};
use autark_hw::{aliases, blocklist, controls};
use gtk::prelude::*;
use gtk::{gio, glib};

use super::system::DISKS;
use crate::ui::{self, live};
use picture::{Picture, Shown};

/// What a look through the machine found.
#[derive(Clone, Default)]
struct Scan {
    model: String,
    processor: String,
    findings: Vec<Finding>,
    /// The "not supported" complaints of drivers that run none of the listed devices.
    loose: Vec<Note>,
    /// The paths of the devices that are charging fast.
    fast: Vec<String>,
}

impl Scan {
    fn problems(&self) -> usize {
        sorted(&self.findings).0.len() + self.loose.len()
    }
}

/// Looks through the machine. It reads a lot, so off the main thread.
fn scan() -> Scan {
    let sys = Path::new("/sys");
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let devices = devices::read();
    let loaded = doctor::loaded_modules();
    let notes = kernel_log::read();
    let findings = doctor::diagnose(&Machine {
        devices: &devices,
        aliases: &aliases::load(kernel.trim()),
        loaded: &loaded,
        notes: &notes,
        firmware_root: Path::new("/lib/firmware"),
    });
    let findings = doctor::without_blocked(findings, &blocklist::system());
    let loose = doctor::loose_notes(&findings, &notes, &loaded)
        .into_iter()
        .cloned()
        .collect();
    let known = controls::detect(sys);
    let fast = findings
        .iter()
        .filter(|finding| controls::fast_charging(sys, &finding.device.path))
        .map(|finding| finding.device.path.clone())
        .collect();
    Scan {
        model: format!("{} {}", known.vendor, known.product)
            .replace("Micro-Star International Co., Ltd.", "MSI")
            .trim()
            .to_owned(),
        processor: processor(&std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default()),
        findings,
        loose,
        fast,
    }
}

async fn scanned() -> Option<Scan> {
    #[cfg(test)]
    if let Some(fake) = FAKE.with_borrow(Clone::clone) {
        return Some(fake);
    }
    gio::spawn_blocking(scan).await.ok()
}

/// How many devices there are, and how many things need attention, for System's door.
pub(super) async fn count() -> Option<(usize, usize)> {
    let found = scanned().await?;
    (!found.findings.is_empty()).then(|| (found.findings.len(), found.problems()))
}

/// What a device is called: the maker's short name and the name the hardware gives itself, the one in brackets when
/// there is one.
fn short_name(device: &Device) -> String {
    let maker = maker(&device.vendor);
    let called = bracketed(&device.model).unwrap_or(&device.model);
    if maker.is_empty() || called.is_empty() {
        device.title()
    } else if called.starts_with(&maker) {
        called.to_owned()
    } else {
        format!("{maker} {called}")
    }
}

/// The maker without the words for what kind of company it is, or the short name it gives in brackets.
fn maker(vendor: &str) -> String {
    const KINDS: &[&str] = &[
        "Corporation",
        "Corp",
        "Co",
        "Inc",
        "Ltd",
        "Electronics",
        "Semiconductor",
        "Technology",
    ];
    if let Some(short) = bracketed(vendor) {
        return short.split('/').next().unwrap_or(short).to_owned();
    }
    vendor
        .split_whitespace()
        .take_while(|word| !KINDS.contains(&word.trim_end_matches(['.', ','])))
        .collect::<Vec<_>>()
        .join(" ")
}

fn bracketed(text: &str) -> Option<&str> {
    text.strip_suffix(']')?
        .rsplit_once('[')
        .map(|(_, inside)| inside)
}

/// The processor's family from `/proc/cpuinfo`: "Core i5", "Ryzen 7". Empty for one not known.
fn processor(cpuinfo: &str) -> String {
    let name = cpuinfo
        .lines()
        .find_map(|line| line.strip_prefix("model name"))
        .unwrap_or_default();
    let words: Vec<&str> = name.split_whitespace().collect();
    if let Some(found) = words.iter().find_map(|word| {
        word.split_once('-')
            .filter(|(family, _)| matches!(*family, "i3" | "i5" | "i7" | "i9"))
    }) {
        return format!("Core {}", found.0);
    }
    words
        .windows(2)
        .find(|pair| pair[0] == "Ryzen")
        .map_or_else(String::new, |pair| format!("Ryzen {}", pair[1]))
}

/// What needs attention, what else is inside the laptop, and the parts behind the scenes (bridges, hubs and the rest).
fn sorted(findings: &[Finding]) -> (Vec<&Finding>, Vec<&Finding>, Vec<&Finding>) {
    let (attention, fine): (Vec<_>, Vec<_>) =
        findings.iter().partition(|finding| finding.is_problem());
    let (behind, inside) = fine
        .into_iter()
        .partition(|finding| !finding.device.class.needs_driver());
    (attention, inside, behind)
}

/// Why a thing needs attention, in a sentence or two.
fn why(finding: &Finding) -> String {
    if !finding.missing_firmware.is_empty() {
        return format!(
            "Its driver wants firmware that isn't installed: {}.",
            finding.missing_firmware.join(", ")
        );
    }
    match &finding.status {
        Status::NoDriver => "This kernel has no driver for it.",
        Status::Loadable(_) => "It has a driver that is not loaded.",
        Status::Declined(_) => {
            "Its driver loaded and didn't take it, so this model isn't supported yet."
        }
        _ => "Its driver says it doesn't support this model yet.",
    }
    .to_owned()
}

/// How a thing stands, in a word, and the colour of its dot.
fn stands(finding: &Finding) -> (&'static str, fn(&Palette) -> &str) {
    let warning: fn(&Palette) -> &str = |palette| &palette.warning;
    if !finding.missing_firmware.is_empty() {
        return ("Needs firmware", warning);
    }
    match finding.status {
        Status::NoDriver => ("No driver", warning),
        Status::Loadable(_) => ("Driver not loaded", warning),
        Status::Declined(_) => ("Not supported", warning),
        Status::Blocked(_) => ("Switched off", |palette| &palette.text3),
        _ if !finding.unsupported.is_empty() => ("Not supported", warning),
        Status::Working => ("Working", |palette| &palette.good),
        Status::Quiet => ("Needs no driver", |palette| &palette.text3),
    }
}

/// A kind's tile: its colour and sign.
fn kind(class: Class) -> (fn(&Palette) -> &str, &'static str) {
    const CHIP: &str =
        "M7 7h10v10H7zM10 10h4v4h-4zM9 3v4M15 3v4M9 17v4M15 17v4M3 9h4M3 15h4M17 9h4M17 15h4";
    match class {
        Class::Graphics => (
            |palette| &palette.sys_indigo,
            "M3 7h18v10H3zM3 4v16M12 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0M7 10h2",
        ),
        Class::Wireless => (
            |palette| &palette.sys_blue,
            "M5 12.5a11 11 0 0 1 14 0M8.5 16a6 6 0 0 1 7 0M2 9a16 16 0 0 1 20 0M12 20h.01",
        ),
        Class::Bluetooth => (|palette| &palette.sys_blue, "M7 7l10 10-5 5V2l5 5L7 17"),
        Class::Network => (
            |palette| &palette.sys_blue,
            "M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0M3 12h18M12 3a14 14 0 0 1 0 18a14 14 0 0 1 0-18",
        ),
        Class::Storage => (|palette| &palette.sys_gray, DISKS),
        Class::Audio => (
            |palette| &palette.sys_pink,
            "M11 5L6 9H3v6h3l5 4zM15.5 8.5a5 5 0 0 1 0 7",
        ),
        Class::Camera => (
            |palette| &palette.sys_red,
            "M3 8h4l2-3h6l2 3h4v11H3zM8.5 13a3.5 3.5 0 1 0 7 0a3.5 3.5 0 1 0-7 0",
        ),
        Class::Input => (
            |palette| &palette.sys_gray,
            "M3 7h18v10H3zM7 11h.01M11 11h.01M15 11h.01M8 14h8",
        ),
        Class::UsbController => (
            |palette| &palette.sys_gray,
            "M10 13a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-1 1M14 11a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l1-1",
        ),
        Class::Bridge | Class::Other => (|palette| &palette.sys_teal, CHIP),
    }
}

/// Loads `module` through the hardware helper, which polkit lets act for the person at the keyboard. It may ask for
/// a password and wait for it, so the answer comes back later.
fn load(module: &str, done: impl FnOnce(Result<(), String>) + 'static) {
    #[cfg(test)]
    if let Some(load) = LOAD.with_borrow(Clone::clone) {
        return done(load(module));
    }
    autark_hw::apply::helper("LoadModule", (module,).to_variant(), done);
}

#[cfg(test)]
type Load = Rc<dyn Fn(&str) -> Result<(), String>>;

#[cfg(test)]
thread_local! {
    static FAKE: RefCell<Option<Scan>> = const { RefCell::new(None) };
    static LOAD: RefCell<Option<Load>> = const { RefCell::new(None) };
}

#[cfg(test)]
fn fake_load(load: impl Fn(&str) -> Result<(), String> + 'static) {
    LOAD.with_borrow_mut(|fake| *fake = Some(Rc::new(load)));
}

/// What the page fills after each look.
struct View {
    picture: Picture,
    failed: gtk::Box,
    listed: gtk::Box,
    found: RefCell<Scan>,
    /// The driver that last failed to load, to try again.
    tried: RefCell<String>,
    looking: Cell<bool>,
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Hardware", None));
    let picture = Picture::new();
    column.append(&picture.frame);

    let failed = gtk::Box::new(gtk::Orientation::Vertical, 0);
    failed.set_widget_name("hardware:failed");
    failed.set_visible(false);
    column.append(&failed);

    let listed = gtk::Box::new(gtk::Orientation::Vertical, 24);
    column.append(&listed);
    let view = Rc::new(View {
        picture,
        failed,
        listed,
        found: RefCell::default(),
        tried: RefCell::default(),
        looking: Cell::new(false),
    });
    view.picture.rescan.connect_clicked({
        let view = view.clone();
        move |_| look(&view)
    });
    // Looked through each time the page is shown: things are plugged in and out.
    page.connect_map(move |_| look(&view));
    page.upcast()
}

fn look(view: &Rc<View>) {
    if view.looking.replace(true) {
        return;
    }
    view.picture.scanning();
    view.listed.set_sensitive(false);
    let view = view.clone();
    glib::spawn_future_local(async move {
        let found = scanned().await;
        view.looking.set(false);
        view.listed.set_sensitive(true);
        if let Some(found) = found {
            *view.found.borrow_mut() = found;
        }
        show(&view);
    });
}

fn load_driver(view: &Rc<View>, module: &str) {
    view.failed.set_visible(false);
    view.tried.replace(module.to_owned());
    view.picture.summary("Loading a driver…");
    view.listed.set_sensitive(false);
    let view = view.clone();
    load(module, move |result| {
        view.listed.set_sensitive(true);
        match result {
            Ok(()) => look(&view),
            Err(error) => {
                show(&view);
                say_failed(&view, &error);
            }
        }
    });
}

/// The notice that a driver didn't load, with a way to try again.
fn say_failed(view: &Rc<View>, error: &str) {
    let again = ui::button("Try again", {
        let view = Rc::downgrade(view);
        move |_| {
            if let Some(view) = view.upgrade() {
                let module = view.tried.borrow().clone();
                load_driver(&view, &module);
            }
        }
    });
    again.set_widget_name("hardware:again");
    ui::clear(&view.failed);
    view.failed.append(&ui::notice(
        "The driver wasn't loaded",
        Some(error),
        Some(&again),
    ));
    view.failed.set_visible(true);
}

/// The picture and the lists, from what was last found.
fn show(view: &Rc<View>) {
    let found = view.found.borrow().clone();
    let (attention, inside, behind) = sorted(&found.findings);
    view.picture
        .show(Shown::of(&found.processor, &found.findings), &found.model);
    view.picture.count(found.findings.len());
    view.picture.summary(&match found.problems() {
        0 => "Everything that needs a driver has one.".to_owned(),
        1 => "1 thing needs attention.".to_owned(),
        count => format!("{count} things need attention."),
    });
    ui::clear(&view.listed);

    if !attention.is_empty() || !found.loose.is_empty() {
        let group = ui::group();
        for finding in attention {
            let end = match &finding.status {
                Status::Loadable(modules) => {
                    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                    for module in modules {
                        let words = if modules.len() == 1 {
                            "Load driver".to_owned()
                        } else {
                            format!("Load {module}")
                        };
                        let button = ui::button(&words, {
                            let (view, module) = (Rc::downgrade(view), module.clone());
                            move |_| {
                                if let Some(view) = view.upgrade() {
                                    load_driver(&view, &module);
                                }
                            }
                        });
                        button.set_widget_name(&format!("hardware:load:{}", finding.device.id));
                        ui::name(
                            &button,
                            &format!("{words} for {}", short_name(&finding.device)),
                        );
                        buttons.append(&button);
                    }
                    buttons.upcast()
                }
                _ => status(finding),
            };
            group.append(&device_row(finding, &why(finding), &end));
        }
        for note in &found.loose {
            let (colour, glyph) = kind(Class::Other);
            group.append(&ui::item(
                &ui::tile(32, colour, glyph),
                &format!("Laptop controller ({})", note.driver),
                Some("The kernel's driver for this laptop doesn't support this model yet. It normally runs the fans, the keyboard light and the battery limit."),
                None,
            ));
        }
        view.listed
            .append(&ui::section("Needs attention", None, &group));
    }

    let group = ui::group();
    for finding in inside {
        let runs = if finding.device.drivers.is_empty() {
            finding.device.class.label().to_owned()
        } else {
            format!(
                "{} · runs with {}",
                finding.device.class.label(),
                finding.device.drivers.join(", ")
            )
        };
        let fast = fast_said(&found.fast, finding);
        group.append(&device_row(
            finding,
            &format!("{runs}{fast}"),
            &status(finding),
        ));
    }
    if group.first_child().is_some() {
        view.listed
            .append(&ui::section("In this laptop", None, &group));
    }

    let group = ui::group();
    for parts in behind.chunk_by(|a, b| a.device.class == b.device.class) {
        folded(&group, parts, &found.fast);
    }
    if group.first_child().is_some() {
        view.listed
            .append(&ui::section("Behind the scenes", None, &group));
    }
}

/// A dot and a word for how a thing stands.
fn status(finding: &Finding) -> gtk::Widget {
    let (word, colour) = stands(finding);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let dot = gtk::DrawingArea::builder()
        .content_width(8)
        .content_height(8)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    dot.set_draw_func(move |_, cr, _, _| {
        live::disc(
            cr,
            4.0,
            4.0,
            4.0,
            colour(&autark_common::theme::look().palette),
        );
    });
    autark_common::theme::redraw_on_change(&dot);
    line.append(&dot);
    let label = gtk::Label::new(Some(word));
    label.add_css_class("value");
    line.append(&label);
    line.upcast()
}

/// A device's row: its tile, name and what is said of it, then `end`. Pressing the row shows its ID and where it is.
fn device_row(finding: &Finding, said: &str, end: &gtk::Widget) -> gtk::Box {
    let device = &finding.device;
    let (colour, glyph) = kind(device.class);
    let name = short_name(device);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_hexpand(true);
    words.set_valign(gtk::Align::Center);
    let say = |text: &str, class: &str| {
        let label = gtk::Label::new(Some(text));
        label.add_css_class(class);
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        words.append(&label);
        label
    };
    say(&name, "row-label");
    say(said, "note");
    let id = say(&format!("ID {} · at {}", device.id, device.address), "note");
    id.set_visible(false);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    line.append(&ui::tile(32, colour, glyph));
    line.append(&words);
    let open = gtk::Button::new();
    open.add_css_class("hardware-open");
    open.set_child(Some(&line));
    open.set_hexpand(true);
    ui::name(&open, &name);
    open.connect_clicked(move |_| id.set_visible(!id.is_visible()));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    row.add_css_class("row");
    row.add_css_class("item");
    row.set_widget_name(&format!("hardware:device:{}", device.id));
    row.append(&open);
    end.set_valign(gtk::Align::Center);
    row.append(end);
    row
}

/// What a device's row adds when it is among the `fast` ones.
fn fast_said(fast: &[String], finding: &Finding) -> &'static str {
    if fast.contains(&finding.device.path) {
        " · Fast charging"
    } else {
        ""
    }
}

/// One kind of the parts behind the scenes: a row that opens to theirs.
fn folded(group: &gtk::Box, parts: &[&Finding], fast: &[String]) {
    let class = parts[0].device.class;
    let (colour, glyph) = kind(class);
    let quiet = parts
        .iter()
        .filter(|finding| finding.status == Status::Quiet)
        .count();
    let note = match quiet {
        0 => None,
        1 => Some("1 part needs no driver".to_owned()),
        count => Some(format!("{count} parts need no driver")),
    };
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for finding in parts {
        let runs = if finding.device.drivers.is_empty() {
            "Needs no driver".to_owned()
        } else {
            format!("Runs with {}", finding.device.drivers.join(", "))
        };
        let runs = format!("{runs}{}", fast_said(fast, finding));
        rows.append(&device_row(finding, &runs, &status(finding)));
    }
    rows.set_visible(false);
    let tile = ui::tile(32, colour, glyph);
    let shown = rows.clone();
    let door = ui::door(
        &tile,
        class.label(),
        Some(&parts.len().to_string()),
        move |_| shown.set_visible(!shown.is_visible()),
    );
    door.set_widget_name(&format!("hardware:behind:{}", class.label()));
    // The note goes under the door's words, after its tile.
    let words = door
        .child()
        .and_then(|line| line.first_child())
        .and_then(|tile| tile.next_sibling())
        .and_downcast::<gtk::Box>();
    if let (Some(note), Some(words)) = (note, words) {
        words.append(&ui::note(&note));
        ui::describe(&door, &note);
    }
    group.append(&door);
    group.append(&rows);
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use autark_hw::devices::{Bus, Class, Device};
    use autark_hw::doctor::Status;

    use super::super::system::find;
    use super::*;
    use crate::ui::tests::settle;

    fn finding(id: &str, class: Class, model: &str, status: Status) -> Finding {
        Finding {
            device: Device {
                path: format!("/devices/{id}"),
                bus: Bus::Pci,
                address: "0000:00:02.0".to_owned(),
                id: id.to_owned(),
                vendor: "Intel Corporation".to_owned(),
                model: model.to_owned(),
                class,
                drivers: match status {
                    Status::Working => vec!["i915".to_owned()],
                    _ => Vec::new(),
                },
                modaliases: Vec::new(),
            },
            status,
            missing_firmware: Vec::new(),
            unsupported: Vec::new(),
        }
    }

    #[test]
    fn a_name_is_the_makers_and_what_the_hardware_calls_itself() {
        let named = |model: &str| {
            short_name(&finding("8086:a7a8", Class::Graphics, model, Status::Working).device)
        };
        assert_eq!(named("Raptor Lake-P [UHD Graphics]"), "Intel UHD Graphics");
        assert_eq!(named("Wireless thing"), "Intel Wireless thing");
        // Makers as the hardware database writes them.
        let made = |vendor: &str, model: &str| {
            let mut device = finding("1002:15bf", Class::Graphics, model, Status::Working).device;
            device.vendor = vendor.to_owned();
            short_name(&device)
        };
        assert_eq!(
            made("Samsung Electronics Co Ltd", "PM9C1a SSD"),
            "Samsung PM9C1a SSD"
        );
        assert_eq!(
            made(
                "Advanced Micro Devices, Inc. [AMD/ATI]",
                "Phoenix1 [Radeon 780M]"
            ),
            "AMD Radeon 780M"
        );
        assert_eq!(
            made("Realtek Semiconductor Co., Ltd.", "Gigabit Ethernet"),
            "Realtek Gigabit Ethernet"
        );
        assert_eq!(
            made("Texas Instruments", "Card reader"),
            "Texas Instruments Card reader"
        );
    }

    #[test]
    fn the_processor_is_called_by_its_family() {
        assert_eq!(
            processor("model name\t: 13th Gen Intel(R) Core(TM) i5-13420H\n"),
            "Core i5"
        );
        assert_eq!(
            processor("model name\t: AMD Ryzen 7 7840HS w/ Radeon 780M\n"),
            "Ryzen 7"
        );
        assert_eq!(processor("model name\t: Something else\n"), "");
    }

    #[test]
    fn what_needs_attention_comes_apart_from_what_is_inside_and_behind() {
        let findings = [
            finding("1", Class::Graphics, "a", Status::Working),
            finding("2", Class::Audio, "b", Status::Loadable(vec!["snd".into()])),
            finding("3", Class::Bridge, "c", Status::Quiet),
            finding("4", Class::Other, "d", Status::Working),
        ];
        let (attention, inside, behind) = sorted(&findings);
        let ids = |list: &[&Finding]| {
            list.iter()
                .map(|finding| finding.device.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&attention), ["2"]);
        assert_eq!(ids(&inside), ["1"]);
        assert_eq!(ids(&behind), ["3", "4"]);
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_device_that_charges_fast_says_so() {
        gtk::init().expect("a display");
        let phone = finding("05ac:12a8", Class::Other, "iPhone", Status::Working);
        FAKE.with_borrow_mut(|fake| {
            *fake = Some(Scan {
                fast: vec![phone.device.path.clone()],
                findings: vec![phone],
                ..Scan::default()
            });
        });
        let page = build();
        let window = gtk::Window::new();
        window.set_child(Some(&page));
        window.present();
        settle(300);
        fn words(widget: &gtk::Widget) -> String {
            let mut said = widget
                .downcast_ref::<gtk::Label>()
                .map(|label| label.label().to_string())
                .unwrap_or_default();
            let mut next = widget.first_child();
            while let Some(child) = next {
                said.push_str(&words(&child));
                next = child.next_sibling();
            }
            said
        }
        let row = find(&page, "hardware:device:05ac:12a8").expect("its row");
        assert!(words(&row).contains("· Fast charging"), "{}", words(&row));
        window.close();
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_driver_that_will_not_load_says_so_and_can_be_tried_again() {
        gtk::init().expect("a display");
        FAKE.with_borrow_mut(|fake| {
            *fake = Some(Scan {
                model: "MSI Made-up 15".to_owned(),
                processor: "Core i5".to_owned(),
                findings: vec![
                    finding(
                        "8086:a7a8",
                        Class::Graphics,
                        "Made-up Graphics",
                        Status::Working,
                    ),
                    finding(
                        "8086:51ca",
                        Class::Audio,
                        "Made-up sound",
                        Status::Loadable(vec!["snd_made_up".into()]),
                    ),
                ],
                ..Scan::default()
            });
        });
        let tried = Rc::new(Cell::new(0));
        fake_load({
            let tried = tried.clone();
            move |module| {
                tried.set(tried.get() + 1);
                assert_eq!(module, "snd_made_up");
                Err("no such module".to_owned())
            }
        });
        let page = build();
        let window = gtk::Window::new();
        window.set_child(Some(&page));
        window.present();
        settle(300);
        let label = |name: &str| {
            find(&page, name)
                .and_downcast::<gtk::Label>()
                .unwrap_or_else(|| panic!("no {name}"))
                .label()
                .to_string()
        };
        assert_eq!(label("hardware:count"), "2 devices");
        assert_eq!(label("hardware:summary"), "1 thing needs attention.");
        assert!(find(&page, "hardware:device:8086:a7a8").is_some());
        let load = find(&page, "hardware:load:8086:51ca")
            .and_downcast::<gtk::Button>()
            .expect("a way to load it");
        assert_eq!(load.label().as_deref(), Some("Load driver"));
        load.emit_clicked();
        settle(100);
        let failed = find(&page, "hardware:failed").expect("the notice");
        assert!(failed.is_visible());
        let again = find(&page, "hardware:again")
            .and_downcast::<gtk::Button>()
            .expect("a way to try again");
        again.emit_clicked();
        settle(100);
        assert_eq!(tried.get(), 2);
        window.close();
    }
}
