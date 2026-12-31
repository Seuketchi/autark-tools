//! The drawing kit the apps share: the picture a page opens on (the wallpaper under a veil), what lies on it and how it
//! moves; signs and tiles, drawn from SVG path data with cairo (no SVG loader on Autark); people's round faces; the
//! question asked over a window; and how full a disk is.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use gtk::cairo::Context;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::theme::{self, Palette};
use crate::{app, motion, wallpaper};

/// How high a page's picture is: a line of things, or a scene.
pub const LINE: i32 = 184;
pub const SCENE: i32 = 220;

/// The frame of a page's picture, `height` high: the desktop's wallpaper under the veil, following a change of it.
/// What the page draws goes on top, with `add_overlay`. Its two rules are in the app sheets, so an app loads its own
/// sheet with `app::install`.
pub fn picture(height: i32) -> gtk::Overlay {
    let frame = gtk::Overlay::new();
    frame.add_css_class("picture");
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.set_size_request(-1, height);
    // As autark-wallpaper chooses: a picture of the person's own, else the scene the theme names.
    let scene = gtk::DrawingArea::new();
    scene.add_css_class("wall");
    scene.set_draw_func(|_, cr, width, height| {
        let look = theme::look();
        let scene =
            wallpaper::scene_for(&look.theme.wallpaper, look.dark).unwrap_or(&wallpaper::SCENES[0]);
        wallpaper::draw(cr, scene, width.into(), height.into());
    });
    let own = gtk::Picture::new();
    own.add_css_class("wall");
    own.set_content_fit(gtk::ContentFit::Cover);
    own.set_can_shrink(true);
    let veil = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    veil.add_css_class("picture-veil");
    frame.set_child(Some(&scene));
    frame.add_overlay(&own);
    frame.add_overlay(&veil);
    // Called on every frame of a fade: the file is read only when the choice changes.
    let shown = RefCell::new(String::new());
    let show = move || {
        let chosen = theme::look().theme.wallpaper.clone();
        if *shown.borrow() != chosen {
            let file = wallpaper::is_picture(&chosen).then(|| wallpaper::picture_path(&chosen));
            own.set_visible(file.is_some());
            own.set_filename(file);
            shown.replace(chosen);
        }
        scene.queue_draw();
    };
    show();
    theme::on_fade(&frame, show);
    frame
}

/// Sets `colour`, a palette token's value (`#RRGGBB` or `rgba(...)`), for cairo to paint with.
pub fn source(cr: &gtk::cairo::Context, colour: &str) {
    let rgba = gtk::gdk::RGBA::parse(theme::now(colour)).unwrap_or(gtk::gdk::RGBA::TRANSPARENT);
    cr.set_source_rgba(
        rgba.red().into(),
        rgba.green().into(),
        rgba.blue().into(),
        rgba.alpha().into(),
    );
}

/// A filled disc of a palette token's colour.
pub fn disc(cr: &gtk::cairo::Context, x: f64, y: f64, radius: f64, colour: &str) {
    cr.new_path();
    cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
    source(cr, colour);
    let _ = cr.fill();
}

