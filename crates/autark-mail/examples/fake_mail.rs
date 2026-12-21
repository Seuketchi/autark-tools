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

    pub fn accounts() -> Result<Vec<Account>, String> {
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
        if !folder.eq_ignore_ascii_case("inbox") {
            return Ok(Vec::new());
        }
        Ok(inbox()
            .into_iter()
            .take(count)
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
            .collect())
    }

    pub fn read(_: &Account, _: &str, uid: u32) -> Result<Message, String> {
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
        window::Mail::new(app).window.present();
    });
    app.run()
}
