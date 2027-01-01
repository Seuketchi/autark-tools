//! Attachments: cards and photographs, saving to Downloads and Show in Files: the app's own window over a stand-in
//! backend whose messages carry the files a test names. Each test opens a window, so run them one to a process in a
//! headless session: `tests/look/pim.sh test mail attached_`.

#![allow(dead_code)] // The real window and logic files carry more than this uses.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use gtk::prelude::*;
use gtk::{gio, glib};

#[path = "../testing/stub.rs"]
mod stub;
/// The stand-in, with the files of every message in the test's hands.
mod backend {
    use std::sync::Mutex;

    use autark_accounts::model::Account;
    use autark_pim::mime::{Attachment, Message};

    pub use super::stub::*;

    /// The name and bytes of each file a message carries.
    pub static FILES: Mutex<Vec<(&str, Vec<u8>)>> = Mutex::new(Vec::new());

    pub fn read(account: &Account, folder: &str, uid: u32) -> Result<Message, String> {
        let mut message = super::stub::read(account, folder, uid)?;
        message.attachments = (FILES.lock().unwrap().iter())
            .map(|(name, data)| Attachment {
                name: (*name).to_owned(),
                content_type: "application/octet-stream".to_owned(),
                data: data.clone(),
            })
            .collect();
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

/// The window on ada's Archive with its second message open, which carries `files`.
struct Shown {
    mail: Rc<window::Mail>,
    list: gtk::ListBox,
}

impl Shown {
    fn new(files: &[(&'static str, Vec<u8>)]) -> Self {
        for name in ["XDG_RUNTIME_DIR", "HOME"] {
            let value = std::env::var(name).unwrap_or_default();
            assert!(
                value.starts_with("/tmp/"),
                "this test opens a window and writes to Downloads: run it in a headless session, not {name}={value}"
            );
        }
        *backend::FILES.lock().unwrap() = files.to_vec();
        gtk::init().expect("a private display");
        let app = gtk::Application::builder()
            .application_id("org.autark.MailFilesTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).expect("registered");
        backend::add("ada");
        let mail = window::Mail::new(&app);
        mail.window.present();
        let lists: Vec<gtk::ListBox> = all(&mail.window);
        let (sidebar, list) = (lists[0].clone(), lists[1].clone());
        until("the inbox", || words(&list).contains("ada INBOX 1"));
        let archive = rows(&sidebar)
            .into_iter()
            .skip_while(|row| words(row) != "ada@x.org")
            .find(|row| words(row) == "Archive")
            .expect("the folder");
        sidebar.select_row(Some(&archive));
        until("the folder", || words(&list).contains("ada Archive 2"));
        let shown = Self { mail, list };
        shown.open("ada Archive 2");
        shown
    }

    fn open(&self, subject: &str) {
        let row = rows(&self.list)
            .into_iter()
            .find(|row| words(row).contains(subject));
        self.list.select_row(row.as_ref());
        until("the message", || {
            all::<gtk::Label>(&self.reader()).iter().any(|label| {
                label.has_css_class("subject") && label.is_selectable() && label.text() == subject
            })
        });
    }

    fn reader(&self) -> gtk::Box {
        all::<gtk::Box>(&self.mail.window)
            .into_iter()
            .find(|widget| widget.has_css_class("reader"))
            .expect("the reader")
    }

    fn buttons(&self, class: &str) -> Vec<gtk::Button> {
        all::<gtk::Button>(&self.reader())
            .into_iter()
            .filter(|button| button.has_css_class(class))
            .collect()
    }

    /// Where the files and the text stand among the things on the page.
    fn places(&self) -> (usize, usize) {
        let reader = self.reader();
        let mut children = Vec::new();
        let mut child = reader.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            children.push(widget);
        }
        let files = children.iter().position(|widget| {
            all::<gtk::Box>(widget)
                .iter()
                .any(|inner| inner.has_css_class("files"))
        });
        let text = (children.iter()).position(|widget| widget.has_css_class("letter-text"));
        (files.expect("the files"), text.expect("the text"))
    }

    fn says(&self, words_: &str) -> bool {
        words(&self.mail.window).contains(words_)
    }

    fn show_in_files(&self) -> Option<gtk::Button> {
        buttons(&self.mail.window, "Show in Files").pop()
    }
}

fn downloads(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap())
        .join("Downloads")
        .join(name)
}

fn png() -> Vec<u8> {
    Pixbuf::from_mut_slice(
        vec![128; 60 * 40 * 3],
        Colorspace::Rgb,
        false,
        8,
        60,
        40,
        60 * 3,
    )
    .save_to_bufferv("png", &[])
    .unwrap()
}

/// The pictures on the page that have been decoded.
fn decoded(shown: &Shown) -> usize {
    all::<gtk::DrawingArea>(&shown.reader())
        .iter()
        .filter(|area| area.has_css_class("decoded"))
        .count()
}

#[test]
#[ignore = "needs a private display"]
fn attached_files_are_cards_before_the_text_and_saved_on_a_press() {
    let shown = Shown::new(&[("notes.pdf", b"%PDF".to_vec()), ("fence.png", png())]);
    let cards = shown.buttons("file");
    assert_eq!(cards.len(), 2);
    assert!(shown.buttons("save-all").is_empty());
    let (files, text) = shown.places();
    assert!(files < text);
    until("the picture", || decoded(&shown) == 1);
    assert!(!downloads("notes.pdf").exists(), "nothing before a press");

    cards[0].emit_clicked();
    assert_eq!(std::fs::read(downloads("notes.pdf")).unwrap(), b"%PDF");
    assert!(words(&cards[0]).contains("Saved"));
    assert!(!words(&cards[1]).contains("Saved"));
    assert!(shown.says(&format!("Saved {}", downloads("notes.pdf").display())));
    assert!(shown.show_in_files().is_some());

    cards[0].emit_clicked();
    assert!(downloads("notes (1).pdf").exists());

    // The button goes with the next thing said.
    shown.open("ada Archive 3");
    until("the button to go", || shown.show_in_files().is_none());
}

#[test]
#[ignore = "needs a private display"]
fn attached_photographs_are_large_under_the_text_and_save_all_keeps_every_one() {
    std::fs::create_dir_all(downloads("")).unwrap();
    std::fs::write(downloads("p.png"), b"there").unwrap();
    let shown = Shown::new(&[("p.png", png()), ("p.png", png())]);
    assert_eq!(shown.buttons("photo").len(), 2);
    assert!(shown.buttons("file").is_empty());
    let (files, text) = shown.places();
    assert!(text < files);
    until("the pictures", || decoded(&shown) == 2);

    shown.buttons("save-all")[0].emit_clicked();
    assert_eq!(std::fs::read(downloads("p.png")).unwrap(), b"there");
    for name in ["p (1).png", "p (2).png"] {
        assert_eq!(std::fs::read(downloads(name)).unwrap(), png(), "{name}");
    }
    for card in shown.buttons("photo") {
        assert!(words(&card).contains("Saved"));
    }
    assert!(shown.says("Saved 2 files to "));
    assert!(shown.show_in_files().is_some());
}

#[test]
#[ignore = "needs a private display"]
fn attached_broken_picture_keeps_its_drawn_page_and_is_still_saved() {
    let broken = png()[..40].to_vec();
    let shown = Shown::new(&[("broken.png", broken.clone())]);
    spin();
    assert_eq!(decoded(&shown), 0);
    shown.buttons("photo")[0].emit_clicked();
    assert_eq!(std::fs::read(downloads("broken.png")).unwrap(), broken);
}

/// A stand-in file manager on the private session bus, noting what it is asked to show.
struct Manager(Arc<Mutex<Vec<String>>>);

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl Manager {
    fn show_items(&self, uris: Vec<String>, _startup_id: String) {
        self.0.lock().unwrap().extend(uris);
    }
}

#[test]
#[ignore = "needs a private display"]
fn attached_show_in_files_asks_the_file_manager_for_the_saved_file() {
    let shown = Shown::new(&[("site plan.pdf", b"%PDF".to_vec())]);
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let _served = async_io::block_on(
        zbus::connection::Builder::session()
            .name("org.freedesktop.FileManager1")
            .serve_at("/org/freedesktop/FileManager1", Manager(asked.clone()))
            .build(),
    )
    .expect("the private bus");
    shown.buttons("file")[0].emit_clicked();
    shown.show_in_files().expect("the button").emit_clicked();
    until("the file manager to be asked", || {
        !asked.lock().unwrap().is_empty()
    });
    let uri = gio::File::for_path(downloads("site plan.pdf")).uri();
    assert_eq!(*asked.lock().unwrap(), [uri.to_string()]);
}
