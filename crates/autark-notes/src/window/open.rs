//! Which folder of notes opens, and opening it: the first run, the folder being read, and a folder that cannot be
//! opened. A folder that is not there is never made, unless the command line names it.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

use autark_common::theme::{self, Palette};
use autark_common::{kit, motion};
use gtk::prelude::*;
use gtk::{gio, glib, pango};

use super::frame::Page;
use super::{Notes, display, home};
use crate::colours::{self, Colour};
use crate::config;
use crate::paper::{self, Size};
use crate::state::State as Kept;
use crate::vault::{Note, Vault};

/// How long opening waits for the read before it says that it is reading: a small folder is read by then. The tests
/// wait for their little folders however busy the machine is.
const PATIENCE: Duration = if cfg!(test) {
    Duration::from_secs(20)
} else {
    Duration::from_millis(150)
};
/// While reading, each dot flies this long, and leaves the folder this long after the one before; in seconds.
const FLIGHT: f64 = 0.32;
const APART: f64 = 0.02;
const WARN: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";

#[derive(Default)]
pub(super) struct State {
    /// The folder is read and was there: what writes may.
    ready: Cell<bool>,
    /// Counts the folders asked for, so that a read which is no longer of the last one is dropped.
    asked: Cell<u64>,
    /// Stops the read under way.
    stop: RefCell<Arc<AtomicBool>>,
    /// `None` for `PATIENCE`.
    patience: Cell<Option<Duration>>,
    pages: OnceCell<Pages>,
}

/// The three pages there are while there is no folder to show.
struct Pages {
    stack: gtk::Stack,
    reading: Reading,
    cannot_title: gtk::Label,
    cannot_why: gtk::Label,
}

/// What the read says as it goes.
enum Heard {
    Note(Found),
    Done(io::Result<Option<Vault>>),
}

/// As much of a note as its dot needs, and how many notes there are.
struct Found {
    title: String,
    folder: String,
    colour: Colour,
    links: Vec<String>,
    of: usize,
}

pub(super) fn build(notes: &Rc<Notes>) -> gtk::Widget {
    let stack = gtk::Stack::builder().vexpand(true).build();
    stack.add_css_class("first");
    stack.add_named(&welcome(notes), Some("welcome"));
    let reading = Reading::new(notes);
    stack.add_named(&reading.page, Some("reading"));
    let (cannot, cannot_title, cannot_why) = cannot(notes);
    stack.add_named(&cannot, Some("cannot"));
    let pages = Pages {
        stack: stack.clone(),
        reading,
        cannot_title,
        cannot_why,
    };
    // Built once, with the window.
    let _ = notes.opening.pages.set(pages);
    stack.upcast()
}

/// Shows the first run, the reading or the missing folder. There is none to show once a folder is read.
pub(super) fn show(notes: &Rc<Notes>, page: &Page) -> bool {
    let Some(pages) = notes.opening.pages.get().filter(|_| !notes.ready()) else {
        return false;
    };
    pages.stack.set_visible_child_name(match page {
        Page::Welcome => "welcome",
        Page::Reading => "reading",
        _ => "cannot",
    });
    true
}

/// Where the folder of notes came from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    /// The command line.
    Argument,
    /// `vault` in notes.toml.
    Config,
    /// The last one opened.
    Remembered,
    /// `~/Notes`.
    Default,
}

/// The window, on the folder `arg` names, else `vault` in notes.toml, the last one opened, or `~/Notes`.
pub(crate) fn open(app: &gtk::Application, arg: Option<PathBuf>) -> Rc<Notes> {
    let (root, source) = vault_root(arg);
    if source == Source::Argument {
        make(&root);
    }
    // Nothing is written for a folder that is not there.
    if root.is_dir() {
        config::remember_vault(&root);
    }
    Notes::new(app, &root)
}

fn make(root: &Path) {
    if let Err(err) = std::fs::create_dir_all(root) {
        eprintln!("notes: {}: {err}", root.display());
    }
}

/// Where notes go when nothing says otherwise.
fn usual() -> PathBuf {
    config::home().join("Notes")
}

/// Nothing is at `root`, nothing says where the notes are, and `root` is where they would go then.
fn first_run(root: &Path) -> bool {
    root.symlink_metadata().is_err() && vault_root(None) == (root.to_owned(), Source::Default)
}

fn vault_root(arg: Option<PathBuf>) -> (PathBuf, Source) {
    let set: config::Notes = autark_common::config::load("notes");
    pick(
        arg,
        set.vault.as_deref().map(config::expand),
        config::last_vault(),
        &config::home(),
    )
}

fn pick(
    arg: Option<PathBuf>,
    configured: Option<PathBuf>,
    remembered: Option<PathBuf>,
    home: &Path,
) -> (PathBuf, Source) {
    let (root, source) = arg
        .map(|root| (root, Source::Argument))
        .or_else(|| configured.map(|root| (root, Source::Config)))
        .or_else(|| remembered.map(|root| (root, Source::Remembered)))
        .unwrap_or_else(|| (home.join("Notes"), Source::Default));
    (std::path::absolute(&root).unwrap_or(root), source)
}

impl Notes {
    /// Opens the folder the window was made on.
    pub(super) fn start(self: &Rc<Self>) {
        self.load(self.root());
    }

