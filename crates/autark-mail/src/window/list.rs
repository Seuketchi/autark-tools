//! The message list: the open folder's lines under the day they were sent, "Load older messages", and what stands
//! there while they are on their way, when there are none and when they could not be listed.
//!
//! A row's place in the list widget and its line's place in the listing go through `index_of` and `row_of`. The day
//! headings are the rows' headers and no rows of their own, so arrows and row numbers pass them by.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use autark_common::{kit, theme};
use autark_pim::imap::Summary;
use chrono::{DateTime, Local, NaiveDate, TimeZone};
use gtk::prelude::*;
use gtk::{glib, pango};

use super::{Mail, PAGE, art, drafts_page, reader, search, states};
use crate::{backend, logic};

#[derive(Default)]
pub(super) struct State {
    pub view: gtk::ListBox,
    /// The message each line of the listing was drawn for, in order: its account, folder and number.
    drawn: RefCell<Vec<(usize, String, u32)>>,
    /// The list's last line while older messages can be loaded.
    more_row: RefCell<Option<gtk::ListBoxRow>>,
    /// The listing (its ticket) whose older messages are on their way, so a second click does not ask twice.
    loading_older: Cell<Option<u32>>,
    /// The page of a folder with nothing to list: empty, or not listed. It has the whole sheet.
    alone: RefCell<Option<gtk::Widget>>,
}

/// When a message was sent, as the headings tell it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Day {
    Today,
    Yesterday,
    Earlier,
}

impl Day {
    const ALL: [Day; 3] = [Day::Today, Day::Yesterday, Day::Earlier];

    /// Of a message dated `header`, when it is `today` in `zone`; `None` for a date that can't be read.
    fn of<Z: TimeZone>(header: &str, today: NaiveDate, zone: &Z) -> Option<Day> {
        let sent = DateTime::parse_from_rfc2822(header.trim())
            .or_else(|_| {
                DateTime::parse_from_rfc2822(&header.replace(" (UTC)", "").replace(" (GMT)", ""))
            })
            .ok()?
            .with_timezone(zone)
            .date_naive();
        // A sender's clock that runs ahead dates a message after today.
        Some(if sent >= today {
            Day::Today
        } else if Some(sent) == today.pred_opt() {
            Day::Yesterday
        } else {
            Day::Earlier
        })
    }

    fn title(self) -> &'static str {
        match self {
            Day::Today => "Today",
            Day::Yesterday => "Yesterday",
            Day::Earlier => "Earlier",
        }
    }

    /// The class of a row of that day.
    fn class(self) -> &'static str {
        match self {
            Day::Today => "today",
            Day::Yesterday => "yesterday",
            Day::Earlier => "earlier",
        }
    }

    /// The day `row` is of, if it is a message's and has one.
    fn under(row: &gtk::ListBoxRow) -> Option<Day> {
        Day::ALL
            .into_iter()
            .find(|day| row.has_css_class(day.class()))
    }
}

/// Puts the day over the first row of each.
fn head(row: &gtk::ListBoxRow, before: Option<&gtk::ListBoxRow>) {
    let day = Day::under(row).filter(|day| before.and_then(Day::under) != Some(*day));
    let heading = day.map(|day| {
        let heading = gtk::Label::builder().label(day.title()).xalign(0.0).build();
        heading.add_css_class("day");
        heading
    });
    row.set_header(heading.as_ref());
}

/// Makes a selected line open its message (or draft), and "Load older messages" load them.
pub(super) fn connect(me: &Rc<Mail>) {
    let weak = Rc::downgrade(me);
    me.list.view.set_header_func(head);
    me.list.view.connect_row_selected({
        let weak = weak.clone();
        move |_, row| {
            let (Some(me), Some(row)) = (weak.upgrade(), row) else {
                return;
            };
            if me.quiet.get() {
                return;
            }
            if me.drafts_page.showing.get() {
                drafts_page::open(&me, row.index() as usize);
                return;
            }
            let Some(index) = index_of(&me, row) else {
                return;
            };
            let picked = me.listing.borrow_mut().pick(index);
            if let Some((row, ticket)) = picked {
                reader::open(&me, row, ticket);
            }
        }
    });
    me.list.view.connect_row_activated(move |_, row| {
        let Some(me) = weak.upgrade() else { return };
        if me.list.more_row.borrow().as_ref() == Some(row) {
            load_older(&me);
        }
    });
}

