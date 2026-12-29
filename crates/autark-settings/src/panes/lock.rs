//! Lock & Privacy: a picture of the lock screen; fingerprints through fprintd (listed, added with the sensor's stages shown, removed);
//! unlocking with one and showing notification text, which are `lock.toml`'s and read at each lock; locking before sleep, also
//! `lock.toml`'s, which `autark-lock --daemon` watches; using
//! one for sudo, written by `autark-fingerprint-sudo` through sudo; how soon it locks once the screens are
//! off, which is `power.toml`'s; changing the password; the door to App access; and what protects the laptop
//! (`privacy.rs`).

mod picture;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;
use zeroize::Zeroizing;

use super::{app_access, privacy, users};
use crate::ui::{self, chain};
use crate::{bus, config, privileged};
use picture::Picture;

#[zbus::proxy(
    interface = "net.reactivated.Fprint.Manager",
    default_service = "net.reactivated.Fprint",
    default_path = "/net/reactivated/Fprint/Manager"
)]
trait Manager {
    fn get_default_device(&self) -> zbus::Result<zbus::OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "net.reactivated.Fprint.Device",
    default_service = "net.reactivated.Fprint"
)]
trait Device {
    fn list_enrolled_fingers(&self, username: &str) -> zbus::Result<Vec<String>>;
    fn claim(&self, username: &str) -> zbus::Result<()>;
    fn release(&self) -> zbus::Result<()>;
    fn enroll_start(&self, finger_name: &str) -> zbus::Result<()>;
    fn enroll_stop(&self) -> zbus::Result<()>;
    fn delete_enrolled_finger(&self, finger_name: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn enroll_status(&self, result: &str, done: bool) -> zbus::Result<()>;
    #[zbus(property, name = "num-enroll-stages")]
    fn num_enroll_stages(&self) -> zbus::Result<i32>;
}

/// Whether the lock screen shows a finger to touch: there's one to unlock with, and unlocking with one is on.
fn shows_finger(fingers: usize, unlock: bool) -> bool {
    fingers > 0 && unlock
}

const FPRINTD: &str = "The fingerprint service (fprintd)";
/// The fingerprint glyph from the design.
const GLYPH: &str = "M7 11a5 5 0 0 1 10 0v2M12 11v6M9.5 21c-1-1.8-1.5-4-1.5-7M16.5 18c-.3 1.2-.8 2.3-1.4 3.2M4.5 15c-.3-1.3-.5-2.6-.5-4a8 8 0 0 1 14.5-4.6M20 11c0 1.2-.1 2.4-.3 3.5";
/// fprintd's finger names, in the order new ones are taken.
const FINGERS: [(&str, &str); 10] = [
    ("right-index-finger", "Right index finger"),
    ("left-index-finger", "Left index finger"),
    ("right-thumb", "Right thumb"),
    ("left-thumb", "Left thumb"),
    ("right-middle-finger", "Right middle finger"),
    ("left-middle-finger", "Left middle finger"),
    ("right-ring-finger", "Right ring finger"),
    ("left-ring-finger", "Left ring finger"),
    ("right-little-finger", "Right little finger"),
    ("left-little-finger", "Left little finger"),
];
const HELPER: &str = "/usr/libexec/autark/autark-fingerprint-sudo";
const SUDO_FILE: &str = "/etc/pam.d/autark-fingerprint";
const LOCK_AFTER: [(&str, &str); 4] = [
    ("0", "Immediately"),
    ("60", "After 1 minute"),
    ("300", "After 5 minutes"),
    ("-1", "Never"),
];

/// Minutes idle until it locks (`power.toml`'s `lock_idle`), whatever the screens do.
const LOCK_IDLE: [(&str, &str); 6] = [
    ("2", "2 minutes"),
    ("5", "5 minutes"),
    ("10", "10 minutes"),
    ("15", "15 minutes"),
    ("30", "30 minutes"),
    ("0", "Never"),
];

struct Fingerprints {
    group: gtk::Box,
    status: gtk::Label,
    picture: Rc<Picture>,
    /// Heads the section: adds the next finger.
    add: gtk::Button,
    /// The rows that stay under the fingers: unlocking with one, and using one for sudo.
    unlock: gtk::Box,
    sudo: gtk::Box,
    /// The rows of the fingers (or why there are none), above those.
    rows: RefCell<Vec<gtk::Widget>>,
    enrolled: RefCell<Vec<String>>,
    /// Whether unlocking with a finger is on.
    unlocks: Cell<bool>,
    device: RefCell<Option<DeviceProxy<'static>>>,
    user: String,
    enrolling: Cell<bool>,
    /// The stages done of how many.
    stage: Cell<(i32, i32)>,
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Lock & Privacy", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let laptop = users::Laptop::read();
    let (initials, name) = laptop.find(&laptop.me).map_or_else(
        || (String::new(), "You".to_owned()),
        |you| (you.initials(), you.called().to_owned()),
    );
    let picture = Rc::new(Picture::new(&initials, &name));
    column.append(&picture.frame);

