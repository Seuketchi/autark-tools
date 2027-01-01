//! The people, under their letters, and the menu that says who is shown.

use std::rc::Rc;

use gtk::prelude::*;

use super::{Contacts, Scope, card, count_line, face, groups, search, states};
use autark_pim::vcard::Contact;

use crate::backend::{Book, Group, Stored};
use crate::logic;

/// What an address book is called where it could be any account's.
pub(super) fn book_label(book: &Book) -> String {
    format!("{} — {}", book.account_name, book.name)
}

/// The people `scope` shows that match `query`, by family name.
fn people(books: Vec<Book>, groups: &[Group], scope: &Scope, query: &str) -> Vec<Stored> {
    let members = match scope {
        Scope::Group { book, name } => Some(
            groups
                .iter()
                .find(|group| group.book == *book && group.name == *name)
                .map_or(&[][..], |group| &group.members),
        ),
        Scope::Everyone | Scope::Book(_) => None,
    };
    let mut people: Vec<Stored> = books
        .into_iter()
        .filter(|book| match scope {
            Scope::Everyone => true,
            Scope::Group { book: url, .. } | Scope::Book(url) => book.url == *url,
        })
        .flat_map(|book| book.contacts)
        .filter(|stored| members.is_none_or(|members| members.contains(&stored.url)))
        .filter(|stored| logic::matches(&stored.contact, query))
        .collect();
    people.sort_by_cached_key(|stored| logic::sort_key(&stored.contact));
    people
}

/// Whether there is still what `scope` narrows to: a group can be deleted and an account removed.
fn still_there(books: &[Book], groups: &[Group], scope: &Scope) -> bool {
    match scope {
        Scope::Everyone => true,
        Scope::Group { book, name } => groups
            .iter()
            .any(|group| group.book == *book && group.name == *name),
        Scope::Book(url) => books.iter().any(|book| book.url == *url),
    }
}

/// A row that isn't a choice: a letter, or what there is to say instead of people.
fn aside(child: &impl IsA<gtk::Widget>) -> gtk::ListBoxRow {
    gtk::ListBoxRow::builder()
        .child(child)
        .selectable(false)
        .activatable(false)
        .css_classes(["heading"])
        .build()
}

fn words(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build()
}

/// What stands under the name: the address or number `query` was found in, else the first one, else the organisation.
fn sub(contact: &Contact, query: &str) -> String {
    let found = search::found(contact, query)
        .filter(|found| contact.emails.contains(found) || contact.phones.contains(found));
    found.unwrap_or_else(|| {
        (contact.emails.first())
            .or(contact.phones.first())
            .unwrap_or(&contact.organisation)
            .clone()
    })
}

fn row(stored: &Stored, query: &str) -> gtk::ListBoxRow {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    line.add_css_class("person");
    line.append(&face(&stored.contact, 32));
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_valign(gtk::Align::Center);
    let title = logic::title(&stored.contact);
    text.append(&words(&title));
    let sub = sub(&stored.contact, query);
    if !sub.is_empty() && sub != title {
        let sub = words(&sub);
        sub.add_css_class("sub");
        text.append(&sub);
    }
    line.append(&text);
    gtk::ListBoxRow::builder().child(&line).build()
}

/// The shapes of people not yet fetched.
fn bones(list: &gtk::ListBox) {
    let bar = |width: i32, height: i32| {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.add_css_class("bone");
        bar.set_size_request(width, height);
        bar.set_halign(gtk::Align::Start);
        bar.set_valign(gtk::Align::Center);
        bar
    };
    let widths = [(120, 160), (92, 148), (136, 120), (104, 168), (88, 132)];
    for at in 0..9 {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        line.add_css_class("person");
        line.set_opacity(1.0 - f64::from(at) * 0.09);
        line.append(&bar(32, 32));
        let text = gtk::Box::new(gtk::Orientation::Vertical, 6);
        text.set_valign(gtk::Align::Center);
        let (name, address) = widths[at as usize % widths.len()];
        text.append(&bar(name, 10));
        text.append(&bar(address, 8));
        line.append(&text);
        list.append(&aside(&line));
    }
}

