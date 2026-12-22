//! The Clipboard page: the history the launcher keeps, as cards. The launcher serves it as `org.autark.Clipboard1`
//! (`List`, `Copy`, `Pin`, `Delete`, `Clear` and the signal `Changed`); this page only draws it. Nothing is read from
//! the bus while the page is not the one shown: `set_active(true)` lists the history and listens for `Changed`, and
//! `set_active(false)` drops both. No timer runs on this page at all.
//!
//! A click on a card, or Return on the highlighted one, copies it (the launcher puts it on the clipboard); the page
//! then says "Copied" and closes the card, so the paste is one Ctrl+V away in the app that had the focus. Typing opens
//! the search, whose matches are shown in bold. `island-clipboard.toml` (`compact = true`) makes the cards one line.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;
use gtk::{gdk, gio};
use serde::Deserialize;

use super::{ModulePage, PageEvent};
use crate::island::grid::fold;

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    Some(Page::new(autark_common::config::load("island-clipboard")))
}

/// Whether the cards on screen have to be made again for the setting that now holds.
fn cards_change(before: Config, after: Config) -> bool {
    before.compact != after.compact
}

/// `island-clipboard.toml`: every field is optional.
#[derive(Deserialize, Default, Clone, Copy)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// One line per card; a card opens in place under the pointer.
    pub compact: bool,
}

// ---------------------------------------------------------------------------------------------------------------------
// The model: what `List` says, and what is shown of it. No widgets.

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Image,
    Files,
}

/// One entry of the history, as `List` gives it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub file_count: usize,
    #[serde(default)]
    pub pinned: bool,
    pub at: u64,
}

/// The entries in `json`; none for an answer that is not a list.
pub fn parse(json: &str) -> Vec<Entry> {
    serde_json::from_str(json).unwrap_or_default()
}

