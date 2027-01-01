//! An address-book account service for the look harness, with no real one: `fake_carddav --private-bus` serves
//! `org.autark.Accounts1` with two accounts, "Personal" (alex@example.org) and "Work" (alex@example.net), whose
//! CardDAV server is a small one on 127.0.0.1 that this also runs. Each has one address book of invented people: 24
//! in all, in four groups (Family and Friends as `CATEGORIES`, Field team and Low Tide as group cards), three with
//! a photograph, and birthdays today and tomorrow by the clock `AUTARK_PIM_NOW` fixes. What is saved or deleted is
//! kept while it runs. It refuses the live session's bus, where the real accounts service owns the name.
//!
//! `CONTACTS_STATE` picks a situation: `empty` (no contacts), `no-books` (no account), `no-groups`, `error` (the
//! server answers 500), `locked` (the keyring, until Unlock), `one-down` (Work can't be read again after the first
//! time), `delete-refused`, `changed-elsewhere` (every save and delete finds the card changed), `slow` (a minute
//! before the books arrive) and `slow-save` (a minute before a save is answered). Unset or empty is the whole set.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Datelike, Days, NaiveDate};
use gtk::gdk_pixbuf::{Colorspace, Pixbuf};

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

const STATES: [&str; 11] = [
    "",
    "empty",
    "no-books",
    "no-groups",
    "error",
    "locked",
    "one-down",
    "delete-refused",
    "changed-elsewhere",
    "slow",
    "slow-save",
];

/// The server: its cards by path, each with its version.
struct Fake {
    state: String,
    files: BTreeMap<String, (u32, String)>,
    locked: bool,
    /// How often Work's book has been listed.
    listed: u32,
}

/// One person: (account, group, name, family name, organisation, address, phone). The file and the `UID` are the
/// name's.
type Person = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

#[rustfmt::skip]
const PEOPLE: [Person; 24] = [
    ("personal", "Family", "Elena Abad", "Abad", "", "elena.abad@example.org", "+63 900 000 0112"),
    ("personal", "Family", "Ramon Abad", "Abad", "", "ramon.abad@example.org", "+63 900 000 0113"),
    ("work", "Field team", "Kenji Arai", "Arai", "Tide Survey", "kenji@tide.example", "+81 3 0000 0041"),
    ("work", "Low Tide", "Ines Bautista", "Bautista", "Low Tide", "ines@lowtide.example", "+63 900 000 0127"),
    ("personal", "Friends", "Tomas Bautista", "Bautista", "", "tomas.b@example.org", "+63 900 000 0131"),
    ("work", "Field team", "Hugo Berg", "Berg", "Nordhav Lab", "hugo@nordhav.example", "+46 8 000 00 52"),
    ("work", "Field team", "Maya Castillo", "Castillo", "Coastline Survey", "maya@coastline.example", "+63 900 000 0145"),
    ("personal", "Friends", "Carla Cruz", "Cruz", "", "carla.cruz@example.org", "+63 900 000 0148"),
    ("work", "Field team", "Priya Das", "Das", "Coastline Survey", "priya@coastline.example", "+63 900 000 0150"),
    ("personal", "Friends", "Noah Delgado", "Delgado", "", "noah.d@example.org", "+1 212 555 0163"),
    ("personal", "", "City Dental", "", "", "desk@citydental.example", "+63 63 000 0170"),
    ("work", "Field team", "Owen Ellis", "Ellis", "Harbour Mapping", "owen@harbour.example", "+44 20 7946 0184"),
    ("work", "Low Tide", "Sofia Ferrer", "Ferrer", "Low Tide", "sofia@lowtide.example", "+63 900 000 0189"),
    ("personal", "Family", "Luis Garcia", "Garcia", "", "luis.garcia@example.org", "+63 900 000 0192"),
    ("personal", "Family", "Nena Garcia", "Garcia", "", "", "+63 900 000 0193"),
    ("personal", "", "Ben Lim", "Lim", "", "", "+63 900 000 0201"),
    ("personal", "Friends", "Yuki Mori", "Mori", "", "yuki.mori@example.org", "+63 900 000 0214"),
    ("work", "Low Tide", "Dan Ocampo", "Ocampo", "Low Tide", "dan@lowtide.example", "+63 900 000 0220"),
    ("work", "Field team", "Amara Okoro", "Okoro", "Delta Charts", "amara@delta.example", "+234 1 000 0226"),
    ("work", "Low Tide", "Leo Reyes", "Reyes", "Low Tide", "leo@lowtide.example", "+63 900 000 0237"),
    ("personal", "Friends", "Mika Reyes", "Reyes", "", "mika.reyes@example.org", "+63 900 000 0238"),
    ("work", "Field team", "Jonas Salas", "Salas", "Coastline Survey", "jonas@coastline.example", "+63 900 000 0244"),
    ("personal", "Family", "Rosa Villanueva", "Villanueva", "", "rosa.v@example.org", "+63 900 000 0259"),
    ("personal", "Family", "Anton Yu", "Yu", "", "anton.yu@example.org", "+63 900 000 0266"),
];

