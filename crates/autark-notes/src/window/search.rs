//! Searching all notes: what is typed in the header's search field has a page of its own, with the map of the notes,
//! those that match lit, and under it each of those with the line that matched.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use autark_common::kit;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use super::frame::Page;
use super::sidebar::FOLDER;
use super::{Notes, home, menu};
use crate::colours;
use crate::graph::{Graph, Kind};
use crate::vault::{Note, Vault};
use crate::{markdown, paper};

/// Rows made at first, and each time the page is scrolled near the end of those there are.
const ROWS: usize = 30;
/// The map's height over what was found, and alone when nothing was.
const MAP: i32 = 232;
const ALONE: i32 = 440;
/// What a line shows before its first match, and at most in all; in characters.
const BEFORE: usize = 30;
const LONGEST: usize = 200;

#[derive(Default)]
pub(super) struct State {
    parts: OnceCell<Parts>,
    /// Where the search began.
    start: RefCell<Option<Start>>,
    /// The query the page shows, the notes that match it in order, and how many of them have a row.
    query: RefCell<String>,
    found: RefCell<Vec<String>>,
    built: Cell<usize>,
    /// A look at whether more rows are wanted is waiting.
    asked: Cell<bool>,
}

struct Parts {
    scroller: gtk::ScrolledWindow,
    graph: Rc<Graph>,
    /// The words on the map.
    head: gtk::Label,
    under: gtk::Label,
    create: gtk::Button,
    create_words: gtk::Label,
    rows: gtk::Box,
}

/// A page, and what the list was filtered by on it.
#[derive(Clone)]
struct Start {
    page: Page,
    folder: Option<String>,
    tag: Option<String>,
}

pub(super) fn build(notes: &Rc<Notes>) -> gtk::Widget {
    let graph = Graph::new(Kind::Banner);
    let line = |class: &str| {
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(44)
            .build();
        label.add_css_class(class);
        label
    };
    let head = line("found-count");
    let under = line("found-under");
    let create_words = gtk::Label::builder()
        .ellipsize(pango::EllipsizeMode::Middle)
        .max_width_chars(32)
        .build();
    let create = gtk::Button::builder()
        .child(&create_words)
        .halign(gtk::Align::Start)
        .margin_top(12)
        .build();
    create.add_css_class("primary");
    // Where the folder page's words are on its picture.
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .margin_start(23)
        .margin_top(23)
        .build();
    words.append(&head);
    words.append(&under);
    words.append(&create);
    graph.widget.add_overlay(&words);
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rows.add_css_class("found");
    rows.set_overflow(gtk::Overflow::Hidden);
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(20)
        .margin_start(20)
        .margin_end(20)
        .margin_top(20)
        .margin_bottom(20)
        .build();
    column.append(&graph.widget);
    column.append(&rows);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&column)
        .build();
    scroller.add_css_class("search-page");

    let weak = Rc::downgrade(notes);
    graph.connect_open(move |path| {
        if let Some(notes) = weak.upgrade() {
            let new_tab = home::control_held(&notes.window);
            notes.show(&path, new_tab);
        }
    });
    let weak = Rc::downgrade(notes);
    create.connect_clicked(move |button| {
        if let Some(notes) = weak.upgrade() {
            make(&notes, home::control_held(button));
        }
    });
    // Escape from anywhere on the page; in the field it is the field's own.
    let weak = Rc::downgrade(notes);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(notes) = weak.upgrade().filter(|_| key == gdk::Key::Escape) else {
            return glib::Propagation::Proceed;
        };
        notes.frame.search.set_text("");
        glib::Propagation::Stop
    });
    scroller.add_controller(keys);
    let view = scroller.vadjustment();
    let weak = Rc::downgrade(notes);
    view.connect_value_changed(move |_| look_for_more(&weak));
    let weak = Rc::downgrade(notes);
    view.connect_changed(move |_| look_for_more(&weak));
    // The find bar is the note's: asked for from here, the note comes up with it.
    let weak = Rc::downgrade(notes);
    notes.find.bar.connect_reveal_child_notify(move |bar| {
        if bar.reveals_child()
            && let Some(notes) = weak.upgrade()
            && showing(&notes)
        {
            notes.go(Page::Note);
        }
    });

    let parts = Parts {
        scroller: scroller.clone(),
        graph,
        head,
        under,
        create,
        create_words,
        rows,
    };
    // Built once, with the window.
    let _ = notes.search.parts.set(parts);
    scroller.upcast()
}

