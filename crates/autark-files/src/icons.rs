//! The design's icons, drawn: a folder in the accent (with an emblem for the usual places), and a page
//! with a glyph for what kind of file it is and the file's extension on a badge. Links wear a small
//! arrow, broken ones are faint. Images show their thumbnail instead.
//!
//! The accent is the widget's CSS `color` (`.folder-icon` and `.page-icon` in files.css), as the sidebar's
//! glyphs take it, so the folders follow the theme's accent.

use std::f64::consts::PI;
use std::path::Path;

use gtk::cairo::Context;
use gtk::gdk::RGBA;
use gtk::prelude::*;

use crate::entry::{Category, Entry};
use crate::thumbnails::{Thumbnails, Want};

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

/// The glyph on a page of this kind; none for what has no picture of its own.
pub fn page_glyph(category: Category) -> Option<Glyph> {
    match category {
        Category::Document => Some(Glyph::Lines),
        Category::Image => Some(Glyph::Picture),
        Category::Video => Some(Glyph::Play),
        Category::Audio => Some(Glyph::Note),
        Category::Archive => Some(Glyph::Archive),
        Category::Code => Some(Glyph::Code),
        Category::Folder | Category::Other => None,
    }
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
    glyph: Option<Glyph>,
    link: bool,
    broken: bool,
}

impl Look {
    fn of(entry: &Entry) -> Self {
        let glyph = if entry.is_dir {
            emblem_of(&entry.path, &gtk::glib::home_dir())
        } else {
            page_glyph(entry.category())
        };
        Self {
            folder: entry.is_dir,
            glyph,
            link: entry.link,
            broken: entry.broken,
        }
    }

    /// An icon `width` × `height` that draws this look in the colour of its own CSS.
    fn area(self, width: i32, height: i32) -> gtk::DrawingArea {
        let area = area(width, height);
        area.add_css_class(if self.folder {
            "folder-icon"
        } else {
            "page-icon"
        });
        area.set_draw_func(move |area, cr, width, height| {
            let accent = area.color();
            if self.folder {
                draw_folder(cr, width, height, accent, self.glyph, self.link);
            } else {
                draw_page(cr, width, height, accent, self.glyph, self.link);
            }
        });
        if self.broken {
            area.set_opacity(BROKEN_OPACITY);
        }
        area
    }
}

