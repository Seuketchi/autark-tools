//! What the reader shows when All inboxes has nothing open: how much is unread and where, the newest unread letters
//! as envelopes, and a card for each account and for the unsent drafts. Pressing a letter opens it: the envelope
//! comes to the middle and its sheet rises out, and the reading page takes over from there.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use autark_common::motion::{self, Spring};
use autark_common::theme::{self, Palette};
use autark_common::{hours, kit};
use autark_pim::imap::Summary;
use chrono::Local;
use gtk::prelude::*;
use gtk::{glib, graphene, pango};

use super::{Mail, art, list, reader, sidebar};
use crate::{backend, logic};

/// How many envelopes there are: the newest, large, and up to four more.
const LETTERS: usize = 5;
const LEAD: i32 = 300;
/// From this width of the card the newest letter's words stand beside it, below it otherwise.
const BESIDE: i32 = 540;
const SMALL: i32 = 142;
/// How the small letters lie, one after another, in degrees; and the large one.
const TILTS: [f64; 4] = [1.5, -1.0, 2.0, -1.5];
const LEAD_TILT: f64 = -2.0;

const CHEVRON: &str = "M9 6L15 12L9 18";

/// How long a pressed letter takes to reach the middle and open, and then for its sheet to rise.
const FOLD: f64 = 0.12;
const RISE: f64 = 0.14;
/// A new letter's way in: a spring of stiffness 220 and damping 24, and the time it is given.
const LANDING: Spring = Spring {
    response: 0.424,
    damping: 0.81,
};
const ARRIVAL: f64 = 0.52;
/// Between one small letter setting off and the next.
const STAGGER: f64 = 0.04;

/// A message of an Inbox: its account's id, its folder and its number there.
type Key = (String, String, u32);

#[derive(Default)]
pub(super) struct State {
    /// What Home last put in the reader.
    shown: RefCell<Option<Page>>,
    /// The letters it showed when every Inbox had answered, to tell one that has just arrived.
    known: RefCell<Option<Vec<Key>>>,
    /// Set while a pressed letter opens, so nothing draws over it and a second press does nothing.
    opening: Cell<bool>,
}

struct Page {
    /// All of it: in the reader for as long as Home is what is shown.
    root: gtk::Widget,
    letters: Vec<Key>,
    /// Whether every Inbox had answered when it was drawn.
    complete: bool,
    /// "5 unread" and where they are.
    count: gtk::Label,
    by: gtk::Label,
    /// "No unread mail".
    none: gtk::Box,
    /// The line under each account's name.
    cards: Vec<(usize, gtk::Label)>,
    row: gtk::FlowBox,
    drafts: gtk::FlowBoxChild,
    drafts_line: gtk::Label,
}

/// Draws Home into the empty reader. Whether it did: otherwise the reader says to select a message.
pub(super) fn draw(me: &Rc<Mail>) -> bool {
    me.home.shown.take();
    let complete = {
        let listing = me.listing.borrow();
        // A search has its own page, and Inboxes none of which was reached have the list's.
        if !listing.all_open()
            || !listing.query().is_empty()
            || (listing.failed() && !listing.waiting())
        {
            return false;
        }
        !listing.waiting()
    };
    if reader::opening(me) {
        return false;
    }
    let rows = letters(me);
    let keys: Vec<Key> = rows.iter().filter_map(|row| key(me, row)).collect();

    let count = label("", "count");
    let by = label("", "by");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("home-page");
    content.append(&count);
    content.append(&by);
    let none = no_unread();
    content.append(&none);
    let card = kit::picture(0);
    card.set_vexpand(true);
    card.add_overlay(&content);
    card.set_measure_overlay(&content, true);

    let mut lead = None;
    let mut small = Vec::new();
    if let Some((first, rest)) = rows.split_first() {
        let (row, parts) = large(me, first, &card, &content);
        row.set_margin_top(30);
        content.append(&row);
        lead = Some(parts);
        if !rest.is_empty() {
            let row = flow(4, 12);
            row.set_margin_top(48);
            row.set_halign(gtk::Align::Start);
            for (other, tilt) in rest.iter().zip(TILTS) {
                let (button, letter) = small_cell(other, tilt);
                press_opens(me, &button, &letter, &card, &content, other, tilt);
                put(&row, &button);
                small.push((button, other.clone(), tilt));
            }
            content.append(&row);
        }
    }

    let numbered = me.numbered();
    let cards = flow(numbered.len().max(1) as u32, 16);
    let mut lines = Vec::new();
    for (index, account) in &numbered {
        let (button, line) = account_card(&account.name, colour_of(lines.len()), art::ACCOUNT);
        let (weak, index) = (Rc::downgrade(me), *index);
        button.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                sidebar::open_inbox(&me, index);
            }
        });
        put(&cards, &button);
        lines.push((index, line));
    }
    let (button, drafts_line) = account_card("Unsent drafts", purple, sidebar::UNSENT.1);
    let weak = Rc::downgrade(me);
    button.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            sidebar::open_drafts(&me);
        }
    });
    let drafts = put(&cards, &button);

    let column = gtk::Box::new(gtk::Orientation::Vertical, 16);
    // While an Inbox is still to answer and nothing is here to show, the page is left blank.
    if complete || !rows.is_empty() {
        column.append(&card);
        column.append(&cards);
    }
    let root = gtk::ScrolledWindow::builder()
        .child(&column)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    root.add_css_class("home");
    me.reader.view.append(&root);
    *me.home.shown.borrow_mut() = Some(Page {
        root: root.upcast(),
        letters: keys.clone(),
        complete,
        count,
        by,
        none,
        cards: lines,
        row: cards,
        drafts,
        drafts_line,
    });
    counted(me);

    if complete {
        let before = me.home.known.replace(Some(keys.clone()));
        // Only when the window is in view.
        let seen = me.window.is_mapped() && !me.window.is_suspended();
        if seen
            && before.is_some_and(|before| arrived(&before, &keys))
            && let Some(lead) = lead
        {
            arrive(lead, small, &card);
        }
    }
    true
}

