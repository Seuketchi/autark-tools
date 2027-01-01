//! The unsent drafts' list and page. The app's own window over the stand-in for its backend, with drafts of its own
//! kept in the made-up HOME. Each test opens a window of its own, so run them one to a process in a headless session:
//! `tests/look/pim.sh test mail drafts_`.

#![allow(dead_code)] // The real window and logic files carry more than this uses.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

#[path = "../testing/stub.rs"]
mod backend;
#[path = "../../autark-common/testing/pane_check.rs"]
mod check;
#[path = "../src/compose.rs"]
mod compose;
#[path = "../src/css.rs"]
mod css;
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

/// The window, opened with the drafts `kept`, each with its id, whom it is to and its subject.
struct Shown {
    mail: Rc<window::Mail>,
}

impl Shown {
    fn new(kept: &[(&str, &str, &str)]) -> Self {
        for name in ["XDG_RUNTIME_DIR", "HOME"] {
            let value = std::env::var(name).unwrap_or_default();
            assert!(
                value.starts_with("/tmp/"),
                "this test opens a window and keeps drafts: run it in a headless session, not {name}={value}"
            );
        }
        let _ = std::fs::remove_dir_all(drafts::dir());
        for (id, to, subject) in kept {
            let draft = drafts::Draft {
                id: (*id).to_owned(),
                from: "alex@example.org".to_owned(),
                to: (*to).to_owned(),
                subject: (*subject).to_owned(),
                body: "Hi".to_owned(),
                ..drafts::Draft::default()
            };
            drafts::save(&drafts::dir(), &draft).expect("kept");
        }
        gtk::init().expect("a private display");
        let app = gtk::Application::builder()
            .application_id("org.autark.MailDraftsTest")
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
    /// The window with its mail listed, turned to the unsent drafts.
    fn drafts(kept: &[(&str, &str, &str)]) -> Self {
        let shown = Self::new(kept);
        shown.says(&["Saturday dinner?"]);
        let (sidebar, line) = shown
            .row(|words| words.starts_with("Unsent drafts"))
            .expect("the drafts' line");
        sidebar.select_row(Some(&line));
        shown
    }

    /// The line that can be seen whose words are `wanted`, and the list it is in.
    fn row(&self, wanted: impl Fn(&str) -> bool) -> Option<(gtk::ListBox, gtk::ListBoxRow)> {
        all::<gtk::ListBox>(&self.mail.window)
            .into_iter()
            .find_map(|list| {
                let row = all::<gtk::ListBoxRow>(&list)
                    .into_iter()
                    .find(|row| row.is_mapped() && wanted(&words(row)))?;
                Some((list, row))
            })
    }
}

/// The writing windows that are up.
fn writing() -> usize {
    gtk::Window::list_toplevels()
        .iter()
        .filter(|window| window.has_css_class("compose") && window.is_visible())
        .count()
}

#[test]
#[ignore = "needs a private display"]
fn drafts_two_sheets_lie_side_by_side() {
    let shown = Shown::drafts(&[
        ("1.a", "luca@example.com", "Re: Saturday dinner?"),
        ("2.b", "", "The gate"),
    ]);
    shown.says(&["2 to finish"]);
    spin(500);
    let sheets: Vec<_> = all::<gtk::Button>(&shown.mail.window)
        .into_iter()
        .filter(|button| button.has_css_class("sheet") && button.is_mapped())
        .map(|button| button.compute_bounds(&shown.mail.window).expect("laid out"))
        .collect();
    assert_eq!(sheets.len(), 2);
    // The paper the board draws: 280 px across with its margins, so two fit beside the list at 1280.
    assert!(sheets[0].width() < 290.0, "{} wide", sheets[0].width());
    assert!(
        (sheets[0].y() - sheets[1].y()).abs() < 30.0,
        "one under the other: {} and {}",
        sheets[0].y(),
        sheets[1].y()
    );
}

#[test]
#[ignore = "needs a private display"]
fn drafts_the_sheet_is_written_in_the_papers_own_ink() {
    // The paper is white by day and by night, so nothing on it may take the window's text colour.
    let _night = check::frost_app("org.autark.MailDraftsInk", css::SHEET);
    let shown = Shown::drafts(&[("1.a", "luca@example.com", "Re: Saturday dinner?")]);
    shown.says(&["1 to finish"]);
    spin(500);
    let ink = |class: &str| {
        all::<gtk::Label>(&shown.mail.window)
            .into_iter()
            .find(|label| {
                let paper = label.ancestor(gtk::Button::static_type());
                label.has_css_class(class)
                    && paper.is_some_and(|paper| paper.has_css_class("sheet"))
            })
            .expect("on the sheet")
            .color()
    };
    assert_eq!(ink("subject"), ink("body"));
}

#[test]
#[ignore = "needs a private display"]
fn drafts_a_sheet_and_its_row_open_the_same_draft_once() {
    let shown = Shown::drafts(&[
        ("1.a", "luca@example.com", "Re: Saturday dinner?"),
        ("2.b", "", "The gate"),
    ]);
    shown.says(&[
        "2 to finish",
        "Kept on this computer. Press one to go on writing.",
        "(no one yet)",
    ]);
    let (list, row) = shown
        .row(|words| words == "(no one yet) | The gate")
        .expect("its line");
    list.select_row(Some(&row));
    until("the writing window", || writing() == 1);
    all::<gtk::Button>(&shown.mail.window)
        .into_iter()
        .find(|button| button.has_css_class("sheet") && words(button).contains("The gate"))
        .expect("its sheet")
        .emit_clicked();
    spin(500);
    assert_eq!(writing(), 1);
}

#[test]
#[ignore = "needs a private display"]
fn drafts_a_file_that_cannot_be_read_is_left_alone() {
    let shown = Shown::new(&[("1.a", "luca@example.com", "Re: Saturday dinner?")]);
    let broken = drafts::dir().join("3.c.json");
    std::fs::write(&broken, "{not a draft").unwrap();
    shown.says(&["Saturday dinner?"]);
    let (sidebar, line) = shown
        .row(|words| words.starts_with("Unsent drafts"))
        .expect("the drafts' line");
    sidebar.select_row(Some(&line));
    shown.says(&["1 to finish"]);
    assert_eq!(std::fs::read_to_string(&broken).unwrap(), "{not a draft");
}

#[test]
#[ignore = "needs a private display"]
fn drafts_the_last_one_gone_leaves_the_empty_page() {
    let shown = Shown::drafts(&[("1.a", "luca@example.com", "Re: Saturday dinner?")]);
    shown.says(&["1 to finish", "To luca@example.com"]);
    // Nothing on a server to check here: Refresh waits.
    let refresh = all::<gtk::Button>(&shown.mail.window)
        .into_iter()
        .find(|button| button.has_css_class("refresh"))
        .expect("Refresh");
    assert!(!refresh.is_sensitive());
    drafts::remove(&drafts::dir(), "1.a");
    shown.mail.drafts_changed();
    shown.says(&["No unsent drafts."]);
    assert!(
        !shown.words().contains("luca@example.com"),
        "{}",
        shown.words()
    );
    assert!(!shown.words().contains("to finish"));
}
