//! Notes drawn as paper: the cards of the pages, and the card of a pointed-at link. All that is on one comes from the
//! note already in memory: nothing here reads the disk.

use std::f64::consts::{FRAC_PI_2, TAU};
use std::time::SystemTime;

use autark_common::{hours, kit, theme};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::colours;
use crate::markdown;
use crate::vault::{self, Note, Vault};

/// How big a card in a page is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    /// 184 × 164, in a grid.
    Card,
    /// 478 × 164, a pinned note on Home, with a ring for its done tasks.
    Wide,
    /// 224 × 232, the note quick open shows beside its list.
    Tall,
}

/// The card of a pointed-at link.
const PEEK: (i32, i32) = (260, 150);
const CHECK: &str = "M5 12l4 4 10-10";

/// The note as a card to press: its title, its first lines, its folder and its date. The page that makes it says what
/// pressing does.
pub fn card(vault: &Vault, note: &Note, size: Size, pinned: bool) -> gtk::Button {
    let (width, paragraph) = match size {
        Size::Card => (184, 3),
        Size::Wide => (478, 2),
        Size::Tall => (224, 3),
    };
    let height = if size == Size::Tall { 232 } else { 164 };
    let (done, total) = tasks(&note.text);
    let ringed = size == Size::Wide && total > 0;
    let sheet = sheet(vault, note, pinned, paragraph, size != Size::Card, ringed);
    let face = gtk::Overlay::new();
    face.set_child(Some(&sheet));
    // Less the 1 px border on each side.
    face.set_size_request(width - 2, height - 2);
    if ringed {
        let ring = ring(done, total);
        ring.set_halign(gtk::Align::End);
        ring.set_valign(gtk::Align::Start);
        ring.set_margin_end(27);
        ring.set_margin_top(45);
        face.add_overlay(&ring);
    }

    let button = gtk::Button::builder()
        .child(&face)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .build();
    button.add_css_class("paper");
    let mut name = format!(
        "{}, {}, {}",
        note.title,
        colours::name(&note.folder),
        when(note.modified)
    );
    if pinned {
        name.push_str(", pinned");
    }
    if total > 0 {
        name.push_str(&format!(", {done} of {total} tasks done"));
    }
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
    button
}

/// Shows the card of the note at `path` under `rect` of `anchor`, and gives it back to be popped down; it takes itself
/// apart then. It takes no pointer and no focus. For a path the vault doesn't have, nothing is shown.
pub fn peek(
    vault: &Vault,
    path: &str,
    anchor: &impl IsA<gtk::Widget>,
    rect: &gdk::Rectangle,
) -> gtk::Popover {
    let popover = gtk::Popover::builder()
        .has_arrow(false)
        .autohide(false)
        .can_target(false)
        .can_focus(false)
        .position(gtk::PositionType::Bottom)
        .halign(gtk::Align::Start)
        .build();
    popover.add_css_class("peek");
    let Some(note) = vault.get(path) else {
        return popover;
    };
    let sheet = sheet(vault, note, false, 2, false, false);
    // Less the 2 px border on each side.
    sheet.set_size_request(PEEK.0 - 4 - 24, PEEK.1 - 4 - 22);
    popover.set_child(Some(&sheet));
    popover.set_parent(anchor);
    popover.set_pointing_to(Some(rect));
    popover.set_offset(14, 8);
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
    popover
}

/// How many of the note's tasks are done, and how many it has. Front matter and code blocks have none.
pub fn tasks(text: &str) -> (usize, usize) {
    body(text)
        .filter_map(task)
        .fold((0, 0), |(done, total), (ticked, _)| {
            (done + usize::from(ticked), total + 1)
        })
}

