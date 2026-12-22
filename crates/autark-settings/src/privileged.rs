//! Asking for your password and running the root helper (`autark-settings-helper`) through `sudo`, the way the
//! fingerprint-for-sudo switch always has. The password is kept in memory for five minutes after it's accepted, so a few
//! changes in a row ask once, and never written anywhere. The helper does only what its verbs say and checks every
//! argument; see `bin/autark-settings-helper.rs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use zeroize::Zeroizing;

use crate::ui;

pub const HELPER: &str = "/usr/libexec/autark/autark-settings-helper";
const REMEMBER: Duration = Duration::from_secs(300);
const SETUP: &str = "sudo isn't set up to run Settings' helper yet. Once, in a root shell: su -c 'sh ~/autark-tools/crates/autark-settings/data/install-helper.sh'";

/// What the password dialog's buttons send: the password typed, or nothing for Cancel.
type Answer = Rc<dyn Fn(Option<Zeroizing<String>>)>;

/// Where a run's result goes, shared so that a password prompt and its retry both reach the same callback.
type Done = Rc<RefCell<Option<Box<dyn FnOnce(Result<String, String>)>>>>;

thread_local! {
    static PASSWORD: RefCell<Option<(Zeroizing<String>, Instant)>> = const { RefCell::new(None) };
}

pub fn installed() -> bool {
    #[cfg(test)]
    if FAKE.with_borrow(Option::is_none) {
        return false;
    }
    #[cfg(test)]
    return true;
    #[cfg(not(test))]
    std::path::Path::new(HELPER).exists()
}

/// In tests, what the helper answers in place of `sudo`: given its arguments and the password typed.
#[cfg(test)]
type Fake = Box<dyn Fn(&[String], &str) -> Result<String, Failure>>;

#[cfg(test)]
thread_local! {
    static FAKE: RefCell<Option<Fake>> = const { RefCell::new(None) };
}

/// Has the helper answer with `fake` from now on in this thread's tests, and forgets any remembered password.
#[cfg(test)]
pub fn fake_helper(fake: impl Fn(&[String], &str) -> Result<String, Failure> + 'static) {
    FAKE.with_borrow_mut(|slot| *slot = Some(Box::new(fake)));
    forget();
}

/// The helper run with `args`, through `sudo` (or, in tests, the fake).
async fn helper(
    args: Vec<String>,
    password: Zeroizing<String>,
    more: Option<Zeroizing<String>>,
) -> Result<String, Failure> {
    #[cfg(test)]
    if let Some(answer) = FAKE.with_borrow(|fake| fake.as_ref().map(|fake| fake(&args, &password)))
    {
        let _ = more;
        return answer;
    }
    sudo(HELPER, args, password, more).await
}

fn remembered() -> Option<Zeroizing<String>> {
    PASSWORD.with_borrow(|slot| {
        slot.as_ref()
            .filter(|(_, when)| when.elapsed() < REMEMBER)
            .map(|(password, _)| password.clone())
    })
}

fn remember(password: &Zeroizing<String>) {
    PASSWORD.with_borrow_mut(|slot| *slot = Some((password.clone(), Instant::now())));
}

fn forget() {
    PASSWORD.with_borrow_mut(|slot| *slot = None);
}

/// Runs the helper with `args`; `more` is extra input for it (a new password), after the line sudo reads. `done` gets the
/// helper's output, or why it failed. Asks for the password unless one was accepted in the last five minutes.
pub fn run(
    parent: Option<&gtk::Window>,
    reason: &str,
    args: Vec<String>,
    more: Option<Zeroizing<String>>,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    if !installed() {
        done(Err(SETUP.to_owned()));
        return;
    }
    let done: Done = Rc::new(RefCell::new(Some(Box::new(done))));
    attempt(
        parent.cloned(),
        reason.to_owned(),
        args,
        more,
        done,
        remembered(),
    );
}

