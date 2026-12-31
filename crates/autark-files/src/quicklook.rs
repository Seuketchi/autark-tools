//! Quick Look: a large preview of the selection on Space, arrows to step, Esc or Space to close
//! (FILES-06). It is a layer over the content sheet that grows out of the file and goes back to it.
//! While it is open the keyboard is its own: no key reaches what is under it. Files are read off the
//! main thread, only if they are regular files, with a size bound (see `info::read_start`). Images
//! are decoded off the main thread too and scaled down to what a screen can show. Its look is in
//! `css/quicklook.css`.
//!
//! The decoding here is its own, small and self-contained; until it is done an image shows what the
//! views show of it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use autark_common::{kit, motion};
use gtk::gdk_pixbuf::PixbufLoader;
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gdk, gio, glib, graphene, pango};

use crate::entry::{self, Entry};
use crate::icons;
use crate::info;
use crate::menus::Ctx;
use crate::nav::Location;
use crate::speak;
use crate::views;
use crate::window::{self, Window};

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

/// The panel, where the sheet has room for it, and what is left around it where it hasn't.
const PANEL: (i32, i32) = (736, 560);
const MARGIN: i32 = 16;
/// The panel's header and foot, and what is left at each side of a picture.
const NAME_HEIGHT: i32 = 44;
const FOOT_HEIGHT: i32 = 48;
const SIDE: i32 = 17;
/// Out of the file, back into it, and from one item to the next.
const OPENING: Duration = Duration::from_millis(260);
const CLOSING: Duration = Duration::from_millis(200);
const STEPPING: Duration = Duration::from_millis(120);

/// On 24 units.
const CROSS: &str = "M6.5 6.5L17.5 17.5M17.5 6.5L6.5 17.5";
const WARNING: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";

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
    /// The layer, while Quick Look is open.
    open: RefCell<Option<Look>>,
    /// Counts up with each item shown, so a late image or text for an earlier one is dropped.
    generation: Arc<AtomicU64>,
}

#[derive(Clone)]
struct Look {
    /// Over all of the sheet; a click on it outside the panel closes it.
    layer: gtk::Box,
    panel: gtk::Box,
    name: gtk::Label,
    open: gtk::Button,
    body: gtk::Stack,
    kind: gtk::Label,
    growth: Growth,
    drive: motion::Drive,
    /// Where the keyboard was, and on which item it was opened.
    before: glib::WeakRef<gtk::Widget>,
    first: u32,
    /// Where the window was: it closes when that changes under it.
    location: Location,
}

mod imp {
    use std::cell::Cell;

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{glib, graphene, gsk};

