//! The writing window: who it goes to, drawn over the fields; who it's from, a subject, the text and any attached
//! files. What you write is kept on disk as you go (see `drafts`): closing the window keeps it under Unsent drafts,
//! and Discard asks first. One press sends at most once, the draft's file goes only when the server has taken the
//! message, and one that may have gone is never offered again as if it hadn't.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use autark_accounts::model::Account;
use autark_common::app::{self, Header};
use autark_common::theme::{self, Design, Palette};
use autark_common::{kit, motion};
use autark_pim::mime::{Address, Attachment};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::drafts::{self, Draft, OnClose};
use crate::window::art::{self, Node, Place, Pose, Way};
use crate::window::{Mail, files, pills};
use crate::{backend, logic};

/// How long typing pauses before the draft is written to disk.
const KEEP_AFTER_MS: u32 = 1000;

const UNSURE: &str = "It may have gone, even if Sent doesn't show it: ask someone it was for before you send it again.";

const CLIP: &str = "M18.5 11L11.5 18A4 4 0 0 1 5.8 12.3L13 5.2A2.7 2.7 0 0 1 16.8 9L9.8 16A1.3 1.3 0 0 1 8 14.2L14 8.2";
const SEND: &str = "M20.5 3.5L3.5 10L10.5 13.5L14 20.5ZM20.5 3.5L10.5 13.5";
const WARN: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";
const TICK: &str = "M5 12.5L10 17.5L19 7";
const CROSS: &str = "M6.5 6.5L17.5 17.5M17.5 6.5L6.5 17.5";

// The picture over the fields: how big it is, and where you, the first recipient and the middle of the way are.
const STAGE: (i32, i32) = (632, 116);
const LEVEL: i32 = 46;
const YOU: i32 = 74;
const THEM: i32 = 462;
const FACE: i32 = 52;
/// How far along each further face lies.
const NEXT: i32 = 40;
const ENVELOPE: i32 = 76;

const BEING_SENT: &str = "That message is being sent.";
const BEING_ATTACHED: &str = "Files are still being attached to that message.";

thread_local! {
    /// The drafts a window is still at work on, and what to say of each. A window opened on one after its own has
    /// gone (Mail closed and opened again) would send it twice, or be written over.
    static AT_WORK: RefCell<HashMap<String, &'static str>> = RefCell::default();
}

/// Where a message stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Writing,
    Sending,
    /// The server did not take it.
    Failed,
    /// It may have gone: nobody said.
    Unsure,
    /// The server has it.
    Gone,
}

/// The envelope on its way, and where its middle is.
#[derive(Clone)]
struct Envelope {
    over: gtk::Fixed,
    letter: art::Letter,
    at: Rc<Cell<f64>>,
}

impl Envelope {
    fn put(over: &gtk::Fixed, letter: &art::Letter, at: f64) {
        let top = LEVEL - art::envelope_height(ENVELOPE) / 2;
        over.move_(&letter.widget, at - f64::from(ENVELOPE / 2), top.into());
    }

    fn move_to(&self, at: f64) {
        self.at.set(at);
        Self::put(&self.over, &self.letter, at);
    }
}

