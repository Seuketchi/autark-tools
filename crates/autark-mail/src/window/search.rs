//! Searching the open folder: Enter looks, and emptying the box lists the folder again. While the server looks, the
//! reader shows its letters being gone through; then the ones that match, or that none does, or that nothing was
//! searched at all.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use autark_common::theme::{self, Palette};
use autark_common::{hours, kit, motion};
use chrono::Local;
use gtk::prelude::*;
use gtk::{glib, pango};

use super::{Mail, art, list, reader, states};
use crate::logic;

/// The magnifying glass, on 24 units.
const GLASS: &str = "M10.5 4A6.5 6.5 0 1 1 10.5 17A6.5 6.5 0 1 1 10.5 4ZM15.3 15.3L20 20";
/// A search over sooner than this is not drawn.
const PICTURE_AFTER: Duration = Duration::from_millis(400);
/// How long the rings take to breathe out and in, in seconds.
const BREATH: f64 = 1.6;
/// How long a match takes to come forward, and how long after one the next sets off.
const FORWARD: f64 = 0.28;
const APART: f64 = 0.06;
/// How many matches are drawn; the list has them all.
const DRAWN: usize = 6;
/// The room the letters are gone through in, and its middle.
const ROOM: (i32, i32) = (440, 400);
const MIDDLE: (f64, f64) = (220.0, 200.0);

#[derive(Default)]
pub(super) struct State {
    pub entry: gtk::SearchEntry,
    /// Set while the box is emptied by the window (a new folder), so that does not list the folder a second time.
    clearing: Cell<bool>,
    stage: RefCell<Stage>,
    /// Counts the searches, so that a wait belongs to the latest.
    turn: Cell<u32>,
    /// Whether the search on its way has taken long enough to be drawn.
    late: Cell<bool>,
    /// The page as last built, with what it was built from: drawing the reader again keeps it.
    built: RefCell<Option<(Seen, gtk::Widget)>>,
    /// The senders of the lines last listed without a search: the letters that stand back while one runs.
    others: RefCell<Vec<String>>,
}

/// Where the search stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Stage {
    /// Nothing is searched for.
    #[default]
    Idle,
    Going,
    Found,
    Failed(String),
}

/// What a page shows: the words searched for, where, how far, and which lines.
type Seen = (String, String, Stage, usize, bool, Vec<(usize, u32)>);

/// Where a folder's lines or a search stand.
pub(super) enum Phase<'a> {
    /// Asked for, not answered yet.
    Going,
    /// The lines came.
    Found,
    Failed(&'a str),
    /// No folder is open any more.
    Closed,
}

/// Told of every load of a folder, searched or not (the listing holds the query). Whether a search page was drawn
/// here, in place of what the list would draw.
pub(super) fn show(me: &Rc<Mail>, phase: Phase) -> bool {
    let (searching, waiting) = {
        let listing = me.listing.borrow();
        (!listing.query().is_empty(), listing.waiting())
    };
    let stage = match phase {
        Phase::Closed => Stage::Idle,
        Phase::Found if !searching => {
            remember(me);
            Stage::Idle
        }
        _ if !searching => Stage::Idle,
        Phase::Going => {
            wait(me);
            Stage::Going
        }
        // Some Inboxes have answered and others have yet to: their matches come forward meanwhile.
        Phase::Found if waiting => Stage::Going,
        Phase::Found => Stage::Found,
        Phase::Failed(why) => Stage::Failed(why.to_owned()),
    };
    *me.search.stage.borrow_mut() = stage.clone();
    if stage == Stage::Idle {
        me.search.built.take();
        return false;
    }
    let alone = takes_sheet(me, &stage);
    if alone {
        // No shapes of lines to come are left behind the page.
        list::clear(me);
    }
    if me.open_message.borrow().is_none() {
        me.draw_reader();
    }
    alone
}

