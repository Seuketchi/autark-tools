//! A message's attachments: a card for each, or large pictures when they are all photographs; each saved to
//! Downloads on a press, and shown in Files on request. Only PNG and JPEG are decoded, away from the main thread and
//! within limits; anything else is a drawn page. Nothing attached is ever opened or run.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use autark_common::kit;
use autark_common::theme::{self, Palette};
use autark_pim::mime::{Attachment, Message};
use gtk::gdk_pixbuf::{Colorspace, Pixbuf, PixbufLoader};
use gtk::prelude::*;
use gtk::{cairo, gio, glib, pango};

use super::{Mail, statusbar};
use crate::logic;

const SAVE: &str = "M12 4L12 15M7 10.5L12 15.5L17 10.5M5 19.5L19 19.5";
const TICK: &str = "M5 12.5L10 17.5L19 7";

/// The most of a picture that is decoded, and the most pixels its header may claim.
const MAX_BYTES: usize = 32 << 20;
const MAX_PIXELS: i64 = 50_000_000;
/// The long side a picture is decoded to, for a card and for a large one: twice the size it is drawn.
const SMALL: i32 = 96;
const LARGE: i32 = 640;

#[derive(Default)]
pub(super) struct State {}

/// Whether the files of `message` are all photographs, which are shown large, under its text.
pub(super) fn after_text(message: &Message) -> bool {
    !message.attachments.is_empty()
        && (message.attachments.iter()).all(|file| picture_kind(&file.data).is_some())
}

/// The files of `message`, each saved on a press. They scroll when the window is too short for them.
pub(super) fn widget(me: &Rc<Mail>, message: &Message) -> gtk::Widget {
    let large = after_text(message);
    let files: Vec<Arc<Attachment>> = (message.attachments.iter().cloned())
        .map(Arc::new)
        .collect();
    let flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(16)
        .row_spacing(16)
        .homogeneous(true)
        .build();
    let mut cards = Vec::with_capacity(files.len());
    let mut looks = Vec::new();
    for file in &files {
        let card = Card::new(file, large);
        if picture_kind(&file.data).is_some() {
            looks.push((card.look.downgrade(), file.clone()));
        }
        let (weak, file) = (Rc::downgrade(me), file.clone());
        let (second, sign) = (card.second.clone(), card.sign.clone());
        card.button.connect_clicked(move |button| {
            let Some(me) = weak.upgrade() else { return };
            match save(&downloads(), &file.name, &file.data) {
                Ok(path) => {
                    mark_saved(button, &file.name, &second, &sign);
                    say_saved(&me, &format!("Saved {}", path.display()), vec![path]);
                }
                Err(why) => me.say(&why, true),
            }
        });
        let place = gtk::FlowBoxChild::builder()
            .child(&card.button)
            .focusable(false)
            .build();
        flow.append(&place);
        cards.push(card);
    }
    fill(looks, large);

    let column = gtk::Box::new(gtk::Orientation::Vertical, 16);
    column.add_css_class("files");
    column.append(&flow);
    if large && files.len() > 1 {
        column.append(&save_all(me, files, cards));
    }
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .min_content_height(if large { 120 } else { 60 })
        .child(&column)
        .build()
        .upcast()
}

/// The small drawing of a file on a card: a drawn page, and over it the picture itself once `file` is decoded, if it
/// is one that is.
pub(crate) fn look(name: &str, file: Option<Arc<Attachment>>) -> gtk::DrawingArea {
    let look = drawn_page(name, false);
    if let Some(file) = file.filter(|file| picture_kind(&file.data).is_some()) {
        fill(vec![(look.downgrade(), file)], false);
    }
    look
}

/// One file as it is shown, and the parts of it that change once it is saved.
struct Card {
    button: gtk::Button,
    look: gtk::DrawingArea,
    second: gtk::Label,
    sign: gtk::Box,
    name: String,
}

impl Card {
    fn new(file: &Attachment, large: bool) -> Self {
        let line = |text: &str, class: &str| {
            let label = gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::Middle)
                .width_chars(1)
                .max_width_chars(24)
                .hexpand(true)
                .build();
            label.add_css_class(class);
            label
        };
        let size = logic::size_text(file.data.len());
        let second = line(&size, "size");
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_valign(gtk::Align::Center);
        words.set_hexpand(true);
        words.append(&line(&file.name, "name"));
        words.append(&second);
        let sign = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sign.set_valign(gtk::Align::Center);
        sign.append(&kit::sign(SAVE, 16, quiet));
        let look = drawn_page(&file.name, large);
        let about = gtk::Box::new(gtk::Orientation::Horizontal, if large { 8 } else { 10 });
        let button = gtk::Button::new();
        if large {
            about.append(&words);
            about.append(&sign);
            let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
            column.append(&look);
            column.append(&about);
            button.set_child(Some(&column));
            button.add_css_class("photo");
        } else {
            about.append(&look);
            about.append(&words);
            about.append(&sign);
            button.set_child(Some(&about));
            button.add_css_class("file");
        }
        button.set_tooltip_text(Some(&file.name));
        button.update_property(&[gtk::accessible::Property::Label(&format!(
            "Save {}, {size}",
            file.name
        ))]);
        Self {
            button,
            look,
            second,
            sign,
            name: file.name.clone(),
        }
    }
}

