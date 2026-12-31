//! The gallery view (Ctrl+3): one file large, the rest in a strip under it. The strip is a list on the window's
//! own selection, so what is picked here is picked in the icon and list views too, and it makes widgets, and with
//! them thumbnails, only for what is near its window. A large picture is read and decoded off the main thread, and
//! only while the gallery is on screen. Its look is in `css/gallery.css`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use autark_common::{kit, motion};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::edit;
use crate::entry::{self, Entry};
use crate::icons;
use crate::info;
use crate::menus::{self, Ctx, Section};
use crate::nav::Location;
use crate::speak;
use crate::thumbnails::{self, Thumbnails};
use crate::views;
use crate::window::{self, Window};

pub const ACTIONS: &[&str] = &["view-gallery"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[("view-gallery", &["<Control>3"])];
pub const KEYS: &[(&str, &str)] = &[];

/// Larger images aren't decoded, and the longest side one is shown at, in pixels. One whose header claims too
/// many pixels is refused by the decoder, as Quick Look refuses it.
const IMAGE_BYTES: usize = 64 * 1024 * 1024;
const IMAGE_SIDE: i32 = 2048;
/// A file in the strip: its picture's box, the item around it, and the strip's height.
const THUMB: (i32, i32) = (96, 64);
const ITEM: (i32, i32) = (106, 74);
const STRIP: i32 = 84;
/// How much of a long name the status bar says.
const NAME_CHARS: usize = 48;

/// What the large place shows: the file and when it was written.
type Shown = (PathBuf, Option<SystemTime>);

#[derive(Default)]
struct Part {
    ui: RefCell<Option<Ui>>,
    shown: RefCell<Option<Shown>>,
    /// Counts up with each file shown, so a late picture for an earlier one is dropped.
    generation: Arc<AtomicU64>,
    /// A look at the selection is waiting for the loop to be idle.
    due: Cell<bool>,
}

#[derive(Clone)]
struct Ui {
    large: gtk::Box,
    previous: gtk::Button,
    next: gtk::Button,
    strip: gtk::ListView,
}

pub fn install(win: &Rc<Window>) {
    win.add_action("view-gallery", |win| {
        win.views.set_transition_type(if motion::enabled() {
            gtk::StackTransitionType::Crossfade
        } else {
            gtk::StackTransitionType::None
        });
        win.views.set_visible_child_name("gallery");
        win.focus_view();
    });
    let me = win.me.clone();
    win.views.connect_visible_child_name_notify(move |_| {
        let Some(this) = me.upgrade() else {
            return;
        };
        let shown = shown(&this);
        {
            let mut state = this.app.state.borrow_mut();
            if state.gallery_view != shown {
                state.gallery_view = shown;
                state.save();
            }
        }
        follow(&this, shown);
    });
    let me = win.me.clone();
    win.selection.connect_selection_changed(move |_, _, _| {
        if let Some(this) = me.upgrade() {
            look_soon(&this);
        }
    });
    let me = win.me.clone();
    win.selection.connect_items_changed(move |_, _, _, _| {
        if let Some(this) = me.upgrade() {
            look_soon(&this);
        }
    });
    connect(win);
    // It was left in the gallery: that wins over icons or list.
    let left_in = win.app.state.borrow().gallery_view;
    if left_in {
        gio::prelude::ActionGroupExt::activate_action(&win.window, "view-gallery", None);
    }
}

/// Gallery among the views.
pub fn menu(_win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    let views =
        ctx.section == Section::View && ctx.location != Location::Trash && ctx.selected.is_empty();
    views.then(|| menus::section(&[("Gallery", "win.view-gallery")]))
}

/// Whether the gallery is the view on screen.
fn shown(win: &Window) -> bool {
    win.views.visible_child_name().as_deref() == Some("gallery")
}

/// The keyboard goes to the strip, on the file shown.
pub fn focus(win: &Window) {
    let Some(ui) = win.part::<Part>().ui.borrow().clone() else {
        return;
    };
    ui.strip.grab_focus();
    if let Some(position) = position(win) {
        ui.strip
            .scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
    }
}

/// What the status bar says of the one file picked in the gallery: its name, what it is, how large and when.
pub fn status(win: &Window) -> Option<String> {
    let bits = win.selection.selection();
    if !shown(win) || !win.search.text().is_empty() || bits.size() != 1 {
        return None;
    }
    let entry = win.entry_at(bits.minimum())?;
    Some(words(&entry, win.selection.n_items()))
}

fn words(entry: &Entry, total: u32) -> String {
    let mut name = entry.display_name();
    if let Some((end, _)) = name.char_indices().nth(NAME_CHARS) {
        name.truncate(end);
        name.push('…');
    }
    let what = if entry.is_dir {
        "Folder".to_owned()
    } else {
        format!("{}, {}", entry.kind(), entry::size(entry.size))
    };
    let mut parts = vec![name, what];
    let date = entry::date(entry.modified);
    if !date.is_empty() {
        parts.push(date);
    }
    parts.push(format!("1 of {} selected", entry::count(total as usize)));
    parts.join(" · ")
}

/// The file shown: the first picked, or the first there is.
fn position(win: &Window) -> Option<u32> {
    let bits = win.selection.selection();
    if bits.size() > 0 {
        Some(bits.minimum())
    } else {
        (win.selection.n_items() > 0).then_some(0)
    }
}

/// Picks the file `delta` places on from the one shown, stopping at the ends.
fn step(win: &Window, delta: i32) {
    let Some(current) = position(win) else {
        return;
    };
    let last = i64::from(win.selection.n_items()) - 1;
    let next = (i64::from(current) + i64::from(delta)).clamp(0, last) as u32;
    win.selection.select_item(next, true);
}

/// A round button over the large picture.
fn arrow(glyph: &'static str, name: &str, side: gtk::Align) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&window::mark(glyph, 16))
        .halign(side)
        .valign(gtk::Align::Center)
        .margin_start(24)
        .margin_end(24)
        .css_classes(["gallery-arrow"])
        .build();
    speak::name(&button, name);
    button
}

/// One file of the strip, as large as it is drawn whatever is in it.
fn film_item(win: Weak<Window>, item: &gtk::ListItem) -> gtk::Box {
    let held = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    held.add_css_class("film-item");
    held.set_size_request(ITEM.0, ITEM.1);
    held.set_halign(gtk::Align::Center);
    held.set_valign(gtk::Align::Center);
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let (me, listed) = (win.clone(), item.downgrade());
    click.connect_pressed(move |gesture, _, x, y| {
        if let (Some(this), Some(widget), Some(item)) =
            (me.upgrade(), gesture.widget(), listed.upgrade())
        {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            menus::context_menu(&this, Some(item.position()), &widget, x, y);
        }
    });
    held.add_controller(click);
    // Out to another app or onto a folder of the sidebar, with whatever else is picked if it is.
    let drag = gtk::DragSource::builder()
        .actions(gdk::DragAction::COPY | gdk::DragAction::MOVE)
        .build();
    let item = item.downgrade();
    drag.connect_prepare(move |_, _, _| {
        let (this, item) = (win.upgrade()?, item.upgrade()?);
        let files = edit::drag_files(&this, item.position());
        (!files.is_empty())
            .then(|| gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()))
    });
    drag.connect_drag_begin(|source, _| {
        let carried = gtk::WidgetPaintable::new(source.widget().as_ref());
        source.set_icon(Some(&carried), 20, 8);
    });
    held.add_controller(drag);
    held
}