    let report = {
        let status = status.clone();
        move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        }
    };
    let lock = config::read("lock");
    let unlocks = config::get_bool(&lock, "fingerprint").unwrap_or(true);
    // The fingerprints, once made: unlocking changes what the picture shows.
    let made: Rc<OnceCell<Weak<Fingerprints>>> = Rc::default();
    let unlock = ui::switch(unlocks, {
        let (made, report) = (made.clone(), report.clone());
        move |on| {
            let kept = config::edit("lock", |document| {
                config::set_in(document, "fingerprint", on)
            });
            if kept.is_ok()
                && let Some(fingerprints) = made.get().and_then(Weak::upgrade)
            {
                fingerprints.unlocks.set(on);
                fingerprints.face();
            }
            ui::kept(kept, &report)
        }
    });
    ui::name(&unlock, "Unlock the screen with a fingerprint");
    let sudo = sudo_switch(report.clone());
    let fingerprints = Fingerprints::new(
        status.clone(),
        picture.clone(),
        glib::user_name().to_string_lossy().into_owned(),
        ui::row("Unlock the screen with a fingerprint", None, &unlock),
        ui::row(
            "Use a fingerprint for sudo",
            Some("Your password still works too"),
            &sudo,
        ),
    );
    fingerprints.unlocks.set(unlocks);
    let _ = made.set(Rc::downgrade(&fingerprints));
    let section = ui::section("Fingerprints", None, &fingerprints.group);
    if let Some(top) = section.first_child().and_downcast::<gtk::Box>() {
        top.append(&fingerprints.add);
    }
    column.append(&section);
    glib::spawn_future_local({
        let fingerprints = fingerprints.clone();
        async move { fingerprints.connect().await }
    });

    let access = ui::group();
    let apps = ui::door(
        &ui::tile(32, |palette| &palette.sys_blue, chain::GLOBE),
        "App access",
        Some(&decided()),
        |button| {
            let _ = button.activate_action("win.show-pane", Some(&"app-access".to_variant()));
        },
    );
    apps.set_widget_name("lock:app-access");
    let said = apps
        .child()
        .and_then(|line| line.last_child())
        .and_then(|arrow| arrow.prev_sibling())
        .and_downcast::<gtk::Label>();
    if let Some(words) = apps
        .child()
        .and_then(|line| line.first_child())
        .and_then(|tile| tile.next_sibling())
        .and_downcast::<gtk::Box>()
    {
        words.append(&ui::note("Who may use the network"));
    }
    access.append(&apps);
    column.append(&access);

