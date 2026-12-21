//! vCard (RFC 6350, and the 3.0 that Google and Apple still send): a contact's name, addresses, numbers and
//! organisation, with the properties this code doesn't read kept for writing back.

/// A contact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contact {
    pub uid: String,
    /// The display name (`FN`).
    pub name: String,
    pub emails: Vec<String>,
    pub phones: Vec<String>,
    /// The property line's head for each of `emails` (parallel to it), as read: `item1.EMAIL;TYPE=HOME`. Keeps
    /// the work/home label and the group that ties an Apple label to its address; empty (or short) means a
    /// plain `EMAIL`.
    pub email_heads: Vec<String>,
    /// Likewise for `phones`: `TEL;TYPE=CELL`.
    pub phone_heads: Vec<String>,
    /// The `N` (structured name) value as read, e.g. `Lovelace;Ada;;;`; empty makes `write` derive it from `name`.
    pub structured_name: String,
    pub organisation: String,
    pub note: String,
    /// Lines not read here (photos, addresses, birthdays, vendor properties), as written.
    pub extra: Vec<String>,
}

fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix([' ', '\t'])
            && let Some(last) = lines.last_mut()
        {
            last.push_str(rest);
        } else if !line.is_empty() {
            lines.push(line.to_owned());
        }
    }
    lines
}

fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// The label a property head carries, for showing beside the value: `item1.TEL;TYPE=CELL;TYPE=VOICE` is
/// "Mobile". Empty when it has none (`INTERNET`, `VOICE` and `PREF` say nothing a person would label).
pub fn label(head: &str) -> String {
    let mut labels: Vec<String> = Vec::new();
    for param in head.split(';').skip(1) {
        let (key, values) = match param.split_once('=') {
            Some((key, values)) => (key, values),
            // vCard 2.1 writes the type bare: `TEL;CELL`.
            None => ("TYPE", param),
        };
        if !key.eq_ignore_ascii_case("TYPE") {
            continue;
        }
        for value in values.split(',') {
            let value = value.trim().trim_matches('"').to_lowercase();
            let shown = match value.as_str() {
                "" | "internet" | "voice" | "pref" => continue,
                "cell" => "Mobile".to_owned(),
                other => {
                    let mut chars = other.chars();
                    chars
                        .next()
                        .map(|first| first.to_uppercase().chain(chars).collect())
                        .unwrap_or_default()
                }
            };
            if !labels.contains(&shown) {
                labels.push(shown);
            }
        }
    }
    labels.join(", ")
}

/// `heads[index]` if it is a head for property `name` (`EMAIL`), else the bare name.
fn head<'a>(heads: &'a [String], index: usize, name: &'a str) -> &'a str {
    heads
        .get(index)
        .map(String::as_str)
        .filter(|head| {
            head.split(';')
                .next()
                .and_then(|first| first.rsplit('.').next())
                .is_some_and(|property| property.eq_ignore_ascii_case(name))
        })
        .unwrap_or(name)
}

/// The heads for `values` after an edit: a value that was there before keeps its head; when the rest are
/// the same number as the old ones that went (a typo fixed in a number), they take those heads in order.
fn carried_heads(values: &[String], old: &[String], old_heads: &[String]) -> Vec<String> {
    let mut taken = vec![false; old.len()];
    let mut heads: Vec<Option<String>> = values
        .iter()
        .map(|value| {
            let at = (0..old.len())
                .find(|&at| !taken[at] && old[at].trim().eq_ignore_ascii_case(value.trim()))?;
            taken[at] = true;
            Some(old_heads.get(at).cloned().unwrap_or_default())
        })
        .collect();
    let left: Vec<usize> = (0..old.len()).filter(|&at| !taken[at]).collect();
    if left.len() == heads.iter().filter(|head| head.is_none()).count() {
        let mut left = left.into_iter();
        for slot in heads.iter_mut().filter(|head| head.is_none()) {
            let at = left.next().unwrap_or_default();
            *slot = Some(old_heads.get(at).cloned().unwrap_or_default());
        }
    }
    heads.into_iter().map(Option::unwrap_or_default).collect()
}

