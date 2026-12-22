//! The wallpapers, drawn rather than shipped as pictures: Linen is `design/canvas/Wallpaper.dc.html` in
//! the Autark repo, Ridge, Dusk and Daylight are the same hills in the colours of Settings' wallpaper cards, and
//! Frost is the macOS-like look's own: soft fields of colour with a glowing sweep across them, in a light and a dark
//! variant. `theme.toml` names one of them, or a picture's path.

/// A scene: its name, and how it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scene {
    pub id: &'static str,
    pub label: &'static str,
    pub art: Art,
}

/// How a scene is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Art {
    /// A sky, a band below the horizon, the sun or moon, and four hills from back to front.
    Hills {
        sky: &'static str,
        band: &'static str,
        sun: &'static str,
        hills: [&'static str; 4],
    },
    /// A gradient from `top` to `bottom`, soft round fields of colour on it, and a broad glowing sweep over those.
    Fields {
        top: &'static str,
        bottom: &'static str,
        fields: &'static [Field],
        sweep: Sweep,
    },
}

/// A round field of colour that fades to nothing at its edge. Places and sizes are in the design's 1440 by 900.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub x: i32,
    pub y: i32,
    pub radius: i32,
    pub colour: &'static str,
    /// How strong it is at its centre, in percent.
    pub strength: u8,
}

/// A wide soft band from the lower left to the upper right, from colour `from` to colour `to`, `strength` percent
/// at its core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sweep {
    pub from: &'static str,
    pub to: &'static str,
    pub strength: u8,
}