/// The line of the listing that `row` shows: that of the message it was drawn for, wherever the listing has it now.
pub(super) fn index_of(me: &Mail, row: &gtk::ListBoxRow) -> Option<usize> {
    let drawn = me.list.drawn.borrow();
    let (account, folder, uid) = drawn.get(usize::try_from(row.index()).ok()?)?;
    me.listing.borrow().position(*account, folder, *uid)
}

/// The row that shows line `index` of the listing.
pub(super) fn row_of(me: &Mail, index: usize) -> Option<gtk::ListBoxRow> {
    me.list.view.row_at_index(i32::try_from(index).ok()?)
}

/// Takes every row away.
pub(super) fn clear(me: &Mail) {
    me.list.view.remove_all();
    me.list.drawn.borrow_mut().clear();
    *me.list.more_row.borrow_mut() = None;
    me.list.alone.take();
}

/// Draws the page of a folder with nothing to list on the whole sheet. Whether there is one.
pub(super) fn draw_alone(me: &Rc<Mail>) -> bool {
    let Some(page) = me.list.alone.borrow().clone() else {
        return false;
    };
    states::show_list(me, false);
    me.reader.view.append(&page);
    true
}

/// Hands `page` the whole sheet, unless a message is open there.
fn alone(me: &Rc<Mail>, page: &impl IsA<gtk::Widget>) {
    page.set_valign(gtk::Align::Center);
    page.set_vexpand(true);
    *me.list.alone.borrow_mut() = Some(page.clone().upcast());
    if me.open_message.borrow().is_none() {
        me.draw_reader();
    }
}

/// A folder's or a search's lines are on their way: the shapes of rows stand where they will.
pub(super) fn loading(me: &Rc<Mail>) {
    // With no account there is nobody to wait for.
    if !me.accounts().is_empty() {
        me.list.view.append(&still(&shapes(8, 1.0, 0.11)));
    }
}

/// A row that says how the list stands: it is not selected, pressed or lit under the pointer.
fn still(child: &impl IsA<gtk::Widget>) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::builder()
        .child(child)
        .selectable(false)
        .activatable(false)
        .build();
    row.add_css_class("heading");
    row.add_css_class("state");
    row
}

/// The shapes of `count` messages on their way, the first `solid` and each `fade` fainter than the one above.
fn shapes(count: u8, solid: f64, fade: f64) -> gtk::Box {
    let list = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .accessible_role(gtk::AccessibleRole::Img)
        .build();
    list.update_property(&[gtk::accessible::Property::Label("Messages on their way")]);
    let shape = |width: i32, height: i32| {
        let shape = gtk::Box::builder()
            .width_request(width)
            .height_request(height)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .build();
        shape.add_css_class("shape");
        shape
    };
    for at in 0..count {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        line.set_height_request(58);
        line.set_margin_start(18);
        line.set_opacity(solid - f64::from(at) * fade);
        let face = shape(36, 36);
        face.add_css_class("round");
        line.append(&face);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 8);
        words.set_valign(gtk::Align::Center);
        let turn = usize::from(at % 3);
        words.append(&shape([120, 156, 96][turn], 10));
        words.append(&shape([208, 176, 228][turn], 8));
        line.append(&words);
        list.append(&line);
    }
    list
}