fn factory(thumbnails: Thumbnails) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(held), Some(entry)) = (
            item.child().and_downcast::<gtk::Box>(),
            item.item().as_ref().and_then(views::entry_of),
        ) else {
            return;
        };
        let icon = icons::icon(&entry, THUMB.0, THUMB.1, &thumbnails);
        icon.set_halign(gtk::Align::Center);
        icon.set_valign(gtk::Align::Center);
        icon.set_hexpand(true);
        held.append(&icon);
        held.set_tooltip_text(Some(&entry.name));
        item.set_accessible_label(&entry.display_name());
    });
    factory.connect_unbind(|_, item| {
        let held = item
            .downcast_ref::<gtk::ListItem>()
            .and_then(gtk::ListItem::child)
            .and_downcast::<gtk::Box>();
        if let Some(held) = held {
            while let Some(icon) = held.first_child() {
                held.remove(&icon);
            }
        }
    });
    factory
}

/// The view itself, placed among the views; it shows nothing until it is the one on screen.
pub fn widget(win: &Window) -> gtk::Widget {
    // The design's picture ground, taking all the height the strip leaves.
    let stage = kit::picture(200);
    stage.add_css_class("gallery-stage");
    stage.set_vexpand(true);
    let large = gtk::Box::new(gtk::Orientation::Vertical, 0);
    large.add_css_class("gallery-large");
    large.set_margin_start(72);
    large.set_margin_end(72);
    large.set_margin_top(12);
    large.set_margin_bottom(14);
    stage.add_overlay(&large);
    let previous = arrow(window::BACK, "Previous", gtk::Align::Start);
    let next = arrow(window::NEXT, "Next", gtk::Align::End);
    stage.add_overlay(&previous);
    stage.add_overlay(&next);

    let factory = factory(win.app.thumbnails.clone());
    let me = win.me.clone();
    factory.connect_setup(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&film_item(me.clone(), item)));
        }
    });
    let strip = gtk::ListView::new(None::<gtk::MultiSelection>, Some(factory));
    strip.set_orientation(gtk::Orientation::Horizontal);
    strip.add_css_class("gallery-strip");
    speak::name(&strip, "Files");
    // As wide as what is in it, in the middle, until there is more than the window holds.
    let scroller = gtk::ScrolledWindow::builder()
        .child(&strip)
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(true)
        .halign(gtk::Align::Center)
        .height_request(STRIP)
        .margin_top(10)
        .build();
    // Scrolling brings other files on screen: their thumbnails are looked at again.
    let thumbnails = win.app.thumbnails.clone();
    scroller
        .hadjustment()
        .connect_value_changed(move |_| thumbnails.nudge());

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("gallery");
    root.set_margin_top(20);
    root.set_margin_start(20);
    root.set_margin_end(20);
    root.set_margin_bottom(32);
    root.append(&stage);
    root.append(&scroller);
    *win.part::<Part>().ui.borrow_mut() = Some(Ui {
        large,
        previous,
        next,
        strip,
    });
    root.upcast()
}

