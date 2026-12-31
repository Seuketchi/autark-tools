//! The contacts window: the people on the left, searchable and grouped by letter, and the selected person on the right.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use autark_common::app::{self, Header, HeaderRow};
use autark_common::theme::{self, Design, rgb};
use gtk::glib;
use gtk::prelude::*;

use crate::backend::{self, Backend, Stored};
use autark_pim::vcard::label;

use crate::{editor, logic};

pub struct Contacts {
    pub window: gtk::ApplicationWindow,
    pub backend: Arc<Backend>,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    detail: gtk::Box,
    status: gtk::Label,
    /// Next to an error that says the keyring is locked: asks the accounts service to unlock it.
    unlock: gtk::Button,
    /// Both looks' "New contact", which has nowhere to put a contact until an address book exists.
    new_buttons: [gtk::Button; 2],
    /// Whether the last fetch failed, so an empty list says so rather than "no address books".
    failed: std::cell::Cell<bool>,
    /// When the last fetch finished, so coming back to the window fetches again once it is stale.
    last_sync: std::cell::Cell<Option<std::time::Instant>>,
    /// What each list row stands for: the contact's address on the server, or `None` for a letter heading.
    rows: RefCell<Vec<Option<Stored>>>,
    selected: RefCell<Option<String>>,
    syncing: std::cell::Cell<bool>,
    /// The accounts changed while a fetch was under way, which may have missed it: fetch once more.
    again: std::cell::Cell<bool>,
    /// Linen's title bar, or Frost's header with its own "New contact": whichever the look asks for is the window's.
    linen_header: gtk::HeaderBar,
    frost_header: HeaderRow,
    /// Whether the window wears Frost's header now (`None` before the first `dress`).
    dressed: std::cell::Cell<Option<bool>>,
}

/// Whether the window is drawn in Frost: its header, empty states and sections as cards.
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

