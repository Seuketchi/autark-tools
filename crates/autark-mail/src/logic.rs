//! What the mail app shows and writes, worked out from messages: folder order, dates, replies and quoted text,
//! and plain text from HTML mail. Nothing here touches the network or a window.

use autark_pim::imap::{Folder, Summary};
use autark_pim::mime::{Address, Message};
use chrono::{DateTime, Datelike, Local, NaiveDate};

/// How a send went, once the message has gone: a copy that could not be filed in Sent is a note, not a failure.
#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    Done,
    NoCopy(String),
}

impl Sent {
    /// From filing the copy in Sent, after the message went.
    pub fn filed(filed: Result<(), String>) -> Self {
        match filed {
            Ok(()) => Self::Done,
            Err(why) => Self::NoCopy(why),
        }
    }

    /// What the status line says.
    pub fn line(&self) -> String {
        match self {
            Self::Done => "Sent.".to_owned(),
            Self::NoCopy(why) => format!("Sent. No copy was put in Sent ({why})."),
        }
    }
}

/// One line of the message list: the message and the folder it was listed from, so acting on it never looks
/// its number up in another folder.
#[derive(Clone, Debug)]
pub struct Row {
    pub account: usize,
    pub folder: String,
    pub summary: Summary,
}

/// The open folder and its list, and which answers from the servers are still wanted. A folder's list and an
/// open message are counted apart: opening a message while the list loads no longer throws the list away, and
/// opening another folder drops a message still on its way from the last one.
#[derive(Default)]
pub struct Listing {
    open: Option<(usize, String)>,
    rows: Vec<Row>,
    folder_loads: u32,
    message_loads: u32,
}

impl Listing {
    /// Opens a folder: the old list goes at once (it belongs to the old folder), and the ticket its list must bring.
    pub fn open_folder(&mut self, account: usize, folder: &str) -> u32 {
        self.open = Some((account, folder.to_owned()));
        self.rows.clear();
        self.folder_loads += 1;
        self.message_loads += 1;
        self.folder_loads
    }

    /// Shows nothing (no folder open), and drops anything still on its way.
    pub fn close(&mut self) {
        self.open = None;
        self.rows.clear();
        self.folder_loads += 1;
        self.message_loads += 1;
    }

    /// Takes a folder's list if its ticket is still the latest; false if the answer is stale and was dropped.
    pub fn fill(&mut self, ticket: u32, list: Vec<Summary>) -> bool {
        let Some((account, folder)) = self.open.clone().filter(|_| ticket == self.folder_loads)
        else {
            return false;
        };
        self.rows = list
            .into_iter()
            .map(|summary| Row {
                account,
                folder: folder.clone(),
                summary,
            })
            .collect();
        true
    }

    /// The row at `index` to open, with the ticket its message must bring; none while the folder loads.
    pub fn pick(&mut self, index: usize) -> Option<(Row, u32)> {
        let row = self.rows.get(index)?.clone();
        self.message_loads += 1;
        Some((row, self.message_loads))
    }

    /// Whether a folder's ticket is still the latest.
    pub fn folder_wanted(&self, ticket: u32) -> bool {
        ticket == self.folder_loads
    }

    /// Whether a message's ticket is still the latest.
    pub fn wanted(&self, ticket: u32) -> bool {
        ticket == self.message_loads
    }

