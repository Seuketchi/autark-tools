//! The sheet while something is searched for: who fits, coming forward. The list is filtered in `list.rs`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use autark_common::{kit, motion, theme};
use autark_pim::vcard::{Contact, label};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, gsk, pango};

use super::{Contacts, card, face, theirtime};
use crate::backend::Stored;
use crate::{editor, logic};

const TALL: i32 = 280;
/// A face that fits, and one that doesn't, across.
const BIG: f64 = 88.0;
const SMALL: f64 = 32.0;
const HALO: i32 = 108;
/// From one face that fits to the next, and how many stand in front at most.
const APART: f64 = 134.0;
const FRONT: usize = 4;
/// Faces that step back have places; past this many there is no room on the sheet for more.
const BACK: usize = 48;
/// Those who fit glide to the front in this long; the rest have stepped back in less.
const GLIDE_MS: f64 = 300.0;
const FADE_MS: f64 = 200.0;
const COPIED_FOR: Duration = Duration::from_secs(3);

const MAIL: &str = "M5 5.5L19 5.5A2 2 0 0 1 21 7.5L21 16.5A2 2 0 0 1 19 18.5L5 18.5A2 2 0 0 1 3 16.5L3 7.5A2 2 0 0 1 5 5.5ZM4 7L12 13L20 7";
const CALL: &str = "M6 3.5L9 3.5L10.5 8L8.3 9.6A12 12 0 0 0 14.4 15.7L16 13.5L20.5 15L20.5 18A2.5 2.5 0 0 1 18 20.5A14.5 14.5 0 0 1 3.5 6A2.5 2.5 0 0 1 6 3.5Z";

/// Where a face is: `x` from the middle of the sheet, `y` from its top.
#[derive(Clone, Copy)]
pub(super) struct Pose {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) size: f64,
    pub(super) alpha: f64,
}

/// Where each face was last, by card, so that the next letter starts from wherever they are.
pub(super) type Poses = Rc<RefCell<HashMap<String, Pose>>>;

/// What the search remembers from one drawing to the next.
#[derive(Default)]
pub(super) struct State {
    /// Everyone's picture writes here where its faces stand, so the first letter starts from there.
    pub(super) poses: Poses,
}

/// Wires what the search box does beyond filtering the list.
pub(super) fn connect(me: &Rc<Contacts>) {
    let weak = Rc::downgrade(me);
    // Typing is searching again: whoever's card was up gives way.
    me.search.connect_changed(move |search| {
        if let Some(me) = weak.upgrade()
            && !search.text().is_empty()
            && !me.editor.is_open()
        {
            me.selected.borrow_mut().take();
        }
    });
    let weak = Rc::downgrade(me);
    me.search.connect_activate(move |_| {
        if let Some(me) = weak.upgrade() {
            open_first(&me);
        }
    });
    me.search.connect_stop_search(|search| search.set_text(""));
}

/// What Enter does: the first who fits what is typed now.
fn open_first(me: &Rc<Contacts>) {
    if me.search.text().is_empty() {
        return;
    }
    // The list follows the typing a moment behind.
    me.draw();
    let first = me.rows.borrow().iter().position(Option::is_some);
    let row = first
        .and_then(|at| i32::try_from(at).ok())
        .and_then(|at| me.list.row_at_index(at));
    if let Some(row) = row {
        me.opened.set(true);
        me.list.select_row(Some(&row));
    }
}

/// Draws who fits into the sheet. Whether it did.
pub(super) fn draw(me: &Rc<Contacts>) -> bool {
    let query = me.search.text().to_string();
    if query.is_empty() {
        me.page_search.poses.borrow_mut().clear();
        return false;
    }
    if me.selected.borrow().is_some() {
        return false;
    }
    // The list has been filtered already: who it holds is who fits.
    let rows = me.rows.borrow();
    let fits: Vec<&Stored> = rows.iter().flatten().collect();
    if let Some(at) = rows.iter().position(Option::is_some)
        && let Some(row) = i32::try_from(at)
            .ok()
            .and_then(|at| me.list.row_at_index(at))
    {
        row.add_css_class("opens");
    }
    // The sheet says that nobody fits: the list's own words are for when it is alone.
    if fits.is_empty()
        && let Some(row) = me.list.row_at_index(0)
    {
        (me.window.bind_property("css-classes", &row, "visible"))
            .transform_to(|_, classes: glib::StrV| {
                Some(classes.iter().any(|class| class.as_str() == "narrow"))
            })
            .sync_create()
            .build();
    }

    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    page.add_css_class("search-page");
    page.append(&picture(me, &fits, &query));
    if let Some(first) = fits.first() {
        offer(&page, &first.contact, &query);
    }
    me.detail.append(&page);
    true
}

