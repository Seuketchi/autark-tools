//! The picture on Apps: each kind of thing, an arrow, and the app that opens it, or an empty place where none does.
//! The kind a row is pointed at, or holds the focus, is lit.

use autark_common::theme;
use gtk::gio;
use gtk::prelude::*;

use crate::icon;
use crate::ui::live;

/// How high the picture is.
const HEIGHT: i32 = 176;

pub struct Picture {
    pub frame: gtk::Overlay,
    /// One for each kind, in the order given.
    pub columns: Vec<Column>,
}

/// One kind's place in the picture.
#[derive(Clone)]
pub struct Column {
    column: gtk::Box,
    kind: gtk::DrawingArea,
    arrow: gtk::DrawingArea,
    app: gtk::Box,
}

impl Picture {
    pub fn new(kinds: impl Iterator<Item = (&'static str, &'static str)>) -> Self {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        line.set_homogeneous(true);
        line.set_margin_start(6);
        line.set_margin_end(6);
        line.set_margin_top(10);
        line.set_margin_bottom(10);
        line.set_valign(gtk::Align::Center);
        let columns: Vec<Column> = kinds
            .map(|(label, sign)| Column::new(label, sign))
            .collect();
        for one in &columns {
            line.append(&one.column);
        }
        let frame = live::picture(HEIGHT);
        frame.add_overlay(&line);
        Picture { frame, columns }
    }
}

impl Column {
    fn new(label: &str, sign: &'static str) -> Self {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 5);
        column.add_css_class("apps-column");
        column.set_widget_name(&format!("apps:column:{label}"));
        // Nine places across leave no room for "Web browser" on its bubble.
        let word = gtk::Label::new(Some(match label {
            "Web browser" => "Browser",
            other => other,
        }));
        word.add_css_class("apps-word");
        word.set_halign(gtk::Align::Center);
        let kind = drawing(38, 38);
        kind.set_draw_func({
            let column = column.downgrade();
            move |_, cr, width, _| {
                let look = theme::look();
                let size = f64::from(width);
                let lit = column.upgrade().is_some_and(|c| c.has_css_class("lit"));
                square(cr, 0.5, size - 1.0, 10.0);
                live::source(cr, &look.palette.bubble);
                let _ = cr.fill_preserve();
                let edge = if lit {
                    &look.palette.accent
                } else {
                    &look.palette.bubble_line
                };
                live::source(cr, edge);
                cr.set_line_width(if lit { 2.0 } else { 1.0 });
                let _ = cr.stroke();
                cr.translate((size - 20.0) / 2.0, (size - 20.0) / 2.0);
                live::source(cr, &look.palette.text);
                icon::stroke(cr, sign, 20.0);
            }
        });
        let arrow = drawing(12, 22);
        arrow.set_draw_func({
            let column = column.downgrade();
            move |_, cr, width, height| {
                let look = theme::look();
                let none = column.upgrade().is_some_and(|c| c.has_css_class("none"));
                let (middle, end) = (f64::from(width) / 2.0, f64::from(height) - 1.0);
                cr.set_line_width(2.0);
                cr.set_line_cap(gtk::cairo::LineCap::Round);
                cr.set_line_join(gtk::cairo::LineJoin::Round);
                cr.move_to(middle, 1.0);
                if none {
                    // Nothing to point at: the line breaks off.
                    live::source(cr, &look.palette.text2);
                    cr.set_dash(&[3.0, 5.0], 0.0);
                    cr.line_to(middle, end);
                } else {
                    live::source(cr, &look.palette.accent);
                    cr.line_to(middle, end);
                    cr.move_to(middle - 4.5, end - 4.5);
                    cr.line_to(middle, end);
                    cr.line_to(middle + 4.5, end - 4.5);
                }
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
            }
        });
        let app = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        app.set_halign(gtk::Align::Center);
        column.append(&word);
        column.append(&kind);
        column.append(&arrow);
        column.append(&app);
        Column {
            column,
            kind,
            arrow,
            app,
        }
    }

    /// Puts `chosen` under the kind, or the empty place where there is none.
    pub fn show(&self, chosen: Option<&gio::AppInfo>) {
        while let Some(old) = self.app.first_child() {
            self.app.remove(&old);
        }
        if let Some(chosen) = chosen {
            // An icon the theme cannot give shows as a plain app's, as on Graphics card.
            let known = chosen.icon().filter(|icon| {
                gtk::gdk::Display::default()
                    .is_some_and(|display| gtk::IconTheme::for_display(&display).has_gicon(icon))
            });
            let image = known.map_or_else(
                || gtk::Image::from_icon_name("application-x-executable"),
                |icon| gtk::Image::from_gicon(&icon),
            );
            image.set_pixel_size(40);
            image.set_accessible_role(gtk::AccessibleRole::Presentation);
            self.app.append(&image);
            self.column.remove_css_class("none");
        } else {
            let place = drawing(40, 40);
            place.set_draw_func(|_, cr, width, _| {
                square(cr, 1.0, f64::from(width) - 2.0, 10.0);
                live::source(cr, &theme::look().palette.text2);
                cr.set_line_width(1.5);
                cr.set_dash(&[5.0, 4.0], 0.0);
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
            });
            self.app.append(&place);
            self.column.add_css_class("none");
        }
        self.arrow.queue_draw();
    }

    /// Lights this place while `row` is under the pointer or holds the focus.
    pub fn follow(&self, row: &gtk::Box) {
        let pointer = gtk::EventControllerMotion::new();
        let focus = gtk::EventControllerFocus::new();
        let update = {
            let (column, kind) = (self.column.downgrade(), self.kind.downgrade());
            move |on: bool| {
                if let (Some(column), Some(kind)) = (column.upgrade(), kind.upgrade()) {
                    if on {
                        column.add_css_class("lit");
                    } else {
                        column.remove_css_class("lit");
                    }
                    kind.queue_draw();
                }
            }
        };
        pointer.connect_enter({
            let update = update.clone();
            move |_, _, _| update(true)
        });
        pointer.connect_leave({
            let (update, focus) = (update.clone(), focus.clone());
            move |_| update(focus.contains_focus())
        });
        focus.connect_enter({
            let update = update.clone();
            move |_| update(true)
        });
        focus.connect_leave({
            let pointer = pointer.clone();
            move |_| update(pointer.contains_pointer())
        });
        row.add_controller(pointer);
        row.add_controller(focus);
    }
}

/// A drawing that a screen reader passes by: the rows say the same.
fn drawing(width: i32, height: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .halign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area
}

/// A rounded square `side` wide, `inset` from the corner.
fn square(cr: &gtk::cairo::Context, inset: f64, side: f64, radius: f64) {
    let quarter = std::f64::consts::FRAC_PI_2;
    let (near, far) = (inset + radius, inset + side - radius);
    cr.new_path();
    cr.arc(far, near, radius, -quarter, 0.0);
    cr.arc(far, far, radius, 0.0, quarter);
    cr.arc(near, far, radius, quarter, 2.0 * quarter);
    cr.arc(near, near, radius, 2.0 * quarter, 3.0 * quarter);
    cr.close_path();
}
