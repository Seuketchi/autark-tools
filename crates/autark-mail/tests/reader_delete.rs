//! Reading, Delete and Undo: the app's own window over a stand-in backend whose answers this holds back and makes
//! fail. Each test opens a window, so run them one to a process in a headless session:
//! `tests/look/pim.sh test mail reader_`.

#![allow(dead_code)] // The real window and logic files carry more than this uses.

use std::rc::Rc;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

#[path = "../testing/stub.rs"]
mod stub;
/// The stand-in, with reading, Delete and Undo in the test's hands.
mod backend {
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering::SeqCst;

    use autark_accounts::model::Account;
    use autark_pim::mime::Message;

    pub use super::stub::*;

    /// What the server was asked to delete and to put back, in order.
    pub static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    /// A Delete is not answered while this is set, nor a message while the other is.
    pub static HOLD_DELETE: AtomicBool = AtomicBool::new(false);
    pub static HOLD_READ: AtomicBool = AtomicBool::new(false);
    /// bob's folders are not listed while this is set; ada's hold one more message while the other is.
    pub static HOLD_BOB: AtomicBool = AtomicBool::new(false);
    pub static NEW: AtomicBool = AtomicBool::new(false);
    /// Messages can't be read while this is set.
    pub static UNREADABLE: AtomicBool = AtomicBool::new(false);
    /// The next Delete is refused with this.
    pub static REFUSE: Mutex<Option<String>> = Mutex::new(None);
    /// Every message read is this HTML.
    pub static HTML: Mutex<Option<String>> = Mutex::new(None);
    static GONE: Mutex<BTreeSet<(String, String, u32)>> = Mutex::new(BTreeSet::new());

    fn wait(held: &AtomicBool) {
        while held.load(SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[derive(Clone, Debug)]
    pub struct Undo(String, String, u32);

    pub fn trash_for_undo(
        account: &Account,
        folder: &str,
        uid: u32,
        shown: &str,
    ) -> Result<Undo, String> {
        // As the real one: only the message that was on the page.
        if shown != format!("<{uid}@{}.fixture>", account.id) {
            return Err(format!("{uid} is not the message shown: {shown}"));
        }
        let asked = format!("delete {} {folder} {uid}", account.id);
        ASKED.lock().unwrap().push(asked);
        wait(&HOLD_DELETE);
        if let Some(why) = REFUSE.lock().unwrap().take() {
            return Err(format!("{}: {why}", account.name));
        }
        let message = (account.id.clone(), folder.to_owned(), uid);
        GONE.lock().unwrap().insert(message);
        Ok(Undo(account.id.clone(), folder.to_owned(), uid))
    }

    pub fn untrash(Undo(account, folder, uid): &Undo) -> Result<(), String> {
        let asked = format!("put back {account} {folder} {uid}");
        ASKED.lock().unwrap().push(asked);
        GONE.lock()
            .unwrap()
            .remove(&(account.clone(), folder.clone(), *uid));
        Ok(())
    }

    pub fn page(
        account: &Account,
        folder: &str,
        query: &str,
        below: Option<u32>,
        count: usize,
    ) -> Result<crate::logic::Page, String> {
        let mut page = super::stub::page(account, folder, query, below, count)?;
        if account.id == "bob" {
            wait(&HOLD_BOB);
        }
        if account.id == "ada" && NEW.load(SeqCst) {
            let new = autark_pim::imap::Summary {
                uid: 4,
                subject: format!("ada {folder} 4"),
                ..Default::default()
            };
            page.summaries.insert(0, new);
        }
        let gone = GONE.lock().unwrap();
        page.summaries.retain(|summary| {
            !gone.contains(&(account.id.clone(), folder.to_owned(), summary.uid))
        });
        Ok(page)
    }

    pub fn read(account: &Account, folder: &str, uid: u32) -> Result<Message, String> {
        wait(&HOLD_READ);
        if UNREADABLE.load(SeqCst) {
            return Err(format!(
                "{}: the server closed the connection",
                account.name
            ));
        }
        let mut message = super::stub::read(account, folder, uid)?;
        message.message_id = format!("<{uid}@{}.fixture>", account.id);
        message.html = HTML.lock().unwrap().clone();
        Ok(message)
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
            .application_id("org.autark.MailReaderTest")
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
            shown.listed("ada INBOX 1") && shown.listed("bob INBOX 1")
        });
        shown
    }

    fn folder(&self, account: &str, folder: &str) {
        let heading = format!("{account}@x.org");
        let row = rows(&self.sidebar)
            .into_iter()
            .skip_while(|row| words(row) != heading)
            .find(|row| words(row) == folder)
            .expect("the folder");
        self.sidebar.select_row(Some(&row));
        let name = if folder == "Inbox" { "INBOX" } else { folder };
        until("the folder", || {
            words(&self.list).contains(&format!("{account} {name} "))
        });
    }

