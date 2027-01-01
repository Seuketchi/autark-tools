//! The editor, on the card's place in the sheet: the face forming from the name, a field and a label for each
//! address and number, notes, address and birthday. What is typed is never thrown away unasked, a sync never draws
//! over it, and a card that changed somewhere else is not written over: it is read again and the two are put together.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::{kit, motion};
use autark_pim::vcard::{self, Address, Birthday, Contact};
use chrono::{Datelike, NaiveDate};
use gtk::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};

use crate::backend::{self, Book, Stored};
use crate::logic;
use crate::window::{Contacts, groups};

/// The face over the form, and how long its colour takes to spread, in microseconds.
const FACE: i32 = 88;
const SPREADS: f64 = 250_000.0;
const WARN: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14M12 16.8L12.01 16.8";

/// What a row with no label is shown as.
const NO_LABEL: &str = "No label";

/// Which list a row of the form is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Email,
    Phone,
}

/// One address or number as the form has it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    value: String,
    /// The head of its line on the card, and the label that head was shown with.
    head: String,
    was: String,
    /// The label chosen.
    label: String,
}

/// What is typed: every field the form draws.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Form {
    name: String,
    organisation: String,
    emails: Vec<Row>,
    phones: Vec<Row>,
    note: String,
    address: String,
    birthday: String,
}

/// Why a form can't be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Problem {
    Nobody,
    Email(String),
    Birthday,
}

/// A part of the form, for saying what changed elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Name,
    Organisation,
    Email,
    Phone,
    Note,
    Address,
    Birthday,
}

/// What was typed, brought up to the card as it is now.
struct Merged {
    form: Form,
    /// What the card says differently from the version the form was opened on.
    changed: Vec<Part>,
    /// Of those, what was typed into too, with what the card says now.
    clashes: Vec<(Part, String)>,
}

impl Row {
    /// A row not on any card yet.
    fn blank(kind: Kind) -> Self {
        Row {
            value: String::new(),
            head: kind.property().to_owned(),
            was: NO_LABEL.to_owned(),
            label: kind.usual().to_owned(),
        }
    }

    /// The head its line is written with: as it was, unless another label was picked.
    fn head(&self) -> String {
        if self.label == self.was {
            self.head.clone()
        } else {
            head_for(&self.head, &self.label)
        }
    }
}

impl Kind {
    fn property(self) -> &'static str {
        match self {
            Kind::Email => "EMAIL",
            Kind::Phone => "TEL",
        }
    }

    /// The label a new row starts with.
    fn usual(self) -> &'static str {
        match self {
            Kind::Email => "Work",
            Kind::Phone => "Mobile",
        }
    }
}

/// The label of a line with \`head\` on a card with the lines \`extra\`: its own words where it has some.
fn shown_label(head: &str, extra: &[String]) -> String {
    let property = head.split(';').next().unwrap_or_default();
    let own = property.split_once('.').and_then(|(group, _)| {
        let wanted = format!("{group}.X-ABLabel");
        extra.iter().find_map(|line| {
            let (head, value) = line.split_once(':')?;
            head.eq_ignore_ascii_case(&wanted).then(|| {
                // Apple wraps the labels of its own: \`_$!<Other>!$_\`.
                value
                    .trim_start_matches("_$!<")
                    .trim_end_matches(">!$_")
                    .to_owned()
            })
        })
    });
    match own.unwrap_or_else(|| vcard::label(head)) {
        label if label.is_empty() => NO_LABEL.to_owned(),
        label => label,
    }
}

impl Form {
    fn of(contact: &Contact) -> Self {
        let rows = |values: &[String], heads: &[String], kind: Kind| -> Vec<Row> {
            (values.iter().enumerate())
                .map(|(at, value)| {
                    let head = heads.get(at).filter(|head| !head.is_empty());
                    let head = head.map_or(kind.property(), String::as_str).to_owned();
                    let label = shown_label(&head, &contact.extra);
                    Row {
                        value: value.clone(),
                        was: label.clone(),
                        head,
                        label,
                    }
                })
                .collect()
        };
        Form {
            name: contact.name.clone(),
            organisation: contact.organisation.clone(),
            emails: rows(&contact.emails, &contact.email_heads, Kind::Email),
            phones: rows(&contact.phones, &contact.phone_heads, Kind::Phone),
            note: contact.note.clone(),
            address: contact
                .address
                .as_ref()
                .map_or_else(String::new, Address::line),
            birthday: contact.birthday.map_or_else(String::new, birthday_text),
        }
    }

    /// The contact to save. \`base\` is the form as the card filled it, so that an address or a birthday nobody typed
    /// into is left as the card has it; \`carry_over\` does the same for the rest.
    fn contact(&self, uid: &str, base: Option<&Form>) -> Result<Contact, Problem> {
        let lines = |rows: &[Row]| -> (Vec<String>, Vec<String>) {
            filled(rows)
                .map(|row| (row.value.trim().to_owned(), row.head()))
                .unzip()
        };
        let (emails, email_heads) = lines(&self.emails);
        let (phones, phone_heads) = lines(&self.phones);
        if self.name.trim().is_empty() && emails.is_empty() {
            return Err(Problem::Nobody);
        }
        if let Some(bad) = emails.iter().find(|email| !logic::valid_email(email)) {
            return Err(Problem::Email(bad.clone()));
        }
        let address = match base {
            Some(base) if base.address == self.address => None,
            _ if self.address.trim().is_empty() => base
                .filter(|base| !base.address.is_empty())
                .map(|_| Address::default()),
            _ => Some(Address {
                street: self.address.trim().to_owned(),
                ..Address::default()
            }),
        };
        let birthday = match base {
            Some(base) if base.birthday == self.birthday => None,
            _ if self.birthday.trim().is_empty() => base
                .filter(|base| !base.birthday.is_empty())
                .map(|_| Birthday::default()),
            _ => Some(birthday_of(&self.birthday).ok_or(Problem::Birthday)?),
        };
        Ok(Contact {
            uid: uid.to_owned(),
            name: self.name.trim().to_owned(),
            organisation: self.organisation.trim().to_owned(),
            note: self.note.trim().to_owned(),
            emails,
            email_heads,
            phones,
            phone_heads,
            address,
            birthday,
            ..Contact::default()
        })
    }

    /// Whether anything was typed, picked or taken out since the form was \`from\`. An empty row added is nothing.
    fn changed(&self, from: &Form) -> bool {
        let tidy = |form: &Form| Form {
            emails: filled(&form.emails).cloned().collect(),
            phones: filled(&form.phones).cloned().collect(),
            ..form.clone()
        };
        tidy(self) != tidy(from)
    }
}

/// The rows with something in them.
fn filled(rows: &[Row]) -> impl Iterator<Item = &Row> {
    rows.iter().filter(|row| !row.value.trim().is_empty())
}

/// The labels offered for a row labelled \`current\`, which is offered too when it is none of them.
fn choices(kind: Kind, current: &str) -> Vec<String> {
    let offered: &[&str] = match kind {
        Kind::Email => &["Work", "Home", "Other", NO_LABEL],
        Kind::Phone => &["Mobile", "Home", "Work", "Other", NO_LABEL],
    };
    let mut choices: Vec<String> = offered.iter().map(|&label| label.to_owned()).collect();
    if !offered.contains(&current) {
        choices.insert(0, current.to_owned());
    }
    choices
}

