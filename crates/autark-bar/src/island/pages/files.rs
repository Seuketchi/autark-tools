//! The Files page: a shelf. Files, text and links are dropped onto it (or onto the closed Island, which then opens this page),
//! stay in a sideways rail of tiles, and are dragged out again to another app later.
//!
//! The shelf is `$XDG_STATE_HOME/autark/shelf.json`. A file is kept by its path, so a file that has moved or gone is marked
//! "Missing" (it is looked at when the shelf is drawn, and nothing watches). A drop onto a tile makes a pile of the two; a
//! double click opens a pile (and its back button goes back), and a double click on anything else opens it with the
//! system's program (text is copied). A click selects (Ctrl adds, Shift takes a range), and dragging a selected tile drags
//! the whole selection; what another app accepted leaves the shelf, unless it is pinned. The right-click menu has pin,
//! open, open with, copy, show in Files, make a pile or spread one out, and remove. The top row has the hint (or how many
//! are selected), zip (`autark-archive compress`, beside the files), the plus (a file dialog), and trash: it removes the
//! selection, or asks before clearing what is not pinned.
//!
//! The page has no timer and no watch: it reads the file when it opens and writes it after each change.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde::{Deserialize, Serialize};

use super::clipboard::load_thumb;
use super::{DialogTurn, ModulePage, PageEvent};

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    Some(Page::new(store_path()))
}

/// Puts files on the shelf from outside the page (the Downloads page's button): the file is read, changed and written
/// again. The page reads it again when it opens. Whether anything was added.
pub fn add_paths(paths: &[PathBuf]) -> bool {
    let path = store_path();
    let mut store = Store::load(&path);
    let now = unix_now();
    let mut added = false;
    for p in paths {
        added |= store
            .add(
                Content::File {
                    path: p.to_string_lossy().into_owned(),
                },
                now,
            )
            .is_some();
    }
    added && store.save(&path).is_ok()
}

// ---------------------------------------------------------------------------------------------------------------------
// The model: what is on the shelf, piles, and selections. No widgets.

/// The most tiles on the shelf, the most characters kept of a text, and the most items in a pile.
pub const MAX_ITEMS: usize = 60;
pub const MAX_TEXT: usize = 20_000;
pub const MAX_PILE: usize = 40;

/// What a tile holds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Content {
    File { path: String },
    Text { text: String },
    Link { url: String },
    Pile { items: Vec<Item> },
}

/// One tile.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: u64,
    pub content: Content,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub added: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Store {
    /// In the order shown: pinned first, then the newest.
    pub items: Vec<Item>,
    next_id: u64,
}

fn clamp_text(text: &str) -> String {
    text.chars().take(MAX_TEXT).collect()
}

impl Store {
    fn fresh_id(&mut self) -> u64 {
        // Never an id that is in use, in a pile or out of one.
        let mut used: Vec<u64> = Vec::new();
        for item in &self.items {
            used.push(item.id);
            if let Content::Pile { items } = &item.content {
                used.extend(items.iter().map(|i| i.id));
            }
        }
        self.next_id = self.next_id.max(used.iter().copied().max().unwrap_or(0)) + 1;
        self.next_id
    }

    /// Where a new unpinned tile goes: after the pinned ones.
    fn front(&self) -> usize {
        self.items.iter().take_while(|i| i.pinned).count()
    }

    /// Cuts the content to its limits.
    fn limited(content: Content) -> Content {
        match content {
            Content::Text { text } => Content::Text {
                text: clamp_text(&text),
            },
            Content::Pile { mut items } => {
                items.truncate(MAX_PILE);
                Content::Pile { items }
            }
            other => other,
        }
    }

    /// Puts something on the shelf as the newest tile, and says its id. The same thing already there (a path, an address or
    /// a text) is not added again: it moves to the front. Over [`MAX_ITEMS`] the oldest that is not pinned goes; if
    /// all are pinned, nothing is added.
    pub fn add(&mut self, content: Content, _now: u64) -> Option<u64> {
        let content = Self::limited(content);
        if let Some(at) = self
            .items
            .iter()
            .position(|i| i.content == content && !matches!(i.content, Content::Pile { .. }))
        {
            let mut item = self.items.remove(at);
            let id = item.id;
            let front = if item.pinned { 0 } else { self.front() };
            item.added = item.added.max(_now);
            self.items.insert(front.min(self.items.len()), item);
            self.sort_pinned();
            return Some(id);
        }
        if self.items.len() >= MAX_ITEMS {
            let oldest = self.items.iter().rposition(|i| !i.pinned)?;
            self.items.remove(oldest);
        }
        let id = self.fresh_id();
        let front = self.front();
        self.items.insert(
            front,
            Item {
                id,
                content,
                pinned: false,
                added: _now,
            },
        );
        Some(id)
    }

    /// Pinned tiles first, the rest as they were.
    fn sort_pinned(&mut self) {
        self.items.sort_by_key(|i| !i.pinned);
    }