    fn line(&self, subject: &str) -> Option<gtk::ListBoxRow> {
        rows(&self.list)
            .into_iter()
            .find(|row| words(row).contains(subject))
    }

    fn listed(&self, subject: &str) -> bool {
        self.line(subject).is_some()
    }

    fn reader(&self) -> gtk::Box {
        all::<gtk::Box>(&self.mail.window)
            .into_iter()
            .find(|widget| widget.has_css_class("reader"))
            .expect("the reader")
    }

    /// Whether the message `subject` is open in full: its subject can be selected.
    fn open_is(&self, subject: &str) -> bool {
        all::<gtk::Label>(&self.reader()).iter().any(|label| {
            label.has_css_class("subject") && label.is_selectable() && label.text() == subject
        })
    }

    fn open(&self, subject: &str) {
        self.list.select_row(self.line(subject).as_ref());
        until("the message", || self.open_is(subject));
    }

    fn delete(&self) -> gtk::Button {
        buttons(&self.reader(), "Delete").pop().expect("Delete")
    }

    fn undo(&self) -> Vec<gtk::Button> {
        buttons(&self.mail.window, "Undo")
            .into_iter()
            .filter(|button| button.is_visible())
            .collect()
    }

    /// Deletes the open message `subject` and waits for its line to go.
    fn deleted(&self, subject: &str) {
        self.delete().emit_clicked();
        until("its line to go", || !self.listed(subject));
        spin();
    }

    fn says(&self, words_: &str) -> bool {
        words(&self.mail.window).contains(words_)
    }
}

fn asked() -> Vec<String> {
    backend::ASKED.lock().unwrap().clone()
}

#[test]
#[ignore = "needs a private display"]
fn reader_delete_takes_the_message_shown_and_nothing_before_the_answer() {
    let shown = Shown::new();
    shown.folder("ada", "Archive");
    shown.open("ada Archive 2");
    backend::HOLD_DELETE.store(true, SeqCst);
    let button = shown.delete();
    button.emit_clicked();
    spin();
    assert_eq!(asked(), ["delete ada Archive 2"]);
    assert!(!button.is_sensitive(), "off while it runs");
    button.emit_clicked();
    spin();
    assert_eq!(asked().len(), 1, "asked once");
    assert!(
        shown.listed("ada Archive 2"),
        "nothing goes before the answer"
    );
    assert!(shown.open_is("ada Archive 2"));

    // Another is opened meanwhile, and the first again: its Delete is still off.
    shown.open("ada Archive 3");
    assert!(shown.delete().is_sensitive());
    shown.open("ada Archive 2");
    assert!(!shown.delete().is_sensitive());
    shown.open("ada Archive 3");

    backend::HOLD_DELETE.store(false, SeqCst);
    until("the line to go", || !shown.listed("ada Archive 2"));
    spin();
    assert!(shown.listed("ada Archive 3") && shown.listed("ada Archive 1"));
    assert!(shown.open_is("ada Archive 3"), "the open message stays");
    assert_eq!(shown.list.selected_row(), shown.line("ada Archive 3"));
}

#[test]
#[ignore = "needs a private display"]
fn reader_delete_says_why_it_was_refused_and_clears_the_message_when_it_goes() {
    let shown = Shown::new();
    shown.folder("ada", "Archive");
    shown.open("ada Archive 2");
    for why in [
        "it is already in the Trash",
        "this account has no Trash folder",
    ] {
        *backend::REFUSE.lock().unwrap() = Some(why.to_owned());
        shown.delete().emit_clicked();
        until("why not", || shown.says(why));
        assert!(shown.listed("ada Archive 2"));
        assert!(shown.open_is("ada Archive 2"));
        assert!(shown.delete().is_sensitive(), "it can be tried again");
        assert!(shown.undo().is_empty(), "nothing to undo");
    }
    shown.deleted("ada Archive 2");
    assert!(!shown.open_is("ada Archive 2"));
    assert!(buttons(&shown.reader(), "Delete").is_empty());
    assert!(shown.says("Moved to the Trash."));
    assert_eq!(shown.undo().len(), 1);
}

#[test]
#[ignore = "needs a private display"]
fn reader_delete_offers_undo_for_the_last_one_after_the_folder_is_changed() {
    let shown = Shown::new();
    shown.folder("ada", "Archive");
    shown.open("ada Archive 2");
    shown.deleted("ada Archive 2");
    shown.open("ada Archive 3");
    shown.deleted("ada Archive 3");
    assert_eq!(shown.undo().len(), 1, "one Undo, for the last");

    shown.folder("bob", "Archive");
    spin();
    shown.open("bob Archive 1");
    let undo = shown.undo().pop().expect("Undo, still");
    undo.emit_clicked();
    until("the answer", || {
        asked()
            .last()
            .is_some_and(|last| last.starts_with("put back"))
    });
    spin();
    assert_eq!(asked().last().unwrap(), "put back ada Archive 3");
    assert!(shown.listed("bob Archive 2"), "the folder shown stays");
    assert!(shown.open_is("bob Archive 1"), "and its open message");
    assert!(shown.undo().is_empty());

    shown.folder("ada", "Archive");
    assert!(shown.listed("ada Archive 3") && !shown.listed("ada Archive 2"));
}

