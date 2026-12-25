//! The mail window: folders on the left, the messages in the open folder, and the open message.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use autark_accounts::model::Account;
use autark_common::app::{self, Header, HeaderRow};
use autark_common::theme::{self, Design};
use autark_pim::imap::Folder;
use autark_pim::mime::Message;
use chrono::Local;
use gtk::glib;
use gtk::prelude::*;

use crate::compose::{self, Compose};
use crate::drafts::{self, Draft};
use crate::{backend, logic};

/// How many messages a folder (or a search) lists at a time; "Load older messages" brings the next page.
const PAGE: usize = 100;

/// How often the open folder is asked for new mail, in seconds.
const REFRESH_SECONDS: u32 = 60;

/// What a sidebar row stands for: an account's heading, or one of its folders.
#[derive(Clone)]
enum Entry {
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
            Entry::Drafts => None,
        }
    }
}

pub struct Mail {
    pub window: gtk::ApplicationWindow,
    accounts: RefCell<Vec<Account>>,
    /// The ids of the accounts removed since the last load. They stay in `accounts`, so that the places the sidebar,
    /// the list and the reader hold still point at their own.
    gone: RefCell<HashSet<String>>,
    /// Whether the accounts are being read, and whether they changed meanwhile.
    reading: Cell<bool>,
    /// Counts the reads of the accounts: only the latest one's answer is taken.
    reads: Cell<u32>,
    again: Cell<bool>,
    /// Why the last read of the accounts failed, to clear it from the status line once one succeeds.
    unread: RefCell<Option<String>>,
    entries: RefCell<Vec<Entry>>,
    sidebar: gtk::ListBox,
    list: gtk::ListBox,
    reader: gtk::Box,
    status: gtk::Label,
    /// Next to the status: "Try again" after the accounts could not be loaded, and "Unlock" when the keyring is locked.
    retry: gtk::Button,
    unlock: gtk::Button,
    /// Searches the open folder: Enter looks, and emptying the box lists the folder again.
    search: gtk::SearchEntry,
    /// "New message" in both headers: nothing to write from until there is an account.
    new_buttons: Vec<gtk::Button>,
    /// The list's last line while older messages can be loaded.
    more_row: RefCell<Option<gtk::ListBoxRow>>,
    /// Whether older messages are on their way, so a second click does not ask twice.
    loading_older: Cell<bool>,
    /// Set while the box is emptied by the window (a new folder), so that does not list the folder a second time.
    clearing: Cell<bool>,
    /// The open folder and its list; each line keeps its own folder, and a slow answer for something no longer
    /// shown is dropped.
    listing: RefCell<logic::Listing>,
    /// The open message, with where it came from.
    open_message: RefCell<Option<(usize, String, u32, Message)>>,
    /// The sidebar's "Unsent drafts" line, shown while there are any, and the drafts it lists.
    drafts_row: gtk::ListBoxRow,
    drafts_label: gtk::Label,
    saved_drafts: RefCell<Vec<Draft>>,
    /// Whether the message list shows the unsent drafts instead of a folder.
    showing_drafts: Cell<bool>,
    /// The compose windows open now, to keep their drafts when Mail closes.
    composing: RefCell<Vec<Weak<Compose>>>,
    /// Linen's title bar, or Frost's header with its own "New message": whichever the look asks for is the window's.
    linen_header: gtk::HeaderBar,
    frost_header: HeaderRow,
    /// Whether the window wears Frost's header now (`None` before the first `dress`).
    dressed: Cell<Option<bool>>,
    /// Whether a check for new mail is on its way, so the timer and the button never pile up.
    refreshing: Cell<bool>,
    /// Counts folder loads; a check for new mail that started before one is dropped when it ends.
    loads: Cell<u32>,
    /// Set while the list is redrawn by a refresh, so reselecting the open message does not open it again.
    quiet: Cell<bool>,
}

#[cfg(test)]
impl Mail {
    /// Stands in for a read of the accounts: the window's tests show this one and its inbox.
    pub fn hold(&self, account: Account) {
        let inbox = Folder {
            name: "INBOX".to_owned(),
            delimiter: "/".to_owned(),
            flags: Vec::new(),
        };
        self.add_accounts(vec![(account, Ok(vec![inbox]))]);
    }
}

/// An account with its folders, or why they could not be listed.
type WithFolders = (Account, Result<Vec<Folder>, String>);

fn with_folders<'a>(accounts: impl Iterator<Item = &'a Account>) -> Vec<WithFolders> {
    accounts
        .map(|account| (account.clone(), backend::folders(account)))
        .collect()
}

/// Whether the window is drawn in Frost: its header and empty states.
fn is_frost(look: &theme::Look) -> bool {
    look.theme.design == Design::Frost
}

/// An empty state: an icon over a caption, as the sheet's `.app-empty` draws it.
fn empty_state(icon: &str, caption: &str) -> gtk::Box {
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
    empty.add_css_class("app-empty");
    empty.set_halign(gtk::Align::Center);
    empty.append(&gtk::Image::from_icon_name(icon));
    empty.append(
        &gtk::Label::builder()
            .label(caption)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build(),
    );
    empty
}

/// A button for a file name: a long name is cut in the middle instead of widening the window, and the whole of it
/// is the tooltip.
pub fn chip(text: &str) -> gtk::Button {
    let label = gtk::Label::builder()
        .label(text)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .max_width_chars(28)
        .build();
    let button = gtk::Button::builder().child(&label).build();
    button.set_tooltip_text(Some(text));
    button
}

fn clear(container: &impl IsA<gtk::Widget>) {
    while let Some(child) = container.first_child() {
        child.unparent();
    }
}

impl Mail {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Mail")
            .default_width(1280)
            .default_height(780)
            .build();
        window.add_css_class("mail");
        app::adopt(&window);
        window.add_css_class("app-pane");
        let linen_header = gtk::HeaderBar::new();
        let new = gtk::Button::with_label("New message");
        new.add_css_class("primary");
        linen_header.pack_start(&new);
        let frost_new = gtk::Button::with_label("New message");
        frost_new.add_css_class("primary");
        let refresh = gtk::Button::with_label("Refresh");
        let frost_refresh = gtk::Button::with_label("Refresh");
        linen_header.pack_end(&refresh);
        let frost_header = Header::new("Mail")
            .end(&frost_refresh)
            .end(&frost_new)
            .build();

