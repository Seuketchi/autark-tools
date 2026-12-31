//! Lock screen using `ext-session-lock` and PAM.
//!
//! `autark-lock` locks every monitor now and exits once the right password is typed.
//! `autark-lock --daemon` stays running and locks on logind's request and before sleep.
//! If this process dies while locked, the compositor keeps the screen locked.

mod auth;
mod backdrop;
mod blur;
mod config;
mod daemon;
mod fingerprint;
mod frost;
mod getty;
mod nap;
mod notifications;
mod screen;

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use chrono::Local;
use gtk::prelude::*;
use gtk::{gio, glib};
use gtk4_session_lock::Instance;
use zeroize::Zeroizing;

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Power {
    fn reboot(&self, interactive: bool) -> zbus::Result<()>;
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
}

/// There is no lock: the exit is a failure. Only the word "held" says that another program holds the lock; without it
/// `--daemon` takes it that nothing is locked.
static REFUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Misses allowed before each further one makes the next try wait.
const FREE_MISSES: u32 = 5;

/// What the hint says after a check that didn't unlock: a wrong password, or PAM failing to check it at all.
fn miss_words(verdict: auth::Verdict) -> &'static str {
    match verdict {
        auth::Verdict::Slept => "The laptop was asleep. Type it again",
        auth::Verdict::Broken => "Couldn't check the password. Try again",
        _ => "Wrong password. Try again",
    }
}

/// How long the password field stays closed after `misses` wrong passwords in a row: nothing for the first five, then
/// 30 seconds, doubling with each miss up to five minutes.
fn wait_after(misses: u32) -> Option<Duration> {
    let over = misses.checked_sub(FREE_MISSES)?;
    Some(Duration::from_secs((30u64 << over.min(4)).min(300)))
}

fn main() -> glib::ExitCode {
    let config: config::Lock = autark_common::config::load("lock");
    if std::env::args().any(|arg| arg == "--daemon") {
        let Some(_only) = daemon::only_daemon() else {
            eprintln!("lock: another lock daemon is running");
            return glib::ExitCode::SUCCESS;
        };
        if let Err(err) = glib::MainContext::default().block_on(daemon::run(config.lock_on_sleep)) {
            eprintln!("lock: {err}");
            return glib::ExitCode::FAILURE;
        }
        return glib::ExitCode::SUCCESS;
    }
    // Locking with no PAM service would leave no way back in.
    if !Path::new("/etc/pam.d").join(&config.pam_service).exists() {
        eprintln!(
            "lock: not locking: /etc/pam.d/{} doesn't exist, so no password could unlock",
            config.pam_service
        );
        return glib::ExitCode::FAILURE;
    }

    let app = gtk::Application::builder()
        .application_id("org.autark.Lock")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(|_| load_css());
    let config = Rc::new(config);
    app.connect_activate(move |app| start(app, config.clone()));
    let code = app.run_with_args(&[] as &[&str]);
    if REFUSED.load(std::sync::atomic::Ordering::Relaxed) {
        return glib::ExitCode::FAILURE;
    }
    code
}

/// Who is unlocking: the login name, and how to greet them.
struct User {
    name: String,
    display_name: String,
    avatar: Option<String>,
}

impl User {
    fn current() -> Self {
        let name = std::env::var("USER").unwrap_or_default();
        // The comment field of /etc/passwd holds the full name, before any commas.
        let display_name = std::fs::read_to_string("/etc/passwd")
            .unwrap_or_default()
            .lines()
            .map(|line| line.split(':').collect::<Vec<_>>())
            .find(|fields| fields.first() == Some(&name.as_str()))
            .and_then(|fields| {
                fields
                    .get(4)
                    .map(|gecos| gecos.split(',').next().unwrap_or("").to_owned())
            })
            .filter(|full| !full.is_empty())
            .unwrap_or_else(|| name.clone());
        let avatar = Some(format!("/var/lib/AccountsService/icons/{name}"))
            .filter(|path| Path::new(path).is_file());
        Self {
            name,
            display_name,
            avatar,
        }
    }
}