fn attempt(
    parent: Option<gtk::Window>,
    reason: String,
    args: Vec<String>,
    more: Option<Zeroizing<String>>,
    done: Done,
    known: Option<Zeroizing<String>>,
) {
    let finish = Rc::new(move |result: Result<String, String>| {
        if let Some(done) = done.borrow_mut().take() {
            done(result);
        }
    });
    match known {
        Some(password) => {
            glib::spawn_future_local(async move {
                match helper(args.clone(), password.clone(), more.clone()).await {
                    Ok(text) => {
                        remember(&password);
                        finish(Ok(text));
                    }
                    Err(Failure::Password) => {
                        // It changed, or the five minutes were a guess: ask again.
                        forget();
                        let finish = finish.clone();
                        attempt(
                            parent,
                            reason,
                            args,
                            more,
                            Rc::new(RefCell::new(Some(Box::new(move |result| finish(result))))),
                            None,
                        );
                    }
                    Err(Failure::Other(text)) => finish(Err(text)),
                }
            });
        }
        None => {
            // A wrong password keeps the box open and says so there, for another try.
            prompt(parent.as_ref(), &reason, move |password, asked| {
                let Some(password) = password else {
                    finish(Err("Cancelled.".to_owned()));
                    return;
                };
                let (finish, args, more) = (finish.clone(), args.clone(), more.clone());
                glib::spawn_future_local(async move {
                    match helper(args, password.clone(), more).await {
                        Ok(text) => {
                            remember(&password);
                            asked.close();
                            finish(Ok(text));
                        }
                        Err(Failure::Password) => {
                            asked.wrong("That password isn’t right. Try again.")
                        }
                        Err(Failure::Other(text)) => {
                            asked.close();
                            finish(Err(text));
                        }
                    }
                });
            });
        }
    }
}

/// Runs the helper for a control: `status` shows what went wrong (or hides), and `after` gets the helper's output on success.
pub fn apply(
    from: &impl IsA<gtk::Widget>,
    reason: &str,
    args: &[&str],
    more: Option<Zeroizing<String>>,
    status: &gtk::Label,
    after: impl FnOnce(String) + 'static,
) {
    apply_or(from, reason, args, more, status, after, || {});
}

/// [`apply`], and `failed` runs when the change didn't go through (cancelled, refused or failed), so the control can
/// show its old value again (see [`ui::Slot::put_back`]).
pub fn apply_or(
    from: &impl IsA<gtk::Widget>,
    reason: &str,
    args: &[&str],
    more: Option<Zeroizing<String>>,
    status: &gtk::Label,
    after: impl FnOnce(String) + 'static,
    failed: impl FnOnce() + 'static,
) {
    let parent = from.root().and_downcast::<gtk::Window>();
    let status = status.clone();
    run(
        parent.as_ref(),
        reason,
        args.iter().map(|arg| (*arg).to_owned()).collect(),
        more,
        move |result| match result {
            Ok(text) => {
                status.set_visible(false);
                after(text);
            }
            Err(error) => {
                status.set_label(&error);
                status.set_visible(true);
                failed();
            }
        },
    );
}

pub enum Failure {
    Password,
    Other(String),
}

