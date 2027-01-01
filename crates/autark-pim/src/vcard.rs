//! vCard (RFC 6350, and the 3.0 that Google and Apple still send): a contact's name, addresses, numbers and
//! organisation, with the properties this code doesn't read kept for writing back. What an old 2.1 card holds as
//! quoted-printable is decoded as it is read, so it is written back as plain 3.0.

use crate::mime;
use std::collections::BTreeSet;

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
    /// Lines not read here (photos, further addresses, vendor properties), as written. The first `ADR` and `BDAY`,
    /// which are also read into `address` and `birthday`, stay here too.
    pub extra: Vec<String>,
    /// The first `ADR`. Writing: `None` leaves the card's line as it is, an empty address removes it, and one that
    /// differs from the line takes its place.
    pub address: Option<Address>,
    /// The first `BDAY` that is a date; written as `address` is.
    pub birthday: Option<Birthday>,
    /// `4.0` for a card that said so; anything else is written as 3.0.
    pub version: String,
    /// The `UID`, `FN`, `ORG`, `NOTE`, `EMAIL` and `TEL` lines as read: one is written back as it was for as long as
    /// it says what its field says.
    pub as_read: Vec<String>,
}

/// The seven parts of an `ADR`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Address {
    pub po_box: String,
    pub extended: String,
    pub street: String,
    pub city: String,
    pub region: String,
    pub postcode: String,
    pub country: String,
}

impl Address {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The parts that are filled in, on one line: "12 Quay Street, Iligan".
    pub fn line(&self) -> String {
        let parts = self.parts().into_iter().filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join(", ").replace('\n', ", ")
    }

    fn parts(&self) -> [&str; 7] {
        [
            &self.po_box,
            &self.extended,
            &self.street,
            &self.city,
            &self.region,
            &self.postcode,
            &self.country,
        ]
        .map(String::as_str)
    }

    /// The address an `ADR` value holds.
    fn read(value: &str) -> Self {
        let mut parts = split_unescaped(value, ';').into_iter().map(unescape);
        let mut next = || parts.next().unwrap_or_default();
        Self {
            po_box: next(),
            extended: next(),
            street: next(),
            city: next(),
            region: next(),
            postcode: next(),
            country: next(),
        }
    }

    fn value(&self) -> String {
        self.parts().map(escape).join(";")
    }
}

/// A day of the year, with the year when the card knows it. The default, no day at all, takes a card's birthday out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Birthday {
    pub year: Option<i32>,
    pub month: u32,
    pub day: u32,
}

impl Birthday {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The day a `BDAY` line says, in the forms servers send; `None` for one that is text or no date at all.
    fn read(head: &str, value: &str) -> Option<Self> {
        if param(head, "VALUE").is_some_and(|kind| kind.eq_ignore_ascii_case("text")) {
            return None;
        }
        let date = value.split('T').next()?.trim();
        if !date.is_ascii() {
            return None;
        }
        let (year, rest) = match date.strip_prefix("--") {
            Some(rest) => (None, rest),
            None => {
                let (year, rest) = date.split_at_checked(4)?;
                let rest = match rest.strip_prefix('-') {
                    // With one dash there are two: `1988-05-14`.
                    Some(rest) if rest.len() == 5 => rest,
                    Some(_) => return None,
                    None if rest.len() == 4 => rest,
                    None => return None,
                };
                (Some(number::<u32>(year)?), rest)
            }
        };
        let (month, day) = match rest.len() {
            4 => rest.split_at(2),
            5 => rest.split_once('-')?,
            _ => return None,
        };
        let (month, day) = (number(month)?, number(day)?);
        let leap = year.is_none_or(|year| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0));
        let days = match month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => return None,
        };
        // Apple writes a birthday with no year as one in a year it names.
        let omitted = param(head, "X-APPLE-OMIT-YEAR").and_then(number::<u32>);
        let year = year.filter(|&year| omitted != Some(year));
        (1..=days).contains(&day).then_some(Self {
            year: year.map(|year| year as i32),
            month,
            day,
        })
    }
}

/// `digits` as a number, when they are nothing but digits.
fn number<T: std::str::FromStr>(digits: &str) -> Option<T> {
    let plain = digits.bytes().all(|byte| byte.is_ascii_digit());
    plain.then(|| digits.parse().ok())?
}

/// The value of the parameter `name` in a property head.
fn param<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    params(head)
        .skip(1)
        .filter_map(|param| param.split_once('='))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim_matches('"'))
}

/// The largest inline photograph that is read, and the widest or tallest it may say it is.
pub const PHOTO_BYTES: usize = 2 << 20;
pub const PHOTO_SIDE: u32 = 4096;

/// The lines of `text` with the folded ones joined: a line starting with a space or tab goes on the one before it, and
/// so does the line after a quoted-printable soft break (a `=` at the end), whatever it starts with.
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut soft_break = false;
    // Of the last line: whether it has a `:` yet, and, once it has and ends in `=`, whether it is quoted-printable. Both
    // are kept as the line grows, so that a folded line doesn't have it all looked through again.
    let mut colon = false;
    let mut quoted_printable = None;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut added = "";
        // A soft break with nothing to go on to must not take the card's end with it.
        if soft_break
            && !line.eq_ignore_ascii_case("END:VCARD")
            && let Some(last) = lines.last_mut()
        {
            added = line;
            last.push_str(added);
        } else if let Some(rest) = line.strip_prefix([' ', '\t'])
            && let Some(last) = lines.last_mut()
        {
            added = rest;
            last.push_str(added);
        } else if !line.is_empty() {
            added = line;
            lines.push(added.to_owned());
            (colon, quoted_printable) = (false, None);
        }
        colon |= added.contains(':');
        soft_break = false;
        if let Some(last) = lines.last_mut()
            && colon
            && last.ends_with('=')
            && *quoted_printable.get_or_insert_with(|| {
                split_line(last).is_some_and(|(head, _)| is_quoted_printable(head))
            })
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

/// A quoted-printable property line as the 3.0 line that says the same: the value in UTF-8 and escaped, the head
/// without the encoding. `None` when it cannot be decoded for sure (see [`decode`]), and the line is to be left as it is.
fn decoded_line(head: &str, value: &str) -> Option<String> {
    let charset = params(head)
        .filter_map(|param| param.split_once('='))
        .find(|(key, _)| key.eq_ignore_ascii_case("CHARSET"))
        .map_or("utf-8", |(_, charset)| charset.trim_matches('"'));
    let name = property_name(head);
    // An ID or an address is taken whole, and can't hold a line break; text is escaped part by part, so that the `;`s
    // between the parts of `N`, `ORG` and `ADR` stay what they are.
    let value = if name == "UID" || name == "URL" {
        decode(value, charset)?.replace('\n', "")
    } else {
        let parts: Option<Vec<String>> = split_unescaped(value, ';')
            .into_iter()
            .map(|part| Some(escape(&decode(&part.replace("\\;", ";"), charset)?)))
            .collect();
        parts?.join(";")
    };
    Some(format!("{}:{value}", renamed_head(head, true)))
}