/// Draws the search's page into the empty reader, and gives it the list's room when there is nothing to list. Whether
/// a search is what the reader stands for.
pub(super) fn draw(me: &Rc<Mail>) -> bool {
    let stage = me.search.stage.borrow().clone();
    if stage == Stage::Idle
        || me.drafts_page.showing.get()
        || me.listing.borrow().query().is_empty()
    {
        return false;
    }
    if takes_sheet(me, &stage) {
        states::show_list(me, false);
    }
    // Blank at first: a quick answer would only flash the picture.
    if stage == Stage::Going && !me.search.late.get() {
        return true;
    }
    let seen = seen(me, &stage);
    let kept = (me.search.built.borrow().as_ref())
        .filter(|(was, _)| *was == seen)
        .map(|(_, page)| page.clone());
    let page = kept.unwrap_or_else(|| {
        let page = page(me, &stage);
        *me.search.built.borrow_mut() = Some((seen, page.clone()));
        page
    });
    me.reader.view.append(&page);
    true
}

/// Gives a new search its time before it is drawn.
fn wait(me: &Rc<Mail>) {
    me.search.late.set(false);
    let turn = me.search.turn.get().wrapping_add(1);
    me.search.turn.set(turn);
    let weak = Rc::downgrade(me);
    glib::timeout_add_local_once(PICTURE_AFTER, move || {
        let Some(me) = weak.upgrade() else { return };
        if me.search.turn.get() != turn || *me.search.stage.borrow() != Stage::Going {
            return;
        }
        me.search.late.set(true);
        if me.open_message.borrow().is_none() {
            me.draw_reader();
        }
    });
}

fn remember(me: &Mail) {
    let senders: Vec<String> = (me.listing.borrow().rows().iter())
        .take(5)
        .map(|row| row.summary.from.clone())
        .collect();
    *me.search.others.borrow_mut() = senders;
}

/// Whether there is nothing to list beside the page.
fn takes_sheet(me: &Mail, stage: &Stage) -> bool {
    match stage {
        Stage::Failed(_) => true,
        Stage::Found => me.listing.borrow().rows().is_empty(),
        Stage::Idle | Stage::Going => false,
    }
}

fn seen(me: &Mail, stage: &Stage) -> Seen {
    let listing = me.listing.borrow();
    let drawn = (listing.rows().iter())
        .take(DRAWN)
        .map(|row| (row.account, row.summary.uid))
        .collect();
    (
        listing.query().to_owned(),
        me.title.text().to_string(),
        stage.clone(),
        listing.rows().len(),
        listing.more(),
        drawn,
    )
}

fn page(me: &Rc<Mail>, stage: &Stage) -> gtk::Widget {
    let failed: Vec<usize> = (me.listing.borrow().failures().iter())
        .map(|(account, _)| *account)
        .collect();
    let content = match stage {
        Stage::Failed(why) => {
            let open = me.listing.borrow().open().map(|(account, _)| account);
            let account = name_of(me, open.or(failed.first().copied()));
            nothing_searched(
                me,
                &account,
                &said(why, &account),
                "Nothing was searched. This is not the same as no match.",
            )
        }
        Stage::Found if me.listing.borrow().rows().is_empty() => {
            if failed.is_empty() {
                no_match(me)
            } else {
                // An account that was not searched may well hold one.
                let names: Vec<String> = (failed.iter())
                    .map(|account| name_of(me, Some(*account)))
                    .collect();
                let names = names.join(" and ");
                let were = if failed.len() == 1 { "was" } else { "were" };
                nothing_searched(
                    me,
                    &name_of(me, failed.first().copied()),
                    &format!("Couldn’t search {names}."),
                    &format!("{names} {were} not searched. The others had no match."),
                )
            }
        }
        Stage::Found => matches(me),
        Stage::Idle | Stage::Going => looking(me),
    };
    let page = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    page.add_css_class("search-pages");
    page.upcast()
}

fn name_of(me: &Mail, account: Option<usize>) -> String {
    account
        .and_then(|at| me.accounts.borrow().get(at).map(|a| a.name.clone()))
        .unwrap_or_default()
}

