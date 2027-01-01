//! The unsent drafts: a line for each in the message list, and in the reader the half-written sheets themselves. Either
//! opens its draft to go on writing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::{hours, kit, theme};
use chrono::{DateTime, Local, NaiveDate};
use gtk::prelude::*;
use gtk::{gdk, pango};

use super::{Mail, art, files, list, search, sidebar, states};
use crate::compose;
use crate::drafts::{self, Draft};
use crate::logic;

/// How many drafts are drawn as sheets; the list has them all.
const DRAWN: usize = 6;
/// A sheet of the reader's page.
const SHEET: (i32, i32) = (240, 316);
/// How much of what was written a sheet shows.
const LINES: usize = 6;
const LETTERS: usize = 240;

#[derive(Default)]
pub(super) struct State {
    saved: RefCell<Vec<Draft>>,
    /// Whether the message list shows the unsent drafts instead of a folder.
    pub showing: Cell<bool>,
}

/// Reads the kept drafts again: the sidebar's count, and the list and the page when they show them.
pub(super) fn changed(me: &Rc<Mail>) {
    let saved = drafts::load(&drafts::dir());
    sidebar::count_drafts(me, saved.len());
    *me.drafts_page.saved.borrow_mut() = saved;
    if me.drafts_page.showing.get() {
        draw(me);
        if me.open_message.borrow().is_none() {
            me.draw_reader();
        }
    }
}

/// As [`changed`], after one draft was written. Typing writes every few moments, so the drafts are only read again when
/// there is one more to count or the page shows what they say.
pub(super) fn wrote(me: &Rc<Mail>, new: bool) {
    if new || me.drafts_page.showing.get() {
        changed(me);
    }
}

/// The unsent drafts in the message list; a click opens one to finish.
pub(super) fn show(me: &Rc<Mail>) {
    me.listing.borrow_mut().close();
    me.drafts_page.showing.set(true);
    me.search.entry.set_sensitive(false);
    search::show(me, search::Phase::Closed);
    list::clear(me);
    *me.open_message.borrow_mut() = None;
    me.say("", false);
    changed(me);
}

pub(super) fn draw(me: &Rc<Mail>) {
    me.list.view.remove_all();
    let saved = me.drafts_page.saved.borrow();
    if saved.is_empty() {
        me.list_says("mail-unread-symbolic", "No unsent drafts.");
    }
    for draft in saved.iter() {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let sign = kit::tile(32, sidebar::UNSENT.0, sidebar::UNSENT.1);
        sign.set_valign(gtk::Align::Center);
        line.append(&sign);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_valign(gtk::Align::Center);
        words.set_hexpand(true);
        words.append(&cut(&to(draft), "from"));
        words.append(&cut(subject(draft), "subject"));
        line.append(&words);
        let row = gtk::ListBoxRow::builder().child(&line).build();
        row.add_css_class("draft");
        me.list.view.append(&row);
    }
}

/// Opens the draft on line `index` to finish it.
pub(super) fn open(me: &Rc<Mail>, index: usize) {
    let id = (me.drafts_page.saved.borrow().get(index)).map(|draft| draft.id.clone());
    if let Some(id) = id {
        go_on(me, &id);
    }
}

/// Opens the draft `id` as it is on disk now: what the page read can be older than what was last written.
fn go_on(me: &Rc<Mail>, id: &str) {
    match drafts::read(&drafts::dir(), id) {
        Some(draft) => compose::open(me, draft),
        None => changed(me),
    }
}

/// Draws the drafts into the empty reader. Whether it did: otherwise the reader says to select a message.
pub(super) fn sheets(me: &Rc<Mail>) -> bool {
    let saved = me.drafts_page.saved.borrow();
    if saved.is_empty() {
        // Nothing to list beside it.
        states::show_list(me, false);
        let empty = art::open_envelope(200, "No unsent drafts.");
        empty.set_vexpand(true);
        empty.set_hexpand(true);
        me.reader.view.append(&empty);
        return true;
    }
    let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
    content.add_css_class("drafts-page");
    content.append(&label(&format!("{} to finish", saved.len()), "title"));
    content.append(&label(
        "Kept on this computer. Press one to go on writing.",
        "line",
    ));
    let flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(2)
        .column_spacing(28)
        .row_spacing(24)
        .homogeneous(true)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .vexpand(true)
        .margin_top(20)
        .build();
    let today = Local::now().date_naive();
    for (draft, tilt) in saved
        .iter()
        .take(DRAWN)
        .zip(["left", "right"].iter().cycle())
    {
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 16);
        cell.append(&sheet(me, draft, tilt));
        let when = gtk::Label::new(Some(&kept(draft.saved, today)));
        when.add_css_class("kept");
        cell.append(&when);
        let child = gtk::FlowBoxChild::builder()
            .child(&cell)
            .focusable(false)
            .build();
        flow.append(&child);
    }
    content.append(&flow);
    let card = art::on_card(&content);
    card.set_vexpand(true);
    let page = gtk::ScrolledWindow::builder()
        .child(&card)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    me.reader.view.append(&page);
    true
}

