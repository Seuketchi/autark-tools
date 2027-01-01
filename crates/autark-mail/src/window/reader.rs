//! The open message: its letterhead, what can be done with it, its files and its text with the links; the message on
//! its way or not opened; and Delete, with its Undo.
//!
//! Delete acts on the message its button was drawn with, whatever is picked by then, and nothing leaves the screen
//! before the server has answered.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, PI};
use std::rc::Rc;

use autark_common::theme::{self, Palette};
use autark_common::{kit, motion};
use autark_pim::mime::{Address, Message};
use gtk::prelude::*;
use gtk::{glib, graphene, pango};

use super::{Mail, PAGE, art, clear, files, home, ink, is_frost, list, on_accent, statusbar};
use crate::compose;
use crate::drafts::Draft;
use crate::{backend, logic};

const REPLY: &str = "M10 6L4.5 11.5L10 17M4.5 11.5L14 11.5A5.5 5.5 0 0 1 19.5 17L19.5 18.5";
const REPLY_ALL: &str =
    "M12 6L6.5 11.5L12 17M8 6L2.5 11.5L8 17M6.5 11.5L15.5 11.5A5.5 5.5 0 0 1 21 17L21 18.5";
const FORWARD: &str = "M14 6L19.5 11.5L14 17M19.5 11.5L10 11.5A5.5 5.5 0 0 0 4.5 17L4.5 18.5";
const TRASH: &str = "M4.5 6.5L19.5 6.5M9 6.5L9 4L15 4L15 6.5M6.5 6.5L7.5 20L16.5 20L17.5 6.5";
const WARN: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";
const TICK: &str = "M5 12.5L10 17.5L19 7";

/// Below this width of the page, all but Reply are signs alone and the sender's face is smaller.
const NARROW: i32 = 460;

/// A message: its account's id, its folder and its number there. By id, not by the account's place among them,
/// which changes when one is added or removed while the server is being asked.
type Key = (String, String, u32);

/// The box the open message is drawn in, and what is under way for one.
pub(super) struct State {
    pub view: gtk::Box,
    /// The message on its way, or the one that could not be opened.
    pending: RefCell<Option<Pending>>,
    /// The messages a Delete is on its way for.
    deleting: RefCell<Vec<Key>>,
    /// The Delete button on the page, and whose it is.
    delete: RefCell<Option<(Key, gtk::Button)>>,
    /// The "Undo" in the status bar, for the last Delete. It is the reader's own, not the status line's, so that
    /// what is said next (the next folder's count) leaves it there.
    undo: RefCell<Option<gtk::Button>>,
    /// How many Deletes were asked for, and which of them the Undo is for: answers can come out of order.
    asked: Cell<u64>,
    offered: Cell<u64>,
}

struct Pending {
    row: logic::Row,
    ticket: u32,
    /// Why it could not be opened, once that is known.
    failed: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            view: gtk::Box::new(gtk::Orientation::Vertical, 16),
            pending: RefCell::default(),
            deleting: RefCell::default(),
            delete: RefCell::default(),
            undo: RefCell::default(),
            asked: Cell::default(),
            offered: Cell::default(),
        }
    }
}

/// Opens a line's message, from the folder the line was listed from.
pub(super) fn open(me: &Rc<Mail>, row: logic::Row, ticket: u32) {
    let Some(chosen) = me.accounts.borrow().get(row.account).cloned() else {
        return;
    };
    let (account, folder, uid) = (row.account, row.folder.clone(), row.summary.uid);
    // The message before goes at once: nothing on the page may act on another than the one picked.
    *me.open_message.borrow_mut() = None;
    *me.reader.pending.borrow_mut() = Some(Pending {
        row,
        ticket,
        failed: None,
    });
    clear(&me.reader.view);
    draw_pending(me);
    me.say("Loading…", false);
    let weak = Rc::downgrade(me);
    glib::spawn_future_local(async move {
        let name = folder.clone();
        let loaded = blocking::unblock(move || backend::read(&chosen, &name, uid)).await;
        let Some(me) = weak.upgrade() else { return };
        // Another was picked, the list was left, or this one was deleted meanwhile.
        let wanted = me.listing.borrow().wanted(ticket)
            && (me.reader.pending.borrow().as_ref())
                .is_some_and(|pending| pending.ticket == ticket);
        if !wanted {
            return;
        }
        match loaded {
            Ok(message) => {
                me.reader.pending.take();
                // Opening marks it read, in the list too.
                let index = me.listing.borrow_mut().mark_seen(account, &folder, uid);
                if let Some(index) = index {
                    list::mark_read(&me, index);
                }
                *me.open_message.borrow_mut() = Some((account, folder, uid, message));
                me.draw_reader();
                // A list drawn again while this was on its way had no open message to keep selected.
                if let Some(row) = index.and_then(|index| list::row_of(&me, index))
                    && !row.is_selected()
                {
                    me.quiet.set(true);
                    me.list.view.select_row(Some(&row));
                    me.quiet.set(false);
                }
                loaded_line(&me);
                opens(&me.reader.view);
            }
            Err(why) => {
                if let Some(pending) = me.reader.pending.borrow_mut().as_mut() {
                    pending.failed = Some(why.clone());
                }
                clear(&me.reader.view);
                draw_pending(&me);
                me.say(&why, true);
            }
        }
    });
}

