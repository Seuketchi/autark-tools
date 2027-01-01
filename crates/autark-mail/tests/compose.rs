//! The writing window: a message goes once, and is never lost. The app's own window over a stand-in backend whose
//! sends the test answers. Each test opens a window, so run them one to a process in a headless session:
//! `tests/look/pim.sh test mail writing_`.

#![allow(dead_code)] // The real window and logic files carry more than this uses.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_pim::mime::Attachment;
use gtk::prelude::*;
use gtk::{gio, glib};

#[path = "../testing/stub.rs"]
mod stub;
/// The stand-in, with every send held until the test says how it went.
mod backend {
    use std::sync::{Condvar, Mutex};

    use autark_accounts::model::Account;
    use autark_pim::mime::Outgoing;

    pub use super::stub::*;

    /// Every message handed to the server.
    pub static SENT: Mutex<Vec<Outgoing>> = Mutex::new(Vec::new());
    static ANSWER: Mutex<Option<Result<super::logic::Sent, String>>> = Mutex::new(None);
    static GIVEN: Condvar = Condvar::new();

    pub fn answer(how: Result<super::logic::Sent, String>) {
        *ANSWER.lock().unwrap() = Some(how);
        GIVEN.notify_all();
    }

    pub fn send(_: &Account, message: Outgoing) -> Result<super::logic::Sent, String> {
        SENT.lock().unwrap().push(message);
        let mut answer = ANSWER.lock().unwrap();
        loop {
            match answer.take() {
                Some(how) => return how,
                None => answer = GIVEN.wait(answer).unwrap(),
            }
        }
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

use drafts::Draft;
use logic::Sent;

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
        .filter(|label| label.is_mapped() || !root.is_mapped())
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

#[track_caller]
fn press(root: &impl IsA<gtk::Widget>, name: &str) {
    button(root, name)
        .unwrap_or_else(|| panic!("no button {name:?} among: {}", words(root)))
        .emit_clicked();
}

/// The window of that title that is on screen.
fn titled(title: &str) -> Option<gtk::Window> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .find(|window| window.is_visible() && window.title().is_some_and(|t| t == title))
}

struct Shown {
    app: gtk::Application,
    mail: Rc<window::Mail>,
}

impl Shown {
    fn new() -> Self {
        for name in ["XDG_RUNTIME_DIR", "HOME"] {
            let value = std::env::var(name).unwrap_or_default();
            assert!(
                value.starts_with("/tmp/"),
                "this test opens a window and keeps drafts: run it in a headless session, not {name}={value}"
            );
        }
        let _ = std::fs::remove_dir_all(drafts::dir());
        gtk::init().expect("a private display");
        let app = gtk::Application::builder()
            .application_id("org.autark.MailWritingTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).expect("registered");
        backend::add("ada");
        let mail = window::Mail::new(&app);
        mail.window.present();
        until("the account", || !mail.accounts().is_empty());
        Self { app, mail }
    }

    /// The writing window on `draft`.
    fn write(&self, draft: Draft) -> gtk::Window {
        compose::open(&self.mail, draft);
        let mut window = None;
        until("the writing window", || {
            window = titled("New message");
            window.as_ref().is_some_and(|window| window.is_mapped())
        });
        window.unwrap()
    }
}

fn letter(to: &str) -> Draft {
    Draft {
        from: "ada@x.org".into(),
        to: to.into(),
        subject: "Dinner".into(),
        body: "Saturday?".into(),
        ..Draft::default()
    }
}

/// The drafts on disk.
fn kept() -> Vec<Draft> {
    drafts::load(&drafts::dir())
}

fn sends() -> usize {
    backend::SENT.lock().unwrap().len()
}

fn gone_line() -> String {
    format!("ada: {} (closed)", autark_pim::smtp::MAY_HAVE_GONE)
}

/// Under this many frames in 400 ms nothing is moving: a motion draws some twenty.
const AT_REST: u32 = 5;

/// Frames the clock of `window` draws in the next 400 ms.
fn frames(window: &gtk::Window) -> u32 {
    let clock = window.frame_clock().expect("a shown window");
    let counted = Rc::new(Cell::new(0));
    let count = counted.clone();
    let listening = clock.connect_update(move |_| count.set(count.get() + 1));
    spin(400);
    clock.disconnect(listening);
    counted.get()
}

fn body(window: &gtk::Window) -> gtk::TextBuffer {
    all::<gtk::TextView>(window)
        .pop()
        .expect("the text")
        .buffer()
}

fn text(buffer: &gtk::TextBuffer) -> String {
    let (start, end) = buffer.bounds();
    buffer.text(&start, &end, false).to_string()
}

fn subject(window: &gtk::Window) -> gtk::Entry {
    all::<gtk::Entry>(window).pop().expect("the subject")
}

/// The first sheet of the drafts' page.
fn sheet(shown: &Shown) -> Option<gtk::Button> {
    all::<gtk::Button>(&shown.mail.window)
        .into_iter()
        .find(|button| button.has_css_class("sheet") && button.is_mapped())
}

fn show_drafts(shown: &Shown) {
    let mut line = None;
    until("the drafts' line", || {
        line = all::<gtk::ListBoxRow>(&shown.mail.window)
            .into_iter()
            .find(|row| row.is_visible() && words(row).starts_with("Unsent drafts"));
        line.is_some()
    });
    let row = line.expect("the drafts' line");
    let list = row
        .parent()
        .and_downcast::<gtk::ListBox>()
        .expect("its list");
    list.select_row(Some(&row));
    until("the sheets", || sheet(shown).is_some());
}

/// Presses the sheet on the drafts' page and waits for its writing window.
fn go_on(shown: &Shown) -> gtk::Window {
    sheet(shown).expect("a sheet").emit_clicked();
    let mut window = None;
    until("the writing window", || {
        window = titled("New message");
        window.as_ref().is_some_and(|window| window.is_mapped())
    });
    window.unwrap()
}

fn close(window: &gtk::Window) {
    window.close();
    until("the window to close", || titled("New message").is_none());
    spin(300);
}

/// A letter kept under Unsent drafts, and Mail turned to them.
fn kept_and_listed(shown: &Shown) {
    let window = shown.write(letter("bo@x.org"));
    body(&window).set_text("first");
    until("the draft on disk", || kept().len() == 1);
    close(&window);
    show_drafts(shown);
}

#[test]
#[ignore = "needs a private display"]
fn writing_a_draft_edited_from_the_drafts_page_opens_as_last_written() {
    let shown = Shown::new();
    kept_and_listed(&shown);
    let window = go_on(&shown);
    body(&window).set_text("second, much longer");
    spin(1300);
    close(&window);
    let window = go_on(&shown);
    assert_eq!(text(&body(&window)), "second, much longer");
}

#[test]
#[ignore = "needs a private display"]
fn writing_a_draft_that_may_have_gone_says_so_from_the_drafts_page() {
    let shown = Shown::new();
    kept_and_listed(&shown);
    let window = go_on(&shown);
    press(&window, "Send");
    until("the send", || sends() == 1);
    backend::answer(Err(gone_line()));
    until("the warning", || button(&window, "Send again…").is_some());
    close(&window);
    let window = go_on(&shown);
    assert!(button(&window, "Send").is_none(), "{}", words(&window));
    assert!(
        button(&window, "Send again…").is_some(),
        "{}",
        words(&window)
    );
}

#[test]
#[ignore = "needs a private display"]
fn writing_a_message_emptied_for_a_moment_is_still_kept_and_sent() {
    let shown = Shown::new();
    let window = shown.write(Draft::default());
    let subject = subject(&window);
    subject.set_text("x");
    until("the draft on disk", || kept().len() == 1);
    subject.set_text("");
    until("nothing to keep", || kept().is_empty());
    subject.set_text("Dinner");
    body(&window).set_text("A long letter that took an hour");
    all::<gtk::Entry>(&window)[0].set_text("bo@x.org");
    until("kept again", || {
        kept().first().is_some_and(|draft| draft.to == "bo@x.org")
    });
    press(&window, "Send");
    until("the send", || sends() == 1);
}

#[test]
#[ignore = "needs a private display"]
fn writing_one_press_sends_once_and_closing_does_not_lose_it() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    let send = button(&window, "Send").expect("Send");
    let discard = button(&window, "Discard").expect("Discard");
    send.emit_clicked();
    send.emit_clicked();
    until("the send", || sends() == 1);
    assert!(!send.is_sensitive() && !discard.is_sensitive());
    assert!(words(&window).contains("Sending…"), "{}", words(&window));
    discard.emit_clicked();
    send.emit_clicked();
    window.close();
    spin(300);
    assert!(!window.is_visible(), "closing hides it");
    assert_eq!(sends(), 1, "one press, one send");
    let [draft] = &kept()[..] else {
        panic!("the draft is on disk while it goes")
    };
    assert!(draft.unsure, "no answer yet: it may have gone");
    backend::answer(Ok(Sent::Done));
    until("the draft to go", || kept().is_empty());
    until("Mail to say it", || {
        words(&shown.mail.window).contains("Sent.")
    });
    spin(300);
    assert!(titled("New message").is_none());
}

#[test]
#[ignore = "needs a private display"]
fn writing_a_failed_send_keeps_the_draft_and_offers_try_again() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    press(&window, "Send");
    until("the send", || sends() == 1);
    backend::answer(Err("ada: the server said: 554 no".into()));
    until("the offer", || button(&window, "Try again").is_some());
    let said = words(&window);
    assert!(said.contains("554 no"), "{said}");
    assert!(said.contains("Kept under Unsent drafts"), "{said}");
    let [draft] = &kept()[..] else {
        panic!("the draft is kept")
    };
    assert!(!draft.unsure);
    assert_eq!(draft.body, "Saturday?");
    press(&window, "Try again");
    until("the second send", || sends() == 2);
    backend::answer(Ok(Sent::NoCopy("no Sent folder".into())));
    until("the draft to go", || kept().is_empty());
    until("the window to close", || titled("New message").is_none());
    assert!(words(&shown.mail.window).contains("No copy was put in Sent"));
}