fn mark_saved(button: &gtk::Button, name: &str, second: &gtk::Label, sign: &gtk::Box) {
    second.set_text("Saved");
    if let Some(old) = sign.first_child() {
        sign.remove(&old);
    }
    sign.append(&kit::sign(TICK, 16, saved));
    button.update_property(&[gtk::accessible::Property::Label(&format!("Saved {name}"))]);
}

fn save_all(me: &Rc<Mail>, files: Vec<Arc<Attachment>>, cards: Vec<Card>) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&kit::sign(SAVE, 16, ink));
    content.append(&gtk::Label::new(Some("Save all")));
    let button = gtk::Button::builder()
        .child(&content)
        .halign(gtk::Align::Start)
        .build();
    button.add_css_class("save-all");
    button.update_property(&[gtk::accessible::Property::Label("Save all")]);
    let weak = Rc::downgrade(me);
    button.connect_clicked(move |_| {
        let Some(me) = weak.upgrade() else { return };
        let dir = downloads();
        let (mut paths, mut failed) = (Vec::new(), Vec::new());
        for (file, card) in files.iter().zip(&cards) {
            match save(&dir, &file.name, &file.data) {
                Ok(path) => {
                    mark_saved(&card.button, &card.name, &card.second, &card.sign);
                    paths.push(path);
                }
                Err(why) => failed.push(why),
            }
        }
        if failed.is_empty() {
            let text = format!("Saved {} files to {}", paths.len(), dir.display());
            say_saved(&me, &text, paths);
        } else {
            me.say(&failed.join("  ·  "), true);
        }
    });
    button
}

fn say_saved(me: &Rc<Mail>, text: &str, paths: Vec<PathBuf>) {
    let weak = Rc::downgrade(me);
    statusbar::say_with_action(me, TICK, text, "Show in Files", move || {
        if let Some(me) = weak.upgrade() {
            show_in_files(&me, &paths);
        }
    });
}

/// Asks whatever serves `org.freedesktop.FileManager1` (Files does) to show the saved files.
fn show_in_files(me: &Rc<Mail>, paths: &[PathBuf]) {
    let uris: Vec<String> = (paths.iter())
        .map(|path| gio::File::for_path(path).uri().into())
        .collect();
    let weak = Rc::downgrade(me);
    glib::spawn_future_local(async move {
        let asked = blocking::unblock(move || ask_to_show(&uris)).await;
        if let (Err(why), Some(me)) = (asked, weak.upgrade()) {
            me.say(&format!("Files didn't answer: {why}"), true);
        }
    });
}

fn ask_to_show(uris: &[String]) -> zbus::Result<()> {
    async_io::block_on(async {
        let bus = zbus::Connection::session().await?;
        bus.call_method(
            Some("org.freedesktop.FileManager1"),
            "/org/freedesktop/FileManager1",
            Some("org.freedesktop.FileManager1"),
            "ShowItems",
            &(uris, ""),
        )
        .await
        .map(drop)
    })
}

fn downloads() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Downloads")
}

/// Saves an attachment in `dir` under its own name (only the file name part, never a dot file), never over another
/// file.
fn save(dir: &Path, name: &str, data: &[u8]) -> Result<PathBuf, String> {
    let base = Path::new(name)
        .file_name()
        .map(|name| autark_pim::mime::file_name(&name.to_string_lossy()))
        .filter(|name| !name.is_empty() && !name.starts_with('.'))
        .unwrap_or_else(|| "attachment".to_owned());
    std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let (stem, extension) = match base.rsplit_once('.') {
        Some((stem, extension)) => (stem.to_owned(), format!(".{extension}")),
        None => (base.clone(), String::new()),
    };
    for n in 0..1000 {
        let file = if n == 0 {
            base.clone()
        } else {
            format!("{stem} ({n}){extension}")
        };
        let path = dir.join(file);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut out) => {
                std::io::Write::write_all(&mut out, data)
                    .map_err(|err| format!("{}: {err}", path.display()))?;
                return Ok(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("{}: {err}", path.display())),
        }
    }
    Err("too many files with that name".to_owned())
}