    /// Which folder this is, counting from the first: what was read for an earlier one is not this one's.
    pub(super) fn asked(&self) -> u64 {
        self.opening.asked.get()
    }

    /// Whether the folder is read and was there, so that it can be written in.
    pub(super) fn ready(&self) -> bool {
        self.opening.ready.get()
    }

    /// Leaves this folder for the one at `root`, once the open note is written: if it can't be, this one stays.
    pub fn set_vault(self: &Rc<Self>, root: &Path) {
        if !self.save() {
            return;
        }
        self.drop_fresh("");
        if root.is_dir() {
            config::remember_vault(root);
        }
        self.load(root.to_owned());
    }

    /// A folder the command line names while Notes runs: made if it isn't there, as at the start.
    pub fn open_named(self: &Rc<Self>, root: &Path) {
        // Open already: a drive pulled from under it is not stood in for by a new folder.
        if root == self.root() && self.ready() {
            return;
        }
        make(root);
        self.set_vault(root);
    }

    /// "Use ~/Notes" on the first run: the one folder that is made on a press.
    fn use_usual(self: &Rc<Self>) {
        let root = usual();
        match std::fs::create_dir_all(&root) {
            Ok(()) => self.set_vault(&root),
            Err(err) => self.cannot_open(&root, Some(&err)),
        }
    }

    pub(super) fn choose_vault(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder()
            .title("Open a folder of notes")
            .modal(true)
            .build();
        dialog.set_initial_folder(Some(&gio::File::for_path(&self.vault.borrow().root)));
        let weak = Rc::downgrade(self);
        dialog.select_folder(Some(&self.window), gio::Cancellable::NONE, move |result| {
            let (Some(notes), Ok(folder)) = (weak.upgrade(), result) else {
                return;
            };
            if let Some(path) = folder.path() {
                notes.set_vault(&path);
            }
        });
    }

    /// Reads `root` off this thread. A folder read within a moment is shown at once; a longer one says how far it is.
    fn load(self: &Rc<Self>, root: PathBuf) {
        self.leave(&root);
        if !root.is_dir() {
            if first_run(&root) {
                self.go(Page::Welcome);
            } else {
                self.cannot_open(&root, std::fs::read_dir(&root).err().as_ref());
            }
            return;
        }
        let asked = self.opening.asked.get();
        let stop = self.opening.stop.borrow().clone();
        let (say, heard) = mpsc::channel();
        let at = root.clone();
        std::thread::spawn(move || {
            let read = Vault::read(&at, &stop, |folders, note, of| {
                // With nobody left to hear it, the read is stopped by then.
                let _ = say.send(Heard::Note(Found::new(folders, note, of)));
            });
            let _ = say.send(Heard::Done(read));
        });
        let until = Instant::now() + self.opening.patience.get().unwrap_or(PATIENCE);
        let mut early = Vec::new();
        while Instant::now() < until {
            match heard.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Heard::Note(found)) => early.push(found),
                Ok(Heard::Done(read)) => return self.take_in(asked, &root, read),
                Err(_) => break,
            }
        }
        if let Some(pages) = self.opening.pages.get() {
            pages.reading.begin(&root);
            for found in early {
                pages.reading.add(found);
            }
            pages.reading.tell();
        }
        self.go(Page::Reading);
        self.listen(asked, root, heard);
    }

    /// Puts away the folder there was, if any, for the one at `root`, of which nothing is read yet.
    fn leave(self: &Rc<Self>, root: &Path) {
        // The read under way is not wanted any more.
        self.opening
            .stop
            .replace(Arc::default())
            .store(true, Ordering::Relaxed);
        self.opening.asked.set(self.opening.asked.get() + 1);
        self.opening.ready.set(false);
        self.monitors.replace(Vec::new());
        *self.vault.borrow_mut() = Vault::empty(root);
        *self.state.borrow_mut() = Kept::default();
        self.folder.replace(None);
        self.tag.replace(None);
        self.current.replace(None);
        self.fresh.replace(None);
        self.tabs.replace(Vec::new());
        self.tab.set(0);
        self.frame.search.set_text("");
        self.sidebar.vault_label.set_label(&display(root));
        self.refresh_sidebar();
        self.refresh_list();
        self.refresh_tabs();
        // A card about the last folder says nothing of this one.
        if self.save_error.take().is_some() {
            self.hide_failed();
        }
    }

    /// Hears the read out, a frame at a time.
    fn listen(self: &Rc<Self>, asked: u64, root: PathBuf, heard: mpsc::Receiver<Heard>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(notes) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let Some(pages) = notes.opening.pages.get() else {
                return glib::ControlFlow::Break;
            };
            if notes.opening.asked.get() != asked {
                return glib::ControlFlow::Break;
            }
            loop {
                let read = match heard.try_recv() {
                    Ok(Heard::Note(found)) => {
                        pages.reading.add(found);
                        continue;
                    }
                    Ok(Heard::Done(read)) => read,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => Err(io::Error::other("the reading stopped")),
                };
                notes.take_in(asked, &root, read);
                return glib::ControlFlow::Break;
            }
            pages.reading.tell();
            glib::ControlFlow::Continue
        });
    }

    /// Takes the folder as read, if it is still the one asked for, and lands on Home.
    fn take_in(self: &Rc<Self>, asked: u64, root: &Path, read: io::Result<Option<Vault>>) {
        if asked != self.opening.asked.get() {
            return;
        }
        let vault = match read {
            // A folder that went while it was read is half a folder, whatever was got of it.
            Ok(Some(vault)) if root.is_dir() => vault,
            Ok(_) => return self.cannot_open(root, std::fs::read_dir(root).err().as_ref()),
            Err(err) => return self.cannot_open(root, Some(&err)),
        };
        *self.vault.borrow_mut() = vault;
        *self.state.borrow_mut() = Kept::load(root);
        self.opening.ready.set(true);
        self.watch();
        self.refresh_sidebar();
        let tabs: Vec<String> = self
            .state
            .borrow()
            .tabs
            .iter()
            .filter(|path| self.vault.borrow().get(path).is_some())
            .cloned()
            .collect();
        self.tabs.replace(tabs);
        home::land(self);
    }

    fn cannot_open(self: &Rc<Self>, root: &Path, err: Option<&io::Error>) {
        if let Some(pages) = self.opening.pages.get() {
            pages
                .cannot_title
                .set_label(&format!("Couldn’t open {}", display(root)));
            pages.cannot_why.set_label(&why(err));
        }
        self.go(Page::CannotOpen);
    }
}