/// A widget `width` × `height` showing the entry: its thumbnail if it's an image and one can be
/// made, otherwise the drawn icon.
pub fn icon(entry: &Entry, width: i32, height: i32, thumbnails: &Thumbnails) -> gtk::Widget {
    let look = Look::of(entry);
    let drawn: gtk::Widget = if entry.is_dir {
        look.area(width, height).upcast()
    } else {
        document(entry, look, width, height)
    };
    if !Thumbnails::can_make(entry) {
        return drawn;
    }
    let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    holder.set_halign(gtk::Align::Center);
    holder.append(&drawn);
    let weak = holder.downgrade();
    let tracked = holder.downgrade();
    let link = entry.link;
    // Asked again before the thumbnail is made: once the view has let go of this icon nobody needs it, and the view
    // binds more items than it shows, so only the ones that are in its window (and a row beyond) are made now.
    let wanted = move || wanted_by(tracked.upgrade().as_ref());
    thumbnails.request(entry, wanted, move |surface| {
        let Some(holder) = weak.upgrade() else { return };
        // Drawn scaled into the icon's box, so a big image never makes the tile bigger.
        let picture = area(width, height);
        picture.set_draw_func(move |_, cr, width, height| {
            let edge = &autark_common::theme::look().palette.text;
            let (x, y, h) = paint_thumbnail(cr, &surface, width, height, edge);
            if link {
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

/// How round a thumbnail's corners are, and how strong its hairline (a share of the text colour).
const THUMB_RADIUS: f64 = 4.0;
const THUMB_EDGE: f64 = 0.16;

/// Paints `surface` fitted and centred in `width` × `height`, with small round corners and a 1 px hairline in `edge`, so
/// a picture as pale as the ground (a scan, a screenshot) still has an edge. Gives where it went: x, y and the height.
fn paint_thumbnail(
    cr: &Context,
    surface: &gtk::cairo::ImageSurface,
    width: i32,
    height: i32,
    edge: &str,
) -> (f64, f64, f64) {
    let (w, h) = (f64::from(surface.width()), f64::from(surface.height()));
    let scale = (f64::from(width) / w).min(f64::from(height) / h);
    let (dw, dh) = ((w * scale).round(), (h * scale).round());
    let (x, y) = (
        ((f64::from(width) - dw) / 2.0).round(),
        ((f64::from(height) - dh) / 2.0).round(),
    );
    let radius = THUMB_RADIUS.min(dw / 2.0).min(dh / 2.0);
    let rounded = |cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64| {
        cr.new_sub_path();
        cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
        cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
        cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
        cr.arc(x + r, y + r, r, PI, 1.5 * PI);
        cr.close_path();
    };
    cr.save().ok();
    rounded(cr, x, y, dw, dh, radius);
    cr.clip();
    cr.translate(x, y);
    cr.scale(dw / w, dh / h);
    let _ = cr.set_source_surface(surface, 0.0, 0.0);
    cr.source().set_filter(gtk::cairo::Filter::Good);
    let _ = cr.paint();
    cr.restore().ok();
    // The hairline sits half a pixel inside, so it is one crisp pixel on the picture's own edge.
    autark_common::theme::set_source(cr, edge, THUMB_EDGE);
    cr.set_line_width(1.0);
    rounded(
        cr,
        x + 0.5,
        y + 0.5,
        dw - 1.0,
        dh - 1.0,
        (radius - 0.5).max(0.0),
    );
    let _ = cr.stroke();
    (x, y, dh)
}

/// Whether the icon in `holder` is gone, on its scrolling view's screen (a little beyond it counts), or not yet.
fn wanted_by(holder: Option<&gtk::Box>) -> Want {
    /// How far past the window an icon still counts as on screen, so scrolling finds them made.
    const BEYOND: f32 = 120.0;
    let Some(holder) = holder else {
        return Want::Gone;
    };
    let Some(scroller) = holder.ancestor(gtk::ScrolledWindow::static_type()) else {
        // Not in a view: nothing to scroll, so it is simply wanted.
        return Want::Now;
    };
    let Some(bounds) = holder.compute_bounds(&scroller) else {
        return Want::Later;
    };
    let (width, height) = (scroller.width() as f32, scroller.height() as f32);
    let on = bounds.x() < width + BEYOND
        && bounds.x() + bounds.width() > -BEYOND
        && bounds.y() < height + BEYOND
        && bounds.y() + bounds.height() > -BEYOND
        && holder.is_mapped();
    if on { Want::Now } else { Want::Later }
}

fn area(width: i32, height: i32) -> gtk::DrawingArea {
    gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .halign(gtk::Align::Center)
        .build()
}

fn rgb(cr: &Context, hex: u32) {
    cr.set_source_rgb(
        f64::from(hex >> 16 & 0xff) / 255.0,
        f64::from(hex >> 8 & 0xff) / 255.0,
        f64::from(hex & 0xff) / 255.0,
    );
}

fn paint(cr: &Context, colour: &RGBA) {
    cr.set_source_rgba(
        f64::from(colour.red()),
        f64::from(colour.green()),
        f64::from(colour.blue()),
        f64::from(colour.alpha()),
    );
}

/// The colour `by` of the way from `colour` to black: the folder's back is the accent a shade darker.
fn shade(colour: &RGBA, by: f32) -> RGBA {
    let keep = 1.0 - by;
    RGBA::new(
        colour.red() * keep,
        colour.green() * keep,
        colour.blue() * keep,
        colour.alpha(),
    )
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

fn draw_folder(
    cr: &Context,
    width: i32,
    height: i32,
    accent: RGBA,
    emblem: Option<Glyph>,
    link: bool,
) {
    fit(cr, width, height, 56.0, 46.0);
    // The back, with its tab.
    cr.move_to(6.0, 4.0);
    cr.line_to(20.0, 4.0);
    cr.line_to(25.0, 9.0);
    cr.line_to(50.0, 9.0);
    cr.arc(50.0, 13.0, 4.0, -PI / 2.0, 0.0);
    cr.line_to(54.0, 40.0);
    cr.arc(50.0, 40.0, 4.0, 0.0, PI / 2.0);
    cr.line_to(6.0, 44.0);
    cr.arc(6.0, 40.0, 4.0, PI / 2.0, PI);
    cr.line_to(2.0, 8.0);
    cr.arc(6.0, 8.0, 4.0, PI, 1.5 * PI);
    paint(cr, &shade(&accent, 0.22));
    let _ = cr.fill();
    // The front: the accent itself.
    cr.move_to(2.0, 15.0);
    cr.line_to(54.0, 15.0);
    cr.line_to(54.0, 40.0);
    cr.arc(50.0, 40.0, 4.0, 0.0, PI / 2.0);
    cr.line_to(6.0, 44.0);
    cr.arc(6.0, 40.0, 4.0, PI / 2.0, PI);
    cr.close_path();
    paint(cr, &accent);
    let _ = cr.fill();
    if let Some(emblem) = emblem {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.88);
        draw_glyph(cr, emblem, 28.0, 30.0, 8.5);
    }
    if link {
        link_badge(cr, 9.0, 37.0, 7.0);
    }
}

fn draw_page(
    cr: &Context,
    width: i32,
    height: i32,
    accent: RGBA,
    glyph: Option<Glyph>,
    link: bool,
) {
    fit(cr, width, height, 46.0, 46.0);
    cr.move_to(10.0, 2.0);
    cr.line_to(28.0, 2.0);
    cr.line_to(38.0, 12.0);
    cr.line_to(38.0, 42.0);
    cr.arc(36.0, 42.0, 2.0, 0.0, PI / 2.0);
    cr.line_to(10.0, 44.0);
    cr.arc(10.0, 42.0, 2.0, PI / 2.0, PI);
    cr.line_to(8.0, 4.0);
    cr.arc(10.0, 4.0, 2.0, PI, 1.5 * PI);
    rgb(cr, 0xE9ECF1);
    let _ = cr.fill();
    cr.move_to(28.0, 2.0);
    cr.line_to(28.0, 12.0);
    cr.line_to(38.0, 12.0);
    cr.close_path();
    rgb(cr, 0xC3CAD4);
    let _ = cr.fill();
    if let Some(glyph) = glyph {
        paint(cr, &accent);
        draw_glyph(cr, glyph, 23.0, 24.0, 7.5);
    }
    if link {
        link_badge(cr, 12.0, 38.0, 6.0);
    }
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

fn document(entry: &Entry, look: Look, width: i32, height: i32) -> gtk::Widget {
    let page = look.area(width, height);
    let badge = entry.badge();
    // The big preview has no badge, as in the design.
    let large = height > 80;
    if badge.is_empty() || large {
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
    if look.folder {
        look.glyph = None;
    }
    look.area(16, 16)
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

    /// Draws a plain folder of `side` pixels in `accent` and gives the colour of its front face.
    fn front_of(accent: RGBA, side: i32) -> [u8; 3] {
        let mut surface = ImageSurface::create(Format::ARgb32, side, side).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            draw_folder(&cr, side, side, accent, None, false);
        }
        surface.flush();
        // Lower left of the front face, clear of the corners.
        let x = (f64::from(side) * 0.25) as usize;
        let y = (f64::from(side) * 0.8) as usize;
        pixel(&mut surface, x, y)
    }

    #[test]
    fn the_folder_front_is_the_accent_whatever_it_is() {
        for hex in [[0x1F, 0x6F, 0xEB], [0x30, 0xD1, 0x58], [0xC0, 0x40, 0x90]] {
            let accent = RGBA::new(
                f32::from(hex[0]) / 255.0,
                f32::from(hex[1]) / 255.0,
                f32::from(hex[2]) / 255.0,
                1.0,
            );
            let got = front_of(accent, 112);
            for (g, want) in got.iter().zip(hex) {
                assert!(g.abs_diff(want) <= 6, "{got:?} is not {hex:?}");
            }
        }
    }

    #[test]
    fn a_white_thumbnail_on_white_still_has_an_edge() {
        let white = ImageSurface::create(Format::ARgb32, 100, 60).unwrap();
        {
            let cr = Context::new(&white).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
        }
        let mut tile = ImageSurface::create(Format::ARgb32, 120, 120).unwrap();
        {
            let cr = Context::new(&tile).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            let (x, y, h) = paint_thumbnail(&cr, &white, 120, 120, "#1c1c1e");
            assert_eq!((x, y, h), (0.0, 24.0, 72.0));
        }
        tile.flush();
        // The picture's top edge, midway along, is darker than white; its middle is still white.
        let edge = pixel(&mut tile, 60, 24);
        assert!(edge.iter().all(|c| *c < 245), "{edge:?}");
        assert_eq!(pixel(&mut tile, 60, 60), [255, 255, 255]);
        // Outside the picture nothing is drawn.
        assert_eq!(pixel(&mut tile, 60, 10), [255, 255, 255]);
    }

    #[test]
    fn the_back_is_a_darker_shade() {
        let accent = RGBA::new(0.2, 0.6, 0.9, 1.0);
        let back = shade(&accent, 0.22);
        assert!(back.red() < accent.red() && back.green() < accent.green());
        assert!((back.blue() - 0.9 * 0.78).abs() < 1e-6);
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

    #[test]
    fn every_kind_of_file_but_the_unknown_has_a_glyph() {
        for category in [
            Category::Image,
            Category::Video,
            Category::Audio,
            Category::Document,
            Category::Archive,
            Category::Code,
        ] {
            assert!(page_glyph(category).is_some(), "{category:?}");
        }
        assert_eq!(page_glyph(Category::Other), None);
    }
}
