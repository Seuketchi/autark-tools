//! The contacts window: the people on the left, searchable and grouped by letter, and the selected person on the right.
//! This file holds the window and its fetching; each part of it draws from a file of its own.

mod card;
mod everyone;
pub(crate) mod groups;
mod list;
mod search;
mod states;
mod theirtime;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use autark_common::app;
use autark_common::theme::{self, Design, Palette};
use autark_common::{chrome, kit};
use autark_pim::vcard::Contact;
use gtk::gdk::prelude::GdkCairoContextExt;
use gtk::gdk_pixbuf::prelude::PixbufLoaderExt;
use gtk::gdk_pixbuf::{Pixbuf, PixbufLoader};
use gtk::glib;
use gtk::prelude::*;

use crate::backend::{self, Backend, Source, Stored};

use crate::editor;
use crate::logic;

/// Who the list is narrowed to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    Everyone,
    /// The group of this name in the address book at this URL.
    Group { book: String, name: String },
    /// The address book at this URL.
    Book(String),
}

/// Under this width the window is one column.
const NARROW: i32 = 700;
/// How wide the column of people is beside the sheet.
const SIDE: i32 = 292;

/// Which parts of the window are up.
#[derive(Debug, PartialEq, Eq)]
struct View {
    list: bool,
    sheet: bool,
    back: bool,
}

/// `opened`: a person was picked to be read; `scoped`: the list is narrowed to a group or a book. A narrow window
/// shows the list or the person, a wide one both, with a way back out of a group or a book.
fn view(narrow: bool, opened: bool, scoped: bool) -> View {
    View {
        list: !narrow || !opened,
        sheet: !narrow || opened,
        back: if narrow { opened } else { scoped },
    }
}

/// The foot of the list: how many contacts, and of how many when some are left out.
fn count_line(shown: usize, total: usize) -> String {
    let all = format!("{total} contact{}", if total == 1 { "" } else { "s" });
    if shown == total {
        all
    } else {
        format!("{shown} of {all}")
    }
}

/// What the foot says of the accounts that couldn't be read. `read` gives each one's name, why it failed, and the
/// time of the people still shown for it; `problems` are all that went wrong, for when no account is to blame.
fn trouble(read: &[(&str, &str, Option<String>)], problems: &[String]) -> String {
    let mut lines: Vec<String> = read
        .iter()
        .map(|(name, why, at)| {
            if let Some(said) = logic::sent_elsewhere(&format!("{name}’s"), why) {
                return said;
            }
            match at {
                _ if autark_accounts::secrets::is_locked(why) => logic::plain_error(why),
                Some(at) => {
                    format!("{name} couldn’t be reached. Its people are as they were at {at}.")
                }
                None => {
                    let why = why.strip_prefix(&format!("{name}: ")).unwrap_or(why);
                    format!("{name} couldn’t be reached. {}", logic::plain_error(why))
                }
            }
        })
        .collect();
    if lines.is_empty() {
        lines = problems.iter().map(|why| logic::plain_error(why)).collect();
    }
    lines.dedup();
    lines.join("\n")
}

/// The time on the app's clock when `then` was.
fn time_of(then: SystemTime) -> String {
    let ago = chrono::Duration::from_std(then.elapsed().unwrap_or_default()).unwrap_or_default();
    (logic::now() - ago).format("%H:%M").to_string()
}

