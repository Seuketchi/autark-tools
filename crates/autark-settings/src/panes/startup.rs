//! Startup apps: what opens when you log in. A line from you through the apps added here, and a row for each with
//! its switch. Only those apps are listed: the desktop's own lines in `wayfire.ini` are left alone.

mod entries;
mod picture;

use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gio, glib};

use super::users;
use crate::ui;
use entries::Files;

/// An app on the list.
struct App {
    id: String,
    name: String,
    /// What says what it is, when it is still installed.
    info: Option<gio::AppInfo>,
    on: bool,
}

struct Page {
    files: Files,
    picture: picture::Picture,
    list: gtk::Box,
    add: gtk::Button,
    status: gtk::Label,
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Startup apps", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_visible(false);
    let laptop = users::Laptop::read();
    let initials = laptop
        .find(&laptop.me)
        .map(users::Person::initials)
        .unwrap_or_default();
    let picture = picture::Picture::new(&initials);
    column.append(&picture.frame);
    let list = ui::group();
    let add = ui::button("Add an app…", |_| {});
    add.set_widget_name("startup:add");
    let section = users::headed("Open when you log in", &add, &list);
    column.append(&section);
    ui::status_at_top(&column, &status);
    let shown = Rc::new(Page {
        files: Files::mine(),
        picture,
        list,
        add,
        status,
    });
    shown.add.connect_clicked({
        let page = Rc::downgrade(&shown);
        move |_| choose(&page)
    });
    refresh(&shown);
    // Read again each time it is shown: an app may have been installed or removed since.
    let mapped = std::cell::Cell::new(false);
    section.connect_map(move |_| {
        if mapped.replace(true) {
            refresh(&shown);
        }
    });
    page.upcast()
}

/// What the door on Apps says; nothing when the list can't be read.
pub(super) fn door_said() -> Option<String> {
    let on = Files::mine()
        .read()
        .ok()?
        .iter()
        .filter(|one| one.on)
        .count();
    Some(match on {
        0 => "No app opens by itself".to_owned(),
        1 => "1 opens when you log in".to_owned(),
        more => format!("{more} open when you log in"),
    })
}

/// Reads the list again and shows it.
fn refresh(page: &Rc<Page>) {
    let read = page.files.read();
    let known = read.is_ok();
    let apps = match read {
        Ok(entries) => {
            let installed = gio::AppInfo::all();
            page.status.set_visible(false);
            entries
                .into_iter()
                .map(|entry| {
                    let info = installed
                        .iter()
                        .find(|app| app.id().is_some_and(|id| id == entry.app))
                        .cloned();
                    let name = info.as_ref().map_or_else(
                        || entry.app.trim_end_matches(".desktop").to_owned(),
                        |app| app.name().to_string(),
                    );
                    App {
                        id: entry.app,
                        name,
                        info,
                        on: entry.on,
                    }
                })
                .collect()
        }
        Err(error) => {
            report(page, Err(error));
            Vec::new()
        }
    };
    page.add.set_visible(known && !apps.is_empty());
    page.picture.show(&apps);
    ui::rebuild_keeping_focus(&[&page.list], || {
        ui::clear(&page.list);
        page.list.set_visible(known);
        for app in &apps {
            page.list.append(&row(page, app));
        }
        if known && apps.is_empty() {
            page.list.append(&nothing(page));
        }
    });
}

fn report(page: &Page, result: Result<(), String>) {
    page.status.set_visible(result.is_err());
    if let Err(error) = result {
        page.status.set_label(&error);
    }
}

fn row(page: &Rc<Page>, app: &App) -> gtk::Box {
    let end = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let remove = ui::button("Remove", {
        let (page, id) = (Rc::downgrade(page), app.id.clone());
        move |_| {
            if let Some(page) = page.upgrade() {
                let removed = page.files.remove(&id);
                refresh(&page);
                report(&page, removed);
            }
        }
    });
    remove.set_widget_name(&format!("startup:remove:{}", app.id));
    let switch = ui::switch(app.on, {
        let (page, id) = (Rc::downgrade(page), app.id.clone());
        move |on| {
            let Some(page) = page.upgrade() else {
                return false;
            };
            let kept = ui::kept(page.files.set(&id, on), |result| report(&page, result));
            if kept {
                page.picture.turn(&id, on);
            }
            kept
        }
    });
    switch.set_widget_name(&format!("startup:switch:{}", app.id));
    end.append(&remove);
    end.append(&switch);
    let gone = app.info.is_none().then_some("Not installed");
    ui::item(
        &icon(app.info.as_ref(), 32),
        &app.name,
        gone,
        Some(end.upcast_ref()),
    )
}