impl Contact {
    /// Makes `self`, a contact as the editor built it, an edit of `old` rather than a new contact: it keeps the
    /// ID, the lines this code doesn't read, each number's and address's label, and the structured name, unless
    /// the display name changed (then `write` derives a new one, so a server never prefers the old).
    pub fn carry_over(&mut self, old: &Contact) {
        self.uid = old.uid.clone();
        self.extra = old.extra.clone();
        self.structured_name = if self.name == old.name {
            old.structured_name.clone()
        } else {
            String::new()
        };
        self.email_heads = carried_heads(&self.emails, &old.emails, &old.email_heads);
        self.phone_heads = carried_heads(&self.phones, &old.phones, &old.phone_heads);
    }
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace('\r', "")
        .replace('\n', "\\n")
}

/// What comes before the first `:` of a property line that isn't inside a quoted parameter.
fn raw_head(line: &str) -> String {
    let mut quoted = false;
    for (at, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => return line[..at].to_owned(),
            _ => {}
        }
    }
    line.to_owned()
}

/// The contacts in `text`; a file can hold several cards.
pub fn parse(text: &str) -> Vec<Contact> {
    let mut contacts = Vec::new();
    let mut current: Option<Contact> = None;
    for raw in unfold(text) {
        let Some((head, value)) = raw.split_once(':') else {
            continue;
        };
        let name = head
            .split(';')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        // Grouped properties such as "item1.EMAIL" lose their group for matching.
        let name = name.rsplit('.').next().unwrap_or_default().to_owned();
        match (name.as_str(), &mut current) {
            ("BEGIN", _) if value.eq_ignore_ascii_case("VCARD") => {
                current = Some(Contact::default())
            }
            ("END", _) if value.eq_ignore_ascii_case("VCARD") => contacts.extend(current.take()),
            ("VERSION", Some(_)) => {}
            ("UID", Some(contact)) => contact.uid = value.to_owned(),
            ("FN", Some(contact)) => contact.name = unescape(value),
            ("N", Some(contact)) => contact.structured_name = value.to_owned(),
            ("EMAIL", Some(contact)) => {
                contact.emails.push(unescape(value));
                contact.email_heads.push(raw_head(&raw));
            }
            ("TEL", Some(contact)) => {
                contact.phones.push(unescape(value));
                contact.phone_heads.push(raw_head(&raw));
            }
            ("ORG", Some(contact)) => {
                contact.organisation = value
                    .split(';')
                    .map(unescape)
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
            ("NOTE", Some(contact)) => contact.note = unescape(value),
            (_, Some(contact)) => contact.extra.push(raw.clone()),
            _ => {}
        }
    }
    contacts
}

/// Writes `contact` as a vCard 3.0 with CRLF line ends, folded at 75 bytes.
pub fn write(contact: &Contact) -> String {
    let mut lines = vec![
        "BEGIN:VCARD".to_owned(),
        "VERSION:3.0".to_owned(),
        format!("UID:{}", contact.uid),
        format!("FN:{}", escape(&contact.name)),
    ];
    // `N` is required by 3.0. The one read stays while the name is the one it was read with; otherwise (a new
    // contact, or a rename: see `carry_over`) a display name split at its last space is the best guess.
    if contact.structured_name.is_empty() {
        let (given, family) = contact.name.rsplit_once(' ').unwrap_or((&contact.name, ""));
        lines.push(format!("N:{};{};;;", escape(family), escape(given)));
    } else {
        lines.push(format!("N:{}", contact.structured_name));
    }
    lines.extend(contact.emails.iter().enumerate().map(|(at, email)| {
        format!(
            "{}:{}",
            head(&contact.email_heads, at, "EMAIL"),
            escape(email)
        )
    }));
    lines.extend(contact.phones.iter().enumerate().map(|(at, phone)| {
        format!(
            "{}:{}",
            head(&contact.phone_heads, at, "TEL"),
            escape(phone)
        )
    }));
    if !contact.organisation.is_empty() {
        lines.push(format!("ORG:{}", escape(&contact.organisation)));
    }
    if !contact.note.is_empty() {
        lines.push(format!("NOTE:{}", escape(&contact.note)));
    }
    lines.extend(contact.extra.iter().cloned());
    lines.push("END:VCARD".to_owned());
    let mut out = String::new();
    for line in lines {
        let mut width = 0;
        for c in line.chars() {
            if width + c.len_utf8() > 75 {
                out.push_str("\r\n ");
                width = 1;
            }
            out.push(c);
            width += c.len_utf8();
        }
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:u1\r\nFN:Ada Lovelace\r\nN:Lovelace;Ada;;;\r\nitem1.EMAIL;TYPE=INTERNET:ada@example.com\r\nEMAIL:ada@work.example\r\nTEL;TYPE=CELL:+44 20 7946 0000\r\nORG:Analytical\\, Ltd;Engines\r\nNOTE:Met at\\nthe fair\r\nBDAY:18151210\r\nPHOTO;ENCODING=b;TYPE=JPEG:AAAA\r\n BBBB\r\nEND:VCARD\r\n";

    #[test]
    fn reads_a_card() {
        let contacts = parse(CARD);
        assert_eq!(contacts.len(), 1);
        let ada = &contacts[0];
        assert_eq!(
            (ada.uid.as_str(), ada.name.as_str()),
            ("u1", "Ada Lovelace")
        );
        assert_eq!(ada.emails, vec!["ada@example.com", "ada@work.example"]);
        assert_eq!(ada.phones, vec!["+44 20 7946 0000"]);
        assert_eq!(ada.organisation, "Analytical, Ltd, Engines");
        assert_eq!(ada.note, "Met at\nthe fair");
        assert_eq!(ada.structured_name, "Lovelace;Ada;;;");
        assert_eq!(
            ada.extra,
            vec!["BDAY:18151210", "PHOTO;ENCODING=b;TYPE=JPEG:AAAABBBB"]
        );
    }

    #[test]
    fn labels_survive_a_round_trip() {
        let ada = &parse(CARD)[0];
        assert_eq!(ada.email_heads, vec!["item1.EMAIL;TYPE=INTERNET", "EMAIL"]);
        let text = write(ada);
        assert!(text.contains("item1.EMAIL;TYPE=INTERNET:ada@example.com\r\n"));
        assert!(text.contains("TEL;TYPE=CELL:+44 20 7946 0000\r\n"));
        assert!(text.contains("\r\nN:Lovelace;Ada;;;\r\n"));
        assert_eq!(label(&ada.phone_heads[0]), "Mobile");
        assert_eq!(label("EMAIL;TYPE=INTERNET,HOME;TYPE=pref"), "Home");
        assert_eq!(label("TEL;WORK;VOICE"), "Work");
        assert_eq!(label("EMAIL"), "");
    }

    #[test]
    fn an_edit_keeps_labels_and_renames_the_structured_name() {
        let old = parse(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:u\r\nFN:Ada Lovelace\r\nN:Lovelace;Ada;;;\r\nEMAIL;TYPE=WORK:a@work.org\r\nEMAIL;TYPE=HOME:a@home.org\r\nTEL;TYPE=CELL:111\r\nTEL;TYPE=WORK:222\r\nBDAY:18151210\r\nEND:VCARD\r\n",
        )
        .remove(0);
        // As the editor builds it: lines in the order shown, a new address, one number fixed, a new name.
        let mut edited = Contact {
            name: "Ada King".into(),
            emails: vec!["a@home.org".into(), "a@work.org".into(), "new@x.org".into()],
            phones: vec!["111".into(), "223".into()],
            ..Default::default()
        };
        edited.carry_over(&old);
        let back = &parse(&write(&edited))[0];
        assert_eq!(back.uid, "u");
        assert_eq!(back.extra, vec!["BDAY:18151210"]);
        assert_eq!(back.structured_name, "King;Ada;;;");
        assert_eq!(
            back.email_heads,
            vec!["EMAIL;TYPE=HOME", "EMAIL;TYPE=WORK", "EMAIL"]
        );
        assert_eq!(back.phone_heads, vec!["TEL;TYPE=CELL", "TEL;TYPE=WORK"]);
        // Same name: the structured name stays as the server had it.
        let mut same = Contact {
            name: "Ada Lovelace".into(),
            ..Default::default()
        };
        same.carry_over(&old);
        assert_eq!(same.structured_name, "Lovelace;Ada;;;");
    }

    #[test]
    fn writing_round_trips_and_adds_a_name() {
        let ada = &parse(CARD)[0];
        assert_eq!(parse(&write(ada))[0], *ada);
        let new = Contact {
            uid: "n".into(),
            name: "Grace Brewster Hopper".into(),
            emails: vec!["g@example.com".into()],
            ..Default::default()
        };
        let text = write(&new);
        assert!(
            text.contains("N:Hopper;Grace Brewster;;;")
                && text.contains("FN:Grace Brewster Hopper")
        );
        assert!(text.lines().all(|line| line.len() <= 75));
    }

    #[test]
    fn several_cards_in_one_file() {
        assert_eq!(parse(&format!("{CARD}{CARD}")).len(), 2);
    }
}
