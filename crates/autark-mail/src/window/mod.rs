//! The mail window: the sidebar on the left; beside it a toolbar, one sheet with the list and the open message,
//! and a status bar. This holds the window and what is open in it; each part of it is a module of its own.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use autark_accounts::model::Account;
use autark_common::theme::{self, Design, Palette};
use autark_common::{app, chrome, kit};
use autark_pim::imap::Folder;
use autark_pim::mime::Message;
use gtk::glib;
use gtk::prelude::*;

use crate::compose::{self, Compose};
use crate::drafts::Draft;
use crate::{backend, logic};

pub mod art;
mod drafts_page;
pub mod files;
mod home;
mod list;
pub mod net;
pub mod pills;
mod reader;
mod search;
mod sidebar;
mod states;
mod statusbar;

/// How many messages a folder (or a search) lists at a time; "Load older messages" brings the next page.
const PAGE: usize = 100;

/// How often what is listed is asked for new mail, and the Inboxes for their unread, in seconds.
const REFRESH_SECONDS: u32 = 60;

/// The Refresh button's sign, on 24 units.
const REFRESH: &str = "M19 12A7 7 0 1 1 16.6 6.7M17 3L17 7.2L12.8 7.2";

/// Below this window width the search box gives the title room.
const NARROW: i32 = 1100;

/// What a check of all the Inboxes says once every one has answered.
#[derive(Debug, PartialEq, Eq)]
enum Checked {
    /// Nothing: the status stays as it is.
    Quiet,
    New(usize),
    NoNew,
    /// The list as it stands, and whose mail didn't come.
    Line,
}

/// The Refresh button (`by_hand`) always says how it went; the timer speaks only of something new, or of a list that
/// changed with every Inbox reached, so a server that is briefly out of reach does not nag.
fn checked(by_hand: bool, fresh: usize, changed: bool, missed: bool) -> Checked {
    if fresh > 0 {
        Checked::New(fresh)
    } else if by_hand && !changed && !missed {
        Checked::NoNew
    } else if by_hand || (changed && !missed) {
        Checked::Line
    } else {
        Checked::Quiet
    }
}

fn new_messages(count: usize) -> String {
    format!("{count} new message{}", if count == 1 { "" } else { "s" })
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
    /// Each part of the window keeps what is its own.
    sidebar: sidebar::State,
    list: list::State,
    reader: reader::State,
    statusbar: statusbar::State,
    search: search::State,
    drafts_page: drafts_page::State,
    #[allow(dead_code)] // Filled by the attachments' cards.
    files: files::State,
    #[allow(dead_code)] // Filled by Home.
    home: home::State,
    states: states::State,
    net: net::State,
    /// The toolbar's "New message" and Refresh: nothing to write from, or to check, until there is an account.
    new_buttons: Vec<gtk::Button>,
    /// The open folder and its list; each line keeps its own folder, and a slow answer for something no longer
    /// shown is dropped.
    listing: RefCell<logic::Listing>,
    /// The open message, with where it came from.
    open_message: RefCell<Option<(usize, String, u32, Message)>>,
    /// The compose windows open now, to keep their drafts when Mail closes.
    composing: RefCell<Vec<Weak<Compose>>>,
    /// What the sidebar has open, over the sheet.
    title: gtk::Label,
    /// The window buttons, over the sidebar in Frost and in the toolbar in Linen.
    controls: gtk::WindowControls,
    sidebar_head: gtk::Box,
    toolbar: gtk::Box,
    /// How many Inboxes "Load older messages" still waits for.
    older_waiting: Cell<usize>,
    /// The Inbox message last drawn, so its account's unread is asked for once when it is opened.
    last_read: RefCell<Option<(usize, String, u32)>>,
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
    pub fn hold(self: &Rc<Self>, account: Account) {
        // Nothing is in the way any more, as after a real read: the page of the one that failed takes the list's room.
        states::show(self, states::Show::Read);
        let inbox = Folder {
            name: "INBOX".to_owned(),
            delimiter: "/".to_owned(),
            flags: Vec::new(),
        };
        sidebar::add_accounts(self, vec![(account, Ok(vec![inbox]))]);
    }
}