/// The people over the sky: those who fit in front, with where the words were found, the rest stepped back.
fn picture(me: &Rc<Contacts>, fits: &[&Stored], query: &str) -> Forward {
    let mut everyone: Vec<Stored> = (me.backend.snapshot().into_iter())
        .flat_map(|book| book.contacts)
        .collect();
    everyone.sort_by_cached_key(|stored| logic::sort_key(&stored.contact));
    let front: Vec<&Stored> = fits.iter().take(FRONT).copied().collect();

    let forward = Forward::new(me.page_search.poses.clone(), front.len());
    let sky = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    sky.set_draw_func(|_, cr, width, height| {
        theirtime::sky(cr, width.into(), height.into(), theme::look().dark);
    });
    theme::redraw_on_change(&sky);
    forward.put(&sky, At::Sky);

    // Where someone was, or where they stood before anything was typed.
    let from = |url: &str, spot: usize| {
        let last = me.page_search.poses.borrow().get(url).copied();
        last.unwrap_or_else(|| {
            let (x, y) = spot_of(spot);
            let (size, alpha) = (SMALL, 1.0);
            Pose { x, y, size, alpha }
        })
    };
    let is_fit = |url: &str| fits.iter().any(|stored| stored.url == url);
    for (spot, stored) in everyone.iter().enumerate().take(BACK) {
        if is_fit(&stored.url) {
            continue;
        }
        let behind = face(&stored.contact, 88);
        behind.set_can_target(false);
        behind.add_css_class("search-dim");
        behind.update_state(&[gtk::accessible::State::Hidden(true)]);
        let at = At::Back {
            url: stored.url.clone(),
            from: from(&stored.url, spot),
            spot,
        };
        forward.put(&behind, at);
    }

    let one = front.len() == 1;
    for (place, stored) in front.iter().enumerate() {
        let spot = everyone.iter().position(|one| one.url == stored.url);
        let from = from(&stored.url, spot.unwrap_or_default());
        // Someone who was in front already keeps their name through the next letter.
        let new = from.size < BIG;
        let halo = gtk::Box::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .width_request(HALO)
            .height_request(HALO)
            .css_classes(["search-halo"])
            .build();
        forward.put(&halo, At::Halo { place, new });

        let name = logic::title(&stored.contact);
        let person = gtk::Button::builder()
            .child(&face(&stored.contact, 88))
            .css_classes(["search-face"])
            .build();
        person.update_property(&[gtk::accessible::Property::Label(&name)]);
        let (weak, url) = (Rc::downgrade(me), stored.url.clone());
        person.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade()
                && editor::lets_go(&me, &url)
            {
                me.open(&url);
            }
        });
        let url = stored.url.clone();
        forward.put(&person, At::Front { url, from, place });

        let words = |text: &str, class: &str| {
            gtk::Label::builder()
                .label(text)
                .ellipsize(pango::EllipsizeMode::Middle)
                .css_classes([class])
                .build()
        };
        forward.put(&words(&name, "search-name"), At::Name { place, new });
        if let Some(found) = found(&stored.contact, query) {
            let found = words(&found, "search-found");
            if one {
                found.add_css_class("one");
            }
            forward.put(&found, At::Found { place, new });
        }
    }

    if fits.is_empty() {
        forward.put(&nobody(me, query), At::Nobody);
    } else {
        let people = if fits.len() == 1 { "person" } else { "people" };
        let title = gtk::Label::builder()
            .label(format!("{} {people}", fits.len()))
            .accessible_role(gtk::AccessibleRole::Heading)
            .css_classes(["search-title"])
            .build();
        forward.put(&title, At::Title);
    }
    forward.glide();
    forward
}