    let locking = ui::group();
    let idle = config::get_int(&config::read("power"), "lock_idle").unwrap_or(10);
    let idle_choice = ui::choice(&LOCK_IDLE, &idle.to_string(), {
        let report = report.clone();
        move |value| {
            let minutes: i64 = value.parse().unwrap_or(10);
            report(config::edit("power", |document| {
                config::set_in(document, "lock_idle", minutes)
            }));
        }
    });
    ui::name(&idle_choice, "Lock when idle for");
    locking.append(&ui::row(
        "Lock when idle for",
        Some("Even when the screen stays on"),
        &idle_choice,
    ));
    let after = config::get_int(&config::read("power"), "lock_after").unwrap_or(0);
    // A value set by hand shows in words, not as "Immediately".
    let (after_text, words) = (after.to_string(), after_words(after));
    let mut after_options = LOCK_AFTER.to_vec();
    if !LOCK_AFTER.iter().any(|(value, _)| *value == after_text) {
        after_options.push((after_text.as_str(), words.as_str()));
    }
    let choice = ui::choice(&after_options, &after_text, {
        let report = report.clone();
        move |value| {
            let seconds: i64 = value.parse().unwrap_or(0);
            report(config::edit("power", |document| {
                config::set_in(document, "lock_after", seconds)
            }));
        }
    });
    ui::name(&choice, "Lock after the screen turns off");
    locking.append(&ui::row("Lock after the screen turns off", None, &choice));
    let sleep = ui::switch(config::get_bool(&lock, "lock_on_sleep").unwrap_or(true), {
        let report = report.clone();
        move |on| {
            ui::kept(
                config::edit("lock", |document| {
                    config::set_in(document, "lock_on_sleep", on)
                }),
                &report,
            )
        }
    });
    ui::name(&sleep, "Lock the screen before the laptop sleeps");
    locking.append(&ui::row(
        "Lock before the laptop sleeps",
        Some("Sleeping from the lid, the power button or the timer"),
        &sleep,
    ));
    let shown = config::get_bool(&lock, "notification_text").unwrap_or(false);
    picture.set_text(shown);
    let texts = ui::switch(shown, {
        let (report, picture) = (report.clone(), picture.clone());
        move |on| {
            let kept = config::edit("lock", |document| {
                config::set_in(document, "notification_text", on)
            });
            if kept.is_ok() {
                picture.set_text(on);
            }
            ui::kept(kept, &report)
        }
    });
    ui::name(&texts, "Show notification text on the lock screen");
    locking.append(&ui::row(
        "Show notification text on the lock screen",
        None,
        &texts,
    ));
    let password = ui::button("Change password…", |button| {
        super::password::open(button.root().and_downcast::<gtk::Window>().as_ref())
    });
    locking.append(&ui::row("Password", None, &password));
    column.append(&ui::section("Lock screen", None, &locking));

    let protection = gtk::Box::new(gtk::Orientation::Vertical, column.spacing());
    privacy::sections(&protection, &status);
    column.append(&protection);
    ui::status_at_top(&column, &status);

    // The page is kept, so what is set elsewhere is read again each time it is shown.
    let mapped = Cell::new(false);
    page.connect_map({
        let (picture, fingerprints) = (picture.clone(), fingerprints.clone());
        move |_| {
            picture.tick();
            if mapped.replace(true) {
                // The service may not have answered the last time.
                if !fingerprints.enrolling.get() {
                    let fingerprints = fingerprints.clone();
                    glib::spawn_future_local(async move { fingerprints.connect().await });
                }
                ui::clear(&protection);
                privacy::sections(&protection, &status);
                if let Some(said) = &said {
                    said.set_label(&decided());
                }
            }
        }
    });
    let weak = page.downgrade();
    glib::timeout_add_seconds_local(10, move || {
        let Some(page) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if page.is_mapped() {
            picture.tick();
        }
        glib::ControlFlow::Continue
    });
    page.upcast()
}

fn decided() -> String {
    format!("{} decided", app_access::decided())
}

