//! The Hardware window: what needs attention first, then the laptop's controls and gauges, then every device.

use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use autark_common::slider::Slider;
use autark_hw::controls::{self, Controls};
use autark_hw::doctor::{self, Finding, Machine, Status};
use autark_hw::kbd_light::{self, Device, Direction, Effect, Hidraw, Rgb, Setting};
use autark_hw::{aliases, devices, kernel_log};
use gtk::prelude::*;
use gtk::{gio, glib, pango};

/// Everything the scan finds, read off the main thread.
struct Snapshot {
    kernel: String,
    findings: Vec<Finding>,
    loose: Vec<kernel_log::Note>,
    lighting: Vec<String>,
}

fn kernel() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|text| text.trim().to_owned())
        .unwrap_or_default()
}

fn snapshot() -> Snapshot {
    let kernel = kernel();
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
    let findings = doctor::without_blocked(findings, &autark_hw::blocklist::system());
    let loose = doctor::loose_notes(&findings, &notes, &doctor::loaded_modules())
        .into_iter()
        .cloned()
        .collect();
    let lighting = doctor::lighting_devices(&findings)
        .into_iter()
        .map(|device| device.title())
        .collect();
    Snapshot {
        kernel,
        findings,
        loose,
        lighting,
    }
}

/// Sets a backlight or LED through logind, which lets the person at the keyboard do it without root.
fn set_level(subsystem: &str, name: &str, value: u32) {
    let result = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).and_then(|bus| {
        bus.call_sync(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session",
            "SetBrightness",
            Some(&(subsystem, name, value).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        )
    });
    if let Err(error) = result {
        eprintln!("hardware: setting {name}: {error}");
    }
}

/// Calls the root helper (see `autark-hw-helper`), which polkit lets act for the person at the keyboard. When it isn't
/// installed that's said plainly, as that's the likeliest reason it fails.
///
/// The call runs in the background and `done` gets its result on the window's thread: polkit may ask for a password
/// and wait up to two minutes for it, and the window keeps drawing meanwhile.
fn helper(method: &str, arguments: glib::Variant, done: impl FnOnce(Result<(), String>) + 'static) {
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
fn apply_setting(
    path: &std::path::Path,
    value: &str,
    done: impl FnOnce(Result<(), String>) + 'static,
) {
    match controls::write_value(path, value) {
        Ok(()) => done(Ok(())),
        Err(_) => helper(
            "WriteSetting",
            (path.to_string_lossy().as_ref(), value).to_variant(),
            done,
        ),
    }
}

fn card() -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("card");
    card.add_css_class("app-group");
    card
}

fn heading(text: &str) -> gtk::Label {
    let label = autark_common::app::section(&text.to_uppercase());
    label.add_css_class("heading");
    label
}