fn showing(notes: &Notes) -> bool {
    notes.stack.visible_child_name().as_deref() == Some("search")
}

/// The page the window is on, to come back to.
fn here(notes: &Notes) -> Start {
    let folder = notes.folder.borrow().clone();
    let tag = notes.tag.borrow().clone();
    let page = match notes.stack.visible_child_name().as_deref() {
        Some("home") => Page::Home,
        Some("graph") => Page::Graph,
        Some("folder") => folder
            .clone()
            .map(Page::Folder)
            .or_else(|| tag.clone().map(Page::Tag))
            .unwrap_or(Page::Home),
        _ => Page::Note,
    };
    Start { page, folder, tag }
}

/// Draws the page for what is in the field.
pub(super) fn show(notes: &Rc<Notes>) -> bool {
    let Some(parts) = notes.search.parts.get() else {
        return false;
    };
    // Left open behind, it could not be asked for again.
    if notes.find.bar.reveals_child() {
        notes.find.bar.set_reveal_child(false);
        notes.editor.find("");
    }
    let entering = !showing(notes);
    if entering {
        notes.search.start.replace(Some(here(notes)));
        // All notes are searched, and the sidebar says so.
        notes.folder.replace(None);
        notes.tag.replace(None);
        notes.refresh_sidebar();
    }
    let query = notes.frame.search.text().trim().to_owned();
    // The same words again: the folder has changed under them.
    let redrawn = !entering && *notes.search.query.borrow() == query;
    notes.search.query.replace(query.clone());
    let found = notes.shown();
    let count = found.len();
    notes.search.found.replace(found);

    if count == 0 {
        parts.head.set_label("No notes match");
        parts.under.set_label(&format!("“{query}”"));
    } else {
        let s = if count == 1 { "" } else { "s" };
        parts.head.set_label(&format!("{count} note{s}"));
        parts
            .under
            .set_label(&format!("with “{query}” in the title or the text"));
    }
    // A note's file can't start with a dot.
    parts
        .create
        .set_visible(count == 0 && !query.is_empty() && !query.starts_with('.'));
    let make = format!("Create “{query}”");
    parts.create_words.set_label(&make);
    parts
        .create
        .update_property(&[gtk::accessible::Property::Label(&make)]);
    parts
        .graph
        .widget
        .set_height_request(if count == 0 { ALONE } else { MAP });
    parts.rows.set_visible(count > 0);

    if entering || redrawn {
        parts.graph.show(&notes.vault.borrow(), None);
    }
    if entering {
        // The map comes up whole, and then answers.
        parts.graph.light(None);
        let weak = Rc::downgrade(notes);
        glib::idle_add_local_once(move || {
            if let Some(notes) = weak.upgrade()
                && let Some(parts) = notes.search.parts.get()
            {
                parts.graph.fade_to(Some(lit(&notes)));
            }
        });
    } else if redrawn {
        parts.graph.light(Some(lit(notes)));
    } else {
        parts.graph.fade_to(Some(lit(notes)));
    }

    // The same page redrawn keeps its place.
    let drawn = notes.search.built.replace(0);
    let drawn = if redrawn {
        drawn
    } else {
        parts.scroller.vadjustment().set_value(0.0);
        0
    };
    while let Some(row) = parts.rows.first_child() {
        parts.rows.remove(&row);
    }
    build_rows(notes, drawn.max(ROWS));
    true
}