    pub fn find(&self, id: u64) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn pin(&mut self, id: u64, on: bool) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.pinned = on;
        }
        self.sort_pinned();
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|i| i.id != id);
    }

    /// Removes the tiles that are not pinned from `ids`; how many went.
    pub fn remove_unpinned(&mut self, ids: &[u64]) -> usize {
        let before = self.items.len();
        self.items.retain(|i| i.pinned || !ids.contains(&i.id));
        before - self.items.len()
    }

    /// Removes the tiles of `ids` even if pinned.
    pub fn remove_all_of(&mut self, ids: &[u64]) {
        self.items.retain(|i| !ids.contains(&i.id));
    }

    /// Clears the shelf but for the pinned tiles; how many went.
    pub fn clear_unpinned(&mut self) -> usize {
        let before = self.items.len();
        self.items.retain(|i| i.pinned);
        before - self.items.len()
    }

    /// The things a tile holds one by one: itself, or a pile's items.
    pub fn flat(item: &Item) -> Vec<&Item> {
        match &item.content {
            Content::Pile { items } => items.iter().collect(),
            _ => vec![item],
        }
    }

    /// Drops `incoming` onto the tile `target`: onto a pile they join it; onto anything else the tile and they become a
    /// pile in its place. Tiles of the shelf that `incoming` names again (a path, an address or a text) are taken off the
    /// shelf, so that dragging one tile onto another moves it. The pile's id, or `None` if there is no such tile.
    pub fn pile_onto(&mut self, target: u64, incoming: Vec<Content>, now: u64) -> Option<u64> {
        let at = self.items.iter().position(|i| i.id == target)?;
        let mut flat: Vec<Content> = Vec::new();
        for content in incoming {
            match content {
                Content::Pile { items } => flat.extend(items.into_iter().map(|i| i.content)),
                other => flat.push(other),
            }
        }
        // What is moved off the shelf.
        let target_content = self.items[at].content.clone();
        flat.retain(|c| *c != target_content);
        self.items
            .retain(|i| i.id == target || !flat.contains(&i.content));
        let at = self.items.iter().position(|i| i.id == target)?;
        if flat.is_empty() {
            return Some(target);
        }
        let mut fresh = Vec::new();
        for content in flat {
            let id = self.fresh_id();
            fresh.push(Item {
                id,
                content,
                pinned: false,
                added: now,
            });
        }
        let item = self.items[at].clone();
        match item.content {
            Content::Pile { mut items } => {
                for new in fresh {
                    if !items.iter().any(|i| i.content == new.content) {
                        items.push(new);
                    }
                }
                items.truncate(MAX_PILE);
                self.items[at].content = Content::Pile { items };
                Some(target)
            }
            _ => {
                let id = self.fresh_id();
                let mut items = vec![Item {
                    id: item.id,
                    content: item.content,
                    pinned: false,
                    added: item.added,
                }];
                items.extend(fresh);
                items.truncate(MAX_PILE);
                self.items[at] = Item {
                    id,
                    content: Content::Pile { items },
                    pinned: item.pinned,
                    added: now,
                };
                Some(id)
            }
        }
    }

    /// Makes one pile of the tiles `ids` (two or more of them), at the place of the first of them on the shelf.
    pub fn merge(&mut self, ids: &[u64], now: u64) -> Option<u64> {
        let first = self.items.iter().find(|i| ids.contains(&i.id))?.id;
        let others: Vec<Content> = self
            .items
            .iter()
            .filter(|i| i.id != first && ids.contains(&i.id))
            .map(|i| i.content.clone())
            .collect();
        if others.is_empty() {
            return None;
        }
        self.pile_onto(first, others, now)
    }

    /// Spreads a pile out: its items take its place on the shelf, in order. Whether `id` was a pile.
    pub fn expand(&mut self, id: u64) -> bool {
        let Some(at) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        let Content::Pile { items } = self.items[at].content.clone() else {
            return false;
        };
        let pinned = self.items[at].pinned;
        self.items.remove(at);
        for (n, mut item) in items.into_iter().enumerate() {
            item.pinned = pinned;
            self.items.insert((at + n).min(self.items.len()), item);
        }
        self.items.truncate(MAX_ITEMS);
        self.sort_pinned();
        true
    }

    /// Takes a thing out of a pile (and the pile away if it is left with one: that one goes back on the shelf).
    pub fn take_from_pile(&mut self, pile: u64, id: u64) -> bool {
        let Some(at) = self.items.iter().position(|i| i.id == pile) else {
            return false;
        };
        let Content::Pile { mut items } = self.items[at].content.clone() else {
            return false;
        };
        let before = items.len();
        items.retain(|i| i.id != id);
        if items.len() == before {
            return false;
        }
        self.items[at].content = Content::Pile {
            items: items.clone(),
        };
        if items.len() < 2 {
            self.items.remove(at);
            for (n, item) in items.into_iter().enumerate() {
                self.items.insert((at + n).min(self.items.len()), item);
            }
        }
        true
    }

    /// Makes what was read fit the limits, with every id different.
    pub fn normalise(&mut self) {
        self.items.truncate(MAX_ITEMS);
        let mut seen: Vec<u64> = Vec::new();
        let mut next = self.items.iter().map(|i| i.id).max().unwrap_or(0);
        let mut fix = |item: &mut Item| {
            if item.id == 0 || seen.contains(&item.id) {
                next += 1;
                item.id = next;
            }
            seen.push(item.id);
        };
        for item in &mut self.items {
            fix(item);
            if let Content::Pile { items } = &mut item.content {
                items.truncate(MAX_PILE);
                for inner in items.iter_mut() {
                    fix(inner);
                }
            }
            item.content = Self::limited(item.content.clone());
        }
        self.next_id = self.next_id.max(next);
        self.sort_pinned();
    }

    /// Reads the file; a missing one is an empty shelf, and one that is not a shelf is kept as `.bad`.
    pub fn load(path: &Path) -> Store {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("island: shelf: {}: {err}", path.display());
                }
                return Store::default();
            }
        };
        match serde_json::from_str::<Store>(&text) {
            Ok(mut store) => {
                store.normalise();
                store
            }
            Err(err) => {
                eprintln!(
                    "island: shelf: {} is not readable ({err}); it is kept as .bad",
                    path.display()
                );
                let _ = std::fs::rename(path, path.with_extension("json.bad"));
                Store::default()
            }
        }
    }

    /// Writes the file whole, through a private temporary file renamed over the old one.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        if let Some(folder) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder)?;
        }
        let temporary = path.with_extension("json.tmp");
        let json = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&json)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    }
}

fn store_path() -> PathBuf {
    let state = std::env::var("XDG_STATE_HOME")
        .ok()
        .filter(|dir| dir.starts_with('/'))
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    state.join("autark").join("shelf.json")
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The path a `file://` address names, with its `%` escapes undone; `None` for any other address.
pub fn uri_to_path(uri: &str) -> Option<String> {
    let rest = uri.trim().strip_prefix("file://")?;
    // `file://host/path` has a host (only `localhost` is ours); `file:///path` has none.
    let path = match rest.find('/') {
        Some(0) => rest,
        Some(at) if rest[..at].eq_ignore_ascii_case("localhost") => &rest[at..],
        _ => return None,
    };
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&path[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().filter(|p| !p.is_empty())
}

fn is_link(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ["https://", "http://", "ftp://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme) && text.len() > scheme.len())
        && !text.contains(char::is_whitespace)
}

/// What dropped text is: a list of `file://` addresses is files, lines that are all web or mail addresses are links, and
/// anything else is one text. Nothing for empty text.
pub fn classify(text: &str) -> Vec<Content> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if lines.is_empty() {
        return Vec::new();
    }
    let files: Vec<Content> = lines
        .iter()
        .filter_map(|l| uri_to_path(l).map(|path| Content::File { path }))
        .collect();
    if files.len() == lines.len() {
        return files;
    }
    if lines.iter().all(|l| is_link(l)) {
        return lines
            .iter()
            .map(|l| Content::Link {
                url: (*l).to_owned(),
            })
            .collect();
    }
    vec![Content::Text {
        text: clamp_text(text.trim()),
    }]
}

/// A tile's title.
pub fn title(item: &Item) -> String {
    match &item.content {
        Content::File { path } => Path::new(path)
            .file_name()
            .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned()),
        Content::Text { text } => {
            let first = text
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            let line: String = first.chars().take(40).collect();
            if first.chars().count() > 40 {
                format!("{line}…")
            } else {
                line
            }
        }
        Content::Link { url } => url
            .split_once("://")
            .map_or(url.as_str(), |(_, rest)| rest)
            .trim_end_matches('/')
            .to_owned(),
        Content::Pile { items } => format!("{} items", items.len()),
    }
}

/// The files of some tiles, a pile's files as its own: their paths, in order.
pub fn files_of(items: &[&Item]) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        for one in Store::flat(item) {
            if let Content::File { path } = &one.content {
                out.push(path.clone());
            }
        }
    }
    out
}

/// What is selected: the tiles' ids, and where a range starts.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Selection {
    ids: Vec<u64>,
    anchor: Option<u64>,
}

impl Selection {
    pub fn ids(&self) -> &[u64] {
        &self.ids
    }

    pub fn contains(&self, id: u64) -> bool {
        self.ids.contains(&id)
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Selection::default();
    }

    /// A click on tile `id` among `order` (the tiles as shown): alone it selects just that one; with Ctrl it flips that one;
    /// with Shift it selects from the anchor to it.
    pub fn click(&mut self, id: u64, order: &[u64], ctrl: bool, shift: bool) {
        if shift
            && let Some(anchor) = self.anchor.filter(|a| order.contains(a))
            && let (Some(a), Some(b)) = (
                order.iter().position(|x| *x == anchor),
                order.iter().position(|x| *x == id),
            )
        {
            let (from, to) = (a.min(b), a.max(b));
            self.ids = order[from..=to].to_vec();
            return;
        }
        if ctrl {
            if let Some(at) = self.ids.iter().position(|x| *x == id) {
                self.ids.remove(at);
            } else {
                self.ids.push(id);
            }
        } else {
            self.ids = vec![id];
        }
        self.anchor = Some(id);
    }