struct Lock {
    instance: Instance,
    config: Rc<config::Lock>,
    user: User,
    /// A password check is running; further attempts wait for it.
    checking: Cell<bool>,
    /// Wrong passwords in a row.
    misses: Cell<u32>,
    /// Every monitor's hint line, and what it says when nothing is happening.
    hints: RefCell<Vec<gtk::Label>>,
    idle_hint: RefCell<&'static str>,
    /// Every monitor's notification list, and what they show.
    notifications: RefCell<Vec<gtk::Box>>,
    groups: RefCell<Vec<notifications::Group>>,
}

const PASSWORD_HINT: &str = "Type your password to unlock";
const FINGERPRINT_HINT: &str = "Touch the fingerprint sensor or type your password";

impl Lock {
    fn hint(&self, text: &str) {
        for hint in self.hints.borrow().iter() {
            hint.set_label(text);
        }
    }
}

fn start(app: &gtk::Application, config: Rc<config::Lock>) {
    let hold = app.hold();
    let instance = Instance::new();
    instance.connect_locked(|_| {
        // `--daemon` waits for this line before letting the laptop sleep.
        println!("locked");
        let _ = std::io::stdout().flush();
    });
    // Whether the compositor was asked to lock. Only then does a lock that fails mean that another program holds it: the
    // library also fails one it never sent, such as when it was loaded after libwayland-client.
    let asked = Rc::new(Cell::new(false));
    instance.connect_failed({
        let (app, asked) = (app.clone(), asked.clone());
        move |_| not_locked(&app, asked.get())
    });
    instance.connect_unlocked({
        let app = app.clone();
        move |_| {
            let _ = &hold;
            // `--daemon` takes an end after this line as normal, and any other end as a crash to recover from.
            println!("unlocked");
            let _ = std::io::stdout().flush();
            app.quit();
        }
    });
    let lock = Rc::new(Lock {
        instance: instance.clone(),
        config,
        user: User::current(),
        checking: Cell::new(false),
        misses: Cell::new(0),
        hints: RefCell::default(),
        idle_hint: RefCell::new(PASSWORD_HINT),
        notifications: RefCell::default(),
        groups: RefCell::default(),
    });
    instance.connect_monitor({
        let (app, lock, asked) = (app.clone(), lock.clone(), asked.clone());
        move |instance, monitor| {
            // The library names the monitors only once the request is sent, and the refusal can arrive while a window is
            // being put on one.
            asked.set(true);
            let window = window(&app, &lock);
            instance.assign_window_to_monitor(&window, monitor);
        }
    });
    // Checked first, to say it plainly.
    if !gtk4_session_lock::is_supported() {
        eprintln!("lock: the compositor doesn't support ext-session-lock");
        REFUSED.store(true, std::sync::atomic::Ordering::Relaxed);
        app.quit();
        return;
    }
    if !instance.lock() {
        not_locked(app, asked.get());
        return;
    }
    // With no monitor none was named, and the request was sent all the same.
    asked.set(true);
    glib::spawn_future_local({
        let lock = lock.clone();
        async move {
            let result = notifications::watch(|groups| {
                // The same set again (notifyd says it changed for its own reasons) is left as drawn: rebuilding every
                // card made the screen flicker.
                if *lock.groups.borrow() == groups {
                    return;
                }
                for list in lock.notifications.borrow().iter() {
                    notifications::fill(list, &groups, lock.config.notification_text);
                }
                *lock.groups.borrow_mut() = groups;
            })
            .await;
            if let Err(err) = result {
                eprintln!("lock: notifications: {err}");
            }
        }
    });
    if lock.config.fingerprint {
        glib::spawn_future_local(async move {
            let user = lock.user.name.clone();
            let result = fingerprint::watch(&user, |event| match event {
                fingerprint::Event::Ready => {
                    *lock.idle_hint.borrow_mut() = FINGERPRINT_HINT;
                    lock.hint(FINGERPRINT_HINT);
                }
                fingerprint::Event::Matched => lock.instance.unlock(),
                fingerprint::Event::Slept => {
                    lock.hint("The laptop was asleep. Touch the sensor again")
                }
                fingerprint::Event::NotRecognised => {
                    lock.hint("Fingerprint not recognised. Try again")
                }
                fingerprint::Event::Gone => {
                    *lock.idle_hint.borrow_mut() = PASSWORD_HINT;
                    lock.hint(PASSWORD_HINT);
                }
                fingerprint::Event::GaveUp => {
                    *lock.idle_hint.borrow_mut() = PASSWORD_HINT;
                    lock.hint("Fingerprint unavailable. Type your password");
                }
            })
            .await;
            if let Err(err) = result {
                eprintln!("lock: fingerprint: {err}");
            }
        });
    }
}