    /// Whether `folder` of `account` is the one open now.
    pub fn is_open(&self, account: usize, folder: &str) -> bool {
        self.open
            .as_ref()
            .is_some_and(|(open_account, open)| *open_account == account && open == folder)
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Marks a message read in the list, if it is listed; its line, to draw it read.
    pub fn mark_seen(&mut self, account: usize, folder: &str, uid: u32) -> Option<usize> {
        let index = self.rows.iter().position(|row| {
            row.account == account && row.folder == folder && row.summary.uid == uid
        })?;
        let summary = &mut self.rows[index].summary;
        if !summary.is_seen() {
            summary.flags.push("\\Seen".to_owned());
        }
        Some(index)
    }
}

/// How soon a folder comes in the list: Inbox, Drafts, Sent, Archive, Spam, Trash, then the rest by name.
fn rank(folder: &Folder) -> u8 {
    let name = folder.name.to_lowercase();
    let last = name.rsplit(['/', '.']).next().unwrap_or(&name);
    if name == "inbox" {
        0
    } else if folder.is("\\Drafts") || last == "drafts" {
        1
    } else if folder.is("\\Sent") || last == "sent" || last == "sent items" || last == "sent mail" {
        2
    } else if folder.is("\\Archive")
        || folder.is("\\All")
        || last == "archive"
        || last == "all mail"
    {
        3
    } else if folder.is("\\Junk") || last == "spam" || last == "junk" || last == "junk email" {
        4
    } else if folder.is("\\Trash") || last == "trash" || last == "deleted items" || last == "bin" {
        5
    } else {
        6
    }
}

/// Folders you can open (not `\Noselect` containers), in the order a mail app lists them.
pub fn ordered(mut folders: Vec<Folder>) -> Vec<Folder> {
    folders.retain(|folder| !folder.is("\\Noselect") && !folder.is("\\NonExistent"));
    folders.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    folders
}

/// The name a folder is shown under: the last part of its path.
pub fn folder_title(folder: &Folder) -> String {
    let delimiter = folder.delimiter.chars().next().unwrap_or('/');
    let name = folder.name.rsplit(delimiter).next().unwrap_or(&folder.name);
    if folder.name.eq_ignore_ascii_case("inbox") {
        "Inbox".to_owned()
    } else {
        name.to_owned()
    }
}

/// Where deleted mail goes: the folder marked `\Trash`, else one with a usual name.
pub fn trash_of(folders: &[Folder]) -> Option<&Folder> {
    folders
        .iter()
        .find(|folder| folder.is("\\Trash"))
        .or_else(|| folders.iter().find(|folder| rank(folder) == 5))
}

pub fn sent_of(folders: &[Folder]) -> Option<&Folder> {
    folders
        .iter()
        .find(|folder| folder.is("\\Sent"))
        .or_else(|| folders.iter().find(|folder| rank(folder) == 2))
}

/// A message's date for a list: the time today, the day and month this year, else the full date.
pub fn short_date(header: &str, today: NaiveDate, twelve: bool) -> String {
    let Ok(moment) = DateTime::parse_from_rfc2822(header.trim()).or_else(|_| {
        DateTime::parse_from_rfc2822(&header.replace(" (UTC)", "").replace(" (GMT)", ""))
    }) else {
        return header.chars().take(16).collect();
    };
    let local = moment.with_timezone(&Local);
    let day = local.date_naive();
    if day == today {
        local
            .format(autark_common::hours::pattern(twelve))
            .to_string()
    } else if day.year() == today.year() {
        local.format("%-d %b").to_string()
    } else {
        local.format("%-d %b %Y").to_string()
    }
}

/// The date written out for the message view.
pub fn long_date(header: &str, twelve: bool) -> String {
    DateTime::parse_from_rfc2822(header.trim()).map_or_else(
        |_| header.to_owned(),
        |moment| {
            moment
                .with_timezone(&Local)
                .format(&format!(
                    "%A %-d %B %Y, {}",
                    autark_common::hours::pattern(twelve)
                ))
                .to_string()
        },
    )
}

/// `Re: ` once, whatever the subject already has.
pub fn reply_subject(subject: &str) -> String {
    let trimmed = subject.trim();
    // `get`, not a slice: the third byte can fall inside a letter ("Señor", an emoji), and a slice there panics.
    if trimmed
        .get(..3)
        .is_some_and(|start| start.eq_ignore_ascii_case("re:"))
    {
        trimmed.to_owned()
    } else {
        format!("Re: {trimmed}")
    }
}

pub fn forward_subject(subject: &str) -> String {
    let trimmed = subject.trim();
    if trimmed
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("fwd:"))
    {
        trimmed.to_owned()
    } else {
        format!("Fwd: {trimmed}")
    }
}

/// The text to start a reply with: the original, each line quoted with `> `.
pub fn quote(message: &Message) -> String {
    let who = message
        .from
        .first()
        .map_or("someone", |from| from.display());
    let quoted: Vec<String> = body_text(message)
        .lines()
        .map(|line| {
            if line.starts_with('>') {
                format!(">{line}")
            } else {
                format!("> {line}")
            }
        })
        .collect();
    format!(
        "\n\nOn {}, {who} wrote:\n{}\n",
        long_date(&message.date, autark_common::hours::twelve()),
        quoted.join("\n")
    )
}

/// Who a reply goes to (everyone but you, for reply-all): the sender, and with `all` the others on To and Cc.
pub fn reply_to(message: &Message, mine: &str, all: bool) -> (Vec<Address>, Vec<Address>) {
    let mine = mine.to_lowercase();
    let not_me = |address: &&Address| address.email.to_lowercase() != mine;
    let to: Vec<Address> = message.from.iter().filter(not_me).cloned().collect();
    let cc: Vec<Address> = if all {
        message
            .to
            .iter()
            .chain(&message.cc)
            .filter(not_me)
            .filter(|address| {
                !to.iter()
                    .any(|sender| sender.email.eq_ignore_ascii_case(&address.email))
            })
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    (
        if to.is_empty() {
            message.from.clone()
        } else {
            to
        },
        cc,
    )
}

/// A link in a message body: the characters `start..end` of the text (counted in characters, the way a GTK text
/// buffer counts) open `url`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub start: usize,
    pub end: usize,
    pub url: String,
}

/// A message as it is read: the text, and which stretches of it are links.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Body {
    pub text: String,
    /// In order, never overlapping, never empty.
    pub links: Vec<Link>,
}

impl Body {
    /// The text with each link's address after it (`confirm <https://x.org/c?1>`), for a reply or a forward,
    /// which carry text and so would otherwise lose where the link went.
    pub fn with_urls(&self) -> String {
        let chars: Vec<char> = self.text.chars().collect();
        let mut out = String::new();
        let mut at = 0;
        for link in &self.links {
            out.extend(&chars[at..link.end]);
            at = link.end;
            let shown: String = chars[link.start..link.end].iter().collect();
            let shown = shown.trim();
            if shown != link.url && shown != link.url.strip_prefix("mailto:").unwrap_or(&link.url) {
                out.push_str(&format!(" <{}>", link.url));
            }
        }
        out.extend(&chars[at..]);
        out
    }
}