impl Fingerprints {
    fn new(
        status: gtk::Label,
        picture: Rc<Picture>,
        user: String,
        unlock: gtk::Box,
        sudo: gtk::Box,
    ) -> Rc<Self> {
        let group = ui::group();
        group.append(&unlock);
        group.append(&sudo);
        let add = ui::button("Add a fingerprint…", |_| {});
        add.set_sensitive(false);
        let fingerprints = Rc::new(Self {
            group,
            status,
            picture,
            add,
            unlock,
            sudo,
            rows: RefCell::default(),
            enrolled: RefCell::default(),
            unlocks: Cell::new(true),
            device: RefCell::default(),
            user,
            enrolling: Cell::default(),
            stage: Cell::default(),
        });
        fingerprints.add.connect_clicked({
            let fingerprints = fingerprints.clone();
            move |_| {
                if let Some(finger) = fingerprints.next_finger() {
                    let fingerprints = fingerprints.clone();
                    glib::spawn_future_local(async move { fingerprints.enroll(finger).await });
                }
            }
        });
        fingerprints
    }

    async fn connect(self: &Rc<Self>) {
        let connected = async {
            let connection = bus::system().await?;
            let path = ManagerProxy::new(&connection)
                .await?
                .get_default_device()
                .await?;
            DeviceProxy::builder(&connection).path(path).build().await
        };
        match connected.await {
            Ok(device) => {
                *self.device.borrow_mut() = Some(device);
                self.refresh().await;
            }
            Err(zbus::Error::MethodError(name, ..))
                if name.as_str() == "net.reactivated.Fprint.Error.NoSuchDevice" =>
            {
                self.unavailable("There’s no fingerprint sensor.", true)
            }
            Err(error) => self.unavailable(&bus::message(error, FPRINTD), false),
        }
    }

