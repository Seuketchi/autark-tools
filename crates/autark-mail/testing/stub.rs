//! The stand-in for `src/backend.rs`: what the window and compose ask of it, from a table instead of a server. It is
//! built as their `backend` by `examples/fake_mail.rs` (shots, from the fixture's table) and by
//! `tests/accounts_change.rs` (which holds the accounts itself and changes them). It never touches the session bus,
//! the accounts service or the network.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use autark_accounts::model::{self, Account};
use autark_pim::imap::{Folder, Summary};
use autark_pim::mime::{Address, Attachment, Message, Outgoing};
use chrono::{Days, Local};
use gtk::gdk_pixbuf::{Colorspace, Pixbuf};

fn folder(name: &str, flags: &[&str]) -> Folder {
    Folder {
        name: name.to_owned(),
        delimiter: "/".to_owned(),
        flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
    }
}

/// Which situation the boards draw is in force: `MAIL_STATE`, nothing being everything working.
///
/// - accounts: `no-accounts`, `accounts-not-running`, `keyring-locked` (Unlock unlocks it), `unlocking` (it never
///   does), `sign-in-again` (Google is refused, Fastmail goes on).
/// - the network: `signing-in` (nothing answers), `offline-from-the-start`, `offline` (from a few seconds in),
///   `offline-back` (until a few seconds in).
/// - a folder other than an Inbox: `folder-loading`, `folder-failed`, `folder-older` (more than a page in
///   Archive), `folder-loading-older`.
/// - a message: `message-opening`, `message-not-opened`.
/// - a search: `search-going`, `search-failed`.
/// - sending: `write-sending`, `write-failed`, `write-may-have-gone`, `write-sent-no-copy`.
/// - the mail itself: `new-letter` (one arrives a few seconds in), `all-read`, `odd-link` (a message whose link
///   words name another site).
///
/// `AUTARK_MAIL_FIXTURE=none`, `down` and `locked` are the older names of three of them;
/// `AUTARK_MAIL_FIXTURE_BULK=n` adds n messages to Google's Inbox, to page through.
fn state() -> String {
    let older = || match std::env::var("AUTARK_MAIL_FIXTURE").as_deref() {
        Ok("none") => "no-accounts".to_owned(),
        Ok("down") => "accounts-not-running".to_owned(),
        Ok("locked") => "keyring-locked".to_owned(),
        _ => String::new(),
    };
    std::env::var("MAIL_STATE").unwrap_or_else(|_| older())
}

fn is(situation: &str) -> bool {
    state() == situation
}

/// The accounts a test holds. `None` until it adds one: then the stand-in is the fixture, as `mode` says.
static ACCOUNTS: Mutex<Option<Vec<Account>>> = Mutex::new(None);
/// The accounts service is not answering.
pub static DOWN: AtomicBool = AtomicBool::new(false);
static HOLD: AtomicBool = AtomicBool::new(false);
static GO: AtomicBool = AtomicBool::new(false);
/// How often the list was read, and a folder's messages.
pub static LISTS: AtomicUsize = AtomicUsize::new(0);
pub static PAGES: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static CHANGED: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

/// Whether a test holds the accounts, and so their folders and messages are the test's simple ones.
fn held() -> bool {
    ACCOUNTS.lock().unwrap().is_some()
}

pub fn add(id: &str) {
    add_at(id, &format!("{id}@x.org"));
}

/// An account called `<id>@x.org` whose address is `email`.
pub fn add_at(id: &str, email: &str) {
    let mut account = model::preset("fastmail", email).unwrap();
    account.id = id.to_owned();
    account.name = format!("{id}@x.org");
    let mut accounts = ACCOUNTS.lock().unwrap();
    accounts.get_or_insert_default().push(account);
}

pub fn rename(id: &str, name: &str) {
    let mut accounts = ACCOUNTS.lock().unwrap();
    let account = (accounts.iter_mut().flatten()).find(|account| account.id == id);
    account.expect("the account").name = name.to_owned();
}

