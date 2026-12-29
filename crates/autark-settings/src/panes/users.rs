//! The people on this laptop: their rows on Accounts, and the forms that change them. Every change is root's, so it
//! goes through the helper with your password (see `privileged.rs`); the helper refuses what would lock everyone out
//! (removing yourself or the last administrator). Your own password is changed on Fingerprint & Lock, which can do it
//! without root.

#[cfg(test)]
use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use zeroize::Zeroizing;

use crate::{privileged, ui};

pub(super) struct Person {
    pub name: String,
    pub full_name: String,
    pub shell: String,
    pub home: String,
    pub admin: bool,
}

impl Person {
    /// The full name, or the login name of one who has none.
    pub fn called(&self) -> &str {
        if self.full_name.is_empty() {
            &self.name
        } else {
            &self.full_name
        }
    }

    /// The first letters of the first two words, for the round sign.
    pub fn initials(&self) -> String {
        let mut words = self.called().split_whitespace();
        let first = words.next().unwrap_or_default();
        let letters: String = match words.next() {
            Some(second) => first
                .chars()
                .take(1)
                .chain(second.chars().take(1))
                .collect(),
            None => first.chars().take(2).collect(),
        };
        letters.to_uppercase()
    }
}

/// The people of this laptop, you first, and what their rows can be set to.
pub(super) struct Laptop {
    pub me: String,
    pub people: Vec<Person>,
    pub shells: Vec<String>,
}

#[cfg(test)]
thread_local! {
    static MADE_UP: RefCell<Option<[String; 3]>> = const { RefCell::new(None) };
}

/// The `/etc/passwd`, `/etc/group` and `$USER` this thread's tests read instead of the machine's.
#[cfg(test)]
pub(super) fn fake_laptop(passwd: &str, group: &str, me: &str) {
    MADE_UP.set(Some([passwd, group, me].map(str::to_owned)));
}

impl Laptop {
    pub fn read() -> Self {
        #[cfg(test)]
        if let Some([passwd, group, me]) = MADE_UP.with_borrow(Clone::clone) {
            return Self::parse(&passwd, &group, &me, vec!["/bin/bash".to_owned()]);
        }
        let read = |path| std::fs::read_to_string(path).unwrap_or_default();
        let me = std::env::var("USER").unwrap_or_default();
        Self::parse(&read("/etc/passwd"), &read("/etc/group"), &me, shells())
    }

    /// The people's accounts (user IDs from 1000, apart from `nobody`); administrators are the `wheel` group's.
    fn parse(passwd: &str, group: &str, me: &str, shells: Vec<String>) -> Self {
        let admins: Vec<&str> = group
            .lines()
            .find(|line| line.starts_with("wheel:"))
            .and_then(|line| line.split(':').nth(3))
            .unwrap_or("")
            .split(',')
            .collect();
        let mut people: Vec<Person> = passwd
            .lines()
            .filter_map(|line| {
                let fields: Vec<&str> = line.split(':').collect();
                let [name, _, uid, _, full_name, home, shell] = fields[..] else {
                    return None;
                };
                let uid: u32 = uid.parse().ok()?;
                ((1000..65000).contains(&uid) && name != "nobody").then(|| Person {
                    name: name.to_owned(),
                    full_name: full_name.split(',').next().unwrap_or("").to_owned(),
                    shell: shell.to_owned(),
                    home: home.to_owned(),
                    admin: admins.contains(&name),
                })
            })
            .collect();
        people.sort_by_key(|person| person.name != me);
        Self {
            me: me.to_owned(),
            people,
            shells,
        }
    }

    pub fn find(&self, login: &str) -> Option<&Person> {
        self.people.iter().find(|person| person.name == login)
    }

    /// The class of `login`'s round sign: yours is the accent's, the others take turns at the colours.
    pub fn colour(&self, login: &str) -> &'static str {
        const OTHERS: [&str; 5] = ["violet", "blue", "orange", "pink", "green"];
        let others = self.people.iter().filter(|person| person.name != self.me);
        match others.into_iter().position(|person| person.name == login) {
            Some(at) => OTHERS[at % OTHERS.len()],
            None => "me",
        }
    }
}