/// The longest address that is made a link: a longer one is no address a person would follow, and is not worth the
/// time to read in a window that draws on the main thread.
const LONGEST_URL: usize = 4096;

/// The address of a link if it is one to open: `http`, `https` or `mailto` and nothing else (not `javascript:`,
/// `file:`, `data:`, or a bare `#top` in the mail itself), with the control characters a browser ignores taken out.
/// A `mailto:` that asks for a file to be attached (`?attach=/home/me/key`) is not opened: some mail apps would do it.
pub fn safe_url(raw: &str) -> Option<String> {
    let url: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control() && *c != OPEN && *c != CLOSE)
        .collect();
    if url.chars().any(char::is_whitespace) {
        return None;
    }
    let (scheme, rest) = url.split_once(':')?;
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => {
            let host = rest.strip_prefix("//")?;
            host.chars()
                .next()
                .is_some_and(|c| !matches!(c, '/' | '?' | '#'))
                .then_some(url)
        }
        "mailto" => {
            let asks_for_a_file = rest.split_once('?').is_some_and(|(_, query)| {
                query.split(['&', ';']).any(|field| {
                    let name = percent_decoded(field.split('=').next().unwrap_or_default());
                    name.trim().to_ascii_lowercase().starts_with("attach")
                })
            });
            (!rest.is_empty() && !asks_for_a_file).then_some(url)
        }
        _ => None,
    }
}

/// `%61ttach` as `attach` (what is not valid is left as it is).
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes.get(at + 1..at + 3).and_then(|pair| {
            let pair = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(pair, 16).ok()
        });
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The message to read: the plain part, else the HTML part with its markup taken out. When the plain part has no
/// link in it and the HTML part has, the HTML wins, so a "Confirm" button is not left without its address.
pub fn body(message: &Message) -> Body {
    let plain = (!message.text.trim().is_empty()).then(|| plain_body(&message.text));
    let html = message.html.as_deref().map(html_body);
    match (plain, html) {
        (Some(plain), Some(html)) if plain.links.is_empty() && !html.links.is_empty() => html,
        (Some(plain), _) => plain,
        (None, Some(html)) => html,
        (None, None) => Body::default(),
    }
}

/// The message as text (for a reply, a forward or the service), each link's address kept beside its words.
pub fn body_text(message: &Message) -> String {
    body(message).with_urls()
}

fn plain_body(text: &str) -> Body {
    let mut body = Body {
        text: text.replace("\r\n", "\n"),
        links: Vec::new(),
    };
    link_bare_urls(&mut body);
    body
}

/// Marks in the text while it is worked on: where a link's words begin and end. Private-use characters, which the
/// mail's own text cannot hold (they are taken out first), so the clean-up of spaces and blank lines can go on
/// over the text and the places of the links be read off at the end.
const OPEN: char = '\u{E000}';
const CLOSE: char = '\u{E001}';

/// The value of an attribute in a tag as written (`<a href="x">`), without its quotes, entities decoded. The tag is
/// read name by name, so `href` inside the quoted value of another attribute (`title="href=x"`) is not one.
fn attribute(tag: &str, wanted: &str) -> Option<String> {
    let inner = tag.trim_start_matches('<');
    let inner = inner.strip_suffix('>').unwrap_or(inner);
    let skip = |c: char| c.is_ascii_whitespace() || c == '/';
    // Past the tag's own name.
    let mut rest = inner.trim_start_matches('/');
    rest = &rest[rest.find(skip).unwrap_or(rest.len())..];
    loop {
        rest = rest.trim_start_matches(skip);
        let first = rest.chars().next()?;
        // A name starts at its first character, even a `=` (so `=href` is not `href`).
        let first_len = first.len_utf8();
        let end = first_len
            + rest[first_len..]
                .find(|c: char| skip(c) || c == '=')
                .unwrap_or(rest.len() - first_len);
        let name = &rest[..end];
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            (value, rest) = match after.chars().next() {
                Some(quote @ ('"' | '\'')) => {
                    let inner = &after[1..];
                    let close = inner.find(quote).unwrap_or(inner.len());
                    (&inner[..close], inner.get(close + 1..).unwrap_or_default())
                }
                _ => after.split_at(
                    after
                        .find(|c: char| c.is_ascii_whitespace())
                        .unwrap_or(after.len()),
                ),
            };
        }
        if name.eq_ignore_ascii_case(wanted) {
            return Some(decode_entities(value));
        }
    }
}