/// Puts the list's count back where "Loading…" stands, unless something newer is said there.
fn loaded_line(me: &Mail) {
    if me.statusbar.status.text() != "Loading…" {
        return;
    }
    if me.listing.borrow().all_open() {
        me.say_all();
    } else {
        me.say(&me.count_line(), false);
    }
}

/// Whether a message is on its way to the page, or could not be opened: the page is then not Home's.
#[allow(dead_code)] // For Home.
pub(super) fn opening(me: &Mail) -> bool {
    (me.reader.pending.borrow().as_ref())
        .is_some_and(|pending| me.listing.borrow().wanted(pending.ticket))
}

/// The reader with no message open.
pub(super) fn nothing(me: &Rc<Mail>) {
    // Or with one that is still to come.
    if opening(me) {
        draw_pending(me);
        return;
    }
    if is_frost(&theme::look()) {
        let empty = art::open_envelope(120, "Select a message to read.");
        empty.set_vexpand(true);
        empty.set_valign(gtk::Align::Center);
        me.reader.view.append(&empty);
        return;
    }
    let empty = gtk::Label::builder()
        .label("Select a message to read.")
        .xalign(0.0)
        .build();
    empty.add_css_class("empty");
    me.reader.view.append(&empty);
}

/// The page of a message that is not there yet: its head as the list knows it, then the shapes of its text, or
/// why it did not come.
fn draw_pending(me: &Rc<Mail>) {
    let pending = me.reader.pending.borrow();
    let Some(Pending { row, failed, .. }) = pending.as_ref() else {
        return;
    };
    let summary = &row.summary;
    let head = letterhead(&Head {
        subject: &summary.subject,
        from: &summary.from,
        address: "",
        to: &[],
        cc: &[],
        date: &summary.date,
        selectable: false,
    });
    me.reader.view.append(&head.card);
    match failed {
        None => {
            let actions = actions();
            me.reader.view.append(&actions.bar);
            follow_width(&head, Some(actions));
            me.reader.view.append(&text_to_come());
        }
        Some(why) => {
            follow_width(&head, None);
            me.reader.view.append(&not_opened(me, &summary.from, why));
        }
    }
}

/// Draws `message`, `uid` in `folder` of account `account`, into the empty reader.
pub(super) fn draw(me: &Rc<Mail>, account: usize, folder: String, uid: u32, message: Message) {
    let message = Rc::new(message);
    let (from, address) = sender(&message.from);
    let head = letterhead(&Head {
        subject: &message.subject,
        from: &from,
        address: &address,
        to: &message.to,
        cc: &message.cc,
        date: &message.date,
        selectable: true,
    });
    me.reader.view.append(&head.card);

    let actions = actions();
    let (id, mine) = me
        .accounts
        .borrow()
        .get(account)
        .map(|a| (a.id.clone(), a.email.clone()))
        .unwrap_or_default();
    for (button, mode) in [&actions.reply, &actions.reply_all, &actions.forward]
        .into_iter()
        .zip(0..)
    {
        button.set_sensitive(true);
        let (weak, message, mine) = (Rc::downgrade(me), message.clone(), mine.clone());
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
    }
    let key: Key = (id, folder, uid);
    actions
        .delete
        .set_sensitive(!me.reader.deleting.borrow().contains(&key));
    *me.reader.delete.borrow_mut() = Some((key.clone(), actions.delete.clone()));
    let weak = Rc::downgrade(me);
    let shown = message.clone();
    actions.delete.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            delete(&me, key.clone(), &shown);
        }
    });
    me.reader.view.append(&actions.bar);
    follow_width(&head, Some(actions));

    // Files come before the text they are with; photographs after it.
    let photographs = files::after_text(&message);
    if !message.attachments.is_empty() && !photographs {
        me.reader.view.append(&files::widget(me, &message));
    }
    me.reader.view.append(&text(&message, photographs));
    if photographs {
        me.reader.view.append(&files::widget(me, &message));
    }
}

/// The place the account `id` has among them now, if it is still there.
fn place(me: &Mail, id: &str) -> Option<usize> {
    me.accounts.borrow().iter().position(|a| a.id == id)
}

/// Moves the message on the page to the Trash, if the number it was read by still means it. Its button stays off
/// until the server has answered.
fn delete(me: &Rc<Mail>, key: Key, message: &Message) {
    let (subject, id) = (message.subject.clone(), message.message_id.clone());
    let chosen = place(me, &key.0).and_then(|index| me.accounts.borrow().get(index).cloned());
    let Some(chosen) = chosen else {
        return;
    };
    if me.reader.deleting.borrow().contains(&key) {
        return;
    }
    me.reader.deleting.borrow_mut().push(key.clone());
    set_delete(me, &key, false);
    let order = me.reader.asked.get() + 1;
    me.reader.asked.set(order);
    let weak = Rc::downgrade(me);
    glib::spawn_future_local(async move {
        let (folder, uid) = (key.1.clone(), key.2);
        let gone =
            blocking::unblock(move || backend::trash_for_undo(&chosen, &folder, uid, &id)).await;
        let Some(me) = weak.upgrade() else { return };
        me.reader
            .deleting
            .borrow_mut()
            .retain(|other| *other != key);
        match gone {
            Ok(undo) => {
                deleted(&me, &key);
                statusbar::say_with_sign(&me, TICK, "Moved to the Trash.");
                if order > me.reader.offered.get() {
                    me.reader.offered.set(order);
                    offer_undo(&me, undo, key, &subject);
                }
            }
            // "It is already in the Trash", "this account has no Trash folder", or whatever else.
            Err(why) => {
                set_delete(&me, &key, true);
                me.say(&why, true);
            }
        }
    });
}