/// A disc lying on the picture, with its hairline; the sign on it is the caller's, in `text`.
pub fn bubble(cr: &gtk::cairo::Context, x: f64, y: f64, radius: f64) {
    let look = theme::look();
    disc(cr, x, y, radius, &look.palette.bubble);
    cr.arc(x, y, radius - 0.5, 0.0, std::f64::consts::TAU);
    source(cr, &look.palette.bubble_line);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

/// Calls `step` on every frame of `widget`'s with the seconds since it started, and redraws it, for as long as `step`
/// returns true. Only while the widget is mapped and motion is on: otherwise no tick callback stays on it, and the
/// picture rests as it was built. A new map starts again from nought. Turning Reduce motion off while the page is open
/// leaves its picture still until then.
pub fn animate(widget: &impl IsA<gtk::Widget>, step: impl FnMut(f64) -> bool + 'static) {
    let step = Rc::new(RefCell::new(step));
    let drive = motion::Drive::default();
    let start = {
        let drive = drive.clone();
        move |widget: &gtk::Widget| {
            if !motion::enabled() {
                return;
            }
            let (step, began) = (step.clone(), Cell::new(None));
            let weak = widget.downgrade();
            drive.start(widget, move |now| {
                if !motion::enabled() {
                    return false;
                }
                let first = began.get().unwrap_or(now);
                began.set(Some(first));
                let more = step.borrow_mut()((now - first) as f64 / 1e6);
                if let Some(widget) = weak.upgrade() {
                    widget.queue_draw();
                }
                more
            });
        }
    };
    let widget = widget.upcast_ref::<gtk::Widget>();
    if widget.is_mapped() {
        start(widget);
    }
    widget.connect_map(start);
    widget.connect_unmap(move |_| drive.stop());
}

/// A sign by itself, in one of the palette's colours. A screen reader passes it by.
pub fn sign(glyph: &'static str, size: i32, colour: fn(&Palette) -> &str) -> gtk::DrawingArea {
    sign_stroked(glyph, size, 2.0 * f64::from(size) / 24.0, colour)
}

/// [`sign`] with strokes `line` pixels wide, for a design that draws them so.
pub fn sign_stroked(
    glyph: &'static str,
    size: i32,
    line: f64,
    colour: fn(&Palette) -> &str,
) -> gtk::DrawingArea {
    let area = drawing(size);
    area.set_draw_func(move |_, cr, width, _| {
        theme::set_source(cr, colour(&theme::look().palette), 1.0);
        outline(
            cr,
            glyph,
            f64::from(width),
            line * f64::from(width) / f64::from(size),
        );
    });
    area
}

fn drawing(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        // Never stretched by what holds it: a sign is drawn as wide as it is given.
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    area
}

/// The rounded square a pane or an app stands in, 32 px in a row or 20 in a small one: `colour` (one of the `sys_*`)
/// with a white sign, a path on 24 units.
pub fn tile(size: i32, colour: fn(&Palette) -> &str, glyph: &'static str) -> gtk::DrawingArea {
    let area = drawing(size);
    area.set_draw_func(move |_, cr, width, _| {
        let size = f64::from(width);
        let radius = size / 4.0;
        let quarter = std::f64::consts::FRAC_PI_2;
        cr.new_path();
        cr.arc(size - radius, radius, radius, -quarter, 0.0);
        cr.arc(size - radius, size - radius, radius, 0.0, quarter);
        cr.arc(radius, size - radius, radius, quarter, 2.0 * quarter);
        cr.arc(radius, radius, radius, 2.0 * quarter, 3.0 * quarter);
        cr.close_path();
        let look = theme::look();
        theme::set_source(cr, colour(&look.palette), 1.0);
        let _ = cr.fill();
        let inner = (size * 0.625).round();
        cr.translate((size - inner) / 2.0, (size - inner) / 2.0);
        theme::set_source(cr, &look.palette.knob, 1.0);
        stroke(cr, glyph, inner);
    });
    area
}

/// Strokes `path` scaled from 24 units to `size` pixels.
pub fn stroke(cr: &Context, path: &str, size: f64) {
    outline(cr, path, size, 2.0 * size / 24.0);
}

/// [`stroke`] with a line of this width.
fn outline(cr: &Context, path: &str, size: f64, line: f64) {
    cr.save().ok();
    cr.scale(size / 24.0, size / 24.0);
    trace(cr, path);
    cr.restore().ok();
    cr.set_line_width(line);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.stroke().ok();
}

fn numbers(text: &str) -> Vec<f64> {
    // "0 0 1 20 0", "-1.8-4.7" and ".01" all come apart here.
    let mut values = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, values: &mut Vec<f64>| {
        if let Ok(value) = current.parse() {
            values.push(value);
        }
        current.clear();
    };
    for c in text.chars() {
        match c {
            '-' if !current.is_empty() && !current.ends_with('e') => {
                flush(&mut current, &mut values);
                current.push(c);
            }
            '.' if current.contains('.') => {
                flush(&mut current, &mut values);
                current.push(c);
            }
            '0'..='9' | '.' | '-' | 'e' => current.push(c),
            _ => flush(&mut current, &mut values),
        }
    }
    flush(&mut current, &mut values);
    values
}

fn trace(cr: &Context, path: &str) {
    let mut commands = Vec::new();
    let mut start = 0;
    for (index, c) in path.char_indices() {
        if c.is_ascii_alphabetic() && c != 'e' {
            if index > 0 {
                commands.push(&path[start..index]);
            }
            start = index;
        }
    }
    commands.push(&path[start..]);

    let (mut x, mut y) = (0.0, 0.0);
    let (mut first_x, mut first_y) = (0.0, 0.0);
    for command in commands {
        let Some(letter) = command.chars().next() else {
            continue;
        };
        let values = numbers(&command[1..]);
        let relative = letter.is_ascii_lowercase();
        let (base_x, base_y) = if relative { (x, y) } else { (0.0, 0.0) };
        match letter.to_ascii_uppercase() {
            'M' | 'L' => {
                for (index, pair) in values.as_chunks::<2>().0.iter().enumerate() {
                    let (px, py) = if relative {
                        (x + pair[0], y + pair[1])
                    } else {
                        (pair[0], pair[1])
                    };
                    if letter.eq_ignore_ascii_case(&'M') && index == 0 {
                        cr.move_to(px, py);
                        (first_x, first_y) = (px, py);
                    } else {
                        cr.line_to(px, py);
                    }
                    (x, y) = (px, py);
                }
            }
            'H' => {
                for value in values {
                    x = base_x + value;
                    cr.line_to(x, y);
                }
            }
            'V' => {
                for value in values {
                    y = base_y + value;
                    cr.line_to(x, y);
                }
            }
            'C' => {
                for curve in values.as_chunks::<6>().0 {
                    let point = |index: usize| {
                        if relative {
                            (x + curve[index], y + curve[index + 1])
                        } else {
                            (curve[index], curve[index + 1])
                        }
                    };
                    let ((x1, y1), (x2, y2), (ex, ey)) = (point(0), point(2), point(4));
                    cr.curve_to(x1, y1, x2, y2, ex, ey);
                    (x, y) = (ex, ey);
                }
            }
            'A' => {
                for arc in values.as_chunks::<7>().0 {
                    let (ex, ey) = if relative {
                        (x + arc[5], y + arc[6])
                    } else {
                        (arc[5], arc[6])
                    };
                    arc_to(
                        cr,
                        (x, y),
                        arc[0],
                        arc[1],
                        arc[3] != 0.0,
                        arc[4] != 0.0,
                        (ex, ey),
                    );
                    (x, y) = (ex, ey);
                }
            }
            'Z' => {
                cr.close_path();
                (x, y) = (first_x, first_y);
            }
            _ => {}
        }
    }
}

/// An SVG elliptical arc (no rotation, which the glyphs don't use) as cairo arcs.
fn arc_to(
    cr: &Context,
    from: (f64, f64),
    rx: f64,
    ry: f64,
    large: bool,
    sweep: bool,
    to: (f64, f64),
) {
    let (mut rx, ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 {
        cr.line_to(to.0, to.1);
        return;
    }
    // Work on a circle, then stretch back to the ellipse.
    let ratio = ry / rx;
    let (x1, y1) = (from.0, from.1 / ratio);
    let (x2, y2) = (to.0, to.1 / ratio);
    let (dx, dy) = ((x2 - x1) / 2.0, (y2 - y1) / 2.0);
    let half = (dx * dx + dy * dy).sqrt();
    if half == 0.0 {
        return;
    }
    rx = rx.max(half);
    let offset = (rx * rx - half * half).max(0.0).sqrt() * if large == sweep { -1.0 } else { 1.0 };
    let (mx, my) = ((x1 + x2) / 2.0, (y1 + y2) / 2.0);
    let (cx, cy) = (mx - offset * dy / half, my + offset * dx / half);
    let a1 = (y1 - cy).atan2(x1 - cx);
    let a2 = (y2 - cy).atan2(x2 - cx);
    cr.save().ok();
    cr.scale(1.0, ratio);
    if sweep {
        cr.arc(cx, cy, rx, a1, a2);
    } else {
        cr.arc_negative(cx, cy, rx, a1, a2);
    }
    cr.restore().ok();
}

/// The initials on someone's face: the first letter of the first word of `name` and of its last, or one for a
/// single word. Words with no letter or digit ("&") don't count, and a name with none is "?".
pub fn initials(name: &str) -> String {
    let mut firsts = name
        .split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_alphanumeric()));
    let first = firsts.next();
    let letters = first.into_iter().chain(firsts.next_back());
    let initials: String = letters.flat_map(char::to_uppercase).collect();
    if initials.is_empty() {
        "?".to_owned()
    } else {
        initials
    }
}

