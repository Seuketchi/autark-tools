//! The Notifications page: the notifications `autark-notifyd` keeps, as cards. The daemon serves them as
//! `org.autark.Notifications1` (`KeptItems`, `Dismiss`, `Clear`, `Open` and the signal `KeptChanged`); this page only draws
//! them. Each card has the app's icon, its name, how long ago, the title and the body, with Open and dismiss; "Clear all"
//! asks first, inside the page.
//!
//! Nothing is read from the bus while the page is not the one shown: `set_active(true)` lists what is kept and listens for
//! `KeptChanged`, and `set_active(false)` drops both and the cards. There is no timer. A notification that arrives
//! shows as a banner (see [`super::super::banner`]), but not while this page lists it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures_util::StreamExt;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use super::clipboard::ago;
use super::{ModulePage, PageEvent};

/// This page's module.
pub const PAGE: &str = "notifications";

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    Some(Page::new())
}

// ---------------------------------------------------------------------------------------------------------------------
// The model: what `KeptItems` says, and the words on a card. No widgets.

/// What `KeptItems` gives for one notification: id, app name, icon, summary, body and when it came (Unix seconds).
type Row = (u32, String, String, String, String, i64);

/// A kept notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: u32,
    pub app: String,
    /// An icon name or a file path, as the sender gave it.
    pub icon: String,
    pub summary: String,
    pub body: String,
    pub at: u64,
}

impl From<Row> for Item {
    fn from((id, app, icon, summary, body, at): Row) -> Item {
        Item {
            id,
            app,
            icon,
            summary,
            body,
            at: at.max(0) as u64,
        }
    }
}

impl Item {
    /// The body as Pango markup if it is valid markup (the spec allows a little), else `None` and it is shown as plain
    /// text.
    pub fn body_markup(&self) -> Option<&str> {
        (!self.body.is_empty() && gtk::pango::parse_markup(&self.body, '\0').is_ok())
            .then_some(self.body.as_str())
    }

    /// The letter on the tile that stands in for an icon the theme does not have.
    pub fn initial(&self) -> String {
        self.app
            .chars()
            .find(|c| !c.is_whitespace())
            .map_or_else(|| "•".to_owned(), |c| c.to_uppercase().to_string())
    }

    /// The icon names to try, best first: the one the sender gave, then one made of the app's name (`Clock` finds `clock`
    /// or `autark-clock`).
    pub fn icon_names(&self) -> Vec<String> {
        let app = self.app.trim().to_lowercase().replace(' ', "-");
        let given = self.icon.strip_prefix("file://").unwrap_or(&self.icon);
        let mut names = vec![given.to_owned()];
        if !app.is_empty() {
            names.push(format!("autark-{app}"));
            names.push(app);
        }
        names.retain(|name| !name.is_empty());
        names
    }
}

/// The question before "Clear all".
pub fn clear_question(count: usize) -> String {
    match count {
        1 => "Clear this notification?".to_owned(),
        n => format!("Clear all {n} notifications?"),
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The bus.

#[zbus::proxy(
    interface = "org.autark.Notifications1",
    default_service = "org.autark.Notifications1",
    default_path = "/org/autark/Notifications"
)]
trait Notifications1 {
    fn kept_items(&self) -> zbus::Result<Vec<Row>>;
    fn dismiss(&self, id: u32) -> zbus::Result<()>;
    fn clear(&self) -> zbus::Result<()>;
    fn open(&self, id: u32) -> zbus::Result<()>;
    #[zbus(signal)]
    fn kept_changed(&self) -> zbus::Result<()>;
}

// ---------------------------------------------------------------------------------------------------------------------
// The page.

/// The height the list may take before it scrolls, in px.
const LIST_HEIGHT: i32 = 360;

/// How the page reaches the Island.
type Tell = Rc<dyn Fn(PageEvent)>;