/// One open compose window and its draft.
pub struct Compose {
    pub id: String,
    pub window: gtk::Window,
    mail: Weak<Mail>,
    accounts: Vec<Account>,
    in_reply_to: String,
    /// The names to show for the addresses of a reply.
    names: BTreeMap<String, String>,
    from: gtk::DropDown,
    to: gtk::Entry,
    cc: gtk::Entry,
    subject: gtk::Entry,
    body: gtk::TextView,
    attachments: RefCell<Vec<Attachment>>,
    /// Files picked and not yet read in.
    queued: RefCell<Vec<PathBuf>>,
    files: gtk::FlowBox,
    stage: gtk::Overlay,
    /// The picture on the stage, what it shows, and its envelope while one is on its way.
    drawn: RefCell<Option<gtk::Widget>>,
    shows: RefCell<String>,
    envelope: RefCell<Option<Envelope>>,
    form: gtk::Box,
    to_line: gtk::Box,
    cc_line: gtk::Box,
    trouble: gtk::Box,
    trouble_words: gtk::Label,
    note: gtk::Label,
    attach: gtk::Button,
    discard: gtk::Button,
    send: gtk::Button,
    send_words: gtk::Label,
    state: Cell<State>,
    /// It may have gone once. A later refusal says nothing about that try, so only a send that succeeds ends it.
    unsure: Cell<bool>,
    /// The `Message-ID` it was last handed to the server with.
    message_id: RefCell<String>,
    /// Files are being read in: Send waits, so what goes out holds every file picked.
    reading: Cell<bool>,
    dir: PathBuf,
    /// Edited since the window opened.
    changed: Cell<bool>,
    /// Its file is on disk now.
    kept: Cell<bool>,
    /// Sent or discarded: nothing more to keep.
    done: Cell<bool>,
    /// A write to disk is waiting for typing to pause.
    pending: Cell<bool>,
    /// The window has been destroyed.
    closed: Cell<bool>,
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
            names: self.names.clone(),
            // While it is on its way no answer has said whether it went.
            unsure: self.unsure.get() || self.state.get() == State::Sending,
            message_id: self.message_id.borrow().clone(),
            saved: 0,
        }
    }

    /// Writes the draft to disk, or forgets it, as closing would; what it did, or `None` when it could not be written.
    pub fn keep(&self) -> Option<OnClose> {
        if self.done.get() {
            return Some(OnClose::Nothing);
        }
        let what = drafts::on_close(&self.draft(), self.changed.get(), self.kept.get());
        match what {
            OnClose::Keep => {
                if let Err(why) = self.write() {
                    self.say_trouble(&why);
                    return None;
                }
            }
            // Emptied: nothing to keep for now, and what is written next is kept again.
            OnClose::Forget => self.unkeep(),
            OnClose::Nothing => {}
        }
        Some(what)
    }

    fn write(&self) -> Result<(), String> {
        drafts::save(&self.dir, &self.draft())
            .map_err(|why| format!("Couldn't keep the draft: {why}"))?;
        let new = !self.kept.replace(true);
        if let Some(mail) = self.mail.upgrade() {
            mail.draft_written(new);
        }
        Ok(())
    }

    /// Sent or discarded: its file goes and nothing more is kept.
    fn forget(&self) {
        self.done.set(true);
        self.unkeep();
    }

    fn unkeep(&self) {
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
        // Not the message that may have gone any more: under the same ID a server that got that one would drop this.
        self.message_id.borrow_mut().clear();
        if self.pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(KEEP_AFTER_MS.into()), move || {
            if let Some(me) = weak.upgrade() {
                me.pending.set(false);
                me.keep();
            }
        });
    }

    fn say_trouble(&self, text: &str) {
        self.trouble_words.set_text(text);
        self.trouble.set_visible(!text.is_empty());
    }

    /// What stays said under the fields once a refusal is mended.
    fn say_standing(&self) {
        self.to_line.remove_css_class("bad");
        self.cc_line.remove_css_class("bad");
        self.say_trouble(if self.state.get() == State::Unsure {
            UNSURE
        } else {
            ""
        });
    }

    /// Lays the window out for where the message stands.
    fn draw(&self) {
        let state = self.state.get();
        let going = matches!(state, State::Sending | State::Gone);
        self.form.set_sensitive(!going);
        self.attach.set_sensitive(!going);
        self.discard.set_sensitive(!going);
        self.send.set_sensitive(!going && !self.reading.get());
        self.send_words.set_text(match state {
            State::Failed => "Try again",
            State::Unsure => "Send again…",
            _ => "Send",
        });
        let note = match state {
            State::Sending => "Sending…",
            State::Failed | State::Unsure if self.kept.get() => "Kept under Unsent drafts",
            _ => "",
        };
        self.note.set_text(note);
        self.draw_stage();
    }

    /// You, whom it goes to and the way between.
    fn draw_stage(&self) {
        let state = self.state.get();
        let people = self.people();
        let way = match state {
            _ if people.is_empty() => Way::Off,
            State::Writing | State::Unsure => Way::Dotted,
            State::Sending | State::Gone => Way::Whole,
            State::Failed => Way::Broken,
        };
        let going = matches!(state, State::Sending | State::Gone);
        let account = (self.from.selected() as usize).min(self.accounts.len() - 1);
        let you = you(&self.accounts[account].email);
        let shows = format!("{you} {way:?} {going} {people:?}");
        if *self.shows.borrow() == shows {
            return;
        }
        self.shows.replace(shows);
        if let Some(old) = self.drawn.take() {
            self.stage.remove_overlay(&old);
        }
        self.envelope.take();
        let place = |at, drawing: gtk::Widget, name: String| Place {
            at: (at, LEVEL),
            drawing,
            size: FACE,
            name,
            under: String::new(),
        };
        let faces = people.len().min(3) as i32;
        let end = if people.is_empty() {
            let slot = art::node(Node::Slot, art::PLUS, FACE).upcast();
            place(THEM, slot, "No one yet".into())
        } else {
            let others = match people.len() - 1 {
                0 => String::new(),
                1 => " and 1 other".to_owned(),
                n => format!(" and {n} others"),
            };
            // Only holds the room: the faces are laid over it below.
            let room = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            room.set_size_request(FACE, FACE);
            let middle = THEM + (faces - 1) * NEXT / 2;
            place(middle, room.upcast(), format!("{}{others}", people[0]))
        };
        let face = kit::face(&you, 0, FACE).upcast();
        let line = art::line(
            STAGE.0,
            STAGE.1,
            place(YOU, face, "You".into()),
            vec![(end, way, None)],
        );
        for (at, name) in (0..).zip(people.iter().take(3)) {
            let colour = kit::face_colour(name, theme::MAIL_FACES);
            let ringed = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            ringed.add_css_class("ringed");
            ringed.append(&kit::face(&kit::initials(name), colour, FACE));
            let left = THEM + at * NEXT - FACE / 2 - 3;
            line.widget
                .put(&ringed, left.into(), (LEVEL - FACE / 2 - 3).into());
        }
        if going {
            self.envelope.replace(Some(send_off(&line.widget, &you)));
        }
        line.widget.set_valign(gtk::Align::Start);
        self.stage.add_overlay(&line.widget);
        self.drawn.replace(Some(line.widget.upcast()));
    }

    /// Whom To and Cc name, as they are to be shown; an entry that is no address yet is left out.
    fn people(&self) -> Vec<String> {
        [&self.to, &self.cc]
            .into_iter()
            .flat_map(|entry| drafts::everyone(&entry.text()))
            .filter(|address| address.email.contains('@'))
            .map(|Address { name, email }| pills::shown_name(name, &email, &self.names))
            .collect()
    }

    /// Send, Try again or Send again: says what stops it, asks when it may already have gone, else it goes.
    fn pressed(self: &Rc<Self>) {
        if matches!(self.state.get(), State::Sending | State::Gone) || self.done.get() {
            return;
        }
        if self.reading.get() {
            self.say_trouble("Wait for the files to finish attaching.");
            return;
        }
        self.say_standing();
        for (name, entry, line) in [
            ("To", &self.to, &self.to_line),
            ("Cc", &self.cc, &self.cc_line),
        ] {
            if let Err(bad) = drafts::recipients(&entry.text()) {
                line.add_css_class("bad");
                self.say_trouble(&format!("“{bad}” in {name} isn't an address."));
                return;
            }
        }
        if drafts::recipients(&self.to.text()).is_ok_and(|to| to.is_empty()) {
            self.to_line.add_css_class("bad");
            self.say_trouble("Add someone to send it to.");
            return;
        }
        if self.state.get() != State::Unsure {
            self.go();
            return;
        }
        let question = kit::question(&self.window, "Send this again?");
        question.text("It may have gone already. Sending it again could deliver it twice.");
        question.cancel.set_label("Keep writing");
        let again = question.button("Send again");
        let (weak, asked) = (Rc::downgrade(self), question.window.downgrade());
        again.connect_clicked(move |_| {
            if let Some(asked) = asked.upgrade() {
                asked.close();
            }
            if let Some(me) = weak.upgrade() {
                me.go();
            }
        });
        question.show(&question.cancel);
    }

    /// Hands the message to the server, once.
    fn go(self: &Rc<Self>) {
        if matches!(self.state.get(), State::Sending | State::Gone)
            || self.done.get()
            || self.reading.get()
        {
            return;
        }
        let Some(mail) = self.mail.upgrade() else {
            return;
        };
        let mut draft = self.draft();
        let account = self.accounts[draft.account].clone();
        // What may have gone is the same message again; anything else is a new one.
        if !self.unsure.get() || draft.message_id.is_empty() {
            draft.message_id = logic::message_id(&new_id(), &account.email);
            self.message_id.replace(draft.message_id.clone());
        }
        let message = draft.outgoing(&account.email, draft.message_id.clone());
        let before = self.state.replace(State::Sending);
        self.say_standing();
        // On disk, marked as maybe gone, before the server gets it: Mail can die before the answer comes. If that
        // can't be written, it doesn't go.
        if let Err(why) = self.write() {
            self.state.set(before);
            self.say_trouble(&format!("Not sent. {why}"));
            return;
        }
        AT_WORK.with_borrow_mut(|ids| ids.insert(self.id.clone(), BEING_SENT));
        self.draw();
        // Mail stays running until the answer is in, whatever is closed meanwhile.
        let hold = mail.window.application().map(|app| app.hold());
        let me = self.clone();
        glib::spawn_future_local(async move {
            let sent = blocking::unblock(move || backend::send(&account, message)).await;
            AT_WORK.with_borrow_mut(|ids| ids.remove(&me.id));
            me.answered(sent);
            drop(hold);
        });
    }

    fn answered(self: &Rc<Self>, sent: Result<logic::Sent, String>) {
        let mail = self.mail.upgrade();
        match sent {
            Ok(sent) => {
                self.state.set(State::Gone);
                self.forget();
                if let Some(mail) = mail {
                    mail.sent(&sent.line(), sent == logic::Sent::Done);
                }
                self.arrive();
            }
            Err(why) => {
                let now = logic::may_have_gone(&why);
                let unsure = now || self.unsure.get();
                self.unsure.set(unsure);
                self.state
                    .set(if unsure { State::Unsure } else { State::Failed });
                let mut said = match (now, unsure) {
                    (true, _) => UNSURE.to_owned(),
                    // Why this try failed, and what still holds of the one before.
                    (false, true) => format!("{why}\n{UNSURE}"),
                    (false, false) => why,
                };
                if let Err(lost) = self.write() {
                    said = format!("{said}\n{lost}");
                }
                self.say_trouble(&said);
                if !self.closed.get() {
                    self.draw();
                    if self.window.is_visible() {
                        return;
                    }
                    self.window.present();
                }
                // It was closed while the message was on its way.
                if let Some(mail) = mail {
                    mail.say(&said, true);
                }
            }
        }
    }

    /// The server has it: the envelope goes the rest of the way and the window closes.
    fn arrive(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        self.draw();
        let envelope = self.envelope.borrow().clone();
        let Some(envelope) = envelope.filter(|_| self.window.is_mapped() && motion::enabled())
        else {
            self.window.close();
            return;
        };
        let (from, to) = (envelope.at.get(), f64::from(THEM - FACE / 2 - ENVELOPE / 4));
        let over = envelope.over.downgrade();
        let mut ticked = false;
        kit::animate(&envelope.over.clone(), move |seconds| {
            let part = motion::ease((seconds / 0.3).min(1.0));
            envelope.move_to(from + (to - from) * part);
            if seconds >= 0.3
                && !ticked
                && let Some(over) = over.upgrade()
            {
                ticked = true;
                over.put(
                    &badge(),
                    f64::from(THEM + FACE / 2 - 14),
                    f64::from(LEVEL + FACE / 2 - 16),
                );
            }
            seconds < 0.3
        });
        let window = self.window.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(600), move || {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
    }

    /// Reads `paths` and attaches them one by one, the files already attached counting against the limit.
    pub(crate) async fn attach_files(self: &Rc<Self>, paths: Vec<PathBuf>) {
        // What is on its way, or gone, takes nothing more.
        if matches!(self.state.get(), State::Sending | State::Gone) {
            return;
        }
        self.queued.borrow_mut().extend(paths);
        if self.reading.replace(true) {
            self.draw_files();
            return;
        }
        self.draw();
        AT_WORK.with_borrow_mut(|ids| ids.insert(self.id.clone(), BEING_ATTACHED));
        // Mail stays running until the files are in, whatever is closed meanwhile.
        let application = self
            .mail
            .upgrade()
            .and_then(|mail| mail.window.application());
        let _hold = application.map(|app| app.hold());
        let mut said = Vec::new();
        loop {
            self.draw_files();
            let Some(path) = self.queued.borrow().first().cloned() else {
                break;
            };
            let held = drafts::attached_size(&self.attachments.borrow());
            let read = blocking::unblock(move || drafts::read_attachment(&path, held)).await;
            self.queued.borrow_mut().remove(0);
            match read {
                Ok(attachment) => {
                    self.attachments.borrow_mut().push(attachment);
                    self.edited();
                }
                Err(why) => said.push(why),
            }
        }
        self.say_standing();
        if !said.is_empty() {
            self.say_trouble(&said.join("\n"));
        }
        self.reading.set(false);
        AT_WORK.with_borrow_mut(|ids| ids.remove(&self.id));
        if self.closed.get() {
            // Mail was closed meanwhile.
            self.keep();
            return;
        }
        self.draw();
        // Closed while they were read: it goes for good now, unless a file was refused, which it comes back to say.
        if !self.window.is_visible() {
            if said.is_empty() {
                self.window.close();
            } else {
                self.window.present();
            }
        }
    }

    /// A card for each attached file, with a button to take it off, and one for each still being read.
    fn draw_files(self: &Rc<Self>) {
        self.files.remove_all();
        let attached = self.attachments.borrow().clone();
        let queued = self.queued.borrow().clone();
        self.files
            .set_visible(!attached.is_empty() || !queued.is_empty());
        for (index, attachment) in attached.into_iter().enumerate() {
            let size = logic::size_text(attachment.data.len());
            let name = attachment.name.clone();
            let look = files::look(&name, Some(Arc::new(attachment)));
            let card = card(&look, &name, &size);
            let off = gtk::Button::builder()
                .child(&kit::sign(CROSS, 14, quiet))
                .valign(gtk::Align::Center)
                .build();
            off.add_css_class("flat");
            off.set_tooltip_text(Some(&format!("Take {name} off")));
            off.update_property(&[gtk::accessible::Property::Label(&format!(
                "Take {name} off"
            ))]);
            let weak = Rc::downgrade(self);
            off.connect_clicked(move |_| {
                let Some(me) = weak.upgrade() else { return };
                if index < me.attachments.borrow().len() {
                    me.attachments.borrow_mut().remove(index);
                }
                me.draw_files();
                me.edited();
            });
            card.append(&off);
            self.files.append(&unfocused(&card));
        }
        for path in queued {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let card = card(&files::look(&name, None), &name, "Attaching…");
            card.add_css_class("reading");
            self.files.append(&unfocused(&card));
        }
    }
}