/// Shows `raw` (an error as the backend said it) as plain words, with the original as the tooltip.
pub fn say(label: &gtk::Label, raw: &[String]) {
    label.add_css_class("error");
    let mut plain: Vec<String> = raw.iter().map(|why| logic::plain_error(why)).collect();
    plain.dedup();
    label.set_text(&plain.join("  ·  "));
    label.set_tooltip_text(Some(&raw.join("\n")));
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

/// A round picture with the contact's initials, in a colour chosen from their name.
fn avatar(initials: &str, seed: &str, size: i32) -> gtk::DrawingArea {
    const COLOURS: [&str; 6] = [
        "#5B8DEF", "#E07A5F", "#3D9A6E", "#B565A7", "#D9A23B", "#4A9DB5",
    ];
    let hash = seed.bytes().fold(0usize, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(usize::from(byte))
    });
    let [r, g, b] = rgb(COLOURS[hash % COLOURS.len()]);
    let initials = initials.to_owned();
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .valign(gtk::Align::Center)
        .build();
    area.set_draw_func(move |_, cr, width, height| {
        let (w, h) = (f64::from(width), f64::from(height));
        cr.set_source_rgb(r, g, b);
        cr.arc(w / 2.0, h / 2.0, w.min(h) / 2.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.select_font_face(
            "sans-serif",
            gtk::cairo::FontSlant::Normal,
            gtk::cairo::FontWeight::Bold,
        );
        cr.set_font_size(h * 0.4);
        if let Ok(extents) = cr.text_extents(&initials) {
            cr.move_to(
                w / 2.0 - extents.width() / 2.0 - extents.x_bearing(),
                h / 2.0 + extents.height() / 2.0,
            );
            let _ = cr.show_text(&initials);
        }
    });
    area
}

impl Contacts {
    pub fn new(app: &gtk::Application, backend: Arc<Backend>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Contacts")
            .default_width(900)
            .default_height(640)
            .build();
        window.add_css_class("contacts");
        app::adopt(&window);
        window.add_css_class("app-pane");
        let linen_header = gtk::HeaderBar::new();
        let new = gtk::Button::with_label("New contact");
        new.add_css_class("primary");
        linen_header.pack_start(&new);
        let frost_new = gtk::Button::with_label("New contact");
        frost_new.add_css_class("primary");
        let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh.set_tooltip_text(Some("Refresh"));
        linen_header.pack_end(&refresh);
        let frost_refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
        frost_refresh.set_tooltip_text(Some("Refresh"));
        let frost_header = Header::new("Contacts")
            .end(&frost_refresh)
            .end(&frost_new)
            .build();

        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search")
            .build();
        search.add_css_class("app-search");
        let list = gtk::ListBox::new();
        list.add_css_class("app-list");
        list.set_selection_mode(gtk::SelectionMode::Single);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let status = gtk::Label::builder().xalign(0.0).build();
        tame(&status, 32);
        status.add_css_class("status");
        let unlock = gtk::Button::with_label("Unlock");
        unlock.add_css_class("primary");
        unlock.set_halign(gtk::Align::Start);
        unlock.set_margin_start(12);
        unlock.set_margin_bottom(8);
        unlock.set_visible(false);
        let people = gtk::Box::new(gtk::Orientation::Vertical, 0);
        people.add_css_class("people");
        people.add_css_class("app-sidebar");
        people.set_size_request(300, -1);
        people.set_hexpand(false);
        people.append(&search);
        people.append(&scroller);
        people.append(&status);
        people.append(&unlock);
        let detail = gtk::Box::new(gtk::Orientation::Vertical, 4);
        detail.add_css_class("detail");
        detail.add_css_class("app-content");
        detail.add_css_class("app-sheet");
        detail.set_overflow(gtk::Overflow::Hidden);
        detail.set_hexpand(true);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.append(&people);
        root.append(&detail);
        window.set_child(Some(&root));

        let me = Rc::new(Self {
            window,
            backend,
            search,
            list,
            detail,
            status,
            unlock,
            new_buttons: [new.clone(), frost_new.clone()],
            failed: std::cell::Cell::new(false),
            last_sync: std::cell::Cell::new(None),
            rows: RefCell::default(),
            selected: RefCell::default(),
            syncing: std::cell::Cell::new(false),
            again: std::cell::Cell::new(false),
            linen_header,
            frost_header,
            dressed: std::cell::Cell::new(None),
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
                *me.selected.borrow_mut() = stored.as_ref().map(|stored| stored.url.clone());
                me.draw_detail(stored.as_ref());
            }
        });
        for button in [&new, &frost_new] {
            let weak = weak.clone();
            button.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    editor::open(&me, None);
                }
            });
        }
        for button in [&refresh, &frost_refresh] {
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
                let Some(me) = weak.upgrade() else { return };
                button.set_sensitive(false);
                glib::spawn_future_local(async move {
                    let result = blocking::unblock(backend::unlock).await;
                    me.unlock.set_sensitive(true);
                    match result {
                        Ok(()) => me.sync(),
                        Err(why) => me.show_error(&[why]),
                    }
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
            if let Some(me) = keep.borrow_mut().take() {
                glib::idle_add_local_once(move || drop(me));
            }
            glib::Propagation::Proceed
        });
        me.dress(is_frost(&theme::look()));
        let weak = Rc::downgrade(&me);
        theme::on_change(move |look| {
            if let Some(me) = weak.upgrade() {
                me.dress(is_frost(look));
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

    /// Puts on Linen's title bar, or Frost's header, when the look asks for the other.
    fn dress(&self, frost: bool) {
        if self.dressed.replace(Some(frost)) == Some(frost) {
            return;
        }
        if frost {
            self.window.set_titlebar(Some(&self.frost_header.handle));
        } else {
            self.window.set_titlebar(Some(&self.linen_header));
        }
    }

    /// Shows a message in the status line, not as an error.
    fn show_status(&self, text: &str) {
        self.status.remove_css_class("error");
        self.status.set_tooltip_text(None);
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
        self.unlock.set_visible(false);
    }

    /// Shows what went wrong in plain words (the raw message on hover), with an Unlock button if the keyring is
    /// what is locked.
    fn show_error(&self, problems: &[String]) {
        say(&self.status, problems);
        self.status.set_visible(true);
        self.unlock.set_visible(
            problems
                .iter()
                .any(|why| autark_accounts::secrets::is_locked(why)),
        );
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
                let books = me.backend.snapshot();
                let total: usize = books.iter().map(|book| book.contacts.len()).sum();
                // With no address book the list says so, with the button to add one; once is enough.
                me.show_status(&if books.is_empty() {
                    String::new()
                } else {
                    format!("{total} contact{}", if total == 1 { "" } else { "s" })
                });
            } else {
                me.show_error(&problems);
            }
            me.draw();
            if me.again.replace(false) {
                me.sync();
            }
        });
    }

    /// Everyone matching the search, in order.
    fn people(&self) -> Vec<Stored> {
        let query = self.search.text().to_string();
        let mut people: Vec<Stored> = self
            .backend
            .snapshot()
            .into_iter()
            .flat_map(|book| book.contacts)
            .filter(|stored| logic::matches(&stored.contact, &query))
            .collect();
        people.sort_by_key(|stored| logic::sort_key(&stored.contact));
        people
    }

    pub fn draw(self: &Rc<Self>) {
        let people = self.people();
        let keep = self.selected.borrow().clone();
        self.list.remove_all();
        let mut rows: Vec<Option<Stored>> = Vec::new();
        let mut letter = None;
        let mut select = None;
        for stored in people {
            let section = logic::section(&stored.contact);
            if letter != Some(section) {
                letter = Some(section);
                let heading = gtk::Label::builder()
                    .label(section.to_string())
                    .xalign(0.0)
                    .build();
                heading.add_css_class("letter");
                heading.add_css_class("app-section");
                let row = gtk::ListBoxRow::builder()
                    .child(&heading)
                    .selectable(false)
                    .activatable(false)
                    .css_classes(["heading"])
                    .build();
                self.list.append(&row);
                rows.push(None);
            }
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let title = logic::title(&stored.contact);
            line.append(&avatar(&logic::initials(&stored.contact), &title, 32));
            let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
            text.append(
                &gtk::Label::builder()
                    .label(&title)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build(),
            );
            let sub = stored
                .contact
                .emails
                .first()
                .or(stored.contact.phones.first())
                .cloned()
                .unwrap_or_else(|| stored.contact.organisation.clone());
            if !sub.is_empty() && sub != title {
                let sub = gtk::Label::builder()
                    .label(sub)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                sub.add_css_class("sub");
                text.append(&sub);
            }
            line.append(&text);
            let row = gtk::ListBoxRow::builder().child(&line).build();
            self.list.append(&row);
            if keep.as_deref() == Some(stored.url.as_str()) {
                select = Some(row);
            }
            rows.push(Some(stored));
        }
        let books = self.backend.snapshot();
        for button in &self.new_buttons {
            button.set_sensitive(!books.is_empty());
        }
        if rows.is_empty() && !self.syncing.get() {
            let query = self.search.text();
            let empty = if books.is_empty() && self.failed.get() {
                let empty = empty_state("dialog-warning-symbolic", "Contacts couldn't be loaded.");
                let again = gtk::Button::with_label("Try again");
                again.set_halign(gtk::Align::Center);
                let weak = Rc::downgrade(self);
                again.connect_clicked(move |_| {
                    if let Some(me) = weak.upgrade() {
                        me.sync();
                    }
                });
                empty.append(&again);
                empty
            } else if books.is_empty() {
                let empty = empty_state(
                    "x-office-address-book-symbolic",
                    "No address books yet. Add an account to see your contacts here.",
                );
                let add = gtk::Button::with_label("Add account");
                add.add_css_class("primary");
                add.set_halign(gtk::Align::Center);
                // Accounts are added in Settings; `follow_accounts` brings the new one here.
                add.connect_clicked(|_| {
                    autark_common::launch::run_later("contacts", &["autark-settings", "accounts"]);
                });
                empty.append(&add);
                empty
            } else if !query.is_empty() {
                empty_state(
                    "system-search-symbolic",
                    &format!("No contacts match “{query}”."),
                )
            } else {
                let empty = empty_state("x-office-address-book-symbolic", "No contacts yet.");
                let add = gtk::Button::with_label("New contact");
                add.add_css_class("primary");
                add.set_halign(gtk::Align::Center);
                let weak = Rc::downgrade(self);
                add.connect_clicked(move |_| {
                    if let Some(me) = weak.upgrade() {
                        editor::open(&me, None);
                    }
                });
                empty.append(&add);
                empty
            };
            self.list.append(
                &gtk::ListBoxRow::builder()
                    .child(&empty)
                    .selectable(false)
                    .activatable(false)
                    .css_classes(["heading"])
                    .build(),
            );
            rows.push(None);
        }
        *self.rows.borrow_mut() = rows;
        match select {
            Some(row) => self.list.select_row(Some(&row)),
            None => {
                *self.selected.borrow_mut() = None;
                self.draw_detail(None);
            }
        }
    }

    fn draw_detail(self: &Rc<Self>, stored: Option<&Stored>) {
        clear(&self.detail);
        let frost = is_frost(&theme::look());
        let Some(stored) = stored else {
            if frost {
                let empty = empty_state("avatar-default-symbolic", "Select a contact.");
                empty.set_vexpand(true);
                empty.set_valign(gtk::Align::Center);
                self.detail.append(&empty);
                return;
            }
            let empty = gtk::Label::builder()
                .label("Select a contact.")
                .xalign(0.0)
                .build();
            empty.add_css_class("empty");
            self.detail.append(&empty);
            return;
        };
        let contact = &stored.contact;
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        top.append(&avatar(
            &logic::initials(contact),
            &logic::title(contact),
            72,
        ));
        let names = gtk::Box::new(gtk::Orientation::Vertical, 2);
        names.set_valign(gtk::Align::Center);
        let name = gtk::Label::builder()
            .label(logic::title(contact))
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .build();
        name.add_css_class("name");
        names.append(&name);
        if !contact.organisation.is_empty() && contact.name.trim() != "" {
            let org = gtk::Label::builder()
                .label(&contact.organisation)
                .xalign(0.0)
                .build();
            org.add_css_class("org");
            names.append(&org);
        }
        top.append(&names);
        self.detail.append(&top);
        // Each value with the label the server gave it (Work, Mobile, Home), if any.
        let section = |title: &str, values: &[(String, String)]| {
            if values.is_empty() {
                return;
            }
            let row_of = |value: &str, kind: &str, css: &str| {
                let text = gtk::Label::builder()
                    .label(value)
                    .xalign(0.0)
                    .hexpand(true)
                    .selectable(true)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .build();
                text.add_css_class("value");
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                row.add_css_class(css);
                row.append(&text);
                if !kind.is_empty() {
                    let kind = gtk::Label::builder()
                        .label(kind)
                        .valign(gtk::Align::Start)
                        .build();
                    kind.add_css_class("kind");
                    row.append(&kind);
                }
                row
            };
            let label = gtk::Label::builder().label(title).xalign(0.0).build();
            label.add_css_class("field-label");
            if frost {
                // Frost: the label as a section heading over a card with one row a value.
                label.add_css_class("app-section");
                self.detail.append(&label);
                let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
                card.add_css_class("app-group");
                for (value, kind) in values {
                    card.append(&row_of(value, kind, "app-row"));
                }
                self.detail.append(&card);
                return;
            }
            self.detail.append(&label);
            for (value, kind) in values {
                self.detail.append(&row_of(value, kind, "line"));
            }
        };
        let labelled = |values: &[String], heads: &[String]| -> Vec<(String, String)> {
            values
                .iter()
                .enumerate()
                .map(|(at, value)| {
                    let kind = heads.get(at).map_or_else(String::new, |head| label(head));
                    (value.clone(), kind)
                })
                .collect()
        };
        section("Email", &labelled(&contact.emails, &contact.email_heads));
        section("Phone", &labelled(&contact.phones, &contact.phone_heads));
        section(
            "Notes",
            &if contact.note.is_empty() {
                Vec::new()
            } else {
                vec![(contact.note.clone(), String::new())]
            },
        );
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_margin_top(24);
        let edit = gtk::Button::with_label("Edit");
        let delete = gtk::Button::with_label("Delete");
        delete.add_css_class("danger");
        delete.add_css_class("destructive");
        buttons.append(&edit);
        buttons.append(&delete);
        self.detail.append(&buttons);
        let (weak, stored_for_edit) = (Rc::downgrade(self), stored.clone());
        edit.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                editor::open(&me, Some(stored_for_edit.clone()));
            }
        });
        // Delete asks first, in place of the buttons: it can't be undone, and the server's copy goes too.
        let (weak, stored_for_delete) = (Rc::downgrade(self), stored.clone());
        let row = buttons.clone();
        delete.connect_clicked(move |_| {
            let Some(me) = weak.upgrade() else { return };
            clear(&row);
            let ask = gtk::Label::builder()
                .label("Delete this contact?")
                .xalign(0.0)
                .valign(gtk::Align::Center)
                .build();
            ask.add_css_class("ask");
            let sure = gtk::Button::with_label("Delete");
            sure.add_css_class("danger");
            sure.add_css_class("destructive");
            let keep = gtk::Button::with_label("Cancel");
            row.append(&ask);
            row.append(&sure);
            row.append(&keep);
            keep.grab_focus();
            // Escape is Cancel.
            let escape = gtk::EventControllerKey::new();
            let (weak, stored) = (Rc::downgrade(&me), stored_for_delete.clone());
            escape.connect_key_pressed(move |_, key, _, _| {
                if key != gtk::gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                if let Some(me) = weak.upgrade() {
                    me.draw_detail(Some(&stored));
                }
                glib::Propagation::Stop
            });
            row.add_controller(escape);
            let (weak, stored) = (Rc::downgrade(&me), stored_for_delete.clone());
            keep.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.draw_detail(Some(&stored));
                }
            });
            let (weak, stored) = (Rc::downgrade(&me), stored_for_delete.clone());
            sure.connect_clicked(move |button| {
                let Some(me) = weak.upgrade() else { return };
                button.set_sensitive(false);
                let (backend, stored) = (me.backend.clone(), stored.clone());
                glib::spawn_future_local(async move {
                    let url = stored.url.clone();
                    match blocking::unblock(move || backend.delete(&url)).await {
                        Ok(()) => me.draw(),
                        Err(why) => {
                            me.show_error(&[why]);
                            me.draw_detail(Some(&stored));
                        }
                    }
                });
            });
        });
    }
}