/// The empty list: what it means, and what adds to it.
fn nothing(page: &Rc<Page>) -> gtk::Box {
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 12);
    empty.add_css_class("startup-empty");
    let said = gtk::Label::new(Some("No app opens by itself."));
    said.add_css_class("startup-none");
    said.set_wrap(true);
    empty.append(&said);
    let add = ui::button("Add an app…", {
        let page = Rc::downgrade(page);
        move |_| choose(&page)
    });
    add.add_css_class("suggested");
    add.set_halign(gtk::Align::Center);
    add.set_widget_name("startup:add:first");
    empty.append(&add);
    empty
}

/// An installed app's icon; a plain app's where the theme can't give its own.
fn icon(app: Option<&gio::AppInfo>, size: i32) -> gtk::Image {
    let known = app.and_then(AppInfoExt::icon).filter(|icon| {
        icon.is::<gio::FileIcon>()
            || gtk::gdk::Display::default()
                .is_some_and(|display| gtk::IconTheme::for_display(&display).has_gicon(icon))
    });
    let image = known.map_or_else(
        || gtk::Image::from_icon_name("application-x-executable"),
        |icon| gtk::Image::from_gicon(&icon),
    );
    image.set_pixel_size(size);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    image
}

/// The installed apps that can be added, by name.
fn addable(listed: &[entries::Entry]) -> Vec<(String, gio::AppInfo)> {
    let mut apps: Vec<(String, gio::AppInfo)> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show())
        .filter_map(|app| Some((app.id()?.to_string(), app)))
        .filter(|(id, _)| entries::fit(id) && !listed.iter().any(|one| one.app == *id))
        .collect();
    apps.sort_by_cached_key(|(_, app)| app.name().to_lowercase());
    apps
}

