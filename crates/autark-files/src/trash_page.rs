//! The Trash page: over the list, a picture of the bin with what is in it, how many items there are
//! and the Empty Trash button (the toolbar's own, moved in here, so it still only asks); with nothing
//! in the Trash, a page that says so. While the Trash is emptied the files drop out of the bin and
//! the items left are counted down. The page only shows: it moves and deletes nothing.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use autark_common::{kit, motion, theme};
use gtk::prelude::*;
use gtk::{cairo, gio, glib};

use crate::entry::{self, Entry};
use crate::menus::Ctx;
use crate::window::Window;
use crate::{edit, icons, listing, page, speak, views};

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

const WAITS: &str = "What you delete waits here until the Trash is emptied.";
const EMPTY: &str = "The Trash is empty";

/// How high the picture is, and the bin in it.
const HEIGHT: i32 = 216;
const BIN: (i32, i32) = (200, 172);
/// The part of the bin its files are seen in, and where each lies in it: x, y, width, height.
const HELD: (i32, i32) = (150, 130);
const IN_BIN: [(i32, i32, i32, i32); 4] = [
    (-2, 18, 64, 86),
    (52, 4, 62, 84),
    (30, 52, 110, 74),
    (82, 30, 90, 60),
];
/// Emptying, each file falls this far in this many milliseconds, this long after the one before.
const FALL: f64 = 90.0;
const FALLING: f64 = 380.0;
const APART: f64 = 40.0;

/// A file seen in the bin, where it rests.
struct Piece {
    widget: gtk::Widget,
    path: PathBuf,
    modified: Option<SystemTime>,
    x: f64,
    y: f64,
}

struct Bin {
    root: gtk::Overlay,
    held: gtk::Fixed,
    pieces: RefCell<Vec<Piece>>,
    falling: Cell<bool>,
    drive: motion::Drive,
}

/// The picture over the list.
struct Stage {
    root: gtk::Overlay,
    title: gtk::Label,
    body: gtk::Label,
    /// Where the Empty Trash button stands while the picture is up.
    buttons: gtk::Box,
    bin: Bin,
}

#[derive(Default)]
struct Part {
    stage: RefCell<Option<Rc<Stage>>>,
    empty: RefCell<Option<gtk::Box>>,
    /// The toolbar, and what the button follows in it.
    home: RefCell<Option<(gtk::Box, Option<gtk::Widget>)>>,
    /// The items still to go while this window empties the Trash.
    left: Cell<Option<usize>>,
    /// The listing the page was last drawn for.
    drawn: Cell<Option<u64>>,
}

