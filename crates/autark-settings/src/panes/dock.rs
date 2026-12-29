//! Desktop & Dock: a small desktop that tries each choice, the wallpaper, the doors to the Island, the Launcher and
//! the Terminal, `dock.toml`, which the dock watches, and the widgets' "show on desktop" in the notification centre's
//! own state file, which it watches too.

mod picture;

use std::time::Duration;

use autark_common::theme::Palette;
use gtk::glib;
use gtk::prelude::*;

use super::appearance::wallpaper;
use crate::{bus, config, ui};
use picture::{Choices, Preview, Side};

#[zbus::proxy(
    interface = "org.autark.Notifications1",
    default_service = "org.autark.Notifications1",
    default_path = "/org/autark/Notifications"
)]
trait Notifications {
    fn edit_widgets(&self) -> zbus::Result<()>;
}

const POSITIONS: [(&str, &str); 3] = [("left", "Left"), ("bottom", "Bottom"), ("right", "Right")];

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Desktop & Dock", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    let document = config::read("dock");
    let report = {
        let status = status.clone();
        move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        }
    };
    let set = {
        let report = report.clone();
        move |key: &'static str, value: toml_edit::Value| {
            ui::kept(
                config::edit("dock", |document| config::set_in(document, key, value)),
                &report,
            )
        }
    };

    let size = config::get_int(&document, "size")
        .unwrap_or(52)
        .clamp(32, 80);
    let magnify = config::get_bool(&document, "magnify").unwrap_or(true);
    let dots = config::get_bool(&document, "dots").unwrap_or(true);
    let position = config::get_str(&document, "position").unwrap_or_else(|| "bottom".into());
    let hides = config::get_bool(&document, "autohide").unwrap_or(false);
    let preview = Preview::new(Choices {
        size: size as f64,
        magnify,
        dots,
        side: side(&position),
        autohide: hides,
    });
    column.append(&preview.frame);
    column.append(&ui::section(
        "Wallpaper",
        None,
        &wallpaper::picker(report.clone()),
    ));
    column.append(&doors());

    let dock = ui::group();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let value = gtk::Label::new(Some(&format!("{size} px")));
    value.add_css_class("value");
    value.set_width_chars(6);
    value.set_xalign(1.0);
    let debounce = ui::Debounce::saving();
    line.append(&ui::slider(32.0, 80.0, 1.0, size as f64, "", "", {
        let (value, set, preview) = (value.clone(), set.clone(), preview.clone());
        move |size| {
            let size = size.round() as i64;
            value.set_label(&format!("{size} px"));
            preview.change(|choices| choices.size = size as f64);
            let set = set.clone();
            debounce.run(Duration::from_millis(250), move || set("size", size.into()));
        }
    }));
    line.append(&value);
    dock.append(&ui::row("Size", None, &line));

    let magnified = ui::switch(magnify, {
        let (set, preview) = (set.clone(), preview.clone());
        move |on| {
            preview.change(|choices| choices.magnify = on);
            set("magnify", on.into())
        }
    });
    dock.append(&ui::row("Magnify icons on hover", None, &magnified));
    let dotted = ui::switch(dots, {
        let (set, preview) = (set.clone(), preview.clone());
        move |on| {
            preview.change(|choices| choices.dots = on);
            set("dots", on.into())
        }
    });
    dock.append(&ui::row("Show dots under running apps", None, &dotted));
    let sides = ui::segmented(&POSITIONS, &position, {
        let (set, preview) = (set.clone(), preview.clone());
        move |position| {
            preview.change(|choices| choices.side = side(position));
            set("position", position.into())
        }
    });
    dock.append(&ui::row("Position on screen", None, &sides));
    let autohide = ui::switch(hides, {
        let set = set.clone();
        move |on| {
            preview.change(|choices| choices.autohide = on);
            set("autohide", on.into())
        }
    });
    dock.append(&ui::row(
        "Hide and show the dock automatically",
        None,
        &autohide,
    ));
    column.append(&ui::section("Dock", None, &dock));

    let desktop = ui::group();
    let widgets = config::state_path("widgets");
    let shown = config::get_bool(&config::read_path(&widgets), "desktop").unwrap_or(false);
    let switch = ui::switch(shown, {
        let report = report.clone();
        move |on| {
            let mut document = config::read_path(&widgets);
            config::set_in(&mut document, "desktop", on);
            ui::kept(config::write_path(&widgets, &document), &report)
        }
    });
    desktop.append(&ui::row(
        "Show widgets on the desktop",
        Some("The clock and the pinned note, from the notification centre’s Widgets"),
        &switch,
    ));
    let edit =
        ui::button("Edit widgets…", move |_| {
            let report = report.clone();
            glib::spawn_future_local(async move {
                let opened = async {
                    NotificationsProxy::new(&bus::session().await?)
                        .await?
                        .edit_widgets()
                        .await
                };
                report(opened.await.map_err(|error| {
                    bus::message(error, "The notification centre (autark-notifyd)")
                }));
            });
        });
    desktop.append(&ui::row(
        "Widgets",
        Some("Choose them in the notification centre"),
        &edit,
    ));
    column.append(&ui::section("Desktop", None, &desktop));
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// `dock.toml`'s `position`.
fn side(position: &str) -> Side {
    match position {
        "left" => Side::Left,
        "right" => Side::Right,
        _ => Side::Bottom,
    }
}