/// Which colour of `theme::FACES` someone's face has, out of `palette` (`theme::MAIL_FACES` or
/// `theme::CONTACT_FACES`): the same for the same `seed` (an address, a name) in every run, whatever its case.
pub fn face_colour(seed: &str, palette: Range<usize>) -> usize {
    // FNV-1a: the standard hasher may change between releases, and a face must not.
    let hash = seed
        .trim()
        .to_lowercase()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    palette.start + (hash % palette.len().max(1) as u64) as usize
}

/// A round face `size` px across: `initials` in white on colour `colour_index` of `theme::FACES`. It has the class
/// `face`, for a sheet to ring it. A screen reader passes it by: the name it stands for is beside it.
pub fn face(initials: &str, colour_index: usize, size: i32) -> gtk::Overlay {
    let colour = theme::FACES[colour_index % theme::FACES.len()];
    let disc = drawing(size);
    disc.set_draw_func(move |_, cr, width, height| {
        let (width, height) = (f64::from(width), f64::from(height));
        // Not `source`: a face keeps its colour while the look fades.
        if let Ok(rgba) = gdk::RGBA::parse(colour) {
            cr.set_source_color(&rgba);
        }
        cr.arc(
            width / 2.0,
            height / 2.0,
            width.min(height) / 2.0,
            0.0,
            std::f64::consts::TAU,
        );
        let _ = cr.fill();
    });
    let letters = gtk::Label::builder()
        .label(initials)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let text = match size {
        72.. => 26,
        56.. => 20,
        44.. => 15,
        32.. => 12,
        _ => 11,
    };
    let look = pango::AttrList::new();
    look.insert(pango::AttrColor::new_foreground(
        u16::MAX,
        u16::MAX,
        u16::MAX,
    ));
    look.insert(pango::AttrInt::new_weight(pango::Weight::Semibold));
    look.insert(pango::AttrSize::new_size_absolute(text * pango::SCALE));
    letters.set_attributes(Some(&look));
    let face = gtk::Overlay::new();
    face.add_css_class("face");
    face.set_halign(gtk::Align::Center);
    face.set_valign(gtk::Align::Center);
    face.set_child(Some(&disc));
    face.add_overlay(&letters);
    face
}