/// \`head\` with \`label\` for whatever it was labelled: the other parameters stay. Its group goes, since a label of the
/// card's own words hangs on that.
fn head_for(head: &str, label: &str) -> String {
    let mut parts = head.split(';');
    let property = parts.next().unwrap_or_default();
    let property = property.rsplit('.').next().unwrap_or(property);
    let says_nothing = |value: &&str| {
        ["internet", "voice", "pref", "quoted-printable", "base64"]
            .iter()
            .any(|kept| value.eq_ignore_ascii_case(kept))
    };
    let kept = parts.filter_map(|param| {
        // vCard 2.1 writes the type bare: \`TEL;CELL\`.
        let (key, values) = match param.split_once('=') {
            Some((key, values)) => (Some(key), values),
            None => (None, param),
        };
        if key.is_some_and(|key| !key.eq_ignore_ascii_case("TYPE")) {
            return Some(param.to_owned());
        }
        let values: Vec<&str> = (values.split(','))
            .map(|value| value.trim().trim_matches('"'))
            .filter(says_nothing)
            .collect();
        let values = (!values.is_empty()).then(|| values.join(","))?;
        Some(key.map_or(values.clone(), |key| format!("{key}={values}")))
    });
    let mut parts = vec![property.to_owned()];
    parts.extend(kept);
    match label {
        NO_LABEL => {}
        "Mobile" => parts.push("TYPE=CELL".to_owned()),
        label => parts.push(format!("TYPE={}", label.to_uppercase())),
    }
    parts.join(";")
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// "14 May 1988", or "14 May" for a card that doesn't say the year.
fn birthday_text(birthday: Birthday) -> String {
    // A leap year, so that 29 February has a name.
    let year = birthday.year.unwrap_or(2000);
    let Some(date) = NaiveDate::from_ymd_opt(year, birthday.month, birthday.day) else {
        return String::new();
    };
    let form = if birthday.year.is_some() {
        "%-d %B %Y"
    } else {
        "%-d %B"
    };
    date.format(form).to_string()
}

/// The day typed: "14 May 1988", "May 14, 1988", "14 May" or "1988-05-14".
fn birthday_of(text: &str) -> Option<Birthday> {
    let text = text.trim();
    if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(Birthday {
            year: Some(date.year()),
            month: date.month(),
            day: date.day(),
        });
    }
    let (mut year, mut month, mut day) = (None, None, None);
    let words = text.split(|c: char| c.is_whitespace() || c == ',');
    for word in words.filter(|word| !word.is_empty()) {
        let slot = if word.bytes().all(|byte| byte.is_ascii_digit()) {
            let number: u32 = word.parse().ok()?;
            match word.len() {
                4 => &mut year,
                1 | 2 => &mut day,
                _ => return None,
            }
            .replace(number)
        } else {
            let word = word.to_lowercase();
            let at = MONTHS
                .iter()
                .position(|name| word.len() >= 3 && name.starts_with(&word))?;
            month.replace(at as u32 + 1)
        };
        // Each said once.
        if slot.is_some() {
            return None;
        }
    }
    let year = year.map(|year| year as i32);
    let (month, day) = (month?, day?);
    NaiveDate::from_ymd_opt(year.unwrap_or(2000), month, day)?;
    Some(Birthday { year, month, day })
}

/// Brings \`mine\`, typed into the form that was opened as \`base\`, up to \`theirs\`, the card as it is now: a field
/// nobody typed into takes what the card says, one that was typed into keeps it. Nothing of either is dropped in
/// silence: what both changed is kept as typed and said.
fn merge(base: &Form, mine: &Form, theirs: &Form) -> Merged {
    let mut changed = Vec::new();
    let mut clashes = Vec::new();
    let mut text = |part, base: &String, mine: &String, theirs: &String| {
        if theirs != base {
            changed.push(part);
        }
        if mine == base {
            return theirs.clone();
        }
        if theirs != base && theirs != mine {
            clashes.push((part, theirs.clone()));
        }
        mine.clone()
    };
    let name = text(Part::Name, &base.name, &mine.name, &theirs.name);
    let organisation = text(
        Part::Organisation,
        &base.organisation,
        &mine.organisation,
        &theirs.organisation,
    );
    let note = text(Part::Note, &base.note, &mine.note, &theirs.note);
    let address = text(Part::Address, &base.address, &mine.address, &theirs.address);
    let birthday = text(
        Part::Birthday,
        &base.birthday,
        &mine.birthday,
        &theirs.birthday,
    );
    let mut list = |part, base: &[Row], mine: &[Row], theirs: &[Row]| {
        let same = |a: &[Row], b: &[Row]| filled(a).eq(filled(b));
        if !same(theirs, base) {
            changed.push(part);
        }
        if same(mine, base) {
            return theirs.to_vec();
        }
        if !same(theirs, base) && !same(theirs, mine) {
            let values = theirs.iter().map(|row| row.value.as_str());
            clashes.push((part, values.collect::<Vec<_>>().join(", ")));
        }
        // What was typed, without the rows taken out or changed elsewhere that weren't typed into, and with the
        // rows that are new there.
        let mut rows: Vec<Row> = (mine.iter())
            .filter(|row| !base.contains(row) || theirs.contains(row))
            .cloned()
            .collect();
        for row in theirs.iter().filter(|row| !base.contains(row)) {
            if !rows
                .iter()
                .any(|held| held.value.trim() == row.value.trim())
            {
                rows.push(row.clone());
            }
        }
        rows
    };
    let emails = list(Part::Email, &base.emails, &mine.emails, &theirs.emails);
    let phones = list(Part::Phone, &base.phones, &mine.phones, &theirs.phones);
    changed.sort_by_key(|&part| part as u8);
    clashes.sort_by_key(|&(part, _)| part as u8);
    Merged {
        form: Form {
            name,
            organisation,
            emails,
            phones,
            note,
            address,
            birthday,
        },
        changed,
        clashes,
    }
}

/// The contact being typed, while one is: the form has the sheet until it is saved or given up.
#[derive(Default)]
pub(crate) struct State(RefCell<Option<Rc<Open>>>);

impl State {
    fn get(&self) -> Option<Rc<Open>> {
        self.0.borrow().clone()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.0.borrow().is_some()
    }

    /// The address on the server of the card being edited; none for a new one.
    pub(crate) fn edited(&self) -> Option<String> {
        let open = self.get()?;
        let stored = open.stored.borrow();
        stored.as_ref().map(|stored| stored.url.clone())
    }

    /// What the header says over the form.
    pub(crate) fn title(&self) -> Option<&'static str> {
        let open = self.get()?;
        let held = open.stored.borrow().is_some();
        Some(if held { "Edit contact" } else { "New contact" })
    }
}

/// The open form.
struct Open {
    /// The ID a new contact is created with, the same at every try so that one can't be made twice.
    uid: String,
    /// The card the form was filled from, at the version it was read: what Save writes over. None for a new one.
    stored: RefCell<Option<Stored>>,
    /// The form as that card filled it.
    filled: RefCell<Form>,
    /// The address books as they were when the form was opened.
    books: Vec<Book>,
    /// A save or a read is under way: nothing else is started, and the form stays.
    busy: Cell<bool>,
    /// The question about leaving is up.
    asking: Cell<bool>,
    page: gtk::Box,
    /// Over the form: why it wasn't saved, or what changed.
    notice: gtk::Box,
    /// The box each part of the form is in, for what is said under it.
    top: gtk::Box,
    email_part: gtk::Box,
    phone_part: gtk::Box,
    note_part: gtk::Box,
    address_part: gtk::Box,
    birthday_part: gtk::Box,
    face: Rc<Face>,
    name: gtk::Entry,
    organisation: gtk::Entry,
    emails: Rc<Rows>,
    phones: Rc<Rows>,
    note: gtk::TextView,
    address: gtk::Entry,
    birthday: gtk::Entry,
    which: gtk::DropDown,
    /// The groups ticked for the contact, if there are groups.
    groups: Option<Rc<groups::Field>>,
    /// Why the form can't be saved, under the part that is wrong.
    wrong: gtk::Label,
    /// What another device's version says, under the parts typed into here too.
    said: RefCell<Vec<gtk::Label>>,
    /// Cancel and Save, in the header.
    actions: gtk::Box,
    cancel: gtk::Button,
    save: gtk::Button,
}

impl Open {
    fn read(&self) -> Form {
        let buffer = self.note.buffer();
        Form {
            name: self.name.text().into(),
            organisation: self.organisation.text().into(),
            emails: self.emails.read(),
            phones: self.phones.read(),
            note: buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .into(),
            address: self.address.text().into(),
            birthday: self.birthday.text().into(),
        }
    }

    fn fill(&self, form: &Form) {
        self.name.set_text(&form.name);
        self.organisation.set_text(&form.organisation);
        self.emails.set(&form.emails);
        self.phones.set(&form.phones);
        self.note.buffer().set_text(&form.note);
        self.address.set_text(&form.address);
        self.birthday.set_text(&form.birthday);
    }

    fn typed_into(&self) -> bool {
        self.read().changed(&self.filled.borrow())
            || self.groups.as_ref().is_some_and(|groups| groups.changed())
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        // What is typed while the form is being written would be lost when it closes.
        self.page.set_sensitive(!busy);
        self.cancel.set_sensitive(!busy);
        self.save.set_sensitive(!busy);
    }