const fn hills(
    id: &'static str,
    label: &'static str,
    sky: &'static str,
    band: &'static str,
    sun: &'static str,
    hills: [&'static str; 4],
) -> Scene {
    Scene {
        id,
        label,
        art: Art::Hills {
            sky,
            band,
            sun,
            hills,
        },
    }
}

pub const SCENES: [Scene; 5] = [
    hills(
        "linen",
        "Linen",
        "#EFE9DF",
        "#E9E2D6",
        "#A9C7B6",
        ["#DDD4C5", "#D0C5B3", "#B9CBBE", "#9DB5A5"],
    ),
    hills(
        "ridge",
        "Ridge",
        "#16181E",
        "#191B22",
        "#4C8DF7",
        ["#2F3440", "#262A34", "#20232B", "#1A1C22"],
    ),
    hills(
        "dusk",
        "Dusk",
        "#1B2436",
        "#1F2A3E",
        "#E8914A",
        ["#36435E", "#2C3850", "#252F45", "#1E2639"],
    ),
    hills(
        "daylight",
        "Daylight",
        "#DCE6F2",
        "#D3DFEC",
        "#FFFFFF",
        ["#C3D2E3", "#AFC2D8", "#9EB4CD", "#8EA6C2"],
    ),
    FROST,
];

/// Frost, light: an airy blue and lilac, a little peach low on the right.
pub const FROST: Scene = Scene {
    id: "frost",
    label: "Frost",
    art: Art::Fields {
        top: "#C9DEFB",
        bottom: "#E6DDF8",
        fields: &[
            Field {
                x: 1090,
                y: 210,
                radius: 620,
                colour: "#2F7BF6",
                strength: 82,
            },
            Field {
                x: 240,
                y: 660,
                radius: 580,
                colour: "#8F78F0",
                strength: 62,
            },
            Field {
                x: 700,
                y: 840,
                radius: 520,
                colour: "#44BDF0",
                strength: 56,
            },
            Field {
                x: 1260,
                y: 770,
                radius: 420,
                colour: "#FFA77A",
                strength: 46,
            },
            Field {
                x: 520,
                y: 170,
                radius: 460,
                colour: "#FFFFFF",
                strength: 62,
            },
        ],
        sweep: Sweep {
            from: "#9CC2FF",
            to: "#2F6BF2",
            strength: 52,
        },
    },
};

/// Frost, dark: deep indigo and violet with a teal glow.
pub const FROST_DARK: Scene = Scene {
    id: "frost",
    label: "Frost",
    art: Art::Fields {
        top: "#0B0E1F",
        bottom: "#15112C",
        fields: &[
            Field {
                x: 1090,
                y: 230,
                radius: 620,
                colour: "#3E4BD8",
                strength: 64,
            },
            Field {
                x: 240,
                y: 650,
                radius: 560,
                colour: "#7B3FD1",
                strength: 54,
            },
            Field {
                x: 720,
                y: 850,
                radius: 480,
                colour: "#1FA3B8",
                strength: 38,
            },
            Field {
                x: 1270,
                y: 770,
                radius: 380,
                colour: "#C23B8F",
                strength: 28,
            },
            Field {
                x: 520,
                y: 170,
                radius: 440,
                colour: "#8FA8FF",
                strength: 22,
            },
        ],
        sweep: Sweep {
            from: "#9AA8FF",
            to: "#5B3FD1",
            strength: 34,
        },
    },
};

/// Linen at night: the same hills in the dark theme's warm greys and a muted sage sun. Used when the wallpaper is Linen and the theme is dark;
/// the other scenes are the ones you picked and stay as they are, except Frost, which has a dark variant of its own.
pub const LINEN_DARK: Scene = hills(
    "linen",
    "Linen",
    "#1E1C18",
    "#221F1B",
    "#4F7561",
    ["#2B2823", "#322E28", "#2E4237", "#26362E"],
);

/// The scene the design is drawn at.
pub const WIDTH: f64 = 1440.0;
pub const HEIGHT: f64 = 900.0;

/// Where the band starts, and the sun.
#[cfg(feature = "style")]
const HORIZON: f64 = 320.0;
#[cfg(feature = "style")]
const SUN: (f64, f64, f64) = (1040.0, 400.0, 88.0);

/// Each hill's ridge line, left to right; it's closed along the bottom.
#[cfg(feature = "style")]
const RIDGES: [&[(f64, f64)]; 4] = [
    &[
        (0.0, 560.0),
        (180.0, 470.0),
        (330.0, 520.0),
        (520.0, 400.0),
        (690.0, 500.0),
        (860.0, 430.0),
        (1010.0, 490.0),
        (1180.0, 380.0),
        (1330.0, 460.0),
        (1440.0, 420.0),
    ],
    &[
        (0.0, 640.0),
        (140.0, 580.0),
        (300.0, 620.0),
        (470.0, 540.0),
        (640.0, 610.0),
        (800.0, 560.0),
        (980.0, 630.0),
        (1150.0, 560.0),
        (1300.0, 600.0),
        (1440.0, 570.0),
    ],
    &[
        (0.0, 730.0),
        (200.0, 660.0),
        (380.0, 700.0),
        (560.0, 640.0),
        (760.0, 720.0),
        (940.0, 670.0),
        (1120.0, 730.0),
        (1300.0, 680.0),
        (1440.0, 710.0),
    ],
    &[
        (0.0, 820.0),
        (240.0, 760.0),
        (480.0, 800.0),
        (720.0, 750.0),
        (960.0, 810.0),
        (1200.0, 770.0),
        (1440.0, 800.0),
    ],
];

/// The scene `name` names, if it names one rather than a picture.
pub fn scene(name: &str) -> Option<&'static Scene> {
    SCENES.iter().find(|scene| scene.id == name)
}

/// [`scene`], with Linen and Frost drawn in their dark colours when `dark`.
pub fn scene_for(name: &str, dark: bool) -> Option<&'static Scene> {
    match scene(name) {
        Some(found) if dark && found.id == "linen" => Some(&LINEN_DARK),
        Some(found) if dark && found.id == "frost" => Some(&FROST_DARK),
        other => other,
    }
}

/// Whether `name` is a picture's path rather than a scene.
pub fn is_picture(name: &str) -> bool {
    name.starts_with('/') || name.starts_with('~')
}

/// A picture's path with `~` worked out.
pub fn picture_path(name: &str) -> std::path::PathBuf {
    match name.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default()
            .join(rest),
        None => name.into(),
    }
}

