//! The quick switcher (Ctrl+O): type part of a title, press Enter to open it, or to create the
//! note when nothing matches. The note that Enter would open is shown beside the list.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::colours;
use crate::paper;
use crate::vault::{Note, Vault};

type OnPick = RefCell<Option<Box<dyn Fn(&Pick)>>>;

pub enum Pick {
    Open(String),
    Create(String),
}

pub struct Switcher {
    /// The dim over the whole window, with the panel on it.
    pub widget: gtk::Box,
    entry: gtk::Entry,
    results: gtk::Box,
    /// Where the note Enter would open is shown, and the words for what Enter does.
    stage: gtk::Box,
    does: gtk::Label,
    picks: RefCell<Vec<Pick>>,
    selected: Cell<usize>,
    new_tab: Cell<bool>,
    /// The notes as they were when it opened.
    vault: RefCell<Vault>,
    /// What had the keyboard when it opened, to give it back.
    before: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
    on_pick: OnPick,
}

const SHOWN: usize = 8;

impl Switcher {
    pub fn new() -> Rc<Self> {
        let entry = gtk::Entry::builder()
            .placeholder_text("Find or create a note")
            .primary_icon_name("system-search-symbolic")
            .build();
        entry.update_property(&[gtk::accessible::Property::Label("Find or create a note")]);
        let results = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let find = gtk::Box::new(gtk::Orientation::Vertical, 8);
        find.add_css_class("quick-find");
        find.set_size_request(420, -1);
        find.append(&entry);
        find.append(&results);

        let stage = gtk::Box::new(gtk::Orientation::Vertical, 0);
        stage.set_vexpand(true);
        let does = gtk::Label::new(None);
        does.add_css_class("quick-does");
        let show = gtk::Box::new(gtk::Orientation::Vertical, 0);
        show.add_css_class("quick-show");
        show.set_size_request(300, -1);
        show.append(&stage);
        show.append(&does);

        let panel = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        panel.add_css_class("quick-panel");
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Start);
        panel.set_size_request(720, 372);
        panel.append(&find);
        panel.append(&show);
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.add_css_class("switcher");
        widget.append(&panel);
        widget.set_visible(false);
        let switcher = Rc::new(Self {
            widget,
            entry,
            results,
            stage,
            does,
            picks: RefCell::default(),
            selected: Cell::new(0),
            new_tab: Cell::new(false),
            vault: RefCell::new(Vault::empty(std::path::Path::new(""))),
            before: RefCell::default(),
            on_pick: RefCell::default(),
        });