fn lit(notes: &Notes) -> HashSet<String> {
    notes.search.found.borrow().iter().cloned().collect()
}

/// Makes the rows that come next in the order, until there are `upto`.
fn build_rows(notes: &Rc<Notes>, upto: usize) {
    let Some(parts) = notes.search.parts.get() else {
        return;
    };
    let words = needles(&notes.search.query.borrow());
    let found = notes.search.found.borrow();
    let vault = notes.vault.borrow();
    let upto = upto.min(found.len());
    for path in &found[notes.search.built.get().min(upto)..upto] {
        if let Some(note) = vault.get(path) {
            parts.rows.append(&row(notes, &vault, note, &words));
        }
    }
    notes.search.built.set(upto);
}

/// Whether there are rows still to make and less than a screen of them below what is seen.
fn short(notes: &Notes) -> bool {
    let Some(parts) = notes.search.parts.get() else {
        return false;
    };
    let view = parts.scroller.vadjustment();
    notes.search.built.get() < notes.search.found.borrow().len()
        && view.upper() - view.value() < 2.0 * view.page_size()
}

/// Makes more rows if the page has been scrolled near the end of those there are.
fn look_for_more(weak: &Weak<Notes>) {
    let Some(notes) = weak.upgrade() else { return };
    if !short(&notes) || notes.search.asked.replace(true) {
        return;
    }
    let weak = weak.clone();
    // Not while the page is being laid out.
    glib::idle_add_local_once(move || {
        let Some(notes) = weak.upgrade() else { return };
        notes.search.asked.set(false);
        if short(&notes) {
            build_rows(&notes, notes.search.built.get() + ROWS);
        }
    });
}

/// A found note's row: its folder's tile, its title and the line that matched, the folder and the date.
fn row(notes: &Rc<Notes>, vault: &Vault, note: &Note, words: &[String]) -> gtk::Button {
    let colour = colours::of(&vault.folders, &note.folder);
    let tile = kit::tile(28, colour.system(), FOLDER);
    tile.set_valign(gtk::Align::Center);
    let title = marked(&note.title, &hits(&note.title, words), "found-title");
    let (text, bold) = excerpt(&said(note, words), words);
    let said = marked(&text, &bold, "found-line");
    let what = gtk::Box::new(gtk::Orientation::Vertical, 2);
    what.set_valign(gtk::Align::Center);
    what.append(&title);
    what.append(&said);
    let folder = colours::name(&note.folder);
    let place = gtk::Label::builder()
        .label(folder)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(16)
        .build();
    place.add_css_class("found-where");
    let when = paper::when(note.modified);
    let date = gtk::Label::builder()
        .label(&when)
        .xalign(1.0)
        .width_request(56)
        .build();
    date.add_css_class("found-when");
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    content.append(&tile);
    content.append(&what);
    content.append(&place);
    content.append(&date);
    let button = gtk::Button::builder().child(&content).build();
    button.add_css_class("found-row");
    button.update_property(&[
        gtk::accessible::Property::Label(&note.title),
        gtk::accessible::Property::Description(&format!("{folder}, {when}. {text}")),
    ]);

    let (weak, path) = (Rc::downgrade(notes), note.path.clone());
    button.connect_clicked(move |button| {
        if let Some(notes) = weak.upgrade() {
            notes.show(&path, home::control_held(button));
        }
    });
    // Pin and Move to Trash, as on a row of the list.
    let menu_at = {
        let (weak, path) = (Rc::downgrade(notes), note.path.clone());
        move |row: Option<gtk::Widget>| {
            if let (Some(notes), Some(row)) = (weak.upgrade(), row) {
                menu::for_note(&notes, &row, &path, None);
            }
        }
    };
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let at = menu_at.clone();
    click.connect_pressed(move |click, _, _, _| at(click.widget()));
    button.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |keys, key, _, held| {
        let asked = key == gdk::Key::Menu
            || (key == gdk::Key::F10 && held.contains(gdk::ModifierType::SHIFT_MASK));
        if !asked {
            return glib::Propagation::Proceed;
        }
        menu_at(keys.widget());
        glib::Propagation::Stop
    });
    button.add_controller(keys);
    button
}