/// Lets the drafts' folder be written to, or not.
fn drafts_writable(yes: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::Permissions::from_mode(if yes { 0o700 } else { 0o500 });
    std::fs::create_dir_all(drafts::dir()).expect("the drafts' folder");
    std::fs::set_permissions(drafts::dir(), mode).expect("its mode");
}

#[test]
#[ignore = "needs a private display"]
fn writing_closing_mail_when_a_draft_cannot_be_kept_keeps_it_on_screen() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    body(&window).set_text("first");
    until("the draft on disk", || kept().len() == 1);
    drafts_writable(false);
    body(&window).set_text("first and an hour more");
    shown.mail.window.close();
    spin(500);
    drafts_writable(true);
    assert!(shown.mail.window.is_visible(), "Mail stays");
    assert!(window.is_visible());
    let said = words(&window);
    assert!(said.contains("Couldn't keep the draft"), "{said}");
    assert_eq!(text(&body(&window)), "first and an hour more");
}

#[test]
#[ignore = "needs a private display"]
fn writing_nothing_goes_when_it_cannot_first_be_marked_as_maybe_gone() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    body(&window).set_text("first");
    until("the draft on disk", || kept().len() == 1);
    drafts_writable(false);
    press(&window, "Send");
    spin(500);
    drafts_writable(true);
    assert_eq!(sends(), 0);
    let said = words(&window);
    assert!(said.contains("Not sent. Couldn't keep the draft"), "{said}");
    assert!(!said.contains("Sending…"), "{said}");
    press(&window, "Send");
    until("the send", || sends() == 1);
}