/// Paints `scene` to cover `width` by `height`, centred, as a picture set to cover would be.
#[cfg(feature = "style")]
pub fn draw(cr: &gtk::cairo::Context, scene: &Scene, width: f64, height: f64) {
    let scale = (width / WIDTH).max(height / HEIGHT);
    cr.save().ok();
    cr.translate(
        (width - WIDTH * scale) / 2.0,
        (height - HEIGHT * scale) / 2.0,
    );
    cr.scale(scale, scale);
    let soft = matches!(scene.art, Art::Fields { .. });
    match scene.art {
        Art::Hills {
            sky,
            band,
            sun,
            hills,
        } => draw_hills(cr, sky, band, sun, hills),
        Art::Fields {
            top,
            bottom,
            fields,
            sweep,
        } => draw_fields(cr, top, bottom, fields, sweep),
    }
    cr.restore().ok();
    if soft {
        grain(cr);
    }
}

/// The side of the noise tile, in pixels.
#[cfg(feature = "style")]
const GRAIN: i32 = 128;

/// A little noise over the soft scenes: their gradients are stacked so thinly that 8-bit steps show as bands and
/// radial rings, and a grain a level or two deep breaks every step up into dither, where the eye finds no edge.
/// Painted in the caller's own pixels (not the scene's scale), from a tile that is the same every time.
#[cfg(feature = "style")]
fn grain(cr: &gtk::cairo::Context) {
    use gtk::cairo::{Extend, Format, ImageSurface, SurfacePattern};

    let Ok(mut tile) = ImageSurface::create(Format::ARgb32, GRAIN, GRAIN) else {
        return;
    };
    let stride = tile.stride() as usize;
    if let Ok(mut data) = tile.data() {
        let mut state: u32 = 0x9E37_79B9;
        for y in 0..GRAIN as usize {
            for x in 0..GRAIN as usize {
                // xorshift32: a fixed sequence, so the grain doesn't shimmer between draws.
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                // Premultiplied: alpha 2 of 255, black or white, which is a level or two either way.
                let value = if state & 0x100 == 0 { 0 } else { 2 };
                let at = y * stride + x * 4;
                data[at..at + 4].copy_from_slice(&[value, value, value, 2]);
            }
        }
    }
    let pattern = SurfacePattern::create(&tile);
    pattern.set_extend(Extend::Repeat);
    cr.save().ok();
    cr.set_source(&pattern).ok();
    cr.paint().ok();
    cr.restore().ok();
}

#[cfg(feature = "style")]
fn draw_hills(cr: &gtk::cairo::Context, sky: &str, band: &str, sun: &str, colours: [&str; 4]) {
    use crate::theme::set_source;

    set_source(cr, sky, 1.0);
    cr.rectangle(0.0, 0.0, WIDTH, HEIGHT);
    cr.fill().ok();
    set_source(cr, band, 1.0);
    cr.rectangle(0.0, HORIZON, WIDTH, HEIGHT - HORIZON);
    cr.fill().ok();
    set_source(cr, sun, 1.0);
    cr.arc(SUN.0, SUN.1, SUN.2, 0.0, std::f64::consts::TAU);
    cr.fill().ok();
    for (ridge, colour) in RIDGES.iter().zip(colours) {
        for (index, &(x, y)) in ridge.iter().enumerate() {
            if index == 0 {
                cr.move_to(x, y);
            } else {
                cr.line_to(x, y);
            }
        }
        cr.line_to(WIDTH, HEIGHT);
        cr.line_to(0.0, HEIGHT);
        cr.close_path();
        set_source(cr, colour, 1.0);
        cr.fill().ok();
    }
}

/// How a field fades from its centre (1) to its edge (0): `(1 - t)^2`, in steps cairo joins smoothly.
#[cfg(feature = "style")]
const FADE: [(f64, f64); 6] = [
    (0.0, 1.0),
    (0.2, 0.64),
    (0.4, 0.36),
    (0.6, 0.16),
    (0.8, 0.04),
    (1.0, 0.0),
];