/// The title, the first lines, and the folder and date at the foot. `paragraph` is how many lines the first words may
/// take; with `roomy` a fourth entry fits under them, and with `ringed` the lines keep clear of the ring.
fn sheet(
    vault: &Vault,
    note: &Note,
    pinned: bool,
    paragraph: i32,
    roomy: bool,
    ringed: bool,
) -> gtk::Box {
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sheet.add_css_class("paper-sheet");
    sheet.set_margin_start(12);
    sheet.set_margin_end(12);
    sheet.set_margin_top(12);
    sheet.set_margin_bottom(10);

    let title = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    title.append(&one_line(&note.title, "paper-title"));
    if pinned {
        let pin = gtk::Image::from_icon_name("view-pin-symbolic");
        pin.add_css_class("paper-pin");
        title.append(&pin);
    }
    sheet.append(&title);

    let lines = gtk::Box::new(gtk::Orientation::Vertical, 6);
    lines.set_margin_top(6);
    lines.set_vexpand(true);
    lines.set_valign(gtk::Align::Start);
    if ringed {
        lines.set_margin_end(96);
    }
    let mut shown = shown(&note.text);
    // As drawn: three entries under words, four of a list.
    if !roomy && matches!(shown.first(), Some(Line::Words(_))) {
        shown.truncate(3);
    }
    for (at, line) in shown.iter().enumerate() {
        match line {
            Line::Words(words) if at == 0 => lines.append(&wrapped(words, paragraph)),
            Line::Words(words) => lines.append(&one_line(words, "paper-words")),
            Line::Task(done, words) => lines.append(&item(&tick(*done), words, *done)),
            Line::Bullet(words) => lines.append(&item(&bullet(), words, false)),
        }
    }
    sheet.append(&lines);

    let foot = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("folder-dot");
    dot.add_css_class(colours::of(&vault.folders, &note.folder).class());
    dot.set_valign(gtk::Align::Center);
    foot.append(&dot);
    foot.append(&one_line(colours::name(&note.folder), "paper-tiny"));
    let date = gtk::Label::new(Some(&when(note.modified)));
    date.add_css_class("paper-tiny");
    foot.append(&date);
    sheet.append(&foot);
    sheet
}

/// A label that fills the room it is given and asks for none: what doesn't fit ends in "…".
fn one_line(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .max_width_chars(1)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    label.add_css_class(class);
    label
}

/// Words over at most `lines` lines.
fn wrapped(text: &str, lines: i32) -> gtk::Label {
    let label = one_line(text, "paper-words");
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_lines(lines);
    label
}

fn item(mark: &gtk::Widget, words: &str, done: bool) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.append(mark);
    let label = one_line(words, "paper-words");
    if done {
        label.add_css_class("paper-struck");
    }
    row.append(&label);
    row
}

fn tick(done: bool) -> gtk::Widget {
    let tick = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tick.add_css_class("paper-tick");
    tick.set_valign(gtk::Align::Center);
    if done {
        tick.add_css_class("paper-done");
        tick.append(&kit::sign(CHECK, 12, |palette| &palette.on_accent));
    }
    tick.upcast()
}

fn bullet() -> gtk::Widget {
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("paper-bullet");
    dot.set_valign(gtk::Align::Center);
    dot.upcast()
}

/// The done tasks as a ring, 72 px across, with "1 of 3" in it.
fn ring(done: usize, total: usize) -> gtk::Overlay {
    let area = gtk::DrawingArea::builder()
        .content_width(72)
        .content_height(72)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    theme::redraw_on_change(&area);
    let share = done as f64 / total.max(1) as f64;
    area.set_draw_func(move |_, cr, _, _| {
        let look = theme::look();
        let palette = &look.palette;
        cr.set_line_width(6.0);
        theme::set_source(cr, &palette.track, 1.0);
        cr.new_path();
        cr.arc(36.0, 36.0, 30.0, 0.0, TAU);
        cr.stroke().ok();
        if share > 0.0 {
            theme::set_source(cr, &palette.accent, 1.0);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.arc(36.0, 36.0, 30.0, -FRAC_PI_2, share * TAU - FRAC_PI_2);
            cr.stroke().ok();
        }
    });
    let ring = gtk::Overlay::new();
    ring.set_child(Some(&area));
    let figure = gtk::Label::new(Some(&format!("{done} of {total}")));
    figure.add_css_class("paper-figure");
    ring.add_overlay(&figure);
    ring
}

/// Today's notes show the time, this year's the day, older ones the year too, as in the list.
pub fn when(modified: SystemTime) -> String {
    when_as(modified, hours::twelve())
}

pub fn when_as(modified: SystemTime, twelve: bool) -> String {
    let time = chrono::DateTime::<chrono::Local>::from(modified);
    let now = chrono::Local::now();
    if time.date_naive() == now.date_naive() {
        time.format(hours::pattern(twelve)).to_string()
    } else if time.format("%Y").to_string() == now.format("%Y").to_string() {
        time.format("%-d %b").to_string()
    } else {
        time.format("%-d %b %Y").to_string()
    }
}

/// One entry of a card.
#[derive(Debug, PartialEq)]
enum Line {
    Words(String),
    Task(bool, String),
    Bullet(String),
}

