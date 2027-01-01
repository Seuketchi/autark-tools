//! Accounts added and removed elsewhere while Mail is open: the app's own window over a stand-in `backend`
//! (`testing/stub.rs`, since a stand-in mail server can't be reached), so there are folders and an open
//! message to keep. That the signal on the bus reaches the window is `add_account_test`'s to check. It opens a
//! window: run it in the look harness's headless session (`tests/look/session.sh`),
//! `cargo test -p autark-mail --test accounts_change -- --ignored add`.

#![allow(dead_code)] // The real window and logic files carry more than this uses.

use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

/// What `src/backend.rs` gives the window and compose, from a list the test changes.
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

/// The labels' words under `root`, run together; a label saying nothing (a count of none) is left out.
fn words(root: &impl IsA<gtk::Widget>) -> String {
    all::<gtk::Label>(root)
        .iter()
        .map(|label| label.text().to_string())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn button(root: &impl IsA<gtk::Widget>, label: &str) -> Option<gtk::Button> {
    all::<gtk::Button>(root)
        .into_iter()
        .find(|button| button.label().is_some_and(|text| text == label) || words(button) == label)
}

fn rows(list: &gtk::ListBox) -> Vec<gtk::ListBoxRow> {
    (0..).map_while(|index| list.row_at_index(index)).collect()
}

/// The sidebar's lines after "All inboxes" and "Unsent drafts".
fn lines(sidebar: &gtk::ListBox) -> Vec<String> {
    rows(sidebar).iter().skip(2).map(words).collect()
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
    backend::hold_next();
    let mail = window::Mail::new(&app);
    mail.window.present();
    let reads = || backend::LISTS.load(std::sync::atomic::Ordering::SeqCst);
    let pages = || backend::PAGES.load(std::sync::atomic::Ordering::SeqCst);
    until("the first load", || reads() == 1);
    backend::add("bob");
    backend::changed();
    spin();
    backend::let_go();

    let lists: Vec<gtk::ListBox> = all(&mail.window);
    let (sidebar, list) = (lists[0].clone(), lists[1].clone());
    let has = |name: &str| lines(&sidebar).contains(&format!("{name}@x.org"));
    until("both accounts", || has("ada") && has("bob"));

    // It opens on All inboxes: the Inbox of every account, listed together.
    let all_row = || sidebar.row_at_index(0);
    let title = || {
        all::<gtk::Label>(&mail.window)
            .into_iter()
            .find(|label| label.has_css_class("app-title"))
            .expect("the title")
            .text()
    };
    let lists_both = || {
        let words = words(&list);
        words.contains("ada INBOX 3") && words.contains("bob INBOX 3")
    };
    until("both inboxes", lists_both);
    assert_eq!(sidebar.selected_row(), all_row(), "All inboxes");
    assert_eq!(title(), "All inboxes");

    // Each account's Inbox still opens by itself.
    for (account, other) in [("ada", "bob"), ("bob", "ada")] {
        sidebar.select_row(Some(&folder_row(&sidebar, account, "Inbox")));
        until("its inbox alone", || {
            let words = words(&list);
            words.contains(&format!("{account} INBOX 3"))
                && !words.contains(&format!("{other} INBOX"))
        });
        assert_eq!(title(), "Inbox");
    }

    // A slow answer for what was left is dropped.
    sidebar.select_row(all_row().as_ref());
    sidebar.select_row(Some(&folder_row(&sidebar, "ada", "Archive")));
    until("the folder", || words(&list).contains("ada Archive 2"));
    spin();
    assert!(!words(&list).contains("INBOX"), "{}", words(&list));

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
    backend::hold_next();
    let before = reads();
    backend::add("carol");
    backend::changed();
    until("the read", || reads() > before);
    backend::add("dave");
    backend::changed();
    spin();
    backend::let_go();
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
    let retry = button(&mail.window, "Try again").expect("Try again");
    assert!(retry.is_visible());
    // And no longer said once it has been read.
    backend::DOWN.store(false, std::sync::atomic::Ordering::SeqCst);
    backend::changed();
    until("the error to go", || {
        !words(&mail.window).contains("it stopped")
    });
    assert!(!retry.is_visible());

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
    let sender = || {
        let compose = || {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|top| top.downcast::<gtk::Window>().ok())
                .find(|top| {
                    top.is_visible() && top.title().is_some_and(|title| title == "New message")
                })
        };
        until("the compose window", || compose().is_some());
        let window = compose().unwrap();
        let from = all::<gtk::DropDown>(&window)[0]
            .selected_item()
            .and_downcast::<gtk::StringObject>()
            .expect("a sender")
            .string();
        window.close();
        spin();
        from.to_string()
    };
    button(&mail.window, "Reply").expect("Reply").emit_clicked();
    assert_eq!(sender(), "bob@x.org <bob@x.org>");
    // With two accounts at one address, from the one the message is in, not the first at that address.
    backend::add_at("twin", "carol@x.org");
    backend::changed();
    until("the twin", || has("twin"));
    let read = |account: &str| {
        sidebar.select_row(Some(&folder_row(&sidebar, account, "Archive")));
        until("its folder", || {
            words(&list).contains(&format!("{account} Archive 2"))
        });
        list.select_row(list.row_at_index(1).as_ref());
        until("its message", || open(&format!("{account} Archive 2")));
    };
    read("twin");
    button(&mail.window, "Reply").expect("Reply").emit_clicked();
    assert_eq!(sender(), "twin@x.org <carol@x.org>");
    // A kept draft knows only the address it was from.
    let kept = drafts::Draft {
        from: "carol@x.org".to_owned(),
        ..Default::default()
    };
    compose::open(&mail, kept);
    assert_eq!(sender(), "carol@x.org <carol@x.org>");
    read("bob");

    // The open one removed.
    backend::remove("bob");
    backend::changed();
    until("bob gone", || !has("bob"));
    until("All inboxes again", || {
        words(&list).contains("carol INBOX 3")
    });
    assert!(!open("bob Archive 2"));
    assert_eq!(sidebar.selected_row(), all_row());

    // In All inboxes, one added brings its Inbox into the list and one removed takes it out.
    backend::add("fay");
    backend::changed();
    until("fay's inbox", || words(&list).contains("fay INBOX 3"));
    backend::remove("fay");
    backend::changed();
    until("fay's inbox gone", || {
        !words(&list).contains("fay INBOX") && words(&list).contains("carol INBOX 3")
    });
    assert_eq!(sidebar.selected_row(), all_row());

    // While the drafts are shown, they stay.
    sidebar.select_row(sidebar.row_at_index(1).as_ref());
    until("the drafts", || !words(&list).contains("carol INBOX"));
    backend::remove("dave");
    backend::changed();
    until("dave gone", || !has("dave"));
    spin();
    assert_eq!(sidebar.selected_row(), sidebar.row_at_index(1));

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

    // A new name shows in its heading.
    backend::rename("twin", "Work");
    backend::changed();
    until("the new name", || {
        lines(&sidebar).contains(&"Work".to_owned())
    });

    // A status that has moved on from a failed read is left alone by the next good one.
    backend::DOWN.store(true, std::sync::atomic::Ordering::SeqCst);
    backend::changed();
    until("why not", || words(&mail.window).contains("it stopped"));
    backend::DOWN.store(false, std::sync::atomic::Ordering::SeqCst);
    sidebar.select_row(Some(&folder_row(&sidebar, "carol", "Archive")));
    let counted = logic::count_line(3, false, "");
    until("the count", || words(&mail.window).contains(&counted));
    let before = reads();
    backend::changed();
    until("the read", || reads() > before);
    spin();
    assert!(words(&mail.window).contains(&counted), "the count stays");

    // The last ones removed, and one added to none.
    for name in ["carol", "bad", "ada", "twin"] {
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

    // An older read that answers late, a look at a change or a full load, doesn't undo a newer full load.
    let retry = button(&mail.window, "Try again").expect("Try again");
    let older: [(&str, &dyn Fn()); 2] = [
        ("zed", &backend::changed),
        ("yan", &|| retry.emit_clicked()),
    ];
    for (name, start) in older {
        backend::hold_next();
        let before = reads();
        start();
        until("the older read", || reads() > before);
        backend::add(name);
        retry.emit_clicked();
        until("the newer one", || has(name));
        backend::let_go();
        spin();
        assert!(has(name), "{name} stays");
    }
    // And a change after it is still taken.
    backend::remove("zed");
    backend::changed();
    until("zed gone", || !has("zed"));
}
