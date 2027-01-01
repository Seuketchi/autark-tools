//! How contacts are ordered, found and labelled. Nothing here touches the network or a window.

use autark_pim::vcard::{Birthday, Contact};
use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDate};

use crate::backend::CHANGED;

/// What a contact is called in a list: the name, else the first address or number, else a placeholder.
pub fn title(contact: &Contact) -> String {
    [
        contact.name.trim(),
        contact.emails.first().map_or("", String::as_str),
        contact.phones.first().map_or("", String::as_str),
        contact.organisation.trim(),
    ]
    .into_iter()
    .find(|text| !text.is_empty())
    .unwrap_or("No name")
    .to_owned()
}

/// Sorts by family name, then given name, ignoring case: "Ada Lovelace" files under L.
pub fn sort_key(contact: &Contact) -> String {
    let title = title(contact);
    let (given, family) = title.rsplit_once(' ').unwrap_or(("", &title));
    format!("{} {}", family.to_lowercase(), given.to_lowercase())
}

/// The letter (or `#`) a contact is filed under.
pub fn section(contact: &Contact) -> char {
    sort_key(contact)
        .chars()
        .find(|c| !c.is_whitespace())
        .filter(|c| c.is_alphabetic())
        .map_or('#', |c| c.to_uppercase().next().unwrap_or('#'))
}

/// One or two capitals for the round picture: "Ada Lovelace" is AL.
pub fn initials(contact: &Contact) -> String {
    let title = title(contact);
    let mut letters: Vec<char> = title
        .split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_alphanumeric()))
        .flat_map(char::to_uppercase)
        .collect();
    if letters.len() > 2 {
        letters = vec![letters[0], letters[letters.len() - 1]];
    }
    letters.into_iter().collect()
}

/// Whether every word of `query` is somewhere in the contact's name, organisation, addresses or numbers.
pub fn matches(contact: &Contact, query: &str) -> bool {
    let haystack = format!(
        "{} {} {} {}",
        contact.name,
        contact.organisation,
        contact.emails.join(" "),
        contact.phones.join(" ")
    )
    .to_lowercase();
    // Numbers match with or without spaces and dashes.
    let digits: String = haystack.chars().filter(char::is_ascii_digit).collect();
    query.split_whitespace().all(|word| {
        let word = word.to_lowercase();
        haystack.contains(&word)
            || (word
                .chars()
                .all(|c| c.is_ascii_digit() || c == '+' || c == '-')
                && word.chars().filter(char::is_ascii_digit).count() >= 3
                && digits.contains(
                    &word
                        .chars()
                        .filter(char::is_ascii_digit)
                        .collect::<String>(),
                ))
    })
}

/// Whether a write may have reached the server: the request's own address, and no answer to it. A refusal, a
/// connection that was never made and whatever stopped it before that say otherwise.
pub fn answer_lost(why: &str) -> bool {
    (why.starts_with("http://") || why.starts_with("https://"))
        && !why.contains("the server answered")
        && !autark_pim::http::is_refused(why)
}

/// Whether no connection was made, which is said as `host:port: …`.
pub fn unreached(why: &str) -> bool {
    (why.split_once(": "))
        .and_then(|(to, _)| to.rsplit_once(':'))
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
}

/// `text` as a sentence.
pub fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let mut sentence: String = letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default();
    if !sentence.ends_with(['.', '!', '?', '…']) {
        sentence.push('.');
    }
    sentence
}

/// Why one write to a server didn't happen, with no address and no code in it: what follows a colon.
pub fn reason(why: &str) -> String {
    let said = if why == CHANGED {
        "it was changed somewhere else since you opened it"
    } else if answer_lost(why) {
        "the server didn’t answer, so it may have gone through"
    } else if why.contains("the server answered 401") {
        "the server refused the sign-in"
    } else if why.contains("the server answered") {
        "the server refused"
    } else if unreached(why) {
        "the server can’t be reached"
    } else {
        return plain_error(why);
    };
    said.to_owned()
}

/// What to do about a server that sent Contacts somewhere else: `whose` says which server.
pub fn sent_elsewhere(whose: &str, why: &str) -> Option<String> {
    let to = autark_pim::http::refused_to(why)?;
    Some(match to.strip_prefix("https://") {
        Some(host) => format!(
            "{whose} server sends Contacts to {host}. If that is yours, set it as carddav in accounts.toml."
        ),
        None => format!(
            "{whose} server sends Contacts to {to}, which isn’t protected. Your sign-in was not sent there."
        ),
    })
}