fn card(look: &gtk::DrawingArea, name: &str, second: &str) -> gtk::Box {
    let line = |text: &str, class: &str| {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::Middle)
            .width_chars(1)
            .max_width_chars(18)
            .hexpand(true)
            .build();
        label.add_css_class(class);
        label
    };
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_valign(gtk::Align::Center);
    words.set_hexpand(true);
    words.append(&line(name, "name"));
    words.append(&line(second, "size"));
    let card = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    card.add_css_class("card");
    card.set_tooltip_text(Some(name));
    card.append(look);
    card.append(&words);
    card
}

/// A place in the files' grid that the keyboard passes through to what is in it.
fn unfocused(child: &impl IsA<gtk::Widget>) -> gtk::FlowBoxChild {
    gtk::FlowBoxChild::builder()
        .child(child)
        .focusable(false)
        .build()
}

fn quiet(palette: &Palette) -> &str {
    &palette.text2
}

fn ink(palette: &Palette) -> &str {
    &palette.text
}

fn on_accent(palette: &Palette) -> &str {
    &palette.on_accent
}

fn danger(palette: &Palette) -> &str {
    &palette.danger
}

fn red(palette: &Palette) -> &str {
    &palette.sys_red
}

fn blue(palette: &Palette) -> &str {
    &palette.sys_blue
}