/// What a kernel's word for a choice (`auto`, `low-power`, `turbo`) is called on a button: capitalised, with
/// spaces, and `auto` as the word it stands for.
fn plain_choice(word: &str) -> String {
    if word == "auto" {
        return "Automatic".to_owned();
    }
    let spaced = word.replace(['-', '_'], " ");
    let mut letters = spaced.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// What a radio is called and what it does, in place of the kernel's `hci0` and `phy0`. `same_kind` is how many
/// radios of its kind there are and `nth` which this is (from 1), so two Wi-Fi adapters can be told apart.
fn radio_words(kind: &str, same_kind: usize, nth: usize) -> (String, &'static str) {
    let (name, detail) = match kind {
        "wlan" => ("Wi-Fi", "Joins wireless networks."),
        "bluetooth" => ("Bluetooth", "Connects headphones, mice and keyboards."),
        "wwan" => ("Mobile data", "Connects through the mobile network."),
        "gps" => ("GPS", "Finds where the laptop is."),
        "nfc" => ("NFC", "Talks to cards and phones held close."),
        "uwb" => ("Ultra-wideband", "Finds nearby devices precisely."),
        _ => ("Wireless", "A radio that can be switched off."),
    };
    if same_kind > 1 {
        (format!("{name} {nth}"), detail)
    } else {
        (name.to_owned(), detail)
    }
}

/// A row of choices, one picked at a time, as a segmented control; `pick` is told which one is chosen (by the
/// kernel's word for it, not the button's) when the user changes it, not when it is first set.
fn choices(labels: &[String], current: &str, pick: impl Fn(&str) + Clone + 'static) -> gtk::Box {
    let shown: Vec<String> = labels.iter().map(|word| plain_choice(word)).collect();
    let names: Vec<&str> = shown.iter().map(String::as_str).collect();
    let row = autark_common::app::segmented(&names);
    // Linen spaces its choices apart, as loose buttons.
    row.set_spacing(4);
    let mut next = row.first_child();
    for label in labels {
        let Some(button) = next.and_then(|widget| widget.downcast::<gtk::ToggleButton>().ok())
        else {
            break;
        };
        button.add_css_class("choice");
        button.set_active(label == current);
        let (label, pick) = (label.clone(), pick.clone());
        button.connect_toggled(move |button| {
            if button.is_active() {
                pick(&label);
            }
        });
        next = button.next_sibling();
    }
    row
}

/// A row: a title and what to know about it on the left, a control or a value on the right.
fn line(title: &str, detail: &str, trailing: Option<&gtk::Widget>) -> gtk::Box {
    let name = gtk::Label::builder().label(title).xalign(0.0).build();
    name.add_css_class("name");
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text.append(&name);
    if !detail.is_empty() {
        let note = gtk::Label::builder()
            .label(detail)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build();
        note.add_css_class("detail");
        text.append(&note);
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    row.add_css_class("line");
    row.append(&text);
    if let Some(widget) = trailing {
        widget.set_valign(gtk::Align::Center);
        row.append(widget);
    }
    row
}

fn chip(text: &str, style: &str) -> gtk::Label {
    let chip = gtk::Label::new(Some(text));
    chip.add_css_class("chip");
    chip.add_css_class(style);
    chip.set_valign(gtk::Align::Center);
    chip
}

fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

struct Hardware {
    window: gtk::ApplicationWindow,
    title: gtk::Label,
    subtitle: gtk::Label,
    rescan: gtk::Button,
    attention: gtk::Box,
    laptop: gtk::Box,
    /// The keyboard light's heading and card, shown where its controller is.
    keyboard: gtk::Box,
    /// What happened to the last thing changed, when it didn't work.
    message: gtk::Label,
    live: gtk::Box,
    radios: gtk::Box,
    list: gtk::Box,
    /// What the controls last said, and what the lighting hint says, for the live updates.
    controls: RefCell<Controls>,
}

fn status_chip(finding: &Finding) -> gtk::Label {
    if !finding.missing_firmware.is_empty() {
        return chip("Needs firmware", "warn");
    }
    match &finding.status {
        Status::NoDriver => chip("No driver", "bad"),
        Status::Loadable(_) => chip("Driver not loaded", "warn"),
        Status::Declined(_) => chip("Not supported", "warn"),
        Status::Blocked(_) => chip("Switched off", "quiet"),
        _ if !finding.unsupported.is_empty() => chip("Not supported", "warn"),
        Status::Working => chip("Working", "ok"),
        Status::Quiet => chip("Not needed", "quiet"),
    }
}

impl Hardware {
    fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Hardware")
            .default_width(760)
            .default_height(780)
            .build();
        window.add_css_class("hw");
        autark_common::app::adopt(&window);
        window.add_css_class("app-pane");
        let rescan = gtk::Button::with_label("Rescan");
        rescan.add_css_class("plain");
        let top = autark_common::app::Header::new("Hardware")
            .subtitle("Scanning…")
            .class("top")
            .end(&rescan)
            .install(&window);
        // Linen's own rules name the title and subtitle by these.
        top.title.add_css_class("page-title");
        top.subtitle.add_css_class("page-sub");
        let (title, subtitle) = (top.title, top.subtitle);

        let (attention, laptop, live, radios, list) = (
            gtk::Box::new(gtk::Orientation::Vertical, 10),
            card(),
            card(),
            card(),
            gtk::Box::new(gtk::Orientation::Vertical, 0),
        );
        let message = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .visible(false)
            .build();
        message.add_css_class("message");
        let keyboard = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
        page.add_css_class("page");
        page.append(&attention);
        page.append(&heading("Laptop"));
        page.append(&laptop);
        page.append(&keyboard);
        page.append(&message);
        page.append(&live);
        page.append(&radios);
        page.append(&heading("Devices"));
        page.append(&list);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&page)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.add_css_class("app-content");
        content.add_css_class("app-sheet");
        content.set_overflow(gtk::Overflow::Hidden);
        content.append(&scroller);
        window.set_child(Some(&content));

        let me = Rc::new(Self {
            window,
            title,
            subtitle,
            rescan,
            attention,
            laptop,
            keyboard,
            message,
            live,
            radios,
            list,
            controls: RefCell::default(),
        });
        me.rescan.connect_clicked({
            let me = Rc::downgrade(&me);
            move |_| {
                if let Some(me) = me.upgrade() {
                    me.scan();
                }
            }
        });
        // Gauges move: fans, temperatures and the battery are looked at again every few seconds.
        glib::timeout_add_local(Duration::from_secs(3), {
            let me = Rc::downgrade(&me);
            move || match me.upgrade() {
                Some(me) => {
                    me.refresh_live();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
        let keep = me.clone();
        me.window.connect_close_request(move |_| {
            let _ = &keep;
            glib::Propagation::Proceed
        });
        me.scan();
        me
    }

    /// Shows what went wrong with the last thing changed.
    fn say(&self, text: &str) {
        self.message.set_text(text);
        self.message.set_visible(true);
    }

    /// Looks at the whole machine off the main thread, and shows it.
    fn scan(self: &Rc<Self>) {
        self.rescan.set_sensitive(false);
        self.subtitle.set_text("Scanning…");
        let me = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(shot) = gio::spawn_blocking(snapshot).await {
                me.show(&shot);
            }
            me.rescan.set_sensitive(true);
        });
    }

    fn show(self: &Rc<Self>, shot: &Snapshot) {
        self.message.set_visible(false);
        let controls = controls::detect(Path::new("/sys"));
        let problems: Vec<&Finding> = shot
            .findings
            .iter()
            .filter(|finding| finding.is_problem())
            .collect();
        self.title.set_text(
            &format!("{} {}", controls.vendor, controls.product)
                .trim()
                .replace("Micro-Star International Co., Ltd.", "MSI"),
        );
        let count = problems.len() + shot.loose.len();
        self.subtitle.set_text(&format!(
            "Linux {} · {} devices · {}",
            shot.kernel,
            shot.findings.len(),
            if count == 0 {
                "everything that needs a driver has one".to_owned()
            } else {
                format!(
                    "{count} {} attention",
                    if count == 1 {
                        "thing needs"
                    } else {
                        "things need"
                    }
                )
            }
        ));

        // What needs attention.
        clear(&self.attention);
        if count > 0 {
            self.attention.append(&heading("Needs attention"));
        }
        for finding in problems {
            let item = card();
            let mut text = doctor::advice(finding).unwrap_or_default();
            for note in &finding.unsupported {
                text.push_str(&format!("\nKernel: {note}"));
            }
            let title = line(
                &finding.device.title(),
                text.trim(),
                Some(status_chip(finding).upcast_ref()),
            );
            item.append(&title);
            if let Status::Loadable(modules) = &finding.status {
                let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                buttons.add_css_class("actions");
                for module in modules {
                    let button = gtk::Button::with_label(&format!("Load {module}"));
                    button.add_css_class("plain");
                    let (me, module) = (Rc::downgrade(self), module.clone());
                    button.connect_clicked(move |button| {
                        let Some(me) = me.upgrade() else { return };
                        button.set_sensitive(false);
                        let (button, module_name) = (button.downgrade(), module.clone());
                        helper(
                            "LoadModule",
                            (module.as_str(),).to_variant(),
                            move |result| match result {
                                Ok(()) => me.scan(),
                                Err(error) => {
                                    me.say(&format!("Couldn’t load {module_name}: {error}"));
                                    if let Some(button) = button.upgrade() {
                                        button.set_sensitive(true);
                                    }
                                }
                            },
                        );
                    });
                    buttons.append(&button);
                }
                item.append(&buttons);
            }
            self.attention.append(&item);
        }
        for note in &shot.loose {
            let item = card();
            let text = format!(
                "The kernel has a driver called {} for this machine, but it doesn’t support this model. It’s the part that normally runs the fans, the keyboard light and the battery limit.\nKernel: {}",
                note.driver, note.text
            );
            item.append(&line(
                &format!("Laptop controller ({})", note.driver),
                &text,
                Some(chip("Not supported", "warn").upcast_ref()),
            ));
            self.attention.append(&item);
        }

        // The controls that are fixed for now.
        clear(&self.laptop);
        for slider in &controls.brightness {
            self.laptop.append(&slider_line(
                &slider.label,
                slider.subsystem,
                &slider.name,
                slider.value,
                slider.max,
            ));
        }
        for slider in &controls.lights {
            self.laptop.append(&slider_line(
                &slider.label,
                slider.subsystem,
                &slider.name,
                slider.value,
                slider.max,
            ));
        }
        let keyboard = kbd_light::find(Path::new("/sys"), Path::new("/dev"));
        if let Some(why) = no_backlight_note(
            !controls.lights.is_empty(),
            keyboard.is_some(),
            &shot.lighting,
        ) {
            self.laptop.append(&line("Keyboard backlight", &why, None));
        }
        match &controls.profile {
            Some(profile) => {
                let choices = choices(&profile.choices, &profile.current, {
                    let (me, path) = (Rc::downgrade(self), profile.path.clone());
                    move |value| {
                        let me = me.clone();
                        apply_setting(&path, value, move |result| {
                            if let (Some(me), Err(error)) = (me.upgrade(), result) {
                                me.say(&format!("Couldn’t change the power profile: {error}"));
                            }
                        });
                    }
                });
                self.laptop.append(&line(
                    "Power profile",
                    "How hard the machine works against how hot and loud it gets.",
                    Some(choices.upcast_ref()),
                ));
            }
            None => self.laptop.append(&line(
                "Power profile",
                "The kernel doesn’t offer one for this laptop.",
                None,
            )),
        }
        for mode in &controls.modes {
            let choices = choices(&mode.choices, &mode.current, {
                let (me, path, label) = (Rc::downgrade(self), mode.path.clone(), mode.label);
                move |value| {
                    let me = me.clone();
                    apply_setting(&path, value, move |result| {
                        if let (Some(me), Err(error)) = (me.upgrade(), result) {
                            me.say(&format!(
                                "Couldn’t change {}: {error}",
                                label.to_lowercase()
                            ));
                        }
                    });
                }
            });
            self.laptop
                .append(&line(mode.label, mode.note, Some(choices.upcast_ref())));
        }
        for battery in &controls.batteries {
            match &battery.limit {
                Some(limit) => {
                    let shown_percent = u32::from(limit.percent).clamp(controls::LIMIT_MIN, 100);
                    let slider = Slider::new(controls::limit_position(shown_percent));
                    slider.widget.set_size_request(180, 20);
                    let (me, path) = (Rc::downgrade(self), limit.path.clone());
                    // The number beside the slider is where it is now, as the brightness sliders' are.
                    let shown = gtk::Label::new(Some(&format!("{shown_percent}%")));
                    shown.add_css_class("detail");
                    shown.set_width_chars(4);
                    // Written when the slider is let go, not at every step of the drag: each write may ask for a password.
                    let pending = Rc::new(Cell::new(None::<u32>));
                    slider.connect_changed({
                        let pending = pending.clone();
                        let shown = shown.clone();
                        move |fraction| {
                            let percent = controls::limit_at(fraction);
                            shown.set_text(&format!("{percent}%"));
                            pending.set(Some(percent));
                        }
                    });
                    let drag = gtk::GestureClick::new();
                    drag.connect_released(move |_, _, _, _| {
                        if let Some(percent) = pending.take() {
                            let me = me.clone();
                            apply_setting(&path, &percent.to_string(), move |result| {
                                if let (Some(me), Err(error)) = (me.upgrade(), result) {
                                    me.say(&format!("Couldn’t set the charge limit: {error}"));
                                }
                            });
                        }
                    });
                    slider.widget.add_controller(drag);
                    let both = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                    both.append(slider.widget.upcast_ref::<gtk::Widget>());
                    both.append(&shown);
                    // The slider's handlers live as long as its widget does.
                    std::mem::forget(slider);
                    self.laptop.append(&line(
                        "Charge limit",
                        "Stopping short of full makes a battery last longer.",
                        Some(both.upcast_ref()),
                    ));
                }
                None => self.laptop.append(&line(
                    "Charge limit",
                    "The kernel doesn’t offer one for this laptop.",
                    None,
                )),
            }
        }

        self.show_keyboard(keyboard.is_some());

        // Radios.
        clear(&self.radios);
        for radio in &controls.radios {
            let switch = gtk::Switch::builder()
                .active(!radio.soft_blocked && !radio.hard_blocked)
                .sensitive(!radio.hard_blocked)
                .build();
            let index = radio.index;
            switch.connect_state_set(move |_, on| {
                if let Err(error) = controls::set_radio(index, !on) {
                    eprintln!("hardware: radio {index}: {error}");
                }
                glib::Propagation::Proceed
            });
            let same_kind = controls
                .radios
                .iter()
                .filter(|other| other.kind == radio.kind)
                .count();
            let nth = controls
                .radios
                .iter()
                .filter(|other| other.kind == radio.kind && other.index <= radio.index)
                .count();
            let (name, what) = radio_words(&radio.kind, same_kind, nth);
            let detail = if radio.hard_blocked {
                "Turned off by a switch on the laptop."
            } else {
                what
            };
            self.radios
                .append(&line(&name, detail, Some(switch.upcast_ref())));
        }
        self.radios.set_visible(!controls.radios.is_empty());
        *self.controls.borrow_mut() = controls;
        self.refresh_live();

        clear(&self.list);
        fill_devices(&self.list, &shot.findings, Path::new("/sys"));
    }

    /// The keyboard light's card, if its controller is here.
    fn show_keyboard(self: &Rc<Self>, present: bool) {
        clear(&self.keyboard);
        self.keyboard.set_visible(present);
        if !present {
            return;
        }
        self.keyboard.append(&heading("Keyboard light"));
        let me = Rc::downgrade(self);
        let find = || kbd_light::find(Path::new("/sys"), Path::new("/dev"));
        self.keyboard.append(&keyboard_for(
            find,
            kbd_light::config_path(),
            move |outcome| {
                if let Some(me) = me.upgrade() {
                    report(&me.message, outcome);
                }
            },
        ));
    }

    /// The gauges: battery, fans and temperatures as they are now.
    fn refresh_live(&self) {
        let now = controls::detect(Path::new("/sys"));
        clear(&self.live);
        for battery in &now.batteries {
            let mut parts = vec![
                format!("{}%", battery.percent),
                battery.status.to_lowercase(),
            ];
            if let Some(health) = battery.health {
                parts.push(format!("{health}% of its original capacity"));
            }
            if let Some(cycles) = battery.cycles {
                parts.push(format!("{cycles} charge cycles"));
            }
            self.live.append(&line("Battery", &parts.join(" · "), None));
        }
        let gauges: Vec<String> = now
            .temperatures
            .iter()
            .chain(&now.fans)
            .map(|reading| format!("{} {}", reading.label, reading.value))
            .collect();
        if !gauges.is_empty() {
            self.live
                .append(&line("Cooling and temperature", &gauges.join(" · "), None));
        }
        self.live.set_visible(self.live.first_child().is_some());
    }
}

/// What a device's row says under its name: its ID, what runs it and, for an iPhone set to it, that it charges fast.
fn device_detail(device: &autark_hw::devices::Device, sys: &Path) -> String {
    let drivers = if device.drivers.is_empty() {
        "no driver".to_owned()
    } else {
        device.drivers.join(", ")
    };
    let mut detail = format!("{} · {drivers}", device.id);
    if controls::fast_charging(sys, &device.path) {
        detail.push_str(" · Fast charging");
    }
    detail
}

/// Every device, a card for each kind, with the parts that need no driver folded into one line at the card's end.
/// `findings` come sorted by kind.
fn fill_devices(list: &gtk::Box, findings: &[Finding], sys: &Path) {
    for kind in findings.chunk_by(|a, b| a.device.class == b.device.class) {
        let group = card();
        let title = gtk::Label::builder()
            .label(kind[0].device.class.label())
            .xalign(0.0)
            .build();
        title.add_css_class("group");
        group.append(&title);
        let (idle, shown): (Vec<&Finding>, Vec<&Finding>) = kind
            .iter()
            .partition(|finding| finding.status == Status::Quiet && !finding.is_problem());
        for finding in shown {
            group.append(&device_row(finding, sys));
        }
        if !idle.is_empty() {
            group.append(&fold(&idle, sys));
        }
        list.append(&group);
    }
}

/// The parts that need no driver: one line, which opens on a click to their rows.
fn fold(idle: &[&Finding], sys: &Path) -> gtk::Expander {
    let count = idle.len();
    let title = gtk::Label::new(Some(&if count == 1 {
        "1 part needs no driver".to_owned()
    } else {
        format!("{count} parts need no driver")
    }));
    title.add_css_class("detail");
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for finding in idle {
        rows.append(&device_row(finding, sys));
    }
    let fold = gtk::Expander::new(None);
    fold.set_label_widget(Some(&title));
    fold.set_child(Some(&rows));
    fold.add_css_class("fold");
    fold
}

fn device_row(finding: &Finding, sys: &Path) -> gtk::Box {
    line(
        &finding.device.title(),
        &device_detail(&finding.device, sys),
        Some(status_chip(finding).upcast_ref()),
    )
}

/// A slider that sets a backlight or LED as you drag, and says where it is.
fn slider_line(label: &str, subsystem: &'static str, name: &str, value: u32, max: u32) -> gtk::Box {
    let slider = Slider::new(f64::from(value) / f64::from(max));
    slider.widget.set_size_request(180, 20);
    let shown = gtk::Label::new(Some(&format!(
        "{}%",
        (f64::from(value) / f64::from(max) * 100.0).round()
    )));
    shown.add_css_class("detail");
    shown.set_width_chars(4);
    let (shown_label, name) = (shown.clone(), name.to_owned());
    slider.connect_changed(move |fraction| {
        // A screen never goes fully dark: at nothing it looks off, and the keyboard's levels are few.
        let raw = if subsystem == "backlight" {
            ((f64::from(max) * fraction).round() as u32)
                .max(max / 20)
                .max(1)
        } else {
            (f64::from(max) * fraction).round() as u32
        };
        set_level(subsystem, &name, raw);
        shown_label.set_text(&format!(
            "{}%",
            (f64::from(raw) / f64::from(max) * 100.0).round()
        ));
    });
    let both = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    both.append(slider.widget.upcast_ref::<gtk::Widget>());
    both.append(&shown);
    // The slider's handlers live as long as its widget does.
    std::mem::forget(slider);
    line(label, "", Some(both.upcast_ref()))
}

pub fn run() -> ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Hardware")
        .build();
    app.connect_startup(|_| autark_common::app::install(include_str!("hw.css")));
    app.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        Hardware::new(app).window.present();
    });
    let code = app.run_with_args::<&str>(&[]);
    ExitCode::from(code.get())
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use autark_hw::kbd_light::{self, Device, Hidraw, Report, Setting};

    use super::{device_detail, no_backlight_note, plain_choice, radio_words, set_keyboard};

    /// The header's left inset in Frost is 16 px, as Files' and Notes' are: the shared header's 8 px put the title
    /// further left than theirs.
    #[test]
    fn the_title_starts_16_px_in_under_frost() {
        let css = include_str!("hw.css");
        let at = css
            .find("window.hw.frost .app-header.app-header {")
            .expect("a Frost header rule");
        let body = &css[at..css[at..].find('}').map(|end| at + end).unwrap()];
        assert!(body.contains("padding-left: var(--space-4);"), "{body}");
    }

    /// A keyboard that takes everything, and keeps it.
    #[derive(Default)]
    struct Taken(Vec<Report>);

    impl Device for Taken {
        fn send_feature(&mut self, report: &Report) -> io::Result<()> {
            self.0.push(*report);
            Ok(())
        }
    }

    #[test]
    fn a_choice_is_remembered_only_if_the_keyboard_took_it() {
        let dir = std::env::temp_dir().join(format!("autark-hw-set-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (node, file) = (dir.join("hidraw0"), dir.join("keyboard-light.toml"));
        std::fs::write(&node, "").unwrap();
        let setting = Setting::default();
        let mut keyboard = Taken::default();

        // The controller has gone.
        let said = set_keyboard(None, |_| Ok(&mut keyboard), Some(&file), &setting).unwrap_err();
        assert!(said.contains("isn’t there"), "{said}");
        // A node that isn't it: the real opener asks a plain file who it is, and it can't say.
        let said = set_keyboard(Some(node), Hidraw::open, Some(&file), &setting).unwrap_err();
        assert!(
            said.starts_with("Couldn’t set the keyboard light: "),
            "{said}"
        );
        assert!(!file.exists() && keyboard.0.is_empty());

        // The node found is the one opened.
        let mut opened = None;
        let found = PathBuf::from("/somewhere/hidraw5");
        set_keyboard(
            Some(found.clone()),
            |node| {
                opened = Some(node.to_owned());
                Ok(&mut keyboard)
            },
            Some(&file),
            &setting,
        )
        .unwrap();
        assert_eq!(opened, Some(found));
        assert!(!keyboard.0.is_empty());
        assert_eq!(kbd_light::load(&file), Some(setting));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_iphones_row_says_it_charges_fast() {
        let sys = std::env::temp_dir().join(format!("autark-hw-row-{}", std::process::id()));
        let supply = sys.join("devices/usb1/1-5/power_supply/apple_mfi_fastcharge_1-10");
        std::fs::create_dir_all(&supply).unwrap();
        std::fs::write(supply.join("charge_type"), "Fast\n").unwrap();
        let mut phone = autark_hw::devices::Device {
            path: "/devices/usb1/1-5".into(),
            bus: autark_hw::devices::Bus::Usb,
            address: "1-5".into(),
            id: "05ac:12a8".into(),
            vendor: String::new(),
            model: String::new(),
            class: autark_hw::devices::Class::Audio,
            drivers: vec!["apple-mfi-fastcharge".into()],
            modaliases: Vec::new(),
        };
        assert_eq!(
            device_detail(&phone, &sys),
            "05ac:12a8 · apple-mfi-fastcharge · Fast charging"
        );
        std::fs::write(supply.join("charge_type"), "Trickle\n").unwrap();
        assert_eq!(device_detail(&phone, &sys), "05ac:12a8 · apple-mfi-fastcharge");
        phone.drivers.clear();
        assert_eq!(device_detail(&phone, &sys), "05ac:12a8 · no driver");
        std::fs::remove_dir_all(&sys).unwrap();
    }

    #[test]
    fn a_missing_backlight_is_explained_only_where_nothing_else_covers_it() {
        let controller = ["MSI MysticLight".to_owned()];
        assert_eq!(no_backlight_note(true, false, &controller), None);
        assert_eq!(no_backlight_note(false, true, &controller), None);
        assert_eq!(
            no_backlight_note(false, false, &[]).as_deref(),
            Some("The kernel doesn’t offer one for this laptop.")
        );
        let note = no_backlight_note(false, false, &controller).unwrap();
        assert!(note.contains("(MSI MysticLight)"), "{note}");
    }

    #[test]
    fn choices_are_words_not_kernel_names() {
        assert_eq!(plain_choice("auto"), "Automatic");
        assert_eq!(plain_choice("turbo"), "Turbo");
        assert_eq!(plain_choice("off"), "Off");
        assert_eq!(plain_choice("low-power"), "Low power");
        assert_eq!(plain_choice("balanced_performance"), "Balanced performance");
        assert_eq!(plain_choice(""), "");
    }

    #[test]
    fn a_radio_is_named_by_what_it_does_not_by_hci0_or_phy0() {
        assert_eq!(radio_words("wlan", 1, 1).0, "Wi-Fi");
        assert_eq!(radio_words("bluetooth", 1, 1).0, "Bluetooth");
        assert_eq!(radio_words("wlan", 2, 2).0, "Wi-Fi 2");
        for kind in ["wlan", "bluetooth", "wwan", "gps", "nfc", "uwb", "other"] {
            let detail = radio_words(kind, 1, 1).1;
            assert!(!detail.contains("hci") && !detail.contains("phy"), "{kind}");
        }
    }
}

/// The buttons of a row of choices, in order.
fn buttons(row: &gtk::Box) -> impl Iterator<Item = gtk::Button> {
    std::iter::successors(row.first_child(), |widget| widget.next_sibling())
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
}

/// A slider from 0 to 100 and the number beside it. `let_go` is told where it was left: not every step of a drag,
/// as each one would be written to the keyboard.
fn percent_slider(value: u8, let_go: impl Fn(u8) + 'static) -> gtk::Box {
    let slider = Slider::new(f64::from(value) / 100.0);
    slider.widget.set_size_request(180, 20);
    let shown = gtk::Label::new(Some(&format!("{value}%")));
    shown.add_css_class("detail");
    shown.set_width_chars(4);
    let percent = |fraction: f64| (fraction * 100.0).round() as u8;
    slider.connect_changed({
        let shown = shown.clone();
        move |fraction| shown.set_text(&format!("{}%", percent(fraction)))
    });
    let both = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    both.append(&slider.widget);
    both.append(&shown);
    // The slider lives as long as this handler on its widget does.
    let drag = gtk::GestureDrag::new();
    let held = slider.clone();
    drag.connect_drag_end(move |_, _, _| let_go(percent(held.value())));
    slider.widget.add_controller(drag);
    both
}

/// The keyboard light's card. `saved` is the last choice made here, if any; `send` sets the keyboard to a new one.
/// Showing the card sends nothing: the keyboard can't be asked what it shows, and keeps it until something is picked.
fn keyboard_card(saved: Option<Setting>, send: impl Fn(&Setting) + 'static) -> gtk::Box {
    let first = saved.unwrap_or_default();
    let setting = Rc::new(Cell::new(first));
    // Whether a colour picked for one zone is every zone's.
    let linked = Rc::new(Cell::new(
        saved.is_some_and(|saved| saved.zones == [saved.zones[0]; 4]),
    ));

    let effects = choices(
        &Effect::ALL.map(|effect| effect.name().to_owned()),
        first.effect.name(),
        |_| {},
    );
    let directions = choices(
        &Direction::ALL.map(|direction| direction.name().to_owned()),
        first.direction.name(),
        |_| {},
    );
    let swatches: [gtk::ColorDialogButton; 4] = std::array::from_fn(|at| {
        let zone = at + 1;
        let dialog = gtk::ColorDialog::builder()
            .title(format!("Zone {zone} colour"))
            .with_alpha(false)
            .build();
        let button = gtk::ColorDialogButton::new(Some(dialog));
        button.set_rgba(&rgba(first.zones[at]));
        button.set_tooltip_text(Some(&format!("Zone {zone}, from the left")));
        button
    });
    let zones = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    zones.add_css_class("zones");
    for swatch in &swatches {
        zones.append(swatch);
    }
    let same = gtk::Switch::builder().active(linked.get()).build();

    // The sliders and the choices need `change`, which needs their rows: the rows are made empty and filled in below.
    let effect_row = line(
        "Effect",
        if saved.is_none() {
            "The keyboard keeps what it shows until you pick something here."
        } else {
            ""
        },
        Some(effects.upcast_ref()),
    );
    let direction_row = line("Wave direction", "", Some(directions.upcast_ref()));
    let colour_row = line(
        "Colours",
        "Zones 1 to 4, left to right. Colour cycle and wave run through the rainbow.",
        Some(zones.upcast_ref()),
    );
    let same_row = line("Same colour for all zones", "", Some(same.upcast_ref()));
    let speed_row = line("Speed", "", None);
    let brightness_row = line("Brightness", "", None);
    let card = card();
    for row in [
        &effect_row,
        &direction_row,
        &colour_row,
        &same_row,
        &speed_row,
        &brightness_row,
    ] {
        card.append(row);
    }

    // What each effect has no use for is greyed, and the direction is the wave's alone.
    let follow = {
        let rows = [&colour_row, &same_row, &speed_row, &brightness_row].map(|row| row.downgrade());
        let direction_row = direction_row.downgrade();
        let swatches = swatches.each_ref().map(|swatch| swatch.downgrade());
        move |next: &Setting| {
            let effect = next.effect;
            let used = [
                effect.uses_zones(),
                effect.uses_zones(),
                effect.uses_speed(),
                effect.uses_brightness(),
            ];
            for (row, used) in rows.iter().zip(used) {
                if let Some(row) = row.upgrade() {
                    row.set_sensitive(used);
                }
            }
            if let Some(row) = direction_row.upgrade() {
                row.set_visible(effect == Effect::Wave);
            }
            for (swatch, zone) in swatches.iter().zip(next.zones) {
                if let Some(swatch) = swatch.upgrade() {
                    swatch.set_rgba(&rgba(zone));
                }
            }
        }
    };
    follow(&first);
    let change: Rc<dyn Fn(Setting)> = Rc::new({
        let setting = setting.clone();
        move |next| {
            setting.set(next);
            follow(&next);
            send(&next);
        }
    });

    // "clicked", not "toggled": picking the choice that is already marked sends it too.
    for (button, effect) in buttons(&effects).zip(Effect::ALL) {
        let (change, setting) = (change.clone(), setting.clone());
        button.connect_clicked(move |_| {
            change(Setting {
                effect,
                ..setting.get()
            })
        });
    }
    for (button, direction) in buttons(&directions).zip(Direction::ALL) {
        let (change, setting) = (change.clone(), setting.clone());
        button.connect_clicked(move |_| {
            change(Setting {
                direction,
                ..setting.get()
            })
        });
    }
    for (at, swatch) in swatches.iter().enumerate() {
        let (change, setting, linked) = (change.clone(), setting.clone(), linked.clone());
        swatch.connect_rgba_notify(move |swatch| {
            let picked = colour(&swatch.rgba());
            let mut next = setting.get();
            // Also how a swatch that was only brought up to date is told from one that was picked.
            if next.zones[at] == picked {
                return;
            }
            if linked.get() {
                next.zones = [picked; 4];
            } else {
                next.zones[at] = picked;
            }
            change(next);
        });
    }
    same.connect_active_notify({
        let (change, setting) = (change.clone(), setting.clone());
        move |same| {
            linked.set(same.is_active());
            let now = setting.get();
            if same.is_active() && now.zones != [now.zones[0]; 4] {
                change(Setting {
                    zones: [now.zones[0]; 4],
                    ..now
                });
            }
        }
    });
    let speed = percent_slider(first.speed, {
        let (change, setting) = (change.clone(), setting.clone());
        move |speed| {
            change(Setting {
                speed,
                ..setting.get()
            })
        }
    });
    let brightness = percent_slider(first.brightness, move |brightness| {
        change(Setting {
            brightness,
            ..setting.get()
        });
    });
    for (row, slider) in [(&speed_row, speed), (&brightness_row, brightness)] {
        slider.set_valign(gtk::Align::Center);
        row.append(&slider);
    }
    card
}

/// What stands under the keyboard light's heading: the card, or why this user has none yet. `find` says where the
/// controller's node is, and is asked again for each pick, as the number can move while the window is open. `done` is
/// told how each pick went.
fn keyboard_for(
    find: impl Fn() -> Option<PathBuf> + 'static,
    file: Option<PathBuf>,
    done: impl Fn(Result<(), String>) + 'static,
) -> gtk::Box {
    // Opening it sends nothing; it only says whether the udev rule has let this user in.
    if find().is_some_and(|node| !controls::writable(&node)) {
        let card = card();
        card.append(&line(
            "Not allowed yet",
            "Your account can’t reach the keyboard’s controller. ./install.sh --root in autark-tools installs the permission.",
            None,
        ));
        return card;
    }
    let saved = file.as_deref().and_then(kbd_light::load);
    keyboard_card(saved, move |setting| {
        done(set_keyboard(find(), Hidraw::open, file.as_deref(), setting));
    })
}

/// Shows what went wrong with a pick, and takes it down when a later one works.
fn report(message: &gtk::Label, outcome: Result<(), String>) {
    match outcome {
        Ok(()) => message.set_visible(false),
        Err(error) => {
            message.set_text(&error);
            message.set_visible(true);
        }
    }
}

/// What to say in the laptop's card when the kernel offers no keyboard backlight: nothing if it does, or if the
/// keyboard light's own card is there. `lighting` names the lighting controllers found.
fn no_backlight_note(offered: bool, own_card: bool, lighting: &[String]) -> Option<String> {
    // Where the keyboard light has its own card, there's nothing to explain.
    if offered || own_card {
        return None;
    }
    let mut why = "The kernel doesn’t offer one for this laptop.".to_owned();
    if !lighting.is_empty() {
        why.push_str(&format!("\nThe lighting here is a separate controller ({}), which needs a driver profile that hasn’t been written for it yet.", lighting.join(", ")));
    }
    Some(why)
}

/// Sets the keyboard at `node`, opened by `open`, and remembers the choice in `file`. One the keyboard didn't take isn't
/// remembered.
fn set_keyboard<D: Device>(
    node: Option<PathBuf>,
    open: impl FnOnce(&Path) -> io::Result<D>,
    file: Option<&Path>,
    setting: &Setting,
) -> Result<(), String> {
    let Some(node) = node else {
        return Err("Couldn’t set the keyboard light: its controller isn’t there.".to_owned());
    };
    open(&node)
        .and_then(|mut keyboard| kbd_light::apply(&mut keyboard, setting))
        .map_err(|error| format!("Couldn’t set the keyboard light: {error}"))?;
    let Some(file) = file else {
        return Ok(());
    };
    kbd_light::save(file, setting)
        .map_err(|error| format!("The keyboard light is set, but couldn’t be remembered: {error}"))
}

fn rgba(color: Rgb) -> gtk::gdk::RGBA {
    let part = |value: u8| f32::from(value) / 255.0;
    gtk::gdk::RGBA::new(part(color.0), part(color.1), part(color.2), 1.0)
}

fn colour(rgba: &gtk::gdk::RGBA) -> Rgb {
    let part = |value: f32| (value * 255.0).round() as u8;
    Rgb(part(rgba.red()), part(rgba.green()), part(rgba.blue()))
}

/// The keyboard light's card, driven as a person would. Needs a display (tests/look/session.sh) and to be run by name
/// (`--ignored keyboard`), as GTK starts once in a process; what it sends goes to a list, never to a keyboard.
#[cfg(test)]
mod keyboard {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    fn all<T: IsA<gtk::Widget>>(root: &gtk::Widget) -> Vec<T> {
        let mut found = Vec::new();
        if let Some(widget) = root.downcast_ref::<T>() {
            found.push(widget.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all::<T>(&widget));
            child = widget.next_sibling();
        }
        found
    }

    /// The card's row of this name.
    fn row(card: &gtk::Box, name: &str) -> gtk::Widget {
        all::<gtk::Label>(card.upcast_ref())
            .into_iter()
            .find(|label| label.has_css_class("name") && label.label() == name)
            .and_then(|label| label.parent()?.parent())
            .unwrap_or_else(|| panic!("no row called {name}"))
    }

    fn click(card: &gtk::Box, word: &str) {
        all::<gtk::ToggleButton>(card.upcast_ref())
            .into_iter()
            .find(|button| button.label().is_some_and(|label| label == word))
            .unwrap_or_else(|| panic!("no button {word}"))
            .emit_clicked();
    }

    fn swatches(card: &gtk::Box) -> Vec<gtk::ColorDialogButton> {
        all(card.upcast_ref())
    }

    fn shown(card: &gtk::Box) -> Vec<Rgb> {
        swatches(card)
            .iter()
            .map(|button| colour(&button.rgba()))
            .collect()
    }

    /// Drags the slider of the row `name` as far as `x` and lets go.
    fn drag(card: &gtk::Box, name: &str, x: f64) {
        let area = all::<gtk::DrawingArea>(&row(card, name)).remove(0);
        let controllers = area.observe_controllers();
        let drags: Vec<gtk::GestureDrag> = (0..controllers.n_items())
            .filter_map(|at| controllers.item(at).and_downcast())
            .collect();
        for gesture in &drags {
            gesture.emit_by_name::<()>("drag-begin", &[&x, &0.0f64]);
        }
        for gesture in &drags {
            gesture.emit_by_name::<()>("drag-end", &[&0.0f64, &0.0f64]);
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_card_sends_each_change_and_only_changes() {
        gtk::init().unwrap();
        opens_on_the_last_choice_without_sending_it();
        let sent = Rc::new(RefCell::new(Vec::<Setting>::new()));
        let record = |sent: &Rc<RefCell<Vec<Setting>>>| {
            let sent = sent.clone();
            move |setting: &Setting| sent.borrow_mut().push(*setting)
        };
        let card = keyboard_card(None, record(&sent));
        let last = || *sent.borrow().last().expect("something sent");
        let count = || sent.borrow().len();
        let (red, green, white) = (Rgb(255, 0, 0), Rgb(0, 255, 0), Rgb(255, 255, 255));

        // Nothing is sent just by showing it, and a still colour has no speed or direction.
        assert_eq!(count(), 0);
        assert!(row(&card, "Colours").is_sensitive());
        assert!(!row(&card, "Speed").is_sensitive());
        assert!(row(&card, "Brightness").is_sensitive());
        assert!(!row(&card, "Wave direction").is_visible());

        // The effect already marked can be picked: that's how the first one is sent.
        click(&card, "Static");
        assert_eq!((count(), last()), (1, Setting::default()));

        swatches(&card)[0].set_rgba(&rgba(red));
        assert_eq!((count(), last().zones), (2, [red, white, white, white]));

        // One colour for all takes the first zone's, then whichever is picked.
        let same = all::<gtk::Switch>(card.upcast_ref()).remove(0);
        same.set_active(true);
        assert_eq!((count(), last().zones), (3, [red; 4]));
        assert_eq!(shown(&card), [red; 4]);
        swatches(&card)[2].set_rgba(&rgba(green));
        assert_eq!((count(), last().zones), (4, [green; 4]));
        assert_eq!(shown(&card), [green; 4]);
        same.set_active(false);
        assert_eq!(count(), 4, "nothing changes by unlinking");

        click(&card, "Wave");
        assert_eq!(last().effect, Effect::Wave);
        assert!(!row(&card, "Colours").is_sensitive());
        assert!(!row(&card, "Same colour for all zones").is_sensitive());
        assert!(row(&card, "Speed").is_sensitive());
        assert!(row(&card, "Wave direction").is_visible());
        click(&card, "Left");
        assert_eq!(last().direction, Direction::Left);

        drag(&card, "Speed", 1000.0);
        assert_eq!(last().speed, 100);
        drag(&card, "Brightness", 0.0);
        assert_eq!(last().brightness, 0);

        click(&card, "Off");
        assert_eq!(last().effect, Effect::Off);
        assert!(!row(&card, "Brightness").is_sensitive());
        assert!(!row(&card, "Speed").is_sensitive());

        // Linking zones that already match changes nothing.
        let before = count();
        same.set_active(true);
        assert_eq!(count(), before);

        the_node_decides_what_is_offered();
    }

    fn the_node_decides_what_is_offered() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("autark-hw-card-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (node, file) = (dir.join("hidraw0"), dir.join("keyboard-light.toml"));
        std::fs::write(&node, "").unwrap();
        let said = Rc::new(RefCell::new(Vec::<Result<(), String>>::new()));
        // Where the controller is now, asked of each time.
        let at = Rc::new(RefCell::new(Some(node.clone())));
        let offered = || {
            let (said, at) = (said.clone(), at.clone());
            keyboard_for(
                move || at.borrow().clone(),
                Some(file.clone()),
                move |outcome| said.borrow_mut().push(outcome),
            )
        };
        let last = || {
            said.borrow()
                .last()
                .cloned()
                .expect("an outcome")
                .unwrap_err()
        };
        // A node this user may not write (as before the udev rule): no controls, and why.
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o400)).unwrap();
        let card = offered();
        assert!(row(&card, "Not allowed yet").is_visible());
        assert!(all::<gtk::ToggleButton>(card.upcast_ref()).is_empty());
        // One it may: the controls, and a keyboard that refuses is said. A plain file is no keyboard.
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o600)).unwrap();
        let card = offered();
        click(&card, "Static");
        assert_eq!(said.borrow().len(), 1);
        assert!(last().starts_with("Couldn’t set the keyboard light"));
        // The node is looked for again at each pick, not remembered from when the card was made.
        *at.borrow_mut() = None;
        click(&card, "Static");
        assert!(last().contains("isn’t there"), "{}", last());

        // What went wrong goes once a later pick works.
        let message = gtk::Label::new(None);
        message.set_visible(false);
        report(&message, Err("no".to_owned()));
        assert!(message.is_visible() && message.text() == "no");
        report(&message, Ok(()));
        assert!(!message.is_visible());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn opens_on_the_last_choice_without_sending_it() {
        let saved = Setting {
            effect: Effect::Wave,
            zones: [Rgb(1, 2, 3); 4],
            direction: Direction::Left,
            ..Setting::default()
        };
        let card = keyboard_card(Some(saved), |_| panic!("showing the card sends nothing"));
        let marked: Vec<String> = all::<gtk::ToggleButton>(card.upcast_ref())
            .into_iter()
            .filter(|button| button.is_active())
            .filter_map(|button| Some(button.label()?.to_string()))
            .collect();
        assert_eq!(marked, ["Wave", "Left"]);
        assert!(row(&card, "Wave direction").is_visible());
        assert!(all::<gtk::Switch>(card.upcast_ref())[0].is_active());
        assert_eq!(shown(&card), [Rgb(1, 2, 3); 4]);
    }
}

/// The list of every device. Needs a display (tests/look/session.sh) and to be run by name (`--ignored folded`).
#[cfg(test)]
mod folded {
    use autark_hw::devices::{Bus, Class, Device};

    use super::*;

    fn all<T: IsA<gtk::Widget>>(root: &gtk::Widget) -> Vec<T> {
        let mut found = Vec::new();
        if let Some(widget) = root.downcast_ref::<T>() {
            found.push(widget.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all::<T>(&widget));
            child = widget.next_sibling();
        }
        found
    }

    fn names(root: &impl IsA<gtk::Widget>) -> Vec<String> {
        all::<gtk::Label>(root.upcast_ref())
            .into_iter()
            .filter(|label| label.has_css_class("name"))
            .map(|label| label.label().to_string())
            .collect()
    }

    fn part(model: &str, class: Class, status: Status) -> Finding {
        Finding {
            device: Device {
                path: String::new(),
                bus: Bus::Pci,
                address: model.to_owned(),
                id: "8086:0000".into(),
                vendor: String::new(),
                model: model.to_owned(),
                class,
                drivers: Vec::new(),
                modaliases: Vec::new(),
            },
            status,
            missing_firmware: Vec::new(),
            unsupported: Vec::new(),
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn parts_that_need_no_driver_are_folded_into_one_line_at_the_end() {
        gtk::init().unwrap();
        let mut wants = part("Firmware", Class::Other, Status::Quiet);
        wants.missing_firmware = vec!["x.bin".into()];
        let findings = [
            part("LPC", Class::Bridge, Status::Quiet),
            part("Hub", Class::Bridge, Status::Working),
            part("eSPI", Class::Bridge, Status::Quiet),
            part("GNA", Class::Other, Status::Quiet),
            wants,
        ];
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        fill_devices(&list, &findings, Path::new("/nonexistent-sys"));
        let folds = all::<gtk::Expander>(list.upcast_ref());
        let titles: Vec<String> = folds
            .iter()
            .filter_map(|fold| Some(fold.label()?.to_string()))
            .collect();
        assert_eq!(titles, ["2 parts need no driver", "1 part needs no driver"]);
        for (fold, inside) in folds.iter().zip([vec!["LPC", "eSPI"], vec!["GNA"]]) {
            assert!(!fold.is_expanded());
            // At the end of its card.
            assert!(fold.next_sibling().is_none());
            fold.set_expanded(true);
            assert_eq!(names(&fold.child().unwrap()), inside);
        }
        // What isn't folded: the part a driver runs, and the one with something to say.
        let outside: Vec<String> = all::<gtk::Box>(list.upcast_ref())
            .into_iter()
            .filter(|row| row.has_css_class("line") && row.ancestor(gtk::Expander::static_type()).is_none())
            .flat_map(|row| names(&row))
            .collect();
        assert_eq!(outside, ["Hub", "Firmware"]);
    }
}

/// Frost's window is one pane: the frame on the glass, the content on a sheet. Needs a display and a throwaway HOME
/// (tests/look/session.sh).
#[cfg(test)]
mod pane {
    use super::*;
    use crate::pane_check as check;

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn frosts_window_is_one_pane() {
        let app = check::frost_app("org.autark.Hardware.PaneTest", include_str!("hw.css"));
        let me = Hardware::new(&app);
        me.window.present();
        check::spin();
        let palette = autark_common::theme::look().palette.clone();
        let header = check::find(&me.window, "app-header");
        check::pane(
            &me.window,
            &[&check::find(&me.window, "page")],
            &[&header],
            &palette.surface,
        );
        let seen = check::inks(&me.window);
        assert!(seen.contains(&"Rescan".to_owned()), "{seen:?}");
    }
}