/// What `why` says, without the account's name it opens with (the picture has it), as a sentence.
pub(super) fn said(why: &str, account: &str) -> String {
    let plain = logic::plain_error(why);
    let plain = (plain.strip_prefix(account))
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(&plain);
    let mut letters = plain.chars();
    let mut said: String = (letters.next().into_iter())
        .flat_map(char::to_uppercase)
        .chain(letters)
        .collect();
    if !said.ends_with(['.', '…', '!', '?']) {
        said.push('.');
    }
    said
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

fn centred(text: &str, class: &str) -> gtk::Label {
    let line = label(text, class);
    line.set_xalign(0.5);
    line.set_justify(gtk::Justification::Center);
    line.set_max_width_chars(48);
    line
}

/// A line cut short rather than widening what holds it.
fn cut(text: &str, class: &str) -> gtk::Label {
    let label = label(text, class);
    label.set_wrap(false);
    label.set_ellipsize(pango::EllipsizeMode::End);
    label.set_hexpand(true);
    label.set_width_chars(1);
    label.set_max_width_chars(1);
    label
}

fn envelope(width: i32, sender: &str, tilt: f64) -> art::Letter {
    let colour = kit::face_colour(sender, theme::MAIL_FACES);
    let letter = art::envelope(width, Some((&kit::initials(sender), colour)));
    letter.set(art::Pose {
        tilt,
        ..art::Pose::default()
    });
    letter
}

fn second(palette: &Palette) -> &str {
    &palette.text2
}
fn on_accent(palette: &Palette) -> &str {
    &palette.on_accent
}

/// The glass in its disc.
fn glass(class: &str, colour: fn(&Palette) -> &str) -> gtk::Box {
    let disc = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    disc.add_css_class("glass");
    disc.add_css_class(class);
    disc.set_size_request(72, 72);
    disc.set_halign(gtk::Align::Center);
    let sign = kit::sign(GLASS, 24, colour);
    sign.set_hexpand(true);
    disc.append(&sign);
    disc
}

/// The wallpaper's card a page stands on, with `content` on it.
fn card(height: i32, content: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    let card = kit::picture(height);
    card.add_overlay(content);
    card.set_measure_overlay(content, true);
    card
}

/// While the server looks: rings breathing out from the glass, the letters that were listed standing back, and the
/// ones that have matched already come forward.
fn looking(me: &Mail) -> gtk::Widget {
    let room = gtk::Fixed::new();
    room.set_size_request(ROOM.0, ROOM.1);
    room.set_halign(gtk::Align::Center);
    room.set_valign(gtk::Align::Center);
    room.set_vexpand(true);

    let breath = Rc::new(Cell::new(0.0));
    let rings = gtk::DrawingArea::builder()
        .content_width(ROOM.0)
        .content_height(ROOM.1)
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    rings.set_draw_func({
        let breath = breath.clone();
        move |_, cr, _, _| {
            let palette = &theme::look().palette;
            let swell = 1.0 + 0.04 * (breath.get() / BREATH * std::f64::consts::TAU).sin();
            for radius in [190.0, 132.0, 80.0] {
                cr.new_path();
                cr.arc(
                    MIDDLE.0,
                    MIDDLE.1,
                    radius * swell,
                    0.0,
                    std::f64::consts::TAU,
                );
                theme::set_source(cr, &palette.sys_blue, 0.07);
                let _ = cr.fill_preserve();
                theme::set_source(cr, &palette.sys_blue, 0.35);
                cr.set_line_width(1.0);
                let _ = cr.stroke();
            }
        }
    });
    theme::redraw_on_change(&rings);
    kit::animate(&rings, move |seconds| {
        breath.set(seconds);
        true
    });
    room.put(&rings, 0.0, 0.0);

    let others = [
        (20.0, 40.0, -8.0),
        (336.0, 322.0, 6.0),
        (10.0, 300.0, 5.0),
        (340.0, 30.0, -5.0),
        (150.0, 334.0, 3.0),
    ];
    for (sender, (x, y, tilt)) in me.search.others.borrow().iter().zip(others) {
        let letter = envelope(84, sender, tilt);
        letter.widget.set_opacity(0.45);
        room.put(&letter.widget, x, y);
    }

    let spots = [
        (26.0, 104.0, -4.0),
        (286.0, 98.0, 4.0),
        (262.0, 254.0, -3.0),
    ];
    let listing = me.listing.borrow();
    for (number, (row, (x, y, tilt))) in listing.rows().iter().zip(spots).enumerate() {
        let found = gtk::Box::new(gtk::Orientation::Vertical, 8);
        found.set_size_request(128, -1);
        found.append(&envelope(128, &row.summary.from, tilt).widget);
        let name = cut(&row.summary.from, "name");
        name.set_xalign(0.5);
        found.append(&name);
        room.put(&found, x, y);
        // From further out, towards the glass.
        let from = (
            x + (x + 64.0 - MIDDLE.0) * 0.3,
            y + (y + 42.0 - MIDDLE.1) * 0.3,
        );
        come_forward(&found, number, move |room: &gtk::Fixed, found, part| {
            let at = |from: f64, to: f64| from + (to - from) * part;
            room.move_(found, at(from.0, x), at(from.1, y));
        });
    }
    let disc = glass("looking", on_accent);
    room.put(&disc, MIDDLE.0 - 36.0, MIDDLE.1 - 36.0);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.add_css_class("search-page");
    content.append(&label("Searching…", "title"));
    content.append(&room);
    let card = card(0, &content);
    card.set_vexpand(true);
    card.upcast()
}

/// Fades `found`, the match in place `number`, in after those before it, and takes it where `place` says along the
/// way. Once, however often the page is shown again. With motion off it stands where it was put.
fn come_forward<P: IsA<gtk::Widget>>(
    found: &(impl IsA<gtk::Widget> + Clone + 'static),
    number: usize,
    place: impl Fn(&P, &gtk::Widget, f64) + 'static,
) {
    if motion::enabled() {
        found.set_opacity(0.0);
    }
    let arrived = Cell::new(false);
    let weak = found.upcast_ref::<gtk::Widget>().downgrade();
    kit::animate(found, move |seconds| {
        let Some(found) = weak.upgrade() else {
            return false;
        };
        let part = if arrived.get() {
            1.0
        } else {
            motion::ease((seconds - APART * number as f64) / FORWARD)
        };
        found.set_opacity(part);
        if let Some(holder) = found.parent().and_downcast::<P>() {
            place(&holder, &found, part);
        }
        arrived.set(part >= 1.0);
        part < 1.0
    });
}

/// How many matched, and the newest of them as envelopes.
fn matches(me: &Rc<Mail>) -> gtk::Widget {
    let (rows, total, more, query) = {
        let listing = me.listing.borrow();
        let rows: Vec<logic::Row> = listing.rows().iter().take(DRAWN).cloned().collect();
        (
            rows,
            listing.rows().len(),
            listing.more(),
            listing.query().to_owned(),
        )
    };
    let title = match total {
        _ if more => format!("The newest {total} matches"),
        1 => "1 match".to_owned(),
        _ => format!("{total} matches"),
    };
    let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
    content.add_css_class("search-page");
    content.append(&label(&title, "title"));
    let place = format!("for “{query}” in {}", me.title.text());
    content.append(&label(&place, "line"));
    let flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(3)
        .column_spacing(16)
        .row_spacing(24)
        .homogeneous(true)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Center)
        .vexpand(true)
        .build();
    let today = Local::now().date_naive();
    for (number, (row, tilt)) in rows
        .iter()
        .zip([-1.5, 1.0, -1.0].iter().cycle())
        .enumerate()
    {
        let summary = &row.summary;
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 2);
        cell.set_size_request(160, -1);
        let letter = envelope(160, &summary.from, *tilt);
        letter.widget.set_margin_bottom(14);
        cell.append(&letter.widget);
        cell.append(&cut(&summary.from, "name"));
        cell.append(&cut(&summary.subject, "subject"));
        let when = logic::short_date(&summary.date, today, hours::twelve());
        cell.append(&cut(&when, "when"));
        let button = gtk::Button::builder().child(&cell).build();
        button.add_css_class("letter");
        button.update_property(&[gtk::accessible::Property::Label(&format!(
            "Open “{}” from {}",
            summary.subject, summary.from
        ))]);
        let (weak, row) = (Rc::downgrade(me), row.clone());
        button.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                open(&me, &row);
            }
        });
        let child = gtk::FlowBoxChild::builder()
            .child(&button)
            .focusable(false)
            .build();
        flow.append(&child);
        come_forward(&button, number, |_: &gtk::FlowBoxChild, _, _| {});
    }
    content.append(&flow);
    let card = art::on_card(&content);
    card.set_vexpand(true);
    card.upcast()
}