/// How wide a question is, its padding included, unless it says otherwise.
const QUESTION_WIDTH: i32 = 400;
const QUESTION_PADDING: i32 = 24;

/// A question being put together, and then on screen: the words, what else it needs, and its buttons. Its rules are
/// in the app sheets.
pub struct Question {
    pub window: gtk::Window,
    content: gtk::Box,
    words: gtk::Box,
    buttons: gtk::Box,
    /// The first button, and what Enter and Escape answer until a caller says otherwise.
    pub cancel: gtk::Button,
}

/// A question over `over` headed `title`, with only Cancel on it: add to it, then `show` it. The window behind is
/// dimmed while it is up.
pub fn question(over: &impl IsA<gtk::Window>, title: &str) -> Question {
    let over = over.as_ref();
    let window = gtk::Window::builder()
        .title(title)
        .transient_for(over)
        .modal(true)
        .destroy_with_parent(true)
        .resizable(false)
        .accessible_role(gtk::AccessibleRole::Dialog)
        .build();
    window.set_application(over.application().as_ref());
    app::adopt(&window);
    window.add_css_class("question");
    window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
    content.set_margin_top(QUESTION_PADDING);
    content.set_margin_bottom(QUESTION_PADDING);
    content.set_margin_start(QUESTION_PADDING);
    content.set_margin_end(QUESTION_PADDING);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 6);
    words.append(&question_line(title, "ask-title"));
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    buttons.append(&cancel);
    content.append(&words);
    content.append(&buttons);
    window.set_child(Some(&content));
    window.set_default_widget(Some(&cancel));

    let closing = window.downgrade();
    cancel.connect_clicked(move |_| close(&closing));
    let escape = gtk::EventControllerKey::new();
    let closing = window.downgrade();
    escape.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            close(&closing);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(escape);
    dim_while_up(over, &window);

    let question = Question {
        window,
        content,
        words,
        buttons,
        cancel,
    };
    question.width(QUESTION_WIDTH);
    question
}