/// Turns the page's Delete on or off, if it is `key`'s.
fn set_delete(me: &Mail, key: &Key, on: bool) {
    if let Some((_, button)) = (me.reader.delete.borrow().as_ref()).filter(|(of, _)| of == key) {
        button.set_sensitive(on);
    }
}

/// The server has moved the message `key`: its line and, if it is the one on the page, the page go.
fn deleted(me: &Rc<Mail>, key: &Key) {
    let Some(account) = place(me, &key.0) else {
        return;
    };
    let (folder, uid) = (key.1.as_str(), key.2);
    // A check for new mail that set out before this would list it again.
    me.loads.set(me.loads.get() + 1);
    let listed = me.listing.borrow_mut().remove(account, folder, uid);
    let shown = (me.open_message.borrow().as_ref())
        .is_some_and(|(a, f, u, _)| (*a, f.as_str(), *u) == (account, folder, uid));
    let coming = (me.reader.pending.borrow().as_ref()).is_some_and(|Pending { row, .. }| {
        (row.account, row.folder.as_str(), row.summary.uid) == (account, folder, uid)
    });
    if shown {
        *me.open_message.borrow_mut() = None;
    }
    if coming {
        me.reader.pending.take();
    }
    if listed {
        me.redraw_list();
    }
    if shown || coming {
        me.draw_reader();
    }
    if listed {
        home::listed(me);
    }
    me.recount(account);
}

/// Puts "Undo" in the status bar for the message just deleted, in the place of the one before.
fn offer_undo(me: &Rc<Mail>, undo: backend::Undo, key: Key, subject: &str) {
    take_undo(me);
    let button = gtk::Button::with_label("Undo");
    let what = if subject.is_empty() {
        "(no subject)"
    } else {
        subject
    };
    button.set_tooltip_text(Some(&format!("Move “{what}” back from the Trash")));
    let weak = Rc::downgrade(me);
    button.connect_clicked(move |_| {
        let Some(me) = weak.upgrade() else { return };
        take_undo(&me);
        put_back(&me, undo.clone(), key.clone());
    });
    button.add_css_class("link");
    me.statusbar.actions.append(&button);
    *me.reader.undo.borrow_mut() = Some(button);
}

fn take_undo(me: &Mail) {
    if let Some(button) = me.reader.undo.take() {
        me.statusbar.actions.remove(&button);
    }
}

/// Moves a deleted message back, and lists its folder again if that is what is on show.
fn put_back(me: &Rc<Mail>, undo: backend::Undo, key: Key) {
    me.say("Moving it back…", false);
    let weak = Rc::downgrade(me);
    glib::spawn_future_local(async move {
        let back = blocking::unblock(move || backend::untrash(&undo)).await;
        let Some(me) = weak.upgrade() else { return };
        match back {
            // It is still in the Trash, and the error says so.
            Err(why) => me.say(&why, true),
            Ok(()) => {
                me.say("Moved back.", false);
                if let Some(account) = place(&me, &key.0) {
                    me.recount(account);
                    list_again(&me, account, key.1).await;
                }
            }
        }
    });
}

/// Asks for the newest page of `folder` when its lines are on show, and adds what came back to them, leaving the
/// open message, the scroll and the older pages alone.
async fn list_again(me: &Rc<Mail>, account: usize, folder: String) {
    let (all, ticket, query) = {
        let listing = me.listing.borrow();
        let all = listing.all_open() && folder.eq_ignore_ascii_case("inbox");
        if !all && !listing.is_open(account, &folder) {
            return;
        }
        (all, listing.ticket(), listing.query().to_owned())
    };
    let Some(chosen) = me.accounts.borrow().get(account).cloned() else {
        return;
    };
    let started = me.loads.get();
    let page = blocking::unblock(move || backend::page(&chosen, &folder, &query, None, PAGE)).await;
    // Something else listed it, or another list, meanwhile.
    if me.loads.get() != started || me.drafts_page.showing.get() {
        return;
    }
    let page = match page {
        Ok(page) => page,
        Err(why) => return me.say(&why, true),
    };
    let changed = if all {
        let mut listing = me.listing.borrow_mut();
        listing.refresh_inbox(ticket, account, Ok(page)).is_some()
    } else {
        me.listing.borrow_mut().refresh(page).is_some()
    };
    if changed {
        me.redraw_list();
        home::listed(me);
    }
}

/// What a message's head says.
struct Head<'a> {
    subject: &'a str,
    /// The sender's name, and their address apart: it is shown whole whatever the name. Either may be empty.
    from: &'a str,
    address: &'a str,
    to: &'a [Address],
    cc: &'a [Address],
    date: &'a str,
    selectable: bool,
}

struct Letterhead {
    card: gtk::Overlay,
    /// The sender's face, and the smaller one for a narrow page.
    faces: [gtk::Overlay; 2],
    /// The sender's name and address: side by side, and one over the other on a narrow page.
    sender: gtk::Box,
}

