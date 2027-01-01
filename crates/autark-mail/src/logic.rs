//! What the mail app shows and writes, worked out from messages: folder order, dates, replies and quoted text,
//! and plain text from HTML mail. Nothing here touches the network or a window.

use std::cmp::Reverse;

use autark_pim::imap::{Folder, Summary};
use autark_pim::mime::{Address, Message};
use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDate};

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

/// One Inbox in the list of all of them: what of it has been fetched, newest (highest number) first.
struct Inbox {
    account: usize,
    folder: String,
    summaries: Vec<Summary>,
    more: bool,
    /// Whether it has answered at all, with its mail or an error.
    answered: bool,
    /// Why it was not reached last time it was asked.
    failure: Option<String>,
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
    /// What the list is searched for ("" for the whole folder).
    query: String,
    /// Whether the folder (or the search) holds older messages than the ones listed.
    more: bool,
    /// Whether the list for this folder and search could not be fetched: nothing is listed, and the same search
    /// is not "already done".
    failed: bool,
    /// The Inboxes listed together (none while one folder is open); `rows` is put together from them.
    inboxes: Vec<Inbox>,
}

impl Listing {
    /// Opens a folder: the old list goes at once (it belongs to the old folder), and the ticket its list must bring.
    pub fn open_folder(&mut self, account: usize, folder: &str) -> u32 {
        self.close();
        self.open = Some((account, folder.to_owned()));
        self.folder_loads
    }