        let weak = Rc::downgrade(&switcher);
        switcher.entry.connect_changed(move |_| {
            if let Some(switcher) = weak.upgrade() {
                switcher.update();
            }
        });
        let weak = Rc::downgrade(&switcher);
        switcher.entry.connect_activate(move |_| {
            if let Some(switcher) = weak.upgrade() {
                switcher.pick(switcher.selected.get());
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&switcher);
        keys.connect_key_pressed(move |_, key, _, _| {
            weak.upgrade()
                .map_or(glib::Propagation::Proceed, |switcher| switcher.key(key))
        });
        switcher.widget.add_controller(keys);
        // A click on the dim, beside the panel, closes it.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&switcher);
        click.connect_pressed(move |_, _, x, y| {
            let Some(switcher) = weak.upgrade() else {
                return;
            };
            let under = switcher.widget.pick(x, y, gtk::PickFlags::DEFAULT);
            if under.as_ref() == Some(switcher.widget.upcast_ref()) {
                switcher.hide();
            }
        });
        switcher.widget.add_controller(click);
        switcher
    }

    pub fn connect_pick(&self, f: impl Fn(&Pick) + 'static) {
        *self.on_pick.borrow_mut() = Some(Box::new(f));
    }

    /// Opens over the window; `new_tab` says that what is picked will open in one.
    pub fn show(self: &Rc<Self>, vault: &Vault, new_tab: bool) {
        if !self.widget.is_visible() {
            let focused = self.widget.root().and_then(|root| root.focus());
            self.before
                .replace(focused.map(|widget| widget.downgrade()));
        }
        self.new_tab.set(new_tab);
        self.vault.replace(copy(vault));
        self.entry.set_text("");
        self.update();
        self.widget.set_visible(true);
        self.entry.grab_focus();
    }

    pub fn hide(&self) {
        if !self.widget.is_visible() {
            return;
        }
        self.widget.set_visible(false);
        // The copy of every note's text is not held while nothing shows it.
        self.vault.replace(Vault::empty(std::path::Path::new("")));
        if let Some(before) = self.before.take().and_then(|before| before.upgrade()) {
            before.grab_focus();
        }
    }

    pub fn is_shown(&self) -> bool {
        self.widget.is_visible()
    }

    fn key(&self, key: gdk::Key) -> glib::Propagation {
        let count = self.picks.borrow().len();
        match key {
            gdk::Key::Escape => self.hide(),
            gdk::Key::Down | gdk::Key::Tab if count > 0 => {
                self.select((self.selected.get() + 1) % count)
            }
            gdk::Key::Up | gdk::Key::ISO_Left_Tab if count > 0 => {
                self.select((self.selected.get() + count - 1) % count)
            }
            // Tab never walks out to what is behind the dim.
            gdk::Key::Tab | gdk::Key::ISO_Left_Tab => {}
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn update(self: &Rc<Self>) {
        let query = self.entry.text().trim().to_owned();
        let vault = self.vault.borrow();
        let mut picks: Vec<Pick> = rank(&vault.notes, &query)
            .into_iter()
            .take(SHOWN)
            .map(|note| Pick::Open(note.path.clone()))
            .collect();
        let exact = vault
            .notes
            .iter()
            .any(|note| note.title.eq_ignore_ascii_case(&query));
        if !query.is_empty() && !exact {
            picks.push(Pick::Create(query));
        }

        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        for (i, pick) in picks.iter().enumerate() {
            let row = match pick {
                Pick::Open(path) => vault.get(path).map(|note| result(&vault, note)),
                Pick::Create(title) => Some(create(title)),
            };
            let button = gtk::Button::builder()
                .child(&row.unwrap_or_default())
                .build();
            button.add_css_class("result");
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(switcher) = weak.upgrade() {
                    switcher.pick(i);
                }
            });
            self.results.append(&button);
        }
        drop(vault);
        self.picks.replace(picks);
        self.select(0);
    }

    fn select(&self, index: usize) {
        self.selected.set(index);
        let mut child = self.results.first_child();
        let mut i = 0;
        while let Some(widget) = child {
            if i == index {
                widget.add_css_class("selected");
            } else {
                widget.remove_css_class("selected");
            }
            child = widget.next_sibling();
            i += 1;
        }
        self.preview();
    }

    /// The picked note as paper, or a blank sheet for one not made yet, and what Enter does.
    fn preview(&self) {
        while let Some(child) = self.stage.first_child() {
            self.stage.remove(&child);
        }
        let vault = self.vault.borrow();
        let picks = self.picks.borrow();
        let pick = picks.get(self.selected.get());
        match pick {
            Some(Pick::Open(path)) => {
                if let Some(note) = vault.get(path) {
                    let card = paper::card(&vault, note, paper::Size::Tall, false);
                    card.set_halign(gtk::Align::Center);
                    card.set_margin_top(46);
                    // To be read, not pressed.
                    card.set_can_target(false);
                    card.set_can_focus(false);
                    self.stage.append(&card);
                }
            }
            Some(Pick::Create(_)) => self.stage.append(&blank()),
            None => {}
        }
        self.does.set_label(match pick {
            None => "",
            Some(_) if self.new_tab.get() => "Opens in a new tab",
            Some(Pick::Open(_)) => "Enter opens it",
            Some(Pick::Create(_)) => "Enter makes it",
        });
    }

    fn pick(&self, index: usize) {
        let picks = self.picks.borrow();
        let Some(pick) = picks.get(index) else { return };
        self.hide();
        if let Some(on_pick) = &*self.on_pick.borrow() {
            on_pick(pick);
        }
    }
}

fn copy(vault: &Vault) -> Vault {
    let notes = vault.notes.iter().map(|note| Note {
        path: note.path.clone(),
        title: note.title.clone(),
        folder: note.folder.clone(),
        modified: note.modified,
        text: note.text.clone(),
        links: note.links.clone(),
        tags: note.tags.clone(),
        preview: note.preview.clone(),
    });
    Vault {
        root: vault.root.clone(),
        notes: notes.collect(),
        folders: vault.folders.clone(),
    }
}

/// A note's row: its folder's dot, its title, its folder.
fn result(vault: &Vault, note: &Note) -> gtk::Box {
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("folder-dot");
    dot.add_css_class(colours::of(&vault.folders, &note.folder).class());
    dot.set_valign(gtk::Align::Center);
    // As wide as the plus of "Create".
    dot.set_margin_start(3);
    dot.set_margin_end(3);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.append(&dot);
    row.append(&title(&note.title));
    let folder = gtk::Label::new(Some(&note.folder));
    folder.add_css_class("folder-name");
    row.append(&folder);
    row
}

fn create(words: &str) -> gtk::Box {
    let plus = gtk::Image::from_icon_name("list-add-symbolic");
    plus.set_pixel_size(16);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.append(&plus);
    row.append(&title(&format!("Create “{words}”")));
    row
}

/// A row's words on one line, cut where the list ends.
fn title(words: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(words)
        .xalign(0.0)
        .hexpand(true)
        .max_width_chars(1)
        .ellipsize(pango::EllipsizeMode::End)
        .build()
}

/// The sheet a note not made yet will be.
fn blank() -> gtk::Box {
    let plus = gtk::Image::from_icon_name("list-add-symbolic");
    plus.set_pixel_size(24);
    plus.set_hexpand(true);
    plus.set_vexpand(true);
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sheet.add_css_class("quick-blank");
    sheet.set_size_request(132, 164);
    sheet.set_halign(gtk::Align::Center);
    sheet.set_hexpand(false);
    sheet.set_vexpand(false);
    sheet.set_margin_top(72);
    sheet.append(&plus);
    sheet
}

/// The notes whose titles match `query`, best first and the newest first among equals; all of them for an empty one.
pub fn rank<'a>(notes: &'a [Note], query: &str) -> Vec<&'a Note> {
    let mut ranked: Vec<(u32, &Note)> = notes
        .iter()
        .filter_map(|note| score(&note.title, query).map(|score| (score, note)))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.modified.cmp(&a.1.modified)));
    ranked.into_iter().map(|(_, note)| note).collect()
}

