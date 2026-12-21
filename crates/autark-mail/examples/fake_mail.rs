//! The mail window for the look harness, with no mail server: this builds the app's own window and compose window
//! (it includes their source files) over a stand-in `backend` that hands back one account, "Fixture", a few folders
//! and a dozen invented messages, and takes a send or a delete without doing anything. Mail's real server code
//! talks IMAP and SMTP over TLS against the public roots, so a stand-in server can't be reached by it; this is the
//! window with nothing but the network taken out. It never touches the session bus or the accounts service.
//! `tests/look/mail-fixture.sh` shoots it as the Mail app.

#![allow(dead_code)] // The real window and logic files carry more than the stand-in backend uses.

use gtk::glib;
use gtk::prelude::*;

#[path = "../src/compose.rs"]
mod compose;
#[path = "../src/drafts.rs"]
mod drafts;
#[path = "../src/logic.rs"]
mod logic;
#[path = "../src/window.rs"]
mod window;

/// What `src/backend.rs` gives the window and compose, from a table instead of a server.
mod backend {
    use autark_accounts::model::Account;
    use autark_pim::imap::{Folder, Summary};
    use autark_pim::mime::{Address, Message, Outgoing};
    use chrono::{Duration, Local};

    fn folder(name: &str, flags: &[&str]) -> Folder {
        Folder {
            name: name.to_owned(),
            delimiter: "/".to_owned(),
            flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
        }
    }

    /// `AUTARK_MAIL_FIXTURE=none` is a desktop with no mail account, `=down` one where the accounts service is not
    /// running (the error as D-Bus words it), `=locked` one whose keyring is locked; `AUTARK_MAIL_FIXTURE_BULK=n`
    /// adds n older messages to the Inbox, to page through.
    fn mode() -> String {
        std::env::var("AUTARK_MAIL_FIXTURE").unwrap_or_default()
    }

    pub fn add_account() -> Result<(), String> {
        Err("the accounts service: the browser sign-in was closed".to_owned())
    }

    pub fn unlock() -> Result<(), String> {
        Ok(())
    }

    pub fn accounts() -> Result<Vec<Account>, String> {
        match mode().as_str() {
            "none" => return Ok(Vec::new()),
            "down" => {
                return Err("the accounts service: org.freedesktop.DBus.Error.ServiceUnknown: The name org.autark.Accounts1 was not provided by any .service files".to_owned());
            }
            "locked" => return Err("Fixture: the keyring is locked".to_owned()),
            _ => {}
        }
        Ok(vec![Account {
            id: "fixture".into(),
            name: "Fixture".into(),
            provider: "generic".into(),
            email: "ada@example.com".into(),
            imap: "imap.example.com:993".into(),
            smtp: "smtp.example.com:465".into(),
            ..Account::default()
        }])
    }

    pub fn folders(_: &Account) -> Result<Vec<Folder>, String> {
        Ok(super::logic::ordered(vec![
            folder("INBOX", &[]),
            folder("Drafts", &["\\Drafts"]),
            folder("Sent", &["\\Sent"]),
            folder("Archive", &["\\Archive"]),
            folder("Trash", &["\\Trash"]),
        ]))
    }

    /// (sender, address, subject, hours ago, read, text)
    type Mail = (
        &'static str,
        &'static str,
        &'static str,
        i64,
        bool,
        &'static str,
    );