/// The text of the quoted-printable `encoded`, with `\n` line ends. `None` for a charset this doesn't know, or bytes
/// that aren't of that charset: reading those as something else would lose them.
fn decode(encoded: &str, charset: &str) -> Option<String> {
    // The mail reader knows quoted-printable and the charsets. As an attached file the value comes back as bytes, which
    // can be checked before they are read as text.
    let file = format!(
        "Content-Type: application/octet-stream\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{encoded}"
    );
    let bytes = mime::parse(file.as_bytes()).attachments.pop()?.data;
    let valid = match charset.to_ascii_lowercase().as_str() {
        "utf-8" | "utf8" => std::str::from_utf8(&bytes).is_ok(),
        "us-ascii" => bytes.is_ascii(),
        "iso-8859-1" | "latin1" => true,
        "windows-1252" | "cp1252" => !bytes
            .iter()
            .any(|byte| matches!(byte, 0x81 | 0x8d | 0x8f | 0x90 | 0x9d)),
        _ => false,
    };
    if !valid {
        return None;
    }
    let mut body = format!("Content-Type: text/plain; charset={charset}\r\n\r\n").into_bytes();
    body.extend(bytes);
    let text = mime::parse(&body).text;
    Some(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// A property head's name in upper case, without its group: `EMAIL` for `item1.email;TYPE=HOME`.
fn property_name(head: &str) -> String {
    let name = params(head).next().unwrap_or_default();
    let name = name.rsplit('.').next().unwrap_or_default();
    name.to_ascii_uppercase()
}

/// What [`parse`] puts in the field of a `UID`, `FN`, `ORG` or `NOTE` with this value. These are written from the field
/// alone, so one that couldn't be decoded is also kept whole in `extra`.
fn field_value(name: &str, value: &str) -> String {
    match name {
        "UID" => value.to_owned(),
        "ORG" => split_unescaped(value, ';')
            .into_iter()
            .map(unescape)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        _ => unescape(value),
    }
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
            // The value is new: not encoded the way the old one was.
            *slot = old_heads.get(at).map(|head| renamed_head(head, true));
        }
    }
    heads.into_iter().map(Option::unwrap_or_default).collect()
}

/// The heads after an edit. An editor that offers labels gives one head for each value: they stand, without the old
/// value's encoding where the value is a new one. From one that gives none they are carried over.
fn edited_heads(
    given: Vec<String>,
    values: &[String],
    old: &[String],
    old_heads: &[String],
) -> Vec<String> {
    if given.len() != values.len() {
        return carried_heads(values, old, old_heads);
    }
    let written = |(head, value): (String, &String)| {
        if old.contains(value) || head.is_empty() {
            head
        } else {
            renamed_head(&head, true)
        }
    };
    given.into_iter().zip(values).map(written).collect()
}

impl Contact {
    /// The photograph the card holds: a PNG or JPEG of at most [`PHOTO_BYTES`] and [`PHOTO_SIDE`] a side. A link to
    /// one is never followed.
    pub fn photo(&self) -> Option<Vec<u8>> {
        self.lines(&["PHOTO"])
            .find_map(|(head, value)| picture(head, value))
    }

    /// The head and value of each kept line of a property in `names`.
    fn lines<'a>(&'a self, names: &'a [&str]) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.extra
            .iter()
            .filter_map(|line| split_line(line))
            .filter(|(head, _)| names.contains(&property_name(head).as_str()))
    }

    /// The words of the card's `CATEGORIES`, the groups it is in.
    pub fn categories(&self) -> Vec<String> {
        let mut words: Vec<String> = Vec::new();
        for (_, value) in self.lines(&["CATEGORIES"]) {
            for word in split_unescaped(value, ',').into_iter().map(category) {
                if !word.is_empty() && !words.contains(&word) {
                    words.push(word);
                }
            }
        }
        words
    }

    pub fn add_category(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() || self.categories().iter().any(|word| word == name) {
            return;
        }
        let line = self.extra.iter_mut().find(|line| {
            split_line(line).is_some_and(|(head, _)| property_name(head) == "CATEGORIES")
        });
        match line {
            Some(line) => {
                if split_line(line).is_some_and(|(_, value)| !value.is_empty()) {
                    line.push(',');
                }
                line.push_str(&escape(name));
            }
            None => self.extra.push(format!("CATEGORIES:{}", escape(name))),
        }
    }

    /// Takes the word `name` out of the card's categories. Whether it was there.
    pub fn remove_category(&mut self, name: &str) -> bool {
        let name = name.trim();
        let mut removed = false;
        self.extra.retain_mut(|line| {
            let Some((head, value)) =
                split_line(line).filter(|(head, _)| property_name(head) == "CATEGORIES")
            else {
                return true;
            };
            let words = split_unescaped(value, ',');
            let kept: Vec<&str> = (words.iter().copied())
                .filter(|word| category(word) != name)
                .collect();
            if kept.len() == words.len() {
                return true;
            }
            removed = true;
            if kept.iter().all(|word| word.trim().is_empty()) {
                return false;
            }
            let rest = format!("{head}:{}", kept.join(","));
            *line = rest;
            true
        });
        removed
    }

    /// Whether the card is a group of other cards rather than a person.
    pub fn is_group(&self) -> bool {
        self.lines(&["KIND", "X-ADDRESSBOOKSERVER-KIND"])
            .any(|(_, value)| value.trim().eq_ignore_ascii_case("group"))
    }

    /// The IDs of the cards a group card lists.
    pub fn members(&self) -> Vec<String> {
        self.lines(&MEMBER)
            .map(|(_, value)| member_id(value).to_owned())
            .collect()
    }

    /// Whether a group card lists the card `uid`.
    pub fn has_member(&self, uid: &str) -> bool {
        self.lines(&MEMBER)
            .any(|(_, value)| member_id(value).eq_ignore_ascii_case(member_id(uid)))
    }

    pub fn add_member(&mut self, uid: &str) {
        if self.has_member(uid) {
            return;
        }
        let apples = self.lines(&["X-ADDRESSBOOKSERVER-KIND"]).next().is_some();
        let property = MEMBER[usize::from(apples)];
        self.extra
            .push(format!("{property}:urn:uuid:{}", member_id(uid)));
    }

    /// Takes the card `uid` off a group card. Whether it was on it.
    pub fn remove_member(&mut self, uid: &str) -> bool {
        let before = self.extra.len();
        self.extra.retain(|line| {
            !split_line(line).is_some_and(|(head, value)| {
                MEMBER.contains(&property_name(head).as_str())
                    && member_id(value).eq_ignore_ascii_case(member_id(uid))
            })
        });
        self.extra.len() != before
    }

    /// A new group card, of the form `like` has, or Apple's.
    pub fn group(uid: &str, name: &str, like: Option<&Contact>) -> Contact {
        let plain = like.is_some_and(|like| like.lines(&["KIND"]).next().is_some());
        let mut group = Contact {
            uid: uid.to_owned(),
            version: if plain { "4.0" } else { "" }.to_owned(),
            extra: vec![
                if plain {
                    "KIND:group"
                } else {
                    "X-ADDRESSBOOKSERVER-KIND:group"
                }
                .to_owned(),
            ],
            ..Default::default()
        };
        group.name_group(name);
        group
    }

    /// Gives a group card its name, which is not a person's to be split into family and given names.
    pub fn name_group(&mut self, name: &str) {
        self.name = name.to_owned();
        // 4.0 does not ask for an `N`, so a card without one gains none.
        if self.version != "4.0" || !self.structured_name.is_empty() || !self.n_head.is_empty() {
            self.structured_name = format!("{};;;;", escape(name));
            self.n_head = renamed_head(&self.n_head, false);
        }
    }

    /// Makes `self`, a contact as the editor built it, an edit of `old` rather than a new contact: it keeps the
    /// ID, the lines this code doesn't read, each number's and address's label, and the structured name, unless
    /// the display name changed (then `write` derives a new one, so a server never prefers the old).
    pub fn carry_over(&mut self, old: &Contact) {
        self.uid = old.uid.clone();
        self.extra = old.extra.clone();
        self.version = old.version.clone();
        self.as_read = old.as_read.clone();
        // The editor trims what it shows: a value that only lost its spaces was not edited.
        as_it_was(&mut self.name, &old.name);
        as_it_was(&mut self.organisation, &old.organisation);
        as_it_was(&mut self.note, &old.note);
        let lists = [
            (&mut self.emails, &old.emails),
            (&mut self.phones, &old.phones),
        ];
        for (values, old) in lists {
            for value in values {
                if let Some(old) = old.iter().find(|old| old.trim() == value) {
                    value.clone_from(old);
                }
            }
        }
        // The address is edited as one line: one that still reads the same keeps its parts.
        self.address = match (self.address.take(), &old.address) {
            (Some(new), Some(old)) if new.line().trim() == old.line().trim() => Some(old.clone()),
            (Some(new), _) => Some(new),
            (None, old) => old.clone(),
        };
        self.birthday = self.birthday.or(old.birthday);
        if self.name == old.name {
            self.structured_name = old.structured_name.clone();
            self.n_head = old.n_head.clone();
        } else {
            self.structured_name = derive_n(&self.name, &old.structured_name);
            let family = |n: &str| unescape(split_unescaped(n, ';')[0]);
            let same_family = family(&self.structured_name) == family(&old.structured_name);
            self.n_head = renamed_head(&old.n_head, same_family);
        }
        let given = std::mem::take(&mut self.email_heads);
        self.email_heads = edited_heads(given, &self.emails, &old.emails, &old.email_heads);
        let given = std::mem::take(&mut self.phone_heads);
        self.phone_heads = edited_heads(given, &self.phones, &old.phones, &old.phone_heads);
        self.drop_orphaned_labels();
    }

    /// Removes `itemN.X-ABLabel` lines whose `itemN` group no address, number or other kept line uses any more
    /// (Apple ties a custom label to its property by the group).
    fn drop_orphaned_labels(&mut self) {
        let is_label = |line: &str| property_name(head_of(line)) == "X-ABLABEL";
        let mut used: Vec<String> = (self.email_heads.iter())
            .chain(&self.phone_heads)
            .chain([&self.n_head])
            .filter_map(|head| group_of(head))
            .collect();
        // Not those of the addresses and numbers as read, which may be gone.
        let singles = (self.as_read.iter())
            .map(|line| head_of(line))
            .filter(|head| !matches!(property_name(head).as_str(), "EMAIL" | "TEL"));
        let kept = (self.extra.iter())
            .filter(|line| !is_label(line))
            .map(|line| head_of(line));
        used.extend(singles.chain(kept).filter_map(group_of));
        self.extra.retain(|line| {
            !is_label(line) || group_of(head_of(line)).is_none_or(|group| used.contains(&group))
        });
    }
}