/// An error from the backend in plain words, for a label that must stay small; the original goes in a tooltip.
pub fn plain_error(why: &str) -> String {
    if let Some(said) = sent_elsewhere("The", why) {
        said
    } else if autark_accounts::secrets::is_locked(why) {
        "The keyring is locked.".to_owned()
    } else if autark_accounts::model::is_unreadable(why) {
        "Your accounts can't be read. Check accounts.toml.".to_owned()
    } else if why.contains("ServiceUnknown") || why.contains("NameHasNoOwner") {
        "Accounts isn't running. Try again.".to_owned()
    } else if why.contains("the session bus") {
        "Can't reach the desktop's message bus.".to_owned()
    } else {
        // Whatever else it says, one short line.
        let line = why.lines().next().unwrap_or_default().trim();
        let mut short: String = line.chars().take(80).collect();
        if short.len() < line.len() {
            short.push('…');
        }
        short
    }
}

/// A contact from the editor: one address or number per line, blank lines dropped.
pub fn build(
    uid: &str,
    name: &str,
    organisation: &str,
    emails: &str,
    phones: &str,
    note: &str,
) -> Contact {
    let lines = |text: &str| {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    Contact {
        uid: uid.to_owned(),
        name: name.trim().to_owned(),
        emails: lines(emails),
        phones: lines(phones),
        organisation: organisation.trim().to_owned(),
        note: note.trim().to_owned(),
        // Labels, the structured name and unread lines come from the contact this edits: `carry_over`.
        ..Contact::default()
    }
}

pub fn valid_email(text: &str) -> bool {
    text.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && domain.contains('.') && !text.contains(char::is_whitespace)
    })
}

/// Now, unless `AUTARK_PIM_NOW` fixes it (`2026-12-28T10:20:00+08:00`), in the zone days are told in.
#[allow(dead_code)] // for the pages that show their time and birthdays, C-04 to C-07
pub fn now() -> DateTime<FixedOffset> {
    clock(std::env::var("AUTARK_PIM_NOW").ok().as_deref())
}

fn clock(fixed: Option<&str>) -> DateTime<FixedOffset> {
    fixed
        .and_then(|time| DateTime::parse_from_rfc3339(time).ok())
        .unwrap_or_else(|| Local::now().fixed_offset())
}