impl Question {
    /// How wide the whole question is: its words wrap to it.
    pub fn width(&self, width: i32) {
        self.content
            .set_size_request(width - 2 * QUESTION_PADDING, -1);
    }

    /// A picture above the title.
    pub fn art(&self, picture: &impl IsA<gtk::Widget>) {
        self.content.prepend(picture);
    }

    /// A paragraph under the title, which a screen reader says with the question.
    pub fn text(&self, text: &str) {
        self.words.append(&question_line(text, "ask-detail"));
        self.window
            .update_property(&[gtk::accessible::Property::Description(text)]);
    }

    /// What else the question needs, between the words and the buttons, in the order added.
    pub fn add(&self, widget: &impl IsA<gtk::Widget>) {
        self.content
            .insert_child_after(widget, self.buttons.prev_sibling().as_ref());
    }

    /// Another button, after Cancel.
    pub fn button(&self, label: &str) -> gtk::Button {
        let button = gtk::Button::with_label(label);
        self.buttons.append(&button);
        button
    }

    /// Puts it on screen with the keyboard on `widget`.
    pub fn show(&self, widget: &impl IsA<gtk::Widget>) {
        self.window.present();
        widget.grab_focus();
    }
}

/// Asks before `then` runs, which only a press of `verb` does: Cancel has the keyboard and is what Enter and Escape
/// answer. `verb` is red when what it does can't be taken back. The question is on screen; more can still be added.
pub fn confirm(
    over: &impl IsA<gtk::Window>,
    title: &str,
    detail: &str,
    verb: &str,
    destructive: bool,
    then: impl FnOnce() + 'static,
) -> Question {
    let question = question(over, title);
    question.text(detail);
    let go = question.button(verb);
    go.add_css_class(if destructive {
        "destructive-action"
    } else {
        "primary"
    });
    let then = Cell::new(Some(then));
    let closing = question.window.downgrade();
    go.connect_clicked(move |_| {
        if let Some(then) = then.take() {
            close(&closing);
            then();
        }
    });
    question.show(&question.cancel);
    question
}

fn close(window: &glib::WeakRef<gtk::Window>) {
    if let Some(window) = window.upgrade() {
        window.close();
    }
}

