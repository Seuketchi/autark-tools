//! The Terminal page's picture: a window as the terminal would paint it by `terminal.toml` as it is now, so that a
//! choice shows there first.

use std::cell::RefCell;
use std::rc::Rc;

use autark_common::theme::{self, Theme};
use gtk::prelude::*;
use gtk::{gdk, glib};
use toml_edit::DocumentMut;

use super::{PRESETS, dark, defaults};
use crate::config;
use crate::ui::live;

/// How high the picture is, and the window in it.
const HEIGHT: i32 = 236;
const WINDOW: (i32, i32) = (480, 172);

/// What the window shows. Colours are `#RRGGBB`.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    text: String,
    background: String,
    cursor: String,
    sixteen: [String; 16],
    font: String,
    size: f64,
    line: f64,
    opacity: f64,
    shape: String,
    tabs: bool,
    status: bool,
}

/// `colour` as markup takes it, if it is one.
fn hex(colour: &str) -> Option<String> {
    let rgba = gdk::RGBA::parse(colour).ok()?;
    let part = |value: f32| (value * 255.0).round() as u8;
    Some(format!(
        "#{:02X}{:02X}{:02X}",
        part(rgba.red()),
        part(rgba.green()),
        part(rgba.blue())
    ))
}

/// The terminal's own reading of the file: the preset for the scheme, and the file's own colours in its place.
fn shown(document: &DocumentMut, theme: &Theme) -> Shown {
    let word =
        |key: &str, else_: &str| config::get_str(document, key).unwrap_or_else(|| else_.to_owned());
    let number = |key: &str, else_: f64, min: f64, max: f64| {
        config::get_float(document, key)
            .unwrap_or(else_)
            .clamp(min, max)
    };
    let (preset, scheme) = (word("preset", "warm"), word("scheme", "follow"));
    let [text, background, cursor] = defaults(&preset, &scheme, theme);
    let own = |key: &str, else_: String| {
        config::get_str(document, key)
            .and_then(|colour| hex(&colour))
            .or_else(|| hex(&else_))
            .unwrap_or_default()
    };
    let offered = PRESETS
        .iter()
        .find(|offered| offered.id == preset)
        .unwrap_or(&PRESETS[0]);
    let preset = offered.sixteen[usize::from(dark(&scheme, theme))];
    // Sixteen colours of one's own, or none of them.
    let palette = document
        .get("palette")
        .and_then(|item| item.as_array())
        .and_then(|colours| {
            let colours: Vec<String> = colours
                .iter()
                .filter_map(|colour| hex(colour.as_str()?))
                .collect();
            <[String; 16]>::try_from(colours).ok()
        });
    Shown {
        text: own("foreground", text),
        background: own("background", background),
        cursor: own("cursor_color", cursor),
        sixteen: palette.unwrap_or_else(|| preset.map(str::to_owned)),
        font: word("font", "Geist Mono"),
        size: number("font_size", 13.0, 8.0, 32.0),
        line: number("line_height", 1.0, 1.0, 2.0),
        opacity: number("opacity", 1.0, 0.5, 1.0),
        shape: word("cursor", "block"),
        tabs: word("tabs", "auto") == "always",
        status: config::get_bool(document, "status_bar").unwrap_or(false),
    }
}

/// The lines in the window, in Pango markup.
fn lines(shown: &Shown) -> String {
    let ink = |colour: &str, words: &str| format!("<span foreground=\"{colour}\">{words}</span>");
    let [red, green, yellow, blue] = [1, 2, 3, 4].map(|index| shown.sixteen[index].as_str());
    let path = ink(blue, "~/Projects");
    let cursor = match shown.shape.as_str() {
        "bar" => ink(&shown.cursor, "▏"),
        "underline" => ink(&shown.cursor, "▁"),
        _ => format!(
            "<span background=\"{}\" foreground=\"{}\"> </span>",
            shown.cursor, shown.background
        ),
    };
    let text = [
        format!("{path} ls"),
        format!(
            "{}   {}   notes.md   {}",
            ink(blue, "docs"),
            ink(blue, "photos"),
            ink(green, "install.sh")
        ),
        format!("{path} git status"),
        format!(
            "{} {}",
            ink(red, "modified: notes.md"),
            ink(yellow, "new: plan.md")
        ),
        format!("{path} {cursor}"),
    ]
    .join("\n");
    format!(
        "<span font=\"{} {}px\" foreground=\"{}\" line_height=\"{:.2}\">{text}</span>",
        glib::markup_escape_text(&shown.font),
        shown.size.round(),
        shown.text,
        // A terminal's own spacing of 1 is a little more than a label's.
        1.25 * shown.line,
    )
}