/// `folder` could not be listed, or searched: says why in the list's place, so it does not read as an empty folder,
/// and lets it be asked again (Enter in the box, or the button here).
pub(super) fn failed(me: &Rc<Mail>, account: usize, folder: String, query: String, why: &str) {
    clear(me);
    let Some((name, email)) = (me.accounts.borrow().get(account))
        .map(|account| (account.name.clone(), account.email.clone()))
    else {
        return;
    };
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.add_css_class("folder-failed");
    // The line stands on the wallpaper's card, as on a search's page that could not be asked.
    let line = cut(&name, &email).widget;
    line.set_valign(gtk::Align::Center);
    let card = kit::picture(170);
    card.set_halign(gtk::Align::Center);
    card.add_overlay(&line);
    card.set_measure_overlay(&line, true);
    page.append(&card);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
    words.set_margin_start(24);
    words.set_margin_end(24);
    words.append(&centred(&search::said(why, &name), "why"));
    // The toolbar's title is the open folder's name as the sidebar says it.
    let asked = if query.is_empty() {
        "listed"
    } else {
        "searched"
    };
    let hint = format!("{} couldn’t be {asked}.", me.title.label());
    words.append(&centred(&hint, "hint"));
    page.append(&words);
    let again = gtk::Button::with_label("Try again");
    again.set_halign(gtk::Align::Center);
    again.add_css_class("primary");
    let weak = Rc::downgrade(me);
    again.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            me.load_folder(account, folder.clone(), query.clone());
        }
    });
    page.append(&again);
    page.set_tooltip_text(Some(why));
    alone(me, &page);
}

fn centred(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .justify(gtk::Justification::Center)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(36)
        .build();
    label.add_css_class(class);
    label
}

/// The line from you to the account `name`, broken half way.
fn cut(name: &str, email: &str) -> art::Line {
    let you = art::Place {
        at: (80, 56),
        drawing: kit::face(
            &kit::initials(email),
            kit::face_colour(email, theme::MAIL_FACES),
            64,
        )
        .upcast(),
        size: 64,
        name: String::new(),
        under: String::new(),
    };
    let account = art::Place {
        at: (320, 56),
        drawing: art::node(art::Node::Off, art::ACCOUNT, 64).upcast(),
        size: 64,
        name: name.to_owned(),
        under: String::new(),
    };
    art::line(400, 130, you, vec![(account, art::Way::Broken, None)])
}

/// Takes the unread look off line `index`.
pub(super) fn mark_read(me: &Mail, index: usize) {
    let Some(row) = row_of(me, index) else { return };
    row.remove_css_class("unread");
    // The dot is last on the subject's line, which is last in the row.
    let last = |widget: gtk::Widget| widget.last_child();
    let dot = row.child().and_then(last).and_then(last).and_then(last);
    if let Some(dot) = dot.filter(|widget| widget.has_css_class("dot")) {
        dot.set_visible(false);
    }
}

/// Draws the whole list: its lines, then "Load older messages" if there are any.
pub(super) fn draw(me: &Rc<Mail>) {
    let (none, unanswered, query) = {
        let listing = me.listing.borrow();
        (
            listing.rows().is_empty(),
            listing.failed() || listing.waiting(),
            listing.query().to_owned(),
        )
    };
    // A folder that could not be listed is not an empty one, and none is before it has answered: what says so stays.
    if none && unanswered {
        return;
    }
    let was_alone = me.list.alone.borrow().is_some();
    clear(me);
    // One folder with no line in it and none to load: Home, which stands beside All inboxes, has nothing of it.
    let bare = {
        let listing = me.listing.borrow();
        listing.open().is_some() && !listing.more()
    };
    if none && !query.is_empty() {
        me.list_says(
            "mail-unread-symbolic",
            &format!("No messages match “{query}”."),
        );
    } else if none && bare {
        alone(me, &art::open_envelope(200, "No messages here."));
    } else if none {
        let page = art::open_envelope(200, "No messages here.");
        page.set_margin_top(72);
        me.list.view.append(&still(&page));
    }
    // Something to list again: the list's column is back.
    if was_alone && me.list.alone.borrow().is_none() && me.open_message.borrow().is_none() {
        me.draw_reader();
    }
    append(me, 0);
}