/// The lock failed. If the compositor was `asked`, it refused because another program holds the lock; if not, nothing says
/// that the screen is locked. The signal and what `lock` returns may both bring us here, and it is said once.
fn not_locked(app: &gtk::Application, asked: bool) {
    if !REFUSED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        if asked {
            // `--daemon` waits for a lock that is held, and ends the session for want of one.
            println!("held");
            let _ = std::io::stdout().flush();
            eprintln!("lock: the compositor refused to lock: another lock screen holds the lock");
        } else {
            eprintln!("lock: not locked: the compositor was never asked for the lock");
        }
    }
    app.quit();
}

/// One monitor's lock screen: date and time, notifications, the user, the password field, and power buttons.
fn window(_app: &gtk::Application, lock: &Rc<Lock>) -> gtk::Window {
    let date = gtk::Label::new(None);
    date.add_css_class("date");
    let time = gtk::Label::new(None);
    time.add_css_class("time");
    tick(date.downgrade(), time.downgrade());
    let clock = gtk::Box::new(gtk::Orientation::Vertical, 6);
    clock.add_css_class("clock");
    clock.set_halign(gtk::Align::Center);
    clock.append(&date);
    clock.append(&time);
    let notifications = gtk::Box::new(gtk::Orientation::Vertical, 8);
    notifications.add_css_class("notifications");
    notifications.set_halign(gtk::Align::Center);
    notifications::fill(
        &notifications,
        &lock.groups.borrow(),
        lock.config.notification_text,
    );
    lock.notifications.borrow_mut().push(notifications.clone());
    // Between the clock and the form, taking only the room left: on a short screen the cards that
    // don't fit are left out rather than drawn over the form.
    let between = gtk::ScrolledWindow::builder()
        .child(&notifications)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::External)
        .propagate_natural_height(true)
        .vexpand(true)
        // Filling the room left (the cards still sit at the top), so its height is the room the cards may have, not
        // the height of the cards shown: else a card hidden once would never fit again.
        .valign(gtk::Align::Fill)
        .build();
    notifications::fit(&between, &notifications);

    let avatar: gtk::Widget = match &lock.user.avatar {
        Some(path) => {
            let picture = gtk::Picture::for_filename(path);
            picture.set_content_fit(gtk::ContentFit::Cover);
            picture.set_size_request(72, 72);
            // Clips the photo to the round avatar.
            picture.set_overflow(gtk::Overflow::Hidden);
            picture.upcast()
        }
        None => {
            let initial = lock
                .user
                .display_name
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string();
            gtk::Label::new(Some(&initial)).upcast()
        }
    };
    avatar.add_css_class("avatar");
    avatar.set_halign(gtk::Align::Center);
    let name = gtk::Label::new(Some(&lock.user.display_name));
    name.add_css_class("name");

    let entry = gtk::PasswordEntry::builder()
        .placeholder_text("Password")
        .hexpand(true)
        .build();
    let submit = gtk::Button::from_icon_name("go-next-symbolic");
    submit.add_css_class("submit");
    submit.set_tooltip_text(Some("Unlock"));
    let field = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    field.add_css_class("field");
    field.set_halign(gtk::Align::Center);
    field.append(&entry);
    field.append(&submit);
    let hint = gtk::Label::new(Some(*lock.idle_hint.borrow()));
    hint.add_css_class("hint");
    lock.hints.borrow_mut().push(hint.clone());

    let form = gtk::Box::new(gtk::Orientation::Vertical, 14);
    form.add_css_class("form");
    form.set_halign(gtk::Align::Center);
    form.append(&avatar);
    form.append(&name);
    form.append(&field);
    form.append(&hint);

    let power = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    power.add_css_class("power");
    power.set_halign(gtk::Align::End);
    power.set_valign(gtk::Align::End);
    for (icon, label, action) in [
        ("weather-clear-night-symbolic", "Sleep", PowerAction::Sleep),
        ("system-reboot-symbolic", "Restart", PowerAction::Restart),
        (
            "system-shutdown-symbolic",
            "Shut down",
            PowerAction::ShutDown,
        ),
    ] {
        let button = gtk::Button::from_icon_name(icon);
        button.set_tooltip_text(Some(label));
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        let hint = hint.clone();
        let idle_hint = lock.clone();
        button.connect_clicked(move |button| {
            // Restart and shut down lose whatever is open, so the first click only asks.
            if action != PowerAction::Sleep && !button.has_css_class("confirm") {
                button.add_css_class("confirm");
                hint.set_label(&format!("Click {} again to confirm", label.to_lowercase()));
                let (button, hint, lock) =
                    (button.downgrade(), hint.downgrade(), idle_hint.clone());
                glib::timeout_add_local_once(Duration::from_secs(4), move || {
                    if let Some(button) = button.upgrade() {
                        button.remove_css_class("confirm");
                    }
                    if let Some(hint) = hint.upgrade() {
                        hint.set_label(*lock.idle_hint.borrow());
                    }
                });
                return;
            }
            button.remove_css_class("confirm");
            glib::spawn_future_local(async move {
                let result = async {
                    let power = PowerProxy::new(&zbus::Connection::system().await?).await?;
                    match action {
                        PowerAction::Sleep => power.suspend(false).await,
                        PowerAction::Restart => power.reboot(false).await,
                        PowerAction::ShutDown => power.power_off(false).await,
                    }
                };
                if let Err(err) = result.await {
                    eprintln!("lock: {action:?}: {err}");
                }
            });
        });
        power.append(&button);
    }

    let overlay = gtk::Overlay::new();
    overlay.add_css_class("lock");
    let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
    backdrop.add_css_class("backdrop");
    overlay.set_child(Some(&backdrop));
    // Frost's blurred wallpaper, between the backdrop and the form. It is hidden under Linen.
    let wallpaper = backdrop::area();
    overlay.add_overlay(&wallpaper);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&clock);
    column.append(&between);
    column.append(&form);
    overlay.add_overlay(&column);
    overlay.add_overlay(&power);

    let unlock = {
        let (lock, entry, hint, field) = (lock.clone(), entry.clone(), hint.clone(), field.clone());
        move || {
            if lock.checking.replace(true) {
                return;
            }
            let password = Zeroizing::new(entry.text().to_string());
            entry.set_text("");
            entry.set_sensitive(false);
            hint.set_label("Checking…");
            let (lock, entry, hint, field) =
                (lock.clone(), entry.clone(), hint.clone(), field.clone());
            glib::spawn_future_local(async move {
                let user = lock.user.name.clone();
                let verdict = auth::check(lock.config.pam_service.clone(), user, password).await;
                if verdict == auth::Verdict::Right {
                    lock.misses.set(0);
                    lock.instance.unlock();
                    return;
                }
                // A right password that came too late is no miss.
                let miss = verdict != auth::Verdict::Slept;
                if miss {
                    lock.misses.set(lock.misses.get() + 1);
                    field.add_css_class("error");
                }
                if let Some(wait) = wait_after(lock.misses.get()).filter(|_| miss) {
                    // Too many misses: the field stays closed for a while, longer each time.
                    hint.set_label(&format!(
                        "Too many tries. Try again in {}",
                        wait_words(wait)
                    ));
                    let (lock, entry, hint) = (lock.clone(), entry.clone(), hint.clone());
                    glib::timeout_add_local_once(wait, move || {
                        hint.set_label(*lock.idle_hint.borrow());
                        entry.set_sensitive(true);
                        entry.grab_focus();
                        lock.checking.set(false);
                    });
                } else {
                    hint.set_label(miss_words(verdict));
                    entry.set_sensitive(true);
                    entry.grab_focus();
                    lock.checking.set(false);
                }
                glib::timeout_add_local_once(Duration::from_millis(600), move || {
                    field.remove_css_class("error")
                });
            });
        }
    };
    let unlock = Rc::new(unlock);
    entry.connect_activate({
        let unlock = unlock.clone();
        move |_| unlock()
    });
    submit.connect_clicked(move |_| unlock());

    // A plain Window, not an ApplicationWindow: GTK 4.22 crashes in gdk_wayland_toplevel_remove_from_session
    // when unlocking destroys an ApplicationWindow that sits on a session-lock surface.
    let window = gtk::Window::new();
    window.add_css_class("lock-window");
    window.set_child(Some(&overlay));
    // The look: the `frost` class, the blurred wallpaper, and Inter Display on the clock, only while the look is Frost.
    frost::follow(&window, {
        let (wallpaper, time) = (wallpaper.downgrade(), time.downgrade());
        move |frost| {
            if let Some(wallpaper) = wallpaper.upgrade() {
                wallpaper.set_visible(frost);
            }
            if let Some(time) = time.upgrade()
                && time.has_css_class(frost::DISPLAY) != frost
            {
                if frost {
                    time.add_css_class(frost::DISPLAY);
                } else {
                    time.remove_css_class(frost::DISPLAY);
                }
            }
        }
    });
    window.connect_map(move |_| {
        entry.grab_focus();
    });
    window
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PowerAction {
    Sleep,
    Restart,
    ShutDown,
}

