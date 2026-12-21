//! The mail window: folders on the left, the messages in the open folder, and the open message.

use std::cell::{Cell, RefCell};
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

/// The newest messages loaded for a folder.
const LOADED: usize = 100;

/// How often the open folder is asked for new mail, in seconds.
const REFRESH_SECONDS: u32 = 60;

/// What a sidebar row stands for: an account's heading, or one of its folders.
#[derive(Clone)]
enum Entry {
    Heading,
    /// The drafts kept on this computer.
    Drafts,
    Folder {
        account: usize,
        folder: Folder,
    },
}

pub struct Mail {
    pub window: gtk::ApplicationWindow,
    accounts: RefCell<Vec<Account>>,
    entries: RefCell<Vec<Entry>>,
    sidebar: gtk::ListBox,
    list: gtk::ListBox,
    reader: gtk::Box,
    status: gtk::Label,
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
        let status = gtk::Label::builder().xalign(0.0).wrap(true).build();
        status.add_css_class("status");
        let left = gtk::Box::new(gtk::Orientation::Vertical, 0);
        left.add_css_class("sidebar");
        left.add_css_class("app-sidebar");
        left.set_size_request(220, -1);
        left.append(&sidebar_scroll);
        left.append(&status);

        let list = gtk::ListBox::new();
        list.add_css_class("app-list");
        let list_scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let middle = gtk::Box::new(gtk::Orientation::Vertical, 0);
        middle.add_css_class("messages");
        middle.add_css_class("app-content");
        middle.set_size_request(380, -1);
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
        root.append(&left);
        root.append(&middle);
        root.append(&reader);
        window.set_child(Some(&root));

