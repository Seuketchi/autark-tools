//! The Scratchpad page: up to 12 pads of Markdown text in tabs, kept in `$XDG_STATE_HOME/autark/scratchpad.json`.
//!
//! Each pad is a `gtk::TextView`; a bar inserts Markdown marks, a list continues on Return, Ctrl+F finds (Ctrl+G and
//! Shift+Ctrl+G go on and back), and Ctrl+Return shows the pad as a preview in which a checkbox can be clicked. A pad is
//! renamed with a double click on its tab or F2, closed with its × or Ctrl+W (it asks first if it has text), cleared
//! with an Undo that stays until the next edit, copied whole, and exported to a file with a file dialog.
//!
//! Saving: an edit starts a one-shot of 0.8 s (a later edit starts it again), and the file is written when it fires
//! and when the page stops being the shown one. With nothing edited there is no timer, and the page holds nothing else
//! while it is closed.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use serde::{Deserialize, Serialize};

use super::{DialogTurn, ModulePage, PageEvent};

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    Some(Page::new(store_path()))
}

// ---------------------------------------------------------------------------------------------------------------------
// The store: pads, and the file they are kept in. No widgets.

/// The most pads there are, the longest name (in characters) and the most text in a pad (in bytes).
pub const MAX_PADS: usize = 12;
pub const MAX_NAME: usize = 40;
pub const MAX_TEXT: usize = 1_000_000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Pad {
    pub id: u64,
    pub name: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Store {
    /// The pad that was open.
    pub active: usize,
    pub pads: Vec<Pad>,
}

/// A name as it is kept: trimmed, and at most [`MAX_NAME`] characters.
pub fn clean_name(name: &str) -> String {
    name.trim()
        .chars()
        .take(MAX_NAME)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// `text` cut to [`MAX_TEXT`] bytes at a character boundary; whether it was cut.
pub fn clamp_text(text: &str) -> (&str, bool) {
    if text.len() <= MAX_TEXT {
        return (text, false);
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

impl Store {
    /// A store with one empty pad.
    pub fn fresh() -> Store {
        let mut store = Store::default();
        store.normalise();
        store
    }

    /// Makes what was read fit the limits: at most 12 pads, names and text within bounds and no two pads with one id, at
    /// least one pad, and the active pad one of them.
    pub fn normalise(&mut self) {
        self.pads.truncate(MAX_PADS);
        let mut seen: Vec<u64> = Vec::new();
        for i in 0..self.pads.len() {
            let mut pad = std::mem::take(&mut self.pads[i]);
            if pad.id == 0 || seen.contains(&pad.id) {
                pad.id = (1..).find(|id| !seen.contains(id)).unwrap_or(1);
            }
            seen.push(pad.id);
            pad.name = clean_name(&pad.name);
            if pad.name.is_empty() {
                pad.name = format!("Pad {}", i + 1);
            }
            let (text, _) = clamp_text(&pad.text);
            pad.text = text.to_owned();
            self.pads[i] = pad;
        }
        if self.pads.is_empty() {
            self.pads.push(Pad {
                id: 1,
                name: "Pad 1".into(),
                text: String::new(),
            });
        }
        self.active = self.active.min(self.pads.len() - 1);
    }

    /// Adds an empty pad after the last and makes it the active one; `None` at the most.
    pub fn add(&mut self) -> Option<usize> {
        if self.pads.len() >= MAX_PADS {
            return None;
        }
        let id = (1..).find(|id| !self.pads.iter().any(|p| p.id == *id))?;
        let name = (1..)
            .map(|n| format!("Pad {n}"))
            .find(|name| !self.pads.iter().any(|p| &p.name == name))?;
        self.pads.push(Pad {
            id,
            name,
            text: String::new(),
        });
        self.active = self.pads.len() - 1;
        Some(self.active)
    }

    /// Removes pad `at`. The last pad is not removed but emptied, so that there is always one.
    pub fn close(&mut self, at: usize) {
        if at >= self.pads.len() {
            return;
        }
        if self.pads.len() == 1 {
            self.pads[0].text.clear();
            return;
        }
        self.pads.remove(at);
        if self.active > at || self.active >= self.pads.len() {
            self.active = self.active.saturating_sub(1).min(self.pads.len() - 1);
        }
    }

    /// Renames pad `at`; false if the name is empty once cleaned.
    pub fn rename(&mut self, at: usize, name: &str) -> bool {
        let name = clean_name(name);
        match self.pads.get_mut(at) {
            Some(pad) if !name.is_empty() => {
                pad.name = name;
                true
            }
            _ => false,
        }
    }

    /// Sets the text of pad `at`, cut to [`MAX_TEXT`]; whether it was cut.
    pub fn set_text(&mut self, at: usize, text: &str) -> bool {
        let (kept, cut) = clamp_text(text);
        if let Some(pad) = self.pads.get_mut(at) {
            pad.text = kept.to_owned();
        }
        cut
    }

    /// Reads the file. A file that is missing is a fresh store; one that cannot be read as pads is set aside as
    /// `<name>.bad` (so that what was in it is not overwritten) and the store is fresh.
    pub fn load(path: &Path) -> Store {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("island: scratchpad: {}: {err}", path.display());
                }
                return Store::fresh();
            }
        };
        match serde_json::from_str::<Store>(&text) {
            Ok(mut store) => {
                store.normalise();
                store
            }
            Err(err) => {
                eprintln!(
                    "island: scratchpad: {} is not readable ({err}); it is kept as .bad",
                    path.display()
                );
                let _ = std::fs::rename(path, path.with_extension("json.bad"));
                Store::fresh()
            }
        }
    }

    /// Writes the file whole: to a temporary file in the folder (private to the user), then renamed over the old one.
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

/// `$XDG_STATE_HOME` when it is an absolute path, else `~/.local/state`.
pub fn state_dir(xdg: Option<&str>, home: Option<&str>) -> PathBuf {
    match xdg.filter(|dir| dir.starts_with('/')) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(home.unwrap_or("/tmp")).join(".local/state"),
    }
}

fn store_path() -> PathBuf {
    state_dir(
        std::env::var("XDG_STATE_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
    .join("autark")
    .join("scratchpad.json")
}

/// A pad's name as a file name for an export: no separators or control characters, and `.md`.
pub fn file_name(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim().trim_start_matches('.');
    format!("{}.md", if stem.is_empty() { "pad" } else { stem })
}

// ---------------------------------------------------------------------------------------------------------------------
// Editing helpers on text: list continuation, checkboxes, marks, find.

/// What Return does at the end of a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Enter {
    /// Nothing special: a new line.
    Plain,
    /// Insert this (it starts with the newline) in its place.
    Insert(String),
    /// The line was only an empty list marker: remove that many characters before the cursor, leaving a plain line.
    Remove(usize),
}

/// The marker a list line starts with: its indent, the mark (`-`, `*`, `+` or `7.`), whether it is a task, and what
/// follows the marker.
struct Marker<'a> {
    indent: &'a str,
    mark: String,
    task: Option<bool>,
    rest: &'a str,
}

fn marker(line: &str) -> Option<Marker<'_>> {
    let body = line.trim_start_matches([' ', '\t']);
    let indent = &line[..line.len() - body.len()];
    let (mark, after) = if let Some(after) = body
        .strip_prefix("- ")
        .or_else(|| body.strip_prefix("* "))
        .or_else(|| body.strip_prefix("+ "))
    {
        (body[..1].to_owned(), after)
    } else {
        let digits = body.chars().take_while(char::is_ascii_digit).count();
        let after = body[digits..].strip_prefix(". ")?;
        if digits == 0 || digits > 9 {
            return None;
        }
        (format!("{}.", &body[..digits]), after)
    };
    for (open, checked) in [("[ ] ", false), ("[x] ", true), ("[X] ", true)] {
        if let Some(rest) = after.strip_prefix(open) {
            return Some(Marker {
                indent,
                mark,
                task: Some(checked),
                rest,
            });
        }
    }
    Some(Marker {
        indent,
        mark,
        task: None,
        rest: after,
    })
}

