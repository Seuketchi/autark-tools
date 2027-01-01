//! The sidebar: "All inboxes", "Unsent drafts", then each account's heading and folders, each line with its coloured
//! sign, and on an Inbox how much of it is unread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use autark_common::kit;
use autark_common::theme::Palette;
use autark_pim::imap::Folder;
use gtk::prelude::*;

use super::{Mail, WithFolders, drafts_page, home, ink, search, states};
use crate::logic;

/// What a sidebar row stands for: an account's heading, or one of its folders.
#[derive(Clone)]
enum Entry {
    /// The Inboxes of every account, listed together.
    All,
    Heading {
        account: usize,
    },
    /// The drafts kept on this computer.
    Drafts,
    Folder {
        account: usize,
        folder: Folder,
    },
}

impl Entry {
    fn account(&self) -> Option<usize> {
        match self {
            Entry::Heading { account } | Entry::Folder { account, .. } => Some(*account),
            Entry::All | Entry::Drafts => None,
        }
    }
}

/// The colour and the path (on 24 units) of a sidebar line's sign.
pub(super) type Sign = (fn(&Palette) -> &str, &'static str);

fn orange(palette: &Palette) -> &str {
    &palette.sys_orange
}
fn purple(palette: &Palette) -> &str {
    &palette.sys_purple
}
fn gray(palette: &Palette) -> &str {
    &palette.sys_gray
}
fn blue(palette: &Palette) -> &str {
    &palette.sys_blue
}
fn indigo(palette: &Palette) -> &str {
    &palette.sys_indigo
}
fn red(palette: &Palette) -> &str {
    &palette.sys_red
}
fn teal(palette: &Palette) -> &str {
    &palette.sys_teal
}

const ALL: Sign = (
    orange,
    "M3.5 15L8 15L9.5 17.5L14.5 17.5L16 15L20.5 15M3.5 15L6 8.5L18 8.5L20.5 15L20.5 20.5L3.5 20.5ZM7.5 5L16.5 5",
);
pub(super) const UNSENT: Sign = (
    purple,
    "M5 19L5.8 15.2L15.6 5.4A1.9 1.9 0 0 1 18.6 8.4L8.8 18.2Z",
);
const INBOX: Sign = (
    orange,
    "M3.5 13L8 13L9.5 16L14.5 16L16 13L20.5 13M3.5 13L6 5L18 5L20.5 13L20.5 19L3.5 19Z",
);
const DRAFTS: Sign = (
    gray,
    "M6 3.5L14 3.5L18.5 8L18.5 20.5L6 20.5ZM14 3.5L14 8L18.5 8M9 12L15.5 12M9 15.5L13.5 15.5",
);
const SENT: Sign = (
    blue,
    "M20.5 3.5L3.5 10L10.5 13.5L14 20.5ZM20.5 3.5L10.5 13.5",
);
const ARCHIVE: Sign = (
    indigo,
    "M3.5 4.5L20.5 4.5L20.5 9L3.5 9ZM5 9L5 19.5L19 19.5L19 9M10 13L14 13",
);
const SPAM: Sign = (
    red,
    "M8.5 3.5L15.5 3.5L20.5 8.5L20.5 15.5L15.5 20.5L8.5 20.5L3.5 15.5L3.5 8.5ZM12 8L12 12.5M12 15.8L12.01 15.8",
);
const TRASH: Sign = (
    gray,
    "M4.5 6.5L19.5 6.5M9 6.5L9 4L15 4L15 6.5M6.5 6.5L7.5 20L16.5 20L17.5 6.5",
);
const FOLDER: Sign = (
    teal,
    "M3 18L3 6.5A1.5 1.5 0 0 1 4.5 5L9 5L11.4 7.5L19.5 7.5A1.5 1.5 0 0 1 21 9L21 18A1.5 1.5 0 0 1 19.5 19.5L4.5 19.5A1.5 1.5 0 0 1 3 18Z",
);

/// The sign of `folder`: by what the server marks it, else by a usual name (as `logic::ordered` places them).
fn sign_of(folder: &Folder) -> Sign {
    let name = folder.name.to_lowercase();
    let last = name.rsplit(['/', '.']).next().unwrap_or(&name);
    if name == "inbox" {
        INBOX
    } else if folder.is("\\Drafts") || last == "drafts" {
        DRAFTS
    } else if folder.is("\\Sent") || matches!(last, "sent" | "sent items" | "sent mail") {
        SENT
    } else if folder.is("\\Archive") || folder.is("\\All") || matches!(last, "archive" | "all mail")
    {
        ARCHIVE
    } else if folder.is("\\Junk") || matches!(last, "spam" | "junk" | "junk email") {
        SPAM
    } else if folder.is("\\Trash") || matches!(last, "trash" | "deleted items" | "bin") {
        TRASH
    } else {
        FOLDER
    }
}

/// A line with its sign, its name, and a count at the end, shown when there is one.
fn line(sign: Sign, name: &str) -> (gtk::ListBoxRow, gtk::Label) {
    let count = gtk::Label::new(None);
    count.add_css_class("count");
    count.set_visible(false);
    let words = gtk::Label::builder()
        .label(name)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.append(&kit::tile(20, sign.0, sign.1));
    line.append(&words);
    line.append(&count);
    (gtk::ListBoxRow::builder().child(&line).build(), count)
}

/// Puts `number` on a line's count, which shows nothing for none.
fn number(count: &gtk::Label, number: usize) {
    count.set_text(&if number == 0 {
        String::new()
    } else {
        number.to_string()
    });
    count.set_visible(number > 0);
}

/// An account's heading: its name, and the sign and line it gets while its mail can't be had.
struct Head {
    name: gtk::Label,
    sign: gtk::DrawingArea,
    note: gtk::Label,
}

/// The sidebar's list, what each of its rows stands for, and the lines that count something.
pub(super) struct State {
    pub view: gtk::ListBox,
    entries: RefCell<Vec<Entry>>,
    all_row: gtk::ListBoxRow,
    all_count: gtk::Label,
    /// The "Unsent drafts" line, shown while there are any.
    drafts_row: gtk::ListBoxRow,
    drafts_count: gtk::Label,
    /// Each account's heading, by its number.
    headings: RefCell<HashMap<usize, Head>>,
    /// The count on each account's Inbox line, and the unread it was last told of, by the account's number.
    inboxes: RefCell<HashMap<usize, gtk::Label>>,
    unread: RefCell<HashMap<usize, usize>>,
}

impl Default for State {
    fn default() -> Self {
        let (all_row, all_count) = line(ALL, "All inboxes");
        let (drafts_row, drafts_count) = line(UNSENT, "Unsent drafts");
        drafts_row.set_visible(false);
        Self {
            view: gtk::ListBox::new(),
            entries: RefCell::default(),
            all_row,
            all_count,
            drafts_row,
            drafts_count,
            headings: RefCell::default(),
            inboxes: RefCell::default(),
            unread: RefCell::default(),
        }
    }
}

/// Makes a row, once selected, open what it stands for.
pub(super) fn connect(me: &Rc<Mail>) {
    let weak = Rc::downgrade(me);
    me.sidebar.view.connect_row_selected(move |_, row| {
        let (Some(me), Some(row)) = (weak.upgrade(), row) else {
            return;
        };
        let entry = me
            .sidebar
            .entries
            .borrow()
            .get(row.index() as usize)
            .cloned();
        match entry {
            Some(Entry::All) => {
                search::clear(&me);
                me.title.set_label("All inboxes");
                me.load_all(String::new());
            }
            Some(Entry::Folder { account, folder }) => {
                search::clear(&me);
                me.title.set_label(&logic::folder_title(&folder));
                me.load_folder(account, folder.name, String::new());
            }
            Some(Entry::Drafts) => {
                search::clear(&me);
                me.title.set_label("Unsent drafts");
                drafts_page::show(&me);
            }
            _ => {}
        }
    });
}

/// Empties the sidebar.
pub(super) fn clear(me: &Mail) {
    // A row taken out while selected would keep its mark, and could not be selected again.
    me.sidebar.view.unselect_all();
    me.sidebar.view.remove_all();
    me.sidebar.entries.borrow_mut().clear();
    me.sidebar.headings.borrow_mut().clear();
    me.sidebar.inboxes.borrow_mut().clear();
    me.sidebar.unread.borrow_mut().clear();
    number(&me.sidebar.all_count, 0);
}

/// Whether there is no line at all, as before the accounts are read and when there are none.
pub(super) fn is_empty(me: &Mail) -> bool {
    me.sidebar.entries.borrow().is_empty()
}

/// Puts the "All inboxes" and "Unsent drafts" lines, first of the sidebar.
pub(super) fn add_places(me: &Mail) {
    for (row, entry) in [
        (&me.sidebar.all_row, Entry::All),
        (&me.sidebar.drafts_row, Entry::Drafts),
    ] {
        me.sidebar.view.append(row);
        me.sidebar.entries.borrow_mut().push(entry);
    }
}

/// Says how many drafts there are, and shows the line while there are any.
pub(super) fn count_drafts(me: &Mail, count: usize) {
    number(&me.sidebar.drafts_count, count);
    me.sidebar.drafts_row.set_visible(count > 0);
    home::counted(me);
}

/// How many drafts the line says there are.
pub(super) fn drafts(me: &Mail) -> usize {
    me.sidebar.drafts_count.text().parse().unwrap_or(0)
}

/// Says how much of account `index`'s Inbox is unread, on its line and in the total.
pub(super) fn set_unread(me: &Mail, index: usize, unread: usize) {
    if let Some(count) = me.sidebar.inboxes.borrow().get(&index) {
        me.sidebar.unread.borrow_mut().insert(index, unread);
        number(count, unread);
    }
    total(me);
    home::counted(me);
}

/// How much of account `index`'s Inbox is unread, once that has been told.
pub(super) fn unread(me: &Mail, index: usize) -> Option<usize> {
    me.sidebar.unread.borrow().get(&index).copied()
}

fn total(me: &Mail) {
    let sum = me.sidebar.unread.borrow().values().sum();
    number(&me.sidebar.all_count, sum);
}

/// Puts each account's heading and folders at the end of the sidebar; what could not be listed.
pub(super) fn add_accounts(me: &Mail, accounts: Vec<WithFolders>) -> Vec<String> {
    let mut problems = Vec::new();
    for (account, folders) in accounts {
        let at = me.accounts.borrow().iter().position(|a| a.id == account.id);
        let index = at.unwrap_or_else(|| {
            me.accounts.borrow_mut().push(account.clone());
            me.accounts.borrow().len() - 1
        });
        me.gone.borrow_mut().remove(&account.id);
        // Never twice, if a full load got here first.
        remove_rows(me, index);
        let (heading, head) = heading(&account.name);
        me.sidebar.headings.borrow_mut().insert(index, head);
        me.sidebar.view.append(
            &gtk::ListBoxRow::builder()
                .child(&heading)
                .selectable(false)
                .activatable(false)
                .css_classes(["heading"])
                .build(),
        );
        me.sidebar
            .entries
            .borrow_mut()
            .push(Entry::Heading { account: index });
        match folders {
            Ok(folders) => {
                for folder in folders {
                    let (row, count) = line(sign_of(&folder), &logic::folder_title(&folder));
                    if folder.name.eq_ignore_ascii_case("inbox") {
                        me.sidebar.inboxes.borrow_mut().insert(index, count);
                    }
                    me.sidebar.view.append(&row);
                    me.sidebar.entries.borrow_mut().push(Entry::Folder {
                        account: index,
                        folder,
                    });
                }
            }
            Err(why) => problems.push(why),
        }
    }
    problems
}

/// An account's heading line, with the sign and the line under it put away.
fn heading(name: &str) -> (gtk::Box, Head) {
    let name = gtk::Label::builder()
        .label(name)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    name.add_css_class("account");
    let sign = kit::sign(states::WARNING, 14, ink);
    // Level with the name, which stands below a gap of its own.
    sign.set_margin_top(10);
    sign.set_margin_end(8);
    sign.set_visible(false);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    top.append(&name);
    top.append(&sign);
    let note = gtk::Label::builder().xalign(0.0).visible(false).build();
    note.add_css_class("shut");
    let heading = gtk::Box::new(gtk::Orientation::Vertical, 4);
    heading.append(&top);
    heading.append(&note);
    (heading, Head { name, sign, note })
}

/// Puts account `index`'s name, as it is now, on its heading.
pub(super) fn name_heading(me: &Mail, index: usize, name: &str) {
    if let Some(head) = me.sidebar.headings.borrow().get(&index) {
        head.name.set_label(name);
    }
}

/// Marks account `index`'s heading with why its mail can't be had, in a few words; `None` takes the mark off.
pub(super) fn shut(me: &Mail, index: usize, why: Option<&str>) {
    if let Some(head) = me.sidebar.headings.borrow().get(&index) {
        head.note.set_text(why.unwrap_or_default());
        head.note.set_visible(why.is_some());
        head.sign.set_visible(why.is_some());
    }
}

/// Whether account `index`'s folders are listed.
pub(super) fn lists(me: &Mail, index: usize) -> bool {
    me.sidebar
        .entries
        .borrow()
        .iter()
        .any(|entry| matches!(entry, Entry::Folder { account, .. } if *account == index))
}

/// Whether any account's folders are listed.
pub(super) fn has_folders(me: &Mail) -> bool {
    let entries = me.sidebar.entries.borrow();
    entries
        .iter()
        .any(|entry| matches!(entry, Entry::Folder { .. }))
}

/// Takes account `index`'s lines out of the sidebar.
pub(super) fn remove_rows(me: &Mail, index: usize) {
    let theirs: Vec<usize> = (me.sidebar.entries.borrow().iter().enumerate())
        .filter(|(_, entry)| entry.account() == Some(index))
        .map(|(at, _)| at)
        .collect();
    for at in theirs.into_iter().rev() {
        if let Some(row) = me.sidebar.view.row_at_index(at as i32) {
            me.sidebar.view.remove(&row);
        }
        me.sidebar.entries.borrow_mut().remove(at);
    }
    me.sidebar.headings.borrow_mut().remove(&index);
    me.sidebar.inboxes.borrow_mut().remove(&index);
    me.sidebar.unread.borrow_mut().remove(&index);
    total(me);
}

/// Selects account `index`'s Inbox, which lists it.
pub(super) fn open_inbox(me: &Mail, index: usize) {
    let at = me.sidebar.entries.borrow().iter().position(|entry| {
        matches!(entry, Entry::Folder { account, folder }
            if *account == index && folder.name.eq_ignore_ascii_case("inbox"))
    });
    let row = at.and_then(|at| me.sidebar.view.row_at_index(at as i32));
    if let Some(row) = row {
        me.sidebar.view.select_row(Some(&row));
    }
}

/// Selects "Unsent drafts", which lists them.
pub(super) fn open_drafts(me: &Mail) {
    if me.sidebar.drafts_row.parent().is_some() {
        me.sidebar.view.select_row(Some(&me.sidebar.drafts_row));
    }
}

/// Selects "All inboxes", which lists them.
pub(super) fn open_all(me: &Mail) {
    if me.sidebar.all_row.parent().is_some() {
        me.sidebar.view.select_row(Some(&me.sidebar.all_row));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, flags: &[&str]) -> Folder {
        Folder {
            name: name.to_owned(),
            delimiter: "/".to_owned(),
            flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
        }
    }

    #[test]
    fn a_folders_sign_is_told_by_its_mark_or_its_usual_name() {
        for (name, flags, sign) in [
            ("INBOX", &[][..], INBOX),
            ("Entwürfe", &["\\Drafts"], DRAFTS),
            ("[Gmail]/Sent Mail", &[], SENT),
            ("[Gmail]/All Mail", &["\\All"], ARCHIVE),
            ("INBOX.Junk", &[], SPAM),
            ("Deleted Items", &[], TRASH),
            ("Receipts", &[], FOLDER),
            ("Projects/Inbox", &[], FOLDER),
        ] {
            assert_eq!(sign_of(&folder(name, flags)).1, sign.1, "{name}");
        }
    }
}