/// Whether the first of `now` is a letter that has just come in above the ones shown `before`.
fn arrived(before: &[Key], now: &[Key]) -> bool {
    let Some(first) = now.first() else {
        return false;
    };
    !before.contains(first)
        && before
            .first()
            .is_none_or(|was| now.iter().skip(1).any(|key| key == was))
}

/// The open folder's lines have come, or changed.
pub(super) fn listed(me: &Rc<Mail>) {
    if me.open_message.borrow().is_some()
        || me.drafts_page.showing.get()
        || me.home.opening.get()
        || reader::opening(me)
        || !me.listing.borrow().all_open()
    {
        return;
    }
    let keys: Vec<Key> = (letters(me).iter())
        .filter_map(|row| key(me, row))
        .collect();
    let same = me.home.shown.borrow().as_ref().is_some_and(|page| {
        page.root.parent().is_some()
            && page.letters == keys
            && (page.complete || me.listing.borrow().waiting())
    });
    // Drawn again only for other letters: what is on the page stays put.
    if same {
        counted(me);
    } else {
        me.draw_reader();
    }
}

/// Says how much is unread and how many drafts wait, on the page as it is.
pub(super) fn counted(me: &Mail) {
    let shown = me.home.shown.borrow();
    let Some(page) = shown.as_ref().filter(|page| page.root.parent().is_some()) else {
        return;
    };
    let listing = me.listing.borrow();
    let mut total = 0;
    let mut by = Vec::new();
    for (index, account) in me.numbered() {
        // Never fewer than the unread lines listed, which can be ahead of the last count.
        let listed = (listing.rows().iter())
            .filter(|row| row.account == index && !row.summary.is_seen())
            .count();
        let unread = sidebar::unread(me, index).unwrap_or(0).max(listed);
        let missed = listing.failures().iter().any(|(at, _)| *at == index);
        total += unread;
        if unread > 0 {
            by.push(format!("{unread} in {}", account.name));
        }
        if let Some((_, line)) = page.cards.iter().find(|(at, _)| *at == index) {
            line.set_text(&match unread {
                _ if missed => "Not reached".to_owned(),
                0 => "Nothing unread".to_owned(),
                some => format!("{some} unread"),
            });
        }
    }
    page.count.set_text(&format!("{total} unread"));
    page.count.set_visible(total > 0);
    page.by.set_text(&by.join(", "));
    page.by.set_visible(total > 0);
    page.none
        .set_visible(total == 0 && page.letters.is_empty() && page.complete);
    let drafts = sidebar::drafts(me);
    page.drafts_line.set_text(&format!("{drafts} to finish"));
    page.drafts.set_visible(drafts > 0);
    // The cards share the width among as many as there are.
    let count = page.cards.len() + usize::from(drafts > 0);
    page.row.set_max_children_per_line(count.max(1) as u32);
}