    pub fn select_all(&mut self, order: &[u64]) {
        self.ids = order.to_vec();
        self.anchor = order.first().copied();
    }

    /// Lets go of ids that are no longer shown.
    pub fn retain(&mut self, order: &[u64]) {
        self.ids.retain(|id| order.contains(id));
        if self.anchor.is_some_and(|a| !order.contains(&a)) {
            self.anchor = None;
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The widgets.

type Tell = Rc<dyn Fn(PageEvent)>;

/// What a menu entry does.
type Act = Box<dyn Fn(&Rc<Page>)>;

/// How wide a tile is, and how tall the rail is.
const TILE_W: i32 = 104;
const RAIL_HEIGHT: i32 = 150;

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for class in classes {
        l.add_css_class(class);
    }
    l
}

/// What was dropped, as things for the shelf.
fn contents_of(value: &glib::Value) -> Vec<Content> {
    if let Ok(list) = value.get::<gdk::FileList>() {
        return list
            .files()
            .iter()
            .filter_map(|f| f.path())
            .map(|p| Content::File {
                path: p.to_string_lossy().into_owned(),
            })
            .collect();
    }
    if let Ok(file) = value.get::<gio::File>() {
        return file
            .path()
            .map(|p| {
                vec![Content::File {
                    path: p.to_string_lossy().into_owned(),
                }]
            })
            .unwrap_or_default();
    }
    if let Ok(text) = value.get::<String>() {
        return classify(&text);
    }
    Vec::new()
}

struct Page {
    widget: gtk::Box,
    top: gtk::Box,
    hint: gtk::Label,
    back: gtk::Button,
    zip: gtk::Button,
    confirm: gtk::Box,
    confirm_label: gtk::Label,
    rail: gtk::Box,
    path: PathBuf,
    store: RefCell<Store>,
    selection: RefCell<Selection>,
    /// The pile that is open, if one is.
    open_pile: Cell<Option<u64>>,
    /// Whether the page is shown. The card asks on every render, and only a change reads the shelf and builds the tiles.
    active: Cell<bool>,
    thumbs: RefCell<HashMap<String, gdk::Texture>>,
    on_event: RefCell<Option<Tell>>,
    me: std::rc::Weak<Page>,
}

impl Page {
    fn new(path: PathBuf) -> Rc<Page> {
        autark_common::theme::install(include_str!("files.css"));
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.add_css_class("island-shelf");

        // The top row.
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let back = gtk::Button::from_icon_name("lucide-chevron-left-symbolic");
        let hint = label("", &["island-caption"]);
        hint.set_margin_end(4);
        let button = |icon: &str, tip: &str| {
            let b = gtk::Button::from_icon_name(icon);
            b.add_css_class("island-quick");
            b.add_css_class("island-shelf-tool");
            b.set_tooltip_text(Some(tip));
            crate::island::speak::name(&b, tip);
            b.set_focusable(false);
            b
        };
        back.add_css_class("island-quick");
        back.add_css_class("island-shelf-tool");
        back.set_focusable(false);
        back.set_visible(false);
        crate::island::speak::name(&back, "Back to the shelf");
        let zip = button("lucide-package-symbolic", "Zip the selected files");
        zip.set_visible(false);
        let add = button("lucide-plus-symbolic", "Add files…");
        let trash = button(
            "lucide-trash-2-symbolic",
            "Remove the selected, or clear the shelf",
        );
        for w in [
            back.upcast_ref::<gtk::Widget>(),
            hint.upcast_ref(),
            zip.upcast_ref(),
            add.upcast_ref(),
            trash.upcast_ref(),
        ] {
            top.append(w);
        }

        // The question before clearing the shelf.
        let confirm_label = label("", &["island-caption"]);
        confirm_label.set_hexpand(true);
        let confirm = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let (yes, no) = (
            gtk::Button::with_label("Clear"),
            gtk::Button::with_label("Keep"),
        );
        for b in [&yes, &no] {
            b.add_css_class("island-quick");
            b.set_focusable(false);
        }
        confirm.append(&confirm_label);
        confirm.append(&yes);
        confirm.append(&no);
        confirm.set_visible(false);
        widget.append(&confirm);

        // The rail.
        let rail = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        rail.add_css_class("island-shelf-rail");
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
        scroller.set_min_content_height(RAIL_HEIGHT);
        scroller.set_max_content_height(RAIL_HEIGHT);
        scroller.set_child(Some(&rail));
        widget.append(&scroller);

        let store = Store::load(&path);
        let page = Rc::new_cyclic(|me| Page {
            me: me.clone(),
            widget,
            top,
            hint,
            back,
            zip,
            confirm,
            confirm_label,
            rail,
            path,
            store: RefCell::new(store),
            selection: RefCell::default(),
            open_pile: Cell::new(None),
            active: Cell::new(false),
            thumbs: RefCell::default(),
            on_event: RefCell::default(),
        });

        let weak = Rc::downgrade(&page);
        let on = |f: fn(&Rc<Page>)| {
            let weak = weak.clone();
            move |_: &gtk::Button| {
                if let Some(page) = weak.upgrade() {
                    f(&page);
                }
            }
        };
        page.back.connect_clicked(on(|p| p.leave_pile()));
        page.zip.connect_clicked(on(|p| p.zip_selected()));
        add.connect_clicked(on(|p| p.choose_files()));
        trash.connect_clicked(on(|p| p.trash()));
        yes.connect_clicked(on(|p| p.clear_shelf()));
        no.connect_clicked(on(|p| p.hide_confirm()));
        page.render();
        page
    }

    fn tell(&self, event: PageEvent) {
        let f = self.on_event.borrow().clone();
        if let Some(f) = f {
            f(event);
        }
    }

    fn notice(&self, text: &str) {
        self.tell(PageEvent::Notice(text.to_owned()));
    }

    fn save(&self) {
        if let Err(err) = self.store.borrow().save(&self.path) {
            eprintln!("island: shelf: saving {}: {err}", self.path.display());
        }
    }

    // ---- what is shown ------------------------------------------------------------------------------------------

    /// The items on show: the shelf's, or the open pile's.
    fn shown(&self) -> Vec<Item> {
        let store = self.store.borrow();
        match self.open_pile.get().and_then(|id| store.find(id)) {
            Some(Item {
                content: Content::Pile { items },
                ..
            }) => items.clone(),
            _ => store.items.clone(),
        }
    }

    fn order(&self) -> Vec<u64> {
        self.shown().iter().map(|i| i.id).collect()
    }

    fn render(&self) {
        // A pile that is gone (spread out, emptied) is not open.
        if self
            .open_pile
            .get()
            .is_some_and(|id| self.store.borrow().find(id).is_none())
        {
            self.open_pile.set(None);
        }
        while let Some(child) = self.rail.first_child() {
            self.rail.remove(&child);
        }
        let items = self.shown();
        self.selection
            .borrow_mut()
            .retain(&items.iter().map(|i| i.id).collect::<Vec<_>>());
        let inside_pile = self.open_pile.get().is_some();
        for item in &items {
            self.rail.append(&self.tile(item, inside_pile));
        }
        if items.is_empty() {
            let empty = label(
                "Drop files, text or links here",
                &["island-caption", "island-shelf-empty"],
            );
            empty.set_hexpand(true);
            empty.set_halign(gtk::Align::Center);
            empty.set_xalign(0.5);
            self.rail.append(&empty);
        }
        self.back.set_visible(inside_pile);
        self.update_hint();
        // The strip may have changed height.
        self.tell(PageEvent::Changed);
    }

    /// The hint, and the buttons that depend on what is selected.
    fn update_hint(&self) {
        let selected = self.selection.borrow().ids().len();
        let text = if selected > 0 {
            format!("{selected} selected")
        } else if self.open_pile.get().is_some() {
            "A pile".to_owned()
        } else if self.store.borrow().items.is_empty() {
            String::new()
        } else {
            "Drag to take out".to_owned()
        };
        self.hint.set_text(&text);
        let shown = self.shown();
        let chosen: Vec<&Item> = shown
            .iter()
            .filter(|i| self.selection.borrow().contains(i.id))
            .collect();
        self.zip.set_visible(!files_of(&chosen).is_empty());
    }

    fn tile(&self, item: &Item, in_pile: bool) -> gtk::Widget {
        let selected = self.selection.borrow().contains(item.id);
        let missing = matches!(&item.content, Content::File { path } if !Path::new(path).exists());
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 3);
        tile.add_css_class("island-shelf-tile");
        tile.set_size_request(TILE_W, -1);
        // A tile is as wide as TILE_W and no wider: the picture inside asks to expand, and that would carry up to the tile
        // and share the rail's free width among the few tiles there are (I23).
        tile.set_hexpand(false);
        tile.set_halign(gtk::Align::Start);
        tile.set_valign(gtk::Align::Start);
        if selected {
            tile.add_css_class("selected");
        }
        if missing {
            tile.add_css_class("missing");
        }

        // The picture: a thumbnail, an icon, or the start of the text.
        let face = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        face.add_css_class("island-shelf-face");
        face.set_size_request(TILE_W - 14, 64);
        face.set_overflow(gtk::Overflow::Hidden);
        let kind: String = match &item.content {
            Content::File { path } => {
                let (ctype, _) = gio::content_type_guess(Some(path), None);
                if ctype.starts_with("image/") && !missing {
                    let picture = gtk::Picture::new();
                    picture.set_content_fit(gtk::ContentFit::Cover);
                    picture.set_hexpand(true);
                    self.thumb(path, &picture);
                    face.append(&picture);
                } else {
                    let icon = gtk::Image::from_gicon(&gio::content_type_get_icon(&ctype));
                    icon.set_pixel_size(40);
                    icon.set_hexpand(true);
                    face.append(&icon);
                }
                if missing {
                    "Missing".to_owned()
                } else {
                    gio::content_type_get_description(&ctype).to_string()
                }
            }
            Content::Text { text } => {
                let l = label(text.trim(), &["island-shelf-text"]);
                l.set_wrap(true);
                l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                l.set_lines(4);
                l.set_ellipsize(gtk::pango::EllipsizeMode::End);
                l.set_valign(gtk::Align::Start);
                face.append(&l);
                "Text".to_owned()
            }
            Content::Link { .. } => {
                let icon = gtk::Image::from_icon_name("lucide-globe-symbolic");
                icon.set_pixel_size(32);
                icon.set_hexpand(true);
                face.append(&icon);
                "Link".to_owned()
            }
            Content::Pile { items } => {
                let icon = gtk::Image::from_icon_name("lucide-layers-symbolic");
                icon.set_pixel_size(32);
                icon.set_hexpand(true);
                face.append(&icon);
                let names: Vec<String> = items.iter().take(2).map(title).collect();
                names.join(", ")
            }
        };
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&face));
        if item.pinned {
            let pin = gtk::Image::from_icon_name("lucide-pin-symbolic");
            pin.add_css_class("island-shelf-badge");
            pin.set_halign(gtk::Align::End);
            pin.set_valign(gtk::Align::End);
            overlay.add_overlay(&pin);
        }
        let remove = gtk::Button::from_icon_name("lucide-x-symbolic");
        remove.add_css_class("island-shelf-remove");
        remove.set_halign(gtk::Align::End);
        remove.set_valign(gtk::Align::Start);
        remove.set_focusable(false);
        remove.set_opacity(0.0);
        remove.set_tooltip_text(Some("Remove"));
        crate::island::speak::name(&remove, &format!("Remove {} from the shelf", title(item)));
        overlay.add_overlay(&remove);
        tile.append(&overlay);
        let name = label(&title(item), &["island-shelf-title"]);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.set_max_width_chars(14);
        tile.append(&name);
        let caption = label(&kind, &["island-caption", "island-small"]);
        caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
        caption.set_max_width_chars(14);
        tile.append(&caption);