/// What Return does at the end of `line` (the line as far as the cursor, which is at its end): a list line goes on with the
/// next marker (a number counts up, a task starts unchecked), and an empty marker ends the list.
pub fn on_enter(line: &str) -> Enter {
    let Some(m) = marker(line) else {
        return Enter::Plain;
    };
    if m.rest.trim().is_empty() {
        return Enter::Remove(line.chars().count());
    }
    let mark = match m.mark.strip_suffix('.').and_then(|n| n.parse::<u64>().ok()) {
        Some(n) => format!("{}.", n + 1),
        None => m.mark,
    };
    let task = if m.task.is_some() { "[ ] " } else { "" };
    Enter::Insert(format!("\n{}{mark} {task}", m.indent))
}

/// The byte range of the line that holds `offset`, without its newline.
fn line_bounds(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    (start, end)
}

/// The text with the checkbox on the line at byte `offset` flipped; `None` if that line has none.
pub fn toggle_checkbox(text: &str, offset: usize) -> Option<String> {
    let (start, end) = line_bounds(text, offset);
    let line = &text[start..end];
    let m = marker(line)?;
    let checked = m.task?;
    // The box is the three bytes `[ ]` just before `rest`.
    let at = start + (line.len() - m.rest.len()) - 4;
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..at + 1]);
    out.push(if checked { ' ' } else { 'x' });
    out.push_str(&text[at + 2..]);
    Some(out)
}

/// `selected` between two `mark`s.
pub fn wrap(selected: &str, mark: &str) -> String {
    format!("{mark}{selected}{mark}")
}

/// `line` with `prefix` taken off if it starts with it, else put on.
pub fn toggle_prefix(line: &str, prefix: &str) -> String {
    match line.strip_prefix(prefix) {
        Some(rest) => rest.to_owned(),
        None => format!("{prefix}{line}"),
    }
}

/// A heading's marks go none, `# `, `## `, `### `, none.
pub fn cycle_heading(line: &str) -> String {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    let rest = line[hashes..].strip_prefix(' ').unwrap_or(&line[hashes..]);
    match hashes {
        0 => format!("# {rest}"),
        1 | 2 => format!("{} {rest}", "#".repeat(hashes + 1)),
        _ => rest.to_owned(),
    }
}

/// The next match of `query` in `text` (characters, ignoring case), as character offsets `(start, end)`. Forward it starts
/// at `from` and wraps round; backward it is the last match that starts before `from`, wrapping round too.
pub fn find(text: &str, query: &str, from: usize, forward: bool) -> Option<(usize, usize)> {
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let hay: Vec<char> = text.chars().map(fold).collect();
    let needle: Vec<char> = query.chars().map(fold).collect();
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let last = hay.len() - needle.len();
    let hit = |at: usize| hay[at..at + needle.len()] == needle[..];
    let from = from.min(hay.len());
    let found = if forward {
        (from..=last)
            .chain(0..from.min(last + 1))
            .find(|at| hit(*at))
    } else {
        (0..from.min(last + 1))
            .rev()
            .chain((from.min(last + 1)..=last).rev())
            .find(|at| hit(*at))
    };
    found.map(|at| (at, at + needle.len()))
}

// ---------------------------------------------------------------------------------------------------------------------
// The preview: Markdown to blocks, and a line's marks to Pango markup.

/// One block of a preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        markup: String,
    },
    Bullet {
        depth: usize,
        markup: String,
    },
    Numbered {
        depth: usize,
        number: String,
        markup: String,
    },
    /// `offset` is a byte offset into the pad's text, on the line, for [`toggle_checkbox`].
    Task {
        depth: usize,
        checked: bool,
        markup: String,
        offset: usize,
    },
    Quote {
        markup: String,
    },
    /// A fenced block, as plain text.
    Code {
        text: String,
    },
    Rule,
    Para {
        markup: String,
    },
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn allowed_link(url: &str) -> bool {
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| url.len() > scheme.len() && url[..scheme.len()].eq_ignore_ascii_case(scheme))
}

/// A line's marks as Pango markup: `**bold**`, `*italic*` or `_italic_`, `~~strike~~`, `` `code` `` and
/// `[text](https://…)`. Everything else is shown as it was written, escaped. An unclosed mark is left as it is.
pub fn inline(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let find_close = |from: usize, mark: &[char]| -> Option<usize> {
        (from..chars.len().saturating_sub(mark.len() - 1))
            .find(|at| chars[*at..*at + mark.len()] == *mark)
    };
    while i < chars.len() {
        let c = chars[i];
        let two = |mark: char| i + 1 < chars.len() && chars[i + 1] == mark;
        let word_before = i > 0 && chars[i - 1].is_alphanumeric();
        if c == '`'
            && let Some(close) = find_close(i + 1, &['`'])
            && close > i + 1
        {
            let code: String = chars[i + 1..close].iter().collect();
            out.push_str(&format!("<tt>{}</tt>", escape(&code)));
            i = close + 1;
        } else if (c == '*' && two('*')) || (c == '~' && two('~')) {
            let (mark, tag) = if c == '*' {
                (['*', '*'], "b")
            } else {
                (['~', '~'], "s")
            };
            match find_close(i + 2, &mark) {
                Some(close) if close > i + 2 => {
                    let inner: String = chars[i + 2..close].iter().collect();
                    out.push_str(&format!("<{tag}>{}</{tag}>", inline(&inner)));
                    i = close + 2;
                }
                _ => {
                    out.push_str(&escape(&format!("{c}{c}")));
                    i += 2;
                }
            }
        } else if (c == '*' || (c == '_' && !word_before))
            && let Some(close) = find_close(i + 1, &[c])
            && close > i + 1
            && !chars[i + 1].is_whitespace()
            && !chars[close - 1].is_whitespace()
            && !(c == '_' && chars.get(close + 1).is_some_and(|n| n.is_alphanumeric()))
        {
            let inner: String = chars[i + 1..close].iter().collect();
            out.push_str(&format!("<i>{}</i>", inline(&inner)));
            i = close + 1;
        } else if c == '['
            && let Some(mid) = find_close(i + 1, &[']', '('])
            && let Some(end) = find_close(mid + 2, &[')'])
        {
            let label: String = chars[i + 1..mid].iter().collect();
            let url: String = chars[mid + 2..end].iter().collect();
            if allowed_link(&url) && !label.is_empty() {
                out.push_str(&format!(
                    "<a href=\"{}\">{}</a>",
                    escape(&url),
                    inline(&label)
                ));
            } else {
                let whole: String = chars[i..=end].iter().collect();
                out.push_str(&escape(&whole));
            }
            i = end + 1;
        } else {
            out.push_str(&escape(&c.to_string()));
            i += 1;
        }
    }
    out
}