#[test]
#[ignore = "needs a private display"]
fn reader_delete_undone_in_the_folder_shown_brings_the_line_back() {
    let shown = Shown::new();
    shown.folder("ada", "Archive");
    shown.open("ada Archive 2");
    shown.deleted("ada Archive 2");
    shown.open("ada Archive 1");
    shown.undo().pop().expect("Undo").emit_clicked();
    until("the line", || shown.listed("ada Archive 2"));
    spin();
    assert!(shown.open_is("ada Archive 1"), "the open message stays");
    assert_eq!(shown.list.selected_row(), shown.line("ada Archive 1"));
}

#[test]
#[ignore = "needs a private display"]
fn reader_delete_in_all_inboxes_takes_one_accounts_message_and_undo_returns_it() {
    let shown = Shown::new();
    shown.open("ada INBOX 2");
    shown.deleted("ada INBOX 2");
    assert_eq!(asked(), ["delete ada INBOX 2"]);
    assert!(shown.listed("bob INBOX 2"), "the other account's 2 stays");
    shown.undo().pop().expect("Undo").emit_clicked();
    until("the line", || shown.listed("ada INBOX 2"));
    assert_eq!(asked().last().unwrap(), "put back ada INBOX 2");
}

#[test]
#[ignore = "needs a private display"]
fn reader_shows_a_message_on_its_way_and_says_why_it_did_not_open() {
    let shown = Shown::new();
    shown.folder("ada", "Archive");
    backend::HOLD_READ.store(true, SeqCst);
    shown.list.select_row(shown.line("ada Archive 2").as_ref());
    spin();
    assert!(words(&shown.reader()).contains("ada Archive 2"), "its head");
    assert!(!shown.open_is("ada Archive 2"));
    assert!(!shown.delete().is_sensitive(), "nothing to act on yet");
    assert!(shown.says("Loading…"));
    backend::UNREADABLE.store(true, SeqCst);
    backend::HOLD_READ.store(false, SeqCst);
    until("why not", || {
        words(&shown.reader()).contains("This message couldn’t be opened")
    });
    assert!(words(&shown.reader()).contains("the server closed the connection"));
    assert!(buttons(&shown.reader(), "Delete").is_empty());

    backend::UNREADABLE.store(false, SeqCst);
    buttons(&shown.reader(), "Try again")
        .pop()
        .expect("Try again")
        .emit_clicked();
    until("the message", || shown.open_is("ada Archive 2"));
    assert!(shown.delete().is_sensitive());
}

#[test]
#[ignore = "needs a private display"]
fn reader_asks_nothing_of_the_network_for_a_message() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    server.set_nonblocking(true).expect("nonblocking");
    let at = server.local_addr().expect("its address");
    *backend::HTML.lock().unwrap() = Some(format!(
        "<html><head><link rel=stylesheet href=\"http://{at}/s.css\"></head><body>Seen <img src=\"http://{at}/p.png\">\
         <a href=\"http://{at}/page\">a page</a> <a href=\"javascript:alert(1)\">never</a></body></html>"
    ));
    let shown = Shown::new();
    shown.folder("ada", "Archive");
    shown.open("ada Archive 2");
    spin();
    assert!(all::<gtk::TextView>(&shown.reader()).iter().any(|view| {
        let buffer = view.buffer();
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .contains("Seen")
    }));
    // The one picture on the page is the letterhead's, of the person's own wallpaper.
    assert!(
        all::<gtk::Picture>(&shown.reader())
            .iter()
            .all(|picture| picture.has_css_class("wall"))
    );
    assert_eq!(
        server.accept().map(drop).map_err(|err| err.kind()),
        Err(std::io::ErrorKind::WouldBlock),
        "nothing was fetched"
    );
}

#[test]
#[ignore = "needs a private display"]
fn reader_a_line_pressed_while_one_inbox_is_slow_opens_its_own_message() {
    let shown = Shown::new();
    spin();
    backend::NEW.store(true, SeqCst);
    backend::HOLD_BOB.store(true, SeqCst);
    all::<gtk::Button>(&shown.mail.window)
        .into_iter()
        .find(|button| button.tooltip_text().is_some_and(|text| text == "Refresh"))
        .expect("Refresh")
        .emit_clicked();
    spin();
    shown.open("ada INBOX 2");
    shown.delete().emit_clicked();
    spin();
    backend::HOLD_BOB.store(false, SeqCst);
    assert_eq!(asked(), ["delete ada INBOX 2"]);
    assert!(shown.listed("ada INBOX 4"));
}