fn file_name(path: &str) -> &str {
    path.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

impl Entry {
    /// What the search looks in: the text, or the paths of the files, or the kind of image.
    fn haystack(&self) -> String {
        match self.kind {
            Kind::Text => self.text.clone(),
            Kind::Files => self.files.join("\n"),
            Kind::Image => "image".to_owned(),
        }
    }

    /// The words on a card: the text with its white space folded to single spaces and cut to `max` characters, or the
    /// names of the files, or "Image".
    pub fn preview(&self, max: usize) -> String {
        let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let full = match self.kind {
            Kind::Text => flat(&self.text),
            Kind::Files => {
                let names: Vec<&str> = self.files.iter().map(|path| file_name(path)).collect();
                let mut line = names.join(", ");
                if self.file_count > names.len() {
                    line.push_str(&format!(" … +{}", self.file_count - names.len()));
                }
                line
            }
            Kind::Image => "Image".to_owned(),
        };
        if full.chars().count() <= max {
            return full;
        }
        let mut cut: String = full.chars().take(max).collect();
        cut.push('…');
        cut
    }

    /// The small line under it: the age and what the entry is.
    pub fn detail(&self, now: u64) -> String {
        let what = match self.kind {
            Kind::Text => {
                let chars = self.text.chars().count();
                if chars == 1 {
                    "1 character".to_owned()
                } else {
                    format!("{chars} characters")
                }
            }
            Kind::Image => "Image".to_owned(),
            Kind::Files if self.file_count == 1 => "1 file".to_owned(),
            Kind::Files => format!("{} files", self.file_count.max(self.files.len())),
        };
        format!("{} · {what}", ago(now, self.at))
    }

    /// The colour a text names, if the whole text is one.
    pub fn colour(&self) -> Option<(u8, u8, u8)> {
        (self.kind == Kind::Text)
            .then(|| colour(&self.text))
            .flatten()
    }
}

/// "just now", "5 min ago", "2 h ago", "3 d ago".
pub fn ago(now: u64, at: u64) -> String {
    let seconds = now.saturating_sub(at);
    match seconds {
        0..=44 => "just now".to_owned(),
        45..=3_599 => format!("{} min ago", (seconds / 60).max(1)),
        3_600..=86_399 => format!("{} h ago", seconds / 3_600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

/// The colour `text` is, if all of it is `#rgb`, `#rrggbb` (with or without a tail of alpha) or `rgb(r, g, b)`.
pub fn colour(text: &str) -> Option<(u8, u8, u8)> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let pair = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
        return match hex.len() {
            3 => {
                let digit = |at: usize| u8::from_str_radix(&hex[at..=at], 16).ok().map(|d| d * 17);
                Some((digit(0)?, digit(1)?, digit(2)?))
            }
            6 | 8 => Some((pair(0)?, pair(2)?, pair(4)?)),
            _ => None,
        };
    }
    let inner = text.strip_prefix("rgb(")?.strip_suffix(')')?;
    let mut parts = inner.split(',').map(|part| part.trim().parse::<u8>().ok());
    let colour = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(colour)
}

fn words(query: &str) -> Vec<String> {
    fold(query).split_whitespace().map(str::to_owned).collect()
}

/// Which entries to show, as indexes into `entries`: those with every word of `query` (case and accents do not
/// matter), and with `pinned_only` just the pinned ones. The order is the one `List` gave.
pub fn visible(entries: &[Entry], query: &str, pinned_only: bool) -> Vec<usize> {
    let words = words(query);
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !pinned_only || entry.pinned)
        .filter(|(_, entry)| {
            let haystack = fold(&entry.haystack());
            words.iter().all(|word| haystack.contains(word.as_str()))
        })
        .map(|(index, _)| index)
        .collect()
}

/// `text` as Pango markup with every match of a word of `query` in bold. Case and accents are ignored in matching.
pub fn marked(text: &str, query: &str) -> String {
    let words = words(query);
    let chars: Vec<char> = text.chars().collect();
    // One folded character per character, so that a match in the folded text is a match in the original.
    let folded: Vec<char> = chars
        .iter()
        .map(|c| {
            let one = fold(&c.to_string());
            let mut one = one.chars();
            match (one.next(), one.next()) {
                (Some(f), None) => f,
                _ => *c,
            }
        })
        .collect();
    let mut bold = vec![false; chars.len()];
    for word in words.iter().map(|word| word.chars().collect::<Vec<_>>()) {
        if word.is_empty() || word.len() > folded.len() {
            continue;
        }
        for start in 0..=folded.len() - word.len() {
            if folded[start..start + word.len()] == word[..] {
                bold[start..start + word.len()].fill(true);
            }
        }
    }
    let mut out = String::new();
    let mut open = false;
    for (c, bold) in chars.iter().zip(bold) {
        if bold != open {
            out.push_str(if bold { "<b>" } else { "</b>" });
            open = bold;
        }
        out.push_str(&glib::markup_escape_text(&c.to_string()));
    }
    if open {
        out.push_str("</b>");
    }
    out
}

/// Where the highlight goes after `delta` steps: it stays on the list (no wrap), starts at the first entry going down
/// and at the last going up, and is nowhere in an empty list.
pub fn step(highlight: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    Some(match highlight {
        None if delta >= 0 => 0,
        None => last,
        Some(at) => at.saturating_add_signed(delta).min(last),
    })
}

/// The entry Ctrl+`digit` copies: the n-th shown. Nothing for 0 or past the end.
pub fn nth(digit: u32, len: usize) -> Option<usize> {
    let n = digit.checked_sub(1)? as usize;
    (n < len).then_some(n)
}

// ---------------------------------------------------------------------------------------------------------------------
// The bus.

#[zbus::proxy(
    interface = "org.autark.Clipboard1",
    default_service = "org.autark.Clipboard1",
    default_path = "/org/autark/Clipboard"
)]
trait Clipboard1 {
    fn list(&self) -> zbus::Result<String>;
    fn copy(&self, id: &str) -> zbus::Result<()>;
    fn pin(&self, id: &str, pinned: bool) -> zbus::Result<()>;
    fn delete(&self, id: &str) -> zbus::Result<()>;
    fn clear(&self) -> zbus::Result<()>;
    fn paused(&self) -> zbus::Result<bool>;
    fn set_paused(&self, paused: bool) -> zbus::Result<()>;
    #[zbus(signal)]
    fn changed(&self) -> zbus::Result<()>;
}

// ---------------------------------------------------------------------------------------------------------------------
// The page.

/// The height the list may take before it scrolls, in px.
const LIST_HEIGHT: i32 = 330;
/// The side of a thumbnail as it is kept, in px: twice what is shown.
const THUMB_PX: i32 = 112;

/// What the list shows in the place of cards.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Empty {
    None,
    Loading,
    Nothing,
    NoMatch,
    NoPins,
    Offline,
}

impl Empty {
    fn text(self) -> &'static str {
        match self {
            Empty::None => "",
            Empty::Loading => "Reading the history…",
            Empty::Nothing => "Nothing copied yet",
            Empty::NoMatch => "No matches",
            Empty::NoPins => "Nothing is pinned",
            Empty::Offline => "The clipboard history is not running",
        }
    }
}

pub(super) struct Thumb {
    bytes: glib::Bytes,
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
}