pub struct Page {
    widget: gtk::Box,
    top: gtk::Box,
    clear: gtk::Button,
    confirm: gtk::Box,
    ask: gtk::Label,
    list: gtk::Box,
    empty: gtk::Label,
    items: RefCell<Vec<Item>>,
    proxy: RefCell<Option<Notifications1Proxy<'static>>>,
    follower: RefCell<Option<glib::JoinHandle<()>>>,
    on_event: RefCell<Option<Tell>>,
    active: Cell<bool>,
    me: std::rc::Weak<Page>,
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.add_css_class("island-quick");
    button.add_css_class("island-note-button");
    button.set_tooltip_text(Some(tip));
    crate::island::speak::name(&button, tip);
    button.set_focusable(false);
    button
}

impl Page {
    fn new() -> Rc<Page> {
        autark_common::theme::install(include_str!("notifications.css"));
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.add_css_class("island-notifications");

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let clear = icon_button("lucide-eraser-symbolic", "Clear all notifications");
        top.append(&clear);

        let confirm = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        confirm.add_css_class("island-card");
        let ask = gtk::Label::new(None);
        ask.set_hexpand(true);
        ask.set_xalign(0.0);
        ask.add_css_class("island-small");
        let yes = gtk::Button::with_label("Clear");
        let no = gtk::Button::with_label("Cancel");
        for button in [&yes, &no] {
            button.add_css_class("island-choice");
            button.set_focusable(false);
        }
        confirm.append(&ask);
        confirm.append(&no);
        confirm.append(&yes);
        confirm.set_visible(false);
        widget.append(&confirm);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let empty = gtk::Label::new(None);
        empty.add_css_class("island-caption");
        empty.set_margin_top(18);
        empty.set_margin_bottom(18);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&list);
        content.append(&empty);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_propagate_natural_height(true);
        scroller.set_max_content_height(LIST_HEIGHT);
        scroller.set_child(Some(&content));
        scroller.add_css_class("island-scroll");
        widget.append(&scroller);

        let page = Rc::new_cyclic(|me| Page {
            me: me.clone(),
            widget,
            top,
            clear: clear.clone(),
            confirm,
            ask,
            list,
            empty,
            items: RefCell::default(),
            proxy: RefCell::default(),
            follower: RefCell::default(),
            on_event: RefCell::default(),
            active: Cell::new(false),
        });

