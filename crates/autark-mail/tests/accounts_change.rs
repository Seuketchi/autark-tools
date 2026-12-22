//! Accounts added and removed elsewhere while Mail is open: the app's own window over a stand-in `backend` (as
//! `examples/fake_mail.rs` does, since a stand-in mail server can't be reached), so there are folders and an open
//! message to keep. That the signal on the bus reaches the window is `add_account_test`'s to check. It opens a
//! window: run it in the look harness's headless session (`tests/look/session.sh`),
//! `cargo test -p autark-mail --test accounts_change -- --ignored add`.

#![allow(dead_code)] // The real window and logic files carry more than this uses.

use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

#[path = "../src/compose.rs"]
mod compose;
#[path = "../src/drafts.rs"]
mod drafts;
#[path = "../src/logic.rs"]
mod logic;
#[path = "../src/window.rs"]
mod window;

/// What `src/backend.rs` gives the window and compose, from a list the test changes.
mod backend {
    use std::cell::RefCell;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use autark_accounts::model::{self, Account};
    use autark_pim::imap::{Folder, Summary};
    use autark_pim::mime::{Message, Outgoing};

    static ACCOUNTS: Mutex<Vec<Account>> = Mutex::new(Vec::new());
    /// The accounts service is not answering.
    pub static DOWN: AtomicBool = AtomicBool::new(false);
    /// Keeps a list that has been read from being answered.
    pub static HOLD: AtomicBool = AtomicBool::new(false);
    /// How often the list was read, and a folder's messages.
    pub static LISTS: AtomicUsize = AtomicUsize::new(0);
    pub static PAGES: AtomicUsize = AtomicUsize::new(0);

    thread_local! {
        static CHANGED: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
    }

    pub fn add(name: &str) {
        let mut account = model::preset("fastmail", &format!("{name}@x.org")).unwrap();
        account.id = name.to_owned();
        ACCOUNTS.lock().unwrap().push(account);
    }

    pub fn remove(name: &str) {
        ACCOUNTS
            .lock()
            .unwrap()
            .retain(|account| account.id != name);
    }

    /// What the accounts service's signal does.
    pub fn changed() {
        CHANGED.with_borrow_mut(|changed| changed.as_mut().expect("Mail follows the accounts")());
    }

    pub async fn follow_accounts(changed: impl FnMut() + 'static) {
        CHANGED.set(Some(Box::new(changed)));
    }

    pub fn accounts() -> Result<Vec<Account>, String> {
        let list = ACCOUNTS.lock().unwrap().clone();
        LISTS.fetch_add(1, Ordering::SeqCst);
        while HOLD.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if DOWN.load(Ordering::SeqCst) {
            return Err("the accounts service: it stopped".to_owned());
        }
        Ok(list)
    }

    /// Inbox and Archive; `bad`'s sign-in fails.
    pub fn folders(account: &Account) -> Result<Vec<Folder>, String> {
        if account.id == "bad" {
            return Err(format!("{}: wrong password", account.name));
        }
        Ok(["INBOX", "Archive"]
            .map(|name| Folder {
                name: name.to_owned(),
                delimiter: "/".to_owned(),
                flags: Vec::new(),
            })
            .into())
    }

    fn subject(account: &Account, folder: &str, uid: u32) -> String {
        format!("{} {folder} {uid}", account.id)
    }

    pub fn page(
        account: &Account,
        folder: &str,
        _query: &str,
        _below: Option<u32>,
        _count: usize,
    ) -> Result<super::logic::Page, String> {
        PAGES.fetch_add(1, Ordering::SeqCst);
        let summaries = [3, 2, 1]
            .map(|uid| Summary {
                uid,
                subject: subject(account, folder, uid),
                ..Summary::default()
            })
            .into();
        Ok(super::logic::Page {
            summaries,
            more: false,
        })
    }

    pub fn read(account: &Account, folder: &str, uid: u32) -> Result<Message, String> {
        Ok(Message {
            subject: subject(account, folder, uid),
            ..Message::default()
        })
    }

    pub fn trash(_: &Account, _: &str, _: u32) -> Result<(), String> {
        Ok(())
    }

    pub fn send(_: &Account, _: Outgoing) -> Result<super::logic::Sent, String> {
        Ok(super::logic::Sent::Done)
    }

    pub fn unlock() -> Result<(), String> {
        Ok(())
    }
}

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

