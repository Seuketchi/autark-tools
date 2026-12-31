//! Launcher: how the launcher cleans a copied link (`launcher.toml`, `clean_url`), the person's own list of tracking
//! parameters (`tracking-params.txt`), their text snippets (`snippets.toml`) and the folder screenshots go to
//! (`shot.toml`, `folder`). The launcher reads each of these as it needs it (a copy, opening, a capture), so a change
//! applies at once.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table};

use crate::{config, privileged, ui};

mod picture;

use picture::Picture;

const MODES: [(&str, &str); 3] = [("auto", "Clean"), ("ask", "Ask"), ("off", "Leave")];

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Launcher", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    // ---- Picture -----------------------------------------------------------------------------------------------
    let picture = Picture::new();
    column.append(&picture.frame);

    // ---- Snippets ----------------------------------------------------------------------------------------------
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let add = ui::button("Add a snippet", |_| {});
    add.set_halign(gtk::Align::End);
    add.set_hexpand(true);
    let snippets = Rc::new(Snippets {
        list: list.clone(),
        add: add.clone(),
        status: status.clone(),
        flushes: Flushes::default(),
        picture,
    });
    add.connect_clicked({
        let snippets = Rc::downgrade(&snippets);
        move |_| {
            if let Some(snippets) = snippets.upgrade() {
                snippets.add();
            }
        }
    });
    fill(&snippets);
    // What is on the page reaches this weakly: the page itself holds it.
    page.connect_destroy({
        let snippets = RefCell::new(Some(snippets.clone()));
        move |_| drop(snippets.take())
    });
    body.append(&list);
    let said = ui::note(
        "Type the keyword in the launcher to find a snippet; picking it copies its text, with {date}, {time} and {clipboard} filled in.",
    );
    said.set_wrap(true);
    body.append(&said);
    let section = ui::section("Snippets", None, &body);
    section
        .first_child()
        .and_downcast::<gtk::Box>()
        .expect("the heading's line")
        .append(&add);
    column.append(&section);

    // ---- Links -------------------------------------------------------------------------------------------------
    let group = ui::group();
    let mode = mode(&config::get_str(&config::read("launcher"), "clean_url").unwrap_or_default());
    let modes = ui::segmented(&MODES, mode, {
        let status = status.clone();
        move |mode| {
            report(
                &status,
                config::edit("launcher", |document| {
                    config::set_in(document, "clean_url", mode)
                }),
            )
        }
    });
    group.append(&ui::row(
        "Copied links with tracking",
        Some("Take utm_source, fbclid and the like off a link you copy: do it, ask first, or leave it"),
        &modes,
    ));

    // The person's own tracking parameters wait behind "Edit…": most never need them.
    let params = params_path();
    let (area, _) = text_area(
        "Your tracking parameters, one name a line",
        &std::fs::read_to_string(&params).unwrap_or_default(),
        110,
        {
            let (params, status) = (params.clone(), status.clone());
            move |text| report(&status, write_text(&params, &text))
        },
    );
    let own = gtk::Box::new(gtk::Orientation::Vertical, 8);
    ui::mark_row(&own);
    own.append(&area);
    let how = ui::note(
        "One name a line. A * at the end matches every name that starts that way; # starts a comment.",
    );
    how.set_wrap(true);
    own.append(&how);
    let revealed = gtk::Revealer::builder().child(&own).build();
    let edit = ui::button("Edit…", {
        let revealed = revealed.clone();
        move |_| revealed.set_reveal_child(!revealed.reveals_child())
    });
    group.append(&ui::row(
        "Your tracking parameters",
        Some("Autark’s own list always applies."),
        &edit,
    ));
    group.append(&revealed);
    column.append(&ui::section("Clean URL", None, &group));

    // ---- Screenshots -------------------------------------------------------------------------------------------
    let group = ui::group();
    let folder = config::get_str(&config::read("shot"), "folder").unwrap_or_default();
    let shown = ui::value(&folder_label(&folder));
    shown.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    shown.set_max_width_chars(32);
    let reset = ui::button("Use default", {
        let (shown, status) = (shown.clone(), status.clone());
        move |button| {
            report(
                &status,
                config::edit("shot", |document| config::remove_in(document, "folder")),
            );
            shown.set_label(&folder_label(""));
            button.set_visible(false);
        }
    });
    reset.set_visible(!folder.is_empty());
    let choose = ui::button("Choose…", {
        let (shown, status, reset) = (shown.clone(), status.clone(), reset.clone());
        move |button| {
            let dialog = gtk::FileDialog::builder()
                .title("Save screenshots in")
                .modal(true)
                .build();
            if let Some(pictures) = glib::user_special_dir(glib::UserDirectory::Pictures) {
                dialog.set_initial_folder(Some(&gio::File::for_path(pictures)));
            }
            let window = button.root().and_downcast::<gtk::Window>();
            let (shown, status, reset) = (shown.clone(), status.clone(), reset.clone());
            dialog.select_folder(window.as_ref(), gio::Cancellable::NONE, move |chosen| {
                if let Ok(folder) = chosen
                    && let Some(path) = folder.path()
                {
                    let path = path.to_string_lossy().into_owned();
                    shown.set_label(&folder_label(&path));
                    reset.set_visible(true);
                    report(
                        &status,
                        config::edit("shot", |document| {
                            config::set_in(document, "folder", path.as_str())
                        }),
                    );
                }
            });
        }
    });
    let end = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    end.append(&shown);
    end.append(&reset);
    end.append(&choose);
    group.append(&ui::row(
        "Save screenshots in",
        Some("Where Autark’s screenshot tool puts a picture"),
        &end,
    ));
    column.append(&ui::section("Screenshots", None, &group));
    ui::status_at_top(&column, &status);
    page.upcast()
}