/// The picture, and what reads the file again into it.
pub(super) fn picture() -> (gtk::Overlay, Rc<dyn Fn()>) {
    let frame = live::picture(HEIGHT);
    let window = gtk::Overlay::new();
    window.add_css_class("term-window");
    window.set_overflow(gtk::Overflow::Hidden);
    window.set_halign(gtk::Align::Center);
    window.set_valign(gtk::Align::Center);
    let ground = gtk::DrawingArea::builder()
        .content_width(WINDOW.0)
        .content_height(WINDOW.1)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    window.set_child(Some(&ground));
    let label = |left: i32, top: i32, at: gtk::Align| {
        let label = gtk::Label::new(None);
        label.set_halign(gtk::Align::Start);
        label.set_valign(at);
        label.set_xalign(0.0);
        label.set_margin_start(left);
        if at == gtk::Align::End {
            label.set_margin_bottom(top);
        } else {
            label.set_margin_top(top);
        }
        window.add_overlay(&label);
        label
    };
    let title = label(76, 9, gtk::Align::Start);
    let body = label(16, 36, gtk::Align::Start);
    let status = label(16, 6, gtk::Align::End);
    frame.add_overlay(&window);

    let now: Rc<RefCell<Option<Shown>>> = Rc::default();
    ground.set_draw_func({
        let now = now.clone();
        move |_, cr, width, height| {
            let Some(shown) = &*now.borrow() else {
                return;
            };
            draw(cr, shown, width.into(), height.into());
        }
    });
    // Weak: a handler that held what it sits in would keep the pane after it is replaced.
    let refresh: Rc<dyn Fn()> = Rc::new({
        let (ground, title, body, status) = (
            ground.downgrade(),
            title.downgrade(),
            body.downgrade(),
            status.downgrade(),
        );
        move || {
            let (Some(ground), Some(title), Some(body), Some(status)) = (
                ground.upgrade(),
                title.upgrade(),
                body.upgrade(),
                status.upgrade(),
            ) else {
                return;
            };
            let shown = shown(&config::read("terminal"), &theme::look().theme);
            title.set_markup(&format!(
                "<span foreground=\"{}\" weight=\"600\">Projects</span>",
                shown.text
            ));
            body.set_markup(&lines(&shown));
            body.set_margin_top(if shown.tabs { 58 } else { 36 });
            status.set_visible(shown.status);
            status.set_markup(&format!(
                "<span foreground=\"{}\" size=\"small\">~/Projects   main   ✓</span>",
                shown.text
            ));
            now.replace(Some(shown));
            ground.queue_draw();
        }
    });
    refresh();
    theme::on_fade(&frame, {
        let refresh = refresh.clone();
        move || refresh()
    });
    (frame, refresh)
}

/// The window's ground, its three buttons, and the tab and status bars when they are on.
fn draw(cr: &gtk::cairo::Context, shown: &Shown, width: f64, height: f64) {
    let paint = |colour: &str, seen: f64| theme::set_source(cr, colour, seen);
    paint(&shown.background, shown.opacity);
    let _ = cr.paint();
    let look = theme::look();
    let palette = &look.palette;
    for (index, colour) in [&palette.dot_close, &palette.dot_minimize, &palette.dot_zoom]
        .into_iter()
        .enumerate()
    {
        live::disc(cr, 18.0 + 20.0 * index as f64, 17.0, 6.0, colour);
    }
    if shown.tabs {
        paint(&shown.text, 0.10);
        cr.rectangle(12.0, 34.0, 110.0, 18.0);
        let _ = cr.fill();
    }
    if shown.status {
        paint(&shown.text, 0.12);
        cr.rectangle(0.0, height - 27.0, width, 1.0);
        let _ = cr.fill();
    }
}

#[cfg(test)]
mod tests {
    use autark_common::theme::Mode;

    use super::*;

    fn read(file: &str) -> Shown {
        let theme = Theme {
            theme: Mode::Light,
            ..Theme::default()
        };
        shown(&file.parse().expect("toml"), &theme)
    }

    #[test]
    fn the_picture_paints_by_the_preset_and_the_scheme() {
        let plain = read("");
        assert_eq!(plain.sixteen[1], PRESETS[0].sixteen[0][1]);
        assert_eq!(plain.background, "#EFECE5");
        let vivid = read("preset = \"vivid\"\nscheme = \"dark\"\n");
        assert_eq!(vivid.sixteen[1], PRESETS[1].sixteen[1][1]);
    }

    #[test]
    fn colours_of_ones_own_take_the_presets_place() {
        let mine =
            read("background = \"#101010\"\nforeground = \"red\"\ncursor_color = \"nonsense\"\n");
        assert_eq!(
            (mine.background.as_str(), mine.text.as_str()),
            ("#101010", "#FF0000")
        );
        assert_eq!(mine.cursor, read("").cursor, "not a colour: the theme's");
        let sixteen = format!("palette = [{}]\n", ["\"#123456\""; 16].join(","));
        assert_eq!(read(&sixteen).sixteen[4], "#123456");
        assert_eq!(read("palette = [\"#123456\"]\n").sixteen, read("").sixteen);
    }

    #[test]
    fn the_cursor_is_drawn_in_its_shape_and_the_font_as_chosen() {
        let block = lines(&read("cursor_color = \"#ABCDEF\"\n"));
        assert!(block.contains("background=\"#ABCDEF\""), "{block}");
        let bar = lines(&read("cursor = \"bar\"\nfont_size = 16\n"));
        assert!(bar.contains('▏') && !bar.contains("background="), "{bar}");
        assert!(bar.contains("font=\"Geist Mono 16px\""), "{bar}");
    }
}