/// The newest unread lines, as many as there are envelopes for.
fn letters(me: &Mail) -> Vec<logic::Row> {
    (me.listing.borrow().rows().iter())
        .filter(|row| !row.summary.is_seen())
        .take(LETTERS)
        .cloned()
        .collect()
}

fn key(me: &Mail, row: &logic::Row) -> Option<Key> {
    let id = me.accounts.borrow().get(row.account)?.id.clone();
    Some((id, row.folder.clone(), row.summary.uid))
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

/// A line cut short rather than widening what holds it.
fn cut(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .width_chars(1)
        .max_width_chars(1)
        .build();
    label.add_css_class(class);
    label
}

/// Things side by side, going onto the next line when the page is too narrow.
fn flow(across: u32, spacing: u32) -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(across)
        .column_spacing(spacing)
        .row_spacing(spacing)
        .homogeneous(true)
        .build()
}

/// Puts `widget` in `flow`; its place there is no stop of its own for the keyboard.
fn put(flow: &gtk::FlowBox, widget: &impl IsA<gtk::Widget>) -> gtk::FlowBoxChild {
    let child = gtk::FlowBoxChild::builder()
        .child(widget)
        .focusable(false)
        .build();
    flow.append(&child);
    child
}

fn said(summary: &Summary) -> (&str, &str) {
    let from = if summary.from.is_empty() {
        "(no sender)"
    } else {
        &summary.from
    };
    let subject = if summary.subject.is_empty() {
        "(no subject)"
    } else {
        &summary.subject
    };
    (from, subject)
}

fn when(summary: &Summary) -> String {
    logic::short_date(&summary.date, Local::now().date_naive(), hours::twelve())
}

/// A closed envelope under the sender's face, as the list draws it.
fn envelope(width: i32, summary: &Summary, tilt: f64) -> art::Letter {
    let colour = kit::face_colour(&summary.from, theme::MAIL_FACES);
    let letter = art::envelope(width, Some((&kit::initials(&summary.from), colour)));
    letter.set(art::Pose {
        tilt,
        ..art::Pose::default()
    });
    letter
}

/// A button that is a letter, named for a screen reader by what it opens.
fn letter_button(summary: &Summary, child: &impl IsA<gtk::Widget>) -> gtk::Button {
    let (from, subject) = said(summary);
    let button = gtk::Button::builder().child(child).build();
    button.add_css_class("letter");
    button.update_property(&[gtk::accessible::Property::Label(&format!(
        "Open “{subject}” from {from}"
    ))]);
    button
}

/// The large letter's parts, which move when it has just arrived.
struct Lead {
    row: gtk::Box,
    button: gtk::Button,
    words: gtk::Button,
    summary: Summary,
}

/// The newest unread: a large envelope with who, when, what about and its first words beside it.
fn large(
    me: &Rc<Mail>,
    row: &logic::Row,
    card: &gtk::Overlay,
    content: &gtk::Box,
) -> (gtk::Box, Lead) {
    let summary = &row.summary;
    let (from, subject) = said(summary);
    let letter = envelope(LEAD, summary, LEAD_TILT);
    let button = letter_button(summary, &letter.widget);
    button.set_valign(gtk::Align::Start);
    press_opens(me, &button, &letter, card, content, row, LEAD_TILT);

    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    head.append(&cut(from, "from"));
    head.append(&label(&when(summary), "when"));
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.append(&head);
    let title = label(subject, "headline");
    title.set_lines(3);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title.set_max_width_chars(24);
    column.append(&title);
    let first = label("", "first");
    first.set_lines(4);
    first.set_ellipsize(pango::EllipsizeMode::End);
    first.set_max_width_chars(34);
    first.set_visible(false);
    column.append(&first);
    first_words(me, row, &first);
    let words = gtk::Button::builder()
        .child(&column)
        .valign(gtk::Align::Start)
        .hexpand(true)
        // The envelope is the keyboard's way to the same message.
        .focusable(false)
        .build();
    words.add_css_class("letter");
    let envelope = button.downgrade();
    words.connect_clicked(move |_| {
        if let Some(envelope) = envelope.upgrade() {
            envelope.emit_clicked();
        }
    });

    // One over the other until the card is known to be wide enough, so a narrow window is not pushed wider.
    let side = gtk::Box::new(gtk::Orientation::Vertical, 24);
    button.set_halign(gtk::Align::Start);
    side.append(&button);
    side.append(&words);
    beside_when_wide(card, &side);
    let lead = Lead {
        row: side.clone(),
        button,
        words,
        summary: summary.clone(),
    };
    (side, lead)
}

