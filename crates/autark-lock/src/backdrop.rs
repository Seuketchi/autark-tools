//! The Frost lock screen's background: the wallpaper, blurred and dimmed by 20%.
//!
//! The session-lock hides every other surface, so the compositor has no wallpaper to blur behind the lock; the lock
//! draws it itself. The wallpaper (a scene, or a picture) is drawn at an eighth of the screen's size, blurred (see
//! [`autark_common::blur`]) and stretched back up, and kept for as long as the size, the wallpaper and the look stay the
//! same. It is only a picture behind the form: nothing in it can take a click or the keyboard.

use std::cell::RefCell;

use autark_common::{theme, wallpaper};
use gtk::prelude::*;
use gtk::{cairo, gdk};

/// The wallpaper is drawn at this fraction of the screen's size (one eighth) before it is blurred.
const SHRINK: i32 = 8;
const RADIUS: usize = 3;
const PASSES: usize = 3;
/// How much black goes over the blurred wallpaper.
const DIM: f64 = 0.20;

/// What the small picture was made for, to know when to make it again.
#[derive(PartialEq)]
struct Key {
    name: String,
    dark: bool,
    width: i32,
    height: i32,
}

/// The size of the small picture for a screen: an eighth each way, at least a pixel.
pub fn small(width: i32, height: i32) -> (i32, i32) {
    ((width / SHRINK).max(1), (height / SHRINK).max(1))
}

/// The wallpaper `name` names, drawn `width` by `height` to cover it, then blurred; `None` when a picture won't load
/// and it isn't a scene either.
fn blurred(name: &str, dark: bool, width: i32, height: i32) -> Option<cairo::ImageSurface> {
    let (small_width, small_height) = small(width, height);
    let mut surface =
        cairo::ImageSurface::create(cairo::Format::ARgb32, small_width, small_height).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        let (w, h) = (f64::from(small_width), f64::from(small_height));
        if wallpaper::is_picture(name) {
            let texture = gdk::Texture::from_filename(wallpaper::picture_path(name)).ok()?;
            let (tw, th) = (texture.width(), texture.height());
            let mut data = vec![0u8; tw as usize * th as usize * 4];
            texture.download(&mut data, tw as usize * 4);
            let picture =
                cairo::ImageSurface::create_for_data(data, cairo::Format::ARgb32, tw, th, tw * 4)
                    .ok()?;
            let scale = (w / f64::from(tw)).max(h / f64::from(th));
            cr.translate(
                (w - f64::from(tw) * scale) / 2.0,
                (h - f64::from(th) * scale) / 2.0,
            );
            cr.scale(scale, scale);
            cr.set_source_surface(&picture, 0.0, 0.0).ok()?;
            cr.source().set_filter(cairo::Filter::Good);
            cr.paint().ok()?;
        } else {
            let scene = *wallpaper::scene_for(name, dark).unwrap_or(&wallpaper::SCENES[0]);
            wallpaper::draw(&cr, &scene, w, h);
        }
    }
    surface.flush();
    let stride = surface.stride() as usize;
    if stride != small_width as usize * 4 {
        return None;
    }
    {
        let mut data = surface.data().ok()?;
        autark_common::blur::box_blur(
            &mut data,
            small_width as usize,
            small_height as usize,
            RADIUS,
            PASSES,
        );
    }
    surface.mark_dirty();
    Some(surface)
}

/// The drawing area that paints the background. It is hidden until the look is Frost (see `frost::follow`), takes no
/// clicks and never the keyboard.
pub fn area() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.add_css_class("lock-wallpaper");
    area.set_can_target(false);
    area.set_can_focus(false);
    area.set_focusable(false);
    area.set_visible(false);
    let cache: RefCell<Option<(Key, Option<cairo::ImageSurface>)>> = RefCell::new(None);
    area.set_draw_func(move |_, cr, width, height| {
        let look = theme::look();
        let key = Key {
            name: look.theme.wallpaper.clone(),
            dark: look.dark,
            width,
            height,
        };
        let mut cache = cache.borrow_mut();
        if cache.as_ref().is_none_or(|(made, _)| *made != key) {
            let picture = blurred(&key.name, key.dark, width, height);
            *cache = Some((key, picture));
        }
        if let Some((_, Some(picture))) = cache.as_ref() {
            let (small_width, small_height) = small(width, height);
            cr.save().ok();
            cr.scale(
                f64::from(width) / f64::from(small_width),
                f64::from(height) / f64::from(small_height),
            );
            if cr.set_source_surface(picture, 0.0, 0.0).is_ok() {
                cr.source().set_filter(cairo::Filter::Bilinear);
                let _ = cr.paint();
            }
            cr.restore().ok();
        }
        cr.set_source_rgba(0.0, 0.0, 0.0, DIM);
        let _ = cr.paint();
    });
    theme::redraw_on_change(&area);
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wallpaper_is_drawn_at_an_eighth_and_never_at_nothing() {
        assert_eq!(small(1280, 800), (160, 100));
        assert_eq!(small(3, 3), (1, 1));
        // A 4K screen is 480 by 270: cheap to blur, and a blur of 3 px there is 24 px on the screen.
        assert_eq!(small(3840, 2160), (480, 270));
    }

    #[test]
    fn the_dim_is_a_fifth() {
        assert_eq!(DIM, 0.20);
    }
}