/// `sudo -S -k program args…`, the password on its first line of input and `more` on the next. The output is the
/// program's; on failure, the last thing it or sudo complained of.
pub async fn sudo(
    program: &str,
    args: Vec<String>,
    password: Zeroizing<String>,
    more: Option<Zeroizing<String>>,
) -> Result<String, Failure> {
    let (sender, receiver) = async_channel::bounded(1);
    let program = program.to_owned();
    std::thread::spawn(move || {
        use std::io::Write;
        let result = (|| {
            let mut child = std::process::Command::new("sudo")
                .args(["-S", "-k", "-p", "", &program])
                .args(&args)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .map_err(|error| Failure::Other(format!("sudo: {error}")))?;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(format!("{}\n", password.as_str()).as_bytes());
                if let Some(more) = more {
                    let _ = stdin.write_all(format!("{}\n", more.as_str()).as_bytes());
                }
            }
            let output = child
                .wait_with_output()
                .map_err(|error| Failure::Other(format!("sudo: {error}")))?;
            if output.status.success() {
                return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
            }
            let said = String::from_utf8_lossy(&output.stderr);
            if said.contains("incorrect password") || said.contains("try again") {
                return Err(Failure::Password);
            }
            if said.contains("expected host name")
                || said.contains("parse error")
                || said.contains("not in the sudoers")
                || said.contains("may not run sudo")
            {
                return Err(Failure::Other(format!(
                    "{SETUP} ({})",
                    said.lines()
                        .find(|line| !line.trim().is_empty())
                        .unwrap_or("")
                        .trim()
                )));
            }
            let last = said
                .lines()
                .rfind(|line| !line.trim().is_empty())
                .unwrap_or("")
                .trim();
            Err(Failure::Other(
                last.trim_start_matches("autark-settings-helper: ")
                    .to_owned(),
            ))
        })();
        let _ = sender.send_blocking(result);
    });
    receiver
        .recv()
        .await
        .unwrap_or_else(|_| Err(Failure::Other("sudo stopped unexpectedly.".to_owned())))
}

/// A small dialog for the password sudo needs; `answered` gets it, or nothing when cancelled. It closes on an answer.
pub fn ask_password(
    parent: Option<&gtk::Window>,
    reason: &str,
    answered: impl Fn(Option<Zeroizing<String>>) + 'static,
) {
    prompt(parent, reason, move |password, asked| {
        asked.close();
        answered(password);
    });
}

/// The open password dialog, for the one who asked: it closes when told, or says the password was wrong and waits
/// for another.
#[derive(Clone)]
pub struct Asked {
    window: glib::WeakRef<gtk::Window>,
    entry: glib::WeakRef<gtk::PasswordEntry>,
    go: glib::WeakRef<gtk::Button>,
    error: glib::WeakRef<gtk::Label>,
    over: Rc<Cell<bool>>,
}

impl Asked {
    pub fn close(&self) {
        self.over.set(true);
        if let Some(window) = self.window.upgrade() {
            window.close();
        }
    }

    /// Shows `text` in the dialog, empties the password and lets it be typed again.
    pub fn wrong(&self, text: &str) {
        if let Some(error) = self.error.upgrade() {
            error.set_label(text);
            error.set_visible(true);
        }
        if let Some(go) = self.go.upgrade() {
            go.set_sensitive(true);
        }
        if let Some(entry) = self.entry.upgrade() {
            entry.set_sensitive(true);
            entry.set_text("");
            entry.grab_focus();
        }
    }
}

#[cfg(test)]
thread_local! {
    /// The last dialog opened, and its password field, for the tests to answer.
    static OPEN: RefCell<Option<(Asked, Answer)>> = const { RefCell::new(None) };
}

/// In tests: types `password` into the open dialog and presses Continue, or presses Cancel; then lets it all run.
#[cfg(test)]
pub fn answer_prompt(password: Option<&str>) {
    let open = OPEN
        .with_borrow(|open| open.clone())
        .expect("a password dialog");
    (open.1)(password.map(|text| Zeroizing::new(text.to_owned())));
    let context = glib::MainContext::default();
    while context.iteration(false) {}
}

/// In tests: the open dialog's error line, if it shows one, and whether it's still open.
#[cfg(test)]
pub fn prompt_state() -> (Option<String>, bool) {
    OPEN.with_borrow(|open| {
        let Some((asked, _)) = open else {
            return (None, false);
        };
        let error = asked
            .error
            .upgrade()
            .filter(|error| error.is_visible())
            .map(|error| error.label().to_string());
        (
            error,
            asked
                .window
                .upgrade()
                .is_some_and(|window| window.is_visible()),
        )
    })
}

#[cfg(test)]
thread_local! {
    /// The last question [`confirm`] asked: its title, and its two buttons for the tests to press.
    static ASKED: RefCell<Option<(String, gtk::Button, gtk::Button)>> = const { RefCell::new(None) };
}

