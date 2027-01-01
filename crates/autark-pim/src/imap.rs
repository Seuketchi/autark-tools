//! IMAP4rev1 (RFC 3501), enough for a mail app: folders, message lists, reading, flags, moving, deleting and
//! saving a copy of what was sent. Sign-in is a password (`LOGIN`) or an OAuth token (`XOAUTH2`, which Gmail
//! and Outlook use). The session works over any stream, so it is tested against a scripted server.

use crate::tls::{self, Io};

/// A folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub delimiter: String,
    pub flags: Vec<String>,
}

impl Folder {
    /// Whether the folder has the special use `\Sent`, `\Trash` and so on (RFC 6154).
    pub fn is(&self, use_flag: &str) -> bool {
        self.flags
            .iter()
            .any(|flag| flag.eq_ignore_ascii_case(use_flag))
    }
}

/// What `SELECT` says about a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mailbox {
    pub exists: u32,
    pub uid_validity: u32,
    pub uid_next: u32,
}

/// A message in a list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub uid: u32,
    pub flags: Vec<String>,
    pub size: u32,
    pub from: String,
    pub subject: String,
    pub date: String,
    pub message_id: String,
}

impl Summary {
    pub fn is_seen(&self) -> bool {
        self.flags
            .iter()
            .any(|flag| flag.eq_ignore_ascii_case("\\Seen"))
    }
}

/// One token of a server reply.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Atom(String),
    Text(Vec<u8>),
    List(Vec<Token>),
    Nil,
}

impl Token {
    fn text(&self) -> String {
        match self {
            Token::Atom(atom) => atom.clone(),
            Token::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            _ => String::new(),
        }
    }
}

/// An untagged reply (`* …`): its leading number if it has one, its keyword and the tokens after.
#[derive(Debug)]
struct Untagged {
    number: Option<u32>,
    keyword: String,
    rest: Vec<Token>,
}

pub struct Imap<S: Io> {
    stream: S,
    buffer: Vec<u8>,
    tag: u32,
    /// The `OK …` that ended the last command: some answers are in it.
    answer: String,
    pub capabilities: Vec<String>,
}

/// Connects over TLS (port 993 by default) and reads the greeting.
pub fn connect(host: &str, port: u16) -> Result<Imap<tls::Stream>, String> {
    Imap::new(tls::connect(host, port)?)
}

impl<S: Io> Imap<S> {
    pub fn new(stream: S) -> Result<Self, String> {
        let mut imap = Imap {
            stream,
            buffer: Vec::new(),
            tag: 0,
            answer: String::new(),
            capabilities: Vec::new(),
        };
        let greeting = imap.line()?;
        if !greeting.starts_with(b"* OK") && !greeting.starts_with(b"* PREAUTH") {
            return Err(format!(
                "the server said: {}",
                String::from_utf8_lossy(&greeting).trim()
            ));
        }
        imap.capabilities = imap.capability()?;
        Ok(imap)
    }

