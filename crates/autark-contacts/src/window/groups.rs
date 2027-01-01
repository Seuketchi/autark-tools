//! Groups: their page, and the menu, the field and the dragging that put a person in one.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use autark_common::{kit, motion, theme};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use super::{Contacts, PEOPLE, SIDE, Scope, card, face, list, theirtime};
use crate::backend::{self, Backend, Book, Group, Stored};
use crate::logic;

/// What a group's page remembers from one drawing to the next.
#[derive(Default)]
pub(super) struct State {
    /// Held by the write that is on its way, so the next one waits and goes over what it left.
    turn: Arc<Mutex<()>>,
    /// Who joined with the last write, to arrive in the pictures drawn for it.
    joined: RefCell<Vec<String>>,
    /// The person being dragged.
    held: RefCell<Option<String>>,
}

/// How many faces a group's picture shows before it counts the rest.
const FACES_SHOWN: usize = 7;
/// How far apart the faces of a row stand.
const CELL: i32 = 148;
const DOTS: &str = "M5 12h.01M12 12h.01M19 12h.01";

/// The group called `name` in the book at `book`.
fn find(me: &Contacts, book: &str, name: &str) -> Option<Group> {
    (me.backend.groups().into_iter()).find(|group| group.book == book && group.name == name)
}

/// The people of `group`, as the list orders them.
fn members(books: &[Book], group: &Group) -> Vec<Stored> {
    let mut members: Vec<Stored> = (books.iter())
        .filter(|book| book.url == group.book)
        .flat_map(|book| &book.contacts)
        .filter(|stored| group.members.contains(&stored.url))
        .cloned()
        .collect();
    members.sort_by_cached_key(|stored| logic::sort_key(&stored.contact));
    members
}

/// The group called `name` in `book`, if the person at `url` can be put in it: only someone of that address book who
/// isn't in it yet.
fn takes<'a>(
    books: &[Book],
    groups: &'a [Group],
    book: &str,
    name: &str,
    url: &str,
) -> Option<&'a Group> {
    let group = (groups.iter()).find(|group| group.book == book && group.name == name)?;
    if group.members.iter().any(|member| member == url) {
        return None;
    }
    let held = books.iter().find(|held| held.url == book)?;
    (held.contacts.iter())
        .any(|stored| stored.url == url)
        .then_some(group)
}

/// What Mail is given to write to all of `people`: the first address of each, once.
fn addresses(people: &[Stored]) -> String {
    let mut addresses: Vec<&str> = Vec::new();
    for address in (people.iter()).filter_map(|stored| card::first_address(&stored.contact)) {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    addresses.join(",")
}

/// Those of `people` whose card holds an address, none of which Mail will take.
fn left_out(people: &[Stored]) -> Vec<String> {
    (people.iter())
        .filter(|stored| card::first_address(&stored.contact).is_none())
        .filter(|stored| (stored.contact.emails.iter()).any(|email| !email.trim().is_empty()))
        .map(|stored| logic::title(&stored.contact))
        .collect()
}

/// What deleting a group of `count` people leaves.
fn stays(count: usize) -> String {
    match count {
        0 => "No one is in it.".to_owned(),
        1 => "The 1 person in it stays in your contacts.".to_owned(),
        count => format!("The {count} people in it stay in your contacts."),
    }
}

/// Why a change to a group didn't happen, in words.
fn explain(why: &str) -> String {
    if why == backend::CHANGED {
        "It was changed somewhere else since you opened it. Nothing has changed.".to_owned()
    } else if ["Not ", "Still in ", "Maybe "]
        .iter()
        .any(|said| why.starts_with(said))
    {
        // Worded already, with the names of people and groups, all of which matter.
        why.to_owned()
    } else {
        logic::sentence(&logic::reason(why))
    }
}

/// Says what didn't happen.
pub(crate) fn say(me: &Rc<Contacts>, failed: &str, why: &str) {
    let notice = kit::question(&me.window, failed);
    notice.text(&explain(why));
    notice.cancel.set_label("OK");
    notice.show(&notice.cancel);
}

/// Does `job` off the main thread, after any write before it.
pub(crate) async fn in_turn<T: Send + 'static>(
    me: &Contacts,
    job: impl FnOnce(&Backend) -> T + Send + 'static,
) -> T {
    let (turn, backend) = (me.groups.turn.clone(), me.backend.clone());
    blocking::unblock(move || {
        let _turn = turn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        job(&backend)
    })
    .await
}

/// Makes one change to a group and shows what came of it. If it fails, a window headed `failed` says why, and the
/// books are read again, so the group shows as the server has it.
fn write(
    me: &Rc<Contacts>,
    failed: String,
    job: impl FnOnce(&Backend) -> Result<(), String> + Send + 'static,
    done: impl FnOnce(&Rc<Contacts>) + 'static,
) {
    let me = me.clone();
    glib::spawn_future_local(async move {
        match in_turn(&me, job).await {
            Ok(()) => {
                done(&me);
                me.draw();
                me.groups.joined.borrow_mut().clear();
            }
            Err(why) => {
                say(&me, &failed, &why);
                me.draw();
                me.sync();
            }
        }
    });
}

/// Puts the person `stored` in `group`.
fn join(me: &Rc<Contacts>, group: &Group, stored: &Stored) {
    let failed = format!(
        "{} wasn’t added to {}",
        logic::title(&stored.contact),
        group.name
    );
    let (group, url, who) = (group.clone(), stored.url.clone(), stored.url.clone());
    write(
        me,
        failed,
        move |backend| backend.add_to_group(&group, &url),
        move |me| me.groups.joined.borrow_mut().push(who),
    );
}

/// Lets the face of the person at `url` arrive, if they have just joined.
pub(crate) fn arriving(me: &Contacts, widget: &impl IsA<gtk::Widget>, url: &str) {
    if motion::enabled() && me.groups.joined.borrow().iter().any(|one| one == url) {
        widget.add_css_class("joining");
    }
}

