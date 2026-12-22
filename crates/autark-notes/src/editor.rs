//! The note editor: the title (the file name) above the text, styled as you type. Markdown
//! markers show only on the line being edited; links open with a click, checkboxes toggle with
//! one.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use autark_common::theme::{self, Palette};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::markdown::{self, Align, Span, Style, Table};

/// A handler set once by the window.
pub type Callback<T> = RefCell<Option<Box<dyn Fn(T)>>>;

/// A tag over a stretch of the text: start and end in characters, and the tag's name.
type Mark = (usize, usize, &'static str);

pub struct Editor {
    pub widget: gtk::ScrolledWindow,
    pub title: gtk::Entry,
    pub view: gtk::TextView,
    /// The view, with the check boxes and tables drawn over the text that holds their source.
    overlay: gtk::Overlay,
    layer: RefCell<Layer>,
    /// The lines the text holds but does not show (see [`markdown::Analysis`]).
    concealed: RefCell<Vec<usize>>,
    /// A tick of a check box is being written to the text; the restyle waits until it is done.
    deferring: Cell<bool>,
    /// Counts the notes loaded, so a restyle that waited does not run on another note.
    generation: Cell<u32>,
    /// This editor, for the handlers of what is drawn over it.
    this: RefCell<std::rc::Weak<Editor>>,
    /// Set while the check boxes are brought up to date, so that is not taken for a click.
    syncing: Cell<bool>,
    /// Placing what is drawn again is already waiting for the text to be laid out.
    replacing: Cell<bool>,
    pub buffer: gtk::TextBuffer,
    spans: RefCell<Vec<Span>>,
    /// The line whose markers show, while the text has focus.
    editing: Cell<Option<usize>>,
    /// Set while a note is loaded, so loading doesn't count as an edit.
    loading: Cell<bool>,
    /// What the pointer pressed on, kept until release: the click itself moves the cursor and
    /// would reveal the markers it was aimed at.
    pressed: RefCell<Option<(Span, bool, bool)>>,
    /// What the find bar looks for, and where it was found, as character ranges.
    query: RefCell<String>,
    matches: RefCell<Vec<(usize, usize)>>,
    /// The tags the text was last given, and the edits since, so a key restyles only what it changed.
    painted: RefCell<Vec<Mark>>,
    edit: Cell<Option<Edit>>,
    edits: Cell<usize>,
    on_edit: Callback<()>,
    on_link: Callback<(String, bool)>,
    on_rename: Callback<String>,
}

impl Editor {
    pub fn new() -> Rc<Self> {
        let title = gtk::Entry::builder().placeholder_text("Title").build();
        title.add_css_class("title");
        let buffer = gtk::TextBuffer::new(None);
        let view = gtk::TextView::builder()
            .buffer(&buffer)
            .wrap_mode(gtk::WrapMode::WordChar)
            .pixels_below_lines(6)
            .vexpand(true)
            .build();
        view.add_css_class("body");
        create_tags(&view);

        let article = gtk::Box::new(gtk::Orientation::Vertical, 10);
        article.add_css_class("article");
        let overlay = gtk::Overlay::builder().vexpand(true).child(&view).build();
        article.append(&title);
        article.append(&overlay);
        let widget = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&article)
            .build();

        let editor = Rc::new(Self {
            widget,
            title,
            view,
            overlay,
            layer: RefCell::default(),
            concealed: RefCell::default(),
            deferring: Cell::new(false),
            generation: Cell::new(0),
            this: RefCell::default(),
            syncing: Cell::new(false),
            replacing: Cell::new(false),
            buffer,
            spans: RefCell::default(),
            editing: Cell::new(None),
            loading: Cell::new(false),
            pressed: RefCell::default(),
            query: RefCell::default(),
            matches: RefCell::default(),
            painted: RefCell::default(),
            edit: Cell::default(),
            edits: Cell::new(0),
            on_edit: RefCell::default(),
            on_link: RefCell::default(),
            on_rename: RefCell::default(),
        });
        *editor.this.borrow_mut() = Rc::downgrade(&editor);
        editor.connect();
        editor
    }

    fn connect(self: &Rc<Self>) {
        // Where each edit is, for the restyle that follows it.
        let weak = Rc::downgrade(self);
        self.buffer.connect_insert_text(move |_, at, text| {
            if let Some(editor) = weak.upgrade() {
                editor.edited(at.offset() as usize, 0, text.chars().count());
            }
        });
        let weak = Rc::downgrade(self);
        self.buffer.connect_delete_range(move |_, start, end| {
            if let Some(editor) = weak.upgrade() {
                editor.edited(
                    start.offset() as usize,
                    (end.offset() - start.offset()) as usize,
                    0,
                );
            }
        });
        let weak = Rc::downgrade(self);
        self.buffer.connect_changed(move |_| {
            let Some(editor) = weak.upgrade() else { return };
            if editor.loading.get() || editor.deferring.get() {
                return;
            }
            editor.highlight();
            if let Some(on_edit) = &*editor.on_edit.borrow() {
                on_edit(());
            }
        });

        let weak = Rc::downgrade(self);
        self.buffer.connect_cursor_position_notify(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.follow_cursor();
            }
        });

        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_enter(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.follow_cursor();
            }
        });
        let weak = Rc::downgrade(self);
        focus.connect_leave(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.editing.set(None);
                editor.highlight();
            }
        });
        self.view.add_controller(focus);

        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, presses, x, y| {
            let Some(editor) = weak.upgrade() else { return };
            let span = (presses == 1).then(|| editor.span_at(x, y)).flatten();
            let ctrl = gesture
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK);
            let live = span.as_ref().is_some_and(|span| {
                ctrl || editor.editing.get() != Some(editor.line_at(span.start))
            });
            *editor.pressed.borrow_mut() = span.map(|span| (span, live, ctrl));
        });
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, _, x, y| {
            let Some(editor) = weak.upgrade() else { return };
            let Some((span, live, ctrl)) = editor.pressed.take() else {
                return;
            };
            if editor.span_at(x, y).as_ref() != Some(&span) {
                return;
            }
            match span.style {
                Style::Checkbox(checked) => editor.set_checked(span.start, !checked),
                Style::Link(target) if live => {
                    if let Some(on_link) = &*editor.on_link.borrow() {
                        on_link((target, ctrl));
                    }
                }
                Style::Url(address) if live => editor.open_address(&address),
                _ => {}
            }
        });
        self.view.add_controller(click);

        // Backspace and Delete next to text that is not shown would change what the reader cannot see: they show it
        // first.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(editor) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let backwards = key == gdk::Key::BackSpace;
            let forwards = matches!(key, gdk::Key::Delete | gdk::Key::KP_Delete);
            // Shift+Delete cuts, and Alt+Backspace is undo in some setups.
            let other =
                state.intersects(gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::ALT_MASK);
            let word = state.contains(gdk::ModifierType::CONTROL_MASK);
            if (backwards || forwards) && !other && editor.guard_deletion(backwards, word) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.view.add_controller(keys);

        // The address a link goes to, which its text does not say.
        self.view.set_has_tooltip(true);
        let weak = Rc::downgrade(self);
        self.view.connect_query_tooltip(move |_, x, y, _, tooltip| {
            let Some(editor) = weak.upgrade() else {
                return false;
            };
            match editor
                .span_at(f64::from(x), f64::from(y))
                .map(|span| span.style)
            {
                Some(Style::Url(address)) => {
                    tooltip.set_text(Some(&address));
                    true
                }
                _ => false,
            }
        });

        // A pointer over a link or checkbox shows it's clickable.
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            let Some(editor) = weak.upgrade() else { return };
            let clickable = editor.span_at(x, y).is_some();
            editor
                .view
                .set_cursor_from_name(Some(if clickable { "pointer" } else { "text" }));
        });
        self.view.add_controller(motion);

        // The first heading is hidden while it says what the title does.
        let weak = Rc::downgrade(self);
        self.title.connect_changed(move |_| {
            if let Some(editor) = weak.upgrade()
                && !editor.loading.get()
            {
                editor.restyle(false);
            }
        });
        let weak = Rc::downgrade(self);
        self.overlay.connect_get_child_position(move |_, child| {
            weak.upgrade().and_then(|editor| editor.place(child))
        });

        let weak = Rc::downgrade(self);
        self.title.connect_activate(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.view.grab_focus();
            }
        });
        let title_focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        title_focus.connect_leave(move |_| {
            let Some(editor) = weak.upgrade() else { return };
            if let Some(on_rename) = &*editor.on_rename.borrow() {
                on_rename(editor.title.text().trim().to_owned());
            }
        });
        self.title.add_controller(title_focus);
    }

    pub fn connect_edit(&self, f: impl Fn() + 'static) {
        *self.on_edit.borrow_mut() = Some(Box::new(move |()| f()));
    }

    /// Called with a link's target, and whether Ctrl was held (open it in a new tab).
    pub fn connect_link(&self, f: impl Fn(String, bool) + 'static) {
        *self.on_link.borrow_mut() = Some(Box::new(move |(target, new_tab)| f(target, new_tab)));
    }

    /// Called when the title loses focus, with the title as typed.
    pub fn connect_rename(&self, f: impl Fn(String) + 'static) {
        *self.on_rename.borrow_mut() = Some(Box::new(f));
    }

    pub fn load(&self, title: &str, text: &str) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.loading.set(true);
        self.title.set_text(title);
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(text);
        self.buffer.end_irreversible_action();
        // Past a first heading that is hidden for repeating the title.
        let first = markdown::first_shown_line(text, title) as i32;
        let start = self
            .buffer
            .iter_at_line(first)
            .unwrap_or(self.buffer.start_iter());
        self.buffer.place_cursor(&start);
        self.loading.set(false);
        self.editing.set(None);
        self.restyle(true);
        self.widget.vadjustment().set_value(0.0);
    }

    /// Replaces the text after it changed on disk, keeping the cursor where it was.
    pub fn reload(&self, text: &str) {
        self.generation.set(self.generation.get().wrapping_add(1));
        let offset = self.buffer.cursor_position();
        self.loading.set(true);
        self.buffer.set_text(text);
        self.buffer
            .place_cursor(&self.buffer.iter_at_offset(offset));
        self.loading.set(false);
        self.restyle(true);
    }

    pub fn text(&self) -> String {
        let (start, end) = self.buffer.bounds();
        self.buffer.text(&start, &end, true).into()
    }

    fn edited(&self, at: usize, removed: usize, inserted: usize) {
        self.edit.set(Some((at, removed, inserted)));
        self.edits.set(self.edits.get() + 1);
    }

    /// Restyles what changed since the last time.
    pub fn highlight(&self) {
        self.restyle(false);
    }

    /// Styles the text, all of it when `everything` (a note just loaded), otherwise only the part an edit or a move
    /// of the cursor changed.
    fn restyle(&self, everything: bool) {
        let (start, end) = self.buffer.bounds();
        let text: String = self.buffer.text(&start, &end, true).into();
        let markdown::Analysis {
            spans,
            tables,
            concealed,
        } = markdown::analyse(&text, self.editing.get(), &self.title.text());
        self.concealed.replace(concealed);
        let matches = find_all(&text, &self.query.borrow());
        let marks: Vec<Mark> = spans
            .iter()
            .map(|span| (span.start, span.end, tag_name(&span.style)))
            .chain(matches.iter().map(|&(start, end)| (start, end, "match")))
            .collect();
        let edits = self.edits.replace(0);
        let edit = self.edit.take();
        let range = if everything || edits > 1 {
            Some((0, text.chars().count()))
        } else {
            restyle_range(&self.painted.borrow(), &marks, edit)
        };
        if let Some((from, to)) = range {
            self.buffer.remove_all_tags(
                &self.buffer.iter_at_offset(from as i32),
                &self.buffer.iter_at_offset(to as i32),
            );
            for &(start, end, name) in &marks {
                if start < end && start <= to && end >= from {
                    self.buffer.apply_tag_by_name(
                        name,
                        &self.buffer.iter_at_offset(start as i32),
                        &self.buffer.iter_at_offset(end as i32),
                    );
                }
            }
        }
        self.sync_layer(&spans, tables);
        self.spans.replace(spans);
        self.matches.replace(matches);
        self.painted.replace(marks);
    }

    /// Marks every place `query` appears, ignoring case, and returns how many there are.
    pub fn find(&self, query: &str) -> usize {
        self.query.replace(query.to_owned());
        self.highlight();
        self.matches.borrow().len()
    }

    pub fn match_count(&self) -> usize {
        self.matches.borrow().len()
    }

    /// The first match at or after the cursor, wrapping to the first one.
    pub fn match_from_cursor(&self) -> usize {
        let cursor = self.buffer.cursor_position() as usize;
        self.matches
            .borrow()
            .iter()
            .position(|&(start, _)| start >= cursor)
            .unwrap_or(0)
    }

    pub fn select_match(&self, index: usize) {
        let Some(&(start, end)) = self.matches.borrow().get(index) else {
            return;
        };
        let (from, to) = (
            self.buffer.iter_at_offset(start as i32),
            self.buffer.iter_at_offset(end as i32),
        );
        self.buffer.select_range(&from, &to);
        let mut from = from;
        self.view.scroll_to_iter(&mut from, 0.1, false, 0.0, 0.0);
    }

    pub fn replace_match(&self, index: usize, with: &str) {
        let Some(&(start, end)) = self.matches.borrow().get(index) else {
            return;
        };
        self.replace_range(start, end, with);
    }

    /// Replaces every match, as one step to undo, and returns how many there were.
    pub fn replace_all(&self, with: &str) -> usize {
        let matches = self.matches.borrow().clone();
        self.buffer.begin_user_action();
        for &(start, end) in matches.iter().rev() {
            self.replace_range(start, end, with);
        }
        self.buffer.end_user_action();
        matches.len()
    }

    fn replace_range(&self, start: usize, end: usize, with: &str) {
        let mut from = self.buffer.iter_at_offset(start as i32);
        let mut to = self.buffer.iter_at_offset(end as i32);
        self.buffer.begin_user_action();
        self.buffer.delete(&mut from, &mut to);
        self.buffer.insert(&mut from, with);
        self.buffer.end_user_action();
    }

    fn follow_cursor(&self) {
        if !self.view.has_focus() {
            return;
        }
        let line = Some(self.line_at(self.buffer.cursor_position() as usize));
        if self.editing.replace(line) != line {
            self.highlight();
        }
    }

    fn line_at(&self, offset: usize) -> usize {
        self.buffer.iter_at_offset(offset as i32).line() as usize
    }

    /// The link or checkbox under a point in the view.
    fn span_at(&self, x: f64, y: f64) -> Option<Span> {
        let (bx, by) =
            self.view
                .window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let iter = self.view.iter_at_location(bx, by)?;
        // Past the end of a line the nearest character is still "under" the pointer.
        let location = self.view.iter_location(&iter);
        if bx > location.x() + location.width().max(8) {
            return None;
        }
        let offset = iter.offset() as usize;
        self.spans
            .borrow()
            .iter()
            .find(|span| {
                matches!(
                    span.style,
                    Style::Link(_) | Style::Url(_) | Style::Checkbox(_)
                ) && (span.start..span.end).contains(&offset)
            })
            .cloned()
    }

    /// Writes a tick (or its removal) into the `[ ]` at `start`. The text is restyled, and the change reported, once the
    /// caller is done: a check box is a widget that restyling may rebuild, and this runs in its own handler.
    fn set_checked(&self, start: usize, checked: bool) {
        let mut from = self.buffer.iter_at_offset(start as i32 + 1);
        let mut to = self.buffer.iter_at_offset(start as i32 + 2);
        self.deferring.set(true);
        self.buffer.begin_user_action();
        self.buffer.delete(&mut from, &mut to);
        self.buffer
            .insert(&mut from, if checked { "x" } else { " " });
        self.buffer.end_user_action();
        self.deferring.set(false);
        let (weak, generation) = (self.this.borrow().clone(), self.generation.get());
        gtk::glib::idle_add_local_once(move || {
            let Some(editor) = weak.upgrade() else { return };
            if editor.generation.get() != generation || editor.loading.get() {
                return;
            }
            editor.highlight();
            if let Some(on_edit) = &*editor.on_edit.borrow() {
                on_edit(());
            }
        });
    }

    /// Whether the deletion Backspace or Delete (a word of it, with Ctrl) is about to make reaches a line that is not
    /// shown (a code fence, a heading that repeats the title), which would join it to the line next to it unseen. If
    /// so nothing is deleted: the cursor steps into that line, which shows it, and this returns `true`.
    pub fn guard_deletion(&self, backwards: bool, word: bool) -> bool {
        if self.buffer.has_selection() {
            return false;
        }
        let cursor = self.buffer.iter_at_offset(self.buffer.cursor_position());
        let mut other = cursor;
        let moved = match (backwards, word) {
            (true, false) => other.backward_char(),
            (true, true) => other.backward_word_start(),
            (false, false) => other.forward_char(),
            (false, true) => other.forward_word_end(),
        };
        if !moved {
            return false;
        }
        let (low, high) = (
            cursor.line().min(other.line()) as usize,
            cursor.line().max(other.line()) as usize,
        );
        let hit = {
            let concealed = self.concealed.borrow();
            let first = concealed.partition_point(|&line| line < low);
            let inside = concealed[first..]
                .iter()
                .copied()
                .take_while(|&line| line <= high);
            // The one nearest the cursor, on the side it is deleting.
            if backwards {
                inside.last()
            } else {
                inside.take(1).next()
            }
        };
        let Some(line) = hit else { return false };
        let Some(mut at) = self.buffer.iter_at_line(line as i32) else {
            return false;
        };
        // (On an empty line the iterator is at its end already, and asking again would move on to the next one.)
        if backwards && !at.ends_line() {
            at.forward_to_line_end();
        }
        self.buffer.place_cursor(&at);
        // Shown now, whether or not the view has the focus to say so.
        self.editing.set(Some(line));
        self.highlight();
        self.view.scroll_mark_onscreen(&self.buffer.get_insert());
        true
    }

    /// Puts `[[]]` at the cursor, with the cursor inside.
    pub fn insert_link(&self) {
        self.buffer.insert_at_cursor("[[]]");
        let cursor = self
            .buffer
            .iter_at_offset(self.buffer.cursor_position() - 2);
        self.buffer.place_cursor(&cursor);
        self.view.grab_focus();
    }

    /// Makes the cursor's line a checklist item, or a plain line again.
    pub fn toggle_checklist(&self) {
        let line = self
            .buffer
            .iter_at_offset(self.buffer.cursor_position())
            .line();
        let Some(start) = self.buffer.iter_at_line(line) else {
            return;
        };
        let mut end = start;
        end.forward_to_line_end();
        let text = self.buffer.text(&start, &end, true);
        let indent = text.len() - text.trim_start().len();
        let rest = &text[indent..];
        let (remove, insert) = if rest.starts_with("- [ ] ")
            || rest.starts_with("- [x] ")
            || rest.starts_with("- [X] ")
        {
            (6, "")
        } else if rest.starts_with("- ") {
            (2, "- [ ] ")
        } else {
            (0, "- [ ] ")
        };
        let indent_chars = text[..indent].chars().count() as i32;
        let mut from = self.buffer.iter_at_offset(start.offset() + indent_chars);
        let mut to = self
            .buffer
            .iter_at_offset(start.offset() + indent_chars + remove);
        self.buffer.begin_user_action();
        self.buffer.delete(&mut from, &mut to);
        self.buffer.insert(&mut from, insert);
        self.buffer.end_user_action();
        self.view.grab_focus();
    }
}