/// The head of the letter: the sender's face, the subject, who and when, on the day's picture.
fn letterhead(head: &Head) -> Letterhead {
    let known = if head.from.is_empty() {
        head.address
    } else {
        head.from
    };
    let initials = kit::initials(known);
    let colour = kit::face_colour(known, theme::MAIL_FACES);
    let faces = [64, 40].map(|size| {
        let face = kit::face(&initials, colour, size);
        face.set_valign(gtk::Align::Start);
        face.set_margin_top(8);
        face
    });
    faces[1].set_visible(false);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
    words.set_hexpand(true);
    let whole = |text: &str, class: &str| {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .valign(gtk::Align::Baseline)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .selectable(head.selectable)
            .build();
        label.add_css_class(class);
        label
    };
    // A stranger chooses how long a subject or a name is, and the head does not scroll.
    let cut = |text: &str, class: &str| {
        let label = whole(text, class);
        label.set_lines(4);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label
    };
    let subject = if head.subject.is_empty() {
        "(no subject)"
    } else {
        head.subject
    };
    words.append(&cut(subject, "subject"));
    // A label each, so that no name can push the address out of sight.
    let sender = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    if !head.from.is_empty() {
        sender.append(&cut(head.from, "from"));
    }
    if !head.address.is_empty() {
        let class = if head.from.is_empty() {
            "from"
        } else {
            "address"
        };
        sender.append(&whole(head.address, class));
    } else if head.from.is_empty() {
        sender.append(&cut("(no sender)", "from"));
    }
    words.append(&sender);
    for (word, list) in [("To", head.to), ("Cc", head.cc)] {
        if list.is_empty() {
            continue;
        }
        // Where only one would be left over, that one is named too.
        let named = if list.len() > NAMED + 1 {
            NAMED
        } else {
            list.len()
        };
        // Not cut: each name and address is already no longer than a line of the head may show.
        words.append(&whole(
            &format!("{word} {}", people(&list[..named])),
            "meta",
        ));
        if named < list.len() {
            words.append(&others(word, list, list.len() - named));
        }
    }
    let date = logic::long_date(head.date, autark_common::hours::twelve());
    if !date.is_empty() {
        words.append(&cut(&date, "meta"));
    }
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 20);
    content.add_css_class("head");
    for face in &faces {
        content.append(face);
    }
    content.append(&words);
    let card = kit::picture(124);
    card.add_css_class("letterhead");
    card.add_overlay(&content);
    card.set_measure_overlay(&content, true);
    Letterhead {
        card,
        faces,
        sender,
    }
}

/// The sender's name and address, each for its own label. Several senders have no one name: they are listed where
/// the address goes, which is not cut.
fn sender(from: &[Address]) -> (String, String) {
    match from {
        [one] => (
            one.name.clone(),
            middle_out(&plain(&one.email), LONGEST_ADDRESS),
        ),
        all if all.len() > NAMED + 1 => {
            let more = all.len() - NAMED;
            let list = format!("{} and {more} others", people(&all[..NAMED]));
            (String::new(), list)
        }
        all => (String::new(), people(all)),
    }
}

/// A line of people in the head. A name that is too long loses its end and an address its middle, so that every
/// address is on show with its domain.
fn people(list: &[Address]) -> String {
    let shown = list.iter().map(|address| {
        let email = middle_out(&plain(&address.email), LONGEST_LISTED_ADDRESS);
        if address.name.is_empty() {
            return email;
        }
        let name = plain(&address.name);
        match name.char_indices().nth(LONGEST_LISTED_NAME) {
            Some((end, _)) => format!("{}… <{email}>", &name[..end]),
            None => format!("{name} <{email}>"),
        }
    });
    shown.collect::<Vec<_>>().join(", ")
}

/// `text` on one line, without the marks that would turn round what is written after it.
fn plain(text: &str) -> String {
    (text.chars())
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// `text` in at most `most` characters: where it is longer, what goes is before its last two thirds.
fn middle_out(text: &str, most: usize) -> String {
    let length = text.chars().count();
    if length <= most {
        return text.to_owned();
    }
    let start = most / 3;
    let kept = text.chars().take(start).chain(['…']);
    kept.chain(text.chars().skip(length - (most - start - 1)))
        .collect()
}

/// The longest address mail can carry (RFC 5321), and the longest a name and an address are shown among others.
const LONGEST_ADDRESS: usize = 254;
const LONGEST_LISTED_NAME: usize = 48;
const LONGEST_LISTED_ADDRESS: usize = 72;

fn person(address: &Address) -> String {
    if address.name.is_empty() {
        address.email.clone()
    } else {
        format!("{} <{}>", address.name, address.email)
    }
}

/// How many of a letter's people a line of its head names before the rest go behind "and N others".
const NAMED: usize = 4;

/// "and 196 others": opens everyone the line is to, one to a line, in a list that scrolls.
fn others(word: &str, list: &[Address], more: usize) -> gtk::MenuButton {
    let view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(8)
        .right_margin(8)
        .top_margin(8)
        .bottom_margin(8)
        .build();
    let everyone: Vec<String> = (list.iter())
        .map(|address| person(address).replace(['\r', '\n'], " "))
        .collect();
    view.buffer().set_text(&everyone.join("\n"));
    let name = format!("{word}: all {}", list.len());
    view.update_property(&[gtk::accessible::Property::Label(&name)]);
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&view)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_width(360)
        .min_content_height(240)
        .build();
    let button = gtk::MenuButton::builder()
        .label(format!("and {more} others"))
        .popover(&gtk::Popover::builder().child(&scrolled).build())
        .halign(gtk::Align::Start)
        .build();
    button.add_css_class("others");
    button
}