/// "30 seconds", "1 minute", "5 minutes".
fn wait_words(wait: Duration) -> String {
    match wait.as_secs() {
        seconds @ ..60 => format!("{seconds} seconds"),
        60..120 => "1 minute".to_owned(),
        seconds => format!("{} minutes", seconds / 60),
    }
}

/// Updates the date and time on the minute while the labels exist.
fn tick(date: glib::WeakRef<gtk::Label>, time: glib::WeakRef<gtk::Label>) {
    let (Some(date_label), Some(time_label)) = (date.upgrade(), time.upgrade()) else {
        return;
    };
    let now = Local::now();
    date_label.set_label(&now.format("%A, %-d %B").to_string());
    time_label.set_label(
        &now.format(autark_common::hours::pattern(autark_common::hours::twelve()))
            .to_string(),
    );
    let wait = Duration::from_secs((60 - now.timestamp() % 60) as u64)
        .saturating_sub(Duration::from_nanos(now.timestamp_subsec_nanos().into()));
    glib::timeout_add_local_once(wait, move || tick(date, time));
}

fn load_css() {
    autark_common::theme::install(include_str!("lock.css"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_passwords_wait_longer_after_five() {
        for misses in 0..FREE_MISSES {
            assert_eq!(wait_after(misses), None, "{misses}");
        }
        assert_eq!(wait_after(5), Some(Duration::from_secs(30)));
        assert_eq!(wait_after(6), Some(Duration::from_secs(60)));
        assert_eq!(wait_after(8), Some(Duration::from_secs(240)));
        assert_eq!(wait_after(9), Some(Duration::from_secs(300)));
        assert_eq!(wait_after(100), Some(Duration::from_secs(300)));
        assert_eq!(wait_words(Duration::from_secs(30)), "30 seconds");
        assert_eq!(wait_words(Duration::from_secs(60)), "1 minute");
        assert_eq!(wait_words(Duration::from_secs(300)), "5 minutes");
    }
}
