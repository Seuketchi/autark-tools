//! The compose window: who it's from, who it's to, a subject, the text and any attached files. What you write is
//! kept on disk as you go (see `drafts`): closing the window keeps it under Unsent drafts, and Discard asks first.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use autark_accounts::model::Account;
use autark_common::app::{self, Header};
use autark_common::theme::{self, Design};
use autark_pim::mime::Attachment;
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::drafts::{self, Draft, OnClose};
use crate::window::{Mail, chip};
use crate::{backend, logic};

/// How long typing pauses before the draft is written to disk.
const KEEP_AFTER_MS: u32 = 1000;

fn field(label: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let name = gtk::Label::builder().label(label).xalign(0.0).build();
    name.add_css_class("field-label");
    row.append(&name);
    row.append(widget);
    row
}

/// One open compose window and its draft.
pub struct Compose {
    pub id: String,
    pub window: gtk::Window,
    mail: Weak<Mail>,
    accounts: Vec<Account>,
    in_reply_to: String,
    from: gtk::DropDown,
    to: gtk::Entry,
    cc: gtk::Entry,
    subject: gtk::Entry,
    body: gtk::TextView,
    attachments: RefCell<Vec<Attachment>>,
    files: gtk::FlowBox,
    error: gtk::Label,
    send: gtk::Button,
    /// Files are being read in: Send waits, so what goes out holds every file picked.
    reading: Cell<bool>,
    /// The message is on its way out.
    sending: Cell<bool>,
    dir: PathBuf,
    /// Edited since the window opened.
    changed: Cell<bool>,
    /// Its file is on disk now.
    kept: Cell<bool>,
    /// Sent or discarded: nothing more to keep.
    done: Cell<bool>,
    /// A write to disk is waiting for typing to pause.
    pending: Cell<bool>,
}

impl Compose {
    /// What the window holds now.
    fn draft(&self) -> Draft {
        let buffer = self.body.buffer();
        let account = (self.from.selected() as usize).min(self.accounts.len() - 1);
        Draft {
            id: self.id.clone(),
            account,
            from: self.accounts[account].email.clone(),
            to: self.to.text().to_string(),
            cc: self.cc.text().to_string(),
            subject: self.subject.text().to_string(),
            body: buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .to_string(),
            in_reply_to: self.in_reply_to.clone(),
            attachments: self.attachments.borrow().clone(),
            saved: 0,
        }
    }

    /// Writes the draft to disk, or forgets it, as closing would; what it did, or `None` when it could not be written.
    pub fn keep(&self) -> Option<OnClose> {
        if self.done.get() {
            return Some(OnClose::Nothing);
        }
        let draft = self.draft();
        let what = drafts::on_close(&draft, self.changed.get(), self.kept.get());
        match what {
            OnClose::Keep => {
                if let Err(why) = drafts::save(&self.dir, &draft) {
                    self.error
                        .set_text(&format!("Couldn't keep the draft: {why}"));
                    return None;
                }
                if !self.kept.replace(true)
                    && let Some(mail) = self.mail.upgrade()
                {
                    mail.drafts_changed();
                }
            }
            OnClose::Forget => self.forget(),
            OnClose::Nothing => {}
        }
        Some(what)
    }

    /// Sent or discarded: its file goes and nothing more is kept.
    fn forget(&self) {
        self.done.set(true);
        drafts::remove(&self.dir, &self.id);
        if self.kept.replace(false)
            && let Some(mail) = self.mail.upgrade()
        {
            mail.drafts_changed();
        }
    }

    /// An edit: the draft is written once typing pauses.
    fn edited(self: &Rc<Self>) {
        self.changed.set(true);
        if self.pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(
            std::time::Duration::from_millis(KEEP_AFTER_MS.into()),
            move || {
                if let Some(me) = weak.upgrade() {
                    me.pending.set(false);
                    me.keep();
                }
            },
        );
    }

    /// Reads `paths` and attaches them one by one, the files already attached counting against the limit.
    async fn attach_files(self: &Rc<Self>, paths: Vec<PathBuf>) {
        if self.reading.replace(true) {
            return;
        }
        self.send.set_sensitive(false);
        let mut said = Vec::new();
        for path in paths {
            let held = drafts::attached_size(&self.attachments.borrow());
            match blocking::unblock(move || drafts::read_attachment(&path, held)).await {
                Ok(attachment) => {
                    self.attachments.borrow_mut().push(attachment);
                    self.draw_files();
                    self.edited();
                }
                Err(why) => said.push(why),
            }
        }
        self.error.set_text(&said.join("\n"));
        self.reading.set(false);
        if !self.sending.get() {
            self.send.set_sensitive(true);
        }
    }