        clear.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                let Some(page) = page.upgrade() else { return };
                let count = page.items.borrow().len();
                if count == 0 {
                    return;
                }
                page.ask.set_text(&clear_question(count));
                page.confirm.set_visible(true);
                page.tell(PageEvent::Changed);
            }
        });
        no.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.confirm.set_visible(false);
                    page.tell(PageEvent::Changed);
                }
            }
        });
        yes.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                let Some(page) = page.upgrade() else { return };
                page.confirm.set_visible(false);
                page.call(|proxy| async move { proxy.clear().await });
                page.tell(PageEvent::Changed);
            }
        });
        page
    }

    fn tell(&self, event: PageEvent) {
        let f = self.on_event.borrow().clone();
        if let Some(f) = f {
            f(event);
        }
    }

    /// Runs a call on the service, off the call stack; a failure is only printed.
    fn call<F, Fut>(&self, make: F)
    where
        F: FnOnce(Notifications1Proxy<'static>) -> Fut + 'static,
        Fut: std::future::Future<Output = zbus::Result<()>> + 'static,
    {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Err(err) = make(proxy).await {
                eprintln!("island: notifications page: {err}");
            }
        });
    }

    /// Shows what was listed, or says the daemon is out of reach.
    fn show(self: &Rc<Self>, listed: Result<Vec<Row>, String>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let items: Vec<Item> = match listed {
            Ok(rows) => {
                self.empty.set_text("No notifications");
                rows.into_iter().map(Item::from).collect()
            }
            Err(err) => {
                eprintln!("island: notifications page: {err}");
                self.empty.set_text("Notifications are not running");
                Vec::new()
            }
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        for item in &items {
            self.list.append(&self.card(item, now));
        }
        self.empty.set_visible(items.is_empty());
        if items.is_empty() {
            self.confirm.set_visible(false);
        } else if self.confirm.is_visible() {
            self.ask.set_text(&clear_question(items.len()));
        }
        self.clear.set_sensitive(!items.is_empty());
        *self.items.borrow_mut() = items;
        self.tell(PageEvent::Changed);
    }

    /// One card.
    fn card(self: &Rc<Self>, item: &Item, now: u64) -> gtk::Box {
        let card = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        card.add_css_class("island-note");
        card.append(&icon(item));

        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let app = gtk::Label::new(Some(&item.app));
        app.set_xalign(0.0);
        app.set_hexpand(true);
        app.set_ellipsize(gtk::pango::EllipsizeMode::End);
        app.add_css_class("island-caption");
        app.add_css_class("island-small");
        let when = gtk::Label::new(Some(&ago(now, item.at)));
        when.add_css_class("island-caption");
        when.add_css_class("island-small");
        head.append(&app);
        head.append(&when);
        text.append(&head);

        let summary = gtk::Label::new(Some(&item.summary));
        summary.set_xalign(0.0);
        summary.set_wrap(true);
        summary.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        summary.set_max_width_chars(1);
        summary.add_css_class("island-note-summary");
        text.append(&summary);
        if !item.body.is_empty() {
            let body = gtk::Label::new(None);
            body.set_xalign(0.0);
            body.set_wrap(true);
            body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            body.set_lines(3);
            body.set_ellipsize(gtk::pango::EllipsizeMode::End);
            body.set_max_width_chars(1);
            match item.body_markup() {
                Some(markup) => body.set_markup(markup),
                None => body.set_text(&item.body),
            }
            body.add_css_class("island-note-body");
            text.append(&body);
        }
        card.append(&text);

        let buttons = gtk::Box::new(gtk::Orientation::Vertical, 4);
        buttons.set_valign(gtk::Align::Start);
        let open = icon_button("lucide-folder-open-symbolic", "Open");
        let dismiss = icon_button("lucide-x-symbolic", "Dismiss");
        let what = crate::island::speak::short(&format!("{}: {}", item.app, item.summary));
        crate::island::speak::name(&open, &format!("Open notification from {what}"));
        crate::island::speak::name(&dismiss, &format!("Dismiss notification from {what}"));
        buttons.append(&open);
        buttons.append(&dismiss);
        card.append(&buttons);

        let id = item.id;
        open.connect_clicked({
            let page = Rc::downgrade(self);
            move |_| {
                let Some(page) = page.upgrade() else { return };
                page.call(move |proxy| async move { proxy.open(id).await });
                page.tell(PageEvent::Close);
            }
        });
        dismiss.connect_clicked({
            let page = Rc::downgrade(self);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.call(move |proxy| async move { proxy.dismiss(id).await });
                }
            }
        });
        card
    }
}