#[cfg(feature = "style")]
fn draw_fields(cr: &gtk::cairo::Context, top: &str, bottom: &str, fields: &[Field], sweep: Sweep) {
    use gtk::cairo::{LinearGradient, RadialGradient};

    use crate::theme::rgb;

    let [r, g, b] = rgb(top);
    let [r2, g2, b2] = rgb(bottom);
    let base = LinearGradient::new(0.0, 0.0, 0.0, HEIGHT);
    base.add_color_stop_rgb(0.0, r, g, b);
    base.add_color_stop_rgb(1.0, r2, g2, b2);
    cr.set_source(&base).ok();
    cr.rectangle(0.0, 0.0, WIDTH, HEIGHT);
    cr.fill().ok();

    for field in fields {
        let [r, g, b] = rgb(field.colour);
        let strength = f64::from(field.strength) / 100.0;
        let (x, y) = (f64::from(field.x), f64::from(field.y));
        let glow = RadialGradient::new(x, y, 0.0, x, y, f64::from(field.radius));
        for (at, level) in FADE {
            glow.add_color_stop_rgba(at, r, g, b, strength * level);
        }
        cr.set_source(&glow).ok();
        cr.rectangle(0.0, 0.0, WIDTH, HEIGHT);
        cr.fill().ok();
    }

    // The sweep: the same curve stroked again and again, each time narrower and a little stronger, so that its
    // edges fall off softly instead of ending in a line.
    let [r, g, b] = rgb(sweep.from);
    let [r2, g2, b2] = rgb(sweep.to);
    let strength = f64::from(sweep.strength) / 100.0;
    const LAYERS: u32 = 48;
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    for layer in 0..LAYERS {
        let t = f64::from(layer) / f64::from(LAYERS - 1);
        let alpha = strength * 0.055 * (0.4 + 0.6 * t);
        let colours = LinearGradient::new(0.0, HEIGHT, WIDTH, 0.0);
        colours.add_color_stop_rgba(0.0, r, g, b, alpha);
        colours.add_color_stop_rgba(1.0, r2, g2, b2, alpha);
        cr.set_source(&colours).ok();
        cr.set_line_width(320.0 - 290.0 * t);
        cr.move_to(-160.0, 880.0);
        cr.curve_to(380.0, 260.0, 860.0, 760.0, 1600.0, 90.0);
        cr.stroke().ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_scenes_or_pictures() {
        assert_eq!(scene("dusk").map(|scene| scene.label), Some("Dusk"));
        assert!(scene("/home/user/sea.jpg").is_none());
        assert!(is_picture("~/Pictures/sea.jpg") && !is_picture("linen"));
        assert!(picture_path("~/sea.jpg").ends_with("sea.jpg"));
    }

    #[test]
    fn frost_is_a_scene_with_a_dark_variant() {
        assert_eq!(scene("frost").map(|scene| scene.label), Some("Frost"));
        let name = |scene: Option<&Scene>| scene.map(|scene| scene.id);
        assert_eq!(name(scene_for("frost", false)), Some("frost"));
        assert_eq!(scene_for("frost", false), Some(&FROST));
        assert_eq!(scene_for("frost", true), Some(&FROST_DARK));
        assert_ne!(FROST, FROST_DARK);
        // Linen keeps its own dark side, and the others stay as they are in both themes.
        assert_eq!(scene_for("linen", true), Some(&LINEN_DARK));
        for id in ["ridge", "dusk", "daylight"] {
            assert_eq!(scene_for(id, true), scene_for(id, false), "{id}");
        }
        assert_eq!(SCENES.len(), 5);
    }

    #[test]
    fn frost_is_drawn_from_valid_colours_in_the_design() {
        let valid = |colour: &str| {
            colour.len() == 7
                && colour.starts_with('#')
                && colour[1..].chars().all(|c| c.is_ascii_hexdigit())
        };
        for scene in [FROST, FROST_DARK] {
            let Art::Fields {
                top,
                bottom,
                fields,
                sweep,
            } = scene.art
            else {
                panic!("Frost is fields of colour, not hills");
            };
            assert!(valid(top) && valid(bottom) && valid(sweep.from) && valid(sweep.to));
            assert!(sweep.strength <= 100 && sweep.strength > 0);
            assert!(fields.len() >= 4, "large soft colour fields");
            for field in fields {
                assert!(valid(field.colour), "{}", field.colour);
                assert!(field.strength <= 100 && field.strength > 0);
                assert!(field.radius > 0);
                // Each field is centred inside the picture.
                assert!(
                    (0..WIDTH as i32).contains(&field.x) && (0..HEIGHT as i32).contains(&field.y)
                );
            }
        }
    }

    /// Pixels of `scene` drawn at `width` by `height`, as premultiplied BGRA.
    #[cfg(feature = "style")]
    fn pixels(scene: &Scene, width: i32, height: i32) -> Vec<u8> {
        use gtk::cairo::{Context, Format, ImageSurface};

        let mut surface = ImageSurface::create(Format::ARgb32, width, height).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            draw(&cr, scene, f64::from(width), f64::from(height));
        }
        surface.data().unwrap().to_vec()
    }

    #[cfg(feature = "style")]
    fn lumas(data: &[u8]) -> Vec<f64> {
        data.chunks(4)
            .map(|p| 0.2126 * f64::from(p[2]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[0]))
            .collect()
    }

    #[cfg(feature = "style")]
    #[test]
    fn frost_fills_any_shape_with_soft_colour() {
        // At the design's size a pixel differs from its neighbour by a few of 255 at most (8-bit rounding in the
        // stacked gradients, and two more of the grain); drawn smaller the same gradients are steeper per pixel. A
        // hard edge would be 20 or more.
        for (width, height, soft) in [
            (1440, 900, 6.0),
            (320, 200, 8.0),
            (200, 320, 8.0),
            (640, 120, 8.0),
        ] {
            for scene in [FROST, FROST_DARK] {
                let data = pixels(&scene, width, height);
                assert!(data.chunks(4).all(|p| p[3] == 255), "every pixel is opaque");
                let luma = lumas(&data);
                let (min, max) = luma
                    .iter()
                    .fold((255.0f64, 0.0f64), |(lo, hi), &v| (lo.min(v), hi.max(v)));
                assert!(max - min > 25.0, "not flat: {min}..{max}");
                // Soft: no pixel differs much from the one beside it.
                let w = width as usize;
                let step = (0..luma.len() - 1)
                    .filter(|i| (i + 1) % w != 0)
                    .map(|i| (luma[i + 1] - luma[i]).abs())
                    .fold(0.0f64, f64::max);
                assert!(step < soft, "an edge of {step} between neighbours");
            }
        }
    }

    /// V32: the soft scenes were stacked gradients that showed as rings, where an 8-bit step runs on for dozens of
    /// pixels. With the grain no step runs on: the longest run of one level along a row is short.
    #[cfg(feature = "style")]
    #[test]
    fn frost_has_no_long_flat_steps() {
        let longest = |scene: &Scene| {
            let (width, height) = (1440usize, 900usize);
            let data = pixels(scene, width as i32, height as i32);
            let mut longest = 0;
            for y in 0..height {
                let row = &data[y * width * 4..(y + 1) * width * 4];
                let mut run = 1;
                for x in 1..width {
                    // The green channel; a run is as long as it stays one level.
                    if row[x * 4 + 1] == row[(x - 1) * 4 + 1] {
                        run += 1;
                        longest = longest.max(run);
                    } else {
                        run = 1;
                    }
                }
            }
            longest
        };
        for scene in [FROST, FROST_DARK] {
            let run = longest(&scene);
            assert!(run <= 16, "{run} pixels in a row on one level");
        }
        // The same drawing twice is the same pixels.
        assert_eq!(pixels(&FROST, 320, 200), pixels(&FROST, 320, 200));
    }

    #[cfg(feature = "style")]
    #[test]
    fn frost_light_is_light_and_dark_is_dark() {
        let mean = |scene: &Scene| {
            let luma = lumas(&pixels(scene, 320, 200));
            luma.iter().sum::<f64>() / luma.len() as f64
        };
        assert!(mean(&FROST) > 170.0, "{}", mean(&FROST));
        assert!(mean(&FROST_DARK) < 70.0, "{}", mean(&FROST_DARK));
    }

    #[cfg(feature = "style")]
    #[test]
    fn the_hill_scenes_draw_as_before() {
        // Linen at 1440 x 900, the design's own size: the sky, the band, the sun and a hill, at known places.
        let data = pixels(&SCENES[0], 1440, 900);
        let at = |x: usize, y: usize| {
            let p = &data[(y * 1440 + x) * 4..][..4];
            format!("#{:02X}{:02X}{:02X}", p[2], p[1], p[0])
        };
        assert_eq!(at(10, 10), "#EFE9DF");
        assert_eq!(at(10, 340), "#E9E2D6");
        assert_eq!(at(1040, 400), "#A9C7B6");
        assert_eq!(at(10, 890), "#9DB5A5");
    }
}