/// A person's initials on their colour; `size` is `small`, `large` or `huge`.
pub(super) fn avatar(initials: &str, colour: &str, size: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(initials));
    label.set_css_classes(&["avatar", colour, size]);
    label.set_halign(gtk::Align::Center);
    label.set_valign(gtk::Align::Center);
    // The name beside it says who.
    label.set_accessible_role(gtk::AccessibleRole::Presentation);
    label
}

/// A heading with what adds to the list under it at its right.
pub(super) fn headed(
    heading: &str,
    action: &gtk::Button,
    body: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    let column = ui::section(heading, None, body);
    if let Some(top) = column.first_child().and_downcast::<gtk::Box>() {
        action.set_valign(gtk::Align::Center);
        top.append(action);
    }
    column
}

/// "People on this laptop": a door to each person, and what adds one. Read again each time it is shown.
pub(super) fn section(status: &gtk::Label) -> gtk::Box {
    let list = ui::group();
    fill(&list);
    let add = ui::button("Add a person…", {
        let (status, list) = (status.clone(), list.clone());
        move |button| add_person(button, &status, &list)
    });
    add.set_widget_name("people:add");
    let section = headed("People on this laptop", &add, &list);
    section.connect_map(move |_| ui::rebuild_keeping_focus(&[&list], || fill(&list)));
    section
}

fn fill(list: &gtk::Box) {
    ui::clear(list);
    let laptop = Laptop::read();
    for person in &laptop.people {
        list.append(&door(&laptop, person));
    }
}

fn door(laptop: &Laptop, person: &Person) -> gtk::Button {
    let login = person.name.clone();
    let lead = avatar(&person.initials(), laptop.colour(&login), "small");
    let note = if person.name == laptop.me {
        format!("You · {login}")
    } else {
        login.clone()
    };
    let door = ui::door(
        &lead,
        person.called(),
        person.admin.then_some("Administrator"),
        move |button| {
            let about = ("person", login.as_str()).to_variant();
            let _ = button.activate_action("win.open-with", Some(&about));
        },
    );
    // The login name goes under the name, in the column the door made for it.
    let words = door
        .child()
        .and_then(|line| line.first_child())
        .and_then(|lead| lead.next_sibling())
        .and_downcast::<gtk::Box>();
    if let Some(words) = words {
        words.append(&ui::note(&note));
    }
    door.add_css_class("person");
    door.set_widget_name(&format!("person:{}", person.name));
    door
}

/// Whether a full name can go into `/etc/passwd`.
pub(super) fn fine_full_name(full: &str) -> bool {
    full.len() <= 60
        && !full
            .chars()
            .any(|c| c.is_control() || matches!(c, ':' | ',' | '=' | '\\' | '"'))
}

fn add_person(button: &gtk::Button, status: &gtk::Label, list: &gtk::Box) {
    let (status, list) = (status.clone(), list.clone());
    let parent = button.root().and_downcast::<gtk::Window>();
    form(
        parent.as_ref(),
        "Add a person",
        "Login names are lower-case letters, digits, - and _, starting with a letter.",
        &[
            ("Login name", "person:login", false),
            ("Full name (optional)", "person:full", false),
            ("Password", "person:password", true),
            ("Again", "person:again", true),
        ],
        Some("Administrator"),
        Confirm::new("Add account", "suggested"),
        move |values, admin| {
            let (login, full) = (values[0].trim().to_owned(), values[1].trim().to_owned());
            let mut chars = login.chars();
            let fine = chars
                .next()
                .is_some_and(|first| first.is_ascii_lowercase() || first == '_')
                && login.len() <= 32
                && chars
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
            if !fine {
                return Err("That isn't a good login name: lower-case letters, digits, - and _, starting with a letter.".to_owned());
            }
            if !fine_full_name(&full) {
                return Err(
                    "The full name can't have colons, commas, quotes or equals signs.".to_owned(),
                );
            }
            check_password(&values[2], &values[3])?;
            let (status_after, list_after, login_after) =
                (status.clone(), list.clone(), login.clone());
            privileged::apply(
                &list,
                "add the account",
                &["user-add", &login, if admin { "yes" } else { "no" }],
                Some(Zeroizing::new(values[2].to_string())),
                &status,
                move |_| {
                    if full.is_empty() {
                        fill(&list_after);
                        return;
                    }
                    let list = list_after.clone();
                    privileged::apply(
                        &list_after,
                        "name the account",
                        &["user-fullname", &login_after, &full],
                        None,
                        &status_after,
                        move |_| fill(&list),
                    );
                },
            );
            Ok(())
        },
    );
}