/// The blocks of a pad, a line at a time (a fence of three backticks holds lines as they are).
pub fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut code: Option<Vec<&str>> = None;
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let line = raw.trim_end_matches(['\n', '\r']);
        if line.trim_start().starts_with("```") {
            match code.take() {
                Some(lines) => out.push(Block::Code {
                    text: lines.join("\n"),
                }),
                None => code = Some(Vec::new()),
            }
            continue;
        }
        if let Some(lines) = code.as_mut() {
            lines.push(line);
            continue;
        }
        let body = line.trim_start();
        if body.is_empty() {
            continue;
        }
        let depth = (line.len() - body.len()).min(8) / 2;
        let hashes = body.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && body[hashes..].starts_with(' ') {
            out.push(Block::Heading {
                level: hashes as u8,
                markup: inline(body[hashes..].trim()),
            });
        } else if body.len() >= 3 && body.chars().all(|c| c == '-') {
            out.push(Block::Rule);
        } else if let Some(quote) = body.strip_prefix("> ").or_else(|| body.strip_prefix('>')) {
            out.push(Block::Quote {
                markup: inline(quote.trim()),
            });
        } else if let Some(m) = marker(line) {
            let markup = inline(m.rest);
            out.push(match (m.task, m.mark.strip_suffix('.')) {
                (Some(checked), _) => Block::Task {
                    depth,
                    checked,
                    markup,
                    offset: start,
                },
                (None, Some(number)) => Block::Numbered {
                    depth,
                    number: number.to_owned(),
                    markup,
                },
                (None, None) => Block::Bullet { depth, markup },
            });
        } else {
            out.push(Block::Para {
                markup: inline(body),
            });
        }
    }
    if let Some(lines) = code {
        out.push(Block::Code {
            text: lines.join("\n"),
        });
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------------
// The widgets.

type Tell = Rc<dyn Fn(PageEvent)>;

/// How long after an edit the file is written.
const SAVE_AFTER: Duration = Duration::from_millis(800);

/// How tall the editor and the preview are, so that the page keeps to the card.
const EDITOR_HEIGHT: i32 = 128;

/// What the row under the tools is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Aux {
    None,
    Find,
    Rename,
    Close,
    Undo,
}

fn tool(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("island-quick");
    b.add_css_class("island-pad-tool");
    b.set_tooltip_text(Some(tip));
    crate::island::speak::name(&b, without_keys(tip));
    b.set_focusable(false);
    b
}

/// A tip without its keys: "Find (Ctrl+F)" is named "Find".
fn without_keys(tip: &str) -> &str {
    tip.split_once(" (").map_or(tip, |(name, _)| name)
}

fn mark(markup: &str, tip: &str) -> gtk::Button {
    let l = gtk::Label::new(None);
    l.set_markup(markup);
    let b = gtk::Button::new();
    b.set_child(Some(&l));
    b.add_css_class("island-quick");
    b.add_css_class("island-pad-tool");
    b.set_tooltip_text(Some(tip));
    crate::island::speak::name(&b, tip);
    b.set_focusable(false);
    b
}

fn text_button(text: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.add_css_class("island-quick");
    b.set_focusable(false);
    b
}

struct Page {
    widget: gtk::Box,
    path: PathBuf,
    store: RefCell<Store>,
    tabs: gtk::Box,
    buffer: gtk::TextBuffer,
    view: gtk::TextView,
    stack: gtk::Stack,
    preview: gtk::Box,
    preview_button: gtk::ToggleButton,
    aux_rows: [gtk::Box; 4],
    aux: Cell<Aux>,
    find_entry: gtk::Entry,
    rename_entry: gtk::Entry,
    close_label: gtk::Label,
    /// Whether the buffer is being set from a pad, so that it is not an edit.
    loading: Cell<bool>,
    /// Edited since the file was written.
    dirty: Cell<bool>,
    /// The save one-shot, if an edit is waiting to be written.
    timer: RefCell<Option<glib::SourceId>>,
    /// What Clear removed, until the next edit: the pad's id and its text.
    cleared: RefCell<Option<(u64, String)>>,
    on_event: RefCell<Option<Tell>>,
    /// Shown in the open card. Only then does the pad take the keyboard: a hidden one would take it from the page shown.
    active: Cell<bool>,
    me: std::rc::Weak<Page>,
}

impl Page {
    fn new(path: PathBuf) -> Rc<Page> {
        autark_common::theme::install(include_str!("scratchpad.css"));
        let store = Store::load(&path);
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 4);
        widget.add_css_class("island-scratchpad");

        // The tabs, and the plus.
        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
        scroller.set_hexpand(true);
        scroller.set_child(Some(&tabs));
        let add = tool("lucide-plus-symbolic", "New pad (Ctrl+T)");
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        head.append(&scroller);
        head.append(&add);
        widget.append(&head);

        // The tools: marks on the left, the page's own actions on the right.
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let marks = [
            mark("<b>B</b>", "Bold"),
            mark("<i>I</i>", "Italic"),
            mark("<s>S</s>", "Strikethrough"),
            mark("H", "Heading"),
            mark("•", "Bullet list"),
            mark("1.", "Numbered list"),
            mark("☐", "Task"),
            mark("❝", "Quote"),
            mark("<tt>&lt;/&gt;</tt>", "Code"),
            tool("lucide-link-symbolic", "Link"),
        ];
        for b in &marks {
            bar.append(b);
        }
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        bar.append(&spacer);
        let find_button = tool("lucide-search-symbolic", "Find (Ctrl+F)");
        let preview_button = gtk::ToggleButton::new();
        preview_button.set_icon_name("lucide-eye-symbolic");
        preview_button.add_css_class("island-quick");
        preview_button.add_css_class("island-pad-tool");
        preview_button.set_tooltip_text(Some("Preview (Ctrl+Return)"));
        crate::island::speak::name(&preview_button, "Preview");
        preview_button.set_focusable(false);
        let copy = tool("lucide-copy-symbolic", "Copy all");
        let export = tool("lucide-save-symbolic", "Export…");
        let clear = tool("lucide-eraser-symbolic", "Clear");
        for b in [
            find_button.upcast_ref::<gtk::Widget>(),
            preview_button.upcast_ref(),
            copy.upcast_ref(),
            export.upcast_ref(),
            clear.upcast_ref(),
        ] {
            bar.append(b);
        }
        widget.append(&bar);

        // The row that is a find bar, a name, a question or an undo, one at a time.
        let find_entry = gtk::Entry::new();
        find_entry.set_placeholder_text(Some("Find"));
        crate::island::speak::name(&find_entry, "Find in the pad");
        find_entry.set_hexpand(true);
        let (previous, next, find_close) = (
            tool("lucide-chevron-up-symbolic", "Previous (Shift+Ctrl+G)"),
            tool("lucide-chevron-down-symbolic", "Next (Ctrl+G)"),
            tool("lucide-x-symbolic", "Close"),
        );
        let find_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        for w in [
            find_entry.upcast_ref::<gtk::Widget>(),
            previous.upcast_ref(),
            next.upcast_ref(),
            find_close.upcast_ref(),
        ] {
            find_row.append(w);
        }
        let rename_entry = gtk::Entry::new();
        rename_entry.set_hexpand(true);
        crate::island::speak::name(&rename_entry, "Pad name");
        rename_entry.set_max_length(MAX_NAME as i32);
        let rename_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        rename_row.append(&label("Name", &["island-caption"]));
        rename_row.append(&rename_entry);
        let rename_ok = text_button("Rename");
        rename_row.append(&rename_ok);
        let close_label = label("", &["island-caption"]);
        close_label.set_hexpand(true);
        close_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let close_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let (close_yes, close_no) = (text_button("Close pad"), text_button("Keep"));
        for w in [
            close_label.upcast_ref::<gtk::Widget>(),
            close_yes.upcast_ref(),
            close_no.upcast_ref(),
        ] {
            close_row.append(w);
        }
        let undo_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let undo_label = label("Cleared", &["island-caption"]);
        undo_label.set_hexpand(true);
        let undo = text_button("Undo");
        undo_row.append(&undo_label);
        undo_row.append(&undo);
        let aux_rows = [find_row, rename_row, close_row, undo_row];
        for row in &aux_rows {
            row.set_visible(false);
            widget.append(row);
        }