/// The groups that are cards of their own, in Work; the others are words on each person's card.
const GROUP_CARDS: [&str; 2] = ["Field team", "Low Tide"];

fn slug(name: &str) -> String {
    name.to_lowercase().replace(' ', "-")
}

fn path(account: &str, uid: &str) -> String {
    format!("/{account}/books/contacts/{uid}.vcf")
}

/// A day `years` before `day`, or the 28th for a 29 February that year hasn't.
fn born(day: NaiveDate, years: i32) -> String {
    let year = day.year() - years;
    let date = NaiveDate::from_ymd_opt(year, day.month(), day.day())
        .or_else(|| NaiveDate::from_ymd_opt(year, 2, 28));
    date.map_or_else(String::new, |date| date.to_string())
}

/// A person as a vCard, on `today`.
fn card(person: &Person, today: NaiveDate, groups: bool) -> String {
    let (_, group, name, family, organisation, email, phone) = *person;
    let given = name.strip_suffix(family).unwrap_or_default().trim();
    let given = if family.is_empty() { "" } else { given };
    let mut lines = vec![
        "VERSION:3.0".to_owned(),
        format!("UID:{}", slug(name)),
        format!("FN:{name}"),
        format!("N:{family};{given};;;"),
    ];
    if !organisation.is_empty() {
        lines.push(format!("ORG:{organisation}"));
    }
    if !email.is_empty() {
        let kind = match name {
            "Mika Reyes" | "Yuki Mori" => "HOME",
            _ => "INTERNET",
        };
        lines.push(format!("EMAIL;TYPE={kind}:{email}"));
    }
    if name == "Owen Ellis" {
        lines.push(format!("TEL;TYPE=WORK:{phone}"));
        lines.push("TEL;TYPE=CELL:+44 7700 900184".to_owned());
    } else {
        lines.push(format!("TEL;TYPE=CELL:{phone}"));
    }
    let tomorrow = today.checked_add_days(Days::new(1)).unwrap_or(today);
    match name {
        "Maya Castillo" => lines.extend([
            "ADR;TYPE=HOME:;;12 Quay Street;Iligan;;;".to_owned(),
            "BDAY:1988-05-14".to_owned(),
            "NOTE:Met on the harbour survey. Mornings are best.".to_owned(),
        ]),
        "Owen Ellis" => lines.extend([
            "ADR;TYPE=WORK:;;3 Dock Road;London;;;".to_owned(),
            "NOTE:Sends the tide tables on the first of the month.".to_owned(),
        ]),
        "Noah Delgado" => lines.push("ADR;TYPE=HOME:;;;New York;;;".to_owned()),
        "Mika Reyes" => lines.push(format!("BDAY:{}", born(today, 30))),
        "Rosa Villanueva" => lines.push(format!("BDAY:{}", born(tomorrow, 60))),
        _ => {}
    }
    let picture = match name {
        "Ines Bautista" => Some(sunset as fn(f64, f64) -> [u8; 3]),
        "Hugo Berg" => Some(islet as fn(f64, f64) -> [u8; 3]),
        "Leo Reyes" => Some(trail as fn(f64, f64) -> [u8; 3]),
        _ => None,
    };
    if let Some(picture) = picture {
        lines.push(format!("PHOTO;ENCODING=b;TYPE=PNG:{}", photo(picture)));
    }
    if groups && !group.is_empty() && !GROUP_CARDS.contains(&group) {
        lines.push(format!("CATEGORIES:{group}"));
    }
    vcard(&lines)
}