        let id = item.id;
        let weak = self.me.clone();
        // The remove badge shows while the pointer is on the tile.
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter({
            let remove = remove.clone();
            move |_, _, _| remove.set_opacity(1.0)
        });
        motion.connect_leave({
            let remove = remove.clone();
            move |_| remove.set_opacity(0.0)
        });
        tile.add_controller(motion);
        remove.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.remove(id);
                }
            }
        });
        // A click selects, a double click opens.
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        click.connect_released({
            let weak = weak.clone();
            move |gesture, presses, _, _| {
                let Some(page) = weak.upgrade() else { return };
                let mods = gesture.current_event_state();
                if presses >= 2 {
                    page.open_item(id);
                } else {
                    page.click(
                        id,
                        mods.contains(gdk::ModifierType::CONTROL_MASK),
                        mods.contains(gdk::ModifierType::SHIFT_MASK),
                    );
                }
            }
        });
        tile.add_controller(click);
        let secondary = gtk::GestureClick::new();
        secondary.set_button(gdk::BUTTON_SECONDARY);
        secondary.connect_pressed({
            let (weak, tile) = (weak.clone(), tile.clone());
            move |_, _, _, _| {
                if let Some(page) = weak.upgrade() {
                    page.menu(id, &tile);
                }
            }
        });
        tile.add_controller(secondary);
        // Out: the selection is dragged, and what was accepted leaves the shelf.
        let drag = gtk::DragSource::new();
        drag.set_actions(gdk::DragAction::COPY | gdk::DragAction::MOVE);
        drag.connect_prepare({
            let weak = weak.clone();
            move |_, _, _| weak.upgrade().and_then(|page| page.drag_content(id))
        });
        drag.connect_drag_end({
            let weak = weak.clone();
            move |_, drag, _| {
                if !drag.selected_action().is_empty()
                    && let Some(page) = weak.upgrade()
                {
                    page.dragged_out();
                }
            }
        });
        tile.add_controller(drag);
        // In: a drop onto a tile makes a pile (not inside a pile).
        if !in_pile {
            let target = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
            target.set_types(&[
                gdk::FileList::static_type(),
                gio::File::static_type(),
                String::static_type(),
            ]);
            target.connect_drop({
                let weak = weak.clone();
                move |_, value, _, _| {
                    let Some(page) = weak.upgrade() else {
                        return false;
                    };
                    page.drop_onto(id, contents_of(value))
                }
            });
            tile.add_controller(target);
        }
        tile.set_tooltip_text(Some(&title(item)));
        crate::island::speak::group(&tile, &format!("{}, {kind}", title(item)));
        crate::island::speak::describe(&tile, "Click to select, double click to open");
        tile.upcast()
    }

    /// Loads a picture's thumbnail on a thread of its own, once.
    fn thumb(&self, path: &str, picture: &gtk::Picture) {
        if let Some(texture) = self.thumbs.borrow().get(path) {
            picture.set_paintable(Some(texture));
            return;
        }
        let (weak, path, picture) = (self.me.clone(), path.to_owned(), picture.clone());
        glib::spawn_future_local(async move {
            let read = path.clone();
            let loaded = gio::spawn_blocking(move || load_thumb(&read, 192)).await;
            let Ok(Some(thumb)) = loaded else { return };
            let texture: gdk::Texture = thumb.texture().upcast();
            picture.set_paintable(Some(&texture));
            if let Some(page) = weak.upgrade() {
                page.thumbs.borrow_mut().insert(path, texture);
            }
        });
    }

    // ---- selecting, opening and removing ------------------------------------------------------------------------

    fn click(&self, id: u64, ctrl: bool, shift: bool) {
        let order = self.order();
        self.selection.borrow_mut().click(id, &order, ctrl, shift);
        self.hide_confirm();
        self.render();
    }

    fn open_item(&self, id: u64) {
        let Some(item) = self.shown().into_iter().find(|i| i.id == id) else {
            return;
        };
        match &item.content {
            Content::Pile { .. } => {
                self.open_pile.set(Some(id));
                self.selection.borrow_mut().clear();
                self.render();
            }
            Content::File { path } => {
                let uri = gio::File::for_path(path).uri();
                let context = self.widget.display().app_launch_context();
                autark_common::launch::open_uri_later("island", &uri, &context);
                self.tell(PageEvent::Close);
            }
            Content::Link { url } => {
                let context = self.widget.display().app_launch_context();
                autark_common::launch::open_uri_later("island", url, &context);
                self.tell(PageEvent::Close);
            }
            Content::Text { text } => {
                self.widget.display().clipboard().set_text(text);
                self.notice("Copied");
            }
        }
    }

    fn leave_pile(&self) {
        if self.open_pile.take().is_some() {
            self.selection.borrow_mut().clear();
            self.render();
        }
    }

    fn remove(&self, id: u64) {
        match self.open_pile.get() {
            Some(pile) => {
                self.store.borrow_mut().take_from_pile(pile, id);
                // The item is taken out of the pile; here it is removed, not returned to the shelf.
                self.store.borrow_mut().remove(id);
            }
            None => self.store.borrow_mut().remove_all_of(&[id]),
        }
        self.save();
        self.render();
    }

    /// Trash: the selection goes; with nothing selected it asks before clearing what is not pinned.
    fn trash(&self) {
        let ids: Vec<u64> = self.selection.borrow().ids().to_vec();
        if !ids.is_empty() {
            match self.open_pile.get() {
                Some(pile) => {
                    for id in &ids {
                        self.store.borrow_mut().take_from_pile(pile, *id);
                        self.store.borrow_mut().remove(*id);
                    }
                }
                None => self.store.borrow_mut().remove_all_of(&ids),
            }
            self.selection.borrow_mut().clear();
            self.save();
            self.render();
            return;
        }
        let loose = self
            .store
            .borrow()
            .items
            .iter()
            .filter(|i| !i.pinned)
            .count();
        if loose == 0 || self.open_pile.get().is_some() {
            return;
        }
        self.confirm_label.set_text(&format!(
            "Clear {loose} {}? Pinned ones stay.",
            if loose == 1 { "tile" } else { "tiles" }
        ));
        self.confirm.set_visible(true);
        self.tell(PageEvent::Changed);
    }

    fn clear_shelf(&self) {
        self.store.borrow_mut().clear_unpinned();
        self.save();
        self.hide_confirm();
        self.render();
    }

    fn hide_confirm(&self) {
        if self.confirm.is_visible() {
            self.confirm.set_visible(false);
            self.tell(PageEvent::Changed);
        }
    }

    // ---- in and out ---------------------------------------------------------------------------------------------

    /// Puts dropped things on the shelf; whether any were taken.
    fn take(&self, contents: Vec<Content>) -> bool {
        if contents.is_empty() {
            return false;
        }
        let now = unix_now();
        let mut taken = false;
        for content in contents {
            taken |= self.store.borrow_mut().add(content, now).is_some();
        }
        self.save();
        self.render();
        taken
    }

    fn drop_onto(&self, target: u64, contents: Vec<Content>) -> bool {
        if contents.is_empty() {
            return false;
        }
        let made = self
            .store
            .borrow_mut()
            .pile_onto(target, contents, unix_now());
        self.save();
        self.render();
        made.is_some()
    }

    /// What a drag from tile `id` carries: the selection if the tile is in it, else the tile alone (which becomes the
    /// selection). Files go as files, and texts and links as text, one to a line.
    fn drag_content(&self, id: u64) -> Option<gdk::ContentProvider> {
        if !self.selection.borrow().contains(id) {
            self.selection
                .borrow_mut()
                .click(id, &self.order(), false, false);
        }
        let shown = self.shown();
        let chosen: Vec<&Item> = shown
            .iter()
            .filter(|i| self.selection.borrow().contains(i.id))
            .collect();
        let files: Vec<gio::File> = files_of(&chosen)
            .iter()
            .filter(|p| Path::new(p).exists())
            .map(gio::File::for_path)
            .collect();
        let mut lines: Vec<String> = Vec::new();
        for item in &chosen {
            for one in Store::flat(item) {
                match &one.content {
                    Content::Text { text } => lines.push(text.clone()),
                    Content::Link { url } => lines.push(url.clone()),
                    _ => {}
                }
            }
        }
        let mut providers: Vec<gdk::ContentProvider> = Vec::new();
        if !files.is_empty() {
            providers.push(gdk::ContentProvider::for_value(
                &gdk::FileList::from_array(&files).to_value(),
            ));
        }
        if !lines.is_empty() {
            providers.push(gdk::ContentProvider::for_value(
                &lines.join("\n").to_value(),
            ));
        }
        match providers.len() {
            0 => None,
            1 => providers.pop(),
            _ => Some(gdk::ContentProvider::new_union(&providers)),
        }
    }

    /// A drag ended and was accepted: what was dragged leaves the shelf, but for the pinned.
    fn dragged_out(&self) {
        let ids: Vec<u64> = self.selection.borrow().ids().to_vec();
        match self.open_pile.get() {
            Some(pile) => {
                for id in &ids {
                    self.store.borrow_mut().take_from_pile(pile, *id);
                    self.store.borrow_mut().remove(*id);
                }
            }
            None => {
                self.store.borrow_mut().remove_unpinned(&ids);
            }
        }
        self.selection.borrow_mut().clear();
        self.save();
        self.render();
    }

    fn zip_selected(&self) {
        let shown = self.shown();
        let chosen: Vec<&Item> = shown
            .iter()
            .filter(|i| self.selection.borrow().contains(i.id))
            .collect();
        let files: Vec<String> = files_of(&chosen)
            .into_iter()
            .filter(|p| Path::new(p).exists())
            .collect();
        // `autark-archive compress` packs files of one folder, so one archive for each folder.
        let mut folders: Vec<(PathBuf, Vec<String>)> = Vec::new();
        for file in files {
            let parent = Path::new(&file)
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            match folders.iter_mut().find(|(p, _)| *p == parent) {
                Some((_, list)) => list.push(file),
                None => folders.push((parent, vec![file])),
            }
        }
        let count: usize = folders.iter().map(|(_, l)| l.len()).sum();
        for (_, list) in &folders {
            let mut argv: Vec<&str> = vec!["autark-archive", "compress"];
            argv.extend(list.iter().map(String::as_str));
            autark_common::launch::run_later("island", &argv);
        }
        if count > 0 {
            self.notice(&format!(
                "Zipping {count} {}",
                if count == 1 { "file" } else { "files" }
            ));
        }
    }

    fn choose_files(&self) {
        let Some(turn) = DialogTurn::take() else {
            return;
        };
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Add to the shelf");
        let weak = self.me.clone();
        self.tell(PageEvent::Dialog(true));
        glib::spawn_future_local(async move {
            // No parent: the Island is a layer surface, which GTK can't name to the file chooser's portal. It tries all the
            // same, and the compositor ends the whole bar for it.
            let chosen = dialog.open_multiple_future(gtk::Window::NONE).await;
            drop(turn);
            let Some(page) = weak.upgrade() else { return };
            page.tell(PageEvent::Dialog(false));
            let Ok(files) = chosen else { return };
            let contents: Vec<Content> = (0..files.n_items())
                .filter_map(|i| files.item(i).and_downcast::<gio::File>())
                .filter_map(|f| f.path())
                .map(|p| Content::File {
                    path: p.to_string_lossy().into_owned(),
                })
                .collect();
            page.take(contents);
        });
    }

    // ---- the menu -----------------------------------------------------------------------------------------------

    /// The right-click menu of tile `id`.
    fn menu(&self, id: u64, tile: &gtk::Box) {
        let Some(item) = self.shown().into_iter().find(|i| i.id == id) else {
            return;
        };
        if !self.selection.borrow().contains(id) {
            self.selection
                .borrow_mut()
                .click(id, &self.order(), false, false);
            self.render();
        }
        let popover = gtk::Popover::new();
        popover.add_css_class("island-menu");
        popover.set_has_arrow(false);
        popover.set_parent(tile);
        // The menu is a surface of its own: while it is open the card is held (see `PageEvent::Hold`).
        popover.connect_closed({
            let weak = self.me.clone();
            move |p| {
                if let Some(page) = weak.upgrade() {
                    page.tell(PageEvent::Hold(false));
                }
                let p = p.clone();
                glib::idle_add_local_once(move || p.unparent());
            }
        });
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let entry = |text: &str, act: Act| {
            let b = gtk::Button::with_label(text);
            b.add_css_class("island-choice");
            b.set_focusable(false);
            let (weak, popover) = (self.me.clone(), popover.clone());
            b.connect_clicked(move |_| {
                popover.popdown();
                if let Some(page) = weak.upgrade() {
                    act(&page);
                }
            });
            b
        };
        let in_pile = self.open_pile.get().is_some();
        if !in_pile {
            let on = !item.pinned;
            list.append(&entry(
                if on { "Pin" } else { "Unpin" },
                Box::new(move |p| {
                    p.store.borrow_mut().pin(id, on);
                    p.save();
                    p.render();
                }),
            ));
        }
        match &item.content {
            Content::File { path } => {
                list.append(&entry("Open", Box::new(move |p| p.open_item(id))));
                let (ctype, _) = gio::content_type_guess(Some(path), None);
                let apps = gio::AppInfo::all_for_type(&ctype);
                if !apps.is_empty() {
                    let path = path.clone();
                    let (weak, list2, popover2) = (self.me.clone(), list.clone(), popover.clone());
                    let with = gtk::Button::with_label("Open with…");
                    with.add_css_class("island-choice");
                    with.set_focusable(false);
                    with.connect_clicked(move |_| {
                        while let Some(child) = list2.first_child() {
                            list2.remove(&child);
                        }
                        for app in gio::AppInfo::all_for_type(&ctype).into_iter().take(8) {
                            let b = gtk::Button::with_label(&app.name());
                            b.add_css_class("island-choice");
                            b.set_focusable(false);
                            let (path, weak, popover3) =
                                (path.clone(), weak.clone(), popover2.clone());
                            b.connect_clicked(move |_| {
                                popover3.popdown();
                                // As the launcher starts it, so its graphics card switch counts here too.
                                let (app, uri) = (app.clone(), gio::File::for_path(&path).uri());
                                glib::spawn_future_local(async move {
                                    let uris = [uri.as_str()];
                                    let started =
                                        autark_common::launch::launch_app(&app, &uris, None);
                                    if let Err(err) = started.await {
                                        eprintln!("island: shelf: {err}");
                                    }
                                });
                                if let Some(page) = weak.upgrade() {
                                    page.tell(PageEvent::Close);
                                }
                            });
                            list2.append(&b);
                        }
                    });
                    list.append(&with);
                }
                let folder = Path::new(path)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned());
                if let Some(folder) = folder {
                    list.append(&entry(
                        "Show in Files",
                        Box::new(move |p| {
                            autark_common::launch::run_later("island", &["autark-files", &folder]);
                            p.tell(PageEvent::Close);
                        }),
                    ));
                }
            }
            Content::Link { url } => {
                list.append(&entry("Open", Box::new(move |p| p.open_item(id))));
                let url = url.clone();
                list.append(&entry(
                    "Copy",
                    Box::new(move |p| {
                        p.widget.display().clipboard().set_text(&url);
                        p.notice("Copied");
                    }),
                ));
            }
            Content::Text { .. } => {
                list.append(&entry("Copy", Box::new(move |p| p.open_item(id))));
            }
            Content::Pile { .. } => {
                list.append(&entry("Open", Box::new(move |p| p.open_item(id))));
                list.append(&entry(
                    "Spread out",
                    Box::new(move |p| {
                        p.store.borrow_mut().expand(id);
                        p.save();
                        p.render();
                    }),
                ));
            }
        }
        if !in_pile && self.selection.borrow().ids().len() > 1 {
            list.append(&entry(
                "Make a pile",
                Box::new(|p| {
                    let ids: Vec<u64> = p.selection.borrow().ids().to_vec();
                    p.store.borrow_mut().merge(&ids, unix_now());
                    p.selection.borrow_mut().clear();
                    p.save();
                    p.render();
                }),
            ));
        }
        list.append(&entry("Remove", Box::new(move |p| p.remove(id))));
        popover.set_child(Some(&list));
        self.tell(PageEvent::Hold(true));
        popover.popup();
    }
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if active {
            // Another page (Downloads) may have put something on the shelf since.
            *self.store.borrow_mut() = Store::load(&self.path);
            self.render();
            return;
        }
        self.selection.borrow_mut().clear();
        self.open_pile.set(None);
        self.confirm.set_visible(false);
        self.thumbs.borrow_mut().clear();
        while let Some(child) = self.rail.first_child() {
            self.rail.remove(&child);
        }
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.on_event.borrow_mut() = Some(f);
    }

    fn title_extra(&self) -> Option<gtk::Widget> {
        Some(self.top.clone().upcast())
    }

    /// Ctrl+A selects all; Delete removes the selection; Return opens it.
    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        if ctrl && matches!(key, gdk::Key::a | gdk::Key::A) {
            let order = self.order();
            self.selection.borrow_mut().select_all(&order);
            self.render();
            return true;
        }
        if ctrl {
            return false;
        }
        match key {
            gdk::Key::Delete | gdk::Key::BackSpace if !self.selection.borrow().is_empty() => {
                self.trash();
                true
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                let ids: Vec<u64> = self.selection.borrow().ids().to_vec();
                for id in ids {
                    self.open_item(id);
                }
                true
            }
            _ => false,
        }
    }

    /// Escape: the question, then the selection, then the pile.
    fn escape(&self) -> bool {
        if self.confirm.is_visible() {
            self.hide_confirm();
            return true;
        }
        if !self.selection.borrow().is_empty() {
            self.selection.borrow_mut().clear();
            self.render();
            return true;
        }
        if self.open_pile.get().is_some() {
            self.leave_pile();
            return true;
        }
        false
    }

    fn accepts_drop(&self) -> bool {
        true
    }

    fn drop_value(&self, value: &glib::Value) -> bool {
        self.take(contents_of(value))
    }
}