/// Puts `old` back into `value` where `value` is only `old` trimmed.
fn as_it_was(value: &mut String, old: &str) {
    if value == old.trim() {
        old.clone_into(value);
    }
}

/// A property line's head; the whole of a line that has no value.
fn head_of(line: &str) -> &str {
    split_line(line).map_or(line, |(head, _)| head)
}

/// The group of a property head, `item1` of `item1.EMAIL`, in lower case.
fn group_of(head: &str) -> Option<String> {
    let name = params(head).next()?;
    name.split_once('.')
        .map(|(group, _)| group.to_ascii_lowercase())
}

/// The properties a group card lists its members in: the standard one, and Apple's.
const MEMBER: [&str; 2] = ["MEMBER", "X-ADDRESSBOOKSERVER-MEMBER"];

/// The card a member's value names: `urn:uuid:ab` is `ab`.
fn member_id(value: &str) -> &str {
    let value = value.trim();
    match value.get(..9) {
        Some(prefix) if prefix.eq_ignore_ascii_case("urn:uuid:") => &value[9..],
        _ => value,
    }
}

/// A word of `CATEGORIES` as it is shown.
fn category(word: &str) -> String {
    unescape(word).trim().to_owned()
}

/// The picture a `PHOTO` line holds in itself; `None` for a link, and for anything over the limits.
fn picture(head: &str, value: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    // Room for the padding and for the spaces an old card folds with.
    if value.len() > PHOTO_BYTES * 2 {
        return None;
    }
    let data = match value.get(..5) {
        Some(prefix) if prefix.eq_ignore_ascii_case("data:") => {
            let (kind, data) = value.split_once(',')?;
            kind.to_ascii_lowercase()
                .ends_with(";base64")
                .then_some(data)?
        }
        _ => {
            let encoded = params(head).skip(1).any(|param| {
                let (key, value) = param.split_once('=').unwrap_or(("ENCODING", param));
                key.eq_ignore_ascii_case("ENCODING")
                    && (value.eq_ignore_ascii_case("b") || value.eq_ignore_ascii_case("BASE64"))
            });
            encoded.then_some(value)?
        }
    };
    let data: String = data.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(data.trim_end_matches('='))
        .ok()
        .filter(|bytes| bytes.len() <= PHOTO_BYTES)?;
    let (width, height) = size(&bytes)?;
    let fits = 1..=PHOTO_SIDE;
    (fits.contains(&width) && fits.contains(&height)).then_some(bytes)
}

/// The width and height a PNG or a JPEG says it has.
fn size(bytes: &[u8]) -> Option<(u32, u32)> {
    let word = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let half = |at: usize| Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return (bytes.get(12..16)? == b"IHDR").then_some((word(16)?, word(20)?));
    }
    if !bytes.starts_with(b"\xff\xd8") {
        return None;
    }
    // Segment by segment to the first start of frame.
    let mut at = 2;
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        match *bytes.get(at + 1)? {
            0xff => at += 1,
            0x01 | 0xd0..=0xd7 => at += 2,
            0xc4 | 0xc8 | 0xcc => at += 2 + usize::from(half(at + 2)?),
            0xc0..=0xcf => return Some((half(at + 7)?.into(), half(at + 5)?.into())),
            0xd9 | 0xda => return None,
            _ => at += 2 + usize::from(half(at + 2)?),
        }
    }
}

/// Splits `value` at the `separator`s that aren't escaped.
fn split_unescaped(value: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut escaped) = (0, false);
    for (at, c) in value.char_indices() {
        if c == '\\' && !escaped {
            escaped = true;
        } else if c == separator && !escaped {
            parts.push(&value[start..at]);
            start = at + 1;
        } else {
            escaped = false;
        }
    }
    parts.push(&value[start..]);
    parts
}