    /// Shows nothing (no folder open), and drops anything still on its way.
    pub fn close(&mut self) {
        self.open = None;
        self.rows.clear();
        self.query.clear();
        self.more = false;
        self.failed = false;
        self.inboxes.clear();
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

    /// Takes a page of a folder's list: `fill`, and whether older messages wait.
    pub fn fill_page(&mut self, ticket: u32, page: Page) -> bool {
        let taken = self.fill(ticket, page.summaries);
        if taken {
            self.more = page.more;
        }
        taken
    }

    /// Adds the next older page below the lines already listed; false if the answer is stale (another folder or
    /// search was opened meanwhile, or the list is not the one this page followed) and was dropped.
    pub fn extend(&mut self, ticket: u32, below: u32, page: Page) -> bool {
        let Some((account, folder)) = self.open.clone().filter(|_| ticket == self.folder_loads)
        else {
            return false;
        };
        if self.oldest() != Some(below) {
            return false;
        }
        self.rows.extend(
            page.summaries
                .into_iter()
                .filter(|summary| summary.uid < below)
                .map(|summary| Row {
                    account,
                    folder: folder.clone(),
                    summary,
                }),
        );
        self.more = page.more;
        true
    }

    /// The newest page asked for again, to show what changed: a message came or went, or was read elsewhere. The
    /// older lines already listed (below this page) stay as they are. `None` when nothing changed, else how many
    /// of the page's messages were not listed before.
    pub fn refresh(&mut self, page: Page) -> Option<usize> {
        let (account, folder) = self.open.clone()?;
        // A list that could not be fetched is mended by this one, even when it is as empty as that was.
        let was_failed = std::mem::take(&mut self.failed);
        let listed: Vec<&Summary> = self.rows.iter().map(|row| &row.summary).collect();
        let (summaries, more, arrived) = mend(&listed, self.more, page, was_failed)?;
        self.rows = summaries
            .into_iter()
            .map(|summary| Row {
                account,
                folder: folder.clone(),
                summary,
            })
            .collect();
        self.more = more;
        Some(arrived)
    }

    /// Starts the list of every Inbox together, `(account, folder)` each, and the ticket their pages must bring.
    /// Rows are ordered by date. What is older than the oldest message fetched of an Inbox that holds more waits
    /// until that Inbox's older page is in, so "Load older" only ever adds below what is listed.
    pub fn open_all(&mut self, inboxes: &[(usize, String)]) -> u32 {
        self.close();
        self.inboxes = inboxes
            .iter()
            .map(|(account, folder)| Inbox {
                account: *account,
                folder: folder.clone(),
                summaries: Vec::new(),
                more: false,
                answered: false,
                failure: None,
            })
            .collect();
        self.folder_loads
    }

    pub fn all_open(&self) -> bool {
        !self.inboxes.is_empty()
    }

    /// The Inbox of `account`, if the answer's ticket is still the latest.
    fn inbox(&mut self, ticket: u32, account: usize) -> Option<&mut Inbox> {
        let wanted = ticket == self.folder_loads;
        self.inboxes
            .iter_mut()
            .find(|inbox| wanted && inbox.account == account)
    }

    /// Takes an Inbox's first page, or why there is none; false if the answer is stale and was dropped.
    pub fn fill_inbox(&mut self, ticket: u32, account: usize, page: Result<Page, String>) -> bool {
        let Some(inbox) = self.inbox(ticket, account) else {
            return false;
        };
        inbox.answered = true;
        match page {
            Ok(page) => {
                inbox.summaries = page.summaries;
                inbox.more = page.more;
                inbox.failure = None;
            }
            Err(why) => inbox.failure = Some(why),
        }
        self.merge();
        true
    }

    /// `refresh` for one Inbox of them all: what is listed of it stays when it can't be reached. `None` when
    /// nothing changed, else how many messages are new.
    pub fn refresh_inbox(
        &mut self,
        ticket: u32,
        account: usize,
        page: Result<Page, String>,
    ) -> Option<usize> {
        let inbox = self.inbox(ticket, account)?;
        let first = !std::mem::replace(&mut inbox.answered, true);
        let arrived = match page {
            Ok(page) => {
                let was_failed = inbox.failure.take().is_some();
                let listed: Vec<&Summary> = inbox.summaries.iter().collect();
                let (summaries, more, arrived) =
                    mend(&listed, inbox.more, page, was_failed || first)?;
                inbox.summaries = summaries;
                inbox.more = more;
                arrived
            }
            Err(why) => {
                if inbox.failure.replace(why).is_some() {
                    return None;
                }
                0
            }
        };
        self.merge();
        Some(arrived)
    }

    /// What "Load older" asks for: each Inbox that holds more, or was not reached, with the number its next page
    /// is below (`None` for its first page).
    pub fn older(&self) -> Vec<(usize, String, Option<u32>)> {
        self.inboxes
            .iter()
            .filter(|inbox| inbox.more || inbox.failure.is_some())
            .map(|inbox| {
                let below = inbox.summaries.last().map(|summary| summary.uid);
                (inbox.account, inbox.folder.clone(), below)
            })
            .collect()
    }

    /// Takes one Inbox's page below `below`, as `older` asked for it; false if the answer is stale (another list
    /// was opened, or this page is in already) and was dropped.
    pub fn extend_inbox(
        &mut self,
        ticket: u32,
        account: usize,
        below: Option<u32>,
        page: Result<Page, String>,
    ) -> bool {
        let Some(inbox) = self.inbox(ticket, account) else {
            return false;
        };
        if inbox.summaries.last().map(|summary| summary.uid) != below {
            return false;
        }
        inbox.answered = true;
        match page {
            Ok(page) => {
                inbox.summaries.extend(
                    page.summaries
                        .into_iter()
                        .filter(|summary| below.is_none_or(|below| summary.uid < below)),
                );
                inbox.more = page.more;
                inbox.failure = None;
            }
            Err(why) => inbox.failure = Some(why),
        }
        self.merge();
        true
    }

    /// Puts `rows` together from the Inboxes: by date, from the newest down to where one of them has older
    /// messages still to be fetched.
    fn merge(&mut self) {
        let mut edge = i64::MIN;
        let mut dated = Vec::new();
        for inbox in &self.inboxes {
            // A message whose date can't be read goes with the newer one before it in its folder.
            let mut date = i64::MAX;
            // How far back the page reaches: its oldest date, which need not be its last message's, as a date is
            // the sender's to write.
            let mut oldest = i64::MAX;
            for summary in &inbox.summaries {
                date = parse_date(&summary.date).map_or(date, |moment| moment.timestamp());
                oldest = oldest.min(date);
                dated.push((date, inbox.account, &inbox.folder, summary));
            }
            // One that was not reached holds nobody else back.
            if inbox.more && inbox.failure.is_none() && !inbox.summaries.is_empty() {
                edge = edge.max(oldest);
            }
        }
        dated.retain(|(date, ..)| *date >= edge);
        dated.sort_by_key(|(date, account, _, summary)| {
            (Reverse(*date), *account, Reverse(summary.uid))
        });
        self.rows = dated
            .into_iter()
            .map(|(_, account, folder, summary)| Row {
                account,
                folder: folder.clone(),
                summary: summary.clone(),
            })
            .collect();
        self.more = self.inboxes.iter().any(|inbox| inbox.more);
        self.failed = self.inboxes.iter().all(|inbox| inbox.failure.is_some());
    }

    /// Whether an Inbox of them all has yet to answer.
    pub fn waiting(&self) -> bool {
        self.inboxes.iter().any(|inbox| !inbox.answered)
    }

    /// The accounts of the Inboxes that were not reached, and why.
    pub fn failures(&self) -> Vec<(usize, &str)> {
        self.inboxes
            .iter()
            .filter_map(|inbox| Some((inbox.account, inbox.failure.as_deref()?)))
            .collect()
    }

    /// Where the message is in the list.
    pub fn position(&self, account: usize, folder: &str, uid: u32) -> Option<usize> {
        self.rows.iter().position(|row| {
            row.account == account && row.folder == folder && row.summary.uid == uid
        })
    }

    /// The status line for the list of all Inboxes; `names` are the accounts', by their number. A search is never
    /// said to match nothing while an account has not been searched.
    pub fn all_count_line(&self, names: &[String]) -> String {
        let searching = !self.query.trim().is_empty();
        if self.rows.is_empty() && self.waiting() {
            let doing = if searching {
                "Searching…"
            } else {
                "Loading…"
            };
            return doing.to_owned();
        }
        let unreached: Vec<&str> = self
            .failures()
            .into_iter()
            .filter_map(|(account, _)| names.get(account).map(String::as_str))
            .collect();
        let shown = self.rows.len();
        if unreached.is_empty() {
            return count_line(shown, self.more, &self.query);
        }
        let verb = if searching { "search" } else { "reach" };
        let missed = format!("Couldn't {verb} {}", unreached.join(" and "));
        if shown == 0 {
            missed
        } else {
            format!("{}. {missed}", count_line(shown, self.more, &self.query))
        }
    }

    /// Which folder is open, and the number of the list it is: an answer for another is stale.
    pub fn open(&self) -> Option<(usize, &str)> {
        self.open
            .as_ref()
            .map(|(account, folder)| (*account, folder.as_str()))
    }

    pub fn ticket(&self) -> u32 {
        self.folder_loads
    }

    /// The number of the oldest message listed: the next page is the ones below it. None for the list of all
    /// Inboxes, which has a number for each (`older`).
    pub fn oldest(&self) -> Option<u32> {
        let last = self.rows.last().filter(|_| !self.all_open());
        last.map(|row| row.summary.uid)
    }

    /// Whether older messages than those listed can be loaded.
    pub fn more(&self) -> bool {
        self.more
    }

    /// What the list is searched for now ("" when it is the whole folder).
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
    }

    /// Notes that the list could not be fetched (if `ticket` is still the latest), so the same search can be asked again.
    pub fn mark_failed(&mut self, ticket: u32) {
        if ticket == self.folder_loads {
            self.failed = true;
        }
    }