impl Thumb {
    pub(super) fn texture(&self) -> gdk::MemoryTexture {
        let format = if self.alpha {
            gdk::MemoryFormat::R8g8b8a8
        } else {
            gdk::MemoryFormat::R8g8b8
        };
        gdk::MemoryTexture::new(self.width, self.height, format, &self.bytes, self.stride)
    }
}

/// The picture at `path` scaled to fit `px` on a side, read on a thread of its own.
pub(super) fn load_thumb(path: &str, px: i32) -> Option<Thumb> {
    let pixbuf = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(path, px, px, true).ok()?;
    Some(Thumb {
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: pixbuf.rowstride() as usize,
        alpha: pixbuf.has_alpha(),
        bytes: pixbuf.read_pixel_bytes(),
    })
}

/// The pause switch's tip, which says what it does now.
fn pause_tip(paused: bool) -> &'static str {
    if paused {
        "History paused: new copies are not kept. Click to keep them again"
    } else {
        "Pause the history"
    }
}

/// How the page reaches the Island.
type Tell = Rc<dyn Fn(PageEvent)>;

pub struct Page {
    widget: gtk::Box,
    top: gtk::Box,
    pinned_only: gtk::ToggleButton,
    /// Pauses the history: new copies are not kept.
    pause: gtk::ToggleButton,
    /// Set while `pause` is made to match the launcher, so that it does not call back.
    syncing: Cell<bool>,
    search: gtk::Entry,
    confirm: gtk::Box,
    scroller: gtk::ScrolledWindow,
    list: gtk::Box,
    empty: gtk::Label,
    config: Cell<Config>,
    entries: RefCell<Vec<Entry>>,
    /// Indexes into `entries` of the cards shown, and the card rows built for them.
    shown: RefCell<Vec<usize>>,
    rows: RefCell<Vec<gtk::Widget>>,
    highlight: Cell<Option<usize>>,
    status: Cell<Empty>,
    thumbs: RefCell<HashMap<String, gdk::Texture>>,
    proxy: RefCell<Option<Clipboard1Proxy<'static>>>,
    follower: RefCell<Option<glib::JoinHandle<()>>>,
    on_event: RefCell<Option<Tell>>,
    active: Cell<bool>,
    me: std::rc::Weak<Page>,
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.add_css_class("island-quick");
    button.add_css_class("island-clip-button");
    button.set_tooltip_text(Some(tip));
    crate::island::speak::name(&button, tip);
    button.set_focusable(false);
    button
}