pub struct Contacts {
    pub window: gtk::ApplicationWindow,
    pub backend: Arc<Backend>,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    detail: gtk::Box,
    /// The column of people, and the header and sheet beside it.
    people: gtk::Box,
    content: gtk::Box,
    /// The line over the column of people: the window buttons in Frost, and in a narrow window the actions too.
    head: gtk::Box,
    toolbar: gtk::Box,
    controls: gtk::WindowControls,
    /// Refresh and New contact, which go to the line the list is under.
    actions: gtk::Box,
    back: gtk::Button,
    title: gtk::Label,
    scope_label: gtk::Label,
    scope_count: gtk::Label,
    scope_button: gtk::MenuButton,
    status: gtk::Label,
    /// What couldn't be read, with the way to try again.
    problem: gtk::Box,
    problem_text: gtk::Label,
    again_button: gtk::Button,
    /// Next to an error that says the keyring is locked: asks the accounts service to unlock it.
    unlock: gtk::Button,
    /// "New contact", which has nowhere to put a contact until an address book exists.
    new: gtk::Button,
    /// Whether the last fetch failed, so an empty list says so rather than "no address books".
    failed: Cell<bool>,
    /// When the last fetch finished, so coming back to the window fetches again once it is stale.
    last_sync: Cell<Option<std::time::Instant>>,
    /// What each list row stands for: the contact's address on the server, or `None` for a letter heading.
    rows: RefCell<Vec<Option<Stored>>>,
    selected: RefCell<Option<String>>,
    shown: RefCell<Scope>,
    /// The person picked was asked for, not only passed over: a narrow window shows them.
    opened: Cell<bool>,
    /// Whether the window is one column, as it was last laid out.
    narrow: Cell<bool>,
    syncing: Cell<bool>,
    /// The accounts changed while a fetch was under way, which may have missed it: fetch once more.
    again: Cell<bool>,
    // What each page keeps, for the page's own file to fill.
    #[allow(dead_code)]
    card: card::State,
    #[allow(dead_code)]
    everyone: everyone::State,
    groups: groups::State,
    #[allow(dead_code)]
    theirtime: theirtime::State,
    #[allow(dead_code)]
    page_search: search::State,
    #[allow(dead_code)]
    states: states::State,
    /// The form the sheet holds while a contact is typed.
    pub(crate) editor: editor::State,
}

/// Whether the window is drawn in Frost: its buttons over the list, empty states and sections as cards.
fn is_frost(look: &theme::Look) -> bool {
    look.theme.design == Design::Frost
}

/// How often the window fetches by itself, and how stale it may get before coming back to it fetches.
const REFRESH_EVERY: u32 = 300;
const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// Makes a label that carries a message of any length keep to its column: it wraps by character, stops at
/// three lines and never asks for more width than `chars`.
pub fn tame(label: &gtk::Label, chars: i32) {
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_lines(3);
    label.set_max_width_chars(chars);
    label.set_width_chars(1);
}

/// An empty state: an icon over a caption, as the sheet's `.app-empty` draws it.
fn empty_state(icon: &str, caption: &str) -> gtk::Box {
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
    empty.add_css_class("app-empty");
    empty.set_halign(gtk::Align::Center);
    empty.append(&gtk::Image::from_icon_name(icon));
    empty.append(
        &gtk::Label::builder()
            .label(caption)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build(),
    );
    empty
}

fn clear(container: &impl IsA<gtk::Widget>) {
    while let Some(child) = container.first_child() {
        child.unparent();
    }
}

/// The day's sky as a card wears it, `height` high: what the head of the form stands on.
pub(crate) fn daylight(height: i32) -> gtk::DrawingArea {
    let sky = gtk::DrawingArea::builder()
        .content_height(height)
        .hexpand(true)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    sky.set_draw_func(|_, cr, width, height| {
        theirtime::sky(cr, width.into(), height.into(), false)
    });
    theme::redraw_on_change(&sky);
    sky
}

/// A round face with `initials`, in a colour chosen from `seed`.
fn avatar(initials: &str, seed: &str, size: i32) -> gtk::Overlay {
    let colour = kit::face_colour(seed, theme::CONTACT_FACES);
    kit::face(initials, colour, size)
}

/// Someone's face: the photograph their card holds, or else their initials on a colour of their own.
pub(super) fn face(contact: &Contact, size: i32) -> gtk::Widget {
    let Some(picture) = photograph(contact) else {
        return avatar(&logic::initials(contact), &logic::title(contact), size).upcast();
    };
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .css_classes(["face"])
        .build();
    area.set_draw_func(move |_, cr, width, height| {
        let (width, height) = (f64::from(width), f64::from(height));
        let (wide, tall) = (f64::from(picture.width()), f64::from(picture.height()));
        // The middle of the picture, filling the round.
        let scale = (width / wide).max(height / tall);
        cr.arc(
            width / 2.0,
            height / 2.0,
            width.min(height) / 2.0,
            0.0,
            std::f64::consts::TAU,
        );
        cr.clip();
        cr.translate((width - wide * scale) / 2.0, (height - tall * scale) / 2.0);
        cr.scale(scale, scale);
        cr.set_source_pixbuf(&picture, 0.0, 0.0);
        let _ = cr.paint();
    });
    area.upcast()
}

/// The widest or tallest a photograph is kept at: twice the largest face.
const PHOTO_KEPT: i32 = 192;

