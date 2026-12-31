//! One person on this laptop: their picture, what can be changed about them, and removing them. Every change goes
//! through the helper with the words it has always had.

use std::rc::Rc;

use gtk::prelude::*;
use zeroize::Zeroizing;

use super::users::{self, Confirm, Laptop, Person};
use crate::{privileged, ui};

/// The page for `who`, the account's login name; yours when none is named.
pub fn build(who: Option<&str>) -> gtk::Widget {
    let (page, column) = ui::page();
    let laptop = Laptop::read();
    let login = who.map_or_else(|| laptop.me.clone(), str::to_owned);
    column.append(&ui::title(
        laptop.find(&login).map_or(login.as_str(), Person::called),
        None,
    ));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_visible(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 20);
    fill(&body, &status, &login);
    column.append(&body);
    ui::status_at_top(&column, &status);
    page.upcast()
}

fn fill(body: &gtk::Box, status: &gtk::Label, login: &str) {
    ui::clear(body);
    let laptop = Laptop::read();
    let Some(person) = laptop.find(login) else {
        ui::unavailable(body, "There's no account by that name on this laptop.");
        return;
    };
    let yours = person.name == laptop.me;
    let refresh: Rc<dyn Fn()> = {
        let (body, status, login) = (body.downgrade(), status.clone(), login.to_owned());
        Rc::new(move || {
            if let Some(body) = body.upgrade() {
                ui::rebuild_keeping_focus(&[&body], || fill(&body, &status, &login));
            }
        })
    };
    body.append(&picture(&laptop, person));

    let group = ui::group();
    group.append(&full_name(person, status, &refresh));
    group.append(&administrator(person, yours, status, &refresh));
    group.append(&shell(&laptop, person, status));
    group.append(&ui::row("Home folder", None, &ui::value(&person.home)));
    group.append(&if yours {
        let change = ui::button("Change my password…", |button| {
            let _ = button.activate_action("win.show-pane", Some(&"lock".to_variant()));
        });
        ui::row("Password", None, &change)
    } else {
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.append(&new_password(person, status));
        actions.append(&remove(person, status));
        ui::row("Password and account", None, &actions)
    });
    body.append(&group);
    body.append(&ui::note("Changing an account asks for your password."));
}

fn picture(laptop: &Laptop, person: &Person) -> gtk::Overlay {
    let frame = ui::live::picture(160);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 28);
    line.set_halign(gtk::Align::Start);
    line.set_valign(gtk::Align::Center);
    line.set_margin_start(60);
    line.append(&users::avatar(
        &person.initials(),
        laptop.colour(&person.name),
        "huge",
    ));
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.add_css_class("person-card");
    words.set_valign(gtk::Align::Center);
    for (class, text) in [
        ("person-name", person.called().to_owned()),
        ("person-login", format!("Login name: {}", person.name)),
    ] {
        let label = gtk::Label::new(Some(&text));
        label.add_css_class(class);
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(24);
        words.append(&label);
    }
    line.append(&words);
    frame.add_overlay(&line);
    frame
}

fn full_name(person: &Person, status: &gtk::Label, refresh: &Rc<dyn Fn()>) -> gtk::Box {
    let field = ui::field(&person.full_name, 24, {
        let (name, old, status, refresh) = (
            person.name.clone(),
            person.full_name.clone(),
            status.clone(),
            refresh.clone(),
        );
        move |text| {
            let text = text.trim();
            if text == old {
                return true;
            }
            if !users::fine_full_name(text) {
                return false;
            }
            let refresh = refresh.clone();
            privileged::apply(
                &status,
                "change the name",
                &["user-fullname", &name, text],
                None,
                &status,
                move |_| refresh(),
            );
            true
        }
    });
    field.set_placeholder_text(Some(&person.name));
    ui::name(&field, &format!("Full name of {}", person.name));
    ui::row("Full name", None, &field)
}

fn administrator(
    person: &Person,
    yours: bool,
    status: &gtk::Label,
    refresh: &Rc<dyn Fn()>,
) -> gtk::Box {
    let slot = ui::Slot::default();
    let switch = ui::switch(person.admin, {
        let (name, status, refresh, slot) = (
            person.name.clone(),
            status.clone(),
            refresh.clone(),
            slot.clone(),
        );
        move |on| {
            let (refresh, slot) = (refresh.clone(), slot.clone());
            privileged::apply_or(
                &status,
                "change what the account can do",
                &["user-admin", &name, if on { "yes" } else { "no" }],
                None,
                &status,
                move |_| refresh(),
                move || slot.put_back(|switch: &gtk::Switch| switch.set_active(!on)),
            );
        }
    });
    slot.set(&switch);
    ui::name(&switch, &format!("{} is an administrator", person.name));
    switch.set_sensitive(!yours);
    ui::row(
        "Administrator",
        Some(if yours {
            "You can't change your own while logged in"
        } else {
            "Can use su and sudo, and change other accounts"
        }),
        &switch,
    )
}

