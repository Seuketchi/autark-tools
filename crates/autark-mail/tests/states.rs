//! What Mail shows when something is in the way, in each of the stand-in's situations, and what it does when the
//! network comes back. The app's own window over that stand-in. Each test opens a window in a situation of its own, so
//! run them one to a process in a headless session: `tests/look/pim.sh test mail states_`.

#![allow(dead_code)] // The real window and logic files carry more than this uses.

use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

#[path = "../testing/stub.rs"]
mod backend;
#[path = "../src/compose.rs"]
mod compose;
#[path = "../src/drafts.rs"]
mod drafts;
#[path = "../src/logic.rs"]
mod logic;
#[path = "../src/window/mod.rs"]
mod window;

/// Runs the main loop until `done` holds, ten seconds at most.
#[track_caller]
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn spin(millis: u64) {
    let end = Instant::now() + Duration::from_millis(millis);
    until("a moment", || Instant::now() > end);
}

fn all<W: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<W> {
    fn walk(widget: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        found.push(widget.clone());
        let mut child = widget.first_child();
        while let Some(widget) = child {
            walk(&widget, found);
            child = widget.next_sibling();
        }
    }
    let mut found = Vec::new();
    walk(root.upcast_ref(), &mut found);
    found
        .into_iter()
        .filter_map(|widget| widget.downcast().ok())
        .collect()
}

/// The words that can be seen under `root`.
fn words(root: &impl IsA<gtk::Widget>) -> String {
    all::<gtk::Label>(root)
        .iter()
        .filter(|label| label.is_mapped())
        .map(|label| label.text().to_string())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The button called `name` that can be seen under `root`.
fn button(root: &impl IsA<gtk::Widget>, name: &str) -> Option<gtk::Button> {
    all::<gtk::Button>(root)
        .into_iter()
        .find(|button| button.is_mapped() && words(button) == name)
}

/// The window, opened in the situation `state`.
struct Shown {
    mail: Rc<window::Mail>,
}

impl Shown {
    fn new(state: &str) -> Self {
        for name in ["XDG_RUNTIME_DIR", "HOME"] {
            let value = std::env::var(name).unwrap_or_default();
            assert!(
                value.starts_with("/tmp/"),
                "this test opens a window and keeps drafts: run it in a headless session, not {name}={value}"
            );
        }
        // SAFETY: one test to a process, and nothing else runs yet.
        unsafe { std::env::set_var("MAIL_STATE", state) };
        let _ = std::fs::remove_dir_all(drafts::dir());
        gtk::init().expect("a private display");
        let app = gtk::Application::builder()
            .application_id("org.autark.MailStatesTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).expect("registered");
        let mail = window::Mail::new(&app);
        mail.window.present();
        Self { mail }
    }

    fn words(&self) -> String {
        words(&self.mail.window)
    }

    /// Waits until every one of `texts` is on screen.
    #[track_caller]
    fn says(&self, texts: &[&str]) {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let seen = self.words();
            if texts.iter().all(|text| seen.contains(text)) {
                return;
            }
            assert!(Instant::now() < end, "no {texts:?} among: {seen}");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[track_caller]
    fn button(&self, name: &str) -> gtk::Button {
        button(&self.mail.window, name)
            .unwrap_or_else(|| panic!("no button {name:?} among: {}", self.words()))
    }
}

#[test]
#[ignore = "needs a private display"]
fn states_signing_in_names_who_is_being_signed_in_to() {
    let shown = Shown::new("signing-in");
    shown.says(&["Signing in…", "Google", "Fastmail", "alex@example.org"]);
}

#[test]
#[ignore = "needs a private display"]
fn states_offline_from_the_start_is_a_page_over_the_sheet() {
    let shown = Shown::new("offline-from-the-start");
    shown.says(&[
        "You’re offline",
        "there is nothing to list until you are back online.",
        "Not reached",
        "Offline",
    ]);
    shown.button("Try again");
}

#[test]
#[ignore = "needs a private display"]
fn states_offline_later_keeps_the_list() {
    let shown = Shown::new("offline");
    shown.says(&["Saturday dinner?"]);
    spin(4500);
    let refresh = all::<gtk::Button>(&shown.mail.window)
        .into_iter()
        .find(|button| button.has_css_class("refresh"))
        .expect("Refresh");
    refresh.emit_clicked();
    shown.says(&[
        "You’re offline",
        "The list stays as it was",
        "Saturday dinner?",
        "Offline",
    ]);
    shown.button("Try again");
}

#[test]
#[ignore = "needs a private display"]
fn states_back_online_refreshes_once() {
    let shown = Shown::new("offline-back");
    shown.says(&["You’re offline"]);
    spin(4500);
    let asked = backend::PAGES.load(Ordering::SeqCst);
    window::net::heard(&shown.mail, false);
    spin(200);
    assert_eq!(backend::PAGES.load(Ordering::SeqCst), asked, "no network");
    // A network coming up is told of more than once.
    window::net::heard(&shown.mail, true);
    window::net::heard(&shown.mail, true);
    shown.says(&["Saturday dinner?", "Inbox"]);
    spin(1000);
    // Each Inbox asked once for the network's return, and once more as its account's folders are read at last.
    assert_eq!(backend::PAGES.load(Ordering::SeqCst), asked + 4);
    assert!(!shown.words().contains("You’re offline"));
}

#[test]
#[ignore = "needs a private display"]
fn states_a_refused_sign_in_is_said_beside_the_other_accounts_mail() {
    let shown = Shown::new("sign-in-again");
    shown.says(&[
        "Google needs you to sign in again",
        "Fastmail goes on as before.",
        "Not signed in",
        "Google didn’t accept the sign-in",
        "Inbox",
    ]);
    shown.button("Sign in again…");
}

#[test]
#[ignore = "needs a private display"]
fn states_a_locked_keyring_is_unlocked_from_its_page() {
    let shown = Shown::new("keyring-locked");
    shown.says(&["The keyring is locked.", "Locked"]);
    shown.button("Unlock").emit_clicked();
    shown.says(&["Waiting for you to unlock the keyring…"]);
    assert!(!shown.button("Unlock").is_sensitive(), "once per press");
    shown.says(&["Saturday dinner?", "Inbox"]);
    assert!(!shown.words().contains("The keyring is locked."));
}

#[test]
#[ignore = "needs a private display"]
fn states_unlocking_waits_for_the_password_box() {
    let shown = Shown::new("unlocking");
    shown.says(&["The keyring is locked."]);
    shown.button("Unlock").emit_clicked();
    shown.says(&["Type your password in the box that has opened."]);
    assert!(!shown.button("Unlock").is_sensitive());
}

#[test]
#[ignore = "needs a private display"]
fn states_accounts_not_running_offers_to_try_again() {
    let shown = Shown::new("accounts-not-running");
    shown.says(&["Accounts isn’t running.", "Your mail is safe."]);
    shown.button("Try again");
}

#[test]
#[ignore = "needs a private display"]
fn states_no_account_offers_to_add_one() {
    let shown = Shown::new("no-accounts");
    shown.says(&["No mail accounts yet"]);
    shown.button("Add account");
}
