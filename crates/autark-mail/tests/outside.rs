//! Mail started again hands what it was asked to the Mail that is running. A first one in this process and a second
//! started from it, over the stand-in backend, on the headless session's private bus. Each test opens a window, so run
//! them one to a process: `tests/look/pim.sh test mail outside_`.

#![allow(dead_code)] // The real window and logic files carry more than this uses.

use std::process::{Child, Command};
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
#[path = "../src/outside.rs"]
mod outside;
#[path = "../src/window/mod.rs"]
mod window;

const ID: &str = "org.autark.MailOutsideTest";
/// Set in the second start, to what it asks.
const SECOND: &str = "AUTARK_TEST_SECOND_START";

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

/// The windows of that title that are on screen.
fn titled(title: &str) -> Vec<gtk::Window> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .filter(|window| window.is_visible() && window.title().is_some_and(|t| t == title))
        .collect()
}

/// In the second start: hands `--to=` to the first and ends. Whether this was one.
fn was_second_start() -> bool {
    let Ok(to) = std::env::var(SECOND) else {
        return false;
    };
    let code =
        outside::application(ID).run_with_args(&["autark-mail".to_owned(), format!("--to={to}")]);
    assert_eq!(code, glib::ExitCode::SUCCESS);
    true
}

/// The first Mail, its window open in the situation `state`.
fn first(state: &str) -> gtk::Application {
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
    let app = outside::application(ID);
    app.register(gio::Cancellable::NONE).expect("registered");
    assert!(!app.is_remote(), "a private bus with no other Mail on it");
    app.activate();
    app
}

/// Starts this test again as the second Mail, asking to write to `to`.
fn second(name: &str, to: &str) -> Child {
    Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", name, "--ignored", "--nocapture"])
        .env(SECOND, to)
        .spawn()
        .expect("the second start")
}

/// Waits for the second start to have handed over and ended well.
fn ended(mut child: Child) {
    let mut status = None;
    until("the second start to end", || {
        status = child.try_wait().expect("the second start");
        status.is_some()
    });
    assert!(status.is_some_and(|status| status.success()));
}

#[test]
#[ignore = "needs a private display"]
fn outside_a_second_start_hands_the_address_to_the_first() {
    if was_second_start() {
        return;
    }
    let _app = first("");
    ended(second(
        "outside_a_second_start_hands_the_address_to_the_first",
        "bo@x.org,cy@x.org",
    ));
    // Each address stands on To as a pill; the line under them is not on screen.
    let written = || {
        titled("New message").iter().any(|window| {
            let said: Vec<String> = (all::<gtk::Label>(window).iter())
                .map(|label| label.text().to_string())
                .collect();
            ["bo@x.org", "cy@x.org"]
                .iter()
                .all(|to| said.iter().any(|text| text == to))
        })
    };
    until("the writing window", written);
    assert_eq!(titled("Mail").len(), 1, "no second window of Mail");
}

#[test]
#[ignore = "needs a private display"]
fn outside_with_no_account_the_window_says_so_and_nothing_opens() {
    if was_second_start() {
        return;
    }
    let _app = first("no-accounts");
    ended(second(
        "outside_with_no_account_the_window_says_so_and_nothing_opens",
        "bo@x.org",
    ));
    let says = || {
        titled("Mail").iter().any(|window| {
            all::<gtk::Label>(window)
                .iter()
                .any(|label| label.is_mapped() && label.text() == "No mail accounts yet")
        })
    };
    until("the page for no accounts", says);
    spin(600);
    assert!(titled("New message").is_empty());
}
