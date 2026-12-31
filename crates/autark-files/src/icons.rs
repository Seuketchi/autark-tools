//! The design's icons, drawn in the colours of the theme's tokens: the two-tone folder with up to three of the things
//! in it peeking out (and an emblem for the usual places), a drawn page for each kind of file, and the drive. Links
//! wear a small arrow, broken ones are faint. A file with a thumbnail shows that instead. Everything stands on one
//! line, the foot of its box.

use std::cell::RefCell;
use std::f64::consts::{FRAC_PI_2, PI};
use std::path::Path;
use std::rc::Rc;

use gtk::cairo::{Context, ImageSurface};
use gtk::gdk::RGBA;
use gtk::gio;
use gtk::prelude::*;

use autark_common::theme::{self, Palette};

use crate::entry::{Category, Entry};
pub use crate::thumbnails::Peek;
use crate::thumbnails::{Thumbnails, Want};

/// A folder as designed, and the size of each thing peeking out of it.
const FOLDER: (f64, f64) = (88.0, 66.0);
const PEEK: (f64, f64) = (24.0, 30.0);
/// A folder drawn no wider than this is too small for what is in it to be made out.
const PEEKS_FROM: f64 = 40.0;
/// A drive as designed.
const DRIVE: (f64, f64) = (132.0, 92.0);
/// A box no higher than this holds an icon of the list: centred, with a glyph in place of the drawing's marks.
const SMALL: i32 = 24;

/// What is drawn for a file that has no picture of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Art {
    Report,
    Notes,
    Table,
    Code,
    Zip,
    Audio,
    Video,
    Slides,
    Picture,
    Blank,
}

impl Art {
    /// How many times as wide as high the drawing is.
    fn ratio(self) -> f64 {
        match self {
            Art::Audio => 1.4,
            Art::Video | Art::Slides => 16.0 / 9.0,
            Art::Picture => 1.5,
            _ => 0.76,
        }
    }

    /// What stands for the drawing where there is no room for it.
    fn glyph(self) -> Option<Glyph> {
        match self {
            Art::Report | Art::Notes | Art::Table | Art::Slides => Some(Glyph::Lines),
            Art::Code => Some(Glyph::Code),
            Art::Zip => Some(Glyph::Archive),
            Art::Audio => Some(Glyph::Note),
            Art::Video => Some(Glyph::Play),
            Art::Picture => Some(Glyph::Picture),
            Art::Blank => None,
        }
    }
}

/// Which drawing a file gets.
pub fn art_of(entry: &Entry) -> Art {
    const TABLES: [&str; 5] = [
        "text/csv",
        "text/tab-separated-values",
        "application/vnd.oasis.opendocument.spreadsheet",
        "application/vnd.ms-excel",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ];
    const SLIDES: [&str; 3] = [
        "application/vnd.oasis.opendocument.presentation",
        "application/vnd.ms-powerpoint",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ];
    // Office files are zips inside: they are asked for before the archives.
    const NOTES: [&str; 5] = [
        "application/msword",
        "application/rtf",
        "application/vnd.oasis.opendocument.text",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "application/epub+zip",
    ];
    if entry.is_dir {
        return Art::Blank;
    }
    let kind = entry.content_type.as_str();
    let any_of = |kinds: &[&str]| {
        kinds
            .iter()
            .any(|parent| gio::content_type_is_a(kind, parent))
    };
    if any_of(&["application/pdf"]) {
        Art::Report
    } else if any_of(&TABLES) {
        Art::Table
    } else if any_of(&SLIDES) {
        Art::Slides
    } else if any_of(&NOTES) {
        Art::Notes
    } else if kind == "text/x-log" {
        Art::Code
    } else {
        match entry.category() {
            Category::Image => Art::Picture,
            Category::Video => Art::Video,
            Category::Audio => Art::Audio,
            Category::Archive => Art::Zip,
            Category::Code => Art::Code,
            Category::Document => Art::Notes,
            Category::Folder | Category::Other => Art::Blank,
        }
    }
}

/// A broken link is drawn at this opacity.
const BROKEN_OPACITY: f64 = 0.45;

/// A small picture drawn inside an icon: on a page for its kind, on a folder for its place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    Lines,
    Picture,
    Play,
    Note,
    Archive,
    Code,
    Download,
    Apps,
    Desktop,
    Project,
    Area,
    Resource,
    Shelf,
}

/// The emblem a folder wears for the place it is: Desktop, Documents, Downloads (the Inbox), Pictures, Music, Videos
/// and Apps in `home`, and the PARA folders in `home`'s Documents.
pub fn emblem_of(path: &Path, home: &Path) -> Option<Glyph> {
    let name = path.file_name()?.to_str()?;
    let parent = path.parent()?;
    if parent == home {
        return match name {
            "Desktop" => Some(Glyph::Desktop),
            "Documents" => Some(Glyph::Lines),
            "Downloads" => Some(Glyph::Download),
            "Pictures" => Some(Glyph::Picture),
            "Music" => Some(Glyph::Note),
            "Videos" => Some(Glyph::Play),
            "Applications" | "Apps" => Some(Glyph::Apps),
            _ => None,
        };
    }
    if parent == home.join("Documents") {
        return match name {
            "Projects" => Some(Glyph::Project),
            "Areas" => Some(Glyph::Area),
            "Resources" => Some(Glyph::Resource),
            "Archive" => Some(Glyph::Shelf),
            _ => None,
        };
    }
    None
}

/// What an icon shows apart from its size.
#[derive(Clone, Copy, Debug)]
struct Look {
    folder: bool,
    /// A folder's emblem.
    emblem: Option<Glyph>,
    art: Art,
    link: bool,
    broken: bool,
}

impl Look {
    fn of(entry: &Entry) -> Self {
        let emblem = entry
            .is_dir
            .then(|| emblem_of(&entry.path, &gtk::glib::home_dir()))
            .flatten();
        Self {
            folder: entry.is_dir,
            emblem,
            art: art_of(entry),
            link: entry.link,
            broken: entry.broken,
        }
    }

