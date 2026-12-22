//! vCard (RFC 6350, and the 3.0 that Google and Apple still send): a contact's name, addresses, numbers and
//! organisation, with the properties this code doesn't read kept for writing back. What an old 2.1 card holds as
//! quoted-printable is decoded as it is read, so it is written back as plain 3.0.

use crate::mime;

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
    /// The head `N` was read with, with its parameters (`N;CHARSET=UTF-8;SORT-AS="obrien"`); empty is a plain `N`.
    pub n_head: String,
    pub organisation: String,
    pub note: String,
    /// Lines not read here (photos, addresses, birthdays, vendor properties), as written.
    pub extra: Vec<String>,
}

/// The lines of `text` with the folded ones joined: a line starting with a space or tab goes on the one before it, and
/// so does the line after a quoted-printable soft break (a `=` at the end), whatever it starts with.
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut soft_break = false;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        // A soft break with nothing to go on to must not take the card's end with it.
        if soft_break
            && !line.eq_ignore_ascii_case("END:VCARD")
            && let Some(last) = lines.last_mut()
        {
            last.push_str(line);
        } else if let Some(rest) = line.strip_prefix([' ', '\t'])
            && let Some(last) = lines.last_mut()
        {
            last.push_str(rest);
        } else if !line.is_empty() {
            lines.push(line.to_owned());
        }
        soft_break = false;
        if let Some(last) = lines.last_mut()
            && last.ends_with('=')
            && split_line(last).is_some_and(|(head, _)| is_quoted_printable(head))
        {
            last.pop();
            soft_break = true;
        }
    }
    lines
}

/// A property head split at the `;`s outside quotes: its name, then its parameters.
fn params(head: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    head.split(move |c| {
        quoted ^= c == '"';
        c == ';' && !quoted
    })
}

fn is_quoted_printable(head: &str) -> bool {
    params(head).skip(1).any(|param| {
        // vCard 2.1 also writes the encoding bare: `N;QUOTED-PRINTABLE`.
        let (key, value) = param.split_once('=').unwrap_or(("ENCODING", param));
        key.eq_ignore_ascii_case("ENCODING")
            && value
                .trim_matches('"')
                .eq_ignore_ascii_case("QUOTED-PRINTABLE")
    })
}

/// A quoted-printable property line as the 3.0 line that says the same: the value in UTF-8, from the head's `CHARSET`,
/// and escaped; the head without the encoding.
fn decoded_line(head: &str, value: &str) -> String {
    let charset = params(head)
        .filter_map(|param| param.split_once('='))
        .find(|(key, _)| key.eq_ignore_ascii_case("CHARSET"))
        .map_or("utf-8", |(_, charset)| charset.trim_matches('"'));
    // The mail reader already knows quoted-printable and the charsets: the value is a message body to it.
    let decode = |encoded: &str| {
        let message = format!(
            "Content-Type: text/plain; charset={charset}\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{encoded}"
        );
        let text = mime::parse(message.as_bytes()).text;
        text.replace("\r\n", "\n").replace('\r', "\n")
    };
    let name = params(head).next().unwrap_or_default();
    let name = name.rsplit('.').next().unwrap_or_default();
    // An ID or an address is taken whole, and can't hold a line break; text is escaped part by part, so that the `;`s
    // between the parts of `N`, `ORG` and `ADR` stay what they are.
    let value = if name.eq_ignore_ascii_case("UID") || name.eq_ignore_ascii_case("URL") {
        decode(value).replace('\n', "")
    } else {
        let parts: Vec<String> = split_unescaped(value)
            .into_iter()
            .map(|part| escape(&decode(&part.replace("\\;", ";"))))
            .collect();
        parts.join(";")
    };
    format!("{}:{value}", renamed_head(head, true))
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
        if self.name == old.name {
            self.structured_name = old.structured_name.clone();
            self.n_head = old.n_head.clone();
        } else {
            self.structured_name = derive_n(&self.name, &old.structured_name);
            let family = |n: &str| unescape(split_unescaped(n)[0]);
            let same_family = family(&self.structured_name) == family(&old.structured_name);
            self.n_head = renamed_head(&old.n_head, same_family);
        }
        self.email_heads = carried_heads(&self.emails, &old.emails, &old.email_heads);
        self.phone_heads = carried_heads(&self.phones, &old.phones, &old.phone_heads);
        self.drop_orphaned_labels();
    }

    /// Removes `itemN.X-ABLabel` lines whose `itemN` group no address, number or other kept line uses any more
    /// (Apple ties a custom label to its property by the group).
    fn drop_orphaned_labels(&mut self) {
        let group_of = |head: &str| {
            head.split_once('.')
                .map(|(group, _)| group.to_ascii_lowercase())
        };
        let is_label = |line: &str| {
            let head = split_line(line).map_or(line, |(head, _)| head);
            head.rsplit('.')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("X-ABLabel"))
        };
        let mut used: Vec<String> = self
            .email_heads
            .iter()
            .chain(&self.phone_heads)
            .filter_map(|head| group_of(head))
            .collect();
        used.extend(
            self.extra
                .iter()
                .filter(|line| !is_label(line))
                .filter_map(|line| {
                    group_of(split_line(line).map_or(line.as_str(), |(head, _)| head))
                }),
        );
        self.extra.retain(|line| {
            let head = split_line(line).map_or(line.as_str(), |(head, _)| head);
            !is_label(line) || group_of(head).is_none_or(|group| used.contains(&group))
        });
    }
}