/// The next day, `today` or later, that is `birthday`, and the age it makes them when the year is known. One on 29
/// February comes on the 28th in other years.
#[allow(dead_code)] // for the birthdays of C-05 and C-07
pub fn next_birthday(birthday: Birthday, today: NaiveDate) -> Option<(NaiveDate, Option<i32>)> {
    if birthday.is_empty() {
        return None;
    }
    let in_year = |year| {
        NaiveDate::from_ymd_opt(year, birthday.month, birthday.day).or_else(|| {
            let leap_day = birthday.month == 2 && birthday.day == 29;
            NaiveDate::from_ymd_opt(year, 2, 28).filter(|_| leap_day)
        })
    };
    let next = in_year(today.year())
        .filter(|day| *day >= today)
        .or_else(|| in_year(today.year() + 1))?;
    let age = birthday.year.map(|born| next.year() - born);
    Some((next, age.filter(|age| *age >= 0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_can_be_fixed() {
        let fixed = clock(Some("2026-12-28T10:20:00+08:00"));
        assert_eq!(fixed.to_rfc3339(), "2026-12-28T10:20:00+08:00");
        assert_eq!(fixed.date_naive().to_string(), "2026-12-28");
        let day = |time: DateTime<FixedOffset>| time.timestamp() > 1_700_000_000;
        assert!(day(clock(None)) && day(clock(Some("soon"))));
    }

    #[test]
    fn a_birthday_is_found_on_its_next_day() {
        let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let born = |year, month, day| Birthday { year, month, day };
        let today = date(2026, 12, 28);
        let next = |birthday| next_birthday(birthday, today);
        assert_eq!(next(born(Some(1996), 12, 28)), Some((today, Some(30))));
        assert_eq!(next(born(None, 12, 29)), Some((date(2026, 12, 29), None)));
        assert_eq!(
            next(born(Some(1967), 1, 2)),
            Some((date(2027, 1, 2), Some(60)))
        );
        assert_eq!(next(born(None, 2, 29)), Some((date(2027, 2, 28), None)));
        assert_eq!(
            next_birthday(born(None, 2, 29), date(2028, 2, 1)),
            Some((date(2028, 2, 29), None))
        );
        assert_eq!(next(Birthday::default()), None);
    }

    fn contact(name: &str, email: &str) -> Contact {
        Contact {
            name: name.into(),
            emails: if email.is_empty() {
                vec![]
            } else {
                vec![email.into()]
            },
            ..Default::default()
        }
    }

    #[test]
    fn titles_fall_back_and_sort_by_family_name() {
        assert_eq!(title(&contact("", "a@x.org")), "a@x.org");
        assert_eq!(title(&Contact::default()), "No name");
        let mut people = [
            contact("Grace Hopper", ""),
            contact("ada lovelace", ""),
            contact("Alan Turing", ""),
        ];
        people.sort_by_key(sort_key);
        assert_eq!(
            people.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            vec!["Grace Hopper", "ada lovelace", "Alan Turing"]
        );
        assert_eq!(
            (section(&people[1]), section(&contact("", "9@x.org"))),
            ('L', '#')
        );
        assert_eq!(initials(&contact("Ada Lovelace", "")), "AL");
        assert_eq!(initials(&contact("Mary Ann Evans Cross", "")), "MC");
        assert_eq!(initials(&contact("Prince", "")), "P");
    }

    #[test]
    fn search_finds_names_addresses_and_numbers() {
        let ada = Contact {
            name: "Ada Lovelace".into(),
            organisation: "Analytical Ltd".into(),
            emails: vec!["ada@example.com".into()],
            phones: vec!["+44 20 7946 0000".into()],
            ..Default::default()
        };
        for query in [
            "",
            "ada",
            "LOVE ltd",
            "example.com",
            "7946",
            "+44 20",
            "020-7946",
        ] {
            // "020-7946" has a leading zero the stored number lacks, so it is the one that must miss.
            assert_eq!(matches(&ada, query), query != "020-7946", "{query}");
        }
        assert!(!matches(&ada, "grace") && !matches(&ada, "ada grace"));
    }

    #[test]
    fn a_failed_write_has_its_reason_in_words() {
        let at = "http://dav.example/a/b.vcf";
        for (why, said) in [
            (
                format!("{at}: the server answered 500: broken"),
                "the server refused",
            ),
            (
                format!("{at}: the server answered 401"),
                "the server refused the sign-in",
            ),
            (
                format!("{at}: the server's answer was cut short"),
                "the server didn’t answer, so it may have gone through",
            ),
            (
                "dav.example:443: Connection refused".to_owned(),
                "the server can’t be reached",
            ),
            (
                CHANGED.to_owned(),
                "it was changed somewhere else since you opened it",
            ),
            (
                "that group is no longer there".to_owned(),
                "that group is no longer there",
            ),
        ] {
            assert_eq!(reason(&why), said, "{why}");
        }
    }

    #[test]
    fn a_write_refused_before_it_was_sent_did_not_go_through() {
        // Refused before anything is connected to.
        let auth = autark_pim::dav::Auth::Bearer("t".into());
        let why = autark_pim::dav::Dav::new(auth, "https://x.example/")
            .delete("https://y.example/ada.vcf", "1")
            .unwrap_err();
        assert!(!answer_lost(&why), "{why}");
        assert!(!reason(&why).contains("may have gone through"), "{why}");
    }

    #[test]
    fn a_server_that_sends_contacts_elsewhere_is_said_with_what_to_do() {
        let refusal = |url: &str| {
            let auth = autark_pim::dav::Auth::Bearer("t".into());
            autark_pim::dav::Dav::new(auth, "https://cloud.example.org/")
                .delete(url, "1")
                .unwrap_err()
        };
        assert_eq!(
            plain_error(&refusal("https://www.cloud.example.org/dav/ada.vcf")),
            "The server sends Contacts to www.cloud.example.org. If that is yours, set it as carddav in accounts.toml."
        );
        // An unprotected address is not one to set.
        assert_eq!(
            plain_error(&refusal("http://cloud.example.org/dav/ada.vcf")),
            "The server sends Contacts to http://cloud.example.org, which isn’t protected. Your sign-in was not sent there."
        );
    }

    #[test]
    fn errors_are_said_in_plain_words() {
        let raw = "the accounts service: org.freedesktop.DBus.Error.ServiceUnknown: The name org.autark.Accounts1 was not provided by any .service files";
        assert_eq!(plain_error(raw), "Accounts isn't running. Try again.");
        assert_eq!(
            plain_error("Ada: the keyring is locked"),
            "The keyring is locked."
        );
        let long = format!("{}\nsecond line", "x".repeat(300));
        let said = plain_error(&long);
        assert!(said.chars().count() <= 81 && said.ends_with('…') && !said.contains('\n'));
        assert_eq!(plain_error("Fastmail: 401"), "Fastmail: 401");
        assert_eq!(
            plain_error(
                "the accounts service: org.freedesktop.DBus.Error.Failed: Your accounts can't be read. /home/alex/.config/autark/accounts.toml: line 2: expected a value"
            ),
            "Your accounts can't be read. Check accounts.toml."
        );
        // Only the service being absent is "isn't running": any other error that names it says what it says.
        let other = "org.autark.Accounts1: no account called “x”";
        assert_eq!(plain_error(other), other);
    }

    #[test]
    fn the_editor_makes_contacts() {
        let made = build("u", " Ada ", "", "a@x.org\n\n b@x.org \n", "123", "  hi ");
        assert_eq!(
            (
                made.emails.len(),
                made.phones.len(),
                made.note.as_str(),
                made.name.as_str()
            ),
            (2, 1, "hi", "Ada")
        );
        assert!(
            valid_email("a@b.co")
                && !valid_email("a@b")
                && !valid_email("a b@c.de")
                && !valid_email("@c.de")
        );
    }
}