        let me = Rc::new(Self {
            window,
            accounts: RefCell::default(),
            entries: RefCell::default(),
            sidebar,
            list,
            reader,
            status,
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
                    Some(Entry::Folder { account, folder }) => me.load_folder(account, folder.name),
                    Some(Entry::Drafts) => me.show_drafts(),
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
                } else if me.listing.borrow().rows().is_empty() && !me.entries.borrow().is_empty() {
                    me.draw_list();
                }
            }
        });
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

    /// A line in the message list's place, for Frost: nothing to show here, and why.
    fn list_says(&self, icon: &str, caption: &str) {
        if !is_frost(&theme::look()) {
            return;
        }
        self.list.append(
            &gtk::ListBoxRow::builder()
                .child(&empty_state(icon, caption))
                .selectable(false)
                .activatable(false)
                .css_classes(["heading"])
                .build(),
        );
    }

    pub fn accounts(&self) -> Vec<Account> {
        self.accounts.borrow().clone()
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
            self.status.add_css_class("error");
        } else {
            self.status.remove_css_class("error");
        }
        self.status.set_text(text);
    }

    /// Signs in to every account for its folders.
    fn load_accounts(self: &Rc<Self>) {
        self.say("Signing in…", false);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let loaded = blocking::unblock(|| {
                let accounts = backend::accounts()?;
                let folders: Vec<Result<Vec<Folder>, String>> =
                    accounts.iter().map(backend::folders).collect();
                Ok::<_, String>((accounts, folders))
            })
            .await;
            let Some(me) = weak.upgrade() else { return };
            let (accounts, folders) = match loaded {
                Ok(loaded) => loaded,
                Err(why) => return me.say(&why, true),
            };
            if accounts.is_empty() {
                me.list_says(
                    "mail-unread-symbolic",
                    "No mail accounts yet. Add one with autark-accounts add-google.",
                );
                return me.say(
                    "No mail accounts yet. Add one: autark-accounts add-google",
                    false,
                );
            }
            let mut problems = Vec::new();
            let mut entries = Vec::new();
            me.sidebar.remove_all();
            me.sidebar.append(&me.drafts_row);
            entries.push(Entry::Drafts);
            let mut first_inbox = None;
            for (index, (account, folders)) in accounts.iter().zip(folders).enumerate() {
                let heading = gtk::Label::builder()
                    .label(&account.name)
                    .xalign(0.0)
                    .build();
                heading.add_css_class("account");
                heading.add_css_class("app-section");
                me.sidebar.append(
                    &gtk::ListBoxRow::builder()
                        .child(&heading)
                        .selectable(false)
                        .activatable(false)
                        .css_classes(["heading"])
                        .build(),
                );
                entries.push(Entry::Heading);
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
                            me.sidebar.append(&row);
                            if first_inbox.is_none() && folder.name.eq_ignore_ascii_case("inbox") {
                                first_inbox = Some(row);
                            }
                            entries.push(Entry::Folder {
                                account: index,
                                folder,
                            });
                        }
                    }
                    Err(why) => problems.push(why),
                }
            }
            *me.accounts.borrow_mut() = accounts;
            *me.entries.borrow_mut() = entries;
            me.drafts_changed();
            if problems.is_empty() {
                me.say("", false);
            } else {
                me.say(&problems.join("  ·  "), true);
            }
            if let Some(row) = first_inbox {
                me.sidebar.select_row(Some(&row));
            }
        });
    }

    fn load_folder(self: &Rc<Self>, account: usize, folder: String) {
        let Some(chosen) = self.accounts.borrow().get(account).cloned() else {
            return;
        };
        // The old lines go now: they belong to the old folder, and a click on one must not act in the new one.
        self.showing_drafts.set(false);
        let ticket = self.listing.borrow_mut().open_folder(account, &folder);
        self.loads.set(self.loads.get() + 1);
        self.list.remove_all();
        *self.open_message.borrow_mut() = None;
        self.say("Loading…", false);
        self.draw_reader();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let name = folder.clone();
            let loaded =
                blocking::unblock(move || backend::summaries(&chosen, &name, LOADED)).await;
            let Some(me) = weak.upgrade() else { return };
            if !me.listing.borrow().folder_wanted(ticket) {
                return;
            }
            match loaded {
                Ok(list) => {
                    me.say(
                        &format!(
                            "{} message{}",
                            list.len(),
                            if list.len() == 1 { "" } else { "s" }
                        ),
                        false,
                    );
                    me.listing.borrow_mut().fill(ticket, list);
                    me.draw_list();
                }
                Err(why) => me.say(&why, true),
            }
        });
    }

    /// Asks the open folder for its messages again and shows what changed, leaving the open message, the
    /// selection and the scroll alone. `by_hand` (the Refresh button) says how it went; the timer says nothing
    /// unless there is something new, so a server that is briefly out of reach does not nag.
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
        self.refreshing.set(true);
        if by_hand {
            self.say("Checking for mail…", false);
        }
        let started = self.loads.get();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let asked = name.clone();
            let loaded =
                blocking::unblock(move || backend::summaries(&chosen, &asked, LOADED)).await;
            let Some(me) = weak.upgrade() else { return };
            me.refreshing.set(false);
            // Something else loaded the list, or the folder or view changed, while this was away.
            if me.loads.get() != started
                || me.showing_drafts.get()
                || !me.listing.borrow().is_open(account, &name)
            {
                return;
            }
            let list = match loaded {
                Ok(list) => list,
                Err(why) => {
                    if by_hand {
                        me.say(&why, true);
                    }
                    return;
                }
            };
            let fresh = {
                let listing = me.listing.borrow();
                if !differs(listing.rows(), &list) {
                    if by_hand {
                        me.say("No new mail.", false);
                    }
                    return;
                }
                list.iter()
                    .filter(|new| listing.rows().iter().all(|old| old.summary.uid != new.uid))
                    .count()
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
            let ticket = me.listing.borrow_mut().open_folder(account, &name);
            me.listing.borrow_mut().fill(ticket, list);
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
            let total = me.listing.borrow().rows().len();
            let text = if fresh > 0 {
                format!("{fresh} new message{}", if fresh == 1 { "" } else { "s" })
            } else {
                format!("{total} message{}", if total == 1 { "" } else { "s" })
            };
            me.say(&text, false);
        });
    }

    fn draw_list(self: &Rc<Self>) {
        self.list.remove_all();
        let listing = self.listing.borrow();
        if listing.rows().is_empty() {
            self.list_says("mail-unread-symbolic", "No messages here.");
        }
        let today = Local::now().date_naive();
        for summary in listing.rows().iter().map(|row| &row.summary) {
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
                let draft = match mode {
                    2 => Draft::forward(account, &message),
                    all => Draft::reply(account, &message, &mine, all == 1),
                };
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
                            me.load_folder(account, from_folder);
                        }
                    }
                    Err(why) => me.say(&why, true),
                }
            });
        });
        self.reader.append(&buttons);

        if !message.attachments.is_empty() {
            let files = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            files.set_margin_top(6);
            for attachment in &message.attachments {
                let button = gtk::Button::with_label(&format!(
                    "{}  ({} KB)",
                    attachment.name,
                    attachment.data.len().div_ceil(1024)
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
        for link in &links {
            let (start, end) = (
                buffer.iter_at_offset(i32::try_from(link.start).unwrap_or(i32::MAX)),
                buffer.iter_at_offset(i32::try_from(link.end).unwrap_or(i32::MAX)),
            );
            buffer.apply_tag(&tag, &start, &end);
        }
        let links = Rc::new(links);
        // The address under a point of the view.
        let under = {
            let (body, links) = (body.clone(), links.clone());
            move |x: f64, y: f64| -> Option<String> {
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
                let link = links.get(links.partition_point(|link| link.end <= at))?;
                (link.start <= at).then(|| link.url.clone())
            }
        };
        let motion = gtk::EventControllerMotion::new();
        {
            let (body, under) = (body.clone(), under.clone());
            motion.connect_motion(move |_, x, y| {
                let url = under(x, y);
                body.set_cursor_from_name(Some(if url.is_some() { "pointer" } else { "text" }));
                if body.tooltip_text().as_deref() != url.as_deref() {
                    body.set_tooltip_text(url.as_deref());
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
            let (Some(me), Some(url)) = (weak.upgrade(), under(x, y)) else {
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

/// Whether a folder's fresh list differs from what is shown: a message came or went, or was read elsewhere.
fn differs(shown: &[logic::Row], fresh: &[autark_pim::imap::Summary]) -> bool {
    shown.len() != fresh.len()
        || shown
            .iter()
            .zip(fresh)
            .any(|(old, new)| old.summary.uid != new.uid || old.summary.is_seen() != new.is_seen())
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

#[cfg(test)]
mod tests {
    use autark_pim::imap::Summary;

    use super::*;

    fn summary(uid: u32, seen: bool) -> Summary {
        Summary {
            uid,
            flags: if seen {
                vec!["\\Seen".to_owned()]
            } else {
                Vec::new()
            },
            ..Summary::default()
        }
    }

    fn shown(list: &[Summary]) -> Vec<logic::Row> {
        list.iter()
            .map(|summary| logic::Row {
                account: 0,
                folder: "INBOX".to_owned(),
                summary: summary.clone(),
            })
            .collect()
    }

    #[test]
    fn the_same_list_is_not_redrawn() {
        let list = [summary(3, true), summary(2, false)];
        assert!(!differs(&shown(&list), &list));
    }

    #[test]
    fn new_mail_and_changed_flags_are_noticed() {
        let old = [summary(3, true), summary(2, false)];
        let arrived = [summary(4, false), summary(3, true), summary(2, false)];
        assert!(differs(&shown(&old), &arrived));
        let read_elsewhere = [summary(3, true), summary(2, true)];
        assert!(differs(&shown(&old), &read_elsewhere));
        let gone = [summary(3, true)];
        assert!(differs(&shown(&old), &gone));
    }
}