/// Adds the lines from `from` on (the list's lines are in `listing`), and the "Load older messages" line
/// last, moved down when more lines come.
pub(super) fn append(me: &Rc<Mail>, from: usize) {
    if let Some(row) = me.list.more_row.borrow_mut().take() {
        me.list.view.remove(&row);
    }
    let listing = me.listing.borrow();
    let today = Local::now().date_naive();
    // A date that can't be read gives no heading of its own: the message goes with the one above it.
    let mut above = (from.checked_sub(1))
        .and_then(|at| row_of(me, at))
        .and_then(|row| Day::under(&row));
    let mut drawn = me.list.drawn.borrow_mut();
    drawn.truncate(from);
    for row in &listing.rows()[from..] {
        let summary = &row.summary;
        drawn.push((row.account, row.folder.clone(), summary.uid));
        above = Day::of(&summary.date, today, &Local).or(above);
        me.list
            .view
            .append(&line(summary, above, today, listing.query()));
    }
    drop(drawn);
    if listing.more() {
        let row = gtk::ListBoxRow::builder().selectable(false).build();
        row.add_css_class("older");
        // All inboxes count what they wait for; a count left over from them says nothing of a folder.
        let loading = me.list.loading_older.get() == Some(listing.ticket())
            || (listing.all_open() && me.older_waiting.get() > 0);
        fill_foot(&row, loading);
        me.list.view.append(&row);
        *me.list.more_row.borrow_mut() = Some(row);
    }
}

/// A message's row: its sender's face, who it is from and when, and its subject, with a dot while it is unread.
fn line(summary: &Summary, day: Option<Day>, today: NaiveDate, query: &str) -> gtk::ListBoxRow {
    let face = kit::face(
        &kit::initials(&summary.from),
        kit::face_colour(&summary.from, theme::MAIL_FACES),
        36,
    );
    face.set_valign(gtk::Align::Center);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_valign(gtk::Align::Center);
    words.set_hexpand(true);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let from = text_line(&summary.from, "(no sender)", "from");
    let date = gtk::Label::new(Some(&logic::short_date(
        &summary.date,
        today,
        autark_common::hours::twelve(),
    )));
    date.add_css_class("date");
    top.append(&from);
    top.append(&date);
    let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let subject = text_line(&summary.subject, "(no subject)", "subject");
    if let Some(found) = found(&summary.subject, query) {
        let mut bold = pango::AttrInt::new_weight(pango::Weight::Bold);
        bold.set_start_index(u32::try_from(found.start).unwrap_or(u32::MAX));
        bold.set_end_index(u32::try_from(found.end).unwrap_or(u32::MAX));
        let look = pango::AttrList::new();
        look.insert(bold);
        subject.set_attributes(Some(&look));
    }
    bottom.append(&subject);
    if !summary.is_seen() {
        let dot = gtk::Box::builder()
            .accessible_role(gtk::AccessibleRole::Img)
            .valign(gtk::Align::Center)
            .build();
        dot.add_css_class("dot");
        dot.update_property(&[gtk::accessible::Property::Label("Unread")]);
        bottom.append(&dot);
    }
    words.append(&top);
    words.append(&bottom);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    line.append(&face);
    line.append(&words);
    let row = gtk::ListBoxRow::builder().child(&line).build();
    row.add_css_class("message");
    if !summary.is_seen() {
        row.add_css_class("unread");
    }
    if let Some(day) = day {
        row.add_css_class(day.class());
    }
    row
}

/// One line of a row, cut short where it ends; `none` when there is nothing to say.
fn text_line(text: &str, none: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(if text.is_empty() { none } else { text })
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    label.add_css_class(class);
    label
}

/// Where `query` first stands in `text`, whatever the case of either.
fn found(text: &str, query: &str) -> Option<Range<usize>> {
    let wanted: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if wanted.is_empty() {
        return None;
    }
    // Each lowercase letter with the bytes of the one it came from.
    let low: Vec<(Range<usize>, char)> = text
        .char_indices()
        .flat_map(|(at, c)| {
            let bytes = at..at + c.len_utf8();
            c.to_lowercase().map(move |low| (bytes.clone(), low))
        })
        .collect();
    let first = low
        .windows(wanted.len())
        .position(|part| part.iter().map(|(_, c)| c).eq(&wanted))?;
    Some(low[first].0.start..low[first + wanted.len() - 1].0.end)
}