/// The kind of picture `data` starts as, if it is one of the two that are decoded.
fn picture_kind(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpeg")
    } else {
        None
    }
}

/// A decoded picture's pixels, which can leave the thread that made them.
struct Pixels {
    bytes: glib::Bytes,
    alpha: bool,
    width: i32,
    height: i32,
    stride: i32,
}

impl Pixels {
    fn pixbuf(&self) -> Pixbuf {
        Pixbuf::from_bytes(
            &self.bytes,
            Colorspace::Rgb,
            self.alpha,
            8,
            self.width,
            self.height,
            self.stride,
        )
    }
}

/// Whether `data` holds the mark its picture ends with: a loader can hand out what there is of a cut-short one as if it
/// were all of it.
fn reaches_its_end(kind: &str, data: &[u8]) -> bool {
    let (from, end): (usize, &[u8]) = if kind == "png" {
        (0, b"\0\0\0\0IEND")
    } else {
        // Looked for after the last scan: an earlier end can be that of a thumbnail in the file's head.
        let scan = data.windows(2).rposition(|two| two == [0xFF, 0xDA]);
        (scan.unwrap_or(0), &[0xFF, 0xD9])
    };
    data[from..].windows(end.len()).any(|bytes| bytes == end)
}

/// `data` as an upright picture no longer than `side`; `None` if it is not a PNG or JPEG, is too big or is broken.
fn decode(data: &[u8], side: i32) -> Option<Pixels> {
    let kind = picture_kind(data).filter(|_| data.len() <= MAX_BYTES)?;
    if !reaches_its_end(kind, data) {
        return None;
    }
    let loader = PixbufLoader::with_type(kind).ok()?;
    let refused = Rc::new(Cell::new(false));
    let flag = refused.clone();
    // Told from the header, before any pixel is held: too many are refused, and the rest come out small.
    loader.connect_size_prepared(move |loader, width, height| {
        if i64::from(width) * i64::from(height) > MAX_PIXELS {
            flag.set(true);
            loader.set_size(0, 0);
            return;
        }
        let scale = f64::from(side) / f64::from(width.max(height).max(1));
        if scale < 1.0 {
            let scaled = |length: i32| (f64::from(length) * scale).round().max(1.0) as i32;
            loader.set_size(scaled(width), scaled(height));
        }
    });
    let written = loader.write(data);
    let closed = loader.close();
    if written.is_err() || closed.is_err() || refused.get() {
        return None;
    }
    let pixbuf = loader.pixbuf()?;
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    Some(Pixels {
        bytes: pixbuf.read_pixel_bytes(),
        alpha: pixbuf.has_alpha(),
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: pixbuf.rowstride(),
    })
}

/// Decodes the pictures one at a time, away from the main thread, and draws each as it comes; it stops once the page
/// they were for is gone. A picture that can't be decoded keeps its drawn page.
fn fill(looks: Vec<(glib::WeakRef<gtk::DrawingArea>, Arc<Attachment>)>, large: bool) {
    glib::spawn_future_local(async move {
        for (look, file) in looks {
            if look.upgrade().is_none() {
                break;
            }
            let side = if large { LARGE } else { SMALL };
            let Some(pixels) = blocking::unblock(move || decode(&file.data, side)).await else {
                continue;
            };
            let Some(look) = look.upgrade() else { break };
            let picture = pixels.pixbuf();
            look.add_css_class("decoded");
            look.set_draw_func(move |_, cr, width, height| {
                let (width, height) = (f64::from(width), f64::from(height));
                // A card's picture is wider than it is tall; a large one fills its place.
                let tall = if large { height } else { 32.0 };
                cr.translate(0.0, (height - tall) / 2.0);
                cover(cr, &picture, width, tall);
            });
        }
    });
}

/// `picture` filling a rounded `width` by `height`, cut at the sides that stick out.
fn cover(cr: &cairo::Context, picture: &Pixbuf, width: f64, height: f64) {
    let (across, down) = (f64::from(picture.width()), f64::from(picture.height()));
    let scale = (width / across).max(height / down);
    rounded(cr, 0.0, 0.0, width, height);
    cr.clip();
    cr.translate(
        (width - across * scale) / 2.0,
        (height - down * scale) / 2.0,
    );
    cr.scale(scale, scale);
    cr.set_source_pixbuf(picture, 0.0, 0.0);
    let _ = cr.paint();
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64) {
    let radius = 4.0_f64.min(width / 2.0).min(height / 2.0);
    let quarter = std::f64::consts::FRAC_PI_2;
    let (right, bottom) = (x + width - radius, y + height - radius);
    cr.new_path();
    cr.arc(right, y + radius, radius, -quarter, 0.0);
    cr.arc(right, bottom, radius, 0.0, quarter);
    cr.arc(x + radius, bottom, radius, quarter, 2.0 * quarter);
    cr.arc(x + radius, y + radius, radius, 2.0 * quarter, 3.0 * quarter);
    cr.close_path();
}