/// A head (`N`'s, say) for a value written anew, which is plain UTF-8: without the parameters that said how the old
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
    let old: Vec<&str> = split_unescaped(old, ';');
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
        // A quoted-printable line is read as its 3.0 form; one that can't be decoded, as it stands.
        let decoded = split_line(&raw)
            .filter(|(head, _)| is_quoted_printable(head))
            .map(|(head, value)| decoded_line(head, value));
        let (raw, kept) = match decoded {
            Some(Some(line)) => (line, false),
            // A `=` still at its end is a soft break with nothing after it, and would take the next line when read back.
            Some(None) => (raw.trim_end_matches('=').to_owned(), true),
            None => (raw, false),
        };
        let Some((head, value)) = split_line(&raw) else {
            // Not a property, but it is in the card.
            if let Some(contact) = current.as_mut() {
                contact.extra.push(raw);
            }
            continue;
        };
        // Grouped properties such as "item1.EMAIL" lose their group for matching.
        let name = property_name(head);
        match (name.as_str(), &mut current) {
            ("BEGIN", _) if value.eq_ignore_ascii_case("VCARD") => {
                current = Some(Contact::default())
            }
            ("END", _) if value.eq_ignore_ascii_case("VCARD") => {
                contacts.extend(current.take().map(|mut card: Contact| {
                    // Kept in one order, so that a card read again after a save compares equal.
                    card.as_read.sort();
                    card
                }));
            }
            ("VERSION", Some(contact)) => {
                if value.trim() == "4.0" {
                    contact.version = "4.0".to_owned();
                }
            }
            ("UID" | "FN" | "ORG" | "NOTE", Some(contact)) => {
                let read = field_value(&name, value);
                let seen =
                    (contact.as_read.iter()).position(|line| property_name(head_of(line)) == name);
                let field = match name.as_str() {
                    "UID" => &mut contact.uid,
                    "FN" => &mut contact.name,
                    "ORG" => &mut contact.organisation,
                    _ => &mut contact.note,
                };
                // The first that says something is the one shown; the others are kept as they are.
                if kept {
                    if field.is_empty() {
                        *field = read;
                    }
                    contact.extra.push(raw.clone());
                } else if field.is_empty() && (!read.is_empty() || seen.is_none()) {
                    *field = read;
                    if let Some(at) = seen {
                        contact.extra.push(contact.as_read.remove(at));
                    }
                    contact.as_read.push(raw.clone());
                } else {
                    contact.extra.push(raw.clone());
                }
            }
            ("N", Some(contact)) if contact.n_head.is_empty() => {
                contact.structured_name = value.to_owned();
                contact.n_head = head.to_owned();
            }
            ("EMAIL", Some(contact)) => {
                contact.emails.push(unescape(value));
                contact.email_heads.push(head.to_owned());
                contact.as_read.push(raw.clone());
            }
            ("TEL", Some(contact)) => {
                contact.phones.push(unescape(value));
                contact.phone_heads.push(head.to_owned());
                contact.as_read.push(raw.clone());
            }
            (_, Some(contact)) => {
                if name == "ADR" && contact.address.is_none() {
                    contact.address = Some(Address::read(value));
                }
                if name == "BDAY" && contact.birthday.is_none() {
                    contact.birthday = Birthday::read(head, value);
                }
                contact.extra.push(raw.clone());
            }
            _ => {}
        }
    }
    contacts
}