pub(super) fn draw(me: &Rc<Contacts>) {
    let books = me.backend.snapshot();
    let groups = me.backend.groups();
    if !still_there(&books, &groups, &me.shown.borrow()) {
        *me.shown.borrow_mut() = Scope::Everyone;
    }
    let scope = me.shown.borrow().clone();
    let query = me.search.text().to_string();
    let total: usize = books.iter().map(|book| book.contacts.len()).sum();
    let no_books = books.is_empty();
    let people = people(books, &groups, &scope, &query);
    let shown = people.len();
    let keep = me.selected.borrow().clone();
    me.list.remove_all();
    let mut rows: Vec<Option<Stored>> = Vec::new();
    let mut letter = None;
    let mut select = None;
    for stored in people {
        let section = logic::section(&stored.contact);
        if letter != Some(section) {
            letter = Some(section);
            let heading = words(&section.to_string());
            heading.add_css_class("letter");
            heading.add_css_class("app-section");
            me.list.append(&aside(&heading));
            rows.push(None);
        }
        let row = row(&stored, &query);
        groups::drag_source(me, &row, &stored);
        me.list.append(&row);
        if select.is_none() && keep.as_deref() == Some(stored.url.as_str()) {
            select = Some(row);
        }
        rows.push(Some(stored));
    }
    me.new.set_sensitive(!no_books);
    let syncing = me.syncing.get();
    if rows.is_empty() {
        if syncing && no_books {
            bones(&me.list);
        } else if !syncing && (scope == Scope::Everyone || !query.is_empty()) {
            // An empty group says so on its page.
            me.list.append(&aside(&states::list_empty(me, no_books)));
            rows.push(None);
        }
    }
    *me.rows.borrow_mut() = rows;
    let foot = if syncing {
        "Syncing…".to_owned()
    } else if no_books {
        String::new()
    } else {
        count_line(shown, total)
    };
    me.status.set_text(&foot);
    // What went wrong stands in the count's place.
    me.status
        .set_visible(!foot.is_empty() && (syncing || !me.problem.is_visible()));
    me.scope_count.set_label(&if no_books {
        String::new()
    } else {
        shown.to_string()
    });
    match select {
        Some(row) => me.list.select_row(Some(&row)),
        None => {
            *me.selected.borrow_mut() = None;
            // A group's page stays up in a narrow window; anything else falls back to the list.
            if !matches!(scope, Scope::Group { .. }) || !query.is_empty() {
                me.opened.set(false);
            }
            card::draw(me, None);
        }
    }
}

/// The menu under the list's switcher: everyone, each group, each address book.
pub(super) fn menu(me: &Rc<Contacts>, popover: &gtk::Popover) -> gtk::Widget {
    let books = me.backend.snapshot();
    let groups = me.backend.groups();
    let current = me.shown.borrow().clone();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.add_css_class("shown-menu");
    let line = |label: &str, count: Option<usize>, ticked: bool| {
        let tick = gtk::Image::from_icon_name("object-select-symbolic");
        tick.set_opacity(if ticked { 1.0 } else { 0.0 });
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&tick);
        let label = words(label);
        label.set_hexpand(true);
        line.append(&label);
        if let Some(count) = count {
            line.append(&gtk::Label::new(Some(&count.to_string())));
        }
        let button = gtk::Button::builder()
            .child(&line)
            .css_classes(["flat"])
            .build();
        if ticked {
            button.add_css_class("on");
            button.update_property(&[gtk::accessible::Property::Description("Shown now")]);
        }
        column.append(&button);
        button
    };
    let goes_to = |button: gtk::Button, scope: Scope| {
        let (weak, popover) = (Rc::downgrade(me), popover.downgrade());
        button.connect_clicked(move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            if let Some(me) = weak.upgrade() {
                me.show(scope.clone());
            }
        });
    };
    let head = |title: &str| {
        column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let title = words(title);
        title.add_css_class("head");
        column.append(&title);
    };
    let total = books.iter().map(|book| book.contacts.len()).sum();
    let everyone = line("Everyone", Some(total), current == Scope::Everyone);
    goes_to(everyone, Scope::Everyone);
    // A line that does nothing yet is left out.
    let create = groups::create(me);
    if !groups.is_empty() || create.is_some() {
        head("Groups");
    }
    for group in &groups {
        let scope = Scope::Group {
            book: group.book.clone(),
            name: group.name.clone(),
        };
        // Two books can each have a group of the same name.
        let twice = groups
            .iter()
            .filter(|other| other.name == group.name)
            .count()
            > 1;
        let book = books.iter().find(|book| book.url == group.book);
        let label = match book {
            Some(book) if twice => format!("{} — {}", group.name, book.account_name),
            _ => group.name.clone(),
        };
        let button = line(&label, Some(group.members.len()), current == scope);
        goes_to(button, scope);
    }
    if let Some(create) = create {
        let popover = popover.downgrade();
        line("New group…", None, false).connect_clicked(move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            create();
        });
    }
    if !books.is_empty() {
        head("Address books");
    }
    for book in &books {
        let scope = Scope::Book(book.url.clone());
        let button = line(
            &book_label(book),
            Some(book.contacts.len()),
            current == scope,
        );
        goes_to(button, scope);
    }
    // Many groups must not make the menu taller than the window.
    gtk::ScrolledWindow::builder()
        .child(&column)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(480)
        .build()
        .upcast()
}