/// The first four entries of a note: its words and its lists. Headings, tables, rules and code are left out, and the
/// card ends where plain words follow a list, which in a note is mostly where it points ("See …").
fn shown(text: &str) -> Vec<Line> {
    let mut shown: Vec<Line> = Vec::new();
    // Whether the next line of words carries on the last entry.
    let mut open = false;
    for line in body(text) {
        let trimmed = line.trim();
        let heading = trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ');
        let rule = trimmed.len() >= 3 && trimmed.chars().all(|c| "-*_ ".contains(c));
        if heading || rule || trimmed.starts_with('|') || trimmed.starts_with("![") {
            open = false;
            continue;
        }
        let item = match task(line) {
            Some((done, words)) => Some(Line::Task(done, clean(words))),
            None => listed(trimmed).map(|words| Line::Bullet(clean(words))),
        };
        let words = match item {
            Some(item) => {
                open = false;
                shown.push(item);
                if shown.len() == 4 {
                    break;
                }
                continue;
            }
            None => clean(without_tags(trimmed.trim_start_matches(['>', ' ']))),
        };
        let listing = shown.iter().any(|line| !matches!(line, Line::Words(_)));
        if words.is_empty() {
            open = false;
        } else if listing {
            // An indented line under an item belongs to it, and the item has one line.
            if !line.starts_with([' ', '\t']) {
                break;
            }
        } else if let Some(Line::Words(before)) = shown.last_mut().filter(|_| open) {
            // No card shows more than this.
            if before.len() < 300 {
                before.push(' ');
                before.push_str(&words);
            }
        } else if shown.len() < 4 {
            shown.push(Line::Words(words));
            open = true;
        } else {
            break;
        }
    }
    shown
}

/// The note's lines without its front matter and its code blocks.
fn body(text: &str) -> impl Iterator<Item = &str> {
    let mut lines = text.lines();
    let front = lines
        .next()
        .filter(|first| first.trim_end() == "---")
        .and_then(|_| lines.position(|line| line.trim_end() == "---"))
        .map_or(0, |end| end + 2);
    let mut fenced = false;
    text.lines().skip(front).filter(move |line| {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            return false;
        }
        !fenced
    })
}

/// A checklist item's mark and words, as the editor reads one.
fn task(line: &str) -> Option<(bool, &str)> {
    let rest = line.trim_start().strip_prefix("- [")?;
    let done = match rest.chars().next()? {
        ' ' => false,
        'x' | 'X' => true,
        _ => return None,
    };
    Some((done, rest[1..].strip_prefix(']')?.trim()))
}

/// The words of a list item, bulleted or numbered.
fn listed(line: &str) -> Option<&str> {
    let number = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = if number.len() < line.len() {
        number.strip_prefix(['.', ')'])?
    } else {
        line.strip_prefix(['-', '*', '+'])?
    };
    Some(rest.strip_prefix(' ')?.trim())
}

/// A line without the tags it ends in.
fn without_tags(mut line: &str) -> &str {
    while let Some(last) = line.split_whitespace().next_back() {
        let tag = last.strip_prefix('#').is_some_and(|name| {
            !name.is_empty()
                && name.chars().all(vault::is_tag_char)
                && !name.chars().all(|c| c.is_ascii_digit())
        });
        if !tag {
            break;
        }
        line = line[..line.len() - last.len()].trim_end();
    }
    line
}

