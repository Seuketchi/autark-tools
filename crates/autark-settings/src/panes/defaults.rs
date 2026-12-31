//! Apps: which app opens each kind of thing, kept in `~/.config/mimeapps.list` through GIO as every desktop does,
//! so the file manager, the browser and `gio open` all agree. The terminal isn't a MIME type; it's the command
//! Super+Enter runs, in `wayfire.ini`.

mod picture;

use std::rc::Rc;

use autark_common::theme::Palette;
use gtk::prelude::*;
use gtk::{gio, glib};

use super::features;
use crate::{ui, wayfire};

/// The signs of the kinds, on 24 units.
const GLOBE: &str =
    "M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0-20zM2 12h20M12 2c-7 6-7 14 0 20c7-6 7-14 0-20z";
const MAIL: &str =
    "M4 5h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2zM22 7l-10 6L2 7";
const FOLDER: &str =
    "M4 20h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-8l-2-3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2z";
const PAGE: &str =
    "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6M16 13H8M16 17H8M10 9H8";
const CAMERA: &str = "M14.5 4h-5L7 7H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-3zM12 10a3 3 0 1 0 0 6a3 3 0 1 0 0-6z";
const CAMCORDER: &str =
    "M4 6h10a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2zM16 10l6-3v10l-6-3";
const NOTES: &str =
    "M9 18V5l12-2v13M6 15a3 3 0 1 0 0 6a3 3 0 1 0 0-6zM18 13a3 3 0 1 0 0 6a3 3 0 1 0 0-6z";
const PARCEL: &str = "M21 8a2 2 0 0 0-1-1.7l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.7l7 4a2 2 0 0 0 2 0l7-4a2 2 0 0 0 1-1.7zM3.3 7l8.7 5l8.7-5M12 22V12";

/// The signs of the two doors.
const WINDOW: &str =
    "M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2zM2 9h20";
const WRENCH: &str = "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.8-3.8a6 6 0 0 1-7.9 7.9l-6.9 6.9a2.1 2.1 0 0 1-3-3l6.9-6.9a6 6 0 0 1 7.9-7.9l-3.8 3.8z";

/// A kind of thing, a note on it, its sign, and the MIME types that move together.
const KINDS: &[(&str, &str, &str, &[&str])] = &[
    (
        "Web browser",
        "Links and web pages",
        GLOBE,
        &[
            "x-scheme-handler/https",
            "x-scheme-handler/http",
            "text/html",
        ],
    ),
    ("Email", "mailto: links", MAIL, &["x-scheme-handler/mailto"]),
    ("Files", "Folders", FOLDER, &["inode/directory"]),
    ("Text editor", "Plain text", PAGE, &["text/plain"]),
    (
        "Images",
        "Pictures",
        CAMERA,
        &[
            "image/png",
            "image/jpeg",
            "image/gif",
            "image/webp",
            "image/svg+xml",
        ],
    ),
    (
        "Video",
        "Movies and clips",
        CAMCORDER,
        &["video/mp4", "video/x-matroska", "video/webm"],
    ),
    (
        "Music",
        "Songs and podcasts",
        NOTES,
        &["audio/mpeg", "audio/flac", "audio/ogg", "audio/x-wav"],
    ),
    ("PDF", "Documents", PAGE, &["application/pdf"]),
    (
        "Archives",
        "Zip and tar files",
        PARCEL,
        &["application/zip", "application/x-tar", "application/gzip"],
    ),
];