pub(super) fn check_password(first: &str, again: &str) -> Result<(), String> {
    if first.is_empty() {
        return Err("Type a password.".to_owned());
    }
    if first != again {
        return Err("The two passwords aren't the same.".to_owned());
    }
    if first.contains(['\n', '\r']) {
        return Err("A password can't have a line break.".to_owned());
    }
    Ok(())
}

/// A form's button that does the thing: its words and its class.
pub(super) struct Confirm {
    words: &'static str,
    class: &'static str,
}

impl Confirm {
    pub fn new(words: &'static str, class: &'static str) -> Self {
        Self { words, class }
    }
}

/// What was typed into a form, wiped when dropped.
type Typed = Vec<Zeroizing<String>>;

/// A small dialog: `fields` are (label, widget name, hidden), `toggle` an optional box to tick; `submit` gets the texts
/// and the box and either closes it (`Ok`) or says what's wrong in the dialog (`Err`).
pub(super) fn form(
    parent: Option<&gtk::Window>,
    title: &str,
    note: &str,
    fields: &[(&str, &str, bool)],
    toggle: Option<&str>,
    confirm: Confirm,
    submit: impl Fn(Typed, bool) -> Result<(), String> + 'static,
) {
    let window = gtk::Window::builder()
        .title(title)
        .modal(true)
        .resizable(false)
        .default_width(440)
        .build();
    window.set_transient_for(parent);
    window.set_application(parent.and_then(|parent| parent.application()).as_ref());
    window.add_css_class("settings");
    window.add_css_class("dialog");
    window.add_css_class("accounts-dialog");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.add_css_class("page");
    let heading = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .wrap(true)
        .build();
    heading.add_css_class("title");
    column.append(&heading);
    if !note.is_empty() {
        column.append(&ui::note(note));
    }
    let mut entries: Vec<gtk::Editable> = Vec::new();
    for &(label, name, hidden) in fields {
        let entry: gtk::Widget = if hidden {
            let entry = gtk::PasswordEntry::builder().show_peek_icon(true).build();
            entries.push(entry.clone().upcast());
            entry.upcast()
        } else {
            let entry = gtk::Entry::new();
            entries.push(entry.clone().upcast());
            entry.upcast()
        };
        entry.add_css_class("field");
        entry.set_widget_name(name);
        ui::name(&entry, label);
        column.append(&beside(label, &entry));
    }
    let ticked = toggle.map(|label| {
        let ticked = gtk::CheckButton::with_label(label);
        column.append(&ticked);
        ticked
    });
    let error = ui::note("");
    error.add_css_class("error");
    error.set_visible(false);
    column.append(&error);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let go = {
        let (window, entries, error) = (window.downgrade(), entries.clone(), error.clone());
        Rc::new(move || {
            let values: Typed = entries
                .iter()
                .map(|entry| Zeroizing::new(entry.text().to_string()))
                .collect();
            match submit(values, ticked.as_ref().is_some_and(|box_| box_.is_active())) {
                Ok(()) => {
                    if let Some(window) = window.upgrade() {
                        window.close();
                    }
                }
                Err(text) => {
                    error.set_label(&text);
                    error.set_visible(true);
                }
            }
        })
    };
    let cancel = ui::button("Cancel", {
        let window = window.downgrade();
        move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    });
    let button = ui::button(confirm.words, {
        let go = go.clone();
        move |_| go()
    });
    button.add_css_class(confirm.class);
    button.set_widget_name("person:confirm");
    if let Some(last) = entries.last() {
        let go = go.clone();
        if let Some(entry) = last.dynamic_cast_ref::<gtk::Entry>() {
            entry.connect_activate(move |_| go());
        } else if let Some(entry) = last.dynamic_cast_ref::<gtk::PasswordEntry>() {
            entry.connect_activate(move |_| go());
        }
    }
    buttons.append(&cancel);
    buttons.append(&button);
    column.append(&buttons);
    window.set_child(Some(&column));
    window.connect_close_request(move |_| {
        for entry in &entries {
            entry.set_text("");
        }
        gtk::glib::Propagation::Proceed
    });
    window.present();
}