        // The editor and the preview, in one stack.
        let buffer = gtk::TextBuffer::new(None);
        let view = gtk::TextView::with_buffer(&buffer);
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        view.add_css_class("island-pad-text");
        crate::island::speak::name(&view, "Pad text");
        view.set_left_margin(8);
        view.set_right_margin(8);
        view.set_top_margin(6);
        view.set_bottom_margin(6);
        view.set_accepts_tab(false);
        let edit_scroller = gtk::ScrolledWindow::new();
        edit_scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        edit_scroller.set_min_content_height(EDITOR_HEIGHT);
        edit_scroller.set_max_content_height(EDITOR_HEIGHT);
        edit_scroller.set_child(Some(&view));
        edit_scroller.add_css_class("island-pad-frame");
        let preview = gtk::Box::new(gtk::Orientation::Vertical, 3);
        preview.set_margin_start(8);
        preview.set_margin_end(8);
        preview.set_margin_top(6);
        preview.set_margin_bottom(6);
        let preview_scroller = gtk::ScrolledWindow::new();
        preview_scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        preview_scroller.set_min_content_height(EDITOR_HEIGHT);
        preview_scroller.set_max_content_height(EDITOR_HEIGHT);
        preview_scroller.set_child(Some(&preview));
        preview_scroller.add_css_class("island-pad-frame");
        let stack = gtk::Stack::new();
        stack.add_named(&edit_scroller, Some("edit"));
        stack.add_named(&preview_scroller, Some("preview"));
        widget.append(&stack);

