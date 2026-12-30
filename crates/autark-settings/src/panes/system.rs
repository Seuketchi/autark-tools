//! System: the computer drawn with its name, what runs on it, how full its disk is and whether anything needs you,
//! over a door to each page under it with a line on how it stands. A line that can't be read is left unsaid.

use std::cell::Cell;
use std::rc::Rc;

use autark_common::{theme, wallpaper};
use gtk::glib;
use gtk::prelude::*;

use super::storage::FULL;
use super::{about, datetime, hardware, language, storage, updates};
use crate::ui::{self, live};
use crate::{icon, panes};

/// How high the picture is.
const HEIGHT: i32 = 200;

/// Storage's sign in the strokes a tile can draw.
pub(super) const DISKS: &str =
    "M4 6a8 3 0 1 0 16 0a8 3 0 1 0-16 0zM4 6v12a8 3 0 0 0 16 0V6M4 12a8 3 0 0 0 16 0";
pub(super) const TICK: &str = "M20 6L9 17l-5-5";
pub(super) const ALERT: &str = "M12 9v4M12 17h.01M10.3 3.9L1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z";

/// What could be read of how the computer stands.
#[derive(Clone, Copy, Default)]
struct Standing {
    /// Updates waiting.
    updates: Option<usize>,
    /// Bytes used, in all, and free to write to on the system's disk.
    disk: Option<(u64, u64, u64)>,
    /// The devices, and the things about them that need attention: known once they have been looked through.
    hardware: Option<(usize, usize)>,
}

impl Standing {
    fn read() -> Self {
        Standing {
            updates: updates::waiting(),
            disk: storage::space("/"),
            hardware: None,
        }
    }

    fn full(&self) -> Option<f64> {
        self.disk
            .filter(|(_, total, _)| *total > 0)
            .map(|(used, total, _)| used as f64 / total as f64)
    }

    fn badge(&self) -> Option<bool> {
        badge(
            self.updates,
            self.full(),
            self.hardware.map(|(_, wanting)| wanting),
        )
    }

    /// What `page`'s door says, and whether it asks for you.
    fn said(&self, page: &str) -> Option<(String, bool)> {
        match page {
            "updates" => self.updates.map(|count| (updates_said(count), count > 0)),
            "storage" => self.disk.map(|(_, _, free)| {
                let full = self.full().is_some_and(|full| full > FULL);
                (format!("{} free", gb(free)), full)
            }),
            "hardware" => self.hardware.map(|(devices, wanting)| match wanting {
                0 => (format!("{devices} devices"), false),
                1 => ("1 needs attention".to_owned(), true),
                count => (format!("{count} need attention"), true),
            }),
            "datetime" => glib::DateTime::now_local()
                .ok()
                .map(|now| (datetime::said(&now, autark_common::hours::twelve()), false)),
            "language" => language::current().map(|said| (said, false)),
            "about" => about::version().map(|said| (said, false)),
            _ => None,
        }
    }
}

/// Whether something needs you: `Some(false)` only when everything could be read and nothing does.
fn badge(updates: Option<usize>, full: Option<f64>, drivers: Option<usize>) -> Option<bool> {
    let wants = updates.is_some_and(|count| count > 0)
        || full.is_some_and(|full| full > FULL)
        || drivers.is_some_and(|count| count > 0);
    let known = updates.is_some() && full.is_some() && drivers.is_some();
    (wants || known).then_some(wants)
}

/// Bytes as whole gigabytes, as a disk's maker counts them.
fn gb(bytes: u64) -> String {
    format!("{} GB", (bytes as f64 / 1e9).round())
}