pub fn install(win: &Rc<Window>) {
    let part = win.part::<Part>();
    if let Some(toolbar) = win.empty_trash.parent().and_downcast::<gtk::Box>() {
        part.home
            .replace(Some((toolbar, win.empty_trash.prev_sibling())));
    }
    page::on_shown(win, show);
    let me = win.me.clone();
    // The gallery has no header, so the button can't stay in the picture there.
    win.views.connect_visible_child_name_notify(move |_| {
        if let Some(win) = me.upgrade()
            && win.part::<Part>().drawn.get() == Some(listing::generation(&win))
        {
            show(&win);
        }
    });
    let me = win.me.clone();
    edit::on_emptying(win, move |left| {
        if let Some(win) = me.upgrade() {
            emptying(&win, left);
        }
    });
    let me = win.me.clone();
    edit::on_emptied(win, move || {
        if let Some(win) = me.upgrade() {
            emptied(&win);
        }
    });
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// Draws the page for what the window lists now.
fn show(win: &Window) {
    let part = win.part::<Part>();
    if !win.in_trash() {
        // The picture went with the listing (`page::clear`).
        button_to(win, None);
        return;
    }
    part.drawn.set(Some(listing::generation(win)));
    if !win.search.text().trim().is_empty() {
        page::header(win, None);
        page::body(win, None);
        button_to(win, None);
        return;
    }
    let stage = stage(win);
    let left = part.left.get();
    let busy = left.is_some() || stage.bin.falling.get();
    let count = win.store.n_items();
    if !busy && count == 0 {
        page::header(win, None);
        let empty = part
            .empty
            .borrow_mut()
            .get_or_insert_with(empty_page)
            .clone();
        page::body(win, Some(empty.upcast()));
        // There is nothing to empty: the button waits in the picture, which isn't up.
        button_to(win, Some(&stage.buttons));
        return;
    }
    if busy {
        stage.title.set_label("Deleting");
        stage.body.set_label(&match left.unwrap_or(0) {
            0 => "Working…".to_owned(),
            1 => "Working… 1 item left".to_owned(),
            n => format!("Working… {} items left", entry::count(n)),
        });
    } else {
        stage.title.set_label(&match count {
            1 => "1 item in the Trash".to_owned(),
            n => format!("{} items in the Trash", entry::count(n as usize)),
        });
        stage.body.set_label(WAITS);
        let entries: Vec<Entry> = (0..count.min(IN_BIN.len() as u32))
            .filter_map(|n| win.store.item(n).as_ref().and_then(views::entry_of))
            .collect();
        stage.bin.fill(win, &entries);
    }
    stage.buttons.set_visible(!busy);
    page::body(win, None);
    page::header(win, Some(stage.root.clone().upcast()));
    let gallery = win.views.visible_child_name().as_deref() == Some("gallery");
    button_to(win, (!gallery).then_some(&stage.buttons));
}

/// Moves the Empty Trash button into the picture, or back to its place in the toolbar with
/// `None`. Its action and whether it shows stay as the window sets them.
fn button_to(win: &Window, picture: Option<&gtk::Box>) {
    let Some((toolbar, after)) = win.part::<Part>().home.borrow().clone() else {
        return;
    };
    let button = &win.empty_trash;
    let from = button.parent().and_downcast::<gtk::Box>();
    if from.as_ref() == Some(picture.unwrap_or(&toolbar)) {
        return;
    }
    if let Some(from) = from {
        from.remove(button);
    }
    match picture {
        Some(picture) => picture.append(button),
        None => toolbar.insert_child_after(button, after.as_ref()),
    }
}

/// The job emptying the Trash says `left` items are still to go.
fn emptying(win: &Window, left: usize) {
    let part = win.part::<Part>();
    let first = part.left.replace(Some(left)).is_none();
    show(win);
    let stage = part.stage.borrow().clone();
    if first && let Some(stage) = stage {
        fall(win, &stage);
    }
}

/// That job is over, however it went. The listing that follows it draws the page.
fn emptied(win: &Window) {
    win.part::<Part>().left.set(None);
}

/// How far down the file at `index` is, and how solid, `at` milliseconds into the fall. With
/// motion off (`moves`) it only fades.
fn fallen(index: usize, at: f64, moves: bool) -> (f64, f64) {
    let t = ((at - index as f64 * APART) / FALLING).clamp(0.0, 1.0);
    // Ease in.
    let t = t * t;
    (if moves { FALL * t } else { 0.0 }, 1.0 - t)
}

/// Drops the files out of the bin, or just leaves it empty when it isn't on screen.
fn fall(win: &Window, stage: &Rc<Stage>) {
    let bin = &stage.bin;
    if !bin.root.is_mapped() {
        bin.gone();
        return;
    }
    bin.falling.set(true);
    let moves = motion::enabled();
    let (me, weak, began) = (win.me.clone(), Rc::downgrade(stage), Cell::new(None));
    bin.drive.start(&bin.root, move |now| {
        let Some(stage) = weak.upgrade() else {
            return false;
        };
        let first = began.get().unwrap_or(now);
        began.set(Some(first));
        let at = (now - first) as f64 / 1e3;
        stage.bin.place(at, moves);
        let more = at < FALLING + APART * (IN_BIN.len() - 1) as f64;
        if !more {
            stage.bin.falling.set(false);
            // Not from inside the frame: the picture may be taken down.
            let me = me.clone();
            glib::idle_add_local_once(move || {
                if let Some(win) = me.upgrade() {
                    show(&win);
                }
            });
        }
        more
    });
}

impl Bin {
    fn new() -> Self {
        let held = gtk::Fixed::new();
        // Over a box of the bin's inside, so that a file reaching past it can't widen it.
        let inside = gtk::Overlay::new();
        let room = gtk::Box::new(gtk::Orientation::Vertical, 0);
        room.set_size_request(HELD.0, HELD.1);
        inside.set_child(Some(&room));
        inside.add_overlay(&held);
        inside.set_overflow(gtk::Overflow::Hidden);
        inside.set_halign(gtk::Align::Start);
        inside.set_valign(gtk::Align::Start);
        inside.set_margin_start(28);
        inside.set_margin_top(36);
        inside.set_can_target(false);
        let root = gtk::Overlay::new();
        root.set_child(Some(&drawn(back)));
        root.add_overlay(&inside);
        root.add_overlay(&drawn(front));
        root.set_can_target(false);
        Self {
            root,
            held,
            pieces: RefCell::default(),
            falling: Cell::new(false),
            drive: motion::Drive::default(),
        }
    }

    /// Puts `entries` in the bin, at rest.
    fn fill(&self, win: &Window, entries: &[Entry]) {
        let mut pieces = self.pieces.borrow_mut();
        let same = pieces.len() == entries.len()
            && pieces
                .iter()
                .zip(entries)
                .all(|(piece, entry)| piece.path == entry.path && piece.modified == entry.modified);
        if !same {
            for gone in pieces.drain(..) {
                self.held.remove(&gone.widget);
            }
            for (entry, (x, y, width, height)) in entries.iter().zip(IN_BIN) {
                let widget = icons::icon(entry, width, height, &win.app.thumbnails);
                widget.set_can_target(false);
                let (x, y) = (f64::from(x), f64::from(y));
                self.held.put(&widget, x, y);
                pieces.push(Piece {
                    widget,
                    path: entry.path.clone(),
                    modified: entry.modified,
                    x,
                    y,
                });
            }
        }
        drop(pieces);
        self.place(0.0, true);
    }

    /// Where the files are `at` milliseconds into the fall.
    fn place(&self, at: f64, moves: bool) {
        for (index, piece) in self.pieces.borrow().iter().enumerate() {
            let (down, solid) = fallen(index, at, moves);
            self.held.move_(&piece.widget, piece.x, piece.y + down);
            piece.widget.set_opacity(solid);
        }
    }

    /// Ends the fall at once: the files are out of the bin.
    fn gone(&self) {
        self.falling.set(false);
        self.drive.stop();
        for piece in self.pieces.borrow().iter() {
            piece.widget.set_opacity(0.0);
        }
    }
}

/// The window's picture, made the first time it is wanted.
fn stage(win: &Window) -> Rc<Stage> {
    let part = win.part::<Part>();
    if let Some(stage) = part.stage.borrow().clone() {
        return stage;
    }
    let stage = Rc::new(Stage::new(win));
    part.stage.replace(Some(stage.clone()));
    stage
}

impl Stage {
    fn new(win: &Window) -> Self {
        let root = kit::picture(HEIGHT);
        // Twenty in from the sheet, as drawn. Not from a stylesheet: a CSS margin comes out of the height asked for.
        root.set_margin_start(20);
        root.set_margin_end(20);
        root.set_margin_top(20);
        root.set_margin_bottom(16);
        root.add_css_class("trash-stage");
        speak::name(&root, "What is in the Trash");
        let words = gtk::Box::new(gtk::Orientation::Vertical, 6);
        words.set_halign(gtk::Align::Start);
        words.set_valign(gtk::Align::Start);
        words.set_margin_start(24);
        words.set_margin_top(52);
        // Clear of the bin.
        words.set_margin_end(BIN.0 + 96);
        let title = line("trash-title");
        let body = line("trash-body");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::Start);
        buttons.set_margin_top(10);
        words.append(&title);
        words.append(&body);
        words.append(&buttons);
        root.add_overlay(&words);
        let bin = Bin::new();
        bin.root.set_halign(gtk::Align::End);
        bin.root.set_valign(gtk::Align::Start);
        bin.root.set_margin_end(72);
        bin.root.set_margin_top(22);
        root.add_overlay(&bin.root);
        let me = win.me.clone();
        // Hidden, nothing moves.
        bin.root.connect_unmap(move |_| {
            if let Some(win) = me.upgrade()
                && let Some(stage) = win.part::<Part>().stage.borrow().clone()
                && stage.bin.falling.get()
            {
                stage.bin.gone();
            }
        });
        let me = win.me.clone();
        root.connect_map(move |_| {
            let me = me.clone();
            glib::idle_add_local_once(move || {
                if let Some(win) = me.upgrade() {
                    // A fall cut short left its words up.
                    if win.part::<Part>().drawn.get() == Some(listing::generation(&win)) {
                        show(&win);
                    }
                    // Thumbnails asked for before it was on screen are waiting to be looked at again.
                    win.app.thumbnails.nudge();
                }
            });
        });
        Self {
            root,
            title,
            body,
            buttons,
            bin,
        }
    }
}