#[test]
#[ignore = "needs a private display"]
fn writing_a_failure_after_closing_brings_the_window_back() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    press(&window, "Send");
    until("the send", || sends() == 1);
    window.close();
    spin(200);
    backend::answer(Err("ada: no".into()));
    until("the window", || window.is_mapped());
    assert!(button(&window, "Try again").is_some());
    assert_eq!(kept().len(), 1);
}

#[test]
#[ignore = "needs a private display"]
fn writing_closing_mail_while_it_goes_keeps_the_outcome() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    press(&window, "Send");
    until("the send", || sends() == 1);
    shown.mail.window.close();
    spin(300);
    assert_eq!(kept().len(), 1, "still on disk");
    backend::answer(Ok(Sent::Done));
    until("the draft to go", || kept().is_empty());
}

#[test]
#[ignore = "needs a private display"]
fn writing_a_failure_after_mail_has_closed_shows_no_window() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    press(&window, "Send");
    until("the send", || sends() == 1);
    // As when the app's window goes: nothing keeps Mail, so it is destroyed and takes the writing window with it.
    let Shown { app: _app, mail } = shown;
    mail.window.close();
    drop(mail);
    spin(300);
    backend::answer(Err("ada: no".into()));
    until("the draft, known not to have gone", || {
        kept().first().is_some_and(|draft| !draft.unsure)
    });
    spin(300);
    assert!(titled("New message").is_none());
    assert!(!window.is_realized());
}