fn teal(palette: &Palette) -> &str {
    &palette.sys_teal
}

fn indigo(palette: &Palette) -> &str {
    &palette.sys_indigo
}

/// Your initials, from the address: an account has no person's name.
fn you(email: &str) -> String {
    let local = email.split('@').next().unwrap_or_default();
    kit::initials(&local.replace(['.', '_', '-', '+'], " "))
}

/// The tick at whom it reached.
fn badge() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(22)
        .content_height(22)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(|_, cr, _, _| {
        let look = theme::look();
        kit::disc(cr, 11.0, 11.0, 11.0, &look.palette.accent);
        cr.translate(4.0, 4.0);
        theme::set_source(cr, &look.palette.on_accent, 1.0);
        kit::stroke(cr, TICK, 14.0);
    });
    area
}

/// The message in its envelope on `over`: the sheet slides in, the flap closes under your face and it travels to the
/// middle of the way, to wait there for the answer. Without motion it is there already.
fn send_off(over: &gtk::Fixed, you: &str) -> Envelope {
    let letter = art::envelope(ENVELOPE, Some((you, 0)));
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sheet.add_css_class("slip");
    letter.put_sheet(&sheet);
    over.put(&letter.widget, 0.0, 0.0);
    let (start, middle) = (f64::from(YOU + 70), f64::from((YOU + THEM) / 2));
    let envelope = Envelope {
        over: over.clone(),
        letter,
        at: Rc::default(),
    };
    if !motion::enabled() {
        envelope.move_to(middle);
        return envelope;
    }
    envelope.letter.set(Pose {
        up: 22.0,
        ..Pose::open()
    });
    envelope.move_to(start);
    // Weak: the step is held by `over` itself.
    let (weak, letter, at) = (
        over.downgrade(),
        envelope.letter.clone(),
        envelope.at.clone(),
    );
    kit::animate(over, move |seconds| {
        let part = |from: f64, long: f64| motion::ease(((seconds - from) / long).clamp(0.0, 1.0));
        if seconds < 0.18 {
            letter.set(Pose {
                up: 22.0 * (1.0 - part(0.0, 0.18)),
                ..Pose::open()
            });
        } else {
            letter.set(Pose {
                flap: 1.0 - part(0.18, 0.12),
                ..Pose::default()
            });
        }
        if let Some(over) = weak.upgrade() {
            at.set(start + (middle - start) * part(0.3, 0.4));
            Envelope::put(&over, &letter, at.get());
        }
        seconds < 0.7
    });
    envelope
}