/// What the buttons, a double click and a right click do, once the window is whole.
fn connect(win: &Window) {
    let Some(ui) = win.part::<Part>().ui.borrow().clone() else {
        return;
    };
    for (button, delta) in [(&ui.previous, -1), (&ui.next, 1)] {
        let me = win.me.clone();
        button.connect_clicked(move |_| {
            if let Some(this) = me.upgrade() {
                step(&this, delta);
            }
        });
    }
    let me = win.me.clone();
    ui.strip.connect_activate(move |_, _| {
        if let Some(this) = me.upgrade() {
            gio::prelude::ActionGroupExt::activate_action(&this.window, "open", None);
        }
    });
    // On the large picture: the menu of the file it shows.
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let me = win.me.clone();
    click.connect_pressed(move |gesture, _, x, y| {
        if let (Some(this), Some(widget)) = (me.upgrade(), gesture.widget()) {
            menus::context_menu(&this, position(&this), &widget, x, y);
        }
    });
    ui.large.add_controller(click);
}

/// The gallery came on screen or left it.
fn follow(win: &Window, shown: bool) {
    // The design's gallery has no info pane: the large picture and the status bar say it.
    win.info.keep_shut(shown);
    let part = win.part::<Part>();
    let Some(ui) = part.ui.borrow().clone() else {
        return;
    };
    if shown {
        ui.strip.set_model(Some(&win.selection));
        look(win);
    } else if ui.strip.model().is_some() {
        ui.strip.set_model(None::<&gtk::MultiSelection>);
        part.generation.fetch_add(1, Ordering::Relaxed);
        part.shown.take();
        clear(&ui.large);
    } else {
        return;
    }
    // The status bar says something else now. Asked as a change of the selection, so that a message that is
    // still up, with its Undo, stays.
    let listed = win.selection.n_items();
    if listed > 0 {
        win.selection.selection_changed(0, listed);
    }
}