    /// Lays the panel in the middle of the layer, or on its way there from the file's place.
    #[derive(Default)]
    pub struct Growth {
        /// Where the file stands in the sheet, when it is on screen.
        pub from: Cell<Option<graphene::Rect>>,
        /// How far the panel has grown: 0 in the file's place, 1 in its own.
        pub at: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Growth {
        const NAME: &'static str = "AutarkFilesQuickLook";
        type Type = super::Growth;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for Growth {}

    impl LayoutManagerImpl for Growth {
        fn measure(&self, _: &gtk::Widget, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn allocate(&self, layer: &gtk::Widget, width: i32, height: i32, _baseline: i32) {
            let (Some(place), Some(panel)) = (layer.first_child(), layer.last_child()) else {
                return;
            };
            let least = panel.measure(gtk::Orientation::Horizontal, -1).0;
            let wide = super::PANEL.0.min(width - 2 * super::MARGIN).max(least);
            let least = panel.measure(gtk::Orientation::Vertical, wide).0;
            let tall = super::PANEL.1.min(height - 2 * super::MARGIN).max(least);
            let rect = ((width - wide) / 2, (height - tall) / 2, wide, tall);
            let (from, at) = (self.from.get(), self.at.get());
            let (x, y, scale) = match from {
                Some(from) => super::grow(&from, rect, at),
                None => (rect.0 as f32, rect.1 as f32, 1.0),
            };
            let moved = gsk::Transform::new()
                .translate(&graphene::Point::new(x, y))
                .scale(scale, scale);
            panel.allocate(wide, tall, -1, Some(moved));

            // The file's place stays, empty, while the panel is between it and its own.
            let empty = from.filter(|_| at < 1.0);
            place.set_child_visible(empty.is_some());
            if let Some(empty) = empty {
                let (wide, tall) = (empty.width() as i32, empty.height() as i32);
                place.measure(gtk::Orientation::Horizontal, -1);
                place.measure(gtk::Orientation::Vertical, wide);
                let to = graphene::Point::new(empty.x(), empty.y());
                let there = gsk::Transform::new().translate(&to);
                place.allocate(wide, tall, -1, Some(there));
            }
        }
    }
}

glib::wrapper! {
    pub struct Growth(ObjectSubclass<imp::Growth>) @extends gtk::LayoutManager;
}

/// The room for a picture in a panel `wide` by `tall`.
fn picture_room(wide: i32, tall: i32) -> (i32, i32) {
    (wide - 2 * SIDE, tall - NAME_HEIGHT - FOOT_HEIGHT)
}

/// Where the panel, whose own place is `(x, y, wide, tall)`, is drawn `at` (0 to 1) of the way out of
/// `from`: where its corner goes and how large it is. At 0 the picture it holds, taken to be of
/// `from`'s shape, lies on `from`.
fn grow(
    from: &graphene::Rect,
    (x, y, wide, tall): (i32, i32, i32, i32),
    at: f64,
) -> (f32, f32, f32) {
    let (room_wide, room_tall) = picture_room(wide, tall);
    let (room_wide, room_tall) = (room_wide as f32, room_tall as f32);
    let fit = (room_wide / from.width()).min(room_tall / from.height());
    let picture_x = SIDE as f32 + (room_wide - from.width() * fit) / 2.0;
    let picture_y = NAME_HEIGHT as f32 + (room_tall - from.height() * fit) / 2.0;
    let at = at as f32;
    let between = |start: f32, end: f32| start + (end - start) * at;
    let scale = between(1.0 / fit, 1.0);
    (
        between(from.x(), x as f32 + picture_x) - scale * picture_x,
        between(from.y(), y as f32 + picture_y) - scale * picture_y,
        scale,
    )
}

pub fn install(win: &Rc<Window>) {
    win.add_action("quick-look", toggle);
    // Space on the files, ahead of the views' own handling of it, which only toggles the item's
    // selection; never from a text field, which keeps its space, nor from a header's button, which it presses.
    let keys = gtk::ShortcutController::new();
    keys.set_name(Some("quicklook-space"));
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let me = win.me.clone();
    keys.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("space"),
        Some(gtk::CallbackAction::new(move |_, _| {
            let Some(this) = me.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if in_text_field(&this) || !this.keys_on_files() {
                return glib::Propagation::Proceed;
            }
            toggle(&this);
            glib::Propagation::Stop
        })),
    ));
    win.views.add_controller(keys);

    // Every key while it is open, ahead of the app's own keys and whatever else listens on the
    // window: the newest capture controller of a widget is asked first.
    let keys = gtk::EventControllerKey::new();
    keys.set_name(Some("quicklook-keys"));
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let me = win.me.clone();
    keys.connect_key_pressed(move |_, key, _, state| {
        me.upgrade().map_or(glib::Propagation::Proceed, |this| {
            pressed(&this, key, state)
        })
    });
    win.window.add_controller(keys);