    /// The first finger that isn't enrolled.
    fn next_finger(&self) -> Option<&'static str> {
        let enrolled = self.enrolled.borrow();
        FINGERS
            .iter()
            .find(|(id, _)| !enrolled.iter().any(|finger| finger == id))
            .map(|(id, _)| *id)
    }

    /// Adds `row` under the fingers' rows, above the switches.
    fn put(&self, row: &impl IsA<gtk::Widget>) {
        let mut rows = self.rows.borrow_mut();
        self.group.insert_child_after(row, rows.last());
        rows.push(row.clone().upcast());
    }

    fn clear_rows(&self) {
        for row in self.rows.take() {
            self.group.remove(&row);
        }
    }

    fn face(&self) {
        let fingers = self.enrolled.borrow().len();
        self.picture
            .set_face(shows_finger(fingers, self.unlocks.get()));
    }

    /// No list of fingers: says why. With no sensor, what needs one goes, though the sudo switch stays while it is on,
    /// so that it can be turned off. When the service only didn't answer, what is set in files stays.
    fn unavailable(&self, text: &str, no_sensor: bool) {
        self.clear_rows();
        self.enrolled.take();
        let label = ui::note(text);
        label.add_css_class("unavailable");
        label.set_wrap(true);
        label.set_xalign(0.5);
        self.put(&label);
        self.add.set_sensitive(false);
        self.add.set_visible(!no_sensor);
        self.unlock.set_visible(!no_sensor);
        self.sudo.set_visible(!no_sensor || sudo_on());
        self.face();
    }

    /// Lists the enrolled fingers.
    async fn refresh(self: &Rc<Self>) {
        let Some(device) = self.device.borrow().clone() else {
            return;
        };
        let enrolled = match device.list_enrolled_fingers(&self.user).await {
            Ok(fingers) => fingers,
            Err(zbus::Error::MethodError(name, ..))
                if name.as_str() == "net.reactivated.Fprint.Error.NoEnrolledPrints" =>
            {
                Vec::new()
            }
            Err(error) => {
                self.unavailable(&bus::message(error, FPRINTD), false);
                return;
            }
        };
        self.clear_rows();
        for finger in &enrolled {
            self.put(&self.finger_row(finger));
        }
        self.enrolled.replace(enrolled);
        self.add.set_visible(true);
        self.unlock.set_visible(true);
        self.sudo.set_visible(true);
        self.add
            .set_sensitive(self.next_finger().is_some() && !self.enrolling.get());
        self.face();
    }

    /// An enrolled finger, with its Delete button.
    fn finger_row(self: &Rc<Self>, finger: &str) -> gtk::Box {
        let name = label(finger);
        let fingerprints = self.clone();
        let finger = finger.to_owned();
        let called = name.clone();
        let delete = ui::button("Delete", move |button| {
            let (fingerprints, finger) = (fingerprints.clone(), finger.clone());
            privileged::confirm(
                button,
                &format!("Delete {called}?"),
                "That finger no longer unlocks the screen or sudo. You can add it again.",
                "Delete",
                move || {
                    glib::spawn_future_local(async move { fingerprints.delete(&finger).await });
                },
            );
        });
        ui::name(&delete, &format!("Delete {name}"));
        ui::item(&tile(), &name, None, Some(delete.upcast_ref()))
    }

    fn report(&self, error: Option<String>) {
        self.status.set_visible(error.is_some());
        if let Some(error) = error {
            self.status.set_label(&error);
        }
    }

    async fn delete(self: &Rc<Self>, finger: &str) {
        let Some(device) = self.device.borrow().clone() else {
            return;
        };
        let deleted = async {
            device.claim(&self.user).await?;
            let result = device.delete_enrolled_finger(finger).await;
            let _ = device.release().await;
            result
        };
        self.report(
            deleted
                .await
                .err()
                .map(|error| bus::message(error, FPRINTD)),
        );
        self.refresh().await;
    }

    /// Enrols `finger`, showing each stage, until it's done, fails or is cancelled.
    async fn enroll(self: &Rc<Self>, finger: &'static str) {
        let Some(device) = self.device.borrow().clone() else {
            return;
        };
        if self.enrolling.replace(true) {
            return;
        }
        self.add.set_sensitive(false);
        let problem = self.enrol_on(&device, finger).await;
        self.enrolling.set(false);
        self.report(problem);
        self.refresh().await;
    }

    /// What went wrong, if anything did.
    async fn enrol_on(&self, device: &DeviceProxy<'static>, finger: &str) -> Option<String> {
        let said = |error| Some(bus::message(error, FPRINTD));
        if let Err(error) = device.claim(&self.user).await {
            return said(error);
        }
        let stages = device.num_enroll_stages().await.unwrap_or(-1);
        self.stage.set((0, stages));
        let mut statuses = match device.receive_enroll_status().await {
            Ok(statuses) => statuses,
            Err(error) => {
                let _ = device.release().await;
                return said(error);
            }
        };
        if let Err(error) = device.enroll_start(finger).await {
            let _ = device.release().await;
            return said(error);
        }
        self.report(None);
        let (cancel, cancelled) = async_channel::bounded(1);
        self.show_enrolling(finger, cancel);
        let mut problem = None;
        let mut added = false;
        loop {
            let status = match futures_util::future::select(
                statuses.next(),
                std::pin::pin!(cancelled.recv()),
            )
            .await
            {
                futures_util::future::Either::Left((Some(status), _)) => status,
                _ => break,
            };
            let Ok(args) = status.args() else { continue };
            let (result, done) = (args.result.to_owned(), args.done);
            let (mut step, total) = self.stage.get();
            if result == "enroll-stage-passed" {
                step += 1;
                self.stage.set((step, total));
            }
            if done {
                added = result == "enroll-completed";
                if !added {
                    problem = hint(&result).map(str::to_owned);
                }
                break;
            }
            self.picture.touched(step, total, hint(&result));
        }
        let _ = device.enroll_stop().await;
        let _ = device.release().await;
        if added {
            self.picture.enrolled(&label(finger), self.unlocks.get());
        } else {
            self.picture.rest();
        }
        problem
    }

    /// The finger being added: a row of its own with Cancel, and the pad in the picture's place.
    fn show_enrolling(&self, finger: &str, cancel: async_channel::Sender<()>) {
        let name = label(finger);
        let stop = {
            let cancel = cancel.clone();
            move || {
                let _ = cancel.try_send(());
            }
        };
        let button = ui::button("Cancel", move |_| {
            let _ = cancel.try_send(());
        });
        ui::name(&button, &format!("Cancel adding {name}"));
        let row = ui::item(
            &tile(),
            &name,
            Some("Touch the sensor"),
            Some(button.upcast_ref()),
        );
        row.add_css_class("enrolling");
        self.put(&row);
        self.picture.enrol(self.stage.get().1, stop);
    }
}