/// What the picture says when nobody fits, and the two ways on.
fn nobody(me: &Rc<Contacts>, query: &str) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.add_css_class("search-nobody");
    let line = |text: &str, class: &str| {
        gtk::Label::builder()
            .label(text)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .justify(gtk::Justification::Center)
            .css_classes([class])
            .build()
    };
    let title = format!("No contacts match “{query}”.");
    column.append(&line(&title, "search-title"));
    let searched = "Names, organisations, addresses and numbers were searched.";
    column.append(&line(searched, "search-searched"));
    let clear = gtk::Button::with_label("Clear search");
    clear.add_css_class("glass");
    let weak = Rc::downgrade(me);
    clear.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            me.search.set_text("");
            me.search.grab_focus();
        }
    });
    let new = gtk::Button::with_label("New contact");
    new.add_css_class("primary");
    let weak = Rc::downgrade(me);
    new.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            editor::edit(&me, None);
        }
    });
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.add_css_class("search-actions");
    actions.set_halign(gtk::Align::Center);
    actions.append(&clear);
    actions.append(&new);
    column.append(&actions);
    column
}

/// Where the words of `query` were found, when the name doesn't show it.
pub(super) fn found(contact: &Contact, query: &str) -> Option<String> {
    let title = logic::title(contact).to_lowercase();
    let word =
        (query.split_whitespace().map(str::to_lowercase)).find(|word| !title.contains(word))?;
    let mut others = std::iter::once(&contact.organisation)
        .chain(&contact.emails)
        .chain(&contact.phones);
    if let Some(value) = others.find(|value| value.to_lowercase().contains(&word)) {
        return Some(value.clone());
    }
    // A number, however it is spaced, as `logic::matches` reads it.
    let digits = |text: &str| -> String { text.chars().filter(char::is_ascii_digit).collect() };
    let number = word
        .chars()
        .all(|c| c.is_ascii_digit() || c == '+' || c == '-');
    let wanted = digits(&word);
    if !number || wanted.len() < 3 {
        return None;
    }
    (contact.phones.iter())
        .find(|phone| digits(phone).contains(&wanted))
        .cloned()
}

/// Under the picture: who Enter opens, with their address and number to copy. What was found is what is offered.
fn offer(page: &gtk::Box, contact: &Contact, query: &str) {
    let heading = gtk::Label::builder()
        .label(format!("Enter opens {}", logic::title(contact)))
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(40)
        .accessible_role(gtk::AccessibleRole::Heading)
        .css_classes(["card-heading"])
        .build();
    page.append(&heading);
    let found = found(contact, query);
    let at = |values: &[String]| (values.iter()).position(|value| Some(value) == found.as_ref());
    let email = at(&contact.emails)
        .or_else(|| {
            let writable = card::first_address(contact)?;
            contact
                .emails
                .iter()
                .position(|email| email.trim() == writable)
        })
        .unwrap_or_default();
    let phone = at(&contact.phones).unwrap_or_default();
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rows.add_css_class("card-rows");
    rows.set_overflow(gtk::Overflow::Hidden);
    if let Some(value) = contact.emails.get(email) {
        let kind = contact.email_heads.get(email);
        // As `card` judges it: only a plain address goes to the writing window.
        let alone = Contact {
            emails: vec![value.clone()],
            ..Contact::default()
        };
        let writes = card::first_address(&alone).is_some();
        rows.append(&row(MAIL, value, kind.map(|head| label(head)), writes));
    }
    if let Some(value) = contact.phones.get(phone) {
        let kind = contact.phone_heads.get(phone);
        rows.append(&row(CALL, value, kind.map(|head| label(head)), false));
    }
    if rows.first_child().is_some() {
        page.append(&rows);
    }
}