        let sidebar = gtk::ListBox::new();
        sidebar.add_css_class("app-list");
        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .child(&sidebar)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        // A message of any length keeps to the sidebar: it wraps by character, stops at three lines, and never
        // asks for more width (a raw error once pushed the sidebar from 220 to 650 px). The whole text is the tooltip.
        let status = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .lines(3)
            .max_width_chars(26)
            .width_chars(1)
            .build();
        status.add_css_class("status");
        let retry = gtk::Button::with_label("Try again");
        let unlock = gtk::Button::with_label("Unlock");
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.add_css_class("status-actions");
        actions.append(&retry);
        actions.append(&unlock);
        retry.set_visible(false);
        unlock.set_visible(false);
        unlock.add_css_class("primary");
        let left = gtk::Box::new(gtk::Orientation::Vertical, 0);
        left.add_css_class("sidebar");
        left.add_css_class("app-sidebar");
        left.set_size_request(200, -1);
        left.append(&sidebar_scroll);
        left.append(&status);
        left.append(&actions);

        let list = gtk::ListBox::new();
        list.add_css_class("app-list");
        let list_scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search this folder")
            .build();
        search.add_css_class("app-search");
        let middle = gtk::Box::new(gtk::Orientation::Vertical, 0);
        middle.add_css_class("messages");
        middle.add_css_class("app-content");
        middle.set_size_request(320, -1);
        middle.append(&search);
        middle.append(&list_scroll);

        let reader = gtk::Box::new(gtk::Orientation::Vertical, 8);
        reader.add_css_class("reader");
        reader.add_css_class("app-content");
        reader.set_hexpand(true);

        let drafts_label = gtk::Label::builder().xalign(0.0).build();
        let drafts_row = gtk::ListBoxRow::builder()
            .child(&drafts_label)
            .visible(false)
            .build();

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        // The list and the message as one sheet on the window's glass; the folders stay on the glass.
        let sheet = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sheet.add_css_class("app-sheet");
        sheet.set_overflow(gtk::Overflow::Hidden);
        sheet.append(&middle);
        sheet.append(&reader);
        root.append(&left);
        root.append(&sheet);
        window.set_child(Some(&root));