/// Scrolls the list no further than it takes to show `row`.
pub(super) fn reveal(row: &gtk::ListBoxRow) {
    let scroller =
        (row.ancestor(gtk::ScrolledWindow::static_type())).and_downcast::<gtk::ScrolledWindow>();
    if let Some(scroller) = scroller
        && let Some(list) = row.parent()
        && let Some(at) = row.compute_bounds(&list)
    {
        let top = f64::from(at.y());
        (scroller.vadjustment()).clamp_page(top, top + f64::from(at.height()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autark_pim::vcard::Contact;

    fn book(url: &str, names: &[&str]) -> Book {
        Book {
            account: url.to_owned(),
            account_name: url.to_owned(),
            url: url.to_owned(),
            name: "Contacts".to_owned(),
            contacts: (names.iter())
                .map(|name| Stored {
                    url: format!("{url}/{name}"),
                    etag: String::new(),
                    contact: Contact {
                        name: (*name).to_owned(),
                        ..Default::default()
                    },
                })
                .collect(),
        }
    }

    #[test]
    fn a_row_shows_the_address_or_number_the_search_found() {
        let ada = Contact {
            name: "Ada Lovelace".to_owned(),
            organisation: "Engines".to_owned(),
            emails: vec!["ada@example.org".to_owned(), "ada@work.example".to_owned()],
            phones: vec!["+44 20 7946 0184".to_owned()],
            ..Default::default()
        };
        for (query, shown) in [
            ("", "ada@example.org"),
            ("ada", "ada@example.org"),
            ("engines", "ada@example.org"),
            ("work.ex", "ada@work.example"),
            ("7946", "+44 20 7946 0184"),
            ("20-794", "+44 20 7946 0184"),
        ] {
            assert_eq!(sub(&ada, query), shown, "{query:?}");
        }
    }

    fn books() -> Vec<Book> {
        vec![
            book("home", &["Ada Lovelace", "zed abad", "Bono"]),
            book("work", &["Grace Hopper", "Amy Abad", "3M"]),
        ]
    }

    fn group(book: &str, name: &str, members: &[&str]) -> Group {
        Group {
            name: name.to_owned(),
            account: book.to_owned(),
            book: book.to_owned(),
            members: members
                .iter()
                .map(|name| format!("{book}/{name}"))
                .collect(),
            cards: Vec::new(),
        }
    }

    fn names(people: &[Stored]) -> Vec<&str> {
        people
            .iter()
            .map(|stored| stored.contact.name.as_str())
            .collect()
    }

    #[test]
    fn everyone_is_listed_by_family_name_under_its_letter() {
        let all = people(books(), &[], &Scope::Everyone, "");
        assert_eq!(
            names(&all),
            [
                "3M",
                "Amy Abad",
                "zed abad",
                "Bono",
                "Grace Hopper",
                "Ada Lovelace"
            ]
        );
        let letters: String = all.iter().map(|one| logic::section(&one.contact)).collect();
        assert_eq!(letters, "#AABHL");
    }

    #[test]
    fn a_group_and_a_book_narrow_the_list() {
        let groups = [group("work", "Crew", &["Grace Hopper", "gone"])];
        let crew = Scope::Group {
            book: "work".into(),
            name: "Crew".into(),
        };
        assert_eq!(
            names(&people(books(), &groups, &crew, "")),
            ["Grace Hopper"]
        );
        assert!(people(books(), &groups, &crew, "ada").is_empty());
        let home = Scope::Book("home".into());
        assert_eq!(
            names(&people(books(), &groups, &home, "a")),
            ["zed abad", "Ada Lovelace"]
        );
        assert!(still_there(&books(), &groups, &crew) && still_there(&books(), &groups, &home));
        assert!(!still_there(&books(), &[], &crew));
        assert!(!still_there(&[], &groups, &home));
        // A group that went takes nobody with it into the list.
        assert!(people(books(), &[], &crew, "").is_empty());
    }
}