fn beside_when_wide(card: &gtk::Overlay, row: &gtk::Box) {
    // Lies over the whole card, so its width is the card's.
    let probe = gtk::DrawingArea::builder()
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    card.add_overlay(&probe);
    let row = row.downgrade();
    probe.connect_resize(move |_, width, _| {
        let row = row.clone();
        // Not while the page is being laid out.
        glib::idle_add_local_once(move || {
            if let Some(row) = row.upgrade() {
                row.set_orientation(if width >= BESIDE {
                    gtk::Orientation::Horizontal
                } else {
                    gtk::Orientation::Vertical
                });
            }
        });
    });
}

/// Fills in the first words of the newest letter. Without them it shows its sender and subject.
fn first_words(me: &Mail, row: &logic::Row, into: &gtk::Label) {
    let Some(chosen) = me.accounts.borrow().get(row.account).cloned() else {
        return;
    };
    let (folder, summary) = (row.folder.clone(), row.summary.clone());
    let into = into.downgrade();
    glib::spawn_future_local(async move {
        // Looked at without being marked read.
        let words =
            blocking::unblock(move || backend::first_words(&chosen, &folder, &summary)).await;
        if let (Some(into), Ok(words)) = (into.upgrade(), words)
            && !words.is_empty()
        {
            into.set_text(&words);
            into.set_visible(true);
        }
    });
}

/// One of the other letters: a small envelope with who, what about and when under it.
fn small_cell(row: &logic::Row, tilt: f64) -> (gtk::Button, art::Letter) {
    let summary = &row.summary;
    let (from, subject) = said(summary);
    let letter = envelope(SMALL, summary, tilt);
    let cell = gtk::Box::new(gtk::Orientation::Vertical, 0);
    cell.set_size_request(SMALL, -1);
    cell.append(&letter.widget);
    let name = cut(from, "small-from");
    name.set_margin_top(12);
    cell.append(&name);
    cell.append(&cut(subject, "small-subject"));
    cell.append(&cut(&when(summary), "small-when"));
    (letter_button(summary, &cell), letter)
}

