//! An address-book account for the look harness, with no real one: `fake_carddav --private-bus` serves
//! `org.autark.Accounts1` with one account, "Fixture", whose CardDAV server is a small one on 127.0.0.1 that this
//! also runs. It holds two address books, Personal and Work, with a dozen invented people between them, under
//! most letters of the alphabet, some with a phone, an organisation or a note. A new contact is taken and a delete
//! answered, so the editor can save; nothing is kept. Run a shot with it as `FAKES=carddav APP=autark-contacts
//! tests/look/shoot.sh app light`. It refuses the live session's bus, where the real accounts service owns the name.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

/// Whether the session bus is the live one: no address, or the user's own `$XDG_RUNTIME_DIR/bus`.
fn is_live_bus(address: Option<&str>, runtime_dir: Option<&str>) -> bool {
    let Some(address) = address else { return true };
    let Some(runtime_dir) = runtime_dir else {
        return false;
    };
    address.split(';').any(|part| {
        part.trim_end_matches('/')
            .contains(&format!("unix:path={runtime_dir}/bus"))
    })
}

struct Accounts {
    port: u16,
}

#[zbus::interface(name = "org.autark.Accounts1")]
impl Accounts {
    async fn list(&self) -> String {
        format!(
            r#"[{{"id":"fixture","name":"Fixture","provider":"generic","email":"ada@example.com","auth":"password","carddav":"http://127.0.0.1:{}/"}}]"#,
            self.port
        )
    }

    async fn credentials(&self, _id: String) -> (String, String, String) {
        ("password".into(), "ada".into(), "fixture".into())
    }
}

/// One person: (address book, file name, name, organisation, emails, phones, note).
type Person = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
    &'static str,
);

const PEOPLE: [Person; 13] = [
    (
        "personal",
        "amara",
        "Amara Okafor",
        "",
        &["amara@example.com"],
        &["+63 917 555 0142"],
        "Met at the ferry. Owes me a book.",
    ),
    (
        "work",
        "andres",
        "Andrés Beltrán",
        "Northwind Surveys",
        &["andres@northwind.example"],
        &["+63 82 555 0100"],
        "",
    ),
    (
        "personal",
        "bea",
        "Bea Lindqvist",
        "",
        &["bea@example.com", "bea.l@example.org"],
        &[],
        "",
    ),
    (
        "work",
        "caleb",
        "Caleb Moreau",
        "Moreau & Daughters",
        &["caleb@moreau.example"],
        &["+63 82 555 0177"],
        "Invoices go to accounts@moreau.example.",
    ),
    (
        "personal",
        "dara",
        "Dara Nakamura",
        "",
        &["dara@example.com"],
        &["+63 917 555 0163"],
        "",
    ),
    (
        "work",
        "elif",
        "Elif Demir",
        "Harbour Studio",
        &["elif@harbour.example"],
        &[],
        "",
    ),
    (
        "personal",
        "farah",
        "Farah Haddad",
        "",
        &["farah@example.com"],
        &["+63 917 555 0129"],
        "Allergic to peanuts.",
    ),
    (
        "personal",
        "gabriel",
        "Gabriel Rossi",
        "",
        &["gabriel@example.com"],
        &[],
        "",
    ),
    (
        "work",
        "hana",
        "Hana Kowalski",
        "Northwind Surveys",
        &["hana@northwind.example"],
        &["+63 82 555 0104"],
        "",
    ),
    (
        "personal",
        "idris",
        "Idris Mensah",
        "",
        &["idris@example.com"],
        &["+63 917 555 0150"],
        "",
    ),
    (
        "personal",
        "june",
        "June Park",
        "",
        &["june@example.com"],
        &[],
        "",
    ),
    (
        "personal",
        "luca",
        "Luca Bianchi",
        "",
        &["luca@example.com"],
        &["+63 917 555 0188"],
        "Runs Luca’s, the place with the good soup.",
    ),
    (
        "personal",
        "sam",
        "Sam Whitfield",
        "",
        &["sam@example.com"],
        &["+63 917 555 0111"],
        "",
    ),
];

/// A person as a vCard.
fn card(person: &Person) -> String {
    let (_, file, name, organisation, emails, phones, note) = person;
    let mut text = format!("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{file}@fixture\r\nFN:{name}\r\n");
    if !organisation.is_empty() {
        text.push_str(&format!("ORG:{organisation}\r\n"));
    }
    for email in *emails {
        text.push_str(&format!("EMAIL;TYPE=INTERNET:{email}\r\n"));
    }
    for phone in *phones {
        text.push_str(&format!("TEL;TYPE=CELL:{phone}\r\n"));
    }
    if !note.is_empty() {
        text.push_str(&format!("NOTE:{note}\r\n"));
    }
    text.push_str("END:VCARD\r\n");
    text
}

fn multistatus(body: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">{body}</d:multistatus>"#
    )
}