    let me = win.me.clone();
    win.window.connect_focus_widget_notify(move |_| {
        // Once whatever is moving the keyboard is done with it.
        let me = me.clone();
        glib::idle_add_local_once(move || {
            if let Some(this) = me.upgrade() {
                hold_focus(&this);
            }
        });
    });
    let me = win.me.clone();
    win.selection.connect_items_changed(move |_, _, _, _| {
        let Some(this) = me.upgrade() else {
            return;
        };
        let moved = this
            .part::<Part>()
            .open
            .borrow()
            .as_ref()
            .is_some_and(|look| look.location != *this.location.borrow());
        if moved {
            close(&this);
        }
    });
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

/// A key while Quick Look is open: it does what it does here, or nothing.
fn pressed(win: &Window, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
    let Some(look) = win.part::<Part>().open.borrow().clone() else {
        return glib::Propagation::Proceed;
    };
    let held = state
        & (gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK);
    let plain = held.is_empty();
    let on_button = || {
        gtk::prelude::GtkWindowExt::focus(&win.window)
            .is_some_and(|focus| focus.is::<gtk::Button>() && focus.is_ancestor(&look.layer))
    };
    match key {
        gdk::Key::Escape | gdk::Key::space if plain => close(win),
        gdk::Key::Left | gdk::Key::Up if plain => step(win, -1),
        gdk::Key::Right | gdk::Key::Down if plain => step(win, 1),
        gdk::Key::Tab | gdk::Key::ISO_Left_Tab if plain => {
            let way = if state.contains(gdk::ModifierType::SHIFT_MASK) {
                gtk::DirectionType::TabBackward
            } else {
                gtk::DirectionType::TabForward
            };
            if !look.panel.child_focus(way) {
                look.panel.grab_focus();
                look.panel.child_focus(way);
            }
        }
        gdk::Key::Return | gdk::Key::KP_Enter if plain && on_button() => {
            return glib::Propagation::Proceed;
        }
        // Copying the text that shows, and closing the window.
        gdk::Key::a | gdk::Key::c | gdk::Key::w if held == gdk::ModifierType::CONTROL_MASK => {
            return glib::Propagation::Proceed;
        }
        _ => {}
    }
    glib::Propagation::Stop
}

/// The keyboard went somewhere else while Quick Look was open. The views get none of it: it comes
/// back. Anywhere else (the sidebar, the search field) was asked for, and Quick Look makes way.
fn hold_focus(win: &Window) {
    let Some(look) = win.part::<Part>().open.borrow().clone() else {
        return;
    };
    let Some(focus) = gtk::prelude::GtkWindowExt::focus(&win.window) else {
        return;
    };
    if focus == look.layer || focus.is_ancestor(&look.layer) {
        return;
    }
    if focus == win.views || focus.is_ancestor(&win.views) || focus.has_css_class("tile") {
        look.panel.grab_focus();
    } else {
        leave(win, false);
    }
}

#[cfg(test)]
pub(crate) fn is_open(win: &Window) -> bool {
    win.part::<Part>().open.borrow().is_some()
}

/// Space: opens Quick Look on the selection, or closes it when it is open.
fn toggle(win: &Window) {
    if win.part::<Part>().open.borrow().is_some() {
        close(win);
    } else {
        open(win);
    }
}

/// The position of the first item picked.
fn picked(win: &Window) -> Option<u32> {
    let bits = win.selection.selection();
    (bits.size() > 0).then(|| bits.minimum())
}

/// Where the picked item's picture is in the sheet, when it is on screen.
fn place_of(win: &Window) -> Option<graphene::Rect> {
    picked(win)
        .and_then(|position| views::bounds(win, position))
        .filter(|place| place.width() > 0.0 && place.height() > 0.0)
}

fn open(win: &Window) {
    let Some(first) = picked(win) else {
        return;
    };
    let Some(entry) = win.entry_at(first) else {
        return;
    };
    let look = build(win, first);
    let moving = motion::enabled();
    look.growth.imp().from.set(place_of(win));
    look.growth.imp().at.set(if moving { 0.0 } else { 1.0 });
    if moving {
        look.panel.add_css_class("growing");
    }
    *win.part::<Part>().open.borrow_mut() = Some(look.clone());
    win.sheet.add_overlay(&look.layer);
    show(win, &entry);
    look.panel.grab_focus();
    if moving {
        animate(&look, 1.0, OPENING, || {});
    }
}

/// Closes it, the keyboard going back to the item.
fn close(win: &Window) {
    leave(win, true);
}

/// The layer takes no more input and shrinks into the file it came from. The keyboard goes back to the item at
/// once, unless `back` says it is wanted where it now is.
fn leave(win: &Window, back: bool) {
    let part = win.part::<Part>();
    let Some(look) = part.open.take() else {
        return;
    };
    part.generation.fetch_add(1, Ordering::Relaxed);
    look.layer.set_can_target(false);
    if back {
        give_focus_back(win, &look);
    }
    if !motion::enabled() || !look.layer.is_mapped() {
        win.sheet.remove_overlay(&look.layer);
        return;
    }
    look.layer.set_can_focus(false);
    look.growth.imp().from.set(place_of(win));
    look.panel.add_css_class("growing");
    let (sheet, layer) = (win.sheet.downgrade(), look.layer.downgrade());
    animate(&look, 0.0, CLOSING, move || {
        // Not from inside the layer's own frame.
        glib::idle_add_local_once(move || {
            if let (Some(sheet), Some(layer)) = (sheet.upgrade(), layer.upgrade()) {
                sheet.remove_overlay(&layer);
            }
        });
    });
}

/// Moves the panel from where it is to `to` of the way, then runs `done`.
fn animate(look: &Look, to: f64, over: Duration, done: impl FnOnce() + 'static) {
    let (growth, panel) = (look.growth.clone(), look.panel.clone());
    let layer = look.layer.downgrade();
    let start = growth.imp().at.get();
    let mut began = None;
    let mut done = Some(done);
    look.drive.start(&look.layer, move |now| {
        let began = *began.get_or_insert(now);
        let share = ((now - began) as f64 / over.as_micros() as f64).min(1.0);
        // The frame fades in around the picture, which the sheet does from here on. A closing
        // one already has the class, and keeps it.
        if to > start && share > 0.0 {
            panel.remove_css_class("growing");
        }
        growth
            .imp()
            .at
            .set(start + (to - start) * motion::ease(share));
        if let Some(layer) = layer.upgrade() {
            layer.queue_allocate();
        }
        if share < 1.0 {
            return true;
        }
        if let Some(done) = done.take() {
            done();
        }
        false
    });
}

/// The same item has the keyboard again, or the one the arrows ended on.
fn give_focus_back(win: &Window, look: &Look) {
    let before = look.before.upgrade().filter(|before| before.is_mapped());
    let position = picked(win);
    // A tile of its own on a page is in no list to be scrolled to.
    let its_item = before
        .as_ref()
        .filter(|before| before.is_ancestor(&win.views) || before.has_css_class("tile"));
    if position == Some(look.first)
        && let Some(item) = its_item
    {
        item.grab_focus();
        return;
    }
    win.focus_view();
    if let Some(position) = position {
        show_item(win, position, gtk::ListScrollFlags::FOCUS);
    }
}

/// Scrolls the view shown to the item at `position`.
fn show_item(win: &Window, position: u32, flags: gtk::ListScrollFlags) {
    if win.views.visible_child_name().as_deref() == Some("list") {
        win.list.scroll_to(position, None, flags, None);
    } else {
        win.grid.scroll_to(position, flags, None);
    }
}

/// Moves the selection `delta` items on, and shows what it lands on.
fn step(win: &Window, delta: i32) {
    let selection = &win.selection;
    let current = picked(win);
    let Some(next) = stepped(current, selection.n_items(), delta) else {
        return;
    };
    if current == Some(next) {
        return;
    }
    selection.select_item(next, true);
    // Where it goes back to has to be on screen.
    show_item(win, next, gtk::ListScrollFlags::NONE);
    if let Some(entry) = win.entry_at(next) {
        show(win, &entry);
    }
}

/// A button with only a sign on it.
fn sign_button(glyph: &'static str, name: &str, class: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&window::mark(glyph, 16))
        .valign(gtk::Align::Center)
        .css_classes(["flat", class])
        .build();
    speak::name(&button, name);
    button
}

/// Runs `run` on the window when `button` is pressed.
fn on_click(button: &gtk::Button, win: &Window, run: fn(&Window)) {
    let me = win.me.clone();
    button.connect_clicked(move |_| {
        if let Some(this) = me.upgrade() {
            run(&this);
        }
    });
}

fn build(win: &Window, first: u32) -> Look {
    let growth: Growth = glib::Object::new();
    let layer = gtk::Box::builder()
        .css_classes(["quicklook"])
        .accessible_role(gtk::AccessibleRole::Dialog)
        .build();
    layer.set_layout_manager(Some(growth.clone()));
    let place = gtk::Box::new(gtk::Orientation::Vertical, 0);
    place.add_css_class("quicklook-place");
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
    panel.add_css_class("quicklook-panel");
    panel.set_focusable(true);
    panel.set_overflow(gtk::Overflow::Hidden);
    // In this order: the layout takes the first for the file's place and the last for the panel.
    layer.append(&place);
    layer.append(&panel);

    let cross = sign_button(CROSS, "Close", "quicklook-close");
    cross.set_tooltip_text(Some("Close (Esc)"));
    on_click(&cross, win, close);
    let name = gtk::Label::new(None);
    name.set_ellipsize(pango::EllipsizeMode::Middle);
    name.add_css_class("quicklook-title");
    let open = gtk::Button::builder()
        .label("Open")
        .valign(gtk::Align::Center)
        .css_classes(["quicklook-open"])
        .build();
    on_click(&open, win, |win| {
        close(win);
        gio::prelude::ActionGroupExt::activate_action(&win.window, "open", None);
    });
    let top = gtk::CenterBox::new();
    top.set_start_widget(Some(&cross));
    top.set_center_widget(Some(&name));
    top.set_end_widget(Some(&open));
    top.set_height_request(NAME_HEIGHT);
    top.add_css_class("quicklook-name");

    let body = gtk::Stack::new();
    body.set_vexpand(true);
    body.set_hexpand(true);
    body.set_transition_duration(motion::millis(STEPPING));
    body.set_transition_type(if motion::enabled() {
        gtk::StackTransitionType::Crossfade
    } else {
        gtk::StackTransitionType::None
    });
    body.connect_transition_running_notify(|body| {
        if !body.is_transition_running() {
            drop_hidden(body);
        }
    });

    let previous = sign_button(window::BACK, "Previous", "quicklook-step");
    on_click(&previous, win, |win| step(win, -1));
    let next = sign_button(window::NEXT, "Next", "quicklook-step");
    on_click(&next, win, |win| step(win, 1));
    let kind = gtk::Label::new(None);
    kind.add_css_class("quicklook-caption");
    let foot = gtk::CenterBox::new();
    foot.set_start_widget(Some(&previous));
    foot.set_center_widget(Some(&kind));
    foot.set_end_widget(Some(&next));
    foot.set_height_request(FOOT_HEIGHT);
    foot.add_css_class("quicklook-foot");

    panel.append(&top);
    panel.append(&body);
    panel.append(&foot);

    let outside = gtk::GestureClick::new();
    let me = win.me.clone();
    outside.connect_released(move |gesture, _, x, y| {
        let layer = gesture.widget();
        if let Some(this) = me.upgrade()
            && layer.is_some_and(|layer| {
                layer.pick(x, y, gtk::PickFlags::DEFAULT).as_ref() == Some(&layer)
            })
        {
            close(&this);
        }
    });
    layer.add_controller(outside);

    let before = glib::WeakRef::new();
    before.set(gtk::prelude::GtkWindowExt::focus(&win.window).as_ref());
    Look {
        layer,
        panel,
        name,
        open,
        body,
        kind,
        growth,
        drive: motion::Drive::default(),
        before,
        first,
        location: win.location.borrow().clone(),
    }
}

/// Lets go of the items stepped away from.
fn drop_hidden(body: &gtk::Stack) {
    let shown = body.visible_child();
    let mut child = body.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if Some(&widget) != shown.as_ref() {
            body.remove(&widget);
        }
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

/// Puts `content` alone in `page`.
fn fill(page: &gtk::Box, content: &impl IsA<gtk::Widget>) {
    while let Some(child) = page.first_child() {
        page.remove(&child);
    }
    content.set_vexpand(true);
    content.set_hexpand(true);
    page.append(content);
}

/// Something in the middle of the panel, and what it says under it.
fn said(what: &impl IsA<gtk::Widget>, words: &str, space: i32) -> gtk::Box {
    let held = gtk::Box::new(gtk::Orientation::Vertical, space);
    held.set_valign(gtk::Align::Center);
    held.set_halign(gtk::Align::Center);
    what.set_halign(gtk::Align::Center);
    held.append(what);
    let label = gtk::Label::new(Some(words));
    label.add_css_class("quicklook-says");
    held.append(&label);
    held
}

/// An item with nothing to look into: its picture, and that.
fn nothing(win: &Window, entry: &Entry) -> gtk::Box {
    let icon = icons::icon(entry, 130, 170, &win.app.thumbnails);
    said(&icon, "Nothing to show", 16)
}

fn broken() -> gtk::Box {
    let circle = gtk::Box::new(gtk::Orientation::Vertical, 0);
    circle.add_css_class("quicklook-circle");
    circle.set_size_request(72, 72);
    let sign = kit::sign(WARNING, 24, |palette| &palette.warning);
    sign.set_vexpand(true);
    circle.append(&sign);
    said(&circle, "This image can’t be shown", 12)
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
    picture.add_css_class("quicklook-picture");
    let frame = gtk::AspectFrame::new(0.5, 0.5, ratio, false);
    frame.set_child(Some(&picture));
    frame.set_margin_start(SIDE);
    frame.set_margin_end(SIDE);
    frame
}

/// Shows `entry` in the open Quick Look.
fn show(win: &Window, entry: &Entry) {
    let part = win.part::<Part>();
    let Some(look) = part.open.borrow().clone() else {
        return;
    };
    let generation = part.generation.fetch_add(1, Ordering::Relaxed) + 1;
    let name = entry.display_name();
    speak::name(&look.layer, &name);
    look.name.set_label(&name);
    // A window that picks has no Open, and nothing is opened out of the Trash.
    look.open
        .set_visible(entry.trashed.is_none() && win.window.lookup_action("open").is_some());
    look.kind.set_label(&if entry.is_dir {
        "Folder".to_owned()
    } else {
        format!("{}, {}", entry.kind(), entry::size(entry.size))
    });
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let path = entry.path.clone();
    let current = part.generation.clone();
    match preview_of(entry) {
        Preview::Icon => fill(&page, &nothing(win, entry)),
        Preview::Image => {
            // What the views show of it, at once: it is what grows out of the file.
            let wide = win.sheet.width() - 2 * MARGIN;
            let tall = win.sheet.height() - 2 * MARGIN;
            let (wide, tall) = picture_room(PANEL.0.min(wide), PANEL.1.min(tall));
            let soon = icons::icon(entry, wide.max(64), tall.max(64), &win.app.thumbnails);
            soon.set_halign(gtk::Align::Center);
            soon.set_valign(gtk::Align::Center);
            fill(&page, &soon);
            let page = page.clone();
            glib::spawn_future_local(async move {
                let worker = current.clone();
                let decoded = gio::spawn_blocking(move || decode(&path, &worker, generation)).await;
                if current.load(Ordering::Relaxed) != generation {
                    return;
                }
                match decoded {
                    Ok(Some(found)) => fill(&page, &picture(found)),
                    _ => fill(&page, &broken()),
                }
            });
        }
        Preview::Text => {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .yalign(0.0)
                .selectable(true)
                .css_classes(["quicklook-text"])
                .build();
            let scrolled = gtk::ScrolledWindow::builder()
                .child(&label)
                .css_classes(["quicklook-paper"])
                .margin_start(12)
                .margin_end(12)
                .build();
            fill(&page, &scrolled);
            let (page, entry, me) = (page.clone(), entry.clone(), win.me.clone());
            glib::spawn_future_local(async move {
                let read = gio::spawn_blocking(move || text(&path)).await;
                if current.load(Ordering::Relaxed) != generation {
                    return;
                }
                match read.ok().flatten() {
                    Some(read) => label.set_label(&read),
                    None => {
                        if let Some(this) = me.upgrade() {
                            fill(&page, &nothing(&this, &entry));
                        }
                    }
                }
            });
        }
    }
    look.body.add_child(&page);
    look.body.set_visible_child(&page);
    if !look.body.is_transition_running() {
        drop_hidden(&look.body);
    }
}

#[cfg(test)]
mod tests {
    use gtk::gdk_pixbuf::Pixbuf;
    use gtk::glib::translate::IntoGlib;

    use super::*;
    use crate::dialog::testing::{all, words};

    #[test]
    fn the_panel_grows_from_the_files_place_into_its_own() {
        // A place of the picture's room's shape, 3 to 2.
        let from = graphene::Rect::new(40.0, 50.0, 96.0, 64.0);
        let panel = (118, 35, PANEL.0, PANEL.1);
        assert_eq!(picture_room(PANEL.0, PANEL.1), (702, 468));
        assert_eq!(grow(&from, panel, 1.0), (118.0, 35.0, 1.0));
        let (x, y, scale) = grow(&from, panel, 0.0);
        let near = |found: f32, wanted: f32| (found - wanted).abs() < 0.01;
        assert!(near(x + SIDE as f32 * scale, 40.0), "{x} at {scale}");
        assert!(near(y + NAME_HEIGHT as f32 * scale, 50.0), "{y} at {scale}");
        assert!(near(702.0 * scale, 96.0) && near(468.0 * scale, 64.0));
    }

    /// A window on a folder of `files`, in the sandbox's throwaway HOME, with no motion.
    fn window_on(name: &str, files: &[&str]) -> (Rc<crate::App>, Rc<Window>) {
        let folder = glib::home_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        for file in files {
            std::fs::write(folder.join(file), "not what its name says\n").unwrap();
        }
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.LookTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = crate::App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(folder));
        win.window.set_default_size(1200, 712);
        win.window.present();
        wait(800);
        still(true);
        (shared, win)
    }

    fn still(still: bool) {
        gtk::Settings::default()
            .expect("settings")
            .set_gtk_enable_animations(!still);
    }

    fn wait(milliseconds: u64) {
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + Duration::from_millis(milliseconds);
        while std::time::Instant::now() < end {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Picks the item at `position`, with the keyboard on it.
    fn pick(win: &Window, position: u32) {
        win.selection.select_item(position, true);
        win.focus_view();
        show_item(win, position, gtk::ListScrollFlags::FOCUS);
        wait(100);
    }

    fn run(win: &Window, action: &str) {
        gio::prelude::ActionGroupExt::activate_action(&win.window, action, None);
        wait(300);
    }

    /// Whether the window keeps `key` from everything under Quick Look, having done with it what it does.
    fn key(win: &Window, key: gdk::Key, state: gdk::ModifierType) -> bool {
        let controllers = win.window.observe_controllers();
        let keys = (0..controllers.n_items())
            .filter_map(|n| {
                controllers
                    .item(n)
                    .and_downcast::<gtk::EventControllerKey>()
            })
            .find(|keys| keys.name().as_deref() == Some("quicklook-keys"))
            .expect("Quick Look's keys");
        let kept = keys.emit_by_name::<bool>("key-pressed", &[&key.into_glib(), &0u32, &state]);
        wait(300);
        kept
    }

    fn plain(win: &Window, pressed: gdk::Key) -> bool {
        key(win, pressed, gdk::ModifierType::empty())
    }

    fn layer(win: &Window) -> Option<gtk::Box> {
        all::<gtk::Box>(&win.sheet)
            .into_iter()
            .find(|found| found.has_css_class("quicklook"))
    }

    fn focus(win: &Window) -> gtk::Widget {
        gtk::prelude::GtkWindowExt::focus(&win.window).expect("something has the keyboard")
    }

    /// Whether the keyboard is on the item at `position`, not merely somewhere in the views.
    fn on_item(win: &Window, position: u32) -> bool {
        let focus = focus(win);
        let place = views::bounds(win, position).expect("the item on screen");
        focus.is_ancestor(&win.views)
            && focus.width() < win.views.width() / 2
            && focus
                .compute_bounds(&win.sheet)
                .is_some_and(|bounds| bounds.contains_point(&place.center()))
    }

    fn title(win: &Window) -> String {
        let look = win.part::<Part>().open.borrow().clone().expect("open");
        look.name.label().to_string()
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn focus_goes_back_to_the_same_item_or_the_one_the_arrows_ended_on() {
        let (_shared, win) = window_on("back", &["a.zip", "b.zip", "c.zip"]);
        pick(&win, 1);
        assert!(on_item(&win, 1));
        run(&win, "quick-look");
        let over = layer(&win).expect("Quick Look over the sheet");
        assert!(focus(&win).is_ancestor(&over) && title(&win) == "b.zip");
        assert!(plain(&win, gdk::Key::Escape));
        assert!(layer(&win).is_none() && on_item(&win, 1));

        run(&win, "quick-look");
        assert!(plain(&win, gdk::Key::Right));
        assert_eq!(title(&win), "c.zip");
        // It stops at the end, and the selection follows.
        assert!(plain(&win, gdk::Key::Down));
        assert_eq!(title(&win), "c.zip");
        assert_eq!(picked(&win), Some(2));
        assert!(plain(&win, gdk::Key::space));
        assert!(layer(&win).is_none() && on_item(&win, 2));
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn keys_do_not_reach_the_views_while_it_is_open() {
        let (_shared, win) = window_on("keys", &["a.zip", "b.zip"]);
        pick(&win, 0);
        run(&win, "quick-look");
        // The views' keys, Delete among them, are heard only where the keyboard is in the views.
        assert!(!focus(&win).is_ancestor(&win.views));
        let control = gdk::ModifierType::CONTROL_MASK;
        for (pressed, state) in [
            (gdk::Key::Delete, gdk::ModifierType::empty()),
            (gdk::Key::Delete, gdk::ModifierType::SHIFT_MASK),
            (gdk::Key::F2, gdk::ModifierType::empty()),
            (gdk::Key::F5, gdk::ModifierType::empty()),
            (gdk::Key::BackSpace, gdk::ModifierType::empty()),
            (gdk::Key::Return, gdk::ModifierType::empty()),
            (gdk::Key::z, control),
            (gdk::Key::i, control),
        ] {
            assert!(key(&win, pressed, state), "{pressed:?} is kept");
        }
        assert!(layer(&win).is_some() && title(&win) == "a.zip");
        // Copying what shows stays possible.
        assert!(!key(&win, gdk::Key::c, control));
        // Sent to the views, the keyboard comes back.
        win.grid.grab_focus();
        wait(300);
        assert!(!focus(&win).is_ancestor(&win.views));

        run(&win, "quick-look");
        assert!(!plain(&win, gdk::Key::Delete), "closed, it keeps nothing");
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn what_cannot_be_looked_into_is_said() {
        let (_shared, win) = window_on("says", &["a.zip", "b.png"]);
        pick(&win, 0);
        run(&win, "quick-look");
        let said = || words(&layer(&win).expect("open"));
        assert!(
            said().contains(&"Nothing to show".to_owned()),
            "{:?}",
            said()
        );
        assert!(plain(&win, gdk::Key::Right));
        wait(500);
        assert!(
            said().contains(&"This image can’t be shown".to_owned()),
            "{:?}",
            said()
        );
        assert!(!said().contains(&"Nothing to show".to_owned()));
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn it_makes_way_for_the_keyboard_asked_elsewhere() {
        let (_shared, win) = window_on("away", &["a.zip"]);
        pick(&win, 0);
        run(&win, "quick-look");
        win.search.grab_focus();
        wait(300);
        assert!(layer(&win).is_none());
        assert!(focus(&win).is_ancestor(&win.search));
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn it_grows_out_and_goes_back_unless_motion_is_reduced() {
        let (_shared, win) = window_on("moves", &["a.zip"]);
        pick(&win, 0);
        let grown = || {
            let look = win.part::<Part>().open.borrow().clone().expect("open");
            look.growth.imp().at.get()
        };
        run(&win, "quick-look");
        assert_eq!(grown(), 1.0, "at once with motion reduced");
        assert!(plain(&win, gdk::Key::Escape));
        assert!(layer(&win).is_none());

        still(false);
        gio::prelude::ActionGroupExt::activate_action(&win.window, "quick-look", None);
        assert_eq!(grown(), 0.0, "from the file's place");
        wait(600);
        assert_eq!(grown(), 1.0);
        gio::prelude::ActionGroupExt::activate_action(&win.window, "quick-look", None);
        // Closed to the keyboard at once, and gone once it is back in the file.
        assert!(on_item(&win, 0));
        assert!(layer(&win).is_some());
        wait(600);
        assert!(layer(&win).is_none());
    }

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
