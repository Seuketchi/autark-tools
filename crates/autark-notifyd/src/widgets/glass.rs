//! A widget's glass: the wallpaper drawn again, small and blurred, and shown behind each card where it is on the
//! screen. The compositor's blur is not used: to Wayfire a surface under the windows is a background, and it blurs
//! nothing for one.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use autark_common::desk::Rect;
use autark_common::{blur, wallpaper};
use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib};

/// The copy is this fraction of the screen's size, before it is blurred.
const SHRINK: i32 = 8;
const RADIUS: usize = 3;
const PASSES: usize = 3;
/// A card's corners.
const CORNER: f64 = 12.0;

/// What a copy was made for.
#[derive(Clone, PartialEq, Debug)]
pub struct Wanted {
    pub wallpaper: String,
    pub dark: bool,
    /// The screen's size in logical pixels.
    pub screen: (i32, i32),
}

/// The copy's pixels, ARGB32 as cairo keeps them, row after row.
struct Pixels {
    width: i32,
    height: i32,
    data: Vec<u8>,
}

/// The copy of the wallpaper for `wanted`: drawn as `autark-wallpaper` draws it, but small, then blurred. Takes a
/// while: run it off the main thread.
fn paint(wanted: &Wanted) -> Option<Pixels> {
    let (wide, high) = wanted.screen;
    let (width, height) = ((wide / SHRINK).max(1), (high / SHRINK).max(1));
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        // From here on in the screen's own pixels, whatever the division left over.
        cr.scale(
            f64::from(width) / f64::from(wide),
            f64::from(height) / f64::from(high),
        );
        draw(&cr, wanted)?;
    }
    surface.flush();
    if usize::try_from(surface.stride()).ok()? != width as usize * 4 {
        return None;
    }
    let mut data = surface.data().ok()?.to_vec();
    blur::box_blur(&mut data, width as usize, height as usize, RADIUS, PASSES);
    Some(Pixels {
        width,
        height,
        data,
    })
}

/// The wallpaper over the whole screen: a picture set to fill it, or a scene, and the first scene for a picture that
/// won't load.
fn draw(cr: &cairo::Context, wanted: &Wanted) -> Option<()> {
    let (wide, high) = (f64::from(wanted.screen.0), f64::from(wanted.screen.1));
    let name = &wanted.wallpaper;
    let scene = if wallpaper::is_picture(name) {
        match load(&wallpaper::picture_path(name), wide, high) {
            Ok((texture, size)) => return cover(cr, &texture, size, wide, high),
            Err(err) => {
                eprintln!("notifyd: the glass's copy of {name}: {err}");
                wallpaper::SCENES[0]
            }
        }
    } else {
        *wallpaper::scene_for(name, wanted.dark).unwrap_or(&wallpaper::SCENES[0])
    };
    wallpaper::draw(cr, &scene, wide, high);
    Some(())
}

/// The picture at `path`, no larger than the copy of it for a screen of `wide` by `high` needs, and the size it has
/// in its file. A large one would take hundreds of megabytes at that size.
fn load(path: &Path, wide: f64, high: f64) -> Result<(gdk::Texture, (f64, f64)), String> {
    let (_, width, height) = Pixbuf::file_info(path).ok_or("not a picture")?;
    let size = (f64::from(width), f64::from(height));
    let needed = ((wide / size.0).max(high / size.1) / f64::from(SHRINK)).min(1.0);
    let at = |side: f64| (side * needed).ceil() as i32;
    let pixbuf = Pixbuf::from_file_at_scale(path, at(size.0), at(size.1), false)
        .map_err(|err| err.to_string())?;
    Ok((gdk::Texture::for_pixbuf(&pixbuf), size))
}