    /// Whether the last fetch of this list failed.
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Whether the list on show is the answer to `query`: a search that failed is not an answer to anything.
    pub fn shows(&self, query: &str) -> bool {
        !self.failed && self.failures().is_empty() && self.query == query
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

    /// Takes a message that has gone from its folder out of what is listed of it; false if it wasn't listed.
    pub fn remove(&mut self, account: usize, folder: &str, uid: u32) -> bool {
        // Of all Inboxes, its own keeps the pages the list is put together from.
        let inboxes = (self.inboxes.iter_mut())
            .filter(|inbox| inbox.account == account && inbox.folder == folder);
        for inbox in inboxes {
            inbox.summaries.retain(|summary| summary.uid != uid);
        }
        // The list is not put together again here: that could hide older lines of another account.
        let listed = self.position(account, folder, uid);
        if let Some(index) = listed {
            self.rows.remove(index);
        }
        listed.is_some()
    }

    /// Marks a message read in the list, if it is listed; its line, to draw it read.
    pub fn mark_seen(&mut self, account: usize, folder: &str, uid: u32) -> Option<usize> {
        let index = self.position(account, folder, uid)?;
        let kept = self
            .inboxes
            .iter_mut()
            .filter(|inbox| inbox.account == account && inbox.folder == folder)
            .flat_map(|inbox| &mut inbox.summaries)
            .filter(|summary| summary.uid == uid);
        for summary in kept.chain([&mut self.rows[index].summary]) {
            if !summary.is_seen() {
                summary.flags.push("\\Seen".to_owned());
            }
        }
        Some(index)
    }
}

/// A list's newest page asked for again, set against what is listed of the folder (both newest first): the folder's
/// list now, whether older messages wait, and how many are new. `None` when nothing changed.
fn mend(
    listed: &[&Summary],
    more: bool,
    page: Page,
    was_failed: bool,
) -> Option<(Vec<Summary>, bool, usize)> {
    let fresh = page.summaries;
    // A page that is not the whole folder reaches down to its last message; what is listed below is kept.
    let edge = if page.more {
        fresh.last().map(|summary| summary.uid)
    } else {
        None
    };
    let below = |summary: &Summary| edge.is_some_and(|edge| summary.uid < edge);
    let top: Vec<&&Summary> = listed.iter().filter(|summary| !below(summary)).collect();
    // The older lines are only kept when the page reaches down to the lines listed; if it does not (so many
    // came that there is a gap), they are not next to it and the list starts again from the page.
    let kept: Vec<Summary> = if top.is_empty() {
        Vec::new()
    } else {
        listed
            .iter()
            .filter(|summary| below(summary))
            .map(|summary| (*summary).clone())
            .collect()
    };
    let now_more = if kept.is_empty() { page.more } else { more };
    let same = top.len() == fresh.len()
        && top
            .iter()
            .zip(&fresh)
            .all(|(old, new)| old.uid == new.uid && old.is_seen() == new.is_seen());
    if same && now_more == more && !was_failed {
        return None;
    }
    let arrived = fresh
        .iter()
        .filter(|new| top.iter().all(|old| old.uid != new.uid))
        .count();
    Some((fresh.into_iter().chain(kept).collect(), now_more, arrived))
}

/// One page of a folder's (or a search's) messages, newest first, and whether older ones are left.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub summaries: Vec<Summary>,
    pub more: bool,
}

/// The newest `count` of `uids` (oldest first, as a server lists them) that are below `below` (all of them when
/// `None`), and whether older ones remain. Sorted and de-duplicated first: the order is the server's word only.
pub fn page_of(uids: &[u32], below: Option<u32>, count: usize) -> (Vec<u32>, bool) {
    let mut older: Vec<u32> = uids
        .iter()
        .copied()
        .filter(|uid| below.is_none_or(|below| *uid < below))
        .collect();
    older.sort_unstable();
    older.dedup();
    let more = older.len() > count;
    let skip = older.len().saturating_sub(count);
    (older.split_off(skip), more)
}

/// What the status line says about the list: how many are shown, and that it is the newest when more wait.
pub fn count_line(shown: usize, more: bool, query: &str) -> String {
    let query = query.trim();
    let noun = if query.is_empty() { "message" } else { "match" };
    let plural = |n: usize| match (n, noun) {
        (1, _) => noun.to_owned(),
        (_, "match") => "matches".to_owned(),
        _ => "messages".to_owned(),
    };
    let found = if more {
        format!("The newest {shown} {}", plural(shown))
    } else if shown == 0 {
        return if query.is_empty() {
            "No messages".to_owned()
        } else {
            format!("No messages match “{query}”")
        };
    } else {
        format!("{shown} {}", plural(shown))
    };
    if query.is_empty() {
        found
    } else {
        format!("{found} for “{query}”")
    }
}

/// A file's size in words: `900 B`, `12 KB`, `3.5 MB`.
pub fn size_text(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1 << 20 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / f64::from(1u32 << 20))
    }
}

/// How the backend starts the error for a server it couldn't connect to.
pub const CANT_REACH: &str = "can't reach the server: ";

/// What kind of thing went wrong, told from an error's text (which is kept, for who wants it): each kind has its
/// own thing to do about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    Offline,
    SignInRefused,
    KeyringLocked,
    AccountsDown,
    Other,
}

impl Trouble {
    pub fn of(why: &str) -> Self {
        let says = |marks: &[&str]| marks.iter().any(|mark| why.contains(mark));
        // A sign-in token is fetched before the mail server is asked; with no network that is what fails.
        let no_token =
            says(&["https://"]) && says(&["/token: "]) && !says(&["the answer isn't JSON"]);
        if autark_accounts::secrets::is_locked(why) {
            Self::KeyringLocked
        } else if autark_accounts::model::is_unreadable(why) {
            // The service answered: this is not it being down.
            Self::Other
        } else if says(&[
            "ServiceUnknown",
            "NameHasNoOwner",
            "the accounts service",
            "the session bus",
        ]) {
            Self::AccountsDown
        } else if says(&[
            "sign-in refused",
            "the server said: 534",
            "the server said: 535",
        ]) {
            Self::SignInRefused
        } else if no_token
            || says(&[
                CANT_REACH,
                "reading from the server",
                "writing to the server",
                "the server closed the connection",
            ])
        {
            Self::Offline
        } else {
            Self::Other
        }
    }
}

/// Whether a send failed in a way that leaves it unknown whether the message went: it must not be offered again
/// as if it hadn't.
pub fn may_have_gone(why: &str) -> bool {
    why.contains(autark_pim::smtp::MAY_HAVE_GONE)
}

/// The most characters of a message's first words.
const FIRST_WORDS: usize = 160;