fn line(class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(60)
        .build();
    label.add_css_class(class);
    label
}

/// The page of an empty Trash: the bin with nothing in it.
fn empty_page() -> gtk::Box {
    let bin = gtk::Overlay::new();
    bin.set_child(Some(&drawn(back)));
    bin.add_overlay(&drawn(front));
    bin.set_halign(gtk::Align::Center);
    let title = gtk::Label::new(Some(EMPTY));
    title.add_css_class("empty-title");
    let hint = gtk::Label::builder()
        .label(WAITS)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    hint.add_css_class("empty-hint");
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    page.add_css_class("empty-state");
    page.set_halign(gtk::Align::Center);
    page.set_valign(gtk::Align::Center);
    // A message stands a little above the middle.
    page.set_margin_bottom(48);
    page.append(&bin);
    page.append(&title);
    page.append(&hint);
    page
}

/// One layer of the bin, drawn on 200 by 172.
fn drawn(draw: fn(&cairo::Context)) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(BIN.0)
        .content_height(BIN.1)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .can_target(false)
        .build();
    area.set_draw_func(move |_, cr, _, _| draw(cr));
    theme::redraw_on_change(&area);
    area
}

/// The body of the bin, wider at the top, its lower corners round.
fn shape(cr: &cairo::Context) {
    cr.new_path();
    cr.move_to(12.0, 34.0);
    cr.line_to(188.0, 34.0);
    cr.line_to(176.0, 160.0);
    cr.curve_to(175.5, 165.5, 171.5, 169.0, 166.0, 169.0);
    cr.line_to(34.0, 169.0);
    cr.curve_to(28.5, 169.0, 24.5, 165.5, 24.0, 160.0);
    cr.close_path();
}