/// Why a folder could not be opened, in the card's words.
fn why(err: Option<&io::Error>) -> String {
    let reason = match err.map(|err| (err.kind(), err)) {
        None | Some((io::ErrorKind::NotFound, _)) => {
            "The folder isn’t there. It may have been moved, or its drive is not plugged in."
                .to_owned()
        }
        Some((io::ErrorKind::NotADirectory, _)) => "It is not a folder.".to_owned(),
        Some((io::ErrorKind::PermissionDenied, _)) => "You are not allowed to read it.".to_owned(),
        Some((_, err)) => format!("It couldn’t be read: {err}."),
    };
    format!("{reason} Nothing was made in its place.")
}

/// A picture that fills the page.
fn filling() -> gtk::Overlay {
    let picture = kit::picture(-1);
    picture.add_css_class("filling");
    picture.set_vexpand(true);
    picture.set_hexpand(true);
    picture
}

fn drawing() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .can_target(false)
        .build();
    theme::redraw_on_change(&area);
    area
}

/// A page's words: centred lines of one class.
fn words(text: &str, class: &str, width: i32) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .max_width_chars(1)
        .width_request(width)
        .halign(gtk::Align::Center)
        .build();
    label.add_css_class(class);
    label
}

/// The two ways on from a page: the usual one, and a folder of one's own.
fn ways(usual: &gtk::Button) -> gtk::Box {
    usual.add_css_class("primary");
    let other = gtk::Button::with_label("Open a folder of notes…");
    other.add_css_class("first-other");
    other.set_action_name(Some("win.open-vault"));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_halign(gtk::Align::Center);
    row.set_margin_top(12);
    row.append(usual);
    row.append(&other);
    row
}

fn column(top: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Start)
        .margin_top(top)
        .build()
}

/// Four notes as paper, joined by their links: a picture, not the person's notes.
fn samples() -> Vault {
    let now = chrono::Local::now();
    let today = |hour, minute| {
        now.date_naive()
            .and_hms_opt(hour, minute, 0)
            .and_then(|time| time.and_local_timezone(chrono::Local).earliest())
            .map_or_else(SystemTime::now, SystemTime::from)
    };
    let ago = |days: u64| SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    let note = |title: &str, folder: &str, modified, text: &str| {
        Note::new(
            format!("{title}.md"),
            title.to_owned(),
            folder.to_owned(),
            modified,
            text.to_owned(),
        )
    };
    Vault {
        root: PathBuf::new(),
        notes: vec![
            note(
                "Kitchen garden",
                "Garden",
                today(20, 11),
                "Four raised beds behind the shed, sun from nine to four.\n\n- [x] Turn the Compost\n- [ ] Stake the Tomatoes\n",
            ),
            note(
                "Shopping",
                "",
                today(17, 5),
                "- [ ] Twine\n- [x] Hose clip\n- [ ] Cedar boards\n- [ ] Basil seeds\n",
            ),
            note(
                "Camiguin",
                "Trips",
                ago(4),
                "Boat at six. Two nights by the old church.\n\n- [x] Book the room\n- [ ] Pack the small tent\n",
            ),
            note(
                "Tomatoes",
                "Garden",
                ago(3),
                "Two seasons of notes. Stake early, pinch out in July.\n\n- Bed 1, by the wall\n",
            ),
        ],
        folders: ["Garden", "Home", "Reading", "Trips"]
            .map(str::to_owned)
            .to_vec(),
    }
}