/// Frost's window is one pane: the frame on the glass, the content on a sheet. Needs a display and a throwaway HOME
/// (tests/look/session.sh).
#[cfg(test)]
mod pane {
    use super::*;
    use crate::pane_check as check;

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn frosts_window_is_one_pane() {
        let app = check::frost_app("org.autark.Contacts.PaneTest", include_str!("contacts.css"));
        let me = Contacts::new(&app, Arc::new(Backend::default()));
        me.window.present();
        check::spin();
        me.backend.hold(vec![backend::Book {
            account: "work".to_owned(),
            account_name: "Work".to_owned(),
            url: "http://localhost/book".to_owned(),
            name: "Contacts".to_owned(),
            contacts: ["Ada Lovelace", "Grace Hopper"]
                .map(|name| Stored {
                    url: name.to_owned(),
                    etag: String::new(),
                    contact: autark_pim::vcard::Contact {
                        name: name.to_owned(),
                        emails: vec!["someone@example.org".to_owned()],
                        ..Default::default()
                    },
                })
                .to_vec(),
        }]);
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
        check::error_has_a_fill(&me.window, &me.status);

        // The first line after its letter is a person.
        let row = me.list.row_at_index(1).expect("a person");
        me.list.select_row(Some(&row));
        check::spin();
        check::inks(&me.window);
        check::ringed(&me.window, row.upcast_ref());
    }
}