/// The first words of a message, on one line: without the greeting, quoted text and signature.
pub fn first_words(message: &Message) -> String {
    let text = body_text(message);
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .peekable();
    // "Hi Alex," says nothing of the message, unless it is all there is.
    let greeting = lines.next_if(|line| line.len() <= 40 && line.ends_with(','));
    let greeting = greeting.filter(|_| lines.peek().is_none());
    let words: Vec<&str> = greeting
        .into_iter()
        .chain(lines)
        .take_while(|line| *line != "--")
        .filter(|line| !line.starts_with('>') && !line.ends_with("wrote:"))
        .flat_map(str::split_whitespace)
        .collect();
    let line = words.join(" ");
    let mut short: String = line.chars().take(FIRST_WORDS).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    short
}

/// An error from the backend in plain words, for a label that must stay small; the original goes in a tooltip.
pub fn plain_error(why: &str) -> String {
    if may_have_gone(why) {
        "It may have gone. Check before you send it again.".to_owned()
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

fn parse_date(header: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc2822(header.trim())
        .or_else(|_| {
            DateTime::parse_from_rfc2822(&header.replace(" (UTC)", "").replace(" (GMT)", ""))
        })
        .ok()
}

/// A message's date for a list: the time today, the day and month this year, else the full date.
pub fn short_date(header: &str, today: NaiveDate, twelve: bool) -> String {
    let Some(moment) = parse_date(header) else {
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

/// Characters that draw nothing and only hide what a link's words say: zero-width and joiner marks, directional
/// controls, the soft hyphen, the byte-order mark.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
        )
}

/// The host of an address as a browser would take it, whatever it looks like: lower case, without `www.`, port,
/// userinfo or a closing dot, and an IPv6 address in its brackets. A `\` counts as a `/` (a browser reads
/// `https://evil.example\@paypal.com` as a link to evil.example), and the marks that draw nothing are dropped.
fn raw_host(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|c| !is_invisible(*c))
        .map(|c| if c == '\\' { '/' } else { c })
        .collect::<String>()
        .to_lowercase();
    let text = text.trim();
    let rest = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
        .unwrap_or(text);
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    // What stands before the last `@` is a login, not the place the link goes (`https://shop.com@evil.example`).
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = if host_port.starts_with('[') {
        // `[::1]` or `[::1]:8080`
        &host_port[..host_port.find(']').map_or(host_port.len(), |end| end + 1)]
    } else {
        match host_port.rsplit_once(':') {
            Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
            _ => host_port,
        }
    };
    let host = host.trim_end_matches('.');
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then(|| host.to_owned())
}

/// The host in words a person typed or an address as written, if it reads as a web address: a name with dots whose
/// last part is letters (so not `v1.2`, an IP or `localhost`). Punctuation around it (`(`, `“`, `…`, `[`, `.`) is
/// not part of it.
fn web_host(text: &str) -> Option<String> {
    let text: String = text.chars().filter(|c| !is_invisible(*c)).collect();
    let text = text.trim().trim_matches(|c: char| {
        matches!(
            c,
            '<' | '>'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '"'
                | '\''
                | '`'
                | ','
                | ';'
                | ':'
                | '!'
                | '?'
                | '…'
                | '«'
                | '»'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '‹'
                | '›'
                | '„'
        )
    });
    let host = raw_host(text)?;
    let last = host.rsplit('.').next()?;
    let fine = host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        })
        && (2..=24).contains(&last.chars().count())
        && last.chars().all(char::is_alphabetic);
    fine.then_some(host)
}