/// Draws a group's page into the sheet. Whether it did.
pub(super) fn draw(me: &Rc<Contacts>) -> bool {
    let Scope::Group { book, name } = me.shown.borrow().clone() else {
        return false;
    };
    if me.selected.borrow().is_some() || !me.search.text().is_empty() {
        return false;
    }
    let Some(group) = find(me, &book, &name) else {
        return false;
    };
    let members = members(&me.backend.snapshot(), &group);

    let page = gtk::Box::new(gtk::Orientation::Vertical, 20);
    page.add_css_class("group-page");
    let over = if members.is_empty() {
        empty(me, &group)
    } else {
        together(me, &group, &members)
    };
    let sky = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    sky.set_draw_func(|_, cr, width, height| {
        theirtime::sky(cr, width.into(), height.into(), theme::look().dark);
    });
    theme::redraw_on_change(&sky);
    let picture = gtk::Overlay::new();
    picture.add_css_class("group-picture");
    picture.set_overflow(gtk::Overflow::Hidden);
    picture.set_child(Some(&sky));
    picture.add_overlay(&over);
    picture.set_measure_overlay(&over, true);
    let lit = picture.downgrade();
    drop_target(
        me,
        &picture,
        move |_, _| Some((book.clone(), name.clone())),
        move |at| {
            if let Some(picture) = lit.upgrade() {
                if at.is_some() {
                    picture.add_css_class("over");
                } else {
                    picture.remove_css_class("over");
                }
            }
        },
    );
    page.append(&picture);
    if let Some(times) = theirtime::row(me, &members) {
        page.append(&times);
    }
    me.detail.append(&page);
    true
}

/// The faces of a group, and what can be done with all of them.
fn together(me: &Rc<Contacts>, group: &Group, members: &[Stored]) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.add_css_class("group-faces");
    let mut cells: Vec<gtk::Widget> = (members.iter().take(FACES_SHOWN))
        .map(|stored| member(me, stored).upcast())
        .collect();
    if members.len() > FACES_SHOWN {
        let more = gtk::Label::new(Some(&format!("+{}", members.len() - FACES_SHOWN)));
        more.add_css_class("more");
        cells.push(more.upcast());
    }
    // As many to a row as the sheet has room for.
    let width = match me.window.width() {
        0 => me.window.default_width(),
        width => width,
    };
    let sheet = if me.narrow.get() { width } else { width - SIDE };
    let across = ((sheet - 80) / CELL).clamp(2, 4) as usize;
    for cells in cells.chunks(across) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("group-row");
        row.set_halign(gtk::Align::Center);
        for cell in cells {
            row.append(cell);
        }
        column.append(&row);
    }

    let everyone = gtk::Button::with_label("Email everyone");
    everyone.add_css_class("primary");
    let to = addresses(members);
    let left_out = left_out(members);
    everyone.set_sensitive(!to.is_empty());
    if to.is_empty() {
        everyone.set_tooltip_text(Some(if left_out.is_empty() {
            "No one here has an email address."
        } else {
            "No one here has an address Mail can write to."
        }));
    }
    everyone.connect_clicked(move |_| card::write_to(&to));
    let add = gtk::Button::with_label("Add people…");
    add.add_css_class("glass");
    add.connect_clicked(adds(me, group));
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.add_css_class("group-actions");
    actions.append(&everyone);
    actions.append(&add);
    actions.append(&more(me, group, members.len()));
    column.append(&actions);
    if !left_out.is_empty() {
        let theirs = if left_out.len() == 1 {
            "their card holds"
        } else {
            "their cards hold"
        };
        column.append(
            &gtk::Label::builder()
                .label(format!(
                    "Not in that email: {}. Mail can’t write to what {theirs}.",
                    left_out.join(", ")
                ))
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .max_width_chars(48)
                .justify(gtk::Justification::Center)
                .build(),
        );
    }
    column
}

/// What the picture says of a group nobody is in.
fn empty(me: &Rc<Contacts>, group: &Group) -> gtk::Box {
    let disc = gtk::Box::new(gtk::Orientation::Vertical, 0);
    disc.add_css_class("group-disc");
    disc.append(&kit::sign(PEOPLE, 32, |palette| &palette.on_accent));
    let ring = |class: &str, inside: &gtk::Box| {
        let ring = gtk::Box::new(gtk::Orientation::Vertical, 0);
        ring.add_css_class(class);
        ring.set_halign(gtk::Align::Center);
        ring.append(inside);
        ring
    };
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.add_css_class("group-empty");
    column.append(&ring("group-ring-far", &ring("group-ring", &disc)));
    let title = gtk::Label::builder()
        .label(format!("No one in {} yet.", group.name))
        .wrap(true)
        // A name may be one long word.
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(32)
        .justify(gtk::Justification::Center)
        .accessible_role(gtk::AccessibleRole::Heading)
        .css_classes(["group-title"])
        .build();
    column.append(&title);
    column.append(
        &gtk::Label::builder()
            .label("Add people, or drag them onto this group in Everyone.")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build(),
    );
    // A `CATEGORIES` word lives on people's cards: with nobody in it there is nowhere to write it.
    if group.cards.is_empty() {
        column.append(
            &gtk::Label::builder()
                .label("It is kept in your address book once someone is in it.")
                .wrap(true)
                .justify(gtk::Justification::Center)
                .build(),
        );
    }
    let add = gtk::Button::with_label("Add people…");
    add.add_css_class("primary");
    add.connect_clicked(adds(me, group));
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.add_css_class("group-actions");
    actions.set_halign(gtk::Align::Center);
    actions.append(&add);
    actions.append(&more(me, group, 0));
    column.append(&actions);
    column
}

/// One of the group: their face over their name, which opens them.
fn member(me: &Rc<Contacts>, stored: &Stored) -> gtk::Button {
    let name = logic::title(&stored.contact);
    let cell = gtk::Box::new(gtk::Orientation::Vertical, 6);
    cell.append(&face(&stored.contact, 48));
    let label = gtk::Label::builder()
        .label(&name)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(16)
        .halign(gtk::Align::Center)
        .css_classes(["member-name"])
        .build();
    cell.append(&label);
    let member = gtk::Button::builder()
        .child(&cell)
        .css_classes(["member"])
        .build();
    member.update_property(&[gtk::accessible::Property::Label(&name)]);
    let (weak, url) = (Rc::downgrade(me), stored.url.clone());
    member.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            me.open(&url);
        }
    });
    drag_source(me, &member, stored);
    arriving(me, &member, &stored.url);
    member
}

/// What "Add people…" does.
fn adds(me: &Rc<Contacts>, group: &Group) -> impl Fn(&gtk::Button) + 'static {
    let (weak, group) = (Rc::downgrade(me), group.clone());
    move |_| {
        if let Some(me) = weak.upgrade() {
            add_people(&me, &group);
        }
    }
}