/// The dialog that adds an app: the installed ones, found by name.
fn choose(page: &Weak<Page>) {
    let Some(shown) = page.upgrade() else {
        return;
    };
    let listed = match shown.files.read() {
        Ok(listed) => listed,
        Err(error) => return report(&shown, Err(error)),
    };
    let parent = shown.list.root().and_downcast::<gtk::Window>();
    let window = gtk::Window::builder()
        .title("Add an app")
        .modal(true)
        .resizable(false)
        .default_width(440)
        .build();
    window.set_transient_for(parent.as_ref());
    window.set_application(parent.and_then(|parent| parent.application()).as_ref());
    for class in ["settings", "dialog", "startup-dialog"] {
        window.add_css_class(class);
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.add_css_class("page");
    let heading = gtk::Label::builder()
        .label("Add an app")
        .xalign(0.0)
        .build();
    heading.add_css_class("title");
    column.append(&heading);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search"));
    ui::name(&search, "Search apps");
    column.append(&search);
    let status = ui::note("");
    status.add_css_class("error");
    status.set_visible(false);
    column.append(&status);

    let list = ui::group();
    let mut rows = Vec::new();
    for (id, app) in addable(&listed) {
        let add = ui::button("Add", {
            let (page, id, status) = (page.clone(), id.clone(), status.clone());
            let window = window.downgrade();
            move |_| {
                let Some(page) = page.upgrade() else {
                    return;
                };
                match page.files.add(&id) {
                    Ok(()) => {
                        if let Some(window) = window.upgrade() {
                            window.close();
                        }
                        refresh(&page);
                        page.picture.pop(&id);
                    }
                    Err(error) => {
                        status.set_label(&error);
                        status.set_visible(true);
                    }
                }
            }
        });
        add.set_widget_name(&format!("startup:pick:{id}"));
        let row = ui::item(
            &icon(Some(&app), 32),
            &app.name(),
            None,
            Some(add.upcast_ref()),
        );
        list.append(&row);
        rows.push((app.name().to_lowercase(), row));
    }
    if rows.is_empty() {
        column.append(&ui::note("Every installed app is already on the list."));
    } else {
        search.connect_changed(move |search| {
            let typed = search.text().to_lowercase();
            for (name, row) in &rows {
                row.set_visible(name.contains(typed.trim()));
            }
        });
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(320)
            .child(&list)
            .build();
        column.append(&scrolled);
    }
    let cancel = ui::button("Cancel", {
        let window = window.downgrade();
        move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    });
    cancel.set_halign(gtk::Align::End);
    column.append(&cancel);
    window.set_child(Some(&column));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let window = window.downgrade();
        move |_, key, _, _| match (key, window.upgrade()) {
            (gtk::gdk::Key::Escape, Some(window)) => {
                window.close();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    window.add_controller(keys);
    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::glib;

    fn all_under(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(next) = child {
            found.extend(all_under(&next));
            child = next.next_sibling();
        }
        found
    }

    fn find(root: &impl IsA<gtk::Widget>, name: &str) -> Option<gtk::Widget> {
        all_under(root.upcast_ref())
            .into_iter()
            .find(|widget| widget.widget_name() == name)
    }

    #[track_caller]
    fn named<W: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>, name: &str) -> W {
        find(root, name)
            .unwrap_or_else(|| panic!("nothing named {name}"))
            .downcast()
            .unwrap_or_else(|_| panic!("{name} is another kind of widget"))
    }

    fn says(root: &gtk::Widget, text: &str) -> bool {
        all_under(root)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .any(|label| label.is_mapped() && label.text() == text)
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_page_lists_what_opens_at_log_in_and_takes_new_apps_switches_and_removals() {
        let (data, ini) = (glib::user_data_dir(), crate::wayfire::ini_path());
        for path in [&data, &ini, &glib::user_config_dir()] {
            assert!(
                path.starts_with("/tmp"),
                "run in a throwaway HOME, not {}",
                path.display()
            );
        }
        let apps = data.join("applications");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(
            apps.join("zz-startup-one.desktop"),
            "[Desktop Entry]\nType=Application\nName=Startup one\nIcon=go-home\nExec=true\n",
        )
        .unwrap();
        std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
        let before = "[autostart]\nbar = autark-bar\n";
        std::fs::write(&ini, before).unwrap();
        let line = "autark_startup_zz_startup_one = autark-launch zz-startup-one.desktop";
        let written = || std::fs::read_to_string(&ini).unwrap();

        gtk::init().expect("a display");
        let page = build();
        let window = gtk::Window::new();
        window.set_default_size(700, 700);
        window.set_child(Some(&page));
        window.present();
        crate::ui::tests::settle(200);
        assert!(says(&page, "No app opens by itself."));

        named::<gtk::Button>(&page, "startup:add:first").emit_clicked();
        crate::ui::tests::settle(200);
        let dialog = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .find(|top| top.is_visible() && *top != window)
            .expect("a dialog");
        named::<gtk::Button>(&dialog, "startup:pick:zz-startup-one.desktop").emit_clicked();
        crate::ui::tests::settle(200);
        assert!(written().contains(line), "{}", written());
        assert!(!dialog.is_visible());
        assert!(says(&page, "Startup one"));
        assert!(!says(&page, "No app opens by itself."));

        let stop: gtk::Widget = named(&page, "startup:stop:zz-startup-one.desktop");
        let switch: gtk::Switch = named(&page, "startup:switch:zz-startup-one.desktop");
        switch.set_active(false);
        assert_eq!(written(), before);
        assert!(stop.has_css_class("off"));
        switch.set_active(true);
        assert!(written().contains(line), "{}", written());
        assert!(!stop.has_css_class("off"));

        named::<gtk::Button>(&page, "startup:remove:zz-startup-one.desktop").emit_clicked();
        crate::ui::tests::settle(200);
        assert_eq!(written(), before);
        assert!(says(&page, "No app opens by itself."));
        window.close();
    }
}