fn found(href: &str, props: &str) -> String {
    format!(
        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
    )
}

fn book(href: &str, name: &str) -> String {
    found(
        href,
        &format!(
            "<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype><d:displayname>{name}</d:displayname>"
        ),
    )
}

/// The answer to one request: status, extra headers and body.
fn answer(method: &str, path: &str) -> (u16, String, String) {
    match (method, path) {
        ("PROPFIND", "/") => (
            207,
            String::new(),
            multistatus(&found(
                "/",
                "<d:current-user-principal><d:href>/p/</d:href></d:current-user-principal>",
            )),
        ),
        ("PROPFIND", "/p/") => (
            207,
            String::new(),
            multistatus(&found(
                "/p/",
                "<c:addressbook-home-set><d:href>/book/</d:href></c:addressbook-home-set>",
            )),
        ),
        ("PROPFIND", "/book/") => (
            207,
            String::new(),
            multistatus(&format!(
                "{}{}{}",
                found("/book/", "<d:resourcetype><d:collection/></d:resourcetype>"),
                book("/book/personal/", "Personal"),
                book("/book/work/", "Work"),
            )),
        ),
        ("REPORT", address_book) => {
            let name = address_book
                .trim_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default();
            let body: String = PEOPLE
                .iter()
                .filter(|person| person.0 == name)
                .map(|person| {
                    found(
                        &format!("/book/{name}/{}.vcf", person.1),
                        &format!(
                            "<d:getetag>\"1\"</d:getetag><c:address-data>{}</c:address-data>",
                            card(person)
                        ),
                    )
                })
                .collect();
            (207, String::new(), multistatus(&body))
        }
        ("PUT", _) => (201, "ETag: \"2\"\r\n".into(), String::new()),
        ("DELETE", _) => (204, String::new(), String::new()),
        _ => (404, String::new(), String::new()),
    }
}

fn serve(mut stream: TcpStream) {
    let mut data = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
        let text = String::from_utf8_lossy(&data);
        let Some(end) = text.find("\r\n\r\n") else {
            continue;
        };
        let length = text[..end]
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        if data.len() >= end + 4 + length {
            break;
        }
    }
    let request = String::from_utf8_lossy(&data);
    let mut first = request
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace();
    let (method, path) = (
        first.next().unwrap_or_default(),
        first.next().unwrap_or_default(),
    );
    eprintln!("fake_carddav: {method} {path}");
    let (status, headers, body) = answer(method, path);
    let reply = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
}

fn main() {
    let private = std::env::args().any(|arg| arg == "--private-bus");
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    if !private || is_live_bus(address.as_deref(), runtime_dir.as_deref()) {
        eprintln!(
            "fake_carddav: refusing to run. It claims org.autark.Accounts1, the real accounts service's name. Start it \
             inside `dbus-run-session` and pass --private-bus."
        );
        std::process::exit(2);
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port on 127.0.0.1");
    let port = listener.local_addr().expect("its address").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream));
        }
    });
    async_io::block_on(async {
        let _connection = zbus::connection::Builder::session()
            .name("org.autark.Accounts1")
            .serve_at("/org/autark/Accounts1", Accounts { port })
            .build()
            .await
            .expect("org.autark.Accounts1 on the private bus");
        eprintln!("fake_carddav: serving on 127.0.0.1:{port}");
        std::future::pending::<()>().await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_live_bus_is_refused() {
        assert!(is_live_bus(None, Some("/run/user/1000")));
        assert!(is_live_bus(
            Some("unix:path=/run/user/1000/bus"),
            Some("/run/user/1000")
        ));
        assert!(!is_live_bus(
            Some("unix:path=/tmp/lk.x/bus"),
            Some("/tmp/lk.x/run")
        ));
    }

    #[test]
    fn each_address_book_lists_its_own_people() {
        let personal = answer("REPORT", "/book/personal/").2;
        let work = answer("REPORT", "/book/work/").2;
        assert!(personal.contains("Amara Okafor") && !personal.contains("Caleb Moreau"));
        assert!(work.contains("Caleb Moreau") && !work.contains("Amara Okafor"));
        assert_eq!(
            personal.matches("<d:response>").count() + work.matches("<d:response>").count(),
            PEOPLE.len()
        );
    }

    #[test]
    fn the_cards_are_ones_contacts_can_read() {
        for person in &PEOPLE {
            let read = autark_pim::vcard::parse(&card(person));
            assert_eq!(read.len(), 1, "{}", person.2);
            assert_eq!(read[0].name, person.2);
            assert_eq!(read[0].emails, person.4);
        }
    }

    #[test]
    fn discovery_finds_both_books() {
        let home = answer("PROPFIND", "/book/").2;
        assert!(
            home.contains("<c:addressbook/>") && home.contains("Personal") && home.contains("Work")
        );
    }
}