/// The ways to the pages under this one, side by side.
fn doors() -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    line.set_homogeneous(true);
    for to in super::doors("dock") {
        let colour: fn(&Palette) -> &str = if to.id == "launcher" {
            |palette| &palette.sys_purple
        } else {
            |palette| &palette.sys_gray
        };
        let group = ui::group();
        group.set_hexpand(true);
        group.append(&ui::door(
            &ui::tile(32, colour, to.glyph),
            to.label,
            None,
            move |door| {
                let _ = door.activate_action("win.show-pane", Some(&to.id.to_variant()));
            },
        ));
        line.append(&group);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_leads_to_the_picker_here() {
        for query in ["wallpaper", "background"] {
            let hit = &crate::panes::search(query)[0];
            assert_eq!((hit.pane, hit.row), ("dock", Some("Wallpaper")), "{query}");
        }
    }

    fn all(widget: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        found.push(widget.clone());
        let mut child = widget.first_child();
        while let Some(next) = child {
            all(&next, found);
            child = next.next_sibling();
        }
    }

    fn find(page: &gtk::Widget, wanted: impl Fn(&gtk::Widget) -> bool) -> gtk::Widget {
        let mut found = Vec::new();
        all(page, &mut found);
        found.into_iter().find(wanted).expect("a widget")
    }

    fn labelled_as(page: &gtk::Widget, text: &str) -> gtk::Widget {
        find(page, |widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
        })
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_page_has_the_picture_the_picker_and_three_doors_over_the_docks_rows() {
        use crate::ui::tests::{settle, shown};
        let file = config::path("dock");
        assert!(file.starts_with("/tmp"), "not the real {}", file.display());
        std::fs::create_dir_all(file.parent().expect("a folder")).unwrap();
        std::fs::write(&file, "").unwrap();
        gtk::init().expect("a display");
        crate::load_css();
        let page = build();
        let window = gtk::Window::new();
        window.set_default_size(720, 900);
        window.add_css_class("settings");
        window.set_child(Some(&page));
        window.present();
        settle(600);

        let at = |widget: &gtk::Widget| {
            widget
                .compute_point(&page, &gtk::graphene::Point::zero())
                .expect("on the page")
        };
        let y = |text| at(&labelled_as(&page, text)).y();
        let picture = find(&page, |widget| widget.has_css_class("picture"));
        assert!(at(&picture).y() < y("Wallpaper"), "the picture comes first");
        assert!(y("Wallpaper") < y("Island"));
        assert!(y("Island") < y("Dock") && y("Dock") < y("Size"));
        assert!(y("Island") == y("Launcher") && y("Launcher") == y("Terminal"));

        // A choice is tried on the picture: the dock moves to the left edge.
        let before = shown(&picture, 29, 102);
        std::iter::successors(Some(labelled_as(&page, "Left")), gtk::Widget::parent)
            .find_map(|widget| widget.downcast::<gtk::ToggleButton>().ok())
            .expect("its button")
            .set_active(true);
        settle(800);
        assert_ne!(shown(&picture, 29, 102), before, "the dock is there now");
        assert_eq!(
            config::get_str(&config::read("dock"), "position").as_deref(),
            Some("left")
        );
        window.close();
    }
}