        let me = Rc::new(Self {
            window,
            accounts: RefCell::default(),
            gone: RefCell::default(),
            reading: Cell::new(false),
            reads: Cell::new(0),
            again: Cell::new(false),
            unread: RefCell::default(),
            entries: RefCell::default(),
            sidebar,
            list,
            reader,
            status,
            retry,
            unlock,
            search,
            new_buttons: vec![new.clone(), frost_new.clone()],
            more_row: RefCell::new(None),
            loading_older: Cell::new(false),
            clearing: Cell::new(false),
            listing: RefCell::default(),
            open_message: RefCell::default(),
            drafts_row,
            drafts_label,
            saved_drafts: RefCell::default(),
            showing_drafts: Cell::new(false),
            composing: RefCell::default(),
            linen_header,
            frost_header,
            dressed: Cell::new(None),
            refreshing: Cell::new(false),
            loads: Cell::new(0),
            quiet: Cell::new(false),
        });
        let weak = Rc::downgrade(&me);
        me.sidebar.connect_row_selected({
            let weak = weak.clone();
            move |_, row| {
                let (Some(me), Some(row)) = (weak.upgrade(), row) else {
                    return;
                };
                let entry = me.entries.borrow().get(row.index() as usize).cloned();
                match entry {
                    Some(Entry::Folder { account, folder }) => {
                        me.clear_search();
                        me.load_folder(account, folder.name, String::new());
                    }
                    Some(Entry::Drafts) => {
                        me.clear_search();
                        me.show_drafts();
                    }
                    _ => {}
                }
            }
        });
        me.list.connect_row_selected({
            let weak = weak.clone();
            move |_, row| {
                let (Some(me), Some(row)) = (weak.upgrade(), row) else {
                    return;
                };
                if me.quiet.get() {
                    return;
                }
                if me.showing_drafts.get() {
                    let draft = me.saved_drafts.borrow().get(row.index() as usize).cloned();
                    if let Some(draft) = draft {
                        compose::open(&me, draft);
                    }
                    return;
                }
                let picked = me.listing.borrow_mut().pick(row.index() as usize);
                if let Some((row, ticket)) = picked {
                    me.load_message(row, ticket);
                }
            }
        });
        me.list.connect_row_activated({
            let weak = weak.clone();
            move |_, row| {
                let Some(me) = weak.upgrade() else { return };
                if me.more_row.borrow().as_ref() == Some(row) {
                    me.load_older();
                }
            }
        });
        me.search.connect_activate({
            let weak = weak.clone();
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.run_search();
                }
            }
        });
        me.search.connect_search_changed({
            let weak = weak.clone();
            move |entry| {
                let Some(me) = weak.upgrade() else { return };
                // Typing waits for Enter (a server's search can take a while); emptying the box lists the folder.
                if entry.text().trim().is_empty()
                    && !me.clearing.get()
                    && !me.listing.borrow().shows("")
                {
                    me.run_search();
                }
            }
        });
        me.retry.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.load_accounts();
                }
            }
        });
        me.unlock.connect_clicked({
            let weak = weak.clone();
            move |button| {
                let Some(me) = weak.upgrade() else { return };
                button.set_sensitive(false);
                me.say("Waiting for you to unlock the keyring…", false);
                glib::spawn_future_local({
                    let button = button.clone();
                    async move {
                        let unlocked = blocking::unblock(backend::unlock).await;
                        button.set_sensitive(true);
                        match unlocked {
                            Ok(()) => me.load_accounts(),
                            Err(why) => me.say(&why, true),
                        }
                    }
                });
            }
        });
        for button in &me.new_buttons {
            button.set_sensitive(false);
        }
        // Nothing to search until a folder is open.
        me.search.set_sensitive(false);
        for button in [&new, &frost_new] {
            let weak = weak.clone();
            button.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    compose::open(&me, Draft::default());
                }
            });
        }
        for button in [&refresh, &frost_refresh] {
            let weak = weak.clone();
            button.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.refresh(true);
                }
            });
        }
        // New mail comes by itself: the open folder is asked again every minute, quietly.
        glib::timeout_add_seconds_local(REFRESH_SECONDS, {
            let weak = weak.clone();
            move || match weak.upgrade() {
                Some(me) => {
                    me.refresh(false);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
        // The window keeps this until it closes. Every button, search and sync holds it weakly, so without this it
        // went as soon as `new` returned: nothing ever loaded and the buttons did nothing. It lets go on
        // close-request, once GTK has the close in hand (this holds the window, so the window's own destroy would
        // never come while this held it).
        let keep = RefCell::new(Some(me.clone()));
        me.window.connect_close_request(move |_| {
            if let Some(me) = keep.borrow_mut().take() {
                // Open compose windows close with this one: what they hold is written to disk first.
                let open: Vec<Rc<Compose>> = me
                    .composing
                    .borrow()
                    .iter()
                    .filter_map(Weak::upgrade)
                    .collect();
                for compose in open {
                    compose.keep();
                }
                glib::idle_add_local_once(move || drop(me));
            }
            glib::Propagation::Proceed
        });
        me.dress(is_frost(&theme::look()));
        let weak = Rc::downgrade(&me);
        theme::on_change(move |look| {
            if let Some(me) = weak.upgrade() {
                me.dress(is_frost(look));
                // What the look draws differently: the empty states.
                if me.open_message.borrow().is_none() {
                    me.draw_reader();
                }
                if me.showing_drafts.get() {
                    me.draw_drafts();
                } else if me.listing.borrow().rows().is_empty()
                    && !me.listing.borrow().failed()
                    && !me.entries.borrow().is_empty()
                {
                    me.draw_list();
                }
            }
        });
        let weak = Rc::downgrade(&me);
        glib::spawn_future_local(backend::follow_accounts(move || {
            if let Some(me) = weak.upgrade() {
                me.accounts_changed();
            }
        }));
        me.draw_reader();
        me.load_accounts();
        me
    }

    /// Puts on Linen's title bar, or Frost's header, when the look asks for the other.
    fn dress(&self, frost: bool) {
        if self.dressed.replace(Some(frost)) == Some(frost) {
            return;
        }
        if frost {
            self.window.set_titlebar(Some(&self.frost_header.handle));
        } else {
            self.window.set_titlebar(Some(&self.linen_header));
        }
    }

    /// A line in the message list's place: nothing to show here, and why.
    fn list_says(&self, icon: &str, caption: &str) {
        self.list_state(icon, caption, None);
    }

    /// The accounts there are now.
    pub fn accounts(&self) -> Vec<Account> {
        let gone = self.gone.borrow();
        self.accounts
            .borrow()
            .iter()
            .filter(|account| !gone.contains(&account.id))
            .cloned()
            .collect()
    }

    /// The compose window open on draft `id`, if any.
    pub fn composing(&self, id: &str) -> Option<Rc<Compose>> {
        self.composing
            .borrow_mut()
            .retain(|open| open.strong_count() > 0);
        self.composing
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|open| !id.is_empty() && open.id == id)
    }

    pub fn add_composing(&self, compose: &Rc<Compose>) {
        self.composing.borrow_mut().push(Rc::downgrade(compose));
    }

    /// Reads the kept drafts again: the sidebar's count, and the list when it shows them.
    pub fn drafts_changed(self: &Rc<Self>) {
        let saved = drafts::load(&drafts::dir());
        self.drafts_label
            .set_text(&format!("Unsent drafts ({})", saved.len()));
        self.drafts_row.set_visible(!saved.is_empty());
        *self.saved_drafts.borrow_mut() = saved;
        if self.showing_drafts.get() {
            self.draw_drafts();
        }
    }

    /// The unsent drafts in the message list; a click opens one to finish.
    fn show_drafts(self: &Rc<Self>) {
        self.listing.borrow_mut().close();
        self.showing_drafts.set(true);
        self.search.set_sensitive(false);
        *self.more_row.borrow_mut() = None;
        *self.open_message.borrow_mut() = None;
        self.say("", false);
        self.draw_reader();
        self.drafts_changed();
    }

    fn draw_drafts(self: &Rc<Self>) {
        self.list.remove_all();
        let saved = self.saved_drafts.borrow();
        if saved.is_empty() {
            self.list_says("mail-unread-symbolic", "No unsent drafts.");
        }
        for draft in saved.iter() {
            let line = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let to = gtk::Label::builder()
                .label(if draft.to.trim().is_empty() {
                    "(no one yet)".to_owned()
                } else {
                    format!("To {}", draft.to.trim())
                })
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            to.add_css_class("from");
            let subject = gtk::Label::builder()
                .label(if draft.subject.trim().is_empty() {
                    "(no subject)"
                } else {
                    draft.subject.trim()
                })
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            subject.add_css_class("subject");
            line.append(&to);
            line.append(&subject);
            self.list
                .append(&gtk::ListBoxRow::builder().child(&line).build());
        }
    }

    pub fn say(&self, text: &str, error: bool) {
        if error {
            self.say_errors(&[text.to_owned()]);
        } else {
            self.status.remove_css_class("error");
            self.status.set_text(text);
            self.status.set_tooltip_text(None);
            self.unlock.set_visible(false);
        }
    }

    /// Errors as the backend worded them, said in plain words (see `logic::plain_error`) with the originals as the
    /// tooltip; an Unlock button comes with a locked keyring.
    fn say_errors(&self, raw: &[String]) {
        let mut plain: Vec<String> = raw.iter().map(|why| logic::plain_error(why)).collect();
        plain.dedup();
        self.status.add_css_class("error");
        self.status.set_text(&plain.join("  ·  "));
        self.status.set_tooltip_text(Some(&raw.join("\n")));
        self.unlock.set_visible(
            raw.iter()
                .any(|why| autark_accounts::secrets::is_locked(why)),
        );
    }

    /// Empties the search box without listing the folder again for it.
    fn clear_search(&self) {
        self.clearing.set(true);
        self.search.set_text("");
        self.clearing.set(false);
    }

    /// The message list's place, for what there is no list of: a caption and, if given, a button under it.
    fn list_state(&self, icon: &str, caption: &str, button: Option<&gtk::Button>) {
        let empty = empty_state(icon, caption);
        if let Some(button) = button {
            button.set_halign(gtk::Align::Center);
            empty.append(button);
        }
        self.list.append(
            &gtk::ListBoxRow::builder()
                .child(&empty)
                .selectable(false)
                .activatable(false)
                .css_classes(["heading"])
                .build(),
        );
    }

    /// With no account there is nothing to read or write: the list says so, with the button that adds one.
    fn no_accounts(self: &Rc<Self>) {
        self.list.remove_all();
        let add = gtk::Button::with_label("Add account");
        add.add_css_class("primary");
        // Accounts are added in Settings; `follow_accounts` brings the new one here.
        add.connect_clicked(|_| {
            autark_common::launch::run_later("mail", &["autark-settings", "accounts"]);
        });
        self.list_state(
            "mail-unread-symbolic",
            "No mail accounts yet. Add an account to read and send mail here.",
            Some(&add),
        );
        for button in &self.new_buttons {
            button.set_sensitive(false);
        }
        self.search.set_sensitive(false);
    }

    /// Signs in to every account for its folders.
    fn load_accounts(self: &Rc<Self>) {
        let read = self.begin_read();
        self.say("Signing in…", false);
        self.retry.set_visible(false);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let loaded = blocking::unblock(|| {
                let accounts = backend::accounts()?;
                let folders = with_folders(accounts.iter());
                Ok::<_, String>((accounts, folders))
            })
            .await;
            let Some(me) = weak.upgrade() else { return };
            if me.reads.get() != read {
                return;
            }
            match loaded {
                Ok((accounts, folders)) => me.fill_sidebar(accounts, folders),
                Err(why) => me.cannot_read(why),
            }
            me.read_done();
        });
    }

    /// The accounts service says its accounts changed: brings the new ones into the sidebar and takes the removed ones
    /// out, leaving what is open in the others alone.
    fn accounts_changed(self: &Rc<Self>) {
        if self.reading.get() {
            return self.again.set(true);
        }
        let known: Vec<String> = self.accounts().into_iter().map(|a| a.id).collect();
        // With none here there is nothing to leave alone.
        if known.is_empty() {
            return self.load_accounts();
        }
        let read = self.begin_read();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let loaded = blocking::unblock(move || {
                let accounts = backend::accounts()?;
                let new = with_folders(accounts.iter().filter(|a| !known.contains(&a.id)));
                Ok::<_, String>((accounts, new))
            })
            .await;
            let Some(me) = weak.upgrade() else { return };
            // A full load started meanwhile has it all, and newer.
            if me.reads.get() != read {
                return;
            }
            match loaded {
                Ok((accounts, new)) => {
                    me.clear_unread();
                    me.change_sidebar(accounts, new);
                }
                Err(why) => me.cannot_read(why),
            }
            me.read_done();
        });
    }

    fn begin_read(&self) -> u32 {
        self.reading.set(true);
        self.reads.set(self.reads.get() + 1);
        self.reads.get()
    }

    fn cannot_read(&self, why: String) {
        self.retry.set_visible(true);
        self.say(&why, true);
        *self.unread.borrow_mut() = Some(why);
    }

    /// Takes a failed read off the status line, unless something newer is said there.
    fn clear_unread(&self) {
        if let Some(why) = self.unread.take()
            && self.status.tooltip_text().is_some_and(|said| said == why)
        {
            self.retry.set_visible(false);
            self.say("", false);
        }
    }

    fn read_done(self: &Rc<Self>) {
        self.reading.set(false);
        if self.again.replace(false) {
            self.accounts_changed();
        }
    }

    /// Fills the sidebar afresh and opens the first inbox.
    fn fill_sidebar(self: &Rc<Self>, accounts: Vec<Account>, folders: Vec<WithFolders>) {
        self.close_folder();
        self.gone.borrow_mut().clear();
        self.sidebar.remove_all();
        self.entries.borrow_mut().clear();
        *self.accounts.borrow_mut() = accounts;
        if folders.is_empty() {
            // The list says it, once, with the button; the status line has nothing to add.
            self.no_accounts();
            return self.say("", false);
        }
        for button in &self.new_buttons {
            button.set_sensitive(true);
        }
        self.sidebar.append(&self.drafts_row);
        self.entries.borrow_mut().push(Entry::Drafts);
        let problems = self.add_accounts(folders);
        self.drafts_changed();
        if problems.is_empty() {
            self.say("", false);
        } else {
            self.retry.set_visible(true);
            self.say_errors(&problems);
        }
        self.open_inbox();
    }

    /// Takes the accounts not in `listed` out of the sidebar and puts the `new` ones at its end.
    fn change_sidebar(self: &Rc<Self>, listed: Vec<Account>, new: Vec<WithFolders>) {
        if listed.is_empty() {
            return self.fill_sidebar(listed, new);
        }
        let had = self.accounts.borrow().clone();
        let open = self.listing.borrow().open().map(|(account, _)| account);
        for (index, account) in had.iter().enumerate() {
            match listed.iter().find(|a| a.id == account.id) {
                Some(now) => {
                    self.accounts.borrow_mut()[index] = now.clone();
                    self.name_heading(index, &now.name);
                }
                None => {
                    self.remove_rows(index);
                    self.gone.borrow_mut().insert(account.id.clone());
                    if open == Some(index) {
                        self.close_folder();
                    }
                }
            }
        }
        let problems = self.add_accounts(new);
        if !problems.is_empty() {
            self.retry.set_visible(true);
            self.say_errors(&problems);
        }
        if self.listing.borrow().open().is_none() && !self.showing_drafts.get() {
            self.open_inbox();
        }
    }

    /// Puts each account's heading and folders at the end of the sidebar; what could not be listed.
    fn add_accounts(&self, accounts: Vec<WithFolders>) -> Vec<String> {
        let mut problems = Vec::new();
        for (account, folders) in accounts {
            let at = self
                .accounts
                .borrow()
                .iter()
                .position(|a| a.id == account.id);
            let index = at.unwrap_or_else(|| {
                self.accounts.borrow_mut().push(account.clone());
                self.accounts.borrow().len() - 1
            });
            self.gone.borrow_mut().remove(&account.id);
            // Never twice, if a full load got here first.
            self.remove_rows(index);
            let heading = gtk::Label::builder()
                .label(&account.name)
                .xalign(0.0)
                .build();
            heading.add_css_class("account");
            heading.add_css_class("app-section");
            self.sidebar.append(
                &gtk::ListBoxRow::builder()
                    .child(&heading)
                    .selectable(false)
                    .activatable(false)
                    .css_classes(["heading"])
                    .build(),
            );
            self.entries
                .borrow_mut()
                .push(Entry::Heading { account: index });
            match folders {
                Ok(folders) => {
                    for folder in folders {
                        let row = gtk::ListBoxRow::builder()
                            .child(
                                &gtk::Label::builder()
                                    .label(logic::folder_title(&folder))
                                    .xalign(0.0)
                                    .build(),
                            )
                            .build();
                        self.sidebar.append(&row);
                        self.entries.borrow_mut().push(Entry::Folder {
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

    /// Puts account `index`'s name, as it is now, on its heading.
    fn name_heading(&self, index: usize, name: &str) {
        let at = self
            .entries
            .borrow()
            .iter()
            .position(|entry| matches!(entry, Entry::Heading { account } if *account == index));
        let row = at.and_then(|at| self.sidebar.row_at_index(at as i32));
        if let Some(label) = row.and_then(|row| row.child()).and_downcast::<gtk::Label>() {
            label.set_label(name);
        }
    }

    /// Takes account `index`'s lines out of the sidebar.
    fn remove_rows(&self, index: usize) {
        let theirs: Vec<usize> = (self.entries.borrow().iter().enumerate())
            .filter(|(_, entry)| entry.account() == Some(index))
            .map(|(at, _)| at)
            .collect();
        for at in theirs.into_iter().rev() {
            if let Some(row) = self.sidebar.row_at_index(at as i32) {
                self.sidebar.remove(&row);
            }
            self.entries.borrow_mut().remove(at);
        }
    }

    /// Selects the first inbox in the sidebar, which lists it.
    fn open_inbox(&self) {
        let at = self.entries.borrow().iter().position(|entry| {
            matches!(entry, Entry::Folder { folder, .. } if folder.name.eq_ignore_ascii_case("inbox"))
        });
        if let Some(row) = at.and_then(|at| self.sidebar.row_at_index(at as i32)) {
            self.sidebar.select_row(Some(&row));
        }
    }

    /// Shows no folder and no message, and drops what is on its way for them.
    fn close_folder(self: &Rc<Self>) {
        self.listing.borrow_mut().close();
        self.loads.set(self.loads.get() + 1);
        self.list.remove_all();
        *self.more_row.borrow_mut() = None;
        *self.open_message.borrow_mut() = None;
        self.clear_search();
        self.search.set_sensitive(false);
        self.say("", false);
        self.draw_reader();
    }

    /// Opens `folder` of account `account`, listing its newest page, or the newest page of the messages that hold
    /// `query` (the whole folder when it is empty).
    fn load_folder(self: &Rc<Self>, account: usize, folder: String, query: String) {
        let Some(chosen) = self.accounts.borrow().get(account).cloned() else {
            return;
        };
        // The old lines go now: they belong to the old folder, and a click on one must not act in the new one.
        self.showing_drafts.set(false);
        self.search.set_sensitive(true);
        let ticket = self.listing.borrow_mut().open_folder(account, &folder);
        self.listing.borrow_mut().set_query(&query);
        self.loads.set(self.loads.get() + 1);
        self.list.remove_all();
        *self.more_row.borrow_mut() = None;
        *self.open_message.borrow_mut() = None;
        self.say(
            if query.is_empty() {
                "Loading…"
            } else {
                "Searching…"
            },
            false,
        );
        self.draw_reader();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (name, words) = (folder.clone(), query.clone());
            let loaded =
                blocking::unblock(move || backend::page(&chosen, &name, &words, None, PAGE)).await;
            let Some(me) = weak.upgrade() else { return };
            if !me.listing.borrow().folder_wanted(ticket) {
                return;
            }
            match loaded {
                Ok(page) => {
                    me.listing.borrow_mut().fill_page(ticket, page);
                    me.say(&me.count_line(), false);
                    me.draw_list();
                }
                Err(why) => {
                    // Nothing is listed: say why in the list's place too, so a search that failed is not an empty
                    // folder, and let it be asked again (Enter in the box, or the button here).
                    me.listing.borrow_mut().mark_failed(ticket);
                    me.say(&why, true);
                    me.list.remove_all();
                    let again = gtk::Button::with_label("Try again");
                    let (weak, account, folder, query) =
                        (Rc::downgrade(&me), account, folder, query);
                    again.connect_clicked(move |_| {
                        if let Some(me) = weak.upgrade() {
                            me.load_folder(account, folder.clone(), query.clone());
                        }
                    });
                    me.list_state(
                        "dialog-warning-symbolic",
                        &logic::plain_error(&why),
                        Some(&again),
                    );
                    if let Some(row) = me.list.last_child() {
                        row.set_tooltip_text(Some(&why));
                    }
                }
            }
        });
    }

    /// What the status line says of the list as it stands.
    fn count_line(&self) -> String {
        let listing = self.listing.borrow();
        logic::count_line(listing.rows().len(), listing.more(), listing.query())
    }

    /// Looks in the open folder for what the search box holds; an empty box lists the folder.
    fn run_search(self: &Rc<Self>) {
        if self.showing_drafts.get() {
            return;
        }
        let (account, folder) = {
            let listing = self.listing.borrow();
            match listing.open() {
                Some((account, folder)) => (account, folder.to_owned()),
                None => return,
            }
        };
        // Asking for what is listed does nothing; a search that failed is not listed, so Enter asks again.
        let query = self.search.text().trim().to_owned();
        if self.listing.borrow().shows(&query) {
            return;
        }
        self.load_folder(account, folder, query);
    }

    /// Brings the next page of older messages and puts it under the ones listed.
    fn load_older(self: &Rc<Self>) {
        if self.loading_older.replace(true) {
            return;
        }
        let (account, folder, ticket, below, query) = {
            let listing = self.listing.borrow();
            let (Some((account, folder)), Some(below)) = (listing.open(), listing.oldest()) else {
                self.loading_older.set(false);
                return;
            };
            (
                account,
                folder.to_owned(),
                listing.ticket(),
                below,
                listing.query().to_owned(),
            )
        };
        let Some(chosen) = self.accounts.borrow().get(account).cloned() else {
            self.loading_older.set(false);
            return;
        };
        self.say("Loading older messages…", false);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (name, words) = (folder.clone(), query.clone());
            let loaded =
                blocking::unblock(move || backend::page(&chosen, &name, &words, Some(below), PAGE))
                    .await;
            let Some(me) = weak.upgrade() else { return };
            me.loading_older.set(false);
            if !me.listing.borrow().folder_wanted(ticket) {
                return;
            }
            match loaded {
                Ok(page) => {
                    let from = me.listing.borrow().rows().len();
                    // The new lines go under the ones read, which must stay where they are on the screen.
                    let scrolled = me.list.adjustment().map(|adjustment| {
                        let at = adjustment.value();
                        (adjustment, at)
                    });
                    if me.listing.borrow_mut().extend(ticket, below, page) {
                        me.append_rows(from);
                        me.say(&me.count_line(), false);
                        if let Some((adjustment, at)) = scrolled {
                            glib::idle_add_local_once(move || adjustment.set_value(at));
                        }
                    }
                }
                Err(why) => me.say(&why, true),
            }
        });
    }

    /// Asks the open folder for its newest page again and shows what changed, leaving the open message, the
    /// selection, the scroll and the older pages already loaded alone. `by_hand` (the Refresh button) says how it
    /// went; the timer says nothing unless there is something new, so a server that is briefly out of reach does
    /// not nag.
    fn refresh(self: &Rc<Self>, by_hand: bool) {
        if self.refreshing.get() || self.showing_drafts.get() {
            return;
        }
        let picked = self
            .sidebar
            .selected_row()
            .and_then(|row| self.entries.borrow().get(row.index() as usize).cloned());
        let Some(Entry::Folder { account, folder }) = picked else {
            return;
        };
        let Some(chosen) = self.accounts.borrow().get(account).cloned() else {
            return;
        };
        let name = folder.name;
        if !self.listing.borrow().is_open(account, &name) {
            return;
        }
        let query = self.listing.borrow().query().to_owned();
        self.refreshing.set(true);
        if by_hand {
            self.say("Checking for mail…", false);
        }
        let started = self.loads.get();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (asked, words) = (name.clone(), query.clone());
            let loaded =
                blocking::unblock(move || backend::page(&chosen, &asked, &words, None, PAGE)).await;
            let Some(me) = weak.upgrade() else { return };
            me.refreshing.set(false);
            // Something else loaded the list, or the folder, the search or the view changed, while this was away.
            if me.loads.get() != started
                || me.showing_drafts.get()
                || !me.listing.borrow().is_open(account, &name)
                || me.listing.borrow().query() != query
            {
                return;
            }
            let page = match loaded {
                Ok(page) => page,
                Err(why) => {
                    if by_hand {
                        me.say(&why, true);
                    }
                    return;
                }
            };
            let scrolled = me.list.adjustment().map(|adjustment| {
                let at = adjustment.value();
                (adjustment, at)
            });
            let shown = me
                .open_message
                .borrow()
                .as_ref()
                .filter(|(open, folder, _, _)| *open == account && *folder == name)
                .map(|(_, _, uid, _)| *uid);
            let Some(fresh) = me.listing.borrow_mut().refresh(page) else {
                if by_hand {
                    me.say("No new mail.", false);
                }
                return;
            };
            me.quiet.set(true);
            me.draw_list();
            let at = shown.and_then(|uid| {
                me.listing
                    .borrow()
                    .rows()
                    .iter()
                    .position(|row| row.summary.uid == uid)
            });
            if let Some(row) = at.and_then(|at| me.list.row_at_index(at as i32)) {
                me.list.select_row(Some(&row));
            }
            me.quiet.set(false);
            if let Some((adjustment, at)) = scrolled {
                glib::idle_add_local_once(move || adjustment.set_value(at));
            }
            let text = if fresh > 0 {
                format!("{fresh} new message{}", if fresh == 1 { "" } else { "s" })
            } else {
                me.count_line()
            };
            me.say(&text, false);
        });
    }

    /// Draws the whole list: its lines, then "Load older messages" if there are any.
    fn draw_list(self: &Rc<Self>) {
        self.list.remove_all();
        *self.more_row.borrow_mut() = None;
        if self.listing.borrow().rows().is_empty() {
            let caption = match self.listing.borrow().query() {
                "" => "No messages here.".to_owned(),
                query => format!("No messages match “{query}”."),
            };
            self.list_says("mail-unread-symbolic", &caption);
        }
        self.append_rows(0);
    }

    /// Adds the lines from `from` on (the list's lines are in `listing`), and the "Load older messages" line
    /// last, moved down when more lines come.
    fn append_rows(self: &Rc<Self>, from: usize) {
        if let Some(row) = self.more_row.borrow_mut().take() {
            self.list.remove(&row);
        }
        let listing = self.listing.borrow();
        let today = Local::now().date_naive();
        for summary in listing.rows()[from..].iter().map(|row| &row.summary) {
            let line = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let from = gtk::Label::builder()
                .label(if summary.from.is_empty() {
                    "(no sender)"
                } else {
                    &summary.from
                })
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            from.add_css_class("from");
            let date = gtk::Label::builder()
                .label(logic::short_date(
                    &summary.date,
                    today,
                    autark_common::hours::twelve(),
                ))
                .build();
            date.add_css_class("date");
            top.append(&from);
            top.append(&date);
            let subject = gtk::Label::builder()
                .label(if summary.subject.is_empty() {
                    "(no subject)"
                } else {
                    &summary.subject
                })
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            subject.add_css_class("subject");
            line.append(&top);
            line.append(&subject);
            let row = gtk::ListBoxRow::builder().child(&line).build();
            if !summary.is_seen() {
                row.add_css_class("unread");
            }
            self.list.append(&row);
        }
        if listing.more() {
            let label = gtk::Label::builder()
                .label("Load older messages")
                .xalign(0.5)
                .build();
            label.add_css_class("load-older");
            let row = gtk::ListBoxRow::builder()
                .child(&label)
                .selectable(false)
                .build();
            self.list.append(&row);
            *self.more_row.borrow_mut() = Some(row);
        }
    }

    /// Opens a line's message, from the folder the line was listed from.
    fn load_message(self: &Rc<Self>, row: logic::Row, ticket: u32) {
        let logic::Row {
            account,
            folder,
            summary,
        } = row;
        let Some(chosen) = self.accounts.borrow().get(account).cloned() else {
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let name = folder.clone();
            let uid = summary.uid;
            let loaded = blocking::unblock(move || backend::read(&chosen, &name, uid)).await;
            let Some(me) = weak.upgrade() else { return };
            if !me.listing.borrow().wanted(ticket) {
                return;
            }
            match loaded {
                Ok(message) => {
                    // Opening marks it read, in the list too.
                    let index = me.listing.borrow_mut().mark_seen(account, &folder, uid);
                    if let Some(index) = index
                        && let Some(line) = me.list.row_at_index(index as i32)
                    {
                        line.remove_css_class("unread");
                    }
                    *me.open_message.borrow_mut() = Some((account, folder, uid, message));
                    me.draw_reader();
                }
                Err(why) => me.say(&why, true),
            }
        });
    }

    fn draw_reader(self: &Rc<Self>) {
        clear(&self.reader);
        let opened = self.open_message.borrow().clone();
        let Some((account, folder, uid, message)) = opened else {
            if is_frost(&theme::look()) {
                let empty = empty_state("mail-unread-symbolic", "Select a message to read.");
                empty.set_vexpand(true);
                empty.set_valign(gtk::Align::Center);
                self.reader.append(&empty);
                return;
            }
            let empty = gtk::Label::builder()
                .label("Select a message to read.")
                .xalign(0.0)
                .build();
            empty.add_css_class("empty");
            self.reader.append(&empty);
            return;
        };
        let subject = gtk::Label::builder()
            .label(if message.subject.is_empty() {
                "(no subject)"
            } else {
                &message.subject
            })
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .build();
        subject.add_css_class("subject");
        self.reader.append(&subject);
        let people = |list: &[autark_pim::mime::Address]| {
            list.iter()
                .map(|a| {
                    if a.name.is_empty() {
                        a.email.clone()
                    } else {
                        format!("{} <{}>", a.name, a.email)
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        for (label, text) in [
            ("From", people(&message.from)),
            ("To", people(&message.to)),
            ("Cc", people(&message.cc)),
            (
                "Date",
                logic::long_date(&message.date, autark_common::hours::twelve()),
            ),
        ] {
            if text.is_empty() {
                continue;
            }
            let line = gtk::Label::builder()
                .label(format!("{label}: {text}"))
                .xalign(0.0)
                .wrap(true)
                .selectable(true)
                .build();
            line.add_css_class("meta");
            self.reader.append(&line);
        }

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_margin_top(6);
        let mine = self
            .accounts
            .borrow()
            .get(account)
            .map(|a| a.email.clone())
            .unwrap_or_default();
        for (label, mode) in [("Reply", 0), ("Reply all", 1), ("Forward", 2)] {
            let button = gtk::Button::with_label(label);
            let (weak, message, mine) = (Rc::downgrade(self), message.clone(), mine.clone());
            button.connect_clicked(move |_| {
                let Some(me) = weak.upgrade() else { return };
                // A forward takes the message's attachments along.
                let mut draft = match mode {
                    2 => Draft::forward(account, &message),
                    all => Draft::reply(account, &message, &mine, all == 1),
                };
                draft.from = mine.clone();
                // Compose lists only the accounts there are: this one's place among them, by its id.
                let id = me.accounts.borrow().get(account).map(|a| a.id.clone());
                let at = me
                    .accounts()
                    .iter()
                    .position(|a| Some(&a.id) == id.as_ref());
                draft.account = at.unwrap_or_default();
                compose::open(&me, draft);
            });
            buttons.append(&button);
        }
        let delete = gtk::Button::with_label("Delete");
        delete.add_css_class("danger");
        delete.add_css_class("destructive");
        buttons.append(&delete);
        let weak = Rc::downgrade(self);
        delete.connect_clicked(move |button| {
            let Some(me) = weak.upgrade() else { return };
            let Some(chosen) = me.accounts.borrow().get(account).cloned() else {
                return;
            };
            button.set_sensitive(false);
            let folder = folder.clone();
            glib::spawn_future_local(async move {
                let (name, from_folder) = (folder.clone(), folder.clone());
                match blocking::unblock(move || backend::trash(&chosen, &name, uid)).await {
                    Ok(()) => {
                        me.say("Moved to the Trash.", false);
                        // Only a folder still open is reloaded: you may have gone on to another meanwhile.
                        if me.listing.borrow().is_open(account, &from_folder) {
                            let query = me.listing.borrow().query().to_owned();
                            me.load_folder(account, from_folder, query);
                        }
                    }
                    Err(why) => me.say(&why, true),
                }
            });
        });
        self.reader.append(&buttons);

        if !message.attachments.is_empty() {
            // Wraps onto more lines, so many or long names never widen the reader (and so the window).
            let files = gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .max_children_per_line(4)
                .column_spacing(8)
                .row_spacing(8)
                .homogeneous(false)
                .build();
            files.set_margin_top(6);
            for attachment in &message.attachments {
                let button = chip(&format!(
                    "{}  ({})",
                    attachment.name,
                    logic::size_text(attachment.data.len())
                ));
                let (weak, attachment) = (Rc::downgrade(self), attachment.clone());
                button.connect_clicked(move |_| {
                    let Some(me) = weak.upgrade() else { return };
                    match save(&attachment.name, &attachment.data) {
                        Ok(path) => me.say(&format!("Saved {}", path.display()), false),
                        Err(why) => me.say(&why, true),
                    }
                });
                files.append(&button);
            }
            self.reader.append(&files);
        }

        let body = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk::WrapMode::Word)
            .vexpand(true)
            .build();
        let parsed = logic::body(&message);
        body.buffer().set_text(&parsed.text);
        self.link_body(&body, parsed.links);
        self.reader.append(
            &gtk::ScrolledWindow::builder()
                .child(&body)
                .vexpand(true)
                .margin_top(10)
                .build(),
        );
    }
}

impl Mail {
    /// Makes the links of a message's text work: underlined, a pointer and the address on hover, and a click opens
    /// the address in the desktop's browser (or mail app). A click that ends a text selection opens nothing.
    fn link_body(self: &Rc<Self>, body: &gtk::TextView, links: Vec<logic::Link>) {
        if links.is_empty() {
            return;
        }
        let buffer = body.buffer();
        let tag = gtk::TextTag::builder()
            .name("link")
            .underline(gtk::pango::Underline::Single)
            .build();
        buffer.tag_table().add(&tag);
        // A link whose words look like another site than the one it goes to (a phishing sign) is underlined in
        // red, in a wave, and its hover text says so.
        let odd = gtk::TextTag::builder()
            .name("link-odd")
            .underline(gtk::pango::Underline::Error)
            .underline_rgba(&gtk::gdk::RGBA::new(0.80, 0.10, 0.10, 1.0))
            .build();
        buffer.tag_table().add(&odd);
        let mut warnings = Vec::with_capacity(links.len());
        for link in &links {
            let (start, end) = (
                buffer.iter_at_offset(i32::try_from(link.start).unwrap_or(i32::MAX)),
                buffer.iter_at_offset(i32::try_from(link.end).unwrap_or(i32::MAX)),
            );
            buffer.apply_tag(&tag, &start, &end);
            let warning = logic::link_warning(&buffer.text(&start, &end, false), &link.url);
            if warning.is_some() {
                buffer.apply_tag(&odd, &start, &end);
            }
            warnings.push(warning);
        }
        let links = Rc::new(links.into_iter().zip(warnings).collect::<Vec<_>>());
        // The address under a point of the view, and what to warn of about it.
        let under = {
            let (body, links) = (body.clone(), links.clone());
            move |x: f64, y: f64| -> Option<(String, Option<String>)> {
                let (x, y) =
                    body.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
                let iter = body.iter_at_location(x, y)?;
                // Right of the end of a line (or below the last) GTK answers with the line's last place: that is
                // no click on the character there, so it must be on the character's own box.
                let own = body.iter_location(&iter);
                if iter.char() == '\n'
                    || iter.is_end()
                    || !(own.x()..own.x() + own.width()).contains(&x)
                    || !(own.y()..own.y() + own.height()).contains(&y)
                {
                    return None;
                }
                let at = usize::try_from(iter.offset()).ok()?;
                // The links are in order: the first that does not end before the point.
                let (link, warning) =
                    links.get(links.partition_point(|(link, _)| link.end <= at))?;
                (link.start <= at).then(|| (link.url.clone(), warning.clone()))
            }
        };
        let motion = gtk::EventControllerMotion::new();
        {
            let (body, under) = (body.clone(), under.clone());
            motion.connect_motion(move |_, x, y| {
                let hint = under(x, y).map(|(url, warning)| match warning {
                    Some(warning) => format!("{warning}\n{url}"),
                    None => url,
                });
                body.set_cursor_from_name(Some(if hint.is_some() { "pointer" } else { "text" }));
                if body.tooltip_text().as_deref() != hint.as_deref() {
                    body.set_tooltip_text(hint.as_deref());
                }
            });
        }
        body.add_controller(motion);
        let click = gtk::GestureClick::builder().button(1).build();
        let weak = Rc::downgrade(self);
        let view = body.clone();
        click.connect_released(move |_, _, x, y| {
            if view.buffer().has_selection() {
                return;
            }
            let (Some(me), Some((url, _))) = (weak.upgrade(), under(x, y)) else {
                return;
            };
            if let Err(why) =
                gtk::gio::AppInfo::launch_default_for_uri(&url, None::<&gtk::gio::AppLaunchContext>)
            {
                me.say(&format!("Could not open {url}: {}", why.message()), true);
            }
        });
        body.add_controller(click);
    }
}

/// Saves an attachment in Downloads under its own name (only the file name part), never over another file.
fn save(name: &str, data: &[u8]) -> Result<std::path::PathBuf, String> {
    let base = std::path::Path::new(name)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty() && !name.starts_with('.'))
        .unwrap_or_else(|| "attachment".to_owned());
    let dir =
        std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Downloads");
    std::fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let (stem, extension) = match base.rsplit_once('.') {
        Some((stem, extension)) => (stem.to_owned(), format!(".{extension}")),
        None => (base.clone(), String::new()),
    };
    for n in 0..1000 {
        let file = if n == 0 {
            base.clone()
        } else {
            format!("{stem} ({n}){extension}")
        };
        let path = dir.join(file);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut out) => {
                std::io::Write::write_all(&mut out, data)
                    .map_err(|err| format!("{}: {err}", path.display()))?;
                return Ok(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("{}: {err}", path.display())),
        }
    }
    Err("too many files with that name".to_owned())
}