/// A label of one line, bold over these byte ranges.
fn marked(text: &str, bold: &[(usize, usize)], class: &str) -> gtk::Label {
    let attributes = pango::AttrList::new();
    for &(start, end) in bold {
        let mut weight = pango::AttrInt::new_weight(pango::Weight::Bold);
        weight.set_start_index(start as u32);
        weight.set_end_index(end as u32);
        attributes.insert(weight);
    }
    let label = gtk::Label::builder()
        .label(text)
        .attributes(&attributes)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(1)
        .hexpand(true)
        .build();
    label.add_css_class(class);
    label
}

/// `text` in lower case, and for each byte of that the bytes of `text` its whole character takes: the two need not be
/// of one length.
fn folded(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut low = String::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        for l in c.to_lowercase() {
            // A word's last sigma is written apart; it is the same letter.
            low.push(if l == 'ς' { 'σ' } else { l });
            from.resize(low.len(), (at, at + c.len_utf8()));
        }
    }
    (low, from)
}

/// The words of a query, as `folded` text is searched for them.
fn needles(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|word| folded(word).0)
        .collect()
}

/// The byte ranges of `text` that read as one of the words, whatever the case: whole characters, in order and apart.
fn hits(text: &str, words: &[String]) -> Vec<(usize, usize)> {
    let (low, from) = folded(text);
    let mut found: Vec<(usize, usize)> = words
        .iter()
        .filter(|word| !word.is_empty())
        .flat_map(|word| {
            low.match_indices(word.as_str())
                .map(|(at, _)| (from[at].0, from[at + word.len() - 1].1))
        })
        .collect();
    found.sort_unstable();
    found.dedup_by(|next, kept| {
        let joins = next.0 <= kept.1;
        if joins {
            kept.1 = kept.1.max(next.1);
        }
        joins
    });
    found
}