/// The app's icon: a picture from a path, or one the theme has, else a tile with the app's initial.
pub fn icon(item: &Item) -> gtk::Widget {
    let theme = gdk::Display::default().map(|display| gtk::IconTheme::for_display(&display));
    let given = item.icon.strip_prefix("file://").unwrap_or(&item.icon);
    let image = if given.starts_with('/') {
        Some(gtk::Image::from_file(given))
    } else {
        theme.and_then(|theme| {
            item.icon_names()
                .into_iter()
                .find(|name| theme.has_icon(name))
                .map(|name| gtk::Image::from_icon_name(&name))
        })
    };
    if let Some(image) = image {
        image.set_pixel_size(32);
        image.set_valign(gtk::Align::Start);
        image.add_css_class("island-note-icon");
        return image.upcast();
    }
    let tile = gtk::Label::new(Some(&item.initial()));
    tile.add_css_class("island-note-tile");
    tile.set_valign(gtk::Align::Start);
    tile.upcast()
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if !active {
            if let Some(follower) = self.follower.borrow_mut().take() {
                follower.abort();
            }
            *self.proxy.borrow_mut() = None;
            self.items.borrow_mut().clear();
            while let Some(child) = self.list.first_child() {
                self.list.remove(&child);
            }
            self.confirm.set_visible(false);
            return;
        }
        self.empty.set_text("Reading the notifications…");
        self.empty.set_visible(true);
        let weak = self.me.clone();
        *self.follower.borrow_mut() = Some(glib::spawn_future_local(async move {
            let proxy = match zbus::Connection::session().await {
                Ok(connection) => Notifications1Proxy::new(&connection).await,
                Err(err) => Err(err),
            };
            let proxy = match proxy {
                Ok(proxy) => proxy,
                Err(err) => {
                    if let Some(page) = weak.upgrade() {
                        page.show(Err(err.to_string()));
                    }
                    return;
                }
            };
            if let Some(page) = weak.upgrade() {
                *page.proxy.borrow_mut() = Some(proxy.clone());
            }
            // Read once now, again at every `KeptChanged`, and again when the daemon appears on the bus.
            let changed = proxy
                .receive_kept_changed()
                .await
                .map(|stream| stream.map(|_| ()));
            let owner = proxy
                .inner()
                .receive_owner_changed()
                .await
                .map(|stream| stream.map(|_| ()));
            let (Ok(changed), Ok(owner)) = (changed, owner) else {
                if let Some(page) = weak.upgrade() {
                    page.show(Err("could not listen for changes".to_owned()));
                }
                return;
            };
            let mut events = futures_util::stream::select(changed, owner);
            loop {
                let listed = proxy.kept_items().await.map_err(|err| err.to_string());
                let Some(page) = weak.upgrade() else { return };
                page.show(listed);
                drop(page);
                if events.next().await.is_none() {
                    return;
                }
            }
        }));
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.on_event.borrow_mut() = Some(f);
    }

    fn title_extra(&self) -> Option<gtk::Widget> {
        Some(self.top.clone().upcast())
    }

    fn escape(&self) -> bool {
        if self.confirm.is_visible() {
            self.confirm.set_visible(false);
            return true;
        }
        false
    }
}

/// The page with one notification, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let page = Page::new();
    page.show(Ok(vec![(
        1,
        "Mail".into(),
        String::new(),
        "Lunch?".into(),
        "At noon".into(),
        0,
    )]));
    page.widget.clone().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(app: &str, icon: &str, body: &str) -> Item {
        Item {
            id: 1,
            app: app.to_owned(),
            icon: icon.to_owned(),
            summary: "Title".to_owned(),
            body: body.to_owned(),
            at: 100,
        }
    }

    #[test]
    fn a_row_from_the_daemon_becomes_an_item() {
        let row: Row = (
            9,
            "Clock".into(),
            "clock".into(),
            "Timer".into(),
            "Done".into(),
            1_000,
        );
        let item = Item::from(row);
        assert_eq!((item.id, item.at), (9, 1_000));
        assert_eq!(item.summary, "Timer");
        // A time before the epoch is not a huge one.
        assert_eq!(
            Item::from((
                1,
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                -5
            ))
            .at,
            0
        );
    }

    #[test]
    fn a_body_is_markup_only_when_it_parses() {
        assert_eq!(
            item("A", "", "<b>hi</b> there").body_markup(),
            Some("<b>hi</b> there")
        );
        assert_eq!(item("A", "", "plain & simple").body_markup(), None);
        assert_eq!(item("A", "", "<b>open").body_markup(), None);
        assert_eq!(item("A", "", "").body_markup(), None);
    }

    #[test]
    fn the_tile_has_the_apps_first_letter() {
        assert_eq!(item("clock", "", "").initial(), "C");
        assert_eq!(item("  mail", "", "").initial(), "M");
        assert_eq!(item("", "", "").initial(), "•");
        assert_eq!(item("élan", "", "").initial(), "É");
    }

    #[test]
    fn the_icon_is_the_senders_then_one_named_for_the_app() {
        assert_eq!(
            item("Screen Shot", "camera", "").icon_names(),
            ["camera", "autark-screen-shot", "screen-shot"]
        );
        assert_eq!(
            item("Clock", "file:///x/a.png", "").icon_names()[0],
            "/x/a.png"
        );
        assert_eq!(
            item("Clock", "", "").icon_names(),
            ["autark-clock", "clock"]
        );
        assert!(item("", "", "").icon_names().is_empty());
    }

    #[test]
    fn the_question_counts_what_is_cleared() {
        assert_eq!(clear_question(1), "Clear this notification?");
        assert_eq!(clear_question(12), "Clear all 12 notifications?");
    }
}