const TERMINALS: [(&str, &str); 3] = [
    ("autark-terminal", "Terminal"),
    ("foot", "Foot"),
    ("footclient", "Foot (server)"),
];

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Apps", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    let picture = picture::Picture::new(KINDS.iter().map(|&(label, _, sign, _)| (label, sign)));
    column.append(&picture.frame);
    column.append(&doors());

    let group = ui::group();
    for (&(label, note, _, mimes), shown) in KINDS.iter().zip(&picture.columns) {
        let end = chooser(mimes, &status, shown);
        end.set_widget_name(&format!("apps:choice:{label}"));
        let row = ui::row(label, Some(note), &end);
        shown.follow(&row);
        group.append(&row);
    }
    group.append(&terminal(&status));
    column.append(&ui::section("Opens with", None, &group));
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// The row for what Super+Enter runs, the last of the list.
fn terminal(status: &gtk::Label) -> gtk::Box {
    let installed: Vec<(&str, &str)> = TERMINALS
        .iter()
        .copied()
        .filter(|(command, _)| on_path(command))
        .collect();
    let end: gtk::Widget = if installed.is_empty() {
        ui::note("None found").upcast()
    } else {
        let current = wayfire::get("command/command_terminal").unwrap_or_default();
        let current = installed
            .iter()
            .find(|(command, _)| *command == current.trim())
            .map_or("", |(command, _)| *command);
        let status = status.clone();
        let dropdown = ui::choice(&installed, current, move |command| {
            let result = wayfire::set(&[
                ("command/command_terminal", command.to_owned()),
                ("command/command_terminal_alt", command.to_owned()),
            ]);
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        });
        with_icons(&dropdown, icons_of_commands(&dropdown, &installed));
        dropdown.upcast()
    };
    end.set_widget_name("apps:choice:Terminal");
    ui::row(
        "Terminal",
        Some("Opened by Super+Enter and Ctrl+Alt+T"),
        &end,
    )
}

/// A drop-down of the apps that handle `mimes[0]`, the current default selected; choosing one makes it the default for
/// every type in `mimes`. `shown` is the kind's place in the picture, which follows.
fn chooser(
    mimes: &'static [&'static str],
    status: &gtk::Label,
    shown: &picture::Column,
) -> gtk::Widget {
    let default = gio::AppInfo::default_for_type(mimes[0], false);
    let mut apps: Vec<gio::AppInfo> = gio::AppInfo::all_for_type(mimes[0])
        .into_iter()
        .filter(|app| app.should_show())
        .collect();
    // The default, even one hidden from menus, so the drop-down doesn't show another app as chosen.
    if let Some(default) = &default
        && !apps.iter().any(|app| app.id() == default.id())
    {
        apps.push(default.clone());
    }
    if apps.is_empty() {
        shown.show(None);
        return ui::note("Nothing installed handles this").upcast();
    }
    let ids: Vec<String> = apps
        .iter()
        .map(|app| app.id().map(|id| id.to_string()).unwrap_or_default())
        .collect();
    let names: Vec<String> = apps.iter().map(|app| app.name().to_string()).collect();
    let current = default
        .and_then(|app| app.id())
        .map(|id| id.to_string())
        .unwrap_or_default();
    let options: Vec<(&str, &str)> = ids
        .iter()
        .zip(&names)
        .map(|(id, name)| (id.as_str(), name.as_str()))
        .collect();
    let apps = Rc::new(apps);
    let status = status.clone();
    let dropdown = ui::choice(&options, &current, {
        let (ids, apps, shown) = (ids.clone(), apps.clone(), shown.clone());
        move |id| {
            let Some(app) = ids
                .iter()
                .position(|known| known == id)
                .and_then(|index| apps.get(index))
            else {
                return;
            };
            let result = mimes
                .iter()
                .try_for_each(|mime| app.set_as_default_for_type(mime));
            status.set_visible(result.is_err());
            match result {
                Ok(()) => shown.show(Some(app)),
                Err(error) => status.set_label(&format!("Couldn't set the default: {error}")),
            }
        }
    });
    // The list starts with what is chosen; with nothing chosen the drop-down has a line of its own for that, first.
    let added = dropdown
        .model()
        .map_or(0, |model| model.n_items() as usize)
        .saturating_sub(apps.len());
    let mut icons: Vec<Option<gio::Icon>> = vec![None; added];
    icons.extend(apps.iter().map(AppInfoExt::icon));
    with_icons(&dropdown, icons);
    shown.show(
        ids.iter()
            .position(|id| *id == current)
            .and_then(|at| apps.get(at)),
    );
    dropdown.upcast()
}