/// A line of Markdown as it reads, without the marks that open a heading, a quote, a list or a task.
fn reads(line: &str) -> String {
    let mut rest = line.trim().trim_start_matches(['>', ' ']);
    let heading = rest.trim_start_matches('#');
    if heading.len() < rest.len() && heading.starts_with(' ') {
        rest = heading.trim_start();
    }
    for mark in ["- ", "* ", "+ "] {
        if let Some(after) = rest.strip_prefix(mark) {
            rest = after;
            break;
        }
    }
    for mark in ["[ ] ", "[x] ", "[X] "] {
        rest = rest.strip_prefix(mark).unwrap_or(rest);
    }
    let plain = markdown::plain(rest).replace(['*', '|'], " ");
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a row says of its note: its first line with one of the words in it, or else the line the list shows.
fn said(note: &Note, words: &[String]) -> String {
    let mut lines = note.text.lines();
    // Front matter is not the note's words.
    if note.text.starts_with("---\n") {
        lines.next();
        lines.find(|line| line.trim_end() == "---");
    }
    lines
        .map(reads)
        .find(|line| !hits(line, words).is_empty())
        .unwrap_or_else(|| reads(&note.preview))
}

/// `line` cut to start a little before its first match, so that the match is seen, and what of it is bold.
fn excerpt(line: &str, words: &[String]) -> (String, Vec<(usize, usize)>) {
    let first = hits(line, words).first().map_or(0, |hit| hit.0);
    let start = line[..first]
        .char_indices()
        .rev()
        .nth(BEFORE - 1)
        .map_or(0, |(at, _)| {
            line[at..first].find(' ').map_or(at, |space| at + space + 1)
        });
    let end = line[start..]
        .char_indices()
        .nth(LONGEST)
        .map_or(line.len(), |(at, _)| start + at);
    let cut = if start > 0 { "…" } else { "" };
    let text = format!("{cut}{}", &line[start..end]);
    let bold = hits(&text, words);
    (text, bold)
}

/// Makes the note of the words nothing matched.
fn make(notes: &Rc<Notes>, new_tab: bool) {
    let query = notes.search.query.borrow().clone();
    if !query.is_empty() {
        notes.follow(&query, new_tab);
    }
}

/// Goes back to where the search began.
fn leave(notes: &Rc<Notes>) {
    // Emptied by something that has since gone elsewhere, as New does, or typed in again.
    if !notes.ready() || !showing(notes) || !notes.frame.search.text().trim().is_empty() {
        return;
    }
    let Some(start) = notes.search.start.borrow().clone() else {
        return;
    };
    notes.folder.replace(start.folder);
    notes.tag.replace(start.tag);
    notes.go(start.page);
    notes.refresh_sidebar();
    notes.refresh_list();
}

pub(super) fn connect(notes: &Rc<Notes>) {
    let weak = Rc::downgrade(notes);
    notes.frame.search.connect_search_changed(move |entry| {
        let Some(notes) = weak.upgrade() else { return };
        let query = entry.text();
        if !query.trim().is_empty() {
            notes.go(Page::Search(query.to_string()));
        } else if showing(&notes) {
            // Not at once: whatever emptied the field may be on its way elsewhere.
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(notes) = weak.upgrade() {
                    leave(&notes);
                }
            });
        } else {
            // Filtered still, if a save that failed kept the page from showing.
            notes.refresh_list();
        }
    });
    // Escape in the field, as the cross does.
    notes
        .frame
        .search
        .connect_stop_search(|entry| entry.set_text(""));
    // Enter opens the first found, or makes the note there is none of.
    let weak = Rc::downgrade(notes);
    notes.frame.search.connect_activate(move |entry| {
        let Some(notes) = weak.upgrade() else { return };
        let query = entry.text();
        if query.trim().is_empty() {
            return;
        }
        // Enter can be quicker than the field is to tell of what was typed.
        if !showing(&notes) || *notes.search.query.borrow() != query.trim() {
            notes.go(Page::Search(query.to_string()));
        }
        if !showing(&notes) {
            return;
        }
        let new_tab = home::control_held(entry);
        let first = notes.search.found.borrow().first().cloned();
        match first {
            Some(path) => notes.show(&path, new_tab),
            None => make(&notes, new_tab),
        }
    });
    // Left for anywhere else, the field is emptied: no other page is filtered by what it holds.
    let weak = Rc::downgrade(notes);
    let was = Cell::new(false);
    notes.stack.connect_visible_child_name_notify(move |stack| {
        let is = stack.visible_child_name().as_deref() == Some("search");
        if was.replace(is)
            && !is
            && let Some(notes) = weak.upgrade()
            && !notes.frame.search.text().is_empty()
        {
            notes.frame.search.set_text("");
            // A folder's page has just been drawn through what the field held: it is drawn again, whole.
            if stack.visible_child_name().as_deref() == Some("folder") {
                notes.refresh_page();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant, SystemTime};

    use super::super::testing::{app, current, notes, settle, typed, vault};
    use super::*;

    const NOTES: &[(&str, &str)] = &[
        (
            "Garden/Beds.md",
            "Four beds.\n\nSee https://example.org/soil",
        ),
        ("Garden/Soil test.md", "pH 6.4. A little lime."),
        ("Reading/Books.md", "Ask about the [[Soil test|soil]] one."),
        ("Trips/Ferry.md", "First boat 06:00."),
        ("Café.md", "Ölgarten, straße."),
    ];

    fn window(name: &str, held: &[(&str, &str)]) -> Rc<Notes> {
        let notes = notes(&app(), &vault(name, held));
        notes.window.present();
        settle();
        notes
    }

    fn wait(done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(5), "never happened");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
        settle();
    }

    /// Types the words in the field and waits for their page.
    fn search(notes: &Notes, words: &str) {
        notes.frame.search.set_text(words);
        wait(|| showing(notes) && *notes.search.query.borrow() == words.trim());
    }

    fn parts(notes: &Notes) -> &Parts {
        notes.search.parts.get().unwrap()
    }

    fn rows(notes: &Notes) -> usize {
        let mut count = 0;
        let mut next = parts(notes).rows.first_child();
        while let Some(row) = next {
            count += 1;
            next = row.next_sibling();
        }
        count
    }

    fn child(notes: &Notes) -> String {
        notes.stack.visible_child_name().unwrap().into()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_page_lists_what_the_notes_own_matching_finds() {
        let notes = window("search-matches", NOTES);
        for words in ["soil", "SOIL lime", "öl", "straße", "boat beds"] {
            search(&notes, words);
            let mut expected: Vec<String> = notes
                .vault
                .borrow()
                .notes
                .iter()
                .filter(|note| note.matches(words))
                .map(|note| note.path.clone())
                .collect();
            let mut found = notes.search.found.borrow().clone();
            expected.sort();
            found.sort();
            assert_eq!(found, expected, "{words}");
            assert_eq!(rows(&notes), expected.len(), "{words}");
        }
        search(&notes, "soil");
        assert_eq!(parts(&notes).head.text(), "3 notes");
        assert!(!parts(&notes).create.is_visible());
        search(&notes, "sundial");
        assert_eq!(parts(&notes).head.text(), "No notes match");
        assert!(parts(&notes).create.is_visible());
        assert!(!parts(&notes).rows.is_visible());
        notes.window.destroy();
    }

    #[test]
    fn a_match_is_bold_in_whole_characters_whatever_the_alphabet() {
        let found = |text: &str, query: &str| -> Vec<String> {
            hits(text, &needles(query))
                .into_iter()
                .map(|(start, end)| text[start..end].to_owned())
                .collect()
        };
        assert_eq!(found("Ask the Ölgarten", "öl"), ["Öl"]);
        assert_eq!(found("straße STRAẞE", "aß"), ["aß", "Aẞ"]);
        // Its lower case is longer than it is.
        assert_eq!(found("İzmir", "i"), ["İ", "i"]);
        assert_eq!(found("ΟΔΟΣ οδος", "οδος"), ["ΟΔΟΣ", "οδος"]);
        assert_eq!(found("🌱 seeds 🌱", "🌱"), ["🌱", "🌱"]);
        assert_eq!(found("soil", "so oil"), ["soil"]);
        assert!(found("soil", "").is_empty());

        let long = format!("{} Ölgarten {}", "ä".repeat(90), "ü".repeat(300));
        let (text, bold) = excerpt(&long, &needles("garten"));
        assert!(text.starts_with('…'));
        assert!(text.chars().count() <= LONGEST + 1);
        assert_eq!(&text[bold[0].0..bold[0].1], "garten");
    }

    #[test]
    fn a_row_says_the_line_that_matched_or_the_first() {
        let note = |text: &str| {
            Note::new(
                "A.md".into(),
                "A".into(),
                String::new(),
                SystemTime::UNIX_EPOCH,
                text.into(),
            )
        };
        let soil = needles("soil");
        let matched =
            note("---\ntags: soil\n---\nFour beds.\n\n- [ ] Turn the **[[Soil]]** heap\n");
        assert_eq!(said(&matched, &soil), "Turn the Soil heap");
        let in_title_only = note("pH 6.4.\nMore.\n");
        assert_eq!(said(&in_title_only, &soil), "pH 6.4.");
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn what_is_typed_in_the_note_is_saved_before_the_page_shows() {
        let notes = window("search-saves", NOTES);
        notes.open("Trips/Ferry.md");
        settle();
        typed(&notes, " Last one 17:00.");
        let text = notes.editor.text();
        search(&notes, "17:00");
        let disk = std::fs::read_to_string(notes.vault.borrow().full_path("Trips/Ferry.md"));
        assert_eq!(disk.unwrap(), text);
        assert_eq!(*notes.search.found.borrow(), ["Trips/Ferry.md"]);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn escape_and_the_cross_go_back_where_the_search_began() {
        let notes = window("search-back", NOTES);
        notes.go(Page::Folder("Garden".into()));
        search(&notes, "boat");
        // All notes are searched, not the folder's.
        assert_eq!(*notes.search.found.borrow(), ["Trips/Ferry.md"]);
        assert!(notes.folder.borrow().is_none());
        notes.frame.search.emit_by_name::<()>("stop-search", &[]);
        wait(|| child(&notes) == "folder");
        assert_eq!(notes.folder.borrow().as_deref(), Some("Garden"));
        assert!(notes.frame.search.text().is_empty());

        notes.open("Trips/Ferry.md");
        settle();
        search(&notes, "lime");
        // The cross empties the field.
        notes.frame.search.set_text("");
        wait(|| child(&notes) == "note");
        assert_eq!(current(&notes).as_deref(), Some("Trips/Ferry.md"));
        notes.window.destroy();
    }

    /// The cards of paper on the page on screen.
    fn papers(under: &gtk::Widget) -> usize {
        let mut count = usize::from(under.has_css_class("paper"));
        let mut next = under.first_child();
        while let Some(widget) = next {
            count += papers(&widget);
            next = widget.next_sibling();
        }
        count
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_gone_to_from_the_page_is_whole_and_the_field_is_emptied() {
        let notes = window("search-leave", NOTES);
        search(&notes, "lime");
        notes.go(Page::Folder("Garden".into()));
        settle();
        assert!(notes.frame.search.text().is_empty());
        // Both of Garden's notes, not only the one that matched.
        assert_eq!(papers(&notes.stack.visible_child().unwrap()), 2);
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn enter_opens_the_first_found_and_create_makes_the_note_there_is_none_of() {
        let notes = window("search-enter", NOTES);
        search(&notes, "lime");
        notes.frame.search.emit_by_name::<()>("activate", &[]);
        settle();
        assert_eq!(current(&notes).as_deref(), Some("Garden/Soil test.md"));
        assert_eq!(child(&notes), "note");
        assert!(notes.frame.search.text().is_empty());

        search(&notes, "sundial");
        parts(&notes).create.emit_clicked();
        settle();
        assert_eq!(current(&notes).as_deref(), Some("sundial.md"));
        assert!(notes.vault.borrow().full_path("sundial.md").is_file());
        assert!(notes.frame.search.text().is_empty());
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn typing_stays_quick_with_640_notes() {
        let held: Vec<(String, String)> = (0..640)
            .map(|i| {
                let text = format!("Note {i} of many.\n\n[[Note {:03}]]\n", i % 6);
                (format!("Garden/Note {i:03}.md"), text)
            })
            .collect();
        let held: Vec<(&str, &str)> = held.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let notes = window("search-640", &held);
        search(&notes, "n");
        // The map's first layout is not a letter's doing.
        let began = Instant::now();
        wait(|| began.elapsed() > Duration::from_secs(1));
        for words in ["no", "not", "note", "note 1", "note 12", "note 1", "n"] {
            notes.frame.search.set_text(words);
            let began = Instant::now();
            notes.go(Page::Search(words.into()));
            settle();
            let took = began.elapsed();
            eprintln!("640 notes, “{words}”: {took:?}");
            assert!(took < Duration::from_millis(100), "{words}: {took:?}");
        }
        assert_eq!(rows(&notes), ROWS);
        notes.window.destroy();
    }
}