/// The three dots: Rename and Delete, of `group` as this page shows it.
fn more(me: &Rc<Contacts>, group: &Group, count: usize) -> gtk::MenuButton {
    let popover = gtk::Popover::builder().has_arrow(false).build();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.add_css_class("card-menu");
    let line = |label: &str, then: fn(&Rc<Contacts>, &Group, usize)| {
        let words = gtk::Label::builder().label(label).xalign(0.0).build();
        let line = gtk::Button::builder()
            .child(&words)
            .css_classes(["flat"])
            .build();
        let (weak, down, group) = (Rc::downgrade(me), popover.downgrade(), group.clone());
        line.connect_clicked(move |_| {
            if let Some(popover) = down.upgrade() {
                popover.popdown();
            }
            if let Some(me) = weak.upgrade() {
                then(&me, &group, count);
            }
        });
        line
    };
    column.append(&line("Rename…", |me, group, _| rename(me, group)));
    column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let delete = line("Delete group…", ask_delete);
    delete.add_css_class("destructive");
    column.append(&delete);
    popover.set_child(Some(&column));
    let more = gtk::MenuButton::builder()
        .child(&kit::sign(DOTS, 18, |palette| &palette.text))
        .popover(&popover)
        .tooltip_text("More")
        .css_classes(["glass"])
        .build();
    more.update_property(&[gtk::accessible::Property::Label("More")]);
    more
}

/// Asks before `shown` is deleted, and deletes it as it was shown.
fn ask_delete(me: &Rc<Contacts>, shown: &Group, count: usize) {
    let (weak, group) = (Rc::downgrade(me), shown.clone());
    let question = kit::confirm(
        &me.window,
        &format!("Delete the group {}?", shown.name),
        &stays(count),
        "Delete",
        true,
        move || {
            if let Some(me) = weak.upgrade() {
                write(
                    &me,
                    format!("{} wasn’t deleted", group.name),
                    move |backend| backend.delete_group(&group),
                    // The list sees that it has gone, and shows everyone.
                    |_| {},
                );
            }
        },
    );
    centre_title(&question);
    centre_buttons(&question.cancel);
}

/// A question's words stand in its middle, as drawn here; asked before anything else is added to it.
fn centre_title(question: &kit::Question) {
    if let Some(content) = question.window.child() {
        card::centre(&content);
    }
}

fn centre_buttons(button: &gtk::Button) {
    if let Some(buttons) = button.parent() {
        buttons.set_halign(gtk::Align::Center);
    }
}

/// What a press of the verb of a question about a name does, off the main thread.
type Job<T> = Box<dyn FnOnce(&Backend) -> Result<T, String> + Send>;

/// Asks for a group's name, under `title` and with `extra` below it. The question stays up until the server has
/// taken what was asked, and says why where it didn't.
fn ask_name<T: Send + 'static>(
    me: &Rc<Contacts>,
    title: &str,
    verb: &str,
    name: &str,
    extra: Option<&gtk::Widget>,
    job: impl Fn(String) -> Job<T> + 'static,
    then: impl Fn(&Rc<Contacts>, T) + 'static,
) {
    let question = kit::question(&me.window, title);
    centre_title(&question);
    let entry = gtk::Entry::builder()
        .placeholder_text("Name")
        .text(name)
        .activates_default(true)
        .build();
    entry.update_property(&[gtk::accessible::Property::Label("Name")]);
    question.add(&entry);
    if let Some(extra) = extra {
        question.add(extra);
    }
    let wrong = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .css_classes(["group-wrong"])
        // Said as an alert: `announce` crashes where there is no accessibility bus.
        .accessible_role(gtk::AccessibleRole::Alert)
        .build();
    question.add(&wrong);
    let go = question.button(verb);
    go.add_css_class("primary");
    question.window.set_default_widget(Some(&go));
    centre_buttons(&go);
    let (weak, window) = (Rc::downgrade(me), question.window.downgrade());
    let (field, then) = (entry.downgrade(), Rc::new(then));
    go.connect_clicked(move |go| {
        let (Some(me), Some(entry)) = (weak.upgrade(), field.upgrade()) else {
            return;
        };
        let name = entry.text().trim().to_owned();
        if name.is_empty() {
            wrong.set_label("Give the group a name.");
            wrong.set_visible(true);
            return;
        }
        go.set_sensitive(false);
        wrong.set_visible(false);
        let job = job(name);
        let (go, wrong, window, then) = (go.clone(), wrong.clone(), window.clone(), then.clone());
        glib::spawn_future_local(async move {
            match in_turn(&me, job).await {
                Ok(made) => {
                    if let Some(window) = window.upgrade() {
                        window.close();
                    }
                    then(&me, made);
                }
                Err(why) => {
                    wrong.set_label(&explain(&why));
                    wrong.set_visible(true);
                    go.set_sensitive(true);
                    me.draw();
                    me.sync();
                }
            }
        });
    });
    question.show(&entry);
}

/// Asks for the name of a new group, and the address book it goes in.
fn new_group(me: &Rc<Contacts>) {
    let books = me.backend.snapshot();
    let labels: Vec<String> = books.iter().map(list::book_label).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let which = gtk::DropDown::from_strings(&labels);
    which.set_hexpand(true);
    which.set_halign(gtk::Align::End);
    which.update_property(&[gtk::accessible::Property::Label("Address book")]);
    // The one the list is narrowed to, or else the first.
    if let Scope::Book(url) | Scope::Group { book: url, .. } = &*me.shown.borrow()
        && let Some(at) = books.iter().position(|book| book.url == *url)
    {
        which.set_selected(at as u32);
    }
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&gtk::Label::new(Some("Address book")));
    line.append(&which);
    ask_name(
        me,
        "New group",
        "Create",
        "",
        Some(line.upcast_ref()),
        move |name| {
            let book = &books[which.selected() as usize];
            let (account, url) = (book.account.clone(), book.url.clone());
            Box::new(move |backend: &Backend| backend.create_group(&account, &url, &name))
        },
        |me, group| {
            me.search.set_text("");
            me.show(Scope::Group {
                book: group.book,
                name: group.name,
            });
        },
    );
}

/// Asks for another name for `group`.
fn rename(me: &Rc<Contacts>, group: &Group) {
    let old = group.clone();
    let group = group.clone();
    ask_name(
        me,
        "Rename group",
        "Rename",
        &old.name.clone(),
        None,
        move |name| {
            let group = group.clone();
            Box::new(move |backend: &Backend| backend.rename_group(&group, &name).map(|()| name))
        },
        move |me, name| {
            let here = Scope::Group {
                book: old.book.clone(),
                name: old.name.clone(),
            };
            if *me.shown.borrow() == here {
                *me.shown.borrow_mut() = Scope::Group {
                    book: old.book.clone(),
                    name,
                };
            }
            me.draw();
        },
    );
}