/// The card's photograph, decoded once: the list is drawn again at every letter typed.
fn photograph(contact: &Contact) -> Option<Pixbuf> {
    thread_local! {
        static DECODED: RefCell<HashMap<u64, Option<Pixbuf>>> = RefCell::default();
    }
    let mut hasher = DefaultHasher::new();
    let mut lines = contact
        .extra
        .iter()
        .filter(|line| line.to_ascii_uppercase().contains("PHOTO"))
        .peekable();
    lines.peek()?;
    lines.for_each(|line| line.hash(&mut hasher));
    let key = hasher.finish();
    if let Some(found) = DECODED.with_borrow(|decoded| decoded.get(&key).cloned()) {
        return found;
    }
    let picture = contact.photo().and_then(|bytes| {
        let loader = PixbufLoader::new();
        loader.connect_size_prepared(|loader, width, height| {
            let largest = width.max(height);
            if largest > PHOTO_KEPT {
                let fit = |side: i32| (side * PHOTO_KEPT / largest).max(1);
                loader.set_size(fit(width), fit(height));
            }
        });
        let written = loader.write(&bytes);
        let closed = loader.close();
        written.ok().and(closed.ok()).and_then(|()| loader.pixbuf())
    });
    DECODED.with_borrow_mut(|decoded| {
        if decoded.len() >= 1000 {
            decoded.clear();
        }
        decoded.insert(key, picture.clone());
    });
    picture
}

const REFRESH: &str = "view-refresh-symbolic";
const PEOPLE: &str = "M5.8 8.5A3.2 3.2 0 1 1 12.2 8.5A3.2 3.2 0 1 1 5.8 8.5ZM3 19A6 6 0 0 1 15 19M15.5 5.6A3.2 3.2 0 0 1 15.5 11.4M17.5 13.6A6 6 0 0 1 21 19";

fn orange(palette: &Palette) -> &str {
    &palette.sys_orange
}

/// Moves `widget` into `bar`, first or last of it.
fn place(widget: &impl IsA<gtk::Widget>, bar: &gtk::Box, last: bool) {
    let widget = widget.upcast_ref::<gtk::Widget>();
    if widget.parent().as_ref() != Some(bar.upcast_ref()) {
        if let Some(old) = widget.parent().and_downcast::<gtk::Box>() {
            old.remove(widget);
        }
        bar.append(widget);
    }
    if !last {
        if bar.first_child().as_ref() != Some(widget) {
            bar.reorder_child_after(widget, None::<&gtk::Widget>);
        }
    } else if let Some(end) = bar.last_child().filter(|end| end != widget) {
        bar.reorder_child_after(widget, Some(&end));
    }
}

impl Contacts {
    pub fn new(app: &gtk::Application, backend: Arc<Backend>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Contacts")
            .default_width(1000)
            .default_height(700)
            .build();
        window.add_css_class("contacts");
        app::adopt(&window);
        window.add_css_class("app-pane");
        // No title bar of GTK's: the list reaches the window's top, and the header is the content's first row.
        window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.add_css_class("list-head");
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search")
            .build();
        search.add_css_class("app-search");
        let scope_label = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let scope_count = gtk::Label::new(None);
        scope_count.add_css_class("count");
        let scope_line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        scope_line.append(&kit::tile(20, orange, PEOPLE));
        scope_line.append(&scope_label);
        scope_line.append(&scope_count);
        scope_line.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let scope_button = gtk::MenuButton::builder()
            .child(&scope_line)
            .popover(&gtk::Popover::builder().has_arrow(false).build())
            .tooltip_text("Who is shown")
            .css_classes(["scope"])
            .build();
        let list = gtk::ListBox::new();
        list.add_css_class("app-list");
        list.set_selection_mode(gtk::SelectionMode::Single);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let problem_text = gtk::Label::builder().xalign(0.0).build();
        tame(&problem_text, 32);
        problem_text.add_css_class("error");
        let unlock = gtk::Button::with_label("Unlock");
        let again_button = gtk::Button::with_label("Try again");
        for button in [&unlock, &again_button] {
            button.add_css_class("primary");
            button.set_halign(gtk::Align::Start);
        }
        let problem = gtk::Box::new(gtk::Orientation::Vertical, 8);
        problem.add_css_class("problem");
        problem.append(&problem_text);
        problem.append(&unlock);
        problem.append(&again_button);
        problem.set_visible(false);
        let status = gtk::Label::builder().xalign(0.0).build();
        tame(&status, 32);
        status.add_css_class("status");
        let people = gtk::Box::new(gtk::Orientation::Vertical, 0);
        people.add_css_class("people");
        people.add_css_class("app-sidebar");
        people.set_hexpand(false);
        people.append(&gtk::WindowHandle::builder().child(&head).build());
        people.append(&search);
        people.append(&scope_button);
        people.append(&scroller);
        people.append(&problem);
        people.append(&status);

        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.add_css_class("back");
        back.set_valign(gtk::Align::Center);
        back.set_tooltip_text(Some("Back"));
        back.update_property(&[gtk::accessible::Property::Label("Back")]);
        let title = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["app-title"])
            .build();
        let refresh = gtk::Button::from_icon_name(REFRESH);
        refresh.add_css_class("refresh");
        refresh.set_tooltip_text(Some("Refresh"));
        refresh.update_property(&[gtk::accessible::Property::Label("Refresh")]);
        let new = gtk::Button::with_label("New contact");
        new.add_css_class("primary");
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_valign(gtk::Align::Center);
        actions.set_halign(gtk::Align::End);
        actions.append(&refresh);
        actions.append(&new);
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        toolbar.add_css_class("toolbar");
        toolbar.add_css_class("app-header");
        toolbar.append(&back);
        toolbar.append(&title);
        toolbar.append(&actions);
        let detail = gtk::Box::new(gtk::Orientation::Vertical, 4);
        detail.add_css_class("detail");
        let detail_scroll = gtk::ScrolledWindow::builder()
            .child(&detail)
            .vexpand(true)
            .hexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sheet.add_css_class("app-content");
        sheet.add_css_class("app-sheet");
        sheet.set_overflow(gtk::Overflow::Hidden);
        sheet.append(&detail_scroll);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_hexpand(true);
        content.append(&gtk::WindowHandle::builder().child(&toolbar).build());
        content.append(&sheet);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.append(&people);
        root.append(&content);
        window.set_child(Some(&root));