/// The widgets drawn over text that only holds their source: a check box for each task, a grid for each table.
#[derive(Default)]
struct Layer {
    checks: Vec<Check>,
    tables: Vec<Grid>,
    /// Which of them a widget is, for placing it without searching.
    check_of: HashMap<gtk::Widget, usize>,
    table_of: HashMap<gtk::Widget, usize>,
}

struct Check {
    button: gtk::CheckButton,
    /// Where its `- [ ]` is in the text.
    at: Rc<Cell<usize>>,
}

struct Grid {
    table: Table,
    grid: gtk::Grid,
    /// A widget in each row of the grid (header, rule, then the rest), sized to the height of the line it covers.
    rows: Vec<gtk::Widget>,
}

impl Editor {
    /// Brings the check boxes and tables over the text to what `spans` and `tables` say it holds.
    fn sync_layer(&self, spans: &[Span], tables: Vec<Table>) {
        let mut layer = self.layer.borrow_mut();
        let boxes: Vec<(usize, bool)> = spans
            .iter()
            .filter_map(|span| match span.style {
                Style::Drawn(checked) => Some((span.start, checked)),
                _ => None,
            })
            .collect();
        self.syncing.set(true);
        for (i, &(at, checked)) in boxes.iter().enumerate() {
            if i == layer.checks.len() {
                let check = self.new_check();
                layer.check_of.insert(check.button.clone().upcast(), i);
                self.overlay.add_overlay(&check.button);
                self.overlay.set_measure_overlay(&check.button, false);
                layer.checks.push(check);
            }
            let check = &layer.checks[i];
            check.at.set(at);
            if check.button.is_active() != checked {
                check.button.set_active(checked);
            }
        }
        for check in layer.checks.split_off(boxes.len()) {
            layer
                .check_of
                .remove(check.button.upcast_ref::<gtk::Widget>());
            self.overlay.remove_overlay(&check.button);
        }
        self.syncing.set(false);

        let same =
            |a: &Table, b: &Table| a.header == b.header && a.rows == b.rows && a.align == b.align;
        // The tables keep their order, so what is drawn matches the tables from both ends; only the stretch between
        // that changed is rebuilt. (A grid kept is for the same table, which only moved.)
        let mut old = std::mem::take(&mut layer.tables);
        let mut tables = tables;
        let head = old
            .iter()
            .zip(&tables)
            .take_while(|(drawn, table)| same(&drawn.table, table))
            .count();
        let tail = old[head..]
            .iter()
            .rev()
            .zip(tables[head..].iter().rev())
            .take_while(|(drawn, table)| same(&drawn.table, table))
            .count();
        let old_tail = old.split_off(old.len() - tail);
        let old_middle = old.split_off(head);
        let new_tail = tables.split_off(tables.len() - tail);
        let new_middle = tables.split_off(head);
        for drawn in old_middle {
            layer
                .table_of
                .remove(drawn.grid.upcast_ref::<gtk::Widget>());
            self.overlay.remove_overlay(&drawn.grid);
        }
        let mut kept = old;
        for (drawn, table) in kept.iter_mut().zip(tables) {
            drawn.table = table;
        }
        for table in new_middle {
            let (grid, rows) = build_table(&table);
            self.overlay.add_overlay(&grid);
            self.overlay.set_measure_overlay(&grid, false);
            kept.push(Grid { table, grid, rows });
        }
        let mut old_tail = old_tail;
        for (drawn, table) in old_tail.iter_mut().zip(new_tail) {
            drawn.table = table;
        }
        kept.extend(old_tail);
        layer.table_of = kept
            .iter()
            .enumerate()
            .map(|(i, drawn)| (drawn.grid.clone().upcast(), i))
            .collect();
        layer.tables = kept;
        drop(layer);
        self.overlay.queue_allocate();
        // The text is laid out again, with these tags, only after this; so place what is drawn once more then.
        if !self.replacing.replace(true) {
            let weak = self.this.borrow().clone();
            gtk::glib::idle_add_local_once(move || {
                if let Some(editor) = weak.upgrade() {
                    editor.replacing.set(false);
                    editor.overlay.queue_allocate();
                }
            });
        }
    }

