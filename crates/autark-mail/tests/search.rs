//! Searching from the window: what stands in the reader while the server looks and after, and that a late answer is
//! dropped. The app's own window over the stand-in for its backend. Each test opens a window in a situation of its
//! own, so run them one to a process in a headless session: `tests/look/pim.sh test mail search_`.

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
    let labels = (all::<gtk::Label>(root).into_iter())
        .filter(|label| label.is_mapped())
        .map(|label| label.text().to_string());
    // A message's text is in a view, not a label.
    let texts = (all::<gtk::TextView>(root).into_iter())
        .filter(|view| view.is_mapped())
        .map(|view| {
            let buffer = view.buffer();
            let (start, end) = buffer.bounds();
            buffer.text(&start, &end, false).to_string()
        });
    labels
        .chain(texts)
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
            .application_id("org.autark.MailSearchTest")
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

impl Shown {
    /// Types `query` into the search box and presses Enter. The main loop does not turn: no answer is in yet.
    fn search(&self, query: &str) {
        let entry = self.entry();
        entry.set_text(query);
        entry.emit_by_name::<()>("activate", &[]);
    }

    fn entry(&self) -> gtk::SearchEntry {
        all::<gtk::SearchEntry>(&self.mail.window)
            .into_iter()
            .next()
            .expect("the search box")
    }

    /// The words of the search's page; nothing while there is none.
    fn page(&self) -> String {
        all::<gtk::ScrolledWindow>(&self.mail.window)
            .into_iter()
            .find(|page| page.has_css_class("search-pages") && page.is_mapped())
            .map(|page| words(&page))
            .unwrap_or_default()
    }

    /// Waits until the search's page says every one of `texts`.
    #[track_caller]
    fn page_says(&self, texts: &[&str]) {
        until(&format!("a page saying {texts:?}"), || {
            let page = self.page();
            texts.iter().all(|text| page.contains(text))
        });
    }

    /// The window on All inboxes, with its mail listed.
    fn listed(state: &str) -> Self {
        let shown = Self::new(state);
        shown.says(&["Saturday dinner?", "Slides for Tuesday"]);
        shown
    }
}

#[test]
#[ignore = "needs a private display"]
fn search_the_first_envelopes_stand_whole_in_the_sheet() {
    let shown = Shown::listed("");
    // More than a row of them.
    shown.search("a");
    shown.page_says(&["matches"]);
    spin(800);
    let page = all::<gtk::ScrolledWindow>(&shown.mail.window)
        .into_iter()
        .find(|page| page.has_css_class("search-pages"))
        .expect("the search's page");
    let letters: Vec<gtk::Button> = all::<gtk::Button>(&page)
        .into_iter()
        .filter(|button| button.has_css_class("letter"))
        .collect();
    assert!(letters.len() > 3, "{} envelopes", letters.len());
    let at = letters[0].compute_bounds(&page).expect("laid out");
    assert!(
        at.y() < 260.0 && at.y() + at.height() <= page.height() as f32,
        "the first stands from {} to {} of {}",
        at.y(),
        at.y() + at.height(),
        page.height()
    );
}

#[test]
#[ignore = "needs a private display"]
fn search_matches_are_drawn_and_one_opens() {
    let shown = Shown::listed("");
    shown.search("ferry");
    shown.page_says(&[
        "3 matches",
        "for “ferry” in All inboxes",
        "Re: the ferry timetable",
        "The ferry photos",
    ]);
    let envelope = all::<gtk::Button>(&shown.mail.window)
        .into_iter()
        .find(|button| {
            button.has_css_class("letter") && words(button).contains("Re: the ferry timetable")
        })
        .expect("its envelope");
    // A press leaves the focus on the envelope, which goes away with the page.
    envelope.grab_focus();
    envelope.emit_clicked();
    shown.says(&["The 6:40 is the one that runs on Sundays."]);
    assert_eq!(shown.page(), "");
    spin(500);
    let picked: Vec<String> = (all::<gtk::Label>(&shown.mail.window).into_iter())
        .filter(|label| label.selection_bounds().is_some())
        .map(|label| label.text().to_string())
        .collect();
    assert!(picked.is_empty(), "{picked:?}");
}

#[test]
#[ignore = "needs a private display"]
fn search_a_new_query_drops_the_late_answer() {
    let shown = Shown::listed("");
    shown.search("ferry");
    shown.search("library");
    shown.page_says(&["1 match", "for “library”"]);
    spin(500);
    assert!(!shown.words().contains("ferry"), "{}", shown.words());
}

#[test]
#[ignore = "needs a private display"]
fn search_another_folder_drops_the_late_answer() {
    let shown = Shown::listed("");
    let sidebar = all::<gtk::ListBox>(&shown.mail.window)
        .into_iter()
        .find(|list| {
            all::<gtk::ListBoxRow>(list)
                .iter()
                .any(|row| words(row) == "Archive")
        })
        .expect("the folders");
    let archive = all::<gtk::ListBoxRow>(&sidebar)
        .into_iter()
        .find(|row| words(row) == "Archive")
        .expect("Archive");
    shown.search("ferry");
    sidebar.select_row(Some(&archive));
    shown.says(&["Tide tables for autumn"]);
    spin(500);
    assert_eq!(shown.page(), "");
    assert_eq!(shown.entry().text(), "");
    assert!(!shown.words().contains("Re: the ferry timetable"));
}

#[test]
#[ignore = "needs a private display"]
fn search_while_the_server_looks_shows_the_letters() {
    let shown = Shown::listed("search-going");
    shown.search("ferry");
    assert_eq!(shown.page(), "", "not for a quick answer");
    shown.page_says(&["Searching…"]);
    // Emptying the box lists again, and the answer that never came is not waited for.
    shown.entry().set_text("");
    shown.says(&["Saturday dinner?"]);
    spin(600);
    assert_eq!(shown.page(), "");
}

#[test]
#[ignore = "needs a private display"]
fn search_no_match_offers_all_messages() {
    let shown = Shown::listed("");
    shown.search("ferrry");
    shown.page_says(&["No messages match “ferrry”."]);
    assert!(!shown.page().contains("Nothing was searched"));
    shown.button("Show all messages").emit_clicked();
    shown.says(&["Saturday dinner?"]);
    assert_eq!(shown.page(), "");
    assert_eq!(shown.entry().text(), "");
}

#[test]
#[ignore = "needs a private display"]
fn search_that_failed_is_not_no_match_and_can_be_tried_again() {
    let shown = Shown::listed("search-failed");
    shown.search("ferry");
    shown.page_says(&[
        "The server closed the connection.",
        "Nothing was searched. This is not the same as no match.",
    ]);
    assert!(!shown.page().contains("No messages match"));
    let asked = backend::PAGES.load(Ordering::SeqCst);
    shown.button("Try again").emit_clicked();
    until("both Inboxes asked again", || {
        backend::PAGES.load(Ordering::SeqCst) == asked + 2
    });
    shown.page_says(&["Nothing was searched."]);
}