impl Page {
    fn new(config: Config) -> Rc<Page> {
        autark_common::theme::install(include_str!("clipboard.css"));
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.add_css_class("island-clipboard");

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let pinned_only = gtk::ToggleButton::new();
        pinned_only.set_icon_name("lucide-pin-symbolic");
        pinned_only.set_tooltip_text(Some("Only pinned copies"));
        crate::island::speak::name(&pinned_only, "Only pinned copies");
        pinned_only.add_css_class("island-quick");
        pinned_only.add_css_class("island-clip-button");
        pinned_only.set_focusable(false);
        let pause = gtk::ToggleButton::new();
        pause.set_icon_name("lucide-pause-symbolic");
        pause.set_tooltip_text(Some(pause_tip(false)));
        // A toggle: the name stays, and whether it is pressed is said with it.
        crate::island::speak::name(&pause, "Pause the history");
        pause.add_css_class("island-quick");
        pause.add_css_class("island-clip-button");
        pause.set_focusable(false);
        let clear = icon_button("lucide-eraser-symbolic", "Clear recent copies");
        let window = icon_button("lucide-app-window-symbolic", "Open the full history");
        for button in [
            pinned_only.upcast_ref::<gtk::Widget>(),
            pause.upcast_ref(),
            clear.upcast_ref(),
            window.upcast_ref(),
        ] {
            top.append(button);
        }

        let search = gtk::Entry::new();
        search.set_placeholder_text(Some("Search the history"));
        crate::island::speak::name(&search, "Search the history");
        search.add_css_class("island-clip-search");
        search.set_visible(false);
        widget.append(&search);

        // The question before "clear recent": inside the page, and closed by Escape.
        let confirm = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        confirm.add_css_class("island-card");
        let ask = gtk::Label::new(Some("Clear recent copies? Pinned ones stay."));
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

        let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let empty = gtk::Label::new(None);
        empty.add_css_class("island-caption");
        empty.set_margin_top(18);
        empty.set_margin_bottom(18);
        empty.set_visible(false);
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
            pinned_only,
            pause,
            syncing: Cell::new(false),
            search,
            confirm,
            scroller,
            list,
            empty,
            config: Cell::new(config),
            entries: RefCell::default(),
            shown: RefCell::default(),
            rows: RefCell::default(),
            highlight: Cell::new(None),
            status: Cell::new(Empty::Loading),
            thumbs: RefCell::default(),
            proxy: RefCell::default(),
            follower: RefCell::default(),
            on_event: RefCell::default(),
            active: Cell::new(false),
        });

        page.search.connect_changed({
            let page = Rc::downgrade(&page);
            move |entry| {
                let Some(page) = page.upgrade() else { return };
                if entry.text().is_empty() {
                    entry.set_visible(false);
                }
                page.rebuild(true);
            }
        });
        page.pinned_only.connect_toggled({
            let page = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.rebuild(true);
                }
            }
        });
        page.pause.connect_toggled({
            let page = Rc::downgrade(&page);
            move |button| {
                let Some(page) = page.upgrade() else { return };
                let paused = button.is_active();
                button.set_tooltip_text(Some(pause_tip(paused)));
                if !page.syncing.get() {
                    page.call(move |proxy| async move { proxy.set_paused(paused).await });
                }
            }
        });
        clear.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.confirm.set_visible(true);
                    page.tell(PageEvent::Changed);
                }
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
        window.connect_clicked({
            let page = Rc::downgrade(&page);
            move |_| {
                autark_common::launch::run_later("clipboard", &["autark-launcher", "--clipboard"]);
                if let Some(page) = page.upgrade() {
                    page.tell(PageEvent::Close);
                }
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

    fn query(&self) -> String {
        self.search.text().to_string()
    }

    /// Runs a call on the service, off the call stack; a failure is only printed, and the next `Changed` or the next
    /// opening shows how things stand.
    fn call<F, Fut>(&self, make: F)
    where
        F: FnOnce(Clipboard1Proxy<'static>) -> Fut + 'static,
        Fut: std::future::Future<Output = zbus::Result<()>> + 'static,
    {
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Err(err) = make(proxy).await {
                eprintln!("island: clipboard page: {err}");
            }
        });
    }

    /// Copies the card at `position` in the shown list, says so, and closes the card.
    fn copy(&self, position: usize) {
        let Some(id) = self
            .shown
            .borrow()
            .get(position)
            .and_then(|index| self.entries.borrow().get(*index).map(|e| e.id.clone()))
        else {
            return;
        };
        let Some(proxy) = self.proxy.borrow().clone() else {
            return;
        };
        let on_event = self.on_event.borrow().clone();
        glib::spawn_future_local(async move {
            match proxy.copy(&id).await {
                Ok(()) => {
                    if let Some(f) = on_event {
                        f(PageEvent::Notice("Copied".to_owned()));
                        f(PageEvent::Close);
                    }
                }
                Err(err) => eprintln!("island: clipboard page: copy: {err}"),
            }
        });
    }

    fn toggle_pin(&self, id: String, pinned: bool) {
        self.call(move |proxy| async move { proxy.pin(&id, pinned).await });
    }

    fn delete(&self, id: String) {
        self.call(move |proxy| async move { proxy.delete(&id).await });
    }

    /// Makes the cards again from `entries`, narrowed by the search and the pinned filter. The highlight goes to the
    /// first card when `reset` (the query changed), and otherwise stays where it was.
    fn rebuild(self: &Rc<Self>, reset: bool) {
        let entries = self.entries.borrow().clone();
        let query = self.query();
        let pinned_only = self.pinned_only.is_active();
        let shown = visible(&entries, &query, pinned_only);
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut rows = Vec::new();
        for (position, index) in shown.iter().enumerate() {
            let row = self.card(&entries[*index], position, &query, now);
            self.list.append(&row);
            rows.push(row.upcast::<gtk::Widget>());
        }
        let previous = if reset { None } else { self.highlight.get() };
        let highlight = if shown.is_empty() {
            None
        } else if !query.trim().is_empty() || previous.is_some() {
            Some(previous.unwrap_or(0).min(shown.len() - 1))
        } else {
            None
        };
        let status = match (self.status.get(), shown.is_empty()) {
            (Empty::Loading | Empty::Offline, true) => self.status.get(),
            (_, false) => Empty::None,
            _ if !query.trim().is_empty() => Empty::NoMatch,
            _ if pinned_only && !entries.is_empty() => Empty::NoPins,
            _ => Empty::Nothing,
        };
        self.empty.set_text(status.text());
        self.empty.set_visible(status != Empty::None);
        *self.shown.borrow_mut() = shown;
        *self.rows.borrow_mut() = rows;
        self.set_highlight(highlight);
        self.tell(PageEvent::Changed);
    }

    fn set_highlight(&self, at: Option<usize>) {
        self.highlight.set(at);
        let rows = self.rows.borrow();
        for (position, row) in rows.iter().enumerate() {
            if Some(position) == at {
                row.add_css_class("hot");
            } else {
                row.remove_css_class("hot");
            }
        }
        // Pull the card into view with the least movement.
        if let Some(row) = at.and_then(|at| rows.get(at)) {
            let adjustment = self.scroller.vadjustment();
            if let Some(bounds) = row.compute_bounds(&self.list) {
                let (top, bottom) = (
                    f64::from(bounds.y()),
                    f64::from(bounds.y() + bounds.height()),
                );
                let (view, page) = (adjustment.value(), adjustment.page_size());
                if top < view {
                    adjustment.set_value(top);
                } else if bottom > view + page {
                    adjustment.set_value(bottom - page);
                }
            }
        }
    }

    /// One card.
    fn card(self: &Rc<Self>, entry: &Entry, position: usize, query: &str, now: u64) -> gtk::Box {
        let compact = self.config.get().compact;
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("island-clip");
        row.add_css_class(if compact { "compact" } else { "comfortable" });
        if entry.pinned {
            row.add_css_class("pinned");
        }

        row.append(&self.leading(entry));

        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(None);
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_lines(if compact { 1 } else { 2 });
        title.set_max_width_chars(1);
        title.set_hexpand(true);
        title.set_markup(&marked(
            &entry.preview(if compact { 160 } else { 220 }),
            query,
        ));
        title.add_css_class("island-clip-title");
        text.append(&title);
        // The key that copies this card: on the small line of a comfortable card, beside the pin of a compact one.
        let hint = (position < 9).then(|| {
            let hint = gtk::Label::new(Some(&format!("Ctrl {}", position + 1)));
            hint.add_css_class("island-tile-key");
            hint.set_valign(gtk::Align::Center);
            hint
        });
        if !compact {
            let small = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let detail = gtk::Label::new(Some(&entry.detail(now)));
            detail.set_xalign(0.0);
            detail.set_hexpand(true);
            detail.add_css_class("island-caption");
            detail.add_css_class("island-small");
            small.append(&detail);
            if let Some(hint) = &hint {
                small.append(hint);
            }
            text.append(&small);
        }
        row.append(&text);

        // A compact card opens in place while the pointer is on it.
        if compact {
            let motion = gtk::EventControllerMotion::new();
            motion.connect_enter({
                let title = title.clone();
                let full = marked(&entry.preview(600), query);
                move |_, _, _| {
                    title.set_lines(6);
                    title.set_markup(&full);
                }
            });
            motion.connect_leave({
                let title = title.clone();
                let short = marked(&entry.preview(160), query);
                move |_| {
                    title.set_lines(1);
                    title.set_markup(&short);
                }
            });
            row.add_controller(motion);
        }

        if compact && let Some(hint) = &hint {
            row.append(hint);
        }
        let pin = icon_button(
            "lucide-pin-symbolic",
            if entry.pinned { "Unpin" } else { "Pin" },
        );
        if entry.pinned {
            pin.add_css_class("on");
        }
        let delete = icon_button("lucide-trash-2-symbolic", "Delete");
        let what = crate::island::speak::short(&entry.preview(80));
        let verb = if entry.pinned { "Unpin" } else { "Pin" };
        crate::island::speak::name(&pin, &format!("{verb} copy: {what}"));
        crate::island::speak::name(&delete, &format!("Delete copy: {what}"));
        crate::island::speak::group(&row, &format!("Copy {}: {what}", position + 1));
        crate::island::speak::describe(&row, "Click to copy it again");
        for button in [&pin, &delete] {
            button.add_css_class("island-clip-action");
            button.set_valign(gtk::Align::Center);
            row.append(button);
        }
        pin.connect_clicked({
            let (page, id, pinned) = (Rc::downgrade(self), entry.id.clone(), entry.pinned);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.toggle_pin(id.clone(), !pinned);
                }
            }
        });
        delete.connect_clicked({
            let (page, id) = (Rc::downgrade(self), entry.id.clone());
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.delete(id.clone());
                }
            }
        });

        let click = gtk::GestureClick::new();
        click.connect_released({
            let page = Rc::downgrade(self);
            move |_, _, _, _| {
                if let Some(page) = page.upgrade() {
                    page.copy(position);
                }
            }
        });
        row.add_controller(click);
        row
    }

    /// The left side of a card: a thumbnail, a colour swatch or an icon for the kind.
    fn leading(self: &Rc<Self>, entry: &Entry) -> gtk::Widget {
        let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        frame.add_css_class("island-clip-lead");
        frame.set_valign(gtk::Align::Center);
        if let Some((r, g, b)) = entry.colour() {
            let swatch = gtk::DrawingArea::new();
            swatch.set_content_width(22);
            swatch.set_content_height(22);
            swatch.set_draw_func(move |_, cr, w, h| {
                cr.set_source_rgb(
                    f64::from(r) / 255.0,
                    f64::from(g) / 255.0,
                    f64::from(b) / 255.0,
                );
                let radius = 6.0;
                let (w, h) = (f64::from(w), f64::from(h));
                cr.new_sub_path();
                cr.arc(
                    w - radius,
                    radius,
                    radius,
                    -std::f64::consts::FRAC_PI_2,
                    0.0,
                );
                cr.arc(
                    w - radius,
                    h - radius,
                    radius,
                    0.0,
                    std::f64::consts::FRAC_PI_2,
                );
                cr.arc(
                    radius,
                    h - radius,
                    radius,
                    std::f64::consts::FRAC_PI_2,
                    std::f64::consts::PI,
                );
                cr.arc(
                    radius,
                    radius,
                    radius,
                    std::f64::consts::PI,
                    3.0 * std::f64::consts::FRAC_PI_2,
                );
                cr.close_path();
                let _ = cr.fill();
            });
            frame.append(&swatch);
            return frame.upcast();
        }
        if entry.kind == Kind::Image {
            let picture = gtk::Picture::new();
            picture.set_content_fit(gtk::ContentFit::Cover);
            picture.set_size_request(40, 40);
            picture.add_css_class("island-clip-thumb");
            if let Some(texture) = self.thumbs.borrow().get(&entry.id) {
                picture.set_paintable(Some(texture));
            } else if let Some(path) = entry.image.clone() {
                let (page, id) = (Rc::downgrade(self), entry.id.clone());
                let picture = picture.clone();
                glib::spawn_future_local(async move {
                    let Ok(Some(thumb)) =
                        gio::spawn_blocking(move || load_thumb(&path, THUMB_PX)).await
                    else {
                        return;
                    };
                    let texture: gdk::Texture = thumb.texture().upcast();
                    picture.set_paintable(Some(&texture));
                    if let Some(page) = page.upgrade() {
                        page.thumbs.borrow_mut().insert(id, texture);
                    }
                });
            }
            frame.append(&picture);
            return frame.upcast();
        }
        let icon = gtk::Image::from_icon_name(match entry.kind {
            Kind::Files => "lucide-file-text-symbolic",
            _ => "lucide-clipboard-symbolic",
        });
        icon.set_pixel_size(18);
        icon.add_css_class("island-clip-icon");
        frame.append(&icon);
        frame.upcast()
    }

    /// Sets the pause switch to what the launcher says, without asking it again.
    fn show_paused(&self, paused: bool) {
        self.syncing.set(true);
        self.pause.set_active(paused);
        self.syncing.set(false);
    }

    /// Shows what `json` lists, or says the history is out of reach.
    fn show(self: &Rc<Self>, listed: Result<String, String>) {
        match listed {
            Ok(json) => {
                self.status.set(Empty::Nothing);
                *self.entries.borrow_mut() = parse(&json);
                // Pictures of entries that are gone are let go.
                let entries = self.entries.borrow();
                self.thumbs
                    .borrow_mut()
                    .retain(|id, _| entries.iter().any(|entry| &entry.id == id));
            }
            Err(err) => {
                eprintln!("island: clipboard page: {err}");
                self.status.set(Empty::Offline);
                self.entries.borrow_mut().clear();
            }
        }
        self.rebuild(false);
    }
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn reload(&self) {
        let config: Config = autark_common::config::load("island-clipboard");
        if !cards_change(self.config.replace(config), config) {
            return;
        }
        // The cards are made from the entries on screen; with the page closed there are none, and the next opening uses
        // the new setting.
        if self.active.get()
            && let Some(page) = self.me.upgrade()
        {
            page.rebuild(false);
        }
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
            self.thumbs.borrow_mut().clear();
            self.entries.borrow_mut().clear();
            self.shown.borrow_mut().clear();
            self.rows.borrow_mut().clear();
            while let Some(child) = self.list.first_child() {
                self.list.remove(&child);
            }
            self.highlight.set(None);
            self.confirm.set_visible(false);
            self.pinned_only.set_active(false);
            self.search.set_text("");
            self.search.set_visible(false);
            self.status.set(Empty::Loading);
            return;
        }
        self.status.set(Empty::Loading);
        self.empty.set_text(Empty::Loading.text());
        self.empty.set_visible(true);
        let weak = self.me.clone();
        *self.follower.borrow_mut() = Some(glib::spawn_future_local(async move {
            let proxy = match zbus::Connection::session().await {
                Ok(connection) => Clipboard1Proxy::new(&connection).await,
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
            // The history is read once now, again at every `Changed`, and again when the service appears.
            let changed = proxy
                .receive_changed()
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
                let listed = proxy.list().await.map_err(|err| err.to_string());
                // A launcher from before the pause switch has no `Paused`: it is never paused.
                let paused = proxy.paused().await.unwrap_or(false);
                let Some(page) = weak.upgrade() else { return };
                page.show_paused(paused);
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

    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let other = mods.intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK);
        if other {
            return false;
        }
        let len = self.shown.borrow().len();
        if ctrl {
            if let Some(digit) = key.to_unicode().and_then(|c| c.to_digit(10))
                && let Some(position) = nth(digit, len)
            {
                self.copy(position);
                return true;
            }
            let Some(at) = self.highlight.get() else {
                return false;
            };
            let id = self
                .shown
                .borrow()
                .get(at)
                .and_then(|index| self.entries.borrow().get(*index).cloned());
            let Some(entry) = id else { return false };
            return match key {
                gdk::Key::p => {
                    self.toggle_pin(entry.id, !entry.pinned);
                    true
                }
                gdk::Key::d => {
                    self.delete(entry.id);
                    true
                }
                _ => false,
            };
        }
        match key {
            gdk::Key::Up | gdk::Key::Down => {
                let delta = if key == gdk::Key::Up { -1 } else { 1 };
                self.set_highlight(step(self.highlight.get(), len, delta));
                true
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                if let Some(position) = self.highlight.get().or((len > 0).then_some(0)) {
                    self.copy(position);
                }
                true
            }
            _ => {
                // Typing opens the search with what was typed in it; the entry has the keys after that.
                let Some(c) = key
                    .to_unicode()
                    .filter(|c| !c.is_control() && !c.is_whitespace())
                else {
                    return false;
                };
                if WidgetExt::is_visible(&self.search) {
                    return false;
                }
                self.search.set_visible(true);
                self.search.grab_focus();
                self.search.set_text(&c.to_string());
                self.search.set_position(-1);
                true
            }
        }
    }

    fn escape(&self) -> bool {
        if self.confirm.is_visible() {
            self.confirm.set_visible(false);
            return true;
        }
        if WidgetExt::is_visible(&self.search) {
            self.search.set_text("");
            self.search.set_visible(false);
            return true;
        }
        false
    }
}

/// The page with a pinned copy and another, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let page = Page::new(Config::default());
    page.show(Ok(r#"[
        {"id":"1","kind":"text","text":"hello there","pinned":true,"at":1},
        {"id":"2","kind":"files","files":["/tmp/a.txt"],"file_count":1,"at":2}
    ]"#
    .to_owned()));
    page.widget.clone().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(id: &str, text: &str, pinned: bool) -> Entry {
        Entry {
            id: id.to_owned(),
            kind: Kind::Text,
            text: text.to_owned(),
            image: None,
            files: Vec::new(),
            file_count: 0,
            pinned,
            at: 100,
        }
    }

    const LIST: &str = r#"[
        {"id":"a","kind":"text","text":"hello","image":null,"files":[],"file_count":0,"pinned":true,"at":5},
        {"id":"b","kind":"image","text":"","image":"/x/images/b","files":[],"file_count":0,"pinned":false,"at":4},
        {"id":"c","kind":"files","text":"","image":null,"files":["/h/My doc.txt","/h/b.png"],"file_count":3,"pinned":false,"at":3}
    ]"#;

    #[test]
    fn the_list_json_of_the_launcher_is_read() {
        let entries = parse(LIST);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].kind, Kind::Text);
        assert!(entries[0].pinned);
        assert_eq!(entries[1].image.as_deref(), Some("/x/images/b"));
        assert_eq!(entries[2].files.len(), 2);
        assert_eq!(entries[2].file_count, 3);
        assert!(parse("not json").is_empty());
        assert!(parse("{}").is_empty());
    }

    #[test]
    fn a_card_says_the_text_in_one_line_the_names_of_files_or_image() {
        let entries = parse(LIST);
        assert_eq!(text("x", "  a\n\n  b\tc ", false).preview(20), "a b c");
        assert_eq!(text("x", "abcdefghij", false).preview(4), "abcd…");
        assert_eq!(entries[1].preview(50), "Image");
        assert_eq!(entries[2].preview(50), "My doc.txt, b.png … +1");
    }

    #[test]
    fn the_small_line_gives_the_age_and_the_size() {
        let entries = parse(LIST);
        assert_eq!(entries[0].detail(65), "1 min ago · 5 characters");
        assert_eq!(entries[1].detail(4), "just now · Image");
        assert_eq!(entries[2].detail(3 + 7_300), "2 h ago · 3 files");
    }

    #[test]
    fn ages_step_from_now_to_minutes_hours_and_days() {
        assert_eq!(ago(100, 100), "just now");
        assert_eq!(ago(144, 100), "just now");
        assert_eq!(ago(145, 100), "1 min ago");
        assert_eq!(ago(100 + 3_599, 100), "59 min ago");
        assert_eq!(ago(100 + 3_600, 100), "1 h ago");
        assert_eq!(ago(100 + 86_400 * 3, 100), "3 d ago");
        // A clock that went back is not a negative age.
        assert_eq!(ago(50, 100), "just now");
    }

    #[test]
    fn a_text_that_is_a_colour_gets_a_swatch() {
        assert_eq!(colour("#3478f6"), Some((0x34, 0x78, 0xf6)));
        assert_eq!(colour(" #FFF\n"), Some((255, 255, 255)));
        assert_eq!(colour("#11223344"), Some((0x11, 0x22, 0x33)));
        assert_eq!(colour("rgb(1, 2, 3)"), Some((1, 2, 3)));
        for not in [
            "",
            "#",
            "#12",
            "#12345",
            "#ggg",
            "rgb(1,2)",
            "rgb(1,2,3,4)",
            "rgb(300,0,0)",
            "red",
            "#fff dog",
        ] {
            assert_eq!(colour(not), None, "{not}");
        }
        assert!(text("x", "#fff", false).colour().is_some());
        assert!(parse(LIST)[2].colour().is_none());
    }

    #[test]
    fn the_search_needs_every_word_and_ignores_case_and_accents() {
        let entries = vec![
            text("a", "Café au lait", false),
            text("b", "cafe noir", true),
            Entry {
                kind: Kind::Files,
                files: vec!["/home/a/Résumé.pdf".to_owned()],
                text: String::new(),
                ..text("c", "", false)
            },
        ];
        assert_eq!(visible(&entries, "", false), [0, 1, 2]);
        assert_eq!(visible(&entries, "CAFE", false), [0, 1]);
        assert_eq!(visible(&entries, "cafe lait", false), [0]);
        assert_eq!(visible(&entries, "resume", false), [2]);
        assert_eq!(visible(&entries, "cafe", true), [1]);
        assert_eq!(visible(&entries, "nothing", false), Vec::<usize>::new());
        assert_eq!(visible(&entries, "   ", false), [0, 1, 2]);
    }

    #[test]
    fn matches_are_bold_in_the_markup_and_the_rest_is_escaped() {
        assert_eq!(
            marked("Café <au> lait", "cafe"),
            "<b>Café</b> &lt;au&gt; lait"
        );
        assert_eq!(marked("abcabc", "b"), "a<b>b</b>ca<b>b</b>c");
        assert_eq!(marked("abc", "ab bc"), "<b>abc</b>");
        assert_eq!(marked("abc", ""), "abc");
        assert_eq!(marked("a & b", "&"), "a <b>&amp;</b> b");
    }

    #[test]
    fn the_highlight_moves_without_wrapping_and_starts_at_the_end_it_came_from() {
        assert_eq!(step(None, 0, 1), None);
        assert_eq!(step(None, 3, 1), Some(0));
        assert_eq!(step(None, 3, -1), Some(2));
        assert_eq!(step(Some(0), 3, 1), Some(1));
        assert_eq!(step(Some(2), 3, 1), Some(2));
        assert_eq!(step(Some(0), 3, -1), Some(0));
    }

    #[test]
    fn ctrl_and_a_digit_names_the_nth_card_when_there_is_one() {
        assert_eq!(nth(1, 3), Some(0));
        assert_eq!(nth(3, 3), Some(2));
        assert_eq!(nth(4, 3), None);
        assert_eq!(nth(0, 3), None);
        assert_eq!(nth(9, 0), None);
    }

    #[test]
    fn the_cards_are_made_again_only_when_the_setting_changes() {
        let (comfortable, compact) = (Config { compact: false }, Config { compact: true });
        assert!(cards_change(comfortable, compact));
        assert!(cards_change(compact, comfortable));
        assert!(!cards_change(compact, compact));
        assert!(!cards_change(comfortable, comfortable));
    }

    #[test]
    fn the_setting_is_compact_or_not_and_unknown_keys_are_refused() {
        assert!(!serde_json::from_str::<Config>("{}").unwrap().compact);
        assert!(
            serde_json::from_str::<Config>(r#"{"compact":true}"#)
                .unwrap()
                .compact
        );
        assert!(serde_json::from_str::<Config>(r#"{"colour":3}"#).is_err());
    }
}
