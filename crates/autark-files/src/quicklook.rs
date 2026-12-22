//! Quick Look: a large preview of the selection on Space, arrows to step, Esc or Space to close
//! (FILES-06). Files are read off the main thread, only if they are regular files, with a size
//! bound (see `info::read_start`). Images are decoded off the main thread too and scaled down to
//! what a screen can show. Its look is in `css/quicklook.css`.
//!
//! The decoding here is its own, small and self-contained; it could share `thumbnails` for the
//! first paint of an image once that settles.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk::gdk_pixbuf::PixbufLoader;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::entry::{self, Entry};
use crate::icons;
use crate::info;
use crate::menus::Ctx;
use crate::window::Window;

pub const ACTIONS: &[&str] = &["quick-look"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
/// Space is taken in `install`, on the views only (a text field keeps its space), ahead of the
/// views' own handling of it, which would only toggle the item's selection.
pub const KEYS: &[(&str, &str)] = &[];

/// Larger images aren't decoded.
const IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// The longest side an image is shown at, in pixels.
const IMAGE_SIDE: i32 = 2048;
/// An image whose header claims more pixels than this isn't decoded, whatever its file size:
/// a few bytes can describe a picture that takes gigabytes to hold.
const IMAGE_PIXELS: i64 = 50_000_000;
/// A text line is cut here, so one huge line can't make the viewer lay out megabytes.
const LINE_CHARS: usize = 2000;
/// How much of a text file shows.
const TEXT_BYTES: usize = 64 * 1024;
const TEXT_LINES: usize = 400;

/// What Quick Look shows of an item.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Preview {
    Image,
    Text,
    /// Its icon, and what it is.
    Icon,
}

/// How an item is previewed: only a regular file is ever read, so anything else, and a folder,
/// gets its icon.
fn preview_of(entry: &Entry) -> Preview {
    if entry.is_dir || entry.special || entry.broken || entry.trashed.is_some() {
        Preview::Icon
    } else if entry.is_image() && entry.size <= IMAGE_BYTES as u64 {
        Preview::Image
    } else if entry.is_text() {
        Preview::Text
    } else {
        Preview::Icon
    }
}

/// The position `delta` places from `current` among `total`, stopping at the ends; `None` when
/// there is nothing to step through.
fn stepped(current: Option<u32>, total: u32, delta: i32) -> Option<u32> {
    if total == 0 {
        return None;
    }
    let at = i64::from(current.unwrap_or(0)) + i64::from(delta);
    Some(at.clamp(0, i64::from(total) - 1) as u32)
}

#[derive(Default)]
struct Part {
    /// The Quick Look window, while it is open.
    open: RefCell<Option<Look>>,
    /// Counts up with each item shown, so a late image or text for an earlier one is dropped.
    generation: Arc<AtomicU64>,
}

#[derive(Clone)]
struct Look {
    window: gtk::Window,
    stage: gtk::Box,
    caption: gtk::Label,
}

pub fn install(win: &Rc<Window>) {
    win.add_action("quick-look", toggle);
    // Space on the views, ahead of the views' own handling of it, which only toggles the item's
    // selection; and never from a text field, which keeps its space.
    let keys = gtk::ShortcutController::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let me = win.me.clone();
    keys.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("space"),
        Some(gtk::CallbackAction::new(move |_, _| {
            let Some(this) = me.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if in_text_field(&this) {
                return glib::Propagation::Proceed;
            }
            toggle(&this);
            glib::Propagation::Stop
        })),
    ));
    win.views.add_controller(keys);
}