/// One value: its sign, what the server calls it, Copy, and Email where it is an address to write to.
fn row(glyph: &'static str, value: &str, kind: Option<String>, mail: bool) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 20);
    row.add_css_class("card-row");
    row.append(&kit::sign(glyph, 18, |palette| &palette.text));
    let words = gtk::Label::builder()
        .label(value)
        .xalign(0.0)
        .hexpand(true)
        .selectable(true)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .css_classes(["value"])
        .build();
    row.append(&words);
    let tail = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    tail.set_valign(gtk::Align::Center);
    // The server's own word for it, which is as long as its writer made it.
    let kind = gtk::Label::builder()
        .label(kind.unwrap_or_default())
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(24)
        .margin_end(8)
        .css_classes(["kind"])
        .build();
    kind.set_visible(!kind.text().is_empty());
    tail.append(&kind);
    // An alert is read out as it appears; `announce` crashes where there is no accessibility bus.
    let said = gtk::Label::builder()
        .label("Copied")
        .accessible_role(gtk::AccessibleRole::Alert)
        .margin_end(8)
        .visible(false)
        .css_classes(["kind", "copied"])
        .build();
    tail.append(&said);
    let copy = gtk::Button::with_label("Copy");
    copy.update_property(&[gtk::accessible::Property::Label(&format!("Copy {value}"))]);
    let whole = value.to_owned();
    let (kind, said) = (kind.downgrade(), said.downgrade());
    copy.connect_clicked(move |button| {
        button.clipboard().set_text(&whole);
        let (Some(kind), Some(said)) = (kind.upgrade(), said.upgrade()) else {
            return;
        };
        kind.set_visible(false);
        said.set_visible(true);
        let (kind, said) = (kind.downgrade(), said.downgrade());
        glib::timeout_add_local_once(COPIED_FOR, move || {
            if let (Some(kind), Some(said)) = (kind.upgrade(), said.upgrade()) {
                said.set_visible(false);
                kind.set_visible(!kind.text().is_empty());
            }
        });
    });
    tail.append(&copy);
    if mail {
        let email = gtk::Button::with_label("Email");
        email.update_property(&[gtk::accessible::Property::Label(&format!("Email {value}"))]);
        let address = value.trim().to_owned();
        email.connect_clicked(move |_| card::write_to(&address));
        tail.append(&email);
    }
    row.append(&tail);
    row
}

/// The place of the `spot`th person by family name, round the middle, as the boards scatter them.
fn spot_of(spot: usize) -> (f64, f64) {
    let spot = u32::try_from(spot).map_or(0.0, f64::from);
    let (turn, out) = (spot * 2.39996, 70.0 + spot * 11.0);
    (out * turn.cos(), 140.0 + out * 0.44 * turn.sin())
}

/// What a widget of the picture is, which says where it goes.
enum At {
    Sky,
    Title,
    Back {
        url: String,
        from: Pose,
        spot: usize,
    },
    Front {
        url: String,
        from: Pose,
        place: usize,
    },
    Halo {
        place: usize,
        new: bool,
    },
    Name {
        place: usize,
        new: bool,
    },
    Found {
        place: usize,
        new: bool,
    },
    Nobody,
}