/// Reply, Reply all, Forward and, at the far end, Delete; all off until there is a message to act on.
struct Actions {
    bar: gtk::Box,
    reply: gtk::Button,
    reply_all: gtk::Button,
    forward: gtk::Button,
    delete: gtk::Button,
    /// What a narrow page leaves out: the words of all but Reply.
    words: Vec<(gtk::Button, gtk::Label)>,
}

fn actions() -> Actions {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("actions");
    let button = |name: &str, sign: &'static str, colour: fn(&Palette) -> &str| {
        let words = gtk::Label::builder()
            .label(name)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.set_halign(gtk::Align::Center);
        content.append(&kit::sign(sign, 16, colour));
        content.append(&words);
        let button = gtk::Button::builder()
            .child(&content)
            .sensitive(false)
            .build();
        button.add_css_class("action");
        button.update_property(&[gtk::accessible::Property::Label(name)]);
        bar.append(&button);
        (button, words)
    };
    let (reply, _) = button("Reply", REPLY, on_accent);
    reply.add_css_class("primary");
    let (reply_all, all_words) = button("Reply all", REPLY_ALL, ink);
    let (forward, forward_words) = button("Forward", FORWARD, ink);
    let (delete, delete_words) = button("Delete", TRASH, danger);
    delete.add_css_class("danger");
    delete.add_css_class("destructive");
    delete.set_hexpand(true);
    delete.set_halign(gtk::Align::End);
    let words = vec![
        (reply_all.clone(), all_words),
        (forward.clone(), forward_words),
        (delete.clone(), delete_words),
    ];
    Actions {
        bar,
        reply,
        reply_all,
        forward,
        delete,
        words,
    }
}

fn danger(palette: &Palette) -> &str {
    &palette.danger
}

/// Makes the page narrow or wide as the head's width says.
fn follow_width(head: &Letterhead, actions: Option<Actions>) {
    // Lies over the whole card, so its width is the card's.
    let probe = gtk::DrawingArea::builder()
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    head.card.add_overlay(&probe);
    let faces = head.faces.clone().map(|face| face.downgrade());
    let sender = head.sender.downgrade();
    let words: Vec<_> = (actions.map(|actions| actions.words).unwrap_or_default())
        .into_iter()
        .map(|(button, words)| (button.downgrade(), words.downgrade()))
        .collect();
    probe.connect_resize(move |_, width, _| {
        let narrow = width < NARROW;
        let (faces, words, sender) = (faces.clone(), words.clone(), sender.clone());
        // Not while the page is being laid out.
        glib::idle_add_local_once(move || {
            if let Some(sender) = sender.upgrade() {
                sender.set_orientation(if narrow {
                    gtk::Orientation::Vertical
                } else {
                    gtk::Orientation::Horizontal
                });
                sender.set_spacing(if narrow { 2 } else { 8 });
            }
            for (face, shown) in faces.iter().zip([!narrow, narrow]) {
                if let Some(face) = face.upgrade() {
                    face.set_visible(shown);
                }
            }
            for (button, words) in &words {
                let (Some(button), Some(words)) = (button.upgrade(), words.upgrade()) else {
                    continue;
                };
                words.set_visible(!narrow);
                button.set_tooltip_text(narrow.then(|| words.text()).as_deref());
                if narrow {
                    button.add_css_class("small");
                } else {
                    button.remove_css_class("small");
                }
            }
        });
    });
}

/// The shapes of lines of text on their way.
fn text_to_come() -> gtk::DrawingArea {
    const LINES: [i32; 7] = [84, 560, 610, 240, 0, 480, 120];
    let area = gtk::DrawingArea::builder()
        .content_height(180)
        .accessible_role(gtk::AccessibleRole::Img)
        .build();
    area.update_property(&[gtk::accessible::Property::Label(
        "The message is on its way",
    )]);
    area.set_draw_func(|_, cr, width, _| {
        theme::set_source(cr, &theme::look().palette.control, 1.0);
        let mut top = 6.0;
        for line in LINES {
            if line == 0 {
                top += 16.0;
                continue;
            }
            let (end, height) = (f64::from(line.min(width)), 12.0);
            cr.new_path();
            cr.arc(end - 4.0, top + 4.0, 4.0, -FRAC_PI_2, 0.0);
            cr.arc(end - 4.0, top + height - 4.0, 4.0, 0.0, FRAC_PI_2);
            cr.arc(6.0, top + height - 4.0, 4.0, FRAC_PI_2, PI);
            cr.arc(6.0, top + 4.0, 4.0, PI, 3.0 * FRAC_PI_2);
            cr.close_path();
            let _ = cr.fill();
            top += height + 14.0;
        }
    });
    theme::redraw_on_change(&area);
    area
}