/// The page with a file and a note on the shelf, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample(dir: &std::path::Path) -> gtk::Widget {
    let page = Page::new(dir.join("shelf.json"));
    page.store.borrow_mut().add(
        Content::File {
            path: dir.join("a.txt").to_string_lossy().into_owned(),
        },
        1,
    );
    page.store.borrow_mut().add(
        Content::Text {
            text: "a note".into(),
        },
        2,
    );
    page.render();
    page.widget.clone().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> Content {
        Content::File { path: path.into() }
    }

    fn text(t: &str) -> Content {
        Content::Text { text: t.into() }
    }

    fn link(u: &str) -> Content {
        Content::Link { url: u.into() }
    }

    fn ids(store: &Store) -> Vec<u64> {
        store.items.iter().map(|i| i.id).collect()
    }

    fn temp(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "autark-shelf-test-{}-{}-{name}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn the_shelf_survives_a_save_and_a_load_and_is_private() {
        let folder = temp("round");
        let path = folder.join("autark").join("shelf.json");
        let mut store = Store::default();
        store.add(file("/home/me/a.png"), 1);
        store.add(text("remember the milk"), 2);
        let l = store.add(link("https://example.com/x"), 3).unwrap();
        store.pin(l, true);
        store.pile_onto(store.items[1].id, vec![file("/home/me/b.pdf")], 4);
        store.save(&path).unwrap();
        let back = Store::load(&path);
        assert_eq!(back, store);
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_missing_file_is_an_empty_shelf_and_one_that_is_not_a_shelf_is_set_aside() {
        let folder = temp("bad");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("shelf.json");
        assert!(Store::load(&path).items.is_empty());
        std::fs::write(&path, "[1, 2").unwrap();
        assert!(Store::load(&path).items.is_empty());
        assert!(!path.exists());
        assert!(path.with_extension("json.bad").exists());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn the_newest_tile_is_first_after_the_pinned_ones_and_the_same_thing_moves_to_the_front() {
        let mut store = Store::default();
        let a = store.add(file("/a"), 1).unwrap();
        let b = store.add(file("/b"), 2).unwrap();
        let c = store.add(link("https://c.example"), 3).unwrap();
        assert_eq!(ids(&store), [c, b, a]);
        store.pin(a, true);
        assert_eq!(ids(&store), [a, c, b]);
        // The same path again is the same tile, moved to the front (after the pinned).
        assert_eq!(store.add(file("/b"), 4), Some(b));
        assert_eq!(ids(&store), [a, b, c]);
        assert_eq!(store.items.len(), 3);
        store.pin(a, false);
        assert_eq!(ids(&store), [a, b, c]);
        // A pinned tile that is added again stays first.
        store.pin(c, true);
        assert_eq!(store.add(link("https://c.example"), 5), Some(c));
        assert_eq!(ids(&store)[0], c);
    }

    #[test]
    fn there_are_at_most_sixty_tiles_and_a_text_is_cut() {
        let mut store = Store::default();
        for i in 0..MAX_ITEMS + 10 {
            store.add(file(&format!("/f{i}")), i as u64);
        }
        assert_eq!(store.items.len(), MAX_ITEMS);
        // The oldest went; the newest is first.
        assert_eq!(
            store.items[0].content,
            file(&format!("/f{}", MAX_ITEMS + 9))
        );
        assert!(!store.items.iter().any(|i| i.content == file("/f0")));
        // With every tile pinned, nothing more is added.
        let all: Vec<u64> = ids(&store);
        for id in all {
            store.pin(id, true);
        }
        assert_eq!(store.add(file("/new"), 1000), None);
        let mut small = Store::default();
        small.add(text(&"é".repeat(MAX_TEXT + 50)), 1);
        let Content::Text { text } = &small.items[0].content else {
            panic!("not text")
        };
        assert_eq!(text.chars().count(), MAX_TEXT);
    }

    #[test]
    fn a_drop_onto_a_tile_makes_a_pile_of_the_two() {
        let mut store = Store::default();
        let a = store.add(file("/a"), 1).unwrap();
        let b = store.add(file("/b"), 2).unwrap();
        store.add(text("note"), 3);
        // b is dropped on a: b leaves the shelf and joins a in a pile that takes a's place.
        let pile = store
            .pile_onto(a, vec![file("/b"), link("https://x.example")], 4)
            .unwrap();
        assert!(store.find(b).is_none());
        assert!(store.find(a).is_none());
        let Content::Pile { items } = &store.find(pile).unwrap().content else {
            panic!("not a pile")
        };
        let contents: Vec<_> = items.iter().map(|i| i.content.clone()).collect();
        assert_eq!(
            contents,
            [file("/a"), file("/b"), link("https://x.example")]
        );
        assert_eq!(store.items.len(), 2);
        // Onto the pile, they join it, and what is already in it is not added twice.
        assert_eq!(
            store.pile_onto(pile, vec![file("/b"), text("more")], 5),
            Some(pile)
        );
        let Content::Pile { items } = &store.find(pile).unwrap().content else {
            panic!("not a pile")
        };
        assert_eq!(items.len(), 4);
        // A pile dropped on a tile gives that tile its items.
        let other = store
            .items
            .iter()
            .find(|i| i.content == text("note"))
            .unwrap()
            .id;
        let moved = store
            .items
            .iter()
            .find(|i| matches!(i.content, Content::Pile { .. }))
            .unwrap()
            .clone();
        let merged = store
            .pile_onto(other, vec![moved.content.clone()], 6)
            .unwrap();
        let Content::Pile { items } = &store.find(merged).unwrap().content else {
            panic!("not a pile")
        };
        assert_eq!(items.len(), 5);
        // No such tile: nothing happens.
        assert_eq!(store.pile_onto(9999, vec![file("/z")], 7), None);
        // Dropping a tile's own content on it changes nothing.
        let mut one = Store::default();
        let x = one.add(file("/x"), 1).unwrap();
        assert_eq!(one.pile_onto(x, vec![file("/x")], 2), Some(x));
        assert_eq!(one.items.len(), 1);
        assert!(matches!(one.items[0].content, Content::File { .. }));
    }

    #[test]
    fn a_pile_is_spread_out_in_place_and_one_made_of_a_selection() {
        let mut store = Store::default();
        let a = store.add(file("/a"), 1).unwrap();
        let b = store.add(file("/b"), 2).unwrap();
        let c = store.add(file("/c"), 3).unwrap();
        let d = store.add(file("/d"), 4).unwrap();
        // Shelf order: d c b a. Merge c and a: the pile takes c's place, a leaves.
        let pile = store.merge(&[a, c], 5).unwrap();
        assert_eq!(store.items.len(), 3);
        assert_eq!(store.items[0].id, d);
        assert_eq!(store.items[1].id, pile);
        assert_eq!(store.items[2].id, b);
        assert_eq!(store.merge(&[b], 6), None);
        assert!(store.expand(pile));
        let order: Vec<Content> = store.items.iter().map(|i| i.content.clone()).collect();
        assert_eq!(order, [file("/d"), file("/c"), file("/a"), file("/b")]);
        assert!(!store.expand(d));
        assert!(!store.expand(12345));
    }

    #[test]
    fn a_pile_left_with_one_thing_gives_it_back_to_the_shelf() {
        let mut store = Store::default();
        let a = store.add(file("/a"), 1).unwrap();
        let pile = store.pile_onto(a, vec![file("/b"), file("/c")], 2).unwrap();
        let Content::Pile { items } = &store.find(pile).unwrap().content else {
            panic!("not a pile")
        };
        let (first, second) = (items[0].id, items[1].id);
        assert!(store.take_from_pile(pile, first));
        assert!(store.find(pile).is_some());
        assert!(store.take_from_pile(pile, second));
        // One left: the pile is gone and its last thing is on the shelf.
        assert!(store.find(pile).is_none());
        assert_eq!(store.items.len(), 1);
        assert_eq!(store.items[0].content, file("/c"));
        assert!(!store.take_from_pile(pile, 1));
    }

    #[test]
    fn what_leaves_the_shelf_is_what_is_not_pinned() {
        let mut store = Store::default();
        let a = store.add(file("/a"), 1).unwrap();
        let b = store.add(file("/b"), 2).unwrap();
        let c = store.add(file("/c"), 3).unwrap();
        store.pin(b, true);
        assert_eq!(store.remove_unpinned(&[a, b]), 1);
        assert_eq!(ids(&store), [b, c]);
        assert_eq!(store.clear_unpinned(), 1);
        assert_eq!(ids(&store), [b]);
        store.remove_all_of(&[b]);
        assert!(store.items.is_empty());
    }

    #[test]
    fn ids_read_from_a_file_are_made_different() {
        let mut store = Store {
            items: vec![
                Item {
                    id: 0,
                    content: file("/a"),
                    pinned: false,
                    added: 0,
                },
                Item {
                    id: 3,
                    content: file("/b"),
                    pinned: false,
                    added: 0,
                },
                Item {
                    id: 3,
                    content: Content::Pile {
                        items: vec![Item {
                            id: 3,
                            content: file("/c"),
                            pinned: false,
                            added: 0,
                        }],
                    },
                    pinned: false,
                    added: 0,
                },
            ],
            next_id: 0,
        };
        store.normalise();
        let mut all = ids(&store);
        if let Content::Pile { items } = &store.items[2].content {
            all.extend(items.iter().map(|i| i.id));
        }
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 4);
        assert!(!all.contains(&0));
        let fresh = store.add(file("/new"), 1).unwrap();
        assert!(!all.contains(&fresh));
    }

    fn click_all(selection: &mut Selection, order: &[u64], clicks: &[(u64, bool, bool)]) {
        for (id, ctrl, shift) in clicks {
            selection.click(*id, order, *ctrl, *shift);
        }
    }

    #[test]
    fn a_click_selects_one_ctrl_adds_and_shift_takes_a_range() {
        let order = [1, 2, 3, 4, 5];
        let mut s = Selection::default();
        click_all(&mut s, &order, &[(2, false, false)]);
        assert_eq!(s.ids(), [2]);
        click_all(&mut s, &order, &[(4, true, false)]);
        assert_eq!(s.ids(), [2, 4]);
        click_all(&mut s, &order, &[(2, true, false)]);
        assert_eq!(s.ids(), [4]);
        // Shift goes from the anchor (the last plain or Ctrl click) to the clicked one, either way round.
        click_all(&mut s, &order, &[(2, false, false), (5, false, true)]);
        assert_eq!(s.ids(), [2, 3, 4, 5]);
        click_all(&mut s, &order, &[(1, false, true)]);
        assert_eq!(s.ids(), [1, 2]);
        // A plain click goes back to one.
        click_all(&mut s, &order, &[(3, false, false)]);
        assert_eq!(s.ids(), [3]);
        // Shift with no anchor is a plain click.
        let mut fresh = Selection::default();
        click_all(&mut fresh, &order, &[(4, false, true)]);
        assert_eq!(fresh.ids(), [4]);
        fresh.select_all(&order);
        assert_eq!(fresh.ids(), order);
        // Tiles that are gone are let go.
        fresh.retain(&[2, 3]);
        assert_eq!(fresh.ids(), [2, 3]);
        fresh.clear();
        assert!(fresh.is_empty());
    }

    #[test]
    fn dropped_text_is_files_links_or_text() {
        assert_eq!(
            classify("file:///home/me/My%20Doc.pdf\nfile:///tmp/b.txt\n"),
            [file("/home/me/My Doc.pdf"), file("/tmp/b.txt")]
        );
        assert_eq!(classify("# a comment\nfile:///x/y"), [file("/x/y")]);
        assert_eq!(
            classify("https://example.com/a\nhttp://b.example"),
            [link("https://example.com/a"), link("http://b.example")]
        );
        assert_eq!(
            classify("see https://example.com"),
            [text("see https://example.com")]
        );
        assert_eq!(classify("one\ntwo"), [text("one\ntwo")]);
        assert_eq!(classify("  \n\n"), Vec::<Content>::new());
        // A mix of a file address and a word is text.
        assert_eq!(classify("file:///a\nhello"), [text("file:///a\nhello")]);
        assert_eq!(uri_to_path("file://localhost/a/b"), Some("/a/b".into()));
        assert_eq!(uri_to_path("file://other-host/a"), None);
        assert_eq!(uri_to_path("https://a"), None);
        assert_eq!(uri_to_path("file:///caf%C3%A9"), Some("/café".into()));
        assert_eq!(uri_to_path("file:///"), Some("/".into()));
    }

    #[test]
    fn a_drop_value_becomes_tiles() {
        let list = gdk::FileList::from_array(&[
            gio::File::for_path("/a/one.txt"),
            gio::File::for_path("/b/two.txt"),
        ]);
        assert_eq!(
            contents_of(&list.to_value()),
            [file("/a/one.txt"), file("/b/two.txt")]
        );
        assert_eq!(
            contents_of(&gio::File::for_path("/c/three").to_value()),
            [file("/c/three")]
        );
        assert_eq!(
            contents_of(&"https://example.com".to_value()),
            [link("https://example.com")]
        );
        assert_eq!(
            contents_of(&"hello there".to_value()),
            [text("hello there")]
        );
        assert_eq!(contents_of(&7_i32.to_value()), Vec::<Content>::new());
    }

    #[test]
    fn a_tile_is_named_for_what_it_holds() {
        let item = |content| Item {
            id: 1,
            content,
            pinned: false,
            added: 0,
        };
        assert_eq!(title(&item(file("/home/me/report.pdf"))), "report.pdf");
        assert_eq!(title(&item(text("\n  first line  \nsecond"))), "first line");
        assert_eq!(
            title(&item(text(&"x".repeat(50)))),
            format!("{}…", "x".repeat(40))
        );
        assert_eq!(
            title(&item(link("https://example.com/path/"))),
            "example.com/path"
        );
        let pile = Content::Pile {
            items: vec![item(file("/a")), item(file("/b"))],
        };
        assert_eq!(title(&item(pile.clone())), "2 items");
        // A pile's files are its own for zipping and dragging.
        let loose = item(file("/c"));
        let piled = item(pile);
        assert_eq!(
            files_of(&[&piled, &loose, &item(text("t"))]),
            ["/a", "/b", "/c"]
        );
    }
}