/// The From choice as a row: the account's sign and its "name <address>", ticked in the open list.
fn from_rows(listed: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .map(|object| object.string());
        let colour = [red, blue, teal, indigo][item.position() as usize % 4];
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&kit::tile(20, colour, art::ACCOUNT));
        let label = gtk::Label::builder()
            .label(text.unwrap_or_default())
            .xalign(0.0)
            .hexpand(true)
            .build();
        if !listed {
            label.set_ellipsize(pango::EllipsizeMode::End);
        }
        row.append(&label);
        if listed {
            let tick = kit::sign(TICK, 14, on_accent);
            tick.set_opacity(if item.is_selected() { 1.0 } else { 0.0 });
            row.append(&tick);
            item.connect_selected_notify(move |item| {
                tick.set_opacity(if item.is_selected() { 1.0 } else { 0.0 });
            });
        }
        item.set_child(Some(&row));
    });
    factory
}

/// A field's line: its name, then the field.
fn field(name: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.add_css_class("line");
    let label = gtk::Label::builder()
        .label(name)
        .xalign(0.0)
        .width_request(56)
        .build();
    label.add_css_class("field-label");
    label.set_mnemonic_widget(Some(widget));
    line.append(&label);
    line.append(widget);
    line
}

fn entry(name: &str, text: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder().text(text).hexpand(true).build();
    entry.update_property(&[gtk::accessible::Property::Label(name)]);
    entry
}