/// Looks at the selection once, however many items came or went.
fn look_soon(win: &Window) {
    let part = win.part::<Part>();
    if !shown(win) || part.due.replace(true) {
        return;
    }
    let me = win.me.clone();
    glib::idle_add_local_once(move || {
        if let Some(this) = me.upgrade() {
            this.part::<Part>().due.set(false);
            look(&this);
        }
    });
}

fn clear(large: &gtk::Box) {
    while let Some(child) = large.first_child() {
        large.remove(&child);
    }
}

/// Puts `content` alone in the large place.
fn fill(large: &gtk::Box, content: &impl IsA<gtk::Widget>) {
    clear(large);
    content.set_vexpand(true);
    content.set_hexpand(true);
    large.append(content);
}

/// Shows the file picked, large, and brings it into the strip's window.
fn look(win: &Window) {
    if !shown(win) {
        return;
    }
    let part = win.part::<Part>();
    let Some(ui) = part.ui.borrow().clone() else {
        return;
    };
    let several = win.selection.n_items() > 1;
    ui.previous.set_visible(several);
    ui.next.set_visible(several);
    let found = position(win).and_then(|position| Some((position, win.entry_at(position)?)));
    let Some((position, entry)) = found else {
        part.generation.fetch_add(1, Ordering::Relaxed);
        part.shown.take();
        clear(&ui.large);
        return;
    };
    ui.strip
        .scroll_to(position, gtk::ListScrollFlags::NONE, None);
    let key = (entry.path.clone(), entry.modified);
    if part.shown.borrow().as_ref() == Some(&key) {
        return;
    }
    part.shown.replace(Some(key));
    show(win, &ui.large, &entry);
}

/// Whether `entry`'s own picture is read: only a regular image of a size worth decoding.
fn decodes(entry: &Entry) -> bool {
    !(entry.is_dir || entry.special || entry.broken || entry.trashed.is_some())
        && entry.is_image()
        && entry.size <= IMAGE_BYTES as u64
}

/// Decoded pixels, as they can leave the thread they were made on.
struct Decoded {
    pixels: Vec<u8>,
    width: i32,
    height: i32,
    stride: i32,
    alpha: bool,
}

/// Reads and decodes the image at `path`, unless another file has been picked since.
fn decode(path: &std::path::Path, generation: &AtomicU64, asked: u64) -> Option<Decoded> {
    let moved_on = || generation.load(Ordering::Relaxed) != asked;
    if moved_on() {
        return None;
    }
    let bytes = info::read_start(path, IMAGE_BYTES).ok()?;
    if moved_on() {
        return None;
    }
    let pixbuf = thumbnails::decode_upright(&bytes, IMAGE_SIDE)?;
    Some(Decoded {
        pixels: pixbuf.read_pixel_bytes().to_vec(),
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: pixbuf.rowstride(),
        alpha: pixbuf.has_alpha(),
    })
}

/// The decoded image, as large as there is room for in its own shape.
fn picture(found: Decoded) -> gtk::AspectFrame {
    let ratio = found.width as f32 / found.height as f32;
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
    picture.set_overflow(gtk::Overflow::Hidden);
    picture.add_css_class("gallery-picture");
    let frame = gtk::AspectFrame::new(0.5, 0.5, ratio, false);
    frame.set_child(Some(&picture));
    frame
}