/// A field's words at its left and the field at its right.
pub(super) fn beside(label: &str, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    let words = ui::note(label);
    words.add_css_class("form-label");
    words.set_hexpand(true);
    words.set_valign(gtk::Align::Center);
    line.append(&words);
    control.set_size_request(220, -1);
    line.append(control);
    line
}

fn shells() -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_to_string("/etc/shells")
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with('/') && std::path::Path::new(line).is_file())
        .map(str::to_owned)
        .collect();
    found.dedup();
    found
}

/// The "users" page, which search and old links open as Accounts: the same people, for the tests of every page.
pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Users", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_visible(false);
    column.append(&section(&status));
    ui::status_at_top(&column, &status);
    page.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_people_are_you_first_then_the_others_with_their_marks() {
        let laptop = Laptop::parse(
            "root:x:0:0:root:/root:/bin/bash\n\
             sam:x:1001:1001::/home/sam:/bin/bash\n\
             nobody:x:65534:65534:Nobody:/:/usr/bin/nologin\n\
             ada:x:1000:1000:Ada Fernway,,,:/home/ada:/bin/bash\n",
            "wheel:x:10:ada\n",
            "ada",
            Vec::new(),
        );
        let seen: Vec<_> = laptop
            .people
            .iter()
            .map(|person| {
                (
                    person.called(),
                    person.initials(),
                    person.admin,
                    laptop.colour(&person.name),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("Ada Fernway", "AF".to_owned(), true, "me"),
                ("sam", "SA".to_owned(), false, "violet"),
            ]
        );
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_person_s_row_opens_their_page() {
        gtk::init().expect("a display");
        fake_laptop("sam:x:1001:1001:Sam Cruz:/home/sam:/bin/bash\n", "", "ada");
        let asked = Rc::new(std::cell::RefCell::new(None));
        let actions = gtk::gio::SimpleActionGroup::new();
        let open = gtk::gio::SimpleAction::new(
            "open-with",
            Some(&<(String, String)>::static_variant_type()),
        );
        open.connect_activate({
            let asked = asked.clone();
            move |_, about| *asked.borrow_mut() = about.and_then(|about| about.get())
        });
        actions.add_action(&open);
        let status = ui::note("");
        let people = section(&status);
        let holder = gtk::Window::new();
        holder.set_child(Some(&people));
        holder.present();
        holder.insert_action_group("win", Some(&actions));
        let row = people
            .last_child()
            .and_then(|list| list.first_child())
            .and_downcast::<gtk::Button>()
            .expect("Sam's row");
        row.emit_clicked();
        assert_eq!(
            *asked.borrow(),
            Some(("person".to_owned(), "sam".to_owned()))
        );
    }

    #[test]
    fn a_password_is_typed_twice_and_is_one_line() {
        assert!(check_password("a", "a").is_ok());
        for (first, again) in [("", ""), ("a", "b"), ("a\nb", "a\nb")] {
            assert!(check_password(first, again).is_err(), "{first:?}");
        }
    }
}