    const INBOX: [Mail; 11] = [
        (
            "Luca Bianchi",
            "luca@example.com",
            "Saturday dinner?",
            1,
            false,
            "Hi Ada,\n\nThe corner table is free on Saturday at half past seven. Say yes and I will keep it.\n\nThe soup is back on the menu.\n\nLuca",
        ),
        (
            "Northwind Surveys",
            "andres@northwind.example",
            "Site visit notes, 14 March",
            3,
            false,
            "Ada,\n\nNotes from the visit are attached in the shared folder. Three points need your call:\n\n1. The north fence line is two metres off the plan.\n2. The gate is wider than drawn.\n3. We found a second benchmark by the road.\n\nAndrés",
        ),
        (
            "Sam Whitfield",
            "sam@example.com",
            "Re: the ferry timetable",
            7,
            true,
            "The 6:40 is the one that runs on Sundays. The earlier boat stops in the holidays.\n\nSam",
        ),
        (
            "Bea Lindqvist",
            "bea@example.com",
            "Photos from the weekend",
            26,
            true,
            "Here are the ones that came out. The one on the pier is my favourite.\n\nBea",
        ),
        (
            "Harbour Studio",
            "elif@harbour.example",
            "Your invoice 2041 is ready",
            30,
            false,
            "Hello,\n\nInvoice 2041 for February is ready. Payment is due in 14 days.\n\nHarbour Studio",
        ),
        (
            "Dara Nakamura",
            "dara@example.com",
            "Book club: next pick",
            54,
            true,
            "We are down to two, and I need your vote by Thursday.\n\nDara",
        ),
        (
            "Moreau & Daughters",
            "caleb@moreau.example",
            "Quote for the shelving",
            80,
            true,
            "Ada,\n\nThe quote is below. It holds until the end of the month.\n\nCaleb",
        ),
        (
            "Farah Haddad",
            "farah@example.com",
            "Birthday on the 9th",
            120,
            true,
            "No peanuts, please. Everything else is fair game.\n\nFarah",
        ),
        (
            "Idris Mensah",
            "idris@example.com",
            "Borrowed charger",
            200,
            true,
            "I still have your charger. Dropping it by on Friday.\n\nIdris",
        ),
        (
            "June Park",
            "june@example.com",
            "Welcome!",
            400,
            true,
            "So glad you could join. Ring me any time.\n\nJune",
        ),
        (
            "Gabriel Rossi",
            "gabriel@example.com",
            "Hello from the north",
            900,
            true,
            "Snow again. Wish you were here.\n\nGabriel",
        ),
    ];

    /// A message that arrives in the Inbox a few seconds after the first list was asked for, so Refresh (and the
    /// minute timer) have something to bring without a click.
    const ARRIVING: Mail = (
        "Marguerite Dubois",
        "marguerite@example.com",
        "Just in: the key is under the mat",
        0,
        false,
        "Ada,\n\nThe key is under the mat, as promised.\n\nMarguerite",
    );
    const ARRIVES_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

    /// When the first list was asked for: the stand-in's one "sign-in", kept for every call after it.
    static SIGNED_IN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

    fn arrived() -> bool {
        SIGNED_IN.get_or_init(std::time::Instant::now).elapsed() >= ARRIVES_AFTER
    }

    /// The Inbox as it is now: newest first, so the arrival (uid 12) leads once it has come.
    fn inbox() -> Vec<(u32, &'static Mail)> {
        let mut all: Vec<(u32, &Mail)> = INBOX
            .iter()
            .enumerate()
            .map(|(index, mail)| (index as u32 + 1, mail))
            .collect();
        if arrived() {
            all.insert(0, (INBOX.len() as u32 + 1, &ARRIVING));
        }
        all
    }

    fn stamp(hours: i64) -> String {
        (Local::now() - Duration::hours(hours)).to_rfc2822()
    }

    pub fn summaries(_: &Account, folder: &str, count: usize) -> Result<Vec<Summary>, String> {
        Ok(summaries_of(folder).into_iter().take(count).collect())
    }

    fn summaries_of(folder: &str) -> Vec<Summary> {
        if !folder.eq_ignore_ascii_case("inbox") {
            return Vec::new();
        }
        inbox()
            .into_iter()
            .map(|(uid, (name, address, subject, hours, read, _))| Summary {
                uid,
                flags: if *read {
                    vec!["\\Seen".to_owned()]
                } else {
                    Vec::new()
                },
                size: 2048,
                from: format!("{name} <{address}>"),
                subject: (*subject).to_owned(),
                date: stamp(*hours),
                message_id: format!("<{uid}@fixture>"),
            })
            .collect()
    }

    /// How many filler messages the Inbox has besides the dozen: numbered from 100, so they are the newest.
    fn bulk() -> u32 {
        std::env::var("AUTARK_MAIL_FIXTURE_BULK")
            .ok()
            .and_then(|count| count.parse().ok())
            .unwrap_or(0)
    }

