//! Home: the app's own window over a stand-in backend. Each test opens a window, so run them one to a process in a
//! headless session: `tests/look/pim.sh test mail home_`.

#![allow(dead_code)] // The real window and logic files carry more than this uses.

use std::rc::Rc;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

#[path = "../testing/stub.rs"]
mod stub;
/// The stand-in, with first words the test can tell and can make fail.
mod backend {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering::SeqCst;

    use autark_accounts::model::Account;
    use autark_pim::imap::Summary;

    pub use super::stub::*;

    /// A message can't be looked at while this is set.
    pub static NO_PEEK: AtomicBool = AtomicBool::new(false);

    pub fn first_words(
        account: &Account,
        _folder: &str,
        summary: &Summary,
    ) -> Result<String, String> {
        if NO_PEEK.load(SeqCst) {
            return Err(format!(
                "{}: the server closed the connection",
                account.name
            ));
        }
        Ok(format!("First words of {}", summary.subject))
    }
}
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

fn spin() {
    let end = Instant::now() + Duration::from_millis(300);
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

fn words(root: &impl IsA<gtk::Widget>) -> String {
    all::<gtk::Label>(root)
        .iter()
        .map(|label| label.text().to_string())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The buttons called `name` under `root`, by their words.
fn buttons(root: &impl IsA<gtk::Widget>, name: &str) -> Vec<gtk::Button> {
    all::<gtk::Button>(root)
        .into_iter()
        .filter(|button| button.label().is_some_and(|text| text == name) || words(button) == name)
        .collect()
}

fn rows(list: &gtk::ListBox) -> Vec<gtk::ListBoxRow> {
    (0..).map_while(|index| list.row_at_index(index)).collect()
}

/// The window, open on All inboxes with the accounts ada and bob, each with an Inbox and an Archive of three.
struct Shown {
    mail: Rc<window::Mail>,
    sidebar: gtk::ListBox,
    list: gtk::ListBox,
}

impl Shown {
    fn new() -> Self {
        for name in ["XDG_RUNTIME_DIR", "HOME"] {
            let value = std::env::var(name).unwrap_or_default();
            assert!(
                value.starts_with("/tmp/"),
                "this test opens a window: run it in a headless session, not {name}={value}"
            );
        }
        gtk::init().expect("a private display");
        let app = gtk::Application::builder()
            .application_id("org.autark.MailHomeTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).expect("registered");
        backend::add("ada");
        backend::add("bob");
        let mail = window::Mail::new(&app);
        mail.window.present();
        let lists: Vec<gtk::ListBox> = all(&mail.window);
        let shown = Shown {
            sidebar: lists[0].clone(),
            list: lists[1].clone(),
            mail,
        };
        until("both inboxes", || {
            shown.line("ada INBOX 1").is_some() && shown.line("bob INBOX 1").is_some()
        });
        spin();
        shown
    }

    fn line(&self, subject: &str) -> Option<gtk::ListBoxRow> {
        rows(&self.list)
            .into_iter()
            .find(|row| words(row).contains(subject))
    }

    fn reader(&self) -> gtk::Box {
        all::<gtk::Box>(&self.mail.window)
            .into_iter()
            .find(|widget| widget.has_css_class("reader"))
            .expect("the reader")
    }

    /// The buttons of one kind on Home: its letters, or its cards.
    fn home(&self, class: &str) -> Vec<gtk::Button> {
        all::<gtk::Button>(&self.reader())
            .into_iter()
            .filter(|button| button.has_css_class(class))
            .collect()
    }

    /// The words of the shown labels of one kind in the reader.
    fn said(&self, class: &str) -> Vec<String> {
        all::<gtk::Label>(&self.reader())
            .into_iter()
            .filter(|label| label.has_css_class(class) && label.is_mapped())
            .map(|label| label.text().to_string())
            .collect()
    }

    /// Whether the message `subject` is open in full: its subject can be selected.
    fn open_is(&self, subject: &str) -> bool {
        all::<gtk::Label>(&self.reader()).iter().any(|label| {
            label.has_css_class("subject") && label.is_selectable() && label.text() == subject
        })
    }

    /// Presses the letter that says `subject`, and waits for its message.
    fn press(&self, subject: &str) {
        let letter = self
            .home("letter")
            .into_iter()
            .find(|button| words(button).contains(subject))
            .expect("the letter");
        letter.emit_clicked();
        until("the message", || self.open_is(subject));
        assert_eq!(self.list.selected_row(), self.line(subject), "its line");
    }
}

#[test]
#[ignore = "needs a private display"]
fn home_says_what_is_unread_and_where_with_the_newest_first_words() {
    let shown = Shown::new();
    assert_eq!(shown.said("count"), ["6 unread"]);
    assert_eq!(shown.said("by"), ["3 in ada@x.org, 3 in bob@x.org"]);
    // The newest (its envelope and its words) and four more.
    assert_eq!(shown.home("letter").len(), 6);
    let newest = shown.said("headline").pop().expect("the newest");
    until("its first words", || {
        shown.said("first") == [format!("First words of {newest}")]
    });
    let cards: Vec<String> = (shown.home("card").iter())
        .filter(|card| card.parent().is_some_and(|place| place.is_visible()))
        .map(words)
        .collect();
    assert_eq!(cards, ["ada@x.org | 3 unread", "bob@x.org | 3 unread"]);
}

#[test]
#[ignore = "needs a private display"]
fn home_pressing_a_small_envelope_opens_that_accounts_message() {
    let shown = Shown::new();
    // Whichever account has the small letters, one of them is not the newest's.
    let small: Vec<String> = (shown.said("small-subject").into_iter())
        .filter(|subject| subject.starts_with("bob "))
        .collect();
    shown.press(&small[0]);
}

#[test]
#[ignore = "needs a private display"]
fn home_pressing_the_newest_letter_opens_it() {
    let shown = Shown::new();
    let newest = shown.said("headline").pop().expect("the newest");
    shown.press(&newest);
}

#[test]
#[ignore = "needs a private display"]
fn home_a_pressed_letter_opens_with_none_of_its_words_picked() {
    let shown = Shown::new();
    // With Reduce motion the letter opens at once, from under the press.
    let settings = gtk::Settings::default().expect("the display's settings");
    settings.set_gtk_enable_animations(false);
    let subject = shown.said("small-subject").remove(0);
    let letter = (shown.home("letter").into_iter())
        .find(|button| words(button).contains(&subject))
        .expect("the letter");
    // A press leaves the focus on the envelope, which goes away with Home.
    assert!(letter.grab_focus(), "the envelope takes the focus");
    letter.emit_clicked();
    until("the message", || shown.open_is(&subject));
    spin();
    let picked: Vec<String> = (all::<gtk::Label>(&shown.reader()).into_iter())
        .filter(|label| label.selection_bounds().is_some())
        .map(|label| label.text().to_string())
        .collect();
    assert!(picked.is_empty(), "{picked:?}");
}

#[test]
#[ignore = "needs a private display"]
fn home_is_only_for_all_inboxes() {
    let shown = Shown::new();
    let archive = rows(&shown.sidebar)
        .into_iter()
        .skip_while(|row| words(row) != "ada@x.org")
        .find(|row| words(row) == "Archive")
        .expect("the folder");
    shown.sidebar.select_row(Some(&archive));
    until("the folder", || shown.line("ada Archive 1").is_some());
    spin();
    assert!(words(&shown.reader()).contains("Select a message to read."));
    assert!(shown.home("letter").is_empty());

    shown
        .sidebar
        .select_row(shown.sidebar.row_at_index(0).as_ref());
    until("Home again", || shown.home("letter").len() == 6);
}

#[test]
#[ignore = "needs a private display"]
fn home_shows_sender_and_subject_when_the_first_words_do_not_come() {
    backend::NO_PEEK.store(true, SeqCst);
    let shown = Shown::new();
    assert_eq!(shown.said("headline").len(), 1);
    assert_eq!(shown.said("from"), ["(no sender)"]);
    assert!(shown.said("first").is_empty());
}

#[test]
#[ignore = "needs a private display"]
fn home_card_opens_that_accounts_inbox() {
    let shown = Shown::new();
    let card = (shown.home("card").into_iter())
        .find(|card| words(card).starts_with("bob@x.org"))
        .expect("bob's card");
    card.emit_clicked();
    until("bob's Inbox alone", || {
        shown.line("bob INBOX 1").is_some() && shown.line("ada INBOX 1").is_none()
    });
    assert_eq!(
        shown.sidebar.selected_row().map(|row| words(&row)),
        Some("Inbox".to_owned())
    );
}