    /// An icon `width` × `height` that draws this look; a folder shows what is in `peeks` when it is drawn.
    fn area(self, width: i32, height: i32, peeks: Rc<RefCell<Rc<[Peek]>>>) -> gtk::DrawingArea {
        let area = drawing(width, height, move |area, cr, width, height, palette| {
            if self.folder {
                let selected = (height <= SMALL && on_selected_row(area, palette))
                    .then(|| on_selection(palette));
                let palette = selected.as_ref().unwrap_or(palette);
                draw_two_tone(cr, width, height, palette, &peeks.borrow());
                on_the_front(cr, width, height, palette, self.emblem, self.link);
            } else {
                draw_file(cr, width, height, palette, self.art);
                if self.link {
                    let (x, y, _, h) = placed(width, height, self.art.ratio());
                    let r = (h / 8.0).max(3.0);
                    link_badge(cr, x + r, y + h - r, r);
                }
            }
        });
        // files.css gives a selected row's folder another colour, which says to draw it light.
        if self.folder {
            area.add_css_class("folder-icon");
        }
        if self.broken {
            area.set_opacity(BROKEN_OPACITY);
        }
        area
    }
}

/// A widget `width` × `height` showing the entry: its thumbnail if it has one or one can be made, otherwise the
/// drawn icon.
pub fn icon(entry: &Entry, width: i32, height: i32, thumbnails: &Thumbnails) -> gtk::Widget {
    let look = Look::of(entry);
    if entry.is_dir {
        return folder_icon(entry, look, width, height, thumbnails).upcast();
    }
    let drawn = document(entry, look, width, height);
    if !Thumbnails::can_make(entry) {
        return drawn;
    }
    let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    holder.set_halign(gtk::Align::Center);
    holder.append(&drawn);
    let weak = holder.downgrade();
    let tracked = holder.downgrade();
    // Asked again before the thumbnail is made: once the view has let go of this icon nobody needs it, and the view
    // binds more items than it shows, so only the ones that are in its window (and a row beyond) are made now.
    let wanted = move || wanted_by(tracked.upgrade().as_ref().map(Cast::upcast_ref));
    thumbnails.request(entry, wanted, move |surface| {
        let Some(holder) = weak.upgrade() else { return };
        // Drawn scaled into the icon's box, so a big image never makes the tile bigger.
        let picture = drawing(width, height, move |_, cr, width, height, palette| {
            let (x, y, w, h) = paint_thumbnail(cr, &surface, width, height, palette);
            if look.art == Art::Video {
                play_disc(cr, x + w / 2.0, y + h / 2.0, w, palette);
            }
            if look.link {
                // The thumbnail's own corner, not the box's.
                link_badge(cr, x + 8.0, y + h - 8.0, 6.0);
            }
        });
        while let Some(child) = holder.first_child() {
            holder.remove(&child);
        }
        holder.append(&picture);
    });
    holder.upcast()
}

/// A folder's icon, which looks into the folder once it is on screen, if it is drawn big enough to show anything.
fn folder_icon(
    entry: &Entry,
    look: Look,
    width: i32,
    height: i32,
    thumbnails: &Thumbnails,
) -> gtk::DrawingArea {
    let peeks: Rc<RefCell<Rc<[Peek]>>> = Rc::default();
    let area = look.area(width, height, peeks.clone());
    let (_, _, drawn, _) = placed(width, height, FOLDER.0 / FOLDER.1);
    if drawn > PEEKS_FROM {
        let weak = area.downgrade();
        let tracked = area.downgrade();
        let wanted = move || wanted_by(tracked.upgrade().as_ref().map(Cast::upcast_ref));
        thumbnails.peek(entry, wanted, move |found| {
            if let Some(area) = weak.upgrade() {
                peeks.replace(found);
                area.queue_draw();
            }
        });
    }
    area
}

/// A folder `width` wide with `peeks` inside it.
#[allow(
    dead_code,
    reason = "for the pages about a folder, in later Files tickets"
)]
pub fn folder(width: i32, peeks: &[Peek]) -> gtk::DrawingArea {
    let peeks: Vec<Peek> = peeks.to_vec();
    let height = (f64::from(width) * FOLDER.1 / FOLDER.0).round() as i32;
    let height = height + room(height);
    drawing(width, height, move |_, cr, width, height, palette| {
        draw_two_tone(cr, width, height, palette, &peeks);
    })
}

/// A drive `width` wide. `light` is the colour its light burns in; with none it is dark.
#[allow(
    dead_code,
    reason = "for the drive page and the sidebar, in later Files tickets"
)]
pub fn drive(width: i32, light: Option<fn(&Palette) -> &str>) -> gtk::DrawingArea {
    let height = (f64::from(width) * DRIVE.1 / DRIVE.0).round() as i32;
    drawing(width, height, move |_, cr, width, height, palette| {
        draw_drive(cr, width, height, palette, light);
    })
}

/// How round a thumbnail's corners are, and how strong its hairline (a share of the text colour).
const THUMB_RADIUS: f64 = 4.0;
const THUMB_EDGE: f64 = 0.16;

/// Paints `surface` as large as fits `width` × `height`, on its floor, with small round corners, a shadow and a 1 px
/// hairline, so a picture as pale as the ground (a scan, a screenshot) still has an edge. Gives where it went: x, y,
/// the width and the height.
fn paint_thumbnail(
    cr: &Context,
    surface: &ImageSurface,
    width: i32,
    height: i32,
    palette: &Palette,
) -> (f64, f64, f64, f64) {
    let (w, h) = (f64::from(surface.width()), f64::from(surface.height()));
    let floor = f64::from(height - room(height));
    let scale = (f64::from(width) / w).min(floor / h);
    let (dw, dh) = ((w * scale).round(), (h * scale).round());
    let (x, y) = (((f64::from(width) - dw) / 2.0).round(), floor - dh);
    let radius = THUMB_RADIUS.min(dw / 2.0).min(dh / 2.0);
    shadow(cr, x, y, dw, dh, radius, palette);
    let _ = cr.save();
    rounded(cr, x, y, dw, dh, radius);
    cr.clip();
    cr.translate(x, y);
    cr.scale(dw / w, dh / h);
    let _ = cr.set_source_surface(surface, 0.0, 0.0);
    cr.source().set_filter(gtk::cairo::Filter::Good);
    let _ = cr.paint();
    let _ = cr.restore();
    // The hairline sits half a pixel inside, so it is one crisp pixel on the picture's own edge.
    hairline(cr, x, y, dw, dh, radius, &palette.text, THUMB_EDGE);
    (x, y, dw, dh)
}