        let page = Rc::new_cyclic(|me| Page {
            me: me.clone(),
            widget,
            path,
            store: RefCell::new(store),
            tabs,
            buffer,
            view,
            stack,
            preview,
            preview_button,
            aux_rows,
            aux: Cell::new(Aux::None),
            find_entry,
            rename_entry,
            close_label,
            loading: Cell::new(false),
            dirty: Cell::new(false),
            timer: RefCell::default(),
            cleared: RefCell::default(),
            on_event: RefCell::default(),
            active: Cell::new(false),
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
        add.connect_clicked(on(|p| p.new_pad()));
        find_button.connect_clicked(on(|p| p.show_find()));
        copy.connect_clicked(on(|p| p.copy_all()));
        export.connect_clicked(on(|p| p.export()));
        clear.connect_clicked(on(|p| p.clear()));
        undo.connect_clicked(on(|p| p.undo_clear()));
        previous.connect_clicked(on(|p| p.find_step(false)));
        next.connect_clicked(on(|p| p.find_step(true)));
        find_close.connect_clicked(on(|p| p.hide_aux()));
        close_yes.connect_clicked(on(|p| p.close_pad(true)));
        close_no.connect_clicked(on(|p| p.hide_aux()));
        rename_ok.connect_clicked(on(|p| p.commit_rename()));
        for (i, b) in marks.iter().enumerate() {
            b.connect_clicked({
                let weak = weak.clone();
                move |_| {
                    if let Some(page) = weak.upgrade() {
                        page.format(i);
                    }
                }
            });
        }
        page.preview_button.connect_toggled({
            let weak = weak.clone();
            move |b| {
                if let Some(page) = weak.upgrade() {
                    page.show_preview(b.is_active());
                }
            }
        });
        page.find_entry.connect_changed({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.find_from_start();
                }
            }
        });
        page.find_entry.connect_activate({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.find_step(true);
                }
            }
        });
        page.rename_entry.connect_activate({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.commit_rename();
                }
            }
        });
        page.buffer.connect_changed({
            let weak = weak.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.edited();
                }
            }
        });
        page.render_tabs();
        page.load_active();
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

    // ---- the text and the file ----------------------------------------------------------------------------------

    fn text(&self) -> String {
        self.buffer
            .text(&self.buffer.start_iter(), &self.buffer.end_iter(), false)
            .to_string()
    }

    /// Takes the buffer's text into the active pad.
    fn sync(&self) {
        if self.loading.get() {
            return;
        }
        let text = self.text();
        let at = self.store.borrow().active;
        if self.store.borrow_mut().set_text(at, &text) {
            self.notice("The pad is too long: its end was cut");
        }
    }

    /// An edit: the save starts again, and a Clear can no longer be undone.
    fn edited(&self) {
        if self.loading.get() {
            return;
        }
        self.dirty.set(true);
        if let Some(old) = self.timer.borrow_mut().take() {
            old.remove();
        }
        let weak = self.me.clone();
        let id = glib::timeout_add_local_once(SAVE_AFTER, move || {
            let Some(page) = weak.upgrade() else { return };
            // It has fired, so it is not there to remove.
            page.timer.borrow_mut().take();
            page.flush();
        });
        *self.timer.borrow_mut() = Some(id);
        if self.cleared.borrow_mut().take().is_some() && self.aux.get() == Aux::Undo {
            self.hide_aux();
        }
    }

    /// Writes the file if anything was edited since, and drops the waiting save.
    fn flush(&self) {
        if let Some(old) = self.timer.borrow_mut().take() {
            old.remove();
        }
        if !self.dirty.get() {
            return;
        }
        self.sync();
        match self.store.borrow().save(&self.path) {
            Ok(()) => self.dirty.set(false),
            Err(err) => eprintln!("island: scratchpad: saving {}: {err}", self.path.display()),
        }
    }

    // ---- pads ---------------------------------------------------------------------------------------------------

    /// Shows the active pad's text.
    fn load_active(&self) {
        let text = {
            let store = self.store.borrow();
            store.pads[store.active].text.clone()
        };
        self.loading.set(true);
        self.buffer.set_text(&text);
        self.loading.set(false);
        self.buffer.place_cursor(&self.buffer.end_iter());
        if self.preview_button.is_active() {
            self.render_preview();
        }
    }

    fn switch(&self, to: usize) {
        if to == self.store.borrow().active || to >= self.store.borrow().pads.len() {
            return;
        }
        self.sync();
        self.store.borrow_mut().active = to;
        self.dirty.set(true);
        *self.cleared.borrow_mut() = None;
        self.hide_aux();
        self.load_active();
        self.render_tabs();
        self.flush();
    }

    fn new_pad(&self) {
        self.sync();
        if self.store.borrow_mut().add().is_none() {
            self.notice("12 pads is the most");
            return;
        }
        self.dirty.set(true);
        *self.cleared.borrow_mut() = None;
        self.hide_aux();
        self.load_active();
        self.render_tabs();
        self.flush();
        self.view.grab_focus();
    }

    /// Closes the active pad. One with text asks first; `sure` is the answer to that question.
    fn close_pad(&self, sure: bool) {
        self.sync();
        let (name, has_text) = {
            let store = self.store.borrow();
            let pad = &store.pads[store.active];
            (pad.name.clone(), !pad.text.trim().is_empty())
        };
        if has_text && !sure {
            self.close_label
                .set_text(&format!("Close “{name}” and delete its text?"));
            self.show_aux(Aux::Close);
            return;
        }
        let at = self.store.borrow().active;
        self.store.borrow_mut().close(at);
        self.dirty.set(true);
        *self.cleared.borrow_mut() = None;
        self.hide_aux();
        self.load_active();
        self.render_tabs();
        self.flush();
    }

    fn render_tabs(&self) {
        while let Some(child) = self.tabs.first_child() {
            self.tabs.remove(&child);
        }
        let (names, active) = {
            let store = self.store.borrow();
            (
                store
                    .pads
                    .iter()
                    .map(|p| p.name.clone())
                    .collect::<Vec<_>>(),
                store.active,
            )
        };
        for (i, name) in names.iter().enumerate() {
            let group = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            group.add_css_class("island-pad-tab");
            let tab = gtk::Button::new();
            let text = gtk::Label::new(Some(name));
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_max_width_chars(14);
            tab.set_child(Some(&text));
            tab.set_focusable(false);
            tab.set_tooltip_text(Some("Double-click to rename"));
            crate::island::speak::name(&tab, &format!("Pad {name}"));
            group.append(&tab);
            if i == active {
                group.add_css_class("on");
                let x = gtk::Button::from_icon_name("lucide-x-symbolic");
                x.set_focusable(false);
                x.set_tooltip_text(Some("Close pad (Ctrl+W)"));
                crate::island::speak::name(&x, &format!("Close pad {name}"));
                x.connect_clicked({
                    let weak = self.me.clone();
                    move |_| {
                        if let Some(page) = weak.upgrade() {
                            page.close_pad(false);
                        }
                    }
                });
                group.append(&x);
            }
            tab.connect_clicked({
                let weak = self.me.clone();
                move |_| {
                    if let Some(page) = weak.upgrade() {
                        page.switch(i);
                    }
                }
            });
            let double = gtk::GestureClick::new();
            double.connect_pressed({
                let weak = self.me.clone();
                move |_, presses, _, _| {
                    if presses == 2
                        && let Some(page) = weak.upgrade()
                    {
                        page.switch(i);
                        page.show_rename();
                    }
                }
            });
            tab.add_controller(double);
            self.tabs.append(&group);
        }
    }

    // ---- the row under the tools --------------------------------------------------------------------------------

    fn show_aux(&self, which: Aux) {
        self.aux.set(which);
        for (row, kind) in self
            .aux_rows
            .iter()
            .zip([Aux::Find, Aux::Rename, Aux::Close, Aux::Undo])
        {
            row.set_visible(kind == which);
        }
        self.tell(PageEvent::Changed);
    }

    fn hide_aux(&self) {
        if self.aux.get() != Aux::None {
            self.aux.set(Aux::None);
            for row in &self.aux_rows {
                row.set_visible(false);
            }
            self.tell(PageEvent::Changed);
        }
        self.focus_view();
    }

    /// Gives the text the keyboard, if the pad is the page shown.
    fn focus_view(&self) {
        if self.active.get() {
            self.view.grab_focus();
        }
    }

    /// Gives `entry` the keyboard once the row it is in has been shown and laid out (and the Island has seen the change).
    fn focus_later(&self, entry: &gtk::Entry) {
        let entry = entry.clone();
        glib::idle_add_local_once(move || {
            entry.grab_focus();
            entry.select_region(0, -1);
        });
    }

    fn show_find(&self) {
        self.show_preview(false);
        self.preview_button.set_active(false);
        self.show_aux(Aux::Find);
        self.focus_later(&self.find_entry);
        // What is selected is what to look for.
        if let Some((a, b)) = self.buffer.selection_bounds() {
            let picked = self.buffer.text(&a, &b, false);
            if !picked.is_empty() && !picked.contains('\n') {
                self.find_entry.set_text(&picked);
            }
        }
        self.find_entry.select_region(0, -1);
    }

    fn show_rename(&self) {
        let name = {
            let store = self.store.borrow();
            store.pads[store.active].name.clone()
        };
        self.rename_entry.set_text(&name);
        self.show_aux(Aux::Rename);
        self.focus_later(&self.rename_entry);
        self.rename_entry.select_region(0, -1);
    }

    fn commit_rename(&self) {
        let at = self.store.borrow().active;
        let name = self.rename_entry.text().to_string();
        if self.store.borrow_mut().rename(at, &name) {
            self.dirty.set(true);
            self.render_tabs();
            self.flush();
            self.hide_aux();
        }
    }

    // ---- finding ------------------------------------------------------------------------------------------------

    fn find_from_start(&self) {
        let at = self.buffer.cursor_position().max(0) as usize;
        self.find_at(at.min(self.selection_start()), true);
    }

    fn selection_start(&self) -> usize {
        self.buffer
            .selection_bounds()
            .map_or(self.buffer.cursor_position().max(0) as usize, |(a, _)| {
                a.offset() as usize
            })
    }

    fn find_step(&self, forward: bool) {
        let from = if forward {
            self.buffer
                .selection_bounds()
                .map_or(self.buffer.cursor_position().max(0) as usize, |(_, b)| {
                    b.offset() as usize
                })
        } else {
            self.selection_start()
        };
        self.find_at(from, forward);
    }

    fn find_at(&self, from: usize, forward: bool) {
        let query = self.find_entry.text().to_string();
        let Some((start, end)) = find(&self.text(), &query, from, forward) else {
            return;
        };
        let (a, b) = (
            self.buffer.iter_at_offset(start as i32),
            self.buffer.iter_at_offset(end as i32),
        );
        self.buffer.select_range(&b, &a);
        let mut at = a;
        self.view.scroll_to_iter(&mut at, 0.1, false, 0.0, 0.0);
    }

    // ---- the tools ----------------------------------------------------------------------------------------------

    /// A button of the marks bar: bold, italic, strike, heading, bullets, numbers, task, quote, code, link.
    fn format(&self, which: usize) {
        self.show_preview(false);
        self.preview_button.set_active(false);
        match which {
            0 => self.wrap_selection("**"),
            1 => self.wrap_selection("*"),
            2 => self.wrap_selection("~~"),
            3 => self.change_line(cycle_heading),
            4 => self.change_line(|l| toggle_prefix(l, "- ")),
            5 => self.change_line(|l| toggle_prefix(l, "1. ")),
            6 => self.change_line(|l| toggle_prefix(l, "- [ ] ")),
            7 => self.change_line(|l| toggle_prefix(l, "> ")),
            8 => self.wrap_selection("`"),
            _ => self.link(),
        }
        self.view.grab_focus();
    }

    fn wrap_selection(&self, mark: &str) {
        let n = mark.chars().count() as i32;
        match self.buffer.selection_bounds() {
            Some((mut a, mut b)) => {
                let picked = self.buffer.text(&a, &b, false);
                let start = a.offset();
                self.buffer.delete(&mut a, &mut b);
                self.buffer.insert_at_cursor(&wrap(&picked, mark));
                let end = start + wrap(&picked, mark).chars().count() as i32;
                self.buffer.place_cursor(&self.buffer.iter_at_offset(end));
            }
            None => {
                self.buffer.insert_at_cursor(&wrap("", mark));
                let at = self.buffer.cursor_position() - n;
                self.buffer.place_cursor(&self.buffer.iter_at_offset(at));
            }
        }
    }

    fn link(&self) {
        let (picked, start) = match self.buffer.selection_bounds() {
            Some((mut a, mut b)) => {
                let picked = self.buffer.text(&a, &b, false).to_string();
                let start = a.offset();
                self.buffer.delete(&mut a, &mut b);
                (picked, start)
            }
            None => ("text".to_owned(), self.buffer.cursor_position()),
        };
        self.buffer
            .insert_at_cursor(&format!("[{picked}](https://)"));
        // The cursor goes before the closing bracket of the address.
        let at = start + picked.chars().count() as i32 + "[](https://".chars().count() as i32;
        self.buffer.place_cursor(&self.buffer.iter_at_offset(at));
    }

    /// Replaces the line the cursor is on with `change` of it.
    fn change_line(&self, change: impl Fn(&str) -> String) {
        let here = self.buffer.iter_at_offset(self.buffer.cursor_position());
        let mut start = here;
        start.set_line_offset(0);
        let mut end = start;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        let old = self.buffer.text(&start, &end, false).to_string();
        let new = change(&old);
        let column =
            here.line_offset() as i64 + new.chars().count() as i64 - old.chars().count() as i64;
        let line = here.line();
        self.buffer.delete(&mut start, &mut end);
        let mut at = self
            .buffer
            .iter_at_line(line)
            .unwrap_or_else(|| self.buffer.end_iter());
        self.buffer.insert(&mut at, &new);
        if let Some(mut cursor) = self.buffer.iter_at_line(line) {
            cursor.forward_chars(column.max(0) as i32);
            self.buffer.place_cursor(&cursor);
        }
    }

    fn copy_all(&self) {
        self.sync();
        let at = self.store.borrow().active;
        let text = self.store.borrow().pads[at].text.clone();
        self.widget.display().clipboard().set_text(&text);
        self.notice("Copied");
    }

    fn clear(&self) {
        self.sync();
        let (id, text) = {
            let store = self.store.borrow();
            let pad = &store.pads[store.active];
            (pad.id, pad.text.clone())
        };
        if text.is_empty() {
            return;
        }
        self.buffer.set_text("");
        // The edit just made it forget; this is the one thing it keeps.
        *self.cleared.borrow_mut() = Some((id, text));
        self.show_aux(Aux::Undo);
    }

    fn undo_clear(&self) {
        let Some((id, text)) = self.cleared.borrow_mut().take() else {
            return;
        };
        let here = self
            .store
            .borrow()
            .pads
            .get(self.store.borrow().active)
            .map(|p| p.id);
        if here == Some(id) {
            self.buffer.set_text(&text);
            self.buffer.place_cursor(&self.buffer.end_iter());
        }
        self.hide_aux();
    }

    /// Asks where to put the pad as a Markdown file, and writes it there.
    fn export(&self) {
        let Some(turn) = DialogTurn::take() else {
            return;
        };
        self.sync();
        let (name, text) = {
            let store = self.store.borrow();
            let pad = &store.pads[store.active];
            (file_name(&pad.name), pad.text.clone())
        };
        let dialog = gtk::FileDialog::new();
        dialog.set_title("Export pad");
        dialog.set_initial_name(Some(&name));
        if let Some(folder) = glib::user_special_dir(glib::UserDirectory::Documents) {
            dialog.set_initial_folder(Some(&gtk::gio::File::for_path(folder)));
        }
        let weak = self.me.clone();
        self.tell(PageEvent::Dialog(true));
        glib::spawn_future_local(async move {
            // No parent: a layer surface as one ends the bar (see `choose_files` in files.rs).
            let chosen = dialog.save_future(gtk::Window::NONE).await;
            drop(turn);
            if let Some(page) = weak.upgrade() {
                page.tell(PageEvent::Dialog(false));
            }
            let Ok(file) = chosen else { return };
            let Some(path) = file.path() else { return };
            let wrote = std::fs::write(&path, text);
            if let Some(page) = weak.upgrade() {
                match wrote {
                    Ok(()) => page.notice(&format!(
                        "Saved {}",
                        path.file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                    )),
                    Err(err) => page.notice(&format!("Could not save: {err}")),
                }
            }
        });
    }

    // ---- the preview --------------------------------------------------------------------------------------------

    fn show_preview(&self, on: bool) {
        if on {
            self.sync();
            self.render_preview();
        }
        self.stack
            .set_visible_child_name(if on { "preview" } else { "edit" });
        if !on {
            self.focus_view();
        }
    }

    fn render_preview(&self) {
        while let Some(child) = self.preview.first_child() {
            self.preview.remove(&child);
        }
        let text = self.text();
        let shown = blocks(&text);
        if shown.is_empty() {
            self.preview
                .append(&label("Nothing to show", &["island-caption"]));
        }
        for block in &shown {
            self.preview.append(&self.block_widget(block));
        }
    }

    fn block_widget(&self, block: &Block) -> gtk::Widget {
        let line = |markup: &str, classes: &[&str]| {
            let l = label("", classes);
            l.set_markup(markup);
            l.set_wrap(true);
            l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            l.set_hexpand(true);
            l.set_focusable(false);
            l.connect_activate_link(|_, uri| {
                let _ = gtk::gio::AppInfo::launch_default_for_uri(
                    uri,
                    None::<&gtk::gio::AppLaunchContext>,
                );
                glib::Propagation::Stop
            });
            l
        };
        let indent = |depth: usize| (depth as i32) * 14;
        match block {
            Block::Heading { level, markup } => {
                let class = format!("island-pad-h{}", (*level).min(3));
                line(markup, &[class.as_str()]).upcast()
            }
            Block::Para { markup } => line(markup, &["island-pad-p"]).upcast(),
            Block::Quote { markup } => line(markup, &["island-pad-quote"]).upcast(),
            Block::Rule => gtk::Separator::new(gtk::Orientation::Horizontal).upcast(),
            Block::Code { text } => {
                let l = label(text, &["island-pad-code"]);
                l.set_wrap(true);
                l.set_selectable(true);
                l.upcast()
            }
            Block::Bullet { depth, markup } => {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                row.set_margin_start(indent(*depth));
                row.append(&label("•", &["island-pad-p"]));
                row.append(&line(markup, &["island-pad-p"]));
                row.upcast()
            }
            Block::Numbered {
                depth,
                number,
                markup,
            } => {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                row.set_margin_start(indent(*depth));
                row.append(&label(&format!("{number}."), &["island-pad-p"]));
                row.append(&line(markup, &["island-pad-p"]));
                row.upcast()
            }
            Block::Task {
                depth,
                checked,
                markup,
                offset,
            } => {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                row.set_margin_start(indent(*depth));
                let check = gtk::CheckButton::new();
                check.set_active(*checked);
                check.add_css_class("island-pad-check");
                let offset = *offset;
                check.connect_toggled({
                    let weak = self.me.clone();
                    move |_| {
                        // The preview is made again after this click is done with its button.
                        let weak = weak.clone();
                        glib::idle_add_local_once(move || {
                            if let Some(page) = weak.upgrade() {
                                page.toggle_box(offset);
                            }
                        });
                    }
                });
                row.append(&check);
                let class = if *checked {
                    "island-pad-done"
                } else {
                    "island-pad-p"
                };
                let words = line(markup, &[class]);
                crate::island::speak::name(&check, &crate::island::speak::short(&words.text()));
                row.append(&words);
                row.upcast()
            }
        }
    }

    /// Flips the checkbox on the line at byte `offset` of the text, in the text.
    fn toggle_box(&self, offset: usize) {
        if let Some(new) = toggle_checkbox(&self.text(), offset) {
            self.buffer.set_text(&new);
            self.render_preview();
        }
    }
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for class in classes {
        l.add_css_class(class);
    }
    l
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    /// The card asks on every render: only a change does anything, so that a render (the pointer leaving the card, say)
    /// does not take the keyboard from the find or rename field the person is typing in.
    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if active {
            self.view.grab_focus();
            return;
        }
        // The pad is written now, whatever the save was waiting for.
        self.flush();
        self.show_preview(false);
        self.preview_button.set_active(false);
        self.hide_aux();
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.on_event.borrow_mut() = Some(f);
    }

    /// Ctrl+T new pad, Ctrl+W close, Ctrl+F find, Ctrl+G and Shift+Ctrl+G next and previous, Ctrl+Return the preview, F2
    /// renames, and Return goes on with a list.
    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        if mods.intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK) {
            return false;
        }
        if ctrl {
            match key {
                gdk::Key::t | gdk::Key::T => self.new_pad(),
                gdk::Key::w | gdk::Key::W => self.close_pad(false),
                gdk::Key::f | gdk::Key::F => self.show_find(),
                gdk::Key::g | gdk::Key::G => self.find_step(!shift),
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    let on = !self.preview_button.is_active();
                    self.preview_button.set_active(on);
                }
                _ => return false,
            }
            return true;
        }
        if key == gdk::Key::F2 {
            self.show_rename();
            return true;
        }
        if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && self.view.has_focus() && !shift {
            return self.continue_list();
        }
        false
    }

    /// Escape closes the row under the tools, then the preview.
    fn escape(&self) -> bool {
        if self.aux.get() != Aux::None {
            self.hide_aux();
            return true;
        }
        if self.preview_button.is_active() {
            self.preview_button.set_active(false);
            return true;
        }
        false
    }
}