/// Offers the people of `group`'s address book who aren't in it, to be ticked and added at once.
fn add_people(me: &Rc<Contacts>, group: &Group) {
    let books = me.backend.snapshot();
    let mut offered: Vec<Stored> = (books.iter())
        .filter(|book| book.url == group.book)
        .flat_map(|book| &book.contacts)
        .filter(|stored| !group.members.contains(&stored.url))
        .cloned()
        .collect();
    offered.sort_by_cached_key(|stored| logic::sort_key(&stored.contact));

    let question = kit::question(&me.window, "Add people");
    question.width(440);
    let go = question.button("Add");
    go.add_css_class("primary");
    go.set_sensitive(false);
    centre_buttons(&go);
    if offered.is_empty() {
        question.text("Everyone in this address book is in it already.");
        question.show(&question.cancel);
        return;
    }
    // The picture and the list say what this is; the title is for the window.
    if let Some(content) = question.window.child() {
        hide_title(&content);
    }

    let coming = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    coming.add_css_class("group-coming");
    coming.set_halign(gtk::Align::Fill);
    let faces = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    faces.set_halign(gtk::Align::Center);
    faces.set_hexpand(true);
    coming.append(&faces);
    question.add(&coming);
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search")
        .build();
    search.add_css_class("app-search");
    question.add(&search);

    let list = gtk::ListBox::new();
    list.add_css_class("group-offered");
    list.set_overflow(gtk::Overflow::Hidden);
    list.set_selection_mode(gtk::SelectionMode::None);
    list.set_placeholder(Some(&gtk::Label::new(Some("No one by that name."))));
    let mut ticks = Vec::new();
    for stored in &offered {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&face(&stored.contact, 32));
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let contact = &stored.contact;
        let sub = (contact.emails.first().or(contact.phones.first())).cloned();
        for (words, class) in [(Some(logic::title(contact)), "name"), (sub, "sub")] {
            if let Some(words) = words {
                let label = gtk::Label::builder()
                    .label(words)
                    .xalign(0.0)
                    .ellipsize(pango::EllipsizeMode::End)
                    .css_classes([class])
                    .build();
                text.append(&label);
            }
        }
        line.append(&text);
        // The row is what is pressed; this shows whether it is ticked.
        let tick = gtk::CheckButton::builder()
            .can_target(false)
            .focusable(false)
            .valign(gtk::Align::Center)
            .build();
        line.append(&tick);
        list.append(&gtk::ListBoxRow::builder().child(&line).build());
        ticks.push(tick);
    }
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(230)
        .build();
    question.add(&scroller);

    let picked: Rc<RefCell<Vec<usize>>> = Rc::default();
    let offered = Rc::new(offered);
    list.connect_row_activated({
        let (picked, offered, go) = (picked.clone(), offered.clone(), go.downgrade());
        move |_, row| {
            let at = row.index() as usize;
            let tick = &ticks[at];
            tick.set_active(!tick.is_active());
            let mut picked = picked.borrow_mut();
            picked.retain(|one| *one != at);
            if tick.is_active() {
                picked.push(at);
                row.add_css_class("ticked");
            } else {
                row.remove_css_class("ticked");
            }
            while let Some(child) = faces.first_child() {
                faces.remove(&child);
            }
            for &one in picked.iter().take(5) {
                faces.append(&face(&offered[one].contact, 48));
            }
            if picked.len() > 5 {
                faces.append(&gtk::Label::new(Some(&format!("+{}", picked.len() - 5))));
            }
            if let Some(go) = go.upgrade() {
                go.set_sensitive(!picked.is_empty());
                go.set_label(&match picked.len() {
                    0 => "Add".to_owned(),
                    count => format!("Add {count}"),
                });
            }
        }
    });
    list.set_filter_func({
        let (offered, search) = (offered.clone(), search.downgrade());
        move |row| {
            let query = search.upgrade().map(|search| search.text().to_string());
            let query = query.unwrap_or_default();
            logic::matches(&offered[row.index() as usize].contact, &query)
        }
    });
    let filtered = list.downgrade();
    search.connect_search_changed(move |_| {
        if let Some(list) = filtered.upgrade() {
            list.invalidate_filter();
        }
    });
    let (weak, window) = (Rc::downgrade(me), question.window.downgrade());
    let group = group.clone();
    go.connect_clicked(move |_| {
        // One press, one write.
        let Some(window) = window.upgrade().filter(|window| window.is_visible()) else {
            return;
        };
        window.close();
        let Some(me) = weak.upgrade() else { return };
        let urls: Vec<String> = (picked.borrow().iter())
            .map(|&one| offered[one].url.clone())
            .collect();
        let (group, who) = (group.clone(), urls.clone());
        write(
            &me,
            format!("Not everyone was added to {}", group.name),
            move |backend| backend.add_people(&group, &urls),
            move |me| me.groups.joined.borrow_mut().extend(who),
        );
    });
    question.show(&search);
}

/// Puts away a question's title and the box it leaves empty, spacing and all.
fn hide_title(widget: &gtk::Widget) {
    if widget.has_css_class("ask-title") {
        if let Some(words) = widget.parent() {
            words.set_visible(false);
        }
        return;
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        hide_title(&next);
        child = next.next_sibling();
    }
}

/// The menu that puts `stored` in a group of their address book; `None` if it has none.
pub(crate) fn menu(me: &Rc<Contacts>, stored: &Stored) -> Option<gtk::Widget> {
    let books = me.backend.snapshot();
    let book =
        (books.iter()).find(|book| book.contacts.iter().any(|held| held.url == stored.url))?;
    let groups: Vec<Group> = (me.backend.groups().into_iter())
        .filter(|group| group.book == book.url)
        .collect();
    if groups.is_empty() {
        return None;
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.add_css_class("card-menu");
    for group in groups {
        let tick = gtk::Image::from_icon_name("object-select-symbolic");
        let within = group.members.contains(&stored.url);
        tick.set_opacity(if within { 1.0 } else { 0.0 });
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&tick);
        line.append(&short_name(&group.name));
        let button = gtk::Button::builder()
            .child(&line)
            .css_classes(["flat"])
            .sensitive(!within)
            .build();
        if within {
            button.update_property(&[gtk::accessible::Property::Description("In it already")]);
        }
        let (weak, stored) = (Rc::downgrade(me), stored.clone());
        button.connect_clicked(move |button| {
            // This menu, and the one it opened from.
            let mut up = button.parent();
            while let Some(widget) = up {
                if let Some(popover) = widget.downcast_ref::<gtk::Popover>() {
                    popover.popdown();
                }
                up = widget.parent();
            }
            if let Some(me) = weak.upgrade() {
                join(&me, &group, &stored);
            }
        });
        column.append(&button);
    }
    Some(column.upcast())
}