/// Opens a match as a press on its line does.
fn open(me: &Rc<Mail>, row: &logic::Row) {
    let at = (me.listing.borrow()).position(row.account, &row.folder, row.summary.uid);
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

/// A column in the middle of the sheet.
fn column() -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 14);
    column.set_halign(gtk::Align::Center);
    column.set_valign(gtk::Align::Center);
    column.set_vexpand(true);
    column
}

/// A button on such a page, that does `press`.
fn button(words: &str, me: &Rc<Mail>, press: fn(&Rc<Mail>)) -> gtk::Button {
    let button = gtk::Button::with_label(words);
    button.set_halign(gtk::Align::Center);
    let weak = Rc::downgrade(me);
    button.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            press(&me);
        }
    });
    button
}

fn no_match(me: &Rc<Mail>) -> gtk::Widget {
    let column = column();
    column.append(&glass("none", second));
    let query = me.listing.borrow().query().to_owned();
    column.append(&centred(&format!("No messages match “{query}”."), "answer"));
    column.append(&button("Show all messages", me, |me| {
        clear(me);
        run(me);
    }));
    column.upcast()
}

/// The way to `account` broken off, what happened, and Try again.
fn nothing_searched(me: &Rc<Mail>, account: &str, answer: &str, detail: &str) -> gtk::Widget {
    let email = me.accounts().first().map(|account| account.email.clone());
    let who = (email.as_deref())
        .and_then(|email| email.split('@').next())
        .unwrap_or("You");
    let colour = kit::face_colour(email.as_deref().unwrap_or(who), theme::MAIL_FACES);
    let you = art::Place {
        at: (80, 56),
        drawing: kit::face(&kit::initials(who), colour, 64).upcast(),
        size: 64,
        name: String::new(),
        under: String::new(),
    };
    let them = art::Place {
        at: (320, 56),
        drawing: art::node(art::Node::Off, art::ACCOUNT, 64).upcast(),
        size: 64,
        name: account.to_owned(),
        under: String::new(),
    };
    let line = art::line(400, 130, you, vec![(them, art::Way::Broken, None)]);
    line.widget.set_valign(gtk::Align::Center);
    let column = column();
    let card = card(170, &line.widget);
    card.set_halign(gtk::Align::Center);
    column.append(&card);
    column.append(&centred(answer, "answer"));
    column.append(&centred(detail, "detail"));
    let again = button("Try again", me, run);
    again.add_css_class("primary");
    column.append(&again);
    column.upcast()
}