/// The letter still closed, why it did not open, and another try.
fn not_opened(me: &Rc<Mail>, from: &str, why: &str) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 16);
    page.set_margin_top(36);
    let colour = kit::face_colour(from, theme::MAIL_FACES);
    let letter = art::envelope(200, Some((&kit::initials(from), colour)));
    letter.widget.set_halign(gtk::Align::Center);
    page.append(&letter.widget);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
    for (text, class) in [
        ("This message couldn’t be opened".to_owned(), "why-title"),
        (logic::plain_error(why), "why"),
    ] {
        let label = gtk::Label::builder()
            .label(text)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .justify(gtk::Justification::Center)
            .build();
        label.add_css_class(class);
        words.append(&label);
    }
    words.set_tooltip_text(Some(why));
    page.append(&words);
    let again = gtk::Button::with_label("Try again");
    again.add_css_class("action");
    again.set_halign(gtk::Align::Center);
    let weak = Rc::downgrade(me);
    again.connect_clicked(move |_| {
        let Some(me) = weak.upgrade() else { return };
        let asked = (me.reader.pending.borrow().as_ref())
            .map(|pending| (pending.row.clone(), pending.ticket));
        if let Some((row, ticket)) = asked {
            open(&me, row, ticket);
        }
    });
    page.append(&again);
    page
}

/// The message's text, with the card that warns of a link over it. It takes the room that is left, or with
/// `brief` only what its words need, so that what follows sits under them.
fn text(message: &Message, brief: bool) -> gtk::Overlay {
    let body = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .wrap_mode(gtk::WrapMode::Word)
        .vexpand(!brief)
        .pixels_inside_wrap(5)
        .pixels_below_lines(5)
        .build();
    body.add_css_class("body");
    // Text only: a message's pictures and styles are never asked for.
    let parsed = logic::body(message);
    body.buffer().set_text(&parsed.text);
    let card = LinkCard::new();
    let page = gtk::Overlay::new();
    page.add_css_class("letter-text");
    let scroller = gtk::ScrolledWindow::builder()
        .child(&body)
        .vexpand(!brief)
        .propagate_natural_height(brief)
        .build();
    // Room for the warning card even under one line of text.
    if brief && !parsed.links.is_empty() {
        scroller.set_min_content_height(140);
    }
    page.set_child(Some(&scroller));
    page.add_overlay(&card.card);
    page.set_vexpand(!brief);
    link_body(&body, parsed.links, &page, card);
    page
}

/// What stands by a link whose words name another site, while the pointer is on it.
#[derive(Clone)]
struct LinkCard {
    card: gtk::Box,
    warning: gtk::Label,
    address: gtk::Label,
}

impl LinkCard {
    fn new() -> Self {
        let line = |class: &str| {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .max_width_chars(48)
                .build();
            label.add_css_class(class);
            label
        };
        let (warning, address) = (line("warning"), line("address"));
        let title = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let sign = kit::sign(WARN, 20, danger);
        sign.set_valign(gtk::Align::Start);
        title.append(&sign);
        title.append(&warning);
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .can_target(false)
            .visible(false)
            .build();
        card.add_css_class("link-card");
        card.append(&title);
        card.append(&address);
        Self {
            card,
            warning,
            address,
        }
    }

    /// Under the link, whose line is `line` in `page`'s own measure, or above it when there is no room.
    fn show(&self, page: &gtk::Overlay, line: graphene::Rect, warning: &str, url: &str) {
        self.warning.set_text(warning);
        self.address.set_text(url);
        self.card.set_visible(true);
        let width = self.card.measure(gtk::Orientation::Horizontal, -1).1;
        let height = self.card.measure(gtk::Orientation::Vertical, width).1;
        let left = (line.x() as i32).min(page.width() - width).max(0);
        let under = (line.y() + line.height()) as i32 + 8;
        let top = if under + height > page.height() {
            (line.y() as i32 - height - 8).max(0)
        } else {
            under
        };
        self.card.set_margin_start(left);
        self.card.set_margin_top(top);
    }
}

/// The link under a point of the view: its place among the links, and the line its start is on.
fn link_at(
    body: &gtk::TextView,
    links: &[(logic::Link, Option<String>)],
    x: f64,
    y: f64,
) -> Option<(usize, gtk::gdk::Rectangle)> {
    let (x, y) = body.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
    // The character under the point. (`iter_at_location` answers with the place nearest to it, which past the
    // middle of a letter is the one after.)
    let (iter, _) = body.iter_at_position(x, y)?;
    // Right of the end of a line (or below the last) GTK answers with the line's last place: that is no
    // click on the character there, so it must be on the character's own box.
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
    let index = links.partition_point(|(link, _)| link.end <= at);
    let (link, _) = links.get(index)?;
    let start = i32::try_from(link.start).ok()?;
    let line = body.iter_location(&body.buffer().iter_at_offset(start));
    (link.start <= at).then_some((index, line))
}