/// A button with a sign before its words.
fn signed(
    glyph: &'static str,
    colour: fn(&Palette) -> &str,
    words: &str,
) -> (gtk::Button, gtk::Label) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.append(&kit::sign(glyph, 16, colour));
    let label = gtk::Label::new(Some(words));
    row.append(&label);
    (gtk::Button::builder().child(&row).build(), label)
}

/// Sets quoted lines back: in the quieter ink and in from the edge.
fn mark_quotes(buffer: &gtk::TextBuffer, quote: &gtk::TextTag) {
    buffer.remove_tag(quote, &buffer.start_iter(), &buffer.end_iter());
    for line in 0..buffer.line_count() {
        if let Some(from) = buffer.iter_at_line(line)
            && from.char() == '>'
        {
            let mut to = from;
            to.forward_to_line_end();
            buffer.apply_tag(quote, &from, &to);
        }
    }
}

pub fn open(mail: &Rc<Mail>, mut draft: Draft) {
    let accounts = mail.accounts();
    if accounts.is_empty() {
        return;
    }
    // A draft already open is brought forward, not opened twice.
    if let Some(open) = mail.composing(&draft.id).filter(|open| !open.closed.get()) {
        open.window.present();
        return;
    }
    if let Some(why) = AT_WORK.with_borrow(|ids| ids.get(&draft.id).copied()) {
        mail.say(why, false);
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
        .default_width(680)
        .default_height(684)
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
    from.set_factory(Some(&from_rows(false)));
    from.set_list_factory(Some(&from_rows(true)));
    from.add_css_class("from");
    from.set_halign(gtk::Align::Start);
    from.set_valign(gtk::Align::Center);
    from.update_property(&[gtk::accessible::Property::Label("From")]);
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

    let to = entry("To", &draft.to);
    let cc = entry("Cc", &draft.cc);
    let subject = entry("Subject", &draft.subject);
    subject.add_css_class("subject");
    let to_pills = pills::field(&to, "To", &draft.names);
    let to_line = field("To", &to_pills);
    let cc_line = field("Cc", &pills::field(&cc, "Cc", &draft.names));
    let fields = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fields.append(&field("From", &from));
    fields.append(&to_line);
    fields.append(&cc_line);
    fields.append(&field("Subject", &subject));

    let body = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .build();
    body.add_css_class("body-text");
    body.update_property(&[gtk::accessible::Property::Label("Message")]);
    let quote = gtk::TextTag::builder().left_margin(24).build();
    body.buffer().tag_table().add(&quote);
    let tint = {
        let quote = quote.clone();
        move || {
            let ink = theme::look().palette.text2.clone();
            quote.set_foreground_rgba(gdk::RGBA::parse(theme::now(&ink)).ok().as_ref());
        }
    };
    tint();
    theme::on_fade(&body, tint);
    body.buffer().set_text(&draft.body);
    // A reply and a forward are written above what they quote.
    if draft.body.starts_with('\n') {
        body.buffer().place_cursor(&body.buffer().start_iter());
    }
    mark_quotes(&body.buffer(), &quote);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&body)
        .vexpand(true)
        .min_content_height(100)
        .build();

    let files = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .min_children_per_line(3)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(true)
        .build();
    files.add_css_class("attachments");

    let form = gtk::Box::new(gtk::Orientation::Vertical, 8);
    form.add_css_class("form");
    form.append(&fields);
    form.append(&scroller);
    form.append(&files);

    let trouble = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    trouble.add_css_class("trouble");
    trouble.set_visible(false);
    trouble.append(&kit::sign(WARN, 16, danger));
    let trouble_words = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .width_chars(1)
        .accessible_role(gtk::AccessibleRole::Alert)
        .build();
    trouble.append(&trouble_words);

    let (attach, _) = signed(CLIP, ink, "Attach a file…");
    let note = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    note.add_css_class("note");
    let discard = gtk::Button::with_label("Discard");
    let (send, send_words) = signed(SEND, on_accent, "Send");
    send.add_css_class("primary");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.append(&attach);
    buttons.append(&note);
    buttons.append(&discard);
    buttons.append(&send);

    let stage = kit::picture(STAGE.1);
    stage.add_css_class("stage");

    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    page.add_css_class("writing");
    page.append(&stage);
    page.append(&form);
    page.append(&trouble);
    page.append(&buttons);
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sheet.add_css_class("app-sheet");
    sheet.set_overflow(gtk::Overflow::Hidden);
    sheet.append(&page);
    window.set_child(Some(&sheet));

    let me = Rc::new(Compose {
        id: draft.id.clone(),
        window: window.clone(),
        mail: Rc::downgrade(mail),
        accounts,
        in_reply_to: draft.in_reply_to.clone(),
        names: draft.names.clone(),
        from,
        to,
        cc,
        subject,
        body,
        attachments: RefCell::new(draft.attachments.clone()),
        queued: RefCell::default(),
        files,
        stage,
        drawn: RefCell::default(),
        shows: RefCell::default(),
        envelope: RefCell::default(),
        form,
        to_line,
        cc_line,
        trouble,
        trouble_words,
        note,
        attach: attach.clone(),
        discard: discard.clone(),
        send: send.clone(),
        send_words,
        state: Cell::new(if draft.unsure {
            State::Unsure
        } else {
            State::Writing
        }),
        unsure: Cell::new(draft.unsure),
        message_id: RefCell::new(draft.message_id.clone()),
        reading: Cell::new(false),
        dir: drafts::dir(),
        changed: Cell::new(false),
        kept: Cell::new(reopened),
        done: Cell::new(false),
        pending: Cell::new(false),
        closed: Cell::new(false),
    });
    me.draw_files();
    me.say_standing();
    me.draw();
    mail.add_composing(&me);
    // The keyboard starts where the writing does.
    if me.to.text().is_empty() {
        pills::focus(&to_pills);
    } else {
        me.body.grab_focus();
    }

    // Every edit is kept on disk once typing pauses; whom it goes to is drawn at once.
    for entry in [&me.to, &me.cc] {
        let weak = Rc::downgrade(&me);
        entry.connect_changed(move |_| {
            if let Some(me) = weak.upgrade() {
                me.say_standing();
                me.draw_stage();
                me.edited();
            }
        });
    }
    let weak = Rc::downgrade(&me);
    me.subject.connect_changed(move |_| {
        if let Some(me) = weak.upgrade() {
            me.edited();
        }
    });
    let weak = Rc::downgrade(&me);
    me.body.buffer().connect_changed(move |buffer| {
        mark_quotes(buffer, &quote);
        if let Some(me) = weak.upgrade() {
            me.edited();
        }
    });
    let weak = Rc::downgrade(&me);
    me.from.connect_selected_notify(move |_| {
        if let Some(me) = weak.upgrade() {
            me.draw_stage();
            me.edited();
        }
    });

    // Closing the window keeps what you wrote; the window holds `me` until then. If it can't be written, the window
    // stays open with the reason. While the message is on its way, or files are being read into it, the window only
    // goes out of sight.
    let holder = RefCell::new(Some(me.clone()));
    window.connect_close_request(move |window| {
        let Some(me) = holder.borrow_mut().take() else {
            return glib::Propagation::Proceed;
        };
        if me.state.get() == State::Sending || (me.reading.get() && !me.done.get()) {
            window.set_visible(false);
            *holder.borrow_mut() = Some(me);
            return glib::Propagation::Stop;
        }
        match me.keep() {
            None => {
                *holder.borrow_mut() = Some(me);
                // It may have been out of sight.
                window.set_visible(true);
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
    let weak = Rc::downgrade(&me);
    // Unrealized, not destroyed: `me` holds the window, so "destroy" would not come.
    window.connect_unrealize(move |_| {
        if let Some(me) = weak.upgrade() {
            me.closed.set(true);
        }
    });

    // Discard asks first when there is something to lose.
    let weak = Rc::downgrade(&me);
    discard.connect_clicked(move |_| {
        let Some(me) = weak.upgrade() else { return };
        if matches!(me.state.get(), State::Sending | State::Gone) {
            return;
        }
        if drafts::on_close(&me.draft(), me.changed.get(), me.kept.get()) != OnClose::Keep {
            me.forget();
            me.window.close();
            return;
        }
        let question = kit::question(&me.window, "Discard this draft?");
        question.text("What you wrote here will be gone.");
        question.cancel.set_label("Keep writing");
        question.cancel.add_css_class("primary");
        let go = question.button("Discard");
        go.add_css_class("destructive");
        let (weak, asked) = (Rc::downgrade(&me), question.window.downgrade());
        go.connect_clicked(move |_| {
            if let Some(asked) = asked.upgrade() {
                asked.close();
            }
            if let Some(me) = weak.upgrade()
                && !matches!(me.state.get(), State::Sending | State::Gone)
            {
                me.forget();
                me.window.close();
            }
        });
        question.show(&question.cancel);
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
    send.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            me.pressed();
        }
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