fn vcard(lines: &[String]) -> String {
    format!("BEGIN:VCARD\r\n{}\r\nEND:VCARD\r\n", lines.join("\r\n"))
}

fn group_card(name: &str) -> String {
    let mut lines = vec![
        "VERSION:3.0".to_owned(),
        format!("UID:group-{}", slug(name)),
        format!("FN:{name}"),
        format!("N:{name};;;;"),
        "X-ADDRESSBOOKSERVER-KIND:group".to_owned(),
    ];
    lines.extend(
        PEOPLE
            .iter()
            .filter(|person| person.1 == name)
            .map(|person| format!("X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:{}", slug(person.2))),
    );
    vcard(&lines)
}

/// A square picture drawn by `colour`, which is given each point as fractions of the side, as base64 of a PNG.
fn photo(colour: fn(f64, f64) -> [u8; 3]) -> String {
    const SIDE: i32 = 192;
    let at = |n: i32| f64::from(n) / f64::from(SIDE);
    let pixels: Vec<u8> = (0..SIDE)
        .flat_map(|y| (0..SIDE).flat_map(move |x| colour(at(x), at(y))))
        .collect();
    let png = Pixbuf::from_mut_slice(pixels, Colorspace::Rgb, false, 8, SIDE, SIDE, SIDE * 3)
        .save_to_bufferv("png", &[])
        .expect("a PNG");
    gtk::glib::base64_encode(&png).to_string()
}

fn sunset(x: f64, y: f64) -> [u8; 3] {
    if (x - 0.5).hypot(y - 0.55) < 0.18 && y < 0.64 {
        [255, 214, 120]
    } else if y < 0.64 {
        [(120.0 + 200.0 * y) as u8, 90, (170.0 - 140.0 * y) as u8]
    } else {
        [46, 52, (110.0 - 40.0 * y) as u8]
    }
}

fn islet(x: f64, y: f64) -> [u8; 3] {
    if y > 0.66 {
        [38, 100, 140]
    } else if ((x - 0.5) / 0.34).hypot((y - 0.66) / 0.24) < 1.0 {
        [70, 122, 72]
    } else {
        [(150.0 + 80.0 * y) as u8, (196.0 + 40.0 * y) as u8, 232]
    }
}

fn trail(x: f64, y: f64) -> [u8; 3] {
    if y > 0.3 && (x - 0.5 - 0.18 * (y * 9.0).sin() * y).abs() < 0.02 + 0.12 * (y - 0.3) {
        [204, 178, 132]
    } else if y > 0.3 {
        [52, (120.0 - 50.0 * y) as u8, 66]
    } else {
        [178, 208, 214]
    }
}