/// A finger's tile.
fn tile() -> gtk::DrawingArea {
    ui::tile(32, |palette| &palette.sys_pink, GLYPH)
}

/// What to do about a touch that didn't count, or why the finger couldn't be added.
fn hint(result: &str) -> Option<&'static str> {
    match result {
        "enroll-stage-passed" | "enroll-completed" => None,
        "enroll-retry-scan" => Some("Didn’t catch that. Touch the sensor again"),
        "enroll-swipe-too-short" => Some("Too short. Touch the sensor again"),
        "enroll-finger-not-centered" => Some("Put your finger in the middle of the sensor"),
        "enroll-remove-and-retry" => Some("Lift your finger and touch again"),
        "enroll-duplicate" => Some("That finger is already enrolled"),
        "enroll-data-full" => Some("The sensor has no room for another fingerprint"),
        "enroll-disconnected" => Some("The sensor was disconnected"),
        _ => Some("The sensor couldn’t enrol that finger"),
    }
}

/// "right-index-finger" as "Right index finger".
fn label(finger: &str) -> String {
    FINGERS
        .iter()
        .find(|(id, _)| *id == finger)
        .map(|(_, name)| name.to_string())
        .unwrap_or_else(|| finger.replace('-', " "))
}

/// Whether `/etc/pam.d/autark-fingerprint` lets a fingerprint through.
fn sudo_on() -> bool {
    std::fs::read_to_string(SUDO_FILE).is_ok_and(|text| {
        text.lines()
            .any(|line| !line.trim_start().starts_with('#') && line.contains("pam_fprintd.so"))
    })
}

/// The sudo switch: flipping it asks for the password, then runs the helper through sudo.
fn sudo_switch(report: impl Fn(Result<(), String>) + Clone + 'static) -> gtk::Switch {
    let switch = gtk::Switch::new();
    switch.set_active(sudo_on());
    switch.set_valign(gtk::Align::Center);
    ui::name(&switch, "Use a fingerprint for sudo");
    if !std::path::Path::new(HELPER).exists() {
        switch.set_sensitive(false);
        switch.set_tooltip_text(Some("autark-fingerprint-sudo isn’t installed"));
    }
    let asking = Rc::new(Cell::new(false));
    switch.connect_state_set(move |switch, on| {
        if asking.get() {
            return glib::Propagation::Stop;
        }
        asking.set(true);
        let (switch, asking, report) = (switch.clone(), asking.clone(), report.clone());
        privileged::ask_password(
            switch.root().and_downcast::<gtk::Window>().as_ref(),
            "change how sudo checks who you are",
            move |password| {
                let (switch, asking, report) = (switch.clone(), asking.clone(), report.clone());
                glib::spawn_future_local(async move {
                    let result = match password {
                        Some(password) => run_helper(on, password).await,
                        None => Ok(()),
                    };
                    report(result);
                    // The switch shows what the file says now, whatever happened.
                    switch.set_state(sudo_on());
                    switch.set_active(sudo_on());
                    asking.set(false);
                });
            },
        );
        glib::Propagation::Stop
    });
    switch
}

/// A `lock_after` the drop-down doesn't list, in words: "After 2 minutes", "After 90 seconds".
fn after_words(seconds: i64) -> String {
    match seconds {
        ..0 => "Never".to_owned(),
        60 => "After 1 minute".to_owned(),
        seconds if seconds % 60 == 0 => format!("After {} minutes", seconds / 60),
        seconds => format!("After {seconds} seconds"),
    }
}