/// The icon of each line of the terminal's drop-down: the app that runs the command, where one says so.
fn icons_of_commands(
    dropdown: &gtk::DropDown,
    installed: &[(&str, &str)],
) -> Vec<Option<gio::Icon>> {
    let apps = gio::AppInfo::all();
    let icon = |command: &str| {
        apps.iter()
            .find(|app| runs(app, command))
            .and_then(AppInfoExt::icon)
    };
    let Some(model) = dropdown.model() else {
        return Vec::new();
    };
    (0..model.n_items())
        .map(|at| {
            let said = model.item(at).and_downcast::<gtk::StringObject>()?.string();
            let (command, _) = installed.iter().find(|(_, label)| *label == said)?;
            icon(command)
        })
        .collect()
}

/// Whether `app` starts `command`. An app started over D-Bus may have no command line at all.
fn runs(app: &gio::AppInfo, command: &str) -> bool {
    app.commandline().is_some_and(|line| {
        line.to_string_lossy()
            .split_whitespace()
            .next()
            .and_then(|program| std::path::Path::new(program).file_name())
            .is_some_and(|name| name == command)
    })
}

/// Draws each line of `dropdown`, closed and open, with its app's icon; the open list ticks the chosen one.
fn with_icons(dropdown: &gtk::DropDown, icons: Vec<Option<gio::Icon>>) {
    let icons = Rc::new(icons);
    for in_list in [false, true] {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let image = gtk::Image::new();
            image.set_pixel_size(20);
            let label = gtk::Label::new(None);
            label.set_xalign(0.0);
            label.set_hexpand(true);
            line.append(&image);
            line.append(&label);
            if in_list {
                let tick = gtk::Image::from_icon_name("object-select-symbolic");
                item.bind_property("selected", &tick, "opacity")
                    .transform_to(|_, on: bool| Some(if on { 1.0 } else { 0.0 }))
                    .sync_create()
                    .build();
                line.append(&tick);
            }
            item.set_child(Some(&line));
        });
        factory.connect_bind({
            let (dropdown, icons) = (dropdown.downgrade(), icons.clone());
            move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let (Some(line), Some(said)) = (
                    item.child(),
                    item.item().and_downcast::<gtk::StringObject>(),
                ) else {
                    return;
                };
                let image = line.first_child().and_downcast::<gtk::Image>();
                let label = image
                    .as_ref()
                    .and_then(|image| image.next_sibling())
                    .and_downcast::<gtk::Label>();
                let (Some(image), Some(label)) = (image, label) else {
                    return;
                };
                label.set_label(&said.string());
                let model = dropdown.upgrade().and_then(|dropdown| dropdown.model());
                let icon = model.and_then(|model| {
                    (0..model.n_items())
                        .find(|&at| model.item(at).as_ref() == Some(said.upcast_ref()))
                        .and_then(|at| icons.get(at as usize).cloned().flatten())
                });
                image.set_visible(icon.is_some());
                if let Some(icon) = icon {
                    image.set_from_gicon(&icon);
                }
            }
        });
        if in_list {
            dropdown.set_list_factory(Some(&factory));
        } else {
            dropdown.set_factory(Some(&factory));
        }
    }
}

/// The ways into the pages under Apps: what opens at login, once that page is there, and the optional tools.
fn doors() -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.set_homogeneous(true);
    if super::find("startup").is_some_and(|pane| !pane.names.hidden) {
        let (card, note) = door("startup", "Startup apps", |p| &p.sys_orange, WINDOW);
        line.append(&card);
        if let Some(said) = super::startup::door_said() {
            note.set_label(&said);
            note.set_visible(true);
        }
    }
    let (card, note) = door("features", "Optional tools", |p| &p.sys_purple, WRENCH);
    line.append(&card);
    glib::spawn_future_local(async move {
        if let Ok(Some(said)) = gio::spawn_blocking(features::door_said).await {
            note.set_label(&said);
            note.set_visible(true);
        }
    });
    line
}

