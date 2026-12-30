//! The wallpaper picker: the scenes, and a picture of the person's own. It writes `theme.toml` and follows it, so it
//! works on whichever page holds it: Desktop & Dock does.

use std::cell::RefCell;
use std::rc::Rc;

use autark_common::theme::{self, Look};
use autark_common::wallpaper::{self, SCENES};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::{card, change, mark};

const PICTURE: &str = "picture";
/// Small enough for the four scenes, Frost and the person's picture to stand in one line.
const WALL: (i32, i32) = (89, 53);

/// Says whether a change went through, on the page's own status line.
type Report = Rc<dyn Fn(Result<(), String>)>;

/// The cards, the chosen one marked. `report` is told how each change went.
pub fn picker(report: impl Fn(Result<(), String>) + 'static) -> gtk::Widget {
    let report: Report = Rc::new(report);
    // Cards wrap onto another line when the window is narrow, instead of making it wider.
    let line = gtk::FlowBox::builder()
        .css_classes(["wallpapers"])
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(false)
        .max_children_per_line(16)
        .column_spacing(12)
        .row_spacing(10)
        .halign(gtk::Align::Start)
        .build();
    let mut walls: Vec<(&'static str, gtk::Button)> = SCENES
        .iter()
        .map(|scene| {
            let face = gtk::DrawingArea::builder()
                .content_width(WALL.0)
                .content_height(WALL.1)
                .build();
            face.set_draw_func(move |_, cr, width, height| {
                // Linen has a dark scene; the card shows the one the theme would.
                let shown = wallpaper::scene_for(scene.id, theme::look().dark).unwrap_or(scene);
                wallpaper::draw(cr, shown, f64::from(width), f64::from(height))
            });
            theme::redraw_on_change(&face);
            let report = report.clone();
            let button = card(&face, scene.label, move || {
                change("wallpaper", scene.id.into(), |result| report(result));
            });
            (scene.id, button)
        })
        .collect();
    let picture = gtk::Picture::new();
    picture.set_content_fit(gtk::ContentFit::Cover);
    let face = gtk::Overlay::builder()
        .width_request(WALL.0)
        .height_request(WALL.1)
        .child(&picture)
        .build();
    let plus = gtk::Image::from_icon_name("list-add-symbolic");
    plus.add_css_class("choose");
    face.add_overlay(&plus);
    let weak = picture.downgrade();
    walls.push((
        PICTURE,
        card(&face, "Picture…", move || {
            if let Some(picture) = weak.upgrade() {
                choose(&picture, report.clone());
            }
        }),
    ));
    for (_, button) in &walls {
        line.append(button);
        // The button is what takes focus, not its wrapper.
        if let Some(wrapper) = button.parent() {
            wrapper.set_focusable(false);
        }
    }

    // The listener runs on every frame of a fade, so only another choice is shown anew.
    let last = RefCell::new(None::<String>);
    let show = move |look: &Look| {
        let chosen = &look.theme.wallpaper;
        if last.replace(Some(chosen.clone())).as_ref() == Some(chosen) {
            return;
        }
        if wallpaper::is_picture(chosen) {
            mark(&walls, PICTURE);
            picture.set_filename(Some(wallpaper::picture_path(chosen)));
        } else {
            mark(&walls, chosen);
            picture.set_paintable(gdk::Paintable::NONE);
        }
    };
    show(&theme::look());
    // The listener goes with the line: Desktop & Dock is built anew on each visit.
    theme::on_fade(&line, move || show(&theme::look()));
    line.upcast()
}

/// Asks for a picture and makes it the wallpaper.
fn choose(picture: &gtk::Picture, report: Report) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Pictures"));
    filter.add_mime_type("image/*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title("Choose a picture")
        .modal(true)
        .filters(&filters)
        .default_filter(&filter)
        .build();
    let pictures = glib::user_special_dir(glib::UserDirectory::Pictures);
    if let Some(folder) = pictures {
        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
    }
    let window = picture.root().and_downcast::<gtk::Window>();
    dialog.open(
        window.as_ref(),
        gio::Cancellable::NONE,
        move |chosen| match chosen {
            Ok(file) => {
                if let Some(path) = file.path() {
                    change(
                        "wallpaper",
                        path.to_string_lossy().as_ref().into(),
                        |result| report(result),
                    );
                }
            }
            Err(error)
                if error.matches(gtk::DialogError::Dismissed)
                    || error.matches(gtk::DialogError::Cancelled) => {}
            Err(error) => report(Err(format!("Couldn’t open the file chooser: {error}"))),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_picker_thrown_away_lets_its_cards_go() {
        gtk::init().expect("a display");
        let line = picker(|_| ());
        let card = line
            .first_child()
            .and_then(|child| child.first_child())
            .expect("a card")
            .downgrade();
        drop(line);
        crate::ui::tests::settle(100);
        assert!(
            card.upgrade().is_none(),
            "held by a listener that never goes"
        );
    }
}