/// A hint for a link whose words look like one web address while it goes to another: `Some(what to say)` when
/// `shown` (the link's visible words) is a single address on a site other than where `url` leads, including a
/// link to a bare IP address, a name with no dot or `[::1]`. A link to the same site, or to a subdomain of it
/// either way round (`paypal.com` and `www.paypal.com`, `mail.example.org` and `example.org`), is fine, as is any
/// link whose words are no address at all.
pub fn link_warning(shown: &str, url: &str) -> Option<String> {
    let shown: String = shown.chars().filter(|c| !is_invisible(*c)).collect();
    let shown = shown.trim();
    // Words with a space in them are a sentence, not an address (the break is checked on the words as they stand).
    if shown.is_empty() || shown.chars().any(char::is_whitespace) {
        return None;
    }
    // Only a web link is compared: `mailto:` and the rest have no site to differ.
    let lower = url.trim().to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let said = web_host(shown)?;
    let goes = raw_host(url)?;
    let same =
        said == goes || goes.ends_with(&format!(".{said}")) || said.ends_with(&format!(".{goes}"));
    (!same).then(|| format!("Careful: the words say {said}, but this link goes to {goes}."))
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
        // No further: a mail of "&" with no ";" would have the whole rest of it searched at each one.
        let Some(end) = rest.bytes().take(9).position(|byte| byte == b';') else {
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
                // A NUL would end the text where it is shown.
                if c != '\0' {
                    out.push(c);
                }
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

    fn page(uids: &[u32], more: bool) -> Page {
        Page {
            summaries: uids.iter().rev().map(|uid| summary(*uid)).collect(),
            more,
        }
    }

    #[test]
    fn pages_walk_back_through_a_folder_of_250() {
        let all: Vec<u32> = (1..=250).collect();
        let (first, more) = page_of(&all, None, 100);
        assert_eq!(
            (first.first(), first.last(), first.len(), more),
            (Some(&151), Some(&250), 100, true)
        );
        let (second, more) = page_of(&all, Some(151), 100);
        assert_eq!(
            (second.first(), second.last(), more),
            (Some(&51), Some(&150), true)
        );
        let (third, more) = page_of(&all, Some(51), 100);
        assert_eq!(
            (third.first(), third.last(), third.len(), more),
            (Some(&1), Some(&50), 50, false)
        );
        // Exactly one page is no "more"; none below is empty; a server's odd order and repeats do not matter.
        assert!(!page_of(&all[..100], None, 100).1);
        assert_eq!(page_of(&all, Some(1), 100), (Vec::new(), false));
        assert_eq!(page_of(&[5, 3, 5, 9], None, 2), (vec![5, 9], true));
    }

    #[test]
    fn an_older_page_joins_the_list_and_a_stale_one_does_not() {
        let mut listing = Listing::default();
        let ticket = listing.open_folder(0, "INBOX");
        listing.set_query("invoice");
        assert!(listing.fill_page(ticket, page(&[4, 5, 6], true)));
        assert!(listing.more());
        assert_eq!(listing.oldest(), Some(4));
        // The page under 4 is taken, whatever it repeats of what is shown.
        assert!(listing.extend(ticket, 4, page(&[1, 2, 4], false)));
        let uids: Vec<u32> = listing.rows().iter().map(|row| row.summary.uid).collect();
        assert_eq!(uids, vec![6, 5, 4, 2, 1]);
        assert!(!listing.more());
        assert_eq!(listing.rows()[4].folder, "INBOX");
        // A page that followed an older state of the list, or another folder's, is dropped.
        assert!(!listing.extend(ticket, 4, page(&[0], false)));
        let other = listing.open_folder(0, "Sent");
        assert!(!listing.extend(ticket, 1, page(&[0], false)));
        assert!(listing.fill_page(other, page(&[8], false)));
        assert_eq!(listing.query(), "", "a new folder is not searched");
    }

    fn uids_of(listing: &Listing) -> Vec<u32> {
        listing.rows().iter().map(|row| row.summary.uid).collect()
    }

    #[test]
    fn a_refresh_adds_new_mail_on_top_and_keeps_the_older_pages() {
        let mut listing = Listing::default();
        let ticket = listing.open_folder(0, "INBOX");
        listing.fill_page(ticket, page(&[6, 7, 8], true));
        assert!(listing.extend(ticket, 6, page(&[1, 2, 3, 4, 5], false)));
        assert_eq!(uids_of(&listing), vec![8, 7, 6, 5, 4, 3, 2, 1]);
        // Nothing new: nothing to redraw.
        assert_eq!(listing.refresh(page(&[6, 7, 8], true)), None);
        // Two arrived: they go on top, and the older lines stay under them.
        assert_eq!(listing.refresh(page(&[7, 8, 9, 10], true)), Some(2));
        assert_eq!(uids_of(&listing), vec![10, 9, 8, 7, 6, 5, 4, 3, 2, 1]);
        assert!(!listing.more(), "everything older is listed already");
        // Read elsewhere is a change too.
        let mut read = page(&[7, 8, 9, 10], true);
        read.summaries[0].flags.push("\\Seen".to_owned());
        assert_eq!(listing.refresh(read), Some(0));
        assert!(listing.rows()[0].summary.is_seen());
        assert_eq!(listing.rows().len(), 10);
        // A folder that fits one page is the whole list: a message that went is gone.
        let ticket = listing.open_folder(0, "Sent");
        listing.fill_page(ticket, page(&[1, 2, 3], false));
        assert_eq!(listing.refresh(page(&[1, 3], false)), Some(0));
        assert_eq!(uids_of(&listing), vec![3, 1]);
        // And one that grew past the page now has older mail to load.
        let big: Vec<u32> = (10..110).collect();
        assert_eq!(listing.refresh(page(&big, true)), Some(100));
        assert_eq!(
            listing.rows().len(),
            100,
            "the page did not reach the old lines, so they are not next to it"
        );
        assert!(listing.more());
    }

    #[test]
    fn a_search_that_failed_can_be_asked_again() {
        let mut listing = Listing::default();
        let ticket = listing.open_folder(0, "INBOX");
        listing.fill_page(ticket, page(&[3, 2, 1], false));
        assert!(listing.shows(""));
        // The search is asked for and the server cannot answer.
        let search = listing.open_folder(0, "INBOX");
        listing.set_query("tax");
        assert!(
            listing.shows("tax"),
            "while it is on its way it is what is asked"
        );
        listing.mark_failed(search);
        assert!(listing.failed() && listing.rows().is_empty());
        assert!(!listing.shows("tax"), "the same words must go out again");
        assert!(
            !listing.shows(""),
            "and emptying the box must list the folder"
        );
        // A late failure of an older ask says nothing about the newer one.
        let again = listing.open_folder(0, "INBOX");
        listing.mark_failed(search);
        assert!(!listing.failed());
        assert!(listing.fill_page(again, page(&[2], false)));
        assert!(listing.shows(""));
    }

    #[test]
    fn a_size_is_said_in_the_unit_that_fits() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(1023), "1023 B");
        assert_eq!(size_text(1024), "1 KB");
        assert_eq!(size_text(1025), "2 KB");
        assert_eq!(size_text(3 << 19), "1.5 MB");
    }

    #[test]
    fn the_count_says_newest_when_more_wait_and_matches_for_a_search() {
        assert_eq!(count_line(0, false, ""), "No messages");
        assert_eq!(count_line(1, false, ""), "1 message");
        assert_eq!(count_line(100, true, ""), "The newest 100 messages");
        assert_eq!(count_line(3, false, " tax "), "3 matches for “tax”");
        assert_eq!(count_line(1, false, "tax"), "1 match for “tax”");
        assert_eq!(
            count_line(100, true, "tax"),
            "The newest 100 matches for “tax”"
        );
        assert_eq!(count_line(0, false, "tax"), "No messages match “tax”");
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
    }

    #[test]
    fn a_link_whose_words_name_another_site_is_flagged() {
        // The words say one site, the link goes to another.
        let said = link_warning(
            "https://www.paypal.com/login",
            "https://paypal.com.secure-login.example/x",
        );
        assert!(
            said.as_deref().is_some_and(
                |text| text.contains("paypal.com") && text.contains("secure-login.example")
            ),
            "{said:?}"
        );
        assert!(link_warning("paypal.com", "http://evil.example/p").is_some());
        // A login in front of the host is not the host.
        assert!(link_warning("https://paypal.com", "https://paypal.com@evil.example/").is_some());
        assert!(
            link_warning("https://paypal.com@evil.example/", "https://evil.example/").is_none()
        );
        // The same site, written another way, is fine.
        for (shown, url) in [
            ("paypal.com", "https://www.paypal.com/signin"),
            ("www.Paypal.com/signin", "https://paypal.com/signin?x=1"),
            ("example.org", "https://mail.example.org/"),
            ("mail.example.org", "https://example.org:8443/"),
            ("https://example.org.", "https://example.org/"),
        ] {
            assert_eq!(link_warning(shown, url), None, "{shown} {url}");
        }
        // A link to an IP address, a name with no dot or a loopback address is not the site the words name.
        for url in [
            "http://192.0.2.7/login",
            "https://203.0.113.5:8443/",
            "http://intranet/paypal",
            "http://localhost:8080/",
            "http://[::1]/",
            "http://[2001:db8::1]:8080/x",
        ] {
            let said = link_warning("https://paypal.com/login", url);
            assert!(said.is_some(), "{url}");
        }
        let said = link_warning("paypal.com", "http://[::1]:8080/x").unwrap();
        assert!(said.contains("[::1]"), "{said}");
        // A backslash is a slash to a browser: this goes to evil.example, whatever stands after it.
        for url in [
            "https://evil.example\\@paypal.com/",
            "https://evil.example\\.paypal.com/",
            "http://evil.example\\login@paypal.com",
        ] {
            let said = link_warning("paypal.com", url);
            assert!(
                said.as_deref()
                    .is_some_and(|text| text.contains("evil.example")),
                "{url} {said:?}"
            );
        }
        // Marks that draw nothing in the words do not hide the address, and neither does punctuation around it.
        for shown in [
            "pay\u{200B}pal.com",
            "paypal\u{2060}.\u{FEFF}com",
            "\u{202E}paypal.com",
            "paypal.com\u{00AD}",
            "…paypal.com…",
            "«paypal.com»",
            "[paypal.com]",
            "(https://www.paypal.com/login)",
            "“paypal.com”",
            "paypal.com:",
        ] {
            let said = link_warning(shown, "https://evil.example/");
            assert!(
                said.as_deref()
                    .is_some_and(|text| text.contains("paypal.com")),
                "{shown:?} {said:?}"
            );
            assert_eq!(
                link_warning(shown, "https://www.paypal.com/x"),
                None,
                "{shown:?}"
            );
        }
        // Words that are no address, or a link that is no web link, say nothing.
        for (shown, url) in [
            ("Confirm my account", "https://evil.example/"),
            ("Click here to visit paypal.com", "https://evil.example/"),
            ("v1.2", "https://evil.example/"),
            ("ada@example.com", "mailto:ada@example.com"),
            ("paypal.com", "mailto:ada@example.com"),
            ("", "https://evil.example/"),
        ] {
            assert_eq!(link_warning(shown, url), None, "{shown} {url}");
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
        // Very many "&" that begin no entity.
        let html = "&".repeat(1_000_000);
        let body = quickly("a run of ampersands", || html_body(&html));
        assert_eq!(body.text.len(), 1_000_000);
    }

    #[test]
    fn an_entity_cannot_write_a_nul() {
        assert_eq!(html_body("<p>hello&#0; wor&#x0;ld</p>").text, "hello world");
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

    /// A message of 28 December 2026, at `hour`.
    fn dated(uid: u32, hour: u32) -> Summary {
        Summary {
            uid,
            subject: format!("{uid} at {hour}"),
            date: format!("Mon, 28 Dec 2026 {hour:02}:00:00 +0000"),
            ..Summary::default()
        }
    }

    fn a_page(summaries: Vec<Summary>, more: bool) -> Page {
        Page { summaries, more }
    }

    /// The list as (account, uid).
    fn listed(listing: &Listing) -> Vec<(usize, u32)> {
        listing
            .rows()
            .iter()
            .map(|row| (row.account, row.summary.uid))
            .collect()
    }

    fn inboxes() -> Vec<(usize, String)> {
        vec![(0, "INBOX".to_owned()), (1, "INBOX".to_owned())]
    }

    fn names() -> Vec<String> {
        vec!["Google".to_owned(), "Fastmail".to_owned()]
    }

    #[test]
    fn a_message_dated_ahead_hides_no_others() {
        let mut listing = Listing::default();
        let ticket = listing.open_all(&inboxes());
        // Its date is the sender's to write, and it is the oldest of the page by number.
        let ahead = Summary {
            date: "Mon, 18 Jan 2038 03:14:07 +0000".to_owned(),
            ..dated(7, 0)
        };
        let page = a_page(vec![dated(9, 9), dated(8, 8), ahead], true);
        listing.fill_inbox(ticket, 0, Ok(page));
        listing.fill_inbox(ticket, 1, Ok(a_page(vec![dated(3, 10)], false)));
        assert_eq!(listed(&listing), vec![(0, 7), (1, 3), (0, 9), (0, 8)]);
    }

    #[test]
    fn a_message_that_has_gone_leaves_a_folders_list() {
        let mut listing = Listing::default();
        let ticket = listing.open_folder(0, "INBOX");
        listing.fill_page(ticket, page(&[6, 7, 8], true));
        // Another account's, another folder's and one that isn't listed are left alone.
        assert!(!listing.remove(1, "INBOX", 7));
        assert!(!listing.remove(0, "Archive", 7));
        assert!(!listing.remove(0, "INBOX", 9));
        assert_eq!(uids_of(&listing), vec![8, 7, 6]);
        assert!(listing.remove(0, "INBOX", 6));
        assert_eq!(uids_of(&listing), vec![8, 7]);
        // The older ones still wait, below what is now the oldest.
        assert!(listing.more());
        assert_eq!(listing.oldest(), Some(7));
        assert!(listing.extend(ticket, 7, page(&[4, 5], false)));
        assert_eq!(uids_of(&listing), vec![8, 7, 5, 4]);
    }

    #[test]
    fn a_message_that_has_gone_leaves_all_inboxes_and_stays_gone() {
        let mut listing = Listing::default();
        let ticket = listing.open_all(&inboxes());
        listing.fill_inbox(ticket, 0, Ok(a_page(vec![dated(5, 9), dated(4, 7)], false)));
        listing.fill_inbox(ticket, 1, Ok(a_page(vec![dated(5, 8)], false)));
        assert!(listing.remove(0, "INBOX", 5));
        assert_eq!(listed(&listing), vec![(1, 5), (0, 4)]);
        // Putting the list together again does not bring it back.
        listing.fill_inbox(ticket, 1, Ok(a_page(vec![dated(5, 8)], false)));
        assert_eq!(listed(&listing), vec![(1, 5), (0, 4)]);
    }

    #[test]
    fn a_message_that_has_gone_hides_no_other_line() {
        let mut listing = Listing::default();
        let ticket = listing.open_all(&inboxes());
        // The first Inbox holds more: what is older than its 4 waits.
        listing.fill_inbox(ticket, 0, Ok(a_page(vec![dated(5, 9), dated(4, 3)], true)));
        listing.fill_inbox(ticket, 1, Ok(a_page(vec![dated(5, 8), dated(4, 4)], false)));
        assert_eq!(listed(&listing), vec![(0, 5), (1, 5), (1, 4), (0, 4)]);
        assert!(listing.remove(0, "INBOX", 4));
        assert_eq!(listed(&listing), vec![(0, 5), (1, 5), (1, 4)]);
        // The next older page of the first is asked below its oldest now.
        assert_eq!(listing.older(), vec![(0, "INBOX".to_owned(), Some(5))]);
    }

    #[test]
    fn two_accounts_with_the_same_number_are_two_messages() {
        let mut listing = Listing::default();
        let ticket = listing.open_all(&inboxes());
        assert!(listing.fill_inbox(ticket, 0, Ok(a_page(vec![dated(5, 9), dated(4, 7)], false))));
        assert!(listing.fill_inbox(ticket, 1, Ok(a_page(vec![dated(5, 8)], false))));
        assert_eq!(listed(&listing), vec![(0, 5), (1, 5), (0, 4)]);
        assert_eq!(listing.position(1, "INBOX", 5), Some(1));
        // Reading the second account's marks only that one, and it stays read when the list is put together again.
        assert_eq!(listing.mark_seen(1, "INBOX", 5), Some(1));
        let seen = |listing: &Listing| -> Vec<bool> {
            listing
                .rows()
                .iter()
                .map(|row| row.summary.is_seen())
                .collect()
        };
        assert_eq!(seen(&listing), vec![false, true, false]);
        // The first account's 5 is deleted elsewhere: the second's stays.
        assert_eq!(
            listing.refresh_inbox(ticket, 0, Ok(a_page(vec![dated(4, 7)], false))),
            Some(0)
        );
        assert_eq!(listed(&listing), vec![(1, 5), (0, 4)]);
        assert_eq!(seen(&listing), vec![true, false]);
        assert_eq!(listing.pick(0).map(|(row, _)| row.account), Some(1));
        // Another folder's answers are not this list's, and this list's are not another's.
        listing.open_folder(0, "Archive");
        assert!(!listing.fill_inbox(ticket, 0, Ok(a_page(vec![dated(9, 9)], false))));
        assert!(!listing.all_open() && listing.rows().is_empty());
    }

    #[test]
    fn load_older_lists_every_message_once() {
        // (uid, hour), newest first: the second account's mail is older, and one of its dates runs out of order.
        let servers: [Vec<(u32, u32)>; 2] = [
            vec![(9, 23), (8, 22), (7, 21), (6, 12), (5, 6), (4, 1)],
            vec![(9, 20), (6, 5), (5, 18), (3, 4), (2, 3)],
        ];
        let page = |account: usize, below: Option<u32>| {
            let older: Vec<Summary> = servers[account]
                .iter()
                .filter(|(uid, _)| below.is_none_or(|below| *uid < below))
                .map(|&(uid, hour)| dated(uid, hour))
                .collect();
            let more = older.len() > 2;
            a_page(older.into_iter().take(2).collect(), more)
        };
        let mut listing = Listing::default();
        let ticket = listing.open_all(&inboxes());
        for account in 0..2 {
            listing.fill_inbox(ticket, account, Ok(page(account, None)));
        }
        let mut before = listed(&listing);
        let mut rounds = 0;
        while listing.more() {
            assert_eq!(listing.oldest(), None);
            for (account, folder, below) in listing.older() {
                assert_eq!(folder, "INBOX");
                assert!(listing.extend_inbox(ticket, account, below, Ok(page(account, below))));
                // The same answer a second time is stale.
                assert!(!listing.extend_inbox(ticket, account, below, Ok(page(account, below))));
            }
            let now = listed(&listing);
            assert!(now.len() >= before.len(), "{before:?} then {now:?}");
            before = now;
            rounds += 1;
            assert!(rounds < 10);
        }
        let hours: Vec<String> = listing
            .rows()
            .iter()
            .map(|r| r.summary.date.clone())
            .collect();
        assert_eq!(hours.len(), 11);
        let mut unique = listed(&listing);
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 11);
        let at: Vec<u32> = listing
            .rows()
            .iter()
            .map(|row| hours_of(&row.summary))
            .collect();
        assert!(at.is_sorted_by(|a, b| a >= b), "{at:?}");
    }

    fn hours_of(summary: &Summary) -> u32 {
        summary.date[17..19].parse().unwrap()
    }

    #[test]
    fn what_is_older_than_a_page_not_yet_loaded_waits_for_it() {
        let mut listing = Listing::default();
        let ticket = listing.open_all(&inboxes());
        listing.fill_inbox(
            ticket,
            0,
            Ok(a_page(vec![dated(9, 23), dated(8, 22)], true)),
        );
        listing.fill_inbox(
            ticket,
            1,
            Ok(a_page(vec![dated(9, 23), dated(8, 1)], false)),
        );
        // 01:00 may have newer mail of the first account before it, which is not here yet.
        assert_eq!(listed(&listing), vec![(0, 9), (1, 9), (0, 8)]);
        assert!(listing.more());
    }

    #[test]
    fn an_account_that_fails_is_named_and_the_others_are_shown() {
        let mut listing = Listing::default();
        let ticket = listing.open_all(&inboxes());
        listing.fill_inbox(ticket, 0, Ok(a_page(vec![dated(1, 9)], false)));
        listing.fill_inbox(
            ticket,
            1,
            Err("Fastmail: the server closed the connection".into()),
        );
        assert_eq!(listed(&listing), vec![(0, 1)]);
        assert!(!listing.failed());
        assert_eq!(
            listing.failures(),
            vec![(1, "Fastmail: the server closed the connection")]
        );
        assert_eq!(
            listing.all_count_line(&names()),
            "1 message. Couldn't reach Fastmail"
        );
        // It is asked again from the start, and answers.
        assert!(listing.older().contains(&(1, "INBOX".to_owned(), None)));
        assert!(listing.extend_inbox(ticket, 1, None, Ok(a_page(vec![dated(2, 10)], false))));
        assert_eq!(listed(&listing), vec![(1, 2), (0, 1)]);
        assert!(listing.failures().is_empty());
        // Every account failing is the list failing.
        let ticket = listing.open_all(&inboxes());
        listing.fill_inbox(ticket, 0, Err("x".into()));
        listing.fill_inbox(ticket, 1, Err("y".into()));
        assert!(listing.failed());
        assert_eq!(
            listing.all_count_line(&names()),
            "Couldn't reach Google and Fastmail"
        );
    }

    #[test]
    fn a_search_that_missed_an_account_is_never_no_matches() {
        let mut listing = Listing::default();
        let ticket = listing.open_all(&inboxes());
        listing.set_query("tide");
        // Nobody has answered yet.
        assert!(listing.waiting());
        assert_eq!(listing.all_count_line(&names()), "Searching…");
        listing.fill_inbox(ticket, 0, Ok(a_page(Vec::new(), false)));
        assert_eq!(listing.all_count_line(&names()), "Searching…");
        listing.fill_inbox(ticket, 1, Err("Fastmail: no".into()));
        assert!(!listing.waiting());
        assert_eq!(listing.all_count_line(&names()), "Couldn't search Fastmail");
        assert!(!listing.shows("tide"));
        assert_eq!(
            listing.refresh_inbox(ticket, 1, Ok(a_page(Vec::new(), false))),
            Some(0)
        );
        assert_eq!(listing.all_count_line(&names()), "No messages match “tide”");
        assert!(listing.shows("tide"));
    }

    #[test]
    fn a_refresh_of_one_inbox_puts_new_mail_on_top_and_keeps_what_a_failure_had() {
        let mut listing = Listing::default();
        let ticket = listing.open_all(&inboxes());
        listing.fill_inbox(ticket, 0, Ok(a_page(vec![dated(3, 9)], false)));
        listing.fill_inbox(ticket, 1, Ok(a_page(vec![dated(3, 8)], false)));
        let same = a_page(vec![dated(3, 9)], false);
        assert_eq!(listing.refresh_inbox(ticket, 0, Ok(same.clone())), None);
        assert_eq!(
            listing.refresh_inbox(
                ticket,
                1,
                Ok(a_page(vec![dated(4, 10), dated(3, 8)], false))
            ),
            Some(1)
        );
        assert_eq!(listed(&listing), vec![(1, 4), (0, 3), (1, 3)]);
        assert_eq!(
            listing.refresh_inbox(ticket, 0, Err("gone".into())),
            Some(0)
        );
        assert_eq!(listing.refresh_inbox(ticket, 0, Err("gone".into())), None);
        assert_eq!(listed(&listing), vec![(1, 4), (0, 3), (1, 3)]);
        assert_eq!(listing.refresh_inbox(ticket, 0, Ok(same)), Some(0));
        assert!(listing.failures().is_empty());
    }

    #[test]
    fn what_went_wrong_is_told_by_kind() {
        use Trouble::*;
        for (why, kind) in [
            (
                "Google: can't reach the server: imap.gmail.com:993: no route",
                Offline,
            ),
            ("Google: the server closed the connection", Offline),
            ("Google: reading from the server: timed out", Offline),
            (
                "Google: org.freedesktop.DBus.Error.Failed: https://oauth2.googleapis.com/token: io: host lookup",
                Offline,
            ),
            (
                "Google: sign-in refused: Token has been expired or revoked.",
                SignInRefused,
            ),
            (
                "Google: the server said: 535 5.7.8 bad credentials",
                SignInRefused,
            ),
            (
                "Google: org.freedesktop.DBus.Error.Failed: the keyring is locked",
                KeyringLocked,
            ),
            ("the accounts service: the keyring is locked", KeyringLocked),
            (
                "the accounts service: org.freedesktop.DBus.Error.ServiceUnknown: x",
                AccountsDown,
            ),
            ("the session bus: no such file", AccountsDown),
            // The service is there: it is the file that can't be read.
            (
                "the accounts service: org.freedesktop.DBus.Error.Failed: Your accounts can't be read. /home/alex/.config/autark/accounts.toml: line 2: expected a value",
                Other,
            ),
            ("Google: the server refused: NO [OVERQUOTA]", Other),
        ] {
            assert_eq!(Trouble::of(why), kind, "{why}");
        }
    }

    #[test]
    fn a_send_that_may_have_gone_is_told_apart() {
        let why = format!(
            "Google: {} (the server closed the connection)",
            autark_pim::smtp::MAY_HAVE_GONE
        );
        assert!(may_have_gone(&why));
        assert!(!may_have_gone("Google: the server said: 554 spam"));
        assert_eq!(
            plain_error(&why),
            "It may have gone. Check before you send it again."
        );
    }

    #[test]
    fn the_first_words_skip_the_greeting_quotes_and_signature() {
        let of = |text: &str| {
            first_words(&Message {
                text: text.to_owned(),
                ..Message::default()
            })
        };
        assert_eq!(
            of(
                "Hi Alex,\n\nThe corner table is free on Saturday.\nSay  yes.\n\nLuca\n-- \nsent from a boat"
            ),
            "The corner table is free on Saturday. Say yes. Luca"
        );
        assert_eq!(of("On Monday, Ada wrote:\n> Are you in?\nI am."), "I am.");
        // A greeting with nothing after it is all there is.
        assert_eq!(of("Hello,"), "Hello,");
        assert_eq!(of("  \n"), "");
        let long = of(&"word ".repeat(100));
        assert!(long.ends_with('…') && long.chars().count() <= 161, "{long}");
    }
}