    fn new_check(&self) -> Check {
        let button = gtk::CheckButton::new();
        button.add_css_class("task");
        button.set_focusable(false);
        button.set_focus_on_click(false);
        button.set_halign(gtk::Align::Start);
        button.set_valign(gtk::Align::Start);
        let at = Rc::new(Cell::new(0));
        let weak = self.this.borrow().clone();
        let place = at.clone();
        button.connect_toggled(move |button| {
            if let Some(editor) = weak.upgrade()
                && !editor.syncing.get()
            {
                editor.set_checked(place.get() + 2, button.is_active());
            }
        });
        Check { button, at }
    }

    /// Where an overlay widget goes: a check box over the `[ ]` it stands for, a table over its lines.
    fn place(&self, child: &gtk::Widget) -> Option<gdk::Rectangle> {
        let layer = self.layer.borrow();
        let window = |x: i32, y: i32| {
            self.view
                .buffer_to_window_coords(gtk::TextWindowType::Widget, x, y)
        };
        if let Some(check) = layer.check_of.get(child).map(|&i| &layer.checks[i]) {
            let at = self.buffer.iter_at_offset(check.at.get() as i32);
            let line = self.view.iter_location(&at);
            let (_, size) = child.preferred_size();
            let (x, y) = window(line.x(), line.y());
            let (width, height) = (size.width(), size.height());
            return Some(gdk::Rectangle::new(
                x,
                y + (line.height() - height) / 2,
                width,
                height,
            ));
        }
        let drawn = layer.table_of.get(child).map(|&i| &layer.tables[i])?;
        let line = |n: usize| {
            self.buffer
                .iter_at_line(n as i32)
                .map(|iter| self.view.line_yrange(&iter))
        };
        let (top, _) = line(drawn.table.first)?;
        let (last, height) = line(drawn.table.last)?;
        let left = self
            .view
            .iter_location(&self.buffer.iter_at_line(drawn.table.first as i32)?)
            .x();
        let (x, y) = window(left, top);
        let (_, natural, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
        let width = natural.min(self.view.width() - x).max(1);
        // Each row as tall as the line of text under it.
        for (i, row) in drawn.rows.iter().enumerate() {
            if let Some((_, height)) = line(drawn.table.first + i)
                && row.height_request() != height
            {
                row.set_height_request(height);
            }
        }
        Some(gdk::Rectangle::new(x, y, width, last + height - top))
    }

    /// The check boxes drawn over the tasks, and how many tables are drawn.
    #[cfg(test)]
    pub fn drawn(&self) -> (Vec<gtk::CheckButton>, usize) {
        let layer = self.layer.borrow();
        let checks = layer.checks.iter().map(|c| c.button.clone()).collect();
        (checks, layer.tables.len())
    }

    /// Opens a web address or mail address from a note in its app.
    fn open_address(&self, address: &str) {
        if !markdown::openable(address) {
            return;
        }
        let context = self.view.display().app_launch_context();
        if let Err(err) = gtk::gio::AppInfo::launch_default_for_uri(address, Some(&context)) {
            eprintln!("notes: opening {address}: {err}");
        }
    }
}

/// A grid of labels for `table`, and a widget in each of its rows to size.
fn build_table(table: &Table) -> (gtk::Grid, Vec<gtk::Widget>) {
    let grid = gtk::Grid::new();
    grid.add_css_class("md-table");
    grid.set_can_target(false);
    grid.set_focusable(false);
    grid.set_halign(gtk::Align::Start);
    grid.set_valign(gtk::Align::Start);
    let columns = table.header.len() as i32;
    let cell = |text: &str, column: usize, row: i32, class: &str| {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(match table.align.get(column) {
                Some(Align::Centre) => 0.5,
                Some(Align::Right) => 1.0,
                _ => 0.0,
            })
            .yalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(36)
            .single_line_mode(true)
            .vexpand(true)
            .build();
        label.add_css_class(class);
        grid.attach(&label, column as i32, row, 1, 1);
        label.upcast::<gtk::Widget>()
    };
    let mut rows = Vec::new();
    let header: Vec<_> = table
        .header
        .iter()
        .enumerate()
        .map(|(column, text)| cell(text, column, 0, "th"))
        .collect();
    rows.push(header[0].clone());
    let rule = gtk::Separator::new(gtk::Orientation::Horizontal);
    rule.add_css_class("md-rule");
    rule.set_valign(gtk::Align::Center);
    rule.set_hexpand(true);
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.append(&rule);
    holder.set_vexpand(true);
    holder.set_valign(gtk::Align::Fill);
    grid.attach(&holder, 0, 1, columns, 1);
    rows.push(holder.upcast());
    for (n, row) in table.rows.iter().enumerate() {
        let cells: Vec<_> = row
            .iter()
            .enumerate()
            .map(|(column, text)| cell(text, column, n as i32 + 2, "td"))
            .collect();
        rows.push(cells[0].clone());
    }
    (grid, rows)
}

fn tag_name(style: &Style) -> &'static str {
    match style {
        Style::Heading(1) => "h1",
        Style::Heading(2) => "h2",
        Style::Heading(_) => "h3",
        Style::Bold => "bold",
        Style::Italic => "italic",
        Style::Code => "code",
        Style::Quote => "quote",
        Style::Link(_) | Style::Url(_) => "link",
        Style::Tag => "tag",
        Style::Marker => "marker",
        Style::Hidden => "hidden",
        Style::Bullet => "bullet",
        Style::Checkbox(_) => "checkbox",
        Style::Drawn(_) => "drawn",
        Style::Done => "done",
        Style::Table => "table",
        Style::Rule => "rule",
    }
}