fn welcome(notes: &Rc<Notes>) -> gtk::Overlay {
    use gtk::Align::{End, Start};
    let page = filling();
    let links = drawing();
    links.set_draw_func(|_, cr, width, height| {
        // As drawn on 1224 × 700; each end stays with the card in its corner.
        let (width, height) = (f64::from(width), f64::from(height));
        let at = |(x, y): (f64, f64)| {
            (
                if x < 612.0 { x } else { width - (1224.0 - x) },
                if y < 350.0 { y } else { height - (700.0 - y) },
            )
        };
        theme::set_source(cr, &theme::look().palette.accent, 0.6);
        cr.set_line_width(2.0);
        for [from, one, two, to] in [
            [(268., 154.), (480., 60.), (700., 40.), (946., 128.)],
            [(196., 236.), (150., 300.), (190., 360.), (226., 424.)],
            [(1040., 224.), (1090., 300.), (1050., 370.), (1000., 440.)],
            [(334., 520.), (500., 620.), (720., 640.), (890., 540.)],
        ] {
            let ((x, y), (ax, ay), (bx, by), (cx, cy)) = (at(from), at(one), at(two), at(to));
            cr.move_to(x, y);
            cr.curve_to(ax, ay, bx, by, cx, cy);
            let _ = cr.stroke();
        }
    });
    page.add_overlay(&links);
    let samples = samples();
    // Each card in its corner, this far in from the side and the top or bottom.
    let spots = [
        (Start, Start, 83, 71),
        (Start, End, 149, 111),
        (End, Start, 93, 59),
        (End, End, 149, 95),
    ];
    for (note, (halign, valign, side, end)) in samples.notes.iter().zip(spots) {
        let card = paper::card(&samples, note, Size::Card, false);
        card.set_halign(halign);
        card.set_valign(valign);
        card.set_margin_start(if halign == Start { side } else { 0 });
        card.set_margin_end(if halign == End { side } else { 0 });
        card.set_margin_top(if valign == Start { end } else { 0 });
        card.set_margin_bottom(if valign == End { end } else { 0 });
        card.set_can_target(false);
        card.set_focusable(false);
        card.update_state(&[gtk::accessible::State::Hidden(true)]);
        page.add_overlay(&card);
    }
    let middle = column(151);
    // By its name, as the dock has it: this GTK reads no SVG from bytes, and the package installs the icon.
    let icon = gtk::Image::from_icon_name("autark-notes");
    icon.set_pixel_size(72);
    middle.append(&icon);
    let title = words("Where should your notes live?", "first-title", 500);
    title.set_margin_top(16);
    middle.append(&title);
    middle.append(&words(
        "Each one is a plain Markdown file in a folder you choose. A folder from Obsidian opens unchanged.",
        "first-hint",
        500,
    ));
    let yes = gtk::Button::with_label(&format!("Use {}", display(&usual())));
    let weak = Rc::downgrade(notes);
    yes.connect_clicked(move |_| {
        if let Some(notes) = weak.upgrade() {
            notes.use_usual();
        }
    });
    middle.append(&ways(&yes));
    page.add_overlay(&middle);
    page
}

fn cannot(notes: &Rc<Notes>) -> (gtk::Box, gtk::Label, gtk::Label) {
    let picture = kit::picture(440);
    picture.set_valign(gtk::Align::Start);
    picture.set_hexpand(true);
    let art = drawing();
    art.set_content_width(176);
    art.set_content_height(132);
    art.set_halign(gtk::Align::Center);
    art.set_draw_func(|_, cr, width, _| {
        let look = theme::look();
        let palette = &look.palette;
        draw_folder(cr, (0.0, 0.0), f64::from(width), palette, true);
        // The warning, in the middle of where the folder was.
        let (x, y) = (88.0, 70.0);
        cr.new_path();
        cr.arc(x, y, 21.0, 0.0, TAU);
        theme::set_source(cr, &palette.card, 1.0);
        let _ = cr.fill_preserve();
        theme::set_source(cr, &palette.danger, 1.0);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        let _ = cr.save();
        cr.translate(x - 12.0, y - 12.0);
        kit::stroke(cr, WARN, 24.0);
        let _ = cr.restore();
    });
    let title = words("", "first-title", 560);
    title.set_margin_top(36);
    let why = words("", "first-hint", 560);
    let again = gtk::Button::with_label("Try again");
    let weak = Rc::downgrade(notes);
    again.connect_clicked(move |_| {
        if let Some(notes) = weak.upgrade() {
            notes.set_vault(&notes.root());
        }
    });
    let middle = column(59);
    middle.append(&art);
    middle.append(&title);
    middle.append(&why);
    middle.append(&ways(&again));
    picture.add_overlay(&middle);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("gone");
    picture.set_margin_start(20);
    picture.set_margin_end(20);
    picture.set_margin_top(20);
    page.append(&picture);
    (page, title, why)
}

/// The folder being read: notes leave it and find their places, with how far the reading is under them.
struct Reading {
    page: gtk::Overlay,
    flight: Rc<RefCell<Flight>>,
    began: Rc<Cell<Instant>>,
    area: gtk::DrawingArea,
    title: gtk::Label,
    bar: gtk::ProgressBar,
    count: gtk::Label,
}

impl Reading {
    fn new(notes: &Rc<Notes>) -> Self {
        let page = filling();
        let flight: Rc<RefCell<Flight>> = Rc::default();
        let began = Rc::new(Cell::new(Instant::now()));
        let area = drawing();
        let (drawn, since) = (flight.clone(), began.clone());
        area.set_draw_func(move |_, cr, width, height| {
            // With motion off each dot is in its place at once.
            let time = if motion::enabled() {
                since.get().elapsed().as_secs_f64()
            } else {
                f64::INFINITY
            };
            let size = (f64::from(width), f64::from(height));
            drawn.borrow().draw(cr, size, time, &theme::look().palette);
        });
        let title = words("", "first-title", 500);
        let bar = gtk::ProgressBar::new();
        bar.set_size_request(320, -1);
        bar.set_halign(gtk::Align::Center);
        let count = words("", "first-hint", 500);
        let under = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .margin_bottom(89)
            .build();
        under.append(&title);
        under.append(&bar);
        under.append(&count);
        page.add_overlay(&area);
        page.add_overlay(&under);
        let weak = Rc::downgrade(notes);
        // Only while the page is up, and only while there is reading to do.
        kit::animate(&area, move |_| {
            weak.upgrade().is_some_and(|notes| !notes.ready())
        });
        Self {
            page,
            flight,
            began,
            area,
            title,
            bar,
            count,
        }
    }