/// `texture`, a picture of `size` in its file, covering `wide` by `high`, centred.
fn cover(
    cr: &cairo::Context,
    texture: &gdk::Texture,
    size: (f64, f64),
    wide: f64,
    high: f64,
) -> Option<()> {
    let (width, height) = (texture.width(), texture.height());
    let mut data = vec![0; width as usize * height as usize * 4];
    texture.download(&mut data, width as usize * 4);
    let picture =
        cairo::ImageSurface::create_for_data(data, cairo::Format::ARgb32, width, height, width * 4)
            .ok()?;
    let scale = (wide / size.0).max(high / size.1);
    cr.translate((wide - size.0 * scale) / 2.0, (high - size.1 * scale) / 2.0);
    // The loaded pixels may be fewer than the file's, by a factor that differs a little each way.
    cr.scale(
        scale * size.0 / f64::from(width),
        scale * size.1 / f64::from(height),
    );
    cr.set_source_surface(&picture, 0.0, 0.0).ok()?;
    cr.source().set_filter(cairo::Filter::Good);
    cr.paint().ok()
}

/// The copy in use.
#[derive(Default)]
struct Held {
    wanted: Option<Wanted>,
    /// With the screen it was made for.
    copy: Option<(cairo::ImageSurface, (i32, i32))>,
}

#[derive(Clone, Default)]
pub struct Glass {
    held: Rc<RefCell<Held>>,
}

impl Glass {
    /// Makes the copy for `wanted`, unless it is the one asked for already, and calls `ready` once it is in use.
    pub fn want(&self, wanted: Wanted, ready: impl FnOnce() + 'static) {
        if self.held.borrow().wanted.as_ref() == Some(&wanted) {
            return;
        }
        self.held.borrow_mut().wanted = Some(wanted.clone());
        let glass = self.clone();
        glib::spawn_future_local(async move {
            let asked = wanted.clone();
            let pixels = gio::spawn_blocking(move || paint(&asked))
                .await
                .ok()
                .flatten();
            if pixels.is_none() {
                eprintln!("notifyd: no copy of the wallpaper for the glass");
            }
            if glass.take(&wanted, pixels) {
                ready();
            }
        });
    }

    /// Puts the copy made for `wanted` in use, unless another has been asked for meanwhile; one that could not be made
    /// leaves none, as no glass is better than another wallpaper's. Says whether to draw again.
    fn take(&self, wanted: &Wanted, pixels: Option<Pixels>) -> bool {
        if self.held.borrow().wanted.as_ref() != Some(wanted) {
            return false;
        }
        let copy = pixels.and_then(|pixels| {
            let (width, height) = (pixels.width, pixels.height);
            let format = cairo::Format::ARgb32;
            cairo::ImageSurface::create_for_data(pixels.data, format, width, height, width * 4)
                .map_err(|err| eprintln!("notifyd: the glass's copy: {err}"))
                .ok()
        });
        self.held.borrow_mut().copy = copy.map(|copy| (copy, wanted.screen));
        true
    }

    /// What lies behind a card at `card` on the screen: nothing until a copy is in use.
    pub fn pane(&self, card: Rect) -> gtk::DrawingArea {
        let pane = gtk::DrawingArea::builder()
            .content_width(card.width)
            .content_height(card.height)
            .can_target(false)
            .build();
        let held = self.held.clone();
        pane.set_draw_func(move |_, cr, width, height| {
            if let Some((copy, screen)) = &held.borrow().copy {
                rounded(cr, f64::from(width), f64::from(height));
                cr.clip();
                cr.translate(f64::from(-card.x), f64::from(-card.y));
                cr.scale(
                    f64::from(screen.0) / f64::from(copy.width()),
                    f64::from(screen.1) / f64::from(copy.height()),
                );
                if cr.set_source_surface(copy, 0.0, 0.0).is_ok() {
                    let pattern = cr.source();
                    pattern.set_filter(cairo::Filter::Bilinear);
                    // The screen's own edge stays solid.
                    pattern.set_extend(cairo::Extend::Pad);
                    let _ = cr.paint();
                }
            }
        });
        pane
    }
}