/// The file in the large place: what the views show of it at once, and its picture when that is decoded.
fn show(win: &Window, large: &gtk::Box, entry: &Entry) {
    let part = win.part::<Part>();
    let asked = part.generation.fetch_add(1, Ordering::Relaxed) + 1;
    // Not laid out yet, the large place has no size to go by.
    let room = |size: i32, usual: i32| if size > 0 { size.min(usual) } else { usual };
    let (wide, tall) = if decodes(entry) {
        (room(large.width(), 686), room(large.height(), 458))
    } else {
        (room(large.width(), 320), room(large.height(), 320))
    };
    let soon = icons::icon(entry, wide, tall, &win.app.thumbnails);
    soon.set_halign(gtk::Align::Center);
    soon.set_valign(gtk::Align::Center);
    fill(large, &soon);
    if !decodes(entry) {
        return;
    }
    let (path, large) = (entry.path.clone(), large.clone());
    let generation = part.generation.clone();
    glib::spawn_future_local(async move {
        let worker = generation.clone();
        let decoded = gio::spawn_blocking(move || decode(&path, &worker, asked)).await;
        if generation.load(Ordering::Relaxed) != asked {
            return;
        }
        // One that can't be decoded keeps the drawing of its kind.
        if let Ok(Some(found)) = decoded {
            fill(&large, &picture(found));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::testing::all;

    /// A window on a folder of `files`, in the sandbox's throwaway HOME.
    fn window_on(name: &str, files: &[String]) -> (Rc<crate::App>, Rc<Window>) {
        let folder = glib::home_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        for file in files {
            std::fs::write(folder.join(file), "not what its name says\n").unwrap();
        }
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.GalleryTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = crate::App::new(crate::state::State::load());
        let win = open(&app, &shared, name);
        (shared, win)
    }

    fn open(app: &gtk::Application, shared: &Rc<crate::App>, name: &str) -> Rc<Window> {
        let folder = glib::home_dir().join(name);
        let win = Window::new(app, shared, Location::Folder(folder));
        win.window.set_default_size(1200, 712);
        win.window.present();
        wait(800);
        win
    }

    fn named(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    }

    fn wait(milliseconds: u64) {
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + std::time::Duration::from_millis(milliseconds);
        while std::time::Instant::now() < end {
            while context.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn run(win: &Window, action: &str) {
        gio::prelude::ActionGroupExt::activate_action(&win.window, action, None);
        wait(400);
    }

    fn ui(win: &Window) -> Ui {
        win.part::<Part>().ui.borrow().clone().expect("a gallery")
    }

    /// The name of the file shown large.
    fn large(win: &Window) -> Option<String> {
        let part = win.part::<Part>();
        let shown = part.shown.borrow();
        let (path, _) = shown.as_ref()?;
        Some(path.file_name()?.to_string_lossy().into_owned())
    }

    fn picked(win: &Window) -> Vec<String> {
        win.selected().into_iter().map(|entry| entry.name).collect()
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn what_is_picked_is_picked_in_the_grid_the_list_and_the_gallery() {
        let (_shared, win) = window_on("shared", &named(&["a.zip", "b.zip", "c.zip"]));
        win.selection.select_item(1, true);
        run(&win, "view-gallery");
        assert!(shown(&win));
        assert_eq!(large(&win).as_deref(), Some("b.zip"));
        assert!(
            gtk::prelude::GtkWindowExt::focus(&win.window)
                .is_some_and(|focus| focus.is_ancestor(&ui(&win).strip)),
            "the keyboard is in the strip"
        );
        ui(&win).next.emit_clicked();
        wait(300);
        assert_eq!(picked(&win), ["c.zip"]);
        assert_eq!(large(&win).as_deref(), Some("c.zip"));
        // It stops at the end.
        ui(&win).next.emit_clicked();
        wait(300);
        assert_eq!(picked(&win), ["c.zip"]);
        let status = win.status.label();
        assert!(
            status.starts_with("c.zip · ") && status.ends_with("1 of 3 selected"),
            "{status}"
        );
        for view in ["view-grid", "view-list"] {
            run(&win, view);
            assert_eq!(picked(&win), ["c.zip"], "{view}");
            assert_eq!(win.status.label(), "1 of 3 selected", "{view}");
            assert!(ui(&win).strip.model().is_none() && large(&win).is_none());
        }
        win.selection.select_item(0, true);
        run(&win, "view-gallery");
        assert_eq!(large(&win).as_deref(), Some("a.zip"));
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_gallery_is_remembered_until_another_view_is_chosen() {
        let (shared, win) = window_on("kept", &named(&["a.zip"]));
        let app = win.window.application().expect("an app");
        assert!(!shared.state.borrow().gallery_view);
        run(&win, "view-gallery");
        assert!(shared.state.borrow().gallery_view);
        assert!(crate::state::State::load().gallery_view);
        let again = open(&app, &shared, "kept");
        assert!(shown(&again));
        // Nothing is picked: the first is shown, and stays unpicked.
        assert_eq!(large(&again).as_deref(), Some("a.zip"));
        assert!(picked(&again).is_empty());
        run(&again, "view-list");
        assert!(!crate::state::State::load().gallery_view);
        let third = open(&app, &shared, "kept");
        assert_eq!(third.views.visible_child_name().as_deref(), Some("list"));
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_info_pane_is_kept_shut_in_the_gallery_and_comes_back_after_it() {
        let (_shared, win) = window_on("pane", &named(&["a.zip", "b.zip"]));
        win.selection.select_item(0, true);
        wait(1200);
        assert!(win.info.root.is_visible(), "open over the icons");
        run(&win, "view-gallery");
        assert!(!win.info.root.is_visible());
        win.selection.select_item(1, true);
        wait(1200);
        assert!(!win.info.root.is_visible(), "a pick opens nothing here");
        run(&win, "view-grid");
        wait(1200);
        assert!(win.info.root.is_visible());
    }

    /// The box F2 and New Folder name a file in.
    fn name_box(win: &Window) -> gtk::Entry {
        all::<gtk::Popover>(&win.window)
            .into_iter()
            .filter(|popover| popover.is_visible())
            .find_map(|popover| all::<gtk::Entry>(&popover).into_iter().next())
            .expect("a name box")
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn f2_and_new_folder_name_things_in_the_gallery() {
        let (_shared, win) = window_on("named", &named(&["a.zip"]));
        let folder = glib::home_dir().join("named");
        run(&win, "view-gallery");
        win.selection.select_item(0, true);
        run(&win, "rename");
        let field = name_box(&win);
        assert_eq!(field.text(), "a.zip");
        field.set_text("b.zip");
        field.emit_activate();
        wait(1500);
        assert!(folder.join("b.zip").exists() && !folder.join("a.zip").exists());
        run(&win, "new-folder");
        wait(1000);
        assert_eq!(name_box(&win).text(), "untitled folder");
        assert!(crate::edit::renaming(&win));
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn the_strip_gives_the_picked_files_to_a_drag() {
        let (_shared, win) = window_on("drag", &named(&["a.zip", "b.zip", "c.zip"]));
        run(&win, "view-gallery");
        win.selection.select_item(0, true);
        win.selection.select_item(1, false);
        wait(400);
        let carried = |name: &str| {
            let held = all::<gtk::Box>(&ui(&win).strip)
                .into_iter()
                .find(|held| held.tooltip_text().is_some_and(|text| text == name))
                .expect("in the strip");
            let controllers = held.observe_controllers();
            let drag = (0..controllers.n_items())
                .find_map(|n| controllers.item(n).and_downcast::<gtk::DragSource>())
                .expect("a drag");
            let content = drag
                .emit_by_name::<Option<gdk::ContentProvider>>("prepare", &[&1.0f64, &1.0f64])
                .expect("something carried");
            let files = content.value(gdk::FileList::static_type()).unwrap();
            let files: gdk::FileList = files.get().unwrap();
            files
                .files()
                .iter()
                .filter_map(|file| Some(file.basename()?.to_string_lossy().into_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(carried("a.zip"), ["a.zip", "b.zip"]);
        assert_eq!(carried("c.zip"), ["c.zip"]);
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn two_thousand_pictures_keep_only_a_window_of_thumbnails() {
        let files: Vec<String> = (0..2000).map(|n| format!("p{n:04}.png")).collect();
        let (_shared, win) = window_on("many", &files);
        wait(2000);
        assert_eq!(win.selection.n_items(), 2000);
        run(&win, "view-gallery");
        // The pictures the strip has made for its items: one for each it holds a widget for.
        let made = || {
            all::<gtk::Box>(&ui(&win).strip)
                .iter()
                .filter(|held| held.has_css_class("film-item") && held.first_child().is_some())
                .count()
        };
        assert!(made() > 0 && made() < 300, "{}", made());
        win.selection.select_item(1500, true);
        wait(600);
        assert!(made() > 0 && made() < 300, "{}", made());
    }
}
