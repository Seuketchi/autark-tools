//! `autark-shot pick`: a magnifier over a frozen copy of the screen; a click (or Enter) copies the colour under it as
//! HEX, RGB or HSL.
//!
//! The surfaces are the overlay's (`overlay::pick`); this file is what is read from them and how it is shown.
//!
//! Which pixel is read. The picture is the capture of the output (`capture::all`, no pointer in it), in physical
//! pixels, shown stretched over a layer-shell surface of the output's logical size. The pointer is in the surface's
//! logical pixels, which at a fractional scale (1.25, 1.5, ...) are not whole physical pixels. The pixel read is the
//! physical one that contains the pointer: `floor(pointer * picture size / surface size)` on each axis, clamped to
//! the picture (see [`sample_index`]). It is the surface's own size that is divided by, not the output's logical size
//! from the compositor, since the two can differ by a pixel when a fractional scale is rounded, and the picture is
//! stretched over the surface. The arrow keys move the read pixel by one physical pixel, for the pixel the pointer
//! cannot reach at a scale above 1.
//!
//! Which colour. The three 8-bit channels the compositor wrote into the capture buffer, taken as sRGB: nothing is
//! converted, no ICC profile, gamma or wide-gamut/HDR mapping is applied, so on a colour-managed or HDR output the
//! value is the framebuffer's, not the colour as a calibrated display shows it. A pixel with partial alpha (the
//! capture's buffers are premultiplied) is divided by its alpha first. The values are exact integers, not
//! smoothed: the magnifier draws the picture's pixels as squares, not a scaled-up blur.

use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk;

use crate::capture::{Image, Pixels, Shot};
use crate::overlay::{self, Choice};

/// A colour, 8 bits a channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// How a colour is written to the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Hex,
    Rgb,
    Hsl,
}

impl Format {
    /// `hex`, `rgb` or `hsl`, in any case.
    pub fn parse(word: &str) -> Option<Self> {
        match word.to_ascii_lowercase().as_str() {
            "hex" => Some(Self::Hex),
            "rgb" => Some(Self::Rgb),
            "hsl" => Some(Self::Hsl),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Hex,
        }
    }

    /// The colour as text in this format.
    pub fn text(self, colour: Rgb) -> String {
        match self {
            Self::Hex => hex(colour),
            Self::Rgb => rgb_css(colour),
            Self::Hsl => hsl_css(colour),
        }
    }
}