/// Wires the search box.
pub(super) fn connect(me: &Rc<Mail>) {
    let weak = Rc::downgrade(me);
    me.search.entry.connect_activate({
        let weak = weak.clone();
        move |_| {
            if let Some(me) = weak.upgrade() {
                run(&me);
            }
        }
    });
    me.search.entry.connect_search_changed(move |entry| {
        let Some(me) = weak.upgrade() else { return };
        // Typing waits for Enter (a server's search can take a while); emptying the box lists the folder.
        if entry.text().trim().is_empty()
            && !me.search.clearing.get()
            && !me.listing.borrow().shows("")
        {
            run(&me);
        }
    });
}

/// Looks in the open folder for what the search box holds; an empty box lists the folder.
pub(super) fn run(me: &Rc<Mail>) {
    if me.drafts_page.showing.get() {
        return;
    }
    if me.listing.borrow().all_open() {
        let query = me.search.entry.text().trim().to_owned();
        if !me.listing.borrow().shows(&query) {
            me.load_all(query);
        }
        return;
    }
    let (account, folder) = {
        let listing = me.listing.borrow();
        match listing.open() {
            Some((account, folder)) => (account, folder.to_owned()),
            None => return,
        }
    };
    // Asking for what is listed does nothing; a search that failed is not listed, so Enter asks again.
    let query = me.search.entry.text().trim().to_owned();
    if me.listing.borrow().shows(&query) {
        return;
    }
    me.load_folder(account, folder, query);
}

/// Empties the search box without listing the folder again for it.
pub(super) fn clear(me: &Mail) {
    me.search.clearing.set(true);
    me.search.entry.set_text("");
    me.search.clearing.set(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_said_as_a_sentence_without_the_accounts_name() {
        for (why, shown) in [
            (
                "Google: the server closed the connection",
                "The server closed the connection.",
            ),
            ("no answer.", "No answer."),
            ("Fastmail: odd", "Fastmail: odd."),
        ] {
            assert_eq!(said(why, "Google"), shown, "{why:?}");
        }
    }
}