    /// The Inbox, newest first, as summaries.
    fn all(folder: &str) -> Vec<Summary> {
        let mut list = summaries_of(folder);
        for n in 1..=bulk() {
            list.push(Summary {
                uid: 99 + n,
                size: 1024,
                from: format!("Sender {n} <sender{n}@example.com>"),
                subject: format!("Filler message {n}"),
                date: stamp(i64::from(n)),
                message_id: format!("<{}@fixture>", 99 + n),
                ..Summary::default()
            });
        }
        list.sort_by_key(|summary| std::cmp::Reverse(summary.uid));
        list
    }

    /// One page, as the real backend gives it: the messages holding `query` in their sender or subject.
    pub fn page(
        _: &Account,
        folder: &str,
        query: &str,
        below: Option<u32>,
        count: usize,
    ) -> Result<super::logic::Page, String> {
        let query = query.trim().to_lowercase();
        let found: Vec<Summary> = all(folder)
            .into_iter()
            .filter(|summary| {
                query.is_empty()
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

    pub fn read(_: &Account, _: &str, uid: u32) -> Result<Message, String> {
        // The newest filler message carries a link whose words name another site, a real one, and four files with
        // long names, for the link hint and the attachment row.
        if uid >= 100 && uid == 99 + bulk() {
            let file = |name: &str, size: usize| autark_pim::mime::Attachment {
                name: name.to_owned(),
                content_type: "application/pdf".to_owned(),
                data: vec![0; size],
            };
            return Ok(Message {
                from: vec![Address {
                    name: "Pay Pal".into(),
                    email: "service@example.com".into(),
                }],
                subject: "Confirm your account".into(),
                date: stamp(1),
                html: Some("<p>Please <a href=\"https://paypal.com.secure-login.example/c?1\">https://www.paypal.com/confirm</a> or visit <a href=\"https://www.example.org/ok\">example.org</a> today.</p>".to_owned()),
                attachments: vec![
                    file("Quarterly report with a very long name 2026 final v7.pdf", 3_500_000),
                    file("notes.pdf", 900),
                    file("Another-extremely-long-file-name-for-the-wrapping-check.pdf", 20_000),
                    file("last.pdf", 5_000),
                ],
                ..Message::default()
            });
        }
        if uid >= 100 {
            return Ok(Message {
                from: vec![Address {
                    name: format!("Sender {}", uid - 99),
                    email: "sender@example.com".into(),
                }],
                subject: format!("Filler message {}", uid - 99),
                date: stamp(1),
                text: "Nothing in it.".to_owned(),
                ..Message::default()
            });
        }
        let (_, (name, address, subject, hours, _, text)) = inbox()
            .into_iter()
            .find(|(has, _)| *has == uid)
            .ok_or("that message is gone")?;
        Ok(Message {
            from: vec![Address {
                name: (*name).to_owned(),
                email: (*address).to_owned(),
            }],
            to: vec![Address {
                name: "Ada".into(),
                email: "ada@example.com".into(),
            }],
            subject: (*subject).to_owned(),
            date: stamp(*hours),
            message_id: format!("<{uid}@fixture>"),
            text: (*text).to_owned(),
            ..Message::default()
        })
    }

    pub fn trash(_: &Account, _: &str, _: u32) -> Result<(), String> {
        Ok(())
    }

    pub fn send(_: &Account, _: Outgoing) -> Result<super::logic::Sent, String> {
        Ok(super::logic::Sent::Done)
    }
}

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.MailFixture")
        .build();
    app.connect_startup(|_| autark_common::app::install(include_str!("../src/mail.css")));
    app.connect_activate(|app| {
        let mail = window::Mail::new(app);
        mail.window.present();
        // `AUTARK_MAIL_FIXTURE_MEASURE=<ms>` prints the narrowest the window can be made once that long has passed
        // (a list and a message have loaded by then), for the "fits half of a 1920 px screen" check.
        if let Some(wait) = std::env::var("AUTARK_MAIL_FIXTURE_MEASURE")
            .ok()
            .and_then(|ms| ms.parse::<u64>().ok())
        {
            let window = mail.window.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(wait), move || {
                let (narrowest, ..) = window.measure(gtk::Orientation::Horizontal, -1);
                println!("narrowest window: {narrowest} px");
            });
        }
    });
    app.run()
}