fn no_unread() -> gtk::Box {
    let letter = art::envelope(200, None);
    letter.set(art::Pose::open());
    letter.widget.set_margin_top(art::flap_height(200));
    letter.widget.set_margin_bottom(32);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    page.set_vexpand(true);
    page.set_valign(gtk::Align::Center);
    page.append(&letter.widget);
    for (text, class) in [
        ("No unread mail", "count"),
        ("New mail is looked for every minute.", "by"),
    ] {
        let line = label(text, class);
        line.set_xalign(0.5);
        line.set_justify(gtk::Justification::Center);
        page.append(&line);
    }
    page.set_visible(false);
    page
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
fn purple(palette: &Palette) -> &str {
    &palette.sys_purple
}
fn gray(palette: &Palette) -> &str {
    &palette.sys_gray
}

/// The colour of the card of the account in place `at`.
fn colour_of(at: usize) -> fn(&Palette) -> &str {
    let colours: [fn(&Palette) -> &str; 4] = [red, blue, teal, indigo];
    colours[at % colours.len()]
}

/// A card: its sign, a name over a line, and a chevron. The button and the line.
pub(super) fn account_card(
    name: &str,
    colour: fn(&Palette) -> &str,
    sign: &'static str,
) -> (gtk::Button, gtk::Label) {
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_hexpand(true);
    words.set_valign(gtk::Align::Center);
    // Room for a name; with less than this for each, the cards go onto more lines.
    words.set_size_request(100, -1);
    words.append(&cut(name, "card-name"));
    let line = cut("", "card-line");
    words.append(&line);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    content.append(&kit::tile(32, colour, sign));
    content.append(&words);
    content.append(&kit::sign(CHEVRON, 14, gray));
    let button = gtk::Button::builder().child(&content).build();
    button.add_css_class("card");
    (button, line)
}

/// Makes the letter's button open its message.
fn press_opens(
    me: &Rc<Mail>,
    button: &gtk::Button,
    letter: &art::Letter,
    card: &gtk::Overlay,
    content: &gtk::Box,
    row: &logic::Row,
    tilt: f64,
) {
    let Some(key) = key(me, row) else { return };
    let summary = row.summary.clone();
    let weak = Rc::downgrade(me);
    // Weak: the button is inside both.
    let (card, content) = (card.downgrade(), content.downgrade());
    let drawn = letter.widget.downgrade();
    button.connect_clicked(move |_| {
        let Some(me) = weak.upgrade() else { return };
        if me.home.opening.get() {
            return;
        }
        let (Some(card), Some(content), Some(drawn)) =
            (card.upgrade(), content.upgrade(), drawn.upgrade())
        else {
            return;
        };
        match drawn.compute_bounds(&card) {
            Some(from) if motion::enabled() && drawn.is_mapped() => {
                unfold(&me, key.clone(), &summary, tilt, from, &card, &content);
                drawn.set_opacity(0.0);
            }
            _ => open(&me, &key),
        }
    });
}

/// Opens the message `key` as a press on its line does.
fn open(me: &Rc<Mail>, key: &Key) {
    let account = me.accounts.borrow().iter().position(|a| a.id == key.0);
    let at = account.and_then(|account| me.listing.borrow().position(account, &key.1, key.2));
    let Some((at, line)) = at.and_then(|at| Some((at, list::row_of(me, at)?))) else {
        return;
    };
    // The pressed envelope goes with its page. Left to itself the focus would land on the letter's first words
    // and pick them all.
    line.grab_focus();
    if !line.is_selected() {
        me.list.view.select_row(Some(&line));
        return;
    }
    let picked = me.listing.borrow_mut().pick(at);
    if let Some((row, ticket)) = picked {
        reader::open(me, row, ticket);
    }
}

/// The first steps of a letter opening: it comes to the middle while the rest fades, its flap folds up and the
/// sheet rises out. Then the message is opened.
fn unfold(
    me: &Rc<Mail>,
    key: Key,
    summary: &Summary,
    tilt: f64,
    from: graphene::Rect,
    card: &gtk::Overlay,
    content: &gtk::Box,
) {
    me.home.opening.set(true);
    let width = from.width().round() as i32;
    let height = art::envelope_height(width);
    let letter = envelope(width, summary, tilt);
    let (name, subject) = said(summary);
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 6);
    sheet.add_css_class("unfolding");
    sheet.set_overflow(gtk::Overflow::Hidden);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let colour = kit::face_colour(&summary.from, theme::MAIL_FACES);
    head.append(&kit::face(&kit::initials(&summary.from), colour, 24));
    head.append(&cut(name, "small-from"));
    sheet.append(&head);
    sheet.append(&cut(subject, "card-name"));
    letter.put_sheet(&sheet);
    let stage = gtk::Fixed::builder().can_target(false).build();
    let (x, y) = (f64::from(from.x()), f64::from(from.y()));
    stage.put(&letter.widget, x, y);
    card.add_overlay(&stage);
    let to = (
        f64::from(card.width() - width) / 2.0,
        f64::from(card.height() - height) / 2.0 + f64::from(height) * 0.25,
    );
    let rise = f64::from(height) * 0.55;
    let (weak, rest) = (stage.downgrade(), content.clone());
    kit::animate(&stage, move |seconds| {
        let Some(stage) = weak.upgrade() else {
            return false;
        };
        let way = motion::ease(seconds / FOLD);
        let at = |from: f64, to: f64| from + (to - from) * way;
        stage.move_(&letter.widget, at(x, to.0), at(y, to.1));
        letter.set(art::Pose {
            tilt: tilt * (1.0 - way),
            high: false,
            flap: way,
            up: rise * motion::ease((seconds - FOLD) / RISE),
        });
        rest.set_opacity(1.0 - way);
        seconds < FOLD + RISE
    });
    // By the clock, not by the last frame: a window out of sight draws none, and the press must still open.
    let (weak, card) = (Rc::downgrade(me), card.downgrade());
    glib::timeout_add_local_once(Duration::from_secs_f64(FOLD + RISE), move || {
        let Some(me) = weak.upgrade() else { return };
        me.home.opening.set(false);
        let on_show = || {
            card.upgrade()
                .is_some_and(|card| card.is_ancestor(&me.reader.view))
        };
        // Unless something else took the page meanwhile.
        if on_show() {
            open(&me, &key);
            // Its line has gone: the page is drawn again, rather than left with the letter half open.
            if on_show() {
                me.draw_reader();
            }
        }
    });
}