fn shell(laptop: &Laptop, person: &Person, status: &gtk::Label) -> gtk::Box {
    let options: Vec<(&str, &str)> = laptop
        .shells
        .iter()
        .map(|shell| (shell.as_str(), shell.as_str()))
        .collect();
    let slot = ui::Slot::default();
    let choice = ui::choice(&options, &person.shell, {
        let (name, status, slot) = (person.name.clone(), status.clone(), slot.clone());
        let (shells, first) = (laptop.shells.clone(), person.shell.clone());
        let shown = Rc::new(std::cell::RefCell::new(person.shell.clone()));
        move |shell| {
            let (after, wanted, back, slot, shells, first) = (
                shown.clone(),
                shell.to_owned(),
                shown.borrow().clone(),
                slot.clone(),
                shells.clone(),
                first.clone(),
            );
            privileged::apply_or(
                &status,
                "change the shell",
                &["user-shell", &name, shell],
                None,
                &status,
                move |_| *after.borrow_mut() = wanted,
                move || {
                    let options: Vec<(&str, &str)> = shells
                        .iter()
                        .map(|shell| (shell.as_str(), shell.as_str()))
                        .collect();
                    slot.put_back_choice(&options, &first, &back);
                },
            )
        }
    });
    slot.set(&choice);
    ui::name(&choice, &format!("Shell for {}", person.name));
    ui::row("Shell", None, &choice)
}

fn new_password(person: &Person, status: &gtk::Label) -> gtk::Button {
    let button = ui::button("Set a new password…", {
        let (name, status) = (person.name.clone(), status.clone());
        move |button| {
            let (name, status) = (name.clone(), status.clone());
            let parent = button.root().and_downcast::<gtk::Window>();
            users::form(
                parent.as_ref(),
                &format!("New password for {name}"),
                "",
                &[
                    ("New password", "person:password", true),
                    ("Again", "person:again", true),
                ],
                None,
                Confirm::new("Change password", "suggested"),
                move |values, _| {
                    users::check_password(&values[0], &values[1])?;
                    privileged::apply(
                        &status,
                        "change the password",
                        &["user-password", &name],
                        Some(Zeroizing::new(values[0].to_string())),
                        &status,
                        |_| {},
                    );
                    Ok(())
                },
            );
        }
    });
    button.set_widget_name("person:new-password");
    ui::name(&button, &format!("Set a new password for {}", person.name));
    button
}

fn remove(person: &Person, status: &gtk::Label) -> gtk::Button {
    let button = ui::button("Remove account…", {
        let (name, status) = (person.name.clone(), status.clone());
        move |button| {
            let (name, status) = (name.clone(), status.clone());
            // Once they are gone, so is this page.
            let page = button.downgrade();
            let parent = button.root().and_downcast::<gtk::Window>();
            users::form(
                parent.as_ref(),
                &format!("Remove {name}?"),
                "Their login stops working at once. This can't be undone if you also delete their files.",
                &[],
                Some("Also delete their home folder and files"),
                Confirm::new("Remove", "danger"),
                move |_, remove_home| {
                    let page = page.clone();
                    let files = if remove_home {
                        "remove-home"
                    } else {
                        "keep-home"
                    };
                    privileged::apply(
                        &status,
                        "remove the account",
                        &["user-remove", &name, files],
                        None,
                        &status,
                        move |_| {
                            if let Some(page) = page.upgrade() {
                                let back = "accounts".to_variant();
                                let _ = page.activate_action("win.show-pane", Some(&back));
                            }
                        },
                    );
                    Ok(())
                },
            );
        }
    });
    button.add_css_class("danger");
    button.set_widget_name("person:remove");
    ui::name(&button, &format!("Remove the account {}", person.name));
    button
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn under(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if root.widget_name() == name {
            return Some(root.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            if let Some(found) = under(&widget, name) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }

    fn button(root: &gtk::Widget, name: &str) -> gtk::Button {
        under(root, name)
            .and_downcast()
            .unwrap_or_else(|| panic!("no {name}"))
    }

    #[test]
    #[ignore = "needs a display"]
    fn removing_a_person_asks_and_keeps_their_files_unless_told() {
        gtk::init().expect("a display");
        users::fake_laptop(
            "ada:x:1000:1000:Ada Fernway:/home/ada:/bin/bash\nsam:x:1001:1001::/home/sam:/bin/bash\n",
            "wheel:x:10:ada\n",
            "ada",
        );
        let calls = Rc::new(RefCell::new(Vec::new()));
        privileged::fake_helper({
            let calls = calls.clone();
            move |args, _| {
                calls.borrow_mut().push(args.to_vec());
                Ok(String::new())
            }
        });
        let pump = || while gtk::glib::MainContext::default().iteration(false) {};
        let page = build(Some("sam"));
        let holder = gtk::Window::new();
        holder.set_child(Some(&page));
        holder.present();
        button(holder.upcast_ref(), "person:remove").emit_clicked();
        pump();
        assert!(calls.borrow().is_empty(), "asking is not removing");
        let form = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .find(|top| top.is_visible() && *top != holder)
            .expect("the question");
        button(form.upcast_ref(), "person:confirm").emit_clicked();
        privileged::answer_prompt(Some("pw"));
        pump();
        assert_eq!(*calls.borrow(), [["user-remove", "sam", "keep-home"]]);
        // Your own page has nothing that removes you.
        assert!(under(&build(None), "person:remove").is_none());
        holder.close();
    }
}