#[test]
#[ignore = "needs a private display"]
fn writing_what_may_have_gone_is_never_offered_as_unsent() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    press(&window, "Send");
    until("the send", || sends() == 1);
    backend::answer(Err(gone_line()));
    until("the warning", || button(&window, "Send again…").is_some());
    let said = words(&window);
    assert!(said.contains("may have gone"), "{said}");
    // Sent may hold no copy of it, so that is not where to look.
    assert!(said.contains("even if Sent doesn't show it"), "{said}");
    assert!(button(&window, "Try again").is_none());
    assert!(button(&window, "Send").is_none());
    let [draft] = &kept()[..] else {
        panic!("the draft is kept")
    };
    assert!(draft.unsure);
    window.close();
    until("the window to close", || titled("New message").is_none());
    // Opened again from Unsent drafts, it still says so, and asks before it goes.
    let window = shown.write(kept().remove(0));
    assert!(
        words(&window).contains("may have gone"),
        "{}",
        words(&window)
    );
    assert!(button(&window, "Send").is_none());
    press(&window, "Send again…");
    until("the question", || titled("Send this again?").is_some());
    let question = titled("Send this again?").unwrap();
    press(&question, "Keep writing");
    spin(300);
    assert_eq!(sends(), 1, "nothing goes without a yes");
    press(&window, "Send again…");
    until("the question", || titled("Send this again?").is_some());
    press(&titled("Send this again?").unwrap(), "Send again");
    until("the second send", || sends() == 2);
}

#[test]
#[ignore = "needs a private display"]
fn writing_what_may_have_gone_stays_so_after_a_later_plain_failure() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    press(&window, "Send");
    until("the send", || sends() == 1);
    backend::answer(Err(gone_line()));
    until("the warning", || button(&window, "Send again…").is_some());
    press(&window, "Send again…");
    until("the question", || titled("Send this again?").is_some());
    press(&titled("Send this again?").unwrap(), "Send again");
    until("the second send", || sends() == 2);
    // The same message to the server, so that whoever gets both can tell.
    let ids: Vec<String> = (backend::SENT.lock().unwrap().iter())
        .map(|message| message.message_id.clone())
        .collect();
    assert_eq!(ids[0], ids[1]);
    backend::answer(Err("ada: can't reach the server".into()));
    until("the answer", || !words(&window).contains("Sending…"));
    spin(300);
    let said = words(&window);
    assert!(said.contains("can't reach the server"), "{said}");
    assert!(said.contains("may have gone"), "{said}");
    assert!(button(&window, "Try again").is_none(), "{said}");
    assert!(
        button(&window, "Send again…").is_some(),
        "the first may have gone"
    );
    assert!(kept()[0].unsure);
}

/// Presses Send again and says so to the question.
fn send_again(window: &gtk::Window) {
    press(window, "Send again…");
    until("the question", || titled("Send this again?").is_some());
    press(&titled("Send this again?").unwrap(), "Send again");
}