/// A new letter comes in from the upper right and lands on top; the others move one place along. With motion off it
/// fades in where it is.
fn arrive(lead: Lead, small: Vec<(gtk::Button, logic::Row, f64)>, card: &gtk::Overlay) {
    if !motion::enabled() {
        fade_in(&lead.row);
        return;
    }
    let stage = gtk::Fixed::builder()
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    card.add_overlay(&stage);
    let letter = envelope(LEAD, &lead.summary, 9.0);
    letter.widget.set_visible(false);
    stage.put(&letter.widget, 0.0, 0.0);
    let others: Vec<(gtk::Button, gtk::Button)> = small
        .into_iter()
        .map(|(real, row, tilt)| {
            let (copy, _) = small_cell(&row, tilt);
            copy.set_focusable(false);
            copy.set_visible(false);
            stage.put(&copy, 0.0, 0.0);
            (real, copy)
        })
        .collect();
    // The real ones keep their places, unseen, until the moving ones have reached them.
    let hidden: Vec<gtk::Button> = [&lead.button, &lead.words]
        .into_iter()
        .chain(others.iter().map(|(real, _)| real))
        .cloned()
        .collect();
    for widget in &hidden {
        widget.set_opacity(0.0);
    }
    let (weak_stage, weak_card) = (stage.downgrade(), card.downgrade());
    let (button, words) = (lead.button.clone(), lead.words.clone());
    kit::animate(&stage, move |seconds| {
        let (Some(stage), Some(card)) = (weak_stage.upgrade(), weak_card.upgrade()) else {
            return false;
        };
        // Nothing has a place until the page has been laid out.
        let place = |widget: &gtk::Button| {
            let bounds = widget.compute_bounds(&card)?;
            (bounds.width() > 0.0).then(|| (f64::from(bounds.x()), f64::from(bounds.y())))
        };
        let Some(top) = place(&button) else {
            return seconds < ARRIVAL;
        };
        let way = 1.0 - LANDING.advance(1.0, 0.0, seconds).0;
        let high = (f64::from(card.width() - LEAD / 2), top.1 - 92.0);
        letter.widget.set_visible(true);
        stage.move_(
            &letter.widget,
            high.0 + (top.0 - high.0) * way,
            high.1 + (top.1 - high.1) * way,
        );
        letter.set(art::Pose {
            tilt: 9.0 + (LEAD_TILT - 9.0) * way,
            high: seconds < 0.42,
            ..art::Pose::default()
        });
        let mut before = top;
        for (number, (real, copy)) in others.iter().enumerate() {
            let Some(own) = place(real) else { continue };
            let wait = STAGGER * number as f64;
            let part = motion::ease((seconds - wait) / (ARRIVAL - STAGGER * 4.0));
            // The first came from the large letter's place, each other from the one before it.
            stage.move_(
                copy,
                before.0 + (own.0 - before.0) * part,
                before.1 + (own.1 - before.1) * part,
            );
            copy.set_visible(true);
            before = own;
        }
        words.set_opacity(motion::ease((seconds - 0.42) / (ARRIVAL - 0.42)));
        seconds < ARRIVAL
    });
    // By the clock too: the page must end up whole whether or not a frame was drawn.
    let (card, stage) = (card.downgrade(), stage.downgrade());
    glib::timeout_add_local_once(Duration::from_secs_f64(ARRIVAL + 0.03), move || {
        for widget in &hidden {
            widget.set_opacity(1.0);
        }
        if let (Some(card), Some(stage)) = (card.upgrade(), stage.upgrade()) {
            card.remove_overlay(&stage);
        }
    });
}

fn fade_in(widget: &impl IsA<gtk::Widget>) {
    let began = Cell::new(None);
    widget.add_tick_callback(move |widget, clock| {
        let now = clock.frame_time();
        let first = began.get().unwrap_or(now);
        began.set(Some(first));
        let part = (now - first) as f64 / 150_000.0;
        widget.set_opacity(part.min(1.0));
        if part < 1.0 {
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_letter_above_the_ones_shown_has_arrived() {
        let keys = |uids: &[u32]| -> Vec<Key> {
            (uids.iter())
                .map(|uid| ("a".to_owned(), "INBOX".to_owned(), *uid))
                .collect()
        };
        let before = keys(&[5, 4, 3]);
        assert!(arrived(&before, &keys(&[6, 5, 4])));
        assert!(arrived(&before, &keys(&[7, 6, 5])), "two at once");
        assert!(arrived(&keys(&[]), &keys(&[1])), "after none unread");
        assert!(!arrived(&before, &before), "drawn again");
        assert!(!arrived(&before, &keys(&[4, 3, 2])), "the newest was read");
        assert!(!arrived(&before, &keys(&[9, 8])), "another list altogether");
        assert!(!arrived(&before, &keys(&[])));
    }
}