/// The cards of the situation `state`, on `today`.
fn sample(state: &str, today: NaiveDate) -> BTreeMap<String, (u32, String)> {
    let mut files = BTreeMap::new();
    if state == "empty" {
        return files;
    }
    let groups = state != "no-groups";
    for person in &PEOPLE {
        let held = (1, card(person, today, groups));
        files.insert(path(person.0, &slug(person.2)), held);
    }
    if groups {
        for name in GROUP_CARDS {
            let held = (1, group_card(name));
            files.insert(path("work", &format!("group-{}", slug(name))), held);
        }
    }
    files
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

/// What a request asks of the version held: `If-Match`'s, or that there be none.
#[derive(Default)]
struct Condition {
    version: Option<String>,
    new: bool,
}

impl Fake {
    fn new(state: &str, today: NaiveDate) -> Self {
        Fake {
            state: state.to_owned(),
            files: sample(state, today),
            locked: state == "locked",
            listed: 0,
        }
    }

    /// The answer to one request: status, extra headers and body. Each account's server is under `/<id>/`.
    fn answer(
        &mut self,
        method: &str,
        path: &str,
        condition: &Condition,
        data: &str,
    ) -> (u16, String, String) {
        let account = path.split('/').nth(1).unwrap_or_default();
        let plain = |status| (status, String::new(), String::new());
        let listing = |body: String| (207, String::new(), multistatus(&body));
        match method {
            "PROPFIND" | "REPORT" if self.state == "error" => plain(500),
            "PROPFIND" if path == format!("/{account}/") => listing(found(
                path,
                &format!(
                    "<d:current-user-principal><d:href>/{account}/principal/</d:href></d:current-user-principal>"
                ),
            )),
            "PROPFIND" if path.ends_with("/principal/") => listing(found(
                path,
                &format!(
                    "<c:addressbook-home-set><d:href>/{account}/books/</d:href></c:addressbook-home-set>"
                ),
            )),
            "PROPFIND" => listing(found(
                &format!("/{account}/books/contacts/"),
                "<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype><d:displayname>Contacts</d:displayname>",
            )),
            "REPORT" => {
                if account == "work" {
                    self.listed += 1;
                    if self.state == "one-down" && self.listed > 1 {
                        return plain(503);
                    }
                }
                let cards = self.files.iter().filter(|(file, _)| file.starts_with(path));
                listing(
                    cards
                        .map(|(file, (version, card))| {
                            let card = card.replace('&', "&amp;").replace('<', "&lt;");
                            let card = card.replace('\r', "&#13;");
                            found(
                                file,
                                &format!(
                                    "<d:getetag>\"{version}\"</d:getetag><c:address-data>{card}</c:address-data>"
                                ),
                            )
                        })
                        .collect(),
                )
            }
            "PUT" | "DELETE" => {
                if self.state == "changed-elsewhere" {
                    return plain(412);
                }
                if self.state == "delete-refused" && method == "DELETE" {
                    return plain(403);
                }
                let held = self.files.get(path).map(|(version, _)| *version);
                let allowed = match &condition.version {
                    Some(asked) => held.is_some_and(|held| held.to_string() == *asked),
                    None => !condition.new || held.is_none(),
                };
                if !allowed {
                    return plain(412);
                }
                if method == "DELETE" {
                    self.files.remove(path);
                    return plain(204);
                }
                let version = held.unwrap_or(0) + 1;
                self.files
                    .insert(path.to_owned(), (version, data.to_owned()));
                (201, format!("ETag: \"{version}\"\r\n"), String::new())
            }
            _ => plain(404),
        }
    }
}

struct Accounts {
    port: u16,
    fake: Arc<Mutex<Fake>>,
}

fn held(fake: &Mutex<Fake>) -> std::sync::MutexGuard<'_, Fake> {
    fake.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[zbus::interface(name = "org.autark.Accounts1")]
impl Accounts {
    async fn list(&self) -> String {
        if held(&self.fake).state == "no-books" {
            return "[]".to_owned();
        }
        let port = self.port;
        let accounts: Vec<String> = [("personal", "Personal", "org"), ("work", "Work", "net")]
            .iter()
            .map(|(id, name, domain)| {
                format!(
                    r#"{{"id":"{id}","name":"{name}","provider":"generic","email":"alex@example.{domain}","auth":"password","carddav":"http://127.0.0.1:{port}/{id}/"}}"#
                )
            })
            .collect();
        format!("[{}]", accounts.join(","))
    }

    async fn credentials(&self, _id: String) -> zbus::fdo::Result<(String, String, String)> {
        if held(&self.fake).locked {
            return Err(zbus::fdo::Error::Failed("the keyring is locked".to_owned()));
        }
        Ok(("password".into(), "alex".into(), "fixture".into()))
    }

    async fn unlock(
        &self,
        #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        held(&self.fake).locked = false;
        Ok(Self::accounts_changed(&emitter).await?)
    }

    #[zbus(signal)]
    async fn accounts_changed(emitter: &zbus::object_server::SignalEmitter<'_>)
    -> zbus::Result<()>;
}

fn serve(mut stream: TcpStream, fake: &Mutex<Fake>) {
    let mut data = Vec::new();
    let mut buffer = [0; 8192];
    let (head, body) = loop {
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        data.extend_from_slice(&buffer[..read]);
        let text = String::from_utf8_lossy(&data);
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = header(head, "content-length")
            .and_then(|length| length.parse::<usize>().ok())
            .unwrap_or(0);
        if body.len() >= length {
            break (head.to_owned(), body.to_owned());
        }
    };
    let mut first = head.split_whitespace();
    let (method, path) = (
        first.next().unwrap_or_default(),
        first.next().unwrap_or_default(),
    );
    eprintln!("fake_carddav: {method} {path}");
    let condition = Condition {
        version: header(&head, "if-match").map(|version| version.trim_matches('"').to_owned()),
        new: header(&head, "if-none-match").is_some(),
    };
    let state = held(fake).state.clone();
    if (method == "REPORT" && state == "slow") || (method == "PUT" && state == "slow-save") {
        std::thread::sleep(Duration::from_secs(60));
    }
    let (status, headers, body) = held(fake).answer(method, path, &condition, &body);
    let reply = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
}

/// The value of the request header `name`, given in lower case.
fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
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
    let state = std::env::var("CONTACTS_STATE").unwrap_or_default();
    if !STATES.contains(&state.as_str()) {
        eprintln!("fake_carddav: no CONTACTS_STATE called {state:?}");
        std::process::exit(2);
    }
    let now = std::env::var("AUTARK_PIM_NOW")
        .ok()
        .and_then(|now| DateTime::parse_from_rfc3339(&now).ok())
        .unwrap_or_else(|| chrono::Local::now().fixed_offset());
    let fake = Arc::new(Mutex::new(Fake::new(&state, now.date_naive())));
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port on 127.0.0.1");
    let port = listener.local_addr().expect("its address").port();
    let serving = fake.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let fake = serving.clone();
            std::thread::spawn(move || serve(stream, &fake));
        }
    });
    async_io::block_on(async {
        let connection = zbus::connection::Builder::session()
            .name("org.autark.Accounts1")
            .serve_at(
                "/org/autark/Accounts1",
                Accounts {
                    port,
                    fake: fake.clone(),
                },
            )
            .build()
            .await
            .expect("org.autark.Accounts1 on the private bus");
        eprintln!("fake_carddav: serving on 127.0.0.1:{port}");
        // For "one-down" the app has to read again: say the accounts changed, once, after its first read.
        if state == "one-down" {
            while held(&fake).listed == 0 {
                async_io::Timer::after(Duration::from_millis(100)).await;
            }
            async_io::Timer::after(Duration::from_secs(1)).await;
            let accounts = connection
                .object_server()
                .interface::<_, Accounts>("/org/autark/Accounts1")
                .await
                .expect("the interface just served");
            Accounts::accounts_changed(accounts.signal_emitter())
                .await
                .expect("the signal");
        }
        std::future::pending::<()>().await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use autark_pim::vcard::{self, Contact};

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 28).unwrap()
    }

    /// The cards an account's book lists, read as Contacts reads them.
    fn listed(fake: &mut Fake, account: &str) -> Vec<Contact> {
        let book = format!("/{account}/books/contacts/");
        let body = fake.answer("REPORT", &book, &Condition::default(), "").2;
        autark_pim::dav::parse_multistatus(&body, "")
            .unwrap()
            .iter()
            .flat_map(|entry| vcard::parse(&entry.props["address-data"]))
            .collect()
    }

    fn named<'a>(cards: &'a [Contact], name: &str) -> &'a Contact {
        cards.iter().find(|card| card.name == name).unwrap()
    }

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
    fn there_are_twenty_four_people_in_four_groups() {
        let mut fake = Fake::new("", today());
        let (personal, work) = (listed(&mut fake, "personal"), listed(&mut fake, "work"));
        let people = |cards: &[Contact]| cards.iter().filter(|card| !card.is_group()).count();
        assert_eq!((people(&personal), people(&work)), (13, 11));
        let word = |group: &str| {
            let group = group.to_owned();
            (personal.iter())
                .filter(|card| card.categories() == [group.as_str()])
                .count()
        };
        assert_eq!((word("Family"), word("Friends")), (6, 5));
        for (group, size) in [("Field team", 7), ("Low Tide", 4)] {
            let card = named(&work, group);
            assert!(card.is_group());
            let members = work.iter().filter(|person| card.has_member(&person.uid));
            assert_eq!((members.count(), card.members().len()), (size, size));
        }
        let mut plain = Fake::new("no-groups", today());
        let cards = [listed(&mut plain, "personal"), listed(&mut plain, "work")].concat();
        assert_eq!(cards.len(), 24);
        assert!(cards.iter().all(|card| card.categories().is_empty()));
    }

    #[test]
    fn the_cards_hold_what_the_boards_show() {
        let mut fake = Fake::new("", today());
        let cards = [listed(&mut fake, "personal"), listed(&mut fake, "work")].concat();
        let pictured: Vec<&str> = (cards.iter())
            .filter(|card| card.photo().is_some())
            .map(|card| card.name.as_str())
            .collect();
        assert_eq!(pictured, ["Hugo Berg", "Ines Bautista", "Leo Reyes"]);
        let born = |name: &str| {
            let day = named(&cards, name).birthday.unwrap();
            (day.year, day.month, day.day)
        };
        assert_eq!(born("Mika Reyes"), (Some(1996), 12, 28));
        assert_eq!(born("Rosa Villanueva"), (Some(1966), 12, 29));
        assert_eq!(born("Maya Castillo"), (Some(1988), 5, 14));
        let maya = named(&cards, "Maya Castillo").address.as_ref().unwrap();
        assert_eq!(maya.line(), "12 Quay Street, Iligan");
        assert_eq!(named(&cards, "Owen Ellis").phones.len(), 2);
    }

    #[test]
    fn what_is_saved_is_kept_and_an_old_version_writes_nothing() {
        let mut fake = Fake::new("", today());
        let file = path("personal", "ben-lim");
        let over = |version: &str| Condition {
            version: Some(version.to_owned()),
            new: false,
        };
        let new = Condition {
            version: None,
            new: true,
        };
        assert_eq!(fake.answer("PUT", &file, &new, "x").0, 412);
        assert_eq!(fake.answer("PUT", &file, &over("1"), "changed").0, 201);
        assert_eq!(fake.answer("PUT", &file, &over("1"), "stale").0, 412);
        assert_eq!(fake.files[&file], (2, "changed".to_owned()));
        assert_eq!(fake.answer("DELETE", &file, &over("1"), "").0, 412);
        assert_eq!(fake.answer("DELETE", &file, &over("2"), "").0, 204);
        assert_eq!(fake.answer("PUT", &file, &new, "again").0, 201);
    }

    #[test]
    fn each_situation_answers_its_own_way() {
        let ask = |state: &str, method: &str| {
            let mut fake = Fake::new(state, today());
            let over = Condition {
                version: Some("1".to_owned()),
                new: false,
            };
            fake.answer(method, &path("personal", "ben-lim"), &over, "x")
                .0
        };
        assert_eq!(ask("error", "REPORT"), 500);
        assert_eq!(ask("delete-refused", "DELETE"), 403);
        assert_eq!(ask("delete-refused", "PUT"), 201);
        assert_eq!(ask("changed-elsewhere", "PUT"), 412);
        assert!(Fake::new("empty", today()).files.is_empty());
        assert!(Fake::new("locked", today()).locked);
        let mut down = Fake::new("one-down", today());
        assert_eq!(listed(&mut down, "work").len(), 13);
        let again = down.answer("REPORT", "/work/books/contacts/", &Condition::default(), "");
        assert_eq!(again.0, 503);
    }
}
