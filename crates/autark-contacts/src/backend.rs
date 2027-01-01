//! The address books and what is in them, kept in step with each account's CardDAV server. Nothing here is a
//! widget, so the window and the D-Bus service (for Mail) share it from any thread; its calls wait on
//! the network, so callers run them off the main thread.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::SystemTime;

use autark_accounts::client::AccountsProxy;
use autark_accounts::model::Account;
use autark_pim::dav::{Auth, Collection, Dav};
use autark_pim::vcard::{self, Contact};
use zbus::export::ordered_stream::OrderedStreamExt;

use crate::logic;

/// One contact as the server has it.
#[derive(Clone, Debug)]
pub struct Stored {
    pub url: String,
    pub etag: String,
    pub contact: Contact,
}

#[derive(Clone, Debug)]
pub struct Book {
    pub account: String,
    pub account_name: String,
    pub url: String,
    pub name: String,
    pub contacts: Vec<Stored>,
}

/// An account's address books, and how reading them last went.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub account: String,
    pub account_name: String,
    /// Each book's URL and name, as last read.
    pub books: Vec<(String, String)>,
    /// When they were last read.
    pub at: Option<SystemTime>,
    /// Why the last try to read them failed; what was read before stays.
    pub failure: Option<String>,
}

/// A group of one address book: a group card's, a `CATEGORIES` word's, or both under one name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub account: String,
    /// The address book's URL.
    pub book: String,
    /// The URL of each person in it.
    pub members: Vec<String>,
    /// The URL and version of each group card that holds it, as read.
    pub cards: Vec<(String, String)>,
}

#[derive(Default)]
pub struct Backend {
    state: Mutex<State>,
}

/// A rename that stopped half way.
struct Renaming {
    book: String,
    old: String,
    new: String,
    /// The URL of everyone and every group card that was moved under the new name, or may have been.
    moved: Vec<String>,
}

impl Renaming {
    fn is(&self, book: &str, old: &str, new: &str) -> bool {
        self.book == book && self.old == old && self.new == new
    }
}

#[derive(Default)]
struct State {
    /// Every card of every book, group cards among the people.
    books: Vec<Book>,
    /// How reading each account went; its books are those above.
    sources: Vec<Source>,
    /// (book, name) of each group that nobody is in and no card holds: a `CATEGORIES` word has nowhere else to be.
    empty: Vec<(String, String)>,
    /// Each rename that stopped half way, which may be tried again.
    renaming: Vec<Renaming>,
    /// Set by a test whose server needs no accounts service: its address.
    #[cfg(test)]
    stand_in: Option<String>,
    /// How many writes have been taken in, and the number of the last one into each book.
    writes: u64,
    written: HashMap<String, u64>,
}

const CARD: &str = "text/vcard; charset=utf-8";
const GONE: &str = "that contact is no longer there";
const NO_GROUP: &str = "that group is no longer there";

fn credentials(account: &Account) -> Result<Auth, String> {
    async_io::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| format!("the session bus: {err}"))?;
        let accounts = AccountsProxy::new(&connection)
            .await
            .map_err(|err| format!("the accounts service: {err}"))?;
        let (kind, user, secret) = accounts
            .credentials(&account.id)
            .await
            .map_err(|err| format!("{}: {err}", account.name))?;
        Ok(if kind == "oauth" {
            Auth::Bearer(secret)
        } else {
            Auth::Basic {
                user,
                password: secret,
            }
        })
    })
}

/// Asks the accounts service to unlock the keyring (its own password prompt), for the Unlock button.
pub fn unlock() -> Result<(), String> {
    async_io::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| format!("the session bus: {err}"))?;
        AccountsProxy::new(&connection)
            .await
            .map_err(|err| format!("the accounts service: {err}"))?
            .unlock()
            .await
            .map_err(|err| format!("the accounts service: {err}"))
    })
}

/// Calls `changed` each time the accounts service says its accounts changed: one added in Settings shows here.
pub async fn follow_accounts(mut changed: impl FnMut()) {
    let listen = async {
        let connection = zbus::Connection::session().await?;
        AccountsProxy::new(&connection)
            .await?
            .receive_accounts_changed()
            .await
    };
    match listen.await {
        Ok(mut changes) => {
            while changes.next().await.is_some() {
                changed();
            }
        }
        Err(err) => eprintln!("contacts: not following the accounts: {err}"),
    }
}

fn accounts() -> Result<Vec<Account>, String> {
    async_io::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| format!("the session bus: {err}"))?;
        let accounts = AccountsProxy::new(&connection)
            .await
            .map_err(|err| format!("the accounts service: {err}"))?;
        let text = accounts
            .list()
            .await
            .map_err(|err| format!("the accounts service: {err}"))?;
        serde_json::from_str(&text).map_err(|err| format!("the accounts list: {err}"))
    })
}

fn account(id: &str) -> Result<Account, String> {
    accounts()?
        .into_iter()
        .find(|account| account.id == id)
        .ok_or_else(|| format!("no account called “{id}”"))
}

impl Backend {
    /// Every address book and the people in it.
    pub fn snapshot(&self) -> Vec<Book> {
        let mut books = self.with(|state| state.books.clone());
        for book in &mut books {
            book.contacts.retain(|stored| !stored.contact.is_group());
        }
        books
    }

    /// Every account that was asked for its address books, and how that went.
    #[allow(dead_code)] // for the opening page, C-07
    pub fn books(&self) -> Vec<Source> {
        self.with(|state| {
            let mut sources = state.sources.clone();
            for source in &mut sources {
                source.books = (state.books.iter())
                    .filter(|book| book.account == source.account)
                    .map(|book| (book.url.clone(), book.name.clone()))
                    .collect();
            }
            sources.sort_by(|a, b| a.account_name.cmp(&b.account_name));
            sources
        })
    }