    fn begin(&self, root: &Path) {
        self.flight.replace(Flight::default());
        self.began.set(Instant::now());
        self.title.set_label(&format!("Reading {}", display(root)));
    }

    fn add(&self, found: Found) {
        let now = self.began.get().elapsed().as_secs_f64();
        self.flight.borrow_mut().add(found, now);
    }

    /// Says how far the reading is.
    fn tell(&self) {
        let flight = self.flight.borrow();
        let (read, of) = (flight.dots.len(), flight.of);
        self.bar.set_fraction(read as f64 / of.max(1) as f64);
        let s = if of == 1 { "" } else { "s" };
        // Nothing is known until the first note is read.
        self.count.set_visible(of > 0);
        self.count.set_label(&format!("{read} of {of} note{s}"));
        self.area.queue_draw();
    }
}

impl Found {
    fn new(folders: &[String], note: &Note, of: usize) -> Self {
        Self {
            title: note.title.clone(),
            folder: note.folder.clone(),
            colour: colours::of(folders, &note.folder),
            links: note.links.clone(),
            of,
        }
    }
}

/// The dots of the notes read so far. A dot's last place is not known before every link is, so each goes to its
/// folder's part of the page; the map of Home settles them after.
#[derive(Default)]
struct Flight {
    dots: Vec<Dot>,
    /// The outermost folders as met, with how many dots each has.
    grounds: Vec<(String, usize)>,
    /// A note's name, in lower case, and its dot; and the dots that link to a name not read yet.
    names: HashMap<String, usize>,
    wanted: HashMap<String, Vec<usize>>,
    /// Links with both ends read.
    links: Vec<(usize, usize)>,
    of: usize,
}

struct Dot {
    /// Which folder's part of the page, and which place there.
    ground: usize,
    nth: usize,
    colour: Colour,
    /// Seconds into the reading when it leaves the folder.
    leaves: f64,
}

impl Flight {
    fn add(&mut self, found: Found, now: f64) {
        let at = self.dots.len();
        let outer = found.folder.split('/').next().unwrap_or_default();
        let ground = match self.grounds.iter().position(|(name, _)| name == outer) {
            Some(ground) => ground,
            None => {
                self.grounds.push((outer.to_owned(), 0));
                self.grounds.len() - 1
            }
        };
        let nth = self.grounds[ground].1;
        self.grounds[ground].1 += 1;
        let leaves = self
            .dots
            .last()
            .map_or(now, |before| (before.leaves + APART).max(now));
        self.dots.push(Dot {
            ground,
            nth,
            colour: found.colour,
            leaves,
        });
        self.of = found.of;
        let name = found.title.to_lowercase();
        for other in self.wanted.remove(&name).unwrap_or_default() {
            self.links.push((other, at));
        }
        self.names.entry(name).or_insert(at);
        for link in found.links {
            // By its name alone: near enough for a picture of the reading.
            let name = link.rsplit('/').next().unwrap_or_default().to_lowercase();
            match self.names.get(&name) {
                Some(&other) if other != at => self.links.push((other, at)),
                Some(_) => {}
                None => self.wanted.entry(name).or_default().push(at),
            }
        }
    }

    /// Where dot `at` is `time` seconds into the reading, on a page of `size`, and how much of its way it has come;
    /// nothing before it has left.
    fn place(&self, at: usize, time: f64, size: (f64, f64)) -> Option<((f64, f64), f64)> {
        let dot = &self.dots[at];
        if time < dot.leaves {
            return None;
        }
        let way = ((time - dot.leaves) / FLIGHT).min(1.0);
        let eased = 1.0 - (1.0 - way).powi(3);
        // As drawn on 1008 × 700: the folder's mouth, and the folders' parts about the middle of the map.
        let from = (178.0, 255.0);
        let turn = |n: usize| n as f64 * 2.399_963;
        let ground = match dot.ground {
            0 => (655.0, 260.0),
            n => (655.0 + 200.0 * turn(n).cos(), 260.0 + 125.0 * turn(n).sin()),
        };
        let apart = (110.0 / (self.of as f64 / 4.0).max(1.0).sqrt()).clamp(4.0, 26.0);
        let out = apart * (dot.nth as f64 + 0.5).sqrt();
        let to = (
            ground.0 + out * turn(dot.nth).cos(),
            ground.1 + out * turn(dot.nth).sin(),
        );
        let x = (from.0 + (to.0 - from.0) * eased) * size.0 / 1008.0;
        let y = (from.1 + (to.1 - from.1) * eased) * size.1 / 700.0;
        Some(((x, y), way))
    }