    fn part(&self, part: Part) -> &gtk::Box {
        match part {
            Part::Name | Part::Organisation => &self.top,
            Part::Email => &self.email_part,
            Part::Phone => &self.phone_part,
            Part::Note => &self.note_part,
            Part::Address => &self.address_part,
            Part::Birthday => &self.birthday_part,
        }
    }

    /// Takes back what was said of the last try.
    fn quiet(&self) {
        self.notice.set_tooltip_text(None);
        while let Some(child) = self.notice.first_child() {
            self.notice.remove(&child);
        }
        if let Some(part) = self.wrong.parent().and_downcast::<gtk::Box>() {
            part.remove(&self.wrong);
        }
        for line in self.said.take() {
            if let Some(part) = line.parent().and_downcast::<gtk::Box>() {
                part.remove(&line);
            }
        }
    }

    /// Says under the wrong part why the form can't be saved, with the keyboard there.
    fn refuse(&self, problem: &Problem) {
        let (part, field, why) = match problem {
            Problem::Nobody => (
                &self.top,
                self.name.clone(),
                "Give the contact a name or an email address.".to_owned(),
            ),
            Problem::Email(bad) => (
                &self.email_part,
                self.emails
                    .entry_of(bad)
                    .unwrap_or_else(|| self.name.clone()),
                format!("“{bad}” isn't an email address."),
            ),
            Problem::Birthday => (
                &self.birthday_part,
                self.birthday.clone(),
                "Write the birthday as 14 May 1988, or 14 May.".to_owned(),
            ),
        };
        self.wrong.set_text(&why);
        part.append(&self.wrong);
        field.grab_focus();
    }

    /// A notice over the form, with \`title\`, \`body\` and at most one thing to do about it.
    fn tell(&self, title: &str, body: &str, button: Option<&gtk::Button>) {
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_hexpand(true);
        for (text, class) in [(title, "notice-title"), (body, "notice-body")] {
            let line = gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .wrap(true)
                .css_classes([class])
                .build();
            words.append(&line);
        }
        let notice = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .accessible_role(gtk::AccessibleRole::Alert)
            .css_classes(["card-notice"])
            .focusable(true)
            .build();
        notice.append(&kit::sign(WARN, 20, |palette| &palette.warning));
        notice.append(&words);
        self.notice.append(&notice);
        // The sheet scrolls to what has the keyboard.
        match button {
            Some(button) => {
                button.add_css_class("primary");
                button.set_valign(gtk::Align::Center);
                notice.append(button);
                button.grab_focus();
            }
            None => {
                notice.grab_focus();
            }
        }
    }

    /// Says \`text\` under \`part\`.
    fn remark(&self, part: Part, text: &str) {
        let line = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .selectable(true)
            .css_classes(["elsewhere"])
            .build();
        self.part(part).append(&line);
        self.said.borrow_mut().push(line);
    }
}

/// The rows of addresses, or of numbers: a field and a label each, with one to take it out, and Add.
struct Rows {
    kind: Kind,
    lines: gtk::Box,
    add: gtk::Button,
    held: RefCell<Vec<Line>>,
}

struct Line {
    widget: gtk::Box,
    entry: gtk::Entry,
    picker: gtk::DropDown,
    choices: Vec<String>,
    head: String,
    was: String,
}

impl Kind {
    /// "Email" or "Phone", and the same inside a sentence.
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Kind::Email => ("Email", "email"),
            Kind::Phone => ("Phone", "phone"),
        }
    }
}

impl Rows {
    fn new(kind: Kind) -> Rc<Self> {
        let add = gtk::Button::with_label(&format!("Add {}", kind.words().1));
        add.set_halign(gtk::Align::Start);
        let rows = Rc::new(Rows {
            kind,
            lines: gtk::Box::new(gtk::Orientation::Vertical, 8),
            add,
            held: RefCell::default(),
        });
        let weak = Rc::downgrade(&rows);
        rows.add.connect_clicked(move |_| {
            if let Some(rows) = weak.upgrade() {
                rows.push(&Row::blank(rows.kind)).grab_focus();
                rows.offer_add();
            }
        });
        rows
    }

    fn push(self: &Rc<Self>, row: &Row) -> gtk::Entry {
        let (word, small) = self.kind.words();
        let entry = gtk::Entry::builder()
            .text(&row.value)
            .placeholder_text(word)
            .hexpand(true)
            .width_chars(1)
            .input_purpose(match self.kind {
                Kind::Email => gtk::InputPurpose::Email,
                Kind::Phone => gtk::InputPurpose::Phone,
            })
            .build();
        entry.update_property(&[gtk::accessible::Property::Label(word)]);
        let choices = choices(self.kind, &row.label);
        let offered: Vec<&str> = choices.iter().map(String::as_str).collect();
        let picker = gtk::DropDown::from_strings(&offered);
        let at = choices.iter().position(|choice| *choice == row.label);
        picker.set_selected(at.unwrap_or(0) as u32);
        picker.set_size_request(116, -1);
        picker.update_property(&[gtk::accessible::Property::Label(&format!(
            "Label of {small}"
        ))]);
        let remove = gtk::Button::from_icon_name("window-close-symbolic");
        remove.set_tooltip_text(Some(&format!("Remove {small}")));
        remove.update_property(&[gtk::accessible::Property::Label(&format!("Remove {small}"))]);
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        widget.append(&entry);
        widget.append(&picker);
        widget.append(&remove);
        self.lines.append(&widget);

        let weak = Rc::downgrade(self);
        entry.connect_changed(move |_| {
            if let Some(rows) = weak.upgrade() {
                rows.offer_add();
            }
        });
        let (weak, gone) = (Rc::downgrade(self), widget.downgrade());
        remove.connect_clicked(move |_| {
            let (Some(rows), Some(gone)) = (weak.upgrade(), gone.upgrade()) else {
                return;
            };
            rows.held.borrow_mut().retain(|line| line.widget != gone);
            rows.lines.remove(&gone);
            rows.offer_add();
            rows.add.grab_focus();
        });
        self.held.borrow_mut().push(Line {
            widget,
            entry: entry.clone(),
            picker,
            choices,
            head: row.head.clone(),
            was: row.was.clone(),
        });
        entry
    }

    /// One row for each of \`rows\`, or an empty one to type into.
    fn set(self: &Rc<Self>, rows: &[Row]) {
        for line in self.held.take() {
            self.lines.remove(&line.widget);
        }
        for row in rows {
            self.push(row);
        }
        if rows.is_empty() {
            self.push(&Row::blank(self.kind));
        }
        self.offer_add();
    }

    fn read(&self) -> Vec<Row> {
        (self.held.borrow().iter())
            .map(|line| Row {
                value: line.entry.text().into(),
                head: line.head.clone(),
                was: line.was.clone(),
                label: line.choices[line.picker.selected() as usize].clone(),
            })
            .collect()
    }

    /// Another row is offered once the ones there have something in them.
    fn offer_add(&self) {
        let full = (self.held.borrow().iter()).all(|line| !line.entry.text().trim().is_empty());
        self.add.set_visible(full);
    }

    fn entry_of(&self, value: &str) -> Option<gtk::Entry> {
        let held = self.held.borrow();
        let line = held.iter().find(|line| line.entry.text().trim() == value)?;
        Some(line.entry.clone())
    }
}

/// The face over the form: nobody, then the initials of the name typed, then, once it is typed, their colour.
struct Face {
    holder: gtk::Fixed,
    blank: gtk::Box,
    glyph: gtk::Image,
    initials: gtk::Label,
    coloured: RefCell<Option<gtk::Widget>>,
    /// The card's photograph stays whatever is typed.
    pictured: bool,
    pop: motion::Drive,
    spread: motion::Drive,
}