/// How well `title` matches `query`: a prefix beats a word start beats a substring beats the
/// letters in order. `None` when it doesn't match; every title matches an empty query.
fn score(title: &str, query: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    let (title, query) = (title.to_lowercase(), query.to_lowercase());
    if title.starts_with(&query) {
        return Some(400);
    }
    if title
        .split_whitespace()
        .any(|word| word.starts_with(&query))
    {
        return Some(300);
    }
    if title.contains(&query) {
        return Some(200);
    }
    let mut letters = title.chars();
    query
        .chars()
        .filter(|c| !c.is_whitespace())
        .all(|c| letters.any(|t| t == c))
        .then_some(100)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant, SystemTime};

    use super::*;

    #[test]
    fn ranking() {
        assert!(score("Autark roadmap", "aut") > score("Build log", "log"));
        assert!(score("Autark roadmap", "road") > score("Railroad", "road"));
        assert_eq!(score("Autark roadmap", "admp"), Some(100));
        assert_eq!(score("Kith", "xyz"), None);
    }

    /// A note written `age` seconds ago.
    fn note(path: &str, age: u64) -> Note {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        Note {
            path: path.to_owned(),
            title: name.trim_end_matches(".md").to_owned(),
            folder: folder.to_owned(),
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 - age),
            text: "words".to_owned(),
            links: Vec::new(),
            tags: Vec::new(),
            preview: "words".to_owned(),
        }
    }

    /// Ten notes, "Note 0" the newest.
    fn held() -> Vault {
        Vault {
            root: Path::new("/tmp/quick").to_owned(),
            notes: (0..10)
                .map(|n| note(&format!("Garden/Note {n}.md"), n))
                .collect(),
            folders: vec!["Garden".to_owned()],
        }
    }

    #[test]
    fn the_best_match_comes_first_and_the_newest_among_equals() {
        let notes = [
            note("Old soil.md", 30),
            note("Soil.md", 20),
            note("New soil.md", 10),
        ];
        let titles: Vec<_> = rank(&notes, "soil")
            .iter()
            .map(|note| note.title.as_str())
            .collect();
        assert_eq!(titles, ["Soil", "New soil", "Old soil"]);
    }

    fn pump() {
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A window with a text to type in and the switcher over it, and what was picked.
    fn window() -> (
        gtk::Window,
        gtk::TextView,
        Rc<Switcher>,
        Rc<RefCell<Vec<String>>>,
    ) {
        let text = gtk::TextView::new();
        let switcher = Switcher::new();
        let picked = Rc::new(RefCell::new(Vec::new()));
        let seen = picked.clone();
        switcher.connect_pick(move |pick| {
            seen.borrow_mut().push(match pick {
                Pick::Open(path) => path.clone(),
                Pick::Create(title) => format!("new {title}"),
            });
        });
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&text));
        overlay.add_overlay(&switcher.widget);
        let window = gtk::Window::builder()
            .child(&overlay)
            .default_width(960)
            .default_height(720)
            .build();
        window.present();
        text.grab_focus();
        pump();
        (window, text, switcher, picked)
    }

    /// Each row's words.
    fn rows(switcher: &Switcher) -> Vec<String> {
        let mut found = Vec::new();
        let mut next = switcher.results.first_child();
        while let Some(button) = next {
            let row = button.first_child().unwrap();
            let title = row.first_child().unwrap().next_sibling().unwrap();
            found.push(title.downcast::<gtk::Label>().unwrap().text().into());
            next = button.next_sibling();
        }
        found
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn it_lists_eight_notes_and_offers_to_create_what_no_note_is_called() {
        let (window, _, switcher, _) = window();
        switcher.show(&held(), false);
        assert_eq!(rows(&switcher).len(), 8);
        assert_eq!(rows(&switcher)[0], "Note 0");
        switcher.entry.set_text("Note");
        assert_eq!(rows(&switcher).len(), 9);
        assert_eq!(rows(&switcher)[8], "Create “Note”");
        // A note's own title is not offered again.
        switcher.entry.set_text("note 4");
        assert_eq!(rows(&switcher), ["Note 4"]);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn up_and_down_go_round_enter_picks_and_escape_closes() {
        let (window, _, switcher, picked) = window();
        switcher.show(&held(), false);
        switcher.entry.set_text("Note");
        assert_eq!(switcher.does.text(), "Enter opens it");
        switcher.key(gdk::Key::Down);
        assert_eq!(switcher.selected.get(), 1);
        switcher.key(gdk::Key::Up);
        switcher.key(gdk::Key::Up);
        assert_eq!(switcher.selected.get(), 8);
        assert_eq!(switcher.does.text(), "Enter makes it");
        assert!(
            switcher
                .stage
                .first_child()
                .unwrap()
                .has_css_class("quick-blank")
        );
        switcher.key(gdk::Key::Down);
        switcher.key(gdk::Key::Down);
        assert!(switcher.stage.first_child().unwrap().has_css_class("paper"));
        switcher.entry.emit_activate();
        assert_eq!(*picked.borrow(), ["Garden/Note 1.md"]);
        assert!(!switcher.is_shown());

        switcher.show(&held(), true);
        assert_eq!(switcher.does.text(), "Opens in a new tab");
        switcher.key(gdk::Key::Escape);
        assert!(!switcher.is_shown());
        assert_eq!(picked.borrow().len(), 1);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn tab_moves_the_pick_and_never_leaves_the_panel() {
        let (window, _, switcher, _) = window();
        switcher.show(&held(), false);
        assert_eq!(switcher.key(gdk::Key::Tab), glib::Propagation::Stop);
        assert_eq!(switcher.selected.get(), 1);
        switcher.key(gdk::Key::ISO_Left_Tab);
        switcher.key(gdk::Key::ISO_Left_Tab);
        assert_eq!(switcher.selected.get(), 7);
        // With nothing to pick, it still goes nowhere.
        switcher.show(&Vault::empty(Path::new("/tmp/quick")), false);
        assert_eq!(switcher.key(gdk::Key::Tab), glib::Propagation::Stop);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_keyboard_goes_back_to_the_text_it_came_from() {
        let (window, text, switcher, _) = window();
        let focused = || gtk::prelude::RootExt::focus(&window);
        let text = Some(text.upcast::<gtk::Widget>());
        assert_eq!(focused(), text);
        switcher.show(&held(), false);
        pump();
        assert_ne!(focused(), text);
        // Asked for again while open, what it came from is still the text.
        switcher.show(&held(), true);
        switcher.key(gdk::Key::Escape);
        assert_eq!(focused(), text);
        switcher.show(&held(), false);
        switcher.entry.emit_activate();
        assert_eq!(focused(), text);
        window.destroy();
    }
}