/// Whether the keyboard focus is in a text field.
fn in_text_field(win: &Window) -> bool {
    let mut focus = gtk::prelude::GtkWindowExt::focus(&win.window);
    while let Some(widget) = focus {
        if widget.is::<gtk::Editable>() {
            return true;
        }
        focus = widget.parent();
    }
    false
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// Space: opens Quick Look on the selection, or closes it when it is open.
fn toggle(win: &Window) {
    let open = win.part::<Part>().open.take();
    if let Some(look) = open {
        look.window.close();
        return;
    }
    let Some(first) = win.selected().into_iter().next() else {
        return;
    };
    let stage = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stage.set_vexpand(true);
    stage.set_hexpand(true);
    stage.add_css_class("quicklook-stage");
    let caption = gtk::Label::new(None);
    caption.add_css_class("quicklook-caption");
    caption.set_margin_top(8);
    caption.set_margin_bottom(12);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&stage);
    content.append(&caption);
    let window = gtk::Window::builder()
        .transient_for(&win.window)
        // Closing the window it looks into closes it too.
        .destroy_with_parent(true)
        .default_width(820)
        .default_height(620)
        .child(&content)
        .build();
    window.add_css_class("quicklook");
    window.add_css_class("files");
    if win.window.has_css_class("frost") {
        window.add_css_class("frost");
    }
    let look = Look {
        window: window.clone(),
        stage,
        caption,
    };

    let keys = gtk::EventControllerKey::new();
    let me = win.me.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(this) = me.upgrade() else {
            return glib::Propagation::Proceed;
        };
        match key {
            gdk::Key::Escape | gdk::Key::space => close(&this),
            gdk::Key::Left | gdk::Key::Up => step(&this, -1),
            gdk::Key::Right | gdk::Key::Down => step(&this, 1),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    window.add_controller(keys);
    let me = win.me.clone();
    window.connect_close_request(move |_| {
        if let Some(this) = me.upgrade() {
            this.part::<Part>().open.take();
        }
        glib::Propagation::Proceed
    });
    *win.part::<Part>().open.borrow_mut() = Some(look);
    show(win, &first);
    window.present();
}

fn close(win: &Window) {
    if let Some(look) = win.part::<Part>().open.take() {
        look.window.close();
    }
}

/// Moves the selection `delta` items on, and shows what it lands on.
fn step(win: &Window, delta: i32) {
    let selection = &win.selection;
    let current = selection.selection().minimum();
    let current = (selection.selection().size() > 0).then_some(current);
    let Some(next) = stepped(current, selection.n_items(), delta) else {
        return;
    };
    selection.select_item(next, true);
    if let Some(entry) = win.selected().into_iter().next() {
        show(win, &entry);
    }
}

/// What the image decoded to, as plain bytes that can leave the thread it was made on.
struct Decoded {
    pixels: Vec<u8>,
    width: i32,
    height: i32,
    stride: i32,
    alpha: bool,
}

/// The size an image of `width` by `height` is decoded at: its own, or scaled down to
/// `IMAGE_SIDE` on the long side; `None` for one with more pixels than `IMAGE_PIXELS`.
fn decoded_size(width: i32, height: i32) -> Option<(i32, i32)> {
    if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > IMAGE_PIXELS {
        return None;
    }
    let longest = width.max(height);
    if longest <= IMAGE_SIDE {
        return Some((width, height));
    }
    let scale = f64::from(IMAGE_SIDE) / f64::from(longest);
    let scaled = |side: i32| (f64::from(side) * scale).round().max(1.0) as i32;
    Some((scaled(width), scaled(height)))
}

/// Reads and decodes an image, at `decoded_size`: the size is set as soon as the loader has read
/// the header, so the decoder never builds the full-size picture, and one that claims too much is
/// refused there (the loader is told 0 by 0). The work stops where it is once `generation` has
/// moved on from `shown`: another item was picked and nobody wants this one.
fn decode(path: &std::path::Path, generation: &AtomicU64, shown: u64) -> Option<Decoded> {
    let moved_on = || generation.load(Ordering::Relaxed) != shown;
    if moved_on() {
        return None;
    }
    let bytes = info::read_start(path, IMAGE_BYTES).ok()?;
    if moved_on() {
        return None;
    }
    let loader = PixbufLoader::new();
    let refused = Rc::new(Cell::new(false));
    let flag = refused.clone();
    loader.connect_size_prepared(
        move |loader, width, height| match decoded_size(width, height) {
            Some((width, height)) => loader.set_size(width, height),
            None => {
                flag.set(true);
                loader.set_size(0, 0);
            }
        },
    );
    let written = loader.write(&bytes);
    let closed = loader.close();
    if written.is_err() || closed.is_err() || refused.get() {
        return None;
    }
    let pixbuf = loader.pixbuf()?;
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    Some(Decoded {
        pixels: pixbuf.read_pixel_bytes().to_vec(),
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: pixbuf.rowstride(),
        alpha: pixbuf.has_alpha(),
    })
}

/// The start of a text file for the viewer, each line cut at `LINE_CHARS`.
fn text(path: &std::path::Path) -> Option<String> {
    let bytes = info::read_start(path, TEXT_BYTES).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    if text.contains('\0') {
        return None;
    }
    let cut = |line: &str| match line.char_indices().nth(LINE_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    };
    Some(
        text.lines()
            .take(TEXT_LINES)
            .map(cut)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Shows `entry` in the open Quick Look window.
fn show(win: &Window, entry: &Entry) {
    let part = win.part::<Part>();
    let Some(look) = part.open.borrow().clone() else {
        return;
    };
    let generation = part.generation.fetch_add(1, Ordering::Relaxed) + 1;
    look.window.set_title(Some(&entry.name));
    look.caption.set_label(&if entry.is_dir {
        "Folder".to_owned()
    } else {
        format!("{}, {}", entry.kind(), entry::size(entry.size))
    });
    while let Some(child) = look.stage.first_child() {
        look.stage.remove(&child);
    }
    let icon = || icons::icon(entry, 160, 160, &win.app.thumbnails);
    let place = |widget: &gtk::Widget| {
        widget.set_vexpand(true);
        widget.set_hexpand(true);
        look.stage.append(widget);
    };
    let path = entry.path.clone();
    let current = part.generation.clone();
    match preview_of(entry) {
        Preview::Icon => {
            let icon = icon();
            icon.set_halign(gtk::Align::Center);
            icon.set_valign(gtk::Align::Center);
            place(&icon);
        }
        Preview::Image => {
            let waiting = gtk::Label::new(Some("Loading…"));
            place(waiting.upcast_ref());
            let stage = look.stage.clone();
            glib::spawn_future_local(async move {
                let worker = current.clone();
                let decoded = gio::spawn_blocking(move || decode(&path, &worker, generation)).await;
                if current.load(Ordering::Relaxed) != generation {
                    return;
                }
                while let Some(child) = stage.first_child() {
                    stage.remove(&child);
                }
                let picture = match decoded {
                    Ok(Some(found)) => {
                        let texture = gdk::MemoryTexture::new(
                            found.width,
                            found.height,
                            if found.alpha {
                                gdk::MemoryFormat::R8g8b8a8
                            } else {
                                gdk::MemoryFormat::R8g8b8
                            },
                            &glib::Bytes::from_owned(found.pixels),
                            found.stride as usize,
                        );
                        let picture = gtk::Picture::for_paintable(&texture);
                        picture.set_content_fit(gtk::ContentFit::Contain);
                        picture.upcast::<gtk::Widget>()
                    }
                    _ => gtk::Label::new(Some("This image can't be shown")).upcast(),
                };
                picture.set_vexpand(true);
                picture.set_hexpand(true);
                stage.append(&picture);
            });
        }
        Preview::Text => {
            let waiting = gtk::Label::new(Some("Loading…"));
            place(waiting.upcast_ref());
            let stage = look.stage.clone();
            glib::spawn_future_local(async move {
                let read = gio::spawn_blocking(move || text(&path)).await;
                if current.load(Ordering::Relaxed) != generation {
                    return;
                }
                while let Some(child) = stage.first_child() {
                    stage.remove(&child);
                }
                let label = gtk::Label::builder()
                    .label(
                        read.ok()
                            .flatten()
                            .unwrap_or_else(|| "Nothing to show".to_owned()),
                    )
                    .xalign(0.0)
                    .yalign(0.0)
                    .selectable(true)
                    .margin_top(16)
                    .margin_bottom(16)
                    .margin_start(20)
                    .margin_end(20)
                    .build();
                label.add_css_class("quicklook-text");
                let scrolled = gtk::ScrolledWindow::builder()
                    .child(&label)
                    .vexpand(true)
                    .hexpand(true)
                    .build();
                stage.append(&scrolled);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use gtk::gdk_pixbuf::Pixbuf;

    use super::*;

    /// `name` with `contents` in a folder of this test's own (the tests run side by side).
    fn entry_of(test: &str, name: &str, contents: &[u8]) -> (std::path::PathBuf, Entry) {
        let dir = std::env::temp_dir().join(format!("autark-ql-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, contents).unwrap();
        let entry = Entry::read(&path).unwrap();
        (dir, entry)
    }

    #[test]
    fn images_and_text_are_previewed_and_the_rest_show_their_icon() {
        let (dir, image) = entry_of("kinds", "a.png", b"png");
        assert_eq!(preview_of(&image), Preview::Image);
        let (_, text) = entry_of("kinds", "a.txt", b"hello");
        assert_eq!(preview_of(&text), Preview::Text);
        let (_, other) = entry_of("kinds", "a.zip", b"zip");
        assert_eq!(preview_of(&other), Preview::Icon);
        // A folder, and a FIFO named like a text file, are never read.
        assert_eq!(preview_of(&Entry::read(&dir).unwrap()), Preview::Icon);
        let fifo = dir.join("aaa.txt");
        let _ = std::fs::remove_file(&fifo);
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let found = Entry::read(&fifo).unwrap();
        assert!(found.special);
        assert_eq!(preview_of(&found), Preview::Icon);
        // An image over the bound isn't decoded.
        let mut big = image.clone();
        big.size = IMAGE_BYTES as u64 + 1;
        assert_eq!(preview_of(&big), Preview::Icon);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PNG file that has a header and nothing else, whose header says `width` by `height`.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        fn crc(bytes: &[u8]) -> u32 {
            let mut crc = !0u32;
            for byte in bytes {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 != 0 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        let mut header = b"IHDR".to_vec();
        header.extend(width.to_be_bytes());
        header.extend(height.to_be_bytes());
        header.extend([8, 2, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(13u32.to_be_bytes());
        png.extend(&header);
        png.extend(crc(&header).to_be_bytes());
        png
    }

    #[test]
    fn an_image_that_claims_a_huge_size_is_refused_before_it_is_decoded() {
        let (dir, huge) = entry_of("pixels", "huge.png", &png_header(60_000, 60_000));
        // A few dozen bytes, three and a half gigapixels.
        assert!(huge.size < 100);
        assert!(decode(&huge.path, &AtomicU64::new(0), 0).is_none());
        // One just under the limit is taken (its data is missing, so it fails later, not here).
        assert_eq!(decoded_size(7_000, 7_000), Some((2048, 2048)));
        assert_eq!(decoded_size(8_000, 7_000), None);
        assert_eq!(decoded_size(0, 5), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_big_image_is_scaled_down_while_it_is_decoded_and_a_small_one_is_left_alone() {
        assert_eq!(decoded_size(4096, 1024), Some((2048, 512)));
        assert_eq!(decoded_size(800, 600), Some((800, 600)));
        let dir = std::env::temp_dir().join(format!("autark-ql-scale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, width, height, want) in [
            ("wide.png", 3000, 100, (2048, 68)),
            ("small.png", 40, 30, (40, 30)),
        ] {
            let path = dir.join(name);
            Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, width, height)
                .unwrap()
                .savev(&path, "png", &[])
                .unwrap();
            let found = decode(&path, &AtomicU64::new(0), 0).unwrap();
            assert_eq!((found.width, found.height), want, "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_decode_for_an_item_no_longer_shown_does_nothing() {
        let dir = std::env::temp_dir().join(format!("autark-ql-moved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 40, 30)
            .unwrap()
            .savev(&path, "png", &[])
            .unwrap();
        // Shown as number 1, but the window is already on number 2.
        assert!(decode(&path, &AtomicU64::new(2), 1).is_none());
        assert!(decode(&path, &AtomicU64::new(1), 1).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stepping_stops_at_the_ends() {
        assert_eq!(stepped(Some(2), 5, 1), Some(3));
        assert_eq!(stepped(Some(4), 5, 1), Some(4));
        assert_eq!(stepped(Some(0), 5, -1), Some(0));
        assert_eq!(stepped(None, 5, 1), Some(1));
        assert_eq!(stepped(Some(0), 0, 1), None);
    }

    #[test]
    fn the_text_view_reads_a_bounded_start_and_refuses_binary() {
        let (dir, entry) = entry_of("text", "big.txt", "line\n".repeat(40_000).as_bytes());
        // 200 KB of short lines: only the first lines are shown, from the first 64 KB.
        assert_eq!(text(&entry.path).unwrap().lines().count(), TEXT_LINES);
        let (_, binary) = entry_of("text", "bin.txt", b"a\0b");
        assert_eq!(text(&binary.path), None);
        // One enormous line is cut, and short ones are left alone.
        let (_, long) = entry_of(
            "text",
            "long.txt",
            format!("{}\nshort", "y".repeat(5000)).as_bytes(),
        );
        let shown = text(&long.path).unwrap();
        let first = shown.lines().next().unwrap();
        assert_eq!(first.chars().count(), LINE_CHARS + 1);
        assert!(first.ends_with('…') && shown.ends_with("\nshort"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
