//! A calendar account for the look harness, with no real one: `fake_caldav --private-bus` serves
//! `org.autark.Accounts1` with one account, "Fixture", whose CalDAV server is a small one on 127.0.0.1 that this
//! also runs. It holds two calendars, Work and Home, with events laid out around today: one on now, a stand-up
//! every weekday, a review on Wednesdays, a few all-day ones. A new event is taken and a delete answered, so the
//! editor can save; nothing is kept. Run a shot with it as `FAKES=caldav APP=autark-calendar tests/look/shoot.sh app
//! light`. It refuses the live session's bus, where the real accounts service owns the name.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, Timelike, Weekday};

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
            r#"[{{"id":"fixture","name":"Fixture","provider":"generic","email":"ada@example.com","auth":"password","caldav":"http://127.0.0.1:{}/"}}]"#,
            self.port
        )
    }

    async fn credentials(&self, _id: String) -> (String, String, String) {
        ("password".into(), "ada".into(), "fixture".into())
    }
}

const WORK: (&str, &str) = ("work", "#007AFF");
const HOME: (&str, &str) = ("home", "#FF9500");

fn stamp(at: NaiveDateTime) -> String {
    at.format("%Y%m%dT%H%M%S").to_string()
}

/// One event as a resource: (calendar, file name, iCalendar text).
fn event(
    calendar: &str,
    uid: &str,
    summary: &str,
    start: &str,
    end: &str,
    place: &str,
) -> (String, String, String) {
    let location = if place.is_empty() {
        String::new()
    } else {
        format!("LOCATION:{place}\r\n")
    };
    (
        calendar.to_owned(),
        format!("{uid}.ics"),
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Autark//fake_caldav//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
             SUMMARY:{summary}\r\nDTSTART{start}\r\nDTEND{end}\r\n{location}END:VEVENT\r\nEND:VCALENDAR\r\n"
        ),
    )
}

fn timed(
    calendar: (&str, &str),
    uid: String,
    summary: &str,
    start: NaiveDateTime,
    minutes: i64,
    place: &str,
) -> (String, String, String) {
    event(
        calendar.0,
        &uid,
        summary,
        &format!(":{}", stamp(start)),
        &format!(":{}", stamp(start + Duration::minutes(minutes))),
        place,
    )
}

fn all_day(
    calendar: (&str, &str),
    uid: String,
    summary: &str,
    day: NaiveDate,
) -> (String, String, String) {
    event(
        calendar.0,
        &uid,
        summary,
        &format!(";VALUE=DATE:{}", day.format("%Y%m%d")),
        &format!(";VALUE=DATE:{}", (day + Duration::days(1)).format("%Y%m%d")),
        "",
    )
}

/// What the calendars hold: six weeks either side of today, the same pattern every week, and something on now.
fn events(now: NaiveDateTime) -> Vec<(String, String, String)> {
    let today = now.date();
    let mut out = Vec::new();
    for offset in -42..=42 {
        let day = today + Duration::days(offset);
        let at = |hour: u32, minute: u32| day.and_hms_opt(hour, minute, 0).unwrap_or_default();
        let key = day.format("%Y%m%d");
        if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
            out.push(timed(
                WORK,
                format!("standup-{key}"),
                "Standup",
                at(9, 30),
                15,
                "Room 4",
            ));
        }
        if day.weekday() == Weekday::Wed {
            out.push(timed(
                WORK,
                format!("review-{key}"),
                "Design review",
                at(14, 0),
                60,
                "Studio",
            ));
        }
        if day.weekday() == Weekday::Sat {
            out.push(timed(
                HOME,
                format!("market-{key}"),
                "Farmers market",
                at(10, 0),
                90,
                "",
            ));
        }
        if day.day() == 9 {
            out.push(all_day(
                HOME,
                format!("birthday-{key}"),
                "Birthday: Ada",
                day,
            ));
        }
        if day.day() == 15 {
            out.push(all_day(HOME, format!("rent-{key}"), "Rent due", day));
        }
    }
    // On now, from the top of the hour, so shots taken within the hour match.
    let start = now.date().and_hms_opt(now.hour(), 0, 0).unwrap_or(now);
    out.push(timed(WORK, "focus-now".into(), "Focus time", start, 60, ""));
    out.push(timed(
        HOME,
        "dinner-today".into(),
        "Dinner with Sam",
        today.and_hms_opt(19, 30, 0).unwrap_or_default(),
        120,
        "Luca’s",
    ));
    out
}

fn multistatus(body: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:i="http://apple.com/ns/ical/">{body}</d:multistatus>"#
    )
}

fn found(href: &str, props: &str) -> String {
    format!(
        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
    )
}

fn collection(href: &str, name: &str, colour: &str) -> String {
    found(
        href,
        &format!(
            "<d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>{name}</d:displayname>\
             <c:supported-calendar-component-set><c:comp name=\"VEVENT\"/></c:supported-calendar-component-set>\
             <i:calendar-color>{colour}</i:calendar-color>"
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
                "<c:calendar-home-set><d:href>/cal/</d:href></c:calendar-home-set>",
            )),
        ),
        ("PROPFIND", "/cal/") => (
            207,
            String::new(),
            multistatus(&format!(
                "{}{}{}",
                found("/cal/", "<d:resourcetype><d:collection/></d:resourcetype>"),
                collection("/cal/work/", "Work", WORK.1),
                collection("/cal/home/", "Home", HOME.1),
            )),
        ),
        ("REPORT", calendar) => {
            let name = calendar
                .trim_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default();
            let body: String = events(Local::now().naive_local())
                .into_iter()
                .filter(|(cal, ..)| cal == name)
                .map(|(_, file, text)| {
                    found(
                        &format!("/cal/{name}/{file}"),
                        &format!(
                            "<d:getetag>\"1\"</d:getetag><c:calendar-data>{text}</c:calendar-data>"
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
    eprintln!("fake_caldav: {method} {path}");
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
            "fake_caldav: refusing to run. It claims org.autark.Accounts1, the real accounts service's name. Start it \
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
        eprintln!("fake_caldav: serving on 127.0.0.1:{port}");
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
    fn something_is_on_now_and_every_weekday_has_a_standup() {
        let now = NaiveDate::from_ymd_opt(2026, 11, 3)
            .unwrap()
            .and_hms_opt(11, 0, 0)
            .unwrap();
        let all = events(now);
        assert!(
            all.iter().any(|(_, file, text)| file == "focus-now.ics"
                && text.contains("DTSTART:20261103T110000"))
        );
        assert!(
            all.iter()
                .any(|(_, file, _)| file == "standup-20261103.ics")
        );
        assert!(
            !all.iter()
                .any(|(_, file, _)| file == "standup-20261107.ics"),
            "not on a Saturday"
        );
        let report = answer("REPORT", "/cal/home/").2;
        assert!(report.contains("Farmers market") && !report.contains("Standup"));
    }
}