/// The editor's field for the groups a contact is in.
pub(crate) struct Field {
    pub(crate) button: gtk::MenuButton,
    named: gtk::Label,
    /// Each group, its tick, and whether the contact was in it when the form opened.
    ticks: Vec<(Group, gtk::CheckButton, bool)>,
    /// The URL of the address book whose groups are offered.
    book: RefCell<String>,
}

impl Field {
    /// Offers the groups of the address book at `book`. Whether it has any.
    pub(crate) fn set_book(&self, book: &str) -> bool {
        book.clone_into(&mut self.book.borrow_mut());
        for (group, tick, _) in &self.ticks {
            tick.set_visible(group.book == book);
        }
        self.name_ticked();
        self.ticks.iter().any(|(group, ..)| group.book == book)
    }

    fn name_ticked(&self) {
        let book = self.book.borrow();
        let names: Vec<&str> = (self.ticks.iter())
            .filter(|(group, tick, _)| group.book == *book && tick.is_active())
            .map(|(group, ..)| group.name.as_str())
            .collect();
        let ticked = names.join(", ");
        self.named
            .set_label(if ticked.is_empty() { "None" } else { &ticked });
        // Cut short where it is longer than the field.
        self.button
            .set_tooltip_text((!ticked.is_empty()).then_some(ticked.as_str()));
    }

    /// The groups to join and to leave: those ticked or unticked since the form opened.
    pub(crate) fn changes(&self) -> (Vec<Group>, Vec<Group>) {
        let book = self.book.borrow();
        let (mut join, mut leave) = (Vec::new(), Vec::new());
        for (group, tick, was) in &self.ticks {
            if group.book == *book && tick.is_active() != *was {
                if tick.is_active() {
                    join.push(group.clone());
                } else {
                    leave.push(group.clone());
                }
            }
        }
        (join, leave)
    }

    pub(crate) fn changed(&self) -> bool {
        let (join, leave) = self.changes();
        !join.is_empty() || !leave.is_empty()
    }
}

/// The editor's field for the groups of a contact; a new one has no `stored` yet. `None` if there are no groups.
pub(crate) fn field(me: &Rc<Contacts>, stored: Option<&Stored>) -> Option<Rc<Field>> {
    let groups = me.backend.groups();
    if groups.is_empty() {
        return None;
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    column.add_css_class("card-menu");
    let ticks: Vec<(Group, gtk::CheckButton, bool)> = (groups.into_iter())
        .map(|group| {
            let was = stored.is_some_and(|stored| group.members.contains(&stored.url));
            let tick = gtk::CheckButton::new();
            tick.set_child(Some(&short_name(&group.name)));
            tick.update_property(&[gtk::accessible::Property::Label(&group.name)]);
            tick.set_active(was);
            column.append(&tick);
            (group, tick, was)
        })
        .collect();
    let named = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(28)
        .build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.append(&named);
    line.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
    let scroller = gtk::ScrolledWindow::builder()
        .child(&column)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(320)
        .build();
    let button = gtk::MenuButton::builder()
        .child(&line)
        .popover(
            &gtk::Popover::builder()
                .has_arrow(false)
                .child(&scroller)
                .build(),
        )
        .halign(gtk::Align::Start)
        .width_request(280)
        .css_classes(["group-field"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label("Groups")]);
    let field = Rc::new(Field {
        button,
        named,
        ticks,
        book: RefCell::default(),
    });
    for (_, tick, _) in &field.ticks {
        let weak = Rc::downgrade(&field);
        tick.connect_toggled(move |_| {
            if let Some(field) = weak.upgrade() {
                field.name_ticked();
            }
        });
    }
    Some(field)
}

/// What makes a new group, asking for its name; `None` with no address book to make it in.
pub(crate) fn create(me: &Rc<Contacts>) -> Option<Box<dyn Fn()>> {
    if me.backend.snapshot().is_empty() {
        return None;
    }
    let weak = Rc::downgrade(me);
    Some(Box::new(move || {
        if let Some(me) = weak.upgrade() {
            new_group(&me);
        }
    }))
}

/// A name in a line of its own, cut short however long it is and whole in a tooltip.
fn short_name(name: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(name)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(28)
        .xalign(0.0)
        .tooltip_text(name)
        .build()
}

/// What follows the pointer while `stored` is dragged.
fn pill(stored: &Stored) -> gtk::Box {
    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    pill.add_css_class("drag-pill");
    pill.append(&face(&stored.contact, 32));
    pill.append(&short_name(&logic::title(&stored.contact)));
    pill
}

/// Lets `widget` be dragged, standing for `stored`.
pub(crate) fn drag_source(me: &Rc<Contacts>, widget: &impl IsA<gtk::Widget>, stored: &Stored) {
    let source = gtk::DragSource::new();
    source.set_actions(gdk::DragAction::COPY);
    let url = stored.url.clone();
    source.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&url.to_value())));
    let (weak, stored) = (Rc::downgrade(me), stored.clone());
    source.connect_drag_begin(move |_, drag| {
        if let Some(me) = weak.upgrade() {
            *me.groups.held.borrow_mut() = Some(stored.url.clone());
        }
        if let Ok(icon) = gtk::DragIcon::for_drag(drag).downcast::<gtk::DragIcon>() {
            icon.set_child(Some(&pill(&stored)));
        }
    });
    let weak = Rc::downgrade(me);
    source.connect_drag_end(move |_, _, _| {
        if let Some(me) = weak.upgrade() {
            me.groups.held.take();
        }
    });
    widget.add_controller(source);
}