/// Makes the links of a message's text work: underlined, a pointer and the address on hover, and a click opens
/// the address in the desktop's browser (or mail app). A click that ends a text selection opens nothing.
fn link_body(body: &gtk::TextView, links: Vec<logic::Link>, page: &gtk::Overlay, card: LinkCard) {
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
    // For a screen reader, which has no pointer to rest on a link.
    let odd: Vec<&str> = warnings.iter().flatten().map(String::as_str).collect();
    if !odd.is_empty() {
        body.update_property(&[gtk::accessible::Property::Description(&odd.join(" "))]);
    }
    let links = Rc::new(links.into_iter().zip(warnings).collect::<Vec<_>>());
    let under = {
        // Weak: the view holds these controllers, which must not hold it.
        let (body, links) = (body.downgrade(), links.clone());
        move |x: f64, y: f64| link_at(&body.upgrade()?, &links, x, y)
    };
    let motion = gtk::EventControllerMotion::new();
    {
        let (body, page, links) = (body.downgrade(), page.downgrade(), links.clone());
        let (under, card) = (under.clone(), card.clone());
        motion.connect_motion(move |_, x, y| {
            let (Some(body), Some(page)) = (body.upgrade(), page.upgrade()) else {
                return;
            };
            let found = under(x, y).and_then(|(index, line)| Some((links.get(index)?, line)));
            let cursor = if found.is_some() { "pointer" } else { "text" };
            body.set_cursor_from_name(Some(cursor));
            let mut hint = None;
            let mut warned = false;
            if let Some(((link, warning), line)) = found {
                match warning {
                    Some(warning) => {
                        let (x, y) = body.buffer_to_window_coords(
                            gtk::TextWindowType::Widget,
                            line.x(),
                            line.y(),
                        );
                        let at = graphene::Point::new(x as f32, y as f32);
                        if let Some(at) = body.compute_point(&page, &at) {
                            let line =
                                graphene::Rect::new(at.x(), at.y(), 0.0, line.height() as f32);
                            card.show(&page, line, warning, &link.url);
                            warned = true;
                        }
                    }
                    None => hint = Some(link.url.as_str()),
                }
            }
            card.card.set_visible(warned);
            if body.tooltip_text().as_deref() != hint {
                body.set_tooltip_text(hint);
            }
        });
    }
    let away = card.card.downgrade();
    motion.connect_leave(move |_| {
        if let Some(card) = away.upgrade() {
            card.set_visible(false);
        }
    });
    body.add_controller(motion);
    let click = gtk::GestureClick::builder().button(1).build();
    let view = body.downgrade();
    click.connect_released(move |_, _, x, y| {
        let Some(view) = view.upgrade() else { return };
        if view.buffer().has_selection() {
            return;
        }
        let Some((link, _)) = under(x, y).and_then(|(index, _)| links.get(index)) else {
            return;
        };
        // Only an address that is one to open leaves this window.
        let Some(url) = logic::safe_url(&link.url) else {
            return;
        };
        let context = view.display().app_launch_context();
        autark_common::launch::open_uri_later("mail", &url, &context);
    });
    body.add_controller(click);
}