        let me = Rc::new(Self {
            window,
            backend,
            search,
            list,
            detail,
            people,
            content,
            head,
            toolbar,
            controls: chrome::controls(true),
            actions,
            back,
            title,
            scope_label,
            scope_count,
            scope_button,
            status,
            problem,
            problem_text,
            again_button,
            unlock,
            new,
            failed: Cell::new(false),
            last_sync: Cell::new(None),
            rows: RefCell::default(),
            selected: RefCell::default(),
            shown: RefCell::default(),
            opened: Cell::new(false),
            narrow: Cell::new(false),
            syncing: Cell::new(false),
            again: Cell::new(false),
            card: Default::default(),
            everyone: Default::default(),
            groups: Default::default(),
            theirtime: Default::default(),
            page_search: Default::default(),
            states: Default::default(),
            editor: Default::default(),
        });
        let weak = Rc::downgrade(&me);
        me.search.connect_search_changed({
            let weak = weak.clone();
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.draw();
                }
            }
        });
        me.list.connect_row_selected({
            let weak = weak.clone();
            move |_, row| {
                let (Some(me), Some(row)) = (weak.upgrade(), row) else {
                    return;
                };
                let stored = me
                    .rows
                    .borrow()
                    .get(row.index() as usize)
                    .cloned()
                    .flatten();
                // Somebody else picked while a contact is typed is asked about first.
                if let Some(stored) = &stored
                    && !editor::lets_go(&me, &stored.url)
                {
                    me.mark(me.editor.edited());
                    return;
                }
                *me.selected.borrow_mut() = stored.as_ref().map(|stored| stored.url.clone());
                card::draw(&me, stored.as_ref());
                me.frame();
            }
        });
        me.list.connect_row_activated({
            let weak = weak.clone();
            move |_, _| {
                if let Some(me) = weak.upgrade() {
                    me.opened.set(true);
                    me.frame();
                }
            }
        });
        me.scope_button.popover().inspect(|popover| {
            let weak = weak.clone();
            popover.connect_show(move |popover| {
                if let Some(me) = weak.upgrade() {
                    popover.set_child(Some(&list::menu(&me, popover)));
                }
            });
        });
        me.back.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.go_back();
                }
            }
        });
        me.new.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(me) = weak.upgrade() {
                    editor::edit(&me, None);
                }
            }
        });
        for button in [&refresh, &me.again_button] {
            let weak = weak.clone();
            button.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.sync();
                }
            });
        }
        me.unlock.connect_clicked({
            let weak = weak.clone();
            move |button| {
                if let Some(me) = weak.upgrade() {
                    states::unlock(me, button);
                }
            }
        });
        search::connect(&me);
        // Narrow or wide is decided by the width the window was given.
        me.window.connect_realize({
            let weak = weak.clone();
            move |window| {
                let Some(surface) = window.surface() else {
                    return;
                };
                let weak = weak.clone();
                surface.connect_layout(move |_, _, _| {
                    let weak = weak.clone();
                    // After the window has taken the new size.
                    glib::idle_add_local_once(move || {
                        // Only a change: moving the parts lays the window out again.
                        if let Some(me) = weak.upgrade()
                            && me.is_narrow() != me.narrow.get()
                        {
                            me.frame();
                        }
                    });
                });
            }
        });
        // It fetches by itself: now and then, and when the window is come back to after a while.
        glib::timeout_add_seconds_local(REFRESH_EVERY, {
            let weak = weak.clone();
            move || match weak.upgrade() {
                Some(me) => {
                    me.sync();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
        me.window.connect_is_active_notify({
            let weak = weak.clone();
            move |window| {
                if let Some(me) = weak.upgrade()
                    && window.is_active()
                    && me
                        .last_sync
                        .get()
                        .is_some_and(|at| at.elapsed() > STALE_AFTER)
                {
                    me.sync();
                }
            }
        });
        // The window keeps this until it closes. Every button, search and sync holds it weakly, so without this it
        // went as soon as `new` returned: nothing ever loaded and the buttons did nothing. It lets go on
        // close-request, once GTK has the close in hand (this holds the window, so the window's own destroy would
        // never come while this held it).
        let keep = RefCell::new(Some(me.clone()));
        me.window.connect_close_request(move |_| {
            // What is typed is asked about before the window goes.
            let kept = keep.borrow().clone();
            if kept.is_some_and(|me| editor::keeps(&me)) {
                return glib::Propagation::Stop;
            }
            if let Some(me) = keep.borrow_mut().take() {
                glib::idle_add_local_once(move || drop(me));
            }
            glib::Propagation::Proceed
        });
        me.frame();
        let weak = Rc::downgrade(&me);
        theme::on_change(move |_| {
            if let Some(me) = weak.upgrade() {
                me.draw();
            }
        });
        let weak = Rc::downgrade(&me);
        glib::spawn_future_local(backend::follow_accounts(move || {
            if let Some(me) = weak.upgrade() {
                if me.syncing.get() {
                    me.again.set(true);
                } else {
                    me.sync();
                }
            }
        }));
        // Fetch before the first draw, so a list that is only empty because nothing has loaded yet says nothing.
        me.sync();
        me.draw();
        me
    }

    /// Whether the window is too narrow for two columns; before it has a size, the one it asks for counts.
    fn is_narrow(&self) -> bool {
        let width = self.window.width();
        let width = if width > 0 {
            width
        } else {
            self.window.default_width()
        };
        width < NARROW
    }

    /// Puts the window's parts where its width, its look and what is picked ask for them.
    fn frame(&self) {
        let narrow = self.is_narrow();
        self.narrow.set(narrow);
        let look = theme::look();
        let frost = is_frost(&look);
        let picked = self.selected.borrow().is_some();
        let editing = self.editor.title();
        let scope = self.shown.borrow().clone();
        // A form is in the sheet, whoever is picked. So is a person, or a group's page, that was asked for.
        let grouped = matches!(scope, Scope::Group { .. });
        let opened = editing.is_some() || ((picked || grouped) && self.opened.get());
        let view = view(narrow, opened, scope != Scope::Everyone);
        self.people.set_visible(view.list);
        self.content.set_visible(view.sheet);
        self.back.set_visible(view.back);
        self.people
            .set_size_request(if narrow { -1 } else { SIDE }, -1);
        self.people.set_hexpand(narrow);
        if narrow {
            self.window.add_css_class("narrow");
        } else {
            self.window.remove_css_class("narrow");
        }
        // Over the list alone, its line holds the actions; otherwise the sheet's header does.
        let over_list = view.list && !view.sheet;
        let bar = if over_list { &self.head } else { &self.toolbar };
        self.actions.set_hexpand(over_list);
        self.actions
            .set_visible(editing.is_none() && !(narrow && opened));
        place(&self.actions, bar, true);
        // Frost has the window buttons over the list, on the glass; Linen has them in the header.
        let bar = if view.list && (frost || over_list) {
            &self.head
        } else {
            &self.toolbar
        };
        place(&self.controls, bar, !frost && !look.theme.dots());
        self.head.set_visible(view.list && (frost || over_list));
        let person = self
            .rows
            .borrow()
            .iter()
            .flatten()
            .find(|stored| Some(&stored.url) == self.selected.borrow().as_ref())
            .map(|stored| logic::title(&stored.contact));
        let shown = match &scope {
            Scope::Everyone => "Everyone".to_owned(),
            Scope::Group { name, .. } => name.clone(),
            Scope::Book(url) => (self.backend.snapshot().iter())
                .find(|book| book.url == *url)
                .map_or_else(String::new, list::book_label),
        };
        self.scope_label.set_label(&shown);
        let searching = !self.search.text().is_empty();
        self.title
            .set_label(&match editing.map(str::to_owned).or(person) {
                Some(person) => person,
                None if searching => "Search".to_owned(),
                None => shown,
            });
        // The switcher is filled while the sheet shows what it names.
        if !narrow && !picked && !searching && editing.is_none() {
            // "current": filled, which the pane test knows to read as text on the accent.
            self.scope_button.add_css_class("current");
        } else {
            self.scope_button.remove_css_class("current");
        }
    }

    /// Gives the sheet to `form`, of the person at `url` or of nobody yet.
    pub(crate) fn take_sheet(self: &Rc<Self>, url: Option<&str>, form: &gtk::Box) {
        *self.selected.borrow_mut() = url.map(str::to_owned);
        self.opened.set(true);
        if url.is_none() {
            self.list.unselect_all();
        }
        clear(&self.detail);
        self.detail.append(form);
        self.frame();
    }

    /// The line over the sheet, where a form puts its buttons.
    pub(crate) fn header(&self) -> &gtk::Box {
        &self.toolbar
    }

    /// Puts the list's mark back on the person at `url`, the one being edited, or on nobody.
    fn mark(&self, url: Option<String>) {
        *self.selected.borrow_mut() = url.clone();
        let at = (self.rows.borrow().iter()).position(|row| {
            row.as_ref()
                .is_some_and(|row| Some(&row.url) == url.as_ref())
        });
        match at.and_then(|at| self.list.row_at_index(at as i32)) {
            Some(row) => self.list.select_row(Some(&row)),
            None => self.list.unselect_all(),
        }
    }

    /// Narrows the list to `scope`, with its page in the sheet.
    pub(super) fn show(self: &Rc<Self>, scope: Scope) {
        // A narrow window shows one thing at a time: a group is its page, anything else the list.
        let page = self.narrow.get() && matches!(scope, Scope::Group { .. });
        *self.shown.borrow_mut() = scope;
        *self.selected.borrow_mut() = None;
        self.opened.set(page);
        self.draw();
    }

    /// Picks the person at `url`, leaving the group or the search that keeps them out of the list.
    pub(super) fn open(self: &Rc<Self>, url: &str) {
        *self.selected.borrow_mut() = Some(url.to_owned());
        self.opened.set(true);
        let listed = self
            .rows
            .borrow()
            .iter()
            .flatten()
            .any(|row| row.url == url);
        if !listed {
            *self.shown.borrow_mut() = Scope::Everyone;
            self.search.set_text("");
        }
        self.draw();
        // Whoever was picked from the sheet is shown in the list too, once it is laid out.
        if let Some(row) = self.list.selected_row() {
            glib::timeout_add_local_once(Duration::from_millis(50), move || list::reveal(&row));
        }
    }

    /// From a person back to the list or their group's page, and from there to everyone.
    fn go_back(self: &Rc<Self>) {
        if self.editor.is_open() {
            return editor::leave(self, |_| {});
        }
        let narrow = self.narrow.get();
        let picked = self.selected.borrow().is_some();
        if picked && (narrow || *self.shown.borrow() != Scope::Everyone) {
            let scope = self.shown.borrow().clone();
            self.show(scope);
        } else {
            self.show(Scope::Everyone);
        }
    }

    /// Shows what is going on in the line under the list.
    fn show_status(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
        self.problem.set_visible(false);
    }

    /// Shows what went wrong in plain words (the raw message on hover), with an Unlock button if the keyring is
    /// what is locked and else a way to try again.
    fn show_error(&self, problems: &[String]) {
        let sources = self.backend.books();
        let read: Vec<(&str, &str, Option<String>)> = (sources.iter())
            .filter_map(|source: &Source| {
                let why = source.failure.as_ref()?;
                problems.contains(why).then(|| {
                    let at = source.at.map(time_of);
                    (source.account_name.as_str(), why.as_str(), at)
                })
            })
            .collect();
        self.problem_text.set_text(&trouble(&read, problems));
        self.problem_text
            .set_tooltip_text(Some(&problems.join("\n")));
        let locked = problems
            .iter()
            .any(|why| autark_accounts::secrets::is_locked(why));
        self.unlock.set_visible(locked);
        // With nobody to show, the list's own words come with the way to try again.
        let nobody = self.backend.snapshot().is_empty();
        self.again_button.set_visible(!locked && !nobody);
        self.problem.set_visible(true);
        self.status.set_visible(false);
    }

    /// Fetches every address book, then redraws.
    pub fn sync(self: &Rc<Self>) {
        if self.syncing.replace(true) {
            return;
        }
        let (backend, me) = (self.backend.clone(), Rc::downgrade(self));
        self.show_status("Syncing…");
        glib::spawn_future_local(async move {
            let problems = blocking::unblock(move || backend.refresh()).await;
            let Some(me) = me.upgrade() else { return };
            me.syncing.set(false);
            me.last_sync.set(Some(std::time::Instant::now()));
            me.failed.set(!problems.is_empty());
            if problems.is_empty() {
                me.problem.set_visible(false);
            } else {
                me.show_error(&problems);
            }
            me.draw();
            if me.again.replace(false) {
                me.sync();
            }
        });
    }

    /// Draws the list afresh, and the sheet with it.
    pub fn draw(self: &Rc<Self>) {
        list::draw(self);
        self.frame();
    }
}
#[cfg(test)]
mod frame {
    use super::*;

    fn up(list: bool, sheet: bool, back: bool) -> View {
        View { list, sheet, back }
    }

    #[test]
    fn a_narrow_window_is_one_column_with_a_way_back() {
        // Narrow, opened, scoped.
        assert_eq!(view(true, false, false), up(true, false, false));
        assert_eq!(view(true, true, false), up(false, true, true));
        assert_eq!(view(true, false, true), up(true, false, false));
        assert_eq!(view(false, false, false), up(true, true, false));
        assert_eq!(view(false, true, false), up(true, true, false));
        assert_eq!(view(false, false, true), up(true, true, true));
    }

    #[test]
    fn the_foot_says_what_to_do_about_a_server_that_sends_contacts_elsewhere() {
        let auth = autark_pim::dav::Auth::Bearer("t".into());
        let refused = autark_pim::dav::Dav::new(auth, "https://cloud.example.org/")
            .contacts("https://www.cloud.example.org/dav/")
            .unwrap_err();
        let why = format!("Home: {refused}");
        // With people from before still shown, and with none.
        for at in [Some("09:55".to_owned()), None] {
            assert_eq!(
                trouble(&[("Home", &why, at)], std::slice::from_ref(&why)),
                "Home’s server sends Contacts to www.cloud.example.org. If that is yours, set it as carddav in accounts.toml."
            );
        }
    }

    #[test]
    fn the_foot_counts_and_says_who_could_not_be_reached() {
        assert_eq!(count_line(24, 24), "24 contacts");
        assert_eq!(count_line(1, 1), "1 contact");
        assert_eq!(count_line(7, 24), "7 of 24 contacts");
        let why = "Work: http://x: the server answered 503".to_owned();
        let problems = [why.clone()];
        let at = Some("09:55".to_owned());
        assert_eq!(
            trouble(&[("Work", &why, at)], &problems),
            "Work couldn’t be reached. Its people are as they were at 09:55."
        );
        assert_eq!(
            trouble(&[("Work", &why, None)], &problems),
            "Work couldn’t be reached. http://x: the server answered 503"
        );
        let locked = "Work: the keyring is locked".to_owned();
        let at = Some("09:55".to_owned());
        assert_eq!(
            trouble(&[("Work", &locked, at)], std::slice::from_ref(&locked)),
            "The keyring is locked."
        );
        // Nothing to pin on an account: what went wrong, once.
        let bus = "the accounts service: ServiceUnknown".to_owned();
        assert_eq!(
            trouble(&[], &[bus.clone(), bus]),
            "Accounts isn't running. Try again."
        );
    }
}

/// Frost's window is one pane: the frame on the glass, the content on a sheet. Needs a display and a throwaway HOME
/// (tests/look/session.sh).
#[cfg(test)]
mod pane {
    use super::*;
    use crate::pane_check as check;

    fn books() -> Vec<backend::Book> {
        vec![backend::Book {
            account: "work".to_owned(),
            account_name: "Work".to_owned(),
            url: "http://localhost/book".to_owned(),
            name: "Contacts".to_owned(),
            contacts: ["Ada Lovelace", "Grace Hopper"]
                .map(|name| Stored {
                    url: name.to_owned(),
                    etag: String::new(),
                    contact: Contact {
                        name: name.to_owned(),
                        emails: vec!["someone@example.org".to_owned()],
                        ..Default::default()
                    },
                })
                .to_vec(),
        }]
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn frosts_window_is_one_pane() {
        let app = check::frost_app("org.autark.Contacts.PaneTest", crate::css::SHEET);
        let me = Contacts::new(&app, Arc::new(Backend::default()));
        me.window.present();
        check::spin();
        me.backend.hold(books());
        me.draw();
        me.show_status("Two people");
        check::spin();
        let palette = theme::look().palette.clone();
        let header = check::find(&me.window, "app-header");
        let people = check::find(&me.window, "people");
        check::pane(
            &me.window,
            &[me.detail.upcast_ref()],
            &[&header, &people],
            &palette.surface,
        );
        let seen = check::inks(&me.window);
        for word in ["someone@example.org", "Two people", "L"] {
            assert!(seen.contains(&word.to_owned()), "{word}: {seen:?}");
        }
        me.show_error(&["the server said no".to_owned()]);
        check::spin();
        check::inks(&me.window);
        check::error_has_a_fill(&me.window, &me.problem_text);

        // The first line after its letter is a person.
        let row = me.list.row_at_index(1).expect("a person");
        me.list.select_row(Some(&row));
        check::spin();
        check::inks(&me.window);
        check::ringed(&me.window, row.upcast_ref());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn whoever_is_opened_from_the_sheet_is_shown_in_the_list() {
        let app = check::frost_app("org.autark.Contacts.RevealTest", crate::css::SHEET);
        let me = Contacts::new(&app, Arc::new(Backend::default()));
        me.window.set_default_size(1000, 400);
        me.window.present();
        check::spin();
        let mut many = books();
        let one = many[0].contacts[0].clone();
        many[0].contacts = (10..50)
            .map(|at| {
                let mut person = one.clone();
                person.url = format!("Person {at}");
                person.contact.name = format!("Person {at}");
                person
            })
            .collect();
        me.backend.hold(many);
        me.draw();
        check::spin();

        me.open("Person 49");
        let end = std::time::Instant::now() + Duration::from_millis(500);
        while std::time::Instant::now() < end {
            glib::MainContext::default().iteration(false);
        }
        let row = me.list.selected_row().expect("picked");
        let scroller =
            (row.ancestor(gtk::ScrolledWindow::static_type())).expect("the list scrolls");
        let at = row.compute_bounds(&scroller).expect("in it");
        assert!(
            at.y() >= 0.0 && at.y() + at.height() <= scroller.height() as f32,
            "{at:?} in {}",
            scroller.height()
        );
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_sync_keeps_who_is_picked_and_a_narrow_window_goes_back() {
        let app = check::frost_app("org.autark.Contacts.NarrowTest", crate::css::SHEET);
        let me = Contacts::new(&app, Arc::new(Backend::default()));
        me.window.set_default_size(480, 700);
        me.window.present();
        check::spin();
        me.backend.hold(books());
        me.draw();
        check::spin();
        assert!(me.people.is_visible() && !me.content.is_visible());

        let row = me.list.row_at_index(1).expect("a person");
        me.list.select_row(Some(&row));
        me.list.emit_by_name::<()>("row-activated", &[&row]);
        check::spin();
        assert!(!me.people.is_visible() && me.content.is_visible() && me.back.is_visible());
        assert_eq!(me.title.label(), "Grace Hopper");
        // The window's dots stay dots in the header, beside buttons taller than they are.
        let dot = (check::all(me.window.upcast_ref()).into_iter())
            .find(|widget| widget.is::<gtk::Button>() && widget.has_css_class("close"))
            .expect("the close dot");
        assert!(
            dot.height() <= dot.width(),
            "{}x{}",
            dot.width(),
            dot.height()
        );

        me.draw();
        check::spin();
        assert_eq!(me.selected.borrow().as_deref(), Some("Grace Hopper"));
        assert!(me.content.is_visible(), "a redraw doesn't leave the person");

        me.back.emit_clicked();
        check::spin();
        assert!(me.people.is_visible() && !me.content.is_visible());
        assert!(me.selected.borrow().is_none());
    }
}