impl Page {
    /// Return at the end of a list line: the next marker, or the end of the list. Anywhere else it is a new line.
    fn continue_list(&self) -> bool {
        if self.buffer.selection_bounds().is_some() {
            return false;
        }
        let here = self.buffer.iter_at_offset(self.buffer.cursor_position());
        if !here.ends_line() {
            return false;
        }
        let mut start = here;
        start.set_line_offset(0);
        let line = self.buffer.text(&start, &here, false).to_string();
        match on_enter(&line) {
            Enter::Plain => false,
            Enter::Insert(text) => {
                self.buffer.insert_at_cursor(&text);
                self.view.scroll_mark_onscreen(&self.buffer.get_insert());
                true
            }
            Enter::Remove(_) => {
                let mut end = here;
                self.buffer.delete(&mut start, &mut end);
                true
            }
        }
    }
}

/// The page with a pad whose preview has a task, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample(dir: &std::path::Path) -> gtk::Widget {
    let page = Page::new(dir.join("pads.json"));
    page.buffer.set_text("- [ ] buy bread\n");
    page.render_tabs();
    page.render_preview();
    page.widget.clone().upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "autark-pad-test-{}-{}-{name}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn pads_survive_a_save_and_a_load() {
        let folder = temp("round");
        let path = folder.join("autark").join("scratchpad.json");
        let mut store = Store::fresh();
        store.set_text(0, "# Notes\n- one\n- [ ] two\n");
        store.add();
        store.rename(1, "  Groceries  ");
        store.set_text(1, "milk — oat, 2 l\n");
        store.save(&path).unwrap();
        let back = Store::load(&path);
        assert_eq!(back, store);
        assert_eq!(back.pads[1].name, "Groceries");
        assert_eq!(back.active, 1);
        // The file and its folder are private to the user, and no temporary file is left.
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_missing_file_is_a_fresh_store_and_one_that_is_not_pads_is_set_aside() {
        let folder = temp("bad");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("scratchpad.json");
        let fresh = Store::load(&path);
        assert_eq!(fresh.pads.len(), 1);
        assert_eq!(fresh.pads[0].name, "Pad 1");
        std::fs::write(&path, "not json {").unwrap();
        let store = Store::load(&path);
        assert_eq!(store, Store::fresh());
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bad")).unwrap(),
            "not json {"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn there_are_at_most_twelve_pads_with_names_of_forty_characters() {
        let mut store = Store::fresh();
        for _ in 1..MAX_PADS {
            assert!(store.add().is_some());
        }
        assert_eq!(store.pads.len(), MAX_PADS);
        assert_eq!(store.add(), None);
        assert_eq!(store.pads.len(), MAX_PADS);
        let names: std::collections::HashSet<_> = store.pads.iter().map(|p| &p.name).collect();
        assert_eq!(names.len(), MAX_PADS);
        assert!(store.rename(0, &"é".repeat(60)));
        assert_eq!(store.pads[0].name.chars().count(), MAX_NAME);
        assert!(!store.rename(0, "   "));
        assert_eq!(store.pads[0].name.chars().count(), MAX_NAME);
        // A file with too many pads, a long name and an empty name is made to fit.
        let mut big = Store {
            active: 40,
            pads: (0..20)
                .map(|i| Pad {
                    id: 7,
                    name: if i == 3 {
                        String::new()
                    } else {
                        "x".repeat(90)
                    },
                    text: String::new(),
                })
                .collect(),
        };
        big.normalise();
        assert_eq!(big.pads.len(), MAX_PADS);
        assert_eq!(big.active, MAX_PADS - 1);
        assert_eq!(big.pads[3].name, "Pad 4");
        assert!(big.pads.iter().all(|p| p.name.chars().count() <= MAX_NAME));
        let ids: std::collections::HashSet<_> = big.pads.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), MAX_PADS);
    }

    #[test]
    fn closing_keeps_a_pad_and_a_pad_is_cut_at_the_text_limit() {
        let mut store = Store::fresh();
        store.add();
        store.add();
        store.active = 1;
        store.close(0);
        assert_eq!(store.pads.len(), 2);
        assert_eq!(store.active, 0);
        store.close(1);
        assert_eq!(store.pads.len(), 1);
        store.set_text(0, "text");
        store.close(0);
        assert_eq!(store.pads.len(), 1);
        assert_eq!(store.pads[0].text, "");
        let long = "é".repeat(MAX_TEXT);
        assert!(store.set_text(0, &long));
        assert!(store.pads[0].text.len() <= MAX_TEXT);
        assert!(store.pads[0].text.chars().all(|c| c == 'é'));
        assert!(!store.set_text(0, "short"));
    }

    #[test]
    fn the_file_is_in_the_state_folder() {
        assert_eq!(state_dir(Some("/s"), Some("/h")), PathBuf::from("/s"));
        assert_eq!(
            state_dir(Some("rel"), Some("/h")),
            PathBuf::from("/h/.local/state")
        );
        assert_eq!(
            state_dir(None, Some("/h")),
            PathBuf::from("/h/.local/state")
        );
        assert_eq!(
            state_dir(Some(""), Some("/h")),
            PathBuf::from("/h/.local/state")
        );
    }

    #[test]
    fn an_export_is_named_after_the_pad_without_separators() {
        assert_eq!(file_name("Groceries"), "Groceries.md");
        assert_eq!(file_name("a/b:c"), "a_b_c.md");
        assert_eq!(file_name("..hidden"), "hidden.md");
        assert_eq!(file_name("   "), "pad.md");
    }

    #[test]
    fn return_goes_on_with_a_list_and_an_empty_marker_ends_it() {
        assert_eq!(on_enter("plain text"), Enter::Plain);
        assert_eq!(on_enter(""), Enter::Plain);
        assert_eq!(on_enter("- milk"), Enter::Insert("\n- ".into()));
        assert_eq!(on_enter("* milk"), Enter::Insert("\n* ".into()));
        assert_eq!(on_enter("  - nested"), Enter::Insert("\n  - ".into()));
        assert_eq!(on_enter("1. one"), Enter::Insert("\n2. ".into()));
        assert_eq!(on_enter("9. nine"), Enter::Insert("\n10. ".into()));
        assert_eq!(on_enter("- [ ] todo"), Enter::Insert("\n- [ ] ".into()));
        assert_eq!(on_enter("- [x] done"), Enter::Insert("\n- [ ] ".into()));
        assert_eq!(on_enter("- "), Enter::Remove(2));
        assert_eq!(on_enter("  3. "), Enter::Remove(5));
        assert_eq!(on_enter("- [ ] "), Enter::Remove(6));
        // A dash with no space, or a number with no point, is not a list.
        assert_eq!(on_enter("-milk"), Enter::Plain);
        assert_eq!(on_enter("2020 was a year"), Enter::Plain);
    }

    #[test]
    fn a_checkbox_flips_on_the_line_the_offset_is_in() {
        let text = "intro\n- [ ] one\n- [x] two\n* [ ] three";
        let one = text.find("one").unwrap();
        let flipped = toggle_checkbox(text, one).unwrap();
        assert_eq!(flipped, "intro\n- [x] one\n- [x] two\n* [ ] three");
        // Any offset on the line does, the line start and its end included.
        let two = text.find("- [x]").unwrap();
        assert_eq!(
            toggle_checkbox(text, two).unwrap(),
            "intro\n- [ ] one\n- [ ] two\n* [ ] three"
        );
        assert_eq!(
            toggle_checkbox(text, text.len()).unwrap(),
            "intro\n- [ ] one\n- [x] two\n* [x] three"
        );
        // Flipping twice is the text again.
        assert_eq!(toggle_checkbox(&flipped, one).unwrap(), text);
        // A line with no box, and an empty text, are left alone.
        assert_eq!(toggle_checkbox(text, 2), None);
        assert_eq!(toggle_checkbox("", 0), None);
        assert_eq!(toggle_checkbox("- item [ ] x", 3), None);
        // Text that is not ASCII before the box is no problem.
        assert_eq!(toggle_checkbox("é\n- [ ] ü", 4).unwrap(), "é\n- [x] ü");
    }

    #[test]
    fn marks_wrap_and_line_prefixes_toggle() {
        assert_eq!(wrap("hi", "**"), "**hi**");
        assert_eq!(wrap("", "`"), "``");
        assert_eq!(toggle_prefix("milk", "- "), "- milk");
        assert_eq!(toggle_prefix("- milk", "- "), "milk");
        assert_eq!(toggle_prefix("> q", "> "), "q");
        assert_eq!(cycle_heading("title"), "# title");
        assert_eq!(cycle_heading("# title"), "## title");
        assert_eq!(cycle_heading("## title"), "### title");
        assert_eq!(cycle_heading("### title"), "title");
        assert_eq!(cycle_heading(""), "# ");
    }

    #[test]
    fn find_ignores_case_wraps_round_and_goes_back() {
        let text = "One fish, two fish, Red fish";
        assert_eq!(find(text, "FISH", 0, true), Some((4, 8)));
        assert_eq!(find(text, "fish", 5, true), Some((14, 18)));
        // Past the last one it wraps to the first.
        assert_eq!(find(text, "fish", 25, true), Some((4, 8)));
        // Backward, the last match that starts before the position, then round to the end.
        assert_eq!(find(text, "fish", 14, false), Some((4, 8)));
        assert_eq!(find(text, "fish", 4, false), Some((24, 28)));
        assert_eq!(find(text, "cat", 0, true), None);
        assert_eq!(find(text, "", 0, true), None);
        // Offsets are characters, not bytes.
        assert_eq!(find("é é é", "é", 1, true), Some((2, 3)));
    }

    #[test]
    fn marks_become_pango_markup_and_the_rest_is_escaped() {
        assert_eq!(inline("plain"), "plain");
        assert_eq!(
            inline("**bold** and *it* and _it_"),
            "<b>bold</b> and <i>it</i> and <i>it</i>"
        );
        assert_eq!(inline("~~gone~~"), "<s>gone</s>");
        assert_eq!(inline("use `a < b` here"), "use <tt>a &lt; b</tt> here");
        assert_eq!(inline("a & b <c>"), "a &amp; b &lt;c&gt;");
        assert_eq!(inline("**bold *and* it**"), "<b>bold <i>and</i> it</b>");
        // Marks that never close, and underscores inside words, stay as they were written.
        assert_eq!(inline("2 * 3 * 4"), "2 * 3 * 4");
        assert_eq!(inline("**open"), "**open");
        assert_eq!(inline("snake_case_name"), "snake_case_name");
        assert_eq!(inline("a``b"), "a``b");
    }

    #[test]
    fn links_are_made_only_for_web_and_mail_addresses() {
        assert_eq!(
            inline("see [the site](https://example.com/a?b=1&c=2)"),
            "see <a href=\"https://example.com/a?b=1&amp;c=2\">the site</a>"
        );
        assert_eq!(
            inline("[me](mailto:me@example.com)"),
            "<a href=\"mailto:me@example.com\">me</a>"
        );
        assert_eq!(
            inline("[x](javascript:alert(1))"),
            "[x](javascript:alert(1))"
        );
        assert_eq!(inline("[x](file:///etc/passwd)"), "[x](file:///etc/passwd)");
        assert_eq!(inline("[](https://a.b)"), "[](https://a.b)");
        assert_eq!(inline("[unclosed](https://a.b"), "[unclosed](https://a.b");
    }

    #[test]
    fn a_pad_is_read_as_blocks() {
        let text = "# Title\nSome *text*\n\n- one\n  - two\n1. first\n- [x] done\n- [ ] todo\n> quoted\n---\n```\nlet a = 1;\n  b\n```\nend";
        let found = blocks(text);
        assert_eq!(
            found,
            vec![
                Block::Heading {
                    level: 1,
                    markup: "Title".into()
                },
                Block::Para {
                    markup: "Some <i>text</i>".into()
                },
                Block::Bullet {
                    depth: 0,
                    markup: "one".into()
                },
                Block::Bullet {
                    depth: 1,
                    markup: "two".into()
                },
                Block::Numbered {
                    depth: 0,
                    number: "1".into(),
                    markup: "first".into()
                },
                Block::Task {
                    depth: 0,
                    checked: true,
                    markup: "done".into(),
                    offset: text.find("- [x]").unwrap()
                },
                Block::Task {
                    depth: 0,
                    checked: false,
                    markup: "todo".into(),
                    offset: text.find("- [ ]").unwrap()
                },
                Block::Quote {
                    markup: "quoted".into()
                },
                Block::Rule,
                Block::Code {
                    text: "let a = 1;\n  b".into()
                },
                Block::Para {
                    markup: "end".into()
                },
            ]
        );
        // A task's offset flips that very box.
        let Block::Task { offset, .. } = &found[6] else {
            panic!("not a task")
        };
        assert!(
            toggle_checkbox(text, *offset)
                .unwrap()
                .contains("- [x] todo")
        );
        // A fence that never closes holds the rest; "#tag" is not a heading.
        assert_eq!(
            blocks("```\nopen"),
            vec![Block::Code {
                text: "open".into()
            }]
        );
        assert_eq!(
            blocks("#tag"),
            vec![Block::Para {
                markup: "#tag".into()
            }]
        );
        assert_eq!(blocks(""), vec![]);
    }
}