/// Splits `value` at the `;`s that aren't escaped.
fn split_unescaped(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut escaped) = (0, false);
    for (at, c) in value.char_indices() {
        match c {
            '\\' if !escaped => escaped = true,
            ';' if !escaped => {
                parts.push(&value[start..at]);
                start = at + 1;
            }
            _ => escaped = false,
        }
    }
    parts.push(&value[start..]);
    parts
}

/// `N`'s head for a value `derive_n` wrote, which is plain UTF-8: without the parameters that said how the old
/// value was encoded, and without `SORT-AS` unless the family name it sorts by is the `same_family`.
fn renamed_head(head: &str, same_family: bool) -> String {
    let kept: Vec<&str> = params(head)
        .filter(|param| {
            let (key, value) = param.split_once('=').unwrap_or((param, ""));
            match key.to_ascii_uppercase().as_str() {
                // vCard 2.1 also writes the encoding bare: `N;QUOTED-PRINTABLE`.
                "ENCODING" | "QUOTED-PRINTABLE" | "BASE64" => false,
                "CHARSET" => value.trim_matches('"').eq_ignore_ascii_case("UTF-8"),
                "SORT-AS" => same_family,
                _ => true,
            }
        })
        .collect();
    kept.join(";")
}

/// The `N` value for display name `name`: family;given;additional;prefix;suffix. A display name split at its
/// last word is the best guess; of what `old` (the value it had) held for middle names, prefix and suffix,
/// whatever `name` still has in its place stays, and its words go to no other part.
fn derive_n(name: &str, old: &str) -> String {
    let old: Vec<&str> = split_unescaped(old);
    let old = |at: usize| old.get(at).copied().unwrap_or_default();
    let mut words: Vec<&str> = name.split_whitespace().collect();
    let prefix = take_part(&mut words, old(3), true);
    let suffix = take_part(&mut words, old(4), false);
    let family = if words.len() > 1 {
        words.pop().unwrap_or_default()
    } else {
        ""
    };
    let add = take_part(&mut words, old(2), false);
    format!(
        "{};{};{add};{prefix};{suffix}",
        escape(family),
        escape(&words.join(" "))
    )
}

/// Takes the words of `raw`, a part of an `N` value, off the start or the end of `words` and returns `raw`; if
/// they aren't there, or are all there is, returns an empty part and leaves `words` alone.
fn take_part<'a>(words: &mut Vec<&str>, raw: &'a str, at_start: bool) -> &'a str {
    let text = unescape(raw);
    let own: Vec<&str> = text.split_whitespace().collect();
    if own.is_empty() || own.len() >= words.len() {
        return "";
    }
    if at_start && words.starts_with(&own) {
        words.drain(..own.len());
    } else if !at_start && words.ends_with(&own) {
        words.truncate(words.len() - own.len());
    } else {
        return "";
    }
    raw
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace('\r', "")
        .replace('\n', "\\n")
}

/// A property line split at its first `:` that isn't inside a quoted parameter (`TEL;X-LABEL="a:b":123` is
/// head `TEL;X-LABEL="a:b"`, value `123`); a line with an unbalanced quote splits at its first `:`.
fn split_line(line: &str) -> Option<(&str, &str)> {
    let mut quoted = false;
    for (at, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => return Some((&line[..at], &line[at + 1..])),
            _ => {}
        }
    }
    line.split_once(':')
}