/// Whether the icon is gone, on its scrolling view's screen (a little beyond it counts), or not yet.
fn wanted_by(icon: Option<&gtk::Widget>) -> Want {
    /// How far past the window an icon still counts as on screen, so scrolling finds them made.
    const BEYOND: f32 = 120.0;
    let Some(icon) = icon else {
        return Want::Gone;
    };
    let Some(scroller) = icon.ancestor(gtk::ScrolledWindow::static_type()) else {
        // Not in a view, so there is nothing to scroll. It is asked first as it is built, before it is put anywhere:
        // until it is in a window, nobody knows whether it will be on screen.
        return if icon.root().is_some() {
            Want::Now
        } else {
            Want::Later
        };
    };
    let Some(bounds) = icon.compute_bounds(&scroller) else {
        return Want::Later;
    };
    let (width, height) = (scroller.width() as f32, scroller.height() as f32);
    let on = bounds.x() < width + BEYOND
        && bounds.x() + bounds.width() > -BEYOND
        && bounds.y() < height + BEYOND
        && bounds.y() + bounds.height() > -BEYOND
        && icon.is_mapped()
        // Not laid out yet, it would seem to be at the top.
        && icon.width() > 0;
    if on { Want::Now } else { Want::Later }
}

fn area(width: i32, height: i32) -> gtk::DrawingArea {
    gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .halign(gtk::Align::Center)
        .build()
}

/// A picture `width` × `height` drawn in the theme's colours, redrawn when they change. It says nothing a name
/// beside it does not.
fn drawing(
    width: i32,
    height: i32,
    draw: impl Fn(&gtk::DrawingArea, &Context, i32, i32, &Palette) + 'static,
) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .halign(gtk::Align::Center)
        // Its own height in a taller row: what is drawn goes by it.
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area.set_draw_func(move |area, cr, width, height| {
        draw(area, cr, width, height, &theme::look().palette);
    });
    area
}

fn paint(cr: &Context, colour: &RGBA) {
    cr.set_source_rgba(
        f64::from(colour.red()),
        f64::from(colour.green()),
        f64::from(colour.blue()),
        f64::from(colour.alpha()),
    );
}

/// Fits a `w` × `h` design box into the area, centred.
fn fit(cr: &Context, width: i32, height: i32, w: f64, h: f64) {
    let scale = (f64::from(width) / w).min(f64::from(height) / h);
    cr.translate(
        (f64::from(width) - w * scale) / 2.0,
        (f64::from(height) - h * scale) / 2.0,
    );
    cr.scale(scale, scale);
}

/// The room kept under a drawing for its shadow. Folders keep it too, so that everything stands on one line.
fn room(height: i32) -> i32 {
    if height > SMALL { 3 } else { 0 }
}

/// Where something `ratio` times as wide as high goes in `width` × `height`: as large as fits, centred, standing on
/// the floor (in the middle of a list's small box). Gives x, y, the width and the height.
fn placed(width: i32, height: i32, ratio: f64) -> (f64, f64, f64, f64) {
    let floor = f64::from(height - room(height));
    let w = f64::from(width).min(floor * ratio).round();
    let h = (w / ratio).round().min(floor);
    let x = ((f64::from(width) - w) / 2.0).round();
    let y = if height > SMALL {
        floor - h
    } else {
        ((floor - h) / 2.0).round()
    };
    (x, y, w, h)
}