#[test]
#[ignore = "needs a private display"]
fn writing_an_edit_after_what_may_have_gone_is_a_new_message() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    press(&window, "Send");
    until("the send", || sends() == 1);
    backend::answer(Err(gone_line()));
    until("the warning", || button(&window, "Send again…").is_some());
    body(&window).set_text("Sunday, not Saturday!");
    send_again(&window);
    until("the second send", || sends() == 2);
    // Under the old ID a server that got the first would drop the correction.
    let sent = backend::SENT.lock().unwrap();
    assert_ne!(sent[0].message_id, sent[1].message_id);
}

#[test]
#[ignore = "needs a private display"]
fn writing_what_may_have_gone_keeps_its_id_when_reopened_as_it_was() {
    let shown = Shown::new();
    let window = shown.write(Draft {
        unsure: true,
        message_id: "<first@x.org>".into(),
        ..letter("Bo <bo@x.org>")
    });
    spin(1300);
    send_again(&window);
    until("the send", || sends() == 1);
    assert_eq!(backend::SENT.lock().unwrap()[0].message_id, "<first@x.org>");
}

#[test]
#[ignore = "needs a private display"]
fn writing_nothing_is_attached_to_what_is_on_its_way() {
    let shown = Shown::new();
    let window = shown.write(Draft {
        id: "going".into(),
        ..letter("bo@x.org")
    });
    press(&window, "Send");
    until("the send", || sends() == 1);
    let path = drafts::dir().with_file_name("late.bin");
    std::fs::write(&path, b"late").expect("a file to attach");
    let compose = shown.mail.composing("going").expect("its window");
    glib::spawn_future_local(async move { compose.attach_files(vec![path]).await });
    spin(1300);
    assert!(kept()[0].attachments.is_empty(), "not in what went");
}

/// A writing window with a file being read into it, and that file.
fn attaching(shown: &Shown) -> gtk::Window {
    let window = shown.write(Draft {
        id: "attaching".into(),
        ..letter("bo@x.org")
    });
    let path = drafts::dir().with_file_name("photo.bin");
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("its folder");
    std::fs::write(&path, vec![7; 4 << 20]).expect("a file to attach");
    let compose = shown.mail.composing("attaching").expect("its window");
    glib::spawn_future_local(async move { compose.attach_files(vec![path]).await });
    until("the reading", || words(&window).contains("Attaching…"));
    window
}

fn attached() -> bool {
    kept()
        .first()
        .is_some_and(|draft| draft.attachments.len() == 1)
}

#[test]
#[ignore = "needs a private display"]
fn writing_closing_while_files_attach_keeps_them() {
    let shown = Shown::new();
    let window = attaching(&shown);
    window.close();
    until("the file kept with the draft", attached);
    until("the window to close", || titled("New message").is_none());
}

#[test]
#[ignore = "needs a private display"]
fn writing_closing_mail_while_files_attach_keeps_them() {
    let shown = Shown::new();
    attaching(&shown);
    let Shown { app: _app, mail } = shown;
    mail.window.close();
    drop(mail);
    until("the file kept with the draft", attached);
}

#[test]
#[ignore = "needs a private display"]
fn writing_an_entry_that_is_not_an_address_is_named_and_nothing_goes() {
    let shown = Shown::new();
    let window = shown.write(letter(""));
    press(&window, "Send");
    spin(200);
    assert!(
        words(&window).contains("Add someone to send it to."),
        "{}",
        words(&window)
    );
    window.close();
    for (to, cc, said) in [
        ("bo@x.org, bob", "", "“bob” in To isn't an address."),
        ("bo@x.org", "cy", "“cy” in Cc isn't an address."),
    ] {
        let window = shown.write(Draft {
            cc: cc.into(),
            ..letter(to)
        });
        press(&window, "Send");
        spin(200);
        assert!(words(&window).contains(said), "{}", words(&window));
        window.close();
        until("the window to close", || titled("New message").is_none());
    }
    assert_eq!(sends(), 0);
}