impl Face {
    fn new(existing: Option<&Contact>) -> Rc<Self> {
        let holder = gtk::Fixed::new();
        holder.set_size_request(FACE, FACE);
        let blank = gtk::Box::new(gtk::Orientation::Vertical, 0);
        blank.set_size_request(FACE, FACE);
        blank.add_css_class("editor-face");
        let glyph = gtk::Image::from_icon_name("avatar-default-symbolic");
        glyph.set_pixel_size(40);
        let initials = gtk::Label::new(None);
        initials.add_css_class("editor-initials");
        for child in [glyph.upcast_ref::<gtk::Widget>(), initials.upcast_ref()] {
            child.set_vexpand(true);
            child.set_halign(gtk::Align::Center);
            blank.append(child);
        }
        initials.set_visible(false);
        holder.put(&blank, 0.0, 0.0);
        let face = Rc::new(Face {
            holder,
            blank,
            glyph,
            initials,
            coloured: RefCell::default(),
            pictured: existing.is_some_and(|contact| contact.photo().is_some()),
            pop: motion::Drive::default(),
            spread: motion::Drive::default(),
        });
        if let Some(contact) = existing {
            face.wear(crate::window::face(contact, FACE));
        }
        let weak = Rc::downgrade(&face);
        face.holder.connect_unmap(move |_| {
            if let Some(face) = weak.upgrade() {
                face.pop.stop();
                face.spread.stop();
                let coloured = face.coloured.borrow().clone();
                for child in coloured.iter().chain([face.blank.upcast_ref()]) {
                    grow(&face.holder, child, 1.0);
                }
            }
        });
        face
    }

    /// Puts \`coloured\` over the blank, in place of what was there.
    fn wear(&self, coloured: gtk::Widget) {
        if let Some(old) = self.coloured.take() {
            self.holder.remove(&old);
        }
        self.holder.put(&coloured, 0.0, 0.0);
        *self.coloured.borrow_mut() = Some(coloured);
    }

    fn of(name: &str) -> gtk::Widget {
        let named = Contact {
            name: name.to_owned(),
            ..Contact::default()
        };
        crate::window::face(&named, FACE)
    }

    /// The name as it is being typed: each new word of it pops the face.
    fn typed(self: &Rc<Self>, name: &str) {
        if self.pictured {
            return;
        }
        let name = name.trim();
        let initials = if name.is_empty() {
            String::new()
        } else {
            logic::initials(&Contact {
                name: name.to_owned(),
                ..Contact::default()
            })
        };
        if initials == self.initials.text() {
            return;
        }
        self.initials.set_text(&initials);
        self.initials.set_visible(!initials.is_empty());
        self.glyph.set_visible(initials.is_empty());
        let coloured = self.coloured.borrow().is_some();
        if initials.is_empty() {
            if let Some(old) = self.coloured.take() {
                self.holder.remove(&old);
            }
        } else if coloured {
            self.wear(Self::of(name));
        }
        if !initials.is_empty() && motion::enabled() {
            let shown = self.coloured.borrow().clone();
            let shown = shown.unwrap_or_else(|| self.blank.clone().upcast());
            let mut size = motion::SpringValue::new(motion::SPRING_OPEN, 0.8).with_precision(0.001);
            size.go(1.0);
            grow(&self.holder, &shown, size.value());
            let holder = self.holder.downgrade();
            self.pop.start(&self.holder, move |frame| {
                size.step(frame);
                if let Some(holder) = holder.upgrade()
                    && shown.parent().is_some()
                {
                    grow(&holder, &shown, size.value());
                }
                size.running()
            });
        }
    }

    /// The name is done: the face takes its colour, from the middle out.
    fn colour(self: &Rc<Self>, name: &str) {
        let name = name.trim();
        if self.pictured || name.is_empty() {
            return;
        }
        let new = self.coloured.borrow().is_none();
        let coloured = Self::of(name);
        self.wear(coloured.clone());
        if new && motion::enabled() {
            grow(&self.holder, &coloured, 0.0);
            let (holder, mut begun) = (self.holder.downgrade(), None);
            self.spread.start(&self.holder, move |frame| {
                let begun = *begun.get_or_insert(frame);
                let share = ((frame - begun) as f64 / SPREADS).min(1.0);
                if let Some(holder) = holder.upgrade()
                    && coloured.parent().is_some()
                {
                    grow(&holder, &coloured, 1.0 - (1.0 - share).powi(3));
                }
                share < 1.0
            });
        }
    }
}

/// \`child\` at \`size\` of its full size, about its middle.
fn grow(holder: &gtk::Fixed, child: &gtk::Widget, size: f64) {
    let size = size as f32;
    let shift = (1.0 - size) * FACE as f32 / 2.0;
    let transform = gsk::Transform::new()
        .translate(&graphene::Point::new(shift, shift))
        .scale(size, size);
    holder.set_child_transform(child, Some(&transform));
}

/// A part of the form: its heading over what is in it.
fn part(heading: &str, rows: &[&gtk::Widget]) -> gtk::Box {
    let part = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let heading = gtk::Label::builder()
        .label(heading)
        .xalign(0.0)
        .accessible_role(gtk::AccessibleRole::Heading)
        .css_classes(["card-heading"])
        .build();
    part.append(&heading);
    for row in rows {
        part.append(*row);
    }
    part
}

fn entry(label: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder()
        .placeholder_text(label)
        .hexpand(true)
        .width_chars(1)
        .build();
    entry.update_property(&[gtk::accessible::Property::Label(label)]);
    entry
}