async fn run_helper(on: bool, password: Zeroizing<String>) -> Result<(), String> {
    match privileged::sudo(
        HELPER,
        vec![if on { "on" } else { "off" }.to_owned()],
        password,
        None,
    )
    .await
    {
        Ok(_) => Ok(()),
        Err(privileged::Failure::Password) => Err("That password isn’t right.".to_owned()),
        Err(privileged::Failure::Other(text)) => Err(text),
    }
}

#[cfg(test)]
mod tests {
    use super::super::system::find;
    use super::picture::ridges;
    use super::*;
    use crate::ui::tests::settle;

    #[test]
    fn a_lock_delay_that_is_not_listed_is_said_in_words() {
        assert_eq!(after_words(120), "After 2 minutes");
        assert_eq!(after_words(90), "After 90 seconds");
        assert_eq!(after_words(60), "After 1 minute");
    }

    #[test]
    fn the_ridges_fill_with_the_touches() {
        let filled = [(0, 8), (3, 8), (6, 8), (8, 8), (2, -1)].map(|(done, of)| ridges(done, of));
        assert_eq!(filled, [0, 2, 4, 6, 0]);
    }

    #[test]
    fn a_finger_is_shown_only_when_one_would_open_the_lock() {
        assert!(shows_finger(1, true));
        assert!(!shows_finger(0, true));
        assert!(!shows_finger(1, false));
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_picture_follows_the_fingerprint_being_added() {
        gtk::init().expect("a display");
        let picture = Picture::new("AF", "Ada Fernway");
        let said = |name: &str| {
            find(picture.frame.upcast_ref(), name)
                .and_downcast::<gtk::Label>()
                .map(|label| label.label().to_string())
                .unwrap_or_default()
        };
        let both = || [said("lock:title"), said("lock:count")];
        picture.enrol(8, || ());
        assert_eq!(both(), ["Touch the sensor", "0 of 8"]);
        picture.touched(1, 8, None);
        assert_eq!(both(), ["Touch the sensor again", "1 of 8"]);
        let missed = "Didn’t catch that. Touch the sensor again";
        picture.touched(1, 8, Some(missed));
        assert_eq!(both(), [missed, "1 of 8"]);
        picture.enrolled("Left index finger", true);
        assert_eq!(said("lock:title"), "Left index finger");
        assert_eq!(said("lock:line"), "Unlocks the screen from now on.");
        // With unlocking by finger off, it opens nothing yet.
        picture.enrolled("Left thumb", false);
        assert_eq!(said("lock:line"), "Added.");
    }

    fn throwaway_home() -> String {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        home
    }

    fn unlock_switch(page: &gtk::Widget) -> (gtk::Widget, gtk::Switch) {
        let row = crate::window::find_row(page, "Unlock the screen with a fingerprint")
            .expect("the row");
        let switch = row.last_child().and_downcast().expect("its switch");
        (row, switch)
    }

    #[test]
    #[ignore = "needs a display, a throwaway HOME and a private bus"]
    fn a_choice_that_cannot_be_saved_puts_the_unlock_switch_back() {
        let folder = format!("{}/.config/autark", throwaway_home());
        std::fs::create_dir_all(&folder).expect("made");
        std::fs::write(format!("{folder}/lock.toml"), "fingerprint = = true\n").expect("written");
        gtk::init().expect("a display");
        let page = build();
        settle(600);
        let (_, switch) = unlock_switch(&page);
        assert!(switch.is_active());
        switch.set_active(false);
        settle(200);
        assert!(switch.is_active(), "back as it was");
    }

    struct FakeManager;

    #[zbus::interface(name = "net.reactivated.Fprint.Manager")]
    impl FakeManager {
        fn get_default_device(&self) -> zbus::ObjectPath<'static> {
            zbus::ObjectPath::from_static_str_unchecked("/net/reactivated/Fprint/Device/0")
        }
    }

    struct FakeDevice;

    #[zbus::interface(name = "net.reactivated.Fprint.Device")]
    impl FakeDevice {
        fn list_enrolled_fingers(&self, _username: &str) -> Vec<&str> {
            vec!["right-index-finger"]
        }
    }