/// Lets a dragged person be dropped on `widget`. `group_at` says which group's (book, name) stands at a point of it,
/// and `light` marks that one while someone it takes is held over it. Anything else dropped does nothing.
pub(crate) fn drop_target(
    me: &Rc<Contacts>,
    widget: &impl IsA<gtk::Widget>,
    group_at: impl Fn(f64, f64) -> Option<(String, String)> + 'static,
    light: impl Fn(Option<(f64, f64)>) + 'static,
) {
    let target = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::COPY);
    // The group there, and the person at `url`, if it takes them.
    let weak = Rc::downgrade(me);
    let found = Rc::new(move |x: f64, y: f64, url: Option<String>| {
        let me = weak.upgrade()?;
        let url = url.or_else(|| me.groups.held.borrow().clone())?;
        let (book, name) = group_at(x, y)?;
        let (books, groups) = (me.backend.snapshot(), me.backend.groups());
        let group = takes(&books, &groups, &book, &name, &url)?.clone();
        let stored = (books.into_iter())
            .flat_map(|book| book.contacts)
            .find(|stored| stored.url == url)?;
        Some((me, group, stored))
    });
    let light = Rc::new(light);
    let over = {
        let (found, light) = (found.clone(), light.clone());
        move |x: f64, y: f64| {
            if found(x, y, None).is_some() {
                light(Some((x, y)));
                gdk::DragAction::COPY
            } else {
                light(None);
                gdk::DragAction::empty()
            }
        }
    };
    let over = Rc::new(over);
    target.connect_enter({
        let over = over.clone();
        move |_, x, y| over(x, y)
    });
    target.connect_motion(move |_, x, y| over(x, y));
    let gone = light.clone();
    target.connect_leave(move |_| gone(None));
    target.connect_drop(move |_, value, x, y| {
        light(None);
        let url = value.get::<String>().ok();
        let Some((me, group, stored)) = url.and_then(|url| found(x, y, Some(url))) else {
            return false;
        };
        join(&me, &group, &stored);
        true
    });
    widget.add_controller(target);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::tests::Server;
    use crate::pane_check as check;
    use autark_pim::vcard::Contact;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const ADA: (&str, &str) = (
        "/work/book/ada.vcf",
        "UID:ada\nFN:Ada Lovelace\nN:Lovelace;Ada;;;\nEMAIL:ada@example.org\nCATEGORIES:Crew\n",
    );
    const GRACE: (&str, &str) = (
        "/work/book/grace.vcf",
        "UID:grace\nFN:Grace Hopper\nN:Hopper;Grace;;;\nCATEGORIES:Crew\n",
    );
    const LINUS: (&str, &str) = (
        "/work/book/linus.vcf",
        "UID:linus\nFN:Linus Pauling\nN:Pauling;Linus;;;\nEMAIL:linus@example.org\n",
    );
    const ZED: (&str, &str) = (
        "/home/book/zed.vcf",
        "UID:zed\nFN:Zed Home\nN:Home;Zed;;;\n",
    );

    fn wait(what: &str, until: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !until() {
            assert!(Instant::now() < end, "{what} did not happen");
            check::spin();
            std::thread::sleep(Duration::from_millis(10));
        }
        check::spin();
    }

    /// The window over a server with Crew in its work book, after the first fetch.
    fn open(id: &str) -> (Server, Rc<Contacts>) {
        let server = Server::new(&[ADA, GRACE, LINUS, ZED]);
        let backend = server.read(&["home", "work"]);
        backend.stand_in(server.url(""));
        let app = check::frost_app(id, crate::css::SHEET);
        let me = Contacts::new(&app, Arc::new(backend));
        me.window.present();
        wait("the first fetch", || !me.syncing.get());
        (server, me)
    }

    fn crew(server: &Server) -> Scope {
        Scope::Group {
            book: server.url("/work/book/"),
            name: "Crew".to_owned(),
        }
    }

    fn all<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
        (check::all(root.upcast_ref()).into_iter())
            .filter_map(|widget| widget.downcast::<T>().ok())
            .collect()
    }

    fn words(root: &impl IsA<gtk::Widget>) -> Vec<String> {
        (all::<gtk::Label>(root).into_iter())
            .map(|label| label.text().to_string())
            .collect()
    }

    /// The button under `root` that says `text`.
    fn button(root: &impl IsA<gtk::Widget>, text: &str) -> gtk::Button {
        (all::<gtk::Button>(root).into_iter())
            .find(|button| {
                button.label().as_deref() == Some(text) || words(button).iter().any(|w| w == text)
            })
            .unwrap_or_else(|| panic!("no {text} button: {:?}", words(root)))
    }

    /// The window on screen that is headed `title`.
    fn asked(title: &str) -> Option<gtk::Window> {
        (gtk::Window::list_toplevels().into_iter())
            .filter_map(|window| window.downcast::<gtk::Window>().ok())
            .find(|window| window.is_visible() && window.title().as_deref() == Some(title))
    }

    fn until_asked(title: &str) -> gtk::Window {
        wait(title, || asked(title).is_some());
        asked(title).expect("on screen")
    }

    fn stored(me: &Contacts, name: &str) -> Stored {
        (me.backend.snapshot().into_iter())
            .flat_map(|book| book.contacts)
            .find(|stored| stored.contact.name == name)
            .expect("that person")
    }

    fn members(me: &Contacts, name: &str) -> usize {
        (me.backend.groups().into_iter())
            .find(|group| group.name == name)
            .map_or(0, |group| group.members.len())
    }

    #[test]
    fn who_a_group_takes_and_who_it_does_not() {
        let server = Server::new(&[ADA, GRACE, LINUS, ZED]);
        let backend = server.read(&["home", "work"]);
        let (books, groups) = (backend.snapshot(), backend.groups());
        let work = server.url("/work/book/");
        let takes = |name: &str, url: &str| takes(&books, &groups, &work, name, url).is_some();
        assert!(takes("Crew", &server.url(LINUS.0)));
        assert!(!takes("Crew", &server.url(ADA.0)), "in it already");
        assert!(!takes("Crew", &server.url(ZED.0)), "another book");
        assert!(!takes("Gone", &server.url(LINUS.0)), "no such group");
        assert!(!takes("Crew", "some other text that was dragged"));
    }

    #[test]
    fn email_everyone_passes_only_addresses() {
        let person = |emails: &[&str]| Stored {
            url: String::new(),
            etag: String::new(),
            contact: Contact {
                emails: emails.iter().map(|email| (*email).to_owned()).collect(),
                ..Contact::default()
            },
        };
        let people = [
            person(&["ada@example.org", "other@example.org"]),
            person(&[]),
            person(&["x@example.org,y@example.org", " grace@example.org "]),
            person(&["ada@example.org"]),
        ];
        assert_eq!(addresses(&people), "ada@example.org,grace@example.org");
    }

    #[test]
    fn a_failure_is_explained_without_addresses_or_codes() {
        let raw = "http://dav.example/a/b.vcf: the server answered 500: broken";
        assert_eq!(explain(raw), "The server refused.");
        let composed =
            "Maybe not in “Deck Crew”: the server didn’t answer, so it may have gone through.";
        assert_eq!(explain(composed), composed);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_very_long_name_keeps_to_its_place() {
        let long = format!("<b>{}</b> & <span>", "W".repeat(300));
        let (server, me) = open("org.autark.Contacts.GroupLongTest");
        let work = server.url("/work/book/");
        let made = me.backend.create_group("work", &work, &long).unwrap();
        me.draw();
        let wide = |widget: &gtk::Widget| {
            let (min, natural, ..) = widget.measure(gtk::Orientation::Horizontal, -1);
            (min, natural)
        };
        let told = |root: &gtk::Widget, name: &str| {
            (check::all(root).iter()).any(|one| one.tooltip_text().is_some_and(|tip| tip == name))
        };
        let linus = stored(&me, "Linus Pauling");

        let card = menu(&me, &linus).expect("a menu");
        assert!(wide(&card).1 <= 420, "menu {:?}", wide(&card));
        assert!(told(&card, &long));

        let form = field(&me, Some(&linus)).expect("a field");
        form.set_book(&work);
        let ticks = form.button.popover().and_then(|pop| pop.child()).unwrap();
        assert!(wide(&ticks).1 <= 420, "ticks {:?}", wide(&ticks));
        assert!(told(&ticks, &long));
        form.ticks
            .iter()
            .for_each(|(_, tick, _)| tick.set_active(true));
        let button = form.button.clone().upcast::<gtk::Widget>();
        assert!(wide(&button).1 <= 420, "field {:?}", wide(&button));
        assert!(button.tooltip_text().is_some_and(|tip| tip.contains(&long)));

        let mut named = linus.clone();
        named.contact.name.clone_from(&long);
        let dragged = pill(&named).upcast::<gtk::Widget>();
        assert!(wide(&dragged).1 <= 420, "pill {:?}", wide(&dragged));
        assert!(told(&dragged, &long));

        let page = empty(&me, &made).upcast::<gtk::Widget>();
        assert!(wide(&page).0 <= 420, "empty page {:?}", wide(&page));
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_page_says_who_the_email_leaves_out() {
        let (server, me) = open("org.autark.Contacts.GroupLeftOutTest");
        me.show(crew(&server));
        check::spin();
        let said = |me: &Contacts| {
            let words = words(&me.detail);
            words
                .into_iter()
                .find(|word| word.starts_with("Not in that email"))
        };
        assert_eq!(said(&me), None, "no address is not a refused one");
        server.add_line(GRACE.0, "EMAIL:grace(at)@example.org");
        server.sync(&me.backend, &["home", "work"]);
        me.draw();
        check::spin();
        assert_eq!(
            said(&me).as_deref(),
            Some("Not in that email: Grace Hopper. Mail can’t write to what their card holds.")
        );
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn an_empty_group_of_categories_says_when_it_is_kept() {
        let (server, me) = open("org.autark.Contacts.GroupEmptyKeptTest");
        let work = server.url("/work/book/");
        let made = me.backend.create_group("work", &work, "Bridge").unwrap();
        let kept = "It is kept in your address book once someone is in it.";
        me.show(Scope::Group {
            book: work,
            name: made.name.clone(),
        });
        check::spin();
        assert!(words(&me.detail).iter().any(|word| word == kept));
        let card = Group {
            cards: vec![(server.url("/work/book/bridge.vcf"), "1".to_owned())],
            ..made
        };
        let page = empty(&me, &card);
        assert!(
            !words(&page).iter().any(|word| word == kept),
            "a card is held"
        );
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_form_waits_its_turn_to_save() {
        let (server, me) = open("org.autark.Contacts.GroupTurnTest");
        crate::editor::edit(&me, Some(stored(&me, "Linus Pauling")));
        check::spin();
        let boxes = all::<gtk::CheckButton>(&me.detail);
        boxes.first().expect("Crew").set_active(true);
        // Another write to a group is under way.
        let turn = me.groups.turn.clone();
        let under_way = turn.lock().unwrap();
        button(me.header(), "Save").emit_clicked();
        check::spin();
        assert!(server.writes().is_empty(), "written beside the other");
        drop(under_way);
        wait("the save", || !me.editor.is_open());
        assert_eq!(server.writes(), [format!("PUT {} 1", LINUS.0)]);
    }

    #[test]
    fn deleting_says_who_stays() {
        assert_eq!(stays(0), "No one is in it.");
        assert_eq!(stays(1), "The 1 person in it stays in your contacts.");
        assert_eq!(stays(7), "The 7 people in it stay in your contacts.");
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_page_asks_before_the_group_goes_and_every_person_stays() {
        let (server, me) = open("org.autark.Contacts.GroupDeleteTest");
        me.show(crew(&server));
        check::spin();
        let seen = words(&me.detail);
        for word in [
            "Ada Lovelace",
            "Grace Hopper",
            "Email everyone",
            "Add people…",
        ] {
            assert!(seen.iter().any(|w| w == word), "{word}: {seen:?}");
        }
        button(&me.detail, "Delete group…").emit_clicked();
        let question = until_asked("Delete the group Crew?");
        let said = words(&question);
        assert!(
            said.iter()
                .any(|w| w == "The 2 people in it stay in your contacts."),
            "{said:?}"
        );
        button(&question, "Cancel").emit_clicked();
        check::spin();
        assert!(server.writes().is_empty());

        button(&me.detail, "Delete group…").emit_clicked();
        button(&until_asked("Delete the group Crew?"), "Delete").emit_clicked();
        wait("the group going", || *me.shown.borrow() == Scope::Everyone);
        for (path, _) in [ADA, GRACE] {
            assert!(server.card(path).contains("UID:"), "the person stays");
            assert!(!server.card(path).contains("CATEGORIES"));
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_page_deletes_only_the_group_it_showed() {
        let (server, me) = open("org.autark.Contacts.GroupShownTest");
        me.show(crew(&server));
        check::spin();
        // Someone joins from another device, and a sync brings it without the page being drawn again.
        server.add_line(LINUS.0, "CATEGORIES:Crew");
        server.sync(&me.backend, &["home", "work"]);
        button(&me.detail, "Delete group…").emit_clicked();
        button(&until_asked("Delete the group Crew?"), "Delete").emit_clicked();
        until_asked("Crew wasn’t deleted");
        assert!(server.writes().is_empty());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn only_this_books_people_are_offered_and_the_ticked_join() {
        let (server, me) = open("org.autark.Contacts.GroupAddTest");
        me.show(crew(&server));
        check::spin();
        button(&me.detail, "Add people…").emit_clicked();
        let dialog = until_asked("Add people");
        let offered = words(&dialog);
        assert!(offered.iter().any(|w| w == "Linus Pauling"), "{offered:?}");
        for not in ["Ada Lovelace", "Grace Hopper", "Zed Home"] {
            assert!(!offered.iter().any(|w| w == not), "{not}: {offered:?}");
        }
        assert!(!button(&dialog, "Add").is_sensitive(), "nobody is ticked");
        let list = all::<gtk::ListBox>(&dialog).pop().expect("the people");
        let row = list.row_at_index(0).expect("Linus");
        list.emit_by_name::<()>("row-activated", &[&row]);
        button(&dialog, "Add 1").emit_clicked();
        wait("the join", || members(&me, "Crew") == 3);
        assert!(server.card(LINUS.0).contains("\r\nCATEGORIES:Crew\r\n"));
        assert!(
            server
                .card(LINUS.0)
                .contains("\r\nEMAIL:linus@example.org\r\n")
        );
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_new_group_is_named_made_and_shown() {
        let (server, me) = open("org.autark.Contacts.GroupNewTest");
        me.show(Scope::Book(server.url("/work/book/")));
        create(&me).expect("groups can be made")();
        let dialog = until_asked("New group");
        let name = all::<gtk::Entry>(&dialog).pop().expect("the name");
        name.set_text("crew");
        button(&dialog, "Create").emit_clicked();
        wait("the refusal", || {
            words(&dialog)
                .iter()
                .any(|w| w == "There is already a group called “crew”.")
        });
        name.set_text("Climbing");
        button(&dialog, "Create").emit_clicked();
        wait(
            "the new group",
            || matches!(&*me.shown.borrow(), Scope::Group { name, .. } if name == "Climbing"),
        );
        let seen = words(&me.detail);
        assert!(
            seen.iter().any(|w| w == "No one in Climbing yet."),
            "{seen:?}"
        );
        assert!(asked("New group").is_none());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_group_is_renamed_on_every_card() {
        let (server, me) = open("org.autark.Contacts.GroupRenameTest");
        me.show(crew(&server));
        check::spin();
        button(&me.detail, "Rename…").emit_clicked();
        let dialog = until_asked("Rename group");
        let name = all::<gtk::Entry>(&dialog).pop().expect("the name");
        assert_eq!(name.text(), "Crew");
        name.set_text("Sailing");
        button(&dialog, "Rename").emit_clicked();
        wait(
            "the rename",
            || matches!(&*me.shown.borrow(), Scope::Group { name, .. } if name == "Sailing"),
        );
        for (path, _) in [ADA, GRACE] {
            assert!(server.card(path).contains("\r\nCATEGORIES:Sailing\r\n"));
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_drop_on_the_page_adds_and_anything_else_does_nothing() {
        let (server, me) = open("org.autark.Contacts.GroupDropTest");
        me.show(crew(&server));
        check::spin();
        let targets = || {
            let mut found = Vec::new();
            for widget in check::all(me.detail.upcast_ref()) {
                let controllers = widget.observe_controllers();
                for at in 0..controllers.n_items() {
                    found.extend(controllers.item(at).and_downcast::<gtk::DropTarget>());
                }
            }
            found
        };
        // Only the picture takes a drop: let go anywhere else on the page and nothing happens.
        assert_eq!(targets().len(), 1);
        let drop = |text: String| {
            let value = gtk::glib::BoxedValue(text.to_value());
            targets()[0].emit_by_name::<bool>("drop", &[&value, &10.0f64, &10.0f64])
        };
        assert!(!drop(server.url(ZED.0)), "another book");
        assert!(!drop("words from somewhere else".to_owned()));
        assert!(server.writes().is_empty());
        assert!(drop(server.url(LINUS.0)));
        wait("the join", || members(&me, "Crew") == 3);
        // Who joined arrives, unless motion is turned down.
        assert!(
            !all::<gtk::Button>(&me.detail)
                .iter()
                .all(|b| !b.has_css_class("joining"))
        );
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn with_motion_turned_down_nobody_flies_in() {
        let (server, me) = open("org.autark.Contacts.GroupStillTest");
        gtk::Settings::default()
            .expect("settings")
            .set_gtk_enable_animations(false);
        me.show(crew(&server));
        check::spin();
        join(&me, &crew_group(&me), &stored(&me, "Linus Pauling"));
        wait("the join", || members(&me, "Crew") == 3);
        assert!(
            all::<gtk::Button>(&me.detail)
                .iter()
                .all(|b| !b.has_css_class("joining"))
        );
    }

    fn crew_group(me: &Contacts) -> Group {
        (me.backend.groups().into_iter())
            .find(|group| group.name == "Crew")
            .expect("Crew")
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_menu_offers_the_groups_of_the_persons_own_book() {
        let (server, me) = open("org.autark.Contacts.GroupMenuTest");
        assert!(
            menu(&me, &stored(&me, "Zed Home")).is_none(),
            "no groups there"
        );
        let ada = menu(&me, &stored(&me, "Ada Lovelace")).expect("a menu");
        assert!(!button(&ada, "Crew").is_sensitive(), "in it already");
        let linus = menu(&me, &stored(&me, "Linus Pauling")).expect("a menu");
        button(&linus, "Crew").emit_clicked();
        wait("the join", || members(&me, "Crew") == 3);
        assert!(server.card(LINUS.0).contains("\r\nCATEGORIES:Crew\r\n"));
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_form_puts_a_contact_in_the_ticked_groups() {
        let (server, me) = open("org.autark.Contacts.GroupFieldTest");
        let tick = |on: bool| {
            let boxes = all::<gtk::CheckButton>(&me.detail);
            let crew = (boxes.into_iter())
                .find(|check| words(check).iter().any(|word| word == "Crew"))
                .expect("Crew");
            crew.set_active(on);
        };
        let save = || button(me.header(), "Save").emit_clicked();

        let linus = stored(&me, "Linus Pauling");
        crate::editor::edit(&me, Some(linus));
        check::spin();
        tick(true);
        save();
        wait("the save", || !me.editor.is_open());
        assert_eq!(server.writes(), [format!("PUT {} 1", LINUS.0)]);
        assert!(server.card(LINUS.0).contains("\r\nCATEGORIES:Crew\r\n"));

        // Unticked, they leave; nothing else on the card is touched.
        crate::editor::edit(&me, Some(stored(&me, "Linus Pauling")));
        check::spin();
        tick(false);
        save();
        wait("the save", || !me.editor.is_open());
        assert!(!server.card(LINUS.0).contains("CATEGORIES"));
        assert!(
            server
                .card(LINUS.0)
                .contains("\r\nEMAIL:linus@example.org\r\n")
        );
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_narrow_window_reaches_the_page_and_goes_back() {
        let (server, me) = open("org.autark.Contacts.GroupNarrowTest");
        me.window.set_default_size(480, 700);
        wait("narrow", || me.narrow.get());
        me.show(crew(&server));
        check::spin();
        assert!(me.content.is_visible() && !me.people.is_visible() && me.back.is_visible());
        assert!(words(&me.detail).iter().any(|w| w == "Add people…"));
        me.back.emit_clicked();
        check::spin();
        assert!(me.people.is_visible() && *me.shown.borrow() == Scope::Everyone);
    }
}