/// An account with its folders, or why they could not be listed.
type WithFolders = (Account, Result<Vec<Folder>, String>);

fn with_folders<'a>(accounts: impl Iterator<Item = &'a Account>) -> Vec<WithFolders> {
    accounts
        .map(|account| (account.clone(), backend::folders(account)))
        .collect()
}

fn ink(palette: &Palette) -> &str {
    &palette.text
}

fn on_accent(palette: &Palette) -> &str {
    &palette.on_accent
}

/// Puts the window buttons in `bar`, first or `last` of it.
fn place_controls(controls: &gtk::WindowControls, bar: &gtk::Box, last: bool) {
    if controls.parent().as_ref() != Some(bar.upcast_ref()) {
        if let Some(parent) = controls.parent().and_downcast::<gtk::Box>() {
            parent.remove(controls);
        }
        bar.append(controls);
    }
    if !last {
        bar.reorder_child_after(controls, None::<&gtk::Widget>);
    } else if let Some(end) = bar
        .last_child()
        .filter(|end| end != controls.upcast_ref::<gtk::Widget>())
    {
        bar.reorder_child_after(controls, Some(&end));
    }
}

/// Whether the window is drawn in Frost: where its buttons sit.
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
        // No title bar of GTK's: the sidebar reaches the window's top, and the toolbar is the content's first row.
        window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

        let sidebar = sidebar::State::default();
        sidebar.view.add_css_class("app-list");
        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .child(&sidebar.view)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let statusbar = statusbar::State::default();
        let sidebar_head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sidebar_head.add_css_class("sidebar-head");
        let left = gtk::Box::new(gtk::Orientation::Vertical, 0);
        left.add_css_class("sidebar");
        left.add_css_class("app-sidebar");
        left.set_size_request(220, -1);
        // Its rows' names expand, which would have the sidebar share the window's extra width.
        left.set_hexpand(false);
        left.append(&gtk::WindowHandle::builder().child(&sidebar_head).build());
        left.append(&sidebar_scroll);

        let list = list::State::default();
        list.view.add_css_class("app-list");
        let list_scroll = gtk::ScrolledWindow::builder()
            .child(&list.view)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let search = search::State::default();
        search
            .entry
            .set_placeholder_text(Some("Search this folder"));
        search.entry.add_css_class("app-search");
        search.entry.set_valign(gtk::Align::Center);
        // Its width is the one asked for below, not the text's.
        search.entry.set_width_chars(1);
        search.entry.set_max_width_chars(1);
        search.entry.set_size_request(220, -1);
        let middle = gtk::Box::new(gtk::Orientation::Vertical, 0);
        middle.add_css_class("messages");
        middle.add_css_class("app-content");
        middle.set_size_request(340, -1);
        middle.set_hexpand(false);
        middle.append(&list_scroll);

        let reader = reader::State::default();
        reader.view.add_css_class("reader");
        reader.view.add_css_class("app-content");
        reader.view.set_hexpand(true);

        let title = gtk::Label::builder()
            .label("All inboxes")
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        title.add_css_class("app-title");
        let refresh = gtk::Button::builder()
            .child(&kit::sign(REFRESH, 16, ink))
            .tooltip_text("Refresh")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "refresh"])
            .build();
        refresh.update_property(&[gtk::accessible::Property::Label("Refresh")]);
        let words = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        words.append(&kit::sign(sidebar::UNSENT.1, 16, on_accent));
        words.append(&gtk::Label::new(Some("New message")));
        let new = gtk::Button::builder()
            .child(&words)
            .valign(gtk::Align::Center)
            .css_classes(["primary", "new-message"])
            .build();
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        toolbar.add_css_class("toolbar");
        toolbar.add_css_class("app-header");
        toolbar.append(&title);
        toolbar.append(&refresh);
        toolbar.append(&search.entry);
        toolbar.append(&new);
        let controls = chrome::controls(true);

        // The list and the message as one sheet on the window's glass; the folders stay on the glass.
        let sheet = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sheet.add_css_class("app-sheet");
        sheet.set_overflow(gtk::Overflow::Hidden);
        sheet.set_vexpand(true);
        sheet.append(&middle);
        sheet.append(&reader.view);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_hexpand(true);
        content.append(&gtk::WindowHandle::builder().child(&toolbar).build());
        content.append(&sheet);
        content.append(&statusbar.bar);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.append(&left);
        root.append(&content);
        window.set_child(Some(&root));

        let me = Rc::new(Self {
            window,
            accounts: RefCell::default(),
            gone: RefCell::default(),
            reading: Cell::new(false),
            reads: Cell::new(0),
            again: Cell::new(false),
            sidebar,
            list,
            reader,
            statusbar,
            search,
            drafts_page: Default::default(),
            files: Default::default(),
            home: Default::default(),
            states: states::State::new(&middle),
            net: Default::default(),
            new_buttons: vec![new.clone(), refresh.clone()],
            listing: RefCell::default(),
            open_message: RefCell::default(),
            composing: RefCell::default(),
            title,
            controls,
            sidebar_head,
            toolbar,
            older_waiting: Cell::new(0),
            last_read: RefCell::default(),
            refreshing: Cell::new(false),
            loads: Cell::new(0),
            quiet: Cell::new(false),
        });
        sidebar::connect(&me);
        list::connect(&me);
        search::connect(&me);
        let weak = Rc::downgrade(&me);
        me.statusbar.retry.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.load_accounts();
                }
            }
        });
        me.statusbar.unlock.connect_clicked({
            let weak = weak.clone();
            move |button| {
                if let Some(me) = weak.upgrade() {
                    states::unlock(&me, button);
                }
            }
        });
        for button in &me.new_buttons {
            button.set_sensitive(false);
        }
        // Nothing to search until a folder is open.
        me.search.entry.set_sensitive(false);
        new.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(me) = weak.upgrade() {
                    compose::open(&me, Draft::default());
                }
            }
        });
        refresh.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.refresh(true);
                }
            }
        });
        me.window.connect_realize({
            let weak = weak.clone();
            move |window| {
                let Some(surface) = window.surface() else {
                    return;
                };
                let weak = weak.clone();
                surface.connect_layout(move |_, _, _| {
                    let weak = weak.clone();
                    // After the window has taken the new size.
                    glib::idle_add_local_once(move || {
                        if let Some(me) = weak.upgrade() {
                            let width = if me.window.width() < NARROW { 180 } else { 220 };
                            me.search.entry.set_size_request(width, -1);
                        }
                    });
                });
            }
        });
        // New mail comes by itself: what is listed is asked again every minute, quietly.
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
            let held = keep.borrow().clone();
            if let Some(me) = held {
                // Open compose windows close with this one: what they hold is written to disk first. One that can't
                // be written stops the close, and is shown with the reason.
                let open: Vec<Rc<Compose>> = me
                    .composing
                    .borrow()
                    .iter()
                    .filter_map(Weak::upgrade)
                    .collect();
                for compose in open {
                    if compose.keep().is_none() {
                        compose.window.present();
                        return glib::Propagation::Stop;
                    }
                }
                keep.take();
                glib::idle_add_local_once(move || drop(me));
            }
            glib::Propagation::Proceed
        });
        me.dress(&theme::look());
        let weak = Rc::downgrade(&me);
        theme::on_change(move |look| {
            if let Some(me) = weak.upgrade() {
                me.dress(look);
                // What the look draws differently: the empty states.
                if me.open_message.borrow().is_none() {
                    me.draw_reader();
                }
                if me.drafts_page.showing.get() {
                    drafts_page::draw(&me);
                } else if me.listing.borrow().rows().is_empty()
                    && !me.listing.borrow().failed()
                    && !me.listing.borrow().waiting()
                    && !sidebar::is_empty(&me)
                {
                    list::draw(&me);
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
        net::watch(&me);
        me
    }

    /// Frost has the window buttons over the sidebar, on the glass; Linen has them in the toolbar.
    fn dress(&self, look: &theme::Look) {
        let frost = is_frost(look);
        self.sidebar_head.set_visible(frost);
        let bar = if frost {
            &self.sidebar_head
        } else {
            &self.toolbar
        };
        place_controls(&self.controls, bar, !frost && !look.theme.dots());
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
        drafts_page::changed(self);
    }

    /// A draft was written to disk; `new` when there is one more of them for it.
    pub fn draft_written(self: &Rc<Self>, new: bool) {
        drafts_page::wrote(self, new);
    }

    pub fn say(&self, text: &str, error: bool) {
        statusbar::say(self, text, error);
    }

    /// A message has gone: said with a tick, or with a warning when no copy of it was filed.
    pub fn sent(&self, line: &str, filed: bool) {
        let sign = if filed {
            "M5 12.5L10 17.5L19 7"
        } else {
            "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8"
        };
        statusbar::say_with_sign(self, sign, line);
    }

    /// The message list's place, for what there is no list of: a caption and, if given, a button under it.
    fn list_state(&self, icon: &str, caption: &str, button: Option<&gtk::Button>) {
        let empty = empty_state(icon, caption);
        if let Some(button) = button {
            button.set_halign(gtk::Align::Center);
            empty.append(button);
        }
        self.list.view.append(
            &gtk::ListBoxRow::builder()
                .child(&empty)
                .selectable(false)
                .activatable(false)
                .css_classes(["heading"])
                .build(),
        );
    }

    /// Signs in to every account for its folders.
    fn load_accounts(self: &Rc<Self>) {
        let read = self.begin_read();
        states::show(self, states::Show::SigningIn(&[]));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let accounts = blocking::unblock(backend::accounts).await;
            // `None` too when a newer read has begun: its answer is the one to take.
            let wanted = || weak.upgrade().filter(|me| me.reads.get() == read);
            let Some(me) = wanted() else { return };
            let accounts = match accounts {
                Ok(accounts) => accounts,
                Err(why) => {
                    states::show(&me, states::Show::CannotRead(why));
                    return me.read_done();
                }
            };
            // Signing in can take a while: who is being signed in to is shown meanwhile.
            if me.accounts.borrow().is_empty() {
                me.accounts.borrow_mut().clone_from(&accounts);
            }
            states::show(&me, states::Show::SigningIn(&accounts));
            drop(me);
            let (accounts, folders) = blocking::unblock(move || {
                let folders = with_folders(accounts.iter());
                (accounts, folders)
            })
            .await;
            let Some(me) = wanted() else { return };
            states::show(&me, states::Show::Read);
            me.fill_sidebar(accounts, folders);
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
                    states::show(&me, states::Show::ReadAgain);
                    me.change_sidebar(accounts, new);
                }
                Err(why) => states::show(&me, states::Show::CannotRead(why)),
            }
            me.read_done();
        });
    }

    fn begin_read(&self) -> u32 {
        self.reading.set(true);
        self.reads.set(self.reads.get() + 1);
        self.reads.get()
    }

    fn read_done(self: &Rc<Self>) {
        self.reading.set(false);
        if self.again.replace(false) {
            self.accounts_changed();
        }
    }

    /// Fills the sidebar afresh and opens All inboxes.
    fn fill_sidebar(self: &Rc<Self>, accounts: Vec<Account>, folders: Vec<WithFolders>) {
        self.close_folder();
        self.gone.borrow_mut().clear();
        sidebar::clear(self);
        *self.accounts.borrow_mut() = accounts;
        if folders.is_empty() {
            self.title.set_label("All inboxes");
            return states::show(self, states::Show::NoAccounts);
        }
        for button in &self.new_buttons {
            button.set_sensitive(true);
        }
        sidebar::add_places(self);
        let problems = sidebar::add_accounts(self, folders);
        self.drafts_changed();
        if problems.is_empty() {
            self.say("", false);
        } else {
            states::show(self, states::Show::Problems(&problems));
        }
        sidebar::open_all(self);
        self.recount_all();
    }

    /// Takes the accounts not in `listed` out of the sidebar and puts the `new` ones at its end.
    fn change_sidebar(self: &Rc<Self>, listed: Vec<Account>, new: Vec<WithFolders>) {
        if listed.is_empty() {
            return self.fill_sidebar(listed, new);
        }
        let had = self.accounts.borrow().clone();
        let open = self.listing.borrow().open().map(|(account, _)| account);
        // Whether the Inboxes listed together are other ones now.
        let mut changed = !new.is_empty();
        for (index, account) in had.iter().enumerate() {
            match listed.iter().find(|a| a.id == account.id) {
                Some(now) => {
                    self.accounts.borrow_mut()[index] = now.clone();
                    sidebar::name_heading(self, index, &now.name);
                }
                None => {
                    sidebar::remove_rows(self, index);
                    changed |= self.gone.borrow_mut().insert(account.id.clone());
                    if open == Some(index) {
                        self.close_folder();
                    }
                }
            }
        }
        let problems = sidebar::add_accounts(self, new);
        if !problems.is_empty() {
            states::show(self, states::Show::Problems(&problems));
        }
        if changed {
            states::accounts_changed(self);
        }
        if self.listing.borrow().all_open() {
            if changed {
                self.reload_all();
            }
        } else if self.listing.borrow().open().is_none() && !self.drafts_page.showing.get() {
            sidebar::open_all(self);
        }
        self.recount_all();
    }

    /// Shows no folder and no message, and drops what is on its way for them.
    fn close_folder(self: &Rc<Self>) {
        self.listing.borrow_mut().close();
        self.loads.set(self.loads.get() + 1);
        list::clear(self);
        *self.open_message.borrow_mut() = None;
        search::clear(self);
        self.search.entry.set_sensitive(false);
        search::show(self, search::Phase::Closed);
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
        self.drafts_page.showing.set(false);
        self.search.entry.set_sensitive(true);
        let ticket = self.listing.borrow_mut().open_folder(account, &folder);
        self.listing.borrow_mut().set_query(&query);
        self.loads.set(self.loads.get() + 1);
        list::clear(self);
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
        if !search::show(self, search::Phase::Going) {
            list::loading(self);
        }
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
                    if !search::show(&me, search::Phase::Found) {
                        list::draw(&me);
                    }
                    states::show(&me, states::Show::Reached);
                    home::listed(&me);
                }
                Err(why) => {
                    // Nothing is listed: say why in the list's place too, so a search that failed is not an empty
                    // folder, and let it be asked again (Enter in the box, or the button here).
                    me.listing.borrow_mut().mark_failed(ticket);
                    me.say(&why, true);
                    if !search::show(&me, search::Phase::Failed(&why))
                        && !states::folder_failed(&me, &why)
                    {
                        list::failed(&me, account, folder, query, &why);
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

    /// The accounts there are now, each with its number.
    fn numbered(&self) -> Vec<(usize, Account)> {
        let gone = self.gone.borrow();
        (self.accounts.borrow().iter().enumerate())
            .filter(|(_, account)| !gone.contains(&account.id))
            .map(|(index, account)| (index, account.clone()))
            .collect()
    }

    /// Lists the Inboxes of every account together, newest first, or what in them holds `query`. Each comes as its
    /// server answers.
    fn load_all(self: &Rc<Self>, query: String) {
        let inboxes = self.numbered();
        let asked: Vec<(usize, String)> = inboxes
            .iter()
            .map(|(index, _)| (*index, "INBOX".to_owned()))
            .collect();
        self.drafts_page.showing.set(false);
        self.search.entry.set_sensitive(true);
        let ticket = self.listing.borrow_mut().open_all(&asked);
        self.listing.borrow_mut().set_query(&query);
        self.loads.set(self.loads.get() + 1);
        self.older_waiting.set(0);
        list::clear(self);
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
        if !search::show(self, search::Phase::Going) {
            list::loading(self);
        }
        for (index, chosen) in inboxes {
            let weak = Rc::downgrade(self);
            let (words, again) = (query.clone(), query.clone());
            glib::spawn_future_local(async move {
                let loaded =
                    blocking::unblock(move || backend::page(&chosen, "INBOX", &words, None, PAGE))
                        .await;
                let Some(me) = weak.upgrade() else { return };
                if !me.listing.borrow_mut().fill_inbox(ticket, index, loaded) {
                    return;
                }
                me.all_arrived(again);
            });
        }
    }

    /// Shows what the Inboxes have answered so far of `query`. Nothing is said to be empty while one has yet to
    /// answer.
    fn all_arrived(self: &Rc<Self>, query: String) {
        let (waiting, empty, failed, why) = {
            let listing = self.listing.borrow();
            let why = listing.failures().first().map(|(_, why)| why.to_string());
            (
                listing.waiting(),
                listing.rows().is_empty(),
                listing.failed(),
                why,
            )
        };
        if waiting && empty {
            return;
        }
        self.say_all();
        if !waiting {
            states::show(self, states::Show::Listed { fresh: 0 });
        }
        match why.filter(|_| failed && !waiting) {
            // Not one was reached: the list's place says so, as for a folder.
            Some(why) => {
                if !search::show(self, search::Phase::Failed(&why))
                    && !states::folder_failed(self, &why)
                {
                    list::clear(self);
                    let again = gtk::Button::with_label("Try again");
                    let weak = Rc::downgrade(self);
                    again.connect_clicked(move |_| {
                        if let Some(me) = weak.upgrade() {
                            me.load_all(query.clone());
                        }
                    });
                    self.list_state(
                        "dialog-warning-symbolic",
                        &logic::plain_error(&why),
                        Some(&again),
                    );
                }
            }
            None => {
                if !search::show(self, search::Phase::Found) {
                    self.redraw_list();
                }
                states::show(self, states::Show::Reached);
                home::listed(self);
            }
        }
    }

    /// What the status bar says of the list of all Inboxes, naming the accounts that didn't answer.
    fn say_all(&self) {
        let names: Vec<String> = (self.accounts.borrow().iter())
            .map(|account| account.name.clone())
            .collect();
        let (line, raw) = {
            let listing = self.listing.borrow();
            let raw: Vec<String> = (listing.failures().iter())
                .map(|(_, why)| why.to_string())
                .collect();
            (listing.all_count_line(&names), raw)
        };
        if raw.is_empty() {
            self.say(&line, false);
        } else {
            statusbar::missed(self, &line, &raw);
        }
    }

    /// Lists the Inboxes again after the accounts changed; the open message stays while its account is still here.
    fn reload_all(self: &Rc<Self>) {
        let query = self.listing.borrow().query().to_owned();
        let open = self.open_message.borrow().clone();
        self.load_all(query);
        let here = |index: usize| self.numbered().iter().any(|(number, _)| *number == index);
        if let Some(open) = open.filter(|open| here(open.0)) {
            *self.open_message.borrow_mut() = Some(open);
            self.draw_reader();
        }
    }

    /// Brings the next older page of every Inbox that has one, and lists what they add.
    fn load_older_all(self: &Rc<Self>) {
        if self.older_waiting.get() > 0 {
            return;
        }
        let (older, ticket, query) = {
            let listing = self.listing.borrow();
            (
                listing.older(),
                listing.ticket(),
                listing.query().to_owned(),
            )
        };
        let asks: Vec<_> = older
            .into_iter()
            .filter_map(|(index, folder, below)| {
                let chosen = self.accounts.borrow().get(index).cloned()?;
                Some((index, chosen, folder, below))
            })
            .collect();
        if asks.is_empty() {
            return;
        }
        self.older_waiting.set(asks.len());
        self.say("Loading older messages…", false);
        for (index, chosen, folder, below) in asks {
            let weak = Rc::downgrade(self);
            let words = query.clone();
            glib::spawn_future_local(async move {
                let loaded =
                    blocking::unblock(move || backend::page(&chosen, &folder, &words, below, PAGE))
                        .await;
                let Some(me) = weak.upgrade() else { return };
                if me.listing.borrow().ticket() != ticket {
                    return;
                }
                me.older_waiting
                    .set(me.older_waiting.get().saturating_sub(1));
                if me
                    .listing
                    .borrow_mut()
                    .extend_inbox(ticket, index, below, loaded)
                {
                    me.redraw_list();
                }
                if me.older_waiting.get() == 0 {
                    me.say_all();
                }
            });
        }
    }

    /// Draws the list again where it stands: the scroll stays, and the open message stays the selected line.
    fn redraw_list(self: &Rc<Self>) {
        let scrolled = self.list.view.adjustment().map(|adjustment| {
            let at = adjustment.value();
            (adjustment, at)
        });
        self.quiet.set(true);
        list::draw(self);
        let at = (self.open_message.borrow().as_ref()).and_then(|(account, folder, uid, _)| {
            self.listing.borrow().position(*account, folder, *uid)
        });
        if let Some(row) = at.and_then(|at| list::row_of(self, at)) {
            self.list.view.select_row(Some(&row));
        }
        self.quiet.set(false);
        if let Some((adjustment, at)) = scrolled {
            glib::idle_add_local_once(move || adjustment.set_value(at));
        }
    }

    /// Asks how much of account `index`'s Inbox is unread; the count shown stays when that can't be told.
    fn recount(self: &Rc<Self>, index: usize) {
        let Some(chosen) = self.accounts.borrow().get(index).cloned() else {
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let id = chosen.id.clone();
            let unread = blocking::unblock(move || backend::unread(&chosen)).await;
            let (Some(me), Ok(unread)) = (weak.upgrade(), unread) else {
                return;
            };
            if me
                .numbered()
                .iter()
                .any(|(at, a)| *at == index && a.id == id)
            {
                sidebar::set_unread(&me, index, unread);
            }
        });
    }

    fn recount_all(self: &Rc<Self>) {
        for (index, _) in self.numbered() {
            self.recount(index);
        }
    }

    /// Asks what is listed for its newest page again and shows what changed, leaving the open message, the
    /// selection, the scroll and the older pages already loaded alone; the unread counts are asked for too.
    /// `by_hand` (the Refresh button) says how it went; the timer says nothing unless there is something new, so a
    /// server that is briefly out of reach does not nag.
    fn refresh(self: &Rc<Self>, by_hand: bool) {
        self.recount_all();
        if self.refreshing.get() || self.drafts_page.showing.get() {
            return;
        }
        if self.listing.borrow().all_open() {
            return self.refresh_all(by_hand);
        }
        let open = (self.listing.borrow().open()).map(|(account, name)| (account, name.to_owned()));
        let Some((account, name)) = open else {
            return;
        };
        let Some(chosen) = self.accounts.borrow().get(account).cloned() else {
            return;
        };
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
                || me.drafts_page.showing.get()
                || !me.listing.borrow().is_open(account, &name)
                || me.listing.borrow().query() != query
            {
                return;
            }
            let page = match loaded {
                Ok(page) => page,
                Err(why) => {
                    let why = &why;
                    states::show(&me, states::Show::CheckFailed { why, by_hand });
                    return;
                }
            };
            states::show(&me, states::Show::Reached);
            let Some(fresh) = me.listing.borrow_mut().refresh(page) else {
                if by_hand {
                    me.say("No new mail.", false);
                }
                return;
            };
            me.redraw_list();
            let text = if fresh > 0 {
                new_messages(fresh)
            } else {
                me.count_line()
            };
            me.say(&text, false);
            home::listed(&me);
        });
    }

    /// `refresh` for all the Inboxes: each is asked, and what the status says waits for the last.
    fn refresh_all(self: &Rc<Self>, by_hand: bool) {
        let inboxes = self.numbered();
        if inboxes.is_empty() {
            return;
        }
        let query = self.listing.borrow().query().to_owned();
        let ticket = self.listing.borrow().ticket();
        self.refreshing.set(true);
        if by_hand {
            self.say("Checking for mail…", false);
        }
        let started = self.loads.get();
        let pending = Rc::new(Cell::new(inboxes.len()));
        // How many are new, and whether anything changed.
        let tally = Rc::new(Cell::new((0, false)));
        for (index, chosen) in inboxes {
            let weak = Rc::downgrade(self);
            let words = query.clone();
            let (pending, tally) = (pending.clone(), tally.clone());
            glib::spawn_future_local(async move {
                let loaded =
                    blocking::unblock(move || backend::page(&chosen, "INBOX", &words, None, PAGE))
                        .await;
                let Some(me) = weak.upgrade() else { return };
                let brought = (me.loads.get() == started)
                    .then(|| me.listing.borrow_mut().refresh_inbox(ticket, index, loaded))
                    .flatten();
                if let Some(new) = brought {
                    tally.set((tally.get().0 + new, true));
                    // Drawn at once, not when all have answered: a line pressed meanwhile is the message it shows.
                    if !me.drafts_page.showing.get() {
                        me.redraw_list();
                    }
                }
                pending.set(pending.get() - 1);
                if pending.get() > 0 {
                    return;
                }
                me.refreshing.set(false);
                if me.loads.get() != started || me.drafts_page.showing.get() {
                    return;
                }
                let (fresh, changed) = tally.get();
                if changed {
                    home::listed(&me);
                }
                let missed = !me.listing.borrow().failures().is_empty();
                match checked(by_hand, fresh, changed, missed) {
                    Checked::Quiet => {}
                    Checked::New(count) => me.say(&new_messages(count), false),
                    Checked::NoNew => me.say("No new mail.", false),
                    Checked::Line => me.say_all(),
                }
                states::show(&me, states::Show::Listed { fresh });
            });
        }
    }

    /// Draws the reader afresh: the open message, or what stands there when there is none.
    fn draw_reader(self: &Rc<Self>) {
        clear(&self.reader.view);
        // The drafts are on no server: there is nothing to check there.
        if let Some(refresh) = self.new_buttons.get(1) {
            refresh.set_sensitive(!self.drafts_page.showing.get() && !self.accounts().is_empty());
        }
        let opened = self.open_message.borrow().clone();
        match opened {
            Some((account, folder, uid, message)) => {
                // Opening it marked it read: its account has one unread fewer.
                let now = Some((account, folder.clone(), uid));
                if folder.eq_ignore_ascii_case("inbox")
                    && self.last_read.replace(now.clone()) != now
                {
                    self.recount(account);
                }
                reader::draw(self, account, folder, uid, message);
            }
            None => {
                // What is in the way comes first; it never stands over the drafts or a search.
                let drawn = states::draw(self)
                    || list::draw_alone(self)
                    || search::draw(self)
                    || if self.drafts_page.showing.get() {
                        drafts_page::sheets(self)
                    } else {
                        home::draw(self)
                    };
                if !drawn {
                    reader::nothing(self);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_minute_check_of_all_inboxes_is_quiet_when_one_is_not_reached() {
        for (by_hand, fresh, changed, missed, said) in [
            (false, 0, false, false, Checked::Quiet),
            (false, 0, true, true, Checked::Quiet),
            (false, 0, false, true, Checked::Quiet),
            (false, 0, true, false, Checked::Line),
            (false, 2, true, true, Checked::New(2)),
            (true, 0, false, false, Checked::NoNew),
            (true, 0, false, true, Checked::Line),
            (true, 0, true, false, Checked::Line),
            (true, 1, true, false, Checked::New(1)),
        ] {
            let got = checked(by_hand, fresh, changed, missed);
            assert_eq!(got, said, "{by_hand} {fresh} {changed} {missed}");
        }
    }
}