    fn draw(&self, cr: &gtk::cairo::Context, size: (f64, f64), time: f64, palette: &Palette) {
        let corner = (90.0 * size.0 / 1008.0, 220.0 * size.1 / 700.0);
        draw_folder(cr, corner, 176.0, palette, false);
        let places: Vec<_> = (0..self.dots.len())
            .map(|at| self.place(at, time, size))
            .collect();
        theme::set_source(cr, &palette.text2, 0.35);
        cr.set_line_width(1.4);
        for &(a, b) in &self.links {
            // A link shows once both its notes are in their places.
            if let (Some((one, 1.0..)), Some((other, 1.0..))) = (places[a], places[b]) {
                cr.move_to(one.0, one.1);
                cr.line_to(other.0, other.1);
            }
        }
        let _ = cr.stroke();
        let radius = if self.of > 200 { 3.5 } else { 7.0 };
        for (dot, place) in self.dots.iter().zip(places) {
            let Some(((x, y), _)) = place else { continue };
            kit::disc(cr, x, y, radius + 2.0, &palette.bubble_line);
            kit::disc(cr, x, y, radius, dot.colour.dot()(palette));
        }
    }
}

/// The folder of the design, `width` wide with its corner at `corner`; with `gone`, only where it was, dashed in red.
fn draw_folder(
    cr: &gtk::cairo::Context,
    corner: (f64, f64),
    width: f64,
    palette: &Palette,
    gone: bool,
) {
    let scale = width / 88.0;
    let slab = |x: f64, y: f64, w: f64, h: f64, r: f64, colour: &str| {
        cr.new_path();
        cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
        cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
        cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
        cr.arc(x + r, y + r, r, PI, PI + FRAC_PI_2);
        cr.close_path();
        theme::set_source(cr, colour, 1.0);
        let _ = cr.fill();
    };
    let _ = cr.save();
    cr.translate(corner.0, corner.1);
    cr.scale(scale, scale);
    // The back, with its tab.
    cr.new_path();
    cr.arc(6.0, 8.0, 6.0, PI, PI + FRAC_PI_2);
    cr.line_to(28.0, 2.0);
    cr.line_to(36.0, 9.0);
    cr.arc(82.0, 15.0, 6.0, -FRAC_PI_2, 0.0);
    cr.arc(82.0, 58.0, 6.0, 0.0, FRAC_PI_2);
    cr.arc(6.0, 58.0, 6.0, FRAC_PI_2, PI);
    cr.close_path();
    if gone {
        theme::set_source(cr, &palette.danger, 1.0);
        cr.set_line_width(2.0 / scale);
        cr.set_dash(&[6.0 / scale, 7.0 / scale], 0.0);
        let _ = cr.stroke();
    } else {
        theme::set_source(cr, &palette.folder_back, 1.0);
        let _ = cr.fill();
        slab(9.0, 13.0, 66.0, 34.0, 3.0, &palette.paper);
        slab(16.0, 19.0, 30.0, 2.6, 1.3, &palette.paper_line);
        slab(0.0, 27.0, 88.0, 37.0, 6.0, &palette.folder_front);
        cr.move_to(6.0, 27.8);
        cr.line_to(82.0, 27.8);
        theme::set_source(cr, &palette.folder_edge, 1.0);
        cr.set_line_width(1.4 / scale);
        let _ = cr.stroke();
    }
    let _ = cr.restore();
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;

    /// The sandbox's made-up HOME. These tests make and remove `~/Notes`: never anyone's real one.
    fn sandbox() -> PathBuf {
        let home = config::home();
        assert_eq!(
            home,
            Path::new("/tmp/home"),
            "run it in tests/look/notes.sh"
        );
        home
    }

    fn remembered(home: &Path) -> bool {
        home.join(".local/state/autark/notes-vault").exists()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_remembered_folder_that_is_missing_is_not_made_and_not_swapped_for_another() {
        let home = sandbox();
        let missing = home.join("Drive/Notes");
        config::remember_vault(&missing);
        // `~/Notes` is there, so that falling back to it would show.
        std::fs::create_dir_all(home.join("Notes")).unwrap();
        std::fs::write(home.join("Notes/Other.md"), "other").unwrap();
        let app = app();
        let notes = open(&app, None);
        settle();
        assert!(!home.join("Drive").exists(), "the missing folder was made");
        assert_eq!(notes.root(), missing);
        assert_eq!(config::last_vault(), Some(missing));
        // Nothing to write into it, or into the other.
        notes.new_note();
        notes.follow("Elsewhere", false);
        assert!(notes.save());
        settle();
        assert!(!home.join("Drive").exists());
        let left: Vec<_> = std::fs::read_dir(home.join("Notes"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["Other.md"]);
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_configured_folder_that_is_missing_is_not_made_and_nothing_is_written_for_it() {
        let home = sandbox();
        std::fs::create_dir_all(home.join(".config/autark")).unwrap();
        std::fs::write(
            home.join(".config/autark/notes.toml"),
            "vault = \"~/Drive/Notes\"\n",
        )
        .unwrap();
        let app = app();
        let notes = open(&app, None);
        settle();
        notes.new_note();
        settle();
        assert!(!home.join("Drive").exists(), "the missing folder was made");
        assert!(
            !remembered(&home),
            "a folder that is not there was remembered"
        );
        assert_eq!(notes.root(), home.join("Drive/Notes"));
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_first_run_makes_nothing_until_it_is_asked_to() {
        let home = sandbox();
        let _ = std::fs::remove_dir_all(home.join("Notes"));
        let app = app();
        let notes = open(&app, None);
        settle();
        notes.new_note();
        settle();
        assert!(!home.join("Notes").exists(), "`~/Notes` was made");
        assert!(!remembered(&home));
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_welcome_page_shows_the_apps_icon() {
        fn icons(widget: &gtk::Widget, found: &mut Vec<String>) {
            if let Some(image) = widget.downcast_ref::<gtk::Image>()
                && let Some(name) = image.icon_name()
            {
                found.push(name.into());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                icons(&widget, found);
                child = widget.next_sibling();
            }
        }
        let home = sandbox();
        let _ = std::fs::remove_dir_all(home.join("Notes"));
        let app = app();
        let notes = open(&app, None);
        settle();
        let mut found = Vec::new();
        icons(notes.window.upcast_ref(), &mut found);
        assert!(found.contains(&"autark-notes".to_owned()), "{found:?}");
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_named_on_the_command_line_is_made() {
        let home = sandbox();
        let named = home.join("New/Notes");
        let app = app();
        let notes = open(&app, Some(named.clone()));
        settle();
        assert!(named.is_dir());
        assert_eq!(notes.root(), named);
        assert_eq!(config::last_vault(), Some(named));
    }

    /// The page on screen: one of the three while there is no folder, else the window's own.
    fn page(notes: &Notes) -> String {
        let name = notes.stack.visible_child_name().unwrap();
        if name != "open" {
            return name.into();
        }
        let pages = notes.opening.pages.get().unwrap();
        pages.stack.visible_child_name().unwrap().into()
    }

    /// Runs the window until `done`.
    fn until(done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "waited too long");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Every file under `dir` and what it holds.
    fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(files(&path));
                found.push((path, Vec::new()));
            } else {
                let holds = std::fs::read(&path).unwrap();
                found.push((path, holds));
            }
        }
        found.sort();
        found
    }

    fn press(widget: &gtk::Widget, label: &str) -> bool {
        if let Some(button) = widget.downcast_ref::<gtk::Button>()
            && button.label().as_deref() == Some(label)
            && button.is_mapped()
        {
            button.emit_clicked();
            return true;
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if press(&widget, label) {
                return true;
            }
            child = widget.next_sibling();
        }
        false
    }

    /// A window on a little folder of its own, which reads the next one only as the test lets it.
    fn held(app: &gtk::Application, name: &str) -> Rc<Notes> {
        let notes = notes(app, &vault(name, &[("Start.md", "start")]));
        notes.opening.patience.set(Some(Duration::ZERO));
        notes
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn while_a_folder_is_read_nothing_is_written_and_nothing_of_it_is_forgotten() {
        sandbox();
        let app = app();
        let notes = held(&app, "open-held-before");
        let root = vault("open-held", &[("A.md", "a"), ("B.md", "b")]);
        std::fs::create_dir(root.join(".autark-notes")).unwrap();
        let state = "pinned = [\"A.md\"]\nopen = \"B.md\"\n";
        std::fs::write(root.join(".autark-notes/state.toml"), state).unwrap();
        let before = files(&root);

        notes.set_vault(&root);
        assert!(!notes.ready());
        assert_eq!(page(&notes), "reading");
        notes.new_note();
        notes.follow("Followed", false);
        notes.toggle_pin("A.md");
        notes.trash("A.md");
        notes.open("A.md");
        notes.rescan();
        assert!(notes.save());
        notes.go(Page::Home);
        notes.go(Page::Graph);
        assert_eq!(page(&notes), "reading", "left the reading for a page");
        assert_eq!(files(&root), before);

        until(|| notes.ready());
        assert_eq!(page(&notes), "home");
        assert!(notes.state.borrow().is_pinned("A.md"));
        assert_eq!(current(&notes).as_deref(), Some("B.md"));
        assert_eq!(notes.vault.borrow().notes.len(), 2);
        assert_eq!(files(&root), before);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_newer_read_takes_the_place_of_the_older_and_a_late_one_is_dropped() {
        sandbox();
        let app = app();
        let notes = held(&app, "open-newer-before");
        let first = vault("open-first", &[("First.md", "1")]);
        let second = vault("open-second", &[("Second.md", "2")]);
        notes.set_vault(&first);
        let asked = notes.opening.asked.get();
        notes.set_vault(&second);
        until(|| notes.ready());
        let shows = || {
            assert_eq!(notes.root(), second);
            let vault = notes.vault.borrow();
            let paths: Vec<_> = vault.notes.iter().map(|note| &note.path).collect();
            assert_eq!(paths, ["Second.md"]);
        };
        shows();
        notes.take_in(asked, &first, Ok(Some(Vault::scan(&first))));
        settle();
        shows();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn changing_folder_writes_the_open_note_first_and_stays_if_it_cannot() {
        use std::os::unix::fs::PermissionsExt;
        sandbox();
        let app = app();
        let first = vault("open-leave", &[("A.md", "a")]);
        let second = vault("open-arrive", &[("B.md", "b")]);
        let notes = notes(&app, &first);
        notes.open("A.md");
        typed(&notes, " typed");
        let text = notes.editor.text();
        let shut = |mode| {
            std::fs::set_permissions(&first, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        shut(0o555);
        notes.set_vault(&second);
        assert_eq!(notes.root(), first);
        assert_eq!(current(&notes).as_deref(), Some("A.md"));
        assert_eq!(notes.editor.text(), text);
        shut(0o755);
        notes.set_vault(&second);
        assert_eq!(notes.root(), second);
        assert_eq!(std::fs::read_to_string(first.join("A.md")).unwrap(), text);
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_that_goes_while_it_is_read_is_not_taken_in() {
        sandbox();
        let app = app();
        let notes = held(&app, "open-goes-before");
        let root = vault("open-goes", &[("A.md", "a")]);
        notes.set_vault(&root);
        std::fs::remove_dir_all(&root).unwrap();
        until(|| page(&notes) == "cannot");
        assert!(!notes.ready());
        notes.new_note();
        settle();
        assert!(!root.exists());
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_missing_folder_opens_on_try_again_once_it_is_back() {
        sandbox();
        let app = app();
        let root = vault("open-back", &[("A.md", "a")]);
        let away = root.with_extension("away");
        std::fs::rename(&root, &away).unwrap();
        let notes = notes(&app, &root);
        notes.window.present();
        settle();
        assert_eq!(page(&notes), "cannot");
        assert!(press(notes.window.upcast_ref(), "Try again"));
        assert_eq!(page(&notes), "cannot");
        assert!(!root.exists());
        std::fs::rename(&away, &root).unwrap();
        assert!(press(notes.window.upcast_ref(), "Try again"));
        assert_eq!(page(&notes), "home");
        assert_eq!(notes.vault.borrow().notes.len(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_first_run_asks_alone_and_use_notes_makes_the_folder() {
        let home = sandbox();
        let _ = std::fs::remove_dir_all(home.join("Notes"));
        let app = app();
        let notes = open(&app, None);
        notes.window.present();
        settle();
        assert_eq!(page(&notes), "welcome");
        assert!(!notes.sidebar.pane.is_visible());
        assert!(!notes.frame.search.is_mapped());
        assert!(press(notes.window.upcast_ref(), "Use ~/Notes"));
        settle();
        assert!(home.join("Notes").is_dir());
        assert_eq!(config::last_vault(), Some(home.join("Notes")));
        assert_eq!(page(&notes), "home");
        assert!(notes.sidebar.pane.is_visible());
        assert!(notes.frame.search.is_mapped());
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_named_to_a_running_notes_is_made() {
        let home = sandbox();
        let app = app();
        let notes = notes(&app, &vault("open-running", &[("A.md", "a")]));
        let named = home.join("Fresh");
        notes.open_named(&named);
        assert!(named.is_dir());
        assert_eq!(notes.root(), named);
        assert!(notes.ready());
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_open_folder_named_again_is_not_made_anew_and_is_read_once_it_is_back() {
        sandbox();
        let app = app();
        let root = vault("open-again", &[("A.md", "a")]);
        let away = root.with_extension("away");
        let open = notes(&app, &root);
        std::fs::rename(&root, &away).unwrap();
        // Its drive pulled: what is on screen stays, and nothing takes the folder's place.
        open.open_named(&root);
        assert!(!root.exists());
        let waiting = notes(&app, &root);
        assert!(!waiting.ready());
        std::fs::rename(&away, &root).unwrap();
        waiting.open_named(&root);
        assert!(waiting.ready());
        assert_eq!(waiting.vault.borrow().notes.len(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn dots_leave_one_after_another_and_a_link_waits_for_both_its_ends() {
        let found = |title: &str, links: &[&str]| Found {
            title: title.to_owned(),
            folder: "Garden".to_owned(),
            colour: Colour::Green,
            links: links.iter().map(|link| (*link).to_owned()).collect(),
            of: 3,
        };
        let mut flight = Flight::default();
        flight.add(found("Beds", &["Plans/Compost"]), 0.0);
        assert!(flight.links.is_empty());
        flight.add(found("Compost", &[]), 0.0);
        flight.add(found("Tap", &["beds"]), 1.0);
        assert_eq!(flight.links, [(0, 1), (0, 2)]);
        let leaves: Vec<f64> = flight.dots.iter().map(|dot| dot.leaves).collect();
        assert_eq!(leaves, [0.0, APART, 1.0]);
        let size = (1008.0, 700.0);
        assert!(flight.place(1, 0.01, size).is_none());
        let way = |at, time| flight.place(at, time, size).unwrap().1;
        assert!(way(0, 0.16) < 1.0);
        assert_eq!(way(0, FLIGHT), 1.0);
    }

    #[test]
    fn the_folder_is_the_one_given_then_the_set_one_then_the_last_and_says_which() {
        let home = Path::new("/home/ada");
        let [arg, set, last] = ["/a", "/b", "/c"].map(PathBuf::from);
        assert_eq!(
            pick(
                Some(arg.clone()),
                Some(set.clone()),
                Some(last.clone()),
                home
            ),
            (arg, Source::Argument)
        );
        assert_eq!(
            pick(None, Some(set.clone()), Some(last.clone()), home),
            (set, Source::Config)
        );
        assert_eq!(
            pick(None, None, Some(last.clone()), home),
            (last, Source::Remembered)
        );
        assert_eq!(
            pick(None, None, None, home),
            (PathBuf::from("/home/ada/Notes"), Source::Default)
        );
    }
}