/// `#RRGGBB`, uppercase.
pub fn hex(Rgb { r, g, b }: Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// `rgb(12, 34, 56)`.
pub fn rgb_css(Rgb { r, g, b }: Rgb) -> String {
    format!("rgb({r}, {g}, {b})")
}

/// Hue in degrees (0 to 359), saturation and lightness in percent, each rounded to a whole number. A grey has hue
/// and saturation 0.
pub fn hsl(Rgb { r, g, b }: Rgb) -> (u16, u8, u8) {
    let (r, g, b) = (
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    );
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let lightness = (max + min) / 2.0;
    let spread = max - min;
    if spread == 0.0 {
        return (0, 0, (lightness * 100.0).round() as u8);
    }
    let saturation = spread / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue = if max == r {
        ((g - b) / spread).rem_euclid(6.0)
    } else if max == g {
        (b - r) / spread + 2.0
    } else {
        (r - g) / spread + 4.0
    } * 60.0;
    (
        (hue.round() as u16) % 360,
        (saturation * 100.0).round() as u8,
        (lightness * 100.0).round() as u8,
    )
}

/// `hsl(210, 50%, 40%)`.
pub fn hsl_css(colour: Rgb) -> String {
    let (h, s, l) = hsl(colour);
    format!("hsl({h}, {s}%, {l}%)")
}

/// The index of the physical pixel along one axis that contains `position`, a point on a surface `extent` long
/// (both in logical pixels) that shows a picture `pixels` long: `floor(position * pixels / extent)`, kept inside the
/// picture. See the module docs for why the surface's extent is used.
pub fn sample_index(position: f64, extent: f64, pixels: u32) -> u32 {
    if pixels == 0 || extent <= 0.0 || position.is_nan() {
        return 0;
    }
    // Multiplied before it is divided, so a point exactly on a pixel edge (10.5 on a surface of 1000 over 2000
    // pixels) is not pushed under it by rounding.
    let index = (position * f64::from(pixels) / extent).floor();
    index.clamp(0.0, f64::from(pixels - 1)) as u32
}

/// The colour of the pixel at (x, y) of the picture, or `None` outside it.
pub fn pixel_at(image: &Image, x: u32, y: u32) -> Option<Rgb> {
    if x >= image.width || y >= image.height {
        return None;
    }
    let at = (y * image.stride + x * 4) as usize;
    let pixel = image.data.get(at..at + 4)?;
    // Where red, green, blue and alpha are in the four bytes; the buffers with an alpha are premultiplied.
    let ((r, g, b), alpha) = match image.pixels {
        Pixels::Bgrx => ((2, 1, 0), None),
        Pixels::Rgbx => ((0, 1, 2), None),
        Pixels::Bgra => ((2, 1, 0), Some(pixel[3])),
        Pixels::Rgba => ((0, 1, 2), Some(pixel[3])),
    };
    let straight = |channel: u8| match alpha {
        None | Some(255) => channel,
        Some(0) => 0,
        Some(alpha) => {
            ((u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha)).min(255) as u8
        }
    };
    Some(Rgb {
        r: straight(pixel[r]),
        g: straight(pixel[g]),
        b: straight(pixel[b]),
    })
}

/// A pixel moved by (dx, dy) and kept inside a picture of `width` by `height`.
pub fn nudge(at: (u32, u32), dx: i32, dy: i32, width: u32, height: u32) -> (u32, u32) {
    let step = |value: u32, delta: i32, length: u32| {
        (i64::from(value) + i64::from(delta)).clamp(0, i64::from(length.saturating_sub(1))) as u32
    };
    (step(at.0, dx, width), step(at.1, dy, height))
}

/// Where the top-left of a box of `size` goes so that it sits down and to the right of the pointer, `gap` away, and
/// flips to the other side of the pointer on an axis where it would leave `bounds`.
pub fn place(pointer: (f64, f64), size: (f64, f64), bounds: (f64, f64), gap: f64) -> (f64, f64) {
    let axis = |at: f64, length: f64, limit: f64| {
        let after = at + gap;
        if after + length <= limit {
            after
        } else {
            (at - gap - length).max(0.0)
        }
    };
    (
        axis(pointer.0, size.0, bounds.0),
        axis(pointer.1, size.1, bounds.1),
    )
}

/// How many pixels a side the magnifier shows, and how big each is drawn.
const CELLS: i64 = 11;
const CELL: f64 = 12.0;
const CAPTION: f64 = 46.0;

/// What the overlay's surfaces ask of the picker (see [`overlay::Point`]): it follows the pointer, takes the keys
/// for the format and the one-pixel steps, and draws the magnifier.
/// How a pick ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picked {
    Colour(Rgb, Format),
    /// Escape or a button other than the primary.
    Cancelled,
    /// Taken, but no pixel was under the pointer to read (it was never seen on a surface).
    NoPixel,
}

struct Picker {
    shots: Rc<Vec<Shot>>,
    format: Cell<Format>,
    /// Where the pointer is: the output, and its position on that output's surface.
    pointer: Cell<Option<(usize, f64, f64)>>,
    /// The pixel that is read: the output, and its place in that output's picture.
    at: Cell<Option<(usize, u32, u32)>>,
}

impl Picker {
    fn new(shots: Rc<Vec<Shot>>, format: Format) -> Self {
        Self {
            shots,
            format: Cell::new(format),
            pointer: Cell::new(None),
            at: Cell::new(None),
        }
    }