/// Writes `contact` as a vCard with CRLF line ends, folded at 75 bytes: 4.0 if it was read as that, else 3.0.
pub fn write(contact: &Contact) -> String {
    let mut extra = contact.extra.clone();
    if let Some(address) = &contact.address {
        set_address(&mut extra, address);
    }
    if let Some(birthday) = contact.birthday {
        set_birthday(&mut extra, birthday, contact.version == "4.0");
    }
    // A line that was left encoded stands for its field until the field is edited; after that it is dropped.
    let mut standing = Vec::new();
    extra.retain(|line| {
        let Some((head, value)) = split_line(line).filter(|(head, _)| is_quoted_printable(head))
        else {
            return true;
        };
        let name = property_name(head);
        let field = match name.as_str() {
            "UID" => &contact.uid,
            "FN" => &contact.name,
            "ORG" => &contact.organisation,
            "NOTE" => &contact.note,
            _ => return true,
        };
        let stands = field_value(&name, value) == *field;
        if stands {
            standing.push(name);
        }
        stands
    });
    let stands = |name: &str| standing.iter().any(|other| other == name);
    let version = if contact.version == "4.0" {
        "VERSION:4.0"
    } else {
        "VERSION:3.0"
    };
    let mut lines = vec!["BEGIN:VCARD".to_owned(), version.to_owned()];
    // A field is written as its line was read for as long as that says the same.
    let read = |name: &str| {
        (contact.as_read.iter())
            .filter_map(|line| Some((line, split_line(line)?)))
            .find(|(_, (head, _))| property_name(head) == name)
    };
    let single = |name: &str, field: &str, written: String| match read(name) {
        Some((line, (_, value))) if field_value(name, value) == field => line.clone(),
        Some((_, (head, _))) => format!("{}:{written}", renamed_head(head, true)),
        None => format!("{name}:{written}"),
    };
    // An empty one is written only if the card had it empty.
    let wanted = |name: &str, field: &str| {
        !stands(name)
            && (!field.is_empty()
                || read(name).is_some_and(|(_, (_, value))| field_value(name, value).is_empty()))
    };
    if wanted("UID", &contact.uid) {
        lines.push(single("UID", &contact.uid, contact.uid.clone()));
    }
    if !stands("FN") {
        lines.push(single("FN", &contact.name, escape(&contact.name)));
    }
    // `N` is required by 3.0. The one read stays while the name is the one it was read with; otherwise (a new
    // contact, or a rename: see `carry_over`) a display name split at its last space is the best guess.
    // A group's name is not a person's to be split, and 4.0 does not ask a group for an `N` at all.
    if contact.structured_name.is_empty() && contact.n_head.is_empty() {
        if !contact.is_group() {
            lines.push(format!("N:{}", derive_n(&contact.name, "")));
        } else if contact.version != "4.0" {
            lines.push(format!("N:{};;;;", escape(&contact.name)));
        }
    } else {
        let n_head = std::slice::from_ref(&contact.n_head);
        lines.push(format!(
            "{}:{}",
            head(n_head, 0, "N"),
            contact.structured_name
        ));
    }
    let mut used = vec![false; contact.as_read.len()];
    let lists = [
        ("EMAIL", &contact.emails, &contact.email_heads),
        ("TEL", &contact.phones, &contact.phone_heads),
    ];
    for (name, values, heads) in lists {
        for (at, value) in values.iter().enumerate() {
            let head = head(heads, at, name);
            let original = (0..contact.as_read.len()).find(|&at| {
                !used[at]
                    && split_line(&contact.as_read[at])
                        .is_some_and(|(other, said)| other == head && unescape(said) == *value)
            });
            lines.push(match original {
                Some(at) => {
                    used[at] = true;
                    contact.as_read[at].clone()
                }
                None => format!("{head}:{}", escape(value)),
            });
        }
    }
    if wanted("ORG", &contact.organisation) {
        let written = escape(&contact.organisation);
        lines.push(single("ORG", &contact.organisation, written));
    }
    if wanted("NOTE", &contact.note) {
        lines.push(single("NOTE", &contact.note, escape(&contact.note)));
    }
    lines.extend(extra);
    lines.push("END:VCARD".to_owned());
    let mut out = String::new();
    for line in lines {
        // A line left encoded is not folded: a fold after one of its `=`s would read back as a soft break.
        if split_line(&line).is_some_and(|(head, _)| is_quoted_printable(head)) {
            out.push_str(&line);
            out.push_str("\r\n");
            continue;
        }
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

/// Makes the first `ADR` among `lines` say `address`. One that already does is left as it is.
fn set_address(lines: &mut Vec<String>, address: &Address) {
    let found = lines.iter().enumerate().find_map(|(at, line)| {
        let (head, value) = split_line(line)?;
        (property_name(head) == "ADR").then(|| (at, head.to_owned(), Address::read(value)))
    });
    match found {
        Some((_, _, read)) if read == *address => {}
        Some((at, head, _)) => {
            // The kinds of the other addresses: a label of one of those kinds may be theirs.
            let others: Vec<BTreeSet<String>> = (lines.iter().enumerate())
                .filter(|(other, line)| *other != at && property_name(head_of(line)) == "ADR")
                .map(|(_, line)| kinds(head_of(line)))
                .collect();
            if address.is_empty() {
                remove_line(lines, at, &head);
            } else {
                let kept = renamed_head(&head, true);
                // `ADR;LABEL=` spells out the old address.
                let kept: Vec<&str> = params(&kept)
                    .filter(|param| {
                        let key = param.split_once('=').map_or(*param, |(key, _)| key);
                        !key.eq_ignore_ascii_case("LABEL")
                    })
                    .collect();
                lines[at] = format!("{}:{}", kept.join(";"), address.value());
            }
            drop_label_of(lines, &head, &others);
        }
        None if address.is_empty() => {}
        None => lines.push(format!("ADR:{}", address.value())),
    }
}

/// Takes out the 3.0 `LABEL` that spelled out the address of head `of`: the one of its group; with no groups, one of
/// its kinds when no other address (their kinds are `others`) is of those too; or any when it is the card's only one.
fn drop_label_of(lines: &mut Vec<String>, of: &str, others: &[BTreeSet<String>]) {
    let shared = others.contains(&kinds(of));
    lines.retain(|line| {
        let head = head_of(line);
        let theirs = match (group_of(head), group_of(of)) {
            (None, None) => !shared && kinds(head) == kinds(of),
            (label, address) => label == address,
        };
        property_name(head) != "LABEL" || !(others.is_empty() || theirs)
    });
}

/// What a head says its property is, `home` or `work` and the like, however it is written; not which is preferred.
fn kinds(head: &str) -> BTreeSet<String> {
    params(head)
        .skip(1)
        .filter_map(|param| match param.split_once('=') {
            Some((key, value)) => key.eq_ignore_ascii_case("TYPE").then_some(value),
            None => Some(param),
        })
        .flat_map(|value| value.trim_matches('"').split(','))
        .map(str::to_ascii_lowercase)
        .filter(|kind| kind != "pref")
        .collect()
}

/// As [`set_address`], for the first `BDAY` that is a date. 4.0 writes a date without its dashes (`19880514`,
/// `--0514`).
fn set_birthday(lines: &mut Vec<String>, birthday: Birthday, basic: bool) {
    let bdays = || {
        lines.iter().enumerate().filter_map(|(at, line)| {
            let (head, value) = split_line(line)?;
            (property_name(head) == "BDAY").then_some((at, head, Birthday::read(head, value)))
        })
    };
    // One that is only text is replaced when there is no date to replace.
    let found = bdays()
        .find(|(_, _, read)| read.is_some())
        .or_else(|| bdays().next())
        .map(|(at, head, read)| (at, head.to_owned(), read));
    if birthday.is_empty() {
        if let Some((at, head, Some(_))) = found {
            remove_line(lines, at, &head);
        }
        return;
    }
    if found
        .as_ref()
        .is_some_and(|(_, _, read)| *read == Some(birthday))
    {
        return;
    }
    let Birthday { year, month, day } = birthday;
    let old = found.as_ref().map_or("BDAY", |(_, head, _)| head.as_str());
    // A year says it isn't left out, and a date isn't text.
    let mut head: Vec<&str> = params(old)
        .filter(|param| {
            let key = param.split_once('=').map_or(*param, |(key, _)| key);
            !["X-APPLE-OMIT-YEAR", "VALUE"]
                .iter()
                .any(|dropped| key.eq_ignore_ascii_case(dropped))
        })
        .collect();
    let dash = if basic { "" } else { "-" };
    let value = match (year, param(old, "X-APPLE-OMIT-YEAR")) {
        (Some(year), _) => format!("{year:04}{dash}{month:02}{dash}{day:02}"),
        (None, Some(omitted)) => {
            head = params(old).collect();
            format!("{omitted}{dash}{month:02}{dash}{day:02}")
        }
        (None, None) => format!("--{month:02}{dash}{day:02}"),
    };
    let line = format!("{}:{value}", head.join(";"));
    match found {
        Some((at, ..)) => lines[at] = line,
        None => lines.push(line),
    }
}

/// Takes the property at `at` out of `lines`, with what only annotates it: the `X-AB` lines of its group.
fn remove_line(lines: &mut Vec<String>, at: usize, head: &str) {
    lines.remove(at);
    let Some(group) = group_of(head) else { return };
    let ours = |line: &String| group_of(head_of(line)).as_ref() == Some(&group);
    let annotation = |line: &String| property_name(head_of(line)).starts_with("X-AB");
    if lines.iter().all(|line| !ours(line) || annotation(line)) {
        lines.retain(|line| !ours(line));
    }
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

    /// Cyrillic in windows-1251, which is not decoded: every line stays as it was read, soft breaks joined.
    fn kept_lines() -> [String; 4] {
        let word = "=CF=F0=E8=E2=E5=F2".repeat(8);
        let head = "CHARSET=windows-1251;ENCODING=QUOTED-PRINTABLE";
        ["N", "FN", "ORG", "NOTE"].map(|name| format!("{name};{head}:{word}"))
    }

    #[test]
    fn quoted_printable_that_cannot_be_decoded_is_kept_as_read() {
        let [n, fname, org, note] = kept_lines();
        let (cut, rest) = note.split_at(note.len() - 20);
        let card = parse(&format!(
            "BEGIN:VCARD\r\nVERSION:2.1\r\n{n}\r\n{fname}\r\n{org}\r\n{cut}=\r\n{rest}\r\nEND:VCARD\r\n"
        ))
        .remove(0);
        // The fields show what the card holds, as before it was decoded at all.
        assert_eq!(card.name, "=CF=F0=E8=E2=E5=F2".repeat(8));
        let text = write(&card);
        // Written back as read and not folded: a fold after a `=` would read back as a soft break.
        for line in kept_lines() {
            assert!(text.contains(&format!("\r\n{line}\r\n")), "{line}\n{text}");
        }
        for name in ["FN", "ORG", "NOTE"] {
            let count = text
                .lines()
                .filter(|line| {
                    line.starts_with(&format!("{name};")) || line.starts_with(&format!("{name}:"))
                })
                .count();
            assert_eq!(count, 1, "{name}\n{text}");
        }
        assert_eq!(parse(&text), [card]);
    }

    #[test]
    fn editing_a_field_that_was_kept_encoded_replaces_its_line() {
        let [n, fname, org, note] = kept_lines();
        let old = parse(&format!(
            "BEGIN:VCARD\r\n{n}\r\n{fname}\r\n{org}\r\n{note}\r\nTEL;{}:=31\r\nEND:VCARD\r\n",
            "CHARSET=windows-1251;QUOTED-PRINTABLE"
        ))
        .remove(0);
        let mut edited = Contact {
            name: "Ivan Petrov".into(),
            organisation: old.organisation.clone(),
            phones: vec!["222".into()],
            ..Default::default()
        };
        edited.carry_over(&old);
        let text = write(&edited);
        assert!(text.contains("\r\nFN:Ivan Petrov\r\n"), "{text}");
        assert!(!text.contains(&fname), "{text}");
        // The note was cleared, the organisation was not touched.
        assert!(!text.contains("NOTE"), "{text}");
        assert!(text.contains(&format!("\r\n{org}\r\n")), "{text}");
        // A new number is plain text, whatever the old one was written as.
        assert!(text.contains("\r\nTEL:222\r\n"), "{text}");
    }

    #[test]
    fn only_bytes_that_are_the_charset_s_are_decoded() {
        for (params, value) in [
            (";CHARSET=UTF-8", "=CF=E5"),
            ("", "=CF=E5"),
            (";CHARSET=us-ascii", "=C3=A9"),
            (";CHARSET=windows-1252", "a=81"),
            (";CHARSET=x-unknown", "a"),
        ] {
            let line = format!("X-A;ENCODING=QUOTED-PRINTABLE{params}:{value}");
            let card = &parse(&format!("BEGIN:VCARD\r\n{line}\r\nEND:VCARD\r\n"))[0];
            assert_eq!(card.extra, [line]);
        }
        for (charset, value, decoded) in [
            ("utf-8", "=C3=A9", "é"),
            ("utf8", "=C3=A9", "é"),
            ("latin1", "=81", "\u{81}"),
            ("US-ASCII", "=41", "A"),
            ("cp1252", "=80", "€"),
        ] {
            let card = &parse(&format!(
                "BEGIN:VCARD\r\nX-A;ENCODING=QUOTED-PRINTABLE;CHARSET={charset}:{value}\r\nEND:VCARD\r\n"
            ))[0];
            // The head keeps a `CHARSET` only when it is the one the line is now written in.
            let head = if charset == "utf-8" {
                "X-A;CHARSET=utf-8"
            } else {
                "X-A"
            };
            assert_eq!(card.extra, [format!("{head}:{decoded}")], "{charset}");
        }
    }

    /// Each line's kind is found once, not again for every folded line that ends in `=`.
    #[test]
    fn many_folded_lines_that_end_in_equals_are_read_quickly() {
        for start in ["X", "NOTE;QUOTED-PRINTABLE:"] {
            let text = format!(
                "BEGIN:VCARD\r\n{start}\r\n{}END:VCARD\r\n",
                " =\r\n".repeat(100_000)
            );
            let started = std::time::Instant::now();
            assert_eq!(parse(&text).len(), 1);
            let took = started.elapsed();
            assert!(
                took < std::time::Duration::from_secs(5),
                "{start}: {took:?}"
            );
        }
    }

    /// A card as a phone and a server leave it, with all that must come through a save.
    const WHOLE: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//Apple Inc.//iOS 18//EN\r\nUID:u9\r\n\
        FN:Maya Castillo, PhD\r\nN:Castillo;Maya;;;PhD\r\nORG:Coastline Survey\\, Inc;Field\r\n\
        TITLE:Surveyor\r\nNOTE:First note\r\nNOTE:A second one\r\n\
        item1.EMAIL;type=INTERNET;type=pref:maya@coastline.example\r\nitem1.X-ABLabel:_$!<Other>!$_\r\n\
        TEL;type=CELL;type=VOICE:+63 900 000 0145\r\n\
        item2.ADR;type=HOME:;;12 Quay Street;Iligan;;9200;Philippines\r\nitem2.X-ABADR:ph\r\n\
        ADR;type=WORK:;;3 Dock Road;London;;;\r\nBDAY;X-APPLE-OMIT-YEAR=1604:1604-05-14\r\n\
        CATEGORIES:Field team,Friends\\, old,Family\r\nX-SOCIALPROFILE;type=x:http://example.com/maya\r\n\
        PHOTO;VALUE=uri:https://photos.example/maya.jpg\r\n\
        PHOTO;ENCODING=b;TYPE=JPEG:AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHHIIIIJJJJKKKKLLLL\r\n \
        MMMMNNNNOOOOPPPP\r\nnot a property at all\r\nREV:20260101T000000Z\r\nEND:VCARD\r\n";

    /// The card's lines, unfolded and in an order of their own.
    fn lines_of(card: &str) -> Vec<String> {
        let mut lines = unfold(card);
        lines.sort();
        lines
    }

    #[test]
    fn a_card_nothing_was_done_to_is_written_back_line_for_line() {
        let card = parse(WHOLE).remove(0);
        assert_eq!(lines_of(&write(&card)), lines_of(WHOLE));
        assert_eq!(parse(&write(&card)), [card]);
    }

    #[test]
    fn a_save_from_the_editor_that_touched_nothing_changes_no_line() {
        let old = parse(WHOLE).remove(0);
        // As the editor hands it over: what it shows, trimmed, and nothing else.
        let mut edited = Contact {
            name: old.name.trim().into(),
            organisation: old.organisation.trim().into(),
            note: old.note.trim().into(),
            emails: old.emails.clone(),
            phones: old.phones.clone(),
            ..Default::default()
        };
        edited.carry_over(&old);
        assert_eq!(lines_of(&write(&edited)), lines_of(WHOLE));
        let spaced = parse(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:s\r\nFN:Ben Lim \r\nN:Lim;Ben;;;\r\nNOTE:hi\\n\r\nEMAIL: b@x.org\r\nEND:VCARD\r\n",
        )
        .remove(0);
        let mut edited = Contact {
            name: "Ben Lim".into(),
            note: "hi".into(),
            emails: vec!["b@x.org".into()],
            ..Default::default()
        };
        edited.carry_over(&spaced);
        assert_eq!(write(&edited), write(&spaced));
    }

    #[test]
    fn changing_one_thing_changes_one_line() {
        let old = parse(WHOLE).remove(0);
        let changed = |change: &dyn Fn(&mut Contact)| {
            let mut card = old.clone();
            change(&mut card);
            let (before, after) = (lines_of(WHOLE), lines_of(&write(&card)));
            let gone: Vec<String> = (before.iter().filter(|line| !after.contains(line)))
                .cloned()
                .collect();
            let new: Vec<String> = (after.iter().filter(|line| !before.contains(line)))
                .cloned()
                .collect();
            (gone, new)
        };
        let one = |gone: &str, new: &str| (vec![gone.to_owned()], vec![new.to_owned()]);
        assert_eq!(
            changed(&|card| card.organisation = "Delta Charts".into()),
            one("ORG:Coastline Survey\\, Inc;Field", "ORG:Delta Charts")
        );
        assert_eq!(
            changed(&|card| card.address = Some(Address {
                street: "1 New Road; flat 2".into(),
                ..Default::default()
            })),
            one(
                "item2.ADR;type=HOME:;;12 Quay Street;Iligan;;9200;Philippines",
                "item2.ADR;type=HOME:;;1 New Road\\; flat 2;;;;"
            )
        );
        assert_eq!(
            changed(&|card| card.birthday = Some(Birthday {
                year: Some(1988),
                month: 5,
                day: 14
            })),
            one("BDAY;X-APPLE-OMIT-YEAR=1604:1604-05-14", "BDAY:1988-05-14")
        );
        assert_eq!(
            changed(&|card| card.birthday = None),
            (vec![], vec![]),
            "none: not the editor's business"
        );
        assert_eq!(
            changed(&|card| card.birthday = Some(Birthday::default())),
            (
                vec!["BDAY;X-APPLE-OMIT-YEAR=1604:1604-05-14".into()],
                vec![]
            )
        );
    }

    #[test]
    fn a_4_0_card_gets_its_birthday_in_the_basic_form() {
        let mut card =
            parse("BEGIN:VCARD\r\nVERSION:4.0\r\nBDAY:19700101\r\nEND:VCARD\r\n").remove(0);
        for (year, line) in [(Some(1988), "BDAY:19880302"), (None, "BDAY:--0302")] {
            let day = Birthday {
                year,
                month: 3,
                day: 2,
            };
            card.birthday = Some(day);
            let text = write(&card);
            assert!(text.contains(&format!("\r\n{line}\r\n")), "{text}");
            assert_eq!(parse(&text)[0].birthday, Some(day));
        }
    }

    #[test]
    fn a_second_address_of_the_same_kind_keeps_its_label() {
        let mut card = parse(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nADR;TYPE=HOME:;;12 Quay;;;;\r\nLABEL;TYPE=HOME:12 Quay\r\n\
             ADR;TYPE=HOME:;;3 Dock;;;;\r\nLABEL;TYPE=HOME:3 Dock\r\nEND:VCARD\r\n",
        )
        .remove(0);
        card.address = Some(Address {
            street: "1 New Road".into(),
            ..Default::default()
        });
        let text = write(&card);
        assert!(text.contains("\r\nLABEL;TYPE=HOME:3 Dock\r\n"), "{text}");
    }

    #[test]
    fn an_edited_address_drops_the_label_that_spelled_out_the_old_one() {
        let mut card = parse(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nADR;TYPE=HOME;LABEL=\"12 Quay\":;;12 Quay;;;;\r\n\
             LABEL;TYPE=pref,home:12 Quay\r\nADR;TYPE=WORK:;;3 Dock;;;;\r\nLABEL;TYPE=WORK:3 Dock\r\nEND:VCARD\r\n",
        )
        .remove(0);
        card.address = Some(Address {
            street: "1 New Road".into(),
            ..Default::default()
        });
        let text = write(&card);
        assert!(!text.contains("12 Quay"), "{text}");
        assert!(
            text.contains("\r\nADR;TYPE=HOME:;;1 New Road;;;;\r\n"),
            "{text}"
        );
        assert!(text.contains("\r\nLABEL;TYPE=WORK:3 Dock\r\n"), "{text}");
    }

    #[test]
    fn a_birthday_replaces_the_text_that_stood_for_one() {
        let mut card = parse("BEGIN:VCARD\r\nBDAY;VALUE=text:spring\r\nEND:VCARD\r\n").remove(0);
        card.birthday = Some(Birthday {
            year: None,
            month: 4,
            day: 2,
        });
        let text = write(&card);
        assert!(
            text.contains("\r\nBDAY:--04-02\r\n") && !text.contains("spring"),
            "{text}"
        );
    }

    #[test]
    fn an_address_taken_out_goes_with_its_label() {
        let old = parse(WHOLE).remove(0);
        let mut edited = Contact {
            name: old.name.clone(),
            emails: old.emails.clone(),
            phones: old.phones.clone(),
            organisation: old.organisation.clone(),
            note: old.note.clone(),
            address: Some(Address::default()),
            ..Default::default()
        };
        edited.carry_over(&old);
        let text = write(&edited);
        assert!(!text.contains("Quay Street"), "{text}");
        assert!(
            text.contains("3 Dock Road") && text.contains("item1.X-ABLabel"),
            "{text}"
        );
        assert_eq!(parse(&text)[0].address.as_ref().unwrap().city, "London");
    }

    #[test]
    fn the_address_retyped_as_it_was_keeps_its_parts() {
        let old = parse(WHOLE).remove(0);
        let line = old.address.as_ref().unwrap().line();
        assert_eq!(line, "12 Quay Street, Iligan, 9200, Philippines");
        let mut edited = Contact {
            name: old.name.clone(),
            emails: old.emails.clone(),
            phones: old.phones.clone(),
            organisation: old.organisation.clone(),
            note: old.note.clone(),
            address: Some(Address {
                street: line,
                ..Default::default()
            }),
            ..Default::default()
        };
        edited.carry_over(&old);
        assert_eq!(lines_of(&write(&edited)), lines_of(WHOLE));
    }

    #[test]
    fn a_new_contact_takes_an_address_and_a_birthday() {
        let new = Contact {
            uid: "n".into(),
            name: "Mika Reyes".into(),
            address: Some(Address {
                street: "3 Dock Road".into(),
                city: "London".into(),
                ..Default::default()
            }),
            birthday: Some(Birthday {
                year: None,
                month: 12,
                day: 28,
            }),
            ..Default::default()
        };
        let text = write(&new);
        assert!(
            text.contains("\r\nADR:;;3 Dock Road;London;;;\r\n"),
            "{text}"
        );
        assert!(text.contains("\r\nBDAY:--12-28\r\n"), "{text}");
        let back = parse(&text).remove(0);
        assert_eq!((back.address, back.birthday), (new.address, new.birthday));
    }

    #[test]
    fn birthdays_are_read_in_the_forms_servers_send() {
        let day = |year| {
            Some(Birthday {
                year,
                month: 5,
                day: 14,
            })
        };
        for (line, born) in [
            ("BDAY:19880514", day(Some(1988))),
            ("BDAY;VALUE=date:1988-05-14", day(Some(1988))),
            ("BDAY:1988-05-14T00:00:00Z", day(Some(1988))),
            ("BDAY:--0514", day(None)),
            ("BDAY:--05-14", day(None)),
            ("BDAY;X-APPLE-OMIT-YEAR=1604:1604-05-14", day(None)),
            ("BDAY;VALUE=text:circa 1800", None),
            ("BDAY:1988-13-40", None),
            ("BDAY:ééééé", None),
            ("BDAY:", None),
        ] {
            let card = parse(&format!("BEGIN:VCARD\r\n{line}\r\nEND:VCARD\r\n")).remove(0);
            assert_eq!(card.birthday, born, "{line}");
            assert_eq!(card.extra, [line]);
        }
    }

    #[test]
    fn a_4_0_card_stays_4_0() {
        let group = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:g\r\nFN:Low Tide\r\nN:Low Tide;;;;\r\nKIND:group\r\nMEMBER:urn:uuid:a\r\nEND:VCARD\r\n";
        let card = parse(group).remove(0);
        assert_eq!(lines_of(&write(&card)), lines_of(group));
    }

    /// A card with `value` as its photograph's line.
    fn pictured(line: &str) -> Option<Vec<u8>> {
        parse(&format!("BEGIN:VCARD\r\n{line}\r\nEND:VCARD\r\n"))[0].photo()
    }

    /// The start of a PNG that says it is `width` by `height`.
    fn png(width: u32, height: u32, padding: usize) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(width.to_be_bytes());
        png.extend(height.to_be_bytes());
        png.resize(png.len() + padding, 0);
        png
    }

    #[test]
    fn only_a_picture_that_is_in_the_card_and_of_a_sane_size_is_a_photograph() {
        use base64::Engine;
        let code = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let small = png(96, 96, 8);
        // APP0, then a baseline frame of 64 by 48.
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xc0\0\x0b\x08\0\x30\0\x40\x01\x01\x11\0".to_vec();
        for (line, picture) in [
            (
                format!("PHOTO;ENCODING=b;TYPE=PNG:{}", code(&small)),
                Some(small.clone()),
            ),
            (
                format!("PHOTO;ENCODING=BASE64;JPEG:{}", code(&jpeg)),
                Some(jpeg.clone()),
            ),
            (
                format!("PHOTO:data:image/png;base64,{}", code(&small)),
                Some(small.clone()),
            ),
            (
                "PHOTO;VALUE=uri:https://photos.example/a.png".to_owned(),
                None,
            ),
            ("PHOTO:http://photos.example/a.png".to_owned(), None),
            (
                format!("PHOTO;ENCODING=b:{}", code(&png(60_000, 60_000, 0))),
                None,
            ),
            (format!("PHOTO;ENCODING=b:{}", code(&png(0, 5, 0))), None),
            (
                format!("PHOTO;ENCODING=b:{}", code(&png(9, 9, PHOTO_BYTES))),
                None,
            ),
            (format!("PHOTO;ENCODING=b:{}", code(b"GIF89a....")), None),
            (format!("PHOTO;ENCODING=b:{}", code(&jpeg[..10])), None),
            ("PHOTO;ENCODING=b:!!!".to_owned(), None),
        ] {
            assert_eq!(pictured(&line), picture, "{}", &line[..line.len().min(60)]);
        }
    }

    #[test]
    fn a_category_is_added_and_taken_out_by_itself() {
        let mut card = parse(WHOLE).remove(0);
        assert_eq!(card.categories(), ["Field team", "Friends, old", "Family"]);
        assert!(!card.remove_category("Friends"));
        assert!(card.remove_category("Field team"));
        assert!(write(&card).contains("\r\nCATEGORIES:Friends\\, old,Family\r\n"));
        card.add_category("Low; Tide");
        card.add_category("Family");
        assert_eq!(card.categories(), ["Friends, old", "Family", "Low; Tide"]);
        assert!(card.remove_category("Friends, old"));
        assert!(card.remove_category("Family"));
        assert!(card.remove_category("Low; Tide"));
        assert!(!write(&card).contains("CATEGORIES"));
        card.add_category("Family");
        assert!(write(&card).contains("\r\nCATEGORIES:Family\r\n"));
    }

    #[test]
    fn a_group_card_without_n_is_given_one_only_where_it_must_have_one() {
        let four = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:h\r\nKIND:group\r\nFN:Deck Crew\r\nMEMBER:urn:uuid:a\r\nEND:VCARD\r\n";
        let mut card = parse(four).remove(0);
        card.add_member("b");
        assert!(!write(&card).contains("\nN:"), "{}", write(&card));
        card.name_group("Bridge");
        let text = write(&card);
        assert!(
            text.contains("\r\nFN:Bridge\r\n") && !text.contains("\nN:"),
            "{text}"
        );

        // 3.0 asks for one: the name whole, not split into family and given names.
        let apple = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:g\r\nFN:Deck; Crew\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nEND:VCARD\r\n";
        let text = write(&parse(apple)[0]);
        assert!(text.contains("\r\nN:Deck\\; Crew;;;;\r\n"), "{text}");
    }

    #[test]
    fn group_cards_of_both_kinds_are_told_from_people() {
        let apple = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:g\r\nFN:Field team\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:a\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:B-1\r\nEND:VCARD\r\n";
        let four = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:h\r\nFN:Low Tide\r\nKIND:GROUP\r\nMEMBER:urn:uuid:a\r\nEND:VCARD\r\n";
        let mut old = parse(apple).remove(0);
        assert!(old.is_group() && parse(four)[0].is_group() && !parse(WHOLE)[0].is_group());
        assert_eq!(old.members(), ["a", "B-1"]);
        old.add_member("c");
        old.add_member("a");
        assert!(old.remove_member("b-1"));
        assert!(!old.remove_member("b-1"));
        assert_eq!(old.members(), ["a", "c"]);
        assert!(write(&old).contains("\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:c\r\n"));

        let new = Contact::group("n", "Climbing", None);
        let text = write(&new);
        assert!(
            new.is_group() && text.contains("\r\nX-ADDRESSBOOKSERVER-KIND:group\r\n"),
            "{text}"
        );
        assert!(
            text.contains("\r\nN:Climbing;;;;\r\n") && text.contains("VERSION:3.0"),
            "{text}"
        );
        let mut new = Contact::group("n", "Climbing", Some(&parse(four)[0]));
        new.add_member("a");
        let text = write(&new);
        assert!(
            text.contains("\r\nKIND:group\r\n") && text.contains("\r\nMEMBER:urn:uuid:a\r\n"),
            "{text}"
        );
        assert!(text.contains("VERSION:4.0"), "{text}");
    }

    #[test]
    fn heads_the_editor_did_not_touch_come_back_exactly_as_read() {
        const TEXT: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:u\r\nFN:Ada Lovelace\r\nN:Lovelace;Ada;;;\r\nitem1.EMAIL;TYPE=INTERNET;TYPE=pref:ada@club.example\r\nEMAIL;TYPE=WORK;X-SERVICE=a:ada@work.example\r\nTEL;TYPE=CELL,VOICE,pref:+44 20 7946 0000\r\nitem2.TEL:+44 20 7946 0001\r\nitem1.X-ABLabel:School\r\nitem2.X-ABLabel:Boat\r\nEND:VCARD\r\n";
        let old = parse(TEXT).remove(0);
        let mut edited = Contact {
            name: old.name.clone(),
            emails: old.emails.clone(),
            phones: old.phones.clone(),
            email_heads: old.email_heads.clone(),
            phone_heads: old.phone_heads.clone(),
            ..Default::default()
        };
        edited.carry_over(&old);
        assert_eq!(write(&edited), TEXT);
    }

    #[test]
    fn a_label_the_editor_chose_is_written() {
        let old = parse(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\r\nEMAIL;TYPE=WORK:a@x.org\r\nTEL;TYPE=CELL:111\r\nTEL;TYPE=HOME:222\r\nEND:VCARD\r\n",
        )
        .remove(0);
        // A label changed, a number changed along with its label, and a new one.
        let mut edited = Contact {
            name: "A".into(),
            emails: vec!["a@x.org".into()],
            email_heads: vec!["EMAIL;TYPE=HOME".into()],
            phones: vec!["111".into(), "333".into(), "444".into()],
            phone_heads: vec![
                "TEL;TYPE=CELL".into(),
                "TEL;TYPE=WORK;ENCODING=QUOTED-PRINTABLE".into(),
                "TEL".into(),
            ],
            ..Default::default()
        };
        edited.carry_over(&old);
        let text = write(&edited);
        for line in [
            "EMAIL;TYPE=HOME:a@x.org",
            "TEL;TYPE=CELL:111",
            "TEL;TYPE=WORK:333",
            "TEL:444",
        ] {
            assert!(text.contains(&format!("\r\n{line}\r\n")), "{line}: {text}");
        }
        assert!(!text.contains("222"), "{text}");
    }

    #[test]
    fn several_cards_in_one_file() {
        assert_eq!(parse(&format!("{CARD}{CARD}")).len(), 2);
    }
}