fn report(status: &gtk::Label, result: Result<(), String>) {
    status.set_visible(result.is_err());
    if let Err(error) = result {
        status.set_label(&error);
    }
}

/// `clean_url` as the launcher reads it: a word that is not a mode is the default, which is to clean.
fn mode(word: &str) -> &'static str {
    MODES
        .iter()
        .map(|(mode, _)| *mode)
        .find(|mode| *mode == word)
        .unwrap_or("auto")
}

fn folder_label(folder: &str) -> String {
    if folder.is_empty() {
        "Pictures/Screenshots".to_owned()
    } else {
        folder.to_owned()
    }
}

/// The person's own list, beside the other config files: what the launcher reads as `tracking-params.txt`.
fn params_path() -> std::path::PathBuf {
    config::path("tracking-params").with_extension("txt")
}

fn write_text(path: &std::path::Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    autark_common::files::write_atomically(path, text.as_bytes())
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// What puts a text box's pending change through at once (and cancels the wait for it).
type Flush = Rc<dyn Fn()>;

/// A multi-line text box; `changed` gets its whole text a moment after typing stops, or when the flush is called. The wait
/// ends with the box: a change that is still pending when it goes is not made.
fn text_area(
    called: &str,
    text: &str,
    height: i32,
    changed: impl Fn(String) + 'static,
) -> (gtk::Frame, Flush) {
    let view = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(6)
        .bottom_margin(6)
        .left_margin(8)
        .right_margin(8)
        .build();
    ui::name(&view, called);
    view.buffer().set_text(text);
    let changed = Rc::new(changed);
    let waiting: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let dirty = Rc::new(Cell::new(false));
    let flush: Flush = Rc::new({
        let (buffer, changed, waiting, dirty) = (
            view.buffer(),
            changed.clone(),
            waiting.clone(),
            dirty.clone(),
        );
        move || {
            if let Some(id) = waiting.borrow_mut().take() {
                id.remove();
            }
            if dirty.replace(false) {
                changed(
                    buffer
                        .text(&buffer.start_iter(), &buffer.end_iter(), false)
                        .to_string(),
                );
            }
        }
    });
    view.buffer().connect_changed({
        let (flush, waiting, dirty) = (flush.clone(), waiting.clone(), dirty.clone());
        move |_| {
            dirty.set(true);
            if let Some(id) = waiting.borrow_mut().take() {
                id.remove();
            }
            let (flush, slot) = (flush.clone(), waiting.clone());
            *waiting.borrow_mut() = Some(glib::timeout_add_local_once(
                Duration::from_millis(500),
                move || {
                    // It has fired, so it is not there to remove.
                    slot.borrow_mut().take();
                    flush();
                },
            ));
        }
    });
    view.connect_destroy(move |_| {
        if let Some(id) = waiting.borrow_mut().take() {
            id.remove();
        }
    });
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(height)
        .child(&view)
        .build();
    let frame = gtk::Frame::new(None);
    frame.set_child(Some(&scrolled));
    // Typing and then closing the window at once still saves.
    let weak = Rc::downgrade(&flush);
    ui::on_close(move || {
        if let Some(flush) = weak.upgrade() {
            flush();
        }
    });
    (frame, flush)
}

// ---- snippets ----------------------------------------------------------------------------------------------------

/// Reads `snippets.toml`, changes it and writes it back, keeping what is in it that isn't changed. The launcher reads
/// only the user's file, so only that one is changed.
fn change_snippets(change: impl FnOnce(&mut DocumentMut)) -> Result<(), String> {
    let path = config::path("snippets");
    let mut document = config::read_path(&path);
    change(&mut document);
    config::write_path(&path, &document)
}

/// A snippet as the page lists it: `(name, keyword, text)`.
type Snippet = (String, String, String);

/// The snippets as the page lists them: `[[snippet]]` tables as `(name, keyword, text)`, those that are incomplete too
/// (the launcher leaves them out until they have a name and text).
fn snippets(document: &DocumentMut) -> Vec<Snippet> {
    let Some(tables) = document.get("snippet").and_then(Item::as_array_of_tables) else {
        return Vec::new();
    };
    tables
        .iter()
        .map(|table| {
            let field = |key: &str| {
                table
                    .get(key)
                    .and_then(Item::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            (field("name"), field("keyword"), field("text"))
        })
        .collect()
}

/// Whether `snippet` is something the page can edit: absent, or a list of `[[snippet]]` tables.
fn editable(document: &DocumentMut) -> bool {
    document
        .get("snippet")
        .is_none_or(|item| item.as_array_of_tables().is_some())
}

fn add_snippet(document: &mut DocumentMut) {
    if !editable(document) {
        return;
    }
    let mut table = Table::new();
    table.insert("name", toml_edit::value("New snippet"));
    table.insert("text", toml_edit::value(""));
    let item = document
        .entry("snippet")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    if let Some(tables) = item.as_array_of_tables_mut() {
        tables.push(table);
    }
}

/// Sets `key` of the `index`th snippet; an empty `keyword` takes the key out.
fn set_snippet(document: &mut DocumentMut, index: usize, key: &str, value: &str) {
    let Some(table) = document
        .get_mut("snippet")
        .and_then(Item::as_array_of_tables_mut)
        .and_then(|tables| tables.get_mut(index))
    else {
        return;
    };
    if value.is_empty() && key == "keyword" {
        table.remove(key);
    } else if let Some(old) = table.get_mut(key).and_then(Item::as_value_mut) {
        // Keep the comment after the old value.
        let decor = old.decor().clone();
        *old = value.into();
        *old.decor_mut() = decor;
    } else {
        table.insert(key, toml_edit::value(value));
    }
}

/// [`set_snippet`], only if the `index`th snippet is still the one that was shown (`seen`): the list on screen is a
/// picture of the file, and a change made after the file moved on (another snippet removed, the file edited by hand)
/// would otherwise land in whatever is at that place now. Whether it was made.
fn set_snippet_if_seen(
    document: &mut DocumentMut,
    index: usize,
    seen: &Snippet,
    key: &str,
    value: &str,
) -> bool {
    if snippets(document).get(index) != Some(seen) {
        return false;
    }
    set_snippet(document, index, key, value);
    true
}

fn remove_snippet(document: &mut DocumentMut, index: usize) {
    let Some(tables) = document
        .get_mut("snippet")
        .and_then(Item::as_array_of_tables_mut)
    else {
        return;
    };
    // The comments above the last snippet are the file's, not only its own: they stay when the list empties.
    let mut kept = String::new();
    if index < tables.len() {
        if tables.len() == 1
            && let Some(table) = tables.get(0)
            && let Some(prefix) = table.decor().prefix().and_then(|prefix| prefix.as_str())
        {
            kept = prefix.to_owned();
        }
        tables.remove(index);
    }
    if tables.is_empty() {
        document.remove("snippet");
        if !kept.trim().is_empty() {
            let trailing = format!("{kept}{}", document.trailing().as_str().unwrap_or_default());
            document.set_trailing(trailing);
        }
    }
}

/// The flushes of the text boxes on screen, to put their pending changes through before the list changes.
type Flushes = Rc<RefCell<Vec<Flush>>>;

fn flush_all(flushes: &Flushes) {
    let all: Vec<Flush> = flushes.borrow().clone();
    for flush in all {
        flush();
    }
}

/// The snippets' part of the page.
struct Snippets {
    list: gtk::Box,
    /// "Add a snippet" beside the heading: an empty list has its own, in its card.
    add: gtk::Button,
    status: gtk::Label,
    flushes: Flushes,
    picture: Picture,
}

impl Snippets {
    fn add(self: &Rc<Self>) {
        flush_all(&self.flushes);
        let result = change_snippets(add_snippet);
        let failed = result.is_err();
        report(&self.status, result);
        if !failed {
            fill(self);
        }
    }

    /// Pictures what the file says now.
    fn picture_again(&self) {
        self.picture
            .show(&snippets(&config::read_path(&config::path("snippets"))));
    }
}

/// Makes the snippets' rows again from the file.
fn fill(page: &Rc<Snippets>) {
    let Snippets {
        list,
        add,
        status,
        flushes,
        ..
    } = &**page;
    ui::clear(list);
    flushes.borrow_mut().clear();
    let document = config::read_path(&config::path("snippets"));
    page.picture.show(&snippets(&document));
    add.set_visible(editable(&document) && !snippets(&document).is_empty());
    if !editable(&document) {
        let note = ui::note(
            "snippets.toml lists its snippets another way than [[snippet]] tables, so edit it by hand.",
        );
        note.set_wrap(true);
        list.append(&note);
        return;
    }
    let all = snippets(&document);
    if all.is_empty() {
        let card = ui::group();
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 12);
        inside.add_css_class("empty-card");
        inside.append(&gtk::Label::new(Some("No snippets yet.")));
        let first = ui::button("Add a snippet", {
            let page = Rc::downgrade(page);
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.add();
                }
            }
        });
        first.add_css_class("suggested-action");
        first.set_halign(gtk::Align::Center);
        inside.append(&first);
        card.append(&inside);
        list.append(&card);
    }
    for (index, snippet) in all.into_iter().enumerate() {
        let group = ui::group();
        // What the row shows of the file: a change goes in only while the file still says this at `index`.
        let seen = Rc::new(RefCell::new(snippet.clone()));
        let set = |key: &'static str| {
            let (status, page, seen) = (status.clone(), Rc::downgrade(page), seen.clone());
            move |value: &str| {
                let value = value.to_owned();
                let mut made = false;
                let before = seen.borrow().clone();
                let result = change_snippets(|document| {
                    made = set_snippet_if_seen(document, index, &before, key, &value);
                });
                if result.is_ok() && !made {
                    // The file is not what the list shows: read it again rather than put this in another snippet.
                    report(
                        &status,
                        Err("snippets.toml changed, so the list was read again; make the change again.".to_owned()),
                    );
                    let (page, status) = (page.clone(), status.clone());
                    glib::idle_add_local_once(move || {
                        if let Some(page) = page.upgrade() {
                            fill(&page);
                        }
                        status.set_visible(true);
                    });
                    return false;
                }
                if made {
                    let mut seen = seen.borrow_mut();
                    match key {
                        "name" => seen.0 = value,
                        "keyword" => seen.1 = value,
                        _ => seen.2 = value,
                    }
                }
                let ok = result.is_ok();
                report(&status, result);
                if let Some(page) = page.upgrade() {
                    page.picture_again();
                }
                ok
            }
        };
        let name_field = ui::field(&snippet.0, 28, set("name"));
        name_field.set_width_request(260);
        group.append(&ui::row("Name", None, &name_field));
        let keyword_field = ui::field(&snippet.1, 12, set("keyword"));
        keyword_field.set_width_request(260);
        keyword_field.add_css_class("mono");
        group.append(&ui::row(
            "Keyword",
            Some("Optional: typing it finds the snippet"),
            &keyword_field,
        ));
        let change = set("text");
        let called = if snippet.0.is_empty() {
            "Snippet text".to_owned()
        } else {
            format!("Text of the snippet {}", snippet.0)
        };
        let (area, flush) = text_area(&called, &snippet.2, 30, move |text| {
            change(&text);
        });
        flushes.borrow_mut().push(flush);
        // One line high until its text has more, at the fields' width.
        if let Some(scrolled) = area.child().and_downcast::<gtk::ScrolledWindow>() {
            scrolled.set_propagate_natural_height(true);
            scrolled.set_max_content_height(120);
        }
        area.set_size_request(260, -1);
        area.add_css_class("snippet-text");
        group.append(&ui::row("Text", None, &area));
        let remove = ui::button("Remove", {
            let page = Rc::downgrade(page);
            move |button| {
                let page = page.clone();
                privileged::confirm(
                    button,
                    "Remove this snippet?",
                    "Its name, keyword and text are deleted. This can't be undone.",
                    "Remove",
                    move || {
                        let Some(page) = page.upgrade() else {
                            return;
                        };
                        flush_all(&page.flushes);
                        let result = change_snippets(|document| remove_snippet(document, index));
                        let failed = result.is_err();
                        report(&page.status, result);
                        if !failed {
                            fill(&page);
                        }
                    },
                );
            }
        });
        remove.add_css_class("danger");
        group.append(&ui::row("Remove this snippet", None, &remove));
        list.append(&group);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "autark-launcher-pane-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_word_that_is_not_a_mode_reads_as_the_default() {
        assert_eq!(mode("ask"), "ask");
        assert_eq!(mode("off"), "off");
        assert_eq!(mode("auto"), "auto");
        assert_eq!(mode(""), "auto");
        assert_eq!(mode("sometimes"), "auto");
    }

    #[test]
    fn the_snippets_are_added_edited_and_removed_with_the_rest_of_the_file_kept() {
        let mut document: DocumentMut =
            "# mine\n[[snippet]]\nname = \"Sign-off\" # kept\nkeyword = \"sig\"\ntext = \"Best,\\nMe\"\n"
                .parse()
                .unwrap();
        assert_eq!(
            snippets(&document),
            [(
                "Sign-off".to_owned(),
                "sig".to_owned(),
                "Best,\nMe".to_owned()
            )]
        );

        add_snippet(&mut document);
        set_snippet(&mut document, 1, "name", "Address");
        set_snippet(&mut document, 1, "keyword", "adr");
        set_snippet(&mut document, 1, "text", "1 Main St \"x\"");
        set_snippet(&mut document, 0, "keyword", "");
        let all = snippets(&document);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].1, "");
        assert_eq!(
            all[1],
            (
                "Address".to_owned(),
                "adr".to_owned(),
                "1 Main St \"x\"".to_owned()
            )
        );
        let text = document.to_string();
        assert!(text.starts_with("# mine\n"), "{text}");
        assert!(text.contains("name = \"Sign-off\" # kept"), "{text}");

        remove_snippet(&mut document, 0);
        assert_eq!(snippets(&document).len(), 1);
        remove_snippet(&mut document, 0);
        assert!(snippets(&document).is_empty());
        assert!(document.get("snippet").is_none());
        // Out of range is nothing.
        remove_snippet(&mut document, 5);
        set_snippet(&mut document, 5, "name", "x");
    }

    fn three() -> DocumentMut {
        "[[snippet]]\nname = \"A\"\ntext = \"a\"\n\n[[snippet]]\nname = \"B\"\ntext = \"b\"\n\n[[snippet]]\nname = \"C\"\ntext = \"c\"\n"
            .parse()
            .unwrap()
    }

    #[test]
    fn a_save_for_a_snippet_that_has_moved_is_not_made_in_the_one_that_took_its_place() {
        // B's row was drawn at index 1 and has a save pending (typed, not yet written) when A is removed.
        let mut document = three();
        let b: Snippet = ("B".into(), String::new(), "b".into());
        assert_eq!(snippets(&document)[1], b);
        remove_snippet(&mut document, 0);
        // Index 1 is C now: B's text must not land there.
        assert!(!set_snippet_if_seen(
            &mut document,
            1,
            &b,
            "text",
            "typed in B"
        ));
        let all = snippets(&document);
        assert_eq!(all[0].2, "b");
        assert_eq!(all[1].2, "c");
        // With only two left, index 1 does not exist at all.
        remove_snippet(&mut document, 1);
        assert!(!set_snippet_if_seen(
            &mut document,
            1,
            &b,
            "text",
            "typed in B"
        ));
        assert_eq!(
            snippets(&document),
            [("B".into(), String::new(), "b".into())]
        );
        // And a save for the snippet where it still is goes in.
        assert!(set_snippet_if_seen(
            &mut document,
            0,
            &b,
            "text",
            "typed in B"
        ));
        assert_eq!(snippets(&document)[0].2, "typed in B");
        // A file edited by hand under the row is the same: nothing is written over it.
        let mut document = three();
        let edited: Snippet = ("B".into(), String::new(), "changed by hand".into());
        set_snippet(&mut document, 1, "text", "changed by hand");
        assert!(!set_snippet_if_seen(&mut document, 1, &b, "text", "mine"));
        assert_eq!(snippets(&document)[1], edited);
    }

    #[test]
    fn a_change_keeps_the_comment_after_the_value_and_the_last_removal_keeps_those_above() {
        let mut document: DocumentMut =
            "# My snippets\n[[snippet]]\nname = \"Sig\" # kept\ntext = \"x\"\n"
                .parse()
                .unwrap();
        set_snippet(&mut document, 0, "name", "Signature");
        let text = document.to_string();
        assert!(text.contains("name = \"Signature\" # kept"), "{text}");
        remove_snippet(&mut document, 0);
        let text = document.to_string();
        assert!(text.contains("# My snippets"), "{text}");
        assert!(!text.contains("[[snippet]]"), "{text}");
        // The file still parses, and a snippet added later is read.
        add_snippet(&mut document);
        assert_eq!(snippets(&document).len(), 1);
    }

    #[test]
    fn a_list_written_another_way_is_not_touched() {
        let mut document: DocumentMut = "snippet = [{ name = \"a\", text = \"b\" }]\n"
            .parse()
            .unwrap();
        assert!(!editable(&document));
        let before = document.to_string();
        add_snippet(&mut document);
        assert_eq!(document.to_string(), before);
        assert!(editable(&DocumentMut::new()));
    }

    #[test]
    fn the_settings_are_written_to_files_the_launcher_reads() {
        let dir = folder("write");
        // launcher.toml and shot.toml: the key is set, the rest of the file stays.
        let launcher = dir.join("launcher.toml");
        std::fs::write(&launcher, "# mine\nclean_url = \"auto\"\n").unwrap();
        let mut document = config::read_path(&launcher);
        config::set_in(&mut document, "clean_url", "ask");
        config::write_path(&launcher, &document).unwrap();
        assert_eq!(
            std::fs::read_to_string(&launcher).unwrap(),
            "# mine\nclean_url = \"ask\"\n"
        );

        // The snippets file is made, and what the launcher's parser makes of it is what was typed.
        let file = dir.join("snippets.toml");
        let mut document = config::read_path(&file);
        add_snippet(&mut document);
        set_snippet(&mut document, 0, "name", "Sig");
        set_snippet(&mut document, 0, "text", "Best,\nMe");
        config::write_path(&file, &document).unwrap();
        let read: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let first = &read["snippet"].as_array().unwrap()[0];
        assert_eq!(first["name"].as_str(), Some("Sig"));
        assert_eq!(first["text"].as_str(), Some("Best,\nMe"));

        // The user's tracking list is plain text, in a folder made when it is first written.
        let params = dir.join("autark").join("tracking-params.txt");
        write_text(&params, "ref_*\n# mine\nsi\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&params).unwrap(),
            "ref_*\n# mine\nsi\n"
        );
        assert_eq!(
            params_path().extension().and_then(|e| e.to_str()),
            Some("txt")
        );
        assert!(
            params_path()
                .to_string_lossy()
                .ends_with("autark/tracking-params.txt")
        );
    }

    fn all(widget: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        found.push(widget.clone());
        let mut child = widget.first_child();
        while let Some(next) = child {
            all(&next, found);
            child = next.next_sibling();
        }
    }

    fn labelled(page: &gtk::Widget, text: &str) -> Option<gtk::Label> {
        let mut found = Vec::new();
        all(page, &mut found);
        found
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .find(|label| label.text() == text)
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_tracking_list_waits_behind_edit_and_the_first_snippet_is_pictured() {
        let file = config::path("snippets");
        assert!(file.starts_with("/tmp"), "not the real {}", file.display());
        std::fs::create_dir_all(file.parent().expect("a folder")).unwrap();
        std::fs::write(
            &file,
            "[[snippet]]\nname = \"Sign-off\"\nkeyword = \"sig\"\ntext = \"Best,\\nMe\"\n",
        )
        .unwrap();
        gtk::init().expect("a display");
        let page = build();
        // The picture types the first snippet's keyword and shows it on one line.
        assert!(labelled(&page, "Best, Me").is_some());
        let mut widgets = Vec::new();
        all(&page, &mut widgets);
        let edit = widgets
            .iter()
            .filter_map(|widget| widget.downcast_ref::<gtk::Button>())
            .find(|button| button.label().as_deref() == Some("Edit…"))
            .expect("Edit…");
        let list = widgets
            .iter()
            .find_map(|widget| widget.downcast_ref::<gtk::Revealer>())
            .expect("the tracking list");
        assert!(!list.reveals_child());
        edit.emit_clicked();
        assert!(list.reveals_child());
    }
}
