//! The live picture a page opens on: the shared kit's (`autark_common::kit`), tested here with Settings' sheet.

pub use autark_common::kit::{LINE, SCENE, animate, bubble, disc, picture, source};

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::super::tests::{settle, shown};
    use super::*;
    use gtk::prelude::*;

    /// How many steps come in the next 300 ms.
    fn moved(steps: &Cell<u32>) -> u32 {
        // What was already on its way gets there.
        settle(100);
        let before = steps.get();
        settle(300);
        steps.get() - before
    }

    fn near(colour: [u8; 3], to: [u8; 3]) -> bool {
        colour.iter().zip(to).all(|(a, b)| a.abs_diff(b) <= 6)
    }

    /// The wallpaper the desktop has, a scene or a picture of the person's, washed by the veil; and the next one, when
    /// it is changed while the page is open.
    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_picture_shows_the_wallpaper_under_the_veil_and_follows_it() {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        let config = std::path::PathBuf::from(&home).join(".config/autark");
        std::fs::create_dir_all(&config).unwrap();
        let theme = |wallpaper: &str| {
            std::fs::write(
                config.join("theme.toml"),
                format!("look = \"linen\"\ntheme = \"light\"\nwallpaper = \"{wallpaper}\"\n"),
            )
            .unwrap();
        };
        theme("daylight");
        gtk::init().expect("a display");
        crate::load_css();
        let frame = picture(LINE);
        frame.set_valign(gtk::Align::Start);
        let window = gtk::Window::new();
        window.set_default_size(600, 300);
        window.set_child(Some(&frame));
        window.present();
        settle(400);
        // With its hairline.
        assert_eq!(frame.measure(gtk::Orientation::Vertical, -1).1, LINE);
        // Daylight's sky, #DCE6F2, under 70 % of Linen's white.
        let colour = shown(&frame, 20, 20);
        assert!(
            near(colour, [245, 248, 251]),
            "the scene, veiled: {colour:?}"
        );

        let red = std::path::PathBuf::from(&home).join("red.png");
        gtk::gdk::MemoryTexture::new(
            64,
            64,
            gtk::gdk::MemoryFormat::R8g8b8,
            &gtk::glib::Bytes::from_owned([255u8, 0, 0].repeat(64 * 64)),
            64 * 3,
        )
        .save_to_png(&red)
        .expect("a picture of red");
        theme(red.to_str().unwrap());
        settle(1500);
        let colour = shown(&frame, 20, 20);
        assert!(
            near(colour, [255, 179, 179]),
            "the picture, veiled: {colour:?}"
        );
        window.close();
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_picture_moves_only_while_shown_and_while_motion_is_on() {
        gtk::init().expect("a display");
        let settings = gtk::Settings::default().expect("settings");
        settings.set_gtk_enable_animations(true);
        let area = gtk::DrawingArea::builder()
            .content_width(100)
            .content_height(100)
            .build();
        let steps = Rc::new(Cell::new(0));
        animate(&area, {
            let steps = steps.clone();
            move |_| {
                steps.set(steps.get() + 1);
                true
            }
        });
        let window = gtk::Window::new();
        window.set_child(Some(&area));
        window.present();
        settle(200);
        assert!(moved(&steps) > 1, "it moves once it is shown");

        area.set_visible(false);
        assert_eq!(moved(&steps), 0, "it stops once hidden");
        area.set_visible(true);
        assert!(moved(&steps) > 1, "and goes on when shown again");

        settings.set_gtk_enable_animations(false);
        assert_eq!(moved(&steps), 0, "it stops under reduced motion");
        area.set_visible(false);
        settle(100);
        area.set_visible(true);
        assert_eq!(moved(&steps), 0, "and does not start under it");
        window.close();
    }
}
