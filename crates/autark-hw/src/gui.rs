//! The Hardware window: what needs attention first, then the laptop's controls and gauges, then every device.

use std::cell::RefCell;
use std::path::Path;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use autark_common::slider::Slider;
use autark_hw::controls::{self, Controls};
use autark_hw::devices::Class;
use autark_hw::doctor::{self, Finding, Machine, Status};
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
        let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
        page.add_css_class("page");
        page.append(&attention);
        page.append(&heading("Laptop"));
        page.append(&laptop);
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
        if controls.lights.is_empty() {
            let mut why = "The kernel doesn’t offer one for this laptop.".to_owned();
            if !shot.lighting.is_empty() {
                why.push_str(&format!("\nThe lighting here is a separate controller ({}), which needs a driver profile that hasn’t been written for it yet.", shot.lighting.join(", ")));
            }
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
                    let pending = Rc::new(std::cell::Cell::new(None::<u32>));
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

        // Every device, by kind.
        clear(&self.list);
        let mut shown: Option<Class> = None;
        let mut group = card();
        for finding in &shot.findings {
            if shown != Some(finding.device.class) {
                if shown.is_some() {
                    self.list.append(&group);
                }
                shown = Some(finding.device.class);
                group = card();
                let title = gtk::Label::builder()
                    .label(finding.device.class.label())
                    .xalign(0.0)
                    .build();
                title.add_css_class("group");
                group.append(&title);
            }
            let drivers = if finding.device.drivers.is_empty() {
                "no driver".to_owned()
            } else {
                finding.device.drivers.join(", ")
            };
            let row = line(
                &finding.device.title(),
                &format!("{} · {drivers}", finding.device.id),
                Some(status_chip(finding).upcast_ref()),
            );
            group.append(&row);
        }
        if shown.is_some() {
            self.list.append(&group);
        }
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
    use super::{plain_choice, radio_words};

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