/// A file as a page of paper: rows and a coloured head for a table, a title and lines for anything else.
pub(super) fn drawn_page(name: &str, large: bool) -> gtk::DrawingArea {
    let table = name.rsplit_once('.').is_some_and(|(_, ending)| {
        ["csv", "tsv", "xls", "xlsx", "ods"].contains(&ending.to_ascii_lowercase().as_str())
    });
    let area = gtk::DrawingArea::builder()
        .content_width(if large { 160 } else { 44 })
        .content_height(if large { 142 } else { 44 })
        .hexpand(large)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |_, cr, width, height| {
        let look = theme::look();
        let palette = &look.palette;
        let (width, height) = (f64::from(width), f64::from(height));
        let (wide, tall) = if large { (64.0, 84.0) } else { (32.0, 42.0) };
        if large {
            theme::set_source(cr, &palette.control, 1.0);
            rounded(cr, 0.0, 0.0, width, height);
            let _ = cr.fill();
        }
        cr.translate(
            ((width - wide) / 2.0).round(),
            ((height - tall) / 2.0).round(),
        );
        page(cr, palette, table, wide, tall);
    });
    theme::redraw_on_change(&area);
    area
}

/// The page itself, its marks laid out on a sheet 88 units wide.
fn page(cr: &cairo::Context, palette: &Palette, table: bool, width: f64, height: f64) {
    let unit = width / 88.0;
    let mark = |x: f64, y: f64, wide: f64, tall: f64, colour: &str| {
        theme::set_source(cr, colour, 1.0);
        cr.rectangle(x * unit, y * unit, wide * unit, tall * unit);
        let _ = cr.fill();
    };
    rounded(cr, 0.0, 0.0, width, height);
    theme::set_source(cr, &palette.paper, 1.0);
    let _ = cr.fill();
    if table {
        mark(0.0, 0.0, 88.0, 16.0, &palette.paper_green);
        let rows = [(30.0, 12.0, 22.0), (44.0, 16.0, 12.0), (58.0, 10.0, 26.0)];
        let more = [(72.0, 14.0, 18.0), (86.0, 16.0, 8.0), (100.0, 12.0, 20.0)];
        for (y, second, third) in rows.into_iter().chain(more) {
            mark(8.0, y - 6.0, 16.0, 4.0, &palette.paper_line);
            mark(32.0, y - 6.0, second, 4.0, &palette.paper_line);
            mark(56.0, y - 6.0, third, 4.0, &palette.paper_leaf);
        }
    } else {
        mark(10.0, 12.0, 40.0, 6.0, &palette.paper_ink);
        let lines = [68.0, 62.0, 68.0, 40.0, 66.0, 68.0, 30.0];
        for (y, wide) in [28.0, 36.0, 44.0, 52.0, 66.0, 74.0, 82.0]
            .into_iter()
            .zip(lines)
        {
            mark(10.0, y, wide, 3.0, &palette.paper_line);
        }
    }
    rounded(cr, 0.5, 0.5, width - 1.0, height - 1.0);
    theme::set_source(cr, &palette.paper_rule, 1.0);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

fn quiet(palette: &Palette) -> &str {
    &palette.text2
}

fn saved(palette: &Palette) -> &str {
    &palette.accent_text
}

fn ink(palette: &Palette) -> &str {
    &palette.text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty folder of this test's own.
    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-mail-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn file(name: &str, data: Vec<u8>) -> Attachment {
        Attachment {
            name: name.to_owned(),
            content_type: "application/octet-stream".to_owned(),
            data,
        }
    }

    fn png(width: i32, height: i32) -> Vec<u8> {
        let pixels = vec![128; (width * height * 3) as usize];
        Pixbuf::from_mut_slice(pixels, Colorspace::Rgb, false, 8, width, height, width * 3)
            .save_to_bufferv("png", &[])
            .unwrap()
    }

    fn crc(data: &[u8]) -> u32 {
        !data.iter().fold(!0, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
            })
        })
    }

    /// A small PNG whose header says it is `side` pixels each way.
    fn claiming(side: u32) -> Vec<u8> {
        let mut data = png(4, 4);
        data[16..20].copy_from_slice(&side.to_be_bytes());
        data[20..24].copy_from_slice(&side.to_be_bytes());
        let check = crc(&data[12..29]);
        data[29..33].copy_from_slice(&check.to_be_bytes());
        data
    }

    #[test]
    fn a_name_with_a_path_keeps_only_its_last_part() {
        let dir = folder("path").join("Downloads");
        assert_eq!(save(&dir, "../x", b"1").unwrap(), dir.join("x"));
        assert!(!dir.parent().unwrap().join("x").exists());
        assert_eq!(save(&dir, "/etc/passwd", b"1").unwrap(), dir.join("passwd"));
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_dot_file_or_no_name_is_called_attachment() {
        let dir = folder("dot");
        for (name, saved) in [
            (".bashrc", "attachment"),
            ("..", "attachment (1)"),
            ("", "attachment (2)"),
        ] {
            assert_eq!(save(&dir, name, b"1").unwrap(), dir.join(saved), "{name}");
        }
        assert!(!dir.join(".bashrc").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_saved_name_holds_nothing_that_hides_its_ending() {
        let dir = folder("marks");
        assert_eq!(
            save(&dir, "a\u{202e}fdp.exe\n", b"1").unwrap(),
            dir.join("a_fdp.exe_")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_name_already_there_is_never_written_over() {
        let dir = folder("same");
        assert_eq!(save(&dir, "a.txt", b"one").unwrap(), dir.join("a.txt"));
        assert_eq!(save(&dir, "a.txt", b"two").unwrap(), dir.join("a (1).txt"));
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"one");
        assert_eq!(std::fs::read(dir.join("a (1).txt")).unwrap(), b"two");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_png_or_jpeg_comes_out_small() {
        let pixels = decode(&png(400, 200), 100).unwrap();
        assert_eq!((pixels.width, pixels.height), (100, 50));
        let pixbuf =
            Pixbuf::from_mut_slice(vec![128; 8 * 8 * 3], Colorspace::Rgb, false, 8, 8, 8, 8 * 3);
        let jpeg = pixbuf.save_to_bufferv("jpeg", &[]).unwrap();
        assert_eq!(decode(&jpeg, 100).map(|pixels| pixels.width), Some(8));
    }

    #[test]
    fn a_huge_broken_or_other_picture_is_not_decoded() {
        assert!(
            decode(&claiming(20_000), LARGE).is_none(),
            "too many pixels"
        );
        let whole = png(400, 200);
        assert!(
            decode(&whole[..whole.len() / 2], LARGE).is_none(),
            "cut short"
        );
        assert!(
            decode(b"\x89PNG\r\n\x1a\nnot one", LARGE).is_none(),
            "rubbish"
        );
        let pixbuf = Pixbuf::from_mut_slice(
            vec![128; 64 * 64 * 3],
            Colorspace::Rgb,
            false,
            8,
            64,
            64,
            192,
        );
        let jpeg = pixbuf.save_to_bufferv("jpeg", &[]).unwrap();
        assert!(
            decode(&jpeg[..jpeg.len() - 20], LARGE).is_none(),
            "a JPEG cut short"
        );
        // What a camera writes after the picture does not count against it.
        assert!(decode(&[&jpeg[..], b"more"].concat(), LARGE).is_some());
        let mut long = whole;
        long.resize(MAX_BYTES + 1, 0);
        assert!(decode(&long, LARGE).is_none(), "too many bytes");
        for other in [&b"BM\0\0"[..], b"GIF89a", b"<svg/>", b"%PDF-1.7", b""] {
            assert!(decode(other, LARGE).is_none(), "{other:?}");
        }
    }

    #[test]
    fn only_a_message_of_nothing_but_photographs_shows_them_large() {
        let mut message = Message::default();
        assert!(!after_text(&message));
        message.attachments = vec![file("a.png", png(2, 2))];
        assert!(after_text(&message));
        message.attachments.push(file("b.jpg", b"%PDF".to_vec()));
        assert!(!after_text(&message));
    }

    #[test]
    fn files_of_one_name_saved_together_are_all_kept() {
        let dir = folder("all");
        save(&dir, "p.png", b"there").unwrap();
        let paths: Vec<PathBuf> = [b"1", b"2", b"3"]
            .into_iter()
            .map(|data| save(&dir, "p.png", data).unwrap())
            .collect();
        assert_eq!(
            paths,
            ["p (1).png", "p (2).png", "p (3).png"].map(|name| dir.join(name))
        );
        assert_eq!(std::fs::read(dir.join("p.png")).unwrap(), b"there");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