fn rounded(cr: &cairo::Context, width: f64, height: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(width - CORNER, CORNER, CORNER, -FRAC_PI_2, 0.0);
    cr.arc(width - CORNER, height - CORNER, CORNER, 0.0, FRAC_PI_2);
    cr.arc(CORNER, height - CORNER, CORNER, FRAC_PI_2, PI);
    cr.arc(CORNER, CORNER, CORNER, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture `width` by `height`, black left of `edge` and white from it on.
    fn picture(name: &str, width: i32, height: i32, edge: i32) -> String {
        let data: Vec<u8> = (0..width * height)
            .flat_map(|at| {
                let value = if at % width < edge { 0 } else { 255 };
                [value, value, value, 255]
            })
            .collect();
        let path =
            std::env::temp_dir().join(format!("notifyd-glass-{name}-{}.png", std::process::id()));
        gdk::MemoryTexture::new(
            width,
            height,
            gdk::MemoryFormat::B8g8r8a8Premultiplied,
            &gtk::glib::Bytes::from_owned(data),
            width as usize * 4,
        )
        .save_to_png(&path)
        .unwrap();
        path.to_str().unwrap().to_owned()
    }

    /// The grey of the copy at `x`, halfway down, of 255.
    fn grey(copy: &Pixels, x: i32) -> u8 {
        copy.data[((copy.height / 2 * copy.width + x) * 4) as usize]
    }

    fn copy_of(wallpaper: &str, dark: bool, screen: (i32, i32)) -> Pixels {
        paint(&Wanted {
            wallpaper: wallpaper.to_owned(),
            dark,
            screen,
        })
        .unwrap()
    }

    /// The edge at `x` of the screen is at an eighth of `x` in the copy: dark before it, light after, half on it.
    fn assert_edge(copy: &Pixels, x: i32) {
        let at = x / SHRINK;
        let (before, after) = (grey(copy, at - 3), grey(copy, at + 3));
        assert!(before < 80 && after > 175, "{before} {after}");
        // The edge lies between two pixels of the copy: one is as much over half as the other is under.
        let middle = (u16::from(grey(copy, at - 1)) + u16::from(grey(copy, at))) / 2;
        assert!((110..=145).contains(&middle), "{middle}");
    }

    #[test]
    fn a_picture_lies_in_the_copy_where_it_lies_on_the_screen() {
        let path = picture("fill", 1920, 1080, 600);
        let copy = copy_of(&path, false, (1920, 1080));
        assert_eq!((copy.width, copy.height), (240, 135));
        assert_edge(&copy, 600);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_picture_of_another_shape_covers_the_screen_as_the_wallpaper_does() {
        // 400 square on 1920 by 1080: 4.8 times, so the edge at 200 of it is at 960.
        let path = picture("cover", 400, 400, 200);
        assert_edge(&copy_of(&path, false, (1920, 1080)), 960);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_picture_wider_than_cairo_holds_is_loaded_no_larger_than_the_copy_needs() {
        // 33000 by 270 on 1920 by 1080: four times, and the middle of it, the edge at 16500, at 960.
        let path = picture("wide", 33000, 270, 16500);
        assert_edge(&copy_of(&path, false, (1920, 1080)), 960);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_copy_that_cannot_be_made_leaves_none_of_another_wallpaper() {
        let glass = Glass::default();
        let first = Wanted {
            wallpaper: "frost".to_owned(),
            dark: false,
            screen: (1280, 720),
        };
        glass.held.borrow_mut().wanted = Some(first.clone());
        assert!(glass.take(&first, paint(&first)));
        let next = Wanted {
            wallpaper: "linen".to_owned(),
            ..first.clone()
        };
        glass.held.borrow_mut().wanted = Some(next.clone());
        // Word of the first that comes late changes nothing.
        assert!(!glass.take(&first, None));
        assert!(glass.held.borrow().copy.is_some());
        assert!(glass.take(&next, None), "not drawn again");
        assert!(glass.held.borrow().copy.is_none());
    }

    #[test]
    fn a_scene_has_its_dark_side_and_a_lost_picture_is_the_first_scene() {
        let scene = |wallpaper, dark| copy_of(wallpaper, dark, (1280, 720)).data;
        assert_ne!(scene("frost", false), scene("frost", true));
        assert_eq!(scene("/nowhere.png", true), scene("linen", false));
    }
}