/// A draft as the paper it is, as far as it is written.
fn sheet(me: &Rc<Mail>, draft: &Draft, tilt: &str) -> gtk::Button {
    let paper = gtk::Box::new(gtk::Orientation::Vertical, 10);
    paper.set_size_request(SHEET.0, SHEET.1);
    paper.set_overflow(gtk::Overflow::Hidden);
    paper.append(&wrapped(&to(draft), "to", 1));
    paper.append(&wrapped(subject(draft), "subject", 2));

    // The words so far, with the place where the next one goes.
    let so_far = written(&draft.body);
    let words = wrapped(&format!("{so_far}|"), "body", 3);
    if let Ok(green) = gdk::RGBA::parse(&theme::look().palette.paper_green) {
        let part = |part: f32| (part * f32::from(u16::MAX)) as u16;
        let mut caret = pango::AttrColor::new_foreground(
            part(green.red()),
            part(green.green()),
            part(green.blue()),
        );
        caret.set_start_index(u32::try_from(so_far.len()).unwrap_or(u32::MAX));
        let attributes = pango::AttrList::new();
        attributes.insert(caret);
        words.set_attributes(Some(&attributes));
    }
    paper.append(&words);

    if let Some(file) = draft.attachments.first() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let look = files::drawn_page(&file.name, false);
        look.set_valign(gtk::Align::Center);
        row.append(&look);
        let others = match draft.attachments.len() - 1 {
            0 => file.name.clone(),
            more => format!("{} and {more} more", file.name),
        };
        let name = cut(&others, "file");
        name.set_ellipsize(pango::EllipsizeMode::Middle);
        row.append(&name);
        paper.append(&row);
    }

    let button = gtk::Button::builder().child(&paper).build();
    button.add_css_class("sheet");
    button.add_css_class(tilt);
    button.update_property(&[gtk::accessible::Property::Label(&format!(
        "Go on writing “{}”, {}",
        subject(draft),
        to(draft)
    ))]);
    let (weak, id) = (Rc::downgrade(me), draft.id.clone());
    button.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            go_on(&me, &id);
        }
    });
    button
}

fn to(draft: &Draft) -> String {
    match draft.to.trim() {
        "" => "(no one yet)".to_owned(),
        to => format!("To {to}"),
    }
}

fn subject(draft: &Draft) -> &str {
    match draft.subject.trim() {
        "" => "(no subject)",
        subject => subject,
    }
}

/// The start of what was written in `body`: not the message a reply quotes or a forward carries under it.
fn written(body: &str) -> String {
    let mut lines: Vec<&str> = (body.lines())
        .take_while(|line| {
            !line.starts_with('>') && !line.starts_with("---------- Forwarded message")
        })
        .collect();
    // The line that introduces a quote.
    while (lines.last()).is_some_and(|line| line.trim().is_empty() || line.ends_with(" wrote:")) {
        lines.pop();
    }
    let start = lines.iter().position(|line| !line.trim().is_empty());
    let lines = &lines[start.unwrap_or(lines.len())..];
    let text = lines[..lines.len().min(LINES)].join("\n");
    let mut shown: String = text.chars().take(LETTERS).collect();
    if lines.len() > LINES || shown.len() < text.len() {
        shown.push('…');
    }
    shown
}

/// When the draft was last kept: the time today, the day before that.
fn kept(saved: u64, today: NaiveDate) -> String {
    let at = i64::try_from(saved)
        .ok()
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0));
    match at {
        Some(at) => {
            let date = at.with_timezone(&Local).to_rfc2822();
            format!("Kept {}", logic::short_date(&date, today, hours::twelve()))
        }
        None => "Kept".to_owned(),
    }
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .build();
    label.add_css_class(class);
    label
}

/// A label of a sheet: it wraps in the sheet's width rather than widening it, `lines` to a paragraph at most.
fn wrapped(text: &str, class: &str, lines: i32) -> gtk::Label {
    let wrapped = label(text, class);
    wrapped.set_width_chars(1);
    wrapped.set_max_width_chars(1);
    wrapped.set_lines(lines);
    wrapped.set_ellipsize(pango::EllipsizeMode::End);
    wrapped
}

/// A line cut short rather than widening what holds it.
fn cut(text: &str, class: &str) -> gtk::Label {
    let cut = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .width_chars(1)
        .max_width_chars(1)
        .build();
    cut.add_css_class(class);
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_shows_what_was_written_and_not_what_it_quotes() {
        for (body, shown) in [
            ("Hi Luca,\n\nYes please", "Hi Luca,\n\nYes please"),
            ("Yes.\n\nOn 3 May, Luca wrote:\n> Dinner?\n", "Yes."),
            ("\n\nOn 3 May, Luca wrote:\n> Dinner?\n", ""),
            (
                "Look:\n\n---------- Forwarded message ----------\nFrom: a@b.c",
                "Look:",
            ),
            ("1\n2\n3\n4\n5\n6\n7", "1\n2\n3\n4\n5\n6…"),
        ] {
            assert_eq!(written(body), shown, "{body:?}");
        }
        assert_eq!(written(&"é".repeat(300)).chars().count(), LETTERS + 1);
    }
}