/// A line of a question's words, wrapped to its width however long a word in it is.
fn question_line(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(1)
        .build();
    label.add_css_class(class);
    label
}

/// Marks `over` with `asking` while any question over it is on screen, for the sheet to dim it.
fn dim_while_up(over: &gtk::Window, question: &gtk::Window) {
    let weak = over.downgrade();
    question.connect_map(move |_| {
        if let Some(over) = weak.upgrade() {
            over.add_css_class("asking");
        }
    });
    let weak = over.downgrade();
    question.connect_unmap(move |gone| {
        let Some(over) = weak.upgrade() else {
            return;
        };
        let another = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .any(|top| {
                top != *gone
                    && top.is_mapped()
                    && top.has_css_class("question")
                    && top.transient_for().as_ref() == Some(&over)
            });
        if !another {
            over.remove_css_class("asking");
        }
    });
}

/// The disk holding `path`, as (free, total) bytes. Free is what `df` calls available: some blocks are kept back for
/// root. `None` if the disk cannot be asked. It is one `statvfs`, which can wait on a slow or dead mount.
pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    rustix::fs::statvfs(path).ok().map(|stat| space_of(&stat))
}

fn space_of(stat: &rustix::fs::StatVfs) -> (u64, u64) {
    let bytes = |blocks: u64| blocks.saturating_mul(stat.f_frsize.max(1));
    (bytes(stat.f_bavail), bytes(stat.f_blocks))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixel at `x`, `y` as (red, green, blue, alpha), premultiplied, as cairo keeps it.
    fn pixel(surface: &mut gtk::cairo::ImageSurface, x: usize, y: usize) -> [u8; 4] {
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().expect("the pixels");
        let at = y * stride + x * 4;
        let argb = u32::from_ne_bytes(data[at..at + 4].try_into().unwrap());
        let [a, r, g, b] = argb.to_be_bytes();
        [r, g, b, a]
    }

    #[test]
    fn a_disc_takes_a_token_with_or_without_alpha() {
        for (colour, centre) in [
            ("#FF0000", [255, 0, 0, 255]),
            ("rgba(255, 0, 0, 0.50)", [128, 0, 0, 128]),
        ] {
            let mut surface =
                gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 20, 20).unwrap();
            {
                let cr = gtk::cairo::Context::new(&surface).unwrap();
                disc(&cr, 10.0, 10.0, 8.0, colour);
            }
            assert_eq!(pixel(&mut surface, 10, 10), centre, "{colour}");
            assert_eq!(pixel(&mut surface, 1, 1), [0, 0, 0, 0], "round: {colour}");
        }
    }

    #[test]
    fn initials_are_the_first_and_last_words_letters() {
        for (name, expected) in [
            ("Luca Bianchi", "LB"),
            ("Moreau & Daughters", "MD"),
            ("june", "J"),
            ("  Dara   de la Nakamura ", "DN"),
            ("\"Ada\" <ada@example.com>", "AA"),
            ("émile zola", "ÉZ"),
            ("", "?"),
            ("—", "?"),
        ] {
            assert_eq!(initials(name), expected, "{name:?}");
        }
    }

    #[test]
    fn someones_face_keeps_one_colour_of_the_palette_asked_for() {
        for palette in [theme::MAIL_FACES, theme::CONTACT_FACES] {
            let mut seen = std::collections::BTreeSet::new();
            for n in 0..100 {
                let seed = format!("person{n}@example.com");
                let colour = face_colour(&seed, palette.clone());
                assert!(palette.contains(&colour), "{seed}: {colour}");
                assert_eq!(face_colour(&seed.to_uppercase(), palette.clone()), colour);
                seen.insert(colour);
            }
            // People are told apart: every colour is somebody's.
            assert_eq!(seen.len(), palette.len());
        }
        // The same in every run, so these are written out.
        assert_eq!(face_colour("a", 0..7), face_colour(" A ", 0..7));
        assert_eq!(
            face_colour("a", 0..1000),
            0xaf63_dc4c_8601_ec8c_u64 as usize % 1000
        );
    }

    fn spin() {
        let context = gtk::glib::MainContext::default();
        let end = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < end {
            context.iteration(false);
        }
    }

    fn escape(window: &gtk::Window) {
        use gtk::glib::translate::IntoGlib;
        let controllers = window.observe_controllers();
        for n in 0..controllers.n_items() {
            if let Some(keys) = controllers
                .item(n)
                .and_downcast::<gtk::EventControllerKey>()
            {
                keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[
                        &gdk::Key::Escape.into_glib(),
                        &0u32,
                        &gdk::ModifierType::empty(),
                    ],
                );
            }
        }
    }

    #[test]
    #[ignore = "needs a private display"]
    fn enter_and_escape_on_a_destructive_question_cancel_it() {
        gtk::init().expect("a display");
        let over = gtk::Window::new();
        over.present();
        let went = Rc::new(Cell::new(0));
        let ask = || {
            let went = went.clone();
            let question = confirm(
                &over,
                "Delete Ada?",
                "It can't be undone.",
                "Delete",
                true,
                move || went.set(went.get() + 1),
            );
            spin();
            assert!(question.window.is_mapped() && over.has_css_class("asking"));
            question
        };
        let gone = |question: Question| {
            spin();
            assert!(!question.window.is_mapped() && !over.has_css_class("asking"));
        };

        let question = ask();
        // What Enter does: the window activates its default.
        question.window.emit_by_name::<()>("activate-default", &[]);
        gone(question);
        let question = ask();
        escape(&question.window);
        gone(question);
        assert_eq!(went.get(), 0);

        let question = ask();
        let verb = question.cancel.next_sibling().and_downcast::<gtk::Button>();
        let verb = verb.expect("the verb");
        assert!(verb.has_css_class("destructive-action"));
        verb.emit_clicked();
        verb.emit_clicked();
        gone(question);
        assert_eq!(went.get(), 1);
    }

    #[test]
    #[ignore = "needs a private display"]
    fn a_face_is_as_wide_as_asked_and_not_read_out() {
        gtk::init().expect("a display");
        let face = face("LB", 3, 44);
        let (width, ..) = face.measure(gtk::Orientation::Horizontal, -1);
        let (height, ..) = face.measure(gtk::Orientation::Vertical, -1);
        assert_eq!((width, height), (44, 44));
        let disc = face.child().expect("the disc");
        assert_eq!(disc.accessible_role(), gtk::AccessibleRole::Presentation);
    }

    #[test]
    fn numbers_split_like_svg() {
        assert_eq!(numbers("-1.8-4.7"), vec![-1.8, -4.7]);
        assert_eq!(
            numbers(" 15 15 0 0 1 20 0"),
            vec![15.0, 15.0, 0.0, 0.0, 1.0, 20.0, 0.0]
        );
        assert_eq!(numbers(".01"), vec![0.01]);
        assert_eq!(numbers("3.5.5"), vec![3.5, 0.5]);
    }

    #[test]
    fn disk_space_is_what_the_disk_says() {
        let (free, total) = disk_space(Path::new("/")).expect("the root disk");
        let stat = rustix::fs::statvfs("/").unwrap();
        assert_eq!(total, stat.f_blocks * stat.f_frsize);
        assert!(free <= total, "{free} of {total}");
        assert_eq!(disk_space(Path::new("/no/such/place")), None);
    }

    #[test]
    fn blocks_kept_back_for_root_are_not_free() {
        let mut stat = rustix::fs::statvfs("/").unwrap();
        (stat.f_frsize, stat.f_blocks, stat.f_bfree, stat.f_bavail) = (4096, 100, 30, 25);
        assert_eq!(space_of(&stat), (25 * 4096, 100 * 4096));
    }
}