/// The labels' words under `root`, run together.
fn words(root: &impl IsA<gtk::Widget>) -> String {
    all::<gtk::Label>(root)
        .iter()
        .map(|label| label.text().to_string())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn button(root: &impl IsA<gtk::Widget>, label: &str) -> Option<gtk::Button> {
    all::<gtk::Button>(root)
        .into_iter()
        .find(|button| button.label().is_some_and(|text| text == label))
}

fn rows(list: &gtk::ListBox) -> Vec<gtk::ListBoxRow> {
    (0..).map_while(|index| list.row_at_index(index)).collect()
}

/// The sidebar's lines after "Unsent drafts".
fn lines(sidebar: &gtk::ListBox) -> Vec<String> {
    rows(sidebar).iter().skip(1).map(words).collect()
}

fn folder_row(sidebar: &gtk::ListBox, account: &str, folder: &str) -> gtk::ListBoxRow {
    let heading = format!("{account}@x.org");
    rows(sidebar)
        .into_iter()
        .skip_while(|row| words(row) != heading)
        .find(|row| words(row) == folder)
        .unwrap_or_else(|| panic!("no {folder} of {account}"))
}

#[test]
#[ignore = "needs a private display"]
fn accounts_added_and_removed_elsewhere_leave_what_is_open_alone() {
    for name in ["XDG_RUNTIME_DIR", "HOME"] {
        let value = std::env::var(name).unwrap_or_default();
        assert!(
            value.starts_with("/tmp/"),
            "this test opens windows and keeps a draft: run it in a headless session, not {name}={value}"
        );
    }
    gtk::init().expect("a private display");
    let app = gtk::Application::builder()
        .application_id("org.autark.MailAccountsTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).expect("registered");

    // One added while the first load is under way.
    backend::add("ada");
    backend::HOLD.store(true, std::sync::atomic::Ordering::SeqCst);
    let mail = window::Mail::new(&app);
    mail.window.present();
    let reads = || backend::LISTS.load(std::sync::atomic::Ordering::SeqCst);
    let pages = || backend::PAGES.load(std::sync::atomic::Ordering::SeqCst);
    until("the first load", || reads() == 1);
    backend::add("bob");
    backend::changed();
    spin();
    backend::HOLD.store(false, std::sync::atomic::Ordering::SeqCst);

    let lists: Vec<gtk::ListBox> = all(&mail.window);
    let (sidebar, list) = (lists[0].clone(), lists[1].clone());
    let has = |name: &str| lines(&sidebar).contains(&format!("{name}@x.org"));
    until("both accounts", || has("ada") && has("bob"));

    // A message of bob's is open.
    let archive = folder_row(&sidebar, "bob", "Archive");
    sidebar.select_row(Some(&archive));
    until("the folder", || words(&list).contains("bob Archive 2"));
    let line = list.row_at_index(1).expect("a message");
    list.select_row(Some(&line));
    let open = |subject: &str| {
        all::<gtk::Label>(&mail.window).iter().any(|label| {
            label.has_css_class("subject") && label.is_selectable() && label.text() == subject
        })
    };
    until("the message", || open("bob Archive 2"));
    spin();
    let listed = pages();
    let untouched = || {
        assert_eq!(
            sidebar.selected_row().as_ref(),
            Some(&archive),
            "the folder"
        );
        assert_eq!(
            list.selected_row().as_ref(),
            Some(&line),
            "the message's line"
        );
        assert!(open("bob Archive 2"), "the open message");
        assert_eq!(pages(), listed, "nothing is listed again");
    };

    // Added, with another while the first of them is being read.
    backend::HOLD.store(true, std::sync::atomic::Ordering::SeqCst);
    let before = reads();
    backend::add("carol");
    backend::changed();
    until("the read", || reads() > before);
    backend::add("dave");
    backend::changed();
    spin();
    backend::HOLD.store(false, std::sync::atomic::Ordering::SeqCst);
    until("carol and dave", || has("carol") && has("dave"));
    spin();
    untouched();
    folder_row(&sidebar, "dave", "Archive");

    // A change that can't be read is said, and nothing is taken away.
    backend::DOWN.store(true, std::sync::atomic::Ordering::SeqCst);
    backend::changed();
    until("why not", || words(&mail.window).contains("it stopped"));
    untouched();
    assert!(has("ada") && has("carol"));
    backend::DOWN.store(false, std::sync::atomic::Ordering::SeqCst);

    // Another account removed.
    backend::remove("ada");
    backend::changed();
    until("ada gone", || !has("ada"));
    spin();
    untouched();
    assert_eq!(
        lines(&sidebar),
        [
            "bob@x.org",
            "Inbox",
            "Archive",
            "carol@x.org",
            "Inbox",
            "Archive",
            "dave@x.org",
            "Inbox",
            "Archive"
        ]
    );
    // A reply still goes from the account the message is in.
    button(&mail.window, "Reply").expect("Reply").emit_clicked();
    let compose = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .find(|top| top.is_visible() && top.title().is_some_and(|title| title == "New message"))
    };
    until("the reply", || compose().is_some());
    let reply = compose().unwrap();
    let from = all::<gtk::DropDown>(&reply)[0]
        .selected_item()
        .and_downcast::<gtk::StringObject>()
        .expect("a sender")
        .string();
    assert!(from.contains("bob@x.org"), "from {from}");
    reply.close();
    spin();

    // The open one removed.
    backend::remove("bob");
    backend::changed();
    until("bob gone", || !has("bob"));
    until("another inbox", || words(&list).contains("carol INBOX 3"));
    assert!(!open("bob Archive 2"));
    assert_eq!(
        sidebar.selected_row(),
        Some(folder_row(&sidebar, "carol", "Inbox"))
    );

    // While the drafts are shown, they stay.
    sidebar.select_row(sidebar.row_at_index(0).as_ref());
    until("the drafts", || !words(&list).contains("carol INBOX"));
    backend::remove("dave");
    backend::changed();
    until("dave gone", || !has("dave"));
    spin();
    assert_eq!(sidebar.selected_row(), sidebar.row_at_index(0));

    // One that can't sign in says so.
    backend::add("bad");
    backend::changed();
    until("why", || words(&mail.window).contains("wrong password"));
    assert!(has("bad"));

    // Added again, it is there once.
    backend::add("ada");
    backend::changed();
    until("ada again", || has("ada"));
    spin();
    assert_eq!(
        lines(&sidebar)
            .iter()
            .filter(|line| *line == "ada@x.org")
            .count(),
        1
    );
    folder_row(&sidebar, "ada", "Archive");

    // The last ones removed, and one added to none.
    for name in ["carol", "bad", "ada"] {
        backend::remove(name);
    }
    backend::changed();
    until("the button", || {
        button(&mail.window, "Add account").is_some()
    });
    assert!(rows(&sidebar).is_empty());
    assert!(!button(&mail.window, "New message").unwrap().is_sensitive());
    backend::add("eve");
    backend::changed();
    until("eve", || has("eve"));
}