/// The letter opening onto the page just drawn: the sheet grows into place and the buttons come last. With motion
/// off the page fades in, briefly.
fn opens(view: &gtk::Box) {
    let mut child = view.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        let head = widget.has_css_class("letterhead");
        let wait = if widget.has_css_class("actions") {
            0.12
        } else {
            0.0
        };
        let (weak, fading) = (widget.downgrade(), widget.downgrade());
        let step = move |seconds: f64, span: f64, wait: f64| {
            let part = ((seconds - wait) / span).clamp(0.0, 1.0);
            // Fast, then slower into place.
            let part = 1.0 - (1.0 - part).powi(3);
            if let Some(widget) = weak.upgrade() {
                widget.set_opacity(part);
                if head {
                    let inset = (24.0 * (1.0 - part)) as i32;
                    widget.set_margin_start(inset);
                    widget.set_margin_end(inset);
                }
            }
            part < 1.0
        };
        if motion::enabled() {
            kit::animate(&widget, move |seconds| step(seconds, 0.2, wait));
        } else {
            let began = Cell::new(None);
            widget.add_tick_callback(move |_, clock| {
                let now = clock.frame_time();
                let first = began.get().unwrap_or(now);
                began.set(Some(first));
                let part = (now - first) as f64 / 120_000.0;
                if let Some(widget) = fading.upgrade() {
                    widget.set_opacity(part.min(1.0));
                }
                if part < 1.0 {
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first widget of one kind at or under `root`.
    fn first<W: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Option<W> {
        let root = root.upcast_ref::<gtk::Widget>();
        if let Ok(found) = root.clone().downcast::<W>() {
            return Some(found);
        }
        std::iter::successors(root.first_child(), gtk::Widget::next_sibling)
            .find_map(|child| first::<W>(&child))
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_letter_to_very_many_names_a_few_and_opens_the_rest() {
        gtk::init().expect("a private display");
        let to: Vec<Address> = (0..200)
            .map(|n| Address {
                name: format!("Person Number{n}"),
                email: format!("person.number{n}@department.example.org"),
            })
            .collect();
        let head = letterhead(&Head {
            subject: "Plans",
            from: "Ada",
            address: "",
            to: &to,
            cc: &[],
            date: "",
            selectable: true,
        });
        // The head is not in the scrolled part of the page: as high as it is, the window is too.
        let tall = head.card.measure(gtk::Orientation::Vertical, 800).0;
        assert!(tall < 300, "{tall} high");
        let more: gtk::MenuButton = first(&head.card).expect("the rest, behind a press");
        assert_eq!(more.label().as_deref(), Some("and 196 others"));
        let rest = more.popover().expect("what it opens");
        let scrolled: gtk::ScrolledWindow = first(&rest).expect("something that scrolls");
        let all: gtk::TextView = first(&scrolled).expect("the names");
        let (start, end) = all.buffer().bounds();
        let said = all.buffer().text(&start, &end, false);
        assert_eq!(said.lines().count(), 200);
        assert!(said.ends_with("Person Number199 <person.number199@department.example.org>"));
        // Nor can one name, or a subject, as long as a stranger cares to write.
        let long = "word ".repeat(2_000);
        let one = [Address {
            name: long.clone(),
            email: "a@x.org".to_owned(),
        }];
        let head = letterhead(&Head {
            subject: &long,
            from: &long,
            address: "",
            to: &one,
            cc: &[],
            date: "",
            selectable: true,
        });
        let tall = head.card.measure(gtk::Orientation::Vertical, 800).0;
        assert!(tall < 500, "{tall} high");
    }

    /// Every label at or under `root`.
    fn labels(root: &impl IsA<gtk::Widget>) -> Vec<gtk::Label> {
        let root = root.upcast_ref::<gtk::Widget>();
        let own = root.clone().downcast::<gtk::Label>().ok();
        let under = std::iter::successors(root.first_child(), gtk::Widget::next_sibling)
            .flat_map(|child| labels(&child));
        own.into_iter().chain(under).collect()
    }

    /// The head laid out in a window `width` wide, and its labels that say `words`.
    fn laid_out(head: &Letterhead, width: i32, words: &str) -> (gtk::Window, Vec<gtk::Label>) {
        follow_width(head, None);
        let window = gtk::Window::builder()
            .child(&head.card)
            .default_width(width)
            .build();
        window.present();
        // The page is made narrow or wide only after its first layout.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < until {
            gtk::glib::MainContext::default().iteration(false);
        }
        let told = (labels(&head.card).into_iter())
            .filter(|label| label.text().contains(words))
            .collect();
        (window, told)
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_address_is_on_show_whatever_the_name() {
        gtk::init().expect("a private display");
        // A name as long as a stranger cares to write, which starts by passing for an address.
        let name = format!(
            "Your Bank service at yourbank.example {}",
            "please read this carefully ".repeat(25)
        );
        let eve = [Address {
            name,
            email: "eve@evil.example".to_owned(),
        }];
        for width in [900, 360] {
            let (from, address) = sender(&eve);
            let head = letterhead(&Head {
                subject: "Hello",
                from: &from,
                address: &address,
                to: &eve,
                cc: &eve,
                date: "",
                selectable: true,
            });
            let (window, told) = laid_out(&head, width, "eve@evil.example");
            assert_eq!(told.len(), 3, "From, To and Cc, {width} wide");
            for label in told {
                assert!(label.is_mapped() && label.width() > 0);
                assert!(
                    !label.layout().is_ellipsized(),
                    "cut away, {width} wide: {}",
                    label.text()
                );
            }
            window.destroy();
        }
        // Nor do several senders, the first with such a name, hide the others. And an address longer than mail can
        // carry keeps its domain and does not take the page.
        let two = [
            eve[0].clone(),
            Address {
                name: String::new(),
                email: "mallory@evil.example".to_owned(),
            },
        ];
        let endless = [Address {
            name: "Ada".to_owned(),
            email: format!("{}@evil.example", "a".repeat(20_000)),
        }];
        // A mark in a name would write the address after it backwards.
        let turned = [Address {
            name: "\u{202e}knab".to_owned(),
            email: "eve@evil.example".to_owned(),
        }];
        for (from, words) in [
            (&two[..], "eve@evil.example"),
            (&two[..], "mallory@evil.example"),
            (&endless[..], "@evil.example"),
        ] {
            let (name, address) = sender(from);
            let head = letterhead(&Head {
                subject: "Hello",
                from: &name,
                address: &address,
                to: &turned,
                cc: &[],
                date: "",
                selectable: true,
            });
            let (window, told) = laid_out(&head, 360, words);
            let sent = (told.iter())
                .find(|label| !label.text().starts_with("To "))
                .expect("the sender's address");
            assert!(!sent.layout().is_ellipsized(), "{}", sent.text());
            let tall = head.card.measure(gtk::Orientation::Vertical, 360).0;
            assert!(tall < 600, "{tall} high");
            assert!(labels(&head.card).iter().all(
                |label| !label.text().starts_with("To ") || !label.text().contains('\u{202e}')
            ));
            window.destroy();
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_link_is_under_the_pointer_across_the_whole_of_each_letter() {
        gtk::init().expect("a private display");
        let body = gtk::TextView::new();
        body.buffer().set_text("see example.org now");
        let window = gtk::Window::builder()
            .child(&body)
            .default_width(400)
            .default_height(100)
            .build();
        window.present();
        while body.width() == 0 {
            gtk::glib::MainContext::default().iteration(true);
        }
        let link = logic::Link {
            start: 4,
            end: 15,
            url: "https://example.org".to_owned(),
        };
        let links = [(link, None)];
        // The first letter of the link, its last, and the space after it, a quarter and three quarters across.
        for (letter, on_it) in [(4, true), (14, true), (15, false)] {
            let own = body.iter_location(&body.buffer().iter_at_offset(letter));
            for quarters in [1, 3] {
                let (x, y) = body.buffer_to_window_coords(
                    gtk::TextWindowType::Widget,
                    own.x() + own.width() * quarters / 4,
                    own.y() + own.height() / 2,
                );
                let found = link_at(&body, &links, x.into(), y.into()).is_some();
                assert_eq!(found, on_it, "letter {letter}, {quarters}/4 across");
            }
        }
    }
}