fn updates_said(count: usize) -> String {
    match count {
        0 => "No updates".to_owned(),
        1 => "1 update".to_owned(),
        more => format!("{more} updates"),
    }
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("System", None));
    let picture = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let doors = ui::group();
    column.append(&picture);
    column.append(&doors);
    let hardware = Rc::new(Cell::new(None));
    let fill = {
        let (picture, doors, hardware) = (picture.clone(), doors.clone(), hardware.clone());
        move || {
            let standing = Standing {
                hardware: hardware.get(),
                ..Standing::read()
            };
            ui::clear(&picture);
            picture.append(&overview(standing));
            ui::rebuild_keeping_focus(&[&doors], || {
                ui::clear(&doors);
                for to in panes::doors("system") {
                    doors.append(&door(to, standing.said(to.id)));
                }
            });
        }
    };
    fill();
    // Looking through the hardware takes a while, so what it found fills in after.
    let look = {
        let fill = fill.clone();
        move || {
            let (fill, hardware) = (fill.clone(), hardware.clone());
            glib::spawn_future_local(async move {
                let found = hardware::count().await;
                if found != hardware.get() {
                    hardware.set(found);
                    fill();
                }
            });
        }
    };
    // Read again each time it is shown, and the time once a minute has passed.
    let again = fill.clone();
    let mapped = Cell::new(false);
    page.connect_map(move |_| {
        if mapped.replace(true) {
            again();
        }
        look();
    });
    let weak = page.downgrade();
    glib::timeout_add_seconds_local(10, move || {
        let Some(page) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if page.is_mapped()
            && let Ok(now) = glib::DateTime::now_local()
            && let Some(label) =
                find(doors.upcast_ref(), "system:said:datetime").and_downcast::<gtk::Label>()
        {
            label.set_label(&datetime::said(&now, autark_common::hours::twelve()));
        }
        glib::ControlFlow::Continue
    });
    page.upcast()
}

pub(super) fn find(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if widget.widget_name() == name {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        if let Some(found) = find(&next, name) {
            return Some(found);
        }
        child = next.next_sibling();
    }
    None
}

/// A row that opens the page `to`, with how it stands before the arrow.
fn door(to: &'static panes::Pane, said: Option<(String, bool)>) -> gtk::Button {
    let glyph = if to.id == "storage" { DISKS } else { to.glyph };
    let tile = ui::tile(32, colour(to.id), glyph);
    let words = said.as_ref().map(|(words, _)| words.as_str());
    let button = ui::door(&tile, to.label, words, move |button| {
        let _ = button.activate_action("win.show-pane", Some(&to.id.to_variant()));
    });
    button.set_widget_name(&format!("system:door:{}", to.id));
    // The words the door made stand before its arrow.
    let value = button
        .child()
        .and_then(|line| line.last_child())
        .and_then(|arrow| arrow.prev_sibling());
    if let (Some((_, wants)), Some(value)) = (said, value) {
        value.set_widget_name(&format!("system:said:{}", to.id));
        if wants {
            value.add_css_class("warning");
        }
    }
    button
}

fn colour(page: &str) -> fn(&theme::Palette) -> &str {
    match page {
        "updates" => |palette| &palette.sys_green,
        "hardware" => |palette| &palette.sys_teal,
        "datetime" => |palette| &palette.sys_orange,
        "language" => |palette| &palette.sys_purple,
        _ => |palette| &palette.sys_gray,
    }
}

/// The picture: the computer, and beside it its name, version, updates and disk.
fn overview(standing: Standing) -> gtk::Overlay {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    line.append(&laptop(standing.badge()));
    let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
    words.add_css_class("system-words");
    words.set_valign(gtk::Align::Start);
    words.set_margin_top(25);
    words.set_halign(gtk::Align::Start);
    words.set_margin_start(4);
    let say = |text: &str, class: &str| {
        let label = gtk::Label::new(Some(text));
        label.add_css_class(class);
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        words.append(&label);
        label
    };
    let name = about::hostname();
    if !name.is_empty() {
        say(&name, "system-name");
    }
    if let Some(version) = about::version() {
        say(&version, "system-version");
    }
    if let Some(count) = standing.updates {
        say(&updates_said(count), "system-updates").set_margin_top(8);
    }
    if let (Some(full), Some((used, total, _))) = (standing.full(), standing.disk) {
        let bar = gtk::LevelBar::for_interval(0.0, 1.0);
        bar.add_css_class("system-disk");
        bar.set_size_request(262, -1);
        bar.set_margin_top(6);
        for offset in ["low", "high", "full"] {
            bar.remove_offset_value(Some(offset));
        }
        bar.add_offset_value("low", FULL);
        bar.add_offset_value("high", 1.0);
        bar.set_value(full);
        ui::name(&bar, "Disk use");
        words.append(&bar);
        say(
            &format!("{} used of {}", gb(used), gb(total)),
            "system-used",
        );
    }
    line.append(&words);
    let frame = live::picture(HEIGHT);
    frame.add_overlay(&line);
    frame
}