    fn with<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(
            &mut self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    /// Fetches every address book of every account that has one. One account failing doesn't stop the rest; the
    /// failures come back as text, and what was fetched earlier for that account stays.
    pub fn refresh(&self) -> Vec<String> {
        match accounts() {
            Ok(accounts) => self.refresh_with(&accounts, |account| {
                Ok(Dav::new(credentials(account)?, &account.carddav))
            }),
            Err(why) => vec![why],
        }
    }

    fn refresh_with(
        &self,
        accounts: &[Account],
        dav: impl Fn(&Account) -> Result<Dav, String>,
    ) -> Vec<String> {
        let mut fresh = Vec::new();
        for account in accounts
            .iter()
            .filter(|account| !account.carddav.is_empty())
        {
            // Before the read begins: a write from here on may not be in what it brings.
            let begun = self.with(|state| state.writes);
            // Books found under a home set, not the address itself taken for one.
            let listed = self.with(|state| {
                let mut books = state.books.iter();
                books.any(|book| book.account == account.id && book.url != account.carddav)
            });
            let read = dav(account).and_then(|dav| fetch(&dav, account, listed));
            fresh.push((account, read, begun));
        }
        let mut problems = Vec::new();
        self.with(|state| {
            let known = |id: &str| fresh.iter().any(|(account, ..)| account.id == id);
            state.books.retain(|book| known(&book.account));
            state.sources.retain(|source| known(&source.account));
            for (account, read, begun) in fresh {
                // Written to while it was read: what is held stays, as it is the newer, until the next read.
                let overtaken = state.books.iter().any(|book| {
                    let written = state.written.get(&book.url);
                    book.account == account.id && written.is_some_and(|&at| at > begun)
                });
                let at = state
                    .sources
                    .iter()
                    .position(|source| source.account == account.id);
                let at = at.unwrap_or_else(|| {
                    state.sources.push(Source {
                        account: account.id.clone(),
                        ..Source::default()
                    });
                    state.sources.len() - 1
                });
                let source = &mut state.sources[at];
                source.account_name.clone_from(&account.name);
                match read {
                    Ok(books) => {
                        source.failure = None;
                        if !overtaken {
                            source.at = Some(SystemTime::now());
                            state.books.retain(|book| book.account != account.id);
                            state.books.extend(books);
                        }
                    }
                    Err(why) => {
                        problems.push(why.clone());
                        source.failure = Some(why);
                    }
                }
            }
            state.books.sort_by(|a, b| {
                a.account_name
                    .cmp(&b.account_name)
                    .then(a.name.cmp(&b.name))
            });
        });
        problems
    }

    fn dav_for(&self, account_id: &str) -> Result<Dav, String> {
        Ok(self.reach(account_id)?.0)
    }

    /// The server of the account, and which service it is.
    fn reach(&self, account_id: &str) -> Result<(Dav, String), String> {
        #[cfg(test)]
        if let Some(server) = self.with(|state| state.stand_in.clone()) {
            return Ok((tests::dav(&server), "generic".to_owned()));
        }
        let account = account(account_id)?;
        let dav = Dav::new(credentials(&account)?, &account.carddav);
        Ok((dav, account.provider))
    }

    /// The person at `resource`; of a file that holds several, the one called `uid`. Never a group card.
    fn stored(&self, resource: &str, uid: Option<&str>) -> Result<(Book, Stored), String> {
        self.snapshot()
            .into_iter()
            .find_map(|book| {
                let stored = book.contacts.iter().find(|stored| {
                    stored.url == resource && uid.is_none_or(|uid| stored.contact.uid == uid)
                })?;
                let stored = stored.clone();
                Some((book, stored))
            })
            .ok_or_else(|| GONE.to_owned())
    }

    /// The cards of the file at `url` as last read, with their book and the version they are.
    fn resource(&self, url: &str) -> Result<(String, String, Vec<Contact>), String> {
        self.with(|state| {
            state.books.iter().find_map(|book| {
                let mut held = book.contacts.iter().filter(|stored| stored.url == url);
                let first = held.next()?;
                let cards = std::iter::once(first).chain(held);
                let cards = cards.map(|stored| stored.contact.clone()).collect();
                Some((book.url.clone(), first.etag.clone(), cards))
            })
        })
        .ok_or_else(|| GONE.to_owned())
    }

    /// Writes `cards` as the file at `url`, over the version `etag` and no other.
    fn save(
        &self,
        dav: &Dav,
        url: &str,
        book_url: &str,
        etag: &str,
        cards: Vec<Contact>,
    ) -> Result<(), String> {
        let data: String = cards.iter().map(vcard::write).collect();
        let etag = dav.put(url, &data, CARD, Some(etag))?;
        let unknown = etag.is_empty();
        self.hold_resource(book_url, url, &etag, cards);
        if unknown {
            self.reload(dav, book_url);
        }
        Ok(())
    }

    /// Puts `cards` in the place of what is held of the file at `url`.
    fn hold_resource(&self, book_url: &str, url: &str, etag: &str, cards: Vec<Contact>) {
        self.with(|state| {
            state.writes += 1;
            state.written.insert(book_url.to_owned(), state.writes);
            let Some(book) = state.books.iter_mut().find(|book| book.url == book_url) else {
                return;
            };
            let at = book.contacts.iter().position(|stored| stored.url == url);
            book.contacts.retain(|stored| stored.url != url);
            let at = at.unwrap_or(book.contacts.len());
            let cards = cards.into_iter().map(|contact| Stored {
                url: url.to_owned(),
                etag: etag.to_owned(),
                contact,
            });
            book.contacts.splice(at..at, cards);
        });
    }

    /// Reads one book again, for a server that doesn't say what version a write made. A failure leaves what is
    /// held, and the next write over it is refused.
    fn reload(&self, dav: &Dav, book_url: &str) {
        if let Ok(contacts) = read_book(dav, book_url) {
            self.with(|state| {
                if let Some(book) = state.books.iter_mut().find(|book| book.url == book_url) {
                    book.contacts = contacts;
                }
            });
        }
    }

    /// Adds `contact` to the address book at `book_url`; its UID names the file, so it never replaces another.
    pub fn create(&self, account_id: &str, book_url: &str, contact: Contact) -> Result<(), String> {
        self.create_with(&self.dav_for(account_id)?, book_url, contact)
    }

    fn create_with(&self, dav: &Dav, book_url: &str, contact: Contact) -> Result<(), String> {
        let url = format!("{}/{}.vcf", book_url.trim_end_matches('/'), contact.uid);
        let etag = dav.put(&url, &vcard::write(&contact), CARD, None)?;
        let unknown = etag.is_empty();
        self.hold_resource(book_url, &url, &etag, vec![contact]);
        if unknown {
            self.reload(dav, book_url);
        }
        Ok(())
    }

    /// Replaces the contact at `resource`, keeping the lines the editor doesn't show (photo, further addresses).
    /// `opened_etag` is the version the editor was opened on: it is what the server is asked to replace, and if a
    /// refresh has since brought a different one, nothing is written.
    pub fn update(
        &self,
        resource: &str,
        opened_etag: &str,
        contact: Contact,
    ) -> Result<(), String> {
        let (book, _) = self.stored(resource, None)?;
        self.update_with(
            &self.dav_for(&book.account)?,
            resource,
            opened_etag,
            contact,
        )
    }

    fn update_with(
        &self,
        dav: &Dav,
        resource: &str,
        opened_etag: &str,
        contact: Contact,
    ) -> Result<(), String> {
        let (book, etag, mut cards) = self.resource(resource)?;
        let mut same = cards
            .iter_mut()
            .filter(|card| !card.is_group() && (card.uid == contact.uid || contact.uid.is_empty()));
        let (Some(card), None) = (same.next(), same.next()) else {
            return Err(GONE.to_owned());
        };
        let stored = Stored {
            url: resource.to_owned(),
            etag,
            contact: card.clone(),
        };
        *card = prepare_update(&stored, opened_etag, contact)?;
        self.save(dav, resource, &book, opened_etag, cards)
    }

    /// Deletes the person at `resource` as last read, for a caller that was shown no version of them.
    pub fn delete(&self, resource: &str) -> Result<(), String> {
        let (_, stored) = self.stored(resource, None)?;
        self.delete_shown(resource, &stored.etag)
    }

    /// Deletes the person at `resource` in the version `shown_etag`, the one that was shown and asked about: a sync
    /// that has brought another since is not gone over.
    pub fn delete_shown(&self, resource: &str, shown_etag: &str) -> Result<(), String> {
        let (book, _) = self.shown(resource, shown_etag)?;
        self.delete_with(&self.dav_for(&book.account)?, resource, shown_etag)
    }

    fn shown(&self, resource: &str, etag: &str) -> Result<(Book, Stored), String> {
        let (book, stored) = self.stored(resource, None)?;
        if stored.etag != etag {
            return Err(CHANGED.to_owned());
        }
        Ok((book, stored))
    }

    fn delete_with(&self, dav: &Dav, resource: &str, shown_etag: &str) -> Result<(), String> {
        // Looked at again: finding the account and its password takes long enough for a sync to land.
        let (book, _) = self.shown(resource, shown_etag)?;
        if self.resource(resource)?.2.len() > 1 {
            return Err("this file on the server holds more than this contact".to_owned());
        }
        dav.delete(resource, shown_etag)?;
        self.hold_resource(&book.url, resource, "", Vec::new());
        Ok(())
    }

    /// The groups of every book, in the books' order and then by name.
    pub fn groups(&self) -> Vec<Group> {
        self.with(|state| {
            let mut groups = Vec::new();
            for book in &state.books {
                let mut held: Vec<Group> = Vec::new();
                let mut join = |name: &str, member: Option<&str>| {
                    let at = held.iter().position(|group| group.name == name);
                    let at = at.unwrap_or_else(|| {
                        held.push(Group {
                            name: name.to_owned(),
                            account: book.account.clone(),
                            book: book.url.clone(),
                            members: Vec::new(),
                            cards: Vec::new(),
                        });
                        held.len() - 1
                    });
                    let members = &mut held[at].members;
                    if let Some(member) = member
                        && !members.iter().any(|other| other == member)
                    {
                        members.push(member.to_owned());
                    }
                };
                for stored in &book.contacts {
                    let card = &stored.contact;
                    if !card.is_group() {
                        for word in card.categories() {
                            join(&word, Some(&stored.url));
                        }
                    } else if !card.name.is_empty() {
                        join(&card.name, None);
                        for person in &book.contacts {
                            let uid = &person.contact.uid;
                            if !uid.is_empty() && !person.contact.is_group() && card.has_member(uid)
                            {
                                join(&card.name, Some(&person.url));
                            }
                        }
                    }
                }
                for (url, name) in &state.empty {
                    if *url == book.url {
                        join(name, None);
                    }
                }
                for stored in book
                    .contacts
                    .iter()
                    .filter(|stored| stored.contact.is_group())
                {
                    let named = held
                        .iter_mut()
                        .find(|group| group.name == stored.contact.name);
                    if let Some(group) = named {
                        group.cards.push((stored.url.clone(), stored.etag.clone()));
                    }
                }
                held.sort_by_key(|group| group.name.to_lowercase());
                groups.append(&mut held);
            }
            groups
        })
    }

    /// Whether `book` has a group called `name`, whatever its letters' case, other than `but`.
    fn has_group(&self, book: &str, name: &str, but: &str) -> bool {
        let name = name.to_lowercase();
        self.groups().iter().any(|group| {
            group.book == book && group.name != but && group.name.to_lowercase() == name
        })
    }

    /// The group called `name` in the book at `book`, as it is held now.
    fn find_group(&self, book: &str, name: &str) -> Option<Group> {
        self.groups()
            .into_iter()
            .find(|group| group.book == book && group.name == name)
    }

    /// What `shown` is now: the group of its name, or else the one its cards are in, when it was renamed elsewhere.
    fn as_now(&self, shown: &Group) -> Option<Group> {
        self.find_group(&shown.book, &shown.name).or_else(|| {
            let same = |url: &String| shown.cards.iter().any(|(was, _)| was == url);
            let mut holding = self
                .groups()
                .into_iter()
                .filter(|now| now.book == shown.book && now.cards.iter().any(|(url, _)| same(url)));
            // Its cards parted ways: there is no saying which of them was meant.
            holding.next().filter(|_| holding.next().is_none())
        })
    }

    /// The URL of each group card `group` has.
    fn group_cards(&self, group: &Group) -> Vec<String> {
        self.with(|state| {
            (state.books.iter())
                .filter(|book| book.url == group.book)
                .flat_map(|book| &book.contacts)
                .filter(|stored| stored.contact.is_group() && stored.contact.name == group.name)
                .map(|stored| stored.url.clone())
                .collect()
        })
    }

    /// The URL and title of each person whose `CATEGORIES` put them in `group`.
    fn categorised(&self, group: &Group) -> Vec<(String, String)> {
        (self.snapshot().iter())
            .filter(|book| book.url == group.book)
            .flat_map(|book| &book.contacts)
            .filter(|stored| stored.contact.categories().contains(&group.name))
            .map(|stored| (stored.url.clone(), logic::title(&stored.contact)))
            .collect()
    }

    /// Writes the file at `url` again with `change` made to its cards, unless that changes nothing.
    fn change(&self, dav: &Dav, url: &str, change: impl Fn(&mut Contact)) -> Result<(), String> {
        let (book, etag, old) = self.resource(url)?;
        let mut cards = old.clone();
        cards.iter_mut().for_each(change);
        if cards == old {
            return Ok(());
        }
        self.save(dav, url, &book, &etag, cards)
    }

    /// Takes the word `name` out of each person's `CATEGORIES`, or puts `new` in its place. Gives the URL of each
    /// person it did that for, or may have, and `Err` names those it couldn't do it for, and says why.
    fn recategorise(
        &self,
        dav: &Dav,
        group: &Group,
        new: Option<&str>,
    ) -> (Vec<String>, Result<(), String>) {
        let mut missed = Missed::default();
        let mut reached = Vec::new();
        for (url, title) in self.categorised(group) {
            let done = self.change(dav, &url, |card| {
                if !card.is_group()
                    && card.remove_category(&group.name)
                    && let Some(new) = new
                {
                    card.add_category(new);
                }
            });
            if done
                .as_ref()
                .err()
                .is_none_or(|why| logic::answer_lost(why))
            {
                reached.push(url);
            }
            if let Err(why) = done {
                missed.note(title, &why);
            }
        }
        (reached, missed.said(&format!("still in “{}”", group.name)))
    }

    /// Makes an empty group called `name` in the book at `book_url`: as a card where the book has group cards,
    /// as a word of `CATEGORIES` where it has those, and in a book with no groups yet as a card for iCloud.
    pub fn create_group(
        &self,
        account_id: &str,
        book_url: &str,
        name: &str,
    ) -> Result<Group, String> {
        let (dav, provider) = self.reach(account_id)?;
        self.create_group_with(&dav, account_id, book_url, name, &provider)
    }

    fn create_group_with(
        &self,
        dav: &Dav,
        account: &str,
        book_url: &str,
        name: &str,
        provider: &str,
    ) -> Result<Group, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a group needs a name".to_owned());
        }
        if self.has_group(book_url, name, "") {
            return Err(format!("there is already a group called “{name}”"));
        }
        let (like, categories) = self.with(|state| {
            let cards = || {
                (state.books.iter())
                    .filter(|book| book.url == book_url)
                    .flat_map(|book| &book.contacts)
                    .map(|stored| &stored.contact)
            };
            (
                cards().find(|card| card.is_group()).cloned(),
                cards().any(|card| !card.categories().is_empty()),
            )
        });
        if like.is_some() || (!categories && provider == "icloud") {
            let card = Contact::group(&crate::editor::new_uid(), name, like.as_ref());
            self.create_with(dav, book_url, card)?;
        } else {
            self.keep_empty(book_url, name);
        }
        Ok(self.find_group(book_url, name).unwrap_or_else(|| Group {
            name: name.to_owned(),
            account: account.to_owned(),
            book: book_url.to_owned(),
            members: Vec::new(),
            cards: Vec::new(),
        }))
    }

    fn keep_empty(&self, book: &str, name: &str) {
        let group = (book.to_owned(), name.to_owned());
        self.with(|state| {
            if !state.empty.contains(&group) {
                state.empty.push(group);
            }
        });
    }

    /// Renames `group`. A rename that stops half way says who is still under the old name, and can be tried again.
    pub fn rename_group(&self, group: &Group, name: &str) -> Result<(), String> {
        self.rename_group_with(&self.dav_for(&group.account)?, group, name)
    }

    fn rename_group_with(&self, dav: &Dav, shown: &Group, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a group needs a name".to_owned());
        }
        let found = self.as_now(shown);
        let old = found
            .as_ref()
            .map_or(&shown.name, |group| &group.name)
            .clone();
        // Renamed so already, here or elsewhere.
        if name == old {
            return Ok(());
        }
        let (book, lower) = (&shown.book, name.to_lowercase());
        let started = self.with(|state| {
            let mut renaming = state.renaming.iter();
            let started = renaming.find(|one| one.is(book, &old, name));
            started.map(|one| one.moved.clone())
        });
        // A try again may find the new name taken, but only by what an earlier try moved there.
        let ours = |url: &String| started.as_ref().is_some_and(|moved| moved.contains(url));
        let taken = self.groups().iter().any(|group| {
            group.book == *book
                && group.name != old
                && group.name.to_lowercase() == lower
                && !(started.is_some()
                    && group.members.iter().all(ours)
                    && group.cards.iter().all(|(url, _)| ours(url)))
        });
        let Some(group) = &found else {
            // Everything had moved and only the answers were lost.
            return if started.is_some() && !taken && self.has_group(book, name, "") {
                self.with(|state| state.renaming.retain(|one| !one.is(book, &old, name)));
                Ok(())
            } else {
                Err(NO_GROUP.to_owned())
            };
        };
        if taken {
            return Err(format!("there is already a group called “{name}”"));
        }
        let cards = self.group_cards(group);
        let (mut moved, done) = self.recategorise(dav, group, Some(name));
        let done = done.and_then(|()| {
            for url in cards {
                let renamed = self.change(dav, &url, |card| {
                    if card.is_group() && card.name == group.name {
                        card.name_group(name);
                    }
                });
                if renamed
                    .as_ref()
                    .err()
                    .is_none_or(|why| logic::answer_lost(why))
                {
                    moved.push(url);
                }
                renamed.map_err(|why| {
                    if moved.is_empty() {
                        why
                    } else {
                        let why = logic::reason(&why);
                        logic::sentence(&format!("not all of “{old}” was renamed: {why}"))
                    }
                })?;
            }
            Ok(())
        });
        self.with(|state| {
            moved.extend(started.into_iter().flatten());
            state.renaming.retain(|one| !one.is(book, &old, name));
            if done.is_ok() {
                for (held, empty) in &mut state.empty {
                    if held == book && *empty == old {
                        name.clone_into(empty);
                    }
                }
            } else if !moved.is_empty() {
                state.renaming.push(Renaming {
                    book: book.clone(),
                    old: old.clone(),
                    new: name.to_owned(),
                    moved,
                });
            }
        });
        done
    }

    /// Deletes `shown`'s group as it was shown, and no person: a group card goes, and a `CATEGORIES` word comes off
    /// each person. If it has gained anyone or its card has changed since, nothing is written. If the word can't come
    /// off them all, the group stays and `Err` says who is still in it.
    pub fn delete_group(&self, shown: &Group) -> Result<(), String> {
        self.delete_group_with(&self.dav_for(&shown.account)?, shown)
    }

    fn delete_group_with(&self, dav: &Dav, shown: &Group) -> Result<(), String> {
        // Looked at here: finding the account and its password takes long enough for a sync to land.
        self.as_shown(shown)?;
        // The cards first: one that was changed elsewhere refuses, with the group still whole.
        let ours = |card: &Contact| card.is_group() && card.name == shown.name;
        let mut gone = false;
        for (url, version) in &shown.cards {
            // One that is not held has gone already.
            let Ok((book, _, mut cards)) = self.resource(url) else {
                continue;
            };
            let before = cards.len();
            cards.retain(|card| !ours(card));
            if cards.len() == before {
                continue;
            }
            let done = if cards.is_empty() {
                dav.delete(url, version)
                    .map(|()| self.hold_resource(&book, url, "", cards))
            } else {
                self.save(dav, url, &book, version, cards)
            };
            done.map_err(|why| {
                if gone {
                    let why = logic::reason(&why);
                    logic::sentence(&format!("not all of “{}” was deleted: {why}", shown.name))
                } else {
                    why
                }
            })?;
            gone = true;
        }
        self.recategorise(dav, shown, None).1?;
        self.with(|state| {
            state
                .empty
                .retain(|(book, name)| *book != shown.book || *name != shown.name)
        });
        Ok(())
    }

    /// `Err(CHANGED)` if there is more of the group now than was shown, or a card of it has changed: whoever asked
    /// for it to go has not seen that.
    fn as_shown(&self, shown: &Group) -> Result<(), String> {
        let more = self
            .find_group(&shown.book, &shown.name)
            .is_some_and(|now| {
                !now.members.iter().all(|one| shown.members.contains(one))
                    || !now.cards.iter().all(|card| shown.cards.contains(card))
            });
        let changed = shown.cards.iter().any(|(url, version)| {
            self.resource(url)
                .is_ok_and(|(_, held, _)| held != *version)
        });
        if more || changed {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }

    /// Puts the person at `resource` in `group`, in the form the group has.
    pub fn add_to_group(&self, group: &Group, resource: &str) -> Result<(), String> {
        self.add_to_group_with(&self.dav_for(&group.account)?, group, resource)
    }

    fn add_to_group_with(&self, dav: &Dav, group: &Group, resource: &str) -> Result<(), String> {
        let (book, stored) = self.stored(resource, None)?;
        if book.url != group.book {
            return Err("that contact is in another address book".to_owned());
        }
        // Deleted since it was offered: a word on a person must not bring it back.
        if self.find_group(&group.book, &group.name).is_none() {
            return Err(NO_GROUP.to_owned());
        }
        let Some(card) = self.group_cards(group).into_iter().next() else {
            return self.change(dav, resource, |card| {
                if !card.is_group() {
                    card.add_category(&group.name);
                }
            });
        };
        let uid = stored.contact.uid;
        if uid.is_empty() {
            return Err("that contact has no ID for the group to list".to_owned());
        }
        self.change(dav, &card, |card| {
            if card.is_group() && card.name == group.name {
                card.add_member(&uid);
            }
        })
    }

    /// Puts each of `people` in `group`. `Err` names those who couldn't be, and says why of the first.
    pub fn add_people(&self, group: &Group, people: &[String]) -> Result<(), String> {
        self.add_people_with(&self.dav_for(&group.account)?, group, people)
    }

    fn add_people_with(&self, dav: &Dav, group: &Group, people: &[String]) -> Result<(), String> {
        let mut missed = Missed::default();
        for url in people {
            if let Err(why) = self.add_to_group_with(dav, group, url) {
                let name = self.stored(url, None).map_or_else(
                    |_| "someone no longer there".to_owned(),
                    |(_, stored)| logic::title(&stored.contact),
                );
                missed.note(name, &why);
            }
        }
        missed.said("not added")
    }

    /// Puts the person at `resource` in each of `join` and takes them out of each of `leave`, all of their own
    /// address book. Each group is tried: `Err` names every one that couldn't be changed, and says why.
    pub fn regroup(&self, resource: &str, join: &[Group], leave: &[Group]) -> Result<(), String> {
        let Some(group) = join.iter().chain(leave).next() else {
            return Ok(());
        };
        self.regroup_with(&self.dav_for(&group.account)?, resource, join, leave)
    }

    fn regroup_with(
        &self,
        dav: &Dav,
        resource: &str,
        join: &[Group],
        leave: &[Group],
    ) -> Result<(), String> {
        let mut failed = Vec::new();
        let mut note = |group: &Group, not: &str, why: &str| {
            let maybe = if logic::answer_lost(why) {
                "maybe "
            } else {
                ""
            };
            let said = format!("{maybe}{not} “{}”: {}", group.name, logic::reason(why));
            failed.push(logic::sentence(&said));
        };
        for group in join {
            if let Err(why) = self.add_to_group_with(dav, group, resource) {
                note(group, "not in", &why);
            }
        }
        for group in leave {
            if let Err(why) = self.remove_from_group_with(dav, group, resource) {
                note(group, "still in", &why);
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(failed.join(" "))
        }
    }

    /// Takes the person at `resource` out of `group`, whichever way they are in it.
    fn remove_from_group_with(
        &self,
        dav: &Dav,
        shown: &Group,
        resource: &str,
    ) -> Result<(), String> {
        let (_, stored) = self.stored(resource, None)?;
        let Some(group) = &self.as_now(shown) else {
            // Deleted since it was offered: nobody is in it, and it must not come back empty. A card that is
            // still there may hold them yet.
            if shown
                .cards
                .iter()
                .any(|(url, _)| self.resource(url).is_ok())
            {
                return Err(NO_GROUP.to_owned());
            }
            return Ok(());
        };
        let uid = stored.contact.uid;
        let cards = self.group_cards(group);
        for url in &cards {
            self.change(dav, url, |card| {
                if card.is_group() && card.name == group.name && !uid.is_empty() {
                    card.remove_member(&uid);
                }
            })?;
        }
        self.change(dav, resource, |card| {
            if !card.is_group() {
                card.remove_category(&group.name);
            }
        })?;
        if cards.is_empty() && self.categorised(group).is_empty() {
            self.keep_empty(&group.book, &group.name);
        }
        Ok(())
    }
}

/// Who a change didn't reach: those refused, with why the first of them was, and those whose answer was lost.
#[derive(Default)]
struct Missed {
    refused: Vec<String>,
    refusal: String,
    lost: Vec<String>,
    silence: String,
}

impl Missed {
    fn note(&mut self, name: String, why: &str) {
        let (names, first) = if logic::answer_lost(why) {
            (&mut self.lost, &mut self.silence)
        } else {
            (&mut self.refused, &mut self.refusal)
        };
        if names.is_empty() {
            *first = logic::reason(why);
        }
        names.push(name);
    }

    /// `Ok` if nobody was missed; else the names, headed by `what` didn't happen to them.
    fn said(self, what: &str) -> Result<(), String> {
        let lost = format!("maybe {what}");
        let said: Vec<String> = [
            (what, self.refused, self.refusal),
            (&lost, self.lost, self.silence),
        ]
        .into_iter()
        .filter(|(_, names, _)| !names.is_empty())
        .map(|(what, names, why)| {
            let head = logic::sentence(&format!("{what}: {}", names.join(", ")));
            format!("{head} {}", logic::sentence(&why))
        })
        .collect();
        if said.is_empty() {
            Ok(())
        } else {
            Err(said.join(" "))
        }
    }
}

/// What the editor's contact becomes as an edit of what is `stored` now, or why nothing may be written: the
/// copy here is not the version the editor opened (a refresh, or another device, changed it since).
fn prepare_update(
    stored: &Stored,
    opened_etag: &str,
    mut contact: Contact,
) -> Result<Contact, String> {
    if stored.etag != opened_etag {
        return Err(CHANGED.to_owned());
    }
    contact.carry_over(&stored.contact);
    Ok(contact)
}

/// What Save says when the contact changed after the editor was opened.
pub const CHANGED: &str = "Changed since you opened it. Refresh and try again.";

fn fetch(dav: &Dav, account: &Account, listed: bool) -> Result<Vec<Book>, String> {
    let named = |why: String| format!("{}: {why}", account.name);
    let (mut collections, unlisted) = match dav.discover(&account.carddav) {
        Ok(Some(collections)) => (collections, None),
        // Where there were books, a server that stops saying where they are hasn't emptied them.
        Ok(None) if listed => {
            let why = "the server didn’t say where the address books are";
            (Vec::new(), Some(why.to_owned()))
        }
        Ok(None) => (Vec::new(), None),
        Err(why) => (Vec::new(), Some(why)),
    };
    // A server address that is itself an address book has nothing to discover.
    if collections.is_empty() {
        collections.push(Collection {
            url: account.carddav.clone(),
            name: account.name.clone(),
        });
    }
    let mut books = Vec::new();
    for collection in collections {
        let contacts = read_book(dav, &collection.url)
            .map_err(|why| named(unlisted.clone().unwrap_or(why)))?;
        books.push(Book {
            account: account.id.clone(),
            account_name: account.name.clone(),
            url: collection.url,
            name: collection.name,
            contacts,
        });
    }
    // Nothing at an address that couldn't be listed is not an empty address book.
    match unlisted {
        Some(why) if books.iter().all(|book| book.contacts.is_empty()) => Err(named(why)),
        _ => Ok(books),
    }
}

fn read_book(dav: &Dav, url: &str) -> Result<Vec<Stored>, String> {
    let resources = dav.contacts(url)?;
    Ok(resources
        .into_iter()
        .flat_map(|resource| {
            vcard::parse(&resource.data)
                .into_iter()
                .map(move |contact| Stored {
                    url: resource.url.clone(),
                    etag: resource.etag.clone(),
                    contact,
                })
        })
        .collect())
}

#[cfg(test)]
impl Backend {
    /// Writes go to a test's own server at `server`, with no accounts service to ask.
    pub fn stand_in(&self, server: String) {
        self.with(|state| state.stand_in = Some(server));
    }

    /// Stands in for a fetch: the window's tests show these books.
    pub fn hold(&self, books: Vec<Book>) {
        self.with(|state| state.books = books);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use std::collections::{BTreeMap, BTreeSet};
    use std::io::{Read, Write};
    use std::sync::Arc;

    /// A CardDAV server on 127.0.0.1 that keeps what it is sent and honours `If-Match` and `If-None-Match`.
    #[derive(Default)]
    struct Served {
        /// Path to (version, card).
        files: BTreeMap<String, (u32, String)>,
        /// `"PUT /a/book/x.vcf"`: what to answer 500 to.
        failing: BTreeSet<String>,
        /// Those to do and then hang up on, without a word.
        losing: BTreeSet<String>,
        /// Each write asked for: method, path, condition.
        writes: Vec<String>,
        /// Answers the home-set question with a 207 that has none.
        homeless: bool,
    }

    #[derive(Clone)]
    pub(crate) struct Server {
        port: u16,
        served: Arc<Mutex<Served>>,
    }

    fn escaped(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('\r', "&#13;")
    }

    fn multistatus(responses: &[(String, String)]) -> String {
        let responses: String = responses
            .iter()
            .map(|(href, props)| format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"))
            .collect();
        format!(
            "<d:multistatus xmlns:d=\"DAV:\" xmlns:a=\"urn:ietf:params:xml:ns:carddav\">{responses}</d:multistatus>"
        )
    }

    impl Served {
        /// (status, ETag, body) for one request. Each account has one book: `/<account>/book/`.
        fn answer(
            &mut self,
            method: &str,
            path: &str,
            head: &str,
            body: &str,
        ) -> (u16, String, String) {
            if self.failing.contains(&format!("{method} {path}")) {
                return (500, String::new(), "broken".into());
            }
            let header = |name: &str| {
                head.lines()
                    .find_map(|line| line.strip_prefix(name))
                    .map(|value| {
                        value
                            .trim_start_matches(':')
                            .trim()
                            .trim_matches('"')
                            .to_owned()
                    })
            };
            let account = path.split('/').nth(1).unwrap_or_default().to_owned();
            match method {
                "PROPFIND" => {
                    let responses = if body.contains("current-user-principal") {
                        vec![(
                            path.to_owned(),
                            format!(
                                "<d:current-user-principal><d:href>/{account}/</d:href></d:current-user-principal>"
                            ),
                        )]
                    } else if body.contains("addressbook-home-set") && self.homeless {
                        vec![(path.to_owned(), String::new())]
                    } else if body.contains("addressbook-home-set") {
                        vec![(
                            path.to_owned(),
                            format!(
                                "<a:addressbook-home-set><d:href>/{account}/</d:href></a:addressbook-home-set>"
                            ),
                        )]
                    } else {
                        vec![(format!("/{account}/book/"), "<d:resourcetype><a:addressbook/></d:resourcetype><d:displayname>Contacts</d:displayname>".to_owned())]
                    };
                    (207, String::new(), multistatus(&responses))
                }
                "REPORT" => {
                    let responses: Vec<(String, String)> = self
                        .files
                        .iter()
                        .filter(|(file, _)| path.ends_with("/book/") && file.starts_with(path))
                        .map(|(file, (version, card))| (file.clone(), format!("<d:getetag>\"{version}\"</d:getetag><a:address-data>{}</a:address-data>", escaped(card))))
                        .collect();
                    (207, String::new(), multistatus(&responses))
                }
                "PUT" | "DELETE" => {
                    let expected = header("If-Match");
                    let new = header("If-None-Match").is_some();
                    self.writes.push(format!(
                        "{method} {path} {}",
                        expected.clone().unwrap_or_else(|| "new".into())
                    ));
                    let now = self.files.get(path).map(|(version, _)| *version);
                    let allowed = match expected {
                        Some(expected) => now.is_some_and(|now| now.to_string() == expected),
                        None => new && now.is_none(),
                    };
                    if !allowed {
                        return (412, String::new(), String::new());
                    }
                    if method == "DELETE" {
                        self.files.remove(path);
                        return (204, String::new(), String::new());
                    }
                    let version = now.unwrap_or(0) + 1;
                    self.files
                        .insert(path.to_owned(), (version, body.to_owned()));
                    (201, format!("\"{version}\""), String::new())
                }
                _ => (405, String::new(), String::new()),
            }
        }
    }

    impl Server {
        pub(crate) fn new(cards: &[(&str, &str)]) -> Self {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let served = Arc::new(Mutex::new(Served::default()));
            for (path, card) in cards {
                let card = format!(
                    "BEGIN:VCARD\r\nVERSION:3.0\r\n{}END:VCARD\r\n",
                    card.replace('\n', "\r\n")
                );
                served
                    .lock()
                    .unwrap()
                    .files
                    .insert((*path).to_owned(), (1, card));
            }
            let held = served.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let mut data = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head, body) = loop {
                        let read = stream.read(&mut chunk).unwrap_or(0);
                        data.extend_from_slice(&chunk[..read]);
                        let text = String::from_utf8_lossy(&data).into_owned();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head
                                .lines()
                                .find_map(|line| {
                                    line.to_ascii_lowercase()
                                        .strip_prefix("content-length:")?
                                        .trim()
                                        .parse::<usize>()
                                        .ok()
                                })
                                .unwrap_or(0);
                            if body.len() >= length {
                                break (head.to_owned(), body.to_owned());
                            }
                        }
                        if read == 0 {
                            break (String::new(), String::new());
                        }
                    };
                    let mut words = head.split_whitespace();
                    let (method, path) = (
                        words.next().unwrap_or_default(),
                        words.next().unwrap_or_default(),
                    );
                    let what = format!("{method} {path}");
                    let lost = held.lock().unwrap().losing.contains(&what);
                    let (status, etag, body) =
                        held.lock().unwrap().answer(method, path, &head, &body);
                    if lost {
                        continue;
                    }
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} X\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
            Server { port, served }
        }

        pub(crate) fn card(&self, path: &str) -> String {
            self.served
                .lock()
                .unwrap()
                .files
                .get(path)
                .map(|(_, card)| card.clone())
                .unwrap_or_default()
        }

        /// Another device saves the card.
        fn touch(&self, path: &str) {
            self.served.lock().unwrap().files.get_mut(path).unwrap().0 += 10;
        }

        /// What a sync brings.
        pub(crate) fn sync(&self, backend: &Backend, accounts: &[&str]) {
            let accounts: Vec<Account> = accounts
                .iter()
                .map(|id| self.account(id, "generic"))
                .collect();
            assert!(
                backend
                    .refresh_with(&accounts, |_| Ok(self.dav()))
                    .is_empty()
            );
        }

        /// Another device adds a line to the card.
        pub(crate) fn add_line(&self, path: &str, line: &str) {
            let mut served = self.served.lock().unwrap();
            let (version, card) = served.files.get_mut(path).unwrap();
            *card = card.replace("END:VCARD", &format!("{line}\r\nEND:VCARD"));
            *version += 10;
        }

        fn fail(&self, what: &str) {
            self.served.lock().unwrap().failing.insert(what.to_owned());
        }

        fn lose(&self, what: &str) {
            self.served.lock().unwrap().losing.insert(what.to_owned());
        }

        fn heal(&self) {
            self.served.lock().unwrap().failing.clear();
        }

        pub(crate) fn writes(&self) -> Vec<String> {
            std::mem::take(&mut self.served.lock().unwrap().writes)
        }

        fn account(&self, id: &str, provider: &str) -> Account {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": id, "provider": provider, "email": format!("alex@{id}.example"),
                "auth": "password", "carddav": format!("http://127.0.0.1:{}/{id}/", self.port),
            }))
            .unwrap()
        }

        pub(crate) fn dav(&self) -> Dav {
            dav(&self.url(""))
        }

        pub(crate) fn url(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }

        /// A backend that has read the accounts named.
        pub(crate) fn read(&self, accounts: &[&str]) -> Backend {
            let backend = Backend::default();
            let accounts: Vec<Account> = accounts
                .iter()
                .map(|id| self.account(id, "generic"))
                .collect();
            assert_eq!(
                backend.refresh_with(&accounts, |_| Ok(self.dav())),
                Vec::<String>::new()
            );
            backend
        }
    }

    pub(super) fn dav(server: &str) -> Dav {
        let auth = Auth::Basic {
            user: "alex".into(),
            password: "pw".into(),
        };
        Dav::new(auth, server)
    }

    const MAYA: (&str, &str) = (
        "/home/book/maya.vcf",
        "UID:maya\nFN:Maya Castillo\nN:Castillo;Maya;;;\nitem1.EMAIL;type=HOME:maya@coastline.example\nitem1.X-ABLabel:Boat\nADR:;;12 Quay Street;Iligan;;;\nBDAY:--0514\nPHOTO;ENCODING=b:AAAA\nX-CUSTOM:kept\nNOTE:one\nNOTE:two\n",
    );
    const OWEN: (&str, &str) = (
        "/home/book/owen.vcf",
        "UID:owen\nFN:Owen Ellis\nN:Ellis;Owen;;;\nCATEGORIES:Friends\n",
    );
    const NENA: (&str, &str) = (
        "/home/book/nena.vcf",
        "UID:nena\nFN:Nena Garcia\nN:Garcia;Nena;;;\nCATEGORIES:Friends,Family\n",
    );
    const KENJI: (&str, &str) = (
        "/work/book/kenji.vcf",
        "UID:kenji\nFN:Kenji Arai\nN:Arai;Kenji;;;\n",
    );
    const INES: (&str, &str) = (
        "/work/book/ines.vcf",
        "UID:ines\nFN:Ines Bautista\nN:Bautista;Ines;;;\n",
    );
    const TIDE: (&str, &str) = (
        "/work/book/tide.vcf",
        "UID:tide\nFN:Low Tide\nN:Low Tide;;;;\nX-ADDRESSBOOKSERVER-KIND:group\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:ines\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:gone\n",
    );

    fn server() -> Server {
        Server::new(&[MAYA, OWEN, NENA, KENJI, INES, TIDE])
    }

    fn names(backend: &Backend) -> Vec<String> {
        let mut names: Vec<String> = backend
            .snapshot()
            .into_iter()
            .flat_map(|book| book.contacts)
            .map(|stored| stored.contact.name)
            .collect();
        names.sort();
        names
    }

    /// The group called `name` and who is in it, by first name.
    fn group(backend: &Backend, name: &str) -> (Group, Vec<String>) {
        let group = backend
            .groups()
            .into_iter()
            .find(|group| group.name == name)
            .unwrap_or_else(|| panic!("no group {name}"));
        let mut members: Vec<String> = group
            .members
            .iter()
            .map(|url| {
                url.rsplit('/')
                    .next()
                    .unwrap()
                    .trim_end_matches(".vcf")
                    .to_owned()
            })
            .collect();
        members.sort();
        (group, members)
    }

    #[test]
    fn a_home_set_left_out_empties_no_account() {
        let server = server();
        let backend = server.read(&["home"]);
        let held = names(&backend);
        server.served.lock().unwrap().homeless = true;
        let problems =
            backend.refresh_with(&[server.account("home", "generic")], |_| Ok(server.dav()));
        assert_eq!(names(&backend), held);
        assert_eq!(problems.len(), 1, "{problems:?}");
        // With nothing held, the address is taken to be the book, as before.
        let account = server.account("home", "generic");
        let problems = Backend::default().refresh_with(&[account], |_| Ok(server.dav()));
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn group_cards_are_groups_and_not_people() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        assert_eq!(
            names(&backend),
            [
                "Ines Bautista",
                "Kenji Arai",
                "Maya Castillo",
                "Nena Garcia",
                "Owen Ellis"
            ]
        );
        let groups: Vec<String> = backend
            .groups()
            .into_iter()
            .map(|group| group.name)
            .collect();
        assert_eq!(groups, ["Family", "Friends", "Low Tide"]);
        assert_eq!(group(&backend, "Friends").1, ["nena", "owen"]);
        assert_eq!(group(&backend, "Low Tide").1, ["ines"]);
        let tide = server.url(TIDE.0);
        assert!(
            backend.delete_with(&server.dav(), &tide, "1").is_err(),
            "Contacts1 Delete must not reach a group card"
        );
        assert!(server.writes().is_empty());
    }

    #[test]
    fn a_save_keeps_every_line_and_writes_over_the_version_it_read() {
        let server = server();
        let backend = server.read(&["home"]);
        let url = server.url(MAYA.0);
        let edited = logic::build(
            "maya",
            "Maya Castillo",
            "Coastline",
            "maya@coastline.example",
            "",
            "one",
        );
        let before = server.card(MAYA.0);
        backend
            .update_with(&server.dav(), &url, "1", edited.clone())
            .unwrap();
        assert_eq!(server.writes(), [format!("PUT {} 1", MAYA.0)]);
        let after = server.card(MAYA.0);
        for line in before.lines() {
            assert!(
                after.lines().any(|other| other == line),
                "lost {line}: {after}"
            );
        }
        assert!(after.contains("\r\nORG:Coastline\r\n"), "{after}");
        // The next save goes over the version the last one made.
        backend
            .update_with(&server.dav(), &url, "2", edited)
            .unwrap();
        assert_eq!(server.writes(), [format!("PUT {} 2", MAYA.0)]);
    }

    #[test]
    fn a_delete_takes_no_version_that_was_not_shown() {
        let server = server();
        let backend = server.read(&["home"]);
        let shown = backend.stored(&server.url(MAYA.0), None).unwrap().1;
        server.touch(MAYA.0);
        // The sync that lands while the keyring or the token is waited for.
        backend.refresh_with(&[server.account("home", "generic")], |_| Ok(server.dav()));
        let answer = backend.delete_with(&server.dav(), &shown.url, &shown.etag);
        assert_eq!(answer, Err(CHANGED.to_owned()));
        assert!(server.writes().is_empty());
    }

    #[test]
    fn what_is_written_during_a_sync_is_not_undone_by_it() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let accounts = [
            server.account("home", "generic"),
            server.account("work", "generic"),
        ];
        let new = Contact {
            uid: "new".into(),
            name: "New Person".into(),
            ..Contact::default()
        };
        let owen = backend.stored(&server.url(OWEN.0), None).unwrap().1;
        let mut edited = owen.contact;
        edited.name = "Owen Changed".into();
        // Home is read before the writes, which are made while work is on its way.
        backend.refresh_with(&accounts, |account| {
            if account.id == "work" {
                let home = server.url("/home/book/");
                backend
                    .create_with(&server.dav(), &home, new.clone())
                    .unwrap();
                backend
                    .update_with(
                        &server.dav(),
                        &server.url(OWEN.0),
                        &owen.etag,
                        edited.clone(),
                    )
                    .unwrap();
            }
            Ok(server.dav())
        });
        let held = names(&backend);
        assert!(held.contains(&"New Person".to_owned()), "{held:?}");
        assert!(held.contains(&"Owen Changed".to_owned()), "{held:?}");
        // The next sync is not held back by them.
        assert!(
            backend
                .refresh_with(&accounts, |_| Ok(server.dav()))
                .is_empty()
        );
        assert_eq!(names(&backend), held);
    }

    #[test]
    fn a_clash_writes_nothing() {
        let server = server();
        let backend = server.read(&["home"]);
        server.touch(MAYA.0);
        let (url, before) = (server.url(MAYA.0), server.card(MAYA.0));
        let edited = logic::build("maya", "Maya C.", "", "", "", "");
        assert_eq!(
            backend
                .update_with(&server.dav(), &url, "1", edited)
                .unwrap_err(),
            CHANGED
        );
        assert!(backend.delete_with(&server.dav(), &url, "1").is_err());
        assert_eq!(server.card(MAYA.0), before);
        let taken = logic::build("owen", "Someone Else", "", "", "", "");
        assert!(
            backend
                .create_with(&server.dav(), &server.url("/home/book/"), taken)
                .is_err()
        );
        assert!(server.card(OWEN.0).contains("Owen Ellis"));
        assert!(server.writes().iter().any(|write| write.ends_with(" new")));
    }

    #[test]
    fn an_account_that_cannot_be_read_keeps_what_was_read_before() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let accounts = [
            server.account("home", "generic"),
            server.account("work", "generic"),
        ];
        let first = backend.books();
        assert_eq!(
            first
                .iter()
                .map(|source| source.account.as_str())
                .collect::<Vec<_>>(),
            ["home", "work"]
        );
        assert_eq!(
            first[1].books,
            [(server.url("/work/book/"), "Contacts".to_owned())]
        );
        assert!(
            first
                .iter()
                .all(|source| source.at.is_some() && source.failure.is_none())
        );
        server.fail("REPORT /work/book/");
        assert_eq!(
            backend.refresh_with(&accounts, |_| Ok(server.dav())).len(),
            1
        );
        let second = backend.books();
        assert!(
            second[1]
                .failure
                .as_deref()
                .is_some_and(|why| why.contains("500")),
            "{second:?}"
        );
        assert_eq!(
            (second[1].at, &second[1].books),
            (first[1].at, &first[1].books)
        );
        assert!(second[0].failure.is_none());
        assert_eq!(names(&backend).len(), 5);
        // A server whose books can't be listed hasn't none.
        server.heal();
        server.fail("PROPFIND /home/");
        assert_eq!(
            backend.refresh_with(&accounts, |_| Ok(server.dav())).len(),
            1
        );
        assert_eq!(names(&backend).len(), 5);
    }

    #[test]
    fn people_join_and_leave_a_group_in_the_form_it_has() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (family, _) = group(&backend, "Family");
        backend
            .add_to_group_with(&server.dav(), &family, &server.url(MAYA.0))
            .unwrap();
        assert!(server.card(MAYA.0).contains("\r\nCATEGORIES:Family\r\n"));
        assert!(server.card(MAYA.0).contains("\r\nNOTE:two\r\n"));
        backend
            .remove_from_group_with(&server.dav(), &family, &server.url(MAYA.0))
            .unwrap();
        backend
            .remove_from_group_with(&server.dav(), &family, &server.url(NENA.0))
            .unwrap();
        assert!(server.card(NENA.0).contains("\r\nCATEGORIES:Friends\r\n"));
        // Nothing on the server can hold a word nobody has; it stays here, empty.
        assert!(group(&backend, "Family").1.is_empty());

        let (tide, _) = group(&backend, "Low Tide");
        server.writes();
        backend
            .add_to_group_with(&server.dav(), &tide, &server.url(KENJI.0))
            .unwrap();
        assert_eq!(server.writes(), [format!("PUT {} 1", TIDE.0)]);
        assert!(
            server
                .card(TIDE.0)
                .contains("X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:kenji")
        );
        assert_eq!(group(&backend, "Low Tide").1, ["ines", "kenji"]);
        backend
            .remove_from_group_with(&server.dav(), &tide, &server.url(INES.0))
            .unwrap();
        assert_eq!(group(&backend, "Low Tide").1, ["kenji"]);
        assert!(
            server.card(TIDE.0).contains("urn:uuid:gone"),
            "a member not fetched stays"
        );
        assert!(
            backend
                .add_to_group_with(&server.dav(), &tide, &server.url(MAYA.0))
                .is_err(),
            "another book"
        );
    }

    #[test]
    fn a_new_group_takes_the_form_its_book_has() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (home, work) = (server.url("/home/book/"), server.url("/work/book/"));
        backend
            .create_group_with(&server.dav(), "home", &home, "Climbing", "icloud")
            .unwrap();
        assert!(
            server.writes().is_empty(),
            "a book with CATEGORIES keeps them, iCloud's too"
        );
        assert!(
            backend
                .create_group_with(&server.dav(), "home", &home, "friends", "generic")
                .is_err()
        );
        let sail = backend
            .create_group_with(&server.dav(), "work", &work, "Sailing", "generic")
            .unwrap();
        let written = server.writes();
        assert!(
            written.len() == 1 && written[0].ends_with(".vcf new"),
            "{written:?}"
        );
        backend
            .add_to_group_with(&server.dav(), &sail, &server.url(KENJI.0))
            .unwrap();
        assert_eq!(group(&backend, "Sailing").1, ["kenji"]);
        assert_eq!(names(&backend).len(), 5);

        // With no groups yet, the service decides.
        for (provider, writes) in [("icloud", 1), ("generic", 0)] {
            let server = Server::new(&[KENJI]);
            let backend = server.read(&["work"]);
            backend
                .create_group_with(
                    &server.dav(),
                    "work",
                    &server.url("/work/book/"),
                    "Crew",
                    provider,
                )
                .unwrap();
            assert_eq!(server.writes().len(), writes, "{provider}");
            assert!(group(&backend, "Crew").1.is_empty());
        }
    }

    #[test]
    fn deleting_a_group_deletes_no_person() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (friends, _) = group(&backend, "Friends");
        server.fail(&format!("PUT {}", OWEN.0));
        let why = backend
            .delete_group_with(&server.dav(), &friends)
            .unwrap_err();
        assert!(why.contains("Owen Ellis") && !why.contains("Nena"), "{why}");
        assert_eq!(group(&backend, "Friends").1, ["owen"]);
        assert!(server.card(NENA.0).contains("\r\nCATEGORIES:Family\r\n"));
        server.heal();
        backend.delete_group_with(&server.dav(), &friends).unwrap();
        assert!(!server.card(OWEN.0).contains("CATEGORIES"));
        assert!(!backend.groups().iter().any(|group| group.name == "Friends"));

        let (tide, _) = group(&backend, "Low Tide");
        server.writes();
        backend.delete_group_with(&server.dav(), &tide).unwrap();
        assert_eq!(server.writes(), [format!("DELETE {} 1", TIDE.0)]);
        assert_eq!(names(&backend).len(), 5);
    }

    /// Another device gives the group card another name, and it is read here.
    fn renamed_elsewhere(server: &Server, backend: &Backend) {
        {
            let mut served = server.served.lock().unwrap();
            let (version, card) = served.files.get_mut(TIDE.0).unwrap();
            *card = card.replace("Low Tide", "Neap Tide");
            *version += 10;
        }
        server.sync(backend, &["home", "work"]);
    }

    #[test]
    fn a_group_renamed_elsewhere_is_found_by_its_card_to_rename_or_leave() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (shown, _) = group(&backend, "Low Tide");
        renamed_elsewhere(&server, &backend);

        backend
            .regroup_with(
                &server.dav(),
                &server.url(INES.0),
                &[],
                std::slice::from_ref(&shown),
            )
            .unwrap();
        assert!(group(&backend, "Neap Tide").1.is_empty(), "still in it");

        backend
            .rename_group_with(&server.dav(), &shown, "High Tide")
            .unwrap();
        assert!(server.card(TIDE.0).contains("FN:High Tide"));
        assert_eq!(group(&backend, "High Tide").0.cards.len(), 1);
    }

    #[test]
    fn a_group_that_has_gone_is_said_to_be_gone() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (shown, _) = group(&backend, "Low Tide");
        server.served.lock().unwrap().files.remove(TIDE.0);
        server.sync(&backend, &["home", "work"]);

        let why = backend.rename_group_with(&server.dav(), &shown, "High Tide");
        assert_eq!(why, Err("that group is no longer there".to_owned()));
        // Nobody is in a group whose card is gone, which is what was asked for.
        backend
            .regroup_with(&server.dav(), &server.url(INES.0), &[], &[shown])
            .unwrap();
        assert!(server.writes().is_empty());
    }

    #[test]
    fn leaving_is_not_said_to_have_worked_while_the_card_is_still_there() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (shown, _) = group(&backend, "Low Tide");
        {
            let mut served = server.served.lock().unwrap();
            let (version, card) = served.files.get_mut(TIDE.0).unwrap();
            *card = card.replace("X-ADDRESSBOOKSERVER-KIND:group\r\n", "");
            *version += 10;
        }
        server.sync(&backend, &["home", "work"]);

        let answer = backend.regroup_with(&server.dav(), &server.url(INES.0), &[], &[shown]);
        assert!(answer.is_err(), "{answer:?}");
    }

    #[test]
    fn every_group_that_failed_is_named_in_plain_words() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let work = server.url("/work/book/");
        let bad =
            (backend.create_group_with(&server.dav(), "work", &work, "Bad", "generic")).unwrap();
        let good =
            (backend.create_group_with(&server.dav(), "work", &work, "Good", "generic")).unwrap();
        let (tide, _) = group(&backend, "Low Tide");
        for url in [&bad.cards[0].0, &tide.cards[0].0] {
            server.fail(&format!("PUT {}", &url[url.find("/work").unwrap()..]));
        }

        let why = backend
            .regroup_with(&server.dav(), &server.url(INES.0), &[bad, good], &[tide])
            .unwrap_err();
        assert_eq!(
            why,
            "Not in “Bad”: the server refused. Still in “Low Tide”: the server refused."
        );
        assert_eq!(group(&backend, "Good").1, ["ines"], "the next was tried");
    }

    #[test]
    fn a_lost_answer_is_said_to_be_one() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (tide, _) = group(&backend, "Low Tide");
        server.lose(&format!("PUT {}", TIDE.0));
        let why = backend
            .regroup_with(
                &server.dav(),
                &server.url(INES.0),
                &[],
                std::slice::from_ref(&tide),
            )
            .unwrap_err();
        assert_eq!(
            why,
            "Maybe still in “Low Tide”: the server didn’t answer, so it may have gone through."
        );
        let why =
            (backend.add_people_with(&server.dav(), &tide, &[server.url(KENJI.0)])).unwrap_err();
        assert_eq!(
            why,
            "Maybe not added: Kenji Arai. The server didn’t answer, so it may have gone through."
        );

        server.lose(&format!("PUT {}", OWEN.0));
        server.fail(&format!("PUT {}", NENA.0));
        let (friends, _) = group(&backend, "Friends");
        let why = (backend.rename_group_with(&server.dav(), &friends, "Sailing")).unwrap_err();
        assert_eq!(
            why,
            "Still in “Friends”: Nena Garcia. The server refused. Maybe still in “Friends”: \
             Owen Ellis. The server didn’t answer, so it may have gone through."
        );
    }

    #[test]
    fn a_group_kept_both_ways_whose_card_has_changed_is_left_whole() {
        let server = server();
        server.add_line(KENJI.0, "CATEGORIES:Low Tide");
        let backend = server.read(&["home", "work"]);
        let (shown, members) = group(&backend, "Low Tide");
        assert_eq!(members, ["ines", "kenji"]);
        server.add_line(TIDE.0, "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:new");

        let why = backend.delete_group_with(&server.dav(), &shown);
        assert_eq!(why, Err(CHANGED.to_owned()));
        assert!(server.card(KENJI.0).contains("Low Tide"), "his word stays");
        assert!(!server.card(TIDE.0).is_empty());
    }

    #[test]
    fn a_failed_rename_does_not_merge_a_later_group() {
        // With nobody moved, and with one of the two moved, before someone else joins the new name.
        for refused in [&[OWEN.0, NENA.0][..], &[OWEN.0]] {
            let server = server();
            let backend = server.read(&["home", "work"]);
            let home = server.url("/home/book/");
            let (friends, _) = group(&backend, "Friends");
            for path in refused {
                server.fail(&format!("PUT {path}"));
            }
            assert!(
                backend
                    .rename_group_with(&server.dav(), &friends, "Sailing")
                    .is_err()
            );
            server.heal();
            if backend.groups().iter().all(|group| group.name != "Sailing") {
                (backend.create_group_with(&server.dav(), "home", &home, "Sailing", "generic"))
                    .unwrap();
            }
            let (sailing, _) = group(&backend, "Sailing");
            (backend.add_to_group_with(&server.dav(), &sailing, &server.url(MAYA.0))).unwrap();

            let again = backend.rename_group_with(&server.dav(), &friends, "Sailing");
            assert_eq!(
                again,
                Err("there is already a group called “Sailing”".to_owned())
            );
        }
    }

    #[test]
    fn a_rename_whose_answers_were_lost_is_done_when_tried_again() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (friends, _) = group(&backend, "Friends");
        server.lose(&format!("PUT {}", OWEN.0));
        server.lose(&format!("PUT {}", NENA.0));
        assert!(
            backend
                .rename_group_with(&server.dav(), &friends, "Sailing")
                .is_err()
        );
        server.sync(&backend, &["home", "work"]);

        backend
            .rename_group_with(&server.dav(), &friends, "Sailing")
            .unwrap();
        assert_eq!(group(&backend, "Sailing").1, ["nena", "owen"]);
    }

    #[test]
    fn a_group_card_changed_since_the_page_was_built_is_not_deleted() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (shown, _) = group(&backend, "Low Tide");
        server.add_line(TIDE.0, "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:kenji");
        // Not yet synced: the server refuses.
        assert!(backend.delete_group_with(&server.dav(), &shown).is_err());
        assert!(server.card(TIDE.0).contains("urn:uuid:kenji"));
        // Synced since the page was built: not even asked.
        server.sync(&backend, &["home", "work"]);
        server.writes();
        assert_eq!(
            backend.delete_group_with(&server.dav(), &shown),
            Err(CHANGED.to_owned())
        );
        assert!(server.writes().is_empty());
        assert!(server.card(TIDE.0).contains("urn:uuid:kenji"));
        // The page as it is drawn now.
        let (shown, _) = group(&backend, "Low Tide");
        backend.delete_group_with(&server.dav(), &shown).unwrap();
        assert!(server.card(TIDE.0).is_empty());
        assert_eq!(names(&backend).len(), 5);
    }

    #[test]
    fn a_group_someone_joined_since_it_was_shown_is_not_deleted() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (shown, _) = group(&backend, "Friends");
        server.add_line(MAYA.0, "CATEGORIES:Friends");
        server.sync(&backend, &["home", "work"]);
        server.writes();
        assert_eq!(
            backend.delete_group_with(&server.dav(), &shown),
            Err(CHANGED.to_owned())
        );
        assert!(server.writes().is_empty());
        assert!(server.card(OWEN.0).contains("CATEGORIES:Friends"));
        // With Maya shown in it too, it goes, and each card keeps every other line.
        let (shown, _) = group(&backend, "Friends");
        let before = server.card(MAYA.0);
        backend.delete_group_with(&server.dav(), &shown).unwrap();
        // The writer's order is its own.
        let lines = |card: &str| {
            let mut lines: Vec<String> = card.lines().map(str::to_owned).collect();
            lines.retain(|line| line != "CATEGORIES:Friends");
            lines.sort();
            lines
        };
        assert_eq!(lines(&server.card(MAYA.0)), lines(&before));
        assert!(!server.card(MAYA.0).contains("CATEGORIES"));
        assert!(server.card(NENA.0).contains("CATEGORIES:Family"));
    }

    #[test]
    fn nobody_joins_a_group_that_was_deleted_elsewhere() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (shown, _) = group(&backend, "Low Tide");
        server.served.lock().unwrap().files.remove(TIDE.0);
        server.sync(&backend, &["home", "work"]);
        let kenji = server.url(KENJI.0);
        assert!(
            backend
                .add_to_group_with(&server.dav(), &shown, &kenji)
                .is_err()
        );
        assert!(server.writes().is_empty(), "no word takes the card's place");
    }

    #[test]
    fn several_join_at_once_and_who_did_not_is_said() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (tide, _) = group(&backend, "Low Tide");
        let people = [server.url(KENJI.0), server.url(MAYA.0)];
        let why = backend
            .add_people_with(&server.dav(), &tide, &people)
            .unwrap_err();
        assert!(
            why.contains("Maya Castillo") && !why.contains("Kenji"),
            "{why}"
        );
        assert_eq!(group(&backend, "Low Tide").1, ["ines", "kenji"]);
    }

    #[test]
    fn a_person_joins_and_leaves_several_groups_at_once() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (friends, _) = group(&backend, "Friends");
        let (family, _) = group(&backend, "Family");
        let nena = server.url(NENA.0);
        backend
            .regroup_with(&server.dav(), &nena, &[], &[friends.clone(), family])
            .unwrap();
        assert!(!server.card(NENA.0).contains("CATEGORIES"));
        server.fail(&format!("PUT {}", NENA.0));
        let why = backend
            .regroup_with(&server.dav(), &nena, &[friends], &[])
            .unwrap_err();
        assert!(why.contains("“Friends”"), "{why}");
    }

    #[test]
    fn a_rename_that_stops_half_way_can_be_tried_again() {
        let server = server();
        let backend = server.read(&["home", "work"]);
        let (friends, _) = group(&backend, "Friends");
        assert!(
            backend
                .rename_group_with(&server.dav(), &friends, "Family")
                .is_err(),
            "not into another group"
        );
        server.fail(&format!("PUT {}", OWEN.0));
        let why = backend
            .rename_group_with(&server.dav(), &friends, "Sailing")
            .unwrap_err();
        assert!(why.contains("Owen Ellis"), "{why}");
        server.heal();
        backend
            .rename_group_with(&server.dav(), &friends, "Sailing")
            .unwrap();
        assert_eq!(group(&backend, "Sailing").1, ["nena", "owen"]);
        assert!(!backend.groups().iter().any(|group| group.name == "Friends"));

        let (tide, _) = group(&backend, "Low Tide");
        backend
            .rename_group_with(&server.dav(), &tide, "Neap")
            .unwrap();
        assert!(
            server
                .card(TIDE.0)
                .contains("\r\nFN:Neap\r\nN:Neap;;;;\r\n"),
            "{}",
            server.card(TIDE.0)
        );
        assert_eq!(group(&backend, "Neap").1, ["ines"]);
    }

    fn stored(etag: &str) -> Stored {
        Stored {
            url: "https://c/u.vcf".into(),
            etag: etag.into(),
            contact: Contact {
                uid: "u".into(),
                name: "Ada Lovelace".into(),
                emails: vec!["a@x.org".into()],
                email_heads: vec!["EMAIL;TYPE=WORK".into()],
                ..Default::default()
            },
        }
    }

    #[test]
    fn an_edit_is_refused_when_the_copy_changed_since_it_was_opened() {
        let edited = Contact {
            name: "Ada Lovelace".into(),
            emails: vec!["a@x.org".into()],
            ..Default::default()
        };
        // A refresh brought "v2" while the editor still holds "v1".
        assert_eq!(
            prepare_update(&stored("v2"), "v1", edited.clone()).unwrap_err(),
            CHANGED
        );
        let ok = prepare_update(&stored("v1"), "v1", edited).unwrap();
        assert_eq!(
            (ok.uid.as_str(), ok.email_heads[0].as_str()),
            ("u", "EMAIL;TYPE=WORK")
        );
    }
}