#[test]
#[ignore = "needs a private display"]
fn writing_what_is_in_the_window_is_what_goes() {
    let shown = Shown::new();
    let file = |name: &str| Attachment {
        name: name.to_owned(),
        content_type: "text/plain".to_owned(),
        data: name.as_bytes().to_vec(),
    };
    let window = shown.write(Draft {
        cc: "Cy Ray <cy@x.org>".into(),
        in_reply_to: "<1@x.org>".into(),
        attachments: vec![file("a.txt"), file("b.txt")],
        ..letter("bo@x.org")
    });
    all::<gtk::Button>(&window)
        .into_iter()
        .find(|button| button.tooltip_text().is_some_and(|t| t == "Take a.txt off"))
        .expect("a button on the card")
        .emit_clicked();
    spin(200);
    assert!(!words(&window).contains("a.txt"), "{}", words(&window));
    press(&window, "Send");
    until("the send", || sends() == 1);
    let sent = backend::SENT.lock().unwrap();
    let message = &sent[0];
    assert_eq!(message.from.email, "ada@x.org");
    assert_eq!(message.to[0].email, "bo@x.org");
    assert_eq!(
        (message.cc[0].name.as_str(), message.cc[0].email.as_str()),
        ("Cy Ray", "cy@x.org")
    );
    assert_eq!(message.subject, "Dinner");
    assert_eq!(message.text, "Saturday?");
    assert_eq!(message.in_reply_to, "<1@x.org>");
    assert_eq!(message.attachments, [file("b.txt")]);
}

#[test]
#[ignore = "needs a private display"]
fn writing_a_message_on_its_way_is_not_opened_again() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    press(&window, "Send");
    until("the send", || sends() == 1);
    window.close();
    let draft = kept().remove(0);
    // Mail opened again knows nothing of the window the first one has out of sight.
    let second = window::Mail::new(&shown.app);
    second.window.present();
    until("its inbox", || {
        words(&second.window).contains("ada INBOX 1")
    });
    spin(300);
    compose::open(&second, draft);
    spin(300);
    assert!(titled("New message").is_none(), "it would go twice");
    assert!(words(&second.window).contains("That message is being sent."));
}

#[test]
#[ignore = "needs a private display"]
fn writing_discard_asks_and_keeping_on_is_what_enter_does() {
    let shown = Shown::new();
    let window = shown.write(Draft::default());
    let subject = all::<gtk::Entry>(&window)
        .pop()
        .expect("the subject is the last entry");
    subject.set_text("Dinner");
    until("the draft on disk", || kept().len() == 1);
    press(&window, "Discard");
    until("the question", || titled("Discard this draft?").is_some());
    let question = titled("Discard this draft?").unwrap();
    let default = question.default_widget().expect("a default");
    assert_eq!(words(&default), "Keep writing");
    press(&question, "Keep writing");
    spin(300);
    assert!(window.is_visible());
    assert_eq!(kept().len(), 1);
    press(&window, "Discard");
    until("the question", || titled("Discard this draft?").is_some());
    press(&titled("Discard this draft?").unwrap(), "Discard");
    until("the draft to go", || kept().is_empty());
    until("the window to close", || titled("New message").is_none());
}

#[test]
#[ignore = "needs a private display"]
fn writing_the_envelope_waits_without_ticking_and_reduce_motion_holds_it_still() {
    let shown = Shown::new();
    let window = shown.write(letter("bo@x.org"));
    press(&window, "Send");
    until("the send", || sends() == 1);
    spin(1200);
    assert!(frames(&window) < AT_REST, "it waits in the middle, at rest");
    backend::answer(Err("ada: no".into()));
    until("the offer", || button(&window, "Try again").is_some());
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    press(&window, "Try again");
    until("the second send", || sends() == 2);
    spin(200);
    assert!(frames(&window) < AT_REST, "no motion at all");
    backend::answer(Ok(Sent::Done));
    let answered = Instant::now();
    until("the window to close", || titled("New message").is_none());
    assert!(answered.elapsed() < Duration::from_millis(500), "at once");
}