/// Behind the files.
fn back(cr: &cairo::Context) {
    shape(cr);
    theme::set_source(cr, &theme::look().palette.drive_shade, 0.55);
    let _ = cr.fill();
}

/// Over them: the clear front, its edge, three ribs and the rim.
fn front(cr: &cairo::Context) {
    let look = theme::look();
    let palette = &look.palette;
    cr.push_group();
    shape(cr);
    kit::source(cr, &palette.glass_thin);
    let _ = cr.fill();
    let _ = cr.pop_group_to_source();
    let _ = cr.paint_with_alpha(0.55);
    shape(cr);
    theme::set_source(cr, &palette.text2, 1.0);
    cr.set_line_width(1.6);
    let _ = cr.stroke();
    theme::set_source(cr, &palette.text2, 0.25);
    cr.set_line_width(1.4);
    for x in [62.0, 100.0, 138.0] {
        cr.move_to(100.0 + (x - 100.0) * 1.06, 50.0);
        cr.line_to(x, 154.0);
    }
    let _ = cr.stroke();
    let quarter = std::f64::consts::FRAC_PI_2;
    theme::set_source(cr, &palette.text2, 1.0);
    cr.new_path();
    cr.arc(8.0, 30.0, 4.0, quarter, 3.0 * quarter);
    cr.arc(192.0, 30.0, 4.0, -quarter, quarter);
    cr.close_path();
    let _ = cr.fill();
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use autark_common::files::{self, Trashed};

    use super::*;
    use crate::dialog::testing;
    use crate::listing;
    use crate::nav::{self, Location};

    #[test]
    fn the_files_fall_one_after_another_and_only_fade_with_reduce_motion() {
        assert_eq!(fallen(0, 0.0, true), (0.0, 1.0));
        let (down, opacity) = fallen(0, 190.0, true);
        assert!(down > 0.0 && down < FALL && opacity > 0.0 && opacity < 1.0);
        // Ease in: slower at first.
        assert!(fallen(0, 95.0, true).0 < FALL / 4.0);
        // Each a little after the one before.
        assert_eq!(fallen(1, 40.0, true), (0.0, 1.0));
        assert_eq!(fallen(0, 380.0, true), (FALL, 0.0));
        assert_eq!(fallen(3, 500.0, true), (FALL, 0.0));
        assert_eq!(fallen(0, 190.0, false), (0.0, opacity));
    }

    /// Spins the main loop until `done`, for work on other threads.
    fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..50 {
            if done() {
                return;
            }
            testing::spin();
        }
        panic!("{what} never happened");
    }

    /// Empties the Trash of the throwaway HOME, which comes with things in it.
    fn start_empty() {
        let (home, trash) = (glib::home_dir(), files::home_trash());
        assert!(home.starts_with("/tmp"), "{}", home.display());
        assert!(trash.starts_with("/tmp"), "{}", trash.display());
        for item in files::trashed(&[]) {
            assert!(item.path.starts_with(&trash), "{}", item.path.display());
            files::delete(&item).unwrap();
        }
    }

    /// `path`, moved to the Trash of the throwaway HOME.
    fn trash(path: &Path) -> Trashed {
        let trash = files::home_trash();
        assert!(path.starts_with("/tmp"), "{}", path.display());
        assert!(trash.starts_with("/tmp"), "{}", trash.display());
        files::trash_item(path, "2026-12-30T10:00:00", &trash).unwrap()
    }

    /// A new file in that Trash.
    fn trashed(name: &str) -> Trashed {
        let path = glib::home_dir().join(name);
        std::fs::write(&path, name).unwrap();
        trash(&path)
    }

    /// Whether each is still in the Trash, its file and its record.
    fn all_there(items: &[Trashed]) -> bool {
        let listed = files::trashed(&[]);
        items
            .iter()
            .all(|it| it.path.exists() && listed.iter().any(|one| one.path == it.path))
    }

    /// A window on the Trash.
    fn in_trash() -> Rc<Window> {
        let win = testing::window();
        nav::go(&win, Location::Trash, true);
        testing::spin();
        win
    }

    fn stage(win: &Window) -> Rc<Stage> {
        let stage = win.part::<Part>().stage.borrow().clone();
        stage.expect("a picture")
    }

    fn title(win: &Window) -> String {
        stage(win).title.label().into()
    }

    /// Whether the button is on screen in the picture.
    fn in_picture(win: &Window) -> bool {
        win.part::<Part>()
            .stage
            .borrow()
            .as_ref()
            .is_some_and(|stage| {
                win.empty_trash.is_ancestor(&stage.root) && win.empty_trash.is_mapped()
            })
    }

    fn in_toolbar(win: &Window) -> bool {
        let parent = win.empty_trash.parent();
        parent.is_some_and(|parent| parent.has_css_class("files-toolbar"))
    }

    /// The empty page, when it is what's on screen.
    fn empty_page(win: &Window) -> Option<gtk::Widget> {
        let page = win.part::<Part>().empty.borrow().clone();
        page.filter(|page| page.is_mapped()).map(Cast::upcast)
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_button_only_asks_and_the_page_deletes_nothing() {
        start_empty();
        let items = ["a.txt", "b.txt", "c.txt"].map(trashed);
        let win = in_trash();
        until("the picture", || in_picture(&win));
        assert_eq!(title(&win), "3 items in the Trash");
        assert_eq!(stage(&win).body.label(), WAITS);
        {
            let stage = stage(&win);
            let pieces = stage.bin.pieces.borrow();
            assert_eq!(pieces.len(), 3);
            assert!(pieces.iter().all(|piece| !piece.widget.can_target()));
        }
        assert!(all_there(&items));

        win.empty_trash.emit_clicked();
        testing::spin();
        let question = testing::question();
        assert_eq!(
            testing::words(&question)[0],
            "Delete all 3 items in the Trash for good?"
        );
        assert!(all_there(&items), "asking deletes nothing");
        testing::button(&question, "Cancel").emit_clicked();
        testing::spin();
        assert!(all_there(&items));

        // The gallery has no header: the button goes back to the toolbar rather than away.
        win.views.set_visible_child_name("gallery");
        testing::spin();
        assert!(in_toolbar(&win) && win.empty_trash.is_mapped());
        win.views.set_visible_child_name("list");
        until("the picture again", || in_picture(&win));
        // Nor has a search a picture.
        win.search.set_text("a");
        until("the button in the toolbar", || in_toolbar(&win));
        win.search.set_text("");
        until("the picture again", || in_picture(&win));
        // Elsewhere there is no button.
        nav::go(&win, Location::Folder(glib::home_dir()), true);
        testing::spin();
        assert!(!win.empty_trash.is_visible());
        nav::go(&win, Location::Trash, true);
        until("the picture again", || in_picture(&win));
        assert!(all_there(&items));
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_failed_delete_leaves_the_item_listed() {
        start_empty();
        let items = ["a.txt", "b.txt"].map(trashed);
        let win = in_trash();
        until("the picture", || in_picture(&win));
        // Nothing in here can be removed now.
        let files = files::home_trash().join("files");
        let lock = |mode| {
            std::fs::set_permissions(&files, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        lock(0o500);

        win.empty_trash.emit_clicked();
        testing::spin();
        let emptyings = Rc::new(Cell::new(0));
        let heard = emptyings.clone();
        edit::on_emptied(&win, move || heard.set(heard.get() + 1));
        testing::button(&testing::question(), "Delete").emit_clicked();
        // None went, so the count never reaches nought: the page must hear that it is over.
        until("the end of the emptying", || {
            emptyings.get() == 1 && title(&win) == "2 items in the Trash" && in_picture(&win)
        });
        let kept = all_there(&items);
        lock(0o700);
        assert!(kept);
        assert_eq!(win.store.n_items(), 2);
        assert!(win.empty_trash.is_sensitive());
        assert!(empty_page(&win).is_none());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn an_empty_trash_says_so_before_and_after_emptying_it() {
        start_empty();
        let win = in_trash();
        until("the empty page", || empty_page(&win).is_some());
        let words = testing::words(&empty_page(&win).unwrap());
        assert_eq!(words, [EMPTY, WAITS]);
        assert!(!win.empty_trash.is_mapped());

        nav::go(&win, Location::Folder(glib::home_dir()), true);
        testing::spin();
        assert!(empty_page(&win).is_none());
        let items = ["a.txt", "b.txt"].map(trashed);
        nav::go(&win, Location::Trash, true);
        until("the picture", || in_picture(&win));
        assert!(empty_page(&win).is_none());

        win.empty_trash.emit_clicked();
        testing::spin();
        testing::button(&testing::question(), "Delete").emit_clicked();
        until("the empty page", || empty_page(&win).is_some());
        assert!(items.iter().all(|it| !it.path.exists()));
        assert_eq!(win.store.n_items(), 0);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_fall_stops_when_the_window_is_hidden_and_follows_reduce_motion() {
        start_empty();
        let items = ["a.txt", "b.txt"].map(trashed);
        let win = in_trash();
        until("the picture", || in_picture(&win));
        let settings = gtk::Settings::default().unwrap();
        settings.set_gtk_enable_animations(true);
        let places = || {
            let stage = stage(&win);
            let pieces = stage.bin.pieces.borrow();
            pieces
                .iter()
                .map(|piece| {
                    let at = stage.bin.held.child_position(&piece.widget);
                    (at.1, piece.widget.opacity())
                })
                .collect::<Vec<_>>()
        };
        let resting = places();
        let until_moved = |resting: &[(f64, f64)]| {
            let context = glib::MainContext::default();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while places()[0].1 >= resting[0].1 && std::time::Instant::now() < end {
                context.iteration(false);
            }
            places()
        };

        // As the job says it, which deletes nothing here.
        emptying(&win, 2);
        assert_eq!(title(&win), "Deleting");
        assert_eq!(stage(&win).body.label(), "Working… 2 items left");
        assert!(!win.empty_trash.is_mapped());
        let moved = until_moved(&resting);
        assert!(moved[0].0 > resting[0].0, "{moved:?}");
        win.window.set_visible(false);
        testing::spin();
        assert!(!stage(&win).bin.falling.get());
        assert!(places().iter().all(|place| place.1 == 0.0));
        win.window.set_visible(true);
        emptied(&win);
        listing::reload(&win);
        until("the picture", || title(&win) == "2 items in the Trash");
        assert_eq!(places(), resting);

        // Reduce motion: they only fade.
        settings.set_gtk_enable_animations(false);
        emptying(&win, 2);
        let moved = until_moved(&resting);
        assert!(moved[0].1 < 1.0, "{moved:?}");
        assert_eq!(moved[0].0, resting[0].0);
        assert!(all_there(&items));
    }
}