    /// One line from the server, without its line break.
    fn line(&mut self) -> Result<Vec<u8>, String> {
        loop {
            if let Some(at) = self.buffer.iter().position(|b| *b == b'\n') {
                let mut line: Vec<u8> = self.buffer.drain(..=at).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(line);
            }
            let mut chunk = [0u8; 8192];
            let read = self
                .stream
                .read(&mut chunk)
                .map_err(|err| format!("reading from the server: {err}"))?;
            if read == 0 {
                return Err("the server closed the connection".to_owned());
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    fn bytes(&mut self, count: usize) -> Result<Vec<u8>, String> {
        while self.buffer.len() < count {
            let mut chunk = [0u8; 8192];
            let read = self
                .stream
                .read(&mut chunk)
                .map_err(|err| format!("reading from the server: {err}"))?;
            if read == 0 {
                return Err("the server closed the connection".to_owned());
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
        Ok(self.buffer.drain(..count).collect())
    }

    /// Sends a command and returns everything the server sent before its tagged answer, which must be `OK`.
    /// Literals (`{n}` and then n bytes) are kept inside the returned bytes.
    fn run(&mut self, command: &str) -> Result<Vec<u8>, String> {
        self.tag += 1;
        let tag = format!("A{}", self.tag);
        self.stream
            .write_all(format!("{tag} {command}\r\n").as_bytes())
            .and_then(|()| self.stream.flush())
            .map_err(|err| format!("writing to the server: {err}"))?;
        self.finish(&tag)
    }

    fn finish(&mut self, tag: &str) -> Result<Vec<u8>, String> {
        let mut raw = Vec::new();
        loop {
            let mut line = self.line()?;
            if let Some(status) = line.strip_prefix(format!("{tag} ").as_bytes()) {
                let status = String::from_utf8_lossy(status).into_owned();
                return if status.to_ascii_uppercase().starts_with("OK") {
                    self.answer = status;
                    Ok(raw)
                } else {
                    Err(format!("the server refused: {}", status.trim()))
                };
            }
            // A line ending in a literal's size is followed by that many bytes and then the rest of the line.
            while let Some(size) = literal_size(&line) {
                raw.extend_from_slice(&line);
                raw.extend_from_slice(b"\r\n");
                let data = self.bytes(size)?;
                raw.extend_from_slice(&data);
                line = self.line()?;
            }
            raw.extend_from_slice(&line);
            raw.extend_from_slice(b"\r\n");
        }
    }

    pub fn capability(&mut self) -> Result<Vec<String>, String> {
        let raw = self.run("CAPABILITY")?;
        Ok(untagged(&raw)?
            .into_iter()
            .filter(|reply| reply.keyword == "CAPABILITY")
            .flat_map(|reply| reply.rest)
            .map(|token| token.text().to_ascii_uppercase())
            .collect())
    }

    pub fn has(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|have| have == capability)
    }

    /// Signs in with a password.
    pub fn login(&mut self, user: &str, password: &str) -> Result<(), String> {
        self.run(&format!("LOGIN {} {}", quote(user), quote(password)))?;
        self.capabilities = self.capability()?;
        Ok(())
    }

    /// Signs in with an OAuth access token (Gmail, Outlook).
    pub fn login_oauth(&mut self, user: &str, token: &str) -> Result<(), String> {
        use base64::Engine;
        let initial = base64::engine::general_purpose::STANDARD
            .encode(format!("user={user}\x01auth=Bearer {token}\x01\x01"));
        self.tag += 1;
        let tag = format!("A{}", self.tag);
        self.stream
            .write_all(format!("{tag} AUTHENTICATE XOAUTH2 {initial}\r\n").as_bytes())
            .and_then(|()| self.stream.flush())
            .map_err(|err| format!("writing to the server: {err}"))?;
        // A failure comes as a continuation holding an error, which is answered with an empty line.
        loop {
            let line = self.line()?;
            if line.starts_with(b"+") {
                self.stream
                    .write_all(b"\r\n")
                    .and_then(|()| self.stream.flush())
                    .map_err(|err| format!("writing to the server: {err}"))?;
                continue;
            }
            if let Some(status) = line.strip_prefix(format!("{tag} ").as_bytes()) {
                let status = String::from_utf8_lossy(status).into_owned();
                if status.to_ascii_uppercase().starts_with("OK") {
                    break;
                }
                return Err(format!("sign-in refused: {}", status.trim()));
            }
        }
        self.capabilities = self.capability()?;
        Ok(())
    }

    /// Every folder.
    pub fn folders(&mut self) -> Result<Vec<Folder>, String> {
        let raw = self.run("LIST \"\" \"*\"")?;
        let mut folders = Vec::new();
        for reply in untagged(&raw)?
            .into_iter()
            .filter(|reply| reply.keyword == "LIST")
        {
            if let [Token::List(flags), delimiter, name] = reply.rest.as_slice() {
                folders.push(Folder {
                    name: decode_utf7(&name.text()),
                    delimiter: delimiter.text(),
                    flags: flags.iter().map(Token::text).collect(),
                });
            }
        }
        Ok(folders)
    }

    /// Opens a folder (read-write).
    pub fn select(&mut self, folder: &str) -> Result<Mailbox, String> {
        let raw = self.run(&format!("SELECT {}", quote(&encode_utf7(folder))))?;
        let mut mailbox = Mailbox::default();
        for reply in untagged(&raw)? {
            match (reply.keyword.as_str(), reply.number) {
                ("EXISTS", Some(count)) => mailbox.exists = count,
                ("OK", _) => {
                    if let Some(Token::List(code)) = reply.rest.first() {
                        let value = code
                            .get(1)
                            .map(Token::text)
                            .and_then(|text| text.parse().ok())
                            .unwrap_or(0);
                        match code.first().map(Token::text).as_deref() {
                            Some("UIDVALIDITY") => mailbox.uid_validity = value,
                            Some("UIDNEXT") => mailbox.uid_next = value,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(mailbox)
    }

    /// The UIDs matching a search such as `ALL`, `UNSEEN` or `SINCE 1-Oct-2026`, oldest first.
    pub fn search(&mut self, criteria: &str) -> Result<Vec<u32>, String> {
        let raw = self.run(&format!("UID SEARCH {criteria}"))?;
        let mut uids: Vec<u32> = untagged(&raw)?
            .into_iter()
            .filter(|reply| reply.keyword == "SEARCH")
            .flat_map(|reply| reply.rest)
            .filter_map(|token| token.text().parse().ok())
            .collect();
        uids.sort_unstable();
        Ok(uids)
    }

    /// The messages whose headers or text hold `words`, oldest first (`TEXT` is how a server searches both). The
    /// words go to the server as one quoted string, or as a literal with `CHARSET UTF-8` when they are not plain
    /// ASCII, so nothing a person types can end the command and start another.
    pub fn search_text(&mut self, words: &str) -> Result<Vec<u32>, String> {
        let words = search_words(words);
        if words.is_empty() {
            return self.search("ALL");
        }
        if words.is_ascii() {
            return self.search(&format!("TEXT {}", quote(&words)));
        }
        self.tag += 1;
        let tag = format!("A{}", self.tag);
        let head = format!(
            "{tag} UID SEARCH CHARSET UTF-8 TEXT {{{}}}\r\n",
            words.len()
        );
        self.stream
            .write_all(head.as_bytes())
            .and_then(|()| self.stream.flush())
            .map_err(|err| format!("writing to the server: {err}"))?;
        // The server may say other things first (`* 3 EXISTS` when mail comes in), and those are not the go-ahead:
        // read until the `+`, or the tagged answer that is the server turning the search down.
        loop {
            let reply = self.line()?;
            if reply.starts_with(b"+") {
                break;
            }
            if let Some(status) = reply.strip_prefix(format!("{tag} ").as_bytes()) {
                // A refusal (no UTF-8 search, say) leaves the connection in step: the server is not waiting for the words.
                return Err(format!(
                    "the server refused the search: {}",
                    String::from_utf8_lossy(status).trim()
                ));
            }
            if reply.starts_with(b"* BYE") || !reply.starts_with(b"* ") {
                // Anything else and the two are out of step: the session must not be used again.
                return Err(format!(
                    "the server closed the connection (it said {:?} where a go-ahead was due)",
                    String::from_utf8_lossy(&reply)
                ));
            }
        }
        self.stream
            .write_all(words.as_bytes())
            .and_then(|()| self.stream.write_all(b"\r\n"))
            .and_then(|()| self.stream.flush())
            .map_err(|err| format!("writing to the server: {err}"))?;
        let raw = self.finish(&tag)?;
        let mut uids: Vec<u32> = untagged(&raw)?
            .into_iter()
            .filter(|reply| reply.keyword == "SEARCH")
            .flat_map(|reply| reply.rest)
            .filter_map(|token| token.text().parse().ok())
            .collect();
        uids.sort_unstable();
        Ok(uids)
    }

    /// The headers worth listing, for `uids`.
    pub fn summaries(&mut self, uids: &[u32]) -> Result<Vec<Summary>, String> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let raw = self.run(&format!("UID FETCH {set} (UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE MESSAGE-ID)])"))?;
        let mut found = Vec::new();
        for reply in untagged(&raw)?
            .into_iter()
            .filter(|reply| reply.keyword == "FETCH")
        {
            let Some(Token::List(items)) = reply.rest.first() else {
                continue;
            };
            let mut summary = Summary::default();
            let mut at = 0;
            while at + 1 < items.len() {
                let (name, value) = (items[at].text().to_ascii_uppercase(), &items[at + 1]);
                match name.as_str() {
                    "UID" => summary.uid = value.text().parse().unwrap_or(0),
                    "RFC822.SIZE" => summary.size = value.text().parse().unwrap_or(0),
                    "FLAGS" => {
                        if let Token::List(flags) = value {
                            summary.flags = flags.iter().map(Token::text).collect();
                        }
                    }
                    n if n.starts_with("BODY[") => {
                        let message = crate::mime::parse(match value {
                            Token::Text(bytes) => bytes,
                            _ => &[],
                        });
                        summary.from = message
                            .from
                            .first()
                            .map(|a| a.display().to_owned())
                            .unwrap_or_default();
                        summary.subject = message.subject;
                        summary.date = message.date;
                        summary.message_id = message.message_id;
                    }
                    _ => {}
                }
                at += 2;
            }
            found.push(summary);
        }
        found.sort_by_key(|summary| summary.uid);
        Ok(found)
    }

    /// A whole message, without marking it read.
    pub fn fetch(&mut self, uid: u32) -> Result<Vec<u8>, String> {
        let raw = self.run(&format!("UID FETCH {uid} (BODY.PEEK[])"))?;
        for reply in untagged(&raw)?
            .into_iter()
            .filter(|reply| reply.keyword == "FETCH")
        {
            let Some(Token::List(items)) = reply.rest.first() else {
                continue;
            };
            for pair in items.chunks(2) {
                if let [name, Token::Text(bytes)] = pair
                    && name.text().to_ascii_uppercase().starts_with("BODY[")
                {
                    return Ok(bytes.clone());
                }
            }
        }
        Err(format!("message {uid} isn't there"))
    }

    /// Adds (`add`) or removes `flags` such as `\Seen` or `\Flagged`.
    pub fn flag(&mut self, uid: u32, flags: &[&str], add: bool) -> Result<(), String> {
        self.run(&format!(
            "UID STORE {uid} {}FLAGS.SILENT ({})",
            if add { "+" } else { "-" },
            flags.join(" ")
        ))
        .map(drop)
    }

    /// Moves a message to another folder: `MOVE` where the server has it, else a copy and a delete. Only that
    /// message is ever expunged (`UID EXPUNGE`, of UIDPLUS): without it the one moved stays in this folder, marked
    /// deleted, since a bare `EXPUNGE` would take every message so marked with it.
    pub fn move_to(&mut self, uid: u32, folder: &str) -> Result<(), String> {
        self.move_with_uid(uid, folder).map(drop)
    }

    /// `move_to`, and where the message went if the server says (`COPYUID`, of UIDPLUS): the other folder's
    /// `UIDVALIDITY` and the message's number there.
    pub fn move_with_uid(&mut self, uid: u32, folder: &str) -> Result<Option<(u32, u32)>, String> {
        let target = quote(&encode_utf7(folder));
        if self.has("MOVE") {
            let raw = self.run(&format!("UID MOVE {uid} {target}"))?;
            return Ok(self.copied(&raw, uid));
        }
        let raw = self.run(&format!("UID COPY {uid} {target}"))?;
        let went = self.copied(&raw, uid);
        self.flag(uid, &["\\Deleted"], true)?;
        if self.has("UIDPLUS") {
            // Refused, the message stays here marked deleted, as on a server without UIDPLUS. It has moved either
            // way: to call that a failure would have a second try copy it again.
            let _ = self.run(&format!("UID EXPUNGE {uid}"));
        }
        Ok(went)
    }

    /// Where message `uid` was copied to, from the last command's answer or the replies `raw` before it.
    fn copied(&self, raw: &[u8], uid: u32) -> Option<(u32, u32)> {
        String::from_utf8_lossy(raw)
            .lines()
            .filter_map(|line| line.strip_prefix("* "))
            .chain([self.answer.as_str()])
            .find_map(|line| copy_uid(line, uid))
    }

    /// The messages of the open folder with this `Message-ID`, not counting ones marked deleted. An ID that can't
    /// be sent as a quoted string matches nothing. A server matches a part of the header, so look at what comes back.
    pub fn find_message_id(&mut self, id: &str) -> Result<Vec<u32>, String> {
        let id = search_words(id);
        if id.is_empty() || !id.is_ascii() {
            return Ok(Vec::new());
        }
        self.search(&format!("UNDELETED HEADER Message-ID {}", quote(&id)))
    }

    /// Saves `message` in `folder`, marked read, as a copy of what was sent.
    pub fn append(&mut self, folder: &str, message: &str) -> Result<(), String> {
        self.tag += 1;
        let tag = format!("A{}", self.tag);
        let head = format!(
            "{tag} APPEND {} (\\Seen) {{{}}}\r\n",
            quote(&encode_utf7(folder)),
            message.len()
        );
        self.stream
            .write_all(head.as_bytes())
            .and_then(|()| self.stream.flush())
            .map_err(|err| format!("writing to the server: {err}"))?;
        let go = self.line()?;
        if !go.starts_with(b"+") {
            return Err(format!(
                "the server refused the message: {}",
                String::from_utf8_lossy(&go).trim()
            ));
        }
        self.stream
            .write_all(message.as_bytes())
            .and_then(|()| self.stream.write_all(b"\r\n"))
            .and_then(|()| self.stream.flush())
            .map_err(|err| format!("writing to the server: {err}"))?;
        self.finish(&tag).map(drop)
    }

    /// Asks the server to do nothing: it answers if the connection is still there.
    pub fn noop(&mut self) -> Result<(), String> {
        self.run("NOOP").map(drop)
    }

    pub fn logout(&mut self) {
        let _ = self.run("LOGOUT");
    }
}

/// `OK [COPYUID validity from to] …` for message `uid` alone: the folder's validity and the new number.
fn copy_uid(line: &str, uid: u32) -> Option<(u32, u32)> {
    let code = line.strip_prefix("OK [")?.split_once(']')?.0;
    let mut words = code.split(' ');
    if !words.next()?.eq_ignore_ascii_case("COPYUID") {
        return None;
    }
    let validity = words.next()?.parse().ok()?;
    let from: u32 = words.next()?.parse().ok()?;
    let to = words.next()?.parse().ok()?;
    (from == uid).then_some((validity, to))
}

/// Whether `why` (an error from this module) says the connection itself is gone, as opposed to the server
/// refusing a command: a session that failed this way must not be used again.
pub fn is_lost(why: &str) -> bool {
    why.starts_with("reading from the server")
        || why.starts_with("writing to the server")
        || why.starts_with("the server closed the connection")
}

/// `{123}` at the end of a line: the literal's size.
fn literal_size(line: &[u8]) -> Option<usize> {
    let inner = line.strip_suffix(b"}")?;
    let open = inner.iter().rposition(|b| *b == b'{')?;
    let digits = std::str::from_utf8(&inner[open + 1..])
        .ok()?
        .trim_end_matches('+');
    digits.parse().ok()
}

/// A string as an IMAP quoted string.
/// What a person typed to search for, made safe to send: line breaks and other control characters become spaces,
/// and the ends are trimmed.
fn search_words(words: &str) -> String {
    words
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The server's untagged replies in `raw`.
fn untagged(raw: &[u8]) -> Result<Vec<Untagged>, String> {
    let mut replies = Vec::new();
    let mut at = 0;
    while at < raw.len() {
        let Some(rest) = raw[at..].strip_prefix(b"* ") else {
            // Anything else (a continuation) is skipped to the end of its line.
            at += raw[at..]
                .windows(2)
                .position(|pair| pair == b"\r\n")
                .map_or(raw.len() - at, |end| end + 2);
            continue;
        };
        let _ = rest;
        at += 2;
        let mut cursor = Cursor { raw, at };
        let mut tokens = cursor.tokens(0)?;
        at = cursor.at;
        if tokens.is_empty() {
            continue;
        }
        let number = tokens.first().and_then(|token| {
            if let Token::Atom(atom) = token {
                atom.parse().ok()
            } else {
                None
            }
        });
        if number.is_some() {
            tokens.remove(0);
        }
        let keyword = if tokens.is_empty() {
            String::new()
        } else {
            tokens.remove(0).text().to_ascii_uppercase()
        };
        replies.push(Untagged {
            number,
            keyword,
            rest: tokens,
        });
    }
    Ok(replies)
}

/// How many lists inside lists a reply may have.
const DEEPEST_LIST: usize = 50;

struct Cursor<'a> {
    raw: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    /// Tokens up to the end of the line, or up to the `)` that closes the list when inside one; `depth` is how many
    /// lists deep.
    fn tokens(&mut self, depth: usize) -> Result<Vec<Token>, String> {
        let mut tokens = Vec::new();
        loop {
            match self.raw.get(self.at) {
                None => return Ok(tokens),
                Some(b' ') => self.at += 1,
                Some(b'\r') => {
                    self.at += if self.raw.get(self.at + 1) == Some(&b'\n') {
                        2
                    } else {
                        1
                    };
                    return Ok(tokens);
                }
                Some(b'\n') => {
                    self.at += 1;
                    return Ok(tokens);
                }
                Some(b')') if depth > 0 => {
                    self.at += 1;
                    return Ok(tokens);
                }
                Some(b'(') => {
                    // Each list costs stack, here and where it is dropped; what is asked for nests two or three.
                    if depth == DEEPEST_LIST {
                        return Err("the server's reply nests too deeply".to_owned());
                    }
                    self.at += 1;
                    tokens.push(Token::List(self.tokens(depth + 1)?));
                }
                Some(b'"') => {
                    self.at += 1;
                    let mut text = Vec::new();
                    loop {
                        match self.raw.get(self.at) {
                            None => return Err("a quoted string never ends".to_owned()),
                            Some(b'\\') => {
                                text.extend(self.raw.get(self.at + 1));
                                self.at += 2;
                            }
                            Some(b'"') => {
                                self.at += 1;
                                break;
                            }
                            Some(byte) => {
                                text.push(*byte);
                                self.at += 1;
                            }
                        }
                    }
                    tokens.push(Token::Text(text));
                }
                Some(b'{') => {
                    let end = self.raw[self.at..]
                        .iter()
                        .position(|b| *b == b'}')
                        .ok_or("a literal's size never ends")?;
                    let size: usize = std::str::from_utf8(&self.raw[self.at + 1..self.at + end])
                        .ok()
                        .and_then(|digits| digits.trim_end_matches('+').parse().ok())
                        .ok_or("a literal has no size")?;
                    // Past "}\r\n".
                    let start = self.at + end + 3;
                    let data = self
                        .raw
                        .get(start..start + size)
                        .ok_or("a literal is cut short")?;
                    tokens.push(Token::Text(data.to_vec()));
                    self.at = start + size;
                }
                Some(b'[') => {
                    // A response code such as [UIDVALIDITY 3] reads as a list.
                    self.at += 1;
                    let mut inner = Vec::new();
                    let mut word = String::new();
                    while let Some(byte) = self.raw.get(self.at) {
                        self.at += 1;
                        match byte {
                            b']' => break,
                            b' ' => {
                                if !word.is_empty() {
                                    inner.push(Token::Atom(std::mem::take(&mut word)));
                                }
                            }
                            other => word.push(*other as char),
                        }
                    }
                    if !word.is_empty() {
                        inner.push(Token::Atom(word));
                    }
                    tokens.push(Token::List(inner));
                }
                Some(_) => {
                    let start = self.at;
                    while let Some(byte) = self.raw.get(self.at) {
                        if matches!(byte, b' ' | b'\r' | b'\n' | b'(' | b')' | b'[') {
                            break;
                        }
                        // A section such as BODY[HEADER.FIELDS (FROM)] belongs to its atom.
                        self.at += 1;
                    }
                    let mut atom = String::from_utf8_lossy(&self.raw[start..self.at]).into_owned();
                    if self.raw.get(self.at) == Some(&b'[') {
                        let close = self.raw[self.at..]
                            .iter()
                            .position(|b| *b == b']')
                            .ok_or("a section never ends")?;
                        atom.push_str(&String::from_utf8_lossy(
                            &self.raw[self.at..=self.at + close],
                        ));
                        self.at += close + 1;
                    }
                    tokens.push(if atom.eq_ignore_ascii_case("NIL") {
                        Token::Nil
                    } else {
                        Token::Atom(atom)
                    });
                }
            }
        }
    }
}

/// A folder name from IMAP's modified UTF-7 (`&AOk-` for é).
fn decode_utf7(name: &str) -> String {
    use base64::Engine;
    let mut out = String::new();
    let mut rest = name;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('-') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &rest[start + 1..start + end];
        if inner.is_empty() {
            out.push('&');
        } else {
            let standard = inner.replace(',', "/");
            let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
                .decode(standard.trim_end_matches('='))
                .unwrap_or_default();
            let units: Vec<u16> = bytes
                .chunks(2)
                .filter(|pair| pair.len() == 2)
                .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                .collect();
            out.push_str(&String::from_utf16_lossy(&units));
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

fn encode_utf7(name: &str) -> String {
    use base64::Engine;
    let mut out = String::new();
    let mut pending: Vec<u16> = Vec::new();
    let flush = |pending: &mut Vec<u16>, out: &mut String| {
        if pending.is_empty() {
            return;
        }
        let bytes: Vec<u8> = pending.iter().flat_map(|unit| unit.to_be_bytes()).collect();
        out.push('&');
        out.push_str(
            &base64::engine::general_purpose::STANDARD_NO_PAD
                .encode(bytes)
                .replace('/', ","),
        );
        out.push('-');
        pending.clear();
    };
    for c in name.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut pending, &mut out);
            if c == '&' {
                out.push_str("&-");
            } else {
                out.push(c);
            }
        } else {
            let mut units = [0u16; 2];
            pending.extend_from_slice(c.encode_utf16(&mut units));
        }
    }
    flush(&mut pending, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    #[test]
    fn a_reply_of_lists_inside_lists_is_refused() {
        // The server chooses how deep: read on a thread with the standard 2 MiB stack, as the apps read.
        let raw = format!("* 1 FETCH {}\r\n", "(".repeat(200_000));
        let refused = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || untagged(raw.as_bytes()).is_err())
            .unwrap()
            .join()
            .unwrap();
        assert!(refused);
    }

    /// A server that has said everything in advance, and records what the client wrote.
    struct Scripted {
        replies: std::io::Cursor<Vec<u8>>,
        written: Vec<u8>,
    }

    impl Read for Scripted {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.replies.read(buf)
        }
    }

    impl Write for Scripted {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn session(script: &str) -> Imap<Scripted> {
        Imap::new(Scripted {
            replies: std::io::Cursor::new(script.as_bytes().to_vec()),
            written: Vec::new(),
        })
        .unwrap()
    }

    fn sent(imap: &Imap<Scripted>) -> String {
        String::from_utf8_lossy(&imap.stream.written).into_owned()
    }

    #[test]
    fn searching_words_sends_one_quoted_string() {
        let mut imap = session(&format!(
            "{OPEN}A2 OK selected\r\n* SEARCH 9 2 5\r\nA3 OK searched\r\n"
        ));
        imap.select("INBOX").unwrap();
        // A quote, a backslash and a line break cannot close the string or start another command.
        let found = imap.search_text("a \"b\\\r\nA9 DELETE INBOX").unwrap();
        assert_eq!(found, vec![2, 5, 9]);
        let wrote = sent(&imap);
        assert!(
            wrote.contains("A3 UID SEARCH TEXT \"a \\\"b\\\\  A9 DELETE INBOX\"\r\n"),
            "{wrote}"
        );
        assert_eq!(wrote.matches("\r\n").count(), 3, "{wrote}");
    }

    #[test]
    fn searching_other_alphabets_sends_a_literal_in_utf8() {
        let mut imap = session(&format!(
            "{OPEN}A2 OK selected\r\n+ go on\r\n* SEARCH 4\r\nA3 OK searched\r\n"
        ));
        imap.select("INBOX").unwrap();
        assert_eq!(imap.search_text("café 🎉").unwrap(), vec![4]);
        let wrote = sent(&imap);
        let size = "café 🎉".len();
        assert!(
            wrote.ends_with(&format!(
                "A3 UID SEARCH CHARSET UTF-8 TEXT {{{size}}}\r\ncafé 🎉\r\n"
            )),
            "{wrote}"
        );
    }

    #[test]
    fn a_search_the_server_turns_down_is_an_error() {
        let mut imap = session(&format!(
            "{OPEN}A2 OK selected\r\nA3 NO [BADCHARSET] no utf-8\r\n"
        ));
        imap.select("INBOX").unwrap();
        let why = imap.search_text("naïve").unwrap_err();
        assert!(why.contains("refused the search"), "{why}");
    }

    #[test]
    fn mail_arriving_before_the_go_ahead_does_not_end_the_search() {
        // The server tells of new mail before it says `+`: that is read past, and the search goes on.
        let mut imap = session(&format!(
            "{OPEN}A2 OK selected\r\n* 3 EXISTS\r\n* 1 RECENT\r\n+ go on\r\n* SEARCH 4\r\nA3 OK searched\r\n"
        ));
        imap.select("INBOX").unwrap();
        assert_eq!(imap.search_text("café").unwrap(), vec![4]);
        assert!(sent(&imap).ends_with("café\r\n"));
    }

    #[test]
    fn a_go_ahead_that_never_comes_drops_the_session() {
        let mut imap = session(&format!("{OPEN}A2 OK selected\r\nsomething odd\r\n"));
        imap.select("INBOX").unwrap();
        let why = imap.search_text("café").unwrap_err();
        assert!(is_lost(&why), "{why}");
        let mut bye = session(&format!("{OPEN}A2 OK selected\r\n* BYE going away\r\n"));
        bye.select("INBOX").unwrap();
        assert!(is_lost(&bye.search_text("café").unwrap_err()));
        // The server turning the search down is not a lost connection: the session stays.
        let mut no = session(&format!(
            "{OPEN}A2 OK selected\r\n* 3 EXISTS\r\nA3 BAD no literals here\r\n"
        ));
        no.select("INBOX").unwrap();
        let why = no.search_text("café").unwrap_err();
        assert!(
            why.contains("refused the search") && !is_lost(&why),
            "{why}"
        );
    }

    #[test]
    fn searching_for_nothing_lists_everything() {
        let mut imap = session(&format!(
            "{OPEN}A2 OK selected\r\n* SEARCH 1 2\r\nA3 OK searched\r\n"
        ));
        imap.select("INBOX").unwrap();
        assert_eq!(imap.search_text("  \n ").unwrap(), vec![1, 2]);
        assert!(sent(&imap).contains("A3 UID SEARCH ALL\r\n"));
    }

    const OPEN: &str = "* OK ready\r\n* CAPABILITY IMAP4rev1 MOVE UIDPLUS\r\nA1 OK done\r\n";

    #[test]
    fn signing_in_and_listing_folders() {
        let mut imap = session(&format!(
            "{OPEN}A2 OK logged in\r\n* CAPABILITY IMAP4rev1 MOVE\r\nA3 OK done\r\n* LIST (\\HasNoChildren \\Sent) \"/\" \"Sent Items\"\r\n* LIST (\\HasNoChildren) \"/\" \"Caf&AOk-\"\r\nA4 OK listed\r\n"
        ));
        assert!(imap.has("MOVE"));
        imap.login("ada@example.com", "p\"w").unwrap();
        let folders = imap.folders().unwrap();
        assert_eq!(folders.len(), 2);
        assert!(folders[0].is("\\Sent"));
        assert_eq!(folders[1].name, "Café");
        assert!(sent(&imap).contains("A2 LOGIN \"ada@example.com\" \"p\\\"w\""));
    }

    #[test]
    fn selecting_searching_and_listing_messages() {
        let header = "From: Ada <ada@example.com>\r\nSubject: =?utf-8?Q?Caf=C3=A9?=\r\nDate: Mon, 19 Oct 2026 09:00:00 +0100\r\nMessage-ID: <1@x>\r\n\r\n";
        let script = format!(
            "{OPEN}* 3 EXISTS\r\n* OK [UIDVALIDITY 77] ok\r\n* OK [UIDNEXT 9] ok\r\nA2 OK [READ-WRITE] selected\r\n* SEARCH 8 4 6\r\nA3 OK searched\r\n* 1 FETCH (UID 4 FLAGS (\\Seen) RFC822.SIZE 1200 BODY[HEADER.FIELDS (FROM SUBJECT DATE MESSAGE-ID)] {{{}}}\r\n{header})\r\nA4 OK fetched\r\n",
            header.len()
        );
        let mut imap = session(&script);
        let mailbox = imap.select("INBOX").unwrap();
        assert_eq!(
            mailbox,
            Mailbox {
                exists: 3,
                uid_validity: 77,
                uid_next: 9
            }
        );
        assert_eq!(imap.search("ALL").unwrap(), vec![4, 6, 8]);
        let list = imap.summaries(&[4]).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].uid, list[0].size, list[0].is_seen()),
            (4, 1200, true)
        );
        assert_eq!(
            (list[0].from.as_str(), list[0].subject.as_str()),
            ("Ada", "Café")
        );
        assert!(sent(&imap).contains("A4 UID FETCH 4 (UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE MESSAGE-ID)])"));
    }

    #[test]
    fn a_literal_can_hold_what_looks_like_protocol() {
        let body = "Subject: tricky\r\n\r\n* 99 EXISTS\r\nA9 OK fake\r\n";
        let mut imap = session(&format!(
            "{OPEN}* 1 FETCH (UID 5 BODY[] {{{}}}\r\n{body})\r\nA2 OK done\r\n",
            body.len()
        ));
        assert_eq!(imap.fetch(5).unwrap(), body.as_bytes());
    }

    #[test]
    fn flags_moves_and_appends() {
        let mut imap = session(&format!(
            "{OPEN}A2 OK stored\r\nA3 OK moved\r\n+ go ahead\r\nA4 OK appended\r\n"
        ));
        imap.flag(4, &["\\Seen"], true).unwrap();
        imap.move_to(4, "Trash").unwrap();
        imap.append("Sent Items", "Subject: hi\r\n\r\nthere")
            .unwrap();
        let written = sent(&imap);
        assert!(written.contains("A2 UID STORE 4 +FLAGS.SILENT (\\Seen)"));
        assert!(written.contains("A3 UID MOVE 4 \"Trash\""));
        assert!(written.contains("A4 APPEND \"Sent Items\" (\\Seen) {"));
    }

    /// A server from before MOVE and UIDPLUS, and one with UIDPLUS alone.
    const OLD: &str = "* OK ready\r\n* CAPABILITY IMAP4rev1\r\nA1 OK done\r\n";
    const PLUS: &str = "* OK ready\r\n* CAPABILITY IMAP4rev1 UIDPLUS\r\nA1 OK done\r\n";

    #[test]
    fn an_old_server_keeps_the_moved_message_marked_and_expunges_nothing() {
        let mut imap = session(&format!("{OLD}A2 OK copied\r\nA3 OK stored\r\nA4 OK\r\n"));
        imap.move_to(4, "Trash").unwrap();
        let written = sent(&imap);
        assert!(written.contains("A2 UID COPY 4 \"Trash\""), "{written}");
        assert!(written.contains("A3 UID STORE 4 +FLAGS.SILENT (\\Deleted)"));
        assert!(!written.contains("EXPUNGE"), "{written}");
    }

    #[test]
    fn a_refused_uid_expunge_is_not_made_a_bare_one() {
        let mut imap = session(&format!(
            "{PLUS}A2 OK [COPYUID 77 4 12] copied\r\nA3 OK stored\r\nA4 NO not now\r\nA5 OK expunged\r\n"
        ));
        // Copied and marked is moved: an error here would have a second try copy it again.
        assert_eq!(imap.move_with_uid(4, "Trash"), Ok(Some((77, 12))));
        let written = sent(&imap);
        assert!(written.contains("A4 UID EXPUNGE 4\r\n"), "{written}");
        assert!(!written.contains("A5"), "{written}");
    }

    #[test]
    fn a_move_says_where_the_message_went() {
        // After MOVE it is commonly said in a reply of its own; after COPY, in the tagged answer.
        let mut moved = session(&format!(
            "{OPEN}* OK [COPYUID 77 4 12] moved\r\n* 3 EXPUNGE\r\nA2 OK done\r\n"
        ));
        assert_eq!(moved.move_with_uid(4, "Trash"), Ok(Some((77, 12))));
        let mut copied = session(&format!(
            "{PLUS}A2 OK [COPYUID 77 4 13] copied\r\nA3 OK stored\r\nA4 OK gone\r\n"
        ));
        assert_eq!(copied.move_with_uid(4, "Trash"), Ok(Some((77, 13))));
        // Nothing said, another message named, or several: not known.
        for said in ["", " [COPYUID 77 9 12]", " [COPYUID 77 4:5 12:13]"] {
            let mut imap = session(&format!("{OPEN}A2 OK{said} done\r\n"));
            assert_eq!(imap.move_with_uid(4, "Trash"), Ok(None), "{said}");
        }
    }

    #[test]
    fn a_message_id_is_searched_for_as_one_string() {
        let mut imap = session(&format!("{OPEN}* SEARCH 12\r\nA2 OK searched\r\n"));
        assert_eq!(imap.find_message_id("<a\"b@x>\r\nA9 NOOP"), Ok(vec![12]));
        let written = sent(&imap);
        assert!(
            written
                .contains("A2 UID SEARCH UNDELETED HEADER Message-ID \"<a\\\"b@x>  A9 NOOP\"\r\n"),
            "{written}"
        );
        // An ID that can't go in a quoted string matches nothing, and nothing is asked.
        assert_eq!(imap.find_message_id("<é@x>"), Ok(Vec::new()));
        assert_eq!(imap.find_message_id(""), Ok(Vec::new()));
        assert_eq!(sent(&imap), written);
    }

    #[test]
    fn refusals_say_why() {
        let mut imap = session(&format!(
            "{OPEN}A2 NO [AUTHENTICATIONFAILED] Invalid credentials\r\n"
        ));
        assert!(
            imap.login("a", "b")
                .unwrap_err()
                .contains("Invalid credentials")
        );
    }

    #[test]
    fn a_lost_connection_is_told_from_a_refusal() {
        let mut imap = session(OPEN);
        // The script has run out: the next command finds the connection gone.
        let gone = imap.select("INBOX").unwrap_err();
        assert!(is_lost(&gone), "{gone}");
        assert!(!is_lost(
            "the server refused: NO [AUTHENTICATIONFAILED] bad"
        ));
        assert!(!is_lost("sign-in refused: NO"));
    }

    #[test]
    fn folder_names_in_modified_utf7() {
        assert_eq!(decode_utf7("Caf&AOk-/&-x"), "Café/&x");
        assert_eq!(encode_utf7("Café/&x"), "Caf&AOk-/&-x");
        assert_eq!(decode_utf7(&encode_utf7("日本語")), "日本語");
    }
}