/// A path round the box `x, y, w, h` with corners of radius `r`.
fn rounded(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// Fills the path there is with a token's colour.
fn fill(cr: &Context, colour: &str) {
    theme::set_source(cr, colour, 1.0);
    let _ = cr.fill();
}

/// A filled box with round corners.
fn slab(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64, colour: &str) {
    rounded(cr, x, y, w, h, r);
    fill(cr, colour);
}

/// A 1 px line just inside the edge of a box.
#[allow(clippy::too_many_arguments)]
fn hairline(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64, colour: &str, alpha: f64) {
    rounded(cr, x + 0.5, y + 0.5, w - 1.0, h - 1.0, r - 0.5);
    theme::set_source(cr, colour, alpha);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

/// The soft shadow something lying on the sheet casts.
fn shadow(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64, palette: &Palette) {
    // Stacked, they thin out from the edge; the lowest reaches the foot of the room kept for it.
    for grow in [2.0, 1.5, 1.0, 0.5, 0.0] {
        rounded(
            cr,
            x - grow,
            y - grow + 1.0,
            w + 2.0 * grow,
            h + 2.0 * grow,
            r + grow,
        );
        theme::set_source(cr, &palette.shadow, 0.025);
        let _ = cr.fill();
    }
}

/// The two-tone folder: the back with its tab, up to three things from inside, and the front with its lit edge over
/// their feet. Drawn too small to make them out, it shows none.
fn draw_two_tone(cr: &Context, width: i32, height: i32, palette: &Palette, peeks: &[Peek]) {
    let (x, y, w, _) = placed(width, height, FOLDER.0 / FOLDER.1);
    let scale = w / FOLDER.0;
    let _ = cr.save();
    cr.translate(x, y);
    cr.scale(scale, scale);
    cr.new_sub_path();
    cr.arc(6.0, 8.0, 6.0, PI, 1.5 * PI);
    cr.line_to(28.0, 2.0);
    cr.line_to(36.0, 9.0);
    cr.arc(82.0, 15.0, 6.0, -FRAC_PI_2, 0.0);
    cr.line_to(88.0, 56.0);
    cr.line_to(0.0, 56.0);
    cr.close_path();
    fill(cr, &palette.folder_back);
    if w > PEEKS_FROM {
        for (peek, (left, top)) in peeks.iter().zip([(8.0, 14.0), (32.5, 12.0), (57.0, 15.0)]) {
            draw_peek(cr, left, top, peek, palette);
        }
    }
    slab(cr, 0.0, 30.0, 88.0, 36.0, 6.0, &palette.folder_front);
    cr.move_to(6.0, 30.7);
    cr.line_to(82.0, 30.7);
    theme::set_source(cr, &palette.folder_edge, 1.0);
    cr.set_line_width(1.2 * scale.max(0.7) / scale);
    let _ = cr.stroke();
    let _ = cr.restore();
}

/// One thing peeking out of a folder, on the folder's own grid: its picture, filling a small card, or a page.
fn draw_peek(cr: &Context, x: f64, y: f64, peek: &Peek, palette: &Palette) {
    let (w, h) = PEEK;
    let _ = cr.save();
    rounded(cr, x, y, w, h, 2.0);
    cr.clip();
    match peek {
        Peek::Page => {
            slab(cr, x, y, w, h, 0.0, &palette.paper);
            slab(cr, x + 4.0, y + 5.0, 12.0, 1.6, 0.7, &palette.paper_ink);
            slab(cr, x + 4.0, y + 9.0, 16.0, 1.6, 0.7, &palette.paper_line);
        }
        Peek::Picture(surface) => {
            let (pw, ph) = (f64::from(surface.width()), f64::from(surface.height()));
            let cover = (w / pw).max(h / ph);
            cr.translate(x + (w - pw * cover) / 2.0, y + (h - ph * cover) / 2.0);
            cr.scale(cover, cover);
            let _ = cr.set_source_surface(surface, 0.0, 0.0);
            cr.source().set_filter(gtk::cairo::Filter::Good);
            let _ = cr.paint();
        }
    }
    let _ = cr.restore();
}

/// The colours of a list's folder on a selected row, which is filled with the accent: its own would vanish into
/// that, so it takes the colour of the row's words, its back a shade towards the fill.
fn on_selection(palette: &Palette) -> Palette {
    let mut selected = palette.clone();
    selected.folder_front = palette.on_accent.clone();
    selected.folder_back = theme::mix(&palette.on_accent, &palette.accent, 0.7);
    selected.folder_edge = palette.on_accent.clone();
    selected
}

/// Whether the row has turned the icon's CSS colour to that of the words on the accent, as files.css does for a
/// selected one.
fn on_selected_row(area: &gtk::DrawingArea, palette: &Palette) -> bool {
    let [r, g, b] = theme::rgb(&palette.on_accent).map(|channel| channel as f32);
    let colour = area.color();
    [(colour.red(), r), (colour.green(), g), (colour.blue(), b)]
        .iter()
        .all(|(is, wanted)| (is - wanted).abs() < 0.01)
}

/// What an emblem is drawn in on the folder's front: white where it reads there, else the ink of a page.
fn emblem_ink(palette: &Palette) -> &str {
    if theme::contrast_ratio(&palette.knob, &palette.folder_front) >= 3.0 {
        &palette.knob
    } else {
        &palette.paper_ink
    }
}

/// A folder's emblem and, for a link, its arrow.
fn on_the_front(
    cr: &Context,
    width: i32,
    height: i32,
    palette: &Palette,
    emblem: Option<Glyph>,
    link: bool,
) {
    let (x, y, w, _) = placed(width, height, FOLDER.0 / FOLDER.1);
    let _ = cr.save();
    cr.translate(x, y);
    cr.scale(w / FOLDER.0, w / FOLDER.0);
    if let Some(emblem) = emblem {
        theme::set_source(cr, emblem_ink(palette), 1.0);
        draw_glyph(cr, emblem, 44.0, 48.0, 10.0);
    }
    if link {
        link_badge(cr, 12.0, 56.0, 9.0);
    }
    let _ = cr.restore();
}

/// A file's drawing: a sheet of its kind's shape with its kind's marks, or a glyph in a list's small box.
fn draw_file(cr: &Context, width: i32, height: i32, palette: &Palette, art: Art) {
    let (x, y, w, h) = placed(width, height, art.ratio());
    let radius = if w > 60.0 { 4.0 } else { 2.0 };
    let ground = match art {
        Art::Code | Art::Video => &palette.code_night,
        Art::Audio | Art::Picture => &palette.paper_wash,
        _ => &palette.paper,
    };
    let small = height <= SMALL;
    if !small {
        shadow(cr, x, y, w, h, radius, palette);
    }
    slab(cr, x, y, w, h, radius, ground);
    if small {
        if let Some(glyph) = art.glyph() {
            let ink = match art {
                Art::Code | Art::Video => &palette.code_key,
                _ => &palette.paper_green,
            };
            theme::set_source(cr, ink, 1.0);
            draw_glyph(cr, glyph, x + w / 2.0, y + h / 2.0, w.min(h) * 0.32);
        }
    } else {
        let _ = cr.save();
        rounded(cr, x, y, w, h, radius);
        cr.clip();
        cr.translate(x, y);
        draw_marks(cr, w, h, palette, art);
        let _ = cr.restore();
    }
    // A dark sheet would be lost on a dark ground.
    let edge = match art {
        Art::Code | Art::Video => &palette.border,
        _ => &palette.paper_rule,
    };
    hairline(cr, x, y, w, h, radius, edge, 1.0);
}

/// What is on a sheet `w` × `h`, its corner at the origin.
fn draw_marks(cr: &Context, w: f64, h: f64, palette: &Palette, art: Art) {
    // The pages are designed 88 wide, the wide sheets 156.
    let u = match art {
        Art::Slides => w / 156.0,
        _ => w / 88.0,
    };
    let _ = cr.save();
    // A line of writing or a bar, with round ends; a flat one has square ones.
    let bar = |x: f64, y: f64, a: f64, b: f64, colour: &str| {
        slab(cr, x * u, y * u, a * u, b * u, a.min(b) * u / 2.2, colour);
    };
    let flat = |x: f64, y: f64, a: f64, b: f64, colour: &str| {
        slab(cr, x * u, y * u, a * u, b * u, 0.0, colour);
    };
    let p = palette;
    match art {
        Art::Report => {
            bar(10.0, 12.0, 44.0, 6.0, &p.paper_ink);
            bar(10.0, 22.0, 28.0, 3.0, &p.paper_line);
            for (y, length) in [(32.0, 68.0), (38.0, 62.0), (44.0, 68.0), (50.0, 40.0)] {
                bar(10.0, y, length, 2.6, &p.paper_line);
            }
            // A chart, its last bar the one that matters.
            for (x, high) in [(12.0, 18.0), (29.0, 26.0), (46.0, 22.0)] {
                flat(x, 106.0 - high, 12.0, high, &p.paper_leaf);
            }
            flat(63.0, 66.0, 12.0, 40.0, &p.paper_green);
            flat(10.0, 106.0, 68.0, 1.0, &p.paper_line);
        }
        Art::Notes => {
            bar(10.0, 12.0, 36.0, 6.0, &p.paper_ink);
            for (y, length) in [(25.0, 66.0), (31.0, 68.0), (37.0, 44.0)] {
                bar(10.0, y, length, 2.6, &p.paper_line);
            }
            // A list, two of it done.
            for (y, length, tick) in [
                (50.0, 46.0, &p.paper_green),
                (62.0, 52.0, &p.paper_green),
                (74.0, 34.0, &p.paper_leaf),
            ] {
                slab(cr, 10.0 * u, y * u, 6.0 * u, 6.0 * u, 1.5 * u, tick);
                bar(21.0, y + 1.6, length, 2.6, &p.paper_line);
            }
            bar(10.0, 90.0, 68.0, 2.6, &p.paper_line);
            bar(10.0, 96.0, 52.0, 2.6, &p.paper_line);
        }
        Art::Table => {
            flat(0.0, 0.0, 88.0, 16.0, &p.paper_green);
            for x in [8.0, 32.0, 56.0] {
                bar(x, 6.5, 14.0, 3.0, &p.paper);
            }
            let rows = [
                (30.0, 12.0, 22.0),
                (44.0, 16.0, 12.0),
                (58.0, 10.0, 26.0),
                (72.0, 14.0, 18.0),
                (86.0, 16.0, 8.0),
                (100.0, 12.0, 20.0),
            ];
            for (n, (y, second, third)) in rows.into_iter().enumerate() {
                flat(0.0, y - 0.5, 88.0, 0.8, &p.paper_rule);
                bar(8.0, y - 9.0, 16.0, 2.8, &p.paper_line);
                bar(32.0, y - 9.0, second, 2.8, &p.paper_line);
                let marked = if n == 2 {
                    &p.paper_green
                } else {
                    &p.paper_leaf
                };
                bar(56.0, y - 9.0, third, 2.8, marked);
            }
        }
        Art::Code => {
            let lines = [
                (10.0, 22.0, &p.code_key),
                (10.0, 40.0, &p.code_note),
                (10.0, 30.0, &p.code_key),
                (18.0, 44.0, &p.code_ink),
                (18.0, 30.0, &p.code_text),
                (18.0, 50.0, &p.code_ink),
                (26.0, 34.0, &p.code_ink),
                (26.0, 26.0, &p.code_text),
                (18.0, 20.0, &p.code_key),
                (10.0, 34.0, &p.code_key),
                (18.0, 40.0, &p.code_ink),
            ];
            for (n, (x, length, colour)) in lines.into_iter().enumerate() {
                bar(x, 12.0 + n as f64 * 8.6, length, 3.0, colour);
            }
        }
        Art::Zip => {
            // The zipper and its pull.
            for n in 0..9 {
                let x = if n % 2 == 0 { 38.0 } else { 44.0 };
                flat(x, 4.0 + f64::from(n) * 6.0, 6.0, 4.0, &p.paper_leaf);
            }
            slab(
                cr,
                37.0 * u,
                58.0 * u,
                14.0 * u,
                20.0 * u,
                3.0 * u,
                &p.paper_green,
            );
            slab(cr, 41.0 * u, 68.0 * u, 6.0 * u, 6.0 * u, 1.5 * u, &p.paper);
        }
        Art::Audio => {
            let heights = [
                8.0, 18.0, 30.0, 22.0, 38.0, 26.0, 44.0, 34.0, 48.0, 28.0, 36.0, 18.0, 26.0, 14.0,
                8.0,
            ];
            for (n, high) in heights.into_iter().enumerate() {
                let high = high * 0.9;
                bar(
                    8.0 + n as f64 * 5.0,
                    31.5 - high / 2.0,
                    2.6,
                    high,
                    &p.paper_green,
                );
            }
        }
        Art::Video => play_disc(cr, w / 2.0, h / 2.0, w, p),
        Art::Slides => {
            flat(78.0, 0.0, 78.0, h / u, &p.paper_wash);
            bar(14.0, 26.0, 50.0, 7.0, &p.paper_ink);
            bar(14.0, 38.0, 38.0, 7.0, &p.paper_ink);
            bar(14.0, 54.0, 44.0, 3.0, &p.paper_line);
            bar(14.0, 61.0, 34.0, 3.0, &p.paper_line);
        }
        Art::Picture => {
            cr.move_to(w * 0.12, h * 0.82);
            cr.line_to(w * 0.4, h * 0.42);
            cr.line_to(w * 0.57, h * 0.65);
            cr.line_to(w * 0.68, h * 0.52);
            cr.line_to(w * 0.88, h * 0.82);
            cr.close_path();
            fill(cr, &p.paper_leaf);
            cr.new_sub_path();
            cr.arc(w * 0.72, h * 0.27, h * 0.1, 0.0, 2.0 * PI);
            fill(cr, &p.paper_green);
        }
        Art::Blank => {}
    }
    let _ = cr.restore();
}

/// The play button on a video's frame `w` wide, centred on (`x`, `y`).
fn play_disc(cr: &Context, x: f64, y: f64, w: f64, palette: &Palette) {
    let r = 15.0 * w / 156.0;
    cr.new_sub_path();
    cr.arc(x, y, r, 0.0, 2.0 * PI);
    theme::set_source(cr, &palette.knob, 0.92);
    let _ = cr.fill();
    cr.move_to(x - r * 0.2, y - r * 0.4);
    cr.line_to(x + r * 0.4, y);
    cr.line_to(x - r * 0.2, y + r * 0.4);
    cr.close_path();
    fill(cr, &palette.paper_ink);
}

/// The drive: a slab with two lines on it and its light.
fn draw_drive(
    cr: &Context,
    width: i32,
    height: i32,
    palette: &Palette,
    light: Option<fn(&Palette) -> &str>,
) {
    let (w, h) = DRIVE;
    let scale = (f64::from(width) / w).min(f64::from(height) / h);
    let _ = cr.save();
    cr.translate((f64::from(width) - w * scale) / 2.0, 0.0);
    cr.scale(scale, scale);
    shadow(cr, 2.0, 4.0, 128.0, 82.0, 14.0, palette);
    slab(cr, 2.0, 4.0, 128.0, 82.0, 14.0, &palette.drive_shade);
    slab(cr, 2.0, 2.0, 128.0, 78.0, 14.0, &palette.drive_body);
    slab(cr, 14.0, 58.0, 46.0, 4.0, 2.0, &palette.drive_shade);
    slab(cr, 14.0, 66.0, 28.0, 4.0, 2.0, &palette.drive_shade);
    let colour = match light {
        Some(light) => {
            let colour = light(palette);
            cr.new_sub_path();
            cr.arc(114.0, 64.0, 9.0, 0.0, 2.0 * PI);
            theme::set_source(cr, colour, 0.35);
            let _ = cr.fill();
            colour
        }
        None => &palette.drive_dark,
    };
    cr.new_sub_path();
    cr.arc(114.0, 64.0, 3.6, 0.0, 2.0 * PI);
    fill(cr, colour);
    let _ = cr.restore();
}

/// The small arrow on a link's corner: a white disc, ringed dark, with a bent arrow.
fn link_badge(cr: &Context, x: f64, y: f64, r: f64) {
    cr.arc(x, y, r, 0.0, 2.0 * PI);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
    cr.set_line_width(r * 0.14);
    let _ = cr.stroke();
    cr.set_source_rgb(0.12, 0.13, 0.16);
    cr.set_line_width(r * 0.24);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    // Up out of the corner, then right: the shortcut arrow.
    cr.move_to(x - r * 0.45, y + r * 0.4);
    cr.line_to(x - r * 0.45, y - r * 0.05);
    cr.curve_to(
        x - r * 0.45,
        y - r * 0.45,
        x - r * 0.2,
        y - r * 0.5,
        x + r * 0.3,
        y - r * 0.5,
    );
    let _ = cr.stroke();
    cr.move_to(x + r * 0.05, y - r * 0.82);
    cr.line_to(x + r * 0.5, y - r * 0.5);
    cr.line_to(x + r * 0.05, y - r * 0.18);
    let _ = cr.stroke();
}

/// Draws `glyph` centred on (`cx`, `cy`), `s` from the centre to each edge, in the colour already set.
fn draw_glyph(cr: &Context, glyph: Glyph, cx: f64, cy: f64, s: f64) {
    let _ = cr.save();
    cr.translate(cx, cy);
    cr.scale(s, s);
    // Strokes are in glyph units, so they scale with the glyph.
    cr.set_line_width(0.28);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    match glyph {
        Glyph::Lines => {
            for (y, end) in [(-0.6, 0.8), (0.0, 0.8), (0.6, 0.2)] {
                cr.move_to(-0.8, y);
                cr.line_to(end, y);
            }
            let _ = cr.stroke();
        }
        Glyph::Picture => {
            cr.move_to(-1.0, 0.9);
            cr.line_to(-0.35, -0.1);
            cr.line_to(0.15, 0.55);
            cr.line_to(0.5, 0.15);
            cr.line_to(1.0, 0.9);
            cr.close_path();
            let _ = cr.fill();
            cr.arc(0.55, -0.6, 0.3, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
        Glyph::Play => {
            cr.move_to(-0.55, -0.85);
            cr.line_to(0.95, 0.0);
            cr.line_to(-0.55, 0.85);
            cr.close_path();
            let _ = cr.fill();
        }
        Glyph::Note => {
            cr.arc(-0.45, 0.65, 0.38, 0.0, 2.0 * PI);
            let _ = cr.fill();
            cr.move_to(-0.1, 0.65);
            cr.line_to(-0.1, -0.85);
            cr.line_to(0.85, -0.55);
            let _ = cr.stroke();
        }
        Glyph::Archive => {
            // A zipper down the middle.
            for n in 0..4 {
                let y = -0.9 + f64::from(n) * 0.55;
                let x = if n % 2 == 0 { -0.3 } else { 0.0 };
                cr.rectangle(x, y, 0.3, 0.3);
            }
            let _ = cr.fill();
        }
        Glyph::Code => {
            cr.move_to(-0.35, -0.7);
            cr.line_to(-1.0, 0.0);
            cr.line_to(-0.35, 0.7);
            cr.move_to(0.35, -0.7);
            cr.line_to(1.0, 0.0);
            cr.line_to(0.35, 0.7);
            let _ = cr.stroke();
        }
        Glyph::Download => {
            cr.move_to(0.0, -0.95);
            cr.line_to(0.0, 0.4);
            cr.move_to(-0.6, -0.15);
            cr.line_to(0.0, 0.5);
            cr.line_to(0.6, -0.15);
            cr.move_to(-0.8, 0.95);
            cr.line_to(0.8, 0.95);
            let _ = cr.stroke();
        }
        Glyph::Apps => {
            for (x, y) in [(-0.95, -0.95), (0.1, -0.95), (-0.95, 0.1), (0.1, 0.1)] {
                cr.rectangle(x, y, 0.85, 0.85);
            }
            let _ = cr.fill();
        }
        Glyph::Desktop => {
            cr.rectangle(-1.0, -0.85, 2.0, 1.35);
            cr.move_to(0.0, 0.5);
            cr.line_to(0.0, 0.95);
            cr.move_to(-0.5, 0.95);
            cr.line_to(0.5, 0.95);
            let _ = cr.stroke();
        }
        Glyph::Project => {
            // A flag.
            cr.move_to(-0.6, 0.95);
            cr.line_to(-0.6, -0.95);
            let _ = cr.stroke();
            cr.move_to(-0.6, -0.9);
            cr.line_to(0.9, -0.5);
            cr.line_to(-0.6, 0.0);
            cr.close_path();
            let _ = cr.fill();
        }
        Glyph::Area => {
            cr.arc(0.0, 0.0, 0.8, 0.0, 2.0 * PI);
            let _ = cr.stroke();
            cr.arc(0.0, 0.0, 0.25, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
        Glyph::Resource => {
            // An open book.
            cr.move_to(0.0, -0.6);
            cr.line_to(0.0, 0.8);
            cr.move_to(0.0, -0.6);
            cr.curve_to(-0.4, -0.9, -0.8, -0.8, -1.0, -0.7);
            cr.line_to(-1.0, 0.6);
            cr.curve_to(-0.8, 0.5, -0.4, 0.5, 0.0, 0.8);
            cr.curve_to(0.4, 0.5, 0.8, 0.5, 1.0, 0.6);
            cr.line_to(1.0, -0.7);
            cr.curve_to(0.8, -0.8, 0.4, -0.9, 0.0, -0.6);
            let _ = cr.stroke();
        }
        Glyph::Shelf => {
            cr.rectangle(-1.0, -0.85, 2.0, 0.55);
            let _ = cr.fill();
            cr.rectangle(-0.85, -0.3, 1.7, 1.2);
            let _ = cr.stroke();
            cr.move_to(-0.3, 0.1);
            cr.line_to(0.3, 0.1);
            let _ = cr.stroke();
        }
    }
    let _ = cr.restore();
}

/// A file's drawing. One of no known kind says its extension on a badge.
fn document(entry: &Entry, look: Look, width: i32, height: i32) -> gtk::Widget {
    let page = look.area(width, height, Rc::default());
    let badge = entry.badge();
    // The big preview has no badge, as in the design.
    let large = height > 80;
    if look.art != Art::Blank || badge.is_empty() || large {
        return page.upcast();
    }
    let label = gtk::Label::new(Some(&badge));
    label.add_css_class("badge");
    label.set_halign(gtk::Align::Center);
    label.set_valign(gtk::Align::End);
    label.set_margin_bottom(height / 10);
    let overlay = gtk::Overlay::builder().child(&page).build();
    overlay.add_overlay(&label);
    overlay.upcast()
}

/// The mark for a linked worktree in the sidebar, in place of the word: a branch, two dots and a fork, in the
/// colour of its CSS (`.branch-mark`).
pub fn branch_mark() -> gtk::DrawingArea {
    let mark = area(12, 12);
    mark.add_css_class("branch-mark");
    mark.set_valign(gtk::Align::Center);
    mark.set_draw_func(|area, cr, width, height| {
        paint(cr, &area.color());
        fit(cr, width, height, 12.0, 12.0);
        cr.set_line_width(1.3);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.move_to(3.5, 3.0);
        cr.line_to(3.5, 9.0);
        cr.move_to(9.0, 3.5);
        cr.curve_to(9.0, 6.0, 3.5, 5.5, 3.5, 8.0);
        let _ = cr.stroke();
        for (x, y) in [(3.5, 2.5), (3.5, 9.5), (9.0, 3.0)] {
            cr.arc(x, y, 1.4, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
    });
    mark
}

/// The list view's 16-pixel icon.
pub fn mini(entry: &Entry) -> gtk::DrawingArea {
    let mut look = Look::of(entry);
    // Too small for an emblem to read.
    look.emblem = None;
    look.area(16, 16, Rc::default())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gtk::cairo::{Format, ImageSurface};

    use super::*;

    fn pixel(surface: &mut ImageSurface, x: usize, y: usize) -> [u8; 3] {
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let at = y * stride + x * 4;
        // Little-endian ARGB32 is B, G, R, A in memory.
        [data[at + 2], data[at + 1], data[at]]
    }

    #[test]
    fn a_white_thumbnail_on_white_still_has_an_edge() {
        let white = drawn(100, 60, |cr| {
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
        });
        let p = &palettes()[0];
        let mut tile = drawn(120, 120, |cr| {
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            let went = paint_thumbnail(cr, &white, 120, 120, p);
            assert_eq!(went, (0.0, 45.0, 120.0, 72.0), "standing on the floor");
        });
        // The picture's top edge, midway along, is darker than white; its middle is still white.
        let edge = pixel(&mut tile, 60, 45);
        assert!(edge.iter().all(|c| *c < 245), "{edge:?}");
        assert_eq!(pixel(&mut tile, 60, 80), [255, 255, 255]);
        // Well outside the picture nothing is drawn.
        assert_eq!(pixel(&mut tile, 60, 10), [255, 255, 255]);
    }

    #[test]
    fn places_wear_their_emblem() {
        let home = PathBuf::from("/home/ana");
        let of = |path: &str| emblem_of(Path::new(path), &home);
        assert_eq!(of("/home/ana/Pictures"), Some(Glyph::Picture));
        assert_eq!(of("/home/ana/Downloads"), Some(Glyph::Download));
        assert_eq!(of("/home/ana/Documents/Projects"), Some(Glyph::Project));
        assert_eq!(of("/home/ana/Documents/Archive"), Some(Glyph::Shelf));
        // Only the real places: the same name elsewhere is a plain folder.
        assert_eq!(of("/home/ana/work/Pictures"), None);
        assert_eq!(of("/home/ana/Projects"), None);
        assert_eq!(of("/home/ana/notes"), None);
    }

    fn palettes() -> [Palette; 2] {
        [false, true].map(|dark| Palette::frost(dark, "green", false, true))
    }

    fn colour(hex: &str) -> [u8; 3] {
        autark_common::theme::rgb(hex).map(|channel| (channel * 255.0).round() as u8)
    }

    fn near(got: [u8; 3], want: &str) -> bool {
        got.iter()
            .zip(colour(want))
            .all(|(g, w)| g.abs_diff(w) <= 6)
    }

    fn drawn(width: i32, height: i32, draw: impl FnOnce(&Context)) -> ImageSurface {
        let surface = ImageSurface::create(Format::ARgb32, width, height).unwrap();
        draw(&Context::new(&surface).unwrap());
        surface.flush();
        surface
    }

    /// The lowest row with something opaque in it.
    fn foot(surface: &mut ImageSurface) -> usize {
        let (width, height, stride) = (surface.width(), surface.height(), surface.stride());
        let data = surface.data().unwrap();
        (0..height as usize)
            .rev()
            .find(|y| (0..width as usize).any(|x| data[y * stride as usize + x * 4 + 3] > 200))
            .expect("something drawn")
    }

    #[test]
    fn the_folder_is_two_tones_that_follow_the_theme() {
        for p in palettes() {
            let mut folder = drawn(88, 69, |cr| draw_two_tone(cr, 88, 69, &p, &[]));
            assert!(near(pixel(&mut folder, 44, 55), &p.folder_front), "front");
            assert!(near(pixel(&mut folder, 12, 6), &p.folder_back), "back");
            assert!(near(pixel(&mut folder, 70, 20), &p.folder_back), "back");
            // The lit edge of the front, between the two.
            let edge = pixel(&mut folder, 44, 30);
            assert!(
                edge != colour(&p.folder_front) && edge != colour(&p.folder_back),
                "{edge:?}"
            );
        }
    }

    #[test]
    fn a_folder_shows_what_is_in_it_unless_it_is_too_small_to() {
        let red = ImageSurface::create(Format::ARgb32, 96, 48).unwrap();
        {
            let cr = Context::new(&red).unwrap();
            cr.set_source_rgb(1.0, 0.0, 0.0);
            cr.paint().unwrap();
        }
        let peeks = [Peek::Picture(red), Peek::Page];
        let p = &palettes()[0];
        let mut folder = drawn(88, 69, |cr| draw_two_tone(cr, 88, 69, p, &peeks));
        assert_eq!(pixel(&mut folder, 20, 22), [255, 0, 0], "the picture");
        assert!(near(pixel(&mut folder, 50, 28), &p.paper), "the page");
        // The front covers their feet.
        assert!(near(pixel(&mut folder, 20, 40), &p.folder_front));
        let mut small = drawn(32, 27, |cr| draw_two_tone(cr, 32, 27, p, &peeks));
        for x in 0..32 {
            for y in 0..27 {
                assert_ne!(pixel(&mut small, x, y), [255, 0, 0], "at {x}, {y}");
            }
        }
    }

    #[test]
    fn the_emblem_reads_on_the_front_of_either_folder() {
        let [day, night] = palettes();
        for p in [&day, &night] {
            let ratio = autark_common::theme::contrast_ratio(emblem_ink(p), &p.folder_front);
            assert!(ratio >= 3.0, "{ratio:.2}");
        }
        assert_eq!(emblem_ink(&night), night.paper_ink);
        assert_eq!(emblem_ink(&day), day.knob);
    }

    #[test]
    fn a_folder_on_a_selected_row_still_reads() {
        for p in palettes() {
            let selected = on_selection(&p);
            let ratio = autark_common::theme::contrast_ratio(&selected.folder_front, &p.accent);
            assert!(ratio >= 3.0, "{ratio:.2}");
            assert_ne!(
                selected.folder_back, selected.folder_front,
                "still two tones"
            );
        }
    }

    #[test]
    fn folders_and_pages_stand_on_one_line() {
        let p = &palettes()[0];
        let mut folder = drawn(72, 58, |cr| draw_two_tone(cr, 72, 58, p, &[]));
        let mut page = drawn(72, 58, |cr| draw_file(cr, 72, 58, p, Art::Notes));
        let mut wide = drawn(72, 58, |cr| draw_file(cr, 72, 58, p, Art::Video));
        assert_eq!(foot(&mut folder), foot(&mut page));
        assert_eq!(foot(&mut folder), foot(&mut wide));
    }

    #[test]
    fn each_drawing_has_its_own_ground_and_marks() {
        let p = &palettes()[0];
        let sheet = |art| drawn(88, 119, |cr| draw_file(cr, 88, 119, p, art));
        assert!(near(pixel(&mut sheet(Art::Report), 80, 9), &p.paper));
        // The last and tallest bar of the chart.
        assert!(near(
            pixel(&mut sheet(Art::Report), 69, 100),
            &p.paper_green
        ));
        assert!(near(pixel(&mut sheet(Art::Code), 80, 110), &p.code_night));
        assert!(near(pixel(&mut sheet(Art::Table), 44, 4), &p.paper_green));
        assert!(near(pixel(&mut sheet(Art::Zip), 41, 6), &p.paper_leaf));
        let mut sound = drawn(140, 103, |cr| draw_file(cr, 140, 103, p, Art::Audio));
        assert!(near(pixel(&mut sound, 6, 10), &p.paper_wash));
    }

    #[test]
    fn a_drive_shows_its_light() {
        let p = &palettes()[0];
        let lit = |light| drawn(132, 92, |cr| draw_drive(cr, 132, 92, p, light));
        assert!(near(pixel(&mut lit(None), 114, 64), &p.drive_dark));
        let warning: fn(&Palette) -> &str = |p| &p.warning;
        assert!(near(pixel(&mut lit(Some(warning)), 114, 64), &p.warning));
        assert!(near(pixel(&mut lit(None), 66, 30), &p.drive_body));
    }

    /// An entry as a listing reads it, for a file of this name.
    fn named(name: &str) -> Entry {
        Entry {
            path: PathBuf::from("/nowhere").join(name),
            name: name.to_owned(),
            is_dir: false,
            size: 1,
            modified: None,
            content_type: gtk::gio::content_type_guess(Some(name), None).0.to_string(),
            link: false,
            broken: false,
            special: false,
            hidden: false,
            trashed: None,
        }
    }

    #[test]
    fn each_kind_of_file_has_its_drawing() {
        for (name, art) in [
            ("a.pdf", Art::Report),
            ("a.md", Art::Notes),
            ("a.txt", Art::Notes),
            ("a.odt", Art::Notes),
            ("a.docx", Art::Notes),
            ("a.csv", Art::Table),
            ("a.ods", Art::Table),
            ("a.xlsx", Art::Table),
            ("a.py", Art::Code),
            ("a.rs", Art::Code),
            ("a.log", Art::Code),
            ("a.json", Art::Code),
            ("a.zip", Art::Zip),
            ("a.tar.gz", Art::Zip),
            ("a.7z", Art::Zip),
            ("a.wav", Art::Audio),
            ("a.mp4", Art::Video),
            ("a.odp", Art::Slides),
            ("a.pptx", Art::Slides),
            ("a.jpg", Art::Picture),
            ("a.qqzz", Art::Blank),
        ] {
            let entry = named(name);
            assert_eq!(art_of(&entry), art, "{name}: {}", entry.content_type);
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn an_icon_keeps_its_own_size_in_a_taller_row() {
        gtk::init().expect("a display");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.set_size_request(-1, 48);
        let icon = mini(&named("a.pdf"));
        row.append(&icon);
        let window = gtk::Window::new();
        window.set_child(Some(&row));
        window.present();
        let context = gtk::glib::MainContext::default();
        let until = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while icon.height() == 0 && std::time::Instant::now() < until {
            context.iteration(false);
        }
        assert_eq!((icon.width(), icon.height()), (16, 16));
        window.close();
    }

    #[test]
    #[ignore = "needs a display"]
    fn only_folders_on_screen_are_looked_into() {
        gtk::init().expect("a display");
        let dir = std::env::temp_dir().join(format!("icons-screen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folders: Vec<PathBuf> = (0..200).map(|n| dir.join(format!("{n:03}"))).collect();
        for folder in &folders {
            std::fs::create_dir_all(folder.join("inside")).unwrap();
        }
        let thumbnails = Thumbnails::with_cache(dir.join("cache"));
        let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
        // Put in from the bottom: the first ones made are the last ones seen.
        for folder in &folders {
            column.prepend(&icon(&Entry::read(folder).unwrap(), 72, 58, &thumbnails));
        }
        let scroller = gtk::ScrolledWindow::builder().child(&column).build();
        let window = gtk::Window::new();
        window.set_default_size(200, 300);
        window.set_child(Some(&scroller));
        window.present();
        let context = gtk::glib::MainContext::default();
        let until = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        while std::time::Instant::now() < until {
            context.iteration(false);
        }
        assert!(thumbnails.has_peeked(&folders[199]), "at the top");
        assert!(!thumbnails.has_peeked(&folders[0]), "far below");
        assert!(!thumbnails.has_peeked(&folders[100]), "far below");
        window.close();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