    /// The colour at the read pixel, with the format it is to be written in.
    fn picked(&self) -> Option<(Rgb, Format)> {
        let (index, x, y) = self.at.get()?;
        Some((
            pixel_at(&self.shots.get(index)?.image, x, y)?,
            self.format.get(),
        ))
    }

    /// What the pick came to when it ended: `cancelled` says it was left.
    fn result(&self, cancelled: bool) -> Picked {
        if cancelled {
            return Picked::Cancelled;
        }
        self.picked().map_or(Picked::NoPixel, |(colour, format)| {
            Picked::Colour(colour, format)
        })
    }
}

impl overlay::Point for Picker {
    fn moved(&self, index: usize, x: f64, y: f64, width: f64, height: f64) {
        let Some(shot) = self.shots.get(index) else {
            return;
        };
        self.pointer.set(Some((index, x, y)));
        self.at.set(Some((
            index,
            sample_index(x, width, shot.image.width),
            sample_index(y, height, shot.image.height),
        )));
    }

    fn key(&self, key: gdk::Key) -> bool {
        let step = |dx: i32, dy: i32| {
            if let Some((index, x, y)) = self.at.get()
                && let Some(shot) = self.shots.get(index)
            {
                let (x, y) = nudge((x, y), dx, dy, shot.image.width, shot.image.height);
                self.at.set(Some((index, x, y)));
            }
        };
        match key {
            gdk::Key::Tab => self.format.set(self.format.get().next()),
            gdk::Key::Left => step(-1, 0),
            gdk::Key::Right => step(1, 0),
            gdk::Key::Up => step(0, -1),
            gdk::Key::Down => step(0, 1),
            _ => return false,
        }
        true
    }

    fn draw(&self, cr: &gtk::cairo::Context, index: usize, shot: &Shot, width: f64, height: f64) {
        let (Some((at_index, px, py)), Some((pointer_index, mx, my))) =
            (self.at.get(), self.pointer.get())
        else {
            return;
        };
        if pointer_index != index || at_index != index {
            return;
        }
        let side = CELLS as f64 * CELL;
        let (left, top) = place((mx, my), (side, side + CAPTION), (width, height), 18.0);
        let half = CELLS / 2;
        let image = &shot.image;
        // The pixels around the read one, each a square; outside the picture, a grey.
        for row in 0..CELLS {
            for column in 0..CELLS {
                let (x, y) = (i64::from(px) + column - half, i64::from(py) + row - half);
                let colour = u32::try_from(x)
                    .ok()
                    .zip(u32::try_from(y).ok())
                    .and_then(|(x, y)| pixel_at(image, x, y));
                match colour {
                    Some(colour) => set_source(cr, colour),
                    None => cr.set_source_rgb(0.5, 0.5, 0.5),
                }
                cr.rectangle(
                    left + column as f64 * CELL,
                    top + row as f64 * CELL,
                    CELL,
                    CELL,
                );
                let _ = cr.fill();
            }
        }
        // The read pixel, outlined twice so it shows on any colour, and the magnifier's own edge.
        let (cx, cy) = (left + half as f64 * CELL, top + half as f64 * CELL);
        cr.set_line_width(1.0);
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.rectangle(cx - 0.5, cy - 0.5, CELL + 1.0, CELL + 1.0);
        let _ = cr.stroke();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.rectangle(cx + 0.5, cy + 0.5, CELL - 1.0, CELL - 1.0);
        let _ = cr.stroke();
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.rectangle(left - 0.5, top - 0.5, side + 1.0, side + 1.0);
        let _ = cr.stroke();

        let Some(colour) = pixel_at(image, px, py) else {
            return;
        };
        // The caption: a swatch of the colour, its text in the current format, and the keys.
        cr.set_source_rgba(36.0 / 255.0, 34.0 / 255.0, 30.0 / 255.0, 0.92);
        cr.rectangle(left, top + side, side, CAPTION);
        let _ = cr.fill();
        set_source(cr, colour);
        cr.rectangle(left + 8.0, top + side + 8.0, 16.0, 16.0);
        let _ = cr.fill();
        cr.select_font_face(
            "Geist Mono",
            gtk::cairo::FontSlant::Normal,
            gtk::cairo::FontWeight::Normal,
        );
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.set_font_size(12.0);
        cr.move_to(left + 32.0, top + side + 21.0);
        let _ = cr.show_text(&self.format.get().text(colour));
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.6);
        cr.set_font_size(10.0);
        cr.move_to(left + 8.0, top + side + 39.0);
        let _ = cr.show_text("click copy · Tab format · arrows nudge · Esc");
    }
}