/// The list's last line: the button that loads older messages or, while they are on their way, that they are, over
/// the shapes of the rows to come.
fn fill_foot(row: &gtk::ListBoxRow, loading: bool) {
    let button = gtk::Label::builder()
        .label(if loading {
            "Loading older messages…"
        } else {
            "Load older messages"
        })
        .halign(gtk::Align::Center)
        .build();
    button.add_css_class("load-older");
    let foot = gtk::Box::new(gtk::Orientation::Vertical, 0);
    foot.append(&button);
    if loading {
        button.add_css_class("busy");
        foot.append(&shapes(2, 0.9, 0.3));
    }
    row.set_child(Some(&foot));
    row.set_activatable(!loading);
}

/// Shows on the list's last line whether older messages are on their way.
fn show_loading_older(me: &Mail, loading: bool) {
    if let Some(row) = me.list.more_row.borrow().as_ref() {
        fill_foot(row, loading);
    }
}

/// Brings the next page of older messages and puts it under the ones listed.
pub(super) fn load_older(me: &Rc<Mail>) {
    if me.listing.borrow().all_open() {
        me.load_older_all();
        show_loading_older(me, me.older_waiting.get() > 0);
        return;
    }
    let (account, folder, ticket, below, query) = {
        let listing = me.listing.borrow();
        let (Some((account, folder)), Some(below)) = (listing.open(), listing.oldest()) else {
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
    if me.list.loading_older.get() == Some(ticket) {
        return;
    }
    let Some(chosen) = me.accounts.borrow().get(account).cloned() else {
        return;
    };
    me.list.loading_older.set(Some(ticket));
    show_loading_older(me, true);
    me.say("Loading older messages…", false);
    let weak = Rc::downgrade(me);
    glib::spawn_future_local(async move {
        let (name, words) = (folder.clone(), query.clone());
        let loaded =
            blocking::unblock(move || backend::page(&chosen, &name, &words, Some(below), PAGE))
                .await;
        let Some(me) = weak.upgrade() else { return };
        if me.list.loading_older.get() == Some(ticket) {
            me.list.loading_older.set(None);
        }
        if !me.listing.borrow().folder_wanted(ticket) {
            return;
        }
        match loaded {
            Ok(page) => {
                let from = me.listing.borrow().rows().len();
                // The new lines go under the ones read, which must stay where they are on the screen.
                let scrolled = me.list.view.adjustment().map(|adjustment| {
                    let at = adjustment.value();
                    (adjustment, at)
                });
                if me.listing.borrow_mut().extend(ticket, below, page) {
                    append(&me, from);
                    me.say(&me.count_line(), false);
                    if let Some((adjustment, at)) = scrolled {
                        glib::idle_add_local_once(move || adjustment.set_value(at));
                    }
                } else {
                    show_loading_older(&me, false);
                }
            }
            Err(why) => {
                show_loading_older(&me, false);
                me.say(&why, true);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use autark_accounts::model;
    use chrono::{Days, FixedOffset};
    use gtk::gio;

    use super::*;

    #[test]
    fn a_messages_heading_turns_at_midnight_where_this_computer_is() {
        let zone = FixedOffset::east_opt(2 * 3600).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();
        for (date, day) in [
            ("Wed, 30 Dec 2026 00:00:00 +0200", Day::Today),
            ("Tue, 29 Dec 2026 23:59:59 +0200", Day::Yesterday),
            // Already the 30th where this computer is.
            ("Tue, 29 Dec 2026 22:30:00 +0000", Day::Today),
            ("Tue, 29 Dec 2026 00:00:00 +0200", Day::Yesterday),
            ("Mon, 28 Dec 2026 23:59:59 +0200", Day::Earlier),
            ("Mon, 28 Dec 2026 20:00:00 +0000 (UTC)", Day::Earlier),
            ("Fri, 1 Jan 2027 09:00:00 +0200", Day::Today),
        ] {
            assert_eq!(Day::of(date, today, &zone), Some(day), "{date}");
        }
    }

    #[test]
    fn a_date_that_cannot_be_read_has_no_day() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();
        for date in [
            "",
            "yesterday",
            "30/12/2026",
            "Wed, 99 Dec 2026 10:00:00 +0000",
        ] {
            assert_eq!(Day::of(date, today, &Local), None, "{date}");
        }
    }

    #[test]
    fn a_search_is_found_in_a_subject_whatever_the_case() {
        assert_eq!(found("Re: the Ferry timetable", " ferry "), Some(8..13));
        assert_eq!(found("Über die Brücke", "über"), Some(0..5));
        assert_eq!(found("die Brücke", "BRÜCKE"), Some(4..11));
        assert_eq!(found("Tide tables", "ferry"), None);
        assert_eq!(found("Tide", "Tide tables"), None);
        assert_eq!(found("Tide tables", ""), None);
    }

    fn spin() {
        let end = Instant::now() + Duration::from_millis(300);
        while Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// An unread message sent at noon, `days` before today.
    fn sent(uid: u32, days: u64) -> Summary {
        let noon = (Local::now().date_naive() - Days::new(days)).and_hms_opt(12, 0, 0);
        let noon = noon.and_then(|noon| noon.and_local_timezone(Local).earliest());
        Summary {
            uid,
            from: "Sam Whitfield".to_owned(),
            subject: format!("Message {uid}"),
            date: noon.expect("noon").to_rfc2822(),
            ..Summary::default()
        }
    }

    /// Lists `summaries` as account 0's Inbox, without a server.
    fn listed(me: &Rc<Mail>, summaries: Vec<Summary>, more: bool) -> u32 {
        let ticket = me.listing.borrow_mut().open_folder(0, "INBOX");
        me.listing
            .borrow_mut()
            .fill_page(ticket, logic::Page { summaries, more });
        draw(me);
        ticket
    }

    /// The headings over the rows of `view`, each with its row's number.
    fn headings(view: &gtk::ListBox) -> Vec<(i32, String)> {
        (0..)
            .map_while(|at| view.row_at_index(at))
            .filter_map(|row| {
                let heading = row.header().and_downcast::<gtk::Label>()?;
                Some((row.index(), heading.text().into()))
            })
            .collect()
    }

    /// `root` and everything in it.
    fn all(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all(&widget));
            child = widget.next_sibling();
        }
        found
    }

    fn words(widget: &gtk::Widget) -> String {
        let mut said = widget
            .downcast_ref::<gtk::Label>()
            .map_or_else(String::new, |label| format!("{} | ", label.text()));
        let mut child = widget.first_child();
        while let Some(widget) = child {
            said += &words(&widget);
            child = widget.next_sibling();
        }
        said
    }

    #[test]
    #[ignore = "needs a private display"]
    fn the_list_heads_its_days_keeps_its_place_and_does_not_call_a_failed_folder_empty() {
        gtk::init().expect("a private display");
        let app = gtk::Application::builder()
            .application_id("org.autark.MailListTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).expect("registered");
        let me = Mail::new(&app);
        // The read of the accounts it started is left unheard: the test holds its own.
        me.reads.set(me.reads.get() + 1);
        me.hold(model::preset("generic", "ada@example.org").unwrap());
        me.window.set_default_size(1000, 240);
        me.window.present();

        let undated = Summary {
            date: "no date".to_owned(),
            ..sent(43, 0)
        };
        let mut page = vec![sent(45, 0), sent(44, 0), undated, sent(42, 1), sent(41, 9)];
        // Enough older ones for the list to scroll.
        page.extend((11..41).rev().map(|uid| sent(uid, 20)));
        let ticket = listed(&me, page, true);
        spin();
        let days =
            [(0, "Today"), (3, "Yesterday"), (4, "Earlier")].map(|(at, day)| (at, day.into()));
        assert_eq!(headings(&me.list.view), days);

        // The second message is open, and the list scrolled.
        *me.open_message.borrow_mut() = Some((0, "INBOX".to_owned(), 44, Default::default()));
        me.quiet.set(true);
        me.list.view.select_row(row_of(&me, 1).as_ref());
        me.quiet.set(false);
        let scroll = (me.list.view.ancestor(gtk::ScrolledWindow::static_type()))
            .and_downcast::<gtk::ScrolledWindow>()
            .expect("the list scrolls")
            .vadjustment();
        scroll.set_value(60.0);
        spin();
        let at = scroll.value();
        assert!(at > 0.0, "the list is long enough to scroll");

        // As after a check for new mail.
        me.redraw_list();
        spin();
        assert_eq!(me.list.view.selected_row(), row_of(&me, 1));
        assert_eq!(scroll.value(), at);
        assert_eq!(headings(&me.list.view), days);

        // As when an older page arrives.
        let older = logic::Page {
            summaries: vec![sent(10, 30)],
            more: false,
        };
        assert!(me.listing.borrow_mut().extend(ticket, 11, older));
        append(&me, 35);
        spin();
        assert_eq!(me.list.view.selected_row(), row_of(&me, 1));
        assert_eq!(scroll.value(), at);
        assert_eq!(headings(&me.list.view), days);
        assert!(row_of(&me, 35).is_some() && row_of(&me, 36).is_none());

        mark_read(&me, 0);
        let row = row_of(&me, 0).expect("the first message");
        assert!(!row.has_css_class("unread"));
        let dot = row.child().and_then(|line| line.last_child());
        let dot = dot.and_then(|words| words.last_child()?.last_child());
        assert!(dot.is_some_and(|dot| dot.has_css_class("dot") && !dot.is_visible()));

        *me.open_message.borrow_mut() = None;
        let said = || words(me.window.upcast_ref());
        let ticket = me.listing.borrow_mut().open_folder(0, "INBOX");
        clear(&me);
        loading(&me);
        assert!(!said().contains("No messages"), "{}", said());
        me.listing.borrow_mut().mark_failed(ticket);
        me.title.set_label("Inbox");
        let why = format!(
            "{}: the server closed the connection",
            me.accounts()[0].name
        );
        failed(&me, 0, "INBOX".to_owned(), String::new(), &why);
        // As a change of the theme or a redraw would.
        draw(&me);
        assert!(said().contains("Inbox couldn’t be listed."), "{}", said());
        assert!(!said().contains("No messages"), "{}", said());
        spin();
        assert!(!me.list.view.is_mapped(), "the page has the sheet");
        // The sentence without the account's name, and the line to it on the wallpaper's card.
        assert!(
            said().contains("The server closed the connection."),
            "{}",
            said()
        );
        let shown = all(me.reader.view.upcast_ref());
        assert!(
            shown.iter().any(|widget| widget.has_css_class("picture")),
            "no card under the line"
        );

        listed(&me, Vec::new(), false);
        spin();
        assert!(said().contains("No messages here."), "{}", said());
        assert!(!me.list.view.is_mapped(), "the page has the sheet");

        listed(&me, vec![sent(1, 0)], false);
        spin();
        assert!(me.list.view.is_mapped(), "the column is back");
        assert!(!said().contains("No messages here."), "{}", said());
        // Nothing open: the open envelope says so, as on the boards, and no symbol of the theme's.
        assert!(said().contains("Select a message to read."), "{}", said());
        let shown = all(me.reader.view.upcast_ref());
        assert!(
            !shown.iter().any(|widget| widget
                .downcast_ref::<gtk::Image>()
                .is_some_and(|image| image.icon_name().as_deref() == Some("mail-unread-symbolic"))),
            "the old symbol"
        );
        me.window.close();
    }
}