/// The next read of the list is not answered until `let_go`; later ones are.
pub fn hold_next() {
    HOLD.store(true, Ordering::SeqCst);
}

pub fn let_go() {
    GO.store(true, Ordering::SeqCst);
}

pub fn remove(name: &str) {
    let mut accounts = ACCOUNTS.lock().unwrap();
    accounts.get_or_insert_default().retain(|a| a.id != name);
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
    let hold = HOLD.swap(false, Ordering::SeqCst);
    LISTS.fetch_add(1, Ordering::SeqCst);
    while hold && !GO.swap(false, Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    if DOWN.load(Ordering::SeqCst) {
        return Err("the accounts service: it stopped".to_owned());
    }
    if let Some(list) = list {
        return Ok(list);
    }
    match state().as_str() {
        "no-accounts" => return Ok(Vec::new()),
        "accounts-not-running" => {
            return Err("the accounts service: org.freedesktop.DBus.Error.ServiceUnknown: The name org.autark.Accounts1 was not provided by any .service files".to_owned());
        }
        _ => {}
    }
    let account = |id: &str, name: &str, email: &str| Account {
        id: id.into(),
        name: name.into(),
        provider: id.into(),
        email: email.into(),
        imap: format!("imap.{id}.example:993"),
        smtp: format!("smtp.{id}.example:465"),
        sign_in_expired: id == "google" && is("sign-in-again"),
        ..Account::default()
    };
    Ok(vec![
        account("google", "Google", "alex@example.org"),
        account("fastmail", "Fastmail", "alex@example.net"),
    ])
}

/// When the first call was made: what the situations that change after a few seconds count from.
fn since_start() -> std::time::Duration {
    static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    STARTED.get_or_init(std::time::Instant::now).elapsed()
}

/// A call that is never answered.
fn hang() -> ! {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

static UNLOCKED: AtomicBool = AtomicBool::new(false);

/// Stands where the server would be: the situation's error or endless wait instead of an answer.
fn reach(account: &Account) -> Result<(), String> {
    let no = |why: String| Err(format!("{}: {why}", account.name));
    let early = since_start() < std::time::Duration::from_secs(4);
    let offline = || {
        no(format!(
            "{}{}: Network is unreachable (os error 101)",
            super::logic::CANT_REACH,
            account.imap
        ))
    };
    match state().as_str() {
        "signing-in" => hang(),
        "offline-from-the-start" => offline(),
        "offline" if !early => offline(),
        "offline-back" if early => offline(),
        "sign-in-again" if account.id == "google" => {
            no("sign-in refused: Token has been expired or revoked.".to_owned())
        }
        "keyring-locked" | "unlocking" if !UNLOCKED.load(Ordering::SeqCst) => {
            no("org.freedesktop.DBus.Error.Failed: the keyring is locked".to_owned())
        }
        _ => Ok(()),
    }
}

/// A test's account has an Inbox and an Archive, and `bad`'s sign-in fails.
pub fn folders(account: &Account) -> Result<Vec<Folder>, String> {
    if held() {
        if account.id == "bad" {
            return Err(format!("{}: wrong password", account.name));
        }
        return Ok(["INBOX", "Archive"].map(|name| folder(name, &[])).into());
    }
    reach(account)?;
    let mut list = vec![
        folder("INBOX", &[]),
        folder("Drafts", &["\\Drafts"]),
        folder("Sent", &["\\Sent"]),
        folder("Archive", &["\\Archive"]),
        folder("Trash", &["\\Trash"]),
    ];
    if account.id == "google" {
        list.push(folder("Spam", &["\\Junk"]));
        list.push(folder("Receipts", &[]));
    }
    Ok(super::logic::ordered(list))
}

/// (sender, address, subject, days ago, hour, minute, read, text)
type Mail = (
    &'static str,
    &'static str,
    &'static str,
    u64,
    u32,
    u32,
    bool,
    &'static str,
);

const LUCA: Mail = (
    "Luca Bianchi",
    "luca@example.com",
    "Saturday dinner?",
    0,
    18,
    42,
    false,
    "Hi Alex,\n\nThe corner table is free on Saturday at half past seven. Say yes and I will keep it.\n\nThe soup is back on the menu.\n\nLuca",
);
const NORTHWIND: Mail = (
    "Northwind Surveys",
    "andres@northwind.example",
    "Site visit notes, 21 December",
    0,
    16,
    5,
    false,
    "Alex,\n\nNotes from the visit are attached. Three points need your call:\n\n1. The north fence line is two metres off the plan.\n2. The gate is wider than drawn.\n3. We found a second benchmark by the road.\n\nAndrés",
);
const PRIYA: Mail = (
    "Priya Nair",
    "priya@example.com",
    "Slides for Tuesday",
    0,
    14,
    20,
    false,
    "Hi Alex,\n\nThe slides are nearly there. Can you look at the third one before Monday?\n\nPriya",
);
const SAM: Mail = (
    "Sam Whitfield",
    "sam@example.com",
    "Re: the ferry timetable",
    0,
    12,
    30,
    true,
    "The 6:40 is the one that runs on Sundays. The earlier boat stops in the holidays.\n\nSam",
);
const BEA: Mail = (
    "Bea Lindqvist",
    "bea@example.com",
    "Photos from the weekend",
    1,
    17,
    18,
    true,
    "Here are the ones that came out. The one on the pier is my favourite.\n\nBea",
);
const HARBOUR: Mail = (
    "Harbour Studio",
    "elif@harbour.example",
    "Your invoice 2041 is ready",
    1,
    11,
    2,
    false,
    "Hello,\n\nInvoice 2041 is ready. Payment is due in 14 days.\n\nHarbour Studio",
);
const LIBRARY: Mail = (
    "City Library",
    "loans@library.example",
    "Two books are due on Friday",
    1,
    9,
    0,
    false,
    "Hello,\n\nTwo books are due back on Friday. You can renew them once.\n\nCity Library",
);
const DARA: Mail = (
    "Dara Nakamura",
    "dara@example.com",
    "Book club: next pick",
    2,
    19,
    15,
    true,
    "We are down to two, and I need your vote by Thursday.\n\nDara",
);
const MOREAU: Mail = (
    "Moreau & Daughters",
    "caleb@moreau.example",
    "Quote for the shelving",
    3,
    10,
    40,
    true,
    "Alex,\n\nThe quote is below. It holds until the end of the month.\n\nCaleb",
);
const FARAH: Mail = (
    "Farah Haddad",
    "farah@example.com",
    "Birthday on the 9th",
    5,
    8,
    12,
    true,
    "No peanuts, please. Everything else is fair game.\n\nFarah",
);
const IDRIS: Mail = (
    "Idris Mensah",
    "idris@example.com",
    "Borrowed charger",
    8,
    15,
    3,
    true,
    "I still have your charger. Dropping it by on Friday.\n\nIdris",
);
const JUNE: Mail = (
    "June Park",
    "june@example.com",
    "Welcome!",
    17,
    9,
    30,
    true,
    "So glad you could join. Ring me any time.\n\nJune",
);
const GABRIEL: Mail = (
    "Gabriel Rossi",
    "gabriel@example.com",
    "Hello from the north",
    37,
    20,
    1,
    true,
    "Snow again. Wish you were here.\n\nGabriel",
);
const FERRY_TIMES: Mail = (
    "Northwind Surveys",
    "andres@northwind.example",
    "Ferry times for the crew",
    44,
    13,
    0,
    true,
    "The crew takes the first boat.\n\nAndrés",
);
const FERRY_PHOTOS: Mail = (
    "June Park",
    "june@example.com",
    "The ferry photos",
    87,
    18,
    5,
    true,
    "All of them, as promised.\n\nJune",
);
const TIDES: Mail = (
    "Sam Whitfield",
    "sam@example.com",
    "Tide tables for autumn",
    110,
    7,
    45,
    true,
    "The tables are pinned by the door.\n\nSam",
);
const RECIPE: Mail = (
    "Farah Haddad",
    "farah@example.com",
    "The recipe, as promised",
    120,
    17,
    20,
    true,
    "Go easy on the salt.\n\nFarah",
);
/// Arrives in Google's Inbox a few seconds in, in `new-letter`.
const ARRIVING: Mail = (
    "Marguerite Dubois",
    "marguerite@example.com",
    "Just in: the key is under the mat",
    0,
    19,
    20,
    false,
    "Alex,\n\nThe key is under the mat, as promised.\n\nMarguerite",
);
/// In Google's Inbox in `odd-link`; its text is HTML, in `read`.
const ODD: Mail = (
    "Pay Pal",
    "service@example.com",
    "Confirm your account",
    0,
    11,
    8,
    true,
    "",
);

/// How many filler messages older than the named ones pad Archive past one page.
fn padding(folder: &str) -> u32 {
    let padded = is("folder-older") || is("folder-loading-older");
    if padded && folder == "Archive" {
        100
    } else {
        0
    }
}

/// What has been deleted and what has been opened since the start: (account, folder, number).
type Numbers = Mutex<BTreeSet<(String, String, u32)>>;
static GONE: Numbers = Mutex::new(BTreeSet::new());
static SEEN: Numbers = Mutex::new(BTreeSet::new());

/// The named messages of a folder, newest first, each with its number and whether it has been read.
fn letters(account: &Account, folder: &str) -> Vec<(u32, &'static Mail, bool)> {
    let inbox = folder.eq_ignore_ascii_case("inbox");
    let mut list: Vec<&'static Mail> = match account.id.as_str() {
        "google" if inbox => vec![
            &LUCA,
            &NORTHWIND,
            &SAM,
            &BEA,
            &HARBOUR,
            &DARA,
            &MOREAU,
            &FARAH,
            &IDRIS,
            &FERRY_TIMES,
            &FERRY_PHOTOS,
        ],
        "google" if folder == "Archive" => vec![
            &DARA,
            &MOREAU,
            &FARAH,
            &IDRIS,
            &JUNE,
            &GABRIEL,
            &FERRY_TIMES,
            &FERRY_PHOTOS,
            &TIDES,
            &RECIPE,
        ],
        "fastmail" if inbox => vec![&PRIYA, &LIBRARY, &JUNE, &GABRIEL],
        _ => Vec::new(),
    };
    if account.id == "google" && inbox && is("odd-link") {
        list.insert(3, &ODD);
    }
    let count = list.len() as u32 + padding(folder);
    let mut list: Vec<(u32, &'static Mail)> = (0..)
        .zip(list)
        .map(|(index, mail)| (count - index, mail))
        .collect();
    if account.id == "google" && inbox && is("new-letter") && since_start().as_secs() >= 5 {
        list.insert(0, (count + 1, &ARRIVING));
    }
    let seen = SEEN.lock().unwrap();
    list.into_iter()
        .map(|(uid, mail)| {
            let key = (account.id.clone(), folder.to_owned(), uid);
            (uid, mail, mail.6 || is("all-read") || seen.contains(&key))
        })
        .collect()
}

/// A time of day, `days` before today: the boards' Monday is whatever today is.
fn stamp(days: u64, hour: u32, minute: u32) -> String {
    let day = Local::now().date_naive() - Days::new(days);
    day.and_hms_opt(hour, minute, 0)
        .and_then(|time| time.and_local_timezone(Local).earliest())
        .unwrap_or_else(Local::now)
        .to_rfc2822()
}

/// How many filler messages Google's Inbox has besides the named ones: numbered from 100, so they are the newest.
fn bulk(account: &Account, folder: &str) -> u32 {
    if account.id != "google" || !folder.eq_ignore_ascii_case("inbox") {
        return 0;
    }
    std::env::var("AUTARK_MAIL_FIXTURE_BULK")
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(0)
}

fn filler(uid: u32, days: u64) -> Summary {
    Summary {
        uid,
        flags: vec!["\\Seen".to_owned()],
        size: 1024,
        from: format!("Sender {uid}"),
        subject: format!("Filler message {uid}"),
        date: stamp(days, 12, 0),
        message_id: format!("<{uid}@fixture>"),
    }
}

/// The whole folder, newest first, as summaries.
fn all(account: &Account, folder: &str) -> Vec<Summary> {
    let mut list: Vec<Summary> = letters(account, folder)
        .into_iter()
        .map(
            |(uid, &(name, _, subject, days, hour, minute, ..), read)| Summary {
                uid,
                flags: read.then(|| "\\Seen".to_owned()).into_iter().collect(),
                size: 2048,
                // As the real client: the name, not the address.
                from: name.to_owned(),
                subject: subject.to_owned(),
                date: stamp(days, hour, minute),
                message_id: format!("<{uid}@{}.fixture>", account.id),
            },
        )
        .collect();
    list.extend((1..=padding(folder)).rev().map(|uid| filler(uid, 130)));
    list.extend((1..=bulk(account, folder)).map(|n| filler(99 + n, 0)));
    let gone = GONE.lock().unwrap();
    list.retain(|summary| !gone.contains(&(account.id.clone(), folder.to_owned(), summary.uid)));
    list.sort_by_key(|summary| std::cmp::Reverse(summary.uid));
    list
}

pub fn summaries(account: &Account, folder: &str, count: usize) -> Result<Vec<Summary>, String> {
    reach(account)?;
    Ok(all(account, folder).into_iter().take(count).collect())
}

pub fn unread(account: &Account) -> Result<usize, String> {
    if held() {
        return Ok(0);
    }
    reach(account)?;
    let inbox = all(account, "INBOX");
    Ok(inbox.iter().filter(|summary| !summary.is_seen()).count())
}

fn subject_of(account: &Account, folder: &str, uid: u32) -> String {
    format!("{} {folder} {uid}", account.id)
}

/// One page, as the real backend gives it: the messages holding `query` in their sender or subject. A test's account
/// has three in each folder, named after it.
pub fn page(
    account: &Account,
    folder: &str,
    query: &str,
    below: Option<u32>,
    count: usize,
) -> Result<super::logic::Page, String> {
    PAGES.fetch_add(1, Ordering::SeqCst);
    if held() {
        let summaries = [3, 2, 1]
            .map(|uid| Summary {
                uid,
                subject: subject_of(account, folder, uid),
                ..Summary::default()
            })
            .into();
        return Ok(super::logic::Page {
            summaries,
            more: false,
        });
    }
    reach(account)?;
    let query = query.trim().to_lowercase();
    let elsewhere = !folder.eq_ignore_ascii_case("inbox");
    match state().as_str() {
        "folder-loading" if elsewhere => hang(),
        "folder-loading-older" if below.is_some() => hang(),
        "search-going" if !query.is_empty() => hang(),
        "folder-failed" if elsewhere => {
            return Err(format!(
                "{}: the server closed the connection",
                account.name
            ));
        }
        "search-failed" if !query.is_empty() => {
            return Err(format!(
                "{}: the server closed the connection",
                account.name
            ));
        }
        _ => {}
    }
    // A server's search of the sender reads the address too, which the summary leaves out.
    let addressed: BTreeSet<u32> = letters(account, folder)
        .into_iter()
        .filter(|(_, mail, _)| mail.1.contains(&query))
        .map(|(uid, ..)| uid)
        .collect();
    let found: Vec<Summary> = all(account, folder)
        .into_iter()
        .filter(|summary| {
            query.is_empty()
                || addressed.contains(&summary.uid)
                || summary.from.to_lowercase().contains(&query)
                || summary.subject.to_lowercase().contains(&query)
        })
        .collect();
    let uids: Vec<u32> = found.iter().map(|summary| summary.uid).collect();
    let (chosen, more) = super::logic::page_of(&uids, below, count);
    let mut summaries: Vec<Summary> = found
        .into_iter()
        .filter(|summary| chosen.contains(&summary.uid))
        .collect();
    summaries.sort_by_key(|summary| std::cmp::Reverse(summary.uid));
    Ok(super::logic::Page { summaries, more })
}

fn person(name: &str, email: &str) -> Address {
    Address {
        name: name.to_owned(),
        email: email.to_owned(),
    }
}

fn file(name: &str, content_type: &str, data: Vec<u8>) -> Attachment {
    Attachment {
        name: name.to_owned(),
        content_type: content_type.to_owned(),
        data,
    }
}

fn megabytes(count: f64) -> usize {
    (count * f64::from(1u32 << 20)) as usize
}

/// A picture of about `size` bytes, as a PNG that packs nothing (so it is that long): one colour over another.
fn picture(name: &str, size: f64, top: [u8; 3], low: [u8; 3]) -> Attachment {
    const WIDE: usize = 1200;
    let tall = megabytes(size) / (WIDE * 3);
    let mut pixels = Vec::with_capacity(WIDE * 3 * tall);
    for row in 0..tall {
        let colour = if row < tall / 2 { top } else { low };
        pixels.extend(colour.repeat(WIDE));
    }
    let data = Pixbuf::from_mut_slice(
        pixels,
        Colorspace::Rgb,
        false,
        8,
        WIDE as i32,
        tall as i32,
        WIDE as i32 * 3,
    )
    .save_to_bufferv("png", &[("compression", "0")])
    .expect("a PNG");
    file(name, "image/jpeg", data)
}

fn files_of(subject: &str) -> Vec<Attachment> {
    match subject {
        "Site visit notes, 21 December" => vec![
            file("site-plan.pdf", "application/pdf", vec![0; megabytes(1.2)]),
            picture("fence-line.jpg", 3.4, [150, 180, 205], [110, 120, 80]),
            file("levels.csv", "text/csv", vec![b'0'; 18 * 1024]),
        ],
        "Photos from the weekend" => vec![
            picture("pier.jpg", 3.5, [200, 170, 140], [60, 90, 120]),
            picture("headland.jpg", 2.9, [160, 190, 215], [80, 110, 70]),
            picture("clouds.jpg", 3.4, [120, 150, 200], [220, 220, 225]),
        ],
        _ => Vec::new(),
    }
}

/// The newest filler message carries a link whose words name another site, and files with long names, for the
/// attachment row's wrapping.
fn filled(uid: u32, newest: bool) -> Message {
    let mut message = Message {
        from: vec![person(&format!("Sender {uid}"), "sender@example.com")],
        subject: format!("Filler message {uid}"),
        date: stamp(0, 12, 0),
        text: "Nothing in it.".to_owned(),
        ..Message::default()
    };
    if newest {
        let long = |name: &str, size| file(name, "application/pdf", vec![0; size]);
        message.html = Some(ODD_HTML.to_owned());
        message.attachments = vec![
            long(
                "Quarterly report with a very long name 2026 final v7.pdf",
                3_500_000,
            ),
            long("notes.pdf", 900),
            long(
                "Another-extremely-long-file-name-for-the-wrapping-check.pdf",
                20_000,
            ),
            long("last.pdf", 5_000),
        ];
    }
    message
}

const ODD_HTML: &str = "<p>Please <a href=\"https://paypal.com.secure-login.example/c?1\">https://www.paypal.com/confirm</a> or visit <a href=\"https://www.example.org/ok\">example.org</a> today.</p>";

/// A message as `read` hands it over, left as unread as it was.
fn message(account: &Account, folder: &str, uid: u32) -> Result<Message, String> {
    let bulk = bulk(account, folder);
    if (uid >= 100 && uid < 100 + bulk) || uid <= padding(folder) {
        return Ok(filled(uid, bulk > 0 && uid == 99 + bulk));
    }
    let (_, &(name, address, subject, days, hour, minute, _, text), _) = letters(account, folder)
        .into_iter()
        .find(|(has, ..)| *has == uid)
        .ok_or("that message is gone")?;
    let mut to = vec![person("Alex Rivera", &account.email)];
    let mut cc = Vec::new();
    if subject == NORTHWIND.2 {
        to.push(person("Sam Whitfield", "sam@example.com"));
        cc.push(person("Bea Lindqvist", "bea@example.com"));
        cc.push(person("", "crew@northwind.example"));
    }
    Ok(Message {
        from: vec![person(name, address)],
        to,
        cc,
        subject: subject.to_owned(),
        date: stamp(days, hour, minute),
        message_id: format!("<{uid}@{}.fixture>", account.id),
        html: (subject == ODD.2).then(|| ODD_HTML.to_owned()),
        text: text.to_owned(),
        attachments: files_of(subject),
        ..Message::default()
    })
}

pub fn read(account: &Account, folder: &str, uid: u32) -> Result<Message, String> {
    if held() {
        return Ok(Message {
            subject: subject_of(account, folder, uid),
            ..Message::default()
        });
    }
    reach(account)?;
    match state().as_str() {
        "message-opening" => hang(),
        "message-not-opened" => {
            return Err(format!(
                "{}: the server closed the connection",
                account.name
            ));
        }
        _ => {}
    }
    let message = message(account, folder, uid)?;
    SEEN.lock()
        .unwrap()
        .insert((account.id.clone(), folder.to_owned(), uid));
    Ok(message)
}

pub fn first_words(account: &Account, folder: &str, summary: &Summary) -> Result<String, String> {
    if held() {
        return Ok(String::new());
    }
    reach(account)?;
    message(account, folder, summary.uid).map(|message| super::logic::first_words(&message))
}

/// What `untrash` puts back.
#[derive(Clone, Debug)]
pub struct Undo((String, String, u32));

pub fn trash_for_undo(
    account: &Account,
    folder: &str,
    uid: u32,
    _shown: &str,
) -> Result<Undo, String> {
    if !held() {
        reach(account)?;
    }
    let message = (account.id.clone(), folder.to_owned(), uid);
    GONE.lock().unwrap().insert(message.clone());
    Ok(Undo(message))
}

pub fn untrash(undo: &Undo) -> Result<(), String> {
    GONE.lock().unwrap().remove(&undo.0);
    Ok(())
}

pub fn send(account: &Account, _: Outgoing) -> Result<super::logic::Sent, String> {
    if held() {
        return Ok(super::logic::Sent::Done);
    }
    reach(account)?;
    let no = |why: String| Err(format!("{}: {why}", account.name));
    match state().as_str() {
        "write-sending" => hang(),
        "write-failed" => no("the server said: 554 5.7.1 Message rejected".to_owned()),
        "write-may-have-gone" => no(format!(
            "{} (the server closed the connection)",
            autark_pim::smtp::MAY_HAVE_GONE
        )),
        "write-sent-no-copy" => Ok(super::logic::Sent::NoCopy(
            "the server refused: NO [OVERQUOTA]".to_owned(),
        )),
        _ => Ok(super::logic::Sent::Done),
    }
}

pub fn unlock() -> Result<(), String> {
    if is("unlocking") {
        hang();
    }
    std::thread::sleep(std::time::Duration::from_secs(1));
    UNLOCKED.store(true, Ordering::SeqCst);
    Ok(())
}