/// Words as they read: links by their names, no marks round bold or code.
fn clean(words: &str) -> String {
    markdown::plain(words).replace('*', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    const GARDEN: &str = "Four raised beds behind the shed, sun from nine to four. #garden

## This week

- [x] Turn the [[Compost]]
- [ ] Stake the [[Tomatoes]]
- [ ] Fix the tap on the [[Rain barrel]]

## Beds

| Bed | Now | Next |
|---|---|---|
| 1 | Tomatoes | Beans |

> Water in the **morning**, never at noon.

See https://example.org/soil and the [[Watering plan]]
";

    fn note(path: &str, text: &str) -> Note {
        let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
        Note::new(
            path.to_owned(),
            file.trim_end_matches(".md").to_owned(),
            folder.to_owned(),
            SystemTime::UNIX_EPOCH,
            text.to_owned(),
        )
    }

    /// A vault that is nowhere on disk, so all a card says can only come from memory.
    fn vault(notes: Vec<Note>) -> Vault {
        Vault {
            root: "/nowhere/autark-notes-paper".into(),
            notes,
            folders: vec!["Garden".to_owned()],
        }
    }

    fn texts(widget: &gtk::Widget) -> Vec<String> {
        let mut found = Vec::new();
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            found.push(label.text().to_string());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            found.extend(texts(&widget));
            child = widget.next_sibling();
        }
        found
    }

    fn size(widget: &impl IsA<gtk::Widget>) -> (i32, i32) {
        let width = widget.measure(gtk::Orientation::Horizontal, -1).1;
        let height = widget.measure(gtk::Orientation::Vertical, width).1;
        (width, height)
    }

    #[test]
    fn tasks_in_code_blocks_and_front_matter_are_not_counted() {
        let text = "---
todo:
- [ ] not a task
- [x] nor this
---
- [x] one
  - [ ] two, under it
- [X] three
```
- [ ] an example
- [x] another
```
- [] no box
";
        assert_eq!(tasks(text), (2, 3));
        assert_eq!(tasks("No list here."), (0, 0));
        // A rule at the top with no second one is not front matter.
        assert_eq!(tasks("---\n- [ ] one"), (0, 1));
    }

    #[test]
    fn a_card_shows_the_words_and_the_list_as_drawn() {
        let task = |done, words: &str| Line::Task(done, words.to_owned());
        assert_eq!(
            shown(GARDEN),
            [
                Line::Words("Four raised beds behind the shed, sun from nine to four.".to_owned()),
                task(true, "Turn the Compost"),
                task(false, "Stake the Tomatoes"),
                task(false, "Fix the tap on the Rain barrel"),
            ]
        );
        assert_eq!(
            shown(
                "# Seed swap\n\nSwap basil for beans\nwith the neighbours.\n\n- Basil, 2 packets\n1. Beans\n\nFor the [[Kitchen garden|garden]]. #garden\n"
            ),
            [
                Line::Words("Swap basil for beans with the neighbours.".to_owned()),
                Line::Bullet("Basil, 2 packets".to_owned()),
                Line::Bullet("Beans".to_owned()),
            ]
        );
        assert_eq!(shown("```\ncode\n```\n\n#travel\n"), []);
    }

    /// A window to draw in, as a card's styles are a window's.
    fn window() -> (gtk::Window, gtk::Box) {
        crate::load_css();
        let window = gtk::Window::new();
        window.add_css_class("notes");
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        window.set_child(Some(&page));
        window.present();
        (window, page)
    }

    /// Lets a popover that was popped down take itself apart.
    fn settle() {
        while glib::MainContext::default().iteration(false) {}
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn each_card_is_its_drawn_size() {
        let (window, page) = window();
        // More than fits, in words and in lists.
        let long = "word ".repeat(200);
        let list = "- [x] a task with a name far too long for one line of any card\n".repeat(20);
        let texts = [
            GARDEN.to_owned(),
            format!("{long}\n\n{long}\n\n{long}\n\n{long}"),
            format!("{long}\n{list}"),
            list,
            String::new(),
        ];
        let path = "Garden/A title far too long for a small card to hold.md";
        for text in texts {
            let vault = vault(vec![note(path, &text)]);
            for (size_of, drawn) in [
                (Size::Card, (184, 164)),
                (Size::Wide, (478, 164)),
                (Size::Tall, (224, 232)),
            ] {
                let card = card(&vault, &vault.notes[0], size_of, true);
                page.append(&card);
                assert_eq!(size(&card), drawn, "{text}");
                page.remove(&card);
            }
            let at = gdk::Rectangle::new(10, 10, 80, 20);
            let popover = peek(&vault, path, &page, &at);
            // With the popover's 2 px border this is 260 × 150.
            assert_eq!(size(&popover.child().unwrap()), (256, 146), "{text}");
            popover.popdown();
            settle();
        }
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn cards_are_made_from_the_text_in_memory() {
        let (window, page) = window();
        let vault = vault(vec![note("Garden/Kitchen garden.md", GARDEN)]);
        let note = &vault.notes[0];
        let wide = texts(card(&vault, note, Size::Wide, false).upcast_ref());
        for words in ["Kitchen garden", "Turn the Compost", "Garden", "1 of 3"] {
            assert!(wide.iter().any(|text| text == words), "{words}: {wide:?}");
        }
        let small = texts(card(&vault, note, Size::Card, false).upcast_ref());
        assert!(!small.iter().any(|text| text == "1 of 3"), "{small:?}");
        let third = |text: &String| text.starts_with("Fix the tap");
        assert!(!small.iter().any(third), "{small:?}");
        // Quick open's paper is taller: all three tasks, and no ring.
        let tall = texts(card(&vault, note, Size::Tall, false).upcast_ref());
        assert!(tall.iter().any(third), "{tall:?}");
        assert!(!tall.iter().any(|text| text == "1 of 3"), "{tall:?}");

        let at = gdk::Rectangle::new(10, 10, 80, 20);
        let popover = peek(&vault, "Garden/Kitchen garden.md", &page, &at);
        let said = texts(popover.upcast_ref());
        assert!(
            said.iter().any(|text| text == "Turn the Compost"),
            "{said:?}"
        );
        popover.popdown();
        settle();
        assert!(peek(&vault, "Gone.md", &page, &at).child().is_none());
        window.destroy();
    }
}