/// The contacts in `text`; a file can hold several cards.
pub fn parse(text: &str) -> Vec<Contact> {
    let mut contacts = Vec::new();
    let mut current: Option<Contact> = None;
    for raw in unfold(text) {
        let raw = match split_line(&raw) {
            Some((head, value)) if is_quoted_printable(head) => decoded_line(head, value),
            _ => raw,
        };
        let Some((head, value)) = split_line(&raw) else {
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
            ("N", Some(contact)) => {
                contact.structured_name = value.to_owned();
                contact.n_head = head.to_owned();
            }
            ("EMAIL", Some(contact)) => {
                contact.emails.push(unescape(value));
                contact.email_heads.push(head.to_owned());
            }
            ("TEL", Some(contact)) => {
                contact.phones.push(unescape(value));
                contact.phone_heads.push(head.to_owned());
            }
            ("ORG", Some(contact)) => {
                contact.organisation = split_unescaped(value)
                    .into_iter()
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
        lines.push(format!("N:{}", derive_n(&contact.name, "")));
    } else {
        let n_head = std::slice::from_ref(&contact.n_head);
        lines.push(format!(
            "{}:{}",
            head(n_head, 0, "N"),
            contact.structured_name
        ));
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
    fn a_rename_keeps_the_head_of_n_and_the_parts_still_in_the_name() {
        let old = parse(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:u\r\nFN:Dr. Pat Q O;Brien Jr.\r\nN;CHARSET=UTF-8;SORT-AS=\"obrien\":O\\;Brien;Pat;Q;Dr.;Jr.\r\nEND:VCARD\r\n",
        )
        .remove(0);
        assert_eq!(old.n_head, "N;CHARSET=UTF-8;SORT-AS=\"obrien\"");
        assert_eq!(old.structured_name, "O\\;Brien;Pat;Q;Dr.;Jr.");
        // Untouched: written back as read.
        assert!(
            write(&old)
                .contains("\r\nN;CHARSET=UTF-8;SORT-AS=\"obrien\":O\\;Brien;Pat;Q;Dr.;Jr.\r\n")
        );
        // Renamed: the prefix and middle name (still in the name) stay, the suffix (gone) goes, and so does the
        // SORT-AS of the old family name.
        let mut renamed = Contact {
            name: "Dr. Pat Q Smith".into(),
            ..Default::default()
        };
        renamed.carry_over(&old);
        let back = &parse(&write(&renamed))[0];
        assert_eq!(back.n_head, "N;CHARSET=UTF-8");
        assert_eq!(back.structured_name, "Smith;Pat;Q;Dr.;");
        // Renamed to something with none of those words: only family and given are left.
        let mut other = Contact {
            name: "Sam Lee".into(),
            ..Default::default()
        };
        other.carry_over(&old);
        assert_eq!(other.structured_name, "Lee;Sam;;;");
        // The same family name still sorts the same.
        let mut given = Contact {
            name: "Dr. Patricia O;Brien Jr.".into(),
            ..Default::default()
        };
        given.carry_over(&old);
        assert_eq!(given.n_head, "N;CHARSET=UTF-8;SORT-AS=\"obrien\"");
        assert_eq!(given.structured_name, "O\\;Brien;Patricia;;Dr.;Jr.");
    }

    #[test]
    fn a_rename_never_puts_a_word_in_two_parts_of_n() {
        // The old middle name, prefix or suffix is in the new name, but not in its place.
        assert_eq!(derive_n("Q Sam Lee", "Lee;Sam;Q;;"), "Lee;Q Sam;;;");
        assert_eq!(derive_n("Sam Dr. Lee", "Lee;Sam;;Dr.;"), "Lee;Sam Dr.;;;");
        assert_eq!(derive_n("Jr. Sam Lee", "Lee;Sam;;;Jr."), "Lee;Jr. Sam;;;");
        // A middle name that is all that's left before the family name is the given name.
        assert_eq!(derive_n("Q Lee", "Lee;Sam;Q;;"), "Lee;Q;;;");
        // In its place, each stays.
        assert_eq!(
            derive_n("Dr. Sam Q Lee Jr.", "Ray;Sam;Q;Dr.;Jr."),
            "Lee;Sam;Q;Dr.;Jr."
        );
    }

    #[test]
    fn a_rename_drops_the_encoding_of_the_old_n() {
        for (head, value, after) in [
            (
                "N;ENCODING=QUOTED-PRINTABLE;CHARSET=UTF-8",
                "M=C3=BCller",
                "N;CHARSET=UTF-8",
            ),
            (
                "N;charset=iso-8859-1;encoding=quoted-printable",
                "M=FCller",
                "N",
            ),
            (
                "N;QUOTED-PRINTABLE;LANGUAGE=de",
                "M=C3=BCller",
                "N;LANGUAGE=de",
            ),
        ] {
            let old = parse(&format!(
                "BEGIN:VCARD\r\nVERSION:2.1\r\nFN:Jo Muller\r\n{head}:{value};Jo;;;\r\nEND:VCARD\r\n"
            ))
            .remove(0);
            // Untouched: the value was decoded when read, so its head no longer says it is encoded.
            assert!(write(&old).contains(&format!("\r\n{after}:Müller;Jo;;;\r\n")));
            let mut renamed = Contact {
                name: "Jo A=42 Käse".into(),
                ..Default::default()
            };
            renamed.carry_over(&old);
            assert!(write(&renamed).contains(&format!("\r\n{after}:Käse;Jo A=42;;;\r\n")));
        }
        // A `;` inside a quoted parameter doesn't split it.
        assert_eq!(
            renamed_head("item1.N;X-A=\"b;ENCODING=c\";SORT-AS=\"d;e\"", false),
            "item1.N;X-A=\"b;ENCODING=c\""
        );
    }

    #[test]
    fn a_quoted_colon_in_a_parameter_does_not_split_the_line() {
        let card = parse("BEGIN:VCARD\r\nFN:A\r\nTEL;X-LABEL=\"a:b\":123\r\nEND:VCARD\r\n");
        assert_eq!(card[0].phones, vec!["123"]);
        assert_eq!(card[0].phone_heads, vec!["TEL;X-LABEL=\"a:b\""]);
    }

    #[test]
    fn removing_an_address_drops_its_orphaned_apple_label() {
        let old = parse(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nitem1.EMAIL:a@x.org\r\nitem1.X-ABLabel:Club\r\nitem2.EMAIL:b@x.org\r\nitem2.X-ABLabel:Gym\r\nitem3.URL:https://x.org\r\nitem3.X-ABLabel:Site\r\nEND:VCARD\r\n",
        )
        .remove(0);
        let mut edited = Contact {
            name: "A".into(),
            emails: vec!["b@x.org".into()],
            ..Default::default()
        };
        edited.carry_over(&old);
        assert_eq!(
            edited.extra,
            vec![
                "item2.X-ABLabel:Gym",
                "item3.URL:https://x.org",
                "item3.X-ABLabel:Site"
            ]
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

    /// A card as phones exported them: vCard 2.1, UTF-8 as quoted-printable, long values cut with a soft break `=`.
    /// The breaks here fall inside a character's bytes, before a space, and at a bare `\n`.
    const OLD: &str = "BEGIN:VCARD\r\nVERSION:2.1\r\n\
        N;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Mu=C3=\r\n=B1oz;Jos=C3=A9;;;\r\n\
        FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Jos=C3=A9 Mu=C3=B1oz =F0=9F=\r\n=8E=89\r\n\
        TEL;CELL;ENCODING=QUOTED-PRINTABLE:+63=20917=\r\n 000\r\n\
        EMAIL;HOME;QUOTED-PRINTABLE:jose=40example.com\r\n\
        ORG;ENCODING=quoted-printable;charset=utf-8:Pe=C3=B1a=3B Sons;=C3=91;Lab\\;2\r\n\
        NOTE;ENCODING=QUOTED-PRINTABLE;CHARSET=UTF-8:one, two=0D=0A=\nthree \\n=3D=\r\n\r\n\
        ADR;HOME;ENCODING=QUOTED-PRINTABLE;CHARSET=UTF-8:;;Calle 1, B=C3=A2t 2;Para=C3=\r\n=B1aque;;;\r\n\
        URL;ENCODING=QUOTED-PRINTABLE:https://x.test/?a=3D1,2;b\r\n\
        END:VCARD\r\n";

    #[test]
    fn reads_quoted_printable_from_a_2_1_card() {
        let card = &parse(OLD)[0];
        assert_eq!(card.name, "José Muñoz 🎉");
        assert_eq!(card.structured_name, "Muñoz;José;;;");
        assert_eq!(card.n_head, "N;CHARSET=UTF-8");
        assert_eq!(card.phones, ["+63 917 000"]);
        assert_eq!(card.phone_heads, ["TEL;CELL"]);
        assert_eq!(card.emails, ["jose@example.com"]);
        assert_eq!(card.email_heads, ["EMAIL;HOME"]);
        assert_eq!(card.organisation, "Peña; Sons, Ñ, Lab;2");
        assert_eq!(card.note, "one, two\nthree \\n=");
        assert_eq!(
            card.extra,
            [
                "ADR;HOME;CHARSET=UTF-8:;;Calle 1\\, Bât 2;Parañaque;;;",
                "URL:https://x.test/?a=1,2;b"
            ]
        );
    }

    #[test]
    fn a_quoted_printable_card_is_written_back_as_plain_3_0() {
        let card = parse(OLD).remove(0);
        let text = write(&card);
        assert!(text.contains("\r\nVERSION:3.0\r\n"), "{text}");
        assert!(!text.to_ascii_uppercase().contains("QUOTED"), "{text}");
        assert_eq!(parse(&text), [card]);
    }

    #[test]
    fn the_charset_of_quoted_printable_is_honoured() {
        for (charset, encoded, name) in [
            (";CHARSET=ISO-8859-1", "Jos=E9 =D1", "José Ñ"),
            (";charset=\"windows-1252\"", "=93Jo=94 =80", "“Jo” €"),
            // None is given: UTF-8.
            ("", "Jos=C3=A9", "José"),
        ] {
            let cards = parse(&format!(
                "BEGIN:VCARD\r\nVERSION:2.1\r\nFN;ENCODING=QUOTED-PRINTABLE{charset}:{encoded}\r\nEND:VCARD\r\n"
            ));
            assert_eq!(cards[0].name, name, "{charset}");
        }
    }

    #[test]
    fn a_trailing_equals_joins_lines_only_in_quoted_printable() {
        let card = &parse("BEGIN:VCARD\r\nNOTE:a=\r\nFN:B\r\nEND:VCARD\r\n")[0];
        assert_eq!((card.note.as_str(), card.name.as_str()), ("a=", "B"));
        // A soft break with nothing to go on to does not swallow the card's end, nor the next card.
        let two = parse(
            "BEGIN:VCARD\r\nFN;QUOTED-PRINTABLE:A=\r\nEND:VCARD\r\nBEGIN:VCARD\r\nFN;QUOTED-PRINTABLE:B==\r\n\r\nEND:VCARD\r\n",
        );
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].name, "A");
    }

    #[test]
    fn a_decoded_line_break_cannot_start_a_new_line_of_the_card() {
        let card = parse(
            "BEGIN:VCARD\r\nVERSION:2.1\r\nUID;QUOTED-PRINTABLE:u=0D=0AEND:VCARD\r\nFN;QUOTED-PRINTABLE:a=0D=0ATEL:1\r\n\
             URL;QUOTED-PRINTABLE:x=0AEND:VCARD\r\nEND:VCARD\r\n",
        )
        .remove(0);
        let back = parse(&write(&card));
        assert_eq!(back.len(), 1);
        let back = &back[0];
        assert_eq!(
            (&back.uid, &back.name, &back.extra),
            (&card.uid, &card.name, &card.extra)
        );
        assert_eq!(back.name, "a\nTEL:1");
        assert!(back.phones.is_empty());
    }

    #[test]
    fn broken_quoted_printable_never_panics() {
        let pieces = [
            "=",
            "=",
            "=C3",
            "=B1",
            "=F0",
            "=G1",
            "=4",
            "é",
            "🎉",
            ";",
            ":",
            "\\",
            "\"",
            " ",
            "\t",
            "\r\n",
            "\r\n",
            "\n",
            "\r",
            "a",
            "BEGIN:VCARD",
            "END:VCARD",
            "N",
            "FN",
            "TEL",
            "ADR",
            "URL",
            "item1.",
            ";ENCODING=QUOTED-PRINTABLE",
            ";QUOTED-PRINTABLE",
            ";CHARSET=",
            "UTF-8",
            "ISO-8859-1",
            "x-none",
        ];
        // A fixed sequence of pseudo-random numbers (xorshift), so a failure is the same every run.
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        for _ in 0..3000 {
            let mut text = String::from("BEGIN:VCARD\r\nFN;ENCODING=QUOTED-PRINTABLE:");
            for _ in 0..next(60) {
                text.push_str(pieces[next(pieces.len())]);
            }
            text.push_str("\r\nEND:VCARD\r\n");
            for card in parse(&text) {
                parse(&write(&card));
            }
        }
    }

    #[test]
    fn several_cards_in_one_file() {
        assert_eq!(parse(&format!("{CARD}{CARD}")).len(), 2);
    }
}