glib::wrapper! {
    /// The picture: its widgets stand where the width it is given puts them, on the way there while it glides.
    pub struct Forward(ObjectSubclass<imp::Forward>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Forward {
    fn new(poses: Poses, fitting: usize) -> Self {
        let forward: Self = glib::Object::new();
        forward.add_css_class("search-picture");
        forward.set_overflow(gtk::Overflow::Hidden);
        forward.imp().poses.replace(poses);
        forward.imp().fitting.set(fitting);
        forward
    }

    fn put(&self, widget: &impl IsA<gtk::Widget>, at: At) {
        widget.set_parent(self);
        let items = &self.imp().items;
        items.borrow_mut().push((widget.clone().upcast(), at));
    }

    /// Sets the faces on their way, or in their places at once if motion is turned down.
    fn glide(&self) {
        if !motion::enabled() {
            self.imp().since.set(GLIDE_MS);
            return;
        }
        let began = Cell::new(None);
        self.add_tick_callback(move |forward, clock| {
            let now = clock.frame_time();
            let start = began.get().unwrap_or(now);
            began.set(Some(start));
            let since = Duration::from_micros(u64::try_from(now - start).unwrap_or_default());
            forward.imp().since.set(since.as_secs_f64() * 1000.0);
            forward.queue_allocate();
            if forward.imp().since.get() < GLIDE_MS {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Forward {
        pub(super) items: RefCell<Vec<(gtk::Widget, At)>>,
        pub(super) poses: RefCell<Poses>,
        pub(super) fitting: Cell<usize>,
        /// Milliseconds since the faces set off.
        pub(super) since: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Forward {
        const NAME: &'static str = "AutarkContactsForward";
        type Type = super::Forward;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Forward {
        fn dispose(&self) {
            for (widget, _) in self.items.take() {
                widget.unparent();
            }
        }
    }

    impl WidgetImpl for Forward {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                return (152, 620, -1, -1);
            }
            (TALL, TALL, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let wide = f64::from(width);
            // As many in front as there is room for.
            let room = ((wide - 40.0) / APART).floor().clamp(1.0, 4.0) as usize;
            let front = self.fitting.get().min(room);
            let since = self.since.get();
            let glided = motion::ease(since / GLIDE_MS);
            let faded = (since / FADE_MS).clamp(0.0, 1.0);
            // The middle of each place in front, and how far down the face is.
            let across = |place: usize| (place as f64 - (front as f64 - 1.0) / 2.0) * APART;
            let (top, name, found) = if front == 1 {
                (112.0, 176.0, 204.0)
            } else {
                (126.0, 187.0, 212.0)
            };
            // Whether a face stepped back would stand on the title, on those in front or on the words.
            let taken = |x: f64, y: f64| {
                let on = |left: f64, above: f64, right: f64, below: f64| {
                    x > left - 20.0 && x < right + 20.0 && y > above - 20.0 && y < below + 20.0
                };
                on(20.0 - wide / 2.0, 16.0, 130.0 - wide / 2.0, 50.0)
                    || (front == 0 && on(-220.0, 98.0, 220.0, 200.0))
                    || (front == 1 && on(-80.0, 60.0, 80.0, 216.0))
                    || (0..front).any(|at| on(across(at) - 48.0, 76.0, across(at) + 48.0, 222.0))
            };
            let natural = |widget: &gtk::Widget| {
                let across = widget.measure(gtk::Orientation::Horizontal, -1).1;
                let down = widget.measure(gtk::Orientation::Vertical, across).1;
                (across, down)
            };
            // `widget` with its middle at `(x, y)`, `x` from the middle of the sheet.
            let stand = |widget: &gtk::Widget, x: f64, y: f64, scale: f64, most: i32| {
                let (across, down) = natural(widget);
                let across = across.min(most);
                let left = wide / 2.0 + x - f64::from(across) * scale / 2.0;
                let above = y - f64::from(down) * scale / 2.0;
                let moved = gsk::Transform::new()
                    .translate(&gtk::graphene::Point::new(left as f32, above as f32))
                    .scale(scale as f32, scale as f32);
                widget.allocate(across, down, -1, Some(moved));
            };
            let glide = |widget: &gtk::Widget, url: &str, from: Pose, to: Pose| {
                let part = |from: f64, to: f64, done: f64| from + (to - from) * done;
                let now = Pose {
                    x: part(from.x, to.x, glided),
                    y: part(from.y, to.y, glided),
                    size: part(from.size, to.size, glided),
                    alpha: part(from.alpha, to.alpha, faded),
                };
                widget.set_opacity(now.alpha);
                stand(widget, now.x, now.y, now.size / BIG, i32::MAX);
                self.poses.borrow().borrow_mut().insert(url.to_owned(), now);
            };
            // A halo, a name or what was found: with their face once it is in front.
            let beside = |widget: &gtk::Widget, place: usize, new: bool, y: f64| {
                widget.set_child_visible(place < front);
                if place < front {
                    widget.set_opacity(if new { glided } else { 1.0 });
                    stand(widget, across(place), y, 1.0, APART as i32 - 8);
                }
            };
            for (widget, at) in self.items.borrow().iter() {
                match at {
                    At::Sky => widget.allocate(width, height, -1, None),
                    At::Title => {
                        let (across, down) = natural(widget);
                        widget.size_allocate(&gtk::Allocation::new(24, 20, across, down), -1);
                    }
                    At::Back { url, from, spot } => {
                        let (x, y) = spot_of(*spot);
                        let seen = x.abs() < wide / 2.0 - 24.0
                            && (24.0..f64::from(height) - 24.0).contains(&y)
                            && !taken(x, y);
                        let alpha = if seen { 0.2 } else { 0.0 };
                        let size = SMALL;
                        glide(widget, url, *from, Pose { x, y, size, alpha });
                    }
                    At::Front { url, from, place } => {
                        widget.set_child_visible(*place < front);
                        if *place < front {
                            let (x, y, size, alpha) = (across(*place), top, BIG, 1.0);
                            glide(widget, url, *from, Pose { x, y, size, alpha });
                        }
                    }
                    At::Halo { place, new } => beside(widget, *place, *new, top),
                    At::Name { place, new } => beside(widget, *place, *new, name),
                    At::Found { place, new } => {
                        // One alone has the sheet's width to say it in.
                        if front == 1 && *place == 0 {
                            widget.set_child_visible(true);
                            widget.set_opacity(if *new { glided } else { 1.0 });
                            stand(widget, 0.0, found, 1.0, width - 48);
                        } else {
                            beside(widget, *place, *new, found);
                        }
                    }
                    At::Nobody => {
                        let most = (width - 48).max(0);
                        let across = natural(widget).0.min(most);
                        let down = widget.measure(gtk::Orientation::Vertical, across).1;
                        let left = (width - across) / 2;
                        let above = (height - down) / 2;
                        let place = gtk::Allocation::new(left, above, across, down);
                        widget.size_allocate(&place, -1);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::tests::Server;
    use crate::pane_check as check;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const ADA: (&str, &str) = (
        "/work/book/ada.vcf",
        "UID:ada\nFN:Ada Lovelace\nN:Lovelace;Ada;;;\nORG:Analytical Engines\nEMAIL:ada@example.org\nTEL:+44 20 7946 0184\n",
    );
    const GRACE: (&str, &str) = (
        "/work/book/grace.vcf",
        "UID:grace\nFN:Grace Hopper\nN:Hopper;Grace;;;\n",
    );
    const LINUS: (&str, &str) = (
        "/work/book/linus.vcf",
        "UID:linus\nFN:Linus Pauling\nN:Pauling;Linus;;;\nEMAIL:linus@example.org\n",
    );

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn who_fits_with_one_long_word_stays_within_the_page() {
        let _app = check::frost_app("org.autark.Contacts.LongFoundTest", crate::css::SHEET);
        // A card holds what whoever made it wrote: a name and a server's own label of 600 letters.
        let long = "Wwwwwwwwww".repeat(60);
        let contact = Contact {
            name: long.clone(),
            emails: vec![format!("{long}@example.org")],
            phones: vec![long.clone()],
            phone_heads: vec![format!("TEL;TYPE={long}")],
            ..Contact::default()
        };
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        offer(&page, &contact, "www");
        let least = page.measure(gtk::Orientation::Horizontal, -1).0;
        assert!(least < 600, "{least}");
    }

    #[test]
    fn who_fits_is_told_where_it_was_found() {
        let ada = Contact {
            name: "Ada Lovelace".to_owned(),
            organisation: "Analytical Engines".to_owned(),
            emails: vec!["ada@maths.example".to_owned()],
            phones: vec!["+44 20 7946 0184".to_owned()],
            ..Contact::default()
        };
        let found = |query: &str| found(&ada, query);
        assert_eq!(found("engines").as_deref(), Some("Analytical Engines"));
        assert_eq!(found("MATHS").as_deref(), Some("ada@maths.example"));
        assert_eq!(found("7946").as_deref(), Some("+44 20 7946 0184"));
        assert_eq!(found("79460184").as_deref(), Some("+44 20 7946 0184"));
        // The name under the face already shows it.
        assert_eq!(found("ada love"), None);
        // What the name doesn't hold is what is said.
        assert_eq!(found("ada engines").as_deref(), Some("Analytical Engines"));
    }

    /// One turn of the main loop: `check::spin` lasts longer than the faces take.
    fn turn() {
        let context = glib::MainContext::default();
        while context.iteration(false) {}
        std::thread::sleep(Duration::from_millis(5));
    }

    fn wait(what: &str, until: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !until() {
            assert!(Instant::now() < end, "{what} did not happen");
            turn();
        }
    }

    fn settle(time: Duration) {
        let end = Instant::now() + time;
        wait("time passing", || Instant::now() >= end);
    }

    /// The window over a server with three people, after the first fetch.
    fn open(id: &str) -> (Server, Rc<Contacts>) {
        over(id, &[ADA, GRACE, LINUS])
    }

    fn over(id: &str, cards: &[(&str, &str)]) -> (Server, Rc<Contacts>) {
        let server = Server::new(cards);
        let backend = server.read(&["work"]);
        backend.stand_in(server.url(""));
        let app = check::frost_app(id, crate::css::SHEET);
        let me = Contacts::new(&app, Arc::new(backend));
        me.window.present();
        wait("the first fetch", || !me.syncing.get());
        (server, me)
    }

    fn all<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
        (check::all(root.upcast_ref()).into_iter())
            .filter_map(|widget| widget.downcast::<T>().ok())
            .collect()
    }

    fn words(root: &impl IsA<gtk::Widget>) -> Vec<String> {
        (all::<gtk::Label>(root).into_iter())
            .filter(|label| label.is_visible())
            .map(|label| label.text().to_string())
            .collect()
    }

    fn button(root: &impl IsA<gtk::Widget>, text: &str) -> gtk::Button {
        (all::<gtk::Button>(root).into_iter())
            .find(|button| button.label().as_deref() == Some(text))
            .unwrap_or_else(|| panic!("no {text} button: {:?}", words(root)))
    }

    /// Types `query`, waits for the list and the sheet to follow, and expects the sheet to say `then`.
    fn search(me: &Contacts, query: &str, then: &str) {
        let followed = Rc::new(Cell::new(false));
        let (flag, typed) = (followed.clone(), query.to_owned());
        // Connected after the window's own, so it runs once that has drawn. `set_text` empties the box first.
        let id = me.search.connect_search_changed(move |search| {
            flag.set(flag.get() || search.text() == typed);
        });
        me.search.set_text(query);
        wait("the search", || followed.get());
        me.search.disconnect(id);
        let said = words(&me.detail);
        assert!(said.iter().any(|word| word == then), "{then}: {said:?}");
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn who_fits_comes_forward_and_enter_opens_the_first() {
        let (server, me) = open("org.autark.Contacts.SearchEnterTest");
        search(&me, "example", "2 people");
        let seen = words(&me.detail);
        for word in [
            "Enter opens Ada Lovelace",
            "ada@example.org",
            "+44 20 7946 0184",
        ] {
            assert!(seen.iter().any(|w| w == word), "{word}: {seen:?}");
        }
        assert!(!seen.iter().any(|w| w == "Grace Hopper"), "{seen:?}");
        me.search.emit_by_name::<()>("activate", &[]);
        check::spin();
        assert_eq!(*me.selected.borrow(), Some(server.url(ADA.0)));
        assert!(
            !words(&me.detail).iter().any(|w| w == "2 people"),
            "their card"
        );
        // The next letter is a search again, not their card.
        search(&me, "linus", "1 person");
        assert_eq!(*me.selected.borrow(), None);
        // Enter straight after typing opens who fits what is typed now.
        me.search.set_text("hopper");
        me.search.emit_by_name::<()>("activate", &[]);
        check::spin();
        assert_eq!(*me.selected.borrow(), Some(server.url(GRACE.0)));
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_list_says_nobody_fits_only_when_it_is_alone() {
        let (_server, me) = open("org.autark.Contacts.SearchNobodyListTest");
        search(&me, "zoe", "No contacts match “zoe”.");
        let said = || me.list.row_at_index(0).expect("the list's words");
        assert!(!said().is_visible(), "the sheet says it");
        me.window.set_default_size(480, 700);
        wait("narrow", || me.narrow.get());
        assert!(said().is_visible(), "there is no sheet to say it");
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn who_fits_sets_off_from_their_place_on_everyone() {
        let (server, me) = open("org.autark.Contacts.SearchPlaceTest");
        let face = (all::<gtk::Button>(&me.detail).into_iter())
            .find(|one| {
                one.tooltip_text()
                    .is_some_and(|name| name == "Ada Lovelace")
            })
            .expect("Ada on Everyone");
        wait("the picture", || face.width() > 0);
        let picture = face.parent().expect("the picture");
        let at = face.compute_bounds(&picture).expect("on it").center();
        let there = (
            f64::from(at.x()) - f64::from(picture.width()) / 2.0,
            f64::from(at.y()),
        );

        search(&me, "ada", "1 person");
        let forward = all::<Forward>(&me.detail)
            .pop()
            .expect("the search's picture");
        let from = (forward.imp().items.borrow().iter())
            .find_map(|(_, one)| match one {
                At::Front { url, from, .. } if *url == server.url(ADA.0) => Some(*from),
                _ => None,
            })
            .expect("Ada in front");
        let apart = (from.x - there.0).hypot(from.y - there.1);
        assert!(apart < 2.0, "{:?} is not {there:?}", (from.x, from.y));
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn escape_clears_and_so_does_clear_search() {
        let (_server, me) = open("org.autark.Contacts.SearchClearTest");
        search(&me, "ada", "1 person");
        me.search.emit_by_name::<()>("stop-search", &[]);
        check::spin();
        assert_eq!(me.search.text(), "");
        assert!(words(&me.detail).iter().any(|w| w == "3 people"));
        search(&me, "zoe", "No contacts match “zoe”.");
        button(&me.detail, "New contact");
        button(&me.detail, "Clear search").emit_clicked();
        check::spin();
        assert_eq!(me.search.text(), "");
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn copy_takes_the_address_and_says_so() {
        let (_server, me) = open("org.autark.Contacts.SearchCopyTest");
        search(&me, "ada", "1 person");
        assert!(!words(&me.detail).iter().any(|w| w == "Copied"));
        button(&me.detail, "Copy").emit_clicked();
        check::spin();
        assert!(words(&me.detail).iter().any(|w| w == "Copied"));
        button(&me.detail, "Email");
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn what_was_found_is_offered_and_only_an_address_is_written_to() {
        const ODD: (&str, &str) = (
            "/work/book/odd.vcf",
            "UID:odd\nFN:Odd One\nN:One;Odd;;;\nEMAIL:odd@example.org\nEMAIL:nobody\n",
        );
        let (_server, me) = over("org.autark.Contacts.SearchOddTest", &[ODD]);
        search(&me, "nobody", "1 person");
        let offered = words(&me.detail);
        assert!(offered.iter().any(|w| w == "nobody"), "{offered:?}");
        assert!(
            !all::<gtk::Button>(&me.detail)
                .iter()
                .any(|b| b.label().as_deref() == Some("Email")),
            "nothing to write to"
        );
        search(&me, "odd@", "1 person");
        button(&me.detail, "Email");
    }

    /// Where the first face that came forward is, on the sheet.
    fn front(me: &Contacts) -> (f32, f32) {
        let face = (all::<gtk::Button>(&me.detail).into_iter())
            .find(|button| button.has_css_class("search-face"))
            .expect("a face");
        wait("its place", || face.width() > 0);
        let at = face
            .compute_point(&me.detail, &gtk::graphene::Point::zero())
            .expect("on the sheet");
        (at.x(), at.y())
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_faces_glide_unless_motion_is_turned_down() {
        let (_server, me) = open("org.autark.Contacts.SearchMotionTest");
        search(&me, "ada", "1 person");
        let early = front(&me);
        settle(Duration::from_millis(700));
        assert_ne!(early, front(&me), "it was on its way");
        me.search.set_text("");
        check::spin();
        gtk::Settings::default()
            .expect("settings")
            .set_gtk_enable_animations(false);
        search(&me, "ada", "1 person");
        let early = front(&me);
        settle(Duration::from_millis(700));
        assert_eq!(early, front(&me), "it is there at once");
    }
}