/// The computer, its screen showing your wallpaper, with a mark on its corner for how it stands.
fn laptop(badge: Option<bool>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(312)
        .content_height(HEIGHT - 2)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |_, cr, _, _| {
        let look = theme::look();
        // The lid.
        rounded(cr, 60.0, 25.0, 204.0, 130.0, 8.0);
        cr.set_source_rgb(0.09, 0.10, 0.11);
        let _ = cr.fill();
        let _ = cr.save();
        rounded(cr, 66.0, 31.0, 192.0, 118.0, 4.0);
        cr.clip();
        cr.translate(66.0, 31.0);
        let scene =
            wallpaper::scene_for(&look.theme.wallpaper, look.dark).unwrap_or(&wallpaper::SCENES[0]);
        wallpaper::draw(cr, scene, 192.0, 118.0);
        let _ = cr.restore();
        let _ = cr.save();
        cr.translate(142.0, 70.0);
        live::source(cr, &look.palette.accent);
        icon::stroke(cr, about::LOGO, 40.0);
        let _ = cr.restore();
        // The base, with the notch that lifts the lid.
        rounded(cr, 35.0, 155.0, 253.0, 13.0, 6.0);
        cr.set_source_rgb(0.84, 0.85, 0.86);
        let _ = cr.fill();
        rounded(cr, 142.0, 155.0, 40.0, 5.0, 2.0);
        cr.set_source_rgb(0.66, 0.68, 0.69);
        let _ = cr.fill();
        let Some(wants) = badge else {
            return;
        };
        let (colour, sign) = if wants {
            (&look.palette.warning, ALERT)
        } else {
            (&look.palette.accent, TICK)
        };
        live::disc(cr, 262.0, 31.0, 16.0, &look.palette.knob);
        live::disc(cr, 262.0, 31.0, 14.0, colour);
        cr.translate(254.0, 23.0);
        live::source(cr, &look.palette.knob);
        icon::stroke(cr, sign, 16.0);
    });
    theme::redraw_on_change(&area);
    area
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let quarter = std::f64::consts::FRAC_PI_2;
    cr.new_path();
    cr.arc(x + width - radius, y + radius, radius, -quarter, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        quarter,
    );
    cr.arc(
        x + radius,
        y + height - radius,
        radius,
        quarter,
        2.0 * quarter,
    );
    cr.arc(x + radius, y + radius, radius, 2.0 * quarter, 3.0 * quarter);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_says_fine_only_when_everything_could_be_read() {
        assert_eq!(badge(Some(0), Some(0.4), Some(0)), Some(false));
        assert_eq!(badge(Some(12), Some(0.4), Some(0)), Some(true));
        assert_eq!(badge(None, Some(0.95), None), Some(true));
        assert_eq!(badge(None, None, Some(1)), Some(true));
        assert_eq!(badge(None, Some(0.4), Some(0)), None);
        assert_eq!(badge(Some(0), None, Some(0)), None);
        assert_eq!(badge(Some(0), Some(0.4), None), None);
    }

    #[test]
    fn a_size_is_said_in_whole_gigabytes() {
        assert_eq!(gb(212_400_000_000), "212 GB");
        assert_eq!(gb(31_000_000_000), "31 GB");
        assert_eq!(gb(2_000_000_000_000), "2000 GB");
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_page_has_a_door_to_each_page_under_it_saying_how_it_stands() {
        gtk::init().expect("a display");
        let page = build();
        let doors: Vec<_> = panes::doors("system")
            .iter()
            .map(|to| {
                find(&page, &format!("system:door:{}", to.id))
                    .unwrap_or_else(|| panic!("no door to {}", to.id))
            })
            .collect();
        assert!(!doors.is_empty());
        let storage = find(&page, "system:said:storage")
            .and_downcast::<gtk::Label>()
            .expect("what the Storage door says");
        assert!(storage.text().ends_with(" GB free"), "{}", storage.text());
        // Nothing is made up where nothing can be read.
        assert!(find(&page, "system:said:updates").is_none());
    }
}