/// Edits \`existing\`, or a new contact: the one way into editing.
pub fn edit(contacts: &Rc<Contacts>, existing: Option<Stored>) {
    if contacts.editor.is_open() {
        // What is open gives way first.
        return leave(contacts, move |me| edit(me, existing.clone()));
    }
    let books = contacts.backend.snapshot();
    if books.is_empty() {
        return;
    }
    let contact = existing.as_ref().map(|stored| &stored.contact);

    let face = Face::new(contact);
    let name = entry("Name");
    let organisation = entry("Organisation");
    let halo = gtk::Box::new(gtk::Orientation::Vertical, 0);
    halo.add_css_class("editor-halo");
    halo.set_valign(gtk::Align::Center);
    halo.append(&face.holder);
    let fields = gtk::Box::new(gtk::Orientation::Vertical, 8);
    fields.set_valign(gtk::Align::Center);
    fields.set_hexpand(true);
    fields.append(&name);
    fields.append(&organisation);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 32);
    row.set_margin_start(24);
    row.set_margin_end(24);
    row.append(&halo);
    row.append(&fields);
    let head = gtk::Overlay::new();
    head.add_css_class("editor-top");
    head.set_overflow(gtk::Overflow::Hidden);
    head.set_child(Some(&crate::window::daylight(136)));
    head.add_overlay(&row);
    let top = gtk::Box::new(gtk::Orientation::Vertical, 8);
    top.append(&head);

    let emails = Rows::new(Kind::Email);
    let phones = Rows::new(Kind::Phone);
    let email_part = part(
        "Email",
        &[emails.lines.upcast_ref(), emails.add.upcast_ref()],
    );
    let phone_part = part(
        "Phone",
        &[phones.lines.upcast_ref(), phones.add.upcast_ref()],
    );
    let note = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        // Tab goes on to the next field.
        .accepts_tab(false)
        .build();
    note.update_property(&[gtk::accessible::Property::Label("Notes")]);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&note)
        .min_content_height(64)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .css_classes(["lines", "app-field"])
        .build();
    let note_part = part("Notes", &[scroller.upcast_ref()]);
    let address = entry("Address");
    let address_part = part("Address", &[address.upcast_ref()]);
    let birthday = entry("Birthday");
    birthday.set_placeholder_text(Some("14 May 1988"));
    birthday.set_hexpand(false);
    birthday.set_halign(gtk::Align::Start);
    birthday.set_size_request(280, -1);
    let birthday_part = part("Birthday", &[birthday.upcast_ref()]);

    let labels: Vec<String> = (books.iter())
        .map(|book| format!("{} — {}", book.account_name, book.name))
        .collect();
    let offered: Vec<&str> = labels.iter().map(String::as_str).collect();
    let which = gtk::DropDown::from_strings(&offered);
    which.set_halign(gtk::Align::Start);
    which.set_size_request(280, -1);
    which.update_property(&[gtk::accessible::Property::Label("Address book")]);
    // A card stays in the book it is in.
    let book: gtk::Widget = match &existing {
        None => which.clone().upcast(),
        Some(stored) => {
            let holds = |book: &&Book| book.contacts.iter().any(|held| held.url == stored.url);
            let at = books.iter().position(|book| holds(&book));
            let named = at.map_or("", |at| labels[at].as_str());
            gtk::Label::builder()
                .label(named)
                .xalign(0.0)
                .build()
                .upcast()
        }
    };
    let book_part = part("Address book", &[&book]);

    let notice = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("editing");
    page.append(&notice);
    for part in [
        &top,
        &email_part,
        &phone_part,
        &note_part,
        &address_part,
        &birthday_part,
    ] {
        page.append(part);
    }
    let groups = groups::field(contacts, existing.as_ref());
    if let Some(groups) = &groups {
        let groups_part = part("Groups", &[groups.button.upcast_ref()]);
        // Only the groups of the book the card is in, or is to go in.
        let holds = |book: &&Book| match &existing {
            Some(stored) => book.contacts.iter().any(|held| held.url == stored.url),
            None => true,
        };
        let url = books.iter().find(holds).map(|book| book.url.clone());
        groups_part.set_visible(url.is_some_and(|url| groups.set_book(&url)));
        if existing.is_none() {
            let (offered, books) = (Rc::downgrade(groups), books.clone());
            let shown = groups_part.downgrade();
            which.connect_selected_notify(move |which| {
                if let (Some(groups), Some(part)) = (offered.upgrade(), shown.upgrade()) {
                    part.set_visible(groups.set_book(&books[which.selected() as usize].url));
                }
            });
        }
        page.append(&groups_part);
    }
    page.append(&book_part);

    let wrong = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["wrong"])
        // Said as an alert: `announce` crashes where there is no accessibility bus.
        .accessible_role(gtk::AccessibleRole::Alert)
        .build();
    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::with_label("Save");
    save.add_css_class("primary");
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_valign(gtk::Align::Center);
    actions.set_halign(gtk::Align::End);
    actions.append(&cancel);
    actions.append(&save);

    let open = Rc::new(Open {
        uid: new_uid(),
        stored: RefCell::new(existing.clone()),
        filled: RefCell::default(),
        books,
        busy: Cell::new(false),
        asking: Cell::new(false),
        page: page.clone(),
        notice,
        top,
        email_part,
        phone_part,
        note_part,
        address_part,
        birthday_part,
        face,
        name,
        organisation,
        emails,
        phones,
        note,
        address,
        birthday,
        which,
        groups,
        wrong,
        said: RefCell::default(),
        actions,
        cancel,
        save,
    });
    open.fill(&contact.map_or_else(Form::default, Form::of));
    // As the fields have it, empty rows and all.
    *open.filled.borrow_mut() = open.read();

    let face = Rc::downgrade(&open.face);
    open.name.connect_changed(move |name| {
        if let Some(face) = face.upgrade() {
            face.typed(&name.text());
        }
    });
    let (face, name) = (Rc::downgrade(&open.face), open.name.downgrade());
    let done = gtk::EventControllerFocus::new();
    done.connect_leave(move |_| {
        if let (Some(face), Some(name)) = (face.upgrade(), name.upgrade()) {
            face.colour(&name.text());
        }
    });
    open.name.add_controller(done);
    let me = Rc::downgrade(contacts);
    open.save.connect_clicked(move |_| {
        if let Some(me) = me.upgrade() {
            save_form(&me);
        }
    });
    let me = Rc::downgrade(contacts);
    open.cancel.connect_clicked(move |_| {
        if let Some(me) = me.upgrade() {
            leave(&me, |_| {});
        }
    });
    for widget in [&open.page, &open.actions] {
        let keys = gtk::EventControllerKey::new();
        let me = Rc::downgrade(contacts);
        keys.connect_key_pressed(move |_, key, _, _| match me.upgrade() {
            Some(me) if key == gdk::Key::Escape => {
                leave(&me, |_| {});
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        widget.add_controller(keys);
    }

    contacts.header().append(&open.actions);
    *contacts.editor.0.borrow_mut() = Some(open.clone());
    let url = existing.as_ref().map(|stored| stored.url.as_str());
    contacts.take_sheet(url, &page);
    open.name.grab_focus();
}

/// Takes the form away, leaving the sheet to be drawn again.
fn shut(me: &Contacts) {
    let open = me.editor.0.borrow_mut().take();
    if let Some(open) = open {
        me.header().remove(&open.actions);
    }
}

/// Gives the open form up and goes on to \`then\`. What was typed is asked about first; while the form is being
/// written it stays.
pub(crate) fn leave(me: &Rc<Contacts>, then: impl Fn(&Rc<Contacts>) + 'static) {
    let Some(open) = me.editor.get() else {
        return then(me);
    };
    if open.busy.get() || open.asking.get() {
        return;
    }
    if !open.typed_into() {
        shut(me);
        me.draw();
        return then(me);
    }
    open.asking.set(true);
    let question = kit::question(&me.window, "Discard your changes?");
    question.text("What you typed is lost.");
    question.cancel.set_label("Keep editing");
    let discard = question.button("Discard");
    discard.add_css_class("destructive-action");
    let (weak, window) = (Rc::downgrade(me), question.window.downgrade());
    discard.connect_clicked(move |_| {
        if let Some(window) = window.upgrade() {
            window.close();
        }
        if let Some(me) = weak.upgrade() {
            shut(&me);
            me.draw();
            then(&me);
        }
    });
    let asked = Rc::downgrade(&open);
    // Not `hide`: a window that closes is destroyed without it.
    question.window.connect_unmap(move |_| {
        if let Some(open) = asked.upgrade() {
            open.asking.set(false);
        }
    });
    question.show(&question.cancel);
}

/// Whether the person at \`url\` may be shown, picked in the list while a form is open. Somebody else than the one
/// being edited is shown once the form has given way.
pub(crate) fn lets_go(me: &Rc<Contacts>, url: &str) -> bool {
    let Some(open) = me.editor.get() else {
        return true;
    };
    if (open.stored.borrow().as_ref()).is_some_and(|stored| stored.url == url) {
        return true;
    }
    if !open.busy.get() && !open.typed_into() {
        shut(me);
        return true;
    }
    let url = url.to_owned();
    leave(me, move |me| me.open(&url));
    false
}

/// Whether the window must stay open for what is typed; it closes once that is given up.
pub(crate) fn keeps(me: &Rc<Contacts>) -> bool {
    let Some(open) = me.editor.get() else {
        return false;
    };
    if !open.busy.get() && !open.typed_into() {
        return false;
    }
    leave(me, |me| me.window.close());
    true
}

/// The form is saved, or has nothing to save: the card it is of.
fn done(me: &Rc<Contacts>, url: Option<&str>) {
    shut(me);
    match url {
        Some(url) => me.open(url),
        None => me.draw(),
    }
}

fn save_form(me: &Rc<Contacts>) {
    let Some(open) = me.editor.get() else {
        return;
    };
    if open.busy.get() {
        return;
    }
    open.quiet();
    let typed = open.read();
    let stored = open.stored.borrow().clone();
    let (join, leave) = (open.groups.as_ref())
        .map(|groups| groups.changes())
        .unwrap_or_default();
    // A card that is there is written only if something was typed into it.
    let writes = stored.is_none() || typed.changed(&open.filled.borrow());
    if let Some(stored) = &stored
        && !writes
        && join.is_empty()
        && leave.is_empty()
    {
        return done(me, Some(&stored.url));
    }
    let base = stored.as_ref().map(|_| open.filled.borrow().clone());
    let uid =
        (stored.as_ref()).map_or_else(|| open.uid.clone(), |stored| stored.contact.uid.clone());
    let contact = match writes
        .then(|| typed.contact(&uid, base.as_ref()))
        .transpose()
    {
        Ok(contact) => contact,
        Err(problem) => return open.refuse(&problem),
    };
    let book = open.books[open.which.selected() as usize].clone();
    open.set_busy(true);
    open.save.set_label("Saving…");
    let me = me.clone();
    glib::spawn_future_local(async move {
        // The URL and the version the form was filled from: the update writes over that version or not at all.
        let resource = stored.map(|stored| (stored.url, stored.etag));
        let new = open.uid.clone();
        // In the same turn as every other write to a group, so no two read one group card and both write it.
        let result = groups::in_turn(&me, move |backend| {
            let url = match (resource, contact) {
                (Some((url, etag)), Some(contact)) => {
                    backend.update(&url, &etag, contact)?;
                    Some(url)
                }
                (Some((url, _)), None) => Some(url),
                (None, contact) => {
                    if let Some(contact) = contact {
                        backend.create(&book.account, &book.url, contact)?;
                    }
                    let books = backend.snapshot();
                    let held = books.iter().flat_map(|book| &book.contacts);
                    let mut made = held.filter(|stored| stored.contact.uid == new);
                    made.next().map(|stored| stored.url.clone())
                }
            };
            // The contact is saved by now, whatever becomes of its groups.
            let grouped = url
                .as_ref()
                .map_or(Ok(()), |url| backend.regroup(url, &join, &leave));
            Ok::<_, String>((url, grouped))
        })
        .await;
        open.set_busy(false);
        open.save.set_label("Save");
        match result {
            Ok((url, grouped)) => {
                done(&me, url.as_deref());
                if let Err(why) = grouped {
                    groups::say(&me, "Saved, but not all its groups were changed", &why);
                    me.sync();
                }
            }
            Err(why) => not_saved(&me, &open, &why),
        }
    });
}

/// Says why the form wasn't saved. It stays as typed.
fn not_saved(me: &Rc<Contacts>, open: &Rc<Open>, why: &str) {
    // What a create says of a card that is there: an earlier try got through and its answer didn't.
    let there = why == "it is already on the server";
    if why == backend::CHANGED || there {
        let title = if there {
            "This contact is already on the server."
        } else {
            backend::CHANGED
        };
        open.tell(
            title,
            "What you typed stays here.",
            Some(&refresh_button(me)),
        );
        return;
    }
    let body = format!("{} What you typed stays here.", logic::plain_error(why));
    open.tell("It wasn’t saved", &body, None);
    // The error as it was said, for whoever has to look into it.
    open.notice.set_tooltip_text(Some(why));
}

fn refresh_button(me: &Rc<Contacts>) -> gtk::Button {
    let button = gtk::Button::with_label("Refresh");
    let me = Rc::downgrade(me);
    button.connect_clicked(move |_| {
        if let Some(me) = me.upgrade() {
            read_again(&me);
        }
    });
    button
}

/// Reads the address books again, and brings what was typed up to what the card says now.
fn read_again(me: &Rc<Contacts>) {
    let Some(open) = me.editor.get() else {
        return;
    };
    if open.busy.get() {
        return;
    }
    open.set_busy(true);
    let (me, backend) = (me.clone(), me.backend.clone());
    glib::spawn_future_local(async move {
        blocking::unblock(move || backend.refresh()).await;
        open.set_busy(false);
        caught_up(&me, &open);
        me.draw();
    });
}

fn caught_up(me: &Rc<Contacts>, open: &Open) {
    open.quiet();
    let stored = open.stored.borrow().clone();
    let account = match &stored {
        Some(stored) => (open.books.iter())
            .find(|book| book.contacts.iter().any(|held| held.url == stored.url))
            .map(|book| book.account.clone()),
        None => Some(open.books[open.which.selected() as usize].account.clone()),
    };
    // A read that failed leaves what was held, which says nothing of the server now.
    let sources = me.backend.books();
    let unread = sources
        .iter()
        .find(|source| Some(&source.account) == account.as_ref() && source.failure.is_some());
    if let Some(source) = unread {
        let title = format!("{} couldn’t be reached.", source.account_name);
        open.tell(
            &title,
            "What you typed stays here.",
            Some(&refresh_button(me)),
        );
        return;
    }
    let books = me.backend.snapshot();
    let now = books
        .iter()
        .flat_map(|book| &book.contacts)
        .find(|held| match &stored {
            Some(stored) => {
                held.url == stored.url
                    && (stored.contact.uid.is_empty() || held.contact.uid == stored.contact.uid)
            }
            None => held.contact.uid == open.uid,
        });
    let Some(now) = now else {
        let title = if stored.is_some() {
            "It is no longer on the server."
        } else {
            "It isn’t saved yet."
        };
        open.tell(title, "What you typed stays here.", None);
        return;
    };
    let theirs = Form::of(&now.contact);
    let merged = merge(&open.filled.borrow(), &open.read(), &theirs);
    open.fill(&merged.form);
    // The next save writes over this version, and what differs from it counts as typed.
    *open.filled.borrow_mut() = theirs;
    *open.stored.borrow_mut() = Some(now.clone());
    for (part, theirs) in &merged.clashes {
        let theirs = if theirs.is_empty() { "nothing" } else { theirs };
        let said = match part {
            Part::Name => format!("Elsewhere the name now says: {theirs}"),
            Part::Organisation => format!("Elsewhere the organisation now says: {theirs}"),
            _ => format!("Elsewhere it now says: {theirs}"),
        };
        open.remark(*part, &said);
    }
    let changed: Vec<&str> = merged.changed.iter().map(|part| part.said()).collect();
    if changed.is_empty() {
        open.tell(
            "Read again.",
            "Nothing shown here had changed. Save to try again.",
            None,
        );
    } else {
        let title = format!("Changed elsewhere: {}.", changed.join(", "));
        open.tell(&title, "Check what is here, then Save.", None);
    }
}

impl Part {
    fn said(self) -> &'static str {
        match self {
            Part::Name => "name",
            Part::Organisation => "organisation",
            Part::Email => "email",
            Part::Phone => "phone",
            Part::Note => "notes",
            Part::Address => "address",
            Part::Birthday => "birthday",
        }
    }
}

/// An ID no other contact has: the time to the nanosecond and 64 random bits.
pub fn new_uid() -> String {
    let mut random = [0u8; 8];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        let _ = std::io::Read::read_exact(&mut file, &mut random);
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{nanos:x}-{:016x}@autark", u64::from_le_bytes(random))
}

#[cfg(test)]
mod tests {
    use super::*;
    use autark_pim::vcard;

    const CARD: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:u\r\nFN:Maya Castillo\r\nN:Castillo;Maya;;;\r\nitem1.EMAIL;TYPE=INTERNET;TYPE=pref:maya@club.example\r\nEMAIL;TYPE=WORK;X-SERVICE=a:maya@work.example\r\nTEL;TYPE=CELL,VOICE,pref:+63 900 000 0145\r\nTEL;TYPE=FAX:+63 900 000 0146\r\nORG:Coastline Survey\r\nNOTE:Mornings are best.\r\nitem1.X-ABLabel:School\r\nADR;TYPE=HOME:;;12 Quay Street;Iligan;;9200;Philippines\r\nBDAY:19880514\r\nCATEGORIES:Field team\r\nEND:VCARD\r\n";

    fn old() -> Contact {
        vcard::parse(CARD).remove(0)
    }

    /// The card a save of \`form\` over \`old\` writes.
    fn written(old: &Contact, form: &Form) -> String {
        let mut contact = form
            .contact(&old.uid, Some(&Form::of(old)))
            .expect("fit to save");
        contact.carry_over(old);
        vcard::write(&contact)
    }

    /// The lines of \`after\` that \`before\` doesn't have, and those of \`before\` that are gone.
    fn differences<'a>(before: &'a str, after: &'a str) -> (Vec<&'a str>, Vec<&'a str>) {
        let new = after
            .lines()
            .filter(|line| !before.lines().any(|old| old == *line));
        let gone = before
            .lines()
            .filter(|line| !after.lines().any(|new| new == *line));
        (new.collect(), gone.collect())
    }

    fn row(value: &str, label: &str) -> Row {
        Row {
            value: value.to_owned(),
            head: "TEL".to_owned(),
            was: label.to_owned(),
            label: label.to_owned(),
        }
    }

    #[test]
    fn every_field_typed_for_a_new_contact_reaches_the_card() {
        let mut form = Form {
            name: " Lia Ramos ".into(),
            organisation: "Low Tide".into(),
            note: "Keeps the boat.\nAsk first.".into(),
            address: "3 Dock Road, London".into(),
            birthday: "14 May 1988".into(),
            ..Form::default()
        };
        let typed = |value: &str, head: &str, label: &str| Row {
            value: value.to_owned(),
            head: head.to_owned(),
            was: "No label".to_owned(),
            label: label.to_owned(),
        };
        form.emails = vec![
            typed("lia@lowtide.example", "EMAIL", "Work"),
            typed("  ", "EMAIL", "Home"),
        ];
        form.phones = vec![
            typed("+63 900 000 0271", "TEL", "Mobile"),
            typed("+63 900 000 0272", "TEL", "No label"),
        ];
        let made = form.contact("new", None).expect("fit to save");
        let card = vcard::parse(&vcard::write(&made)).remove(0);
        assert_eq!(
            (card.uid.as_str(), card.name.as_str()),
            ("new", "Lia Ramos")
        );
        assert_eq!(card.organisation, "Low Tide");
        assert_eq!(card.note, "Keeps the boat.\nAsk first.");
        assert_eq!(card.emails, ["lia@lowtide.example"]);
        assert_eq!(card.email_heads, ["EMAIL;TYPE=WORK"]);
        assert_eq!(card.phones, ["+63 900 000 0271", "+63 900 000 0272"]);
        assert_eq!(card.phone_heads, ["TEL;TYPE=CELL", "TEL"]);
        assert_eq!(
            card.address.expect("an address").line(),
            "3 Dock Road, London"
        );
        assert_eq!(
            card.birthday.map(|day| (day.year, day.month, day.day)),
            Some((Some(1988), 5, 14))
        );
    }

    #[test]
    fn a_card_nothing_was_typed_into_is_written_as_it_was() {
        assert_eq!(written(&old(), &Form::of(&old())), CARD);
    }

    #[test]
    fn typing_in_one_field_changes_only_its_line() {
        let old = old();
        let mut form = Form::of(&old);
        form.note = "Evenings now.".into();
        assert_eq!(
            differences(CARD, &written(&old, &form)),
            (vec!["NOTE:Evenings now."], vec!["NOTE:Mornings are best."])
        );
        let mut form = Form::of(&old);
        form.emails[1].value = "maya@survey.example".into();
        assert_eq!(
            differences(CARD, &written(&old, &form)),
            (
                vec!["EMAIL;TYPE=WORK;X-SERVICE=a:maya@survey.example"],
                vec!["EMAIL;TYPE=WORK;X-SERVICE=a:maya@work.example"]
            )
        );
    }

    #[test]
    fn labels_are_shown_and_one_nobody_offers_is_offered_and_kept() {
        let form = Form::of(&old());
        let shown: Vec<&str> = form
            .emails
            .iter()
            .chain(&form.phones)
            .map(|row| row.label.as_str())
            .collect();
        assert_eq!(shown, ["School", "Work", "Mobile", "Fax"]);
        assert_eq!(
            choices(Kind::Email, "Work"),
            ["Work", "Home", "Other", "No label"]
        );
        assert_eq!(
            choices(Kind::Phone, "Fax"),
            ["Fax", "Mobile", "Home", "Work", "Other", "No label"]
        );
        assert_eq!(
            choices(Kind::Email, "School"),
            ["School", "Work", "Home", "Other", "No label"]
        );
    }

    #[test]
    fn a_label_picked_is_the_one_written() {
        assert_eq!(
            head_for("TEL;TYPE=CELL,VOICE,pref", "Home"),
            "TEL;TYPE=VOICE,pref;TYPE=HOME"
        );
        assert_eq!(
            head_for("EMAIL;TYPE=INTERNET;TYPE=WORK;X-A=1", "No label"),
            "EMAIL;TYPE=INTERNET;X-A=1"
        );
        assert_eq!(head_for("TEL;CELL;PREF", "Work"), "TEL;PREF;TYPE=WORK");
        assert_eq!(head_for("EMAIL", "Other"), "EMAIL;TYPE=OTHER");
        // A custom label goes with its group.
        let old = old();
        let mut form = Form::of(&old);
        form.emails[0].label = "Home".into();
        assert_eq!(
            differences(CARD, &written(&old, &form)),
            (
                vec!["EMAIL;TYPE=INTERNET;TYPE=pref;TYPE=HOME:maya@club.example"],
                vec![
                    "item1.EMAIL;TYPE=INTERNET;TYPE=pref:maya@club.example",
                    "item1.X-ABLabel:School"
                ]
            )
        );
    }

    #[test]
    fn a_field_emptied_is_taken_off_the_card() {
        let old = old();
        let mut form = Form::of(&old);
        form.address.clear();
        form.birthday.clear();
        form.organisation.clear();
        form.phones.remove(1);
        let text = written(&old, &form);
        for gone in ["ADR", "BDAY", "ORG", "0146"] {
            assert!(!text.contains(gone), "{gone}: {text}");
        }
        assert!(text.contains("CATEGORIES:Field team"), "{text}");
    }

    #[test]
    fn a_birthday_is_read_in_the_ways_it_is_written() {
        let read = |text| birthday_of(text).map(|day| (day.year, day.month, day.day));
        assert_eq!(read("14 May 1988"), Some((Some(1988), 5, 14)));
        assert_eq!(read(" may 14, 1988 "), Some((Some(1988), 5, 14)));
        assert_eq!(read("1988-05-14"), Some((Some(1988), 5, 14)));
        assert_eq!(read("14 Sept"), Some((None, 9, 14)));
        assert_eq!(read("29 February"), Some((None, 2, 29)));
        for wrong in [
            "",
            "31 April",
            "29 February 1989",
            "14/05/1988",
            "May",
            "14 Mayday",
            "soon",
        ] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_name_or_an_email_is_needed_and_what_is_wrong_is_said() {
        let save = |form: &Form| form.contact("u", None).map(|made| made.name);
        assert_eq!(save(&Form::default()), Err(Problem::Nobody));
        let mut form = Form {
            emails: vec![row("lia@lowtide.example", "Work")],
            ..Form::default()
        };
        assert_eq!(save(&form), Ok(String::new()));
        form.emails.push(row("lia at home", "Home"));
        assert_eq!(save(&form), Err(Problem::Email("lia at home".into())));
        form.emails.pop();
        form.birthday = "next week".into();
        assert_eq!(save(&form), Err(Problem::Birthday));
    }

    #[test]
    fn what_was_typed_is_kept_and_what_changed_elsewhere_is_taken() {
        let base = Form {
            name: "Ada".into(),
            organisation: "Engines".into(),
            note: "Old".into(),
            emails: vec![row("a@x.org", "Work")],
            phones: vec![row("1", "Mobile"), row("2", "Home")],
            ..Form::default()
        };
        let mut mine = base.clone();
        mine.name = "Ada L".into();
        mine.organisation = "Looms".into();
        mine.phones[0].value = "11".into();
        let mut theirs = base.clone();
        theirs.note = "New".into();
        theirs.organisation = "Mills".into();
        theirs.emails.push(row("b@x.org", "Home"));
        theirs.phones = vec![row("1", "Mobile"), row("3", "Work")];
        let merged = merge(&base, &mine, &theirs);
        let form = &merged.form;
        assert_eq!(
            (
                form.name.as_str(),
                form.organisation.as_str(),
                form.note.as_str()
            ),
            ("Ada L", "Looms", "New")
        );
        assert_eq!(form.emails, theirs.emails);
        // Mine as typed, without the one taken out elsewhere, and with the one added there.
        assert_eq!(form.phones, [row("11", "Mobile"), row("3", "Work")]);
        assert_eq!(
            merged.changed,
            [Part::Organisation, Part::Email, Part::Phone, Part::Note]
        );
        assert_eq!(
            merged.clashes,
            [
                (Part::Organisation, "Mills".to_owned()),
                (Part::Phone, "1, 3".to_owned())
            ]
        );
        // Nothing typed: all of theirs.
        assert_eq!(merge(&base, &base, &theirs).form, theirs);
    }
}

/// The editor in a window, against the fake address book (examples/fake_carddav.rs) on the sandbox's private bus:
/// tests/look/pim.sh test contacts editor::shown
#[cfg(test)]
mod shown {
    use super::*;
    use crate::backend::Backend;
    use crate::pane_check as check;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// The fake accounts service and its server, stopped when the test ends.
    struct Fake {
        child: Child,
        /// Held so that the fake can go on writing to it.
        _says: BufReader<std::process::ChildStderr>,
    }

    impl Fake {
        /// Nothing is asked of the bus until the fake has its name there; it refuses any bus that is a live one.
        fn start() -> Self {
            let home = std::env::var("HOME").unwrap_or_default();
            assert!(home.starts_with("/tmp"), "run in the sandbox, not {home}");
            let built = std::env::current_exe().expect("this test's place");
            let built = built.ancestors().nth(2).expect("the build folder");
            let mut child = Command::new(built.join("examples/fake_carddav"))
                .arg("--private-bus")
                .env("CONTACTS_STATE", "")
                .stderr(Stdio::piped())
                .spawn()
                .expect("fake_carddav");
            let mut says = BufReader::new(child.stderr.take().expect("its words"));
            let mut line = String::new();
            says.read_line(&mut line).expect("a line");
            assert!(line.contains("serving on"), "{line}");
            Fake { child, _says: says }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn until(what: &str, ready: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !ready() {
            assert!(Instant::now() < end, "never {what}");
            check::spin();
        }
    }

    /// Everybody a backend holds called \`name\`.
    fn called(backend: &Backend, name: &str) -> Vec<Stored> {
        let books = backend.snapshot().into_iter();
        let held = books.flat_map(|book| book.contacts);
        held.filter(|stored| stored.contact.name == name).collect()
    }

    fn person(backend: &Backend, name: &str) -> Stored {
        called(backend, name)
            .pop()
            .unwrap_or_else(|| panic!("no {name}"))
    }

    /// What the server holds, as another device reads it.
    fn server() -> Backend {
        let other = Backend::default();
        assert_eq!(other.refresh(), Vec::<String>::new());
        other
    }

    fn open(id: &str) -> (Fake, Rc<Contacts>) {
        let fake = Fake::start();
        let app = check::frost_app(id, crate::css::SHEET);
        let me = Contacts::new(&app, Arc::new(Backend::default()));
        me.window.present();
        until("loaded", || {
            !called(&me.backend, "Maya Castillo").is_empty()
        });
        check::spin();
        (fake, me)
    }

    fn edit_maya(me: &Rc<Contacts>) -> (Stored, Rc<Open>) {
        let maya = person(&me.backend, "Maya Castillo");
        me.open(&maya.url);
        edit(me, Some(maya.clone()));
        check::spin();
        (maya, me.editor.get().expect("the form"))
    }

    fn all<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
        let widgets = check::all(root.upcast_ref()).into_iter();
        widgets
            .filter_map(|widget| widget.downcast().ok())
            .collect()
    }

    fn button(root: &impl IsA<gtk::Widget>, label: &str) -> gtk::Button {
        all::<gtk::Button>(root)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {label} button"))
    }

    fn words(root: &impl IsA<gtk::Widget>) -> String {
        let labels = all::<gtk::Label>(root).into_iter();
        labels
            .map(|label| label.text().to_string())
            .collect::<Vec<_>>()
            .join(" | ")
    }

    /// The question about leaving, if it is up.
    fn question() -> Option<gtk::Window> {
        let windows = gtk::Window::list_toplevels().into_iter();
        let mut windows = windows.filter_map(|window| window.downcast::<gtk::Window>().ok());
        windows.find(|window| {
            window.is_visible() && window.title().as_deref() == Some("Discard your changes?")
        })
    }

    #[track_caller]
    fn answer(label: &str) {
        button(&question().expect("the question"), label).emit_clicked();
        check::spin();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn what_is_typed_reaches_the_server_once() {
        let (_fake, me) = open("org.autark.Contacts.SaveTest");
        let (maya, form) = edit_maya(&me);
        form.name.set_text("Maya Castillo Reyes");
        form.note.buffer().set_text("Evenings now.");
        form.save.emit_clicked();
        form.save.emit_clicked();
        until("saved", || !me.editor.is_open());

        let held = person(&server(), "Maya Castillo Reyes");
        // One write: the fake counts a card's versions from 1.
        assert_eq!(
            (held.url.as_str(), held.etag.as_str()),
            (maya.url.as_str(), "2")
        );
        assert_eq!(held.contact.note, "Evenings now.");
        assert_eq!(held.contact.address, maya.contact.address);
        assert_eq!(held.contact.birthday, maya.contact.birthday);
        assert_eq!(held.contact.email_heads, maya.contact.email_heads);
        assert_eq!(held.contact.phones, maya.contact.phones);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_sync_never_draws_over_the_form() {
        let (_fake, me) = open("org.autark.Contacts.SyncTest");
        let (_, form) = edit_maya(&me);
        form.name.set_text("Half ty");
        me.sync();
        for _ in 0..3 {
            check::spin();
        }
        me.draw();
        check::spin();
        assert!(form.page.is_mapped() && form.name.is_mapped());
        assert_eq!(form.name.text(), "Half ty");
        assert!(me.editor.is_open() && question().is_none());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_card_changed_elsewhere_is_not_written_over() {
        let (_fake, me) = open("org.autark.Contacts.ClashTest");
        let (maya, form) = edit_maya(&me);
        form.organisation.set_text("Looms");
        form.phones.add.emit_clicked();
        let typed = form
            .phones
            .held
            .borrow()
            .last()
            .expect("a row")
            .entry
            .clone();
        typed.set_text("+63 900 000 9999");

        let other = server();
        let theirs = person(&other, "Maya Castillo");
        let mut changed = theirs.contact.clone();
        changed.note = "Theirs.".into();
        changed.organisation = "Mills".into();
        other
            .update(&theirs.url, &theirs.etag, changed)
            .expect("the other device's save");

        form.save.emit_clicked();
        until("refused", || !form.busy.get());
        assert!(words(&form.notice).contains(backend::CHANGED));
        let held = person(&server(), "Maya Castillo").contact;
        assert_eq!(
            (held.note.as_str(), held.phones.len()),
            ("Theirs.", maya.contact.phones.len())
        );

        button(&form.notice, "Refresh").emit_clicked();
        until("read again", || !form.busy.get());
        let now = form.read();
        assert_eq!(
            now.note, "Theirs.",
            "a field nobody typed into takes what the card says"
        );
        assert_eq!(now.organisation, "Looms", "a typed one is kept");
        assert_eq!(
            typed_phones(&now).last().map(String::as_str),
            Some("+63 900 000 9999")
        );
        assert!(words(&form.notice).contains("Changed elsewhere: organisation, notes."));
        assert!(words(&form.page).contains("Elsewhere the organisation now says: Mills"));

        form.save.emit_clicked();
        until("saved", || !me.editor.is_open());
        let held = person(&server(), "Maya Castillo").contact;
        assert_eq!(
            (held.note.as_str(), held.organisation.as_str()),
            ("Theirs.", "Looms")
        );
        assert_eq!(held.phones.len(), maya.contact.phones.len() + 1);
    }

    fn typed_phones(form: &Form) -> Vec<String> {
        filled(&form.phones).map(|row| row.value.clone()).collect()
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn leaving_with_changes_asks() {
        let (_fake, me) = open("org.autark.Contacts.LeaveTest");
        let (maya, form) = edit_maya(&me);
        form.name.set_text("Half ty");

        form.cancel.emit_clicked();
        check::spin();
        answer("Keep editing");
        assert!(me.editor.is_open());

        me.window.close();
        check::spin();
        answer("Keep editing");
        assert!(me.window.is_visible() && me.editor.is_open());

        // Somebody else picked: asked first, and the form stays while it is.
        let owen = person(&me.backend, "Owen Ellis");
        me.open(&owen.url);
        check::spin();
        assert!(question().is_some() && form.page.is_mapped());
        assert_eq!(me.editor.edited(), Some(maya.url.clone()));
        answer("Keep editing");
        assert_eq!(form.name.text(), "Half ty");

        me.open(&owen.url);
        check::spin();
        answer("Discard");
        assert!(!me.editor.is_open() && !form.page.is_mapped());
        assert_eq!(person(&server(), "Maya Castillo").etag, maya.etag);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_new_contact_is_made_once_in_the_book_chosen() {
        let (_fake, me) = open("org.autark.Contacts.NewTest");
        edit(&me, None);
        check::spin();
        let form = me.editor.get().expect("the form");
        form.save.emit_clicked();
        check::spin();
        assert!(
            me.editor.is_open() && form.wrong.is_mapped(),
            "a name or an email is needed"
        );

        form.name.set_text("Lia Ramos");
        let email = form.emails.held.borrow()[0].entry.clone();
        email.set_text("lia@lowtide.example");
        let books = me.backend.snapshot();
        let work = books
            .iter()
            .position(|book| book.account == "work")
            .expect("Work");
        form.which.set_selected(work as u32);
        form.save.emit_clicked();
        form.save.emit_clicked();
        until("saved", || !me.editor.is_open());

        let other = server();
        assert_eq!(called(&other, "Lia Ramos").len(), 1);
        let made = person(&other, "Lia Ramos");
        assert!(made.url.starts_with(&books[work].url), "{}", made.url);
        assert_eq!(made.contact.email_heads, ["EMAIL;TYPE=WORK"]);
    }
}