/// In tests: the question asked since the last call, as `(title, ok, cancel)`.
#[cfg(test)]
pub fn take_question() -> Option<(String, gtk::Button, gtk::Button)> {
    ASKED.with_borrow_mut(Option::take)
}

/// Asks before something is removed: `go` runs only when `ok` is pressed. Cancel, Escape and closing the window leave
/// everything as it was. It asks whether or not a password is remembered.
pub fn confirm(
    from: &impl IsA<gtk::Widget>,
    title: &str,
    body: &str,
    ok: &str,
    go: impl FnOnce() + 'static,
) {
    let parent = from.root().and_downcast::<gtk::Window>();
    let window = gtk::Window::builder()
        .title(title)
        .modal(true)
        .resizable(false)
        .default_width(420)
        .build();
    window.set_transient_for(parent.as_ref());
    window.set_application(parent.and_then(|parent| parent.application()).as_ref());
    window.add_css_class("settings");
    window.add_css_class("dialog");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.add_css_class("page");
    let heading = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .wrap(true)
        .build();
    heading.add_css_class("title");
    column.append(&heading);
    column.append(&ui::note(body));
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let close = {
        let window = window.downgrade();
        move || {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    };
    // First, so it has the focus: Enter straight away removes nothing.
    let cancel = ui::button("Cancel", {
        let close = close.clone();
        move |_| close()
    });
    buttons.append(&cancel);
    let go = Cell::new(Some(go));
    let ok = ui::button(ok, move |_| {
        if let Some(go) = go.take() {
            close();
            go();
        }
    });
    ok.add_css_class("danger");
    buttons.append(&ok);
    column.append(&buttons);
    window.set_child(Some(&column));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let window = window.downgrade();
        move |_, key, _, _| match (key, window.upgrade()) {
            (gtk::gdk::Key::Escape, Some(window)) => {
                window.close();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    window.add_controller(keys);
    #[cfg(test)]
    ASKED.with_borrow_mut(|asked| *asked = Some((title.to_owned(), ok.clone(), cancel.clone())));
    window.present();
}

/// The dialog itself: `answered` gets each password typed (with the dialog, to close or say it was wrong), or
/// nothing once when it's cancelled or closed.
fn prompt(
    parent: Option<&gtk::Window>,
    reason: &str,
    answered: impl Fn(Option<Zeroizing<String>>, Asked) + 'static,
) {
    let window = gtk::Window::builder()
        .title("Password")
        .modal(true)
        .resizable(false)
        .default_width(340)
        .build();
    window.set_transient_for(parent);
    // Settings' own app id, so the bar and dock count it as Settings.
    window.set_application(parent.and_then(|parent| parent.application()).as_ref());
    window.add_css_class("settings");
    window.add_css_class("dialog");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.add_css_class("page");
    let note = ui::note(&format!("Settings needs your password to {reason}."));
    note.set_wrap(true);
    column.append(&note);
    let entry = gtk::PasswordEntry::builder()
        .show_peek_icon(true)
        .placeholder_text("Password")
        .build();
    entry.add_css_class("field");
    entry.update_property(&[gtk::accessible::Property::Label("Password")]);
    column.append(&entry);
    let error = ui::note("");
    error.add_css_class("error");
    error.set_wrap(true);
    error.set_visible(false);
    column.append(&error);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let go = gtk::Button::with_label("Continue");
    go.add_css_class("small");
    go.add_css_class("suggested");
    let asked = Asked {
        window: window.downgrade(),
        entry: entry.downgrade(),
        go: go.downgrade(),
        error: error.downgrade(),
        over: Rc::new(Cell::new(false)),
    };
    let answered = Rc::new(answered);
    let send: Answer = {
        let (answered, asked) = (answered.clone(), asked.clone());
        Rc::new(move |password: Option<Zeroizing<String>>| {
            if asked.over.get() {
                return;
            }
            match password {
                Some(password) => {
                    // Checking: one try at a time.
                    if let Some(go) = asked.go.upgrade() {
                        go.set_sensitive(false);
                    }
                    if let Some(entry) = asked.entry.upgrade() {
                        entry.set_sensitive(false);
                    }
                    answered(Some(password), asked.clone());
                }
                None => {
                    asked.over.set(true);
                    answered(None, asked.clone());
                    if let Some(window) = asked.window.upgrade() {
                        window.close();
                    }
                }
            }
        })
    };
    #[cfg(test)]
    OPEN.with_borrow_mut(|open| *open = Some((asked.clone(), send.clone())));
    let cancel = ui::button("Cancel", {
        let send = send.clone();
        move |_| send(None)
    });
    go.set_valign(gtk::Align::Center);
    go.connect_clicked({
        let (send, entry) = (send.clone(), entry.clone());
        move |_| send(Some(Zeroizing::new(entry.text().to_string())))
    });
    entry.connect_activate({
        let send = send.clone();
        move |entry| send(Some(Zeroizing::new(entry.text().to_string())))
    });
    // Closing the window counts as cancelling.
    window.connect_close_request(move |_| {
        send(None);
        glib::Propagation::Proceed
    });
    buttons.append(&cancel);
    buttons.append(&go);
    column.append(&buttons);
    window.set_child(Some(&column));
    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_removal_happens_only_when_the_question_is_answered_with_it() {
        gtk::init().expect("a display");
        let here = ui::note("");
        let gone = Rc::new(Cell::new(0));
        let ask = |gone: &Rc<Cell<i32>>| {
            let gone = gone.clone();
            confirm(&here, "Forget it?", "It goes.", "Forget", move || {
                gone.set(gone.get() + 1)
            });
            take_question().expect("a question")
        };
        let (title, ok, cancel) = ask(&gone);
        assert_eq!((title.as_str(), gone.get()), ("Forget it?", 0));
        cancel.emit_clicked();
        ok.emit_clicked();
        assert_eq!(gone.get(), 1, "a second press of the same question");
        let (_, ok, _) = ask(&gone);
        ok.emit_clicked();
        ok.emit_clicked();
        assert_eq!(gone.get(), 2, "once each");
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn cancelling_the_password_puts_the_switch_back() {
        gtk::init().expect("a display");
        fake_helper(|_, _| Ok(String::new()));
        let status = ui::note("");
        let slot = ui::Slot::default();
        let runs = Rc::new(Cell::new(0));
        let switch = ui::switch(false, {
            let (status, slot, runs) = (status.clone(), slot.clone(), runs.clone());
            move |on| {
                runs.set(runs.get() + 1);
                let slot = slot.clone();
                apply_or(
                    &status,
                    "test",
                    &["ntp", "on"],
                    None,
                    &status,
                    |_| {},
                    move || slot.put_back(|switch: &gtk::Switch| switch.set_active(!on)),
                );
            }
        });
        slot.set(&switch);
        switch.set_active(true);
        answer_prompt(None);
        assert!(!switch.is_active(), "it shows the old value");
        assert_eq!(runs.get(), 1, "putting it back changed nothing");
        assert_eq!(status.label(), "Cancelled.");
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_wrong_password_keeps_the_box_open_for_another_try() {
        gtk::init().expect("a display");
        fake_helper(|_, password| {
            if password == "right" {
                Ok("done".to_owned())
            } else {
                Err(Failure::Password)
            }
        });
        let got = Rc::new(RefCell::new(None));
        run(None, "test", vec!["ntp".into()], None, {
            let got = got.clone();
            move |result| *got.borrow_mut() = Some(result)
        });
        answer_prompt(Some("wrong"));
        let (error, open) = prompt_state();
        assert!(open, "the box stays open");
        assert_eq!(
            error.as_deref(),
            Some("That password isn’t right. Try again.")
        );
        assert!(got.borrow().is_none(), "nothing reported yet");
        answer_prompt(Some("right"));
        assert_eq!(*got.borrow(), Some(Ok("done".to_owned())));
        assert!(!prompt_state().1, "and closes once it's right");
    }
}