/// Where `needle` (lower case, ASCII) first is in `haystack`, whatever the case there: no copy of the text is made,
/// so many tags in a long mail cost no more than one.
fn find_ignoring_case(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// A run of text from the HTML as it reads: a line break in the source is a space (the tags make the breaks), entities
/// are decoded, and the marks are kept out, so the text of a mail cannot write one (`&#xE001;`).
fn text_run(run: &str) -> String {
    decode_entities(&run.replace(['\r', '\n'], " "))
        .chars()
        .filter(|c| *c != OPEN && *c != CLOSE)
        .collect()
}

/// HTML as plain text and the links in it: scripts, styles and tags dropped, block ends as new lines, entities decoded.
pub fn html_body(html: &str) -> Body {
    let html: String = html.chars().filter(|c| *c != OPEN && *c != CLOSE).collect();
    let mut out = String::new();
    let mut urls: Vec<String> = Vec::new();
    // Where the words of the open link begin in `out`, and its address.
    let mut open: Option<(usize, String)> = None;
    let mut rest = html.as_str();
    let close_link = |out: &mut String, open: &mut Option<(usize, String)>| {
        if let Some((from, url)) = open.take() {
            let words = out[from..].replace(OPEN, "");
            let has_words = words.chars().any(|c| !c.is_whitespace() && c != CLOSE);
            // A link with no words (a picture, an empty button) shows its address instead.
            if !has_words {
                out.push_str(&url);
            }
            out.push(CLOSE);
        }
    };
    while let Some(start) = rest.find('<') {
        out.push_str(&text_run(&rest[..start]));
        let end = rest[start..]
            .find('>')
            .map_or(rest.len(), |at| start + at + 1);
        let raw_tag = &rest[start..end];
        let tag = raw_tag.to_ascii_lowercase();
        rest = &rest[end..];
        let name: String = tag
            .trim_start_matches(['<', '/'])
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        let closing = tag.starts_with("</");
        if (name == "script" || name == "style" || name == "head") && !closing {
            let close = format!("</{name}");
            rest = find_ignoring_case(rest, &close).map_or("", |at| &rest[at..]);
            continue;
        }
        if name == "a" {
            close_link(&mut out, &mut open);
            if !closing
                && let Some(url) = attribute(raw_tag, "href").and_then(|href| safe_url(&href))
            {
                out.push(OPEN);
                open = Some((out.len(), url.clone()));
                urls.push(url);
            }
            continue;
        }
        if [
            "p",
            "div",
            "br",
            "li",
            "tr",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "pre",
            "table",
            "blockquote",
        ]
        .contains(&name.as_str())
        {
            out.push('\n');
        } else if ![
            "b", "i", "u", "s", "em", "strong", "span", "font", "small", "big", "sup", "sub",
            "code", "abbr", "mark",
        ]
        .contains(&name.as_str())
        {
            // Words in a tag that only styles them stay one word (`<b>bold</b>.`); any other tag is a gap.
            out.push(' ');
        }
    }
    out.push_str(&text_run(rest));
    close_link(&mut out, &mut open);
    let mut body = settle(&out, &urls);
    link_bare_urls(&mut body);
    body
}

/// A line with its runs of spaces made one and none at its ends; the marks take no room, so a space beside one is
/// still at the end of the line (or the start of the link's words) and goes.
fn squeeze(line: &str) -> String {
    let mut out = String::new();
    let (mut seen_word, mut gap) = (false, false);
    for c in line.chars() {
        if c == OPEN || c == CLOSE {
            out.push(c);
        } else if c.is_whitespace() {
            gap = seen_word;
        } else {
            if gap {
                out.push(' ');
            }
            (seen_word, gap) = (true, false);
            out.push(c);
        }
    }
    out
}

/// Cleans the text (spaces, no more than one blank line in a row, no blank lines at either end) and reads the places
/// of the links off the marks in it.
fn settle(text: &str, urls: &[String]) -> Body {
    let blank = |line: &str| line.chars().all(|c| c == OPEN || c == CLOSE);
    let marks = |line: &str| {
        line.chars()
            .filter(|c| *c == OPEN || *c == CLOSE)
            .collect::<String>()
    };
    let mut kept: Vec<String> = Vec::new();
    // The marks of blank lines that were dropped go with the line before them, so no link loses an end.
    let mut carried = String::new();
    for line in text.lines() {
        let line = squeeze(line);
        if blank(&line) && kept.last().is_none_or(|last: &String| blank(last)) {
            match kept.last_mut() {
                Some(last) => last.push_str(&marks(&line)),
                None => carried.push_str(&marks(&line)),
            }
        } else {
            kept.push(format!("{}{line}", std::mem::take(&mut carried)));
        }
    }
    while kept.len() > 1 && kept.last().is_some_and(|last| blank(last)) {
        let last = kept.pop().unwrap_or_default();
        if let Some(before) = kept.last_mut() {
            before.push_str(&marks(&last));
        }
    }
    if kept.len() == 1 && blank(&kept[0]) {
        kept.clear();
    }

    let mut body = Body::default();
    let (mut position, mut opened, mut last_word) = (0, None::<(usize, usize)>, 0);
    let mut next_url = 0;
    for (index, line) in kept.iter().enumerate() {
        if index > 0 {
            body.text.push('\n');
            position += 1;
        }
        for c in line.chars() {
            match c {
                OPEN => opened = Some((usize::MAX, next_url)),
                CLOSE => {
                    if let Some((start, which)) = opened.take()
                        && start != usize::MAX
                        && last_word > start
                        && let Some(url) = urls.get(which)
                    {
                        body.links.push(Link {
                            start,
                            end: last_word,
                            url: url.clone(),
                        });
                    }
                    next_url += 1;
                }
                _ => {
                    body.text.push(c);
                    position += 1;
                    if !c.is_whitespace() {
                        if let Some((start, _)) = opened.as_mut()
                            && *start == usize::MAX
                        {
                            *start = position - 1;
                        }
                        last_word = position;
                    }
                }
            }
        }
    }
    body
}

/// Makes a link of each `http://` or `https://` address written out in the text outside the links already there.
/// One pass over the text: an address is read to its end once and trimmed with running counts, however long it is.
fn link_bare_urls(body: &mut Body) {
    let chars: Vec<char> = body.text.chars().collect();
    let mut found = Vec::new();
    // The links already there are in order, so the one that could overlap an address is found by moving along them.
    let mut near = 0;
    let mut at = 0;
    while at < chars.len() {
        let starts = |scheme: &str| {
            chars[at..].len() >= scheme.len()
                && chars[at..]
                    .iter()
                    .zip(scheme.chars())
                    .all(|(c, s)| c.to_ascii_lowercase() == s)
        };
        let on_word_start =
            at == 0 || chars[at - 1].is_whitespace() || "([<\"'".contains(chars[at - 1]);
        if !(on_word_start && (starts("https://") || starts("http://"))) {
            at += 1;
            continue;
        }
        let (mut end, mut opens, mut closes) = (at, 0usize, 0usize);
        while let Some(c) = chars
            .get(end)
            .filter(|c| !c.is_whitespace() && !"<>\"".contains(**c))
        {
            opens += usize::from(*c == '(');
            closes += usize::from(*c == ')');
            end += 1;
        }
        let word_end = end;
        // Punctuation that ends a sentence, and a ")" with no "(" before it, is not the address's.
        while end > at {
            match chars[end - 1] {
                ')' if closes > opens => closes -= 1,
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | ']' | '}' => {}
                _ => break,
            }
            end -= 1;
        }
        while near < body.links.len() && body.links[near].end <= at {
            near += 1;
        }
        let overlaps = body.links.get(near).is_some_and(|link| link.start < end);
        if end - at <= LONGEST_URL
            && !overlaps
            && let Some(url) = safe_url(&chars[at..end].iter().collect::<String>())
        {
            found.push(Link {
                start: at,
                end,
                url,
            });
        }
        at = word_end.max(at + 1);
    }
    body.links.extend(found);
    body.links.sort_by_key(|link| link.start);
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';').filter(|end| *end <= 8) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let decoded = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            "eacute" => Some('é'),
            "copy" => Some('©'),
            "hellip" => Some('…'),
            "ndash" => Some('–'),
            "mdash" => Some('—'),
            _ => name
                .strip_prefix("#x")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `a@x.org, "B C" <b@x.org>` as addresses; entries without an `@` are dropped.
pub fn addresses(text: &str) -> Vec<Address> {
    Address::parse_list(text)
}

/// A message ID for what we send, from a unique string and the sender's domain.
pub fn message_id(unique: &str, email: &str) -> String {
    let domain = email
        .rsplit('@')
        .next()
        .filter(|domain| !domain.is_empty())
        .unwrap_or("autark.local");
    format!("<{unique}@{domain}>")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, flags: &[&str]) -> Folder {
        Folder {
            name: name.into(),
            delimiter: "/".into(),
            flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
        }
    }

    #[test]
    fn folders_are_ordered_and_found() {
        let list = ordered(vec![
            folder("Zebra", &[]),
            folder("[Gmail]/Trash", &["\\Trash"]),
            folder("[Gmail]", &["\\Noselect"]),
            folder("Sent Items", &[]),
            folder("INBOX", &[]),
            folder("Drafts", &[]),
            folder("Apples", &[]),
        ]);
        let names: Vec<&str> = list.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "INBOX",
                "Drafts",
                "Sent Items",
                "[Gmail]/Trash",
                "Apples",
                "Zebra"
            ]
        );
        assert_eq!(
            (
                folder_title(&list[3]).as_str(),
                folder_title(&list[0]).as_str()
            ),
            ("Trash", "Inbox")
        );
        assert_eq!(
            trash_of(&list).map(|f| f.name.as_str()),
            Some("[Gmail]/Trash")
        );
        assert_eq!(sent_of(&list).map(|f| f.name.as_str()), Some("Sent Items"));
    }

    #[test]
    fn dates_read_short_and_long() {
        let today = NaiveDate::from_ymd_opt(2026, 10, 19).unwrap();
        let on = |header: &str| short_date(header, today, false);
        assert_eq!(on("Mon, 19 Oct 2026 12:00:00 +0000").len(), 5);
        assert!(
            on("Sat, 3 Oct 2026 12:00:00 +0000").ends_with("Oct")
                && on("Sat, 3 Oct 2026 12:00:00 +0000").len() <= 6
        );
        assert!(on("Fri, 3 Oct 2025 12:00:00 +0000").ends_with("2025"));
        assert_eq!(on("not a date"), "not a date");
        assert!(long_date("Mon, 19 Oct 2026 12:00:00 +0000", false).contains("October 2026"));
        // 12-hour, with the local zone at UTC so the hour is known.
        let twelve = short_date("Mon, 19 Oct 2026 12:00:00 +0000", today, true);
        assert!(
            twelve.ends_with(" AM") || twelve.ends_with(" PM"),
            "{twelve}"
        );
        let long = long_date("Mon, 19 Oct 2026 12:00:00 +0000", true);
        assert!(long.ends_with(" AM") || long.ends_with(" PM"), "{long}");
    }

    #[test]
    fn replies_quote_and_address() {
        assert_eq!(
            (
                reply_subject("Plans").as_str(),
                reply_subject("RE: Plans").as_str(),
                forward_subject("Fwd: x").as_str()
            ),
            ("Re: Plans", "RE: Plans", "Fwd: x")
        );
        let message = Message {
            from: vec![Address {
                name: "Ada".into(),
                email: "ada@x.org".into(),
            }],
            to: vec![
                Address {
                    name: String::new(),
                    email: "me@x.org".into(),
                },
                Address {
                    name: String::new(),
                    email: "sam@x.org".into(),
                },
            ],
            cc: vec![Address {
                name: String::new(),
                email: "ADA@x.org".into(),
            }],
            text: "Hello\n> earlier\nBye".into(),
            date: "Mon, 19 Oct 2026 12:00:00 +0000".into(),
            ..Default::default()
        };
        let text = quote(&message);
        assert!(
            text.contains("Ada wrote:") && text.contains("> Hello") && text.contains(">> earlier")
        );
        let (to, cc) = reply_to(&message, "me@x.org", true);
        assert_eq!(
            (
                to.len(),
                cc.iter().map(|a| a.email.as_str()).collect::<Vec<_>>()
            ),
            (1, vec!["sam@x.org"])
        );
        assert!(reply_to(&message, "me@x.org", false).1.is_empty());
        assert_eq!(
            reply_to(&message, "ada@x.org", false).0[0].email,
            "ada@x.org"
        );
    }

    fn summary(uid: u32) -> Summary {
        Summary {
            uid,
            flags: Vec::new(),
            size: 0,
            from: String::new(),
            subject: String::new(),
            date: String::new(),
            message_id: String::new(),
        }
    }

    #[test]
    fn a_click_while_another_folder_loads_opens_nothing() {
        let mut listing = Listing::default();
        let inbox = listing.open_folder(0, "INBOX");
        assert!(listing.fill(inbox, vec![summary(7), summary(5)]));
        // Another folder is clicked; its list has not come yet, so the Inbox lines are gone and a click does nothing.
        let archive = listing.open_folder(0, "Archive");
        assert!(listing.rows().is_empty());
        assert!(listing.pick(0).is_none());
        // Its list comes; every line knows its own folder.
        assert!(listing.fill(archive, vec![summary(7)]));
        let (row, _) = listing.pick(0).unwrap();
        assert_eq!(
            (row.account, row.folder.as_str(), row.summary.uid),
            (0, "Archive", 7)
        );
    }

    #[test]
    fn opening_a_message_keeps_the_list_coming() {
        let mut listing = Listing::default();
        let inbox = listing.open_folder(0, "INBOX");
        assert!(listing.fill(inbox, vec![summary(1)]));
        let spam = listing.open_folder(1, "Spam");
        // A click while it loads picks nothing and does not cancel the folder's list.
        assert!(listing.pick(0).is_none());
        assert!(listing.fill(spam, vec![summary(2)]));
        assert_eq!(listing.rows()[0].folder, "Spam");
        // A stale list is dropped.
        assert!(!listing.fill(inbox, vec![summary(9)]));
        assert_eq!(listing.rows()[0].summary.uid, 2);
    }

    #[test]
    fn a_message_from_the_last_folder_is_dropped() {
        let mut listing = Listing::default();
        let inbox = listing.open_folder(0, "INBOX");
        listing.fill(inbox, vec![summary(3)]);
        let (_, ticket) = listing.pick(0).unwrap();
        assert!(listing.wanted(ticket));
        listing.open_folder(0, "Sent");
        assert!(!listing.wanted(ticket));
        // Reading marks read only in its own folder's list.
        assert_eq!(listing.mark_seen(0, "INBOX", 3), None);
    }

    #[test]
    fn after_a_delete_only_the_open_folder_reloads() {
        let mut listing = Listing::default();
        listing.open_folder(0, "INBOX");
        assert!(listing.is_open(0, "INBOX"));
        listing.open_folder(0, "Archive");
        assert!(!listing.is_open(0, "INBOX"));
        assert!(!listing.is_open(1, "Archive"));
        listing.close();
        assert!(!listing.is_open(0, "Archive"));
    }

    #[test]
    fn a_sent_message_without_a_filed_copy_is_still_sent() {
        // Before, this came back as an error: the compose window stayed open with Send on, so you could send twice.
        let sent = Sent::filed(Err("no Sent folder".to_owned()));
        assert_eq!(sent, Sent::NoCopy("no Sent folder".to_owned()));
        assert!(sent.line().starts_with("Sent."));
        assert_eq!(Sent::filed(Ok(())).line(), "Sent.");
    }

    #[test]
    fn subjects_that_start_with_any_letter_get_re_and_fwd() {
        // Before, the subject was cut at byte 3 or 4, inside "ñ" or the emoji, and Mail panicked.
        assert_eq!(reply_subject("Señor Ruiz"), "Re: Señor Ruiz");
        assert_eq!(forward_subject("Señor Ruiz"), "Fwd: Señor Ruiz");
        assert_eq!(reply_subject("🎉 Party"), "Re: 🎉 Party");
        assert_eq!(forward_subject("🎉 Party"), "Fwd: 🎉 Party");
        assert_eq!(forward_subject("Año"), "Fwd: Año");
        assert_eq!(reply_subject("re: ok"), "re: ok");
        assert_eq!(reply_subject(""), "Re: ");
    }

    #[test]
    fn html_mail_reads_as_text() {
        let html = "<html><head><title>x</title><style>p{}</style></head><body><p>Hi&nbsp;there &amp; welcome</p><p>Line<br>two &#233; &#x41;</p><script>bad()</script><ul><li>one</li><li>two</li></ul><p></p><p></p><p>End</p></body></html>";
        assert_eq!(
            html_body(html).text,
            "Hi there & welcome\n\nLine\ntwo é A\n\none\n\ntwo\n\nEnd"
        );
        let only_html = Message {
            html: Some("<p>Only</p>".into()),
            ..Default::default()
        };
        assert_eq!(body_text(&only_html), "Only");
        assert_eq!(
            body_text(&Message {
                text: "plain\r\ntext".into(),
                html: Some("<p>x</p>".into()),
                ..Default::default()
            }),
            "plain\ntext"
        );
        assert_eq!(message_id("abc", "ada@x.org"), "<abc@x.org>");
    }

    fn linked(body: &Body) -> Vec<(String, String)> {
        let chars: Vec<char> = body.text.chars().collect();
        body.links
            .iter()
            .map(|link| {
                (
                    chars[link.start..link.end].iter().collect(),
                    link.url.clone(),
                )
            })
            .collect()
    }

    fn pair(words: &str, url: &str) -> (String, String) {
        (words.to_owned(), url.to_owned())
    }

    #[test]
    fn html_mail_keeps_its_links() {
        // Before, every tag was dropped, so "Confirm my account" was words with nowhere to go.
        let html = "<p>Hi Ada,</p><p>Please <a href=\"https://x.org/confirm?id=7&amp;t=9\">confirm\n   your <b>account</b></a>. Or write <a href='mailto:help@x.org'>help@x.org</a>.</p>";
        let body = html_body(html);
        assert_eq!(
            body.text,
            "Hi Ada,\n\nPlease confirm your account. Or write help@x.org."
        );
        assert_eq!(
            linked(&body),
            vec![
                pair("confirm your account", "https://x.org/confirm?id=7&t=9"),
                pair("help@x.org", "mailto:help@x.org"),
            ]
        );
    }

    #[test]
    fn links_come_out_at_the_right_place_after_the_clean_up() {
        // Accents before the link (characters, not bytes), a link over several blocks, and blank lines dropped.
        let html = "<p>Café ☕</p><p></p><p></p><a href=\"https://x.org/a\"><div>Big</div><div>button</div></a><p>after</p>";
        let body = html_body(html);
        assert_eq!(body.text, "Café ☕\n\nBig\n\nbutton\n\nafter");
        assert_eq!(
            linked(&body),
            vec![pair("Big\n\nbutton", "https://x.org/a")]
        );
    }

    #[test]
    fn a_link_with_no_words_shows_its_address() {
        let body = html_body("<a href=\"https://x.org/go?a=1&amp;b=2\"><img src=\"cid:1\"></a>");
        assert_eq!(body.text, "https://x.org/go?a=1&b=2");
        assert_eq!(
            linked(&body),
            vec![pair("https://x.org/go?a=1&b=2", "https://x.org/go?a=1&b=2")]
        );
    }

    #[test]
    fn only_web_and_mail_addresses_open() {
        for bad in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "file:///etc/passwd",
            "data:text/html;base64,AAAA",
            "#top",
            "/relative",
            "https://",
            "https:///x",
            "https://x.org/a b",
            "x-evil://run",
            "",
        ] {
            assert_eq!(safe_url(bad), None, "{bad}");
        }
        assert_eq!(
            safe_url(" HTTPS://X.org/a\n").as_deref(),
            Some("HTTPS://X.org/a")
        );
        assert_eq!(
            safe_url("mailto:a@x.org").as_deref(),
            Some("mailto:a@x.org")
        );
        let body =
            html_body("<a href=\"javascript:steal()\">Click</a> <a href=\"https://ok.org\">ok</a>");
        assert_eq!(body.text, "Click ok");
        assert_eq!(linked(&body), vec![pair("ok", "https://ok.org")]);
    }

    #[test]
    fn addresses_written_out_are_links_too() {
        let body = plain_body(
            "See https://x.org/a?b=(1), or (http://y.org/z). Not ftp://nope.org\nhttps://z.org/end.",
        );
        assert_eq!(
            linked(&body),
            vec![
                pair("https://x.org/a?b=(1)", "https://x.org/a?b=(1)"),
                pair("http://y.org/z", "http://y.org/z"),
                pair("https://z.org/end", "https://z.org/end"),
            ]
        );
        // One that is already a link is not made twice.
        let both = html_body("<a href=\"https://x.org\">https://x.org</a> https://y.org");
        assert_eq!(both.links.len(), 2);
    }

    #[test]
    fn the_html_is_read_when_the_plain_part_has_no_address() {
        let html = Some("<p>Hello</p><a href=\"https://x.org/c\">Confirm</a>".to_owned());
        let stub = Message {
            text: "Hello\nConfirm".into(),
            html: html.clone(),
            ..Default::default()
        };
        assert_eq!(
            linked(&body(&stub)),
            vec![pair("Confirm", "https://x.org/c")]
        );
        let full = Message {
            text: "Hello\nhttps://x.org/c".into(),
            html,
            ..Default::default()
        };
        assert_eq!(body(&full).text, "Hello\nhttps://x.org/c");
    }

    #[test]
    fn a_reply_keeps_where_the_links_went() {
        let message = Message {
            html: Some(
                "<a href=\"https://x.org/c\">Confirm</a> or <a href=\"mailto:a@x.org\">a@x.org</a>"
                    .into(),
            ),
            ..Default::default()
        };
        assert_eq!(body_text(&message), "Confirm <https://x.org/c> or a@x.org");
    }

    #[test]
    fn html_with_odd_letters_and_open_links_does_not_panic() {
        // The close of a script was looked up in a lower-cased copy, which is longer for some letters.
        let body = html_body("<script>İİİ</script><p>x</p><a href=\"https://x.org\">never closed");
        assert_eq!(body.text, "x\nnever closed");
        assert_eq!(linked(&body), vec![pair("never closed", "https://x.org")]);
        assert_eq!(html_body("<a href=\"https://x.org\"></a>").links.len(), 1);
        assert_eq!(html_body("").links.len(), 0);
    }

    fn quickly<T>(what: &str, work: impl FnOnce() -> T) -> T {
        let started = std::time::Instant::now();
        let result = work();
        // Mail draws a message on the main thread: these ran for many seconds when each step looked at the whole text.
        assert!(
            started.elapsed().as_secs() < 2,
            "{what} took {:?}",
            started.elapsed()
        );
        result
    }

    #[test]
    fn a_very_long_run_of_punctuation_does_not_freeze_the_reader() {
        for tail in [".", ")", ".)"] {
            let text = format!("see http://a{} end", tail.repeat(40_000));
            let body = quickly("trimming the end of an address", || plain_body(&text));
            assert_eq!(linked(&body), vec![pair("http://a", "http://a")], "{tail}");
        }
        // A "(" in the address keeps its ")" and nothing else is lost.
        assert_eq!(
            linked(&plain_body("http://a/(b)). ")),
            vec![pair("http://a/(b)", "http://a/(b)")]
        );
        // An address too long to be one is left as text.
        let long = format!("http://a/{}", "x".repeat(LONGEST_URL + 1));
        assert!(plain_body(&long).links.is_empty());
        // Very many addresses, among very many links.
        let html = "<a href=\"https://x.org/1\">one</a> http://y.org/2 ".repeat(20_000);
        let body = quickly("many addresses", || html_body(&html));
        assert_eq!(body.links.len(), 40_000);
    }

    #[test]
    fn the_text_of_a_mail_cannot_write_the_marks() {
        // Decoded after the marks were put in, "&#xE001;" was a real end of link and moved every link after it.
        let html = "a&#xE001;b&#xE000;c <a href=\"https://x.org/&#xE001;\">link&#57344;</a> d <a href=\"https://y.org\">two</a>";
        let body = html_body(html);
        assert_eq!(body.text, "abc link d two");
        assert_eq!(
            linked(&body),
            vec![pair("link", "https://x.org/"), pair("two", "https://y.org")]
        );
    }

    #[test]
    fn many_scripts_and_styles_do_not_each_read_the_whole_rest() {
        let html = format!(
            "{}<p>tail</p>",
            "<SCRIPT>x</SCRIPT><Style>y</Style><head>z</HEAD>".repeat(20_000)
        );
        let body = quickly("skipping scripts", || html_body(&html));
        assert_eq!(body.text, "tail");
    }

    #[test]
    fn a_mail_link_that_attaches_a_file_does_not_open() {
        for bad in [
            "mailto:a@x.org?attach=/home/me/.ssh/id_ed25519",
            "mailto:a@x.org?subject=Hi&Attachment=/etc/passwd",
            "mailto:a@x.org?%61ttach=/etc/passwd",
            "MAILTO:a@x.org?body=x;attach=/etc/passwd",
        ] {
            assert_eq!(safe_url(bad), None, "{bad}");
        }
        assert!(safe_url("mailto:a@x.org?subject=Hi&body=attached%20is%20the%20file").is_some());
    }

    #[test]
    fn an_address_inside_another_attribute_is_not_the_link() {
        let body =
            html_body("<a title=\"x href=https://evil.org\" HREF = 'https://good.org'>go</a>");
        assert_eq!(linked(&body), vec![pair("go", "https://good.org")]);
        assert!(
            html_body("<a title='href=\"https://evil.org\"'>go</a>")
                .links
                .is_empty()
        );
        assert_eq!(
            linked(&html_body("<a href=https://x.org/a?b=1>go</a>")),
            vec![pair("go", "https://x.org/a?b=1")]
        );
        assert!(
            html_body("<a =href=\"https://x.org\" data-href=\"https://y.org\">go</a>")
                .links
                .is_empty()
        );
    }
}