/// A card that is one button: a tile, the page's name over what is in it, and an arrow. The note starts unsaid.
fn door(
    to: &'static str,
    title: &str,
    colour: fn(&Palette) -> &str,
    sign: &'static str,
) -> (gtk::Box, gtk::Label) {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let tile = ui::tile(32, colour, sign);
    line.append(&tile);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 1);
    words.set_hexpand(true);
    words.set_valign(gtk::Align::Center);
    let name = gtk::Label::new(Some(title));
    name.add_css_class("row-label");
    name.set_xalign(0.0);
    let note = ui::note("");
    note.set_visible(false);
    words.append(&name);
    words.append(&note);
    line.append(&words);
    let arrow = gtk::Image::from_icon_name("go-next-symbolic");
    arrow.add_css_class("apps-arrow");
    line.append(&arrow);
    let button = gtk::Button::new();
    button.set_child(Some(&line));
    button.add_css_class("row");
    button.add_css_class("door");
    button.set_widget_name(&format!("apps:door:{to}"));
    ui::name(&button, title);
    button.connect_clicked(move |button| {
        let _ = button.activate_action("win.show-pane", Some(&to.to_variant()));
    });
    let card = ui::group();
    card.append(&button);
    (card, note)
}

fn on_path(command: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(command).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_under(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(next) = child {
            found.extend(all_under(&next));
            child = next.next_sibling();
        }
        found
    }

    fn named(root: &gtk::Widget, name: &str) -> gtk::Widget {
        all_under(root)
            .into_iter()
            .find(|widget| widget.widget_name() == name)
            .unwrap_or_else(|| panic!("nothing named {name}"))
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_picture_shows_what_opens_each_kind_and_follows_a_choice() {
        let (data, config) = (glib::user_data_dir(), glib::user_config_dir());
        for dir in [&data, &config] {
            assert!(
                dir.starts_with("/tmp"),
                "run in a throwaway HOME, not {}",
                dir.display()
            );
        }
        let apps = data.join("applications");
        std::fs::create_dir_all(&apps).unwrap();
        // Two apps for a kind nothing else on this laptop takes, so the choice is between these.
        for (id, name, icon) in [("one", "One", "go-home"), ("two", "Two", "go-next")] {
            std::fs::write(
                apps.join(format!("{id}.desktop")),
                format!("[Desktop Entry]\nType=Application\nName={name}\nIcon={icon}\nExec=true %u\nMimeType=x-scheme-handler/mailto;\n"),
            )
            .unwrap();
        }
        // What update-desktop-database would write: GIO looks up a kind's apps here.
        std::fs::write(
            apps.join("mimeinfo.cache"),
            "[MIME Cache]\nx-scheme-handler/mailto=one.desktop;two.desktop;\n",
        )
        .unwrap();
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("mimeapps.list"),
            "[Default Applications]\nx-scheme-handler/mailto=one.desktop\n",
        )
        .unwrap();
        gtk::init().expect("a display");
        let page = build();
        let email = named(&page, "apps:column:Email");
        let icon = || {
            all_under(&email)
                .into_iter()
                .find_map(|widget| widget.downcast::<gtk::Image>().ok())
                .and_then(|image| image.gicon())
                .and_then(|icon| gtk::prelude::IconExt::to_string(&icon))
                .map(|icon| icon.to_string())
        };
        assert!(
            icon().is_some_and(|icon| icon.contains("go-home")),
            "{:?}",
            icon()
        );
        let choice = named(&page, "apps:choice:Email")
            .downcast::<gtk::DropDown>()
            .expect("a choice");
        let model = choice.model().expect("apps");
        let two = (0..model.n_items())
            .find(|&at| {
                model
                    .item(at)
                    .and_downcast::<gtk::StringObject>()
                    .is_some_and(|item| item.string() == "Two")
            })
            .unwrap_or_else(|| {
                let listed: Vec<_> = (0..model.n_items())
                    .filter_map(|at| model.item(at).and_downcast::<gtk::StringObject>())
                    .map(|item| item.string())
                    .collect();
                panic!("no Two among {listed:?}")
            });
        choice.set_selected(two);
        assert!(
            icon().is_some_and(|icon| icon.contains("go-next")),
            "{:?}",
            icon()
        );
        // The terminal is the last row of the list it is now part of.
        let terminal = named(&page, "apps:choice:Terminal");
        let row = terminal.parent().expect("its row");
        assert!(row.next_sibling().is_none());
        assert!(
            row.parent()
                .is_some_and(|group| group.first_child() != Some(row.clone()))
        );
        named(&page, "apps:door:features");
    }
}