/// One edit of the text: where it was, in characters, how many it removed and how many it put there.
type Edit = (usize, usize, usize);

/// The stretch of the text (in characters) to restyle after `edit`, when it was styled with `old` and is now to have
/// `new`: the edited text, and every tag that isn't the same on both sides once the text after the edit has moved.
/// `None` when nothing changed. Tags outside it are already right where they are.
fn restyle_range(old: &[Mark], new: &[Mark], edit: Option<Edit>) -> Option<(usize, usize)> {
    let (at, removed, inserted) = edit.unwrap_or((usize::MAX, 0, 0));
    // Where an old offset is now: before the edit it stays, after it moves with the text, inside it goes to the start.
    let moved = |offset: usize| {
        if offset <= at {
            offset
        } else if offset >= at + removed {
            offset - removed + inserted
        } else {
            at
        }
    };
    let old: Vec<Mark> = old
        .iter()
        .map(|&(start, end, name)| (moved(start), moved(end), name))
        .collect();
    let front = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let back = old[front..]
        .iter()
        .rev()
        .zip(new[front..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let changed = old[front..old.len() - back]
        .iter()
        .chain(&new[front..new.len() - back]);
    let mut range = (inserted > 0).then_some((at, at + inserted));
    for &(start, end, _) in changed {
        range = Some(range.map_or((start, end), |(from, to)| (from.min(start), to.max(end))));
    }
    range
}

/// Where `query` appears in `text`, ignoring case, as character ranges that don't overlap.
fn find_all(text: &str, query: &str) -> Vec<(usize, usize)> {
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let query: Vec<char> = query.chars().map(fold).collect();
    if query.is_empty() {
        return Vec::new();
    }
    let text: Vec<char> = text.chars().map(fold).collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i + query.len() <= text.len() {
        if text[i..i + query.len()] == query[..] {
            found.push((i, i + query.len()));
            i += query.len();
        } else {
            i += 1;
        }
    }
    found
}

fn create_tags(view: &gtk::TextView) {
    let buffer = view.buffer();
    let table = buffer.tag_table();
    let tag = |name: &str| {
        let tag = gtk::TextTag::new(Some(name));
        table.add(&tag);
        tag
    };
    for (name, scale) in [("h1", 1.6), ("h2", 1.25), ("h3", 1.1)] {
        let heading = tag(name);
        heading.set_scale(scale);
        heading.set_weight(600);
        heading.set_pixels_above_lines(8);
    }
    tag("bold").set_weight(700);
    tag("italic").set_style(pango::Style::Italic);
    let code = tag("code");
    code.set_family(Some("Geist Mono, monospace"));
    tag("quote").set_left_margin(14);
    for name in ["link", "tag"] {
        tag(name).set_weight(500);
    }
    tag("hidden").set_invisible(true);
    // Syntax on the line being edited, dimmed by `tag_colours`.
    tag("marker");
    tag("bullet").set_weight(700);
    let checkbox = tag("checkbox");
    checkbox.set_family(Some("Geist Mono, monospace"));
    checkbox.set_weight(700);
    tag("done").set_strikethrough(true);
    // Source that something is drawn over: the text stays, for the cursor and the selection, but in the colour of the
    // page (see `tag_colours`). Made after the tags above so it wins over their colours.
    // The `- [ ]` under a check box takes about as much room as the box.
    tag("drawn").set_scale(0.6);
    tag("table");
    // The row under the header is only a line.
    tag("rule").set_scale(0.3);
    // Find matches, used by the find bar.
    tag("match");
    // The tags' colours, from the theme, again whenever it changes, and on every frame of a flip between light and
    // dark so that they fade with the rest of the window.
    let weak = buffer.downgrade();
    let colour = move || {
        if let Some(buffer) = weak.upgrade() {
            colour_tags(&buffer, &theme::look().palette);
        }
    };
    colour();
    theme::on_fade(view, colour);
}

/// Which side of a tag's text a colour paints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Paint {
    Foreground,
    Background,
}

/// The tags' colours from `palette`, each token as `shade` has it ([`theme::now`] in the editor).
fn tag_colours(
    palette: &Palette,
    shade: &dyn Fn(&str) -> String,
) -> Vec<(&'static str, Paint, String)> {
    let [r, g, b] = theme::rgb(&shade(&palette.text));
    let code = format!(
        "rgba({:.0}, {:.0}, {:.0}, 0.06)",
        r * 255.0,
        g * 255.0,
        b * 255.0
    );
    let mut colours = vec![
        ("code", Paint::Background, code),
        ("quote", Paint::Foreground, shade(&palette.text2)),
    ];
    for name in ["link", "tag"] {
        colours.push((name, Paint::Foreground, shade(&palette.accent_text)));
        colours.push((name, Paint::Background, shade(&palette.accent_soft)));
    }
    for (name, colour) in [
        ("marker", &palette.text3),
        ("bullet", &palette.accent),
        ("checkbox", &palette.accent_text),
        ("done", &palette.text3),
    ] {
        colours.push((name, Paint::Foreground, shade(colour)));
    }
    for name in ["drawn", "table", "rule"] {
        colours.push((name, Paint::Foreground, shade(&palette.surface)));
    }
    colours.push((
        "match",
        Paint::Background,
        theme::mix(&shade(&palette.warning), &shade(&palette.surface), 0.3),
    ));
    colours
}

fn colour_tags(buffer: &gtk::TextBuffer, palette: &Palette) {
    let table = buffer.tag_table();
    for (name, paint, colour) in tag_colours(palette, &theme::now) {
        let Some(tag) = table.lookup(name) else {
            continue;
        };
        match paint {
            Paint::Foreground => tag.set_foreground(Some(&colour)),
            Paint::Background => tag.set_background(Some(&colour)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Mark, Paint, find_all, restyle_range, tag_colours, tag_name};
    use crate::markdown;
    use std::collections::BTreeSet;

    /// The tags each character has, as the buffer keeps them.
    type Tags = Vec<BTreeSet<&'static str>>;

    fn marks(text: &str, editing: Option<usize>) -> Vec<Mark> {
        markdown::spans(text, editing, "")
            .iter()
            .map(|span| (span.start, span.end, tag_name(&span.style)))
            .collect()
    }

    fn paint(tags: &mut Tags, marks: &[Mark], from: usize, to: usize) {
        for &(start, end, name) in marks {
            if start < end && start <= to && end >= from {
                for set in &mut tags[start..end] {
                    set.insert(name);
                }
            }
        }
    }

    fn line_of(text: &str, at: usize) -> usize {
        text.chars().take(at).filter(|c| *c == '\n').count()
    }

    /// Every edit, at every place in a note, styled only where `restyle_range` says, ends with the tags a full
    /// restyle would give, whether inserted text takes the tags around it or none.
    #[test]
    fn restyling_what_changed_matches_restyling_everything() {
        let note = "# Plan\nSome **bold** and *it* with [[Link]] #tag\n- [ ] task\n> quote `code`\n```\nfenced\n```\nend";
        let chars: Vec<char> = note.chars().collect();
        for insert in ["x", "*", "**", "\n", "[[", "]", "#", "```", ""] {
            for at in 0..=chars.len() {
                for deleted in [0, 1, 3] {
                    if (insert.is_empty() && deleted == 0) || at + deleted > chars.len() {
                        continue;
                    }
                    let new: String = chars[..at]
                        .iter()
                        .chain(insert.chars().collect::<Vec<_>>().iter())
                        .chain(&chars[at + deleted..])
                        .collect();
                    let old_marks = marks(note, Some(line_of(note, at)));
                    let new_marks = marks(&new, Some(line_of(&new, at + insert.chars().count())));
                    let mut full: Tags = vec![BTreeSet::new(); new.chars().count()];
                    paint(&mut full, &new_marks, 0, usize::MAX);
                    for inherit in [false, true] {
                        let mut tags: Tags = vec![BTreeSet::new(); chars.len()];
                        paint(&mut tags, &old_marks, 0, usize::MAX);
                        let around = if inherit && at > 0 {
                            tags[at - 1].clone()
                        } else {
                            BTreeSet::new()
                        };
                        tags.splice(at..at + deleted, insert.chars().map(|_| around.clone()));
                        let edit = Some((at, deleted, insert.chars().count()));
                        if let Some((from, to)) = restyle_range(&old_marks, &new_marks, edit) {
                            for set in &mut tags[from..to] {
                                set.clear();
                            }
                            paint(&mut tags, &new_marks, from, to);
                        }
                        assert_eq!(
                            tags, full,
                            "{insert:?} at {at}, {deleted} deleted, inherit {inherit}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_key_in_a_long_note_restyles_only_near_it() {
        let line = "Plain words and a **bold** one.\n";
        let old = line.repeat(500);
        let at = old.chars().count() / 2 + 3;
        let new: String = old
            .chars()
            .take(at)
            .chain(['x'])
            .chain(old.chars().skip(at))
            .collect();
        let editing = line_of(&old, at);
        let (from, to) = restyle_range(
            &marks(&old, Some(editing)),
            &marks(&new, Some(editing)),
            Some((at, 0, 1)),
        )
        .expect("something to restyle");
        assert!(to - from < 2 * line.len(), "{from}..{to}");
        // The cursor moves to another line: that line and the one it left.
        let (from, to) = restyle_range(&marks(&old, Some(3)), &marks(&old, Some(4)), None).unwrap();
        assert!(
            from >= 3 * line.len() && to <= 5 * line.len(),
            "{from}..{to}"
        );
        assert_eq!(
            restyle_range(&marks(&old, None), &marks(&old, None), None),
            None
        );
    }

    /// Every colour of the tags goes through the shading (what fades it on a flip), and each tag gets its own.
    #[test]
    fn every_tag_colour_is_shaded() {
        let palette = autark_common::theme::Theme::default().palette();
        let colours = tag_colours(&palette, &|_| "#010203".to_owned());
        assert!(colours.len() >= 8, "{colours:?}");
        for (name, _, colour) in &colours {
            assert!(
                colour == "#010203" || colour == "rgba(1, 2, 3, 0.06)",
                "{name}: {colour}"
            );
        }
        let plain = tag_colours(&palette, &str::to_owned);
        assert!(plain.contains(&("bullet", Paint::Foreground, palette.accent.clone())));
        assert!(plain.contains(&("link", Paint::Background, palette.accent_soft.clone())));
    }

    #[test]
    fn find_ignores_case_and_counts_characters() {
        assert_eq!(
            find_all("Kith’s kith KITH", "kith"),
            [(0, 4), (7, 11), (12, 16)]
        );
        assert_eq!(find_all("aaaa", "aa"), [(0, 2), (2, 4)]);
        assert!(find_all("text", "").is_empty());
    }
}