fn set_source(cr: &gtk::cairo::Context, Rgb { r, g, b }: Rgb) {
    cr.set_source_rgb(
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    );
}

/// Shows the magnifier on every output (the overlay's surfaces over the frozen screens). `done` gets the colour and
/// the format it was picked in, or says it was cancelled (Escape or a button other than the primary), or that there
/// was no pixel to read.
pub fn run(
    app: &gtk::Application,
    shots: Rc<Vec<Shot>>,
    format: Format,
    done: impl FnOnce(Picked) + 'static,
) {
    let picker = Rc::new(Picker::new(shots.clone(), format));
    let result = picker.clone();
    overlay::pick(app, shots, picker, move |choice| {
        done(result.result(choice == Choice::Cancel))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Rgb {
        Rgb { r, g, b }
    }

    #[test]
    fn hex_is_uppercase_and_padded() {
        assert_eq!(hex(rgb(0, 0, 0)), "#000000");
        assert_eq!(hex(rgb(255, 255, 255)), "#FFFFFF");
        assert_eq!(hex(rgb(1, 171, 15)), "#01AB0F");
    }

    #[test]
    fn rgb_is_css() {
        assert_eq!(rgb_css(rgb(12, 34, 56)), "rgb(12, 34, 56)");
        assert_eq!(rgb_css(rgb(0, 0, 255)), "rgb(0, 0, 255)");
    }

    #[test]
    fn hsl_matches_known_colours() {
        // Primaries, secondaries, greys: the textbook values.
        assert_eq!(hsl(rgb(255, 0, 0)), (0, 100, 50));
        assert_eq!(hsl(rgb(0, 255, 0)), (120, 100, 50));
        assert_eq!(hsl(rgb(0, 0, 255)), (240, 100, 50));
        assert_eq!(hsl(rgb(255, 255, 0)), (60, 100, 50));
        assert_eq!(hsl(rgb(0, 255, 255)), (180, 100, 50));
        assert_eq!(hsl(rgb(255, 0, 255)), (300, 100, 50));
        assert_eq!(hsl(rgb(0, 0, 0)), (0, 0, 0));
        assert_eq!(hsl(rgb(255, 255, 255)), (0, 0, 100));
        assert_eq!(hsl(rgb(128, 128, 128)), (0, 0, 50));
        // Mixed: #3366CC is hsl(220, 60%, 50%); #FF8040 is hsl(20, 100%, 63%) (62.7); #808000 is hsl(60, 100%, 25%).
        assert_eq!(hsl(rgb(0x33, 0x66, 0xCC)), (220, 60, 50));
        assert_eq!(hsl(rgb(0xFF, 0x80, 0x40)), (20, 100, 63));
        assert_eq!(hsl(rgb(0x80, 0x80, 0x00)), (60, 100, 25));
        // A red a hair toward blue is hue 359.76: rounded to 360, which is written 0, never 360.
        assert_eq!(hsl(rgb(255, 0, 1)), (0, 100, 50));
        assert_eq!(hsl(rgb(255, 0, 5)).0, 359);
        assert_eq!(hsl_css(rgb(0x33, 0x66, 0xCC)), "hsl(220, 60%, 50%)");
    }

    #[test]
    fn formats_parse_cycle_and_write() {
        assert_eq!(Format::parse("HEX"), Some(Format::Hex));
        assert_eq!(Format::parse("rgb"), Some(Format::Rgb));
        assert_eq!(Format::parse("Hsl"), Some(Format::Hsl));
        assert_eq!(Format::parse("cmyk"), None);
        assert_eq!(Format::Hex.next().next().next(), Format::Hex);
        let colour = rgb(0x33, 0x66, 0xCC);
        assert_eq!(Format::Hex.text(colour), "#3366CC");
        assert_eq!(Format::Rgb.text(colour), "rgb(51, 102, 204)");
        assert_eq!(Format::Hsl.text(colour), "hsl(220, 60%, 50%)");
    }

    #[test]
    fn the_pixel_under_the_pointer_follows_the_scale() {
        // Scale 1: the pointer is the pixel.
        assert_eq!(sample_index(0.0, 1920.0, 1920), 0);
        assert_eq!(sample_index(10.5, 1920.0, 1920), 10);
        assert_eq!(sample_index(1919.9, 1920.0, 1920), 1919);
        // Scale 2: two physical pixels a logical one.
        assert_eq!(sample_index(10.0, 1000.0, 2000), 20);
        assert_eq!(sample_index(10.49, 1000.0, 2000), 20);
        assert_eq!(sample_index(10.5, 1000.0, 2000), 21);
        // Scale 1.5 (1280 logical, 1920 physical): the physical pixel that contains the point, not the nearest.
        assert_eq!(sample_index(10.0, 1280.0, 1920), 15);
        assert_eq!(sample_index(10.4, 1280.0, 1920), 15);
        assert_eq!(sample_index(10.67, 1280.0, 1920), 16);
        assert_eq!(sample_index(1279.9, 1280.0, 1920), 1919);
        // A surface a pixel off the compositor's logical size (rounded 1.25 scale): the surface's own size rules.
        assert_eq!(sample_index(1536.0, 1536.0, 1920), 1919);
        assert_eq!(sample_index(768.0, 1536.0, 1920), 960);
    }

    #[test]
    fn the_pixel_stays_inside_the_picture() {
        assert_eq!(sample_index(-5.0, 100.0, 200), 0);
        assert_eq!(sample_index(500.0, 100.0, 200), 199);
        assert_eq!(sample_index(f64::NAN, 100.0, 200), 0);
        assert_eq!(sample_index(5.0, 0.0, 200), 0);
        assert_eq!(sample_index(5.0, 100.0, 0), 0);
    }

    fn picture(pixels: Pixels, data: Vec<u8>, width: u32, height: u32, stride: u32) -> Image {
        Image {
            width,
            height,
            stride,
            pixels,
            data,
        }
    }

    #[test]
    fn pixels_are_read_in_each_byte_order() {
        // One pixel, bytes 10, 20, 30, 255.
        let bgrx = picture(Pixels::Bgrx, vec![10, 20, 30, 0], 1, 1, 4);
        assert_eq!(pixel_at(&bgrx, 0, 0), Some(rgb(30, 20, 10)));
        let rgbx = picture(Pixels::Rgbx, vec![10, 20, 30, 0], 1, 1, 4);
        assert_eq!(pixel_at(&rgbx, 0, 0), Some(rgb(10, 20, 30)));
        let bgra = picture(Pixels::Bgra, vec![10, 20, 30, 255], 1, 1, 4);
        assert_eq!(pixel_at(&bgra, 0, 0), Some(rgb(30, 20, 10)));
        let rgba = picture(Pixels::Rgba, vec![10, 20, 30, 255], 1, 1, 4);
        assert_eq!(pixel_at(&rgba, 0, 0), Some(rgb(10, 20, 30)));
    }

    #[test]
    fn rows_are_found_by_the_stride_and_the_edges_are_none() {
        // 2 by 2, rows 12 bytes apart (padding between them).
        let mut data = vec![0u8; 24];
        data[0..4].copy_from_slice(&[1, 2, 3, 255]);
        data[4..8].copy_from_slice(&[4, 5, 6, 255]);
        data[12..16].copy_from_slice(&[7, 8, 9, 255]);
        data[16..20].copy_from_slice(&[10, 11, 12, 255]);
        let image = picture(Pixels::Rgbx, data, 2, 2, 12);
        assert_eq!(pixel_at(&image, 0, 0), Some(rgb(1, 2, 3)));
        assert_eq!(pixel_at(&image, 1, 0), Some(rgb(4, 5, 6)));
        assert_eq!(pixel_at(&image, 0, 1), Some(rgb(7, 8, 9)));
        assert_eq!(pixel_at(&image, 1, 1), Some(rgb(10, 11, 12)));
        assert_eq!(pixel_at(&image, 2, 0), None);
        assert_eq!(pixel_at(&image, 0, 2), None);
    }

    #[test]
    fn premultiplied_pixels_are_divided_by_their_alpha() {
        // Half-transparent white, premultiplied: 128 128 128 at alpha 128 is 255 255 255.
        let half = picture(Pixels::Bgra, vec![128, 128, 128, 128], 1, 1, 4);
        assert_eq!(pixel_at(&half, 0, 0), Some(rgb(255, 255, 255)));
        let faint = picture(Pixels::Rgba, vec![10, 20, 0, 51], 1, 1, 4);
        assert_eq!(pixel_at(&faint, 0, 0), Some(rgb(50, 100, 0)));
        let clear = picture(Pixels::Rgba, vec![9, 9, 9, 0], 1, 1, 4);
        assert_eq!(pixel_at(&clear, 0, 0), Some(rgb(0, 0, 0)));
        // A channel that exceeds its alpha (a rounding error in the source) does not wrap.
        let odd = picture(Pixels::Rgba, vec![250, 0, 0, 100], 1, 1, 4);
        assert_eq!(pixel_at(&odd, 0, 0), Some(rgb(255, 0, 0)));
    }

    #[test]
    fn the_arrow_keys_stay_in_the_picture() {
        assert_eq!(nudge((5, 5), 1, 0, 10, 10), (6, 5));
        assert_eq!(nudge((5, 5), 0, -1, 10, 10), (5, 4));
        assert_eq!(nudge((0, 0), -1, -1, 10, 10), (0, 0));
        assert_eq!(nudge((9, 9), 1, 1, 10, 10), (9, 9));
        assert_eq!(nudge((0, 0), 1, 1, 0, 0), (0, 0));
    }

    #[test]
    fn the_magnifier_flips_before_it_leaves_the_screen() {
        let size = (132.0, 178.0);
        let bounds = (1920.0, 1080.0);
        // Room: down and right of the pointer.
        assert_eq!(place((100.0, 100.0), size, bounds, 18.0), (118.0, 118.0));
        // Near the right edge: to the left of the pointer.
        assert_eq!(
            place((1900.0, 100.0), size, bounds, 18.0).0,
            1900.0 - 18.0 - 132.0
        );
        // Near the bottom: above it.
        assert_eq!(
            place((100.0, 1070.0), size, bounds, 18.0).1,
            1070.0 - 18.0 - 178.0
        );
        // A corner flips both ways, and never goes below zero.
        assert_eq!(
            place((1919.0, 1079.0), size, bounds, 18.0),
            (1919.0 - 150.0, 1079.0 - 196.0)
        );
        assert_eq!(
            place((10.0, 10.0), (500.0, 500.0), (300.0, 300.0), 18.0),
            (0.0, 0.0)
        );
    }

    /// A fake output: `physical` wide and high, shown on a surface `logical` wide and high. Every pixel has the
    /// colour (x, y, 7), so which one was read can be told.
    fn shot(physical: (u32, u32), logical: (i32, i32)) -> Shot {
        let mut data = Vec::new();
        for y in 0..physical.1 {
            for x in 0..physical.0 {
                data.extend_from_slice(&[x as u8, y as u8, 7, 255]);
            }
        }
        Shot {
            name: "fake".to_owned(),
            x: 0,
            y: 0,
            width: logical.0,
            height: logical.1,
            image: Image {
                width: physical.0,
                height: physical.1,
                stride: physical.0 * 4,
                pixels: Pixels::Rgbx,
                data,
            },
        }
    }

    fn picker(format: Format) -> Picker {
        Picker::new(
            Rc::new(vec![shot((20, 10), (10, 5)), shot((30, 30), (30, 30))]),
            format,
        )
    }

    use crate::overlay::Point;

    #[test]
    fn nothing_is_picked_before_the_pointer_has_been_seen() {
        let picker = picker(Format::Hex);
        assert_eq!(picker.picked(), None);
        assert_eq!(picker.result(false), Picked::NoPixel);
        assert_eq!(picker.result(true), Picked::Cancelled);
    }

    #[test]
    fn the_pointer_is_followed_to_the_pixel_it_is_over() {
        let picker = picker(Format::Hex);
        // Scale 2 on output 0: logical (3.2, 1.0) on a 10 by 5 surface is physical (6, 2).
        picker.moved(0, 3.2, 1.0, 10.0, 5.0);
        assert_eq!(picker.picked(), Some((rgb(6, 2, 7), Format::Hex)));
        assert_eq!(
            picker.result(false),
            Picked::Colour(rgb(6, 2, 7), Format::Hex)
        );
        // Another output has its own picture.
        picker.moved(1, 12.9, 4.0, 30.0, 30.0);
        assert_eq!(picker.picked(), Some((rgb(12, 4, 7), Format::Hex)));
        // The edges stay inside, and an output that does not exist is ignored.
        picker.moved(0, 99.0, -4.0, 10.0, 5.0);
        assert_eq!(picker.picked(), Some((rgb(19, 0, 7), Format::Hex)));
        picker.moved(5, 1.0, 1.0, 10.0, 5.0);
        assert_eq!(picker.picked(), Some((rgb(19, 0, 7), Format::Hex)));
    }

    #[test]
    fn the_arrows_move_the_read_pixel_and_stop_at_the_edge() {
        let picker = picker(Format::Rgb);
        // Before any pointer, nothing moves and the keys are still taken.
        assert!(picker.key(gdk::Key::Left));
        assert_eq!(picker.picked(), None);
        picker.moved(0, 3.2, 1.0, 10.0, 5.0);
        assert!(picker.key(gdk::Key::Right));
        assert_eq!(picker.picked(), Some((rgb(7, 2, 7), Format::Rgb)));
        assert!(picker.key(gdk::Key::Down));
        assert!(picker.key(gdk::Key::Down));
        assert!(picker.key(gdk::Key::Up));
        assert_eq!(picker.picked(), Some((rgb(7, 3, 7), Format::Rgb)));
        for _ in 0..40 {
            picker.key(gdk::Key::Left);
            picker.key(gdk::Key::Up);
        }
        assert_eq!(picker.picked(), Some((rgb(0, 0, 7), Format::Rgb)));
        // Moving the pointer again starts from the pointer.
        picker.moved(0, 5.0, 2.5, 10.0, 5.0);
        assert_eq!(picker.picked(), Some((rgb(10, 5, 7), Format::Rgb)));
    }

    #[test]
    fn tab_changes_the_format_and_other_keys_are_left_alone() {
        let picker = picker(Format::Hex);
        picker.moved(0, 1.0, 1.0, 10.0, 5.0);
        assert!(picker.key(gdk::Key::Tab));
        assert_eq!(picker.picked().map(|(_, format)| format), Some(Format::Rgb));
        assert!(picker.key(gdk::Key::Tab));
        assert!(picker.key(gdk::Key::Tab));
        assert_eq!(picker.picked().map(|(_, format)| format), Some(Format::Hex));
        assert!(!picker.key(gdk::Key::a));
        assert!(!picker.key(gdk::Key::Return));
    }
}