    /// The attached files, each with a button to take it off.
    fn draw_files(self: &Rc<Self>) {
        self.files.remove_all();
        let list = self.attachments.borrow().clone();
        self.files.set_visible(!list.is_empty());
        for (index, attachment) in list.iter().enumerate() {
            let button = chip(&format!(
                "{}  ({})  ✕",
                attachment.name,
                logic::size_text(attachment.data.len())
            ));
            button.set_tooltip_text(Some(&format!("Take {} off", attachment.name)));
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                let Some(me) = weak.upgrade() else { return };
                if index < me.attachments.borrow().len() {
                    me.attachments.borrow_mut().remove(index);
                }
                me.draw_files();
                me.edited();
            });
            self.files.append(&button);
        }
    }
}

pub fn open(mail: &Rc<Mail>, mut draft: Draft) {
    let accounts = mail.accounts();
    if accounts.is_empty() {
        return;
    }
    // A draft already open is brought forward, not opened twice.
    if let Some(open) = mail.composing(&draft.id) {
        open.window.present();
        return;
    }
    let reopened = !draft.id.is_empty();
    if !reopened {
        draft.id = new_id();
    }
    let window = gtk::Window::builder()
        .title("New message")
        .transient_for(&mail.window)
        .destroy_with_parent(true)
        .default_width(620)
        .default_height(520)
        .build();
    window.add_css_class("compose");
    app::adopt(&window);
    window.add_css_class("app-pane");
    // Frost's small header with the dots; Linen keeps GTK's title bar.
    if theme::look().theme.design == Design::Frost {
        Header::new("New message")
            .maximize(false)
            .compact()
            .install(&window);
    }
    let names: Vec<String> = accounts
        .iter()
        .map(|account| format!("{} <{}>", account.name, account.email))
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let from = gtk::DropDown::from_strings(&refs);
    // The account asked for while it is at the draft's address (two can share one), else the first that is. A kept
    // draft only knows the address.
    let at_address = |account: &Account| account.email.eq_ignore_ascii_case(&draft.from);
    let account = match accounts.get(draft.account) {
        Some(asked) if at_address(asked) => draft.account,
        _ => {
            (accounts.iter().position(at_address)).unwrap_or(draft.account.min(accounts.len() - 1))
        }
    };
    from.set_selected(account as u32);
    let to = gtk::Entry::builder().text(&draft.to).build();
    let cc = gtk::Entry::builder().text(&draft.cc).build();
    let subject = gtk::Entry::builder().text(&draft.subject).build();
    let body = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::Word)
        .left_margin(6)
        .right_margin(6)
        .top_margin(6)
        .build();
    body.buffer().set_text(&draft.body);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&body)
        .vexpand(true)
        .min_content_height(220)
        .build();
    // Frost draws the box as a field; Linen has no rule for it.
    scroller.add_css_class("body");
    scroller.add_css_class("app-field");
    let files = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(false)
        .build();
    files.add_css_class("attachments");
    let attach = gtk::Button::with_label("Attach a file…");
    attach.set_halign(gtk::Align::Start);
    let error = gtk::Label::builder().xalign(0.0).wrap(true).build();
    error.add_css_class("status");
    error.add_css_class("error");
    let send = gtk::Button::with_label("Send");
    send.add_css_class("primary");
    let cancel = gtk::Button::with_label("Discard");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&cancel);
    buttons.append(&send);
    // The attach button is at the left of the same row as Send and Discard.
    let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_hexpand(true);
    bottom.append(&attach);
    bottom.append(&buttons);

    let form = gtk::Box::new(gtk::Orientation::Vertical, 10);
    form.set_margin_top(16);
    form.set_margin_bottom(16);
    form.set_margin_start(16);
    form.set_margin_end(16);
    form.append(&field("From", &from));
    form.append(&field("To", &to));
    form.append(&field("Cc", &cc));
    form.append(&field("Subject", &subject));
    form.append(&scroller);
    form.append(&files);
    form.append(&error);
    form.append(&bottom);
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sheet.add_css_class("app-sheet");
    sheet.set_overflow(gtk::Overflow::Hidden);
    sheet.append(&form);
    window.set_child(Some(&sheet));

    let me = Rc::new(Compose {
        id: draft.id.clone(),
        window: window.clone(),
        mail: Rc::downgrade(mail),
        accounts,
        in_reply_to: draft.in_reply_to.clone(),
        from,
        to,
        cc,
        subject,
        body,
        attachments: RefCell::new(draft.attachments.clone()),
        files,
        error,
        send: send.clone(),
        reading: Cell::new(false),
        sending: Cell::new(false),
        dir: drafts::dir(),
        changed: Cell::new(false),
        kept: Cell::new(reopened),
        done: Cell::new(false),
        pending: Cell::new(false),
    });
    me.draw_files();
    mail.add_composing(&me);

    // Every edit is kept on disk once typing pauses.
    for entry in [&me.to, &me.cc, &me.subject] {
        let weak = Rc::downgrade(&me);
        entry.connect_changed(move |_| {
            if let Some(me) = weak.upgrade() {
                me.edited();
            }
        });
    }
    let weak = Rc::downgrade(&me);
    me.body.buffer().connect_changed(move |_| {
        if let Some(me) = weak.upgrade() {
            me.edited();
        }
    });
    let weak = Rc::downgrade(&me);
    me.from.connect_selected_notify(move |_| {
        if let Some(me) = weak.upgrade() {
            me.edited();
        }
    });

    // Closing the window keeps what you wrote; the window holds `me` until then. If it can't be written, the window
    // stays open with the reason.
    let holder = RefCell::new(Some(me.clone()));
    window.connect_close_request(move |_| {
        let Some(me) = holder.borrow_mut().take() else {
            return glib::Propagation::Proceed;
        };
        match me.keep() {
            None => {
                *holder.borrow_mut() = Some(me);
                return glib::Propagation::Stop;
            }
            Some(OnClose::Keep) => {
                if let Some(mail) = me.mail.upgrade() {
                    mail.say("Draft kept under Unsent drafts.", false);
                }
            }
            Some(_) => {}
        }
        glib::idle_add_local_once(move || drop(me));
        glib::Propagation::Proceed
    });

    // Discard asks first when there is something to lose.
    let weak = Rc::downgrade(&me);
    cancel.connect_clicked(move |_| {
        let Some(me) = weak.upgrade() else { return };
        if drafts::on_close(&me.draft(), me.changed.get(), me.kept.get()) != OnClose::Keep {
            me.forget();
            me.window.close();
            return;
        }
        let dialog = gtk::AlertDialog::builder()
            .message("Discard this draft?")
            .detail("What you wrote here will be gone.")
            .buttons(["Keep writing", "Discard"])
            .cancel_button(0)
            .default_button(0)
            .modal(true)
            .build();
        let weak = Rc::downgrade(&me);
        dialog.choose(Some(&me.window), gio::Cancellable::NONE, move |answer| {
            if answer == Ok(1)
                && let Some(me) = weak.upgrade()
            {
                me.forget();
                me.window.close();
            }
        });
    });

    // Attach a file: the picker lists any number; each is read off the main thread, and what is refused (a folder,
    // too much for one message) says why.
    let weak = Rc::downgrade(&me);
    attach.connect_clicked(move |_| {
        let Some(me) = weak.upgrade() else { return };
        let dialog = gtk::FileDialog::builder()
            .title("Attach files")
            .modal(true)
            .build();
        let window = me.window.clone();
        dialog.open_multiple(Some(&window), gio::Cancellable::NONE, move |picked| {
            // Cancelling the picker is an error to GTK, and not one to say anything of.
            let Ok(picked) = picked else { return };
            let paths: Vec<PathBuf> = (0..picked.n_items())
                .filter_map(|at| picked.item(at).and_downcast::<gio::File>())
                .filter_map(|file| file.path())
                .collect();
            glib::spawn_future_local(async move { me.attach_files(paths).await });
        });
    });

    let weak = Rc::downgrade(&me);
    send.connect_clicked(move |button| {
        let Some(me) = weak.upgrade() else { return };
        let Some(mail) = me.mail.upgrade() else {
            return;
        };
        if me.reading.get() {
            me.error.set_text("Wait for the files to finish attaching.");
            return;
        }
        let draft = me.draft();
        let account = me.accounts[draft.account].clone();
        let message = draft.outgoing(&account.email, logic::message_id(&new_id(), &account.email));
        if message.to.is_empty() {
            me.error.set_text("Add someone to send it to.");
            return;
        }
        button.set_sensitive(false);
        me.sending.set(true);
        me.error.set_text("Sending…");
        let button = button.clone();
        glib::spawn_future_local(async move {
            match blocking::unblock(move || backend::send(&account, message)).await {
                Ok(sent) => {
                    me.forget();
                    me.window.close();
                    mail.say(&sent.line(), false);
                }
                Err(why) => {
                    me.error.set_text(&why);
                    me.sending.set(false);
                    button.set_sensitive(!me.reading.get());
                }
            }
        });
    });
    window.present();
}

/// A string no other message has: the time to the nanosecond and 64 random bits.
pub fn new_id() -> String {
    let mut random = [0u8; 8];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        let _ = std::io::Read::read_exact(&mut file, &mut random);
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{nanos:x}.{:016x}", u64::from_le_bytes(random))
}