    /// A fingerprint service on the test's private system bus, until it is dropped.
    fn fingerprint_service() -> zbus::Connection {
        let address = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap_or_default();
        assert!(address.starts_with("unix:path=/tmp/"), "not a private bus");
        zbus::block_on(async {
            let connection = zbus::connection::Builder::system().build().await?;
            let server = connection.object_server();
            server
                .at("/net/reactivated/Fprint/Manager", FakeManager)
                .await?;
            server
                .at("/net/reactivated/Fprint/Device/0", FakeDevice)
                .await?;
            connection.request_name("net.reactivated.Fprint").await?;
            zbus::Result::Ok(connection)
        })
        .expect("served")
    }

    fn add_button(widget: &gtk::Widget) -> Option<gtk::Button> {
        widget
            .clone()
            .downcast::<gtk::Button>()
            .ok()
            .filter(|button| button.label().as_deref() == Some("Add a fingerprint…"))
            .or_else(|| {
                std::iter::successors(widget.first_child(), |child| child.next_sibling())
                    .find_map(|child| add_button(&child))
            })
    }

    #[test]
    #[ignore = "needs a display, a throwaway HOME and a private bus"]
    fn a_service_that_did_not_answer_is_asked_again_when_the_page_shows() {
        throwaway_home();
        gtk::init().expect("a display");
        let window = gtk::Window::new();
        let page = build();
        window.set_child(Some(&page));
        window.present();
        settle(600);
        // Nothing answers: what can still be set stays.
        assert!(unlock_switch(&page).0.is_visible());
        let add = add_button(&page).expect("the button");
        assert!(add.is_visible() && !add.is_sensitive());
        let _service = fingerprint_service();
        window.set_visible(false);
        settle(100);
        window.present();
        settle(800);
        assert!(add.is_sensitive(), "a finger can be added");
        assert!(crate::window::find_row(&page, "Right index finger").is_some());
    }

    #[test]
    #[ignore = "needs a display, a throwaway HOME and a private bus"]
    fn one_page_holds_the_lock_and_what_protects_the_laptop() {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        gtk::init().expect("a display");
        let page = build();
        settle(600);
        let row = |name: &str| crate::window::find_row(&page, name);
        for name in [
            "Firewall",
            "Announce this laptop's name",
            "Mute the microphone",
        ] {
            assert!(row(name).is_some(), "no {name}");
        }
        assert!(
            row("Lock screen and fingerprints").is_none(),
            "no Open… row"
        );
        assert!(find(&page, "lock:app-access").is_some());
        // Nothing answers for fprintd here: what is set in a file stays.
        let unlock = row("Unlock the screen with a fingerprint").expect("the row");
        assert!(unlock.is_visible());
        // The card in the picture shows the text once it is let to.
        let text = find(&page, "lock:card-text").expect("the card's text");
        assert!(!text.is_visible());
        row("Show notification text on the lock screen")
            .and_then(|row| row.last_child())
            .and_downcast::<gtk::Switch>()
            .expect("its switch")
            .set_active(true);
        settle(100);
        assert!(text.is_visible());
    }

    #[test]
    fn fingers_are_named() {
        assert_eq!(label("left-thumb"), "Left thumb");
        assert_eq!(label("some-new-finger"), "some new finger");
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn deleting_a_fingerprint_asks_first() {
        gtk::init().expect("a display");
        let fingerprints = Fingerprints::new(
            ui::note(""),
            Rc::new(Picture::new("", "")),
            "someone".to_owned(),
            gtk::Box::new(gtk::Orientation::Horizontal, 0),
            gtk::Box::new(gtk::Orientation::Horizontal, 0),
        );
        let row = fingerprints.finger_row("left-thumb");
        row.last_child()
            .and_downcast::<gtk::Button>()
            .expect("Delete")
            .emit_clicked();
        let (title, ..) = crate::privileged::take_question().expect("a question");
        assert_eq!(title, "Delete Left thumb?");
    }
}
